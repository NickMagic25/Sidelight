//! A transfer from start to end. Up to the order nothing has changed anywhere but the library, and a person can stop
//! it. The order goes out once, with the transfer's ID. After that only the server's own list says how it went: its operation
//! or the app it looks after has that ID.
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use futures::channel::oneshot;
use sidelight_utils::self_update::UpdateError;

use super::super::api::{self, Action, App, Order, Status, TakeOver, Work};
use super::super::manage;
use super::super::request::{Outgoing, Sent};
use super::super::{Access, Error, Linked, Record};
use super::subject::{self, Stop, Subject, Unfit};
use super::{
    Pending, Settled, Stage, advance, downloads, end, heard, its_turn, keep_holding, put_back,
    save, settle, settled_before, start,
};
use crate::busy::{self, Holder};

const fn pace(seconds: u64) -> Duration {
    match cfg!(test) {
        true => Duration::from_millis(1),
        false => Duration::from_secs(seconds),
    }
}

/// How often to look, as the web page does: while something happens, and otherwise.
const EAGER: Duration = pace(2);
const EASY: Duration = pace(60);
/// Once the app is no longer held.
const LATE: Duration = pace(600);
/// Looks at the server's list before an order nobody confirmed has probably not started, and before it surely hasn't:
/// the later ones are a minute apart, longer than a request lives.
const PROBABLY: u32 = 3;
const SURELY: u32 = 8;
/// Looks without an answer before an old transfer is given up.
const TRIES: u32 = 8;
/// Between tries to save here that the server has the app: this, and then twice as long each time up to `LATE`.
const AGAIN: Duration = pace(60);
/// How long a refresh or update already running on the device may take to finish.
const TURN: Duration = match cfg!(test) {
    true => Duration::from_millis(300),
    false => Duration::from_secs(35 * 60),
};

/// Where the original comes from.
#[derive(Clone, Debug)]
pub enum Original {
    Library(App),
    /// The page or source App Updates follows.
    Place,
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Plan {
    /// The transfer's ID (`new_id`).
    pub id: String,
    pub subject: Subject,
    /// The server's device, by its ID and name.
    pub device: (String, String),
    pub original: Original,
    /// Whether this person may add to the library.
    pub admin: bool,
    pub upload_limit: u64,
}

/// What it's doing now.
#[derive(Clone, Debug)]
pub enum Step {
    /// A refresh or update that already runs on the device finishes first.
    Turn,
    Downloading(f32),
    Checking,
    Uploading(Sent),
    /// The signing files on their way.
    Files,
    /// One of them may still be there, though nothing uses it. Said once, beside how it goes.
    FilesLeft,
    /// The order is on its way. It can't be stopped from here on.
    Ordering,
    /// No answer to the order: the server's list is looked through.
    Unsure,
    /// It isn't in the list, so it probably didn't start.
    Quiet,
    Queued,
    Working,
    /// The server doesn't answer.
    Silent,
    /// The server hasn't answered for too long, so the app is refreshed from here again until it says how it went.
    Lapsed,
    /// The server has the app, but the lists here couldn't be saved. It's tried again.
    Unsaved(String),
}

/// How it ended. But for `Done`, the app stays on the lists here.
///
/// Once the order went out, the record stays until `transfer::told` or `transfer::end`.
#[derive(Clone, Debug)]
pub enum End {
    Done(Settled),
    /// The server has it, but the app here isn't the one that was transferred any more, so it stays on the lists too.
    BothHave,
    Cancelled,
    Stopped(Stop),
    /// Its page or source doesn't have the file any more, or not this one: a person has to pick it.
    NeedsFile(Option<Unfit>),
    /// The original isn't in the library, and only an admin can add it.
    AskAdmin,
    TooLarge(u64),
    /// Something else had the device for too long.
    Busy,
    /// The app was changed here while its transfer was being prepared.
    Changed,
    /// The transfer couldn't be noted here, so it wasn't begun.
    NotNoted,
    AlreadyThere,
    /// Refused, or not reached, before anything was asked of the device.
    Refused(Error),
    /// The server tried, and says why it didn't work. The device's copy is as it was, or as the reason says.
    Failed(Option<String>),
    /// It may have worked.
    Uncertain(Option<String>),
    /// The order never showed up in the server's list, or what became of it can't be told any more.
    Unconfirmed,
    /// The server installed it, but doesn't refresh that copy now.
    NotRefreshed(Idle),
    /// This link has ended. If the order had gone out (`sent`), the record stays, for a new link to the same server.
    LinkEnded {
        record: Box<Record>,
        sent: bool,
    },
    /// There's no link to that server now, and the order had gone out. The record stays.
    NoLink {
        /// The person knows already.
        told: bool,
    },
}

/// Why the server doesn't refresh what it installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Idle {
    /// Automatic refresh is off for it there.
    Off,
    /// It has stopped until a person looks, with the server's reason.
    Paused(Option<String>),
    /// What it has there now, if anything, isn't what this transfer installed.
    Replaced,
}

