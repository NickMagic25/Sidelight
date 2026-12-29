//! Setting up each phone for refresh from anywhere: its RemotePairing pairing (one Trust tap) and
//! finding it among the account's Tailscale devices (docs/refresh-from-anywhere.md).

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshDevice, RemoteLink};
use sidelight_utils::remote::{TunnelLink, find_door, open_tunnel};
use sidelight_utils::{Device, SignerApp};

use super::tailnet::{Peer, TailnetHandle, TailnetStatus};
use super::{PhoneState, hub, store_path};
use crate::certificate_reset;
use crate::defaults::get_data_path;

/// How long the phone's owner has to tap Trust.
const TRUST_WAIT: Duration = Duration::from_secs(3 * 60);

/// Tailscale's name for an iPhone or iPad: its model, lower-case, without punctuation (`iPad14,8` → `ipad148`).
pub fn tailscale_name(product_type: &str) -> String {
    product_type
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A place the phone may be: one of the account's devices, or an address typed in Settings.
#[derive(Debug)]
pub enum Candidate<'a> {
    Peer(&'a Peer),
    Address(IpAddr),
}

/// Where to look for the device, best first: what was typed in Settings, then the account's devices
/// it may be (`could_be`), online ones first.
pub fn candidates<'a>(status: &'a TailnetStatus, device: &RefreshDevice) -> Vec<Candidate<'a>> {
    let typed = device.remote.typed_name.as_deref();
    let mut out: Vec<Candidate<'a>> = Vec::new();
    if let Some(typed) = typed.map(str::trim).filter(|t| !t.is_empty()) {
        if let Ok(ip) = typed.parse::<IpAddr>() {
            match status.peers.iter().find(|p| p.ips.contains(&ip)) {
                Some(p) => out.push(Candidate::Peer(p)),
                None => return vec![Candidate::Address(ip)],
            }
        } else if let Some(p) = status
            .peers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(typed))
        {
            out.push(Candidate::Peer(p));
        }
    }
    let mut found: Vec<&Peer> = status
        .peers
        .iter()
        .filter(|p| could_be(p, device))
        .collect();
    found.sort_by_key(|p| !p.online);
    for p in found {
        if !out
            .iter()
            .any(|c| matches!(c, Candidate::Peer(q) if q.name == p.name))
        {
            out.push(Candidate::Peer(p));
        }
    }
    out
}

/// Whether the account's device `p` may be `device`: for an iPhone or iPad, one named after its model (`ipad148`,
/// `ipad148-1`, …); for an Apple TV, whose name there says nothing of which it is, any Apple TV.
fn could_be(p: &Peer, device: &RefreshDevice) -> bool {
    match device.apple_tv {
        true => p.os == "tvOS",
        false => p.os == "iOS" && is_named(&p.name, device.remote.name.as_deref().unwrap_or("")),
    }
}

