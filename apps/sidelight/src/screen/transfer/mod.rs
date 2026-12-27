//! Transfer to the server: the box that says what will happen and asks which of the server's devices it is, how the
//! transfer goes, and how it ended. The box can be closed meanwhile; a notice then says the end.
mod view;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use futures::channel::{mpsc, oneshot};
use iced::Task;
use rust_i18n::t;
use sidelight_store::RefreshApp;

use super::server::{advice, trouble};
use crate::background::{self, Threads};
use crate::server::api::{self, App, Capabilities, Device, Platform, Role, Work};
use crate::server::transfer::run::{self, End, Idle, Original, Plan, Step};
use crate::server::transfer::subject::{Kind, Stop, Subject, Unfit};
use crate::server::transfer::{self, Pending, Settled};
use crate::server::vault::Vault;
use crate::server::{Error, Linked, Record, plain};

/// The link as the Server page has it, with management if that's unlocked there; else the saved one.
#[derive(Clone)]
pub struct Link {
    pub linked: Option<Linked>,
    pub vault: Vault,
}

impl Link {
    /// `None` if there's no link, or this computer doesn't give its token.
    fn read(self) -> Option<Linked> {
        self.linked.or_else(|| {
            let record = self.vault.record()?;
            let token = self.vault.token(&record.origin);
            let token = token.map_err(|e| log::warn!("The server's link couldn't be read: {e}"));
            Some(Linked::new(record, token.ok()??))
        })
    }
}

/// Everything the box needs to know, asked when it opens.
#[derive(Clone, Debug)]
pub struct Found {
    subject: Subject,
    linked: Linked,
    admin: bool,
    capabilities: Capabilities,
    devices: Vec<Device>,
    apps: Vec<App>,
    work: Work,
}

/// Why the box has nothing to offer.
#[derive(Clone, Debug)]
pub enum No {
    NoLink,
    Server(Error),
}

#[derive(Clone, Debug)]
pub enum Message {
    /// From a menu: the device's UDID and the app's identifier on it.
    Open(String, String),
    Found(u64, Result<Box<Found>, No>),
    Device(String),
    Pick,
    Picked(u64, Option<PathBuf>),
    Go,
    Stepped(u64, Step),
    Ended(u64, End),
    Cancel,
    Close,
    /// Go on with what an earlier run left.
    Resume,
}

/// What the rest of the app does about an end.
pub enum After {
    Nothing,
    /// The app is off the lists: its kept copy and its reminder go too.
    Settled(Tidy),
    /// The server doesn't know this link any more.
    LinkEnded(Box<Record>),
}

/// What a finished transfer still has to remove. The function is told what couldn't be, and ends the record if that's
/// nothing.
pub struct Tidy {
    pub gone: Settled,
    pub then: Box<dyn FnOnce(Vec<RefreshApp>) + Send>,
}

fn tidy(data: Option<PathBuf>, id: String, gone: Settled) -> Tidy {
    let then = move |left| {
        if let Some(data) = data {
            transfer::tidied(&data, &id, left);
        }
    };
    let then = Box::new(then);
    Tidy { gone, then }
}

/// The choice before a transfer.
pub struct Choice {
    found: Box<Found>,
    device: Option<String>,
    original: Option<Original>,
    /// Why a file has to be picked, or picked again.
    why: Option<String>,
}

enum Shown {
    /// The server is being asked.
    Asking(u64, String),
    Choosing(u64, Box<Choice>),
    /// A run, by its number.
    Running(u64),
    /// How it ended, or why it can't be done; amber when it needs a look.
    Said {
        words: String,
        warns: bool,
    },
}

/// A transfer going on.
struct Run {
    no: u64,
    /// The transfer's.
    id: String,
    udid: String,
    installed_id: String,
    name: String,
    device: String,
    step: Step,
    /// A signing file of its may still be on the server.
    files_left: bool,
    /// Until the order goes out.
    cancel: Option<oneshot::Sender<()>>,
    /// The link it asks through, and what stops it once that's given up here.
    link: Option<(Record, oneshot::Sender<()>)>,
    /// To choose again, should its file turn out to be missing or the wrong one.
    choice: Option<Box<Choice>>,
}