/// Transfers an app. `cancelled` stops it until the order goes out.
pub async fn begin(
    data: &Path,
    linked: &Linked,
    plan: Plan,
    cancelled: oneshot::Receiver<()>,
    tell: impl Fn(Step),
) -> End {
    let origin = linked.record.origin.text();
    let device = plan.device.clone();
    let mut transfer = Pending::new(plan.id.clone(), &plan.subject, origin, device);
    match start(data, &transfer) {
        Ok(true) => {}
        Ok(false) => return End::Busy,
        Err(error) => {
            log::error!("A transfer couldn't be noted: {error}");
            return End::NotNoted;
        }
    }
    let mut files = Uploads::default();
    let prepared = tokio::select! {
        biased;
        prepared = prepare(data, linked, &plan, &mut transfer, &mut files, &tell) => prepared,
        _ = cancelled => Err(End::Cancelled),
    };
    let sent = match prepared {
        Ok(order) => send(data, linked, &plan, &mut transfer, order, &tell).await,
        Err(why) => Err(why),
    };
    match sent {
        Ok(()) => watch(data, linked, transfer, tell).await,
        Err(why) => {
            // Nothing was asked of the device: its files go from the server again, and the app is the desktop's.
            if !files.clear(linked).await {
                tell(Step::FilesLeft);
            }
            let_go(data, &transfer);
            why
        }
    }
}

/// The signing files a transfer puts on the server.
#[derive(Default)]
struct Uploads {
    /// What was there before.
    before: Vec<String>,
    sent: Vec<(subject::Kind, String)>,
    /// One on its way, or whose answer never came.
    unsure: Option<subject::Kind>,
}

impl Uploads {
    /// Removes them again, as there's no order that uses them. `false` if one may still be there. One without an answer is
    /// only looked for: nothing says that a new file of its kind is ours.
    async fn clear(&self, linked: &Linked) -> bool {
        let mut gone = true;
        for (_, id) in &self.sent {
            gone &= remove(linked, id).await;
        }
        let Some(kind) = self.unsure else {
            return gone;
        };
        // Cut off just now, it may still arrive.
        tokio::time::sleep(EAGER).await;
        let ours = |asset: &manage::Asset| {
            asset.kind.name() == kind.word()
                && !self.before.contains(&asset.id)
                && self.sent.iter().all(|(_, id)| *id != asset.id)
        };
        match manage::assets(linked).await {
            Ok(list) => gone && !list.iter().any(ours),
            Err(error) => {
                log::warn!("The server's signing files couldn't be looked at: {error:?}");
                false
            }
        }
    }
}

/// Removes a signing file nothing uses. `false` if it may still be there. One that something does use isn't left over:
/// the server says so, and keeps it.
async fn remove(linked: &Linked, id: &str) -> bool {
    match api::remove_asset(linked, id).await {
        Ok(()) => true,
        Err(error) if matches!(error.code(), Some("asset_missing" | "asset_in_use")) => true,
        Err(error) => {
            log::warn!("An unused signing file stays on the server: {error:?}");
            false
        }
    }
}

