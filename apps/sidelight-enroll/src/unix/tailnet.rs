//! Connect through the dedicated server helper. The trial also requires
//! host egress to the target IP to be blocked outside the helper's netstack.
//! Where the deployment runs Tailscale itself, `external` is the way instead, and the helper never starts.
mod external;
mod network;

#[cfg(test)]
pub(super) use external::tests::proxy;
pub(super) use external::{MANAGED, MISCONFIGURED, UNAVAILABLE};
pub(super) use network::Network;

use super::{Result, state};
use idevice::ReadWrite;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::Path,
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
    time::{Instant, sleep},
};

pub(super) const HELPER: &str = "could not start the dedicated sidelight-tailnet helper";
pub(super) const STATUS: &str = "could not verify Tailscale status";
pub(super) const OWNER: &str = "expected distinct untagged devices under the same Tailscale user";
pub(super) const CHANGED: &str =
    "the linked Tailscale server or owner changed, stop for owner approval";
pub(super) const UNLINKED: &str = "expected private linked server state, stop and check enrollment";
pub(super) const SIGN_IN: &str = "server node requires sign-in";
pub(super) const NOT_APPROVED: &str =
    "approve the new server in the Tailscale admin console, then link again";
pub(super) const ADDRESS: &str = "unexpected Tailscale sign-in address";
pub(super) const ABSENT: &str = "Device address absent from the tailnet";
pub(super) const OFFLINE: &str = "Device is offline";
const APPROVAL: &str = "approved-server.json";
const HELPER_STATE: &str = "tailscaled.state";
/// How long the server's own node has to start.
const START: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });

#[derive(Deserialize)]
struct Hello {
    addr: SocketAddr,
    proxy_cred: String,
    localapi_cred: String,
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "UserID")]
    owner: u64,
    #[serde(rename = "Tags")]
    tags: Option<Vec<String>>,
    #[serde(rename = "TailscaleIPs")]
    addresses: Option<Vec<IpAddr>>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "Active", default)]
    active: bool,
    #[serde(rename = "CurAddr", default)]
    direct: String,
    #[serde(rename = "Relay", default)]
    relay: String,
    #[serde(rename = "PeerRelay", default)]
    peer_relay: String,
}

impl Node {
    fn untagged(&self) -> bool {
        !self.id.is_empty() && self.owner != 0 && self.tags.as_ref().is_none_or(Vec::is_empty)
    }
    fn has(&self, addr: IpAddr) -> bool {
        self.addresses
            .as_ref()
            .is_some_and(|ips| ips.contains(&addr))
    }
}

// Before sign-in, even fields on Self can be null or absent. Require the
// full node schema only for a running backend.
#[derive(Deserialize)]
#[serde(tag = "BackendState")]
enum Snapshot {
    NoState,
    Starting,
    /// Signed in, in a tailnet whose admin approves each new device.
    NeedsMachineAuth,
    NeedsLogin {
        #[serde(rename = "AuthURL")]
        auth_url: Option<String>,
    },
    Running(Status),
}

#[derive(Deserialize)]
struct Status {
    #[serde(rename = "Self")]
    me: Option<Node>,
    #[serde(rename = "Peer")]
    peers: Option<HashMap<String, Node>>,
}

impl Status {
    fn server(&self) -> Result<&Node> {
        self.me.as_ref().filter(|n| n.untagged()).ok_or(OWNER)
    }

