//! `app_updates.json`: the apps that update from GitHub, one entry per app per device.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sidelight_core::{DeviceName, Error, Saved, read_or_set_aside, read_saved, replace_file};

/// An app's version as its Info.plist gives it: `CFBundleShortVersionString` and `CFBundleVersion`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppVersion {
    pub short: String,
    pub build: String,
}

/// Who signed a followed app, so its updates sign the same way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Signer {
    /// The account as `accounts.json` names it.
    AppleId(String),
    /// Your own certificate, by its serial number.
    Certificate(String),
}

impl Default for Signer {
    fn default() -> Self {
        Self::AppleId(String::new())
    }
}

/// A newer version downloaded and checked, waiting for the device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Waiting {
    pub file: PathBuf,
    pub sha256: String,
    pub tag: String,
    /// The release's day, year first.
    pub date: String,
    pub version: AppVersion,
    /// When looks began finding the app in use on its device, and last found it so: installed over a day on.
    pub in_use_since: Option<DateTime<Utc>>,
    pub in_use_last: Option<DateTime<Utc>>,
    pub min_os: Option<String>,
}

/// Why the newest release isn't used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefusedWhy {
    OtherApp,
    OtherDevice,
    NotAnApp,
    NoFile,
    NoChecksum,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedRelease {
    pub tag: String,
    pub why: RefusedWhy,
}

/// One app on one device that updates from its GitHub page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FollowedApp {
    /// 16 hex letters; its folder is `app_updates/<id>/`.
    pub id: String,
    /// New with every install and every choice to follow, and left alone by a look at its page or a refresh. Empty until
    /// the first install since this was kept.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub generation: String,
    pub udid: String,
    pub device_name: DeviceName,
    /// The device is an Apple TV: only tvOS apps go on it.
    pub apple_tv: bool,
    /// An iPad, as `RefreshDevice::tablet`.
    pub tablet: bool,
    /// The app's name, for the menu and notices.
    pub name: String,
    /// `owner/name`.
    pub page: String,
    pub source: String,
    pub source_name: String,
    pub source_website: String,
    /// The last file had a checksum.
    pub checksummed: bool,
    pub os_version: String,
    /// The shape of the file picked (`github_releases::shape`).
    pub shape: String,
    pub use_tests: bool,
    /// The bundle ID the app came with, and the one it has on the device.
    pub original_id: String,
    pub installed_id: String,
    /// The team that signed the copy on the device.
    pub team: String,
    pub signer: Signer,
    /// The install's choices, as `SignerOptions` saves them (without a typed version).
    pub options: serde_json::Value,
    pub last_sha256: String,
    pub last_tag: String,
    /// The last release's day, year first.
    pub last_date: String,
    pub installed: AppVersion,
    /// Typed at the install: the device gives it until the first update.
    pub typed_version: Option<String>,
    pub waiting: Option<Waiting>,
    pub checked_at: Option<DateTime<Utc>>,
    /// Held back: the device now signs with another team.
    pub other_team: bool,
    /// The release whose refusal notice was given, so each is given once.
    pub noticed: Option<String>,
    /// `last_sha256`'s version (None from 1.3.0, or if refused).
    pub last_version: Option<AppVersion>,
    pub refused: Option<RefusedRelease>,
}

/// `app_updates.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AppUpdates {
    pub apps: Vec<FollowedApp>,
}

/// Beside the list: the first damaged one.
const ASIDE: &str = "app_updates.unreadable.json";

static SET_ASIDE: AtomicBool = AtomicBool::new(false);
static CHANGING: Mutex<()> = Mutex::new(());

impl FollowedApp {
    /// Its device's name, or kind when it gave none.
    pub fn shown_device(&self) -> &str {
        self.device_name.or_kind(self.apple_tv, self.tablet)
    }

    /// The source, or else the page.
    pub fn place(&self) -> &str {
        match self.source.is_empty() {
            true => &self.page,
            false => &self.source,
        }
    }
}

impl AppUpdates {
    /// The list at `path`, or an empty one when it isn't `known`: to show, never to judge what may be deleted.
    pub fn load(path: &Path) -> Self {
        Self::known(path).unwrap_or_default()
    }

    /// The list at `path` (empty if missing), or `None` while it can't be read, or was damaged with no new one yet.
    pub fn known(path: &Path) -> Option<Self> {
        let read = match read_saved(path) {
            Ok(None) => {
                let _held = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
                Self::to_change(path).ok()
            }
            read => read.ok().flatten(),
        };
        read.filter(|_| path.exists() || !path.with_file_name(ASIDE).exists())
    }

    /// The list, a damaged one kept aside, never overwritten; or why that can't be. `CHANGING` must be held.
    fn to_change(path: &Path) -> std::io::Result<Self> {
        static SAID: AtomicBool = AtomicBool::new(false);
        let kept = match read_or_set_aside(path)? {
            Saved::Damaged(kept) => kept,
            found => return found.or_new(),
        };
        // Told once if it stays there: every look finds it.
        if kept.is_ok() || !SAID.swap(true, Ordering::Relaxed) {
            SET_ASIDE.store(true, Ordering::Relaxed);
        }
        kept.map(|_| Self::default())
    }

    /// Whether a damaged list was found since this was last asked: someone must be told.
    pub fn was_set_aside() -> bool {
        SET_ASIDE.swap(false, Ordering::Relaxed)
    }