/// The order went out and has ended: what becomes of the signing files sent for it. Refused, it uses none of them. If
/// something may still use them, none is touched, and the person is told.
async fn clear_up(
    data: &Path,
    linked: Option<&Linked>,
    transfer: &mut Pending,
    end: &End,
    tell: &impl Fn(Step),
) {
    if !transfer.files {
        return;
    }
    match end {
        End::Failed(_) => {
            let mut left = Vec::new();
            for id in &transfer.assets {
                let gone = match linked {
                    Some(linked) => remove(linked, id).await,
                    None => false,
                };
                if !gone {
                    left.push(id.clone());
                }
            }
            // An older record doesn't say which they were.
            transfer.files = transfer.assets.is_empty() || !left.is_empty();
            transfer.assets = left;
            if transfer.files {
                tell(Step::FilesLeft);
            }
            // If the person isn't told before a quit, the next run looks again.
            if let Err(error) = save(data, transfer) {
                log::warn!("What became of the signing files couldn't be noted: {error}");
            }
        }
        End::Uncertain(_) | End::Unconfirmed | End::NotRefreshed(_) => tell(Step::FilesLeft),
        _ => {}
    }
}

/// Ends the record. If that can't be saved, its hold still ends by the clock.
fn let_go(data: &Path, transfer: &Pending) {
    if let Err(error) = end(data, &transfer.id) {
        log::error!("An ended transfer couldn't be removed: {error}");
    }
}

/// Before the order, or a refusal of it: nothing has changed.
fn refused(linked: &Linked, error: Error) -> End {
    match error {
        Error::Ended(Access::Everyday) => link_ended(linked, false),
        error => End::Refused(error),
    }
}

fn link_ended(linked: &Linked, sent: bool) -> End {
    let record = Box::new(linked.record.clone());
    End::LinkEnded { record, sent }
}

/// Everything before the order: the original in the library, and the signing files on the server.
async fn prepare(
    data: &Path,
    linked: &Linked,
    plan: &Plan,
    transfer: &mut Pending,
    files: &mut Uploads,
    tell: &impl Fn(Step),
) -> Result<Order, End> {
    let subject = &plan.subject;
    let refused = |error| refused(linked, error);
    tell(Step::Turn);
    if !its_turn(&subject.udid, TURN).await {
        return Err(End::Busy);
    }
    let app = match &plan.original {
        Original::Library(app) => app.clone(),
        Original::File(file) => add(linked, plan, file, tell).await?,
        Original::Place => {
            let file = download(data, subject, tell).await?;
            let added = add(linked, plan, &file, tell).await;
            crate::app_updates::let_go_in(&data.join("app_updates.json"), &file);
            added?
        }
    };
    let options = subject.options(&app).map_err(End::Stopped)?;
    if !subject.files.is_empty() {
        tell(Step::Files);
        let before = manage::assets(linked).await.map_err(refused)?;
        files.before = before.into_iter().map(|asset| asset.id).collect();
        transfer.files = true;
        save(data, transfer).map_err(|error| {
            log::error!("A transfer couldn't be noted: {error}");
            End::NotNoted
        })?;
    }
    for (kind, file) in &subject.files {
        files.unsure = Some(*kind);
        let id = api::add_asset(linked, kind.word(), file).await;
        if !matches!(id, Err(Error::Unknown)) {
            files.unsure = None;
        }
        let id = id.map_err(refused)?;
        files.sent.push((*kind, id.clone()));
        transfer.assets.push(id);
        save(data, transfer).map_err(|error| {
            log::error!("A signing file couldn't be noted: {error}");
            End::NotNoted
        })?;
    }
    let work = api::work(linked).await.map_err(refused)?;
    let (device, _) = &plan.device;
    let managed = |held: &api::Installation| {
        held.device_id == *device && held.bundle_id == subject.original_id
    };
    if work.installations.iter().any(managed) {
        return Err(End::AlreadyThere);
    }
    let mut order = Order::new(Action::Install, device, &app.id);
    order.auto_refresh = Some(true);
    order.options = subject::with_files(options, &files.sent);
    order.take_over = Some(TakeOver {
        installed_bundle_id: subject.installed_id.clone(),
        team_id: subject.team.clone(),
        udid: subject.udid.clone(),
        transfer_id: plan.id.clone(),
    });
    Ok(order)
}

