//! Handing an app this computer installed over to the linked server, which refreshes it from then on.
//!
//! `subject` says what the app is and how it was signed, `run` does the transfer, and this file keeps what must outlive
//! a quit: one record per transfer, saved before anything is asked of the server. While a record holds its app, Auto
//! Refresh and App Updates leave that app alone. Both let go of it only once the server says it has it.
pub mod run;
pub mod subject;

#[cfg(test)]
pub(crate) mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sidelight_core::replace_file;
use sidelight_store::{AccountStore, AppUpdates, FollowedApp, RefreshApp};

use crate::busy::{self, Holder};
use subject::Subject;

/// In the data folder, beside the two lists it's about.
const FILE: &str = "server-transfers.json";
/// The longest an app is held after a transfer starts, and again after its order goes out: the server gives up on an
/// install after 30 minutes, and an upload after 15.
const HOLD: Duration = Duration::hours(2);
/// How long a transfer nobody could settle is still asked about.
const KEEP: Duration = Duration::days(7);

/// How far a transfer got. Each is saved before the step after it is taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Nothing is asked of the device yet: after a quit, it's as if it had never started.
    Preparing,
    /// The order went out, or was about to. `known` are the operations listed before it.
    #[serde(rename_all = "camelCase")]
    Sent { app_id: String, known: Vec<String> },
    /// The server's operation for it.
    #[serde(rename_all = "camelCase")]
    Working { app_id: String, job: String },
    /// The server has the app. What's left is to take it off the lists here.
    Done,
}

/// One transfer, with no secret in it. The device's UDID is here as it is in the two lists, and nowhere else.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub id: String,
    pub udid: String,
    pub installed_id: String,
    pub name: String,
    /// The device, as the server calls it.
    pub device: String,
    pub origin: String,
    pub device_id: String,
    pub started: DateTime<Utc>,
    held_until: DateTime<Utc>,
    pub stage: Stage,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Pending").field(&self.stage).finish()
    }
}

impl Pending {
    pub fn new(subject: &Subject, origin: String, device_id: String, device: String) -> Self {
        let now = Utc::now();
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            udid: subject.udid.clone(),
            installed_id: subject.installed_id.clone(),
            name: subject.name.clone(),
            device,
            origin,
            device_id,
            started: now,
            held_until: now + HOLD,
            stage: Stage::Preparing,
        }
    }

    /// Whether the desktop leaves the app alone. It ends by the clock, and a clock set back can't stretch it (one
    /// corrected by a moment doesn't end it).
    pub fn holds(&self, now: DateTime<Utc>) -> bool {
        match self.stage {
            Stage::Done => !self.over(now), // the server has it: only saving that is left
            _ => now < self.held_until && self.held_until - now <= HOLD + Duration::minutes(5),
        }
    }

    /// Too old to ask about any more.
    pub fn over(&self, now: DateTime<Utc>) -> bool {
        (now - self.started).abs() > KEEP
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

fn change<T>(data: &Path, edit: impl FnOnce(&mut Vec<Pending>) -> T) -> std::io::Result<T> {
    let _held = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = pending(data);
    let done = edit(&mut all);
    replace_file(&data.join(FILE), &serde_json::to_vec_pretty(&all)?)?;
    Ok(done)
}

/// Saves a new transfer, in place of an old unsettled one of the same app. `false` if one still holds the app.
pub fn start(data: &Path, new: &Pending) -> std::io::Result<bool> {
    change(data, |all| {
        let now = Utc::now();
        let same = |p: &Pending| p.is_app(&new.udid, &new.installed_id);
        if all.iter().any(|p| same(p) && p.holds(now)) {
            return false;
        }
        all.retain(|p| !same(p));
        all.push(new.clone());
        true
    })
}

/// Moves a transfer on. `renew` starts its hold afresh, for the order about to go out.
fn advance(data: &Path, to: &mut Pending, stage: Stage, renew: bool) -> std::io::Result<()> {
    let mut next = to.clone();
    next.stage = stage;
    if renew {
        next.held_until = Utc::now() + HOLD;
    }
    let there = change(data, |all| {
        all.iter_mut()
            .find(|p| p.id == next.id)
            .map(|p| p.clone_from(&next))
    })?;
    there.ok_or(std::io::ErrorKind::NotFound)?;
    *to = next;
    Ok(())
}

/// Ends a transfer: its app is the desktop's again, or gone from the lists.
pub fn end(data: &Path, id: &str) -> std::io::Result<()> {
    change(data, |all| all.retain(|p| p.id != id))
}

fn held(data: &Path, ours: impl Fn(&Pending) -> bool) -> bool {
    let now = Utc::now();
    pending(data).iter().any(|p| ours(p) && p.holds(now))
}

/// Whether Auto Refresh leaves `app`, kept for the device `udid`, to a transfer under way.
pub fn holds_kept(data: &Path, udid: &str, app: &RefreshApp) -> bool {
    held(data, |p| p.udid == udid && is_kept(app, &p.installed_id))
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

/// What was taken off the lists here, for its files to go too.
#[derive(Clone, Debug, Default)]
pub struct Settled {
    /// The device as the lists here call it, for its reminders.
    pub phone: String,
    pub kept: Vec<RefreshApp>,
}

/// The server has the app: Auto Refresh and App Updates are turned off for it, on that device, and for nothing else.
/// The record goes last, so a step that couldn't be saved is taken again later.
pub fn settle(data: &Path, transfer: &mut Pending) -> Result<Settled, String> {
    let failed = |error: &dyn std::fmt::Display| {
        log::error!("A finished transfer couldn't be saved: {error}");
        error.to_string()
    };
    if transfer.stage != Stage::Done {
        advance(data, transfer, Stage::Done, false).map_err(|e| failed(&e))?;
    }
    let (udid, id) = (&transfer.udid, &transfer.installed_id);
    let accounts = data.join("accounts.json");
    let mut settled = Settled::default();
    if accounts.exists() {
        settled = AccountStore::change(&accounts, |store| {
            let phone = store.get_refresh_device(udid);
            let phone = phone.map(|p| p.shown_name().to_owned()).unwrap_or_default();
            let kept = crate::refresh::take_off(store, udid, |app| is_kept(app, id))?;
            Ok(Settled { phone, kept })
        })
        .map_err(|e| failed(&e))?;
    }
    let list = data.join("app_updates.json");
    if list.exists() {
        let followed = AppUpdates::known(&list).ok_or("app_updates.json can't be read");
        let followed = followed.map_err(|e| failed(&e))?;
        for app in &followed.apps {
            if transfer.is_app(&app.udid, &app.installed_id) {
                crate::app_updates::stop_saved(&list, &data.join("app_updates"), &app.id)
                    .map_err(|e| failed(&e))?;
            }
        }
    }
    end(data, &transfer.id).map_err(|e| failed(&e))?;
    Ok(settled)
}

/// Where the app's downloads for a transfer go.
fn downloads(data: &Path) -> PathBuf {
    data.join("app_updates").join("downloads")
}
