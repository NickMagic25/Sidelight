//! Auto Refresh. Every three minutes a pass looks at each app kept for refreshing; one that's due is renewed on its
//! device, found on the cable or the same Wi-Fi, or through Tailscale with refresh from anywhere on. Renewing fetches
//! new profiles when the copy on the device can keep its signature, else signs the kept copy and installs it again.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use rust_i18n::t;
use sidelight_core::developer::DeveloperSession;
use sidelight_core::developer::qh::teams::Team;
use sidelight_core::{CertificateIdentity, MobileProvision};
use sidelight_store::{AccountStore, GsaAccount, RefreshApp, RefreshDevice};
use sidelight_utils::{Bundle, Device, Signer, SignerMode, SignerOptions};

use crate::background::passed;
use crate::busy::Holder;
use crate::defaults::get_data_path;
use crate::remote::notice;
use crate::screen::plain_error;

/// The devices on the cable or the same Wi-Fi now, by UDID (kept up to date by the window's device listener).
pub type ConnectedDevices = Arc<Mutex<HashMap<String, Device>>>;

/// The time between two passes.
const PASS_GAP: Duration = Duration::from_secs(3 * 60);
/// After a failed refresh, how long before trying that app again; the wait doubles with each
/// failure in a row, up to `RETRY_MAX`.
const RETRY_AFTER: Duration = Duration::from_secs(30 * 60);
const RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);
/// The least time between two notices about the same app.
const NOTICE_GAP: Duration = Duration::from_secs(12 * 60 * 60);
/// Through Tailscale: the longest a renewal may take (new profiles only), and with a re-sign.
const REMOTE_PROFILE_LIMIT: Duration = Duration::from_secs(5 * 60);
pub(crate) const REMOTE_RESIGN_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The error a refresh through Tailscale gives when the whole app would have to be sent and is
/// too big for the connection: not a failure, it waits for the cable or the same Wi-Fi.
const FULL_INSTALL: &str = "needs a full install";
/// The longest the reminder on the phone may take to move.
#[cfg(target_os = "macos")]
const REMINDER_LIMIT: Duration = Duration::from_secs(30);
/// How long before its profile ends an app is refreshed.
const DAYS_EARLY: i64 = 3;

pub struct Refresher {
    store_path: PathBuf,
    devices: ConnectedDevices,
    /// Who holds a device for this refresher's renewals (busy.rs): a pass, or Refresh Now, which waits its turn.
    who: Holder,
    /// Apps whose last refresh failed: when, and the wait before the next try.
    retry_at: Mutex<HashMap<PathBuf, (SystemTime, Duration)>>,
    /// When each app's last notice (failed, or about to run out) was shown.
    noticed_at: Mutex<HashMap<PathBuf, SystemTime>>,
    /// Held while an app is due and not renewed, with refresh from anywhere on (awake.rs).
    awake: Mutex<Option<crate::awake::KeepAwake>>,
    /// When each app that owes a new signature was first seen to.
    owed_since: Mutex<HashMap<PathBuf, DateTime<Utc>>>,
    /// Apps too big to send through Tailscale: tried again only on the cable or the same Wi-Fi.
    local_only: Mutex<HashSet<PathBuf>>,
    /// Apple IDs whose question about revoking a certificate got a no, and when: not asked again for `RETRY_MAX`.
    declined: Mutex<HashMap<String, SystemTime>>,
}

/// Starts the passes on a thread of their own; the window keeps the connected devices up to date.
///
/// `said`: why the settings couldn't be read, if a notice has said so.
pub fn start(said: Option<String>) -> (thread::JoinHandle<()>, ConnectedDevices) {
    let refresher = Refresher::new();
    let devices = refresher.devices.clone();
    (refresher.run(said), devices)
}

impl Refresher {
    pub fn new() -> Self {
        Self {
            store_path: get_data_path().join("accounts.json"),
            devices: ConnectedDevices::default(),
            who: Holder::Pass,
            retry_at: Mutex::new(HashMap::new()),
            noticed_at: Mutex::new(HashMap::new()),
            awake: Mutex::new(None),
            owed_since: Mutex::new(HashMap::new()),
            local_only: Mutex::new(HashSet::new()),
            declined: Mutex::new(HashMap::new()),
        }
    }

    /// A refresher for Refresh Now: it waits while anything else holds the device.
    pub fn for_refresh_now() -> Self {
        Self {
            who: Holder::RefreshNow,
            ..Self::new()
        }
    }

    fn declined(&self, account: &str) -> bool {
        let said = self.declined.lock().unwrap().get(account).copied();
        said.is_some_and(|at| !passed(at, RETRY_MAX))
    }

    /// The wait before an app's next try: twice the last, up to the longest; the longest straight after a no.
    fn next_wait(&self, account: &str, app: &std::path::Path) -> Duration {
        let last = self.retry_at.lock().unwrap().get(app).map(|r| r.1);
        match self.declined(account) {
            true => RETRY_MAX,
            false => last.map_or(RETRY_AFTER, |last| (last * 2).min(RETRY_MAX)),
        }
    }

    fn saved(&self) -> Result<AccountStore, String> {
        AccountStore::load_sync(&Some(self.store_path.clone())).map_err(|e| e.to_string())
    }

    /// Whether `account`'s sign-in is marked as ended: an unmarked one is retried as any failure.
    fn marked(&self, account: &str) -> bool {
        self.saved().is_ok_and(|s| s.sign_in_ended(account))
    }