/// The original from its page or source, checked against its checksum there.
async fn download(data: &Path, subject: &Subject, tell: &impl Fn(Step)) -> Result<PathBuf, End> {
    tell(Step::Downloading(0.0));
    let Some(asset) = subject.offered().await else {
        return Err(End::NeedsFile(None));
    };
    let ending = asset
        .name
        .rsplit('.')
        .next()
        .unwrap_or("ipa")
        .to_lowercase();
    let size = asset.file.size.max(1);
    let mut last = 0;
    let going = |bytes: u64| {
        // A hundred steps at most.
        if (bytes - last.min(bytes)) * 100 >= size {
            last = bytes;
            tell(Step::Downloading((bytes as f32 / size as f32).min(1.0)));
        }
        true
    };
    let into = downloads(data);
    let file = crate::app_updates::fetch(&asset.file, &ending, &into, going).await;
    file.map_err(|error| {
        log::warn!("A transfer's original wasn't downloaded: {error}");
        match error {
            UpdateError::Saving(_) | UpdateError::NoRoom(_) => End::Refused(Error::File),
            _ => End::NeedsFile(None),
        }
    })
}

/// Checks the original and puts it in the library, unless this very file is there.
async fn add(linked: &Linked, plan: &Plan, file: &Path, tell: &impl Fn(Step)) -> Result<App, End> {
    let refused = |error| refused(linked, error);
    tell(Step::Checking);
    let checked = plan.subject.check(file);
    let sum = checked.map_err(|unfit| End::NeedsFile(Some(unfit)))?;
    let there = async || {
        let apps = api::apps(linked).await.map_err(refused)?;
        Ok::<_, End>(apps.into_iter().find(|app| app.id == sum))
    };
    if let Some(app) = there().await? {
        return Ok(app);
    }
    if !plan.admin {
        return Err(End::AskAdmin);
    }
    let size = std::fs::metadata(file).map_or(0, |about| about.len());
    if size > plan.upload_limit {
        return Err(End::TooLarge(plan.upload_limit));
    }
    let body = Outgoing::file(file).await.map_err(refused)?;
    tell(Step::Uploading(body.sent()));
    match api::import(linked, body).await {
        Ok(app) if app.id == sum => Ok(app),
        // The library keeps one of each file, so it says which one is there, whatever became of the answer.
        Ok(_) | Err(Error::Unknown) => there().await?.ok_or(End::Refused(Error::Unreachable)),
        Err(error) if error.code() == Some("duplicate") => {
            there().await?.ok_or(End::Refused(Error::Unreachable))
        }
        Err(error) => Err(refused(error)),
    }
}

/// Sends the order, once. `Ok` if the server has it, or may have it.
async fn send(
    data: &Path,
    linked: &Linked,
    plan: &Plan,
    transfer: &mut Pending,
    order: Order,
    tell: &impl Fn(Step),
) -> Result<(), End> {
    tell(Step::Ordering);
    // Held afresh, and looked at again: preparing may have taken longer than the hold.
    advance(data, transfer, Stage::Sent, true).map_err(|error| {
        log::error!("A transfer couldn't be noted: {error}");
        End::NotNoted
    })?;
    if !its_turn(&transfer.udid, TURN).await {
        return Err(End::Busy);
    }
    let now = Subject::read(data, &transfer.udid, &transfer.installed_id);
    if !now.is_ok_and(|now| now.same(&plan.subject)) {
        return Err(End::Changed);
    }
    match api::order(linked, &order).await {
        Ok(job) => {
            let stage = Stage::Working { job: job.id };
            // Not saved: it's found by the transfer's ID, as one without an answer is.
            if let Err(error) = advance(data, transfer, stage, false) {
                log::warn!("A transfer's operation couldn't be noted: {error}");
            }
            Ok(())
        }
        Err(Error::Unknown) => Ok(()),
        Err(error) if error.code() == Some("already_managed") => Err(End::AlreadyThere),
        Err(error) => Err(refused(linked, error)),
    }
}