    fn target(&self, address: IpAddr) -> Result<&Node> {
        let me = self.server()?;
        let mut matches = self
            .peers
            .iter()
            .flat_map(|p| p.values())
            .filter(|p| p.has(address));
        let peer = matches.next().ok_or(ABSENT)?;
        if matches.next().is_some()
            || me.has(address)
            || !peer.untagged()
            || peer.id == me.id
            || peer.owner != me.owner
        {
            return Err(OWNER);
        }
        if !peer.online {
            return Err(OFFLINE);
        }
        Ok(peer)
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Approval {
    server: String,
    owner: u64,
}

impl Approval {
    fn from_status(status: &Status) -> Result<Self> {
        let me = status.server()?;
        Ok(Self {
            server: me.id.clone(),
            owner: me.owner,
        })
    }

    fn load(dir: &Path) -> Result<Self> {
        let bytes = state::read_private(dir, APPROVAL, 4096).map_err(|_| UNLINKED)?;
        let approved: Self = serde_json::from_slice(&bytes).map_err(|_| UNLINKED)?;
        if approved.server.is_empty() || approved.owner == 0 {
            return Err(UNLINKED);
        }
        Ok(approved)
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| UNLINKED)?;
        state::write_once(dir, APPROVAL, &bytes)
    }

    fn check(&self, status: &Status) -> Result<()> {
        if *self != Self::from_status(status)? {
            return Err(CHANGED);
        }
        Ok(())
    }
}

fn check_helper_state(home: &Path) -> Result<()> {
    // The pinned tsnet FileStore treats a zero-byte file as a new login.
    // Validate that the machine entry is present without decoding its value.
    let bytes = state::read_private(home, HELPER_STATE, 8 * 1024 * 1024).map_err(|_| UNLINKED)?;
    #[derive(Deserialize)]
    struct Stored<'a> {
        #[serde(rename = "_machinekey")]
        machine: &'a str,
    }
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| UNLINKED)?;
    if stored.machine.is_empty() {
        return Err(UNLINKED);
    }
    Ok(())
}

/// Tailscale's own sign-in page and no other place.
fn login_page(url: &str) -> bool {
    url.starts_with("https://login.tailscale.com/")
        && url.len() <= 512
        && url
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b":/.-_~%?=&+".contains(&c))
}

fn isolated_command(exe: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_clear().env("HOME", home);
    cmd
}

/// Gives the sign-in page's address to the person who asked.
type Show<'a> = &'a dyn Fn(&str) -> Result<()>;

pub struct Helper {
    child: Child,
    hello: Hello,
    client: reqwest::Client,
}

impl Helper {
    async fn start(dir: &Path, linking: bool) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        state::directory(dir)?;
        let home = dir.join("tailnet");
        if linking && !home.try_exists().map_err(|_| HELPER)? {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&home)
                .map_err(|_| HELPER)?;
        }
        state::directory(&home)?;
        match home.join(HELPER_STATE).symlink_metadata() {
            Ok(_) => check_helper_state(&home)?,
            Err(e) if linking && e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(UNLINKED),
        }
        let exe = std::env::current_exe()
            .map_err(|_| HELPER)?
            .with_file_name("sidelight-tailnet");
        let mut child = isolated_command(&exe, &home)
            .args(["--hostname", "sidelight-enrollment", "--state"])
            .arg(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| HELPER)?;
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().ok_or(HELPER)?.take(4096));
        let read = tokio::time::timeout(START, out.read_line(&mut line)).await;
        read.map_err(|_| HELPER)?.map_err(|_| HELPER)?;
        let hello: Hello = serde_json::from_str(&line).map_err(|_| HELPER)?;
        if !hello.addr.ip().is_loopback()
            || hello.localapi_cred.is_empty()
            || hello.proxy_cred.is_empty()
        {
            return Err(HELPER);
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| HELPER)?;
        Ok(Self {
            child,
            hello,
            client,
        })
    }

    async fn stop(mut self) -> Result<()> {
        // EOF is the helper's normal shutdown path. kill_on_drop covers cancellation.
        drop(self.child.stdin.take());
        match tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            _ => Err("helper did not shut down cleanly"),
        }
    }

    async fn status(&self) -> Result<Snapshot> {
        self.client
            .get(format!("http://{}/localapi/v0/status", self.hello.addr))
            .header("Sec-Tailscale", "localapi")
            .basic_auth("", Some(&self.hello.localapi_cred))
            .send()
            .await
            .map_err(|_| STATUS)?
            .error_for_status()
            .map_err(|_| STATUS)?
            .json()
            .await
            .map_err(|_| STATUS)
    }

    /// Waits for the node to run. Where it needs a sign-in, `show` is given the page for it, once; none: it fails.
    async fn ready(&self, show: Option<Show<'_>>) -> Result<Status> {
        let mut shown = false;
        let mut starting = Instant::now();
        loop {
            match self.status().await? {
                Snapshot::Running(status) => {
                    status.server()?;
                    return Ok(status);
                }
                // Without the internet it stays there, and every other device's jobs would wait for it.
                Snapshot::NoState | Snapshot::Starting if starting.elapsed() > START => {
                    return Err(STATUS);
                }
                Snapshot::NoState | Snapshot::Starting => (),
                Snapshot::NeedsMachineAuth => return Err(NOT_APPROVED),
                Snapshot::NeedsLogin { auth_url } => {
                    let show = show.ok_or(SIGN_IN)?;
                    starting = Instant::now(); // a person takes as long as they need
                    if !shown && let Some(url) = auth_url.as_deref().filter(|u| !u.is_empty()) {
                        if !login_page(url) {
                            return Err(ADDRESS);
                        }
                        show(url)?;
                        shown = true;
                    }
                }
            }
            sleep(Duration::from_millis(500)).await;
        }
    }
}