    fn run(self, mut said: Option<String>) -> thread::JoinHandle<()> {
        crate::background::thread(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Auto Refresh needs a Tokio runtime");
            loop {
                let pass = runtime.block_on(self.pass());
                self.hold_awake_if_due();
                if let Ok(store) = self.saved() {
                    runtime.block_on(crate::remote::notice_keys(&store));
                }
                if let Some(e) = news(&mut said, pass) {
                    log::error!("Auto Refresh pass stopped: {e}");
                    notice(&t!("notice_refresh_error", error = e));
                }
                thread::sleep(PASS_GAP);
            }
        })
    }

    /// One look at every app kept for refreshing.
    async fn pass(&self) -> Result<(), String> {
        let store = AccountStore::load(&Some(self.store_path.clone()))
            .await
            .map_err(|e| crate::screen::settings_trouble(&e))?;
        let now = Utc::now();
        let remote_on = store.remote_refresh();
        // Phones reached through Tailscale in this pass (None: tried, not reached), each held as
        // being reached until the pass ends, so "Check now" leaves it alone.
        let mut reached: HashMap<String, Option<(Device, bool)>> = HashMap::new();
        let mut holding = Vec::new();

        // Apple IDs Apple stopped signing apps in this pass, so their other apps aren't tried.
        let mut stopped = HashSet::new();

        for (udid, phone) in store.refreshes() {
            for app in &phone.apps {
                let signer = store.signer_of(phone, app);
                if store.signing_blocked(signer) || stopped.contains(signer) {
                    log::debug!(
                        "Auto Refresh is stopped for {:?}: Apple blocks its Apple ID's signing",
                        app.path
                    );
                    continue;
                }
                if store.sign_in_ended(signer) {
                    log::debug!("{:?} waits for its Apple ID to sign in again", app.path);
                    self.remind_sign_in(signer, app, now);
                    continue;
                }
                if self.declined(signer) {
                    continue;
                }
                if !due(app, now) {
                    // Refreshed, here or from the menu: a later failure starts the retry count again.
                    self.retry_at.lock().unwrap().remove(&app.path);
                    self.noticed_at.lock().unwrap().remove(&app.path);
                    continue;
                }
                let retry = self.retry_at.lock().unwrap().get(&app.path).copied();
                if retry.is_some_and(|(failed, wait)| !passed(failed, wait)) {
                    continue;
                }
                // A refresh from the menu has the device: this app waits for the next pass.
                if let Some(by) = crate::busy::holder(udid) {
                    log::info!(
                        "{udid} is held ({by:?}); {:?} waits for the next pass",
                        app.path
                    );
                    continue;
                }
                log::info!("{:?} is due on {udid}", app.path);

                let connected = self
                    .devices
                    .lock()
                    .ok()
                    .and_then(|devices| devices.get(udid).cloned());
                // A phone that can't be reached counts as not connected.
                let paired = crate::remote::setup::paired(udid);
                let waits = self.local_only.lock().unwrap().contains(&app.path);
                let way = route(connected.is_some(), remote_on, phone.is_mac, paired, waits);
                let found = match (way, connected) {
                    (Route::Local, Some(device)) => {
                        crate::remote::hub_lock().away.remove(udid);
                        self.local_only.lock().unwrap().remove(&app.path);
                        Some((device, None))
                    }
                    (Route::Remote, _) => {
                        if !reached.contains_key(udid) {
                            let answer = match crate::remote::begin_reach(udid) {
                                Some(held) => {
                                    holding.push(held);
                                    self.reach_remote(phone).await
                                }
                                None => None, // "Check now" has it; the next pass tries
                            };
                            reached.insert(udid.clone(), answer);
                        }
                        reached[udid]
                            .clone()
                            .map(|(device, direct)| (device, Some(direct)))
                    }
                    _ => None,
                };
                let Some((device, remote)) = found else {
                    log::debug!(
                        "{:?} is due, but {udid} isn't in reach; next look in {} s",
                        app.path,
                        PASS_GAP.as_secs()
                    );
                    self.warn_if_running_out(phone, app, now, remote_on);
                    continue;
                };

                let refreshed = self.refresh_app(&app.path, &device, remote);
                let result = match remote {
                    None => refreshed.await,
                    Some(_) => crate::certificate_reset::limited(REMOTE_RESIGN_LIMIT, refreshed)
                        .await
                        .unwrap_or_else(|| Err(t!("reason_resign_too_slow").into())),
                };
                match result {
                    Ok(()) => {
                        self.retry_at.lock().unwrap().remove(&app.path);
                    }
                    Err(e) if sidelight_utils::signing_blocked(&e) => {
                        stopped.insert(signer.to_string());
                        // Should the stop not have been saved, not asked again every pass
                        self.retry_at
                            .lock()
                            .unwrap()
                            .insert(app.path.clone(), (SystemTime::now(), RETRY_MAX));
                        self.notice(&app.path, &signing_blocked_notice(signer));
                    }
                    // Marked by `install::signed_in`: its other apps wait for the new sign-in too.
                    Err(e) if sidelight_core::sign_in_ended(&e) && self.marked(signer) => {
                        stopped.insert(signer.to_string());
                    }
                    Err(e) if e == FULL_INSTALL => {
                        self.local_only.lock().unwrap().insert(app.path.clone());
                        let text = crate::remote::reach::full_install_notice(
                            &app_name(app),
                            phone.shown_name(),
                            phone.apple_tv,
                        );
                        self.notice(&app.path, &text);
                    }
                    Err(e) => self.failed(signer, phone, app, &e),
                }
            }
        }
        Ok(())
    }

    /// A failed refresh: tried again after a wait twice the last one, and a notice saying when.
    fn failed(&self, signer: &str, phone: &RefreshDevice, app: &RefreshApp, error: &str) {
        log::error!("Error refreshing app: {error}");
        let wait = self.next_wait(signer, &app.path);
        self.retry_at
            .lock()
            .unwrap()
            .insert(app.path.clone(), (SystemTime::now(), wait));
        let minutes = wait.as_secs() / 60;
        let time = if minutes < 60 {
            t!("time_minutes", count = minutes).to_string()
        } else {
            time_left(chrono::Duration::minutes(minutes as i64))
        };
        let text = t!(
            "notice_refresh_failed_again",
            app = app_name(app),
            phone = phone.shown_name(),
            error = plain_error::notice_reason(error),
            time = time
        );
        self.notice(&app.path, &text);
    }

    /// Warns, now and then, when an app that's due has two days or less left and its device
    /// hasn't been in reach.
    fn warn_if_running_out(
        &self,
        phone: &RefreshDevice,
        app: &RefreshApp,
        now: DateTime<Utc>,
        remote_on: bool,
    ) {
        let left = runs_out(app) - now;
        if left > chrono::Duration::days(2) {
            return;
        }
        let (app_name, name) = (app_name(app), phone.shown_name());
        let state = if left <= chrono::Duration::zero() {
            t!("notice_run_out", app = app_name, phone = name)
        } else {
            let time = time_left(left);
            t!(
                "notice_running_out",
                app = app_name,
                phone = name,
                time = time
            )
        };
        let needs_code = crate::remote::setup::needs_code(phone);
        let reach = crate::remote::reach::reach_advice(phone, needs_code, remote_on);
        self.notice(&app.path, &format!("{state}{reach}"));
    }

    /// Asks again, now and then, for `account`'s ended sign-in while an app it renews has two days or less left.
    fn remind_sign_in(&self, account: &str, app: &RefreshApp, now: DateTime<Utc>) {
        if runs_out(app) - now <= chrono::Duration::days(2) {
            let key = PathBuf::from(format!("sign-in-ended {account}"));
            self.notice(&key, &t!("notice_sign_in_ended", account = account));
        }
    }

    /// Since when each app of `store` that owes a new signature has, as far as this run of Sidelight has seen.
    fn owed(&self, store: &AccountStore, now: DateTime<Utc>) -> HashMap<PathBuf, DateTime<Utc>> {
        let mut since = self.owed_since.lock().unwrap();
        let apps = store.refreshes().values().flat_map(|d| &d.apps);
        let owing = apps.filter(|a| a.resign_owed);
        let owed: HashMap<_, _> = owing
            .map(|a| (a.path.clone(), *since.get(&a.path).unwrap_or(&now)))
            .collect();
        *since = owed.clone();
        owed
    }

    /// Keeps the computer awake between passes while an app on a phone is due and not renewed,
    /// with refresh from anywhere on and the computer on mains power; lets it sleep otherwise.
    fn hold_awake_if_due(&self) {
        let store = self.saved().ok();
        let now = Utc::now();
        let remote_on = store.as_ref().is_some_and(|s| s.remote_refresh());
        let local_only = self.local_only.lock().unwrap().clone();
        let due = store.as_ref().is_some_and(|s| {
            let owed = self.owed(s, now);
            let renewable = |d, a| {
                let signer = s.signer_of(d, a);
                !s.signing_blocked(signer) && !s.sign_in_ended(signer)
            };
            s.refreshes().values().filter(|d| !d.is_mac).any(|d| {
                let paired = crate::remote::setup::paired(&d.udid);
                d.apps.iter().any(|a| {
                    let owed = owed.get(&a.path).copied();
                    let waits = local_only.contains(&a.path);
                    renewable(d, a) && keeps_awake(a, now, paired, waits, owed)
                })
            })
        });
        let hold =
            crate::awake::should_hold(remote_on, due, remote_on && due && crate::awake::on_mains());
        let mut awake = self.awake.lock().unwrap_or_else(|e| e.into_inner());
        if !hold {
            awake.take();
        } else if let Some(held) = awake.as_mut() {
            held.renew();
        } else {
            *awake = crate::awake::KeepAwake::hold("Sidelight is renewing apps");
        }
    }

    /// Tries to reach a phone through Tailscale; saves where it was found. One notice when it
    /// newly needs pairing again (its pairing was refused).
    async fn reach_remote(&self, phone: &RefreshDevice) -> Option<(Device, bool)> {
        use crate::remote::PhoneState;
        let udid = &phone.udid;
        let before = crate::remote::hub_lock().phones.get(udid).cloned();
        match crate::remote::reach::reach(phone).await {
            Ok((device, link, direct)) => {
                crate::remote::hub_lock().away.insert(udid.clone());
                let saved = crate::remote::reach::save_link(&self.store_path, udid, link);
                if let Err(e) = saved {
                    log::warn!(
                        "Couldn't save where {} was reached: {e}",
                        phone.shown_name()
                    );
                }
                Some((device, direct))
            }
            Err(state) => {
                log::info!(
                    "Refresh from anywhere: {} not reached ({state:?})",
                    phone.shown_name()
                );
                if state == PhoneState::NeedsCable && before != Some(PhoneState::NeedsCable) {
                    notice(&t!("remote_needs_cable_notice", phone = phone.shown_name()));
                }
                if state == PhoneState::NeedsCode && before != Some(PhoneState::NeedsCode) {
                    notice(&crate::remote::reach::needs_code_notice(phone));
                }
                None
            }
        }
    }

    /// Shows a notification about an app, unless one was shown for it in the last `NOTICE_GAP`.
    fn notice(&self, app_path: &Path, text: &str) {
        let mut noticed = self.noticed_at.lock().unwrap();
        if noticed
            .get(app_path)
            .is_some_and(|at| !passed(*at, NOTICE_GAP))
        {
            return;
        }
        noticed.insert(app_path.to_path_buf(), SystemTime::now());
        notice(text);
    }

    /// Renews the app kept at `app` on `device`, found already; `remote` is Some(direct) when it was reached through
    /// Tailscale. Apple's block on the Apple ID's signing stops Auto Refresh for all its apps.
    pub async fn refresh_app(
        &self,
        app: &Path,
        device: &Device,
        remote: Option<bool>,
    ) -> Result<(), String> {
        let _held = loop {
            match crate::busy::hold(&device.udid, self.who) {
                Ok(held) => break held,
                // Refresh Now waits its turn; a pass leaves it to the next pass.
                Err(by) if self.who == Holder::RefreshNow => {
                    log::info!("{} is held ({by:?}); Refresh Now waits", device.udid);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(by) => {
                    log::warn!("{} is held ({by:?}); left to the next pass", device.udid);
                    return Ok(());
                }
            }
        };
        // As the list is now: since it was looked at, the app may have been installed again, forgotten or renewed.
        let store = &self.saved()?;
        let phone = store.get_refresh_device(&device.udid);
        let listed = phone.and_then(|p| Some((p, p.apps.iter().find(|a| a.path == app)?)));
        let Some((phone, app)) = listed else {
            log::info!("{app:?} isn't on the list any more");
            return Ok(());
        };
        if self.who == Holder::Pass && !due(app, Utc::now()) {
            return Ok(());
        }
        let renewed = self.renew(store, phone, app, device, remote).await;
        if let Err(e) = &renewed {
            note_signing(&self.store_path, store.signer_of(phone, app), Err(e));
        }
        renewed
    }

    async fn renew(
        &self,
        store: &AccountStore,
        phone: &RefreshDevice,
        app: &RefreshApp,
        device: &Device,
        remote: Option<bool>,
    ) -> Result<(), String> {
        let device = &crate::install::reach_once_awake(device, || {
            // Someone is waiting for it, unlike Auto Refresh's own.
            if self.who == Holder::RefreshNow {
                notice(&t!("progress_waking", phone = phone.shown_name()));
            }
        })
        .await?;
        // Kept awake from here on: locked, a phone on Wi-Fi dozes within seconds, closing every connection.
        let mut waking = crate::install::Waking::start(Some(device));
        log::info!("Refreshing {:?}", app.path);
        // A retry after a failure starts quietly; its outcome still shows.
        if !self.retry_at.lock().unwrap().contains_key(&app.path) {
            let name = app_name(app);
            notice(&t!(
                "notice_refreshing",
                app = name,
                phone = phone.shown_name()
            ));
        }

        let signer = store.signer_of(phone, app);
        let account = store
            .get_account(signer)
            .ok_or_else(|| t!("error_account_gone", account = signer).to_string())?;
        let session = crate::install::signed_in(signer)
            .await
            .map_err(|e| format!("Failed to create session: {}", e))?;
        let teams = session
            .qh_list_teams()
            .await
            .map_err(|e| format!("Failed to list teams: {}", e))?
            .teams;
        let team = team_that_renews(&teams, app, account.team_id())?;
        let mut asked = crate::certificate_reset::Asked::new(&self.store_path, signer);
        let identity = CertificateIdentity::new_with_session(
            &session,
            get_data_path(),
            None,
            team,
            false,
            &mut asked,
        )
        .await;
        let identity = identity.map_err(|e| match asked.cancelled {
            true => {
                let now = SystemTime::now();
                self.declined.lock().unwrap().insert(signer.into(), now);
                t!("reason_cert_not_chosen").to_string()
            }
            false => format!("Failed to create identity: {}", e),
        })?;

        // Any copy signed with an old certificate must be signed again (`Asked::made_new`).
        let owed = identity.new || self.resign_owed(&phone.udid, &app.path).await;

        waking.ready().await?;
        // The version on the device, None if the app isn't there. A Mac always installs again.
        let installed = match app.bundle_id.as_deref() {
            Some(bundle_id) if !device.is_mac => device
                .installed_version(bundle_id)
                .await
                .map_err(|e| format!("Failed to check if app is installed: {}", e))?,
            _ => None,
        };
        let quick = renewal(device.is_mac, owed, installed.is_some()) == Renewal::Profiles;

        // Renewed already by another computer: only the schedule moves.
        if quick {
            let theirs = crate::remote::reach::profile_end_on_phone(device, &app.path).await;
            if crate::remote::reach::already_renewed(theirs, runs_out(app)) {
                let theirs = theirs.unwrap_or_else(Utc::now);
                log::info!(
                    "{:?} was renewed on the device already (to {theirs})",
                    app.path
                );
                let next = theirs - chrono::Duration::days(DAYS_EARLY);
                return self.set_schedule(&phone.udid, app, next, false).await;
            }
        }

        // Same certificate and the app still there: new profiles are enough, unless the device
        // refuses them. Otherwise the kept copy is signed and installed again.
        let refused = if quick {
            log::info!("Same certificate, app installed: new profiles only");
            let profiles = self.new_profiles(app, device, &session, team);
            match remote {
                None => profiles.await?,
                Some(_) => tokio::time::timeout(REMOTE_PROFILE_LIMIT, profiles)
                    .await
                    .map_err(|_| t!("reason_profiles_too_slow").to_string())??,
            }
        } else {
            None
        };
        let resign = !quick || refused.is_some();
        if resign {
            if let Some(reason) = &refused {
                log::warn!(
                    "New profile not taken ({reason}); signing {:?} again instead",
                    app.path
                );
            }
            // Never put the kept copy over a different version installed since.
            if let Some(on_device) = &installed {
                let kept = sidelight_utils::app_version(&app.path)
                    .map_err(|e| format!("Failed to read the kept copy: {}", e))?;
                if *on_device != kept {
                    let (installed, kept) = (shown_version(on_device), shown_version(&kept));
                    return Err(
                        t!("reason_versions_differ", installed = installed, kept = kept).into(),
                    );
                }
            }
            let max_send = remote.map(crate::remote::reach::send_limit);
            let signed_again = self.sign_again(app, device, &session, team, identity, max_send);
            signed_again.await.map_err(|e| match &refused {
                Some(reason) if e != FULL_INSTALL => {
                    // Each part in plain words before they're joined, so one lost connection can't hide the other.
                    let (reason, e) = (
                        plain_error::notice_error(reason),
                        plain_error::notice_error(&e),
                    );
                    t!("reason_signing_again_failed", reason = reason, error = e).to_string()
                }
                _ => e,
            })?;
        }

        let next = refresh_time(&app.path)?;
        self.set_schedule(&phone.udid, app, next, resign).await?;
        log::info!("Refreshed {:?}", app.path);
        notice(&t!(
            "notice_refreshed",
            app = app_name(app),
            phone = phone.shown_name()
        ));
        Ok(())
    }

    /// Signs the kept copy with `identity` and installs it again; a phone gets only what changed.
    async fn sign_again(
        &self,
        app: &RefreshApp,
        device: &Device,
        session: &DeveloperSession,
        team: &String,
        identity: CertificateIdentity,
        max_send: Option<u64>,
    ) -> Result<(), String> {
        let (mut signer, bundle) = on_team(app, device, session, team, Some(identity)).await?;
        let kept = signer.keep_installed_keychain(&bundle, device, team).await;
        if let Some(other) = kept.map_err(|e| e.to_string())? {
            log::warn!(
                "{:?} is on the device from another team ({other})",
                app.path
            );
        }
        register(&mut signer, &bundle, session, team).await?;
        signer
            .sign_bundle(&bundle)
            .await
            .map_err(|e| format!("Failed to sign bundle: {}", e))?;

        if device.is_mac {
            return sidelight_utils::install_app_mac(&app.path)
                .await
                .map_err(|e| format!("Failed to install app on Mac: {}", e));
        }
        // Sends only what the new signature changed, when this computer installed it last.
        let records = crate::defaults::get_update_records_path();
        device
            .install_app_update(&app.path, &records, true, max_send, |_| async {})
            .await
            .map_err(|e| match e {
                sidelight_utils::Error::NeedsFullInstall(_) => FULL_INSTALL.to_string(),
                e => format!("Failed to install app: {}", e),
            })
    }

    /// Fetches the app's new profiles and hands them to the device. `Ok(Some(reason))` when the
    /// device doesn't take one, so the app can be signed again instead.
    async fn new_profiles(
        &self,
        app: &RefreshApp,
        device: &Device,
        session: &DeveloperSession,
        team: &String,
    ) -> Result<Option<String>, String> {
        // Test switch, only in builds made with SIDELIGHT_TEST_SWITCHES set (docs/auto-refresh.md).
        if option_env!("SIDELIGHT_TEST_SWITCHES").is_some()
            && std::env::var_os("SIDELIGHT_TEST_REFUSE_PROFILE").is_some()
        {
            return Ok(Some("refused for a test".to_string()));
        }
        let (mut signer, bundle) = on_team(app, device, session, team, None).await?;
        register(&mut signer, &bundle, session, team).await?;
        for profile in &signer.provisioning_files {
            if let Err(e) = device.install_profile(profile).await {
                let reason = format!("Failed to install profile: {}", e);
                // Signing again can't help: the device refuses all the Apple ID signs.
                if sidelight_utils::signing_blocked(&reason) {
                    return Err(reason);
                }
                return Ok(Some(reason));
            }
        }
        Ok(None)
    }

    /// True when the app's copy on the device still has to be signed again (`mark_resign_owed_sync`).
    async fn resign_owed(&self, udid: &str, app_path: &Path) -> bool {
        AccountStore::load(&Some(self.store_path.clone()))
            .await
            .is_ok_and(|s| {
                s.get_refresh_device(udid)
                    .and_then(|d| d.apps.iter().find(|a| a.path == app_path))
                    .is_some_and(|a| a.resign_owed)
            })
    }

    /// Saves the app's next renewal; `resigned` when it was signed and installed again, which
    /// settles a re-sign owed.
    async fn set_schedule(
        &self,
        udid: &str,
        app: &RefreshApp,
        next: DateTime<Utc>,
        resigned: bool,
    ) -> Result<(), String> {
        // Read again: an install or Forget may have changed the list while this refresh ran.
        let saved = AccountStore::change(&self.store_path, |store| {
            let Some(mut phone) = store.get_refresh_device(udid).cloned() else {
                return Ok(Ok(None));
            };
            #[cfg(target_os = "macos")]
            let reminded = phone.clone();
            let Some(kept) = phone.apps.iter_mut().find(|a| a.path == app.path) else {
                return Ok(Ok(None));
            };
            kept.scheduled_refresh = next;
            if resigned {
                kept.resign_owed = false;
            }
            #[cfg(target_os = "macos")]
            let step = reminder_step(
                store.remote_refresh(),
                store.remind_on_phone(),
                phone.is_mac,
            );
            #[cfg(target_os = "macos")]
            let moved = (step != ReminderStep::Nothing).then(|| {
                let set = step == ReminderStep::Set;
                (kept.clone(), reminded, set)
            });
            #[cfg(not(target_os = "macos"))]
            let moved = None::<()>;
            let saved = store.add_or_update_refresh_device_sync(phone);
            let saved = saved.map_err(|e| format!("Failed to update refresh schedule: {}", e));
            Ok(saved.map(|()| moved))
        });
        let moved = saved.map_err(|e| crate::screen::settings_trouble(&e))??;
        // The reminder on the phone moves with the schedule (reminders.rs); never asks for
        // access here, where nobody may be at the computer.
        #[cfg(target_os = "macos")]
        if let Some((moved, phone, create)) = moved {
            let set = crate::reminders::set_reminder(&moved, &phone, create, false);
            match tokio::time::timeout(REMINDER_LIMIT, set).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log::warn!("Reminder not moved: {e}"),
                Err(_) => log::warn!("Reminder not moved: Reminders didn't answer within 30 s"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = moved;
        log::info!("Next refresh: {next}");
        Ok(())
    }
}

/// The team that signed `app`: its App ID is that team's, so no other can renew it. An older entry that doesn't say goes
/// by the team chosen in Settings.
fn team_that_renews<'a>(
    teams: &'a [Team],
    app: &'a RefreshApp,
    chosen: &'a String,
) -> Result<&'a String, String> {
    match &app.team {
        Some(team) if !teams.is_empty() && !teams.iter().any(|t| t.team_id == *team) => {
            Err(t!("error_app_team_gone").to_string())
        }
        team => crate::install::team_to_use(teams, team.as_ref().unwrap_or(chosen)),
    }
}

