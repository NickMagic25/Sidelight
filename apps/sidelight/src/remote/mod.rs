//! Refresh from anywhere (docs/refresh-from-anywhere.md): the Tailscale helper and each phone's state.

pub mod reach;
pub mod setup;
pub mod tailnet;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshDevice};
use sidelight_utils::Device;

use crate::defaults::get_data_path;
use tailnet::{TailnetHandle, TailnetProcess, TailnetStatus};

/// The first iOS with the service an iPhone or iPad is paired through (`CoreDeviceProxy`).
pub const OLDEST_IOS: &str = "17.4";

pub fn old_ios(version: &str) -> bool {
    crate::app_updates::install::older(version, OLDEST_IOS)
}

/// Whether it's an iPhone or iPad on an iOS too old to be paired for this, going by the version it last said.
pub fn too_old(device: &RefreshDevice) -> bool {
    !device.apple_tv && device.remote.system.as_deref().is_some_and(old_ios)
}

/// How refresh from anywhere stands with one phone, shown in Settings.
#[derive(Debug, Clone, PartialEq)]
pub enum PhoneState {
    Ready(DateTime<Utc>),
    NeedsCable,
    NeedsCode,
    NeedsTrust,
    NoTailscale,
    NotReachable,
    TooOld,
}

impl PhoneState {
    pub fn unpaired(device: &RefreshDevice, by_code: bool) -> Self {
        match device.apple_tv || by_code {
            true => PhoneState::NeedsCode,
            false if too_old(device) => PhoneState::TooOld,
            false => PhoneState::NeedsCable,
        }
    }

    pub fn line(&self, now: DateTime<Utc>) -> String {
        match self {
            PhoneState::Ready(at) => {
                let ago = now.signed_duration_since(*at);
                let (m, h, d) = (ago.num_minutes(), ago.num_hours(), ago.num_days());
                let when = match (m, h, d) {
                    (..1, _, _) => t!("remote_just_now"),
                    (1, _, _) => t!("remote_minute_ago"),
                    (_, 0, _) => t!("remote_minutes_ago", count = m),
                    (_, 1, _) => t!("remote_hour_ago"),
                    (_, _, 0) => t!("remote_hours_ago", count = h),
                    (_, _, 1) => t!("remote_day_ago"),
                    _ => t!("remote_days_ago", count = d),
                };
                t!("remote_phone_ready", when = when).to_string()
            }
            PhoneState::NeedsCable => t!("remote_phone_needs_cable").to_string(),
            PhoneState::NeedsCode => t!("remote_phone_needs_code").to_string(),
            PhoneState::NeedsTrust => t!("remote_phone_needs_trust").to_string(),
            PhoneState::NoTailscale => t!("remote_phone_no_tailscale").to_string(),
            PhoneState::NotReachable => t!("remote_phone_not_reachable").to_string(),
            PhoneState::TooOld => t!("remote_phone_too_old", version = OLDEST_IOS).to_string(),
        }
    }
}

/// The helper while the switch is on, each phone's last state, and the phones being paired now.
#[derive(Default)]
pub struct Hub {
    pub process: Option<TailnetProcess>,
    pub phones: HashMap<String, PhoneState>,
    pub pairing: HashSet<String>,
    /// Phones whose last refresh pass reached them through Tailscale (the tray's " · away").
    pub away: HashSet<String>,
    /// When each key's "runs out" notice was last shown.
    pub key_noticed: HashMap<String, SystemTime>,
    /// The switch as last applied (`apply_switch`): the helper runs only while it's on.
    on: bool,
    /// A helper is being started on some thread, outside the lock.
    starting: bool,
    /// When a start was last tried.
    started_at: Option<Instant>,
    /// Status requests in a row the helper left unanswered.
    status_failures: u32,
    /// Phones being reached through Tailscale now (`begin_reach`).
    reaching: HashSet<String>,
    /// The phone page's port and key while its switch is on: every helper started serves it.
    page: Option<(u16, String)>,
    /// The helper (process ID) serving it now.
    pub served_by: Option<u32>,
}

pub fn hub() -> &'static Mutex<Hub> {
    static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(Hub::default()))
}

/// The hub, locked (a poisoned lock is taken over: it only holds states and names).
pub fn hub_lock() -> std::sync::MutexGuard<'static, Hub> {
    hub().lock().unwrap_or_else(|e| e.into_inner())
}

/// The helper's state folder: `<data folder>/tailscale`, owner-only.
pub fn state_dir() -> PathBuf {
    get_data_path().join("tailscale")
}

