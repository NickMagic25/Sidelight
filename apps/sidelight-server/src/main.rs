//! HTTP API and single, persistent job scheduler for Sidelight.
mod assets;
mod auth;
#[path = "../../../crates/sidelight_utils/src/bundle_id.rs"]
mod bundle_id;
mod catalog;
mod control;
#[path = "../../../crates/sidelight_utils/src/device_words.rs"]
mod device_words;
mod devices;
// Parse the deployment's routing contract identically in both binaries.
#[path = "../../sidelight-enroll/src/unix/tailnet/network.rs"]
mod network;
mod ops;
mod sources;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use bundle_id::valid_bundle_id;
use futures::StreamExt;
use serde_json::json;
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{Mutex, Semaphore},
};

type Shared = Arc<AppState>;

struct AppState {
    data: PathBuf,
    state: PathBuf,
    /// Holds `tmp` and `exports`, which a restart may lose. The state folder, unless set.
    scratch: PathBuf,
    network: Option<network::Network>,
    catalog: catalog::Catalog,
    sources: sources::Sources,
    control: control::Control,
    // The gate serializes durable metadata changes, never a device transfer.
    gate: Mutex<()>,
    // The desktop signer and sign-in helper share account and key state.
    worker: Arc<Semaphore>,
    /// A finished job's result can't be saved yet.
    unsaved: std::sync::atomic::AtomicBool,
    mounted: assets::mounted::Mounted,
    stop: tokio::sync::watch::Sender<bool>,
}

impl AppState {
    fn routes_device(&self, address: &str) -> bool {
        let Ok(ip) = address.parse() else {
            return false;
        };
        network::device_address(ip)
            && match &self.network {
                Some(network::Network::Services(map)) => map.contains_key(&ip),
                Some(network::Network::Socks5(_)) | None => true,
            }
    }
}

