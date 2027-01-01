//! Sidelight's Tailscale node: the `sidelight-tailnet` helper (Tailscale's Go `tsnet`), started while
//! "Refresh from anywhere" is on. It gives a SOCKS5 proxy onto the tailnet and Tailscale's LocalAPI on
//! 127.0.0.1, each behind a password made at its start (docs/refresh-from-anywhere.md).
//! Never logged: the login link, the two passwords, the account's email.

use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Deserialize;

/// The helper's whole start-up line.
#[derive(Deserialize)]
struct Hello {
    addr: SocketAddr,
    proxy_cred: String,
    localapi_cred: String,
}

/// The running helper. Dropping it closes its standard input, which ends it; after 2 s it's killed.
pub struct TailnetProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    handle: TailnetHandle,
    /// The helper's lines after its first: one answer to each command sent (`serve`, `stop`).
    answers: mpsc::Receiver<String>,
}

impl TailnetProcess {
    /// Starts the helper and waits for its line. A state folder still held by a helper that's ending
    /// ("state folder in use") is tried again for up to 10 s.
    pub fn start(helper: &Path, state: &Path, hostname: &str) -> Result<TailnetProcess, String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Self::start_once(helper, state, hostname) {
                Err(e) if e.contains("state folder in use") && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(500));
                }
                other => return other,
            }
        }
    }

    fn start_once(helper: &Path, state: &Path, hostname: &str) -> Result<TailnetProcess, String> {
        let mut cmd = Command::new(helper);
        cmd.arg("--state")
            .arg(state)
            .arg("--hostname")
            .arg(hostname)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Couldn't start {}: {e}", helper.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no helper output")?;
        let mut stderr = child.stderr.take().ok_or("no helper errors")?;

        let (tx, rx) = mpsc::channel();
        let (atx, answers) = mpsc::channel();
        std::thread::spawn(move || {
            // Read to the end: a helper writing to a closed pipe would be killed by it.
            let mut lines = BufReader::new(stdout).lines();
            let _ = tx.send(lines.next().and_then(Result::ok).unwrap_or_default());
            for line in lines.map_while(Result::ok) {
                let _ = atx.send(line);
            }
        });
        let (etx, erx) = mpsc::channel();
        std::thread::spawn(move || {
            // The helper writes one line here when it fails, and only debug lines otherwise
            // (links already taken out by the helper).
            let mut all = String::new();
            let _ = stderr.read_to_string(&mut all);
            for l in all.lines() {
                log::warn!("sidelight-tailnet: {l}");
            }
            let _ = etx.send(all);
        });

        let line = rx.recv_timeout(Duration::from_secs(30)).unwrap_or_default();
        match serde_json::from_str::<Hello>(line.trim()) {
            Ok(h) => Ok(TailnetProcess {
                child,
                stdin,
                handle: TailnetHandle::new(h.addr, h.proxy_cred, h.localapi_cred),
                answers,
            }),
            Err(_) => {
                drop(stdin);
                let _ = child.kill();
                let _ = child.wait();
                let why = erx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
                Err(format!("Tailscale helper didn't start: {}", why.trim()))
            }
        }
    }

    pub fn handle(&self) -> TailnetHandle {
        self.handle.clone()
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Has the helper answer on its tailnet node's port 80, passing the node's own user's requests to
    /// 127.0.0.1:`port` with `key` added (installing from the phone). The key goes on standard input only.
    pub fn serve(&mut self, port: u16, key: &str) -> Result<(), String> {
        let answer = self.command(&format!("serve {port} {key}"))?;
        match answer.get("serve").and_then(|v| v.as_str()) {
            Some("ok") => Ok(()),
            _ => Err(format!(
                "the Tailscale helper can't serve the page: {}",
                answer
                    .get("why")
                    .and_then(|v| v.as_str())
                    .unwrap_or("no reason given")
            )),
        }
    }

    /// Stops answering on port 80; the helper itself runs on.
    pub fn stop_serving(&mut self) -> Result<(), String> {
        self.command("stop").map(|_| ())
    }

    /// Sends one command line and waits up to 10 s for its answer line.
    fn command(&mut self, line: &str) -> Result<serde_json::Value, String> {
        use std::io::Write;
        while self.answers.try_recv().is_ok() {} // an answer that came after its wait ran out
        let stdin = self
            .stdin
            .as_mut()
            .ok_or("the Tailscale helper is ending")?;
        writeln!(stdin, "{line}")
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("the Tailscale helper isn't listening: {e}"))?;
        let answer = self
            .answers
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "the Tailscale helper didn't answer".to_string())?;
        serde_json::from_str(&answer)
            .map_err(|_| "the Tailscale helper's answer is unreadable".into())
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for TailnetProcess {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Talks to a running helper; cheap to clone, so no lock is held across an `await`.
#[derive(Clone)]
pub struct TailnetHandle {
    addr: SocketAddr,
    proxy_cred: String,
    localapi_cred: String,
    client: reqwest::Client,
}

impl fmt::Debug for TailnetHandle {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("TailnetHandle")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl TailnetHandle {
    pub fn new(addr: SocketAddr, proxy_cred: String, localapi_cred: String) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy() // 127.0.0.1 only, never through a system proxy
            // No kept connections: each ask runs on its own runtime, and a connection kept from
            // one that isn't running hangs the next ask until the timeout.
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            addr,
            proxy_cred,
            localapi_cred,
            client,
        }
    }

    fn localapi(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("http://{}/localapi/v0/{path}", self.addr))
            .header("Sec-Tailscale", "localapi")
            .basic_auth("", Some(&self.localapi_cred))
    }

    pub async fn status(&self) -> Result<TailnetStatus, String> {
        let resp = self
            .localapi(reqwest::Method::GET, "status")
            .send()
            .await
            .map_err(|e| format!("Tailscale status: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("Tailscale status: HTTP {}", resp.status()));
        }
        let body = resp
            .text()
            .await
            .map_err(|e| format!("Tailscale status: {}", e.without_url()))?;
        parse_status(&body)
    }

    /// A TCP connection to a tailnet address through the helper's proxy.
    pub async fn connect(
        &self,
        ip: IpAddr,
        port: u16,
    ) -> Result<Box<dyn idevice::ReadWrite>, String> {
        let target = SocketAddr::new(ip, port);
        let st = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_socks::tcp::Socks5Stream::connect_with_password(
                self.addr,
                target,
                "tsnet",
                &self.proxy_cred,
            ),
        )
        .await
        .map_err(|_| format!("{target}: no answer through Tailscale in 15 s"))?
        .map_err(|e| format!("{target} through Tailscale: {e}"))?;
        Ok(Box::new(st.into_inner()))
    }

    pub async fn logout(&self) -> Result<(), String> {
        self.post("logout", "Tailscale sign-out").await
    }

    /// Starts a new sign-in (a key running out, or signed out): a fresh login link in the status.
    pub async fn login_again(&self) -> Result<(), String> {
        self.post("login-interactive", "Tailscale sign-in").await
    }

    async fn post(&self, path: &str, what: &str) -> Result<(), String> {
        let resp = self
            .localapi(reqwest::Method::POST, path)
            .send()
            .await
            .map_err(|e| format!("{what}: {}", e.without_url()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("{what}: HTTP {}", resp.status()))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BackendState {
    NeedsLogin,
    Starting,
    Running,
    Stopped,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// Its Tailscale name: the first part of its address name (`ipad148` in `ipad148.<tailnet>.ts.net`).
    /// iOS devices report "localhost" as their own host name, so that isn't used.
    pub name: String,
    pub os: String,
    pub ips: Vec<IpAddr>,
    pub online: bool,
    pub key_expiry: Option<DateTime<Utc>>,
    /// A direct connection now (not through a Tailscale relay).
    pub direct: bool,
}

#[derive(Clone, PartialEq)]
pub struct TailnetStatus {
    pub state: BackendState,
    pub auth_url: Option<String>,
    pub self_name: String,
    /// This computer's own tailnet addresses and its full MagicDNS name (no final dot): the phone
    /// page's address. Never logged.
    pub self_ips: Vec<IpAddr>,
    pub self_dns: String,
    pub key_expiry: Option<DateTime<Utc>>,
    pub peers: Vec<Peer>,
}

impl fmt::Debug for TailnetStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("TailnetStatus")
            .field("state", &self.state)
            .field("auth_url", &self.auth_url.as_ref().map(|_| "<hidden>"))
            .field("self_name", &self.self_name)
            .field("key_expiry", &self.key_expiry)
            .field("peers", &self.peers)
            .finish()
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct RawNode {
    #[serde(default, deserialize_with = "null_as_default")]
    host_name: String,
    #[serde(default, rename = "DNSName", deserialize_with = "null_as_default")]
    dns_name: String,
    #[serde(default, rename = "OS", deserialize_with = "null_as_default")]
    os: String,
    #[serde(default, rename = "TailscaleIPs", deserialize_with = "null_as_default")]
    tailscale_ips: Vec<IpAddr>,
    #[serde(default, deserialize_with = "null_as_default")]
    online: bool,
    #[serde(default)]
    key_expiry: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "null_as_default")]
    cur_addr: String,
}

