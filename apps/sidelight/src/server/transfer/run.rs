//! A transfer from start to end. Up to the order nothing has changed anywhere but the library, and a person can stop
//! it. The order goes out once. After that only the server's own list says how it went.
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use futures::channel::oneshot;
use sidelight_utils::self_update::UpdateError;

use super::super::api::{self, Action, App, Order, Status, TakeOver, Work};
use super::super::request::{Outgoing, Sent};
use super::super::{Error, Linked};
use super::subject::{self, Stop, Subject, Unfit};
use super::{Pending, Settled, Stage, advance, downloads, end, its_turn, settle, start};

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
    /// It took too long, so the app is refreshed from here again until the server says how it went.
    Lapsed,
}

/// How it ended. But for `Done` and `Unsaved`, the app stays on the lists here.
#[derive(Clone, Debug)]
pub enum End {
    Done(Settled),
    /// The server has the app, but the lists here couldn't be saved. It's tried again later.
    Unsaved(String),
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
    /// The link ended before the answer came. The record stays, for a new link to the same server.
    LinkEnded,
    /// There's no link to that server now. The record stays.
    NoLink,
}

/// Transfers an app. `cancelled` stops it until the order goes out.
pub async fn begin(
    data: &Path,
    linked: &Linked,
    plan: Plan,
    cancelled: oneshot::Receiver<()>,
    tell: impl Fn(Step),
) -> End {
    let (device_id, device) = plan.device.clone();
    let origin = linked.record.origin.text();
    let mut transfer = Pending::new(&plan.subject, origin, device_id, device);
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
        Ok((order, known)) => send(data, linked, &plan, &mut transfer, order, known, &tell).await,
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

fn refused(error: Error) -> End {
    match error {
        Error::Ended(super::super::Access::Everyday) => End::LinkEnded,
        error => End::Refused(error),
    }
}

/// Everything before the order: the original in the library, and the signing files on the server.
async fn prepare(
    data: &Path,
    linked: &Linked,
    plan: &Plan,
    files: &mut Vec<(subject::Kind, String)>,
    tell: &impl Fn(Step),
) -> Result<(Order, Vec<String>), End> {
    let subject = &plan.subject;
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
    });
    let known = work.operations.into_iter().map(|job| job.id).collect();
    Ok((order, known))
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
    known: Vec<String>,
    tell: &impl Fn(Step),
) -> Result<(), End> {
    tell(Step::Ordering);
    let app_id = order.app_id.clone();
    let stage = Stage::Sent {
        app_id: app_id.clone(),
        known,
    };
    // Held afresh, and looked at again: preparing may have taken longer than the hold.
    advance(data, transfer, stage, true).map_err(|error| {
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
            let stage = Stage::Working {
                app_id,
                job: job.id,
            };
            // Not saved: it's found in the server's list, as one without an answer is.
            if let Err(error) = advance(data, transfer, stage, false) {
                log::warn!("A transfer's operation couldn't be noted: {error}");
            }
            Ok(())
        }
        Err(Error::Unknown) => Ok(()),
        Err(error) if error.code() == Some("already_managed") => Err(End::AlreadyThere),
        Err(error) => Err(refused(error)),
    }
}

/// Goes on with a transfer an earlier run of Sidelight left. `None` if it had asked nothing of the server.
pub async fn resume(
    data: &Path,
    linked: Option<&Linked>,
    mut transfer: Pending,
    tell: impl Fn(Step),
) -> Option<End> {
    if transfer.stage == Stage::Preparing || transfer.over(Utc::now()) {
        let_go(data, &transfer);
        return None;
    }
    if transfer.stage == Stage::Done {
        return Some(finish(data, &mut transfer));
    }
    // Another server knows nothing of it.
    let linked = linked.filter(|linked| linked.record.origin.text() == transfer.origin);
    match linked {
        Some(linked) => Some(watch(data, linked, transfer, tell).await),
        None => Some(End::NoLink),
    }
}

fn finish(data: &Path, transfer: &mut Pending) -> End {
    match settle(data, transfer) {
        Ok(settled) => End::Done(settled),
        Err(why) => End::Unsaved(why),
    }
}

/// Follows the order in the server's list to its end.
async fn watch(data: &Path, linked: &Linked, mut transfer: Pending, tell: impl Fn(Step)) -> End {
    let (mut looks, mut misses) = (0, 0);
    if matches!(transfer.stage, Stage::Sent { .. }) {
        tell(Step::Unsure);
    }
    loop {
        let now = Utc::now();
        if transfer.over(now) {
            let_go(data, &transfer);
            return End::Unconfirmed;
        }
        let held = transfer.holds(now);
        let mut pause = EAGER;
        match api::work(linked).await {
            Err(Error::Ended(_)) => return End::LinkEnded,
            Err(_) => {
                misses += 1;
                pause = (EAGER * (1 << misses.min(5))).min(EASY);
                tell(Step::Silent);
            }
            Ok(work) => {
                misses = 0;
                if let Some(end) = judge(data, &mut transfer, &work, &mut looks, &tell) {
                    return end;
                }
                if looks >= PROBABLY {
                    pause = EASY;
                }
            }
        }
        if !held {
            tell(Step::Lapsed);
            pause = LATE;
        }
        tokio::time::sleep(pause).await;
    }
}

/// What one look at the server's list says of the transfer. `None`: look again.
fn judge(
    data: &Path,
    transfer: &mut Pending,
    work: &Work,
    looks: &mut u32,
    tell: &impl Fn(Step),
) -> Option<End> {
    let jobs = &work.operations;
    if let Stage::Sent { app_id, known } = &transfer.stage {
        let found = jobs.iter().find(|job| {
            job.action == Action::Install
                && job.device_id == transfer.device_id
                && job.app_id == *app_id
                && !known.contains(&job.id)
        });
        let Some(job) = found else {
            *looks += 1;
            if *looks >= SURELY {
                let_go(data, transfer);
                return Some(End::Unconfirmed);
            }
            if *looks >= PROBABLY {
                tell(Step::Quiet);
            }
            return None;
        };
        let stage = Stage::Working {
            app_id: app_id.clone(),
            job: job.id.clone(),
        };
        if let Err(error) = advance(data, transfer, stage.clone(), false) {
            log::warn!("A transfer's operation couldn't be noted: {error}");
            transfer.stage = stage;
        }
        *looks = 0;
    }
    let Stage::Working { app_id, job } = &transfer.stage else {
        return Some(finish(data, transfer));
    };
    let job = jobs.iter().find(|listed| listed.id == *job);
    // Refreshed by the server from now on? Its version may have changed there since.
    let looked_after = work.installations.iter().any(|held| {
        held.device_id == transfer.device_id
            && held.auto_refresh
            && (held.app_id == *app_id || job.is_some_and(|job| job.bundle_id == held.bundle_id))
    });
    let end = match job.map(|job| (job.status, job.code.clone())) {
        Some((Status::Queued, _)) => {
            tell(Step::Queued);
            return None;
        }
        Some((Status::Running, _)) => {
            tell(Step::Working);
            return None;
        }
        // The list is only so long: one that has left it is told by what the server looks after.
        Some((Status::Succeeded, _)) | None if looked_after => return Some(finish(data, transfer)),
        Some((Status::Succeeded, _)) => End::NotRefreshed,
        Some((Status::NeedsAttention, code)) => End::Failed(code),
        Some((Status::Uncertain, code)) => End::Uncertain(code),
        None => End::Unconfirmed,
    };
    let_go(data, transfer);
    Some(end)
}
