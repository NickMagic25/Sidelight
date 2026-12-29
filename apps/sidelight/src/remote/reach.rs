//! The refresh checker's remote route: reaching a phone that's away (docs/refresh-from-anywhere.md).

use chrono::{DateTime, Utc};
use sidelight_store::{RefreshDevice, RemoteLink};
use sidelight_utils::Device;

use super::setup::{locate_and_open, pairing_path};
use super::tailnet::BackendState;
use super::{PhoneState, hub, note_status, ready_handle, to_bin};

/// The most one install sends through Tailscale (the changes, or the whole app): 100 MB through its
/// relays (about 10 to 15 minutes), 1 GB over a direct connection. More waits for the cable or the
/// same Wi-Fi.
pub fn send_limit(direct: bool) -> u64 {
    if direct { 1_000_000_000 } else { 100_000_000 }
}

/// True when the phone already holds a profile for the app that runs later than this computer's
/// record (another computer renewed it): then only the schedule moves.
pub fn already_renewed(on_device: Option<DateTime<Utc>>, ours: DateTime<Utc>) -> bool {
    on_device.is_some_and(|theirs| theirs > ours)
}

/// The end of the "running out" notice: how the phone or the Apple TV can be reached (no space before it in
/// Chinese and Japanese).
pub fn reach_advice(device: &RefreshDevice, needs_code: bool, remote_on: bool) -> String {
    if device.is_mac {
        return String::new();
    }
    let name = device.shown_name();
    let advice = match (device.apple_tv, remote_on && !super::too_old(device)) {
        _ if needs_code => needs_code_notice(device).into(),
        (true, true) => rust_i18n::t!("notice_reach_apple_tv_tailscale", phone = name),
        (true, false) => rust_i18n::t!("notice_reach_apple_tv", phone = name),
        (false, true) => rust_i18n::t!("notice_reach_tailscale"),
        (false, false) => rust_i18n::t!("notice_reach_same_wifi", phone = name),
    };
    let gap = match rust_i18n::locale().get(..2) {
        Some("zh" | "ja") => "",
        _ => " ",
    };
    format!("{gap}{advice}")
}

/// The notice for a device to be paired again by its code.
pub fn needs_code_notice(device: &RefreshDevice) -> String {
    let name = device.shown_name();
    match device.apple_tv {
        true => rust_i18n::t!("remote_needs_code_notice", phone = name),
        false => rust_i18n::t!("remote_needs_code_notice_phone", phone = name),
    }
    .into()
}

/// The notice for an app too big to send to `device` through Tailscale.
pub fn full_install_notice(app: &str, device: &str, tv: bool) -> String {
    match tv {
        true => rust_i18n::t!("remote_needs_full_install_tv", app = app, phone = device),
        false => rust_i18n::t!("remote_needs_full_install", app = app, phone = device),
    }
    .into()
}

/// Reaches a phone or an Apple TV through Tailscale: finds it, opens the tunnel and gives a `Device` that uses it,
/// the phone's new `RemoteLink`, and whether the connection is direct. A pairing the phone refuses
/// goes to the Bin (`NeedsCable`: it needs the cable once more); one made by a code is kept (`NeedsCode`), as the home
/// Wi-Fi uses it too. The state is kept in `Hub.phones`.
pub async fn reach(device: &RefreshDevice) -> Result<(Device, RemoteLink, bool), PhoneState> {
    let result = reach_inner(device).await;
    let state = match &result {
        Ok((_, link, _)) => PhoneState::Ready(link.last_reached.unwrap_or_else(Utc::now)),
        Err(state) => state.clone(),
    };
    hub()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phones
        .insert(device.udid.clone(), state);
    result
}

/// True while Tailscale is still connecting (`NoState` is Go's name before it has read its state).
fn still_starting(state: &BackendState) -> bool {
    matches!(state, BackendState::Starting)
        || matches!(state, BackendState::Other(s) if s == "NoState")
}

async fn reach_inner(device: &RefreshDevice) -> Result<(Device, RemoteLink, bool), PhoneState> {
    let handle = ready_handle().await.ok_or(PhoneState::NotReachable)?;
    let ask = || async {
        let status = handle.status().await;
        note_status(&status);
        status.map_err(|e| {
            log::warn!("Refresh from anywhere: no status from the Tailscale helper: {e}");
            PhoneState::NotReachable
        })
    };
    let mut status = ask().await?;
    // A helper started a moment ago (Sidelight just opened) connects within seconds: wait up to 15.
    for _ in 0..30 {
        if !still_starting(&status.state) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        status = ask().await?;
    }
    if status.state != BackendState::Running {
        return Err(PhoneState::NotReachable);
    }
    match locate_and_open(device, &handle, &status).await {
        Ok((link, tunnel)) => {
            let direct = status
                .peers
                .iter()
                .find(|p| link.address.is_some_and(|ip| p.ips.contains(&ip)))
                .is_some_and(|p| p.direct);
            log::info!(
                "Refresh from anywhere: reached {} at port {:?} ({})",
                device.shown_name(),
                link.port,
                if direct {
                    "direct"
                } else {
                    "through a Tailscale relay"
                }
            );
            let mut phone = Device::away(device.name.clone(), &device.udid, tunnel).await;
            phone.apple_tv |= device.apple_tv;
            phone.tablet |= device.tablet;
            if (phone.apple_tv, phone.tablet) != (device.apple_tv, device.tablet) {
                super::known_kind(&phone);
            }
            crate::update_reminder::reached(&phone).await;
            Ok((phone, link, direct))
        }
        Err(PhoneState::NeedsCable) => {
            let path = pairing_path(&device.udid);
            if path.exists() {
                log::warn!(
                    "Refresh from anywhere: {} refused its pairing; moving it to the Bin",
                    device.shown_name()
                );
                if let Err(e) = to_bin(&path) {
                    log::warn!(
                        "Refresh from anywhere: can't move {} to the Bin: {e}",
                        path.display()
                    );
                }
            }
            Err(PhoneState::NeedsCable)
        }
        Err(state) => Err(state),
    }
}

