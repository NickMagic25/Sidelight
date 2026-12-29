//! A new file downloaded and checked: the followed app's, made for its kind of device, and newer than the copy there.

use std::path::{Path, PathBuf};

use sidelight_store::{AppUpdates, AppVersion, FollowedApp, Waiting};
use sidelight_utils::github_releases::{Asset, GhRelease, Verdict, judge, names_apple_tv};
use sidelight_utils::self_update::UpdateError;
use sidelight_utils::{Package, PlistInfoTrait};

use super::check::Refused;

/// Downloads `asset` into the downloads folder (unless kept already) and checks it against `app`.
pub(crate) async fn fetch(
    app: &FollowedApp,
    release: &GhRelease,
    asset: &Asset,
) -> Result<Option<Waiting>, Refused> {
    let into = super::downloads_folder();
    fetch_into(
        app,
        release,
        asset,
        &into,
        &super::list_path(),
        super::no_room,
    )
    .await
}

/// `fetch`, with its folders and the room check given.
pub(crate) async fn fetch_into(
    app: &FollowedApp,
    release: &GhRelease,
    asset: &Asset,
    into: &Path,
    list: &Path,
    no_room: impl Fn(u64) -> Option<u64>,
) -> Result<Option<Waiting>, Refused> {
    let ending = asset
        .name
        .rsplit('.')
        .next()
        .unwrap_or("ipa")
        .to_lowercase();
    let kept = super::kept_as(into, &asset.file, &ending);
    if !kept.exists() && no_room(asset.file.size).is_some() {
        return Err(Refused::Room);
    }
    let file = super::fetch(&asset.file, &ending, into, |_| true)
        .await
        .map_err(not_fetched)?;
    let checked = check(&file, app);
    match &checked {
        Ok(Some((version, _))) => {
            log::info!("{} {} downloaded and checked", app.name, version.short)
        }
        Ok(None) => log::info!(
            "{}'s {} is no newer than the copy there: left",
            app.name,
            release.tag
        ),
        Err(why) => log::warn!("{}'s {} refused: {why:?}", app.name, release.tag),
    }
    let Ok(Some((version, min_os))) = checked else {
        super::let_go_in(list, &file);
        return checked.map(|_| None);
    };
    Ok(Some(Waiting {
        file,
        sha256: super::hex(&asset.file.key()),
        tag: release.tag.clone(),
        date: release.published.clone(),
        version,
        in_use_since: None,
        in_use_last: None,
        min_os,
    }))
}

/// Why a file that didn't download is refused: no room is waited for, as before the download.
fn not_fetched(e: UpdateError) -> Refused {
    match e {
        UpdateError::NoRoom(_) => Refused::Room,
        other => Refused::Download(super::said(other)),
    }
}

/// Why a download that didn't open is refused.
fn unopened(e: sidelight_utils::Error) -> Refused {
    use std::io::ErrorKind::{InvalidData, InvalidInput, UnexpectedEof};
    match e {
        // Damaged inside, or this computer's trouble (a folder it can't write), which is tried again.
        sidelight_utils::Error::Io(e) => match e.kind() {
            UnexpectedEof | InvalidData | InvalidInput => Refused::NotAnApp,
            _ => Refused::Download(e.to_string()),
        },
        sidelight_utils::Error::NoRoom(_) => Refused::Room,
        _ => Refused::NotAnApp,
    }
}

/// Opens `file` as an app: the followed one, for its kind of device; its version if it's to be installed.
fn check(
    file: &PathBuf,
    app: &FollowedApp,
) -> Result<Option<(AppVersion, Option<String>)>, Refused> {
    let package = Package::new(file.clone()).map_err(|e| {
        log::warn!("A checked download doesn't open as an app: {e}");
        unopened(e)
    })?;
    if package.get_bundle_identifier().as_deref() != Some(app.original_id.as_str()) {
        return Err(Refused::OtherApp);
    }
    // An Apple TV's app may be saved as another device's (1.3.0): the file it came from still says what it is.
    let tv = package.for_apple_tv();
    if tv != app.apple_tv && !(tv && names_apple_tv(&app.shape)) {
        return Err(Refused::OtherDevice);
    }
    let version = AppVersion {
        short: package.get_version().unwrap_or_default(),
        build: package.info_string("CFBundleVersion").unwrap_or_default(),
    };
    Ok(match judge(&app.installed, &version, app.use_tests) {
        Verdict::Install => Some((version, package.info_string("MinimumOSVersion"))),
        Verdict::Leave => None,
    })
}

