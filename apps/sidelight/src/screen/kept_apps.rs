//! The apps kept for Auto Refresh, from the tray's menu: Refresh Now, Forget, and the menu's list kept current.
use std::path::Path;
use std::time::{Duration, Instant};

use iced::Task;
use rust_i18n::t;
use sidelight_utils::Device;

use super::{CONNECTED, Message, Sidelight, device_view, saved_settings};
use crate::background::{Threads, run, task};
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

fn remove_folder(folder: &Path) {
    if !folder.exists() {
        return;
    }
    match std::fs::remove_dir_all(folder) {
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
        let phone = self
            .store
            .as_ref()
            .and_then(|s| s.get_refresh_device(&udid));
        if let Some(account) = phone.map(|p| p.account.clone())
            && self
                .store
                .as_ref()
                .is_some_and(|s| s.sign_in_ended(&account))
        {
            self.put_off.remove(&account);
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
                    return;
                };
                let refresher = Refresher::for_refresh_now();
                let refreshed = refresher
                    .refresh_app(&store, phone, kept, &device, None)
                    .await;
                // An ended sign-in was told of where it was marked (install::signed_in).
                if let Err(e) = refreshed
                    && !sidelight_core::sign_in_ended(&e)
                {
                    log::error!("Refresh Now: {:?} on {udid} failed: {e}", kept.path);
                    let (name, phone_name) = (app_name(kept), &phone.name);
                    let text = match sidelight_utils::signing_blocked(&e) {
                        true => signing_blocked_notice(&phone.account),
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
        let Some(store) = super::as_saved(&mut self.store) else {
            return Task::done(Message::UpdateTray);
        };
        let Some(name) = store.get_refresh_device(udid).map(|p| p.name.clone()) else {
            return Task::done(Message::UpdateTray);
        };
        let gone = crate::refresh::take_off(store, udid, |kept| kept.path.to_string_lossy() == app);
        for kept in gone {
            let folder = kept.path.clone();
            #[cfg(target_os = "macos")]
            {
                let name = name.clone();
                let _ = run(Threads::One, move || async move {
                    crate::reminders::remove_reminders(&name, &[kept]).await
                });
            }
            std::thread::spawn(move || remove_folder(&folder));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = name;
        self.store = Some(saved_settings());
        Task::done(Message::UpdateTray)
    }

    /// The settings read again, and the tray's list of kept apps with them.
    /// The icon follows Settings' switch for it, and on Linux the desktop's tray (none without one).
    pub(super) fn update_tray(&mut self) {
        let store = saved_settings();
        let update = self.update_found.is_some();
        let apps = sidelight_store::AppUpdates::load(&crate::app_updates::list_path());
        match (&mut self.tray, crate::tray::wanted(&store)) {
            (Some(tray), true) if tray.fits() => tray.update(&store, &apps, update),
            (_, true) => {
                self.tray = None; // the old one gone before its successor is listed
                self.tray = Tray::new(&store, &apps, update);
            }
            (_, false) => self.tray = None,
        }
        self.store = Some(store);
    }
}
