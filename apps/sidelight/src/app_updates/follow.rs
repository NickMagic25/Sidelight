//! Following an app once it is installed from its GitHub page: the entry in `app_updates.json`, and copies of the
//! files its choices name, so an update is made with the same choices.

use std::path::{Path, PathBuf};

use sidelight_store::{AppUpdates, AppVersion, FollowedApp, Signer};
use sidelight_utils::github_releases::{Verdict, judge};
use sidelight_utils::{Package, PlistInfoTrait, SignerOptions};

use crate::screen::github_link::{FollowSetup, Origin};

/// What an install to a device does to its updates from GitHub (the install page's row).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Following {
    /// Installed from a GitHub link with the row on.
    Start(FollowSetup),
    /// Followed already, the row left on: the version on the device is noted.
    Keep,
    /// Followed already, the row switched off.
    Stop,
}

/// The app on one device as an install left it: what every case below needs.
pub(crate) struct Install<'a> {
    pub udid: &'a str,
    pub device_name: &'a str,
    pub apple_tv: bool,
    pub name: String,
    pub original_id: String,
    pub version: AppVersion,
    pub installed_id: String,
    pub team: String,
    pub signer: Signer,
    pub options: &'a SignerOptions,
    /// The device's iOS as the app went on, when it was read.
    pub os_version: Option<String>,
}

impl<'a> Install<'a> {
    pub fn new(
        device: &'a sidelight_utils::Device,
        package: &Package,
        options: &'a SignerOptions,
        installed: &crate::install::Installed,
        signer: Signer,
    ) -> Self {
        Self {
            udid: &device.udid,
            device_name: &device.name,
            apple_tv: device.apple_tv,
            name: options
                .custom_name
                .clone()
                .or_else(|| package.get_name())
                .unwrap_or_default(),
            original_id: package.get_bundle_identifier().unwrap_or_default(),
            version: AppVersion {
                short: package.get_version().unwrap_or_default(),
                build: package.info_string("CFBundleVersion").unwrap_or_default(),
            },
            installed_id: installed.bundle_id.clone().unwrap_or_default(),
            team: installed.team.clone().unwrap_or_default(),
            signer,
            options,
            os_version: installed.os_version.clone(),
        }
    }
}

/// Starts, keeps or stops following; `list` is `app_updates.json`, `root` the `app_updates/` folder.
pub(crate) fn apply(
    following: Following,
    install: &Install,
    list: &Path,
    root: &Path,
) -> Result<(), String> {
    let (mut failed, mut released) = (None, None);
    AppUpdates::change(list, |saved| {
        let at = saved
            .apps
            .iter()
            .position(|a| a.udid == install.udid && a.original_id == install.original_id);
        match following {
            Following::Stop => {
                if let Some(at) = at {
                    let gone = saved.apps.remove(at);
                    let _ = std::fs::remove_dir_all(root.join(gone.id));
                    released = gone.waiting.map(|w| w.file);
                }
            }
            Following::Keep => {
                if let Some(app) = at.map(|at| &mut saved.apps[at]) {
                    released = noted(app, install);
                }
            }
            Following::Start(setup) => {
                let id = at.map_or_else(
                    || uuid::Uuid::new_v4().simple().to_string()[..16].to_string(),
                    |at| saved.apps[at].id.clone(),
                );
                // Checked before anything changes: an entry already there stays as it was.
                let options = match kept_options(install.options, &root.join(&id)) {
                    Ok(options) => options,
                    Err(e) => {
                        failed = Some(e);
                        return;
                    }
                };
                let mut app = at.map(|at| saved.apps.remove(at)).unwrap_or_default();
                (app.id, app.options) = (id, options);
                app.udid = install.udid.into();
                app.device_name = install.device_name.into();
                app.apple_tv = install.apple_tv;
                app.name = install.name.clone();
                (app.page, app.source, app.source_name, app.source_website) = match setup.from {
                    Origin::Page(page) => {
                        (page.path(), String::new(), String::new(), String::new())
                    }
                    Origin::Source { url, name, website } => (String::new(), url, name, website),
                };
                app.checksummed = setup.checksummed;
                app.os_version = setup.os_version;
                app.shape = sidelight_utils::github_releases::shape(&setup.file_name);
                app.use_tests = setup.use_tests;
                app.original_id = install.original_id.clone();
                app.signer = install.signer.clone();
                app.last_sha256 = crate::app_updates::hex(&setup.sha256);
                app.last_tag = setup.tag;
                app.last_date = setup.date;
                released = app.waiting.take().map(|w| w.file);
                app.noticed = None;
                noted(&mut app, install);
                saved.apps.push(app);
            }
        }
    })
    .map_err(|e| e.to_string())?;
    if let Some(file) = released {
        super::let_go_in(list, &file);
    }
    failed.map_or(Ok(()), Err)
}

