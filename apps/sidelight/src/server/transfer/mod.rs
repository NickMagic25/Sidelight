//! Handing an app this computer installed over to the linked server, which refreshes it from then on.
//!
//! `subject` says what the app is and how it was signed, `run` does the transfer, and this file keeps what must outlive
//! a quit: one record per transfer, saved before anything is asked of the server. While a record holds its app, Auto
//! Refresh and App Updates leave that app alone. Both let go of it only right after the server said that it has it and
//! refreshes it: what it said before a restart or a wait doesn't count.
//!
//! Once the order went out, a record goes away only when the outcome is known and saved here, or when the person has been
//! told that it isn't known (`told`).
pub mod run;
pub mod subject;

#[cfg(test)]
pub(crate) mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sidelight_core::replace_file;
use sidelight_store::{AccountStore, AppUpdates, FollowedApp, RefreshApp};

use crate::busy::{self, Held, Holder};
use run::End;
use subject::Subject;

/// In the data folder, beside the two lists it's about.
const FILE: &str = "server-transfers.json";
const DAMAGED: &str = "server-transfers-damaged.json";
/// How long an app is held after a transfer starts, after its order goes out, and after the server last said that it's
/// at work: it gives up on an install after 30 minutes, and on an upload after 15.
const HOLD: Duration = Duration::hours(2);
/// The hold is saved afresh once this much of it has gone.
const RENEW: Duration = Duration::minutes(10);
/// How long a server that can't be asked is still tried.
const KEEP: Duration = Duration::days(7);
/// An app with less time left than this is refreshed here all the same, once the server has had `CHANCE` from the order
/// on, can't be asked, and hasn't said for `QUIET` that it's at work: an install is over by then, one way or the other,
/// also with `RENEW` between what it says and what's saved.
const NEAR: Duration = Duration::hours(3);
const CHANCE: Duration = Duration::hours(1);
const QUIET: Duration = Duration::minutes(45);

/// How far a transfer got. Each is saved before the step after it is taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Nothing is asked of the device yet: after a quit, it's as if it had never started.
    Preparing,
    /// The order went out, or was about to.
    Sent,
    /// The server's operation for it.
    Working { job: String },
    /// The server had the app and was refreshing it when last asked. The lists here still have it: before it goes from
    /// them, the server is asked again, however soon that is.
    Done,
    /// It's off both lists here, and that's saved. The person has to be told, and a kept copy or a reminder has to go
    /// (`gone`). Nothing is asked of the server any more.
    Saved,
    /// It's off the lists, and the person knows. A kept copy or a reminder is still to go (`gone`).
    Tidying,
}

/// One transfer, with no secret in it. The device's UDID is here as it is in the two lists, and nowhere else.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// Also the server's name for this transfer.
    pub id: String,
    pub udid: String,
    pub installed_id: String,
    pub name: String,
    /// The device, as the server calls it.
    pub device: String,
    pub origin: String,
    pub device_id: String,
    /// When it started, or its order went out.
    since: DateTime<Utc>,
    held_until: DateTime<Utc>,
    /// When the copy on the device stops working, where that's known.
    expires: Option<DateTime<Utc>>,
    /// The kept copy the person confirmed. An install since then keeps another.
    kept: Option<PathBuf>,
    /// What App Updates had for it then (`mark`).
    followed: Option<String>,
    /// The person knows that there's no link to ask the server through.
    pub told: bool,
    /// The server couldn't be asked when last tried.
    #[serde(default)]
    silent: bool,
    /// Signing files went to the server, or were about to.
    #[serde(default)]
    files: bool,
    /// Those that arrived, by the server's IDs.
    #[serde(default)]
    assets: Vec<String>,
    /// This computer put a copy of its own on the device after the order went out.
    #[serde(default)]
    resigned: bool,
    /// Taken off the lists here, or about to be, with the files and reminders still to go.
    gone: Option<Settled>,
    /// What App Updates had, from just before it goes until both lists are saved: to put back if that stops half way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unfollowed: Option<FollowedApp>,
    pub stage: Stage,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Pending").field(&self.stage).finish()
    }
}