impl RawNode {
    fn name(&self) -> String {
        match self.dns_name.split('.').next() {
            Some(first) if !first.is_empty() => first.to_string(),
            _ => self.host_name.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default, deserialize_with = "null_as_default")]
    backend_state: String,
    #[serde(default, rename = "AuthURL", deserialize_with = "null_as_default")]
    auth_url: String,
    #[serde(default, rename = "Self")]
    me: Option<RawNode>,
    #[serde(default)]
    peer: Option<std::collections::HashMap<String, RawNode>>,
}

/// Go writes an empty list, map or field as null (Tailscale's status before the first sign-in): read it as empty.
fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Reads `/localapi/v0/status`. Only what Sidelight uses is kept (the account's email isn't).
pub fn parse_status(json: &str) -> Result<TailnetStatus, String> {
    let raw: RawStatus =
        serde_json::from_str(json).map_err(|e| format!("Tailscale status unreadable: {e}"))?;
    let state = match raw.backend_state.as_str() {
        "NeedsLogin" => BackendState::NeedsLogin,
        "Starting" => BackendState::Starting,
        "Running" => BackendState::Running,
        "Stopped" => BackendState::Stopped,
        other => BackendState::Other(other.to_string()),
    };
    let me = raw.me.unwrap_or_default();
    let mut peers: Vec<Peer> = raw
        .peer
        .unwrap_or_default()
        .into_values()
        .map(|p| Peer {
            name: p.name(),
            os: p.os,
            ips: p.tailscale_ips,
            online: p.online,
            key_expiry: p.key_expiry,
            direct: !p.cur_addr.is_empty(),
        })
        .collect();
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(TailnetStatus {
        state,
        auth_url: Some(raw.auth_url).filter(|u| !u.is_empty()),
        self_name: me.name(),
        self_ips: me.tailscale_ips.clone(),
        self_dns: me.dns_name.trim_end_matches('.').to_string(),
        key_expiry: me.key_expiry,
        peers,
    })
}

