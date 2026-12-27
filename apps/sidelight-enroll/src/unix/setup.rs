//! First-time setup from the server's web page, one step per run: receive the pairing, link the Tailscale node or
//! check the way to the device. The request is a line of JSON, and so is each answer. The one-time code and the
//! sign-in address are for the person who asked, so they go nowhere but the answers.
use super::{Result, channel, execute, limited, name_ok, probe, state, tailnet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

const LINE_LIMIT: u64 = 4096;
const LINK_SECONDS: u64 = 180;
const PROBE_SECONDS: u64 = 120;
const GONE: &str = "nobody took the answer";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Ask {
    Receive { host: String },
    Link {},
    Probe { address: IpAddr },
}

/// Why a step failed. Every reason there is.
#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Why {
    NotAllowed,
    NotConfigured,
    InvalidRequest,
    Busy,
    TimeLimit,
    Cancelled,
    InternalError,
    // Receive
    AlreadyEnrolled,
    CodeMismatch,
    TrustRefused,
    PairingFailed,
    // Link and probe
    NotEnrolled,
    NotLinked,
    OwnerMismatch,
    ServerChanged,
    ApprovalRequired,
    SignInRequired,
    TailscaleUnavailable,
    // Probe
    DeviceNotFound,
    DeviceOffline,
    DeviceUnreachable,
    DeviceIdentityMismatch,
    PairingRefused,
    ServiceUnavailable,
    RouteUnconfirmed,
}

impl Why {
    /// A step's own words, from the closed list it has; `other` for those that say no more than that it failed.
    fn of(reason: &str, other: Self) -> Self {
        match reason {
            "time limit expired" | "confirmation expired" => Self::TimeLimit,
            "terminated" | "cancelled" | "terminal disconnected" | GONE => Self::Cancelled,
            "server name or one-time code did not match" => Self::CodeMismatch,
            "The device rejected the trust request" => Self::TrustRefused,
            tailnet::OWNER => Self::OwnerMismatch,
            tailnet::CHANGED => Self::ServerChanged,
            tailnet::UNLINKED => Self::NotLinked,
            tailnet::SIGN_IN => Self::SignInRequired,
            tailnet::NOT_APPROVED => Self::ApprovalRequired,
            tailnet::MANAGED | tailnet::MISCONFIGURED => Self::NotConfigured,
            tailnet::HELPER | tailnet::STATUS | tailnet::ADDRESS | tailnet::UNAVAILABLE => {
                Self::TailscaleUnavailable
            }
            tailnet::ABSENT => Self::DeviceNotFound,
            tailnet::OFFLINE => Self::DeviceOffline,
            probe::REFUSED => Self::PairingRefused,
            probe::NO_IDENTITY | probe::ANOTHER => Self::DeviceIdentityMismatch,
            probe::UNCONFIRMED => Self::RouteUnconfirmed,
            "service did not open"
            | "test bundle lookup failed"
            | "unexpected bundle response"
            | "service unavailable" => Self::ServiceUnavailable,
            _ => other,
        }
    }
}

type Run<T> = std::result::Result<T, Why>;

/// A receiver that was killed leaves its socket, and the next can't start. It goes, unless a program still listens
/// there: the kernel lists those, and connecting to find out would use up the one attempt they take.
fn clear_stale(socket: &Path) -> Run<()> {
    use std::os::unix::fs::FileTypeExt;
    match socket.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.file_type().is_socket() => (),
        _ => return Err(Why::InternalError),
    }
    let open = std::fs::read_to_string("/proc/net/unix").map_err(|_| Why::InternalError)?;
    let path = socket.to_str().ok_or(Why::InternalError)?;
    if open.lines().any(|line| line.ends_with(&format!(" {path}"))) {
        return Err(Why::Busy);
    }
    std::fs::remove_file(socket).map_err(|_| Why::InternalError)
}