/// A new transfer's ID.
pub fn new_id() -> String {
    let half = || uuid::Uuid::new_v4().simple().to_string();
    half() + &half()
}

/// Tells an app App Updates follows from one installed or followed later in its place. What a look at its page notes
/// doesn't count. An entry of an older version has no generation yet, so there it's what an install would change.
fn mark(app: &FollowedApp) -> String {
    let known = app.generation.is_empty().then_some((
        &app.page,
        &app.source,
        &app.installed,
        &app.typed_version,
        &app.signer,
        &app.options,
    ));
    let same = (&app.id, &app.generation, known);
    // Plain values always make JSON.
    hex::encode(Sha256::digest(
        serde_json::to_vec(&same).unwrap_or_default(),
    ))
}

impl Pending {
    pub fn new(
        id: String,
        subject: &Subject,
        origin: String,
        (device_id, device): (String, String),
    ) -> Self {
        let now = Utc::now();
        Self {
            id,
            udid: subject.udid.clone(),
            installed_id: subject.installed_id.clone(),
            name: subject.name.clone(),
            device,
            origin,
            device_id,
            since: now,
            held_until: now + HOLD,
            expires: subject.expires,
            kept: subject.kept.clone(),
            followed: subject.followed.as_deref().map(mark),
            told: false,
            silent: false,
            files: false,
            assets: Vec::new(),
            resigned: false,
            gone: None,
            unfollowed: None,
            stage: Stage::Preparing,
        }
    }

    /// Whether the desktop leaves the app alone. It ends by the clock, and a clock set back can't stretch it (one
    /// corrected by a moment doesn't end it).
    pub fn holds(&self, now: DateTime<Utc>) -> bool {
        match self.stage {
            Stage::Saved | Stage::Tidying => false,
            _ => now < self.held_until && self.held_until - now <= HOLD + Duration::minutes(5),
        }
    }

    /// The app would stop working before long, and nobody can say what the server does, so Auto Refresh goes first. Both
    /// sign it the same way, so the server can still install over it. While the server says it's at work, it goes first.
    fn yields(&self, now: DateTime<Utc>) -> bool {
        self.unsettled()
            && self.silent
            && now - self.since > CHANCE
            && now - (self.held_until - HOLD) > QUIET
            && self.expires.is_some_and(|ends| ends - now < NEAR)
    }

    /// Old enough to give up on a server that can't be asked.
    pub fn over(&self, now: DateTime<Utc>) -> bool {
        (now - self.since).abs() > KEEP
    }

    /// The order went out, so the server may have the app.
    pub fn sent(&self) -> bool {
        self.stage != Stage::Preparing
    }

    /// The order went out, and the lists here still have the app.
    fn unsettled(&self) -> bool {
        matches!(
            self.stage,
            Stage::Sent | Stage::Working { .. } | Stage::Done
        )
    }

    fn is_app(&self, udid: &str, installed_id: &str) -> bool {
        self.udid == udid && self.installed_id == installed_id
    }
}

static CHANGING: Mutex<()> = Mutex::new(());

/// The transfers not settled yet. A damaged file counts as none: it can't say what to hold, and nothing may be held
/// for ever.
pub fn pending(data: &Path) -> Vec<Pending> {
    let Ok(text) = std::fs::read(data.join(FILE)) else {
        return Vec::new();
    };
    serde_json::from_slice(&text).unwrap_or_else(|error| {
        log::error!("The transfers under way couldn't be read: {error}");
        Vec::new()
    })
}

