//! Uninstalling an app from Apps and Profiles: off the device, then off Auto Refresh and App Updates, so nothing
//! puts it back.
use std::path::Path;

use rust_i18n::t;
use sidelight_store::{AccountStore, AppUpdates, FollowedApp, RefreshApp, RefreshDevice};
use sidelight_utils::{Bundle, Device, PlistInfoTrait, Uninstalled};

use crate::busy::{self, Holder};
use crate::screen::{connected_devices, kept_apps, not_saved, plain_error::notice_error};

/// How an uninstall ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// Not wanted after all: nothing was touched.
    Kept,
    Gone,
    /// It didn't work, or nobody can tell: what to say.
    Failed(String),
}

/// What's asked first: what goes, and for an app on Auto Refresh (its device's list in `refreshed`) what else ends.
pub(crate) fn question(app: &str, device: &Device, refreshed: Option<&RefreshDevice>) -> String {
    let device_name = device.shown_name();
    let goes = t!(
        "device_view_uninstall_message",
        app = app,
        device = device_name
    );
    let Some(refreshed) = refreshed else {
        return goes.into();
    };
    let stops = t!("device_view_uninstall_stops");
    // On an iOS too old for it, there's no set-up to end.
    if refreshed.apps.len() > 1 || crate::remote::too_old(refreshed) {
        return format!("{goes}\n\n{stops}");
    }
    let last = match device.apple_tv {
        true => t!("auto_refresh_last_app_tv", device = device_name),
        false => t!("auto_refresh_last_app", device = device_name),
    };
    format!("{goes}\n\n{stops}\n\n{last}")
}

/// Asks, then uninstalls. The device is held until Auto Refresh has let go of the app too.
pub(crate) async fn run(
    device: Device,
    app: String,
    bundle_id: String,
    question: String,
) -> Outcome {
    let udid = device.udid.clone();
    if let Some(by) = busy::blocked(&udid, Holder::Uninstall) {
        return Outcome::Failed(busy::refused(by));
    }
    let title = t!("device_view_uninstall_title", app = app);
    if !crate::certificate_reset::ask_to(&title, &question, &t!("device_view_uninstall")) {
        return Outcome::Kept;
    }
    let _held = match busy::hold(&udid, Holder::Uninstall) {
        Ok(held) => held,
        Err(by) => return Outcome::Failed(busy::refused(by)),
    };
    // Sidelight ended half-way would leave the app on Auto Refresh, which would put it back.
    let _let_end = sidelight_utils::let_end();
    // As it's reached now: its cable may have come out while the question waited.
    let now = connected_devices().and_then(|c| c.lock().ok()?.get(&udid).cloned());
    let device = now.unwrap_or(device);
    let became = match crate::install::reach_apple_tv(&device).await {
        Ok(device) => device.uninstall(&bundle_id).await,
        Err(why) => return failed(&app, &why),
    };
    log::info!("Uninstalling {bundle_id} from {udid}: {became:?}");
    let (outcome, let_go) = told(became, &app, device.shown_name());
    if let_go {
        nothing_puts_back(&udid, &bundle_id).await;
    }
    outcome
}

fn failed(app: &str, why: &str) -> Outcome {
    Outcome::Failed(t!("device_view_uninstall_failed", app = app, error = why).into())
}

/// What came of it in words, and whether Auto Refresh is to let go of the app (not one that's still there).
fn told(became: Uninstalled, app: &str, device: &str) -> (Outcome, bool) {
    match became {
        Uninstalled::Gone => (Outcome::Gone, true),
        Uninstalled::Still(e) => (failed(app, &notice_error(&e.to_string())), false),
        Uninstalled::Unsure(_) => {
            let said = t!("device_view_uninstall_unsure", app = app, device = device);
            (Outcome::Failed(said.into()), true)
        }
    }
}

/// Off Auto Refresh, its kept copy and reminders with it, and off App Updates.
async fn nothing_puts_back(udid: &str, bundle_id: &str) {
    match off_auto_refresh(&crate::remote::store_path(), udid, bundle_id) {
        Ok((name, gone)) => kept_apps::clear_away(&name, &gone).await,
        Err(e) => not_saved(&e),
    }
    let followed = AppUpdates::load(&crate::app_updates::list_path()).apps;
    let ours = |a: &&FollowedApp| a.udid == udid && a.installed_id == bundle_id;
    for app in followed.iter().filter(ours) {
        crate::app_updates::stop_updating(&app.id);
    }
}