/// The settings file.
pub fn store_path() -> PathBuf {
    get_data_path().join("accounts.json")
}

fn start_helper() -> Option<TailnetProcess> {
    if made_up().is_some() {
        return None; // a test build's preview: fake states, no Tailscale node
    }
    if sidelight_utils::no_real_devices() {
        return None; // a test build reaches no phone
    }
    let state = state_dir();
    if let Err(e) = std::fs::create_dir_all(&state) {
        log::warn!("Refresh from anywhere: can't make {}: {e}", state.display());
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700));
    }
    match TailnetProcess::start(&tailnet::helper_path(), &state, &hostname()) {
        Ok(p) => {
            log::info!("Refresh from anywhere: Tailscale helper started");
            Some(p)
        }
        Err(e) => {
            log::warn!("Refresh from anywhere: {e}");
            None
        }
    }
}

/// Serves the phone page (`Some`) or stops it, never starting or stopping the helper itself. `page` is decided under
/// the lock, so two quick turns of the switch end as the last one left it.
pub fn set_page(page: impl FnOnce() -> Option<(u16, String)>) {
    let mut hub = hub_lock();
    hub.page = page();
    serve_page(&mut hub);
}

fn serve_page(hub: &mut Hub) {
    let page = hub.page.clone();
    let Some(p) = hub.process.as_mut() else {
        hub.served_by = None;
        return;
    };
    let done = match &page {
        Some((port, key)) => p.serve(*port, key),
        None => p.stop_serving(),
    };
    if let Err(e) = &done {
        log::warn!("Phone install: {e}");
    }
    hub.served_by = None;
    match after_serving(page.is_some(), done.is_ok()) {
        Serving::By => hub.served_by = Some(p.pid()),
        Serving::Not => {}
        Serving::EndHelper => {
            log::warn!(
                "Phone install: the Tailscale helper didn't stop serving the page; ending it"
            );
            hub.process = None; // started again, not serving, when next needed
        }
    }
}

#[derive(Debug, PartialEq)]
enum Serving {
    By,
    Not,
    EndHelper,
}

/// After asking the helper to serve the page (`wanted`) or stop: one that won't say it has stopped may still be
/// serving, so it's ended.
fn after_serving(wanted: bool, done: bool) -> Serving {
    match (wanted, done) {
        (true, true) => Serving::By,
        (false, false) => Serving::EndHelper,
        _ => Serving::Not,
    }
}

/// Why the switch is being applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Switched {
    AtLaunch,
    ByOwner,
}

impl Switched {
    /// Only the user turning the switch on asks the phones connected then to Trust (trigger (a));
    /// a launch never does: a phone on the Wi-Fi may be in a pocket.
    pub fn pairs_phones(self) -> bool {
        self == Switched::ByOwner
    }
}

/// Applies the switch as the settings file has it now (so quick on-off-on toggles settle on the
/// last), starting or stopping the helper. Pairing files and saved addresses stay.
pub fn apply_switch(why: Switched) {
    let on = AccountStore::load_sync(&Some(store_path())).is_ok_and(|s| s.remote_refresh());
    let old = {
        let mut hub = hub_lock();
        hub.on = on;
        if on {
            None
        } else {
            hub.phones.clear();
            hub.away.clear();
            hub.status_failures = 0;
            hub.served_by = None;
            hub.process.take()
        }
    };
    drop(old); // ends the helper outside the lock (up to 2 s)
    if on {
        setup::make_all_private(&get_data_path());
        let _ = handle();
        if why.pairs_phones() {
            setup::pair_connected();
        }
    }
}

/// How long after a start before the helper may be started again.
const HELPER_RETRY_GAP: Duration = Duration::from_secs(20);
/// Status requests in a row a running helper leaves unanswered before it counts as hung.
const HUNG_AFTER: u32 = 3;

/// What `handle` does about the helper.
#[derive(Debug, PartialEq)]
enum HelperStep {
    Off,
    Use,
    Start,
    Restart,
    Wait,
}

/// Starts the helper when there's none, and again when it died or hangs: never more often than
/// `HELPER_RETRY_GAP`, nor while another thread is starting it.
fn helper_step(
    on: bool,
    running: Option<bool>,
    failures: u32,
    starting: bool,
    since_start: Option<Duration>,
) -> HelperStep {
    use HelperStep::*;
    if !on {
        return Off;
    }
    let may_start = !starting && since_start.is_none_or(|t| t >= HELPER_RETRY_GAP);
    match running {
        Some(true) if failures < HUNG_AFTER => Use,
        Some(_) if may_start => Restart,
        Some(true) => Use,
        Some(false) => Wait,
        None if may_start => Start,
        None => Wait,
    }
}

