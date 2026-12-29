//! The apps kept for Auto Refresh, from the tray's menu: Refresh Now, Forget, and the menu's list kept current.
use std::path::Path;
use std::time::{Duration, Instant};

use iced::Task;
use rust_i18n::t;
use sidelight_store::{RefreshApp, RefreshDevice};
use sidelight_utils::Device;

use super::{CONNECTED, Message, Sidelight, device_view, saved_settings};
use crate::background::{Threads, task};
use crate::refresh::{ConnectedDevices, Refresher, app_name, signing_blocked_notice};
use crate::tray::Tray;

/// How long Refresh Now waits for the device to come in reach.
const WAIT: Duration = Duration::from_secs(60);

/// The device once it's in reach, looked for each second until `WAIT` has gone.
async fn in_reach(connected: &ConnectedDevices, udid: &str) -> Option<Device> {
    let since = Instant::now();
    loop {
        let found = connected.lock().ok().and_then(|c| c.get(udid).cloned());
        if found.is_some() || since.elapsed() > WAIT {
            return found;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Refresh Now's words for a device that didn't come in reach, and how it can be.
fn away(phone: &RefreshDevice, kept: &RefreshApp, needs_code: bool, remote_on: bool) -> String {
    let name = phone.shown_name();
    let said = t!("notice_refresh_away", app = app_name(kept), phone = name);
    let advice = crate::remote::reach::reach_advice(phone, needs_code, remote_on);
    format!("{said}{advice}")
}

/// Removes the copies and reminders of apps now off Auto Refresh on the device called `device`.
pub(crate) async fn clear_away(device: &str, gone: &[RefreshApp]) {
    gone.iter().for_each(|kept| remove_folder(&kept.path));
    #[cfg(target_os = "macos")]
    crate::reminders::remove_reminders(device, gone).await;
    #[cfg(not(target_os = "macos"))]
    let _ = device;
}

fn remove_folder(folder: &Path) {
    if !folder.exists() {
        return;
    }
    match sidelight_utils::remove_all(folder) {
        Ok(()) => log::info!("Deleted app at {folder:?}"),
        Err(e) => log::error!("Failed to delete app at {folder:?}: {e}"),
    }
}

impl Sidelight {
    /// Renews the kept app at folder `app` on the device `udid` now, away from Auto Refresh's own passes. Apps and
    /// Profiles hears when it ends, however it ends.
    pub(super) fn refresh_now(&mut self, udid: String, app: String) -> Task<Message> {
        let ended = {
            let (udid, app) = (udid.clone(), app.clone());
            move |()| {
                Message::DeviceView(device_view::Message::Refreshed(udid.clone(), app.clone()))
            }
        };
        // Its Apple ID must sign in again first: the window's box says so.
        let ended_sign_in = self.store.as_ref().and_then(|s| {
            let phone = s.get_refresh_device(&udid)?;
            let kept = phone
                .apps
                .iter()
                .find(|a| a.path.to_string_lossy() == app)?;
            Some(s.signer_of(phone, kept)).filter(|signer| s.sign_in_ended(signer))
        });
        if let Some(account) = ended_sign_in {
            self.put_off.remove(account);
            return Task::batch([Task::done(Message::ShowWindow), Task::done(ended(()))]);
        }
        let Some((connected, store)) = CONNECTED.get().cloned().zip(self.store.clone()) else {
            return Task::batch([Task::done(Message::UpdateTray), Task::done(ended(()))]);
        };
        let refreshing = task(
            Threads::One,
            move || async move {
                let Some(phone) = store.get_refresh_device(&udid) else {
                    return;
                };
                let Some(kept) = phone.apps.iter().find(|a| a.path.to_string_lossy() == app) else {
                    return;
                };
                log::info!("Refresh Now: {:?} on {udid}, once it's in reach", kept.path);
                let Some(device) = in_reach(&connected, &udid).await else {
                    log::error!("Refresh Now: {udid} wasn't in reach within a minute");
                    let needs_code = crate::remote::setup::needs_code(phone);
                    crate::remote::notice(&away(phone, kept, needs_code, store.remote_refresh()));
                    return;
                };
                let refresher = Refresher::for_refresh_now();
                let refreshed = refresher.refresh_app(&kept.path, &device, None).await;
                // An ended sign-in was told of where it was marked (install::signed_in).
                if let Err(e) = refreshed
                    && !sidelight_core::sign_in_ended(&e)
                {
                    log::error!("Refresh Now: {:?} on {udid} failed: {e}", kept.path);
                    let (name, phone_name) = (app_name(kept), phone.shown_name());
                    let text = match sidelight_utils::signing_blocked(&e) {
                        true => signing_blocked_notice(store.signer_of(phone, kept)),
                        false => t!(
                            "notice_refresh_failed",
                            app = name,
                            phone = phone_name,
                            error = super::plain_error::notice_error(&e)
                        )
                        .to_string(),
                    };
                    crate::remote::notice(&text);
                }
            },
            ended,
        );
        Task::batch([Task::done(Message::UpdateTray), refreshing])
    }

    /// No longer refreshes the app at folder `app` on device `udid`: its kept copy and any reminder go.
    pub(super) fn forget(&mut self, udid: &str, app: &str) -> Task<Message> {
        let phone = self.store.as_ref().and_then(|s| s.get_refresh_device(udid));
        let Some(name) = phone.map(|p| p.shown_name().to_string()) else {
            return Task::done(Message::UpdateTray);
        };
        let mut gone = Vec::new();
        super::change_settings(&mut self.store, |store| {
            let ours = |kept: &RefreshApp| kept.path.to_string_lossy() == app;
            gone = crate::refresh::take_off(store, udid, ours)?;
            Ok(())
        });
        // Nobody waits for its answer.
        drop(crate::background::run(Threads::One, move || async move {
            clear_away(&name, &gone).await
        }));
        Task::done(Message::UpdateTray)
    }

    /// The settings read again, and the tray's list of kept apps with them.
    /// The icon follows Settings' switch for it, and on Linux the desktop's tray (none without one).
    /// Also Apps and Profiles' updates, its device read again when an app on it has been updated.
    pub(super) fn update_tray(&mut self) -> Task<Message> {
        let store = saved_settings();
        let update = self.update_found.is_some();
        let apps = sidelight_store::AppUpdates::load(&crate::app_updates::list_path());
        let changed = match &mut self.screen {
            super::Screen::Device(page) => page.note_updates(&apps).then(|| page.device.clone()),
            _ => None,
        };
        match (&mut self.tray, crate::tray::wanted(&store)) {
            (Some(tray), true) if tray.fits() => tray.update(&store, &apps, update),
            (_, true) => {
                self.tray = None; // the old one gone before its successor is listed
                self.tray = Tray::new(&store, &apps, update);
            }
            (_, false) => self.tray = None,
        }
        #[cfg(target_os = "linux")]
        crate::gtk_turn::take(); // the icon and menu may be GTK's
        self.store = Some(store);
        changed.map_or_else(Task::none, |device| self.read_device(device))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_now_says_a_device_is_out_of_reach() {
        rust_i18n::set_locale("en");
        let kept = RefreshApp {
            path: "/kept/Tiny.app".into(),
            name: Some("Tiny".into()),
            bundle_id: None,
            scheduled_refresh: chrono::Utc::now(),
            resign_owed: false,
            ..Default::default()
        };
        let mut phone = RefreshDevice {
            udid: "U".into(),
            name: "Test iPad".into(),
            account: "a@example.com".into(),
            apps: vec![],
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let said = away(&phone, &kept, false, false);
        let start = "Couldn't refresh Tiny on Test iPad: it isn't in reach. ";
        assert!(said.starts_with(&format!("{start}Unlock")), "{said}");
        phone.apple_tv = true;
        let said = away(&phone, &kept, false, false);
        assert!(said.starts_with(&format!("{start}Keep")), "{said}");
    }
}