/// Saves where the phone was reached in the settings file at `store`.
pub fn save_link(store: &std::path::Path, udid: &str, link: RemoteLink) -> Result<(), String> {
    sidelight_store::AccountStore::change(store, |s| s.set_remote_link_sync(udid, link))
        .map_err(|e| e.to_string())
}

/// When the phone's own latest profile for the app in `app` (matched by its App ID) runs out, if
/// it can be read.
pub async fn profile_end_on_phone(device: &Device, app: &std::path::Path) -> Option<DateTime<Utc>> {
    let ours =
        sidelight_core::MobileProvision::load_with_path(app.join("embedded.mobileprovision"))
            .ok()?;
    let app_id = ours
        .entitlements()
        .get("application-identifier")?
        .as_string()?
        .to_string();
    let mut misagent = device.link("plume_profiles").ok()?.misagent().await.ok()?;
    let profiles = misagent.copy_all().await.ok()?;
    profiles
        .into_iter()
        .filter_map(|data| sidelight_core::MobileProvision::load_with_bytes(data).ok())
        .filter(|p| {
            p.entitlements()
                .get("application-identifier")
                .and_then(|v| v.as_string())
                == Some(app_id.as_str())
        })
        .filter_map(|p| {
            p.expiration_date()
                .to_xml_format()
                .parse::<DateTime<Utc>>()
                .ok()
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    #[test]
    fn waits_only_while_tailscale_is_starting() {
        assert!(still_starting(&BackendState::Starting));
        assert!(still_starting(&BackendState::Other("NoState".into())));
        assert!(!still_starting(&BackendState::Running));
        assert!(!still_starting(&BackendState::NeedsLogin));
        assert!(!still_starting(&BackendState::Stopped));
    }

    #[test]
    fn send_limits() {
        assert_eq!(send_limit(false), 100_000_000);
        assert_eq!(send_limit(true), 1_000_000_000);
    }

    #[test]
    fn renewed_elsewhere() {
        let ours = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        assert!(already_renewed(Some(ours + Duration::days(1)), ours));
        assert!(!already_renewed(Some(ours), ours));
        assert!(!already_renewed(None, ours));
    }

    #[test]
    fn advice_lines() {
        let device = |name: &str, apple_tv, is_mac| RefreshDevice {
            udid: "u".into(),
            name: name.into(),
            account: "a".into(),
            apps: Vec::new(),
            is_mac,
            remote: RemoteLink::default(),
            apple_tv,
            tablet: false,
        };
        let ipad = device("My iPad", false, false);
        assert_eq!(
            reach_advice(&ipad, false, true),
            " Join any Wi-Fi with Tailscale on, or plug it in."
        );
        assert_eq!(
            reach_advice(&ipad, false, false),
            " Unlock My iPad on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it."
        );
        // Tailscale is no way to one too old for it.
        let mut old = device("My iPhone", false, false);
        old.remote.system = Some("16.7.10".into());
        assert_eq!(
            reach_advice(&old, false, true),
            " Unlock My iPhone on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it."
        );
        // Saved before it gave a name: its kind, never a gap.
        let nameless = device("", false, false);
        assert_eq!(
            reach_advice(&nameless, false, false),
            " Unlock iPhone on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it."
        );
        let tv = device("Living Room", true, false);
        assert_eq!(
            reach_advice(&tv, false, false),
            " Keep Living Room plugged in and on the same Wi-Fi as this computer (asleep is fine), so Sidelight can refresh it."
        );
        assert_eq!(
            reach_advice(&tv, false, true),
            " Keep Living Room plugged in, with Tailscale on or on your computer's Wi-Fi (asleep is fine), so Sidelight can refresh it."
        );
        assert_eq!(
            reach_advice(&tv, true, true),
            " Pair Living Room again (device menu, Add an Apple TV…), so Sidelight can refresh it."
        );
        // A phone paired by a code goes back to its own line in the menu, not the Apple TV's.
        assert_eq!(
            reach_advice(&ipad, true, true),
            " Pair My iPad again (device menu, Add an iPhone or iPad…), so Sidelight can reach it."
        );
        assert_eq!(reach_advice(&device("My Mac", false, true), true, true), "");
    }

    #[test]
    fn an_app_too_big_for_tailscale() {
        assert_eq!(
            full_install_notice("Game", "My iPad", false),
            "Game needs a full install: plug My iPad in or bring it home."
        );
        assert_eq!(
            full_install_notice("Game", "Living Room", true),
            "Game needs a full install: put this computer on the same Wi-Fi as Living Room."
        );
    }
}