/// A file that can't be read is about to be written over: a copy of it stays, as it may be all that's known of a transfer.
fn keep_damaged(data: &Path) -> std::io::Result<()> {
    let file = data.join(FILE);
    match std::fs::read(&file) {
        Ok(text) if serde_json::from_slice::<Vec<Pending>>(&text).is_err() => {
            std::fs::copy(&file, data.join(DAMAGED)).map(|_| ())
        }
        _ => Ok(()),
    }
}

fn change<T>(data: &Path, edit: impl FnOnce(&mut Vec<Pending>) -> T) -> std::io::Result<T> {
    let _held = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    keep_damaged(data)?;
    let mut all = pending(data);
    let done = edit(&mut all);
    replace_file(&data.join(FILE), &serde_json::to_vec_pretty(&all)?)?;
    Ok(done)
}

/// Saves a new transfer. `false` if another one holds the app. One whose outcome isn't known yet stays beside it.
pub fn start(data: &Path, new: &Pending) -> std::io::Result<bool> {
    change(data, |all| {
        let now = Utc::now();
        let same = |p: &Pending| p.is_app(&new.udid, &new.installed_id);
        if all.iter().any(|p| same(p) && p.holds(now)) {
            return false;
        }
        all.retain(|p| !same(p) || p.sent());
        all.push(new.clone());
        true
    })
}

/// Saves how far a transfer got, `renew` with its time starting afresh for the order about to go out.
fn advance(data: &Path, to: &mut Pending, stage: Stage, renew: bool) -> std::io::Result<()> {
    let mut next = to.clone();
    next.stage = stage;
    if renew {
        next.since = Utc::now();
        next.held_until = next.since + HOLD;
    }
    save(data, &next)?;
    *to = next;
    Ok(())
}

fn save(data: &Path, transfer: &Pending) -> std::io::Result<()> {
    change(data, |all| {
        match all.iter_mut().find(|p| p.id == transfer.id) {
            Some(saved) => {
                // Noted by whoever installs, which the transfer itself doesn't hear of.
                let resigned = saved.resigned || transfer.resigned;
                saved.clone_from(transfer);
                saved.resigned = resigned;
            }
            None => all.push(transfer.clone()),
        }
    })
}

/// The server says it's at work on it, or has it, so the app stays held.
fn keep_holding(data: &Path, transfer: &mut Pending) {
    let until = Utc::now() + HOLD;
    if transfer.held_until + RENEW > until && transfer.holds(Utc::now()) {
        return;
    }
    // Held here even if it can't be saved: the next look tries again.
    let before = std::mem::replace(&mut transfer.held_until, until);
    if let Err(error) = save(data, transfer) {
        log::warn!("A transfer's hold couldn't be saved: {error}");
        transfer.held_until = before;
    }
}

/// Whether the server could be asked just now. Saved, as Auto Refresh goes by it.
fn heard(data: &Path, transfer: &mut Pending, silent: bool) {
    if transfer.silent == silent {
        return;
    }
    transfer.silent = silent;
    if let Err(error) = save(data, transfer) {
        log::warn!("Whether the server answers couldn't be noted: {error}");
        transfer.silent = !silent; // the next look tries again
    }
}

/// Ends a transfer: its app is the desktop's again, or gone from the lists.
pub fn end(data: &Path, id: &str) -> std::io::Result<()> {
    if !pending(data).iter().any(|p| p.id == id) {
        return Ok(());
    }
    change(data, |all| all.retain(|p| p.id != id))
}

/// The person has been told how a transfer ended, so its record goes. Without a link it stays, for a new link to the
/// same server. After `End::Done` it stays until the caller has removed the kept copy and the reminder (`tidied`).
pub fn told(data: &Path, id: &str, how: &End) {
    let ours = |edit: &dyn Fn(&mut Pending)| {
        change(data, |all| {
            all.iter_mut().filter(|p| p.id == id).for_each(edit)
        })
    };
    let saved = match how {
        End::Done(settled) => ours(&|p| {
            p.stage = Stage::Tidying;
            p.gone = Some(settled.clone());
        }),
        End::NoLink { .. } | End::LinkEnded { sent: true, .. } => ours(&|p| {
            (p.told, p.silent) = (true, true);
        }),
        _ => end(data, id),
    };
    if let Err(error) = saved {
        log::error!("A transfer's end couldn't be saved: {error}");
    }
}