/// Does `work` on the transfer `id` until it ends, or `unlinked` says that the link it goes through, `link`, was given up
/// here. Then nothing more is asked with that link, and what the server may have done waits for a new one. (`unlinked`
/// only dropped changes nothing.)
pub async fn while_linked(
    data: &Path,
    link: &Record,
    id: &str,
    unlinked: oneshot::Receiver<()>,
    work: impl Future<Output = Option<End>>,
    tell: impl Fn(Step),
) -> Option<End> {
    let given_up = async {
        if unlinked.await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        () = given_up => {}
        end = work => return end,
    }
    let ended = |sent| {
        let record = Box::new(link.clone());
        Some(End::LinkEnded { record, sent })
    };
    let Some(mut left) = super::pending(data).into_iter().find(|p| p.id == id) else {
        return ended(false);
    };
    match left.stage {
        Stage::Preparing => {
            if left.files {
                tell(Step::FilesLeft);
            }
            let_go(data, &left);
            ended(false)
        }
        // With the lists saved, the server isn't needed any more. Before that, only it could say that it still has the app.
        _ => match settled_before(data, &mut left) {
            Some(gone) => Some(End::Done(gone)),
            None => ended(true),
        },
    }
}

/// Goes on with a transfer an earlier run of Sidelight left. `None` if it had asked nothing of the server.
pub async fn resume(
    data: &Path,
    linked: Option<&Linked>,
    mut transfer: Pending,
    tell: impl Fn(Step),
) -> Option<End> {
    match transfer.stage {
        // Management is locked by now, so its files can't be looked for.
        Stage::Preparing if transfer.files => {
            tell(Step::FilesLeft);
            return Some(End::Cancelled);
        }
        Stage::Preparing => {
            let_go(data, &transfer);
            return None;
        }
        Stage::Tidying => return None, // `untidy`
        Stage::Sent | Stage::Working { .. } | Stage::Done | Stage::Saved => {}
    }
    if let Some(gone) = settled_before(data, &mut transfer) {
        return Some(End::Done(gone));
    }
    // Another server knows nothing of it.
    let linked = linked.filter(|linked| linked.record.origin.text() == transfer.origin);
    Some(match linked {
        Some(linked) => watch(data, linked, transfer, tell).await,
        None if transfer.over(Utc::now()) => {
            clear_up(data, None, &mut transfer, &End::Unconfirmed, &tell).await;
            End::Unconfirmed
        }
        None => End::NoLink {
            told: transfer.told,
        },
    })
}

/// What came of a try to settle a transfer here.
enum Turn {
    Over(End),
    /// Something else had the device. It may have signed the app, and the server's answer is old by now.
    Waited,
    /// The lists here couldn't be saved.
    Unsaved(String),
}

/// The server has just said that it has the app and refreshes it: that's saved here, unless something has the device.
async fn finish(data: &Path, transfer: &mut Pending) -> Turn {
    if transfer.stage != Stage::Done
        && let Err(error) = advance(data, transfer, Stage::Done, false)
    {
        log::error!("A finished transfer couldn't be noted: {error}");
        return Turn::Unsaved(error.to_string());
    }
    // Held until both lists are saved. Nothing waits meanwhile, so it's only for a moment.
    if let Ok(device) = busy::hold(&transfer.udid, Holder::Transfer) {
        return match settle(data, transfer, &device) {
            Ok(Some(settled)) => Turn::Over(End::Done(settled)),
            Ok(None) => Turn::Over(End::BothHave),
            Err(why) => Turn::Unsaved(why),
        };
    }
    if !its_turn(&transfer.udid, TURN).await {
        log::warn!("A finished transfer waits for the device");
    }
    Turn::Waited
}

/// What one look at the server's list says of the transfer.
enum Found {
    /// The server is at work on it.
    Active(Step),
    /// The server has the app, and refreshes it.
    Has,
    /// It isn't there, or not yet.
    Nothing,
    Ended(End),
}

/// Follows the order in the server's list to its end.
async fn watch(data: &Path, linked: &Linked, mut transfer: Pending, tell: impl Fn(Step)) -> End {
    let end = follow(data, linked, &mut transfer, &tell).await;
    if !matches!(end, End::Done(_)) {
        put_back(data, &mut transfer);
    }
    clear_up(data, Some(linked), &mut transfer, &end, &tell).await;
    end
}

