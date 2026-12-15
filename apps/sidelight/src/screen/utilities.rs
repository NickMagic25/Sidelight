//! Settings' This device and Pairing files: the chosen device and pairing files for its apps.
use std::collections::HashMap;
use std::future::Future;

use iced::{Color, Task};
use rust_i18n::t;
use sidelight_utils::{Device, SignerAppReal};

use super::plain_error::plain_error;
use crate::appearance::Look;
use crate::background::{Threads, run};
use crate::defaults::get_data_path;

/// How a step ended, in green or red: the app list's, or a pairing file's.
#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    failed: bool,
}

impl StatusMessage {
    fn new(text: impl Into<String>, failed: bool) -> Self {
        let text = text.into();
        Self { text, failed }
    }

    pub fn color(&self, look: Look) -> Color {
        if self.failed { look.red } else { look.green }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    RefreshApps,
    /// Each answer names the device (its UDID) it came from: one for a device no longer chosen is dropped.
    AppsLoaded(String, Result<Vec<SignerAppReal>, String>),
    InstallPairingFile(SignerAppReal),
    InstallPairingResult(String, String, Result<(), String>),
    ToggleRPPairing(bool),
}

#[derive(Debug, Clone)]
pub struct UtilitiesScreen {
    pub device: Option<Device>,
    pub installed_apps: Vec<SignerAppReal>,
    pub status_message: Option<StatusMessage>,
    /// Each app's pairing-file outcome, by `app_key`.
    sent: HashMap<String, StatusMessage>,
    pub loading: bool,
}

/// The device's answer, from threads of their own; none (the work stopped) is an error too.
fn answer<T: Send + 'static, F>(
    work: impl FnOnce() -> F + Send + 'static,
) -> Task<Result<T, String>>
where
    F: Future<Output = Result<T, String>> + 'static,
{
    let answered = run(Threads::Many, work);
    Task::future(async move {
        answered
            .await
            .unwrap_or_else(|_| Err("Failed to receive result".to_string()))
    })
}

impl UtilitiesScreen {
    pub fn new(device: Option<Device>) -> Self {
        Self {
            device,
            installed_apps: Vec::new(),
            status_message: None,
            sent: HashMap::new(),
            loading: false,
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::RefreshApps => {
                self.status_message = None;
                self.sent.clear();
                match self.device.clone() {
                    // The Mac's own apps aren't listed, nor an Apple TV's (none takes a pairing file).
                    Some(device) if device.is_mac || device.apple_tv => Task::none(),
                    Some(device) => {
                        self.loading = true;
                        let udid = device.udid.clone();
                        answer(move || async move {
                            let apps = device.installed_apps().await;
                            apps.map_err(|e| format!("Failed to load apps: {}", e))
                        })
                        .map(move |apps| Message::AppsLoaded(udid.clone(), apps))
                    }
                    None => {
                        self.loading = true;
                        let none = Err(t!("error_no_device").to_string());
                        Task::done(Message::AppsLoaded(String::new(), none))
                    }
                }
            }
            Message::AppsLoaded(udid, _) | Message::InstallPairingResult(udid, ..)
                if !self.is_chosen(&udid) =>
            {
                Task::none()
            }
            Message::AppsLoaded(_, apps) => {
                self.loading = false;
                (self.installed_apps, self.status_message) = match apps {
                    Ok(apps) => (apps, None),
                    Err(e) => (
                        Vec::new(),
                        Some(StatusMessage::new(plain_error(&e).body, true)),
                    ),
                };
                Task::none()
            }
            Message::InstallPairingFile(app) => {
                let Some(device) = self.device.clone() else {
                    return Task::none();
                };
                let (udid, key) = (device.udid.clone(), Self::app_key(&app));
                let bundle_id = app.bundle_id.clone().unwrap_or_default();
                let place = app.app.pairing_file_path().unwrap_or_default();
                answer(move || async move {
                    if crate::remote::setup::newer_pairing_files() {
                        let sent = device.install_remote_pairing_record(
                            &bundle_id,
                            &place,
                            get_data_path(),
                        );
                        sent.await
                            .map_err(|e| format!("Failed to install remote pairing record: {}", e))
                    } else {
                        let sent = device.install_pairing_record(&bundle_id, &place);
                        sent.await
                            .map_err(|e| format!("Failed to install pairing record: {}", e))
                    }
                })
                .map(move |sent| Message::InstallPairingResult(udid.clone(), key.clone(), sent))
            }
            Message::InstallPairingResult(_, key, sent) => {
                let outcome = match sent {
                    Ok(()) => StatusMessage::new(t!("utilities_device_paired_success"), false),
                    Err(e) => StatusMessage::new(plain_error(&e).body, true),
                };
                self.sent.insert(key, outcome);
                Task::none()
            }
            // Saved by the app; the apps' answers were for the other kind of file.
            Message::ToggleRPPairing(_) => Task::done(Message::RefreshApps),
        }
    }

    pub fn app_status(&self, app: &SignerAppReal) -> Option<&StatusMessage> {
        self.sent.get(&Self::app_key(app))
    }

    /// Whether `udid` is the chosen device's (none for no device).
    fn is_chosen(&self, udid: &str) -> bool {
        self.device.as_ref().map_or("", |d| d.udid.as_str()) == udid
    }

    /// An app told apart by its bundle ID, else by its name.
    fn app_key(app: &SignerAppReal) -> String {
        app.bundle_id.clone().unwrap_or_else(|| app.app.to_string())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn device(udid: &str, is_mac: bool) -> Device {
        Device {
            name: "Test".into(),
            udid: udid.into(),
            device_id: 1,
            usbmuxd_device: None,
            tunnel: None,
            is_mac,
            tablet: false,
            apple_tv: false,
            wifi_pairing: None,
        }
    }

    #[test]
    fn this_mac_shows_no_error() {
        assert!(
            UtilitiesScreen::new(Some(device("mac", true)))
                .status_message
                .is_none()
        );
    }

    #[test]
    fn another_devices_answers_are_ignored() {
        let mut screen = UtilitiesScreen::new(Some(device("ipad", false)));
        screen.loading = true;
        let app = SignerAppReal::from_bundle_identifier(Some("com.example.one"));
        let _ = screen.update(Message::AppsLoaded("iphone".into(), Ok(vec![app.clone()])));
        let _ = screen.update(Message::InstallPairingResult(
            "iphone".into(),
            "com.example.one".into(),
            Ok(()),
        ));
        assert!(screen.installed_apps.is_empty() && screen.loading);
        assert!(screen.status_message.is_none() && screen.app_status(&app).is_none());
        let _ = screen.update(Message::AppsLoaded("ipad".into(), Ok(vec![app])));
        assert_eq!(screen.installed_apps.len(), 1);
        assert!(!screen.loading);
    }

    #[test]
    fn no_device_ends_the_loading() {
        let mut screen = UtilitiesScreen::new(None);
        screen.loading = true;
        let _ = screen.update(Message::AppsLoaded(
            String::new(),
            Err("No device connected".into()),
        ));
        assert!(!screen.loading);
    }
}
