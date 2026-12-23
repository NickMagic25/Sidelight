//! A look at the followed apps: each page or source asked when due, a new file fetched and checked, waiting updates installed.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use rust_i18n::t;
use sidelight_store::{AppUpdates, AppVersion, FollowedApp, RefusedRelease, RefusedWhy, Waiting};
use sidelight_utils::app_sources::{Choice, ReadError as SourceError, Source, Unfit};
use sidelight_utils::github_releases::{
    Asset, Followed, GhRelease, Page, ReadError, Releases, Verdict, fits_apple_tv, followed_file,
    judge, page_from_link, shape, tag_is_installed, tag_is_newer,
};

use super::{Line, Why};
use crate::background::passed;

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

impl Refused {
    /// For a file downloaded whole that isn't used; none for one tried again by itself.
    fn why(&self) -> Option<RefusedWhy> {
        match self {
            Refused::OtherApp => Some(RefusedWhy::OtherApp),
            Refused::OtherDevice => Some(RefusedWhy::OtherDevice),
            Refused::NotAnApp => Some(RefusedWhy::NotAnApp),
            Refused::Room | Refused::Download(_) => None,
        }
    }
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
    /// The system `app`'s device has now, when it's near.
    async fn system(&self, _: &FollowedApp) -> Option<String> {
        None
    }
    fn notice(&self, text: &str);
    /// Check Now's answer.
    fn answer(&self, title: &str, text: &str);
    /// The menu's lines as they stand, after each change.
    fn show(&self, _: &HashMap<String, Line>) {}
}