fn problem(status: u16, code: &str, message: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({"error":{"code":code,"message":message}})),
    )
        .into_response()
}
fn storage_error() -> Response {
    problem(
        503,
        "storage_unavailable",
        "The server couldn’t save or read its files. Check that its storage isn’t full, then try again.",
    )
}
fn unsaved(error: impl Into<anyhow::Error>) -> Response {
    no_space(&error.into()).unwrap_or_else(storage_error)
}
fn is_full(error: &anyhow::Error) -> bool {
    use std::io::{Error, ErrorKind::*};
    let mut causes = error.chain().filter_map(|e| e.downcast_ref::<Error>());
    causes.any(|e| matches!(e.kind(), StorageFull | QuotaExceeded))
}
fn no_space(error: &anyhow::Error) -> Option<Response> {
    is_full(error).then(|| {
        eprintln!("The server's storage is full.");
        problem(
            507,
            "no_space",
            "The server is out of space. Free some, then try again.",
        )
    })
}
/// A browser shows an answer only once its upload has all been taken. So take what is left before refusing one,
/// unless the server is stopping, it is over any limit, or the sender is still waiting to be told to begin.
async fn take_the_rest(
    State(stop): State<tokio::sync::watch::Sender<bool>>,
    req: Request,
    next: Next,
) -> Response {
    use axum::http::header::{CONTENT_LENGTH, EXPECT};
    let (head, body) = req.into_parts();
    let length = head.headers.get(CONTENT_LENGTH);
    let length = length.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let too_long = length.is_some_and(|n| n > catalog::MAX_IPA);
    let begun = !head.headers.contains_key(EXPECT);
    let body = Arc::new(std::sync::Mutex::new((
        body.into_data_stream().fuse(),
        begun,
    )));
    let shared = body.clone();
    let given = futures::stream::poll_fn(move |cx| {
        let mut body = shared.lock().unwrap();
        body.1 = true;
        body.0.poll_next_unpin(cx)
    });
    let reply = next
        .run(Request::from_parts(head, Body::from_stream(given)))
        .await;
    let answered = reply.status().is_success() || reply.status() == StatusCode::REQUEST_TIMEOUT;
    if answered || too_long || !body.lock().unwrap().1 {
        return reply;
    }
    let mut rest = futures::stream::poll_fn(|cx| body.lock().unwrap().0.poll_next_unpin(cx));
    let take = async {
        let mut left = catalog::MAX_IPA;
        while left > 0
            && let Some(Ok(bytes)) = rest.next().await
        {
            left = left.saturating_sub(bytes.len() as u64);
        }
    };
    let mut stop = stop.subscribe();
    tokio::select! {
        _ = tokio::time::timeout(catalog::TRANSFER_TIMEOUT, take) => (),
        _ = stop.wait_for(|stopping| *stopping) => (),
    }
    reply
}
fn invalid() -> Response {
    problem(
        400,
        "invalid_request",
        "Check the requested action and fields.",
    )
}
fn busy() -> Response {
    problem(
        409,
        "busy",
        "Another action is in progress. Try again when it finishes.",
    )
}
fn random_id() -> String {
    use rand::RngCore;
    let mut bytes = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn enabled(key: &str) -> bool {
    env::var(key).as_deref() == Ok("1")
}
fn helper() -> Command {
    let mut cmd = Command::new("/usr/local/bin/sidelight-enroll");
    cmd.env_clear()
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit()); // only where it stopped, in fixed words
    for key in [
        "PATH",
        "HOME",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "SIDELIGHT_TEAM_ID",
        "SIDELIGHT_ALLOW_WEB_SETUP",
        "SIDELIGHT_ALLOW_DEVICE_WRITES",
        "SIDELIGHT_ALLOW_NEW_CERTIFICATE",
        // The deployment owns the Tailscale identity. Only routing settings
        // are passed along, never an auth key or tailscaled control socket.
        "SIDELIGHT_NETWORK",
        "SIDELIGHT_TAILSCALE_SOCKS5",
        "SIDELIGHT_TAILSCALE_SERVICES",
    ] {
        if let Some(value) = env::var_os(key).filter(|v| !v.is_empty()) {
            cmd.env(key, value);
        }
    }
    cmd
}
fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true);
    saving(path, || Ok(builder.create(path)?))?;
    let info = fs::symlink_metadata(path)?;
    ensure!(info.is_dir(), "expected directory at {}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            info.mode() & 0o077 == 0,
            "expected private directory at {}",
            path.display()
        );
    }
    Ok(())
}
// Older CLI builds used create_dir_all inside the otherwise private
// /state/config volume. Adopt only that owned directory. Open both levels
// without following symlinks and chmod the checked descriptor, never a path.
fn prepare_accounts(state: &Path) -> Result<()> {
    let parent = state.join("config");
    private_dir(&parent)?;
    #[cfg(unix)]
    {
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        };
        let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let config = File::options()
            .read(true)
            .custom_flags(flags)
            .open(&parent)?;
        // SAFETY: geteuid has no preconditions.
        let owner = unsafe { libc::geteuid() };
        let m = config.metadata()?;
        ensure!(
            m.uid() == owner && m.mode() & 0o077 == 0,
            "expected private config directory owned by the server"
        );
        // SAFETY: config stays open and the child is a fixed C string.
        let fd = unsafe {
            libc::openat(
                config.as_raw_fd(),
                c"Sidelight".as_ptr(),
                libc::O_RDONLY | flags,
            )
        };
        if fd >= 0 {
            // SAFETY: openat returned a new descriptor that we own.
            let child = unsafe { File::from_raw_fd(fd) };
            let m = child.metadata()?;
            ensure!(
                m.uid() == owner && m.mode() & 0o022 == 0,
                "refusing shared or unowned account directory"
            );
            if m.mode() & 0o077 != 0 {
                child.set_permissions(fs::Permissions::from_mode(0o700))?;
            }
        } else {
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
    }
    private_dir(&parent.join("Sidelight"))
}