/// The finished transfers whose kept copy or reminder is still here, by their IDs.
pub fn untidy(data: &Path) -> Vec<(String, Settled)> {
    let all = pending(data).into_iter();
    all.filter(|p| p.stage == Stage::Tidying)
        .map(|p| (p.id, p.gone.unwrap_or_default()))
        .collect()
}

/// The files and reminders of a finished transfer were removed, but for `left`: that's tried again at the next start, and
/// given up after a week.
pub fn tidied(data: &Path, id: &str, left: Vec<RefreshApp>) {
    let now = Utc::now();
    let saved = change(data, |all| {
        all.retain_mut(|p| {
            if p.id != id {
                return true;
            }
            if left.is_empty() || p.over(now) {
                return false;
            }
            if let Some(gone) = &mut p.gone {
                gone.kept = left.clone();
            }
            true
        });
    });
    if let Err(error) = saved {
        log::error!("A finished transfer couldn't be removed: {error}");
    }
}

fn held(data: &Path, ours: impl Fn(&Pending) -> bool) -> bool {
    let now = Utc::now();
    pending(data).iter().any(|p| ours(p) && p.holds(now))
}

/// Whether Auto Refresh leaves `app`, kept for the device `udid`, to a transfer under way.
pub fn holds_kept(data: &Path, udid: &str, app: &RefreshApp) -> bool {
    let now = Utc::now();
    held(data, |p| {
        p.udid == udid && is_kept(app, &p.installed_id) && !p.yields(now)
    })
}

/// Whether installing an app that will be `installed_id` on the device `udid` waits for a transfer under way: what it put
/// there would be the server's a moment later, or the other way round. Asked with the device held, as `its_turn` waits
/// for it.
pub fn holds_install(data: &Path, udid: &str, installed_id: &str) -> bool {
    held(data, |p| {
        p.udid == udid && p.installed_id.eq_ignore_ascii_case(installed_id)
    })
}

/// This computer is about to put a copy it signed on the device `udid` as `installed_id`, with the device held. If a
/// transfer of that app has gone out and isn't settled here, the server may already have installed its own, and refuses to refresh another. (New
/// profiles alone leave the copy as it is.) If this can't be saved, the copy mustn't go on.
pub fn installing(data: &Path, udid: &str, installed_id: &str) -> std::io::Result<()> {
    let ours = |p: &Pending| {
        p.unsettled() && p.udid == udid && p.installed_id.eq_ignore_ascii_case(installed_id)
    };
    if !pending(data).iter().any(ours) {
        return Ok(());
    }
    change(data, |all| {
        let ours = all.iter_mut().filter(|p| ours(p));
        ours.for_each(|p| p.resigned = true);
    })
}

/// Whether App Updates leaves `app` to a transfer under way.
pub fn holds_followed(data: &Path, app: &FollowedApp) -> bool {
    held(data, |p| p.is_app(&app.udid, &app.installed_id))
}

/// Whether the kept app is the one the device has under `installed_id`. Entries of old versions name no ID, so their
/// signed copy says it.
fn is_kept(app: &RefreshApp, installed_id: &str) -> bool {
    match &app.bundle_id {
        Some(id) => id == installed_id,
        None => subject::copy_id(&app.path).as_deref() == Some(installed_id),
    }
}

/// Waits until no refresh or update that began before the hold still has the device. Later ones see the hold.
async fn its_turn(udid: &str, limit: std::time::Duration) -> bool {
    let since = std::time::Instant::now();
    loop {
        // Let go of again at once: a held device keeps Sidelight from quitting.
        if busy::hold(udid, Holder::Transfer).is_ok() {
            return true;
        }
        if since.elapsed() >= limit {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// What was taken off the lists here, for its files and reminders to go too.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settled {
    /// The device as the lists here call it, for its reminders.
    pub phone: String,
    pub kept: Vec<RefreshApp>,
}

impl std::fmt::Debug for Settled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Settled({})", self.kept.len())
    }
}

