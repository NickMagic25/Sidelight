//! Apps that update from GitHub: their folders and downloads.

pub(crate) mod check;
pub(crate) mod fetch;
pub(crate) mod follow;
pub(crate) mod install;

use std::path::{Path, PathBuf};

/// A followed app's line in the menu.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    /// Not looked at yet since Sidelight started, or being looked at now.
    Checking,
    UpToDate,
    /// A newer version waits to be installed, and why.
    Waiting {
        version: String,
        why: Why,
    },
    Installing {
        version: String,
    },
    Refused {
        version: String,
        why: RefusedWhy,
    },
    CouldntCheck,
    NoApp,
}

impl Line {
    /// Being looked at or installed now: Check Now has nothing to add.
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Line::Checking | Line::Installing { .. })
    }

    /// Something went wrong or needs someone.
    pub(crate) fn warns(&self) -> bool {
        match self {
            Line::Checking | Line::UpToDate | Line::Installing { .. } => false,
            Line::Waiting { why, .. } => {
                !matches!(why, Why::Reach | Why::Turn | Why::InUse | Why::InUseUnknown)
            }
            Line::Refused { .. } | Line::CouldntCheck | Line::NoApp => true,
        }
    }
}

/// Why a newer version waits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Why {
    Reach,
    /// In reach, while another app is installed or refreshed.
    Turn,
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
    Download,
    /// When it's tried again.
    Failed(std::time::SystemTime),
    Pair,
    Gone,
    System,
}

use rust_i18n::t;
use sidelight_utils::github_releases::Reader;
use sidelight_utils::self_update::{Download, Source, UpdateError, download, web_client};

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

/// Why a download stopped: as the self-update box says it, but for what names an update or GitHub there.
pub(crate) fn said(error: UpdateError) -> String {
    match error {
        UpdateError::Saving(_) => t!("devsvc_save_failed").into(),
        UpdateError::WrongChecksum => t!("download_not_as_listed").into(),
        error => crate::self_update::words(&error).unwrap_or_else(|| error.to_string()),
    }
}

/// Downloads `file` into `into` as a `.part` of its own (`going` hears the bytes; false stops it), renamed once
/// checked: a box and the updater may want one file at once.
pub(crate) async fn fetch(
    file: &Download,
    ending: &str,
    into: &Path,
    going: impl FnMut(u64) -> bool,
) -> Result<PathBuf, UpdateError> {
    let kept = kept_as(into, file, ending);
    if kept.exists() {
        return Ok(kept);
    }
    use UpdateError::{Download as Stopped, Saving};
    std::fs::create_dir_all(into).map_err(|e| Saving(e.to_string()))?;
    let own = uuid::Uuid::new_v4().simple();
    let part = into.join(format!("{}.{own}.part", hex(&file.key())));
    let source = Source {
        latest: file.url.clone(),
        downloads: file.url.clone(),
    };
    let client = web_client(&source).map_err(|e| Stopped(e.to_string()))?;
    let got = match download(&client, file, &part, going).await {
        Ok(()) if kept.exists() => Ok(kept), // another download of it came first, and may be open
        Ok(()) => match std::fs::rename(&part, &kept) {
            Ok(()) => return Ok(kept),
            Err(e) => Err(Saving(e.to_string())),
        },
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&part);
    got
}

/// The bytes a download of `size` needs free on this computer, when there's no room for it and for opening it.
pub(crate) fn no_room(size: u64) -> Option<u64> {
    let into = downloads_folder();
    let _ = std::fs::create_dir_all(&into);
    match sidelight_utils::room_to_download(&into, size) {
        Err(sidelight_utils::Error::NoRoom(needed)) => Some(needed),
        _ => None,
    }
}

/// Hides each followed app's device name in the log, as Auto Refresh's devices are.
pub(crate) fn hide_device_names(list: &Path) {
    for app in sidelight_store::AppUpdates::load(list).apps {
        let name = app.device_name.given();
        name.into_iter().for_each(sidelight_utils::log_mask::hide);
    }
}

/// The followed apps.
pub(crate) fn list_path() -> PathBuf {
    crate::defaults::get_data_path().join("app_updates.json")
}

