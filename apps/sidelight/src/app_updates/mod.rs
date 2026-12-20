//! Apps that update from GitHub: their folders and downloads.

pub(crate) mod check;
pub(crate) mod fetch;
pub(crate) mod follow;
pub(crate) mod install;

use std::path::{Path, PathBuf};

/// A followed app's line in the menu.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    UpToDate,
    /// A newer version waits to be installed, and why.
    Waiting {
        version: String,
        why: Why,
    },
    CouldntCheck,
    NoApp,
}

/// Why a newer version waits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Why {
    Reach,
    InUse,
    InUseUnknown,
    Room,
    OtherTeam,
    /// The Apple ID that installed it is signed out, or Apple has stopped it signing.
    SignIn,
    /// The install met a question: it's to be installed from the window.
    ByHand,
    /// Its source gave a checksum before and gives none now: held, never downloaded.
    NoChecksum,
}

use sidelight_utils::github_releases::Reader;
use sidelight_utils::self_update::{Download, Source, download, web_client};

/// `<data>/app_updates/`.
pub(crate) fn folder() -> PathBuf {
    crate::defaults::get_data_path().join("app_updates")
}

/// Downloads, named by checksum.
pub(crate) fn downloads_folder() -> PathBuf {
    folder().join("downloads")
}

/// GitHub, or in a test build a made-up one (SIDELIGHT_TEST_GITHUB).
pub(crate) fn reader() -> Reader {
    let made_up =
        option_env!("SIDELIGHT_TEST_SWITCHES").and(std::env::var("SIDELIGHT_TEST_GITHUB").ok());
    match made_up {
        Some(base) => Reader::local(&base),
        None => Reader::github(),
    }
}

/// A checksum in hex.
pub(crate) fn hex(sha256: &[u8; 32]) -> String {
    hex_of(sha256)
}

/// Bytes in hex.
pub(crate) fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `<checksum>.<ending>` in `into`.
pub(crate) fn kept_as(into: &Path, file: &Download, ending: &str) -> PathBuf {
    into.join(format!("{}.{ending}", hex(&file.key())))
}

/// Why a download stopped, as the self-update box says it.
fn said(error: sidelight_utils::self_update::UpdateError) -> String {
    crate::self_update::words(&error).unwrap_or_else(|| error.to_string())
}

/// Downloads `file` into `into` as `<checksum>.part` (`going` hears the bytes; false stops it), renamed once checked.
pub(crate) async fn fetch(
    file: &Download,
    ending: &str,
    into: &Path,
    going: impl FnMut(u64) -> bool,
) -> Result<PathBuf, String> {
    let kept = kept_as(into, file, ending);
    if kept.exists() {
        return Ok(kept);
    }
    use sidelight_utils::self_update::UpdateError::{Download as Stopped, Saving};
    std::fs::create_dir_all(into).map_err(|e| said(Saving(e.to_string())))?;
    let part = into.join(format!("{}.part", hex(&file.key())));
    let _ = std::fs::remove_file(&part);
    let source = Source {
        latest: file.url.clone(),
        downloads: file.url.clone(),
    };
    let client = web_client(&source).map_err(|e| said(Stopped(e.to_string())))?;
    let got = download(&client, file, &part, going).await;
    if let Err(e) = got {
        let _ = std::fs::remove_file(&part);
        return Err(said(e));
    }
    std::fs::rename(&part, &kept).map_err(|e| said(Saving(e.to_string())))?;
    Ok(kept)
}

/// The room on the downloads' disk.
pub(crate) fn room() -> Option<u64> {
    let into = downloads_folder();
    let _ = std::fs::create_dir_all(&into);
    sidelight_utils::free_space_at(&into)
}

/// Hides each followed app's device name in the log, as Auto Refresh's devices are.
pub(crate) fn hide_device_names(list: &Path) {
    for app in sidelight_store::AppUpdates::load(list).apps {
        sidelight_utils::log_mask::hide(&app.device_name);
    }
}