/// `show` is given the page to sign in on, for the device owner alone.
pub async fn link(dir: &Path, show: impl Fn(&str) -> Result<()>) -> Result<()> {
    if Network::current().map_err(|_| MISCONFIGURED)?.is_some() {
        return Err(MANAGED);
    }
    state::load(dir)?;
    let existing = match dir.join(APPROVAL).symlink_metadata() {
        Ok(_) => Some(Approval::load(dir)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => return Err(UNLINKED),
    };
    let helper = Helper::start(dir, existing.is_none()).await?;
    let status = helper.ready(Some(&show)).await?;
    helper.stop().await?;
    check_helper_state(&dir.join("tailnet"))?;
    if let Some(approved) = existing {
        approved.check(&status)?;
    } else {
        Approval::from_status(&status)?.save(dir)?;
    }
    println!("Dedicated untagged server node linked.");
    Ok(())
}

/// The way to one device, through the server's own node or the deployment's.
pub enum Route {
    Linked(Box<Linked>),
    External(external::Route),
}

impl Route {
    pub async fn open(dir: &Path, address: IpAddr) -> Result<Self> {
        Ok(match Network::current().map_err(|_| MISCONFIGURED)? {
            None => Self::Linked(Box::new(Linked::open(dir, address).await?)),
            Some(network) => Self::External(external::Route::open(network, address).await?),
        })
    }

    pub async fn connect(&self, port: u16) -> Result<Box<dyn ReadWrite>> {
        match self {
            Self::Linked(route) => route.connect(port).await,
            Self::External(route) => route.connect(port).await,
        }
    }

    pub fn failure(&self) -> Option<&'static str> {
        match self {
            Self::Linked(route) => route.failure(),
            Self::External(_) => None,
        }
    }

    /// How the device is reached now. Nothing tells whether the deployment's node goes direct, so its way has a name
    /// of its own.
    pub async fn check(&self) -> Result<&'static str> {
        match self {
            Self::Linked(route) => route.check().await,
            Self::External(_) => Ok("external"),
        }
    }

    /// `check`, given a few seconds to go direct again: a link nothing went through for a while says nothing, and one
    /// to a device that dozed goes through a relay at first. Ask right after using it.
    pub async fn settled(&self) -> Result<&'static str> {
        settled(|| self.check()).await
    }

    pub async fn stop(self) -> Result<()> {
        match self {
            Self::Linked(route) => route.stop().await,
            Self::External(_) => Ok(()),
        }
    }
}