/// A handle on the running helper, started (again) as `helper_step` says, outside the lock (a
/// start can take 40 s). None while switched off, when it can't start, or while another thread is
/// starting it (`ready_handle` waits for that).
pub fn handle() -> Option<TailnetHandle> {
    let old = {
        let mut hub = hub_lock();
        let running = hub.process.as_mut().map(|p| p.is_running());
        let since = hub.started_at.map(|t| t.elapsed());
        match helper_step(hub.on, running, hub.status_failures, hub.starting, since) {
            HelperStep::Use => return hub.process.as_ref().map(|p| p.handle()),
            HelperStep::Off | HelperStep::Wait => return None,
            HelperStep::Restart => {
                log::warn!(
                    "Refresh from anywhere: the Tailscale helper stopped or isn't answering; starting it again"
                )
            }
            HelperStep::Start => {}
        }
        hub.starting = true;
        hub.started_at = Some(Instant::now());
        hub.status_failures = 0;
        hub.served_by = None;
        hub.process.take()
    };
    drop(old); // up to 2 s
    let new = start_helper();
    let unwanted = {
        let mut hub = hub_lock();
        hub.starting = false;
        if hub.on {
            hub.process = new;
            serve_page(&mut hub);
            return hub.process.as_ref().map(|p| p.handle());
        }
        new // switched off meanwhile
    };
    drop(unwanted);
    None
}