/// The followed apps.
pub(crate) fn list_path() -> PathBuf {
    crate::defaults::get_data_path().join("app_updates.json")
}

/// Removes an opened download no followed app waits for.
pub(crate) fn let_go(file: &Path) {
    let_go_in(&list_path(), file);
}

/// `let_go`, with the followed list at `list`.
pub(crate) fn let_go_in(list: &Path, file: &Path) {
    let list = sidelight_store::AppUpdates::load(list);
    let mut waited = list.apps.iter().filter_map(|a| a.waiting.as_ref());
    if !waited.any(|w| w.file == file) {
        let _ = std::fs::remove_file(file);
    }
}

// ---- The updater: a look each minute on a thread of its own ----

use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use sidelight_store::{AppUpdates, FollowedApp, Waiting};
use sidelight_utils::github_releases::{Asset, GhRelease, Page, ReadError, Releases};

/// Between looks.
const LOOK_GAP: Duration = Duration::from_secs(60);

/// Check Now's apps: to install in reach (kept until installed), to ask and answer at the next look; look at once.
struct Asked {
    marked: Vec<String>,
    pressed: Vec<String>,
    wake: bool,
}

static ASKED: Mutex<Asked> = Mutex::new(Asked {
    marked: Vec::new(),
    pressed: Vec::new(),
    wake: false,
});
static WAKE: Condvar = Condvar::new();
/// The menu's lines from the last look, by app.
static LINES: Mutex<Option<HashMap<String, Line>>> = Mutex::new(None);

/// GitHub, the downloads and the devices, for the looks.
struct Updater {
    devices: install::Devices,
}

impl check::World for Updater {
    async fn releases(&self, page: &Page) -> Result<Releases, ReadError> {
        reader().releases(page).await
    }
    async fn source(
        &self,
        url: &str,
    ) -> Result<sidelight_utils::app_sources::Source, sidelight_utils::app_sources::ReadError> {
        sidelight_utils::app_sources::fetch_source(url).await
    }
    async fn fetch(
        &self,
        app: &FollowedApp,
        release: &GhRelease,
        asset: &Asset,
    ) -> Result<Option<Waiting>, check::Refused> {
        fetch::fetch(app, release, asset).await
    }
    async fn install(&self, app: &FollowedApp, now_marked: bool) -> Result<check::Done, String> {
        install::install_waiting_with(&self.devices, app, now_marked, &list_path()).await
    }
    fn notice(&self, text: &str) {
        crate::remote::notice(text);
    }
    fn answer(&self, title: &str, text: &str) {
        log::info!("Check Now: {text}");
        crate::notices::show(title, text);
    }
}

/// The updater's own thread, with room for an install nested in a look (a usual thread's 2 MB isn't enough).
fn on_own_thread(work: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("app updates".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(work)
        .expect("App updates need a thread")
}

/// Starts the looks on a thread of their own, after downloads cut off last time are cleared away.
pub(crate) fn start() -> std::thread::JoinHandle<()> {
    on_own_thread(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("App updates need a Tokio runtime");
        fetch::clear_leftovers(&downloads_folder(), &list_path());
        let updater = Updater {
            devices: install::Devices::default(),
        };
        let mut state = check::State::new(Instant::now());
        loop {
            let mut asked = ASKED.lock().unwrap();
            state.pressed = std::mem::take(&mut asked.pressed).into_iter().collect();
            let before: HashSet<String> = asked.marked.iter().cloned().collect();
            drop(asked);
            let mut marked = before.clone();
            runtime.block_on(check::look(&mut state, &updater, &list_path(), &mut marked));
            let mut lines = LINES.lock().unwrap();
            for (id, line) in &state.lines {
                if lines.as_ref().and_then(|l| l.get(id)) != Some(line) {
                    log::info!("App updates: {id} {line:?}");
                }
            }
            *lines = Some(state.lines.clone());
            drop(lines);
            let mut asked = ASKED.lock().unwrap();
            // Kept: marks the look left, and any Check Now made while it ran.
            asked
                .marked
                .retain(|id| marked.contains(id) || !before.contains(id));
            if !asked.wake {
                asked = WAKE.wait_timeout(asked, LOOK_GAP).unwrap().0;
            }
            asked.wake = false;
        }
    })
}