pub struct Transfer {
    /// The data folder. `None` for a preview, which does nothing.
    data: Option<PathBuf>,
    /// Numbers the boxes and the runs, so a late answer is left out.
    last: u64,
    shown: Option<Shown>,
    runs: Vec<Run>,
    /// Transfers whose end has been told: their records are about to go.
    over: Vec<String>,
}

impl Transfer {
    pub fn new(data: Option<PathBuf>) -> Self {
        Self {
            data,
            last: 0,
            shown: None,
            runs: Vec::new(),
            over: Vec::new(),
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.shown.is_some()
    }

    /// The apps on a device being transferred, by their identifiers there.
    pub fn moving(&self, udid: &str) -> Vec<String> {
        let runs = self.runs.iter().filter(|run| run.udid == udid);
        runs.map(|run| run.installed_id.clone()).collect()
    }

    /// An app whose transfer still needs the server's answer.
    pub fn under_way(&self) -> Option<String> {
        self.runs.first().map(|run| run.name.clone())
    }

    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn say(&mut self, words: impl Into<String>, warns: bool) {
        let words = words.into();
        self.shown = Some(Shown::Said { words, warns });
    }

    /// Opens the box for an app: its transfer if there is one, else what's known of it and of the server.
    pub fn open(&mut self, udid: String, installed_id: String, link: Link) -> Task<Message> {
        let Some(data) = self.data.clone() else {
            return Task::none();
        };
        let ours = |run: &&Run| run.udid == udid && run.installed_id == installed_id;
        if let Some(run) = self.runs.iter().find(ours) {
            self.shown = Some(Shown::Running(run.no));
            return Task::none();
        }
        // The server does one thing at a time.
        let busy = |run: &&Run| !matches!(run.step, Step::Lapsed | Step::Unsaved(_));
        if let Some(run) = self.runs.iter().find(busy) {
            let words = t!("transfer_one_at_a_time", app = run.name);
            self.say(words, false);
            return Task::none();
        }
        let no = self.next();
        let subject = match Subject::read(&data, &udid, &installed_id) {
            Ok(subject) => subject,
            Err(stop) => {
                self.say(stopped(&stop), true);
                return Task::none();
            }
        };
        self.shown = Some(Shown::Asking(no, subject.name.clone()));
        background::task(
            Threads::One,
            move || look(subject, link),
            move |found| Message::Found(no, found),
        )
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, After) {
        let task = match message {
            // The app's own (`open`, `resume`): they need the link.
            Message::Open(..) | Message::Resume => Task::none(),
            Message::Found(no, found) => {
                if matches!(self.shown, Some(Shown::Asking(asked, _)) if asked == no) {
                    match found.map_err(|no| none(&no)).and_then(offer) {
                        Ok(choice) => self.shown = Some(Shown::Choosing(no, Box::new(choice))),
                        Err(words) => self.say(words, true),
                    }
                }
                Task::none()
            }
            Message::Device(id) => {
                if let Some(Shown::Choosing(_, choice)) = &mut self.shown {
                    choice.device = Some(id);
                }
                Task::none()
            }
            Message::Pick => match &self.shown {
                Some(Shown::Choosing(no, _)) => {
                    let no = *no;
                    let picked = super::general::pick_file();
                    Task::perform(picked, move |file| Message::Picked(no, file))
                }
                _ => Task::none(),
            },
            Message::Picked(no, file) => {
                if let Some(Shown::Choosing(open, choice)) = &mut self.shown
                    && *open == no
                    && let Some(file) = file
                {
                    choice.original = Some(Original::File(file));
                    choice.why = None;
                }
                Task::none()
            }
            Message::Go => self.go(),
            Message::Stepped(no, step) => {
                if let Some(run) = self.runs.iter_mut().find(|run| run.no == no) {
                    if matches!(step, Step::FilesLeft) {
                        run.files_left = true;
                        return (Task::none(), After::Nothing);
                    }
                    if matches!(step, Step::Ordering) {
                        run.cancel = None;
                    }
                    // Said once: from then on the box has it.
                    let first = !matches!(run.step, Step::Unsaved(_));
                    let here = matches!(self.shown, Some(Shown::Running(shown)) if shown == no);
                    if let Step::Unsaved(why) = &step
                        && first
                        && !here
                    {
                        crate::remote::notice(&unsaved(&run.name, why));
                    }
                    run.step = step;
                }
                Task::none()
            }
            Message::Ended(no, end) => return (Task::none(), self.ended(no, end)),
            Message::Cancel => {
                if let Some(Shown::Running(no)) = self.shown
                    && let Some(run) = self.runs.iter_mut().find(|run| run.no == no)
                    && let Some(cancel) = run.cancel.take()
                {
                    let _ = cancel.send(());
                }
                Task::none()
            }
            Message::Close => {
                self.shown = None;
                Task::none()
            }
        };
        (task, After::Nothing)
    }

    fn go(&mut self) -> Task<Message> {
        let Some(data) = self.data.clone() else {
            return Task::none();
        };
        let plan = match &self.shown {
            Some(Shown::Choosing(_, choice)) => choice.plan(),
            _ => None,
        };
        let (Some(plan), Some(Shown::Choosing(no, choice))) = (plan, self.shown.take()) else {
            return Task::none();
        };
        let linked = choice.found.linked.clone();
        let (cancel, cancelled) = oneshot::channel();
        let (unlink, unlinked) = oneshot::channel();
        self.shown = Some(Shown::Running(no));
        self.runs.push(Run {
            no,
            id: plan.id.clone(),
            udid: plan.subject.udid.clone(),
            installed_id: plan.subject.installed_id.clone(),
            name: plain(&plan.subject.name, 60),
            device: plan.device.1.clone(),
            step: Step::Checking,
            files_left: false,
            cancel: Some(cancel),
            link: Some((linked.record.clone(), unlink)),
            choice: Some(choice),
        });
        let (tell, told) = mpsc::unbounded();
        drop(background::run(Threads::Many, move || async move {
            let step = |step| {
                let _ = tell.unbounded_send(Message::Stepped(no, step));
            };
            let (id, link) = (plan.id.clone(), &linked.record);
            let work = async { Some(run::begin(&data, &linked, plan, cancelled, step).await) };
            let end = run::while_linked(&data, link, &id, unlinked, work, step).await;
            let _ = tell.unbounded_send(Message::Ended(no, end.unwrap_or(End::Cancelled)));
        }));
        Task::run(told, |message| message)
    }

    /// Takes up the transfers nothing here follows: what an earlier run of Sidelight left, or one that had no link. The
    /// keychain is opened only if there is any.
    pub fn resume(&mut self, link: Link) -> Task<Message> {
        let Some(data) = self.data.clone() else {
            return Task::none();
        };
        let mut all = transfer::pending(&data);
        all.retain(|left| {
            left.stage != transfer::Stage::Tidying
                && !self.over.contains(&left.id)
                && self.runs.iter().all(|run| run.id != left.id)
        });
        let resumed = all.into_iter().map(|left| self.take_up(&data, left, &link));
        Task::batch(resumed.collect::<Vec<_>>())
    }

    /// What finished transfers couldn't remove when they ended.
    pub fn untidy(&self) -> Vec<Tidy> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let all = transfer::untidy(data).into_iter();
        all.map(|(id, gone)| tidy(Some(data.clone()), id, gone))
            .collect()
    }

