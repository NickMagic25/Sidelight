//! Settings' Wi-Fi row in This device: whether the phone can be used without the cable. Once a phone on the cable
//! trusts this computer, its "find me over Wi-Fi" setting is switched on (`sidelight_utils::wifi`).

use std::time::Duration;
#[cfg(target_os = "macos")]
use std::{collections::BTreeSet, sync::Mutex};

use iced::widget::row;
use iced::{Alignment::Center, Element};
use rust_i18n::t;
use sidelight_utils::Device;

use super::Message;
use super::parts::{setting, words};
use crate::appearance::{self, Look};

/// Where the setting stands for a phone on the cable.
#[derive(Debug, Clone, PartialEq)]
pub enum Wifi {
    Checking,
    Ready,
    /// It couldn't be switched on (why is in the log).
    Failed,
}

const TRIES: u32 = 3;
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_secs(15);

/// The phones (by UDID) whose setting has answered that it's on since Sidelight opened.
#[cfg(target_os = "macos")]
static READY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Those, for the Mac to look for on the Wi-Fi once they're unplugged (`sidelight_utils::wifi::keep_listed`).
#[cfg(target_os = "macos")]
pub fn phones_ready() -> BTreeSet<String> {
    READY.lock().unwrap().clone()
}

/// The setting answered. Kept here, not with the window's message: the phone may be unplugged before that arrives.
fn is_on(device: &Device, switched: bool) -> Wifi {
    let how = if switched { " (switched on)" } else { "" };
    log::info!("Wi-Fi of {}: on{how}", device.shown_name());
    #[cfg(target_os = "macos")]
    if !device.is_mac && !device.apple_tv {
        READY.lock().unwrap().insert(device.udid.clone());
    }
    Wifi::Ready
}

/// Switches the phone's setting on, telling the app how it went. A locked or busy phone may answer later: three tries,
/// each given 20 seconds.
pub fn check(device: Device) -> iced::Task<Message> {
    let id = device.device_id;
    super::remote::on_thread(
        move || async move {
            for attempt in 1..=TRIES {
                match tokio::time::timeout(LIMIT, device.show_on_wifi()).await {
                    Ok(Ok(switched)) => return is_on(&device, switched),
                    Ok(Err(e)) => {
                        log::warn!("Wi-Fi of {} (try {attempt}): {e}", device.shown_name())
                    }
                    Err(_) => log::warn!(
                        "Wi-Fi of {} (try {attempt}): no answer",
                        device.shown_name()
                    ),
                }
                if attempt < TRIES {
                    tokio::time::sleep(PAUSE).await;
                }
            }
            Wifi::Failed
        },
        move |state| Message::Wifi(id, state),
    )
}

/// The row for `device`: a phone already on Wi-Fi is ready; one on the cable is as its check left it, or waits for Trust.
pub fn view<'a, M: 'a>(look: Look, device: &Device, state: Option<&Wifi>) -> Element<'a, M> {
    let quiet = look.dim.scale_alpha(0.55);
    let ready = (
        look.green,
        t!("settings_wifi_ready"),
        Some(t!("settings_wifi_ready_help").into()),
    );
    let (colour, value, help) = match state {
        _ if !sidelight_utils::on_cable(device) => ready,
        Some(Wifi::Ready) => ready,
        Some(Wifi::Checking) => (quiet, t!("remote_checking"), None),
        Some(Wifi::Failed) => (
            look.red,
            t!("settings_wifi_failed"),
            Some(t!("settings_wifi_failed_help").into()),
        ),
        None => (
            quiet,
            t!("settings_wifi_waiting"),
            Some(t!("settings_wifi_waiting_help").into()),
        ),
    };
    let value = row![
        appearance::dot(colour),
        words(value, appearance::TEXT, look.text)
    ]
    .spacing(8)
    .align_y(Center);
    setting(look, t!("wifi"), help, value)
}

/// A test build's row on the Settings previews: `SIDELIGHT_PREVIEW_WIFI` = `checking`, `waiting` or `failed`
/// (otherwise ready).
pub fn preview() -> Option<Wifi> {
    match std::env::var("SIDELIGHT_PREVIEW_WIFI").as_deref() {
        Ok("checking") => Some(Wifi::Checking),
        Ok("failed") => Some(Wifi::Failed),
        Ok("waiting") => None,
        _ => Some(Wifi::Ready),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_phone_whose_setting_is_on_is_looked_for_once_unplugged() {
        let device = |udid: &str, is_mac, apple_tv| Device::saved("Test", udid, is_mac, apple_tv);
        assert_eq!(is_on(&device("wifi-on", false, false), true), Wifi::Ready);
        is_on(&device("wifi-tv", false, true), false);
        is_on(&device("wifi-mac", true, false), false);
        let ready = phones_ready();
        assert!(ready.contains("wifi-on"));
        assert!(!ready.contains("wifi-tv") && !ready.contains("wifi-mac"));
    }
}