/// The helper beside Sidelight's own program (`Sidelight.app/Contents/MacOS/`, or beside `Sidelight.exe`).
/// Test builds (made with SIDELIGHT_TEST_SWITCHES) honour SIDELIGHT_TAILNET_HELPER.
pub fn helper_path() -> PathBuf {
    if option_env!("SIDELIGHT_TEST_SWITCHES").is_some()
        && let Some(p) = std::env::var_os("SIDELIGHT_TAILNET_HELPER")
    {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) {
        "sidelight-tailnet.exe"
    } else {
        "sidelight-tailnet"
    };
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}
#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("testdata/status.json");

    #[test]
    fn parse_status_reads_fixture() {
        let st = parse_status(FIXTURE).unwrap();
        assert_eq!(st.state, BackendState::Running);
        assert_eq!(st.auth_url, None);
        assert_eq!(st.self_name, "sidelight-macbook");
        assert_eq!(st.self_ips[0], "100.64.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(st.self_dns, "sidelight-macbook.example-tailnet.ts.net");
        assert!(st.key_expiry.is_some());
        let ipad = st.peers.iter().find(|p| p.name == "ipad148").unwrap();
        assert_eq!(ipad.os, "iOS");
        assert!(ipad.ips.contains(&"100.64.0.2".parse().unwrap()));
        assert!(ipad.online);
        assert!(ipad.direct);
        let iphone = st.peers.iter().find(|p| p.name == "iphone183").unwrap();
        assert!(!iphone.direct);
        assert!(iphone.key_expiry.is_some());
    }

    #[test]
    fn parse_status_needs_login() {
        let st = parse_status(
            r#"{"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/abc123","Self":{"HostName":"x"}}"#,
        )
        .unwrap();
        assert_eq!(st.state, BackendState::NeedsLogin);
        assert_eq!(
            st.auth_url.as_deref(),
            Some("https://login.tailscale.com/a/abc123")
        );
        assert!(st.peers.is_empty());
    }

    /// Before the first sign-in, Go writes empty lists and maps as null, not [] (seen in use).
    #[test]
    fn parse_status_reads_nulls_before_sign_in() {
        let st = parse_status(
            r#"{"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/abc123","TailscaleIPs":null,
                "Self":{"HostName":"sidelight-x","DNSName":"","OS":"macOS","TailscaleIPs":null,"Online":false,
                        "KeyExpiry":null,"CurAddr":""},
                "Peer":{"k":{"HostName":null,"DNSName":null,"OS":null,"TailscaleIPs":null,"Online":null,"CurAddr":null}},
                "User":null,"Health":null}"#,
        )
        .unwrap();
        assert_eq!(st.state, BackendState::NeedsLogin);
        assert_eq!(st.self_name, "sidelight-x");
        assert_eq!(st.peers.len(), 1);
        assert!(st.peers[0].ips.is_empty() && !st.peers[0].online && !st.peers[0].direct);
    }

    /// A connection kept from a runtime that is still there but not running (a refresh pass busy
    /// elsewhere) hung Settings' next ask for the whole 10 s ("error sending request"). Every ask
    /// must work from whichever runtime makes it.
    #[test]
    fn status_from_a_second_runtime_while_the_first_is_idle() {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut reader = std::io::BufReader::new(conn.try_clone().unwrap());
                    let mut conn = conn;
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            let body = r#"{"BackendState":"NeedsLogin"}"#;
                            let reply = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            if conn.write_all(reply.as_bytes()).is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        let handle = TailnetHandle::new(addr, "p".into(), "a".into());
        let first = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert!(first.block_on(handle.status()).is_ok());
        let second = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = Instant::now();
        let st = second.block_on(handle.status());
        assert!(st.is_ok(), "{st:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        drop(first);
    }

    /// The real helper (`SIDELIGHT_TAILNET_HELPER`), signed out on a scratch state folder: `serve`
    /// and `stop` are answered, a second `serve` replaces the first, and it keeps running.
    #[test]
    #[ignore]
    fn helper_serves_and_stops() {
        let helper = std::env::var("SIDELIGHT_TAILNET_HELPER").expect("SIDELIGHT_TAILNET_HELPER");
        let state = std::env::temp_dir().join(format!("sidelight-serve-{}", std::process::id()));
        let mut p = TailnetProcess::start(helper.as_ref(), &state, "sidelight-test").unwrap();
        for _ in 0..2 {
            let t = Instant::now();
            let served = p.serve(9, "k3y");
            assert!(t.elapsed() < Duration::from_secs(10), "{served:?}");
            assert!(served.is_ok(), "{served:?}");
        }
        assert!(p.stop_serving().is_ok());
        assert!(p.is_running());
        let again = p.serve(9, "k3y"); // switched on again after off
        assert!(again.is_ok(), "{again:?}");
        drop(p);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// A search for a phone's door is refused thousands of times: one left waiting by each would use up the
    /// computer's ports.
    #[tokio::test]
    async fn a_refused_connection_leaves_nothing_waiting() {
        use std::io::ErrorKind;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let handle = TailnetHandle::new(proxy.local_addr().unwrap(), "p".into(), "a".into());
        let refusing = async {
            let mut buf = [0u8; 64];
            let mut stream = proxy.accept().await.unwrap().0;
            for answer in [&[5, 2][..], &[1, 0], &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]] {
                assert!(stream.read(&mut buf).await.unwrap() > 0);
                stream.write_all(answer).await.unwrap();
            }
            stream.shutdown().await.unwrap(); // the helper closes first
            stream.read(&mut buf).await
        };
        let phone = "100.64.0.1".parse().unwrap();
        let (refused, ended) = tokio::join!(handle.connect(phone, 49152), refusing);
        assert!(refused.is_err());
        let ended = ended.unwrap_err().kind(); // `Ok(0)` is a close that waits
        assert!(matches!(
            ended,
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
        ));
    }

    #[test]
    fn debug_print_hides_secrets() {
        let handle = TailnetHandle::new(
            "127.0.0.1:5555".parse().unwrap(),
            "proxysecret0123".into(),
            "apisecret4567".into(),
        );
        let mut st = parse_status(FIXTURE).unwrap();
        st.auth_url = Some("https://login.tailscale.com/a/abc123".into());
        for printed in [format!("{handle:?}"), format!("{st:?}")] {
            assert!(!printed.contains("100.64.0.1"), "{printed}");
            assert!(!printed.contains("proxysecret0123"), "{printed}");
            assert!(!printed.contains("apisecret4567"), "{printed}");
            assert!(!printed.contains("login.tailscale.com"), "{printed}");
            assert!(!printed.contains('@'), "{printed}");
        }
    }
}
