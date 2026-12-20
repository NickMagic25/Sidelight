//! A look at the followed apps: each page or source asked when due, a new file fetched and checked, waiting updates installed.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use rust_i18n::t;
use sidelight_store::{AppUpdates, FollowedApp, Waiting};
use sidelight_utils::app_sources::{ReadError as SourceError, Source};
use sidelight_utils::github_releases::{
    Asset, Followed, GhRelease, Page, ReadError, Releases, Verdict, followed_file, judge,
    page_from_link, shape,
};

use super::{Line, Why};

/// The first look after Sidelight starts.
pub(crate) const FIRST_LOOK: Duration = Duration::from_secs(60);
/// Between looks at a page.
const EVERY: chrono::TimeDelta = chrono::TimeDelta::hours(6);
/// A page isn't asked twice within this, unless Check Now is pressed.
const PAGE_GAP: Duration = Duration::from_secs(10 * 60);
/// Check Now pressed again within this is answered from the same read (GitHub allows 60 reads an hour).
const PRESSED_GAP: Duration = Duration::from_secs(15);
/// An app found in use is looked at again after this, not at every look: reading the device's log takes seconds.
const IN_USE_GAP: Duration = Duration::from_secs(10 * 60);

/// Why a new file wasn't taken.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Refused {
    /// Another bundle ID than the followed app's.
    OtherApp,
    /// Made for another kind of device (an iPhone file for an Apple TV, or the reverse).
    OtherDevice,
    /// Downloaded whole and checked, but it doesn't open as an app.
    NotAnApp,
    /// Too little room on this computer: it waits.
    Room,
    /// The download failed or was cut off: tried again.
    Download(String),
}

/// How an install of a waiting update went.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Done {
    Updated,
    /// The device already had it (put on some other way): dropped without a notice.
    AlreadyThere,
    NotYet(Why),
}

/// What a look needs from outside: GitHub, the sources, the download, the device, the notices.
pub(crate) trait World {
    async fn releases(&self, page: &Page) -> Result<Releases, ReadError>;
    async fn source(&self, url: &str) -> Result<Source, SourceError>;
    /// `Ok(None)`: not newer, left without a word.
    async fn fetch(
        &self,
        app: &FollowedApp,
        release: &GhRelease,
        asset: &Asset,
    ) -> Result<Option<Waiting>, Refused>;
    async fn install(&self, app: &FollowedApp, now_marked: bool) -> Result<Done, String>;
    fn notice(&self, text: &str);
    /// Check Now's answer.
    fn answer(&self, title: &str, text: &str);
}

/// What the updater remembers between looks.
pub(crate) struct State {
    pub started: Instant,
    /// When each page (`owner/name`) or source (its address) was last asked.
    pub asked: HashMap<String, Instant>,
    /// GitHub's limit: nothing asked before this.
    pub limit_until: Option<SystemTime>,
    /// Failed installs: when to try again, and the wait that was set.
    pub retry: HashMap<String, (Instant, Duration)>,
    /// The menu's line for each app, by id.
    pub lines: HashMap<String, Line>,
    /// Apps Check Now was pressed for since the last look: asked at once, and answered.
    pub pressed: HashSet<String>,
    /// Apps found in use: not looked at again before this.
    pub in_use: HashMap<String, Instant>,
}

impl State {
    pub fn new(started: Instant) -> Self {
        Self {
            started,
            asked: HashMap::new(),
            limit_until: None,
            retry: HashMap::new(),
            lines: HashMap::new(),
            pressed: HashSet::new(),
            in_use: HashMap::new(),
        }
    }
}

/// Whether `app`'s page is due: when Check Now is pressed, else a minute after start, then every 6 hours, never within
/// 10 minutes of the page's last request.
pub(crate) fn due(
    app: &FollowedApp,
    now: DateTime<Utc>,
    started: Instant,
    asked: Option<Instant>,
    pressed: bool,
) -> bool {
    if pressed {
        return asked.is_none_or(|at| at.elapsed() >= PRESSED_GAP);
    }
    if asked.is_some_and(|at| at.elapsed() < PAGE_GAP) {
        return false;
    }
    if started.elapsed() < FIRST_LOOK {
        return false;
    }
    asked.is_none() || app.checked_at.is_none_or(|at| now - at >= EVERY)
}

/// The line for an app with nothing new: its waiting update's, or up to date.
fn settled(app: &FollowedApp, state: &State) -> Line {
    match (&app.waiting, state.lines.get(&app.id)) {
        (Some(_), Some(line @ Line::Waiting { .. })) => line.clone(),
        (Some(w), _) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        _ => Line::UpToDate,
    }
}