    /// Reads the list again, lets `edit` change it, and writes it whole (a new file put in place), so two parts of
    /// the app never undo each other.
    pub fn change(path: &Path, edit: impl FnOnce(&mut AppUpdates)) -> Result<(), Error> {
        let _held = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        // A list there but not readable just now is left as it is, never written over with only this change.
        let mut list = Self::to_change(path)?;
        edit(&mut list);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        replace_file(path, serde_json::to_string_pretty(&list)?.as_bytes())?;
        Ok(())
    }

    pub fn find(&self, udid: &str, original_id: &str) -> Option<&FollowedApp> {
        self.apps
            .iter()
            .find(|a| a.udid == udid && a.original_id == original_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sidelight-app-updates-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("app_updates.json")
    }

    fn app(udid: &str, original: &str) -> FollowedApp {
        FollowedApp {
            id: format!("{udid}-{original}"),
            udid: udid.into(),
            device_name: "iPhone".into(),
            page: "LiveContainer/LiveContainer".into(),
            shape: "livecontainer.ipa".into(),
            original_id: original.into(),
            installed_id: format!("{original}.TEAM"),
            team: "TEAM".into(),
            signer: Signer::AppleId("someone".into()),
            options: serde_json::json!({ "custom_name": "Games" }),
            installed: AppVersion {
                short: "3.8.0".into(),
                build: "1".into(),
            },
            ..FollowedApp::default()
        }
    }

    #[test]
    fn round_trip() {
        let path = scratch("round");
        AppUpdates::change(&path, |list| {
            list.apps.extend([app("a", "x"), app("b", "y")])
        })
        .unwrap();
        let read = AppUpdates::load(&path);
        assert_eq!(read.apps, [app("a", "x"), app("b", "y")]);
    }

    #[test]
    fn a_save_caught_halfway_is_waited_for() {
        let path = scratch("halfway");
        AppUpdates::change(&path, |list| list.apps.push(app("a", "x"))).unwrap();
        let whole = std::fs::read_to_string(&path).unwrap();
        let saving = sidelight_core::caught_halfway(&path, &whole);
        assert_eq!(AppUpdates::load(&path).apps, [app("a", "x")]);
        saving.join().unwrap();
        assert!(!path.with_file_name("app_updates.unreadable.json").exists());
    }

    #[test]
    fn a_nameless_ipad_is_an_ipad() {
        let app: FollowedApp = serde_json::from_str(r#"{"tablet":true}"#).unwrap();
        assert_eq!(app.shown_device(), "iPad");
        let old: FollowedApp = serde_json::from_str("{}").unwrap();
        assert_eq!(old.shown_device(), "iPhone");
    }

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let read = AppUpdates::load(&scratch("missing"));
        assert!(read.apps.is_empty());
    }

    #[test]
    fn unreadable_file_is_kept_aside() {
        let path = scratch("unreadable");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let aside = |name: &str| path.with_file_name(format!("app_updates.{name}.json"));
        // Cut short; and with a byte that isn't text, changed before it was ever loaded.
        for (damaged, kept) in [
            (&b"{\"apps\":["[..], "unreadable"),
            (&b"{\"apps\":[\xff"[..], "unreadable-2"),
        ] {
            std::fs::write(&path, damaged).unwrap();
            AppUpdates::change(&path, |list| list.apps.push(app("a", "x"))).unwrap();
            assert!(AppUpdates::was_set_aside() && !AppUpdates::was_set_aside());
            assert_eq!(std::fs::read(aside(kept)).unwrap(), damaged);
            assert_eq!(AppUpdates::load(&path).apps.len(), 1);
        }
        // It can't be kept aside: left as it is, and the change refused.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = path.parent().unwrap();
            let mode = |m| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(m));
            std::fs::write(&path, "damaged").unwrap();
            mode(0o500).unwrap();
            let changed = AppUpdates::change(&path, |_| {});
            let said = AppUpdates::was_set_aside();
            AppUpdates::load(&path);
            mode(0o700).unwrap();
            assert!(changed.is_err() && said);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "damaged");
            assert!(!AppUpdates::was_set_aside(), "said once");
        }
    }

    /// A list that exists but can't be read just now (no permission, a disk error) is never written over.
    #[cfg(unix)]
    #[test]
    fn a_list_that_cant_be_read_is_never_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("no-permission");
        AppUpdates::change(&path, |list| list.apps.push(app("a", "x"))).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let changed = AppUpdates::change(&path, |list| list.apps.push(app("b", "y")));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(changed.is_err());
        assert_eq!(
            AppUpdates::load(&path).apps.len(),
            1,
            "the saved app is still there"
        );
    }

    #[test]
    fn change_reads_again_first() {
        let path = scratch("change");
        let before = AppUpdates::load(&path);
        AppUpdates::change(&path, |list| list.apps.push(app("a", "x"))).unwrap();
        AppUpdates::change(&path, |list| list.apps.push(app("b", "y"))).unwrap();
        assert!(before.apps.is_empty());
        assert_eq!(AppUpdates::load(&path).apps.len(), 2);
    }

    #[test]
    fn find_by_device_and_id() {
        let path = scratch("find");
        AppUpdates::change(&path, |list| {
            list.apps.extend([app("a", "x"), app("b", "x")])
        })
        .unwrap();
        let read = AppUpdates::load(&path);
        assert_eq!(read.find("b", "x").unwrap().udid, "b");
        assert!(read.find("a", "y").is_none());
    }

    #[test]
    fn written_whole() {
        let path = scratch("whole");
        AppUpdates::change(&path, |list| list.apps.push(app("a", "x"))).unwrap();
        let new = format!("app_updates.{}.new", std::process::id());
        assert!(!path.with_file_name(new).exists());
    }
}