/// `handle`, waiting while another thread starts the helper (up to 45 s).
pub async fn ready_handle() -> Option<TailnetHandle> {
    for _ in 0..150 {
        // Off the caller's thread: a start takes up to 40 s, and the hub's lock can be held up to 10 s.
        let (h, starting) = tokio::task::spawn_blocking(|| (handle(), hub_lock().starting))
            .await
            .ok()?;
        if h.is_some() {
            return h;
        }
        if !starting {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    None
}

pub fn forget_state(udid: &str) {
    hub_lock().phones.remove(udid);
}

/// Counts the helper's unanswered status requests in a row (`HUNG_AFTER`).
pub fn note_status<T, E>(result: &Result<T, E>) {
    let mut hub = hub_lock();
    if result.is_ok() {
        hub.status_failures = 0;
    } else {
        hub.status_failures += 1;
    }
}

/// While held, the phone is being reached through Tailscale (`begin_reach`).
pub struct Reaching(String);

impl Drop for Reaching {
    fn drop(&mut self) {
        hub_lock().reaching.remove(&self.0);
    }
}

/// Marks the phone as being reached until the guard goes; None while it already is, so a refresh
/// pass and "Check now" never send one phone two pairing checks at once.
pub fn begin_reach(udid: &str) -> Option<Reaching> {
    hub_lock()
        .reaching
        .insert(udid.to_string())
        .then(|| Reaching(udid.to_string()))
}

/// What Settings shows, read in one go: Tailscale's status, each phone's last state, and which
/// phones have a pairing.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Result<TailnetStatus, String>,
    pub phones: HashMap<String, PhoneState>,
    pub paired: HashSet<String>,
    /// The phones paired by a code, which are paired again that way.
    pub by_code: HashSet<String>,
}

pub async fn snapshot(udids: Vec<String>) -> Snapshot {
    if let Some(kind) = made_up() {
        return preview_snapshot(&kind);
    }
    let status = match ready_handle().await {
        Some(h) => {
            let status = h.status().await;
            note_status(&status);
            status
        }
        None => Err(t!("remote_helper_not_running").to_string()),
    };
    let phones = hub_lock().phones.clone();
    let paired = udids
        .into_iter()
        .filter(|u| setup::pairing_path(u).exists())
        .collect();
    Snapshot {
        status,
        phones,
        paired,
        by_code: setup::phones_by_code(),
    }
}

/// Settings' "Sign in" and "Sign in again": a new login link, shown as the QR code.
pub async fn sign_in_again() -> Result<(), String> {
    ready_handle()
        .await
        .ok_or_else(|| t!("remote_helper_not_running").to_string())?
        .login_again()
        .await
}

/// Signs this computer out of Tailscale: logged out, the helper stopped, its state folder to the
/// Bin, and a fresh helper (a new login link) while the switch is still on. Pairing files and saved
/// addresses stay.
pub async fn sign_out() -> Result<(), String> {
    let mut problem = None;
    if let Some(h) = ready_handle().await
        && let Err(e) = h.logout().await
    {
        problem = Some(e);
    }
    // No helper may start on the folder while it goes to the Bin.
    let old = {
        let mut hub = hub_lock();
        hub.starting = true;
        hub.phones.clear();
        hub.served_by = None;
        hub.process.take()
    };
    drop(old); // ends the helper (up to 2 s), so its folder is free
    let dir = state_dir();
    if dir.exists()
        && let Err(e) = to_bin(&dir)
    {
        problem = Some(format!("{}: {e}", dir.display()));
    }
    {
        let mut hub = hub_lock();
        hub.starting = false;
        hub.started_at = None;
    }
    let _ = handle(); // a fresh helper (a new login link) while the switch is on
    log::info!("Refresh from anywhere: signed out of Tailscale");
    problem.map_or(Ok(()), Err)
}

/// How long "Check now" gives each phone: the search for its door, then 30 s for the tunnel.
const CHECK_LIMIT: Duration =
    sidelight_utils::remote::FIND_LIMIT.saturating_add(Duration::from_secs(30));

/// "Check now": every iPhone, iPad and Apple TV in the Auto Refresh list reached through Tailscale at once,
/// each within `CHECK_LIMIT`; where each was found is saved. Read from the file, not the screen's
/// copy, so a name saved meanwhile by pairing isn't lost.
pub async fn check_now() -> Vec<(String, PhoneState)> {
    if let Some(kind) = made_up() {
        return preview_snapshot(&kind).phones.into_iter().collect();
    }
    let path = store_path();
    let phones: Vec<RefreshDevice> = match AccountStore::load_sync(&Some(path.clone())) {
        Ok(store) => store
            .refreshes()
            .values()
            .filter(|d| d.through_tailscale())
            .cloned()
            .collect(),
        Err(e) => {
            log::warn!("Refresh from anywhere: can't read the settings: {e}");
            return Vec::new();
        }
    };
    let checks = phones.into_iter().map(|d| {
        let path = path.clone();
        async move {
            if hub_lock().pairing.contains(&d.udid) {
                return (d.udid, PhoneState::NeedsTrust); // being paired now
            }
            let Some(_reaching) = begin_reach(&d.udid) else {
                // A refresh pass has it now: its last state stands.
                let last = hub_lock()
                    .phones
                    .get(&d.udid)
                    .cloned()
                    .unwrap_or(PhoneState::NotReachable);
                return (d.udid, last);
            };
            let state = match tokio::time::timeout(CHECK_LIMIT, reach::reach(&d)).await {
                Ok(Ok((_phone, link, _direct))) => {
                    let at = link.last_reached.unwrap_or_else(Utc::now);
                    if let Err(e) = reach::save_link(&path, &d.udid, link) {
                        log::warn!("Couldn't save where {} was reached: {e}", d.shown_name());
                    }
                    PhoneState::Ready(at)
                }
                Ok(Err(state)) => state,
                Err(_) => {
                    hub_lock()
                        .phones
                        .insert(d.udid.clone(), PhoneState::NotReachable);
                    PhoneState::NotReachable
                }
            };
            (d.udid, state)
        }
    });
    futures::future::join_all(checks).await
}

/// How long before the same key's notice is shown again.
pub const KEY_NOTICE_GAP: Duration = Duration::from_secs(24 * 60 * 60);

/// The key warnings to show as notices now: those not shown in the last `KEY_NOTICE_GAP`.
pub fn notices_due(
    warnings: Vec<(String, String)>,
    shown: &HashMap<String, SystemTime>,
) -> Vec<(String, String)> {
    warnings
        .into_iter()
        .filter(|(key, _)| {
            shown
                .get(key)
                .is_none_or(|at| crate::background::passed(*at, KEY_NOTICE_GAP))
        })
        .collect()
}

/// From 14 days before a Tailscale key runs out, a notice once a day for each: this computer's
/// ("Sign in to Tailscale again …") and each phone's ("Open the Tailscale app on …"). Called after
/// each refresh pass.
pub async fn notice_keys(store: &AccountStore) {
    if !store.remote_refresh() || made_up().is_some() {
        return;
    }
    let Some(handle) = ready_handle().await else {
        return;
    };
    let status = handle.status().await;
    note_status(&status);
    let Ok(status) = status else { return };
    let warnings = crate::screen::remote::key_warnings(&status, store.refreshes(), Utc::now());
    let due = notices_due(warnings, &hub_lock().key_noticed);
    for (key, text) in due {
        hub_lock().key_noticed.insert(key, SystemTime::now());
        notice(&text);
    }
}

/// A notice from Sidelight among the system's notifications, and in the log.
pub(crate) fn notice(text: &str) {
    crate::notices::show("Sidelight", text);
}

/// The Bin, reached through the file manager on the Mac rather than by asking Finder (which puts a
/// "wants to control Finder" box on screen).
pub fn bin() -> trash::TrashContext {
    #[allow(unused_mut)]
    let mut bin = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        bin.set_delete_method(DeleteMethod::NsFileManager);
    }
    bin
}