/// One look: each due page asked once, its apps' new files fetched, then the waiting updates installed, then each app
/// Check Now was pressed for answered. A Check Now mark lasts until its app has nothing waiting: its update installed
/// (in use or not), or nothing new found.
pub(crate) async fn look<W: World>(
    state: &mut State,
    world: &W,
    list: &Path,
    marked: &mut HashSet<String>,
) {
    let saved = AppUpdates::load(list);
    let now = Utc::now();
    let mut places: Vec<&str> = Vec::new();
    for app in &saved.apps {
        let asked = state.asked.get(app.place()).copied();
        if due(
            app,
            now,
            state.started,
            asked,
            state.pressed.contains(&app.id),
        ) && !places.contains(&app.place())
        {
            places.push(app.place());
        }
    }
    for place in places {
        let here: Vec<&FollowedApp> = saved.apps.iter().filter(|a| a.place() == place).collect();
        match here[0].source.is_empty() {
            true => read_page(state, world, place, &here, list, now).await,
            false => read_source(state, world, place, &here, list, now).await,
        }
    }

    let saved = AppUpdates::load(list);
    let mut told = HashSet::new();
    for app in saved.apps.iter().filter(|a| a.waiting.is_some()) {
        if install(state, world, app, marked.contains(&app.id)).await {
            told.insert(app.id.clone());
        }
    }
    let saved = AppUpdates::load(list);
    for app in saved.apps.iter().filter(|a| state.pressed.contains(&a.id)) {
        if !told.contains(&app.id) {
            answer(state, world, app);
        }
    }
    state.pressed.clear();
    marked.retain(|id| {
        saved
            .apps
            .iter()
            .any(|a| &a.id == id && a.waiting.is_some())
    });
}

/// A GitHub page asked, and each app following it considered.
async fn read_page<W: World>(
    state: &mut State,
    world: &W,
    path: &str,
    on_page: &[&FollowedApp],
    list: &Path,
    now: DateTime<Utc>,
) {
    let limited = state
        .limit_until
        .is_some_and(|until| until > SystemTime::now());
    let Some(page) = page_from_link(path).filter(|_| !limited) else {
        for app in on_page {
            state.lines.insert(app.id.clone(), Line::CouldntCheck);
        }
        return;
    };
    state.asked.insert(path.into(), Instant::now());
    let read = match world.releases(&page).await {
        Ok(read) => read,
        Err(why) => {
            if let ReadError::Limit { until } = why {
                state.limit_until = Some(until);
            }
            log::warn!("Couldn't read {path}'s releases: {why}");
            // GitHub answered (taken down, private, an odd answer): asked again at the usual time.
            let answered = !matches!(why, ReadError::Unreachable(_) | ReadError::Limit { .. });
            couldnt_check(state, on_page, answered, list, now);
            return;
        }
    };
    if let Some(moved) = &read.moved_to {
        let to = moved.path();
        log::info!("{path} moved to {to}");
        let _ = AppUpdates::change(list, |l| {
            for app in l.apps.iter_mut().filter(|a| a.page == path) {
                app.page = to.clone();
            }
        });
        state.asked.insert(to, Instant::now());
    }
    for &app in on_page {
        let followed = followed_file(&read.list, app.use_tests, &app.shape, app.apple_tv);
        consider(state, world, app, &read.list, followed, list).await;
    }
}

/// A source asked, and each app following it considered: its newest version for the device, as one release.
async fn read_source<W: World>(
    state: &mut State,
    world: &W,
    url: &str,
    here: &[&FollowedApp],
    list: &Path,
    now: DateTime<Utc>,
) {
    state.asked.insert(url.into(), Instant::now());
    let source = match world.source(url).await {
        Ok(source) => source,
        Err(why) => {
            log::warn!("Couldn't read the source {url}: {why:?}");
            let answered = !matches!(why, SourceError::Unreachable(_));
            couldnt_check(state, here, answered, list, now);
            return;
        }
    };
    for &app in here {
        let website = source.website.clone().unwrap_or_default();
        if app.source_name != source.name || app.source_website != website {
            let name = source.name.clone();
            save(list, app, |a| {
                (a.source_name, a.source_website) = (name, website)
            });
        }
        let os = Some(app.os_version.as_str()).filter(|os| !os.is_empty());
        let newest = source
            .apps
            .iter()
            .find(|a| a.bundle_id == app.original_id)
            .and_then(|a| a.newest(os, app.apple_tv, app.use_tests).ok());
        let newer = newest.as_ref().is_some_and(|c| {
            judge(&app.installed, &c.version.version, app.use_tests) == Verdict::Install
        });
        let releases: Vec<GhRelease> = newest.map(|c| c.release()).into_iter().collect();
        let followed = match releases.first() {
            // A checksum the source gave before and no longer gives: held, if it's newer than the copy installed.
            Some(r) if app.checksummed && r.apps[0].file.sha256.is_none() && !newer => {
                save(list, app, |a| a.checked_at = Some(Utc::now()));
                state.lines.insert(app.id.clone(), settled(app, state));
                continue;
            }
            Some(r) if app.checksummed && r.apps[0].file.sha256.is_none() => Followed::Unchecked(r),
            Some(r) => Followed::File(r, &r.apps[0]),
            None => Followed::NoApp,
        };
        consider(state, world, app, &releases, followed, list).await;
    }
}

/// A page or source not read: its apps' lines say so; one that answered is asked again at the usual time.
fn couldnt_check(
    state: &mut State,
    apps: &[&FollowedApp],
    answered: bool,
    list: &Path,
    now: DateTime<Utc>,
) {
    for app in apps {
        state.lines.insert(app.id.clone(), Line::CouldntCheck);
        if answered {
            save(list, app, |a| a.checked_at = Some(now));
        }
    }
}

