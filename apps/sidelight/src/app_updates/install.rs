//! A waiting update put on its device: in reach, the app not in use (unless Check Now, or a day has passed), still
//! there, the same team, then installed with no one asked anything.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rust_i18n::t;
use sidelight_store::{AccountStore, AppUpdates, AppVersion, FollowedApp, Signer};
use sidelight_utils::github_releases::{Verdict, judge};
use sidelight_utils::{Device, InstalledCopy, Package, SignerOptions, installs};

use super::Why;
use super::check::Done;
use crate::install::SignWith;

/// An app's device is tried through Tailscale at most this often.
const FAR_GAP: Duration = Duration::from_secs(30 * 60);
/// An app found in use is installed over only after this, so an app never closed still gets its update.
pub(crate) const IN_USE_WAIT: chrono::TimeDelta = chrono::TimeDelta::hours(24);
/// Sightings further apart start the day again.
const IN_USE_GAP: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// How a device was found.
pub(crate) enum Found<H> {
    Near(Device),
    /// Through Tailscale, directly or by relay; `H` holds it against a refresh reaching it too.
    Far(Device, bool, H),
    /// Reached through Tailscale, but the update is too big to send that way.
    TooBig,
    /// An Apple TV that no longer takes its pairing.
    Unpaired,
    Gone,
}

/// What the device signs with now, against what installed the followed copy.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Now {
    Certificate {
        team: Option<String>,
    },
    /// The Apple ID that installed the app, if it's still signed in, and the team chosen for it ("" for Apple's first).
    AppleId {
        signed_in: bool,
        blocked: bool,
        team: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Check {
    Go,
    OtherTeam,
    SignIn,
    Blocked,
}

/// Whether the update would replace the copy there: the same team as signed it, a certificate's or the same Apple
/// ID's, never a second copy (another team's install lands beside it, or is refused).
pub(crate) fn team_check(app: &FollowedApp, now: &Now) -> Check {
    match (now, &app.signer) {
        (Now::Certificate { team }, _) => match team.as_deref() == Some(app.team.as_str()) {
            true => Check::Go,
            false => Check::OtherTeam,
        },
        (Now::AppleId { team, .. }, Signer::Certificate(_)) => {
            match !team.is_empty() && *team == app.team {
                true => Check::Go,
                false => Check::OtherTeam,
            }
        }
        (
            Now::AppleId {
                signed_in: false, ..
            },
            Signer::AppleId(_),
        ) => Check::SignIn,
        (Now::AppleId { blocked: true, .. }, Signer::AppleId(_)) => Check::Blocked,
        (Now::AppleId { team, .. }, Signer::AppleId(_)) => {
            match team.is_empty() || app.team.is_empty() || *team == app.team {
                true => Check::Go,
                false => Check::OtherTeam,
            }
        }
    }
}

/// The app as it went on: its bundle ID, the team that signed it, and the install's notes.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Put {
    pub bundle_id: Option<String>,
    pub team: Option<String>,
    pub os_version: Option<String>,
    /// What the window's finished page would have said (a pairing file that didn't go in, add-ons left out).
    pub notes: Vec<String>,
}

/// Why an install stopped: a question no one is there to answer, or what went wrong.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stopped {
    Question,
    Failed(String),
}

/// The device's side of an update, faked in tests.
pub(crate) trait Reach {
    type Hold;
    type Guard;
    /// The device kept for this install alone (`busy.rs`); `None` while anything else has it.
    fn hold(&self, udid: &str) -> Option<Self::Guard>;
    async fn device(&self, app: &FollowedApp, size: u64) -> Found<Self::Hold>;
    /// The device ready to be asked anything: an Apple TV is reached over the network first.
    async fn ready(&self, device: Device) -> Result<Device, Why>;
    /// Whether the app is in use on the device; `None` where that isn't asked (an Apple TV, this Mac).
    async fn in_use(&self, device: &Device, id: &str) -> Result<Option<bool>, String>;
    /// The copy on the device; `Ok(None)` when it isn't there, or another app has taken its ID.
    async fn installed(
        &self,
        device: &Device,
        app: &FollowedApp,
    ) -> Result<Option<AppVersion>, String>;
    /// The device's system version, when it gives it.
    async fn system(&self, device: &Device) -> Option<String>;
    /// The install begins: the menu says so.
    fn installing(&self, _: &FollowedApp, _: &str) {}
    fn now(&self, app: &FollowedApp, device: &Device) -> Now;
    async fn put_on(
        &self,
        app: &FollowedApp,
        device: &Device,
        far: Option<bool>,
    ) -> Result<Put, Stopped>;
    fn notice(&self, text: &str);
    /// True the first time `key` is asked: a notice said once.
    fn once(&self, key: String) -> bool;
}