/// The device on the team and the kept copy opened: where both ways of renewing start.
async fn on_team(
    app: &RefreshApp,
    device: &Device,
    session: &DeveloperSession,
    team: &String,
    identity: Option<CertificateIdentity>,
) -> Result<(Signer, Bundle), String> {
    // A new profile only lists the devices on the team.
    session
        .qh_ensure_device(team, device.shown_name(), &device.udid, device.platform())
        .await
        .map_err(|e| format!("Failed to ensure device: {}", e))?;
    let bundle =
        Bundle::new(app.path.clone()).map_err(|e| format!("Failed to create bundle: {}", e))?;
    let options = SignerOptions {
        mode: SignerMode::Pem,
        ..Default::default()
    };
    Ok((Signer::new(identity, options), bundle))
}

/// The app's IDs and new profiles, made with Apple.
async fn register(
    signer: &mut Signer,
    bundle: &Bundle,
    session: &DeveloperSession,
    team: &String,
) -> Result<(), String> {
    signer
        .register_bundle(bundle, session, team, true)
        .await
        .map_err(|e| format!("Failed to register bundle: {}", e))
}

/// The apps `gone` picks taken off device `udid`'s Auto Refresh list (and the device with it when none are left),
/// saved; their kept copies and reminders are the caller's to remove (not when the list couldn't be saved: it still
/// has them).
pub(crate) fn take_off(
    store: &mut AccountStore,
    udid: &str,
    gone: impl Fn(&RefreshApp) -> bool,
) -> Result<Vec<RefreshApp>, sidelight_core::Error> {
    let Some(mut phone) = store.get_refresh_device(udid).cloned() else {
        return Ok(Vec::new());
    };
    let (gone, kept): (Vec<_>, Vec<_>) =
        std::mem::take(&mut phone.apps).into_iter().partition(gone);
    if gone.is_empty() {
        return Ok(gone);
    }
    phone.apps = kept;
    match phone.apps.is_empty() {
        true => store.remove_refresh_device_sync(udid),
        false => store.add_or_update_refresh_device_sync(phone),
    }?;
    Ok(gone)
}