/// What the updater remembers between looks.
pub(crate) struct State {
    pub started: Instant,
    /// When each page (`owner/name`) or source (its address) was last asked.
    pub asked: HashMap<String, Instant>,
    /// GitHub's limit: nothing asked before this.
    pub limit_until: Option<SystemTime>,
    /// Failed installs: when to try again, and the wait that was set. By the clock, which goes on while the computer
    /// sleeps, as the line says a time.
    pub retry: HashMap<String, (SystemTime, Duration)>,
    /// The menu's line for each app, by id.
    pub lines: HashMap<String, Line>,
    /// Apps Check Now was pressed for since the last look: asked at once, and answered.
    pub pressed: HashSet<String>,
    /// Apps found in use: not looked at again before this.
    pub in_use: HashMap<String, Instant>,
    /// Apps whose page or source wasn't reached, or whose file wasn't had: looked at again after `gap`, not `EVERY`.
    pub failed: HashSet<String>,
    /// The line for each app's newest version while it can't be had, and the copy on the device then: an older one
    /// going on meanwhile doesn't hide it.
    pub newest: HashMap<String, (Line, AppVersion)>,
    /// Each app's last notice of a failed install (the version and why), so the same one is said once a day.
    pub told: HashMap<String, (String, SystemTime)>,
    /// Bad answers in a row from each page or source, and failed downloads in a row for each app.
    pub misses: HashMap<String, u32>,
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
            failed: HashSet::new(),
            newest: HashMap::new(),
            told: HashMap::new(),
            misses: HashMap::new(),
        }
    }

    /// One more miss for `key`; true at the third in a row, when it's more than a passing fault and is said.
    fn missed(&mut self, key: &str) -> bool {
        let misses = self.misses.entry(key.into()).or_default();
        *misses += 1;
        *misses == 3
    }

    /// How long until a page not reached is asked again: `PAGE_GAP`, doubled for each more time its file couldn't be had.
    fn gap(&self, id: &str) -> Duration {
        let more = self.misses.get(id).map_or(0, |m| (m - 1).min(5));
        PAGE_GAP * (1 << more)
    }

    /// The newest version can't be had: its line, until its page is read again or another copy is put on by hand.
    fn not_had<W: World>(&mut self, world: &W, app: &FollowedApp, version: &str, why: Why) {
        let version = version.into();
        let line = Line::Waiting { version, why };
        let kept = (line.clone(), app.installed.clone());
        self.newest.insert(app.id.clone(), kept);
        self.set(world, &app.id, line);
    }

    /// The menu's line for the app `id`, shown at once.
    fn set<W: World>(&mut self, world: &W, id: &str, line: Line) {
        if self.lines.get(id) != Some(&line) {
            self.lines.insert(id.into(), line);
            world.show(&self.lines);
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

/// Whether the newest file, though seen before, is to be had again: refused and Check Now pressed, or newer than the
/// copy on the device now (an older one put on by hand, a release withdrawn and put back).
fn wanted_again(app: &FollowedApp, pressed: bool) -> bool {
    if app.waiting.is_some() {
        return false;
    }
    match (&app.refused, &app.last_version) {
        (Some(_), _) => pressed,
        (None, _) if app.installed.short.is_empty() => false,
        (None, Some(last)) => judge(&app.installed, last, false) == Verdict::Install,
        // Saved by 1.3.0 or earlier, which didn't say what became of the file: judged once more.
        (None, None) => {
            app.noticed.as_deref() == Some(app.last_tag.as_str())
                || tag_is_newer(&app.last_tag, &app.installed)
        }
    }
}

/// The line for an app with nothing new: its waiting update's, why the newest isn't had or used, or up to date.
fn settled(app: &FollowedApp, state: &State) -> Line {
    match (&app.waiting, state.lines.get(&app.id)) {
        (Some(_), Some(line @ Line::Waiting { .. })) => line.clone(),
        (Some(w), _) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        (None, _) => {
            let newest = state.newest.get(&app.id).map(|(line, _)| line.clone());
            newest.or_else(|| refusal(app)).unwrap_or(Line::UpToDate)
        }
    }
}

/// The line for a newest release that isn't used, unless it's the version on the device (put on by hand).
pub(crate) fn refusal(app: &FollowedApp) -> Option<Line> {
    let refused = app.refused.as_ref()?;
    (!tag_is_installed(&refused.tag, &app.installed)).then(|| Line::Refused {
        version: refused.tag.clone(),
        why: refused.why,
    })
}

/// A page or source about to be asked: noted, and its apps' lines say so (a waiting update's stays).
fn asking<W: World>(state: &mut State, world: &W, place: &str, apps: &[&FollowedApp]) {
    state.asked.insert(place.into(), Instant::now());
    for app in apps {
        state.failed.remove(&app.id);
    }
    for app in apps.iter().filter(|a| a.waiting.is_none()) {
        state.set(world, &app.id, Line::Checking);
    }
}

/// Lines an install or a choice in the window made since has outdated, and an app followed since the last look.
fn put_right<W: World>(state: &mut State, world: &W, apps: &[FollowedApp]) {
    for app in apps {
        let kept = state
            .newest
            .get(&app.id)
            .map(|(_, on)| *on == app.installed);
        if kept == Some(false) {
            state.newest.remove(&app.id);
            state.misses.remove(&app.id);
            match app.checked_at {
                None => _ = state.failed.remove(&app.id), // put on in the window: looked at now
                Some(_) => _ = state.failed.insert(app.id.clone()),
            }
        }
        let outdated = match state.lines.get(&app.id) {
            Some(Line::Waiting { .. }) => kept.map_or(app.waiting.is_none(), |kept| !kept),
            Some(Line::Refused { .. }) => refusal(app).is_none(),
            Some(_) => false,
            // Not one just installed: it says checking until its own look.
            None => app.checked_at.is_some() && state.asked.contains_key(app.place()),
        };
        if outdated {
            state.lines.remove(&app.id);
            let line = match kept {
                Some(false) if app.waiting.is_none() => Line::Checking,
                _ => settled(app, state),
            };
            state.set(world, &app.id, line);
        }
    }
}

/// One look: each due page asked once, its apps' new files fetched, then the waiting updates installed, then each app
/// Check Now was pressed for answered. A Check Now mark lasts until its app's update has been tried (in use or not), or
/// it has nothing waiting. While the list can't be read, everything left waits for the next look.
pub(crate) async fn look<W: World>(
    state: &mut State,
    world: &W,
    list: &Path,
    marked: &mut HashSet<String>,
) {
    let Some(saved) = AppUpdates::known(list) else {
        return;
    };
    let now = Utc::now();
    put_right(state, world, &saved.apps);
    let mut places: Vec<&str> = Vec::new();
    for app in &saved.apps {
        let asked = state.asked.get(app.place()).copied();
        let pressed = state.pressed.contains(&app.id);
        // Not reached last time, or installed in the window since it was asked.
        let failed = state.failed.contains(&app.id);
        let gap = match failed {
            true => Some(state.gap(&app.id)),
            false => app.checked_at.is_none().then_some(PRESSED_GAP),
        };
        let again = asked.zip(gap).is_some_and(|(at, gap)| at.elapsed() >= gap);
        // After a failure only `gap` says when.
        let failed = failed && asked.is_some() && !pressed;
        let ask = again || !failed && due(app, now, state.started, asked, pressed);
        if ask && !places.contains(&app.place()) {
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

    // Looked at, but not marked so (the list couldn't be saved): asked again after `PAGE_GAP`, not at once.
    let before = saved;
    let Some(saved) = AppUpdates::known(list) else {
        return;
    };
    let unmarked = |b: &&FollowedApp| {
        let mut now = saved.apps.iter();
        now.any(|a| a.id == b.id && a.checked_at.is_none() && a.installed == b.installed)
    };
    for app in before.apps.iter().filter(unmarked) {
        if state.asked.contains_key(app.place()) {
            state.failed.insert(app.id.clone());
        }
    }
    let mut told = HashSet::new();
    for app in saved.apps.iter().filter(|a| a.waiting.is_some()) {
        let wait = state.retry.get(&app.id).copied();
        if install(state, world, app, marked.contains(&app.id)).await {
            told.insert(app.id.clone());
        }
        // Tried, and given a wait: Check Now's one try is spent, or it would be signed and sent at every look.
        if state.retry.get(&app.id).copied() != wait {
            marked.remove(&app.id);
        }
    }
    let Some(saved) = AppUpdates::known(list) else {
        return;
    };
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
        for app in on_page.iter().filter(|a| a.waiting.is_none()) {
            state.set(world, &app.id, Line::CouldntCheck);
        }
        return;
    };
    asking(state, world, path, on_page);
    let read = match world.releases(&page).await {
        Ok(read) => read,
        Err(why) => {
            if let ReadError::Limit { until } = why {
                state.limit_until = Some(until);
            }
            log::warn!("Couldn't read {path}'s releases: {why}");
            // GitHub answered (taken down, private, an odd answer): asked again at the usual time.
            let answered = !matches!(why, ReadError::Unreachable(_) | ReadError::Limit { .. });
            couldnt_check(state, world, on_page, answered, list, now);
            return;
        }
    };
    state.misses.remove(path);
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
    asking(state, world, url, here);
    let source = match world.source(url).await {
        Ok(source) => source,
        Err(why) => {
            log::warn!("Couldn't read the source {url}: {why:?}");
            let answered = !matches!(why, SourceError::Unreachable(_));
            couldnt_check(state, world, here, answered, list, now);
            return;
        }
    };
    state.misses.remove(url);
    for &app in here {
        state.newest.remove(&app.id);
        let website = source.website.clone().unwrap_or_default();
        if app.source_name != source.name || app.source_website != website {
            let name = source.name.clone();
            save(list, app, |a| {
                (a.source_name, a.source_website) = (name, website)
            });
        }
        // Updated since the app went on, perhaps: a version for the newer system may be out.
        let now_has = world.system(app).await.filter(|os| *os != app.os_version);
        if let Some(os) = now_has.clone() {
            save(list, app, |a| a.os_version = os);
        }
        let os = now_has.unwrap_or_else(|| app.os_version.clone());
        let known = !os.is_empty() && !super::install::lowers_system(app);
        let os = known.then_some(os.as_str());
        let newer_than_on = |c: &Choice| {
            judge(&app.installed, &c.version.version, app.use_tests) == Verdict::Install
        };
        let found = source.apps.iter().find(|a| a.bundle_id == app.original_id);
        let newest = found.map(|a| a.newest(os, app.apple_tv, app.use_tests));
        // None fits the device's system: said, not "no app". An update waiting already fits it, so it stays, unless it
        // was withdrawn: all that's offered is older (builds aside, which few sources give).
        let withdrawn = |c: &Choice| {
            app.waiting.as_ref().is_some_and(|w| {
                let mut offered = c.version.version.clone();
                offered.build.clone_from(&w.version.build);
                judge(&offered, &w.version, false) == Verdict::Install
            })
        };
        if let (Some(a), Some(Err(Unfit::NeedsNewer(_)))) = (found, &newest)
            && let Ok(any) = a.newest(None, app.apple_tv, app.use_tests)
            && !withdrawn(&any)
        {
            save(list, app, |a| checked(a, app));
            match app.waiting.is_none() && newer_than_on(&any) {
                true => state.not_had(world, app, &any.version.version.short, Why::System),
                false => state.set(world, &app.id, settled(app, state)),
            }
            continue;
        }
        let newest = newest.and_then(Result::ok);
        let newer = newest.as_ref().is_some_and(newer_than_on);
        let releases: Vec<GhRelease> = newest.map(|c| c.release()).into_iter().collect();
        let followed = match releases.first() {
            // A checksum the source gave before and no longer gives: held, if it's newer than the copy installed.
            Some(r) if app.checksummed && r.apps[0].file.sha256.is_none() && !newer => {
                save(list, app, |a| checked(a, app));
                state.set(world, &app.id, settled(app, state));
                continue;
            }
            Some(r) if app.checksummed && r.apps[0].file.sha256.is_none() => Followed::Unchecked(r),
            Some(r) => Followed::File(r, &r.apps[0]),
            None => Followed::NoApp,
        };
        consider(state, world, app, &releases, followed, list).await;
    }
}

/// A page or source not read: its apps' lines say so; one that answered is asked again at the usual time, one that
/// didn't in ten minutes.
fn couldnt_check<W: World>(
    state: &mut State,
    world: &W,
    apps: &[&FollowedApp],
    answered: bool,
    list: &Path,
    now: DateTime<Utc>,
) {
    // The page itself is wrong (taken down, private), not the connection.
    let gone = answered && apps.first().is_some_and(|a| state.missed(a.place()));
    for app in apps {
        // A waiting update's line stays: why it isn't on yet.
        if app.waiting.is_none() {
            state.set(world, &app.id, Line::CouldntCheck);
        }
        match answered {
            true => save(list, app, |a| a.checked_at = Some(now)),
            false => _ = state.failed.insert(app.id.clone()),
        }
        if gone && !state.pressed.contains(&app.id) {
            world.notice(&t!(
                "notice_update_couldnt_check",
                app = app.name,
                device = app.shown_device(),
                place = app.place()
            ));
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
    state.newest.remove(&app.id);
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
                    device = app.shown_device()
                ));
                let tag = release.tag.clone();
                save(list, app, |a| a.noticed = Some(tag));
            }
            save(list, app, |a| checked(a, app));
            state.not_had(world, app, &release.tag, Why::NoChecksum);
            return;
        }
        Followed::Unchecked(release) => {
            log::warn!(
                "{}'s file in {} has no checksum on GitHub: not downloaded",
                app.page,
                release.tag
            );
            let said = t!(
                "notice_update_refused",
                app = app.name,
                version = release.tag,
                device = app.shown_device(),
                reason = crate::tray::refused_words(RefusedWhy::NoChecksum)
            );
            not_used(
                state,
                world,
                app,
                release,
                RefusedWhy::NoChecksum,
                &said,
                list,
            )
        }
        Followed::NoShape(release) => {
            let said = t!(
                "notice_update_no_shape",
                app = app.name,
                release = release.tag,
                device = app.shown_device()
            );
            not_used(state, world, app, release, RefusedWhy::NoFile, &said, list)
        }
        Followed::File(release, asset) => {
            let pressed = state.pressed.contains(&app.id);
            if super::hex(&asset.file.key()) == app.last_sha256 && !wanted_again(app, pressed) {
                let mut app = app.clone();
                // A release with no file to use has gone, and the one before it is the newest again.
                app.refused
                    .take_if(|r| matches!(r.why, RefusedWhy::NoFile | RefusedWhy::NoChecksum));
                let refused = app.refused.clone();
                save(list, &app, |a| {
                    checked(a, &app);
                    a.refused = refused;
                });
                state.set(world, &app.id, settled(&app, state));
                return;
            }
            let (asset, fetched) = fetch(world, app, release, asset).await;
            match fetched {
                Err(refused @ (Refused::Room | Refused::Download(_))) => {
                    let why = match refused {
                        Refused::Download(why) => {
                            let (name, place) = (&app.name, app.place());
                            log::warn!("{name}'s download from {place} failed: {why}");
                            Why::Download
                        }
                        _ => Why::Room,
                    };
                    state.failed.insert(app.id.clone()); // not seen yet: a later look tries again
                    state.not_had(world, app, &release.tag, why);
                    if state.missed(&app.id) && !state.pressed.contains(&app.id) {
                        world.notice(&crate::tray::update_line(app, &state.lines[&app.id]));
                    }
                    return;
                }
                fetched => {
                    seen(state, world, app, release, asset, fetched, list);
                    return;
                }
            }
        }
    };
    save(list, app, |a| checked(a, app));
    state.set(world, &app.id, line);
}