/// True when `name` is the model name `base` or a numbered copy of it (`ipad148`, `ipad148-1`).
fn is_named(name: &str, base: &str) -> bool {
    !base.is_empty()
        && (name == base
            || name
                .strip_prefix(base)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// Whether a refusal at `ip` means the phone has forgotten this computer's pairing: it came from
/// where the phone was last reached, or from the only device on the account named after its model.
/// Anywhere else it may be another phone of the same model.
pub fn forgotten(ip: IpAddr, known: &RemoteLink, status: &TailnetStatus) -> bool {
    if known.address == Some(ip) {
        return true;
    }
    let base = known.name.as_deref().unwrap_or("");
    let mut named = status
        .peers
        .iter()
        .filter(|p| p.os == "iOS" && is_named(&p.name, base));
    match (named.next(), named.next()) {
        (Some(only), None) => only.ips.contains(&ip),
        _ => false,
    }
}

/// A pairing file readable only by its owner (Utilities made them readable by everyone).
pub fn make_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().mode() & 0o077 != 0
            && let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        {
            log::warn!(
                "Refresh from anywhere: can't make {} private: {e}",
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Every pairing file in `dir` (`plume_<udid>.plist`) made owner-only.
pub fn make_all_private(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("plume_") && name.ends_with(".plist") {
            make_private(&entry.path());
        }
    }
}

/// A pairing that wasn't made ("Don't Trust", or no answer): the phone stops showing "Unlock it
/// and tap Trust".
fn pairing_ended(udid: &str) {
    let mut hub = hub().lock().unwrap_or_else(|e| e.into_inner());
    if hub.phones.get(udid) == Some(&PhoneState::NeedsTrust) {
        hub.phones.remove(udid);
    }
}

/// Settings' "Give apps the newer pairing file".
fn newer_pairing_files() -> bool {
    AccountStore::load_sync(&Some(store_path())).is_ok_and(|s| s.newer_pairing_files())
}

/// Which pairing file an app gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// This computer's own record.
    Record,
    /// The newer kind, the record if it can't be made: Settings' switch.
    Newer,
    /// The newer kind or none: the record wouldn't work in this app.
    NewerOnly,
}

fn kind(app: SignerApp, system: Option<&str>, switch: bool) -> Kind {
    match system.is_some_and(|system| app.needs_newer_pairing(system)) {
        true => Kind::NewerOnly,
        false if switch && !system.is_some_and(super::old_ios) => Kind::Newer,
        false => Kind::Record,
    }
}

/// The kind `app` gets on this device.
pub async fn kind_for(device: &Device, app: SignerApp) -> Kind {
    let system = device.os_version().await;
    let system = system.inspect_err(|e| log::warn!("Pairing file: {e}")).ok();
    let system = system.or_else(|| device.system.clone());
    kind(app, system.as_deref(), newer_pairing_files())
}

/// Whether the device is close enough to be sent a pairing file: not one reached through Tailscale.
fn near(device: &Device) -> bool {
    device.usbmuxd_device.is_some() || device.phone_by_code()
}

/// Why the pairing file didn't go in, for the finished page or a notice.
fn not_sent(device: &Device, kind: Kind) -> String {
    let name = device.shown_name();
    match kind == Kind::Record && device.phone_by_code() {
        true => t!("pairing_needs_cable", device = name),
        false => t!("progress_no_pairing", device = name),
    }
    .into()
}

/// Whether SideStore's pairing file needs a Trust.
pub async fn asks_trust(device: &Device) -> bool {
    !device.phone_by_code()
        && kind_for(device, SignerApp::SideStore).await != Kind::Record
        && !paired(&device.udid)
}

/// Whether an automatic update leaves an app the pairing file it has: nobody's there to tap Trust, or the device is
/// away, where none can be sent.
fn leaves(kind: Kind, paired: bool, near: bool) -> bool {
    !near || (kind != Kind::Record && !paired)
}

/// The pairing file sent to `app` after it's installed as `id`: this computer's record, or the newer kind on its own
/// thread (Trust may be asked; if none goes in, the finished page's note comes as a notice). Through a tunnel it's
/// waited for: nothing asks for Trust, and the tunnel ends with this install. Gives that note if none went in.
pub async fn send_pairing_file(device: &Device, id: String, app: SignerApp) -> Option<String> {
    let kind = kind_for(device, app).await;
    let nobody = certificate_reset::is_unattended();
    if nobody && leaves(kind, paired(&device.udid), near(device)) {
        return None;
    }
    let note = not_sent(device, kind);
    let waited_for = kind == Kind::Record || device.tunnel.is_some();
    let device = device.clone();
    let work = async move { send(&device, &id, app, kind).await };
    if waited_for {
        return work.await.err().map(|_| note);
    }
    let work = async move {
        match nobody {
            true => certificate_reset::unattended(work).await.0,
            false => work.await,
        }
    };
    in_background(work, move || super::notice(&note));
    None
}

/// A pairing file sent after its install has let the device go: held from now, so a quit waits for it; `failed` if
/// it didn't go in.
fn in_background(
    work: impl Future<Output = Result<(), String>> + Send + 'static,
    failed: impl FnOnce() + Send + 'static,
) {
    let sending = crate::busy::sending();
    crate::background::thread(move || {
        let _sending = sending;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if runtime
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(work))
            .is_err()
        {
            failed();
        }
    });
}

/// A pairing file sent to the installed `app`, waited for: what failed last, if none went in.
pub async fn pairing_file(device: &Device, id: &String, app: SignerApp) -> Result<(), String> {
    send(device, id, app, kind_for(device, app).await).await
}

pub async fn send(device: &Device, id: &String, app: SignerApp, kind: Kind) -> Result<(), String> {
    let path = app.pairing_file_path().unwrap_or_default();
    if kind != Kind::Record {
        let newer = newer_pairing_file(device, id, path).await;
        if newer.is_ok() || kind == Kind::NewerOnly || device.phone_by_code() {
            return newer;
        }
    }
    if device.phone_by_code() {
        return Err(not_sent(device, kind));
    }
    device.install_pairing_record(id, path).await.map_err(|e| {
        log::warn!("Pairing file: this computer's record for {id} failed: {e}");
        e.to_string()
    })
}

/// The newer kind of pairing file, after any pairing already running for this phone (so Trust is asked once), with
/// 3 minutes to tap Trust.
async fn newer_pairing_file(device: &Device, app: &String, path: &str) -> Result<(), String> {
    let newer = tokio::time::timeout(TRUST_WAIT, async {
        let _held = loop {
            if let Some(held) = hold(&device.udid) {
                break held;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let asking = || {
            if certificate_reset::is_unattended() {
                return false; // the device refused the pairing it had, and nobody's there to tap Trust
            }
            let device = if device.tablet { "iPad" } else { "iPhone" };
            super::notice(&t!("sidestore_step_pair", device = device));
            true
        };
        device
            .install_remote_pairing_record(app, path, get_data_path(), asking)
            .await
            .map_err(|e| e.to_string())
    });
    let sent = newer.await.unwrap_or_else(|_| {
        Err(format!(
            "no Trust from {} in 3 minutes",
            device.shown_name()
        ))
    });
    match &sent {
        Ok(()) => {
            make_private(&pairing_path(&device.udid));
            log::info!("Pairing file: the newer kind sent to {app}");
            // Refresh from anywhere's own pairing, if it gave way to this one.
            pair_in_background(device.clone());
        }
        Err(e) => log::warn!("Pairing file: the newer kind for {app} failed: {e}"),
    }
    sent
}

/// One pairing at a time for each phone, held until dropped; `None` while another runs.
struct Held(String);

impl Drop for Held {
    fn drop(&mut self) {
        hub()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pairing
            .remove(&self.0);
    }
}

fn hold(udid: &str) -> Option<Held> {
    let mut hub = hub().lock().unwrap_or_else(|e| e.into_inner());
    hub.pairing
        .insert(udid.to_string())
        .then(|| Held(udid.to_string()))
}

/// The phone's remote pairing file, made by Utilities or by `pair_phone`.
pub fn pairing_path(udid: &str) -> PathBuf {
    get_data_path().join(format!("plume_{udid}.plist"))
}

/// Whether the device has a pairing to try: its file is there, and it isn't one paired by a code that refused it (whose
/// file is kept), which waits to be paired again.
pub fn paired(udid: &str) -> bool {
    pairing_path(udid).exists() && !refused(udid)
}

/// The iPhones and iPads this computer has paired with by a code.
pub fn phones_by_code() -> HashSet<String> {
    let phones = sidelight_utils::by_code::phones(&get_data_path());
    phones.into_iter().map(|phone| phone.udid).collect()
}

/// Whether the device is to be paired by its code again before it can be reached.
pub fn needs_code(device: &RefreshDevice) -> bool {
    (device.apple_tv || phones_by_code().contains(&device.udid)) && !paired(&device.udid)
}

/// Whether the device was paired by a code and refused the pairing it has.
pub fn refused(udid: &str) -> bool {
    super::hub_lock().phones.get(udid) == Some(&PhoneState::NeedsCode)
        && pairing_path(udid).exists()
}

/// Makes the phone's remote pairing (it must be on the cable or the same Wi-Fi): one attempt per
/// phone at a time, the Trust notice first, 3 minutes to answer. On "Don't Trust" or no answer it
/// stops until the next trigger. Also stores the phone's Tailscale name for `locate`.
pub async fn pair_phone(device: &Device) {
    // Its code paired it already, for this too.
    if device.phone_by_code() {
        return name_by_code(&get_data_path(), &store_path(), &device.udid);
    }
    // A silent one is paired once it says what it is.
    if device.is_mac || device.usbmuxd_device.is_none() || device.silent() {
        return;
    }
    let udid = device.udid.clone();
    // An Apple TV has no Trust to tap: it's paired by its code, from the device menu.
    if device.apple_tv && !pairing_path(&udid).exists() {
        super::hub_lock().phones.insert(udid, PhoneState::NeedsCode);
        return;
    }
    let Some(_held) = hold(&udid) else {
        return;
    };

    let asking = || {
        let text = t!("remote_trust_notice", phone = device.shown_name()).to_string();
        super::notice(&text);
        hub()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phones
            .insert(udid.clone(), PhoneState::NeedsTrust);
    };
    let pairing = device.ensure_remote_pairing(get_data_path(), asking);
    match tokio::time::timeout(TRUST_WAIT, pairing).await {
        Ok(Ok(_)) => {
            make_private(&pairing_path(&udid));
            log::info!("Refresh from anywhere: {} is paired", device.shown_name());
        }
        Ok(Err(e)) => {
            log::warn!(
                "Refresh from anywhere: pairing {} failed: {e}",
                device.shown_name()
            );
            pairing_ended(&udid);
            return;
        }
        Err(_) => {
            log::warn!(
                "Refresh from anywhere: no answer from {} within 3 minutes",
                device.shown_name()
            );
            pairing_ended(&udid);
            return;
        }
    }
    hub()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phones
        .remove(&udid);

    match device.product_type().await {
        Ok(product) => save_name(&store_path(), &udid, &product),
        Err(e) => log::warn!(
            "Refresh from anywhere: can't read {}'s model: {e}",
            device.shown_name()
        ),
    }
}

/// Saves in `store` the Tailscale name of the device `udid`, a `product`.
fn save_name(store: &Path, udid: &str, product: &str) {
    let name = tailscale_name(product);
    let saved = AccountStore::change(store, |store| {
        let mut link = store
            .get_refresh_device(udid)
            .map(|d| d.remote.clone())
            .unwrap_or_default();
        if link.name.as_deref() == Some(name.as_str()) {
            return Ok(());
        }
        link.name = Some(name);
        store.set_remote_link_sync(udid, link)
    });
    if let Err(e) = saved {
        log::warn!("Refresh from anywhere: can't save {udid}'s Tailscale name: {e}");
    }
}

/// Saves in `store` the Tailscale name of a phone on `dir`'s list of those paired by a code, from its model there.
fn name_by_code(dir: &Path, store: &Path, udid: &str) {
    let phones = sidelight_utils::by_code::phones(dir);
    if let Some(phone) = phones.iter().find(|phone| phone.udid == udid) {
        save_name(store, udid, &phone.model);
    }
}

/// Whether the device is to be paired: the switch is on, and it's in the Auto Refresh list and not too old for it.
/// Not in an automatic update, with maybe nobody there to tap Trust.
fn wanted(store: &AccountStore, udid: &str) -> bool {
    let listed = store.get_refresh_device(udid);
    store.remote_refresh()
        && listed.is_some_and(|d| !super::too_old(d))
        && !certificate_reset::is_unattended()
}

/// Triggers (a), (b) and (c): pairs `device` in the background if it's `wanted`.
pub fn pair_in_background(device: Device) {
    if device.is_mac {
        return;
    }
    if !AccountStore::load_sync(&Some(store_path())).is_ok_and(|s| wanted(&s, &device.udid)) {
        return;
    }
    crate::background::thread(move || {
        match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt.block_on(pair_phone(&device)),
            Err(e) => log::warn!("Refresh from anywhere: {e}"),
        }
    });
}

/// Trigger (a): every Auto Refresh phone connected now.
pub fn pair_connected() {
    let Some(devices) = crate::screen::connected_devices() else {
        return;
    };
    let now: Vec<Device> = devices
        .lock()
        .map(|d| d.values().cloned().collect())
        .unwrap_or_default();
    for device in now {
        pair_in_background(device);
    }
}

/// Finds the phone: the stored address first, then `candidates`. The right one is the one whose
/// door accepts the phone's pairing file; its tunnel is kept. A refusal where only this phone can
/// be (`forgotten`) means the pairing is gone (`PhoneState::unpaired`); nothing found on the account
/// at all, `NoTailscale`.
pub async fn locate_and_open(
    device: &RefreshDevice,
    handle: &TailnetHandle,
    status: &TailnetStatus,
) -> Result<(RemoteLink, TunnelLink), PhoneState> {
    let path = pairing_path(&device.udid);
    let by_code = phones_by_code().contains(&device.udid);
    if !path.exists() {
        return Err(PhoneState::unpaired(device, by_code));
    }
    make_private(&path);
    let known = &device.remote;
    let mut tries: Vec<IpAddr> = known.address.into_iter().collect();
    let found = candidates(status, device);
    for c in &found {
        let ip = match c {
            Candidate::Peer(p) if !p.online => continue,
            Candidate::Peer(p) => p
                .ips
                .iter()
                .copied()
                .find(IpAddr::is_ipv4)
                .or(p.ips.first().copied()),
            Candidate::Address(ip) => Some(*ip),
        };
        if let Some(ip) = ip.filter(|ip| !tries.contains(ip)) {
            tries.push(ip);
        }
    }
    if tries.is_empty() {
        return Err(none_online(device, &found));
    }
    for ip in tries {
        let stored_port = known.port.filter(|_| Some(ip) == known.address);
        match open_at(device, ip, stored_port, handle).await {
            Ok(found) => return Ok(found),
            Err(Tried::NoDoor) => {}
            Err(Tried::NoPairing) => return Err(PhoneState::unpaired(device, by_code)),
            Err(Tried::Failed(sidelight_utils::Error::PairingRefused))
                if forgotten(ip, known, status) =>
            {
                return Err(PhoneState::unpaired(device, by_code));
            }
            Err(Tried::Failed(e)) => {
                log::info!(
                    "Refresh from anywhere: {} didn't answer at one address ({e})",
                    device.shown_name()
                )
            }
        }
    }
    Err(PhoneState::NotReachable)
}

/// No device to try is online: an Apple TV on the account is only out of reach, as every one there is `found`; a
/// phone may be there under another name, so Settings asks for it.
fn none_online(device: &RefreshDevice, found: &[Candidate]) -> PhoneState {
    match device.apple_tv && !found.is_empty() {
        true => PhoneState::NotReachable,
        false => PhoneState::NoTailscale,
    }
}

/// Why a phone's pairing didn't open a tunnel at an address.
enum Tried {
    NoDoor,
    NoPairing,
    Failed(sidelight_utils::Error),
}

/// A tunnel to `device` at `ip` with its pairing file, and where it was reached.
async fn open_at(
    device: &RefreshDevice,
    ip: IpAddr,
    stored_port: Option<u16>,
    handle: &TailnetHandle,
) -> Result<(RemoteLink, TunnelLink), Tried> {
    let connect = |port| async move {
        handle
            .connect(ip, port)
            .await
            .map_err(sidelight_utils::Error::Other)
    };
    let door = find_door(connect, stored_port).await.ok_or(Tried::NoDoor)?;
    let path = pairing_path(&device.udid);
    let mut pairing = idevice::remote_pairing::RpPairingFile::read_from_file(&path)
        .await
        .map_err(|_| Tried::NoPairing)?;
    let tunnel = open_tunnel(connect, door, &mut pairing)
        .await
        .map_err(Tried::Failed)?;
    let link = RemoteLink {
        address: Some(ip),
        port: Some(door),
        last_reached: Some(chrono::Utc::now()),
        ..device.remote.clone()
    };
    Ok((link, tunnel))
}

/// Whether the phone at `ip` is `device`: its pairing tried there alone, which only that phone accepts. A refusal
/// only means another phone, so the pairing is kept (`locate_and_open` takes a refusal at the phone's own address
/// as forgotten). Where it was reached, if it's this phone.
pub async fn is_at(
    device: &RefreshDevice,
    ip: IpAddr,
    handle: &TailnetHandle,
) -> Option<RemoteLink> {
    open_at(device, ip, None, handle)
        .await
        .ok()
        .map(|(link, _)| link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::tailnet::{BackendState, Peer, TailnetStatus};

    #[test]
    fn an_app_that_needs_the_newer_pairing_file_never_gets_the_record() {
        use SignerApp::*;
        for app in [SideStore, LiveContainer, LiveContainerAndSideStore] {
            for (system, want) in [("26.3.1", Kind::Record), ("26.4", Kind::NewerOnly)] {
                assert_eq!(kind(app, Some(system), false), want, "{app:?} {system}");
            }
            assert_eq!(kind(app, Some("27.2.1"), true), Kind::NewerOnly);
            assert_eq!(kind(app, Some("18.6"), true), Kind::Newer);
            assert_eq!(kind(app, Some("17.3.1"), true), Kind::Record, "too old");
        }
        for app in [StikDebug, ByeTunes, AutoCapture] {
            assert_eq!(kind(app, Some("17.4"), false), Kind::NewerOnly, "{app:?}");
            assert_eq!(kind(app, Some("17.3"), false), Kind::Record, "{app:?}");
        }
        // Another app, or a device that didn't say its version, follows the switch.
        for (app, system) in [(Feather, Some("27.2.1")), (SideStore, None)] {
            assert_eq!(kind(app, system, false), Kind::Record);
            assert_eq!(kind(app, system, true), Kind::Newer);
        }
    }

    #[test]
    fn an_automatic_update_never_asks_for_trust() {
        for (kind, paired, near, left) in [
            (Kind::NewerOnly, false, true, true),
            (Kind::Newer, false, true, true),
            (Kind::NewerOnly, true, true, false),
            (Kind::Record, false, true, false),
            (Kind::Record, true, false, true),
            (Kind::NewerOnly, true, false, true),
        ] {
            let case = format!("{kind:?}, paired {paired}, near {near}");
            assert_eq!(leaves(kind, paired, near), left, "{case}");
        }
    }

    #[test]
    fn a_pairing_file_sent_after_its_install_is_waited_for_and_its_failure_told() {
        use std::sync::mpsc::channel;
        let _turn = crate::busy::installs_in_turn();
        let (go, going) = channel::<()>();
        let (told, heard) = channel();
        let work = async move {
            let _ = going.recv(); // a send that takes its time
            Err("Install error: the device went away".to_string())
        };
        in_background(work, move || told.send(()).unwrap());
        assert_eq!(crate::busy::sends(), 1, "held while it's sent");
        go.send(()).unwrap();
        heard.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = std::time::Instant::now();
        while crate::busy::sends() > 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(crate::busy::sends(), 0, "let go once done");
        // One that went in says nothing.
        let (told, heard) = channel();
        in_background(async { Ok(()) }, move || told.send(()).unwrap());
        assert!(heard.recv_timeout(Duration::from_millis(500)).is_err());
        assert_eq!(crate::busy::sends(), 0, "let go once done");
    }

    fn peer(name: &str, os: &str, online: bool, ip: &str) -> Peer {
        Peer {
            name: name.into(),
            os: os.into(),
            ips: vec![ip.parse().unwrap()],
            online,
            key_expiry: None,
            direct: false,
        }
    }

    fn status() -> TailnetStatus {
        TailnetStatus {
            state: BackendState::Running,
            auth_url: None,
            self_name: "sidelight-mac".into(),
            self_ips: Vec::new(),
            self_dns: String::new(),
            key_expiry: None,
            peers: vec![
                peer("home-ipad", "iOS", true, "100.64.0.7"),
                peer("ipad148", "iOS", false, "100.64.0.2"),
                peer("ipad148-1", "iOS", true, "100.64.0.3"),
                peer("ipad148-2", "macOS", true, "100.64.0.4"),
                peer("macbook", "macOS", true, "100.64.0.5"),
            ],
        }
    }

    fn device(name: Option<&str>, typed: Option<&str>, apple_tv: bool) -> RefreshDevice {
        RefreshDevice {
            udid: "u".into(),
            name: "Living Room".into(),
            account: "a".into(),
            apps: Vec::new(),
            is_mac: false,
            remote: RemoteLink {
                name: name.map(Into::into),
                typed_name: typed.map(Into::into),
                ..RemoteLink::default()
            },
            apple_tv,
            tablet: false,
        }
    }

    fn ipad(typed: Option<&str>) -> RefreshDevice {
        device(Some("ipad148"), typed, false)
    }

    fn names(c: &[Candidate]) -> Vec<String> {
        c.iter()
            .map(|c| match c {
                Candidate::Peer(p) => p.name.clone(),
                Candidate::Address(ip) => ip.to_string(),
            })
            .collect()
    }

    #[test]
    fn tailscale_names() {
        assert_eq!(tailscale_name("iPad14,8"), "ipad148");
        assert_eq!(tailscale_name("iPhone17,1"), "iphone171");
        assert_eq!(tailscale_name("iPad8,11"), "ipad811");
    }

    #[test]
    fn candidates_by_model_name() {
        let s = status();
        assert_eq!(
            names(&candidates(&s, &ipad(None))),
            ["ipad148-1", "ipad148"]
        );
    }

    #[test]
    fn candidates_by_typed_address() {
        let s = status();
        assert_eq!(
            names(&candidates(&s, &ipad(Some("100.64.0.9")))),
            ["100.64.0.9"]
        );
        assert_eq!(
            names(&candidates(&s, &ipad(Some("100.64.0.3")))),
            ["ipad148-1", "ipad148"]
        );
    }

    #[test]
    fn an_apple_tv_may_be_any_on_the_account_and_only_one_of_those() {
        let mut s = status();
        assert!(candidates(&s, &device(None, None, true)).is_empty());
        s.peers.extend([
            peer("apple-tv", "tvOS", false, "100.64.0.20"),
            peer("bedroom", "tvOS", true, "100.64.0.21"),
        ]);
        assert_eq!(
            names(&candidates(&s, &device(None, None, true))),
            ["bedroom", "apple-tv"]
        );
        assert_eq!(
            names(&candidates(&s, &ipad(None))),
            ["ipad148-1", "ipad148"]
        );
        s.peers.pop();
        let (tv, phone) = (device(None, None, true), ipad(None));
        let state = |d| none_online(d, &candidates(&s, d));
        assert_eq!(state(&tv), PhoneState::NotReachable); // there, but offline
        assert_eq!(state(&phone), PhoneState::NoTailscale);
        // Another TV refusing the pairing says nothing of this one, even as the only one there.
        let ip = "100.64.0.20".parse().unwrap();
        assert!(!forgotten(ip, &RemoteLink::default(), &s));
    }

    /// The Bin takes a pairing only on `NeedsCable`: an Apple TV's is its only way in at home too.
    #[test]
    fn an_apple_tvs_pairing_never_goes_to_the_bin() {
        let state = |tv| PhoneState::unpaired(&device(None, None, tv), false);
        assert_eq!(state(true), PhoneState::NeedsCode);
        assert_eq!(state(false), PhoneState::NeedsCable);
    }

    /// Nor a phone's paired by a code.
    #[test]
    fn a_phones_only_pairing_never_goes_to_the_bin() {
        let mut phone = ipad(None);
        phone.remote.system = Some("27.3.1".into());
        assert_eq!(PhoneState::unpaired(&phone, true), PhoneState::NeedsCode);
        assert_eq!(PhoneState::unpaired(&phone, false), PhoneState::NeedsCable);
    }

    fn by_code(model: &str) -> Device {
        let udid = "no-such-phone".into();
        let (name, model) = ("My device".into(), model.into());
        sidelight_utils::by_code::Paired { udid, name, model }.device()
    }

    /// On a stack as big as `background`'s, which this work has in the app.
    fn wait<T: Send>(work: impl Future<Output = T> + Send) -> T {
        let runtime = || {
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            runtime.enable_all().build().unwrap().block_on(work)
        };
        std::thread::scope(|scope| {
            let big = std::thread::Builder::new().stack_size(16 * 1024 * 1024);
            big.spawn_scoped(scope, runtime).unwrap().join().unwrap()
        })
    }

    #[test]
    fn a_phone_by_a_code_never_asks_for_trust() {
        let mut phone = by_code("iPhone18,3");
        phone.system = Some("27.3.1".into());
        assert!(!wait(asks_trust(&phone)));
        phone.usbmuxd_device = Some(on_the_cable("no-such-phone"));
        assert!(wait(asks_trust(&phone)));
    }

    #[test]
    fn an_app_needing_the_older_file_says_a_cable_is_needed() {
        let phone = by_code("iPhone18,3");
        let needs = "This app needs the older pairing file, which takes a cable. Plug My device in once, then press \
                     Install Pairing in Settings › Pairing files.";
        let sent = |kind| wait(send(&phone, &"app".into(), SignerApp::Feather, kind));
        assert_eq!(sent(Kind::Record).unwrap_err(), needs);
        assert_eq!(not_sent(&phone, Kind::Record), needs);
        // The newer file's own failure is said, not the older one's.
        assert_ne!(sent(Kind::Newer).unwrap_err(), needs);
        assert!(not_sent(&phone, Kind::Newer).starts_with("Its pairing file didn't go in"));
        let cable = Device::saved("My device", "no-such-phone", false, false);
        assert!(not_sent(&cable, Kind::Record).starts_with("Its pairing file didn't go in"));
    }

    #[test]
    fn a_phone_at_home_by_its_code_is_near() {
        assert!(near(&by_code("iPad14,8")));
        assert!(!near(&by_code("AppleTV14,1"))); // takes no pairing file
        let mut away = Device::saved("My device", "no-such-phone", false, false);
        assert!(!near(&away), "through Tailscale");
        away.usbmuxd_device = Some(on_the_cable("no-such-phone"));
        assert!(near(&away));
    }

    #[test]
    fn a_phone_by_a_code_gets_its_tailscale_name() {
        let dir = std::env::temp_dir().join(format!("sidelight_named_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = r#"[{"udid":"u","name":"My iPhone","model":"iPhone18,3"}]"#;
        std::fs::write(dir.join("paired-phones.json"), list).unwrap();
        let store = dir.join("accounts.json");
        let phone = device(None, None, false);
        AccountStore::change(&store, |s| s.add_or_update_refresh_device_sync(phone)).unwrap();
        name_by_code(&dir, &store, "u");
        name_by_code(&dir, &store, "another");
        let saved = AccountStore::load_sync(&Some(store)).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let name = saved.get_refresh_device("u").unwrap().remote.name.clone();
        assert_eq!(name.as_deref(), Some("iphone183"));
    }

    #[test]
    fn a_refusal_means_forgotten_only_where_the_phone_must_be() {
        let s = status();
        let ip = |a: &str| a.parse::<IpAddr>().unwrap();
        let link = |address: Option<&str>, name: &str| RemoteLink {
            address: address.map(ip),
            name: Some(name.into()),
            ..RemoteLink::default()
        };
        // Where it was last reached.
        assert!(forgotten(
            ip("100.64.0.3"),
            &link(Some("100.64.0.3"), "ipad148"),
            &s
        ));
        // Never reached yet: the only device on the account named after its model.
        assert!(forgotten(ip("100.64.0.7"), &link(None, "home-ipad"), &s));
        // Two named after its model (an old entry and a new one): either could be another phone.
        assert!(!forgotten(ip("100.64.0.3"), &link(None, "ipad148"), &s));
        // Somewhere else altogether.
        assert!(!forgotten(
            ip("100.64.0.9"),
            &link(Some("100.64.0.3"), "ipad148"),
            &s
        ));
    }

    #[cfg(unix)]
    #[test]
    fn pairing_files_are_made_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sidelight_private_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |name: &str| {
            std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        for name in ["plume_U1.plist", "accounts.json"] {
            std::fs::write(dir.join(name), b"x").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        make_all_private(&dir);
        let (pairing, other) = (mode("plume_U1.plist"), mode("accounts.json"));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(pairing, 0o600);
        assert_eq!(other, 0o644);
    }

    fn on_the_cable(udid: &str) -> idevice::usbmuxd::UsbmuxdDevice {
        idevice::usbmuxd::UsbmuxdDevice {
            connection_type: idevice::usbmuxd::Connection::Usb,
            udid: udid.into(),
            device_id: u32::MAX, // no real device's
        }
    }

    /// An Apple TV the device service lists is never told to tap Trust, nor a silent device; only one with a pairing
    /// can have refused it.
    #[test]
    fn only_a_phone_is_asked_to_trust() {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let runtime = runtime.unwrap();
        for (udid, name, apple_tv, state) in [
            ("trust-tv", "Den", true, Some(PhoneState::NeedsCode)),
            ("trust-silent", "", false, None),
        ] {
            let mut device = Device::saved(name, udid, false, apple_tv);
            device.usbmuxd_device = Some(on_the_cable(udid));
            runtime.block_on(pair_phone(&device));
            assert_eq!(super::super::hub_lock().phones.get(udid), state.as_ref());
            assert!(!refused(udid) && !paired(udid));
        }
    }

    /// One on iOS 16 was asked for its cable for ever, and told each time to tap a Trust that never came.
    #[test]
    fn a_phone_too_old_for_it_is_never_paired() {
        let mut store = AccountStore::default();
        store.set_remote_refresh_sync(true).unwrap();
        for (system, pairs) in [
            (Some("16.7.10"), false),
            (Some("17.0"), false),
            (Some("17.3.1"), false),
            (Some("17.4"), true),
            (Some("18.0"), true),
            (Some("27.3.1"), true),
            (None, true), // it hasn't said
        ] {
            let mut phone = device(None, None, false);
            phone.remote.system = system.map(Into::into);
            store.add_or_update_refresh_device_sync(phone).unwrap();
            assert_eq!(wanted(&store, "u"), pairs, "{system:?}");
            let update = certificate_reset::unattended(async { wanted(&store, "u") });
            let (pairs, _) = futures::executor::block_on(update);
            assert!(!pairs, "an automatic update, {system:?}");
        }
    }

    #[test]
    fn a_pairing_not_made_stops_asking_for_trust() {
        let hub = || super::super::hub_lock();
        hub()
            .phones
            .insert("trust-1".into(), PhoneState::NeedsTrust);
        hub()
            .phones
            .insert("trust-2".into(), PhoneState::NotReachable);
        pairing_ended("trust-1");
        pairing_ended("trust-2");
        assert_eq!(hub().phones.get("trust-1"), None);
        assert_eq!(hub().phones.get("trust-2"), Some(&PhoneState::NotReachable));
    }

    #[test]
    fn candidates_by_typed_name() {
        let s = status();
        assert_eq!(
            names(&candidates(&s, &ipad(Some("Home-iPad")))),
            ["home-ipad", "ipad148-1", "ipad148"]
        );
    }
}