async fn settled(check: impl AsyncFn() -> Result<&'static str>) -> Result<&'static str> {
    let mut way = check().await?;
    for _ in 0..10 {
        if matches!(way, "direct" | "external") {
            break;
        }
        sleep(Duration::from_secs(1)).await;
        way = check().await?;
    }
    Ok(way)
}

pub struct Linked {
    helper: Helper,
    address: IpAddr,
    peer_id: String,
    approved: Approval,
    failed: OnceLock<&'static str>,
}

impl Linked {
    async fn open(dir: &Path, address: IpAddr) -> Result<Self> {
        let approved = Approval::load(dir)?;
        let helper = Helper::start(dir, false).await?;
        let status = helper.ready(None).await?;
        approved.check(&status)?;
        let peer = status.target(address)?;
        Ok(Self {
            helper,
            address,
            peer_id: peer.id.clone(),
            approved,
            failed: OnceLock::new(),
        })
    }

    async fn connect(&self, port: u16) -> Result<Box<dyn ReadWrite>> {
        self.check().await?;
        let hello = &self.helper.hello;
        let stream = tokio_socks::tcp::Socks5Stream::connect_with_password(
            hello.addr,
            SocketAddr::new(self.address, port),
            "tsnet",
            &hello.proxy_cred,
        )
        .await
        .map_err(|_| "tailnet connection failed")?;
        self.check().await?;
        Ok(Box::new(stream.into_inner()))
    }

    fn failure(&self) -> Option<&'static str> {
        self.failed.get().copied()
    }

    async fn check(&self) -> Result<&'static str> {
        // Discovery attempts several ports concurrently. Once a peer or
        // approval check fails, no later attempt can re-enable this probe.
        if let Some(reason) = self.failed.get() {
            return Err(reason);
        }
        let result = self.current().await;
        if let Err(reason) = result {
            let _ = self.failed.set(reason);
        }
        self.failed.get().map_or(result, |reason| Err(reason))
    }

    async fn current(&self) -> Result<&'static str> {
        let Snapshot::Running(status) = self.helper.status().await? else {
            return Err(STATUS);
        };
        self.approved.check(&status)?;
        let peer = status.target(self.address)?;
        if peer.id != self.peer_id {
            return Err(OWNER);
        }
        Ok(if !peer.active {
            "unknown"
        } else if !peer.direct.is_empty() {
            "direct"
        } else if !peer.peer_relay.is_empty() || !peer.relay.is_empty() {
            "relayed"
        } else {
            "unknown"
        })
    }

    async fn stop(self) -> Result<()> {
        self.helper.stop().await
    }
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn before_login_incomplete_nodes_are_expected_but_cannot_be_used() {
        for mut value in [
            json!({"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/example",
                "Self":{"HostName":"x"}}),
            json!({"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/example",
                "Self":{"HostName":"sidelight-x","TailscaleIPs":null,"Online":false},
                "Peer":{"k":{"HostName":null,"TailscaleIPs":null,"Online":null,"CurAddr":null}},
                "User":null,"Health":null}),
        ] {
            assert!(matches!(
                serde_json::from_value(value.clone()),
                Ok(Snapshot::NeedsLogin { auth_url: Some(_) })
            ));
            value["BackendState"] = json!("Running");
            assert!(serde_json::from_value::<Snapshot>(value).is_err());
        }
    }

    #[test]
    fn server_and_owner_must_match_after_restart() {
        let status = |id: &str, owner: u64| {
            serde_json::from_value::<Status>(json!({
                "Self":{"ID":id,"UserID":owner},
                "Peer":{"k":{"ID":"peer","UserID":owner,"Online":true,"TailscaleIPs":["100.70.0.2"]}}
            })).unwrap()
        };
        let original = status("a", 42);
        if std::env::var_os("SL_APPROVAL_CHILD").is_some() {
            let approved = Approval::load(Path::new(".")).unwrap();
            approved.check(&original).unwrap();
            for changed in [status("b", 42), status("a", 77)] {
                assert!(changed.target("100.70.0.2".parse().unwrap()).is_ok());
                assert_eq!(approved.check(&changed), Err(CHANGED));
            }
            return;
        }
        let dir = scratch().unwrap();
        let approval = Approval::from_status(&original).unwrap();
        approval.save(dir.path()).unwrap();
        assert!(approval.save(dir.path()).is_err());
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("SL_APPROVAL_CHILD", "1")
            .current_dir(dir.path())
            .args([
                "--exact",
                "unix::tailnet::tests::server_and_owner_must_match_after_restart",
            ])
            .output()
            .unwrap();
        assert!(child.status.success());
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }

    #[test]
    fn require_private_nonempty_single_link_helper_state() {
        let dir = scratch().unwrap();
        let home = dir.path();
        let path = home.join(HELPER_STATE);
        assert!(check_helper_state(home).is_err());
        state::write_once(home, HELPER_STATE, &[]).unwrap();
        assert!(check_helper_state(home).is_err());
        fs::write(&path, "{}").unwrap();
        assert!(check_helper_state(home).is_err());
        fs::write(&path, br#"{"_machinekey":"placeholder"}"#).unwrap();
        check_helper_state(home).unwrap();
        let alias = home.join("alias");
        fs::hard_link(&path, &alias).unwrap();
        assert!(check_helper_state(home).is_err());
        fs::remove_file(alias).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(check_helper_state(home).is_err());
    }

    #[tokio::test]
    async fn helper_inherits_only_its_dedicated_home() {
        let child = isolated_command(Path::new("/usr/bin/env"), Path::new("/trial"))
            .output()
            .await
            .unwrap();
        assert!(child.status.success());
        assert!(child.stdout == b"HOME=/trial\n");
    }

    /// What `ready` says and shows for these statuses in turn.
    async fn signing_in(statuses: &[serde_json::Value], show: bool) -> (Result<()>, Vec<String>) {
        use tokio::{io::AsyncWriteExt, net::TcpListener};
        let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = api.local_addr().unwrap();
        let answers = async {
            for status in statuses {
                let (mut socket, _) = api.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                let body = status.to_string();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", body.len());
                let answer = format!("{head}Connection: close\r\n\r\n{body}");
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            std::future::pending::<()>().await
        };
        let helper = Helper {
            child: Command::new("/usr/bin/true").spawn().unwrap(),
            hello: Hello {
                addr,
                proxy_cred: "test".into(),
                localapi_cred: "test".into(),
            },
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
        };
        let shown = std::cell::RefCell::new(Vec::new());
        let keep = |url: &str| {
            shown.borrow_mut().push(url.to_owned());
            Ok(())
        };
        let ready = tokio::select! {
            ready = helper.ready(show.then_some(&keep)) => ready.map(|_| ()),
            _ = answers => unreachable!(),
        };
        (ready, shown.into_inner())
    }

    #[tokio::test]
    async fn the_sign_in_page_is_shown_once_and_only_tailscales() {
        let page = "https://login.tailscale.com/a/example";
        let login = |url: &str| json!({"BackendState":"NeedsLogin","AuthURL":url});
        let running = json!({"BackendState":"Running","Self":{"ID":"a","UserID":42}});
        let statuses = [login(""), login(page), login(page), running];
        let shown = signing_in(&statuses, true).await;
        assert_eq!(shown, (Ok(()), vec![page.to_owned()]));
        assert_eq!(signing_in(&statuses, false).await, (Err(SIGN_IN), vec![]));
        for url in [
            "http://login.tailscale.com/a/example",
            "https://login.tailscale.com.example/a",
            "https://login.tailscale.com@example.com/a",
            "https://login.tailscale.com/a\"onclick",
            "https://example.com/a",
        ] {
            assert_eq!(
                signing_in(&[login(url)], true).await,
                (Err(ADDRESS), vec![])
            );
        }
        let unapproved = json!({"BackendState":"NeedsMachineAuth","Self":{"ID":"a","UserID":42}});
        let asked = signing_in(&[unapproved], true).await;
        assert_eq!(asked, (Err(NOT_APPROVED), vec![]));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_link_has_time_to_go_direct_again() {
        for (ways, expected) in [
            (&["direct"][..], "direct"),
            (&["unknown", "relayed", "direct"], "direct"),
            (&["external"], "external"),
            (&["unknown", "relayed"], "relayed"),
        ] {
            let asked = std::cell::Cell::new(0);
            let check = async || {
                let way = ways[asked.get().min(ways.len() - 1)];
                asked.set(asked.get() + 1);
                Ok(way)
            };
            assert_eq!(settled(check).await, Ok(expected));
        }
        assert_eq!(settled(async || Err(OWNER)).await, Err(OWNER));
    }

    #[tokio::test]
    async fn a_node_that_never_starts_gives_up() {
        let starting = json!({"BackendState":"Starting"});
        let statuses = vec![starting; 10];
        assert_eq!(signing_in(&statuses, false).await, (Err(STATUS), vec![]));
    }

    #[tokio::test]
    async fn a_vanished_peer_prevents_a_second_dial() {
        use tokio::{io::AsyncWriteExt, net::TcpListener};
        let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = api.local_addr().unwrap();
        let responses = async {
            for present in [true, false] {
                let (mut socket, _) = api.accept().await.unwrap();
                let mut request = [0; 1024];
                let mut n = 0;
                while !request[..n].ends_with(b"\r\n\r\n") {
                    let read = socket.read(&mut request[n..]).await.unwrap();
                    assert!(read > 0);
                    n += read;
                }
                assert!(request[..n].starts_with(b"GET /localapi/v0/status "));
                let mut status = json!({"BackendState":"Running","Self":{"ID":"a","UserID":42}});
                if present {
                    status["Peer"] = json!({"k":{"ID":"peer","UserID":42,"Online":true,
                        "TailscaleIPs":["100.70.0.2"]}});
                }
                let body = status.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        };
        let route = Linked {
            helper: Helper {
                child: Command::new("/usr/bin/true").spawn().unwrap(),
                hello: Hello {
                    addr,
                    proxy_cred: "test".into(),
                    localapi_cred: "test".into(),
                },
                client: reqwest::Client::builder().no_proxy().build().unwrap(),
            },
            address: "100.70.0.2".parse().unwrap(),
            peer_id: "peer".into(),
            approved: Approval {
                server: "a".into(),
                owner: 42,
            },
            failed: OnceLock::new(),
        };
        let checks = async {
            route.check().await.unwrap();
            for _ in 0..2 {
                assert!(matches!(
                    route.connect(1).await,
                    Err("Device address absent from the tailnet")
                ));
            }
            route.stop().await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(responses, checks);
        })
        .await
        .unwrap();
    }

    #[test]
    fn only_a_distinct_online_untagged_peer_with_one_owner_is_allowed() {
        let ip = "100.70.0.2".parse().unwrap();
        let status = json!({"BackendState":"Running",
            "Self":{"ID":"a","UserID":42,"TailscaleIPs":["100.70.0.1"]},
            "Peer":{"b":{"ID":"b","UserID":42,"Online":true,"TailscaleIPs":["100.70.0.2"]}}});
        let allowed = |s| {
            serde_json::from_value::<Status>(s)
                .unwrap()
                .target(ip)
                .is_ok()
        };
        assert!(allowed(status.clone()));
        for (field, value) in [
            ("ID", json!("a")),
            ("UserID", json!(77)),
            ("Online", json!(false)),
            ("Tags", json!(["tag:test"])),
            ("TailscaleIPs", json!(null)),
        ] {
            let mut bad = status.clone();
            bad["Peer"]["b"][field] = value;
            assert!(!allowed(bad));
        }
        let mut tagged = status.clone();
        tagged["Self"]["Tags"] = json!(["tag:test"]);
        assert!(!allowed(tagged));
        let mut ambiguous = status.clone();
        ambiguous["Peer"]["c"] = status["Peer"]["b"].clone();
        assert!(!allowed(ambiguous));
    }
}