/// The server has just been seen to have the app and to refresh it: Auto Refresh and App Updates are turned off for it, on
/// that device, and for nothing else. `None` if it was installed, signed again or followed anew here since the person
/// confirmed the transfer: then both stay as they are.
///
/// The device stays held meanwhile, so no copy signed here can come between. The record stays, now `Saved`, until the
/// caller has done the rest. What couldn't be saved leaves both lists as they were.
pub fn settle(
    data: &Path,
    transfer: &mut Pending,
    _device: &Held,
) -> Result<Option<Settled>, String> {
    let saved = pending(data).into_iter().find(|p| p.id == transfer.id);
    if saved.is_some_and(|p| p.resigned) {
        return Ok(None);
    }
    match take_both(data, transfer) {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(error) => {
            log::error!("A finished transfer couldn't be saved: {error}");
            if off_both(data, transfer).is_none() {
                put_back(data, transfer);
                return Err(error);
            }
        }
    }
    Ok(Some(finished(data, transfer)))
}

/// Takes the app off both lists, noting first what goes. `false` if they have another than the person confirmed.
fn take_both(data: &Path, transfer: &mut Pending) -> Result<bool, String> {
    let accounts = data.join("accounts.json");
    let list = data.join("app_updates.json");
    let mut followed = None;
    if list.exists() {
        // One that can't be read may still have the app.
        let known = AppUpdates::known(&list).ok_or("app_updates.json can't be read")?;
        let ours = |app: &FollowedApp| transfer.is_app(&app.udid, &app.installed_id);
        followed = known.apps.into_iter().find(ours);
    }
    let (udid, installed_id) = (transfer.udid.clone(), transfer.installed_id.clone());
    let confirmed = transfer.kept.clone();
    let mut note = |phone: String, kept: Vec<RefreshApp>| {
        let mut next = transfer.clone();
        next.gone = Some(Settled { phone, kept });
        // One an earlier try took off, and couldn't put back, stays noted.
        next.unfollowed = followed.take().or(next.unfollowed);
        save(data, &next)?;
        *transfer = next;
        unfollow(&list, transfer)
    };
    if !accounts.exists() {
        return note(String::new(), Vec::new()).map_err(|e| e.to_string());
    }
    AccountStore::change(&accounts, |store| {
        let ours = |app: &RefreshApp| is_kept(app, &installed_id);
        let phone = store.get_refresh_device(&udid);
        let kept: Vec<RefreshApp> = phone
            .iter()
            .flat_map(|phone| phone.apps.iter().filter(|app| ours(app)).cloned())
            .collect();
        if kept.iter().any(|app| Some(&app.path) != confirmed.as_ref()) {
            return Ok(false);
        }
        // Both lists are looked at before either is changed. Nothing here changes the accounts with this list held.
        let phone = phone.map(|p| p.shown_name().to_owned()).unwrap_or_default();
        if !note(phone, kept)? {
            return Ok(false);
        }
        crate::refresh::take_off(store, &udid, ours)?;
        Ok(true)
    })
    .map_err(|e| e.to_string())
}

/// What went, if an earlier try got as far as taking the app off both lists: the server had been asked then, and there's
/// nothing left here to let go of.
fn off_both(data: &Path, transfer: &Pending) -> Option<Settled> {
    let gone = transfer.gone.clone()?;
    let accounts = data.join("accounts.json");
    if accounts.exists() {
        let store = AccountStore::load_sync(&Some(accounts)).ok()?;
        let mut phone = store.get_refresh_device(&transfer.udid).into_iter();
        if phone.any(|p| p.apps.iter().any(|a| is_kept(a, &transfer.installed_id))) {
            return None;
        }
    }
    let list = data.join("app_updates.json");
    if list.exists() {
        let known = AppUpdates::known(&list)?;
        let ours = |app: &FollowedApp| transfer.is_app(&app.udid, &app.installed_id);
        if known.apps.iter().any(ours) {
            return None;
        }
    }
    Some(gone)
}