/// Removes an opened download no followed app waits for; kept for `clear_leftovers` while that isn't known.
pub(crate) fn let_go(file: &Path) {
    let_go_in(&list_path(), file);
}

/// `let_go`, with the followed list at `list`.
pub(crate) fn let_go_in(list: &Path, file: &Path) {
    let Some(list) = sidelight_store::AppUpdates::known(list) else {
        return;
    };
    let mut waited = list.apps.iter().filter_map(|a| a.waiting.as_ref());
    if !waited.any(|w| w.file == file) {
        let _ = std::fs::remove_file(file);
    }
}

// ---- The updater: a look each minute on a thread of its own ----

use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use sidelight_store::{AppUpdates, FollowedApp, RefusedWhy, Waiting};
use sidelight_utils::github_releases::{Asset, GhRelease, Page, ReadError, Releases};

/// Between looks.
const LOOK_GAP: Duration = Duration::from_secs(60);

/// The wait after a look, `running` since the start: what's left of the first minute, then `LOOK_GAP`.
fn until_next(running: Duration) -> Duration {
    let left = check::FIRST_LOOK.saturating_sub(running);
    if left.is_zero() { LOOK_GAP } else { left }
}

/// Check Now's apps: to install in reach (kept until installed), to ask and answer at the next look; look at once.
struct Asked {
    marked: Vec<String>,
    pressed: Vec<String>,
    wake: bool,
    waits_over: bool,
}

impl Asked {
    /// Kept after a look: the marks it left of those it had `before`, and any Check Now made while it ran.
    fn keep_marks(&mut self, before: &HashSet<String>, left: &HashSet<String>) {
        let again = &self.pressed;
        self.marked
            .retain(|id| left.contains(id) || !before.contains(id) || again.contains(id));
    }
}

static ASKED: Mutex<Asked> = Mutex::new(Asked {
    marked: Vec::new(),
    pressed: Vec::new(),
    wake: false,
    waits_over: false,
});
static WAKE: Condvar = Condvar::new();
/// The menu's lines, by app, as the look going on leaves them.
static LINES: Mutex<Option<HashMap<String, Line>>> = Mutex::new(None);
/// How many times a line changed, for the menu to be made again at once.
static CHANGES: Mutex<u64> = Mutex::new(0);
static CHANGED: Condvar = Condvar::new();

fn show_lines(new: &HashMap<String, Line>) {
    let mut lines = LINES.lock().unwrap();
    if lines.as_ref() == Some(new) {
        return;
    }
    for (id, line) in new {
        if lines.as_ref().and_then(|l| l.get(id)) != Some(line) {
            log::info!("App updates: {id} {line:?}");
        }
    }
    *lines = Some(new.clone());
    drop(lines);
    *CHANGES.lock().unwrap() += 1;
    CHANGED.notify_all();
}

fn show_line(id: &str, line: Line) {
    let mut lines = LINES.lock().unwrap().clone().unwrap_or_default();
    lines.insert(id.into(), line);
    show_lines(&lines);
}