fn folder(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// A disk for everything a restart may lose, so the other volumes can be small.
fn scratch_root() -> Option<PathBuf> {
    folder("SIDELIGHT_SCRATCH_DIR")
}

fn staging_root() -> Option<PathBuf> {
    folder("SIDELIGHT_STAGING_DIR")
}

// The optional working disk may outlive a server crash. Only sweep our own
// private subdirectory, while holding an exclusive lease on it.
fn prepare_staging(root: &Path) -> Result<File> {
    ensure!(
        root.is_absolute() && fs::symlink_metadata(root)?.is_dir(),
        "invalid staging directory"
    );
    let jobs = root.join(".sidelight-jobs");
    private_dir(&jobs)?;
    let lease = lock_volume(&jobs, "server.lock")?;
    for entry in fs::read_dir(jobs)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry.file_name().to_string_lossy().starts_with(".signing-")
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(lease)
}

#[test]
fn staging_recovery_requires_the_lease_and_preserves_other_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let lease = prepare_staging(root).unwrap();
    let jobs = root.join(".sidelight-jobs");
    let stale = jobs.join(".signing-test");
    fs::create_dir(&stale).unwrap();
    fs::create_dir(root.join(".signing-other")).unwrap();
    fs::write(jobs.join("keep"), b"").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root, jobs.join(".signing-link")).unwrap();
    assert!(prepare_staging(root).is_err());
    assert!(stale.exists());
    drop(lease);
    let _lease = prepare_staging(root).unwrap();
    assert!(!stale.exists());
    assert!(jobs.join("keep").is_file());
    assert!(root.join(".signing-other").is_dir());
    #[cfg(unix)]
    assert!(jobs.join(".signing-link").is_symlink());
}

fn lock_volume(root: &Path, name: &str) -> Result<File> {
    // Existing PVC mount points may be owned by root with a shared fsGroup.
    if !root.exists() {
        private_dir(root)?;
    }
    let mut opts = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.create(true).truncate(false).write(true).read(true);
    let path = root.join(name);
    let f = saving(&path, || Ok(opts.open(&path)?))?;
    f.try_lock()
        .context("run only one server per data and device volume")?;
    Ok(f)
}
const SPARE: &str = ".spare";
const SPARE_BYTES: usize = 512 << 10; // more than the longest job list
/// A little room to give up, so the small files that let an owner free some can be saved when storage is full.
fn keep_spare(dir: &Path) -> Result<()> {
    use rand::RngCore;
    if dir.join(SPARE).try_exists()? {
        return Ok(());
    }
    let mut room = vec![0; SPARE_BYTES]; // Random, as storage that compresses would keep next to nothing of zeros.
    rand::rngs::OsRng.fill_bytes(&mut room);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&room)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(SPARE))?;
    Ok(())
}
/// Saves something small, once more if giving up the spare above it makes room.
fn saving<T>(path: &Path, save: impl Fn() -> Result<T>) -> Result<T> {
    let first = save();
    let mut above = path.ancestors().skip(1).take(4);
    if first.as_ref().is_err_and(is_full)
        && above.any(|dir| fs::remove_file(dir.join(SPARE)).is_ok())
    {
        return save();
    }
    first
}
fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    saving(path, || write_json_once(path, value))
}
fn write_json_once(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let parent = path.parent().context("missing parent")?;
    #[cfg(unix)]
    let folder = File::open(parent)?; // before the new file is in place, when it could still fail
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut tmp, value).map_err(std::io::Error::from)?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    folder.sync_all()?;
    Ok(())
}