/// An app's page or source read: the file it follows fetched if it's new.
async fn consider<W: World>(
    state: &mut State,
    world: &W,
    app: &FollowedApp,
    releases: &[GhRelease],
    followed: Followed<'_>,
    list: &Path,
) {
    let mut app = app.clone();
    if let Some(waiting) = app
        .waiting
        .take_if(|w| !still_offered(releases, app.use_tests, &w.sha256))
    {
        log::info!(
            "{}'s {} was withdrawn: its update is dropped",
            app.name,
            waiting.tag
        );
        save(list, &app, |a| a.waiting = None);
        super::let_go_in(list, &waiting.file);
    }
    let app = &app;
    let line = match followed {
        Followed::NoApp => Line::NoApp,
        Followed::Unchecked(release) if !app.source.is_empty() => {
            log::warn!(
                "{} gives no checksum for {} {} now: held",
                app.source,
                app.name,
                release.tag
            );
            if app.noticed.as_deref() != Some(release.tag.as_str()) {
                world.notice(&t!(
                    "notice_source_checksum_gone",
                    source = app.source_name,
                    app = app.name,
                    version = release.tag,
                    device = app.device_name
                ));
                let tag = release.tag.clone();
                save(list, app, |a| a.noticed = Some(tag));
            }
            Line::Waiting {
                version: release.tag.clone(),
                why: Why::NoChecksum,
            }
        }
        Followed::Unchecked(release) => {
            log::warn!(
                "{}'s file in {} has no checksum on GitHub: not downloaded",
                app.page,
                release.tag
            );
            Line::CouldntCheck
        }
        Followed::NoShape(release) => {
            if app.noticed.as_deref() != Some(release.tag.as_str()) {
                world.notice(&t!(
                    "notice_update_no_shape",
                    app = app.name,
                    release = release.tag,
                    device = app.device_name
                ));
                let tag = release.tag.clone();
                save(list, app, |a| a.noticed = Some(tag));
            }
            settled(app, state)
        }
        Followed::File(release, asset) => {
            if super::hex(&asset.file.key()) == app.last_sha256 {
                save(list, app, |a| a.checked_at = Some(Utc::now()));
                state.lines.insert(app.id.clone(), settled(app, state));
                return;
            }
            match world.fetch(app, release, asset).await {
                Err(Refused::Room) => {
                    let version = release.tag.clone();
                    state.lines.insert(
                        app.id.clone(),
                        Line::Waiting {
                            version,
                            why: Why::Room,
                        },
                    );
                    return; // not seen yet: the next look tries again
                }
                Err(Refused::Download(why)) => {
                    log::warn!("{}'s download from {} failed: {why}", app.name, app.place());
                    state.lines.insert(app.id.clone(), Line::CouldntCheck);
                    return;
                }
                fetched => {
                    seen(state, world, app, release, asset, fetched, list);
                    return;
                }
            }
        }
    };
    save(list, app, |a| a.checked_at = Some(Utc::now()));
    state.lines.insert(app.id.clone(), line);
}

/// A new file downloaded whole and checked: seen, whatever the check said, so it's never fetched again.
fn seen<W: World>(
    state: &mut State,
    world: &W,
    app: &FollowedApp,
    release: &GhRelease,
    asset: &Asset,
    fetched: Result<Option<Waiting>, Refused>,
    list: &Path,
) {
    let refusal = match &fetched {
        Err(Refused::OtherApp) => Some(t!("notice_update_reason_other_app")),
        Err(Refused::OtherDevice) => Some(t!("notice_update_reason_other_device")),
        Err(Refused::NotAnApp) => Some(t!("notice_update_reason_not_an_app")),
        _ => None,
    };
    let refused = refusal.is_some();
    if let Some(reason) = refusal.filter(|_| app.noticed.as_deref() != Some(release.tag.as_str())) {
        world.notice(&t!(
            "notice_update_refused",
            app = app.name,
            version = release.tag,
            device = app.device_name,
            reason = reason
        ));
    }
    let waiting = fetched.ok().flatten();
    let (sha, tag, date) = (
        super::hex(&asset.file.key()),
        release.tag.clone(),
        release.published.clone(),
    );
    let mut replaced = None;
    save(list, app, |a| {
        a.last_sha256 = sha;
        a.last_tag = tag.clone();
        a.last_date = date;
        a.checked_at = Some(Utc::now());
        a.checksummed = asset.file.sha256.is_some();
        if refused {
            a.noticed = Some(tag);
        } else {
            a.shape = shape(&asset.name);
        }
        if waiting.is_some() {
            replaced = a.waiting.take().map(|w| w.file);
            a.waiting = waiting.clone();
        }
    });
    if let Some(old) = replaced {
        super::let_go(&old);
    }
    let line = match &waiting {
        Some(w) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        None => settled(app, state),
    };
    state.lines.insert(app.id.clone(), line);
}

/// Check Now's notice: the app's line under its device's name, or when GitHub will be asked again.
fn answer<W: World>(state: &State, world: &W, app: &FollowedApp) {
    let line = state
        .lines
        .get(&app.id)
        .cloned()
        .unwrap_or_else(|| settled(app, state));
    let limit = state
        .limit_until
        .filter(|until| *until > SystemTime::now() && app.source.is_empty());
    let text = match (&line, limit) {
        (Line::CouldntCheck, Some(until)) => t!(
            "github_refused_limit",
            time = crate::screen::github_link::clock(until)
        )
        .to_string(),
        _ => crate::tray::update_line(app, &line),
    };
    world.answer(
        &t!("notice_update_checked", device = app.device_name),
        &text,
    );
}