    /// `link` was given up here: nothing is asked through it any more. What the server may have done waits for a new link.
    pub fn unlinked(&mut self, link: &Record) {
        for run in &mut self.runs {
            if let Some((_, stop)) = run.link.take_if(|(through, _)| through.is(link)) {
                let _ = stop.send(());
            }
        }
        // A box about to start one has the old link too.
        let old = match &self.shown {
            Some(Shown::Asking(..)) => true,
            Some(Shown::Choosing(_, choice)) => choice.found.linked.record.is(link),
            _ => false,
        };
        if old {
            self.say(t!("transfer_link_ended"), true);
        }
    }

    fn take_up(&mut self, data: &std::path::Path, left: Pending, link: &Link) -> Task<Message> {
        let no = self.next();
        let record = link.linked.as_ref().map(|linked| linked.record.clone());
        let record = record.or_else(|| link.vault.record());
        let (unlink, unlinked) = oneshot::channel();
        self.runs.push(Run {
            no,
            id: left.id.clone(),
            udid: left.udid.clone(),
            installed_id: left.installed_id.clone(),
            name: plain(&left.name, 60),
            device: plain(&left.device, 60),
            step: Step::Unsure,
            files_left: false,
            cancel: None,
            link: record.clone().map(|record| (record, unlink)),
            choice: None,
        });
        let (data, link) = (data.to_owned(), link.clone());
        let (tell, told) = mpsc::unbounded();
        drop(background::run(Threads::One, move || async move {
            let step = |step| {
                let _ = tell.unbounded_send(Message::Stepped(no, step));
            };
            let id = left.id.clone();
            let work = async {
                // Only one that asked something of the server and isn't settled here needs the link.
                use transfer::Stage;
                let linked = match left.stage {
                    Stage::Sent | Stage::Working { .. } | Stage::Done => link.read(),
                    Stage::Preparing | Stage::Saved | Stage::Tidying => None,
                };
                run::resume(&data, linked.as_ref(), left, step).await
            };
            let end = match &record {
                Some(link) => run::while_linked(&data, link, &id, unlinked, work, step).await,
                None => work.await,
            };
            let _ = tell.unbounded_send(Message::Ended(no, end.unwrap_or(End::Cancelled)));
        }));
        Task::run(told, |message| message)
    }