async fn health(State(s): State<Shared>) -> Response {
    if s.catalog.ready().await && ops::healthy(&s) && devices::available(&s) {
        Json(json!({"status":"ok"})).into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"unavailable"})),
        )
            .into_response()
    }
}
fn routes(s: Shared, token: String) -> Router {
    let stop = s.stop.clone();
    Router::new()
        .route("/healthz", get(health))
        .route(
            "/api/v1/openapi.json",
            get(|| async {
                (
                    [("content-type", "application/json")],
                    include_str!("../openapi.json"),
                )
            }),
        )
        .route("/api/v1/session", get(|| async { StatusCode::NO_CONTENT }))
        .merge(devices::routes())
        .merge(control::routes())
        .merge(assets::routes())
        .merge(catalog::routes())
        .merge(ops::routes())
        .merge(sources::routes())
        .with_state(s)
        .layer(axum::middleware::from_fn_with_state(stop, take_the_rest))
        .layer(axum::middleware::from_fn_with_state(
            Arc::<str>::from(token),
            auth::protect,
        ))
}

async fn shutdown(stop: tokio::sync::watch::Sender<bool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    stop.send_replace(true);
}
fn location(key: &str, default: &str) -> PathBuf {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into())
}

// The Docker sidecar serves HTTPS in this network namespace. Its tailnet
// listener can forward ports to 127.0.0.1, so the API uses a separate loopback.
fn health_address(mut listen: std::net::SocketAddr) -> std::net::SocketAddr {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    if !listen.ip().is_loopback() {
        listen.set_ip(match listen.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    listen
}

#[test]
fn probes_stay_local_and_follow_the_configured_loopback() {
    for (listen, expected) in [
        ("0.0.0.0:8080", "127.0.0.1:8080"),
        ("127.0.0.2:8080", "127.0.0.2:8080"),
        ("127.0.0.1:1234", "127.0.0.1:1234"),
        ("[::]:8080", "[::1]:8080"),
    ] {
        assert_eq!(
            health_address(listen.parse().unwrap()).to_string(),
            expected
        );
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("serve");
    ensure!(
        args.len() <= 1 && matches!(cmd, "token" | "healthcheck" | "serve"),
        "usage: sidelight-server [serve|token|healthcheck]"
    );
    let data = location("SIDELIGHT_DATA_DIR", "/data");
    if cmd == "token" {
        println!("{}", auth::token(&data, false)?);
        return Ok(());
    }
    let address = env::var("SIDELIGHT_LISTEN")
        .unwrap_or_else(|_| "0.0.0.0:8080".into())
        .parse::<std::net::SocketAddr>()?;
    if cmd == "healthcheck" {
        let client = reqwest12::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .redirect(reqwest12::redirect::Policy::none())
            .build()?;
        let response = client
            .get(format!("http://{}/healthz", health_address(address)))
            .send()
            .await?;
        ensure!(response.status() == 200, "server unavailable");
        return Ok(());
    }
    let network = network::Network::current().map_err(|_| {
        anyhow::anyhow!(
            "Invalid SIDELIGHT_NETWORK configuration. External mode needs exactly one of \
             SIDELIGHT_TAILSCALE_SOCKS5 (loopback) or SIDELIGHT_TAILSCALE_SERVICES (device map). \
             Omit both in embedded mode."
        )
    })?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let state = location("SIDELIGHT_STATE_DIR", "/state");
    let _data_lock = lock_volume(&data, "library.lock")?;
    let _state_lock = lock_volume(&state, "server.lock")?;
    let _staging_lock = staging_root()
        .as_deref()
        .map(prepare_staging)
        .transpose()
        .context("check SIDELIGHT_STAGING_DIR and its permissions")?;
    let scratch = scratch_root();
    let _scratch_lock = scratch
        .as_deref()
        .map(|root| lock_volume(root, "server.lock"))
        .transpose()
        .context("check SIDELIGHT_SCRATCH_DIR and its permissions")?;
    let token = auth::token(&data, true)?;
    prepare_accounts(&state)?;
    control::clear_trials(&state);
    for child in ["enrollment", "devices", "assets"] {
        private_dir(&state.join(child))?;
    }
    let catalog_scratch = scratch.clone();
    let scratch = scratch.unwrap_or_else(|| state.clone());
    for child in ["tmp", "exports"] {
        private_dir(&scratch.join(child))?;
    }
    devices::init(&state)?;
    assets::init(&state)?;
    let certificates = folder("SIDELIGHT_CERTIFICATES_DIR");
    let work = folder("SIDELIGHT_CERTIFICATES_WORK_DIR");
    let mounted = assets::mounted::Mounted::prepare(certificates, work, &scratch)
        .context("check SIDELIGHT_CERTIFICATES_DIR and SIDELIGHT_CERTIFICATES_WORK_DIR")?;
    ops::init(&data, &scratch)?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    let catalog = catalog::Catalog::open(&data, catalog_scratch.as_deref()).await?;
    let s = Arc::new(AppState {
        data,
        state,
        scratch,
        network,
        catalog,
        gate: Mutex::new(()),
        worker: Arc::new(Semaphore::new(1)),
        control: Default::default(),
        sources: Default::default(),
        unsaved: Default::default(),
        mounted,
        stop: tokio::sync::watch::channel(false).0,
    });
    // A failed cleanup leaves the slot fenced off by the durable marker.
    // Keep the library and the retry action available for the owner.
    if devices::recover(&s).is_err() {
        eprintln!("Device removal is incomplete. Check server storage, then retry Remove device.");
    }
    // Before the first job, which may sign with one.
    assets::mounted::load(&s).await;
    let app = routes(s.clone(), token);
    let certificates = tokio::spawn(assets::mounted::follow(s.clone()));
    let sources = tokio::spawn(sources::run(s.clone()));
    let worker = tokio::spawn(ops::run(s.clone()));
    let library = s.catalog.clone();
    let details = tokio::spawn(async move { library.fill_in(Duration::from_secs(60)).await });
    let library = s.catalog.clone();
    let shared = s.clone();
    let follow = tokio::spawn(async move { library.follow(shared).await });
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown(s.stop.clone()))
        .await;
    s.stop.send_replace(true);
    s.control.shutdown().await;
    for task in [sources, details, follow, certificates] {
        task.abort();
        let _ = task.await;
    }
    worker.await?;
    s.catalog.close().await?;
    Ok(result?)
}

#[cfg(test)]
async fn test_state(root: &Path) -> Shared {
    let state = root.join("state");
    let data = root.join("data");
    for dir in [&data, &state] {
        private_dir(dir).unwrap();
    }
    for child in [
        "enrollment",
        "devices",
        "tmp",
        "config/Sidelight",
        "assets",
        "exports",
    ] {
        private_dir(&state.join(child)).unwrap();
    }
    devices::init(&state).unwrap();
    ops::init(&data, &state).unwrap();
    let catalog = catalog::Catalog::open_local(&data).await.unwrap();
    Arc::new(AppState {
        data,
        scratch: state.clone(),
        state,
        network: None,
        catalog,
        gate: Mutex::new(()),
        worker: Arc::new(Semaphore::new(1)),
        control: Default::default(),
        sources: Default::default(),
        unsaved: Default::default(),
        mounted: Default::default(),
        stop: tokio::sync::watch::channel(false).0,
    })
}

#[test]
#[cfg(unix)]
fn upgrades_only_the_owned_legacy_cli_folder() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let child = root.join("config/Sidelight");
    let target = root.join("other");
    private_dir(&child).unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(child.join("accounts.json"), b"original").unwrap();
    prepare_accounts(root).unwrap();
    assert_eq!(fs::read(child.join("accounts.json")).unwrap(), b"original");
    assert_eq!(
        child.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::rename(&child, &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&target, &child).unwrap();
    assert!(prepare_accounts(root).is_err());
    assert_eq!(
        target.metadata().unwrap().permissions().mode() & 0o777,
        0o755
    );
    fs::remove_file(&child).unwrap();
    fs::rename(&target, &child).unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(prepare_accounts(root).is_err());
}