/// At start: every download no followed app waits for (cut off, or left when Sidelight stopped) is removed; none while
/// what's followed isn't known.
pub(crate) fn clear_leftovers(into: &Path, list: &Path) {
    let (Ok(entries), Some(saved)) = (std::fs::read_dir(into), AppUpdates::known(list)) else {
        return;
    };
    let waited: Vec<&Path> = saved
        .apps
        .iter()
        .filter_map(|a| Some(a.waiting.as_ref()?.file.as_path()))
        .collect();
    for path in entries.flatten().map(|e| e.path()) {
        if !waited.contains(&path.as_path()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_updates::check::tests::{followed, scratch};
    use sidelight_utils::self_update::Download;

    /// A made-up app file: its bundle ID, versions, and what it's made for.
    fn app_file(id: &str, short: &str, build: &str, tv: bool) -> Vec<u8> {
        let platform = if tv { "appletvos" } else { "iphoneos" };
        let family = if tv { 3 } else { 1 };
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>{id}</string>
            <key>CFBundleShortVersionString</key><string>{short}</string>
            <key>CFBundleVersion</key><string>{build}</string>
            <key>DTPlatformName</key><string>{platform}</string>
            <key>UIDeviceFamily</key><array><integer>{family}</integer></array></dict></plist>"#
        );
        crate::phone_install::files::tests::zip_of(&[(
            "Payload/Tiny.app/Info.plist",
            plist.as_bytes(),
        )])
    }

    struct Case {
        dir: PathBuf,
        list: PathBuf,
        into: PathBuf,
        release: GhRelease,
        asset: Asset,
    }

    /// `bytes` as release 1.1's file, already downloaded (named by its checksum), with `apps` followed.
    fn case(name: &str, bytes: Vec<u8>, apps: Vec<FollowedApp>) -> Case {
        let dir = scratch(&format!("fetch-{name}")); // check.rs's tests, run at once, have names the same
        let (list, into) = (dir.join("app_updates.json"), dir.join("downloads"));
        std::fs::create_dir_all(&into).unwrap();
        AppUpdates::change(&list, |l| l.apps = apps).unwrap();
        let sha = sidelight_utils::self_update::checksum(&mut bytes.as_slice()).unwrap();
        let asset = Asset {
            name: "Tiny.ipa".into(),
            file: Download {
                url: "https://github.com/o/n/releases/download/1.1/Tiny.ipa".into(),
                size: bytes.len() as u64,
                sha256: Some(sha),
                version: String::new(),
            },
        };
        std::fs::write(
            crate::app_updates::kept_as(&into, &asset.file, "ipa"),
            bytes,
        )
        .unwrap();
        let release = GhRelease {
            tag: "1.1".into(),
            published: "2026-12-16".into(),
            test: false,
            apps: vec![asset.clone()],
            unchecked: Vec::new(),
        };
        Case {
            dir,
            list,
            into,
            release,
            asset,
        }
    }

    fn tiny(installed: &str) -> FollowedApp {
        let mut app = followed("a", "U1");
        app.installed = AppVersion {
            short: installed.into(),
            build: "1".into(),
        };
        app
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn fetched(
        c: &Case,
        app: &FollowedApp,
        no_room: Option<u64>,
    ) -> Result<Option<Waiting>, Refused> {
        run(fetch_into(
            app,
            &c.release,
            &c.asset,
            &c.into,
            &c.list,
            |_| no_room,
        ))
    }

    #[test]
    fn other_bundle_id_refused() {
        let app = tiny("1.0");
        let c = case(
            "other-id",
            app_file("com.example.other", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherApp));
        assert_eq!(
            std::fs::read_dir(&c.into).unwrap().count(),
            0,
            "the refused file goes"
        );
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn iphone_file_for_apple_tv_refused() {
        let mut app = tiny("1.0");
        app.apple_tv = true;
        let c = case(
            "tv",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherDevice));
        let app = tiny("1.0");
        let c = case(
            "phone",
            app_file("com.example.tiny", "1.1", "1", true),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::OtherDevice));
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    /// Every install from the window, a phone's page or an update starts here: a file for the other kind of device is
    /// refused before anything is asked of Apple, whatever it was called; saving it as an .ipa isn't.
    #[test]
    fn the_other_kind_s_app_is_never_installed() {
        use sidelight_utils::{Device, SignerInstallMode, SignerMode, SignerOptions};
        let dir = scratch("install-other-kind");
        std::fs::create_dir_all(&dir).unwrap();
        let said = |tv: bool, install_mode: SignerInstallMode| {
            let file = dir.join("Tiny.ipa");
            std::fs::write(&file, app_file("com.example.tiny", "1.0", "1", tv)).unwrap();
            let options = SignerOptions {
                mode: SignerMode::Pem,
                install_mode,
                ..Default::default()
            };
            let package = Package::new(file).unwrap();
            let phone = Device::saved("Test phone", "U1", false, false);
            let (steps, _told) = std::sync::mpsc::channel();
            let install = crate::install::run_installation(
                &package,
                Some(&phone),
                &options,
                None,
                None,
                &steps,
            );
            run(install).unwrap_err()
        };
        let refused = rust_i18n::t!("error_app_only_for_tv", device = "Test phone");
        let sign_in = rust_i18n::t!("error_sign_in_first");
        assert_eq!(said(true, SignerInstallMode::Install), refused);
        assert_eq!(said(true, SignerInstallMode::Export), sign_in);
        assert_eq!(said(false, SignerInstallMode::Install), sign_in);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #73's entry, word for word: an Apple TV's app saved as another device's by 1.3.0.
    #[test]
    fn an_apple_tv_app_saved_as_another_device_s_is_still_updated() {
        let mut app = tiny("1.5.4");
        app.original_id = "com.example.stream.tv".into();
        app.shape = "streamtvos.ipa".into();
        let file = app_file(&app.original_id, "1.5.7", "1007", true);
        let c = case("issue-73", file, vec![app.clone()]);
        let waiting = fetched(&c, &app, None).unwrap().unwrap();
        assert_eq!(waiting.version.short, "1.5.7");
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    /// A whole, checked download that doesn't open as an app is a refusal, not a failed download to fetch again.
    #[test]
    fn a_checked_file_that_isnt_an_app_is_refused() {
        let app = tiny("1.0");
        let c = case(
            "not-an-app",
            b"not a zip at all".to_vec(),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Err(Refused::NotAnApp));
        assert_eq!(std::fs::read_dir(&c.into).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    /// Damaged inside though its checksum is right: refused, never downloaded again and again.
    #[test]
    fn a_damaged_app_is_refused() {
        let app = tiny("1.0");
        let whole = app_file("com.example.tiny", "1.1", "1", false);
        let name = b"Payload/Tiny.app/Info.plist";
        let at = whole.windows(name.len()).position(|w| w == name).unwrap() + name.len();
        for damaged in [at..at + 1, at + 20..at + 40] {
            let mut bytes = whole.clone();
            bytes[damaged.clone()].iter_mut().for_each(|b| *b ^= 0xff);
            let c = case("damaged", bytes, vec![app.clone()]);
            assert_eq!(
                fetched(&c, &app, None),
                Err(Refused::NotAnApp),
                "{damaged:?}"
            );
            let _ = std::fs::remove_dir_all(&c.dir);
        }
    }

    #[test]
    fn older_left_quietly() {
        let app = tiny("1.2");
        let c = case(
            "older",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        assert_eq!(fetched(&c, &app, None), Ok(None));
        assert_eq!(std::fs::read_dir(&c.into).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn same_version_with_tests_waits_to_install() {
        let mut app = tiny("1.1");
        let c = case(
            "same",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        app.use_tests = true;
        let waiting = fetched(&c, &app, None).unwrap().unwrap();
        assert_eq!(
            (waiting.tag.as_str(), waiting.version.short.as_str()),
            ("1.1", "1.1")
        );
        assert!(waiting.file.exists());
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn shared_download_for_two_devices() {
        let (a, mut b) = (tiny("1.0"), tiny("1.0"));
        (b.id, b.udid) = ("b".into(), "U2".into());
        let c = case(
            "shared",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![a.clone(), b.clone()],
        );
        let first = fetched(&c, &a, None).unwrap().unwrap();
        let second = fetched(&c, &b, None).unwrap().unwrap();
        assert_eq!(first.file, second.file);
        AppUpdates::change(&c.list, |l| {
            l.apps[0].waiting = Some(first.clone());
            l.apps[1].waiting = Some(second.clone());
        })
        .unwrap();
        AppUpdates::change(&c.list, |l| l.apps[0].waiting = None).unwrap();
        crate::app_updates::let_go_in(&c.list, &first.file);
        assert!(first.file.exists(), "the iPad still waits on it");
        AppUpdates::change(&c.list, |l| l.apps[1].waiting = None).unwrap();
        crate::app_updates::let_go_in(&c.list, &first.file);
        assert!(!first.file.exists());
        let _ = std::fs::remove_dir_all(&c.dir);
    }

    #[test]
    fn part_files_removed_at_start() {
        let dir = scratch("parts");
        let into = dir.join("downloads");
        std::fs::create_dir_all(&into).unwrap();
        for name in ["ab.part", "cd.ipa", "ef.ipa"] {
            std::fs::write(into.join(name), b"app").unwrap();
        }
        let mut app = followed("a", "U1");
        app.waiting = Some(Waiting {
            file: into.join("cd.ipa"),
            ..Default::default()
        });
        let list = dir.join("app_updates.json");
        AppUpdates::change(&list, |l| l.apps = vec![app]).unwrap();
        clear_leftovers(&into, &list);
        let left: Vec<_> = std::fs::read_dir(&into)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["cd.ipa"], "only the waiting update's download stays");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What's followed isn't known then, so a waiting update's download may be any of them.
    #[test]
    fn no_download_goes_while_the_list_cant_be_read() {
        let dir = scratch("list-unread");
        let (into, list) = (dir.join("downloads"), dir.join("app_updates.json"));
        std::fs::create_dir_all(&into).unwrap();
        let (waited, cut_off) = (into.join("cd.ipa"), into.join("ab.part"));
        let mut app = followed("a", "U1");
        app.waiting = Some(Waiting {
            file: waited.clone(),
            ..Default::default()
        });
        AppUpdates::change(&list, |l| l.apps = vec![app]).unwrap();
        let whole = std::fs::read_to_string(&list).unwrap();
        let clear = |now: &str| {
            for file in [&waited, &cut_off] {
                std::fs::write(file, b"app").unwrap();
            }
            crate::app_updates::let_go_in(&list, &waited);
            assert!(waited.exists(), "{now}: let go");
            clear_leftovers(&into, &list);
            assert!(waited.exists(), "{now}: cleared at the start");
        };
        let saving = sidelight_core::caught_halfway(&list, &whole);
        clear("half saved");
        saving.join().unwrap();
        assert!(!cut_off.exists(), "the list was read once whole");
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap(); // there, and not to be read
        clear("unreadable");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_disk_that_fills_while_opening_waits_for_room() {
        let refused = unopened(sidelight_utils::Error::NoRoom(1));
        assert!(matches!(refused, Refused::Room), "{refused:?}");
    }

    #[test]
    fn no_room_waits() {
        assert_eq!(not_fetched(UpdateError::NoRoom(1)), Refused::Room);
        let app = tiny("1.0");
        let c = case(
            "room",
            app_file("com.example.tiny", "1.1", "1", false),
            vec![app.clone()],
        );
        std::fs::remove_dir_all(&c.into).unwrap(); // not downloaded yet
        assert_eq!(fetched(&c, &app, Some(10)), Err(Refused::Room));
        let _ = std::fs::remove_dir_all(&c.dir);
    }
}