    fn ended(&mut self, no: u64, end: End) -> After {
        let Some(at) = self.runs.iter().position(|run| run.no == no) else {
            return After::Nothing;
        };
        let mut run = self.runs.remove(at);
        let here = matches!(self.shown, Some(Shown::Running(shown)) if shown == no);
        let admin = run.choice.as_ref().is_none_or(|c| c.found.admin);
        let mut said = outcome(&end, &run.name, &run.device, admin);
        if run.files_left {
            let left = t!("transfer_files_left", app = run.name);
            let words =
                said.map_or_else(|| left.to_string(), |(words, _)| format!("{words} {left}"));
            said = Some((words, true));
        }
        match (&end, run.choice.take()) {
            (End::Cancelled, _) if here && said.is_none() => self.shown = None,
            // The box asks for the file, as nothing has happened yet.
            (End::NeedsFile(_), Some(mut choice)) if here => {
                (choice.original, choice.why) = (None, said.map(|(words, _)| words));
                self.shown = Some(Shown::Choosing(no, choice));
            }
            _ => {
                if let Some((words, warns)) = said {
                    match here {
                        true => self.say(words, warns),
                        false => crate::remote::notice(&words),
                    }
                }
            }
        }
        // Only now: whatever stops Sidelight before this, it's told again at the next start.
        if let Some(data) = &self.data {
            transfer::told(data, &run.id, &end);
        }
        if !matches!(end, End::LinkEnded { .. } | End::NoLink { .. }) {
            self.over.push(run.id.clone());
        }
        match end {
            End::Done(settled) => After::Settled(tidy(self.data.clone(), run.id, settled)),
            End::LinkEnded { record, .. } => After::LinkEnded(record),
            _ => After::Nothing,
        }
    }
}

/// Asks the server for all the box needs.
async fn look(subject: Subject, link: Link) -> Result<Box<Found>, No> {
    let linked = link.read().ok_or(No::NoLink)?;
    let asked = futures::try_join!(
        api::about(&linked),
        api::devices(&linked),
        api::apps(&linked),
        api::work(&linked),
    );
    let ((me, capabilities), devices, apps, work) = asked.map_err(No::Server)?;
    Ok(Box::new(Found {
        subject,
        linked,
        admin: me.role == Role::Admin,
        capabilities,
        devices,
        apps,
        work,
    }))
}