/// Check Now: asked at once and answered by a notice; a waiting update installed once in reach, in use or not.
pub(crate) fn check_now(ids: impl IntoIterator<Item = String>) {
    let mut asked = ASKED.lock().unwrap();
    for id in ids {
        if !asked.marked.contains(&id) {
            asked.marked.push(id.clone());
        }
        if !asked.pressed.contains(&id) {
            asked.pressed.push(id);
        }
    }
    asked.wake = true;
    WAKE.notify_one();
}

/// Stop Updating: the app's entry, its saved files and any download only it waited for, gone.
pub(crate) fn stop_updating(id: &str) {
    stop_in(&list_path(), &folder(), id);
}

fn stop_in(list: &Path, root: &Path, id: &str) {
    let mut released = None;
    let _ = AppUpdates::change(list, |l| {
        if let Some(at) = l.apps.iter().position(|a| a.id == id) {
            released = l.apps.remove(at).waiting.map(|w| w.file);
        }
    });
    let _ = std::fs::remove_dir_all(root.join(id));
    if let Some(file) = released {
        let_go_in(list, &file);
    }
}

/// The menu's line for an app: the last look's, else what its saved entry says.
pub(crate) fn line(app: &FollowedApp) -> Line {
    let looked = LINES
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|l| l.get(&app.id).cloned());
    looked.unwrap_or_else(|| match &app.waiting {
        Some(w) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        None => Line::UpToDate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The devices of followed apps are hidden in the log from the start, as Auto Refresh's are.
    #[test]
    fn followed_devices_are_hidden_in_the_log() {
        let dir = std::env::temp_dir().join(format!("sidelight-hide-{}", std::process::id()));
        let list = dir.join("app_updates.json");
        let mut app = check::tests::followed("a", "U1");
        app.device_name = "Garden Shed iPad".into();
        sidelight_store::AppUpdates::change(&list, |l| l.apps = vec![app]).unwrap();
        hide_device_names(&list);
        assert_eq!(
            sidelight_utils::log_mask::mask("Updating on Garden Shed iPad"),
            "Updating on <device>"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
    use check::tests::{followed, scratch};

    #[test]
    fn stop_updating_removes_its_entry_folder_and_download() {
        let dir = scratch("stop-updating");
        let (list, root, file) = (
            dir.join("app_updates.json"),
            dir.join("app_updates"),
            dir.join("bb.ipa"),
        );
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(&file, b"app").unwrap();
        let mut app = followed("a", "U1");
        app.waiting = Some(Waiting {
            file: file.clone(),
            ..Default::default()
        });
        AppUpdates::change(&list, |l| l.apps = vec![app, followed("b", "U2")]).unwrap();
        stop_in(&list, &root, "a");
        let left: Vec<String> = AppUpdates::load(&list)
            .apps
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(left, ["b"]);
        assert!(!root.join("a").exists() && !file.exists());
    }

    /// An Auto Refresh list (in `accounts.json`) and a followed list, both with the same app on "U1".
    fn both_lists(name: &str) -> (PathBuf, PathBuf, sidelight_store::AccountStore) {
        let dir = scratch(name);
        let list = dir.join("app_updates.json");
        AppUpdates::change(&list, |l| l.apps = vec![followed("a", "U1")]).unwrap();
        let mut store =
            sidelight_store::AccountStore::load_sync(&Some(dir.join("accounts.json"))).unwrap();
        let kept = sidelight_store::RefreshApp {
            path: dir.join("kept"),
            name: Some("Tiny".into()),
            bundle_id: Some("com.example.tiny".into()),
            scheduled_refresh: chrono::Utc::now(),
            resign_owed: false,
            original_bundle_id: None,
        };
        let phone = sidelight_store::RefreshDevice {
            udid: "U1".into(),
            name: "iPhone".into(),
            account: "someone".into(),
            apps: vec![kept],
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
        };
        store.add_or_update_refresh_device_sync(phone).unwrap();
        (dir, list, store)
    }

    #[test]
    fn stop_updating_leaves_auto_refresh() {
        let (dir, list, _) = both_lists("stop-leaves-refresh");
        stop_in(&list, &dir.join("app_updates"), "a");
        let store =
            sidelight_store::AccountStore::load_sync(&Some(dir.join("accounts.json"))).unwrap();
        assert_eq!(
            store.get_refresh_device("U1").map(|p| p.apps.len()),
            Some(1)
        );
        assert!(AppUpdates::load(&list).apps.is_empty());
    }

    #[test]
    fn forget_leaves_updates() {
        let (_, list, mut store) = both_lists("forget-leaves-updates");
        let before = std::fs::read(&list).unwrap();
        assert_eq!(
            crate::refresh::take_off(&mut store, "U1", |_| true).len(),
            1
        );
        assert_eq!(std::fs::read(&list).unwrap(), before);
    }

    /// Said in the self-update box's words, in the person's language.
    #[test]
    fn a_failed_download_is_said_in_words() {
        use sidelight_utils::self_update::UpdateError;
        let check = rust_i18n::t!("update_failed_check").to_string();
        assert_eq!(said(UpdateError::WrongChecksum), check);
        let stopped = rust_i18n::t!("update_failed_download").to_string();
        assert_eq!(said(UpdateError::Download("reset".into())), stopped);
    }

    /// An install inside a look goes far deeper than a window's install: a 2 MB thread overflowed (a test build).
    #[test]
    fn the_updater_thread_has_room_for_an_install() {
        fn deep(n: u32) -> u64 {
            let room = std::hint::black_box([n as u8; 64 * 1024]);
            match n {
                0 => room[0] as u64,
                _ => deep(n - 1) + room[1] as u64,
            }
        }
        let went = on_own_thread(|| {
            std::hint::black_box(deep(100));
        });
        assert!(went.join().is_ok());
    }

    /// Read from the files themselves: a missing phrase would fall back to English unseen.
    #[test]
    fn every_language_has_the_github_words() {
        const PREFIXES: [&str; 12] = [
            "github_",
            "app_update",
            "notice_update",
            "busy_updating",
            "tray_app_update",
            "tray_check_now",
            "tray_open_page",
            "tray_open_website",
            "source_",
            "notice_source",
            "tray_stop_updating",
            "sidestore_",
        ];
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales");
        let read = |lang: &str| -> HashMap<String, String> {
            let text = std::fs::read_to_string(folder.join(format!("{lang}.toml"))).unwrap();
            let pairs = text.lines().filter_map(|l| l.split_once(" = "));
            pairs.map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let marks = |words: &str| {
            let after = words.split("%{").skip(1).filter_map(|r| r.split_once('}'));
            let mut found: Vec<&str> = after.map(|(name, _)| name).collect();
            found.sort();
            found.join(",")
        };
        let english = read("en");
        let ours: Vec<&String> = english
            .keys()
            .filter(|k| PREFIXES.iter().any(|p| k.starts_with(p)))
            .collect();
        assert!(ours.len() >= 40, "the English keys are read");
        let mut wrong = Vec::new();
        for lang in rust_i18n::available_locales!() {
            let words = read(&lang);
            for key in &ours {
                match words.get(*key) {
                    Some(said) if marks(said) == marks(&english[*key]) => {}
                    said => wrong.push(format!("{lang} {key}: {said:?}")),
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} missing or wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn line_before_any_look_comes_from_the_saved_entry() {
        let mut app = followed("never-looked", "U1");
        assert_eq!(line(&app), Line::UpToDate);
        app.waiting = Some(Waiting {
            version: sidelight_store::AppVersion {
                short: "1.1".into(),
                build: String::new(),
            },
            ..Default::default()
        });
        assert_eq!(
            line(&app),
            Line::Waiting {
                version: "1.1".into(),
                why: Why::Reach
            }
        );
    }
}