pub(crate) fn app_name(app: &RefreshApp) -> &str {
    app.name.as_deref().unwrap_or("???")
}

/// When to refresh the app in folder `app`: `DAYS_EARLY` before its profile ends.
pub(crate) fn refresh_time(app: &Path) -> Result<DateTime<Utc>, String> {
    let provision = MobileProvision::load_with_path(&app.join("embedded.mobileprovision"))
        .map_err(|e| format!("Failed to load mobile provision: {}", e))?;
    let ends = provision
        .expiration_date()
        .to_xml_format()
        .parse::<DateTime<Utc>>()
        .unwrap_or_else(|_| Utc::now() + chrono::Duration::days(DAYS_EARLY + 1));
    Ok(ends - chrono::Duration::days(DAYS_EARLY))
}

/// "1.0 (build 7)" from `app_version`'s "7 1.0".
fn shown_version(version: &str) -> String {
    match version.split_once(' ') {
        Some((build, short)) => format!("{short} (build {build})"),
        None => format!("version {version}"),
    }
}

/// A replaced certificate may be a revoked one: its apps don't open until they're signed again.
fn due(app: &RefreshApp, now: DateTime<Utc>) -> bool {
    app.resign_owed || app.scheduled_refresh <= now
}

/// When an app stops opening.
pub(crate) fn runs_out(app: &RefreshApp) -> DateTime<Utc> {
    app.scheduled_refresh + chrono::Duration::days(DAYS_EARLY)
}