/// Moves a file or folder to the Bin.
pub fn to_bin(path: &Path) -> Result<(), String> {
    bin().delete(path).map_err(|e| e.to_string())
}

/// A test build's preview of Settings (`SIDELIGHT_PREVIEW_REMOTE` = `qr`, `signed-in`, `name-box`,
/// `not-signed-in`, `away` or `broken`):
/// fake Tailscale states for the phones `preview-ipad` and `preview-iphone`, no helper started.
/// `live` photographs the real helper's state and the settings file's phones instead.
pub fn preview() -> Option<String> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    std::env::var("SIDELIGHT_PREVIEW_REMOTE").ok()
}

fn made_up() -> Option<String> {
    preview().filter(|kind| kind != "live")
}

fn preview_snapshot(kind: &str) -> Snapshot {
    use tailnet::{BackendState, Peer};
    let now = Utc::now();
    let days = chrono::Duration::days;
    let peer = |name: &str, ip: &str| Peer {
        name: name.into(),
        os: "iOS".into(),
        ips: ip.parse().into_iter().collect(),
        online: true,
        key_expiry: Some(now + days(150)),
        direct: true,
    };
    let mut status = TailnetStatus {
        state: BackendState::Running,
        auth_url: None,
        self_name: "my-mac".into(),
        self_ips: vec!["100.64.0.1".parse().unwrap()],
        self_dns: String::new(),
        key_expiry: Some(now + days(150)),
        peers: vec![
            peer("ipad148", "100.64.0.2"),
            peer("iphone171", "100.64.0.5"),
        ],
    };
    let mut phones = HashMap::new();
    let mut paired: HashSet<String> = HashSet::from(["preview-ipad".to_string()]);
    match kind {
        "qr" => {
            status.state = BackendState::NeedsLogin;
            status.auth_url = Some("https://login.tailscale.com/a/0123456789abc".into());
            status.key_expiry = None;
            status.peers.clear();
        }
        "name-box" => {
            status.key_expiry = Some(now + days(10));
            status.peers[0].key_expiry = Some(now + days(5));
            paired.insert("preview-iphone".into());
            phones.insert("preview-iphone".into(), PhoneState::NoTailscale);
        }
        "not-signed-in" => {
            status.state = BackendState::NeedsLogin;
            status.key_expiry = None;
            status.peers.clear();
        }
        "away" => {
            paired.insert("preview-iphone".into());
            phones.insert("preview-ipad".into(), PhoneState::NotReachable);
            phones.insert("preview-iphone".into(), PhoneState::NeedsTrust);
        }
        "signed-in" => {
            paired.insert("preview-iphone".into());
            phones.insert(
                "preview-ipad".into(),
                PhoneState::Ready(now - chrono::Duration::minutes(5)),
            );
            phones.insert("preview-iphone".into(), PhoneState::NeedsTrust);
        }
        "broken" => {
            return Snapshot {
                status: Err(t!("remote_helper_not_running").to_string()),
                phones,
                paired,
                by_code: HashSet::new(),
            };
        }
        _ => {}
    }
    Snapshot {
        status: Ok(status),
        phones,
        paired,
        by_code: HashSet::new(),
    }
}

/// This computer's name on the tailnet: `sidelight-<computer name>`.
pub fn hostname() -> String {
    node_name(&computer_name())
}

fn computer_name() -> String {
    if cfg!(windows) {
        return std::env::var("COMPUTERNAME").unwrap_or_default();
    }
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    if cfg!(target_os = "macos")
        && let Some(n) = run("scutil", &["--get", "LocalHostName"])
    {
        return n;
    }
    run("hostname", &[]).unwrap_or_default()
}