async fn receive(
    dir: &Path,
    host: &str,
    socket: PathBuf,
    say: &impl Fn(Value) -> Result<()>,
    exchange: impl channel::Exchange,
) -> Run<()> {
    if state::vacant(dir).is_err() {
        return Err(Why::AlreadyEnrolled);
    }
    clear_stale(&socket)?;
    let listener = channel::Listener::bind(&socket).map_err(|_| Why::InternalError)?;
    let code = super::one_time_code();
    say(json!({"pairingCode": code})).map_err(|_| Why::Cancelled)?;
    let received = channel::receive(listener, dir, host, &code, exchange);
    let received = limited(channel::SESSION_SECONDS, received).await;
    // Saved is saved, even if the last word to the desktop was lost.
    if received.is_err() && state::load(dir).is_ok() {
        return Ok(());
    }
    received.map_err(|e| Why::of(e, Why::PairingFailed))
}

async fn work(
    dir: &Path,
    line: &[u8],
    get: impl Fn(&str) -> Option<String>,
    say: &impl Fn(Value) -> Result<()>,
) -> Run<()> {
    if get("SIDELIGHT_ALLOW_WEB_SETUP").as_deref() != Some("1") {
        return Err(Why::NotAllowed);
    }
    let ask: Ask = serde_json::from_slice(line).map_err(|_| Why::InvalidRequest)?;
    // Where the deployment runs Tailscale there is nothing to link, whatever else is or isn't set up.
    if matches!(ask, Ask::Link {}) && !matches!(tailnet::Network::read(&get), Ok(None)) {
        return Err(Why::NotConfigured);
    }
    state::directory(dir).map_err(|_| Why::InternalError)?;
    // The steps and the installs use the same Tailscale node, one at a time.
    let _held = execute::lock(dir).map_err(|e| match e {
        execute::Code::Busy => Why::Busy,
        _ => Why::InternalError,
    })?;
    // Each is boxed: together they are too large for a small stack.
    match ask {
        Ask::Receive { host } => {
            if !name_ok(&host) || state::usb_only().is_err() {
                return Err(Why::InvalidRequest);
            }
            let socket = super::receiver_socket(dir, get("SIDELIGHT_ENROLL_SOCKET_PATH"));
            let socket = socket.map_err(|_| Why::InternalError)?;
            Box::pin(receive(dir, &host, socket, say, channel::Linux)).await
        }
        Ask::Link {} => {
            state::load(dir).map_err(|_| Why::NotEnrolled)?;
            let linked = tailnet::link(dir, |url| say(json!({"loginUrl": url})));
            let linked = limited(LINK_SECONDS, Box::pin(linked)).await;
            linked.map_err(|e| Why::of(e, Why::TailscaleUnavailable))
        }
        Ask::Probe { address } => {
            let (id, pairing) = state::load(dir).map_err(|_| Why::NotEnrolled)?;
            let checked = probe::check(dir, address, &id, pairing);
            let checked = limited(PROBE_SECONDS, Box::pin(checked)).await;
            checked.map_err(|e| Why::of(e, Why::DeviceUnreachable))
        }
    }
}

fn outcome(result: Run<()>) -> Value {
    match result {
        Ok(()) => json!({"outcome": "succeeded"}),
        Err(code) => json!({"outcome": "failed", "code": code}),
    }
}

