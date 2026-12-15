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

/// The end of the "running out" notice: how the phone, or the Apple TV (`tv`), can be reached (no space before it in
/// Chinese and Japanese).
pub fn reach_advice(is_mac: bool, tv: bool, remote_on: bool, device: &str) -> String {
    if is_mac {
        return String::new();
    }
    let advice = match (tv, remote_on) {
        (true, _) => rust_i18n::t!("notice_reach_apple_tv", phone = device),
        (false, true) => rust_i18n::t!("notice_reach_tailscale"),
        (false, false) => rust_i18n::t!("notice_reach_same_wifi", phone = device),
    };
    let gap = match rust_i18n::locale().get(..2) {
        Some("zh" | "ja") => "",
        _ => " ",
    };
    format!("{gap}{advice}")
}

/// Reaches a phone through Tailscale: finds it, opens the tunnel and gives a `Device` that uses it,
/// the phone's new `RemoteLink`, and whether the connection is direct. A pairing the phone refuses
/// goes to the Bin (`NeedsCable`: it needs the cable once more). The state is kept in `Hub.phones`.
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
                device.name,
                link.port,
                if direct {
                    "direct"
                } else {
                    "through a Tailscale relay"
                }
            );
            let phone = Device {
                name: device.name.clone(),
                udid: device.udid.clone(),
                device_id: u32::MAX - 1,
                usbmuxd_device: None,
                tunnel: Some(tunnel),
                is_mac: false,
                tablet: false,
                apple_tv: false,
                wifi_pairing: None,
            };
            Ok((phone, link, direct))
        }
        Err(PhoneState::NeedsCable) => {
            let path = pairing_path(&device.udid);
            if path.exists() {
                log::warn!(
                    "Refresh from anywhere: {} refused its pairing; moving it to the Bin",
                    device.name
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
    sidelight_store::AccountStore::load_sync(&Some(store.to_path_buf()))
        .and_then(|mut s| s.set_remote_link_sync(udid, link))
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
        assert_eq!(
            reach_advice(false, false, true, "My iPad"),
            " Join any Wi-Fi with Tailscale on, or plug it in."
        );
        assert_eq!(
            reach_advice(false, false, false, "My iPad"),
            " Unlock My iPad on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it."
        );
        // An Apple TV is reached on the same Wi-Fi only, with refresh from anywhere on or off.
        for remote_on in [true, false] {
            assert_eq!(
                reach_advice(false, true, remote_on, "Living Room"),
                " Keep Living Room plugged in and on the same Wi-Fi as this computer (asleep is fine), so Sidelight can refresh it."
            );
        }
        assert_eq!(reach_advice(true, false, true, "My Mac"), "");
    }
}