/// Waits until a line has changed since `seen` (the count last given), or `most` has passed; the count now.
pub(crate) fn wait_for_change(seen: u64, most: Duration) -> u64 {
    let count = CHANGES.lock().unwrap();
    *CHANGED
        .wait_timeout_while(count, most, |now| *now == seen)
        .unwrap()
        .0
}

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
    async fn system(&self, app: &FollowedApp) -> Option<String> {
        self.devices.system_near(app).await
    }
    fn notice(&self, text: &str) {
        crate::remote::notice(text);
    }
    fn answer(&self, title: &str, text: &str) {
        crate::notices::show(title, text);
    }
    fn show(&self, lines: &HashMap<String, Line>) {
        show_lines(lines);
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

/// Says that the followed apps are gone, when their list was damaged.
fn say_if_lost() {
    if AppUpdates::was_set_aside() {
        crate::remote::notice(&t!("app_updates_lost"));
    }
}

/// Starts the looks on a thread of their own, after downloads cut off last time are cleared away.
pub(crate) fn start() -> std::thread::JoinHandle<()> {
    on_own_thread(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("App updates need a Tokio runtime");
        fetch::clear_leftovers(&downloads_folder(), &list_path());
        // Apps followed by 1.3.0 and earlier, which left Launch on Startup alone.
        let follows = !AppUpdates::load(&list_path()).apps.is_empty();
        if follows && crate::screen::preview::board().is_none() {
            crate::startup::switch_on_for_auto_refresh(&crate::defaults::get_data_path());
        }
        let updater = Updater {
            devices: install::Devices::default(),
        };
        let mut state = check::State::new(Instant::now());
        loop {
            say_if_lost();
            let mut asked = ASKED.lock().unwrap();
            state.pressed = std::mem::take(&mut asked.pressed).into_iter().collect();
            if std::mem::take(&mut asked.waits_over) {
                state.retry.clear();
            }
            let before: HashSet<String> = asked.marked.iter().cloned().collect();
            drop(asked);
            let mut marked = before.clone();
            runtime.block_on(check::look(&mut state, &updater, &list_path(), &mut marked));
            show_lines(&state.lines);
            let mut asked = ASKED.lock().unwrap();
            asked.keep_marks(&before, &marked);
            if !asked.wake {
                let wait = until_next(state.started.elapsed());
                asked = WAKE.wait_timeout(asked, wait).unwrap().0;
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

/// An install in the window changed what's followed: looked at now, not in a minute.
pub(crate) fn look_soon() {
    ASKED.lock().unwrap().wake = true;
    WAKE.notify_one();
}

/// Signed in, or an Apple TV paired: what an update waited for may be here, so none waits out its time.
pub(crate) fn try_again() {
    ASKED.lock().unwrap().waits_over = true;
    look_soon();
}

/// Stop Updating: the app's entry, its saved files and any download only it waited for, gone.
pub(crate) fn stop_updating(id: &str) {
    stop_in(&list_path(), &folder(), id);
}

fn stop_in(list: &Path, root: &Path, id: &str) {
    let mut released = None;
    let changed = AppUpdates::change(list, |l| {
        if let Some(at) = l.apps.iter().position(|a| a.id == id) {
            released = l.apps.remove(at).waiting.map(|w| w.file);
        }
    });
    // Not saved: the app still updates, so it keeps its files.
    if let Err(e) = changed {
        return crate::screen::not_saved(&e);
    }
    let _ = std::fs::remove_dir_all(root.join(id));
    if let Some(file) = released {
        let_go_in(list, &file);
    }
}

/// The device is an iPad: its apps' entries say so.
pub(crate) fn known_tablet(list: &Path, udid: &str) {
    let unknown = |a: &FollowedApp| a.udid == udid && !a.tablet;
    if !AppUpdates::load(list).apps.iter().any(unknown) {
        return;
    }
    let changed = AppUpdates::change(list, |l| {
        let apps = l.apps.iter_mut().filter(|a| unknown(a));
        apps.for_each(|a| a.tablet = true);
    });
    if let Err(e) = changed {
        log::warn!("An iPad's apps not noted as its own: {e}"); // tried again when it's next listed
    }
}

/// The device is an Apple TV: apps saved on it as another kind of device's (1.3.0 did, for one Apple's device service
/// lists) are put right, and what was judged by that is looked at afresh.
pub(crate) fn known_apple_tv(list: &Path, udid: &str) {
    let wrong = |a: &FollowedApp| a.udid == udid && !a.apple_tv;
    if !AppUpdates::load(list).apps.iter().any(wrong) {
        return;
    }
    let mut released = Vec::new();
    let changed = AppUpdates::change(list, |l| {
        for app in l.apps.iter_mut().filter(|a| wrong(a)) {
            app.apple_tv = true;
            app.last_sha256.clear();
            (app.last_version, app.refused, app.noticed) = (None, None, None);
            app.checked_at = None;
            released.extend(app.waiting.take().map(|w| w.file));
        }
    });
    if let Err(e) = changed {
        return log::warn!("An Apple TV's apps not put right: {e}"); // tried again when it's next listed
    }
    log::info!("Apps saved as another kind of device's are the Apple TV's again");
    released.iter().for_each(|file| let_go_in(list, file));
    look_soon();
}

/// Whether an update for `udid`, in reach (`near`, unless something has it now), waits for another install or refresh.
fn waits_its_turn(udid: &str, near: impl FnOnce() -> bool) -> bool {
    use crate::busy::{Holder, blocked, holder};
    holder(udid).is_some() || blocked(udid, Holder::AppUpdate).is_some() && near()
}

/// The menu's line for an app: the last look's, else what its saved entry says.
pub(crate) fn line(app: &FollowedApp) -> Line {
    let looked = LINES
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|l| l.get(&app.id).cloned());
    let line = looked.unwrap_or_else(|| match &app.waiting {
        Some(w) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        None => check::refusal(app).unwrap_or(Line::Checking),
    });
    let near = || {
        let connected = crate::screen::connected_devices();
        connected.is_some_and(|c| c.lock().is_ok_and(|c| c.contains_key(&app.udid)))
    };
    match line {
        Line::Waiting {
            version,
            why: Why::Reach,
        } if waits_its_turn(&app.udid, near) => Line::Waiting {
            version,
            why: Why::Turn,
        },
        line => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link's app is no update of Sidelight's, and its page may not be on GitHub.
    #[test]
    fn a_download_from_a_link_has_its_own_words() {
        rust_i18n::set_locale("en");
        assert_eq!(
            said(UpdateError::Saving("full".into())),
            t!("devsvc_save_failed")
        );
        assert_eq!(
            said(UpdateError::WrongChecksum),
            t!("download_not_as_listed")
        );
        assert_eq!(
            said(UpdateError::Download("reset".into())),
            t!("update_failed_download")
        );
        for locale in rust_i18n::available_locales!() {
            let said = t!("download_not_as_listed", locale = locale);
            assert!(
                !said.contains("GitHub") && said.len() > 30,
                "{locale}: {said}"
            );
        }
    }

    /// The updater's and a box's, say: the first's end, whole or not, never touches the second's.
    #[test]
    fn one_file_downloaded_twice_at_once_comes_whole() {
        use futures::StreamExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        assert!(
            option_env!("SIDELIGHT_TEST_SWITCHES").is_some(),
            "build the tests with SIDELIGHT_TEST_SWITCHES=1"
        );
        let (into, whole) = (scratch("twice-at-once"), &b"the whole file"[..]);
        let rt = tokio::runtime::Runtime::new().unwrap();
        for first_is_whole in [false, true] {
            rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let file = Download {
                    url: format!("http://{}/a.ipa", listener.local_addr().unwrap()),
                    size: whole.len() as u64,
                    sha256: Some(sidelight_utils::self_update::checksum(&mut &whole[..]).unwrap()),
                    version: String::new(),
                };
                let half_sent = async || {
                    let (heard, mut hears) = futures::channel::mpsc::unbounded();
                    let (file, into) = (file.clone(), into.clone());
                    let got = tokio::spawn(async move {
                        let going = |_| heard.unbounded_send(()).is_ok();
                        fetch(&file, "ipa", &into, going).await
                    });
                    let (mut server, _) = listener.accept().await.unwrap();
                    let _ = server.read(&mut [0; 1024]).await.unwrap();
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", whole.len());
                    server.write_all(head.as_bytes()).await.unwrap();
                    server.write_all(&whole[..7]).await.unwrap();
                    hears.next().await;
                    (got, server, hears)
                };
                let (first, mut to_first, _hears) = half_sent().await;
                let (second, mut to_second, _too) = half_sent().await;
                if first_is_whole {
                    to_first.write_all(&whole[7..]).await.unwrap();
                }
                drop(to_first);
                assert_eq!(first.await.unwrap().is_ok(), first_is_whole);
                to_second.write_all(&whole[7..]).await.unwrap();
                let kept = second.await.unwrap().unwrap();
                assert_eq!(std::fs::read(&kept).unwrap(), whole);
                assert_eq!(std::fs::read_dir(&into).unwrap().count(), 1);
                std::fs::remove_file(kept).unwrap();
            });
        }
        let _ = std::fs::remove_dir_all(into);
    }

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

    /// Woken before the first minute is up, only what's left of it is waited, not another whole minute.
    #[test]
    fn the_first_look_is_never_late() {
        let (first, bit) = (check::FIRST_LOOK, Duration::from_micros(43));
        assert_eq!(until_next(Duration::from_secs(43)), Duration::from_secs(17));
        assert_eq!(until_next(first - bit), bit);
        assert_eq!(until_next(first), LOOK_GAP);
        assert_eq!(until_next(first * 9), LOOK_GAP);
    }

    #[test]
    fn an_update_behind_another_waits_its_turn() {
        let _in_turn = crate::busy::installs_in_turn();
        let mut app = followed("turn", "turn-phone");
        app.waiting = Some(check::tests::waiting_for("1.1", "aa"));
        let why = |app: &FollowedApp| match line(app) {
            Line::Waiting { why, .. } => why,
            line => panic!("{line:?}"),
        };
        assert_eq!(why(&app), Why::Reach);
        let held = crate::busy::hold("turn-phone", crate::busy::Holder::AppUpdate).unwrap();
        assert_eq!(why(&app), Why::Turn);
        app.udid = "turn-away".into();
        assert_eq!(why(&app), Why::Reach, "another device, not in reach");
        assert!(waits_its_turn("turn-away", || true), "one in reach");
        drop(held);
        assert!(!waits_its_turn("turn-phone", || true));
    }

    #[test]
    fn check_now_during_a_look_is_kept() {
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let mut asked = Asked {
            marked: ids(&["tried", "again", "waits", "new"]),
            pressed: ids(&["again", "new"]),
            wake: true,
            waits_over: false,
        };
        let before = ids(&["tried", "again", "waits"]).into_iter().collect();
        asked.keep_marks(&before, &ids(&["waits"]).into_iter().collect());
        assert_eq!(asked.marked, ids(&["again", "waits", "new"]));
    }

    /// Before a look has finished, the menu never claims an app is up to date.
    #[test]
    fn nothing_is_up_to_date_before_a_look() {
        assert_ne!(line(&followed("never-looked-at", "U1")), Line::UpToDate);
    }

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

    /// And no download goes until there's a new list.
    #[test]
    fn a_damaged_list_is_said_once() {
        rust_i18n::set_locale("en");
        let list = scratch("damaged").join("app_updates.json");
        let into = list.with_file_name("downloads");
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(&list, "torn").unwrap();
        let file = into.join("cd.ipa");
        std::fs::write(&file, b"app").unwrap();
        for found in ["damaged", "kept aside by an earlier look"] {
            let_go_in(&list, &file);
            fetch::clear_leftovers(&into, &list);
            assert!(file.exists() && !list.exists(), "{found}");
        }
        let _ = crate::notices::shown();
        AppUpdates::load(&list);
        say_if_lost();
        say_if_lost();
        let said = crate::notices::shown();
        assert_eq!(said.len(), 1);
        assert!(said[0].starts_with("Sidelight couldn't read its list"));
        AppUpdates::change(&list, |_| {}).unwrap();
        fetch::clear_leftovers(&into, &list);
        assert!(!file.exists(), "not on the new list");
        let _ = std::fs::remove_dir_all(list.parent().unwrap());
    }

    /// Its files stay with an entry that couldn't be taken off, and someone hears of it.
    #[test]
    fn a_stop_that_isnt_saved_is_said() {
        rust_i18n::set_locale("en");
        let dir = std::env::temp_dir().join(format!("stop-{}", uuid::Uuid::new_v4().simple()));
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        std::fs::create_dir_all(root.join("a")).unwrap();
        AppUpdates::change(&list, |l| l.apps = vec![followed("a", "U1")]).unwrap();
        std::fs::create_dir(dir.join(format!("app_updates.{}.new", std::process::id()))).unwrap(); // nothing can be written there
        let _ = crate::notices::shown();
        stop_in(&list, &root, "a");
        assert_eq!(AppUpdates::load(&list).apps.len(), 1);
        assert!(root.join("a").exists());
        assert_eq!(crate::notices::shown().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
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
            tablet: false,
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
            crate::refresh::take_off(&mut store, "U1", |_| true)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(std::fs::read(&list).unwrap(), before);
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
        assert_eq!(line(&app), Line::Checking);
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