/// A waiting update installed, unless a failure's wait hasn't passed or the app was in use a moment ago. True when a
/// notice already said how it went (updated, or failed).
async fn install<W: World>(
    state: &mut State,
    world: &W,
    app: &FollowedApp,
    now_marked: bool,
) -> bool {
    let wait = state.retry.get(&app.id).copied();
    let in_use = state
        .in_use
        .get(&app.id)
        .is_some_and(|at| *at > Instant::now());
    if !now_marked && (in_use || wait.is_some_and(|(at, _)| at > Instant::now())) {
        return false;
    }
    let Some(waiting) = &app.waiting else {
        return false;
    };
    let version = waiting.version.short.clone();
    match world.install(app, now_marked).await {
        Ok(done @ (Done::Updated | Done::AlreadyThere)) => {
            state.retry.remove(&app.id);
            state.in_use.remove(&app.id);
            state.lines.insert(app.id.clone(), Line::UpToDate);
            return done == Done::Updated;
        }
        Ok(Done::NotYet(why)) => {
            match why {
                Why::ByHand => _ = state.retry.insert(app.id.clone(), next_try(wait)),
                Why::InUse | Why::InUseUnknown => {
                    _ = state
                        .in_use
                        .insert(app.id.clone(), Instant::now() + IN_USE_GAP)
                }
                _ => {}
            }
            state
                .lines
                .insert(app.id.clone(), Line::Waiting { version, why });
        }
        Err(e) => {
            let (at, next) = next_try(wait);
            state.retry.insert(app.id.clone(), (at, next));
            log::warn!("{} on {}: {e}", app.name, app.device_name);
            world.notice(&t!(
                "notice_update_failed",
                app = app.name,
                device = app.device_name,
                reason = crate::screen::plain_error::notice_error(&e).trim_end_matches('.'),
                time =
                    crate::refresh::time_left(chrono::Duration::from_std(next).unwrap_or_default())
            ));
            state.lines.insert(
                app.id.clone(),
                Line::Waiting {
                    version,
                    why: Why::Reach,
                },
            );
            return true;
        }
    }
    false
}

/// When to try again after a failure: 30 minutes, then twice the last wait, up to 6 hours.
fn next_try(last: Option<(Instant, Duration)>) -> (Instant, Duration) {
    let next = last.map_or(RETRY_AFTER, |(_, w)| (w * 2).min(RETRY_MAX));
    (Instant::now() + next, next)
}

/// The first wait after a failed install, doubling up to the longest.
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
pub(crate) const RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// Whether a release still offered (a test version only if they're used) holds the file with checksum `sha`.
fn still_offered(releases: &[GhRelease], use_tests: bool, sha: &str) -> bool {
    releases
        .iter()
        .filter(|r| use_tests || !r.test)
        .flat_map(|r| &r.apps)
        .any(|a| super::hex(&a.file.key()) == sha)
}