/// Puts `app`'s waiting update on its device, if every check lets it.
pub(crate) async fn install_waiting_with<R: Reach>(
    reach: &R,
    app: &FollowedApp,
    now_marked: bool,
    list: &Path,
) -> Result<Done, String> {
    let Some(waiting) = &app.waiting else {
        return Ok(Done::Updated);
    };
    if app.other_team {
        return Ok(Done::NotYet(Why::OtherTeam));
    }
    let version = waiting.version.short.clone();
    let held_for = |why: Why| {
        if reach.once(format!("{}:{why:?}:{version}", app.id)) {
            let version = version.clone();
            reach.notice(&crate::tray::update_line(
                app,
                &super::Line::Waiting { version, why },
            ));
        }
        Ok(Done::NotYet(why))
    };
    let size = match std::fs::metadata(&waiting.file) {
        Ok(file) => file.len(),
        // Deleted by hand, or by the computer's own cleaning: had again, as one never seen.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            log::warn!("{} {version}'s download is gone: fetched again", app.name);
            let _ = AppUpdates::change(list, |l| {
                let same = |a: &&mut FollowedApp| {
                    a.id == app.id && a.waiting.as_ref().is_some_and(|w| w.file == waiting.file)
                };
                if let Some(a) = l.apps.iter_mut().find(same) {
                    (a.waiting, a.checked_at) = (None, None);
                    a.last_sha256.clear();
                }
            });
            return Ok(Done::NotYet(Why::Download));
        }
        Err(_) => 0,
    };
    let (device, far, _hold) = match reach.device(app, size).await {
        Found::Near(device) => (device, None, None),
        Found::Far(device, direct, hold) => (device, Some(direct), Some(hold)),
        Found::TooBig => {
            if reach.once(format!("{}:too-big:{version}", app.id)) {
                reach.notice(&crate::remote::reach::full_install_notice(
                    &app.name,
                    app.shown_device(),
                    app.apple_tv,
                ));
            }
            return Ok(Done::NotYet(Why::Reach));
        }
        Found::Unpaired => return held_for(Why::Pair),
        Found::Gone => return Ok(Done::NotYet(Why::Reach)),
    };
    let device = match reach.ready(device).await {
        Ok(device) => device,
        Err(Why::Pair) => return held_for(Why::Pair),
        Err(why) => return Ok(Done::NotYet(why)),
    };
    let on_device = match reach.installed(&device, app).await {
        Ok(Some(on_device)) => on_device,
        // Taken off by hand, perhaps for good: the line says so, with no notice.
        Ok(None) => return Ok(Done::NotYet(Why::Gone)),
        Err(e) => {
            log::warn!("{}'s apps not read: {e}", app.shown_device());
            return Ok(Done::NotYet(Why::Reach));
        }
    };
    // Read again: Stop Updating or an install by hand may have come while an earlier update was installing.
    let fresh = AppUpdates::load(list)
        .apps
        .into_iter()
        .find(|a| a.id == app.id);
    let Some(fresh) =
        fresh.filter(|a| a.waiting.as_ref().map(|w| &w.sha256) == Some(&waiting.sha256))
    else {
        return Ok(Done::NotYet(Why::Reach));
    };
    let newest = match judge(&fresh.installed, &on_device, false) {
        Verdict::Install if fresh.typed_version.as_ref() != Some(&on_device.short) => on_device,
        _ => fresh.installed,
    };
    if judge(&newest, &waiting.version, app.use_tests) == Verdict::Leave {
        log::info!(
            "{} {version} is no newer than the copy on {}: dropped",
            app.name,
            app.shown_device()
        );
        let id = app.id.clone();
        let _ = AppUpdates::change(list, |l| {
            if let Some(a) = l.apps.iter_mut().find(|a| a.id == id) {
                a.waiting = None;
                a.installed = newest;
            }
        });
        super::let_go_in(list, &waiting.file);
        return Ok(Done::AlreadyThere);
    }
    match team_check(app, &reach.now(app, &device)) {
        Check::Go => {}
        Check::OtherTeam => {
            reach.notice(&t!(
                "notice_update_other_team",
                app = app.name,
                version = version,
                device = app.shown_device()
            ));
            let id = app.id.clone();
            let _ = AppUpdates::change(list, |l| {
                l.apps
                    .iter_mut()
                    .filter(|a| a.id == id)
                    .for_each(|a| a.other_team = true);
            });
            return Ok(Done::NotYet(Why::OtherTeam));
        }
        Check::SignIn => {
            if reach.once(format!("{}:sign-in", app.id)) {
                reach.notice(&t!(
                    "notice_update_sign_in",
                    app = app.name,
                    device = app.shown_device()
                ));
            }
            return Ok(Done::NotYet(Why::SignIn));
        }
        Check::Blocked => {
            if let Signer::AppleId(email) = &app.signer
                && reach.once(format!("{}:blocked", app.id))
            {
                reach.notice(&crate::refresh::signing_blocked_notice(email));
            }
            return Ok(Done::NotYet(Why::SignIn));
        }
    }
    if let Some(needs) = needs_newer(app)
        && let Some(system) = reach.system(&device).await
        && older(&system, needs)
    {
        return held_for(Why::System);
    }
    // Last: reading the log takes seconds.
    if !now_marked && let Some(why) = still_in_use(reach, app, &device, list).await {
        return Ok(Done::NotYet(why));
    }
    let Some(_held) = reach.hold(&app.udid) else {
        return Ok(Done::NotYet(Why::Turn));
    };
    // Once: a try that fails again the same way has no notice of its own to follow this one.
    if reach.once(format!("{}:updating:{version}", app.id)) {
        reach.notice(&t!(
            "notice_update_updating",
            app = app.name,
            device = app.shown_device(),
            version = version
        ));
    }
    reach.installing(app, &version);
    let put = match reach.put_on(app, &device, far).await {
        Ok(put) => put,
        Err(Stopped::Question) => {
            if reach.once(format!("{}:by-hand:{version}", app.id)) {
                reach.notice(&t!(
                    "notice_update_by_hand",
                    app = app.name,
                    device = app.shown_device()
                ));
            }
            return Ok(Done::NotYet(Why::ByHand));
        }
        Err(Stopped::Failed(e)) => return Err(e),
    };
    reach.notice(&t!(
        "notice_update_done",
        app = app.name,
        device = app.shown_device(),
        version = version
    ));
    for note in &put.notes {
        reach.notice(note);
    }
    let (id, file, version) = (
        app.id.clone(),
        waiting.file.clone(),
        waiting.version.clone(),
    );
    let saved = AppUpdates::change(list, |l| {
        if let Some(a) = l.apps.iter_mut().find(|a| a.id == id) {
            a.installed = version;
            a.typed_version = None;
            a.waiting = None;
            if let Some(bundle_id) = put.bundle_id {
                a.installed_id = bundle_id;
            }
            if let Some(team) = put.team {
                a.team = team;
            }
            if let Some(os) = put.os_version {
                a.os_version = os;
            }
        }
    });
    if let Err(e) = saved {
        log::error!("Couldn't save {}'s update: {e}", app.name);
    }
    super::let_go_in(list, &file);
    Ok(Done::Updated)
}

/// The system the waiting update asks for, unless its install lowers that or the device had it already.
fn needs_newer(app: &FollowedApp) -> Option<&str> {
    let needs = app.waiting.as_ref()?.min_os.as_deref()?;
    let had = !app.os_version.is_empty() && !older(&app.os_version, needs);
    (!lowers_system(app) && !had).then_some(needs)
}

/// The app was put on with the oldest system it allows lowered, as its updates are.
pub(super) fn lowers_system(app: &FollowedApp) -> bool {
    app.options["features"]["support_minimum_os_version"].as_bool() == Some(true)
}

fn older(system: &str, than: &str) -> bool {
    let version = |v: &str| AppVersion {
        short: v.into(),
        build: String::new(),
    };
    judge(&version(system), &version(than), false) == Verdict::Install
}

/// Looks at how an install goes, and the looks in a row with no step from it before it's given up as stuck: a big app
/// takes hours, but says how far it is. It would hold up every other app's updates.
const STEP_LOOK: Duration = Duration::from_secs(30);
const STILL_LOOKS: u32 = 30;