/// How an app that's due is renewed.
#[derive(Debug, PartialEq)]
pub(crate) enum Renewal {
    /// New profiles for the copy already on the device.
    Profiles,
    /// The kept copy signed and installed again.
    Resign,
}

/// New profiles are enough only when the copy on the device is there and was signed with this
/// computer's current certificate (nothing owed); a Mac always installs again.
pub(crate) fn renewal(is_mac: bool, resign_owed: bool, installed: bool) -> Renewal {
    if !is_mac && !resign_owed && installed {
        Renewal::Profiles
    } else {
        Renewal::Resign
    }
}

/// Which way a pass tries a device with an app that's due.
#[derive(Debug, PartialEq)]
pub(crate) enum Route {
    /// The cable or the same Wi-Fi.
    Local,
    /// Tailscale.
    Remote,
    /// Not this pass.
    Wait,
}

/// The cable and the same Wi-Fi first; Tailscale only with the switch on, for a paired phone, and
/// never for an app too big to send that way (it waits for the cable or the same Wi-Fi).
pub(crate) fn route(
    connected: bool,
    remote_on: bool,
    is_mac: bool,
    paired: bool,
    waits_for_local: bool,
) -> Route {
    if connected {
        Route::Local
    } else if remote_on && !is_mac && paired && !waits_for_local {
        Route::Remote
    } else {
        Route::Wait
    }
}