/// Changes the saved entry for `app` (found again by its id).
fn save(list: &Path, app: &FollowedApp, edit: impl FnOnce(&mut FollowedApp)) {
    let changed = AppUpdates::change(list, |l| {
        if let Some(a) = l.apps.iter_mut().find(|a| a.id == app.id) {
            edit(a);
        }
    });
    if let Err(e) = changed {
        log::error!("Couldn't save {}'s updates: {e}", app.name);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;

    use sidelight_utils::github_releases::read_releases;

    pub(crate) fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-check-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// GitHub's list for page `o/n`: each release's tag, test flag and app files (name, checksum letter or none).
    pub(crate) fn listed(releases: &[(&str, bool, &[(&str, Option<&str>)])]) -> Vec<GhRelease> {
        let downloads = "https://github.com/o/n/releases/download/";
        let list: Vec<serde_json::Value> = releases
            .iter()
            .map(|(tag, test, files)| {
                let assets: Vec<serde_json::Value> = files
                    .iter()
                    .map(|(name, sha)| {
                        let mut a = serde_json::json!({ "name": name, "size": 5000,
                            "browser_download_url": format!("{downloads}{tag}/{name}") });
                        if let Some(sha) = sha {
                            a["digest"] = format!("sha256:{}", sha.repeat(64)).into();
                        }
                        a
                    })
                    .collect();
                serde_json::json!({ "tag_name": tag, "prerelease": test,
                    "published_at": "2026-12-14T03:00:00Z", "assets": assets })
            })
            .collect();
        read_releases(&serde_json::to_vec(&list).unwrap(), downloads).unwrap()
    }

    #[derive(Default)]
    pub(crate) struct Fake {
        pub pages: RefCell<Vec<String>>,
        pub answer: RefCell<Option<Result<Releases, ReadError>>>,
        pub source: RefCell<Option<Result<Source, SourceError>>>,
        pub fetched: RefCell<Vec<String>>,
        pub fetch: RefCell<Option<Result<Option<Waiting>, Refused>>>,
        pub installs: Cell<u32>,
        pub install: RefCell<Option<Result<Done, String>>>,
        pub notices: RefCell<Vec<String>>,
    }

    impl World for Fake {
        async fn releases(&self, page: &Page) -> Result<Releases, ReadError> {
            self.pages.borrow_mut().push(page.path());
            self.answer.borrow().clone().unwrap()
        }
        async fn source(&self, url: &str) -> Result<Source, SourceError> {
            self.pages.borrow_mut().push(url.into());
            self.source.borrow().clone().unwrap()
        }
        async fn fetch(
            &self,
            _: &FollowedApp,
            release: &GhRelease,
            _: &Asset,
        ) -> Result<Option<Waiting>, Refused> {
            self.fetched.borrow_mut().push(release.tag.clone());
            self.fetch.borrow().clone().unwrap_or(Ok(None))
        }
        async fn install(&self, _: &FollowedApp, _: bool) -> Result<Done, String> {
            self.installs.set(self.installs.get() + 1);
            self.install.borrow().clone().unwrap_or(Ok(Done::Updated))
        }
        fn notice(&self, text: &str) {
            self.notices.borrow_mut().push(text.into());
        }
        fn answer(&self, title: &str, text: &str) {
            self.notices.borrow_mut().push(format!("{title} | {text}"));
        }
    }

    pub(crate) fn followed(id: &str, udid: &str) -> FollowedApp {
        FollowedApp {
            id: id.into(),
            udid: udid.into(),
            device_name: "iPhone".into(),
            name: "Tiny".into(),
            page: "o/n".into(),
            shape: "tiny.ipa".into(),
            original_id: "com.example.tiny".into(),
            last_sha256: "aa".repeat(32),
            last_tag: "1.0".into(),
            ..Default::default()
        }
    }

    fn list_with(dir: &Path, apps: Vec<FollowedApp>) -> PathBuf {
        let list = dir.join("app_updates.json");
        AppUpdates::change(&list, |l| l.apps = apps).unwrap();
        list
    }

    fn answered(list: Vec<GhRelease>) -> Fake {
        let fake = Fake::default();
        *fake.answer.borrow_mut() = Some(Ok(Releases {
            list,
            moved_to: None,
        }));
        fake
    }

    fn after_first_minute() -> State {
        State::new(Instant::now() - FIRST_LOOK - Duration::from_secs(1))
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn first_look_a_minute_after_start() {
        let app = followed("a", "U");
        let now = Utc::now();
        assert!(!due(&app, now, Instant::now(), None, false));
        assert!(due(&app, now, Instant::now() - FIRST_LOOK, None, false));
    }

    #[test]
    fn every_six_hours() {
        let mut app = followed("a", "U");
        let started = Instant::now() - Duration::from_secs(3600 * 24);
        let asked = Some(Instant::now() - Duration::from_secs(3600 * 7));
        app.checked_at = Some(Utc::now() - chrono::TimeDelta::hours(5));
        assert!(!due(&app, Utc::now(), started, asked, false));
        app.checked_at = Some(Utc::now() - chrono::TimeDelta::hours(6));
        assert!(due(&app, Utc::now(), started, asked, false));
    }

    #[test]
    fn never_twice_in_ten_minutes() {
        let app = followed("a", "U");
        let started = Instant::now() - FIRST_LOOK;
        let asked = Some(Instant::now() - Duration::from_secs(180));
        assert!(!due(&app, Utc::now(), started, asked, false));
        let asked = Some(Instant::now() - PAGE_GAP);
        assert!(due(&app, Utc::now(), started, asked, false));
    }

    /// Check Now means check now: a page or a source, even read a moment ago or with an update waiting, before the
    /// first minute; only a second press within seconds is answered from the same read.
    #[test]
    fn check_now_always_asks() {
        let (source, _) = from_source(&[]);
        let mut waiting = followed("a", "U");
        waiting.waiting = Some(Waiting::default());
        let just_started = Instant::now();
        let asked = Some(Instant::now() - Duration::from_secs(20));
        for app in [&source, &followed("a", "U"), &waiting] {
            assert!(due(app, Utc::now(), just_started, asked, true));
            assert!(due(app, Utc::now(), just_started, None, true));
            assert!(!due(app, Utc::now(), just_started, asked, false));
        }
        let a_moment_ago = Some(Instant::now() - Duration::from_secs(5));
        assert!(!due(&source, Utc::now(), just_started, a_moment_ago, true));
    }

    fn pressed(state: &mut State, id: &str) {
        state.pressed.insert(id.into());
    }

    /// Every press gets one notice, under the device's name: what the menu line says.
    #[test]
    fn check_now_answers_once() {
        let dir = scratch("answers");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]));
        let mut state = State::new(Instant::now());
        pressed(&mut state, "a");
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(
            *fake.pages.borrow(),
            ["o/n"],
            "asked before the first minute"
        );
        assert_eq!(
            *fake.notices.borrow(),
            ["iPhone: checked just now | Tiny: , up to date"]
        );
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.notices.borrow().len(), 1, "answered once");
    }

    /// Under GitHub's limit the answer says when it can be asked again.
    #[test]
    fn check_now_under_the_limit_says_when() {
        let dir = scratch("answer-limit");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = Fake::default();
        let until = SystemTime::now() + Duration::from_secs(3600);
        *fake.answer.borrow_mut() = Some(Err(ReadError::Limit { until }));
        let mut state = State::new(Instant::now());
        pressed(&mut state, "a");
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        let said = &fake.notices.borrow()[0];
        let time = crate::screen::github_link::clock(until);
        assert!(
            said.contains("GitHub asks Sidelight to wait") && said.contains(&time),
            "{said}"
        );
    }

    /// An update found and installed is said by the install's own notices, not again; a failed one too.
    #[test]
    fn check_now_installing_says_it_once() {
        for install in [Ok(Done::Updated), Err("the device said no".to_string())] {
            let (list, fake) = one_waiting(&format!("answer-install-{}", install.is_ok()));
            *fake.install.borrow_mut() = Some(install);
            let mut state = State::new(Instant::now());
            pressed(&mut state, "a");
            let mut marked = HashSet::from(["a".to_string()]);
            run(look(&mut state, &fake, &list, &mut marked));
            assert!(
                fake.notices
                    .borrow()
                    .iter()
                    .all(|n| !n.contains("checked just now")),
                "{:?}",
                fake.notices.borrow()
            );
        }
        let (list, fake) = one_waiting("answer-already");
        *fake.install.borrow_mut() = Some(Ok(Done::AlreadyThere));
        let mut state = State::new(Instant::now());
        pressed(&mut state, "a");
        run(look(
            &mut state,
            &fake,
            &list,
            &mut HashSet::from(["a".to_string()]),
        ));
        assert_eq!(
            fake.notices.borrow().len(),
            1,
            "already there: still answered"
        );
        let (list, fake) = one_waiting("answer-reach");
        *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::Reach)));
        let mut state = State::new(Instant::now());
        pressed(&mut state, "a");
        run(look(
            &mut state,
            &fake,
            &list,
            &mut HashSet::from(["a".to_string()]),
        ));
        assert_eq!(
            *fake.notices.borrow(),
            ["iPhone: checked just now | Tiny: 1.1 next time iPhone is in reach"]
        );
    }

    /// An app found in use isn't looked at again for a while (reading the device's log takes seconds), unless
    /// Check Now asks.
    #[test]
    fn in_use_is_looked_at_again_later() {
        let (list, fake) = one_waiting("in-use");
        *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::InUse)));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.installs.get(), 1);
        run(look(
            &mut state,
            &fake,
            &list,
            &mut HashSet::from(["a".to_string()]),
        ));
        assert_eq!(fake.installs.get(), 2, "Check Now doesn't wait");
        state.in_use.insert("a".into(), Instant::now());
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.installs.get(), 3);
    }

    #[test]
    fn one_request_per_page() {
        let dir = scratch("one-request");
        let list = list_with(&dir, vec![followed("a", "U1"), followed("b", "U2")]);
        let fake = answered(listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(*fake.pages.borrow(), ["o/n"]);
        run(look(&mut state, &fake, &list, &mut HashSet::new())); // within ten minutes: not asked
        assert_eq!(fake.pages.borrow().len(), 1);
        assert_eq!(state.lines["a"], Line::UpToDate);
    }

    #[test]
    fn the_limit_waits() {
        let dir = scratch("limit");
        let list = list_with(&dir, vec![followed("a", "U1"), followed("c", "U1")]);
        AppUpdates::change(&list, |l| l.apps[1].page = "o/other".into()).unwrap();
        let fake = Fake::default();
        let until = SystemTime::now() + Duration::from_secs(3600);
        *fake.answer.borrow_mut() = Some(Err(ReadError::Limit { until }));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(
            fake.pages.borrow().len(),
            1,
            "the second page isn't asked under the limit"
        );
        assert_eq!(
            (&state.lines["a"], &state.lines["c"]),
            (&Line::CouldntCheck, &Line::CouldntCheck)
        );
        assert!(fake.notices.borrow().is_empty());
    }

    #[test]
    fn same_checksum_does_nothing() {
        let dir = scratch("same");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[(
            "renamed-tag",
            false,
            &[("Tiny.ipa", Some("a"))],
        )]));
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert!(fake.fetched.borrow().is_empty());
    }

    #[test]
    fn a_finished_download_is_never_fetched_again() {
        for outcome in [
            Ok(None),
            Err(Refused::OtherApp),
            Err(Refused::OtherDevice),
            Err(Refused::NotAnApp),
        ] {
            let dir = scratch("finished");
            let list = list_with(&dir, vec![followed("a", "U1")]);
            let fake = answered(listed(&[("1.1", false, &[("Tiny.ipa", Some("b"))])]));
            *fake.fetch.borrow_mut() = Some(outcome.clone());
            run(look(
                &mut after_first_minute(),
                &fake,
                &list,
                &mut HashSet::new(),
            ));
            let app = AppUpdates::load(&list).apps.remove(0);
            assert_eq!(
                (app.last_sha256, app.last_tag),
                ("bb".repeat(32), "1.1".into())
            );
            let mut state = after_first_minute();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_eq!(fake.fetched.borrow().len(), 1, "{outcome:?}");
            let notices = fake.notices.borrow().len();
            assert_eq!(
                notices,
                usize::from(outcome.is_err()),
                "one notice for a refusal"
            );
        }
    }

    /// A waiting update whose release was taken down, or made a test version, is never installed.
    #[test]
    fn a_withdrawn_release_s_waiting_update_is_dropped() {
        let releases: [&[(&str, bool, &[(&str, Option<&str>)])]; 2] = [
            &[("1.1", false, &[("Tiny.ipa", Some("b"))])],
            &[
                ("1.2", true, &[("Tiny.ipa", Some("c"))]),
                ("1.1", false, &[("Tiny.ipa", Some("b"))]),
            ],
        ];
        for (n, listing) in releases.into_iter().enumerate() {
            let dir = scratch(&format!("withdrawn-{n}"));
            let file = dir.join("cc.ipa");
            std::fs::write(&file, b"app").unwrap();
            let mut app = followed("a", "U1");
            (app.last_sha256, app.last_tag) = ("cc".repeat(32), "1.2".into());
            app.waiting = Some(Waiting {
                file: file.clone(),
                sha256: "cc".repeat(32),
                tag: "1.2".into(),
                date: "2026-12-16".into(),
                version: sidelight_store::AppVersion {
                    short: "1.2".into(),
                    build: "1".into(),
                },
                in_use_since: None,
                in_use_last: None,
            });
            let list = list_with(&dir, vec![app]);
            let fake = answered(listed(listing));
            *fake.fetch.borrow_mut() = Some(Ok(None));
            run(look(
                &mut after_first_minute(),
                &fake,
                &list,
                &mut HashSet::new(),
            ));
            assert_eq!(fake.installs.get(), 0, "case {n}");
            assert!(
                AppUpdates::load(&list).apps[0].waiting.is_none(),
                "case {n}"
            );
            assert!(!file.exists(), "case {n}: the download goes");
        }
    }

    /// A page GitHub answers with an error (taken down, made private) is asked every 6 hours like any other; only a
    /// page GitHub couldn't be reached for is tried again sooner.
    #[test]
    fn a_page_answered_with_an_error_waits_like_any_other() {
        for (why, asked) in [
            (ReadError::NotFound, 1),
            (ReadError::Unreadable("odd".into()), 1),
            (ReadError::Unreachable("offline".into()), 2),
        ] {
            let dir = scratch("dead");
            let list = list_with(&dir, vec![followed("a", "U1")]);
            let fake = Fake::default();
            *fake.answer.borrow_mut() = Some(Err(why.clone()));
            let mut state = after_first_minute();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            state.asked.insert("o/n".into(), Instant::now() - PAGE_GAP);
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_eq!(fake.pages.borrow().len(), asked, "{why:?}");
        }
    }

    #[test]
    fn a_cut_off_download_is_tried_again() {
        let dir = scratch("cut-off");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[("1.1", false, &[("Tiny.ipa", Some("b"))])]));
        *fake.fetch.borrow_mut() = Some(Err(Refused::Download("connection reset".into())));
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(AppUpdates::load(&list).apps[0].last_sha256, "aa".repeat(32));
        *fake.fetch.borrow_mut() = None;
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(fake.fetched.borrow().len(), 2);
    }

    #[test]
    fn no_app_in_newest_releases() {
        let dir = scratch("no-app");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let before = AppUpdates::load(&list).apps;
        let fake = answered(listed(&[("2.0", false, &[])]));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.lines["a"], Line::NoApp);
        let mut after = AppUpdates::load(&list).apps;
        after[0].checked_at = None;
        assert_eq!(after, before);
    }

    /// An app followed from a source, and a source answering with the given versions of it (version, checksum).
    fn from_source(versions: &[(&str, Option<u8>)]) -> (FollowedApp, Fake) {
        let mut app = followed("s", "U1");
        (app.page, app.source) = (String::new(), "https://apps.example.com/s.json".into());
        app.source_name = "Old name".into();
        let versions: Vec<serde_json::Value> = versions
            .iter()
            .map(|(v, sum)| {
                let mut entry = serde_json::json!({ "version": v, "date": "2026-12-14",
                    "size": 5000, "downloadURL": format!("https://apps.example.com/Tiny-{v}.ipa") });
                if let Some(sum) = sum {
                    entry["sha256"] = format!("{sum:02x}").repeat(32).into();
                }
                entry
            })
            .collect();
        let answer = serde_json::json!({ "name": "Example Apps", "website": "https://example.com",
            "apps": [{ "name": "Tiny", "bundleIdentifier": "com.example.tiny", "versions": versions }] });
        let source =
            sidelight_utils::app_sources::read_source(&serde_json::to_vec(&answer).unwrap());
        let fake = Fake::default();
        *fake.source.borrow_mut() = Some(Ok(source.unwrap()));
        (app, fake)
    }

    #[test]
    fn a_source_s_newest_version_is_fetched_and_its_name_kept() {
        let dir = scratch("source");
        let (app, fake) = from_source(&[("1.2", Some(0xbb)), ("1.1", Some(0xcc))]);
        let list = list_with(&dir, vec![app]);
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(*fake.pages.borrow(), ["https://apps.example.com/s.json"]);
        assert_eq!(*fake.fetched.borrow(), ["1.2"]);
        let app = AppUpdates::load(&list).apps.remove(0);
        assert_eq!((app.last_tag.as_str(), app.checksummed), ("1.2", true));
        assert_eq!(
            (app.source_name.as_str(), app.source_website.as_str()),
            ("Example Apps", "https://example.com")
        );
    }

    #[test]
    fn a_source_s_app_with_no_checksum_is_taken_unless_it_had_one() {
        for had in [false, true] {
            let dir = scratch("source-sum");
            let (mut app, fake) = from_source(&[("1.2", None)]);
            app.checksummed = had;
            let list = list_with(&dir, vec![app]);
            let mut state = after_first_minute();
            for _ in 0..2 {
                state = after_first_minute();
                run(look(&mut state, &fake, &list, &mut HashSet::new()));
            }
            if had {
                let held = Line::Waiting {
                    version: "1.2".into(),
                    why: Why::NoChecksum,
                };
                assert_eq!(state.lines.get("s"), Some(&held), "the menu says it's held");
            }
            let fetched = fake.fetched.borrow().len();
            assert_eq!(fetched, usize::from(!had), "had a checksum: {had}");
            assert_eq!(
                fake.notices.borrow().len(),
                usize::from(had),
                "noticed once"
            );
        }
    }

    #[test]
    fn the_installed_version_losing_its_checksum_holds_nothing() {
        let dir = scratch("source-sum-installed");
        let (mut app, fake) = from_source(&[("1.2", None)]);
        app.checksummed = true;
        app.installed = sidelight_store::AppVersion {
            short: "1.2".into(),
            build: String::new(),
        };
        let list = list_with(&dir, vec![app]);
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.lines.get("s"), Some(&Line::UpToDate));
        assert!(fake.notices.borrow().is_empty());
        assert!(fake.fetched.borrow().is_empty());
    }

    #[test]
    fn an_app_gone_from_its_source_is_left() {
        let dir = scratch("source-gone");
        let (mut app, fake) = from_source(&[("1.2", Some(0xbb))]);
        app.original_id = "com.example.other".into();
        let list = list_with(&dir, vec![app]);
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert!(fake.fetched.borrow().is_empty());
        assert_eq!(state.lines.get("s"), Some(&Line::NoApp));
    }

    #[test]
    fn no_file_like_the_one_chosen_noticed_once() {
        let dir = scratch("no-shape");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[(
            "2.0",
            false,
            &[("Other.ipa", Some("c")), ("Else.ipa", Some("d"))],
        )]));
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(
            AppUpdates::load(&list).apps[0].noticed.as_deref(),
            Some("2.0")
        );
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(fake.notices.borrow().len(), 1);
        assert!(fake.fetched.borrow().is_empty());
    }

    #[test]
    fn a_renamed_file_is_taken_and_its_new_name_kept() {
        let dir = scratch("renamed");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[(
            "2.0",
            false,
            &[("3f2a9c1e5b7dTinier.ipa", Some("c"))],
        )]));
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(*fake.fetched.borrow(), ["2.0"]);
        assert_eq!(AppUpdates::load(&list).apps[0].shape, "tinier.ipa");
    }

    #[test]
    fn a_renamed_file_of_another_app_is_refused_once() {
        let dir = scratch("renamed-other");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[("2.0", false, &[("Other.ipa", Some("c"))])]));
        *fake.fetch.borrow_mut() = Some(Err(Refused::OtherApp));
        for _ in 0..2 {
            run(look(
                &mut after_first_minute(),
                &fake,
                &list,
                &mut HashSet::new(),
            ));
        }
        assert_eq!(
            (fake.fetched.borrow().len(), fake.notices.borrow().len()),
            (1, 1)
        );
        assert_eq!(AppUpdates::load(&list).apps[0].shape, "tiny.ipa");
    }

    #[test]
    fn unchecked_file_not_downloaded() {
        let dir = scratch("unchecked");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[("2.0", false, &[("Tiny.ipa", None)])]));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.lines["a"], Line::CouldntCheck);
        assert!(fake.fetched.borrow().is_empty());
    }

    /// `o/n`'s list with 1.1 new, fetched as waiting in a file of its own.
    fn one_waiting(name: &str) -> (PathBuf, Fake) {
        let dir = scratch(name);
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = answered(listed(&[("1.1", false, &[("Tiny.ipa", Some("b"))])]));
        *fake.fetch.borrow_mut() = Some(Ok(Some(Waiting {
            file: dir.join("bb.ipa"),
            sha256: "bb".repeat(32),
            tag: "1.1".into(),
            date: "2026-12-16".into(),
            version: sidelight_store::AppVersion {
                short: "1.1".into(),
                build: "2".into(),
            },
            in_use_since: None,
            in_use_last: None,
        })));
        (list, fake)
    }

    #[test]
    fn failure_retried_doubling_to_six_hours() {
        let (list, fake) = one_waiting("retry");
        *fake.install.borrow_mut() = Some(Err("the device said no".into()));
        let mut state = after_first_minute();
        let mut waits = Vec::new();
        for _ in 0..6 {
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            let (at, wait) = state.retry["a"];
            waits.push(wait.as_secs() / 60);
            state.retry.insert("a".into(), (at - wait, wait)); // the wait passed
        }
        assert_eq!(waits, [30, 60, 120, 240, 360, 360]);
        assert_eq!(fake.installs.get(), 6);
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        state.retry.get_mut("a").unwrap().0 = Instant::now() + Duration::from_secs(60);
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.installs.get(), 7, "not tried again before its wait");
    }

    #[test]
    fn a_question_waits_like_a_failure_without_its_notice() {
        let (list, fake) = one_waiting("by-hand");
        *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::ByHand)));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.retry["a"].1, RETRY_AFTER);
        assert!(fake.notices.borrow().is_empty());
    }

    #[test]
    fn check_now_mark_lasts_until_its_install() {
        let (list, fake) = one_waiting("mark");
        *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::Reach)));
        let mut marked = HashSet::from(["a".to_string()]);
        let mut state = State::new(Instant::now());
        pressed(&mut state, "a");
        run(look(&mut state, &fake, &list, &mut marked));
        assert!(marked.contains("a"), "still out of reach: the mark stays");
        *fake.install.borrow_mut() = Some(Ok(Done::Updated));
        AppUpdates::change(&list, |l| l.apps[0].waiting = None).unwrap(); // as the install leaves it
        run(look(
            &mut State::new(Instant::now()),
            &fake,
            &list,
            &mut marked,
        ));
        assert!(marked.is_empty());
    }

    #[test]
    fn moved_page_saved() {
        let dir = scratch("moved");
        let list = list_with(&dir, vec![followed("a", "U1")]);
        let fake = Fake::default();
        let moved_to = page_from_link("new-owner/n");
        let releases = listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]);
        *fake.answer.borrow_mut() = Some(Ok(Releases {
            list: releases,
            moved_to,
        }));
        run(look(
            &mut after_first_minute(),
            &fake,
            &list,
            &mut HashSet::new(),
        ));
        assert_eq!(AppUpdates::load(&list).apps[0].page, "new-owner/n");
    }
}
