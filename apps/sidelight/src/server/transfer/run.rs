//! A transfer from start to end. Up to the order nothing has changed anywhere but the library, and a person can stop
//! it. The order goes out once, with the transfer's ID. After that only the server's own list says how it went: its operation
//! or the app it looks after has that ID.
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use futures::channel::oneshot;
use sidelight_utils::self_update::UpdateError;

use super::super::api::{self, Action, App, Order, Status, TakeOver, Work};
use super::super::request::{Outgoing, Sent};
use super::super::{Access, Error, Linked, Record};
use super::subject::{self, Stop, Subject, Unfit};
use super::{
    Pending, Settled, Stage, advance, downloads, end, its_turn, keep_holding, settle, start,
};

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
    /// The server installed it, but doesn't refresh it.
    NotRefreshed,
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
    let mut files = Vec::new();
    let prepared = tokio::select! {
        biased;
        prepared = prepare(data, linked, &plan, &mut files, &tell) => prepared,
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
            for (_, id) in &files {
                if let Err(error) = api::remove_asset(linked, id).await {
                    log::warn!("An unused signing file stays on the server: {error:?}");
                }
            }
            let_go(data, &transfer);
            why
        }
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
    files: &mut Vec<(subject::Kind, String)>,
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
    }
    for (kind, file) in &subject.files {
        let id = api::add_asset(linked, kind.word(), file).await;
        files.push((*kind, id.map_err(refused)?));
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
    order.options = subject::with_files(options, files);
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

/// Goes on with a transfer an earlier run of Sidelight left. `None` if it had asked nothing of the server.
pub async fn resume(
    data: &Path,
    linked: Option<&Linked>,
    mut transfer: Pending,
    tell: impl Fn(Step),
) -> Option<End> {
    match transfer.stage {
        Stage::Preparing => {
            let_go(data, &transfer);
            return None;
        }
        Stage::Done => return Some(finish(data, &mut transfer, &tell).await),
        Stage::Sent | Stage::Working { .. } => {}
    }
    // Another server knows nothing of it.
    let linked = linked.filter(|linked| linked.record.origin.text() == transfer.origin);
    Some(match linked {
        Some(linked) => watch(data, linked, transfer, tell).await,
        None if transfer.over(Utc::now()) => End::Unconfirmed,
        None => End::NoLink {
            told: transfer.told,
        },
    })
}

/// The server has the app. That's saved here however long it takes, and until then nothing here touches the app.
async fn finish(data: &Path, transfer: &mut Pending, tell: &impl Fn(Step)) -> End {
    let mut pause = AGAIN;
    loop {
        // The hold comes first, so nothing new begins on the device. What had begun may still change the lists.
        let saved = match transfer.stage {
            Stage::Done => Ok(()),
            _ => advance(data, transfer, Stage::Done, false).map_err(|error| {
                log::error!("A finished transfer couldn't be noted: {error}");
                error.to_string()
            }),
        };
        let settled = match saved {
            Ok(()) => {
                while !its_turn(&transfer.udid, TURN).await {
                    log::warn!("A finished transfer waits for the device");
                }
                settle(data, transfer)
            }
            Err(why) => Err(why),
        };
        match settled {
            Ok(Some(settled)) => return End::Done(settled),
            Ok(None) => return End::BothHave,
            Err(why) => tell(Step::Unsaved(why)),
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(LATE);
    }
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
    let (mut looks, mut misses) = (0, 0);
    if transfer.stage == Stage::Sent {
        tell(Step::Unsure);
    }
    loop {
        let mut pause = EAGER;
        match api::work(linked).await {
            Err(Error::Ended(_)) => return link_ended(linked, true),
            Err(_) => {
                misses += 1;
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
                match judge(&transfer, &work) {
                    Found::Active(step) => {
                        keep_holding(data, &mut transfer);
                        tell(step);
                    }
                    Found::Has => return finish(data, &mut transfer, &tell).await,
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
/// let go of here only if the server refreshes the very copy the device has.
fn judge(transfer: &Pending, work: &Work) -> Found {
    let ours = |id: &Option<String>| id.as_ref() == Some(&transfer.id);
    let answered = |id: &String| matches!(&transfer.stage, Stage::Working { job } if job == id);
    let mut jobs = work.operations.iter();
    let job = jobs.find(|job| ours(&job.transfer_id) || answered(&job.id));
    let mut there = work.installations.iter().filter(|held| {
        held.device_id == transfer.device_id && held.installed_bundle_id == transfer.installed_id
    });
    let Some(job) = job else {
        // The server's list is only so long. What it installed says whose work that was.
        return match there.find(|held| ours(&held.transfer_id)) {
            Some(held) if held.auto_refresh => Found::Has,
            Some(_) => Found::Ended(End::NotRefreshed),
            None => Found::Nothing,
        };
    };
    match (job.status, job.code.clone()) {
        (Status::Queued, _) => Found::Active(Step::Queued),
        (Status::Running, _) => Found::Active(Step::Working),
        (Status::Succeeded, _) if there.any(|held| held.auto_refresh) => Found::Has,
        (Status::Succeeded, _) => Found::Ended(End::NotRefreshed),
        (Status::NeedsAttention, code) => Found::Ended(End::Failed(code)),
        (Status::Uncertain, code) => Found::Ended(End::Uncertain(code)),
    }
}