/// What the box can offer for what was found, or why it can't.
fn offer(found: Box<Found>) -> Result<Choice, String> {
    let subject = &found.subject;
    if !found.capabilities.take_over {
        return Err(t!("transfer_old_server").into());
    }
    if !found.capabilities.install {
        let reason = found.capabilities.reason.as_deref().unwrap_or_default();
        return Err(match plain(reason, 300) {
            reason if reason.is_empty() => t!("server_why_not_allowed").into(),
            reason => reason,
        });
    }
    let fits = |device: &&Device| (device.platform == Platform::Tv) == subject.apple_tv;
    let devices: Vec<&Device> = found.devices.iter().filter(fits).collect();
    if devices.is_empty() {
        return Err(t!("transfer_no_device", device = subject.device).into());
    }
    if !subject.files.is_empty() {
        let what = files(subject);
        if !found.admin {
            return Err(t!("transfer_files_admin", what = what).into());
        }
        if found.linked.management().is_none() {
            return Err(t!("transfer_files_unlock", what = what).into());
        }
    }
    let there = subject.in_library(&found.apps);
    if let Some(app) = there {
        subject.options(app).map_err(|stop| stopped(&stop))?;
    }
    let original = match there {
        Some(app) => Some(Original::Library(app.clone())),
        // A user can still show which file in the library it is, by picking the same one.
        None if !found.admin && !subject.tweaked => return Err(t!("transfer_ask_admin").into()),
        None if found.admin && subject.has_place() => Some(Original::Place),
        None => None,
    };
    // Only suggested: the same name, or the only one. A person confirms it, and the server checks it.
    let named: Vec<_> = devices
        .iter()
        .filter(|d| d.name == subject.device)
        .collect();
    let device = match (&named[..], &devices[..]) {
        ([one], _) => Some(one.id.clone()),
        (_, [one]) => Some(one.id.clone()),
        _ => None,
    };
    let why = original.is_none().then(|| match subject.tweaked {
        true => t!("transfer_pick_tweaked").into(),
        false => t!("transfer_pick", version = subject.version.short).into(),
    });
    Ok(Choice {
        device,
        original,
        why,
        found,
    })
}

impl Choice {
    /// The server's devices of this kind.
    fn devices(&self) -> impl Iterator<Item = &Device> {
        let tv = self.found.subject.apple_tv;
        let devices = self.found.devices.iter();
        devices.filter(move |device| (device.platform == Platform::Tv) == tv)
    }

    /// Why the chosen device won't do.
    fn trouble(&self) -> Option<String> {
        let id = self.device.as_ref()?;
        let device = self.devices().find(|device| device.id == *id)?;
        let name = plain(&device.name, 60);
        if !device.ready {
            return Some(t!("server_why_not_ready", device = name).into());
        }
        let ours = &self.found.subject.original_id;
        let mut installations = self.found.work.installations.iter();
        installations
            .any(|held| held.device_id == *id && held.bundle_id == *ours)
            .then(|| t!("server_code_already_managed").into())
    }

    /// What to do on Transfer, once everything is chosen.
    fn plan(&self) -> Option<Plan> {
        let device = self
            .devices()
            .find(|d| Some(&d.id) == self.device.as_ref())?;
        if self.trouble().is_some() {
            return None;
        }
        Some(Plan {
            id: transfer::new_id(),
            subject: self.found.subject.clone(),
            device: (device.id.clone(), plain(&device.name, 60)),
            original: self.original.clone()?,
            admin: self.found.admin,
            upload_limit: self.found.capabilities.upload_limit_bytes,
        })
    }
}

/// The signing files it needs, in words.
fn files(subject: &Subject) -> String {
    let mut kinds: Vec<String> = Vec::new();
    for (kind, _) in &subject.files {
        let word = match kind {
            Kind::Icon => t!("transfer_file_icon"),
            Kind::Entitlements => t!("transfer_file_entitlements"),
            Kind::Tweak => t!("transfer_file_tweaks"),
        };
        if !kinds.contains(&word.to_string()) {
            kinds.push(word.into());
        }
    }
    kinds.join(", ")
}

fn none(no: &No) -> String {
    match no {
        No::NoLink | No::Server(Error::Ended(_)) => t!("transfer_link_ended").into(),
        No::Server(error) => trouble(error, true),
    }
}