/// `work`'s answer, or that it's stuck; the steps it sent are kept in `said`.
async fn unless_stuck<T>(
    work: impl Future<Output = Result<T, String>>,
    steps: &std::sync::mpsc::Receiver<(String, i32)>,
    said: &mut Vec<(String, i32)>,
    look: Duration,
) -> Result<T, String> {
    let mut work = std::pin::pin!(work);
    let mut still = 0;
    while still < STILL_LOOKS {
        if let Ok(done) = tokio::time::timeout(look, &mut work).await {
            said.extend(steps.try_iter());
            return done;
        }
        let before = said.len();
        said.extend(steps.try_iter());
        still = if said.len() > before { 0 } else { still + 1 };
    }
    Err(t!("reason_install_stuck").into())
}

/// The longest a device may take to answer a question.
const ANSWER: Duration = Duration::from_secs(60);

/// Why the update waits, if it does: the app is in use (or the device doesn't say), and not yet for a whole day.
async fn still_in_use<R: Reach>(
    reach: &R,
    app: &FollowedApp,
    device: &Device,
    list: &Path,
) -> Option<Why> {
    let why = match reach.in_use(device, &app.installed_id).await {
        Ok(Some(true)) => Why::InUse,
        Ok(_) => return None,
        Err(e) => {
            log::warn!(
                "Couldn't read whether {} is in use on {}: {e}",
                app.name,
                app.shown_device()
            );
            Why::InUseUnknown
        }
    };
    let now = chrono::Utc::now();
    let waiting = app.waiting.as_ref()?;
    let since = match waiting
        .in_use_last
        .is_some_and(|last| now - last < IN_USE_GAP)
    {
        true => waiting.in_use_since.unwrap_or(now),
        false => now,
    };
    let id = app.id.clone();
    let _ = AppUpdates::change(list, |l| {
        let found = l.apps.iter_mut().find(|a| a.id == id);
        if let Some(w) = found.and_then(|a| a.waiting.as_mut()) {
            (w.in_use_since, w.in_use_last) = (Some(since), Some(now));
        }
    });
    if now - since < IN_USE_WAIT {
        return Some(why);
    }
    log::info!(
        "{} has been in use on {} for a day: updated anyway",
        app.name,
        app.shown_device()
    );
    None
}

/// The Apple ID an update signs with on a device that doesn't use a certificate: the one that installed the app,
/// or the one in use for an app a certificate installed.
fn signing_account<'s>(
    store: &'s AccountStore,
    signer: &Signer,
) -> Option<&'s sidelight_store::GsaAccount> {
    match signer {
        Signer::AppleId(email) => store.get_account(email),
        Signer::Certificate(_) => store.selected_account(),
    }
}

/// The real devices: near ones from the window's list, far ones through Tailscale with Refresh from anywhere.
#[derive(Default)]
pub(crate) struct Devices {
    /// When each app was last tried on its device away, and each device that didn't answer (their IDs never match).
    far_tried: Mutex<HashMap<String, Instant>>,
    told: Mutex<HashSet<String>>,
}

impl Devices {
    /// Whether `app` may be tried on its device away now: a device that answers has all its apps tried.
    fn may_try_far(&self, app: &FollowedApp) -> bool {
        let mut tried = self.far_tried.lock().unwrap();
        let lately = |id: &String| tried.get(id).is_some_and(|at| at.elapsed() < FAR_GAP);
        if lately(&app.udid) || lately(&app.id) {
            return false;
        }
        tried.insert(app.id.clone(), Instant::now());
        true
    }

    fn not_reached(&self, app: &FollowedApp) {
        let mut tried = self.far_tried.lock().unwrap();
        tried.insert(app.udid.clone(), Instant::now());
    }

    /// The system `app`'s device has now, when it's near: never looked for through Tailscale just for this.
    pub async fn system_near(&self, app: &FollowedApp) -> Option<String> {
        let connected = crate::screen::connected_devices()?;
        let device = connected.lock().ok()?.get(&app.udid).cloned()?;
        self.system(&self.ready(device).await.ok()?).await
    }
}

impl Reach for Devices {
    type Hold = Option<crate::remote::Reaching>;
    type Guard = crate::busy::Held;

    fn hold(&self, udid: &str) -> Option<Self::Guard> {
        crate::busy::hold(udid, crate::busy::Holder::AppUpdate).ok()
    }

    async fn device(&self, app: &FollowedApp, size: u64) -> Found<Self::Hold> {
        let connected = crate::screen::connected_devices();
        let near = connected.and_then(|c| c.lock().ok()?.get(&app.udid).cloned());
        if let Some(device) = near {
            return Found::Near(device);
        }
        let store = crate::screen::saved_settings();
        let gone = || match crate::remote::setup::refused(&app.udid) {
            true => Found::Unpaired,
            false => Found::Gone,
        };
        let Some(phone) = crate::phone_install::phones::away(&store)
            .into_iter()
            .find(|p| p.udid == app.udid)
        else {
            return gone();
        };
        if !self.may_try_far(app) {
            return Found::Gone;
        }
        match crate::phone_install::find(&phone).await {
            Ok((device, crate::phone_install::Route::Local, hold)) => {
                let _ = hold;
                Found::Near(device)
            }
            Ok((device, route, hold)) => {
                let direct = route == crate::phone_install::Route::Direct;
                match size <= crate::remote::reach::send_limit(direct) {
                    true => Found::Far(device, direct, hold),
                    false => Found::TooBig,
                }
            }
            Err(e) => {
                self.not_reached(app);
                log::info!(
                    "{} not reached for {}'s update: {e}",
                    app.shown_device(),
                    app.name
                );
                gone()
            }
        }
    }

    async fn in_use(&self, device: &Device, id: &str) -> Result<Option<bool>, String> {
        let read = tokio::time::timeout(ANSWER, device.app_in_use(id));
        let read = read.await.map_err(|e| e.to_string())?;
        read.map_err(|e| e.to_string())
    }

    async fn ready(&self, device: Device) -> Result<Device, Why> {
        sidelight_utils::apple_tv::ready(&crate::defaults::get_data_path(), &device)
            .await
            .map_err(|e| {
                log::warn!("{} not reached: {e}", device.shown_name());
                let paired = sidelight_utils::apple_tv::paired(&crate::defaults::get_data_path());
                match e {
                    sidelight_utils::Error::PairingRefused => Why::Pair,
                    _ if device.silent() => Why::Reach,
                    _ if !paired.iter().any(|tv| tv.udid == device.udid) => Why::Pair,
                    _ => Why::Reach,
                }
            })
    }