/// The copy on the device: its version, bundle ID, team and signer. A waiting update no newer than it is dropped,
/// its download returned to be let go.
fn noted(app: &mut FollowedApp, install: &Install) -> Option<PathBuf> {
    app.installed = install.version.clone();
    app.installed_id = install.installed_id.clone();
    app.team = install.team.clone();
    app.signer = install.signer.clone();
    app.other_team = false;
    if let Some(os) = &install.os_version {
        app.os_version = os.clone();
    }
    let (installed, tests) = (&app.installed, app.use_tests);
    app.waiting
        .take_if(|w| judge(installed, &w.version, tests) == Verdict::Leave)
        .map(|w| w.file)
}

/// The install's choices as saved for its updates: the files they name copied into `folder` and named there, and no
/// typed version (an update brings its own).
fn kept_options(options: &SignerOptions, folder: &Path) -> Result<serde_json::Value, String> {
    let mut options = options.clone();
    options.custom_version = None;
    let keep = |file: &Path, name: String| -> Result<PathBuf, String> {
        if file.starts_with(folder) {
            return Ok(file.to_path_buf());
        }
        let copy = folder.join(name);
        if let Some(parent) = copy.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(file, &copy).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(copy)
    };
    let named = |file: &Path, or: &str| {
        file.file_name()
            .map_or(or.into(), |n| n.to_string_lossy().into_owned())
    };
    if let Some(icon) = &options.custom_icon {
        options.custom_icon = Some(keep(icon, format!("icon-{}", named(icon, "icon.png")))?);
    }
    if let Some(entitlements) = &options.custom_entitlements {
        let name = format!("entitlements-{}", named(entitlements, "entitlements.plist"));
        options.custom_entitlements = Some(keep(entitlements, name)?);
    }
    if let Some(tweaks) = &options.tweaks {
        let mut kept = Vec::new();
        for (i, tweak) in tweaks.iter().enumerate() {
            kept.push(keep(
                tweak,
                format!("tweaks/{i}-{}", named(tweak, "tweak")),
            )?);
        }
        options.tweaks = Some(kept);
    }
    serde_json::to_value(&options).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sidelight_utils::github_releases::page_from_link;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-follow-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn setup() -> FollowSetup {
        FollowSetup {
            from: Origin::Page(page_from_link("o/n").unwrap()),
            tag: "1.2".into(),
            date: "2026-12-14".into(),
            file_name: "Tiny.ipa".into(),
            sha256: [0xab; 32],
            checksummed: true,
            use_tests: false,
            os_version: String::new(),
        }
    }

    pub(crate) fn install(options: &SignerOptions) -> Install<'_> {
        Install {
            udid: "U1",
            device_name: "Phone",
            apple_tv: false,
            name: "Tiny".into(),
            original_id: "com.example.tiny".into(),
            version: AppVersion {
                short: "1.2".into(),
                build: "7".into(),
            },
            installed_id: "com.example.tiny.ABCDE12345".into(),
            team: "ABCDE12345".into(),
            signer: Signer::AppleId("someone".into()),
            options,
            os_version: None,
        }
    }

    #[test]
    fn follow_copies_the_files_it_names() {
        let dir = scratch("copies");
        let (icon, tweak) = (dir.join("my icon.png"), dir.join("Tweak.deb"));
        std::fs::write(&icon, b"png").unwrap();
        std::fs::write(&tweak, b"deb").unwrap();
        let options = SignerOptions {
            custom_icon: Some(icon),
            tweaks: Some(vec![tweak]),
            custom_version: Some("9.9".into()),
            ..Default::default()
        };
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        let app = AppUpdates::load(&list).apps.remove(0);
        let saved: SignerOptions = serde_json::from_value(app.options).unwrap();
        let folder = root.join(&app.id);
        assert_eq!(app.id.len(), 16);
        assert_eq!(saved.custom_icon, Some(folder.join("icon-my icon.png")));
        assert_eq!(saved.tweaks, Some(vec![folder.join("tweaks/0-Tweak.deb")]));
        assert_eq!(
            std::fs::read(folder.join("tweaks/0-Tweak.deb")).unwrap(),
            b"deb"
        );
        assert_eq!(saved.custom_version, None);
        assert_eq!((app.page.as_str(), app.shape.as_str()), ("o/n", "tiny.ipa"));
        assert_eq!(
            (app.last_tag.as_str(), app.installed.build.as_str()),
            ("1.2", "7")
        );
        assert_eq!(app.last_sha256, "ab".repeat(32));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Choices whose files can't be kept (an icon since moved) don't start following: an update installed without
    /// them would be a different app.
    #[test]
    fn choices_not_kept_dont_start_following() {
        let dir = scratch("not-kept");
        let options = SignerOptions {
            custom_icon: Some(dir.join("gone.png")),
            ..Default::default()
        };
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        assert!(apply(Following::Start(setup()), &install(&options), &list, &root).is_err());
        assert!(AppUpdates::load(&list).apps.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn follow_again_keeps_the_id() {
        let dir = scratch("again");
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        let options = SignerOptions::default();
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        let first = AppUpdates::load(&list).apps[0].id.clone();
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        let apps = AppUpdates::load(&list).apps;
        assert_eq!((apps.len(), apps[0].id.as_str()), (1, first.as_str()));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An app followed on "U1" with 1.3 waiting in a file of its own: the folder, list, root and file.
    fn following_with_waiting(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let dir = scratch(name);
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        let options = SignerOptions::default();
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        let file = dir.join("waiting.ipa");
        std::fs::write(&file, b"app").unwrap();
        AppUpdates::change(&list, |l| {
            l.apps[0].waiting = Some(sidelight_store::Waiting {
                file: file.clone(),
                version: AppVersion {
                    short: "1.3".into(),
                    build: "1".into(),
                },
                ..Default::default()
            })
        })
        .unwrap();
        (dir, list, root, file)
    }

    /// Installing again by hand, with the row on: updates sign with what installed it now, and a waiting update no
    /// newer than it is let go.
    #[test]
    fn keep_notes_the_new_install_and_drops_an_older_update() {
        let (dir, list, root, file) = following_with_waiting("keep");
        let options = SignerOptions::default();
        let mut by_hand = install(&options);
        by_hand.version.short = "1.4".into();
        by_hand.signer = Signer::Certificate("fingerprint".into());
        apply(Following::Keep, &by_hand, &list, &root).unwrap();
        let app = AppUpdates::load(&list).apps.remove(0);
        assert_eq!(app.signer, Signer::Certificate("fingerprint".into()));
        assert!(app.waiting.is_none());
        assert!(!file.exists(), "the older update's download goes");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Installing again from the link lets the update that waited go.
    #[test]
    fn follow_again_lets_a_waiting_download_go() {
        let (dir, list, root, file) = following_with_waiting("again-waiting");
        let options = SignerOptions::default();
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        assert!(!file.exists(), "its download goes too");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stop_removes_the_entry_and_its_folder() {
        let dir = scratch("stop");
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        let options = SignerOptions::default();
        apply(Following::Start(setup()), &install(&options), &list, &root).unwrap();
        let id = AppUpdates::load(&list).apps[0].id.clone();
        std::fs::create_dir_all(root.join(&id)).unwrap();
        let file = dir.join("waiting.ipa");
        std::fs::write(&file, b"app").unwrap();
        AppUpdates::change(&list, |l| {
            l.apps[0].waiting = Some(sidelight_store::Waiting {
                file: file.clone(),
                ..Default::default()
            })
        })
        .unwrap();
        apply(Following::Stop, &install(&options), &list, &root).unwrap();
        assert!(AppUpdates::load(&list).apps.is_empty());
        assert!(!root.join(id).exists());
        assert!(!file.exists(), "its download goes too");
        let _ = std::fs::remove_dir_all(dir);
    }
}