/// What a renewal does to the app's reminder on the phone (Mac only).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub(crate) enum ReminderStep {
    Nothing,
    /// Moved if there is one; none made.
    MoveOnly,
    /// Moved, or made if missing.
    Set,
}

/// Reminders are made only with refresh from anywhere on; with it off, ones made earlier are still
/// moved, so none goes off for an app that was renewed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn reminder_step(remote_on: bool, remind_on: bool, is_mac: bool) -> ReminderStep {
    match (remind_on && !is_mac, remote_on) {
        (false, _) => ReminderStep::Nothing,
        (true, true) => ReminderStep::Set,
        (true, false) => ReminderStep::MoveOnly,
    }
}

/// Notes how a sign-and-install with `account`'s Apple ID ended: Apple's block (`signing_blocked`) stops Auto Refresh
/// for its apps; an install from the window that went through (`Ok`) starts it again. Other errors change nothing.
/// `true` when this stopped it.
pub(crate) fn note_signing(store_path: &Path, account: &str, outcome: Result<(), &String>) -> bool {
    let blocked = match outcome {
        Ok(()) => false,
        Err(e) if sidelight_utils::signing_blocked(e) => true,
        Err(_) => return false,
    };
    let noted = AccountStore::change(store_path, |store| {
        store.set_signing_blocked_sync(account, blocked)
    });
    match noted {
        Ok(changed) => {
            if changed {
                log::warn!(
                    "Auto Refresh {} for an Apple ID",
                    if blocked { "stopped" } else { "started again" }
                );
            }
            changed && blocked
        }
        Err(e) => {
            log::error!("Couldn't note whether Apple blocks an Apple ID's signing: {e}");
            false
        }
    }
}

/// Apple has ended `account`'s saved sign-in: marked, so Settings, the tray and the window's box ask for a new sign-in
/// and Auto Refresh leaves its apps alone until then; a notification says so once, while the window is closed.
pub(crate) fn note_sign_in_ended(store_path: &Path, used: &GsaAccount, ended: bool) {
    let account = used.email();
    match AccountStore::note_sign_in(store_path, used, ended) {
        Ok(true) if !ended => {
            log::info!("The saved sign-in of {account} works again");
            crate::screen::marked();
        }
        Ok(true) => {
            log::warn!("Apple has ended the saved sign-in of {account}");
            crate::screen::marked();
            if !crate::screen::window_open() {
                notice(&t!("notice_sign_in_ended", account = account));
            }
        }
        Ok(false) => {}
        Err(e) => log::error!("Couldn't note an ended sign-in: {e}"),
    }
}

/// The notice when Apple's block stops Auto Refresh for an Apple ID.
pub(crate) fn signing_blocked_notice(account: &str) -> String {
    t!("notice_signing_blocked", account = account).to_string()
}

/// An app keeps the computer awake while it's due and hasn't run out, or for as long once it's seen to owe a new
/// signature (`owed`; its phone may be away for months), if its phone is paired and it isn't waiting for the cable or the
/// same Wi-Fi.
pub(crate) fn keeps_awake(
    app: &RefreshApp,
    now: DateTime<Utc>,
    paired: bool,
    waits_for_local: bool,
    owed: Option<DateTime<Utc>>,
) -> bool {
    let lately = |from| from <= now && now < from + chrono::Duration::days(DAYS_EARLY);
    let wanted = lately(app.scheduled_refresh) || owed.is_some_and(lately);
    paired && !waits_for_local && wanted && runs_out(app) > now
}

/// "3 days", "20 hours" or "less than an hour", in the app's language.
pub(crate) fn time_left(left: chrono::Duration) -> String {
    match left.num_hours() {
        h if h >= 48 => t!("time_days", count = (h + 12) / 24),
        h if h >= 2 => t!("time_hours", count = h),
        1 => t!("time_an_hour"),
        _ => t!("time_under_an_hour"),
    }
    .to_string()
}

/// What stopped a pass, unless the last pass (`said`) stopped for the same reason: one comes every three minutes.
fn news(said: &mut Option<String>, pass: Result<(), String>) -> Option<String> {
    let stopped = pass.err();
    let before = std::mem::replace(said, stopped.clone());
    stopped.filter(|_| before != *said)
}