    async fn installed(
        &self,
        device: &Device,
        app: &FollowedApp,
    ) -> Result<Option<AppVersion>, String> {
        let read = device.installed_copies(vec![app.installed_id.clone()]);
        let read = tokio::time::timeout(ANSWER, read);
        let found = read.await.map_err(|e| e.to_string())?;
        let found = found.map_err(|e| e.to_string())?.pop();
        let kept = installs::on_device(&crate::defaults::get_data_path(), &app.udid);
        let ours = found.filter(|copy| !replaced(app, copy, &kept));
        Ok(ours.map(|copy| {
            let (short, build) = copy.version;
            AppVersion { short, build }
        }))
    }

    async fn system(&self, device: &Device) -> Option<String> {
        let read = tokio::time::timeout(ANSWER, device.os_version());
        read.await.ok()?.ok()
    }

    fn installing(&self, app: &FollowedApp, version: &str) {
        let version = version.into();
        super::show_line(&app.id, super::Line::Installing { version });
    }

    fn now(&self, app: &FollowedApp, device: &Device) -> Now {
        let store = crate::screen::saved_settings();
        let certificates =
            sidelight_utils::own_certificate::load_all(&crate::defaults::get_data_path());
        if let Some(SignWith::Certificate(cert)) =
            crate::sign_with::sign_with(&store, &certificates, Some(device))
        {
            return Now::Certificate {
                team: cert.summary.team,
            };
        }
        let account = signing_account(&store, &app.signer);
        Now::AppleId {
            signed_in: account.is_some_and(|a| !store.sign_in_ended(a.email())),
            blocked: account.is_some_and(|a| store.signing_blocked(a.email())),
            team: account.map(|a| a.team_id().clone()).unwrap_or_default(),
        }
    }

    async fn put_on(
        &self,
        app: &FollowedApp,
        device: &Device,
        far: Option<bool>,
    ) -> Result<Put, Stopped> {
        let failed = |e: String| Stopped::Failed(e);
        let waiting = app
            .waiting
            .as_ref()
            .ok_or_else(|| failed("nothing waits".into()))?;
        let package = Package::new(waiting.file.clone())
            .map_err(|e| failed(crate::screen::plain_error::package_error(&e)))?;
        let mut store = crate::screen::saved_settings();
        let certificates =
            sidelight_utils::own_certificate::load_all(&crate::defaults::get_data_path());
        let sign_with = match crate::sign_with::sign_with(&store, &certificates, Some(device)) {
            Some(SignWith::Certificate(cert)) => SignWith::Certificate(cert),
            _ => {
                let account = signing_account(&store, &app.signer).cloned();
                SignWith::AppleId(account.ok_or_else(|| failed(t!("error_sign_in_first").into()))?)
            }
        };
        let mut options = update_options(app, &crate::defaults::get_data_path()).map_err(failed)?;
        options.refresh = store.refreshes().get(&app.udid).is_some_and(|phone| {
            phone
                .apps
                .iter()
                .any(|a| a.bundle_id.as_deref() == Some(app.installed_id.as_str()))
        });
        let (steps, step_by_step) = std::sync::mpsc::channel();
        let mut said = Vec::new();
        let install = crate::install::run_installation(
            &package,
            Some(device),
            &options,
            Some(&sign_with),
            Some(&mut store),
            &steps,
        );
        let install = unless_stuck(install, &step_by_step, &mut said, STEP_LOOK);
        let limited = async {
            match far {
                Some(_) => tokio::time::timeout(crate::refresh::REMOTE_RESIGN_LIMIT, install)
                    .await
                    .unwrap_or_else(|_| Err(t!("reason_resign_too_slow").to_string())),
                None => install.await,
            }
        };
        let (installed, asked) = crate::certificate_reset::unattended(limited).await;
        if let SignWith::AppleId(account) = &sign_with {
            crate::refresh::note_signing(
                &crate::remote::store_path(),
                account.email(),
                installed.as_ref().map(|_| ()),
            );
        }
        match installed {
            Ok(done) => Ok(Put {
                bundle_id: done.bundle_id,
                team: done.team,
                os_version: done.os_version,
                notes: said
                    .into_iter()
                    .filter(|(_, at)| *at == crate::screen::progress::NOTE)
                    .map(|(note, _)| note)
                    .collect(),
            }),
            Err(_) if asked => Err(Stopped::Question),
            Err(e) => Err(failed(e)),
        }
    }

    fn notice(&self, text: &str) {
        crate::remote::notice(text);
    }

    fn once(&self, key: String) -> bool {
        self.told.lock().unwrap().insert(key)
    }
}

/// Whether `copy`, under `app`'s ID on its device, is another app: by what's kept of it, else by the name `app` was
/// installed with, else by its waiting update's (one that can't be read is left for the install to say why).
fn replaced(app: &FollowedApp, copy: &InstalledCopy, kept: &[installs::Kept]) -> bool {
    if let Some(kept) = installs::kept_of(kept, copy) {
        return !installs::same_id(&kept.original_id, &app.original_id);
    }
    if [&copy.name, &copy.shown].contains(&&app.name) {
        return false;
    }
    let update = app
        .waiting
        .as_ref()
        .map(|w| sidelight_utils::app_info(&w.file));
    let Some(Ok(update)) = update else {
        return false;
    };
    let name = app.options.get("custom_name").and_then(|n| n.as_str());
    installs::same(&[], copy, &update, name) != installs::Same::Yes
}