/// The app is off both lists: that's saved, so nothing about it depends on the server any more.
fn finished(data: &Path, transfer: &mut Pending) -> Settled {
    let unfollowed = transfer.unfollowed.take();
    if let Err(error) = advance(data, transfer, Stage::Saved, false) {
        // The next start sees it from the lists (`off_both`).
        log::error!("A finished transfer couldn't be noted: {error}");
    }
    clear_followed(data, unfollowed);
    transfer.gone.clone().unwrap_or_default()
}

/// A transfer taken up again: what went, if it had only that left to tell. Else both lists are whole again, for the
/// server to be asked.
pub fn settled_before(data: &Path, transfer: &mut Pending) -> Option<Settled> {
    match transfer.stage {
        Stage::Saved => Some(transfer.gone.clone().unwrap_or_default()),
        Stage::Done if off_both(data, transfer).is_some() => Some(finished(data, transfer)),
        Stage::Done => {
            put_back(data, transfer);
            None
        }
        _ => None,
    }
}

/// Undoes a settling that stopped half way: App Updates follows the app again. If that can't be saved, it's still noted
/// for the next try.
pub fn put_back(data: &Path, transfer: &mut Pending) {
    if transfer.gone.is_none() {
        return;
    }
    if let Some(app) = &transfer.unfollowed {
        let there = |list: &AppUpdates| {
            let same =
                |a: &FollowedApp| a.id == app.id || transfer.is_app(&a.udid, &a.installed_id);
            list.apps.iter().any(same)
        };
        let list = data.join("app_updates.json");
        let back = match AppUpdates::known(&list) {
            Some(known) if there(&known) => Ok(()),
            Some(_) => AppUpdates::change(&list, |list| {
                if !there(list) {
                    list.apps.push(app.clone());
                }
            }),
            None => return,
        };
        if let Err(error) = back {
            return log::error!("An app's updates couldn't be put back: {error}");
        }
    }
    let mut next = transfer.clone();
    (next.gone, next.unfollowed) = (None, None);
    match save(data, &next) {
        Ok(()) => *transfer = next,
        Err(error) => log::warn!("A transfer's record couldn't be saved: {error}"),
    }
}

/// Takes the app off App Updates' list, unless what's there isn't what the person confirmed (`false`).
fn unfollow(list: &Path, transfer: &mut Pending) -> Result<bool, sidelight_core::Error> {
    if !list.exists() {
        return Ok(true);
    }
    let (mut same, mut released) = (true, None);
    AppUpdates::change(list, |list| {
        let ours = |app: &FollowedApp| transfer.is_app(&app.udid, &app.installed_id);
        same = (list.apps.iter().filter(|app| ours(app)))
            .all(|app| Some(mark(app)) == transfer.followed);
        if same && let Some(at) = list.apps.iter().position(ours) {
            released = Some(list.apps.remove(at));
        }
    })?;
    // As it was at that moment: a look at its page may have changed it since it was noted.
    if released.is_some() {
        transfer.unfollowed = released;
    }
    Ok(same)
}

/// The files App Updates had for an app that's off its list.
fn clear_followed(data: &Path, gone: Option<FollowedApp>) {
    if let Some(app) = gone {
        crate::app_updates::clear_stopped(
            &data.join("app_updates.json"),
            &data.join("app_updates"),
            &app.id,
            app.waiting.map(|waiting| waiting.file),
        );
    }
}

/// Where the app's downloads for a transfer go.
fn downloads(data: &Path) -> PathBuf {
    data.join("app_updates").join("downloads")
}