#[cfg(test)]
mod tests {
    /// As `main` starts: the settings are read, then the first pass.
    #[test]
    fn settings_that_cant_be_read_at_the_start_are_said_once() {
        let dir = std::env::temp_dir().join(format!("start-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let start = || {
            let (_, mut said) = crate::screen::settings_at_start(&file);
            let refresher = super::Refresher {
                store_path: file.clone(),
                ..super::Refresher::new()
            };
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let again = news(&mut said, runtime.block_on(refresher.pass()));
            (crate::notices::shown().len(), again)
        };
        std::fs::write(&file, "torn").unwrap();
        assert_eq!(start(), (1, None), "damaged");
        assert_eq!(start(), (0, None), "missing");
        std::fs::create_dir(&file).unwrap(); // there, and not to be read
        assert_eq!(start(), (1, None), "unreadable");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Stopped or uninstalled while its refresh waited for the device: it mustn't be put back.
    #[test]
    fn an_app_taken_off_the_list_meanwhile_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("off-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let refresher = super::Refresher {
            store_path: dir.join("accounts.json"),
            ..super::Refresher::for_refresh_now()
        };
        let app = |name: &str| RefreshApp {
            path: dir.join(name),
            name: Some(name.into()),
            bundle_id: Some(name.into()),
            scheduled_refresh: Utc::now(),
            ..Default::default()
        };
        let mut phone = RefreshDevice {
            udid: "off-the-list".into(),
            name: "Test iPad".into(),
            account: "a@example.com".into(),
            apps: vec![app("still"), app("taken")],
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let apps = phone.apps.clone();
        phone.apps.pop();
        let mut store = AccountStore::empty_at(&refresher.store_path);
        store.add_or_update_refresh_device_sync(phone).unwrap();
        let device = Device::saved("Test iPad", "off-the-list", false, false);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let refresh =
            |app: &RefreshApp| runtime.block_on(refresher.refresh_app(&app.path, &device, None));
        assert!(refresh(&apps[0]).is_err(), "goes on, to no account");
        assert_eq!(refresh(&apps[1]), Ok(()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_stops_every_pass_is_said_once() {
        let mut said = None;
        let damaged = || Err("damaged".to_string());
        assert_eq!(news(&mut said, damaged()).as_deref(), Some("damaged"));
        assert_eq!(news(&mut said, damaged()), None);
        assert!(news(&mut said, Err("no permission".into())).is_some());
        assert_eq!(news(&mut said, Ok(())), None);
        assert!(news(&mut said, damaged()).is_some(), "it came back");
    }

    /// A no to revoking a certificate holds every app of that Apple ID back for the longest wait, and only that one.
    #[test]
    fn a_no_waits_the_longest_for_that_apple_id_only() {
        let refresher = super::Refresher::new();
        let app = std::path::Path::new("kept/App.ipa");
        assert_eq!(
            refresher.next_wait("a@example.com", app),
            super::RETRY_AFTER
        );
        let now = std::time::SystemTime::now();
        let retry = (now, super::RETRY_AFTER * 2);
        refresher.retry_at.lock().unwrap().insert(app.into(), retry);
        assert_eq!(
            refresher.next_wait("a@example.com", app),
            super::RETRY_AFTER * 4
        );
        let declined = [
            ("a@example.com".into(), now),
            ("b@example.com".into(), now - super::RETRY_MAX),
        ];
        *refresher.declined.lock().unwrap() = declined.into();
        assert!(refresher.declined("a@example.com") && !refresher.declined("b@example.com"));
        assert_eq!(refresher.next_wait("a@example.com", app), super::RETRY_MAX);
        assert_eq!(
            refresher.next_wait("b@example.com", app),
            super::RETRY_AFTER * 4
        );
    }

    use super::*;
    use chrono::TimeZone;

    fn entry(account: &str, apps: Vec<RefreshApp>) -> RefreshDevice {
        RefreshDevice {
            udid: "LIST-1".into(),
            name: "Test iPhone".into(),
            account: account.into(),
            apps,
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        }
    }

    /// An app forgotten, replaced or renewed while a pass went through the others was renewed again from the old list.
    #[test]
    fn an_app_is_renewed_by_the_list_as_it_is_now() {
        crate::background::wait(renewed_by_the_list_as_it_is_now);
    }

    async fn renewed_by_the_list_as_it_is_now() {
        let dir = std::env::temp_dir().join(format!("sidelight-list-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let device = Device::saved("Test iPhone", "LIST-1", false, false);
        let app = |path: &str, days: i64| RefreshApp {
            path: path.into(),
            name: Some("App".into()),
            scheduled_refresh: Utc::now() + chrono::Duration::days(days),
            ..Default::default()
        };
        let old = PathBuf::from("kept/Old.app"); // as the pass read it: due
        let renewed = async |who, now: RefreshDevice| {
            let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
            store.add_or_update_refresh_device_sync(now).unwrap();
            let refresher = Refresher {
                store_path: file.clone(),
                who,
                ..Refresher::new()
            };
            let done = refresher.refresh_app(&old, &device, None).await;
            (done, crate::notices::shown().len())
        };
        let replaced = || entry("new@example.com", vec![app("kept/New.app", 4)]);
        assert_eq!(renewed(Holder::Pass, replaced()).await, (Ok(()), 0));
        assert_eq!(renewed(Holder::RefreshNow, replaced()).await, (Ok(()), 0));
        let just_renewed = || entry("new@example.com", vec![app("kept/Old.app", 4)]);
        assert_eq!(renewed(Holder::Pass, just_renewed()).await, (Ok(()), 0));
        let mut owed = just_renewed();
        owed.apps[0].resign_owed = true;
        let (asked, _) = renewed(Holder::Pass, owed).await;
        assert!(asked.unwrap_err().contains("new@example.com"));
        // Refresh Now renews one that isn't due, with the Apple ID it has now
        let (asked, notices) = renewed(Holder::RefreshNow, just_renewed()).await;
        assert!(asked.unwrap_err().contains("new@example.com"));
        assert_eq!(notices, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every way of renewing an app saves its new end through `set_schedule`: the date shown moves for that app alone,
    /// for each app of a pass.
    #[tokio::test]
    async fn every_app_renewed_shows_its_new_end() {
        let dir = sidelight_utils::Stage::new("ends").unwrap();
        let store_path = dir.path().join("accounts.json");
        let old = Utc::now() - chrono::Duration::days(2);
        let app = |path: &str| RefreshApp {
            path: path.into(),
            scheduled_refresh: old,
            resign_owed: true,
            ..Default::default()
        };
        let apps = vec![app("One.app"), app("Two.app"), app("Left.app")];
        let mut store = AccountStore::load_sync(&Some(store_path.clone())).unwrap();
        store
            .add_or_update_refresh_device_sync(entry("name@example.com", apps.clone()))
            .unwrap();
        let refresher = Refresher {
            store_path,
            ..Refresher::new()
        };
        let next = Utc::now() + chrono::Duration::days(6);
        for (app, resigned) in [(&apps[0], false), (&apps[1], true)] {
            let saved = refresher.set_schedule("LIST-1", app, next, resigned).await;
            assert_eq!(saved, Ok(()));
        }
        let saved = refresher.saved().unwrap();
        let shown = &saved.get_refresh_device("LIST-1").unwrap().apps;
        let ends: Vec<_> = shown.iter().map(|a| (runs_out(a), a.resign_owed)).collect();
        let early = chrono::Duration::days(DAYS_EARLY);
        let expected = [(next, true), (next, false), (old, true)].map(|(d, o)| (d + early, o));
        assert_eq!(ends, expected);
    }

    /// A phone's apps may be from several Apple IDs: one that Apple blocks, or that must sign in again, mustn't stop
    /// the others' being renewed.
    #[test]
    fn one_apple_id_stopped_leaves_the_others_apps_alone() {
        rust_i18n::set_locale("en");
        let (mut store, dir) = crate::phone_install::phones::tests::store(
            &["blocked@x", "ended@x", "works@x"],
            None,
            &["blocked@x"],
        );
        store.set_sign_in_ended_sync("ended@x", true).unwrap();
        let app = |name: &str, account: &str| RefreshApp {
            path: dir.join(name),
            name: Some(name.into()),
            scheduled_refresh: Utc::now() - chrono::Duration::days(2),
            account: Some(account.into()),
            ..Default::default()
        };
        let mut phone = RefreshDevice {
            udid: "made-up".into(),
            name: "Test iPad".into(),
            account: "blocked@x".into(),
            apps: vec![
                app("One", "blocked@x"),
                app("Two", "ended@x"),
                app("Three", "works@x"),
            ],
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let mut said = |own: &str| {
            phone.account = own.into();
            store
                .add_or_update_refresh_device_sync(phone.clone())
                .unwrap();
            let refresher = Refresher {
                store_path: dir.join("accounts.json"),
                ..Refresher::new()
            };
            let _ = crate::notices::shown();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(refresher.pass()).unwrap();
            crate::notices::shown()
        };
        for own in ["blocked@x", "ended@x", "works@x"] {
            let said = said(own);
            assert_eq!(said.len(), 2, "{said:?}");
            assert!(said[0].contains("ended@x"), "{said:?}");
            assert!(said[1].starts_with("Three on Test iPad"), "{said:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_app_is_renewed_by_the_team_that_signed_it() {
        rust_i18n::set_locale("en");
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/sidelight_core/tests/fixtures/apple/qh-listTeams.plist"
        );
        let list: sidelight_core::developer::qh::teams::TeamsResponse =
            plist::from_file(file).unwrap();
        let teams = ["FIRST", "SECOND"].map(|id| Team {
            team_id: id.into(),
            ..list.teams[0].clone()
        });
        let team = |signed: Option<&str>, chosen: &str, teams: &[Team]| {
            let app = RefreshApp {
                team: signed.map(Into::into),
                ..Default::default()
            };
            team_that_renews(teams, &app, &chosen.to_string()).cloned()
        };
        assert_eq!(team(Some("SECOND"), "FIRST", &teams).unwrap(), "SECOND");
        assert_eq!(team(None, "SECOND", &teams).unwrap(), "SECOND");
        assert_eq!(team(None, "", &teams).unwrap(), "FIRST");
        let said = team(Some("GONE"), "FIRST", &teams).unwrap_err();
        assert_eq!(said, t!("error_app_team_gone"));
        let none = team(Some("GONE"), "", &[]).unwrap_err();
        assert_eq!(none, t!("error_no_teams"));
    }

    #[test]
    fn new_profiles_only_when_the_installed_copy_has_todays_certificate() {
        // (is_mac, re-sign owed, installed)
        assert_eq!(renewal(false, false, true), Renewal::Profiles);
        assert_eq!(renewal(false, true, true), Renewal::Resign);
        assert_eq!(renewal(false, false, false), Renewal::Resign);
        assert_eq!(renewal(true, false, true), Renewal::Resign);
    }

    #[test]
    fn an_app_waiting_for_home_is_not_tried_through_tailscale() {
        // (connected here, switch on, is_mac, paired, waiting for the cable or the same Wi-Fi)
        assert_eq!(route(true, true, false, true, true), Route::Local);
        assert_eq!(route(true, false, false, false, false), Route::Local);
        assert_eq!(route(false, true, false, true, true), Route::Wait);
        assert_eq!(route(false, true, false, true, false), Route::Remote);
        assert_eq!(route(false, false, false, true, false), Route::Wait);
        assert_eq!(route(false, true, false, false, false), Route::Wait);
        assert_eq!(route(false, true, true, true, false), Route::Wait);
    }

    #[test]
    fn reminders_are_made_only_with_the_switch_on() {
        // (switch on, tick-box on, is_mac)
        assert_eq!(reminder_step(true, true, false), ReminderStep::Set);
        assert_eq!(reminder_step(false, true, false), ReminderStep::MoveOnly);
        assert_eq!(reminder_step(true, false, false), ReminderStep::Nothing);
        assert_eq!(reminder_step(true, true, true), ReminderStep::Nothing);
    }

    #[test]
    fn apples_block_stops_auto_refresh_until_an_install_goes_through() {
        let path =
            std::env::temp_dir().join(format!("sidelight_blocked_{}.json", std::process::id()));
        let email = "name@example.com";
        let blocked = |path: &Path| {
            AccountStore::load_sync(&Some(path.into()))
                .unwrap()
                .signing_blocked(email)
        };
        let refused = "Failed to install app: Idevice error: 0xe8008024 (The provisioning profile is banned.)".to_string();
        let expired = "Failed to create session: Developer API error 1100".to_string();

        assert!(
            note_signing(&path, email, Err(&refused)),
            "a refresh meeting the block stops it"
        );
        assert!(blocked(&path));
        assert!(!note_signing(&path, email, Err(&refused)), "stopped once");
        assert!(!note_signing(&path, email, Err(&expired)));
        assert!(blocked(&path), "other failures change nothing");
        assert!(
            !note_signing(&path, email, Ok(())),
            "an install that goes through starts it again"
        );
        assert!(!blocked(&path));
        assert!(!note_signing(&path, email, Err(&expired)));
        assert!(!blocked(&path));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn kept_awake_only_for_an_app_that_can_still_be_renewed_from_here() {
        let now = Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let app = |due_days_ago: i64| RefreshApp {
            path: "/tmp/App.app".into(),
            name: None,
            bundle_id: None,
            scheduled_refresh: now - chrono::Duration::days(due_days_ago),
            resign_owed: false,
            ..Default::default()
        };
        let days_ago = |days: i64| now - chrono::Duration::days(days);
        // (app, now, paired, waiting for the cable or the same Wi-Fi, owing a new signature since)
        assert!(keeps_awake(&app(1), now, true, false, None));
        assert!(!keeps_awake(&app(-1), now, true, false, None)); // not due yet
        assert!(!keeps_awake(&app(4), now, true, false, None)); // ran out a day ago
        assert!(!keeps_awake(&app(1), now, false, false, None)); // no pairing for its phone
        assert!(!keeps_awake(&app(1), now, true, true, None)); // waits for home
        // Its certificate was replaced: 3 days, not the year it has left, then again when it's due.
        for (due_days_ago, owed_days_ago, holds) in
            [(-300, 2, true), (-300, 4, false), (1, 4, true)]
        {
            let owed = Some(days_ago(owed_days_ago));
            assert_eq!(
                keeps_awake(&app(due_days_ago), now, true, false, owed),
                holds
            );
        }

        let refresher = Refresher::new();
        let store = |resign_owed| {
            let mut store = AccountStore::default();
            let owing = RefreshApp {
                resign_owed,
                ..app(-300)
            };
            let phone = entry("a@example.com", vec![owing]);
            store.add_or_update_refresh_device_sync(phone).unwrap();
            store
        };
        let since = |store: &AccountStore, now| refresher.owed(store, now).into_values().next();
        assert_eq!(since(&store(true), days_ago(4)), Some(days_ago(4)));
        assert_eq!(
            since(&store(true), now),
            Some(days_ago(4)),
            "first seen then"
        );
        assert_eq!(since(&store(false), now), None);
        assert_eq!(since(&store(true), now), Some(now), "another certificate");
    }
}
