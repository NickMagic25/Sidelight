//! A waiting update put on its device: in reach, the app not in use (unless Check Now, or a day has passed), still
//! there, the same team, then installed with no one asked anything.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rust_i18n::t;
use sidelight_store::{AccountStore, AppUpdates, AppVersion, FollowedApp, Signer};
use sidelight_utils::github_releases::{Verdict, judge};
use sidelight_utils::{Device, Package, SignerOptions};

use super::Why;
use super::check::Done;
use crate::install::SignWith;

/// A far device is tried through Tailscale at most this often.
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
    async fn ready(&self, device: Device) -> Result<Device, String>;
    /// Whether the app is in use on the device; `None` where that isn't asked (an Apple TV, this Mac).
    async fn in_use(&self, device: &Device, id: &str) -> Result<Option<bool>, String>;
    async fn installed(&self, device: &Device, id: &str) -> Option<AppVersion>;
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
    let size = std::fs::metadata(&waiting.file).map_or(0, |m| m.len());
    let (device, far, _hold) = match reach.device(app, size).await {
        Found::Near(device) => (device, None, None),
        Found::Far(device, direct, hold) => (device, Some(direct), Some(hold)),
        Found::TooBig => {
            if reach.once(format!("{}:too-big:{version}", app.id)) {
                reach.notice(&crate::remote::reach::full_install_notice(
                    &app.name,
                    &app.device_name,
                    app.apple_tv,
                ));
            }
            return Ok(Done::NotYet(Why::Reach));
        }
        Found::Gone => return Ok(Done::NotYet(Why::Reach)),
    };
    let Ok(device) = reach.ready(device).await else {
        return Ok(Done::NotYet(Why::Reach));
    };
    let Some(on_device) = reach.installed(&device, &app.installed_id).await else {
        log::info!(
            "{} isn't on {} any more: its update waits",
            app.name,
            app.device_name
        );
        return Ok(Done::NotYet(Why::Reach));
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
        Verdict::Install => on_device,
        Verdict::Leave => fresh.installed,
    };
    if judge(&newest, &waiting.version, app.use_tests) == Verdict::Leave {
        log::info!(
            "{} {version} is no newer than the copy on {}: dropped",
            app.name,
            app.device_name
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
                device = app.device_name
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
                    device = app.device_name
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
    // Last: reading the log takes seconds.
    if !now_marked && let Some(why) = still_in_use(reach, app, &device, list).await {
        return Ok(Done::NotYet(why));
    }
    let Some(_held) = reach.hold(&app.udid) else {
        return Ok(Done::NotYet(Why::Reach));
    };
    reach.notice(&t!(
        "notice_update_updating",
        app = app.name,
        device = app.device_name,
        version = version
    ));
    let put = match reach.put_on(app, &device, far).await {
        Ok(put) => put,
        Err(Stopped::Question) => {
            if reach.once(format!("{}:by-hand:{version}", app.id)) {
                reach.notice(&t!(
                    "notice_update_by_hand",
                    app = app.name,
                    device = app.device_name
                ));
            }
            return Ok(Done::NotYet(Why::ByHand));
        }
        Err(Stopped::Failed(e)) => return Err(e),
    };
    reach.notice(&t!(
        "notice_update_done",
        app = app.name,
        device = app.device_name,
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
                app.device_name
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
        app.device_name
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
    far_tried: Mutex<HashMap<String, Instant>>,
    told: Mutex<HashSet<String>>,
}

fn saved_store() -> AccountStore {
    AccountStore::load_sync(&Some(crate::remote::store_path())).unwrap_or_default()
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
        let store = saved_store();
        let Some(phone) = crate::phone_install::phones::away(&store)
            .into_iter()
            .find(|p| p.udid == app.udid)
        else {
            return Found::Gone;
        };
        {
            let mut tried = self.far_tried.lock().unwrap();
            if tried
                .get(&app.udid)
                .is_some_and(|at| at.elapsed() < FAR_GAP)
            {
                return Found::Gone;
            }
            tried.insert(app.udid.clone(), Instant::now());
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
                log::info!(
                    "{} not reached for {}'s update: {e}",
                    app.device_name,
                    app.name
                );
                Found::Gone
            }
        }
    }

    async fn in_use(&self, device: &Device, id: &str) -> Result<Option<bool>, String> {
        device.app_in_use(id).await.map_err(|e| e.to_string())
    }

    async fn ready(&self, device: Device) -> Result<Device, String> {
        crate::install::reach_apple_tv(&device).await
    }

    async fn installed(&self, device: &Device, id: &str) -> Option<AppVersion> {
        let (short, build) = device.installed_short_and_build(id).await.ok()??;
        Some(AppVersion { short, build })
    }

    fn now(&self, app: &FollowedApp, device: &Device) -> Now {
        let store = saved_store();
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
        let package = Package::new(waiting.file.clone()).map_err(|e| failed(e.to_string()))?;
        let mut store = saved_store();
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
        let (steps, said) = std::sync::mpsc::channel();
        let install = crate::install::run_installation(
            &package,
            Some(device),
            &options,
            Some(&sign_with),
            Some(&mut store),
            &steps,
        );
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
                    .try_iter()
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
        installed: Option<AppVersion>,
        now: Now,
        put: Result<Put, Stopped>,
        puts: Cell<u32>,
        ready: Result<(), String>,
        /// The names of the devices each step was given.
        seen: RefCell<Vec<String>>,
        notices: RefCell<Vec<String>>,
        told: RefCell<HashSet<String>>,
        held: bool,
    }

    fn device() -> Device {
        Device {
            name: "iPhone".into(),
            udid: "U1".into(),
            device_id: 1,
            usbmuxd_device: None,
            tunnel: None,
            is_mac: false,
            tablet: false,
            apple_tv: false,
            wifi_pairing: None,
        }
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                found: RefCell::new(Some(Found::Near(device()))),
                in_use: Ok(Some(false)),
                installed: Some(AppVersion {
                    short: "1.0".into(),
                    build: "1".into(),
                }),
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
        async fn ready(&self, mut device: Device) -> Result<Device, String> {
            self.ready.clone()?;
            device.name = "ready".into();
            Ok(device)
        }
        async fn in_use(&self, device: &Device, _: &str) -> Result<Option<bool>, String> {
            self.seen.borrow_mut().push(device.name.clone());
            self.in_use.clone()
        }
        async fn installed(&self, device: &Device, _: &str) -> Option<AppVersion> {
            self.seen.borrow_mut().push(device.name.clone());
            self.installed.clone()
        }
        fn now(&self, _: &FollowedApp, device: &Device) -> Now {
            self.seen.borrow_mut().push(device.name.clone());
            self.now.clone()
        }
        async fn put_on(
            &self,
            _: &FollowedApp,
            device: &Device,
            _: Option<bool>,
        ) -> Result<Put, Stopped> {
            self.seen.borrow_mut().push(device.name.clone());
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

    #[test]
    fn a_device_not_reached_waits() {
        let (app, list, _) = waiting("not-reached");
        let fake = Fake {
            ready: Err("Living Room isn't answering".into()),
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

    #[test]
    fn removed_app_waits_quietly() {
        let (app, list, _) = waiting("removed");
        let fake = Fake {
            installed: None,
            ..Default::default()
        };
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Reach)));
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
        assert_eq!(go(&fake, &app, false, &list), Ok(Done::NotYet(Why::Reach)));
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
            installed: Some(AppVersion {
                short: "1.2".into(),
                build: "1".into(),
            }),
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