/// A release with no file to use: noticed once and kept, so the line says why until there's a newer one.
fn not_used<W: World>(
    state: &State,
    world: &W,
    app: &FollowedApp,
    release: &GhRelease,
    why: RefusedWhy,
    said: &str,
    list: &Path,
) -> Line {
    if app.noticed.as_deref() != Some(release.tag.as_str())
        && !state.pressed.contains(&app.id) // Check Now's answer says it
        && !tag_is_installed(&release.tag, &app.installed)
    {
        world.notice(said);
    }
    let mut app = app.clone();
    app.refused = Some(RefusedRelease {
        tag: release.tag.clone(),
        why,
    });
    let refused = app.refused.clone();
    save(list, &app, |a| {
        a.noticed = Some(release.tag.clone());
        a.refused = refused;
    });
    settled(&app, state)
}

/// The file fetched; one that's another app's or another kind of device's gives way to the release's only other file
/// for this kind of device (an entry that names the wrong file puts itself right).
async fn fetch<'a, W: World>(
    world: &W,
    app: &FollowedApp,
    release: &'a GhRelease,
    asset: &'a Asset,
) -> (&'a Asset, Result<Option<Waiting>, Refused>) {
    let first = world.fetch(app, release, asset).await;
    if !matches!(first, Err(Refused::OtherApp | Refused::OtherDevice)) {
        return (asset, first);
    }
    let others: Vec<&Asset> = release
        .apps
        .iter()
        .filter(|a| a.name != asset.name && fits_apple_tv(&a.name) == app.apple_tv)
        .collect();
    let [other] = others[..] else {
        return (asset, first);
    };
    match world.fetch(app, release, other).await {
        Err(why) if why.why().is_some() => (asset, first),
        second => (other, second),
    }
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
    let refusal = fetched.as_ref().err().and_then(Refused::why);
    let refused = refusal.is_some();
    let known = app.noticed.as_deref() == Some(release.tag.as_str())
        || state.pressed.contains(&app.id) // Check Now's answer says it
        || tag_is_installed(&release.tag, &app.installed);
    if let Some(why) = refusal.filter(|_| !known) {
        world.notice(&t!(
            "notice_update_refused",
            app = app.name,
            version = release.tag,
            device = app.shown_device(),
            reason = crate::tray::refused_words(why)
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
        checked(a, app);
        a.checksummed = asset.file.sha256.is_some();
        a.refused = refusal.map(|why| RefusedRelease {
            tag: tag.clone(),
            why,
        });
        // No newer than the copy there when it was left.
        a.last_version = match (&waiting, refused) {
            (Some(w), _) => Some(w.version.clone()),
            (None, true) => None,
            (None, false) => Some(app.installed.clone()),
        };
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
        super::let_go_in(list, &old);
    }
    if let Some(w) = &waiting {
        super::let_go_in(list, &w.file); // not saved after all (`save`)
    }
    if waiting.is_some() {
        state.retry.remove(&app.id); // the version before's wait
    }
    let line = match (&waiting, refusal, &app.waiting) {
        (Some(w), ..) => Line::Waiting {
            version: w.version.short.clone(),
            why: Why::Reach,
        },
        (None, Some(why), None) => Line::Refused {
            version: release.tag.clone(),
            why,
        },
        (None, None, None) => Line::UpToDate,
        (None, _, Some(_)) => settled(app, state),
    };
    state.misses.remove(&app.id);
    state.set(world, &app.id, line);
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
        &t!("notice_update_checked", device = app.shown_device()),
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
    // A clock put back never makes the wait longer than it was.
    let waits = |(at, wait): (SystemTime, Duration)| {
        at.duration_since(SystemTime::now())
            .is_ok_and(|left| !left.is_zero() && left <= wait)
    };
    if !now_marked && (in_use || wait.is_some_and(waits)) {
        return false;
    }
    let Some(waiting) = &app.waiting else {
        return false;
    };
    let version = waiting.version.short.clone();
    let done = world.install(app, now_marked).await;
    state.lines.remove(&app.id); // the install said "updating" itself: what's next is shown, the same as before or not
    match done {
        Ok(done @ (Done::Updated | Done::AlreadyThere)) => {
            state.retry.remove(&app.id);
            state.in_use.remove(&app.id);
            state.told.remove(&app.id);
            let mut now = app.clone();
            now.installed = waiting.version.clone();
            now.waiting = None;
            if let Some((_, on)) = state.newest.get_mut(&app.id) {
                *on = now.installed.clone(); // not a copy put on by hand
            }
            state.set(world, &app.id, settled(&now, state));
            return done == Done::Updated;
        }
        Ok(Done::NotYet(why)) => {
            match why {
                Why::ByHand => _ = state.retry.insert(app.id.clone(), next_try(wait)),
                // Someone must do something first: the device isn't asked again every minute meanwhile.
                Why::System | Why::Gone | Why::Pair | Why::SignIn => {
                    _ = state.retry.insert(app.id.clone(), next_try(None))
                }
                Why::InUse | Why::InUseUnknown => {
                    _ = state
                        .in_use
                        .insert(app.id.clone(), Instant::now() + IN_USE_GAP)
                }
                _ => {}
            }
            state.set(world, &app.id, Line::Waiting { version, why });
        }
        Err(e) => {
            let (at, next) = next_try(wait);
            state.retry.insert(app.id.clone(), (at, next));
            log::warn!("{} on {}: {e}", app.name, app.shown_device());
            let why = Why::Failed(at);
            let failure = format!("{version}: {e}");
            state.set(world, &app.id, Line::Waiting { version, why });
            // The same failure is said once a day; the line says it in between, and Check Now's answer.
            let said = state.told.get(&app.id);
            if said.is_some_and(|(what, at)| *what == failure && !passed(*at, TOLD_GAP)) {
                return false;
            }
            state
                .told
                .insert(app.id.clone(), (failure, SystemTime::now()));
            world.notice(&t!(
                "notice_update_failed",
                app = app.name,
                device = app.shown_device(),
                reason = crate::screen::plain_error::notice_error(&e).trim_end_matches('.'),
                time =
                    crate::refresh::time_left(chrono::Duration::from_std(next).unwrap_or_default())
            ));
            return true;
        }
    }
    false
}

/// When to try again after a failure: 30 minutes, then twice the last wait, up to 6 hours.
fn next_try(last: Option<(SystemTime, Duration)>) -> (SystemTime, Duration) {
    let next = last.map_or(RETRY_AFTER, |(_, w)| (w * 2).min(RETRY_MAX));
    (SystemTime::now() + next, next)
}

/// The first wait after a failed install, doubling up to the longest.
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
pub(crate) const RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);
/// Between two notices of the same failure.
const TOLD_GAP: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether a release still offered (a test version only if they're used) holds the file with checksum `sha`.
fn still_offered(releases: &[GhRelease], use_tests: bool, sha: &str) -> bool {
    releases
        .iter()
        .filter(|r| use_tests || !r.test)
        .flat_map(|r| &r.apps)
        .any(|a| super::hex(&a.file.key()) == sha)
}

/// `a`, looked at as `app`: checked now, unless another copy went on by hand meanwhile (it's looked at again soon).
fn checked(a: &mut FollowedApp, app: &FollowedApp) {
    if a.installed == app.installed {
        a.checked_at = Some(Utc::now());
    }
}

/// Changes the saved entry for `app` (found again by its id), unless its device has turned out to be another kind since
/// `app` was read (`known_apple_tv`): what was found for the wrong kind is let go.
fn save(list: &Path, app: &FollowedApp, edit: impl FnOnce(&mut FollowedApp)) {
    let changed = AppUpdates::change(list, |l| {
        let mut apps = l.apps.iter_mut();
        if let Some(a) = apps.find(|a| a.id == app.id && a.apple_tv == app.apple_tv) {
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

    use sidelight_store::AppVersion;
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
                            assert_eq!(sha.len(), 1, "a digit, repeated");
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
        /// The system the device has now.
        pub system: RefCell<Option<String>>,
        pub install: RefCell<Option<Result<Done, String>>>,
        pub notices: RefCell<Vec<String>>,
        /// The only file name that's the followed app; any other is another kind of device's.
        pub only: RefCell<Option<String>>,
        /// App "a"'s line, each time it was shown.
        pub shown: RefCell<Vec<Line>>,
        /// The followed list, for an install that goes on to be saved in, as the real one is.
        pub saves_in: RefCell<Option<PathBuf>>,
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
        async fn system(&self, _: &FollowedApp) -> Option<String> {
            self.system.borrow().clone()
        }
        async fn fetch(
            &self,
            _: &FollowedApp,
            release: &GhRelease,
            asset: &Asset,
        ) -> Result<Option<Waiting>, Refused> {
            self.fetched.borrow_mut().push(release.tag.clone());
            if self
                .only
                .borrow()
                .as_ref()
                .is_some_and(|n| *n != asset.name)
            {
                return Err(Refused::OtherDevice);
            }
            self.fetch.borrow().clone().unwrap_or(Ok(None))
        }
        async fn install(&self, app: &FollowedApp, _: bool) -> Result<Done, String> {
            self.installs.set(self.installs.get() + 1);
            let done = self.install.borrow().clone().unwrap_or(Ok(Done::Updated));
            if let (Some(list), Ok(Done::Updated)) = (&*self.saves_in.borrow(), &done) {
                save(list, app, |a| {
                    a.installed = a.waiting.take().unwrap().version
                });
            }
            done
        }
        fn notice(&self, text: &str) {
            self.notices.borrow_mut().push(text.into());
        }
        fn answer(&self, title: &str, text: &str) {
            self.notices.borrow_mut().push(format!("{title} | {text}"));
        }
        fn show(&self, lines: &HashMap<String, Line>) {
            self.shown.borrow_mut().extend(lines.get("a").cloned());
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

    fn version(short: &str, build: &str) -> AppVersion {
        AppVersion {
            short: short.into(),
            build: build.into(),
        }
    }

    pub(crate) fn waiting_for(short: &str, sha: &str) -> Waiting {
        Waiting {
            sha256: sha.repeat(64),
            tag: short.into(),
            version: version(short, "1"),
            ..Default::default()
        }
    }

    fn line_after(dir: &str, apps: Vec<FollowedApp>, fake: &Fake) -> (PathBuf, State) {
        let list = list_with(&scratch(dir), apps);
        let mut state = after_first_minute();
        run(look(&mut state, fake, &list, &mut HashSet::new()));
        (list, state)
    }

    /// Issue #73's list, names made up: the Apple TV's app updates once the TV is in reach, and the iPad's from the
    /// same page is left alone.
    #[test]
    fn an_apple_tv_saved_as_another_device_is_put_right() {
        let page = r#""page": "o/stream", "checksummed": true, "apple_tv": false,
            "name": "Stream", "os_version": "27.2.1", "last_tag": "v1.5.7", "last_date": "2026-12-21""#;
        let saved = format!(
            r#"{{"apps": [
            {{"id": "a", "udid": "TV", {page}, "shape": "streamtvos.ipa",
              "original_id": "com.example.stream.tv", "noticed": "v1.5.7", "waiting": null,
              "last_sha256": "{tv}", "installed": {{"short": "1.5.4", "build": "986"}}}},
            {{"id": "b", "udid": "IPAD", {page}, "shape": "stream.ipa",
              "original_id": "com.example.stream.app", "noticed": null,
              "last_sha256": "{ipad}", "installed": {{"short": "1.5.7", "build": "1007"}}}}]}}"#,
            tv = "02".repeat(32),
            ipad = "a5".repeat(32)
        );
        let list = scratch("issue-73").join("app_updates.json");
        std::fs::write(&list, saved).unwrap();
        let ipad = AppUpdates::load(&list).apps.remove(1);
        crate::app_updates::known_apple_tv(&list, "IPHONE"); // another Apple TV: nothing changes
        assert!(!AppUpdates::load(&list).apps[0].apple_tv);
        crate::app_updates::known_apple_tv(&list, "TV");
        let now = AppUpdates::load(&list).apps;
        assert!(now[0].apple_tv && now[0].last_sha256.is_empty() && now[0].noticed.is_none());
        assert_eq!(now[1], ipad);

        let files: &[(&str, Option<&str>)] =
            &[("Stream.ipa", Some("a")), ("Stream-tvOS.ipa", Some("0"))];
        let mut answer = listed(&[("v1.5.7", false, files)]);
        for (file, byte) in answer[0].apps.iter_mut().zip([0xa5, 0x02]) {
            file.file.sha256 = Some([byte; 32]);
        }
        let fake = answered(answer);
        *fake.fetch.borrow_mut() = Some(Ok(Some(waiting_for("1.5.7", "0"))));
        *fake.saves_in.borrow_mut() = Some(list.clone());
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(*fake.fetched.borrow(), ["v1.5.7"], "the TV's file only");
        let updated = AppUpdates::load(&list).apps;
        assert_eq!(updated[0].installed.short, "1.5.7");
        assert_eq!(state.lines["a"], Line::UpToDate);
        assert!(
            fake.notices
                .borrow()
                .iter()
                .all(|n| !n.contains("v1.5.7 not"))
        );
    }

    /// A source's iPhone file already waiting for what turns out to be an Apple TV is dropped, its download too.
    #[test]
    fn the_wrong_kind_s_waiting_update_is_dropped() {
        let dir = scratch("wrong-waiting");
        let mut app = followed("a", "TV");
        let file = dir.join("waiting.ipa");
        std::fs::write(&file, b"ipa").unwrap();
        app.waiting = Some(Waiting {
            file: file.clone(),
            ..waiting_for("1.1", "b")
        });
        let list = list_with(&dir, vec![app]);
        crate::app_updates::known_apple_tv(&list, "TV");
        assert_eq!(AppUpdates::load(&list).apps[0].waiting, None);
        assert!(!file.exists());
    }

    /// Issue #73's symptom: an older copy put on by hand over a followed app is offered the newest again, though its
    /// file was seen before.
    #[test]
    fn an_older_copy_put_on_by_hand_is_updated_again() {
        let mut app = followed("a", "U1");
        app.last_tag = "1.5.6".into();
        app.installed = version("1.5.4", "986");
        let fake = answered(listed(&[("1.5.6", false, &[("Tiny.ipa", Some("a"))])]));
        *fake.fetch.borrow_mut() = Some(Ok(Some(waiting_for("1.5.6", "a"))));
        line_after("older-by-hand", vec![app], &fake);
        assert_eq!(*fake.fetched.borrow(), ["1.5.6"]);
        assert_eq!(fake.installs.get(), 1);
    }

    /// A refused file never reads as "up to date", at the look that refused it or any after.
    #[test]
    fn a_refused_update_is_never_up_to_date() {
        for why in [Refused::OtherApp, Refused::OtherDevice, Refused::NotAnApp] {
            let fake = answered(listed(&[("2.0", false, &[("Tiny.ipa", Some("b"))])]));
            *fake.fetch.borrow_mut() = Some(Err(why.clone()));
            let (list, mut state) = line_after("refused-line", vec![followed("a", "U1")], &fake);
            assert_ne!(state.lines["a"], Line::UpToDate, "{why:?}");
            state.asked.clear();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_ne!(state.lines["a"], Line::UpToDate, "{why:?}, the next look");
        }
    }

    #[test]
    fn a_release_without_the_file_is_never_up_to_date() {
        let files: &[(&str, Option<&str>)] = &[("Other.ipa", Some("b")), ("More.ipa", Some("c"))];
        let fake = answered(listed(&[("2.0", false, files)]));
        let (_, state) = line_after("no-shape-line", vec![followed("a", "U1")], &fake);
        assert_ne!(state.lines["a"], Line::UpToDate);
    }

    /// A page that couldn't be reached is asked again after ten minutes, not at the next six hours.
    #[test]
    fn an_unreached_page_is_asked_again_soon() {
        let mut app = followed("a", "U1");
        app.checked_at = Some(Utc::now() - chrono::TimeDelta::hours(1));
        let fake = Fake::default();
        *fake.answer.borrow_mut() = Some(Err(ReadError::Unreachable("offline".into())));
        let (list, mut state) = line_after("unreached", vec![app], &fake);
        assert_eq!(fake.pages.borrow().len(), 1);
        let before = Instant::now() - PAGE_GAP - Duration::from_secs(1);
        state.asked.values_mut().for_each(|at| *at = before);
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.pages.borrow().len(), 2);
    }

    /// Check Now tries a refused file again; by itself Sidelight doesn't.
    #[test]
    fn check_now_tries_a_refused_file_again() {
        let fake = answered(listed(&[("2.0", false, &[("Tiny.ipa", Some("b"))])]));
        *fake.fetch.borrow_mut() = Some(Err(Refused::NotAnApp));
        let (list, mut state) = line_after("refused-again", vec![followed("a", "U1")], &fake);
        state.asked.clear();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.fetched.borrow().len(), 1);
        fake.notices.borrow_mut().clear();
        state.asked.clear();
        state.pressed = HashSet::from(["a".into()]);
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.notices.borrow().len(), 1, "only Check Now's answer");
        state.asked.clear();
        state.pressed = HashSet::from(["a".into()]);
        *fake.fetch.borrow_mut() = Some(Ok(Some(waiting_for("2.0", "b"))));
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.fetched.borrow().len(), 3);
        let saved = AppUpdates::load(&list).apps.remove(0);
        assert_eq!(saved.refused, None);
        assert_eq!(saved.last_version, Some(version("2.0", "1")));
    }

    /// A refused release put on by hand since isn't called "not installed".
    #[test]
    fn a_refused_release_put_on_by_hand_is_up_to_date() {
        let mut app = followed("a", "U1");
        app.installed = version("2.0", "7");
        let fake = answered(listed(&[("v2", false, &[("Tiny.ipa", None)])]));
        let (_, state) = line_after("by-hand-refused", vec![app], &fake);
        assert_eq!(state.lines["a"], Line::UpToDate);
        assert!(fake.notices.borrow().is_empty());
    }

    /// An app just followed isn't called up to date because its page was asked for another one.
    #[test]
    fn an_app_just_followed_says_checking_first() {
        let fake = answered(listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]));
        let (_, mut state) = line_after("just-followed", vec![followed("b", "U2")], &fake);
        fake.shown.borrow_mut().clear();
        let mut new = followed("a", "U1");
        new.checked_at = None;
        put_right(&mut state, &fake, std::slice::from_ref(&new));
        assert_eq!(state.lines.get("a"), None);
        new.checked_at = Some(Utc::now());
        put_right(&mut state, &fake, &[new]);
        assert_eq!(state.lines["a"], Line::UpToDate);
    }

    /// A copy put on by hand while its page was being read is looked at again soon, not in six hours.
    #[test]
    fn a_copy_put_on_during_a_look_isn_t_marked_checked() {
        let looked_at = followed("a", "U1");
        let mut now = looked_at.clone();
        now.installed = version("0.9", "1");
        checked(&mut now, &looked_at);
        assert_eq!(now.checked_at, None);
    }

    /// An entry that names the wrong one of a release's two files puts itself right.
    #[test]
    fn the_release_s_other_file_is_tried() {
        let mut app = followed("a", "U1");
        app.apple_tv = true;
        let files: &[(&str, Option<&str>)] =
            &[("Tiny.ipa", Some("b")), ("Tiny-tvOS.ipa", Some("c"))];
        let fake = answered(listed(&[("2.0", false, files)]));
        fake.only.replace(Some("Tiny-tvOS.ipa".into()));
        *fake.fetch.borrow_mut() = Some(Ok(Some(waiting_for("2.0", "c"))));
        app.shape = "tiny.ipa".into();
        let (list, _) = line_after("other-file", vec![app], &fake);
        let saved = AppUpdates::load(&list).apps.remove(0);
        assert_eq!(saved.shape, shape("Tiny-tvOS.ipa"));
        assert!(fake.notices.borrow().is_empty());
    }

    /// A failed install's line says so, with the time of the next try, and its notice comes once a day.
    #[test]
    fn a_failed_install_says_so_until_it_works() {
        let (list, fake) = one_waiting("failed-line");
        *fake.install.borrow_mut() = Some(Err("the device said no".into()));
        let mut state = after_first_minute();
        for _ in 0..3 {
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            state.retry.values_mut().for_each(|(at, wait)| *at -= *wait);
        }
        let Line::Waiting { why, .. } = &state.lines["a"] else {
            panic!("{:?}", state.lines["a"]);
        };
        assert!(matches!(why, Why::Failed(at) if *at > SystemTime::now()));
        assert_eq!((fake.installs.get(), fake.notices.borrow().len()), (3, 1));
    }

    /// A page that can't be read doesn't hide why a downloaded update isn't on yet, nor its next try's time.
    #[test]
    fn an_unread_page_leaves_a_failed_update_s_line() {
        let (list, fake) = one_waiting("failed-then-offline");
        *fake.install.borrow_mut() = Some(Err("the device said no".into()));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        let failed = state.lines["a"].clone();
        let Line::Waiting {
            why: Why::Failed(at),
            ..
        } = failed
        else {
            panic!("{failed:?}");
        };
        assert_eq!(at, state.retry["a"].0, "the time said is the time kept");
        for limit in [None, Some(SystemTime::now() + Duration::from_secs(600))] {
            state.limit_until = limit;
            state.asked.clear();
            *fake.answer.borrow_mut() = Some(Err(ReadError::Unreachable("offline".into())));
            state.pressed = HashSet::from(["a".into()]);
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_eq!(state.lines["a"], failed);
        }
    }

    /// An older update going on doesn't hide that the newest release was refused.
    #[test]
    fn a_refused_release_shows_after_the_one_before_it_goes_on() {
        let mut app = followed("a", "U1");
        app.waiting = Some(waiting_for("1.5", "b"));
        app.refused = Some(RefusedRelease {
            tag: "2.0".into(),
            why: RefusedWhy::OtherDevice,
        });
        app.checked_at = Some(Utc::now());
        let list = list_with(&scratch("older-goes-on"), vec![app.clone()]);
        let fake = Fake::default();
        *fake.install.borrow_mut() = Some(Ok(Done::Updated));
        let mut state = after_first_minute();
        run(install(&mut state, &fake, &app, false));
        assert_eq!(Some(state.lines["a"].clone()), refusal(&app));
        let _ = list;
    }

    /// The list can't be saved: the page is asked again after ten minutes, not at every look.
    #[test]
    fn an_unsaved_look_isn_t_repeated_at_once() {
        let mut app = followed("a", "U1");
        app.checked_at = None;
        let dir = scratch("unsaved");
        let list = list_with(&dir, vec![app]);
        std::fs::create_dir(dir.join(format!("app_updates.{}.new", std::process::id()))).unwrap(); // in the new list's way
        let fake = answered(listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]));
        let mut state = after_first_minute();
        for (gap, asked) in [(0, 1), (60, 1), (601, 2)] {
            let before = Duration::from_secs(gap);
            state.asked.values_mut().for_each(|at| *at -= before);
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_eq!(fake.pages.borrow().len(), asked, "{gap} s on");
        }
    }

    /// A download, or a page taken down, is a passing fault at first; the third in a row is said, once.
    #[test]
    fn faults_that_last_are_said() {
        let download = answered(listed(&[("2.0", false, &[("Tiny.ipa", Some("b"))])]));
        *download.fetch.borrow_mut() = Some(Err(Refused::Download("cut off".into())));
        let gone = Fake::default();
        *gone.answer.borrow_mut() = Some(Err(ReadError::NotFound));
        for (name, fake) in [("download", download), ("gone", gone)] {
            let list = list_with(&scratch(name), vec![followed("a", "U1")]);
            let mut state = after_first_minute();
            for said in [0, 0, 1, 1] {
                state.asked.clear();
                run(look(&mut state, &fake, &list, &mut HashSet::new()));
                assert_eq!(fake.notices.borrow().len(), said, "{name}");
            }
            assert!(state.lines["a"].warns(), "{name}");
        }
    }

    /// Lines are shown as each changes, not only when the whole look ends.
    #[test]
    fn the_menu_hears_of_each_change() {
        let fake = answered(listed(&[("1.0", false, &[("Tiny.ipa", Some("a"))])]));
        line_after("each-change", vec![followed("a", "U1")], &fake);
        assert_eq!(*fake.shown.borrow(), [Line::Checking, Line::UpToDate]);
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

    /// Whatever keeps a new file from being had, it's asked for less and less often, and said at the third time.
    #[test]
    fn a_file_that_cant_be_had_is_asked_for_less_often_and_said() {
        for refused in [Refused::Download("cut off".into()), Refused::Room] {
            let list = list_with(&scratch("not-had"), vec![followed("a", "U1")]);
            let fake = answered(listed(&[("1.1", false, &[("Tiny.ipa", Some("b"))])]));
            let mut state = after_first_minute();
            for tries in 1..=4 {
                *fake.fetch.borrow_mut() = Some(Err(refused.clone()));
                run(look(&mut state, &fake, &list, &mut HashSet::new()));
                assert_eq!(fake.fetched.borrow().len(), tries, "{refused:?}");
                assert_eq!(state.gap("a"), PAGE_GAP * (1 << (tries - 1)), "{refused:?}");
                assert_eq!(fake.notices.borrow().len(), usize::from(tries >= 3));
                let gap = state.gap("a");
                state.asked.values_mut().for_each(|at| *at -= gap);
            }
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
                min_os: None,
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

    /// A source's newest needs a newer system: said, until the device has it (its system is asked, not remembered).
    #[test]
    fn a_source_s_version_for_a_newer_system_is_said_then_fetched() {
        let (mut app, fake) = from_source(&[("1.2", Some(0xbb))]);
        app.os_version = "26.0".into();
        if let Some(Ok(source)) = fake.source.borrow_mut().as_mut() {
            source.apps[0].versions[0].min_os = Some("27.0".into());
        }
        let list = list_with(&scratch("source-system"), vec![app.clone()]);
        let said = Line::Waiting {
            version: "1.2".into(),
            why: Why::System,
        };
        let mut state = after_first_minute();
        for (now, line, fetched) in [("26.4", &said, 0), ("27.1", &Line::UpToDate, 1)] {
            *fake.system.borrow_mut() = Some(now.into());
            state.pressed = HashSet::from(["s".into()]);
            state.asked.clear();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            let got = (state.lines.get("s"), fake.fetched.borrow().len());
            assert_eq!(got, (Some(line), fetched), "with {now}");
            assert_eq!(AppUpdates::load(&list).apps[0].os_version, now);
        }
        // Already on: nothing to wait for.
        app.installed.short = "1.2".into();
        let list = list_with(&scratch("source-system-on"), vec![app.clone()]);
        *fake.system.borrow_mut() = None;
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.lines.get("s"), Some(&Line::UpToDate));
        // Installed with its oldest system lowered: its updates are too.
        app.installed.short = "1.1".into();
        app.options = serde_json::json!({ "features": { "support_minimum_os_version": true } });
        let list = list_with(&scratch("source-system-lowered"), vec![app]);
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.fetched.borrow().len(), 2);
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
        let refused = Line::Refused {
            version: "2.0".into(),
            why: RefusedWhy::NoChecksum,
        };
        assert_eq!(state.lines["a"], refused);
        assert!(fake.fetched.borrow().is_empty());
        assert_eq!(fake.notices.borrow().len(), 1, "said, and once");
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
            min_os: None,
        })));
        (list, fake)
    }

    /// A failed update's wait isn't the next version's: that one may be the cure.
    #[test]
    fn a_new_version_goes_on_at_once_after_a_failed_one() {
        let (list, fake) = one_waiting("cure");
        *fake.install.borrow_mut() = Some(Err("the device said no".into()));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.installs.get(), 1);
        *fake.answer.borrow_mut() = Some(Ok(Releases {
            list: listed(&[
                ("1.2", false, &[("Tiny.ipa", Some("c"))]),
                ("1.1", false, &[("Tiny.ipa", Some("b"))]),
            ]),
            moved_to: None,
        }));
        *fake.fetch.borrow_mut() = Some(Ok(Some(waiting_for("1.2", "cc"))));
        state.asked.clear();
        state.pressed = HashSet::from(["a".into()]); // asked again, but not marked to install
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.installs.get(), 2);
    }

    /// A big file cut off again and again starts from nothing each time: tried less and less often, never given up.
    /// Another app on the page, with nothing wrong, doesn't bring its next try forward.
    #[test]
    fn a_failing_download_is_tried_less_often() {
        let mut other = followed("b", "U2");
        other.last_sha256 = "bb".repeat(32);
        for others in [vec![], vec![other]] {
            let apps = [vec![followed("a", "U1")], others].concat();
            let list = list_with(&scratch("less-often"), apps);
            let fake = answered(listed(&[("1.1", false, &[("Tiny.ipa", Some("b"))])]));
            *fake.fetch.borrow_mut() = Some(Err(Refused::Download("cut off".into())));
            let mut state = after_first_minute();
            for (minutes, tries) in [(0, 1), (11, 2), (11, 2), (10, 3), (30, 3), (11, 4)] {
                let passed = Duration::from_secs(minutes * 60);
                state.asked.values_mut().for_each(|at| *at -= passed);
                run(look(&mut state, &fake, &list, &mut HashSet::new()));
                assert_eq!(fake.fetched.borrow().len(), tries, "{minutes} minutes on");
            }
        }
    }

    /// The device had another copy already while a newer one is held: looked at again in ten minutes, not six hours.
    #[test]
    fn a_copy_the_device_had_is_looked_at_soon() {
        let (list, fake) = one_waiting("had-already");
        AppUpdates::change(&list, |l| l.apps[0].checked_at = Some(Utc::now())).unwrap();
        let mut state = after_first_minute();
        let held = AppUpdates::load(&list).apps.remove(0);
        state.asked.insert("o/n".into(), Instant::now());
        state.not_had(&fake, &held, "1.1", Why::NoChecksum);
        AppUpdates::change(&list, |l| l.apps[0].installed = version("1.0.5", "1")).unwrap();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(state.lines["a"], Line::Checking);
        state.asked.values_mut().for_each(|at| *at -= PAGE_GAP);
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_ne!(state.lines["a"], Line::Checking);
    }

    #[test]
    fn check_now_outlasts_a_list_that_cant_be_read() {
        let (list, fake) = one_waiting("pressed-unread");
        let mut state = after_first_minute();
        pressed(&mut state, "a");
        let mut marked = HashSet::from(["a".to_string()]);
        let away = list.with_file_name("away");
        std::fs::rename(&list, &away).unwrap();
        std::fs::create_dir(&list).unwrap(); // there, and not to be read
        run(look(&mut state, &fake, &list, &mut marked));
        assert!(marked.contains("a") && state.pressed.contains("a"));
        std::fs::remove_dir(&list).unwrap();
        std::fs::rename(&away, &list).unwrap();
        run(look(&mut state, &fake, &list, &mut marked));
        assert_eq!(fake.installs.get(), 1);
        assert!(state.pressed.is_empty());
    }

    /// Check Now tries a failed install once more, then its wait counts again: not signed and sent at every look.
    #[test]
    fn check_now_tries_a_failing_install_once() {
        for failing in [
            Err("the device said no".into()),
            Ok(Done::NotYet(Why::ByHand)),
        ] {
            let (list, fake) = one_waiting("marked-failing");
            *fake.install.borrow_mut() = Some(failing.clone());
            let mut state = after_first_minute();
            for tries in 1..3 {
                pressed(&mut state, "a");
                let mut marked = HashSet::from(["a".to_string()]);
                for _ in 0..3 {
                    run(look(&mut state, &fake, &list, &mut marked));
                }
                assert_eq!(fake.installs.get(), tries, "{failing:?}");
            }
        }
    }

    /// An older update going on doesn't hide that the newest one's file couldn't be had, whenever it goes on.
    #[test]
    fn a_failed_download_shows_after_the_one_before_it_goes_on() {
        let mut app = followed("a", "U1");
        app.waiting = Some(waiting_for("1.5", "c"));
        let releases: &[(&str, bool, &[(&str, Option<&str>)])] = &[
            ("2.0", false, &[("Tiny.ipa", Some("b"))]),
            ("1.5", false, &[("Tiny.ipa", Some("c"))]),
        ];
        for (failed, said) in [
            (Refused::Download("cut off".into()), Why::Download),
            (Refused::Room, Why::Room),
        ] {
            let list = list_with(&scratch("newest-not-had"), vec![app.clone()]);
            let fake = answered(listed(releases));
            *fake.saves_in.borrow_mut() = Some(list.clone());
            *fake.fetch.borrow_mut() = Some(Err(failed));
            *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::Reach)));
            let mut state = after_first_minute();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            *fake.install.borrow_mut() = None; // it goes on
            for _ in 0..2 {
                run(look(&mut state, &fake, &list, &mut HashSet::new()));
                let newest = Line::Waiting {
                    version: "2.0".into(),
                    why: said,
                };
                assert_eq!(state.lines["a"], newest);
            }
            assert_eq!(fake.fetched.borrow().len(), 1, "its wait is kept");
        }
    }

    /// A version put on by hand is no longer said to be missing, whatever kept it from going on.
    #[test]
    fn a_version_put_on_by_hand_ends_its_line() {
        for why in [Why::Download, Why::Room, Why::System, Why::Reach] {
            let (list, fake) = one_waiting("put-on-by-hand");
            match why {
                Why::Download => {
                    *fake.fetch.borrow_mut() = Some(Err(Refused::Download("cut off".into())))
                }
                Why::Room => *fake.fetch.borrow_mut() = Some(Err(Refused::Room)),
                _ => *fake.install.borrow_mut() = Some(Ok(Done::NotYet(why))),
            }
            let mut state = after_first_minute();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert!(matches!(&state.lines["a"], Line::Waiting { why: w, .. } if *w == why));
            // As an install in the window leaves it.
            AppUpdates::change(&list, |l| {
                l.apps[0].installed = version("1.1", "2");
                l.apps[0].waiting = None;
                l.apps[0].checked_at = None;
            })
            .unwrap();
            *fake.fetch.borrow_mut() = Some(Ok(None)); // no newer than that copy
            let minute = Duration::from_secs(60);
            state.asked.values_mut().for_each(|at| *at -= minute);
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            assert_eq!(state.lines["a"], Line::UpToDate, "{why:?}");
        }
    }

    /// The install says "updating" itself, so what became of it is shown even when that's what was said before.
    #[test]
    fn each_install_s_end_is_shown() {
        let (list, fake) = one_waiting("shown-again");
        *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::Reach)));
        let mut state = after_first_minute();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        fake.shown.borrow_mut().clear();
        run(look(&mut state, &fake, &list, &mut HashSet::new()));
        assert_eq!(fake.shown.borrow().len(), 1);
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
        state.retry.get_mut("a").unwrap().0 = SystemTime::now() + Duration::from_secs(60);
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

    /// What someone must put right first isn't asked of the device every minute, and Check Now's one try is spent, so
    /// an app in use is never closed by a press long ago.
    #[test]
    fn a_device_that_needs_someone_is_not_asked_every_minute() {
        for why in [Why::System, Why::Gone, Why::Pair, Why::SignIn] {
            let (list, fake) = one_waiting("needs-someone");
            *fake.install.borrow_mut() = Some(Ok(Done::NotYet(why)));
            let mut marked = HashSet::from(["a".to_string()]);
            let mut state = after_first_minute();
            for _ in 0..3 {
                run(look(&mut state, &fake, &list, &mut marked));
            }
            assert_eq!((fake.installs.get(), marked.len()), (1, 0), "{why:?}");
            assert_eq!(state.retry["a"].1, RETRY_AFTER, "never longer: {why:?}");
            state.retry.clear(); // signed in, or paired again
            run(look(&mut state, &fake, &list, &mut marked));
            assert_eq!(fake.installs.get(), 2, "{why:?}");
        }
    }

    /// Issue #73: put right while its download was going, an Apple TV's app isn't refused as an iPhone's after all.
    #[test]
    fn a_download_begun_for_the_wrong_kind_changes_nothing() {
        let list = list_with(&scratch("kind-meanwhile"), vec![followed("a", "TV")]);
        let before = AppUpdates::load(&list).apps.remove(0);
        crate::app_updates::known_apple_tv(&list, "TV");
        let put_right = AppUpdates::load(&list).apps;
        save(&list, &before, |a| {
            a.refused = Some(RefusedRelease {
                tag: "1.1".into(),
                why: RefusedWhy::OtherDevice,
            });
        });
        assert_eq!(AppUpdates::load(&list).apps, put_right);
    }

    /// Every version now needs a newer system: an update waiting already fits the device and stays, unless all that's
    /// left is older than it.
    #[test]
    fn a_waiting_update_outlives_a_version_for_a_newer_system() {
        for (offered, waits_for, stays) in [
            ("1.4", "1.3", true),
            ("1.3", "1.3", true),
            ("1.3", "1.3-beta2", true),
            ("1.2", "1.3", false),
        ] {
            let (mut app, fake) = from_source(&[(offered, Some(0xcc))]);
            app.os_version = "26.0".into();
            app.waiting = Some(waiting_for(waits_for, "b"));
            if let Some(Ok(source)) = fake.source.borrow_mut().as_mut() {
                source.apps[0].versions[0].min_os = Some("27.0".into());
            }
            *fake.install.borrow_mut() = Some(Ok(Done::NotYet(Why::Reach)));
            let list = list_with(&scratch("source-outlives"), vec![app]);
            let mut state = after_first_minute();
            run(look(&mut state, &fake, &list, &mut HashSet::new()));
            let waits = AppUpdates::load(&list).apps[0].waiting.is_some();
            assert_eq!(waits, stays, "{offered} offered");
            let said =
                matches!(&state.lines["s"], Line::Waiting { version, .. } if version == waits_for);
            assert_eq!(said, stays, "{offered}: {:?}", state.lines["s"]);
        }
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