/// Lower-case letters, digits and single dashes, at most 63 characters (a DNS label).
fn node_name(computer: &str) -> String {
    let base = computer.trim().trim_end_matches(".local");
    let mut out = String::from("sidelight");
    let mut dash = true;
    for c in base.chars() {
        if c.is_ascii_alphanumeric() {
            if dash {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else {
            dash = true;
        }
    }
    out.truncate(63);
    out.trim_end_matches('-').to_string()
}

/// The device has said what it is and its name: saved otherwise, it's put right for Auto Refresh (true if it was), its
/// reminders too, and its kind for the apps that update.
pub fn known_kind(device: &Device) -> bool {
    let list = crate::app_updates::list_path();
    if device.apple_tv {
        crate::app_updates::known_apple_tv(&list, &device.udid);
    }
    if device.tablet {
        crate::app_updates::known_tablet(&list, &device.udid);
    }
    let Some((before, now)) = known_kind_in(&store_path(), device) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    if before.shown_name() != now.shown_name() {
        use crate::background::{Threads, run};
        let _ = run(Threads::One, move || async move {
            crate::reminders::rename_phone(&before, now.shown_name()).await
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (before, now);
    true
}

/// The device's saved entry before and after, if it was put right.
fn known_kind_in(store: &Path, device: &Device) -> Option<(RefreshDevice, RefreshDevice)> {
    let put_right = AccountStore::change(store, |saved| {
        let Some(before) = saved.get_refresh_device(&device.udid).cloned() else {
            return Ok(None);
        };
        let mut now = before.clone();
        if !note_kind(&mut now, device) {
            return Ok(None);
        }
        saved.add_or_update_refresh_device_sync(now.clone())?;
        Ok(Some((before, now)))
    });
    put_right.unwrap_or_else(|e| {
        log::warn!("A device's Auto Refresh entry not put right: {e}"); // tried again when it's next listed
        None
    })
}

/// What `device` says of itself (its name, its kind, its system), on its saved entry: true when that's news. One that
/// hasn't answered says nothing.
pub(crate) fn note_kind(listed: &mut RefreshDevice, device: &Device) -> bool {
    let renamed = device.name.given().is_some() && listed.name != device.name;
    if renamed {
        listed.name = device.name.clone();
    }
    let updated = device.system.is_some() && listed.remote.system != device.system;
    if updated {
        listed.remote.system = device.system.clone();
    }
    let before = (listed.apple_tv, listed.tablet);
    listed.apple_tv |= device.apple_tv;
    listed.tablet |= device.tablet;
    renamed || updated || before != (listed.apple_tv, listed.tablet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    /// Its Auto Refresh entry too: as an iPhone it was offered on the phone page and never found on Tailscale.
    #[test]
    fn a_device_saved_as_another_kind_is_put_right_for_auto_refresh() {
        let dir = std::env::temp_dir().join(format!("sidelight-known-tv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        for udid in ["TV", "IPAD", "IPHONE"] {
            let device = RefreshDevice {
                udid: udid.into(),
                name: "".into(),
                account: "someone@example.com".into(),
                apps: Vec::new(),
                is_mac: false,
                remote: Default::default(),
                apple_tv: false,
                tablet: false,
            };
            store.add_or_update_refresh_device_sync(device).unwrap();
        }
        let tv = Device::saved("", "TV", false, true);
        let mut ipad = Device::saved("", "IPAD", false, false);
        ipad.tablet = true;
        // One with a new name too: the menu and the notices kept its old one for good.
        let renamed = Device::saved("Work phone", "IPHONE", false, false);
        for device in [&tv, &ipad, &renamed] {
            assert!(known_kind_in(&file, device).is_some());
            assert!(known_kind_in(&file, device).is_none(), "once");
        }
        let silent = Device::saved("", "IPHONE", false, false);
        let unlisted = Device::saved("", "NEVER LISTED", false, true);
        assert!(known_kind_in(&file, &silent).is_none());
        assert!(known_kind_in(&file, &unlisted).is_none());
        let saved = AccountStore::load_sync(&Some(file)).unwrap();
        let shown =
            ["TV", "IPAD", "IPHONE"].map(|u| saved.get_refresh_device(u).unwrap().shown_name());
        assert_eq!(shown, ["Apple TV", "iPad", "Work phone"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Read again whenever it's in reach, so one updated since is offered it.
    #[test]
    fn a_devices_system_is_kept_as_it_last_said() {
        let file = std::env::temp_dir().join(format!("sidelight-system-{}", std::process::id()));
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        let mut device = Device::saved("My iPhone", "IPHONE", false, false);
        let listed = RefreshDevice {
            udid: "IPHONE".into(),
            name: "My iPhone".into(),
            account: "someone@example.com".into(),
            apps: Vec::new(),
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        store.add_or_update_refresh_device_sync(listed).unwrap();
        for system in ["17.3.1", "17.4"] {
            device.system = Some(system.into());
            assert!(known_kind_in(&file, &device).is_some(), "{system}");
            assert!(known_kind_in(&file, &device).is_none(), "once");
            device.system = None; // not said this time
            assert!(known_kind_in(&file, &device).is_none());
            let saved = AccountStore::load_sync(&Some(file.clone())).unwrap();
            let kept = saved.get_refresh_device("IPHONE").unwrap();
            assert_eq!(kept.remote.system.as_deref(), Some(system));
        }
        std::fs::remove_file(file).unwrap();
    }

    /// Waiting for the helper (a start takes up to 40 s, the hub's lock up to 10 s) never stops the caller's other
    /// work: the phone page's server answers other requests meanwhile.
    #[test]
    fn waiting_for_the_helper_leaves_the_callers_thread_free() {
        let (held, holding) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _hub = hub_lock();
            held.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(600));
        });
        holding.recv().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        let ticked = rt.block_on(async {
            let tick = tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                std::time::Instant::now()
            });
            let (_, ticked) = tokio::join!(ready_handle(), tick);
            ticked.unwrap()
        });
        holder.join().unwrap();
        assert!(
            ticked - started < std::time::Duration::from_millis(300),
            "the thread was held"
        );
    }

    /// A helper that won't say it has stopped serving the page may still be serving it: it's ended.
    #[test]
    fn a_helper_that_wont_stop_serving_is_ended() {
        assert_eq!(after_serving(true, true), Serving::By);
        assert_eq!(after_serving(true, false), Serving::Not);
        assert_eq!(after_serving(false, true), Serving::Not);
        assert_eq!(after_serving(false, false), Serving::EndHelper);
    }

    #[test]
    fn phone_lines() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        assert_eq!(
            PhoneState::Ready(now - Duration::hours(2)).line(now),
            "Ready · reached 2 hours ago"
        );
        assert_eq!(
            PhoneState::NeedsCable.line(now),
            "Plug it in once to set it up"
        );
        assert_eq!(PhoneState::NeedsTrust.line(now), "Unlock it and tap Trust");
        assert_eq!(
            PhoneState::NoTailscale.line(now),
            "Not found on your Tailscale"
        );
        assert_eq!(
            PhoneState::NotReachable.line(now),
            "Can't reach it right now"
        );
    }

    #[test]
    fn last_reached_wording() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let line = |d| PhoneState::Ready(now - d).line(now);
        assert_eq!(line(Duration::seconds(20)), "Ready · reached just now");
        assert_eq!(line(Duration::minutes(1)), "Ready · reached 1 minute ago");
        assert_eq!(
            line(Duration::minutes(45)),
            "Ready · reached 45 minutes ago"
        );
        assert_eq!(line(Duration::hours(1)), "Ready · reached 1 hour ago");
        assert_eq!(line(Duration::days(3)), "Ready · reached 3 days ago");
    }

    /// The real helper, on a test-switch build (the helper path is read from the environment only
    /// there): SIDELIGHT_TEST_SWITCHES=1 SIDELIGHT_TAILNET_HELPER=<built helper>
    /// SIDELIGHT_TEST_DEVICES=1 XDG_CONFIG_HOME=<scratch folder> `cargo test -p sidelight helper_process -- --ignored --test-threads=1`.
    #[test]
    #[ignore]
    fn helper_process_restarts_stops_and_serves_the_page() {
        let helper = std::env::var("SIDELIGHT_TAILNET_HELPER").expect("SIDELIGHT_TAILNET_HELPER");
        let pid_of = || hub().lock().unwrap().process.as_ref().map(|p| p.pid());
        let switch = |on| {
            AccountStore::load_sync(&Some(store_path()))
                .unwrap()
                .set_remote_refresh_sync(on)
                .unwrap();
            apply_switch(Switched::AtLaunch);
        };
        switch(true);
        let first = pid_of().expect("helper started");
        assert!(handle().is_some());

        // The phone page on, off and on: served each time, by the same helper (never restarted).
        let served_by = || hub().lock().unwrap().served_by;
        set_page(|| Some((9, "k3y".into())));
        assert_eq!(served_by(), Some(first));
        set_page(|| None);
        assert_eq!(served_by(), None);
        set_page(|| Some((9, "k3y".into())));
        assert_eq!((served_by(), pid_of()), (Some(first), Some(first)));

        // Killed: started again once HELPER_RETRY_GAP has passed.
        std::process::Command::new("kill")
            .args(["-9", &first.to_string()])
            .status()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(handle().is_none());
        std::thread::sleep(HELPER_RETRY_GAP);
        assert!(handle().is_some());
        let second = pid_of().unwrap();
        assert_ne!(first, second);
        assert_eq!(served_by(), Some(second)); // the new helper serves the page too

        // Switched off: nothing left.
        switch(false);
        assert!(handle().is_none());
        let alive = std::process::Command::new("kill")
            .args(["-0", &second.to_string()])
            .status()
            .unwrap();
        assert!(!alive.success(), "helper {second} still running");

        // Started again at once, and again over one that was killed a moment ago.
        let state = state_dir();
        let t = std::time::Instant::now();
        let a = TailnetProcess::start(helper.as_ref(), &state, "sidelight-test").unwrap();
        std::process::Command::new("kill")
            .args(["-9", &a.pid().to_string()])
            .status()
            .unwrap();
        let b = TailnetProcess::start(helper.as_ref(), &state, "sidelight-test").unwrap();
        assert!(t.elapsed() < std::time::Duration::from_secs(10));
        drop(a);
        drop(b);
    }

    #[test]
    fn the_helper_is_started_again_but_never_in_a_loop() {
        use HelperStep::*;
        let gap = HELPER_RETRY_GAP;
        let half = gap / 2;
        // (switch on, running: None = no helper, failures in a row, starting now, since the last start)
        assert_eq!(helper_step(false, Some(true), 0, false, None), Off);
        assert_eq!(helper_step(true, Some(true), 0, false, Some(half)), Use);
        assert_eq!(helper_step(true, Some(false), 0, false, Some(gap)), Restart); // it died
        assert_eq!(helper_step(true, Some(false), 0, false, Some(half)), Wait); // it died just after starting
        assert_eq!(
            helper_step(true, Some(true), HUNG_AFTER, false, Some(gap)),
            Restart
        ); // it hangs
        assert_eq!(
            helper_step(true, Some(true), HUNG_AFTER, false, Some(half)),
            Use
        );
        assert_eq!(helper_step(true, None, 0, false, None), Start);
        assert_eq!(helper_step(true, None, 0, false, Some(half)), Wait); // a start failed just now
        assert_eq!(helper_step(true, None, 0, false, Some(gap)), Start); // and is tried again
        assert_eq!(helper_step(true, None, 0, true, None), Wait); // another thread is starting it
    }

    #[test]
    fn only_the_switch_asks_phones_to_trust_never_a_launch() {
        assert!(!Switched::AtLaunch.pairs_phones());
        assert!(Switched::ByOwner.pairs_phones());
    }

    #[test]
    fn one_reach_of_a_phone_at_a_time() {
        let first = begin_reach("one-at-a-time").expect("free");
        assert!(begin_reach("one-at-a-time").is_none());
        assert!(begin_reach("another-phone").is_some());
        drop(first);
        assert!(begin_reach("one-at-a-time").is_some());
    }

    #[test]
    fn notices_wait_a_day() {
        let warnings = vec![
            ("this computer".to_string(), "computer".to_string()),
            ("ipad".to_string(), "ipad".to_string()),
        ];
        let mut shown = HashMap::new();
        assert_eq!(notices_due(warnings.clone(), &shown), warnings);
        shown.insert(
            "this computer".to_string(),
            SystemTime::now() - KEY_NOTICE_GAP / 24,
        );
        assert_eq!(
            notices_due(warnings.clone(), &shown),
            vec![warnings[1].clone()]
        );
        let a_day_ago = SystemTime::now() - KEY_NOTICE_GAP;
        shown.insert("this computer".to_string(), a_day_ago);
        assert_eq!(notices_due(warnings.clone(), &shown), warnings);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_bin_never_asks_finder() {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        assert!(matches!(bin().delete_method(), DeleteMethod::NsFileManager));
    }

    #[test]
    fn node_names() {
        assert_eq!(node_name("My-MacBook-Air"), "sidelight-my-macbook-air");
        assert_eq!(
            node_name("DESKTOP_9K2 PC.local"),
            "sidelight-desktop-9k2-pc"
        );
        assert_eq!(node_name("  "), "sidelight");
        assert_eq!(node_name("Café Mac"), "sidelight-caf-mac");
        assert!(node_name(&"x".repeat(100)).len() <= 63);
    }
}