async fn follow(data: &Path, linked: &Linked, transfer: &mut Pending, tell: &impl Fn(Step)) -> End {
    let (mut looks, mut misses) = (0, 0);
    let mut again = AGAIN;
    if transfer.stage == Stage::Sent {
        tell(Step::Unsure);
    }
    // What an earlier run couldn't ask may be known in a moment.
    heard(data, transfer, false);
    loop {
        let mut pause = EAGER;
        match api::work(linked).await {
            Err(Error::Ended(_)) => return link_ended(linked, true),
            Err(_) => {
                misses += 1;
                heard(data, transfer, true);
                // Only the server knows, so however old this is, it has been asked.
                let old = transfer.over(Utc::now());
                if old && misses >= TRIES {
                    return End::Unconfirmed;
                }
                pause = (EAGER * (1 << misses.min(5))).min(EASY);
                match transfer.holds(Utc::now()) {
                    true => tell(Step::Silent),
                    false => {
                        tell(Step::Lapsed);
                        pause = if old { pause } else { LATE };
                    }
                }
            }
            Ok(work) => {
                misses = 0;
                heard(data, transfer, false);
                match judge(transfer, &work) {
                    Found::Active(step) => {
                        keep_holding(data, transfer);
                        tell(step);
                    }
                    Found::Has => {
                        keep_holding(data, transfer);
                        match finish(data, transfer).await {
                            Turn::Over(end) => return end,
                            Turn::Waited => continue,
                            Turn::Unsaved(why) => {
                                tell(Step::Unsaved(why));
                                pause = again;
                                again = (again * 2).min(LATE);
                            }
                        }
                    }
                    Found::Ended(end) => return end,
                    Found::Nothing => {
                        looks += 1;
                        if looks >= SURELY {
                            return End::Unconfirmed;
                        }
                        if looks >= PROBABLY {
                            tell(Step::Quiet);
                            pause = EASY;
                        }
                    }
                }
            }
        }
        tokio::time::sleep(pause).await;
    }
}

/// Only what has the transfer's ID, or is the operation the server answered with, counts as this transfer. And the app is
/// let go of here only if the server has that very copy now, and is going to refresh it.
fn judge(transfer: &Pending, work: &Work) -> Found {
    let ours = |id: &Option<String>| id.as_ref() == Some(&transfer.id);
    let answered = |id: &String| matches!(&transfer.stage, Stage::Working { job } if job == id);
    let mut jobs = work.operations.iter();
    let job = jobs.find(|job| ours(&job.transfer_id) || answered(&job.id));
    let there = work.installations.iter().find(|held| {
        held.device_id == transfer.device_id
            && held.installed_bundle_id == transfer.installed_id
            && ours(&held.transfer_id)
    });
    let has = |held: &api::Installation| {
        // With this one it has a next time, but refreshes nothing until the device is as it was.
        let stopped = held.attention.as_deref() == Some("target_changed");
        if !held.auto_refresh {
            Found::Ended(End::NotRefreshed(Idle::Off))
        } else if stopped || held.next_refresh_at.is_none() {
            Found::Ended(End::NotRefreshed(Idle::Paused(held.attention.clone())))
        } else {
            Found::Has
        }
    };
    let Some(job) = job else {
        // The server's list is only so long. What it installed says whose work that was.
        let none = match transfer.stage {
            Stage::Done => Found::Ended(End::NotRefreshed(Idle::Replaced)), // it was there
            _ => Found::Nothing,
        };
        return there.map_or(none, has);
    };
    match (job.status, job.code.clone()) {
        (Status::Queued, _) => Found::Active(Step::Queued),
        (Status::Running, _) => Found::Active(Step::Working),
        (Status::Succeeded, _) => {
            there.map_or(Found::Ended(End::NotRefreshed(Idle::Replaced)), has)
        }
        (Status::NeedsAttention, code) => Found::Ended(End::Failed(code)),
        (Status::Uncertain, code) => Found::Ended(End::Uncertain(code)),
    }
}