/// Runs the one step asked for. An error here means its outcome wasn't told.
pub async fn run(dir: &Path, output: impl Write) -> Result<()> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err("setup takes its request from the worker, not a terminal");
    }
    let output = std::cell::RefCell::new(output);
    let say = |line: Value| {
        let mut output = output.borrow_mut();
        let said = writeln!(output, "{line}").and_then(|()| output.flush());
        said.map_err(|_| GONE)
    };
    let mut line = Vec::new();
    let read = input.lock().take(LINE_LIMIT).read_until(b'\n', &mut line);
    let result = match read {
        Ok(_) => work(dir, &line, |name| std::env::var(name).ok(), &say).await,
        Err(_) => Err(Why::InvalidRequest),
    };
    say(outcome(result))
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;
    use idevice::remote_pairing::RpPairingFile;
    use std::cell::RefCell;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    const HOST: &str = "store.example";
    const ID: &str = "00000000-1111111111111111";

    /// A pairing exchange that ends as told once both streams are there.
    struct Fake(Option<&'static str>);

    impl channel::Exchange for Fake {
        async fn pair(
            &self,
            _: UnixStream,
            channels: &mut channel::Channels<'_>,
        ) -> Result<RpPairingFile> {
            channels.next().await?;
            match self.0 {
                Some(reason) => Err(reason),
                None => Ok(RpPairingFile::generate("offline")),
            }
        }
    }

    async fn text(stream: &mut UnixStream, text: &str) {
        stream.write_u8(text.len() as u8).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
    }

    /// The desktop's side, up to its last word; `read` whether it waits for the receipt.
    async fn desktop(socket: &Path, code: &str, read: bool) -> std::io::Result<()> {
        let mut control = UnixStream::connect(socket).await?;
        text(&mut control, HOST).await;
        text(&mut control, code).await;
        let mut nonce = [0; 16];
        control.read_exact(&mut nonce).await?;
        text(&mut control, ID).await;
        let mut held = Vec::new();
        for index in [1, 2] {
            assert_eq!(control.read_u8().await?, index);
            let mut stream = UnixStream::connect(socket).await?;
            stream.write_all(&nonce).await?;
            stream.write_u8(index).await?;
            held.push(stream);
        }
        assert_eq!(control.read_u8().await?, 3);
        control.write_u8(4).await?;
        if read {
            assert_eq!(control.read_u8().await?, 5);
        }
        Ok(())
    }

    /// A receiver and a desktop that types the code shown, or another.
    async fn pair(dir: &Path, right: bool, read: bool, end: Option<&'static str>) -> Run<()> {
        let socket = dir.join("enroll.sock");
        let shown = RefCell::new(None);
        let say = |line: Value| {
            *shown.borrow_mut() = Some(line["pairingCode"].as_str().unwrap().to_owned());
            Ok(())
        };
        let server = receive(dir, HOST, socket.clone(), &say, Fake(end));
        let desktop = async {
            while shown.borrow().is_none() {
                tokio::task::yield_now().await;
            }
            let code = shown.borrow().clone().unwrap();
            assert!(code.len() == 8 && code.bytes().all(|c| c.is_ascii_digit()));
            let typed = if right { code } else { "x".repeat(8) };
            let _ = desktop(&socket, &typed, read).await;
        };
        let (result, ()) = tokio::join!(server, desktop);
        assert!(!socket.exists());
        result
    }

    #[tokio::test]
    async fn a_pairing_is_received_once() {
        for read in [true, false] {
            let dir = scratch().unwrap();
            assert_eq!(pair(dir.path(), true, read, None).await, Ok(()));
            assert_eq!(state::load(dir.path()).unwrap().0, ID);
            let say = |_| panic!("offered a second enrollment");
            let socket = dir.path().join("enroll.sock");
            let again = receive(dir.path(), HOST, socket, &say, Fake(None)).await;
            assert_eq!(again, Err(Why::AlreadyEnrolled));
        }
    }

    #[tokio::test]
    async fn a_pairing_that_fails_says_why_and_saves_nothing() {
        let dir = scratch().unwrap();
        let wrong = pair(dir.path(), false, true, None).await;
        assert_eq!(wrong, Err(Why::CodeMismatch));
        for (reason, code) in [
            ("The device rejected the trust request", Why::TrustRefused),
            ("Pairing failed before confirmation", Why::PairingFailed),
        ] {
            let failed = pair(dir.path(), true, true, Some(reason)).await;
            assert_eq!(failed, Err(code));
        }
        assert!(state::vacant(dir.path()).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_socket_nobody_listens_on_is_cleared() {
        let dir = scratch().unwrap();
        let socket = dir.path().join("enroll.sock");
        assert_eq!(clear_stale(&socket), Ok(()));
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(clear_stale(&socket), Err(Why::Busy));
        assert!(socket.exists());
        drop(listener);
        // A program another test is starting can hold a copy for a moment.
        let cleared = (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            clear_stale(&socket) == Ok(())
        });
        assert!(cleared);
        assert!(!socket.exists());
        std::fs::write(&socket, "a file").unwrap();
        assert_eq!(clear_stale(&socket), Err(Why::InternalError));
        assert!(socket.exists());
    }

    #[tokio::test]
    async fn nothing_starts_unasked_or_out_of_order() {
        let dir = scratch().unwrap();
        let say = |_| panic!("started");
        let on = |name: &str| (name == "SIDELIGHT_ALLOW_WEB_SETUP").then(|| "1".to_owned());
        let link = br#"{"action":"link"}"#;
        for value in [None, Some("0"), Some("true"), Some("")] {
            let asked = Box::pin(work(dir.path(), link, |_| value.map(str::to_owned), &say)).await;
            assert_eq!(asked, Err(Why::NotAllowed));
        }
        for (line, code) in [
            (r#"{"action":"link"}"#, Why::NotEnrolled),
            (
                r#"{"action":"probe","address":"192.0.2.1"}"#,
                Why::NotEnrolled,
            ),
            (
                r#"{"action":"probe","address":"store.example"}"#,
                Why::InvalidRequest,
            ),
            (r#"{"action":"probe"}"#, Why::InvalidRequest),
            (
                r#"{"action":"receive","host":"store.example:443"}"#,
                Why::InvalidRequest,
            ),
            (r#"{"action":"receive","host":""}"#, Why::InvalidRequest),
            (r#"{"action":"receive"}"#, Why::InvalidRequest),
            (r#"{"action":"link","more":1}"#, Why::InvalidRequest),
            (r#"{"action":"cancel"}"#, Why::InvalidRequest),
            ("", Why::InvalidRequest),
        ] {
            let asked = Box::pin(work(dir.path(), line.as_bytes(), on, &say)).await;
            assert_eq!(asked, Err(code), "{line}");
        }
        let held = execute::lock(dir.path()).unwrap();
        assert_eq!(work(dir.path(), link, on, &say).await, Err(Why::Busy));
        drop(held);
        state::save(dir.path(), ID, &RpPairingFile::generate("offline")).unwrap();
        let probe = br#"{"action":"probe","address":"192.0.2.1"}"#;
        assert_eq!(work(dir.path(), probe, on, &say).await, Err(Why::NotLinked));
        // No helper beside the test program
        let linked = work(dir.path(), link, on, &say).await;
        assert_eq!(linked, Err(Why::TailscaleUnavailable));
    }

    #[tokio::test]
    async fn a_deployment_managed_network_is_never_linked_here() {
        let dir = scratch().unwrap();
        let say = |_| panic!("started");
        state::save(dir.path(), ID, &RpPairingFile::generate("offline")).unwrap();
        for (network, proxy) in [
            ("external", Some("127.0.0.1:1055")),
            ("external", None),
            ("embedded", Some("127.0.0.1:1055")),
            ("other", None),
        ] {
            let get = |name: &str| match name {
                "SIDELIGHT_ALLOW_WEB_SETUP" => Some("1".to_owned()),
                "SIDELIGHT_NETWORK" => Some(network.to_owned()),
                "SIDELIGHT_TAILSCALE_SOCKS5" => proxy.map(str::to_owned),
                _ => None,
            };
            let asked = Box::pin(work(dir.path(), br#"{"action":"link"}"#, get, &say)).await;
            assert_eq!(asked, Err(Why::NotConfigured));
        }
        assert!(!dir.path().join("tailnet").exists());
    }

    /// The whole probe in a process set up as the deployment sets it. No helper is beside the test program and
    /// nothing is linked, so the embedded way would answer `not_linked`.
    #[tokio::test]
    async fn a_probe_goes_through_the_deployments_proxy_or_fails() {
        const CHILD: &str = "SIDELIGHT_EXTERNAL_PROBE_TEST";
        let get = |name: &str| std::env::var(name).ok();
        if let Some(code) = get(CHILD) {
            let dir = scratch().unwrap();
            state::save(dir.path(), ID, &RpPairingFile::generate("offline")).unwrap();
            let say = |_| panic!("a probe says nothing on its way");
            let probe = br#"{"action":"probe","address":"100.90.0.10"}"#;
            let asked = Box::pin(work(dir.path(), probe, get, &say)).await;
            assert_eq!(outcome(asked)["code"], code);
            assert!(tailnet::link(dir.path(), |_| Ok(())).await.is_err());
            assert!(!dir.path().join("tailnet").exists());
            assert!(!dir.path().join("approved-server.json").exists());
            return;
        }
        let run = async |code: &str, set: &[(&str, &str)]| {
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child
                .env_clear()
                .env(CHILD, code)
                .env("SIDELIGHT_ALLOW_WEB_SETUP", "1")
                .envs(set.iter().copied())
                .args([
                    "--exact",
                    "unix::setup::tests::a_probe_goes_through_the_deployments_proxy_or_fails",
                ]);
            let ended = child.output().await.unwrap();
            let said = String::from_utf8_lossy(&ended.stdout).into_owned();
            assert!(
                ended.status.success() && said.contains("1 passed"),
                "{said}"
            );
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap().to_string();
        let asked = RefCell::new(Vec::new());
        let external = ("SIDELIGHT_NETWORK", "external");
        let socks = ("SIDELIGHT_TAILSCALE_SOCKS5", at.as_str());
        let set = [external, socks];
        tokio::select! {
            () = run("device_unreachable", &set) => (),
            () = tailnet::proxy(listener, 5, &asked) => (),
        }
        let asked = asked.into_inner();
        let tv: IpAddr = "100.90.0.10".parse().unwrap();
        assert!(!asked.is_empty() && asked.iter().all(|to| to.ip() == tv));

        // The proxy is gone now.
        run("tailscale_unavailable", &set).await;
        run("not_configured", &[external]).await;
        run("not_configured", &[socks]).await;
        let other = r#"{"100.90.0.11":"sidelight-phone"}"#;
        let services = ("SIDELIGHT_TAILSCALE_SERVICES", other);
        run("device_not_found", &[external, services]).await;
    }

    #[test]
    fn outcomes_hold_a_code_and_never_words() {
        assert_eq!(outcome(Ok(())), json!({"outcome": "succeeded"}));
        let failed = outcome(Err(Why::of("anything else", Why::DeviceUnreachable)));
        assert_eq!(
            failed,
            json!({"outcome": "failed", "code": "device_unreachable"})
        );
        for (reason, code) in [
            ("time limit expired", Why::TimeLimit),
            ("terminated", Why::Cancelled),
            (tailnet::NOT_APPROVED, Why::ApprovalRequired),
            (tailnet::ABSENT, Why::DeviceNotFound),
            (tailnet::OFFLINE, Why::DeviceOffline),
            (tailnet::MANAGED, Why::NotConfigured),
            (tailnet::MISCONFIGURED, Why::NotConfigured),
            (tailnet::UNAVAILABLE, Why::TailscaleUnavailable),
            (probe::ANOTHER, Why::DeviceIdentityMismatch),
            (probe::UNCONFIRMED, Why::RouteUnconfirmed),
        ] {
            assert_eq!(Why::of(reason, Why::InternalError), code);
        }
    }
}