/// Takes `bundle_id` off device `udid`'s Auto Refresh list: the device's name and the entries taken.
fn off_auto_refresh(
    settings: &Path,
    udid: &str,
    bundle_id: &str,
) -> Result<(String, Vec<RefreshApp>), sidelight_core::Error> {
    let ours = |kept: &RefreshApp| match &kept.bundle_id {
        Some(id) => id == bundle_id,
        // Kept before bundle IDs were noted: its copy says.
        None => {
            let copy = Bundle::new(&kept.path).ok();
            copy.and_then(|c| c.get_bundle_identifier()).as_deref() == Some(bundle_id)
        }
    };
    AccountStore::change(settings, |store| {
        let phone = store.get_refresh_device(udid);
        let name = phone.map(|p| p.shown_name().to_string());
        let gone = crate::refresh::take_off(store, udid, ours)?;
        Ok((name.unwrap_or_default(), gone))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(udid: &str, apps: Vec<RefreshApp>) -> RefreshDevice {
        RefreshDevice {
            udid: udid.into(),
            name: "Test iPad".into(),
            account: "a@example.com".into(),
            apps,
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        }
    }

    /// The last app on Auto Refresh takes its device's set-up with it.
    #[test]
    fn the_question_says_what_else_ends() {
        rust_i18n::set_locale("en");
        let device = Device::saved("Test iPad", "here", false, false);
        let says = |apps: Option<usize>| {
            let app = kept(Path::new("a"), None);
            let phone = apps.map(|n| phone("here", vec![app; n]));
            question("Tiny", &device, phone.as_ref())
        };
        let (plain, one_of_two, last) = (says(None), says(Some(2)), says(Some(1)));
        assert!(plain.contains("Tiny") && plain.contains("Test iPad"));
        assert_eq!(
            one_of_two,
            format!("{plain}\n\n{}", t!("device_view_uninstall_stops"))
        );
        let set_up = t!("auto_refresh_last_app", device = "Test iPad");
        assert_eq!(last, format!("{one_of_two}\n\n{set_up}"));
        let mut old = phone("here", vec![kept(Path::new("a"), None)]);
        old.remote.system = Some("16.7.10".into());
        assert_eq!(question("Tiny", &device, Some(&old)), one_of_two);
    }

    #[test]
    fn auto_refresh_keeps_only_an_app_that_is_still_there() {
        rust_i18n::set_locale("en");
        let lost = || sidelight_utils::Error::Other("heartbeat timeout".into());
        let told = |became| told(became, "Tiny", "Test iPad");
        assert_eq!(told(Uninstalled::Gone), (Outcome::Gone, true));
        let (Outcome::Failed(still), false) = told(Uninstalled::Still(lost())) else {
            panic!("still there")
        };
        let (Outcome::Failed(unsure), true) = told(Uninstalled::Unsure(lost())) else {
            panic!("unsure")
        };
        assert!(
            still.contains("Tiny") && !still.contains("heartbeat"),
            "{still}"
        );
        assert!(
            unsure.contains("Tiny") && unsure.contains("Test iPad"),
            "{unsure}"
        );
        assert_ne!(still, unsure);
    }

    fn kept(path: &Path, bundle_id: Option<&str>) -> RefreshApp {
        RefreshApp {
            path: path.into(),
            name: None,
            bundle_id: bundle_id.map(Into::into),
            scheduled_refresh: chrono::Utc::now(),
            ..Default::default()
        }
    }

    /// Entries made before bundle IDs were noted count too, by their kept copy's own.
    #[test]
    fn an_uninstalled_app_leaves_auto_refresh_and_the_others_stay() {
        let dir = std::env::temp_dir().join(format!("gone-{}", uuid::Uuid::new_v4().simple()));
        let old = dir.join("Old.app");
        std::fs::create_dir_all(&old).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert("CFBundleIdentifier".into(), "com.example.tiny".into());
        plist::to_file_xml(old.join("Info.plist"), &info).unwrap();
        let file = dir.join("accounts.json");
        let apps = vec![
            kept(&dir.join("New.app"), Some("com.example.tiny")),
            kept(&old, None),
            kept(&dir.join("Other.app"), Some("com.example.other")),
            kept(&dir.join("Missing.app"), None),
        ];
        let mut store = AccountStore::empty_at(&file);
        for udid in ["here", "another"] {
            store
                .add_or_update_refresh_device_sync(phone(udid, apps.clone()))
                .unwrap();
        }
        let (name, gone) = off_auto_refresh(&file, "here", "com.example.tiny").unwrap();
        assert_eq!((name.as_str(), gone.len()), ("Test iPad", 2));
        let saved = AccountStore::load_sync(&Some(file)).unwrap();
        let left = |udid: &str| saved.get_refresh_device(udid).unwrap().apps.len();
        assert_eq!((left("here"), left("another")), (2, 4));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
