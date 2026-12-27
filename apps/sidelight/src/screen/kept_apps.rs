//! The apps kept for Auto Refresh, from the tray's menu: Refresh Now, Forget, and the menu's list kept current.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use iced::Task;
use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshApp, RefreshDevice};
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
fn away(phone: &RefreshDevice, kept: &RefreshApp, paired: bool, remote_on: bool) -> String {
    let name = phone.shown_name();
    let said = t!("notice_refresh_away", app = app_name(kept), phone = name);
    let advice = crate::remote::reach::reach_advice(phone, paired, remote_on);
    format!("{said}{advice}")
}

/// `false` if it's still there.
fn remove_folder(folder: &Path) -> bool {
    if !folder.exists() {
        return true;
    }
    match std::fs::remove_dir_all(folder) {
        Ok(()) => log::info!("Deleted app at {folder:?}"),
        Err(e) => {
            log::error!("Failed to delete app at {folder:?}: {e}");
            return false;
        }
    }
    true
}

/// Removes the kept copies of the apps in `gone` from the device called `phone`, and their reminders with `remind`, which
/// says whether that worked. Gives back what still needs doing. An app that's `listed` again since then keeps what it has.
async fn cleared(
    phone: &str,
    gone: Vec<RefreshApp>,
    listed: &[RefreshDevice],
    remind: impl AsyncFn(&RefreshApp) -> bool,
) -> Vec<RefreshApp> {
    let name = crate::refresh::app_name;
    let mut left = Vec::new();
    for mut app in gone {
        let mut kept = listed.iter().flat_map(|device| &device.apps);
        if kept.any(|kept| kept.path == app.path) || remove_folder(&app.path) {
            // A later install may get this very folder.
            app.path = PathBuf::new();
        }
        let mut ours = listed.iter().filter(|device| device.shown_name() == phone);
        let again = ours.any(|device| device.apps.iter().any(|kept| name(kept) == name(&app)));
        let reminded = again || remind(&app).await;
        if app.path != Path::new("") || !reminded {
            left.push(app);
        }
    }
    left
}

/// The kept copies and reminders of apps taken off the list of the device called `phone`, removed.
pub(super) fn clear(phone: &str, gone: Vec<RefreshApp>) {
    clear_then(phone, gone, |_| {});
}

/// The same, and then `then` with those that couldn't be removed.
pub(super) fn clear_then(
    phone: &str,
    gone: Vec<RefreshApp>,
    then: impl FnOnce(Vec<RefreshApp>) + Send + 'static,
) {
    let phone = phone.to_owned();
    let _ = crate::background::run(Threads::One, move || async move {
        let saved = Some(crate::defaults::get_data_path().join("accounts.json"));
        let store = match AccountStore::load_sync(&saved) {
            Ok(store) => store,
            Err(error) => {
                log::error!("Kept apps not removed, as the list can't be read: {error}");
                return then(gone);
            }
        };
        let listed: Vec<RefreshDevice> = store.refreshes().values().cloned().collect();
        #[cfg(target_os = "macos")]
        let remind = async |app: &RefreshApp| {
            crate::reminders::remove_reminders(&phone, std::slice::from_ref(app)).await
                // Without access there are none to look for, unless they're still wanted.
                || !store.remind_on_phone()
                    && crate::reminders::access() != crate::reminders::Access::Granted
        };
        #[cfg(not(target_os = "macos"))]
        let remind = async |_: &RefreshApp| true;
        then(cleared(&phone, gone, &listed, remind).await);
    });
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
                    let paired = crate::remote::setup::paired(&udid);
                    crate::remote::notice(&away(phone, kept, paired, store.remote_refresh()));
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
                    let (name, phone_name) = (app_name(kept), phone.shown_name());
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
        clear(&name, gone);
        Task::done(Message::UpdateTray)
    }

    /// The settings read again, and the tray's list of kept apps with them.
    /// The icon follows Settings' switch for it, and on Linux the desktop's tray (none without one).
    /// Also Apps and Profiles' updates, its device read again when an app on it has been updated.
    pub(super) fn update_tray(&mut self) -> Task<Message> {
        let store = saved_settings();
        let update = crate::tray::Extra {
            update: self.update_found.is_some(),
            linked: self.server.has_link(),
        };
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
            original_bundle_id: None,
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
        let said = away(&phone, &kept, true, false);
        let start = "Couldn't refresh Tiny on Test iPad: it isn't in reach. ";
        assert!(said.starts_with(&format!("{start}Unlock")), "{said}");
        phone.apple_tv = true;
        let said = away(&phone, &kept, true, false);
        assert!(said.starts_with(&format!("{start}Keep")), "{said}");
    }

    /// What couldn't be removed is given back, and nothing a later install of the app has is touched.
    #[tokio::test]
    async fn what_stays_is_said() {
        let root = std::env::temp_dir().join(format!("sidelight-cleared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            RefreshApp {
                path,
                name: Some(name.into()),
                bundle_id: None,
                scheduled_refresh: chrono::Utc::now(),
                resign_owed: false,
                original_bundle_id: None,
            }
        };
        let (one, two) = (app("One"), app("Two"));
        // Its folder can't be removed: it's a file.
        let three = app("Three");
        std::fs::remove_dir(&three.path).unwrap();
        std::fs::write(&three.path, "").unwrap();
        let gone = vec![one.clone(), two.clone(), three.clone()];
        let left = cleared("Phone", gone, &[], async |app| app_name(app) != "Two").await;
        let names: Vec<_> = left.iter().map(app_name).collect();
        assert_eq!(names, ["Two", "Three"]);
        assert!(!one.path.exists() && !two.path.exists());
        assert!(left[0].path == PathBuf::new() && left[1].path == three.path);

        // On the list again, in the very folder: both stay, and the reminder is the new one's.
        std::fs::create_dir_all(&two.path).unwrap();
        let phone = RefreshDevice {
            apps: vec![two.clone()],
            udid: "U1".into(),
            name: "Phone".into(),
            account: String::new(),
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let again = async |_: &RefreshApp| panic!("its reminder is asked for");
        let left = cleared("Phone", vec![two.clone()], &[phone], again).await;
        assert!(left.is_empty() && two.path.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