/// Why this app can't be transferred: which of its options the server can't be given.
fn stopped(stop: &Stop) -> String {
    match stop {
        Stop::Gone => t!("transfer_stop_gone"),
        Stop::Mac => t!("transfer_stop_mac"),
        Stop::Unknown => t!("transfer_stop_unknown"),
        Stop::Certificate => t!("transfer_stop_certificate"),
        Stop::NotSigned => t!("transfer_stop_not_signed"),
        Stop::Key => t!("transfer_stop_key"),
        Stop::Icon => t!("transfer_stop_icon"),
        Stop::Profiles => t!("transfer_stop_profiles"),
        Stop::Name => t!("transfer_stop_name"),
        Stop::Version => t!("transfer_stop_version"),
        Stop::Addons => t!("transfer_stop_addons"),
        Stop::FileGone(name) => t!("transfer_stop_file", name = name),
    }
    .into()
}

/// The server has the app, and that can't be saved here yet.
fn unsaved(app: &str, why: &str) -> String {
    let why = why.trim_end_matches('.');
    t!("transfer_unsaved", app = app, error = why).into()
}

/// How a transfer ended, and whether that needs a look. `None` where there's nothing to say.
fn outcome(end: &End, app: &str, device: &str, admin: bool) -> Option<(String, bool)> {
    let still = |why: String| {
        let stays = t!("transfer_stays", app = app);
        (format!("{why} {stays}").trim().to_owned(), true)
    };
    let advice = |code: &Option<String>| advice(code.as_deref(), false, admin);
    Some(match end {
        End::Done(_) => (
            t!("transfer_done", app = app, device = device).into(),
            false,
        ),
        End::BothHave => (
            t!("transfer_both_have", app = app, device = device).into(),
            true,
        ),
        End::Cancelled | End::NoLink { told: true } => return None,
        End::NoLink { told: false } | End::LinkEnded { sent: true, .. } => (
            t!("transfer_no_link", app = app, device = device).into(),
            true,
        ),
        End::Stopped(stop) => still(stopped(stop)),
        End::NeedsFile(why) => {
            let why = match why {
                None => t!("transfer_file_gone"),
                Some(Unfit::NotAnApp) => t!("transfer_file_not_app"),
                Some(Unfit::OtherApp) => t!("transfer_file_other_app", app = app),
                Some(Unfit::OtherVersion(version)) => {
                    t!("transfer_file_other_version", version = version)
                }
                Some(Unfit::OtherFile) => t!("transfer_file_other_file"),
                Some(Unfit::Tweaks) => t!("transfer_file_no_tweaks"),
            };
            (why.into(), true)
        }
        End::AskAdmin => still(t!("transfer_ask_admin").into()),
        End::TooLarge(limit) => {
            let size = sidelight_utils::size_text(*limit);
            still(t!("server_import_large", size = size).into())
        }
        End::Busy => still(t!("transfer_busy", app = app).into()),
        End::Changed => still(t!("transfer_changed", app = app).into()),
        End::NotNoted => still(t!("transfer_not_noted").into()),
        End::AlreadyThere => still(t!("server_code_already_managed").into()),
        End::Refused(error) => still(trouble(error, admin)),
        End::Failed(code) => still(advice(code)),
        End::Uncertain(code) => {
            let maybe = t!("transfer_uncertain", app = app, device = device);
            let words = format!("{maybe} {}", advice(code));
            (words.trim().to_owned(), true)
        }
        End::Unconfirmed => (
            t!("transfer_unconfirmed", app = app, device = device).into(),
            true,
        ),
        End::NotRefreshed(why) => {
            let words = match why {
                Idle::Off => t!("transfer_not_refreshed", app = app).into(),
                Idle::Paused(None) => t!("transfer_paused", app = app).into(),
                Idle::Paused(code) => {
                    format!("{} {}", t!("transfer_paused", app = app), advice(code))
                }
                Idle::Replaced => t!("transfer_replaced", app = app, device = device).into(),
            };
            (words, true)
        }
        End::LinkEnded { sent: false, .. } => still(t!("transfer_link_ended").into()),
    })
}
