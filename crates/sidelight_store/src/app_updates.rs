//! `app_updates.json`: the apps that update from GitHub, one entry per app per device.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sidelight_core::Error;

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
}

/// One app on one device that updates from its GitHub page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FollowedApp {
    /// 16 hex letters; its folder is `app_updates/<id>/`.
    pub id: String,
    pub udid: String,
    pub device_name: String,
    /// The device is an Apple TV: only tvOS apps go on it.
    pub apple_tv: bool,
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
    pub waiting: Option<Waiting>,
    pub checked_at: Option<DateTime<Utc>>,
    /// Held back: the device now signs with another team.
    pub other_team: bool,
    /// The release whose refusal notice was given, so each is given once.
    pub noticed: Option<String>,
}

/// `app_updates.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AppUpdates {
    pub apps: Vec<FollowedApp>,
    /// The file couldn't be read when loaded, and was kept aside as `app_updates.unreadable.json`.
    #[serde(skip)]
    pub set_aside: bool,
}

impl FollowedApp {
    /// The source, or else the page.
    pub fn place(&self) -> &str {
        match self.source.is_empty() {
            true => &self.page,
            false => &self.source,
        }
    }
}

impl AppUpdates {
    /// The list at `path`; a missing file is an empty list, and an unreadable one is kept aside, never overwritten.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|_| {
            let _ = std::fs::rename(path, path.with_file_name("app_updates.unreadable.json"));
            Self {
                apps: Vec::new(),
                set_aside: true,
            }
        })
    }

    /// Reads the list again, lets `edit` change it, and writes it whole (a new file put in place), so two parts of
    /// the app never undo each other.
    pub fn change(path: &Path, edit: impl FnOnce(&mut AppUpdates)) -> Result<(), Error> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        // A list there but not readable just now is left as it is, never written over with only this change.
        if let Err(e) = std::fs::File::open(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        let mut list = Self::load(path);
        edit(&mut list);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = path.with_file_name("app_updates.json.new");
        std::fs::write(&new, serde_json::to_string_pretty(&list)?)?;
        std::fs::rename(&new, path)?;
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
        assert!(!read.set_aside);
    }

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let read = AppUpdates::load(&scratch("missing"));
        assert!(read.apps.is_empty() && !read.set_aside);
    }

    #[test]
    fn unreadable_file_is_kept_aside() {
        let path = scratch("unreadable");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"apps\":[").unwrap();
        let read = AppUpdates::load(&path);
        assert!(read.apps.is_empty() && read.set_aside);
        let aside = path.with_file_name("app_updates.unreadable.json");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "{\"apps\":[");
        assert!(!path.exists());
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
        assert!(!path.with_file_name("app_updates.json.new").exists());
    }
}