/// The choices saved at the first install, as they were, except the add-ons left out: the latest choice counts.
fn update_options(app: &FollowedApp, data: &Path) -> Result<SignerOptions, String> {
    let mut options: SignerOptions =
        serde_json::from_value(app.options.clone()).map_err(|e| e.to_string())?;
    options.removed_addons = sidelight_utils::addons::remembered(data, &app.original_id);
    options.custom_identifier = Some(app.installed_id.clone());
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_updates::check::tests::{followed, scratch};
    use sidelight_store::{AppVersion, Waiting};
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;

    struct Fake {
        found: RefCell<Option<Found<()>>>,
        in_use: Result<Option<bool>, String>,
        installed: Result<Option<AppVersion>, String>,
        now: Now,
        put: Result<Put, Stopped>,
        puts: Cell<u32>,
        ready: Result<(), Why>,
        system: Option<String>,
        /// The names of the devices each step was given.
        seen: RefCell<Vec<String>>,
        notices: RefCell<Vec<String>>,
        told: RefCell<HashSet<String>>,
        held: bool,
    }

    fn device() -> Device {
        Device::saved("iPhone", "U1", false, false)
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                found: RefCell::new(Some(Found::Near(device()))),
                in_use: Ok(Some(false)),
                installed: Ok(Some(AppVersion {
                    short: "1.0".into(),
                    build: "1".into(),
                })),
                now: Now::AppleId {
                    signed_in: true,
                    blocked: false,
                    team: "T1".into(),
                },
                put: Ok(Put {
                    bundle_id: Some("com.example.tiny.T1".into()),
                    team: Some("T1".into()),
                    os_version: None,
                    ..Default::default()
                }),
                puts: Cell::new(0),
                ready: Ok(()),
                system: Some("26.2".into()),
                seen: RefCell::default(),
                notices: RefCell::default(),
                told: RefCell::default(),
                held: false,
            }
        }
    }

    impl Reach for Fake {
        type Hold = ();
        type Guard = ();
        fn hold(&self, _: &str) -> Option<()> {
            (!self.held).then_some(())
        }
        async fn device(&self, _: &FollowedApp, _: u64) -> Found<()> {
            self.found.borrow_mut().take().unwrap_or(Found::Gone)
        }
        async fn ready(&self, mut device: Device) -> Result<Device, Why> {
            self.ready?;
            device.name = "ready".into();
            Ok(device)
        }
        async fn in_use(&self, device: &Device, _: &str) -> Result<Option<bool>, String> {
            self.seen.borrow_mut().push(device.shown_name().to_string());
            self.in_use.clone()
        }
        async fn installed(
            &self,
            device: &Device,
            _: &FollowedApp,
        ) -> Result<Option<AppVersion>, String> {
            self.seen.borrow_mut().push(device.shown_name().to_string());
            self.installed.clone()
        }
        async fn system(&self, _: &Device) -> Option<String> {
            self.system.clone()
        }
        fn now(&self, _: &FollowedApp, device: &Device) -> Now {
            self.seen.borrow_mut().push(device.shown_name().to_string());
            self.now.clone()
        }
        async fn put_on(
            &self,
            _: &FollowedApp,
            device: &Device,
            _: Option<bool>,
        ) -> Result<Put, Stopped> {
            self.seen.borrow_mut().push(device.shown_name().to_string());
            self.puts.set(self.puts.get() + 1);
            self.put.clone()
        }
        fn notice(&self, text: &str) {
            self.notices.borrow_mut().push(text.into());
        }
        fn once(&self, key: String) -> bool {
            self.told.borrow_mut().insert(key)
        }
    }

    /// A followed app on "U1" with 1.1 waiting in a file of its own; the list and the file in a scratch folder.
    fn waiting(name: &str) -> (FollowedApp, PathBuf, PathBuf) {
        let dir = scratch(name);
        let file = dir.join("bb.ipa");
        std::fs::write(&file, b"app").unwrap();
        // A device of its own: tests run side by side, and the guard is shared.
        let mut app = followed("a", &format!("t43-{name}"));
        (app.installed_id, app.team) = ("com.example.tiny.T1".into(), "T1".into());
        app.signer = Signer::AppleId("someone".into());
        app.waiting = Some(Waiting {
            file: file.clone(),
            sha256: "bb".repeat(32),
            tag: "1.1".into(),
            date: "2026-12-16".into(),
            version: AppVersion {
                short: "1.1".into(),
                build: "2".into(),
            },
            in_use_since: None,
            in_use_last: None,
            min_os: None,
        });
        let list = dir.join("app_updates.json");
        let saved = app.clone();
        AppUpdates::change(&list, |l| l.apps = vec![saved]).unwrap();
        (app, list, file)
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn go(fake: &Fake, app: &FollowedApp, now_marked: bool, list: &Path) -> Result<Done, String> {
        run(install_waiting_with(fake, app, now_marked, list))
    }

    #[test]
    fn the_device_is_made_ready_before_anything_is_asked() {
        let (app, list, _) = waiting("made-ready");
        let fake = Fake::default();
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::Updated));
        let seen = fake.seen.borrow();
        assert_eq!(seen.len(), 4, "still there, the team, in use, the install");
        assert!(seen.iter().all(|name| name == "ready"), "{seen:?}");
    }

    /// Each says what's in the way, in a notice once, rather than "next time it's in reach" for ever.
    #[test]
    fn what_is_in_the_way_is_said() {
        let away = |found: Result<Option<AppVersion>, String>| Fake {
            installed: found,
            ..Default::default()
        };
        let unpaired = Fake {
            ready: Err(Why::Pair),
            ..Default::default()
        };
        let old_system = Fake {
            system: Some("17.0".into()),
            ..Default::default()
        };
        let cases = [
            (unpaired, Why::Pair, 1),
            (away(Ok(None)), Why::Gone, 0),
            (away(Err("no answer".into())), Why::Reach, 0),
            (old_system, Why::System, 1),
        ];
        for (fake, why, notices) in cases {
            let (mut app, list, _) = waiting("in-the-way");
            app.waiting.as_mut().unwrap().min_os = Some("18.1".into());
            for _ in 0..2 {
                *fake.found.borrow_mut() = Some(Found::Near(device()));
                assert_eq!(go(&fake, &app, true, &list), Ok(Done::NotYet(why)));
            }
            assert_eq!(fake.notices.borrow().len(), notices, "{why:?}");
            assert_eq!(fake.puts.get(), 0);
        }
        // An Apple TV away that refused its pairing: coming back in reach won't help.
        let (app, list, _) = waiting("in-the-way");
        let fake = Fake::default();
        for _ in 0..2 {
            *fake.found.borrow_mut() = Some(Found::Unpaired);
            let done = go(&fake, &app, false, &list);
            assert_eq!(done, Ok(Done::NotYet(Why::Pair)));
        }
        assert_eq!(fake.notices.borrow().len(), 1);
    }

    /// The system isn't in the way when the device has it, or the install's choices lower what the app asks for.
    #[test]
    fn the_system_is_asked_only_when_it_matters() {
        let (mut app, ..) = waiting("system");
        assert_eq!(needs_newer(&app), None);
        app.waiting.as_mut().unwrap().min_os = Some("18.1".into());
        assert_eq!(needs_newer(&app), Some("18.1"));
        app.os_version = "26.2".into();
        assert_eq!(needs_newer(&app), None);
        app.os_version = "17.0".into();
        app.options = serde_json::to_value(SignerOptions {
            features: sidelight_utils::SignerFeatures {
                support_minimum_os_version: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(needs_newer(&app), None);
    }

    /// An install with no step for long enough is given up, so other apps' updates go on; a slow one isn't.
    #[test]
    fn a_stuck_install_is_given_up() {
        let look = Duration::from_millis(2);
        let (_steps, taken) = std::sync::mpsc::channel();
        let stuck = std::future::pending::<Result<(), String>>();
        assert!(run(unless_stuck(stuck, &taken, &mut Vec::new(), look)).is_err());
        let (steps, taken) = std::sync::mpsc::channel();
        let slow = async {
            for i in 0..(STILL_LOOKS as i32 * 2) {
                let _ = steps.send((String::new(), i));
                tokio::time::sleep(look).await;
            }
            Ok(())
        };
        let mut said = Vec::new();
        assert_eq!(run(unless_stuck(slow, &taken, &mut said, look)), Ok(()));
        assert_eq!(said.len(), STILL_LOOKS as usize * 2);
    }

    /// The first app's try (too big to send, or in use) is its own: the phone answered.
    #[test]
    fn every_app_has_its_own_try_at_a_device_away() {
        let devices = Devices::default();
        let [a, b, c] = ["a", "b", "c"].map(|id| followed(id, "away"));
        assert!(devices.may_try_far(&a));
        assert!(!devices.may_try_far(&a), "not at every look");
        assert!(devices.may_try_far(&b));
        devices.not_reached(&b);
        assert!(!devices.may_try_far(&c), "a phone that doesn't answer");
        assert!(devices.may_try_far(&followed("d", "another")));
    }

    /// Deleted by hand, or by the computer's own cleaning: had again, not tried for ever.
    #[test]
    fn a_waiting_file_that_is_gone_is_fetched_again() {
        let (app, list, file) = waiting("file-gone");
        std::fs::remove_file(&file).unwrap();
        let fake = Fake::default();
        let done = go(&fake, &app, false, &list);
        assert_eq!(done, Ok(Done::NotYet(Why::Download)));
        assert_eq!(fake.puts.get(), 0);
        let now = AppUpdates::load(&list).apps.remove(0);
        assert!(now.waiting.is_none() && now.last_sha256.is_empty());
        assert!(now.checked_at.is_none());
    }

    #[test]
    fn a_device_not_reached_waits() {
        let (app, list, _) = waiting("not-reached");
        let fake = Fake {
            ready: Err(Why::Reach),
            ..Fake::default()
        };
        assert_eq!(go(&fake, &app, true, &list), Ok(Done::NotYet(Why::Reach)));
        assert!(fake.seen.borrow().is_empty());
        assert_eq!(fake.puts.get(), 0);
    }

    #[test]
    fn out_of_reach_waits() {
        let (app, list, _) = waiting("reach");
        let fake = Fake {
            found: RefCell::new(Some(Found::Gone)),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Reach)));
        assert_eq!(fake.puts.get(), 0);
    }

    #[test]
    fn too_big_for_tailscale_waits_noticed_once() {
        let (app, list, _) = waiting("too-big");
        let fake = Fake::default();
        for _ in 0..2 {
            *fake.found.borrow_mut() = Some(Found::TooBig);
            assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Reach)));
        }
        assert_eq!(fake.notices.borrow().len(), 1);
        assert_eq!(fake.puts.get(), 0);
    }

    #[test]
    fn far_device_installs() {
        let (app, list, _) = waiting("far");
        let fake = Fake {
            found: RefCell::new(Some(Found::Far(device(), true, ()))),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::Updated));
    }

    fn in_use_since(list: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
        AppUpdates::load(list).apps[0]
            .waiting
            .as_ref()?
            .in_use_since
    }

    /// Never installed over an app in use (installing closes it), nor when the device doesn't say; an Apple TV or
    /// this Mac isn't asked.
    #[test]
    fn never_over_an_app_in_use() {
        for (in_use, why) in [
            (Ok(Some(true)), Why::InUse),
            (Err("os_trace_relay".to_string()), Why::InUseUnknown),
        ] {
            let (app, list, _) = waiting("open");
            let fake = Fake {
                in_use,
                ..Default::default()
            };
            assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(why)));
            assert_eq!(fake.puts.get(), 0);
            assert!(
                in_use_since(&list).is_some(),
                "the day starts when first found"
            );
        }
        let (app, list, _) = waiting("not-asked");
        let fake = Fake {
            in_use: Ok(None),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::Updated));
        assert_eq!(fake.puts.get(), 1);
    }

    /// The day counts from the saved time, so a restart doesn't start it again; once it has passed, it installs.
    #[test]
    fn a_day_in_use_installs_anyway() {
        let (mut app, list, _) = waiting("a-day");
        let fake = Fake {
            in_use: Ok(Some(true)),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::InUse)));
        let first = in_use_since(&list).unwrap();
        app = AppUpdates::load(&list).apps.remove(0);
        *fake.found.borrow_mut() = Some(Found::Near(device()));
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::InUse)));
        assert_eq!(in_use_since(&list), Some(first), "kept, not started again");
        let set_back = first - IN_USE_WAIT - chrono::TimeDelta::minutes(1);
        AppUpdates::change(&list, |l| {
            l.apps[0].waiting.as_mut().unwrap().in_use_since = Some(set_back)
        })
        .unwrap();
        app = AppUpdates::load(&list).apps.remove(0);
        *fake.found.borrow_mut() = Some(Found::Near(device()));
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::Updated));
        assert_eq!(fake.puts.get(), 1);
    }

    /// Found in use, then again two days later: the day starts again.
    #[test]
    fn a_gap_starts_the_day_again() {
        let (_, list, _) = waiting("a-gap");
        let now = chrono::Utc::now();
        AppUpdates::change(&list, |l| {
            let w = l.apps[0].waiting.as_mut().unwrap();
            (w.in_use_since, w.in_use_last) = (
                Some(now - chrono::TimeDelta::days(2)),
                Some(now - chrono::TimeDelta::hours(3)),
            );
        })
        .unwrap();
        let app = AppUpdates::load(&list).apps.remove(0);
        let fake = Fake {
            in_use: Ok(Some(true)),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::InUse)));
        assert!(in_use_since(&list).unwrap() >= now, "started again");
        assert_eq!(fake.puts.get(), 0);
    }

    #[test]
    fn check_now_installs_when_in_reach_in_use_or_not() {
        for in_use in [Ok(Some(true)), Err("os_trace_relay".to_string())] {
            let (app, list, _) = waiting("now");
            let fake = Fake {
                in_use,
                ..Default::default()
            };
            assert_eq!(go(&fake, &app, true, &list), Ok(Done::Updated));
        }
        let (app, list, _) = waiting("now-gone");
        let fake = Fake {
            found: RefCell::new(Some(Found::Gone)),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, true, &list), Ok(Done::NotYet(Why::Reach)));
    }

    /// Each try after the first is quiet: a failure that repeats is said once a day, so "Updating" isn't said alone.
    #[test]
    fn updating_is_said_once_for_each_version() {
        let (app, list, _) = waiting("said-once");
        let fake = Fake {
            put: Err(Stopped::Failed("the device said no".into())),
            ..Default::default()
        };
        for _ in 0..3 {
            *fake.found.borrow_mut() = Some(Found::Near(device()));
            assert!(go(&fake, &app, false, &list).is_err());
        }
        assert_eq!((fake.puts.get(), fake.notices.borrow().len()), (3, 1));
    }

    /// A version typed at the install isn't the app's own: its updates still come.
    #[test]
    fn a_typed_version_doesn_t_stop_updates() {
        let on = |typed: Option<&str>| {
            let (mut app, list, _) = waiting("typed");
            app.typed_version = typed.map(Into::into);
            AppUpdates::change(&list, |l| l.apps = vec![app.clone()]).unwrap();
            let fake = Fake {
                installed: Ok(Some(AppVersion {
                    short: "9.9".into(),
                    build: "1".into(),
                })),
                ..Default::default()
            };
            go(&fake, &app, false, &list)
        };
        assert_eq!(on(Some("9.9")), Ok(Done::Updated));
        assert_eq!(on(None), Ok(Done::AlreadyThere), "put on some other way");
    }

    #[test]
    fn removed_app_waits_quietly() {
        let (app, list, _) = waiting("removed");
        let fake = Fake {
            installed: Ok(None),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Gone)));
        assert!(fake.notices.borrow().is_empty());
        assert_eq!(fake.puts.get(), 0);
    }

    #[test]
    fn other_team_never_installed_noticed_once() {
        let (app, list, _) = waiting("other-team");
        let fake = Fake {
            now: Now::Certificate {
                team: Some("T2".into()),
            },
            ..Default::default()
        };
        assert_eq!(
            go(&fake, &app, false, &list),
            Ok(Done::NotYet(Why::OtherTeam))
        );
        let app = AppUpdates::load(&list).apps.remove(0);
        assert!(app.other_team);
        assert_eq!(
            go(&fake, &app, false, &list),
            Ok(Done::NotYet(Why::OtherTeam))
        );
        assert_eq!((fake.notices.borrow().len(), fake.puts.get()), (1, 0));
    }

    #[test]
    fn team_check_cases() {
        let mut app = followed("a", "U1");
        (app.team, app.signer) = ("T1".into(), Signer::AppleId("someone".into()));
        let id = |signed_in, blocked, team: &str| Now::AppleId {
            signed_in,
            blocked,
            team: team.into(),
        };
        let cert = |team: &str| Now::Certificate {
            team: Some(team.into()),
        };
        assert_eq!(team_check(&app, &id(true, false, "T1")), Check::Go);
        assert_eq!(
            team_check(&app, &id(true, false, "")),
            Check::Go,
            "Apple's first team, the same Apple ID"
        );
        assert_eq!(team_check(&app, &id(true, false, "T2")), Check::OtherTeam);
        assert_eq!(team_check(&app, &id(false, false, "")), Check::SignIn);
        assert_eq!(team_check(&app, &id(true, true, "T1")), Check::Blocked);
        assert_eq!(
            team_check(&app, &cert("T1")),
            Check::Go,
            "a certificate of the same team"
        );
        assert_eq!(team_check(&app, &cert("T2")), Check::OtherTeam);
        app.signer = Signer::Certificate("01".into());
        assert_eq!(
            team_check(&app, &cert("T1")),
            Check::Go,
            "a renewed certificate"
        );
        assert_eq!(
            team_check(&app, &id(true, false, "")),
            Check::OtherTeam,
            "moved to an Apple ID"
        );
        assert_eq!(
            team_check(&app, &Now::Certificate { team: None }),
            Check::OtherTeam
        );
    }

    #[test]
    fn signed_out_waits_for_sign_in() {
        let (app, list, _) = waiting("signed-out");
        let fake = Fake {
            in_use: Ok(Some(true)), // never asked: the log is read last
            now: Now::AppleId {
                signed_in: false,
                blocked: false,
                team: String::new(),
            },
            ..Default::default()
        };
        for _ in 0..2 {
            *fake.found.borrow_mut() = Some(Found::Near(device()));
            assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::SignIn)));
        }
        assert_eq!((fake.notices.borrow().len(), fake.puts.get()), (1, 0));
    }

    #[test]
    fn held_device_waits() {
        // Its update is refused by the refresh, not by another test's install.
        let _turn = crate::busy::installs_in_turn();
        let (app, list, _) = waiting("held");
        let fake = Fake {
            held: true,
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Turn)));
        assert_eq!(fake.puts.get(), 0);
        let _refresh = crate::busy::hold("t43-held", crate::busy::Holder::RefreshNow).unwrap();
        // The refresh itself refuses it: another test's install held here would be found first.
        assert_eq!(
            crate::busy::blocked("t43-held", crate::busy::Holder::AppUpdate),
            Some(crate::busy::Holder::RefreshNow)
        );
        assert!(
            Devices::default().hold("t43-held").is_none(),
            "a refresh has it"
        );
    }

    #[test]
    fn a_question_means_install_it_by_hand_noticed_once() {
        let (app, list, _) = waiting("question");
        let fake = Fake {
            put: Err(Stopped::Question),
            ..Default::default()
        };
        for _ in 0..2 {
            *fake.found.borrow_mut() = Some(Found::Near(device()));
            assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::ByHand)));
        }
        let by_hand = t!("notice_update_by_hand", app = "Tiny", device = "iPhone").to_string();
        assert_eq!(
            fake.notices
                .borrow()
                .iter()
                .filter(|n| **n == by_hand)
                .count(),
            1
        );
    }

    /// The copy on the device is already as new (put there by hand, or the app updated itself): the waiting
    /// update is dropped, never put over it.
    #[test]
    fn an_update_no_newer_than_the_device_s_copy_is_dropped() {
        let (app, list, file) = waiting("no-newer");
        let fake = Fake {
            installed: Ok(Some(AppVersion {
                short: "1.2".into(),
                build: "1".into(),
            })),
            ..Fake::default()
        };
        assert_eq!(go(&fake, &app, true, &list), Ok(Done::AlreadyThere));
        assert_eq!(fake.puts.get(), 0);
        let saved = AppUpdates::load(&list).apps.remove(0);
        assert!(saved.waiting.is_none());
        assert_eq!(saved.installed.short, "1.2");
        assert!(!file.exists());
    }

    /// Stop Updating pressed while another app's install ran: this one isn't installed.
    #[test]
    fn stopped_while_waiting_its_turn_is_not_installed() {
        let (app, list, _) = waiting("stopped");
        AppUpdates::change(&list, |l| l.apps.clear()).unwrap();
        let fake = Fake::default();
        go(&fake, &app, true, &list).unwrap();
        assert_eq!(fake.puts.get(), 0);
    }

    /// An app first installed with a certificate, on a device now signing with an Apple ID of the same team, is
    /// signed with that Apple ID: the same one the team check looked at.
    #[test]
    fn a_certificate_s_app_signs_with_the_apple_id_in_use() {
        let mut store = AccountStore::default();
        let account = sidelight_store::GsaAccount::new(
            "someone@example.com".into(),
            "Someone".into(),
            "adsid".into(),
            "token".into(),
            String::new(),
        );
        store.accounts_add_sync(account).unwrap();
        let signer = Signer::Certificate("fingerprint".into());
        assert_eq!(
            signing_account(&store, &signer).map(|a| a.email().clone()),
            Some("someone@example.com".to_string())
        );
        let gone = Signer::AppleId("other@example.com".into());
        assert!(signing_account(&store, &gone).is_none());
    }

    #[test]
    fn updated_saves_tells_its_notes_and_lets_the_download_go() {
        let (app, list, file) = waiting("updated");
        let fake = Fake {
            put: Ok(Put {
                bundle_id: Some("com.example.tiny.T1".into()),
                team: Some("T1".into()),
                os_version: Some("26.2".into()),
                notes: vec!["Its pairing file didn't go in".into()],
            }),
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::Updated));
        let saved = AppUpdates::load(&list).apps.remove(0);
        assert_eq!(
            saved.os_version, "26.2",
            "the device's iOS as the update went on"
        );
        assert_eq!(
            (saved.installed.short.as_str(), saved.waiting),
            ("1.1", None)
        );
        assert!(!file.exists());
        let notices = fake.notices.borrow();
        assert_eq!(
            notices.len(),
            3,
            "updating, updated, then the install's note"
        );
        assert_eq!(notices[2], "Its pairing file didn't go in");
    }

    #[test]
    fn a_failure_is_an_error() {
        let (app, list, file) = waiting("failure");
        let fake = Fake {
            put: Err(Stopped::Failed("the device said no".into())),
            ..Default::default()
        };
        assert_eq!(
            go(&fake, &app, false, &list),
            Err("the device said no".into())
        );
        assert!(file.exists(), "kept for the next try");
        assert!(AppUpdates::load(&list).apps[0].waiting.is_some());
    }

    #[test]
    fn an_update_never_replaces_another_app_under_its_id() {
        let (mut app, _, file) = waiting("shared-id");
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
            <key>CFBundleExecutable</key><string>Runner</string>
            <key>CFBundleName</key><string>Tiny</string></dict></plist>"#;
        let zip = crate::phone_install::files::tests::zip_of(&[(
            "Payload/Tiny.app/Info.plist",
            plist.as_bytes(),
        )]);
        std::fs::write(&file, zip).unwrap();
        let there = |id: &str, program: &str, name: &str| InstalledCopy {
            id: id.into(),
            signed_as: "T1.com.seller.app".into(),
            executable: program.into(),
            name: name.into(),
            ..Default::default()
        };
        let seller = |name| there("com.seller.app", "Runner", name);
        app.name = "Before".into();
        app.installed_id = "com.seller.app".into();
        assert!(!replaced(&app, &seller("Tiny"), &[]));
        assert!(replaced(&app, &seller("Other"), &[]));
        assert!(replaced(&app, &seller("Mine"), &[]));
        // The update changes its program and its name: the copy still has those it was installed with.
        let renamed = there("com.seller.app", "Old", "Before");
        assert!(!replaced(&app, &renamed, &[]));
        app.options = serde_json::json!({ "custom_name": "Mine" });
        assert!(!replaced(&app, &seller("Mine"), &[]));

        // What was put there last says it best, under the app's own ID too, and whatever the names.
        let own = there(&app.original_id, "Runner", "Tiny");
        let kept = |original: &str| installs::Kept {
            original_id: original.into(),
            copy: own.clone(),
        };
        assert!(replaced(&app, &own, &[kept("com.example.other")]));
        assert!(!replaced(&app, &own, &[kept(&app.original_id)]));

        // An update whose file can't be read says why as it installs, rather than wait for ever.
        std::fs::write(&file, b"not a zip").unwrap();
        assert!(!replaced(&app, &seller("Other"), &[]));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn an_update_leaves_out_the_add_ons_last_chosen_not_those_saved_at_the_first_install() {
        let dir = scratch("update-options");
        let mut app = followed("f1", "U1");
        app.installed_id = "com.example.tiny.TEAM".into();
        app.options = serde_json::json!({ "removed_addons": ["Old.appex"], "custom_name": "Mine" });
        let present = [sidelight_utils::addons::Addon {
            folder: "New.appex".into(),
            name: "New".into(),
            point: String::new(),
        }];
        sidelight_utils::addons::remember(
            &dir,
            "com.example.tiny",
            None,
            &["New.appex".into()],
            &present,
        )
        .unwrap();
        let options = update_options(&app, &dir).unwrap();
        assert_eq!(options.removed_addons, ["New.appex"]);
        assert_eq!(options.custom_name.as_deref(), Some("Mine"));
        assert_eq!(
            options.custom_identifier.as_deref(),
            Some("com.example.tiny.TEAM")
        );
        // Ticking everything again brings them all back at the next update.
        sidelight_utils::addons::remember(&dir, "com.example.tiny", None, &[], &present).unwrap();
        assert!(
            update_options(&app, &dir)
                .unwrap()
                .removed_addons
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
