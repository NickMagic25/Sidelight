//! The Server page: the self-hosted server this app is linked to, and what its web page does every day. Its words and
//! its care about lost answers follow the web page's (sidelight-web's app.js).
//!
//! The state outlives the page, as management stays unlocked and an import goes on while another page shows. Nothing
//! is asked of the server unless the page shows (`shown`), apart from what a person started here.
mod asking;
mod icons;
mod library;
mod manage;
mod preview;
mod view;
mod words;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use iced::Task;
use rust_i18n::t;

use crate::background::{self, Threads};
use crate::enrollment::Private;
use crate::server::api::{
    self, Action, App, Capabilities, Device, Installation, Job, Me, Order, Role, Status, Work,
};
use crate::server::handshake::{self, Proof};
use crate::server::request::{Outgoing, Sent};
use crate::server::vault::Vault;
use crate::server::{Access, Error, Linked, Management, Mode, Origin, Record};

#[cfg(test)]
use asking::Question;
pub use asking::{Dialog, InstallBox};
pub(super) use words::{advice, trouble};

/// The page's scroll area.
pub const SCROLL: &str = "server";
/// How often to look: while something happens, and otherwise, as the web page does.
const EAGER: Duration = Duration::from_secs(2);
const EASY: Duration = Duration::from_secs(60);
/// Looks before an order nobody confirmed is taken for one that never started.
const LOOKS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Installed,
    Library,
    Activity,
    Link,
}

/// Everything one look brings. The library comes with only some of them.
#[derive(Debug, Clone)]
pub struct Fleet {
    pub me: Me,
    pub capabilities: Capabilities,
    pub devices: Vec<Device>,
    pub work: Work,
    pub apps: Option<Vec<App>>,
}

/// How an import went.
#[derive(Debug, Clone)]
pub enum Imported {
    Done(Result<App, Error>),
    /// Cancelled here. The server may have all of it already.
    Stopped {
        all_sent: bool,
    },
}

/// Replies carry the `turn` or `attempt` they were asked in, so one for another link, or after a cancel, is left out.
#[derive(Debug, Clone)]
pub enum Message {
    Tab(Tab),
    Menu(Option<(String, String)>),
    /// The line at the top closed.
    NoteRead,
    /// Look again now.
    Reload,
    /// Time for the next look, if this is still the one planned.
    Tick(u64),

    Address(Private),
    Token(Private),
    /// The address given: ask how the server signs people in, then link.
    Next,
    Looked(u64, Origin, Result<Mode, Error>),
    /// Another address, after the owner token was asked for.
    OtherAddress,
    Linked(u64, Result<Linked, Error>),
    /// The saved token read: none if this computer no longer has it.
    Read(u64, Result<Option<Private>, ()>),
    /// Stop waiting for the browser.
    Cancel,
    /// Ended on the server (or why not), and forgotten here (or not).
    Unlinked(u64, Result<(), Error>, bool),

    Unlock,
    Unlocked(u64, Result<Management, Error>),
    Lock,

    Fleet(u64, u64, Result<Box<Fleet>, Error>),
    /// Some of the apps' icons, by the copy they belong to.
    Icons(u64, Vec<(String, icons::Fetched)>),

    /// Open the box to install an app from the library, by its ID.
    Choose(String),
    /// In that box: another version, its menu, a device, and whether the server refreshes it.
    Version(String),
    Versions(bool),
    On(String),
    Auto(bool),
    /// Refresh or change an app on a device. Asks first where it matters.
    Go(Action, String, String),
    /// The install box's button, with the box's number and what it said it would do.
    Install(u64, Action, String, String),
    /// Install over an app this server didn't put there, after the server stopped to ask (by the operation's ID).
    Replace(String),
    AutoRefresh(String, String, bool),
    StopManaging(String, String),
    Unlink,
    CloseDialog,
    /// Yes to the question shown.
    Yes,
    Ordered(u64, Result<Job, Error>),
    Changed(u64, String, Result<(), Error>),

    Import,
    /// The file for the library, chosen while the link with this number was there.
    Picked(u64, Option<PathBuf>),
    Sending(u64, Option<Sent>),
    Imported(u64, Imported),
    CancelImport,

    /// The management screens (`manage`).
    Manage(manage::Message),
}

/// What a person waits for that isn't an app's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Busy {
    /// Asking the server how it signs people in.
    Looking,
    /// Waiting for a yes in the browser, or for the token to be taken.
    Linking,
    /// Reading the saved link from the keychain.
    Reading,
    Unlocking,
    Unlinking,
}

/// An order this app sent and the server hasn't listed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Phase {
    Sending,
    /// No answer: it may start, or have started.
    Unsure(u32),
    /// Looked for and not found.
    Quiet,
}

#[derive(Debug, Clone)]
pub(super) struct Starting {
    order: Order,
    bundle: String,
    known: HashSet<String>,
    /// The stretch of management it was sent in (`stretch`).
    stretch: u64,
    phase: Phase,
}

pub(super) struct Sending {
    name: String,
    sent: Option<Sent>,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(super) struct Form {
    address: Private,
    token: Private,
    /// The server that asked for its owner token.
    asked: Option<Origin>,
    refusal: Option<String>,
}

/// A line at the top of the page: what just happened, amber when it needs a look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    words: String,
    warns: bool,
}

pub struct Server {
    vault: Vault,
    /// A preview's: nothing is asked of any server or keychain.
    fake: bool,
    record: Option<Record>,
    linked: Option<Linked>,
    /// Counts links: an answer from another one is left out.
    turn: u64,
    /// Counts the waits a person can cancel (linking, unlocking, reading): only the latest one's answer counts.
    attempt: u64,
    tab: Tab,
    form: Form,
    busy: Option<Busy>,
    cancel: Option<oneshot::Sender<()>>,
    note: Option<Note>,
    menu: Option<(String, String)>,
    dialog: Option<Dialog>,
    /// Numbers the install boxes, so a click that comes late doesn't count for another one.
    boxes: u64,
    /// The app being transferred to the server just now, for the question before unlinking.
    pub transferring: Option<String>,

    fleet: Option<Fleet>,
    icons: icons::Icons,
    /// Why the last look failed, over what the one before it brought.
    problem: Option<String>,
    misses: u32,
    /// The latest look: an earlier one's answer is out of date.
    look: u64,
    shown: bool,
    starting: Option<Starting>,
    /// A switch or a removal on its way.
    changing: bool,
    import: Option<Sending>,
    manage: manage::Manage,
}

fn ask<F>(
    work: impl FnOnce() -> F + Send + 'static,
    done: impl Fn(F::Output) -> Message + Send + 'static,
) -> Task<Message>
where
    F: Future + 'static,
    F::Output: Send + 'static,
{
    background::task(Threads::One, work, done)
}

/// `work`, unless the person stops it first.
async fn or_cancelled<T>(
    work: impl Future<Output = T>,
    cancelled: oneshot::Receiver<()>,
) -> Option<T> {
    tokio::select! {
        biased;
        done = work => Some(done),
        _ = cancelled => None,
    }
}

impl Server {
    /// Whether there's a link, read from its small file. The keychain isn't opened until the page is.
    pub fn new(vault: Vault) -> Self {
        Self {
            record: vault.record(),
            vault,
            fake: false,
            linked: None,
            turn: 0,
            attempt: 0,
            tab: Tab::default(),
            form: Form::default(),
            busy: None,
            cancel: None,
            note: None,
            menu: None,
            dialog: None,
            boxes: 0,
            transferring: None,
            fleet: None,
            icons: icons::Icons::default(),
            problem: None,
            misses: 0,
            look: 0,
            shown: false,
            starting: None,
            changing: false,
            import: None,
            manage: manage::Manage::default(),
        }
    }

    /// This computer is linked to a server: the main page shows the way to it.
    pub fn has_link(&self) -> bool {
        self.record.is_some()
    }

    pub fn record(&self) -> Option<&Record> {
        self.record.as_ref()
    }

    /// The link for a transfer, which goes on whatever page shows.
    pub fn for_transfer(&self) -> super::transfer::Link {
        super::transfer::Link {
            linked: self.linked.clone(),
            vault: self.vault.clone(),
        }
    }

    /// A transfer heard that the server no longer knows `link`. `None` if that isn't the link there is now.
    pub fn link_ended(&mut self, link: &Record) -> Option<Task<Message>> {
        let ours = self.record.as_ref().is_some_and(|now| now.is(link));
        ours.then(|| self.ended())
    }

    pub fn has_dialog(&self) -> bool {
        self.dialog.is_some()
    }

    /// The page opens: the link is read if it wasn't yet, and the server looked at.
    pub fn open(&mut self) -> Task<Message> {
        self.shown = true;
        self.menu = None;
        self.dialog = None;
        if self.linked.is_some() {
            return self.look(true);
        }
        self.read()
    }

    /// The page is left. Looking stops, and what a person started goes on.
    pub fn close(&mut self) {
        self.shown = false;
        self.menu = None;
        self.dialog = None;
        self.form.token = Private::default();
        self.leave_area();
    }

    fn read(&mut self) -> Task<Message> {
        let Some(record) = self
            .record
            .clone()
            .filter(|_| self.busy.is_none() && !self.fake)
        else {
            return Task::none();
        };
        self.busy = Some(Busy::Reading);
        let (attempt, vault) = (self.new_attempt(), self.vault.clone());
        ask(
            move || async move {
                vault.token(&record.origin).map_err(|error| {
                    log::warn!("The server's link couldn't be read: {error}");
                })
            },
            move |token| Message::Read(attempt, token),
        )
    }

    fn new_attempt(&mut self) -> u64 {
        self.attempt += 1;
        self.attempt
    }

    /// Stops the wait there is: its answer, if one still comes, is left out.
    fn stop_waiting(&mut self) {
        (self.busy, self.cancel) = (None, None);
        self.new_attempt();
    }

    fn say(&mut self, words: impl Into<String>, warns: bool) {
        self.note = Some(Note {
            words: words.into(),
            warns,
        });
    }

    fn is_admin(&self) -> bool {
        self.fleet
            .as_ref()
            .is_some_and(|fleet| fleet.me.role == Role::Admin)
    }

    fn apps(&self) -> &[App] {
        let apps = self.fleet.as_ref().and_then(|fleet| fleet.apps.as_deref());
        apps.unwrap_or_default()
    }

    fn app(&self, id: &str) -> Option<&App> {
        self.apps().iter().find(|app| app.id == id)
    }

    fn devices(&self) -> &[Device] {
        self.fleet
            .as_ref()
            .map_or(&[], |fleet| fleet.devices.as_slice())
    }

    fn device(&self, id: &str) -> Option<&Device> {
        self.devices().iter().find(|device| device.id == id)
    }

    fn installations(&self) -> &[Installation] {
        let work = self.fleet.as_ref().map(|fleet| &fleet.work);
        work.map_or(&[], |work| work.installations.as_slice())
    }

    fn operations(&self) -> &[Job] {
        let work = self.fleet.as_ref().map(|fleet| &fleet.work);
        work.map_or(&[], |work| work.operations.as_slice())
    }

    /// The same app, any version of it, on a device.
    fn installation(&self, bundle: &str, device: &str) -> Option<&Installation> {
        self.installations()
            .iter()
            .find(|held| held.bundle_id == bundle && held.device_id == device)
    }

    /// The latest thing asked for an app on a device.
    fn last(&self, bundle: &str, device: &str) -> Option<&Job> {
        self.operations()
            .iter()
            .filter(|job| {
                job.bundle_id == bundle && job.device_id == device && job.action != Action::Export
            })
            .max_by_key(|job| job.created_at)
    }

    /// The server does one thing at a time, so nothing more is sent meanwhile.
    fn waits(&self) -> bool {
        self.changing
            || self.operations().iter().any(Job::active)
            || self
                .starting
                .as_ref()
                .is_some_and(|starting| starting.phase != Phase::Quiet)
    }

    /// Asks the server for everything, `whole` with the library too. An earlier look's answer no longer counts.
    fn look(&mut self, whole: bool) -> Task<Message> {
        self.look += 1;
        let Some(linked) = self.linked.clone().filter(|_| self.shown && !self.fake) else {
            return Task::none();
        };
        let (turn, look) = (self.turn, self.look);
        let whole = whole || self.fleet.as_ref().is_none_or(|fleet| fleet.apps.is_none());
        ask(
            move || async move {
                let apps = async {
                    match whole {
                        true => api::apps(&linked).await.map(Some),
                        false => Ok(None),
                    }
                };
                let ((me, capabilities), devices, work, apps) = futures::try_join!(
                    api::about(&linked),
                    api::devices(&linked),
                    api::work(&linked),
                    apps
                )?;
                Ok(Box::new(Fleet {
                    me,
                    capabilities,
                    devices,
                    work,
                    apps,
                }))
            },
            move |fleet| Message::Fleet(turn, look, fleet),
        )
    }

    /// How long until the next look.
    fn pause(&self) -> Duration {
        if self.misses > 0 {
            return Duration::from_secs(2 << self.misses.min(5)).min(EASY);
        }
        let unsure = matches!(&self.starting, Some(starting) if starting.phase != Phase::Quiet);
        match unsure || self.operations().iter().any(Job::active) {
            true => EAGER,
            false => EASY,
        }
    }

    fn plan(&self) -> Task<Message> {
        if !self.shown || self.fake {
            return Task::none();
        }
        let (look, pause) = (self.look, self.pause());
        ask(
            move || tokio::time::sleep(pause),
            move |()| Message::Tick(look),
        )
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tab(tab) => {
                self.leave_area();
                self.tab = tab;
                self.menu = None;
            }
            Message::Menu(menu) => self.menu = menu,
            Message::NoteRead => self.note = None,
            Message::Reload => {
                self.problem = None;
                return match self.linked {
                    Some(_) => self.look(true),
                    None => self.read(),
                };
            }
            // The slow looks bring the library too.
            Message::Tick(look) if look == self.look && self.shown => {
                let whole = self.pause() == EASY;
                return self.look(whole);
            }
            Message::Tick(_) => {}
            Message::Fleet(turn, look, fleet) => {
                if turn == self.turn && look == self.look {
                    return self.looked(fleet);
                }
            }
            Message::Icons(turn, fetched) if turn == self.turn => return self.got_icons(fetched),
            Message::Icons(..) => {}

            Message::Address(address) => {
                self.form.address = address;
                self.form.refusal = None;
            }
            Message::Token(token) => match &mut self.dialog {
                Some(Dialog::Unlock(typed, refusal)) => (*typed, *refusal) = (token, None),
                _ => (self.form.token, self.form.refusal) = (token, None),
            },
            Message::OtherAddress => {
                self.form.asked = None;
                self.form.token = Private::default();
                self.form.refusal = None;
            }
            Message::Next => return self.next(),
            Message::Looked(attempt, origin, mode) if attempt == self.attempt => {
                self.busy = None;
                match mode {
                    Ok(Mode::Oidc) => return self.link(origin, None),
                    Ok(Mode::Token) => self.form.asked = Some(origin),
                    Err(error) => self.form.refusal = Some(words::trouble(&error, false)),
                }
            }
            Message::Linked(attempt, linked) if attempt == self.attempt => {
                (self.busy, self.cancel) = (None, None);
                self.form.token = Private::default();
                match linked {
                    Ok(linked) => {
                        self.form = Form::default();
                        self.note = None;
                        self.use_link(linked);
                        self.tab = Tab::default();
                        return self.look(true);
                    }
                    Err(error) => self.form.refusal = Some(words::link_trouble(&error)),
                }
            }
            Message::Read(attempt, token) if attempt == self.attempt => {
                self.busy = None;
                match (token, self.record.clone()) {
                    (Ok(Some(token)), Some(record)) => {
                        self.use_link(Linked::new(record, token));
                        return self.look(true);
                    }
                    (Ok(None), _) => return self.ended(),
                    (Err(()), _) => self.problem = Some(t!("server_vault_read").into()),
                    (Ok(Some(_)), None) => {}
                }
            }
            Message::Cancel => self.stop_waiting(),
            Message::Unlinked(attempt, there, here) if attempt == self.attempt => {
                self.busy = None;
                if !here {
                    self.say(t!("server_vault_forget"), true);
                    return Task::none();
                }
                let name = self.host();
                self.forget();
                match there {
                    Ok(()) => self.say(t!("server_unlinked", server = name), false),
                    Err(_) => self.say(t!("server_unlinked_here", server = name), true),
                }
            }
            // Cancelled a moment too late: nobody owns that link, so it ends again.
            Message::Linked(_, Ok(linked)) if !self.fake => {
                let vault = self.vault.clone();
                return background::task(
                    Threads::One,
                    move || async move { handshake::disown(&linked, &vault).await },
                    |()| Message::Menu(None),
                );
            }
            Message::Looked(..)
            | Message::Linked(..)
            | Message::Read(..)
            | Message::Unlinked(..) => {}

            Message::Unlock => return self.unlock(),
            Message::Unlocked(attempt, management) if attempt == self.attempt => {
                (self.busy, self.cancel) = (None, None);
                match management {
                    Ok(management) => {
                        if let Some(linked) = &mut self.linked {
                            linked.unlock(management);
                        }
                        self.dialog.take_if(|d| matches!(d, Dialog::Unlock(..)));
                        self.note = None;
                        return Task::batch([self.management_began(), self.look(false)]);
                    }
                    Err(Error::Ended(Access::Everyday)) => return self.ended(),
                    Err(error) => {
                        let said = words::link_trouble(&error);
                        match &mut self.dialog {
                            Some(Dialog::Unlock(typed, refusal)) => {
                                (*typed, *refusal) = (Private::default(), Some(said));
                            }
                            _ => self.say(said, true),
                        }
                    }
                }
                return self.look(false);
            }
            Message::Unlocked(..) => {}
            Message::Lock => return self.lock(),
            Message::Manage(message) => return self.on_manage(message),

            Message::Ordered(turn, job) => {
                if turn == self.turn {
                    return self.ordered(job);
                }
            }
            Message::Changed(turn, name, done) => {
                if turn != self.turn {
                    return Task::none();
                }
                self.changing = false;
                match done {
                    Ok(()) => {}
                    Err(Error::Ended(_)) => return self.ended(),
                    Err(Error::Unknown) => self.say(t!("server_change_unsure", app = name), true),
                    Err(error) => {
                        let said = self.refusal(&error);
                        self.say(said, true);
                    }
                }
                return self.look(false);
            }

            Message::Import => {
                if self.import.is_none() && self.is_admin() && !self.fake {
                    let turn = self.turn;
                    return Task::perform(super::general::pick_file(), move |file| {
                        Message::Picked(turn, file)
                    });
                }
            }
            Message::Picked(turn, file) => {
                // The link or the person's role may be another by now.
                let still = turn == self.turn && self.is_admin();
                if let Some(file) = file.filter(|_| still) {
                    return self.import(file);
                }
            }
            Message::Sending(turn, sent) => {
                if turn == self.turn
                    && let Some(import) = &mut self.import
                {
                    import.sent = sent.or(import.sent.take());
                }
            }
            Message::CancelImport => {
                if let Some(import) = &mut self.import {
                    import.cancel = None;
                }
            }
            Message::Imported(turn, imported) => {
                if turn == self.turn {
                    return self.imported(imported);
                }
            }

            message => return self.asked(message),
        }
        Task::none()
    }

    fn host(&self) -> String {
        self.record
            .as_ref()
            .map(|record| record.origin.host().to_owned())
            .unwrap_or_default()
    }

    fn use_link(&mut self, linked: Linked) {
        self.record = Some(linked.record.clone());
        self.linked = Some(linked);
        self.turn += 1;
    }

    /// Leaves nothing of the link here in memory: its tokens, what it showed, and any wait on it.
    fn forget(&mut self) {
        self.stop_waiting();
        self.turn += 1;
        (self.record, self.linked, self.fleet, self.problem) = (None, None, None, None);
        (self.starting, self.import, self.dialog, self.menu) = (None, None, None, None);
        (self.changing, self.misses) = (false, 0);
        self.icons = icons::Icons::default();
        self.manage = manage::Manage::default();
    }

    /// The server no longer knows the link: its token is forgotten here, and the address stays typed for a new one.
    fn ended(&mut self) -> Task<Message> {
        let Some(record) = self.record.clone() else {
            return Task::none();
        };
        self.forget();
        self.form = Form {
            address: record.origin.text().into(),
            ..Form::default()
        };
        self.say(t!("server_ended", server = record.origin.host()), true);
        if self.fake {
            return Task::none();
        }
        let vault = self.vault.clone();
        background::task(
            Threads::One,
            move || async move {
                if let Err(error) = vault.forget(&record) {
                    log::warn!("The ended link couldn't be removed: {error}");
                }
            },
            |()| Message::Menu(None),
        )
    }

    fn next(&mut self) -> Task<Message> {
        if self.busy.is_some() || self.fake {
            return Task::none();
        }
        self.form.refusal = None;
        if let Some(origin) = self.form.asked.clone() {
            let token = std::mem::take(&mut self.form.token);
            return self.link(origin, Some(token));
        }
        let Some(origin) = Origin::parse(&self.form.address.0) else {
            self.form.refusal = Some(words::trouble(&Error::Address, false));
            return Task::none();
        };
        self.busy = Some(Busy::Looking);
        let attempt = self.new_attempt();
        ask(
            move || async move {
                let mode = handshake::look(&origin).await;
                (origin, mode)
            },
            move |(origin, mode)| Message::Looked(attempt, origin, mode),
        )
    }

    /// Links through the browser, or with the owner token.
    fn link(&mut self, origin: Origin, token: Option<Private>) -> Task<Message> {
        self.busy = Some(Busy::Linking);
        let attempt = self.new_attempt();
        let (cancel, cancelled) = oneshot::channel();
        self.cancel = Some(cancel);
        let vault = self.vault.clone();
        ask(
            move || async move {
                let name = crate::remote::computer_name();
                handshake::link(origin, &name, proof(token), &vault, cancelled).await
            },
            // Cancelled: the turn has moved on, so this one says nothing.
            move |linked| Message::Linked(attempt, linked),
        )
    }

    /// Asks in the browser, or for the owner token first.
    fn unlock(&mut self) -> Task<Message> {
        let Some(linked) = self.linked.clone().filter(|_| self.busy.is_none()) else {
            return Task::none();
        };
        let token = match (linked.record.mode, &mut self.dialog) {
            (Mode::Oidc, _) => None,
            (Mode::Token, Some(Dialog::Unlock(typed, _))) => Some(typed.clone()),
            (Mode::Token, _) => {
                self.dialog = Some(Dialog::Unlock(Private::default(), None));
                return Task::none();
            }
        };
        if self.fake {
            return Task::none();
        }
        self.busy = Some(Busy::Unlocking);
        self.note = None;
        let attempt = self.new_attempt();
        let (cancel, cancelled) = oneshot::channel();
        self.cancel = Some(cancel);
        let locked = self.locked_there();
        ask(
            move || async move {
                let work = async {
                    locked.await;
                    handshake::manage(&linked, proof(token)).await
                };
                or_cancelled(work, cancelled).await
            },
            move |got| Message::Unlocked(attempt, got.unwrap_or(Err(Error::Denied))),
        )
    }

    /// Ends the link on the server, then forgets it here whatever the server said.
    fn unlink(&mut self) -> Task<Message> {
        let Some(record) = self.record.clone().filter(|_| !self.fake) else {
            return Task::none();
        };
        self.busy = Some(Busy::Unlinking);
        self.cancel = None;
        let attempt = self.new_attempt();
        let (vault, linked) = (self.vault.clone(), self.linked.clone());
        ask(
            move || async move {
                let there = match &linked {
                    Some(linked) => api::unlink(linked).await,
                    None => Err(Error::Vault),
                };
                let here = vault.forget(&record);
                if let Err(error) = &here {
                    log::warn!("The link couldn't be removed: {error}");
                }
                (there, here.is_ok())
            },
            move |(there, here)| Message::Unlinked(attempt, there, here),
        )
    }

    fn looked(&mut self, fleet: Result<Box<Fleet>, Error>) -> Task<Message> {
        match fleet {
            Err(Error::Ended(_)) => return self.ended(),
            Err(error) => {
                self.misses += 1;
                self.problem = Some(words::trouble(&error, self.is_admin()));
            }
            Ok(mut fleet) => {
                (self.misses, self.problem) = (0, None);
                let was_admin = self.is_admin();
                let watched: HashSet<String> = self
                    .operations()
                    .iter()
                    .filter(|job| job.active())
                    .map(|job| job.id.clone())
                    .collect();
                if fleet.apps.is_some() {
                    self.icons.renew();
                } else {
                    fleet.apps = self.fleet.take().and_then(|before| before.apps);
                }
                self.fleet = Some(*fleet);
                self.settle_drafts();
                let found = self.find_started();
                let over = self
                    .operations()
                    .iter()
                    .find(|job| {
                        !job.active()
                            && (watched.contains(&job.id) || found.as_ref() == Some(&job.id))
                    })
                    .cloned();
                if let Some(job) = over {
                    self.say(self.outcome(&job), job.status != Status::Succeeded);
                }
                if was_admin && !self.is_admin() {
                    self.no_longer_admin();
                }
                return Task::batch([self.plan(), self.fetch_icons()]);
            }
        }
        self.plan()
    }

    /// Looks for the order nobody confirmed among what the server lists now.
    fn find_started(&mut self) -> Option<String> {
        let starting = self
            .starting
            .as_ref()
            .filter(|starting| starting.phase != Phase::Sending)?;
        let (order, quiet) = (&starting.order, starting.phase == Phase::Quiet);
        let found = self
            .operations()
            .iter()
            .find(|job| {
                !starting.known.contains(&job.id)
                    && job.bundle_id == starting.bundle
                    && job.device_id == order.device_id
                    && (quiet || (job.action == order.action && job.app_id == order.app_id))
            })
            .map(|job| job.id.clone());
        match (&found, &mut self.starting) {
            (Some(_), starting) => *starting = None,
            (None, Some(starting)) => {
                if let Phase::Unsure(looks) = &mut starting.phase {
                    *looks += 1;
                    if *looks >= LOOKS {
                        starting.phase = Phase::Quiet;
                    }
                }
            }
            (None, None) => {}
        }
        found
    }

    /// Sends an order once. If its answer is lost, the server's list says what became of it.
    fn send(&mut self, order: Order) -> Task<Message> {
        let Some(linked) = self.linked.clone().filter(|_| !self.waits()) else {
            return Task::none();
        };
        let bundle = match self.app(&order.app_id) {
            Some(app) => app.bundle_id.clone(),
            None => {
                let held = self.installations().iter();
                let mut held = held.filter(|held| held.app_id == order.app_id);
                held.next()
                    .map(|held| held.bundle_id.clone())
                    .unwrap_or_default()
            }
        };
        self.note = None;
        self.starting = Some(Starting {
            known: self.operations().iter().map(|job| job.id.clone()).collect(),
            order: order.clone(),
            bundle,
            stretch: self.stretch(),
            phase: Phase::Sending,
        });
        if self.fake {
            return Task::none();
        }
        let turn = self.turn;
        ask(
            move || async move { api::order(&linked, &order).await },
            move |job| Message::Ordered(turn, job),
        )
    }

    fn ordered(&mut self, job: Result<Job, Error>) -> Task<Message> {
        match job {
            Ok(job) => {
                self.starting = None;
                if let Some(fleet) = &mut self.fleet {
                    let jobs = &mut fleet.work.operations;
                    jobs.retain(|listed| listed.id != job.id);
                    jobs.push(job);
                }
            }
            Err(Error::Unknown) => {
                if let Some(starting) = &mut self.starting {
                    starting.phase = Phase::Unsure(0);
                }
            }
            Err(Error::Ended(Access::Everyday)) => return self.ended(),
            Err(error) => {
                let sent = self.starting.take();
                if error == Error::Ended(Access::Management)
                    && sent.is_none_or(|sent| sent.stretch == self.stretch())
                {
                    self.lock_here();
                }
                let said = self.refusal(&error);
                self.say(said, true);
            }
        }
        self.look(false)
    }

    fn change(&mut self, app: &str, device: &str, auto_refresh: Option<bool>) -> Task<Message> {
        let Some(linked) = self.linked.clone().filter(|_| !self.waits() && !self.fake) else {
            return Task::none();
        };
        (self.changing, self.note) = (true, None);
        let name = self.app_name(app, "");
        let (turn, app, device) = (self.turn, app.to_owned(), device.to_owned());
        ask(
            move || async move {
                match auto_refresh {
                    Some(on) => api::auto_refresh(&linked, &app, &device, on).await,
                    None => api::stop_managing(&linked, &app, &device).await,
                }
            },
            move |done| Message::Changed(turn, name.clone(), done),
        )
    }

    fn import(&mut self, file: PathBuf) -> Task<Message> {
        let Some(linked) = self.linked.clone().filter(|_| self.import.is_none()) else {
            return Task::none();
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let name = crate::server::plain(&name, 80);
        let limit = self
            .fleet
            .as_ref()
            .map_or(0, |fleet| fleet.capabilities.upload_limit_bytes);
        if let Some(refusal) = words::unfit(&file, limit) {
            self.say(format!("{name}: {refusal}"), true);
            return Task::none();
        }
        self.note = None;
        let (cancel, cancelled) = oneshot::channel();
        self.import = Some(Sending {
            name,
            sent: None,
            cancel: Some(cancel),
        });
        let turn = self.turn;
        let (tell, told) = mpsc::unbounded();
        drop(background::run(Threads::One, move || async move {
            let progress = |sent| {
                let _ = tell.unbounded_send(Message::Sending(turn, sent));
            };
            let imported = upload(&linked, &file, cancelled, progress).await;
            let _ = tell.unbounded_send(Message::Imported(turn, imported));
        }));
        Task::run(told, |message| message)
    }

    fn imported(&mut self, imported: Imported) -> Task<Message> {
        let Some(import) = self.import.take() else {
            return Task::none();
        };
        let name = import.name;
        match imported {
            Imported::Done(Ok(app)) => {
                let said = t!(
                    "server_import_done",
                    app = words::plain_name(&app.name),
                    version = words::version(&app)
                );
                self.say(said, false);
            }
            Imported::Done(Err(Error::Ended(_))) => return self.ended(),
            Imported::Done(Err(Error::Unknown)) | Imported::Stopped { all_sent: true } => {
                self.say(t!("server_import_unsure", name = name), true);
            }
            Imported::Stopped { all_sent: false } => {}
            Imported::Done(Err(error)) => match error.code() {
                Some("duplicate") => self.say(t!("server_import_duplicate", name = name), false),
                _ => {
                    let why = words::import_trouble(&error, self.is_admin());
                    self.say(t!("server_import_failed", name = name, error = why), true);
                }
            },
        }
        self.look(true)
    }

    /// Why something asked for wasn't done.
    fn refusal(&self, error: &Error) -> String {
        words::trouble(error, self.is_admin())
    }

    /// An app by its ID in the library, or what else is known of one that has gone from there.
    fn app_name(&self, id: &str, bundle: &str) -> String {
        match self.app(id) {
            Some(app) => words::plain_name(&app.name),
            None if !bundle.is_empty() => words::plain_name(bundle),
            None => match self.installations().iter().find(|held| held.app_id == id) {
                Some(held) => words::plain_name(&held.bundle_id),
                None => t!("server_an_app").into(),
            },
        }
    }

    fn device_name(&self, id: &str) -> String {
        match self.device(id) {
            Some(device) => words::plain_name(&device.name),
            None => t!("server_the_device").into(),
        }
    }

    /// How a finished job went, and what to do about it.
    fn outcome(&self, job: &Job) -> String {
        let app = self.app_name(&job.app_id, &job.bundle_id);
        let device = self.device_name(&job.device_id);
        let advice = |code: Option<&str>| words::advice(code, job.automatic, self.is_admin());
        match job.status {
            Status::Succeeded => words::done(job.action, &app, &device),
            Status::Uncertain => {
                let maybe = words::maybe(job.action, &app, &device);
                match job.code.as_deref().map(|code| advice(Some(code))) {
                    Some(why) if !why.is_empty() => format!("{maybe} {why}"),
                    _ => maybe,
                }
            }
            _ => {
                let failed = words::failed(job.action, &app, &device);
                format!("{failed} {}", advice(job.code.as_deref()))
                    .trim()
                    .to_owned()
            }
        }
    }
}

fn proof(token: Option<Private>) -> Proof<impl FnOnce(&str) -> bool> {
    match token {
        Some(token) => Proof::OwnerToken(token),
        None => Proof::Browser(|page: &str| super::general::open_page(page)),
    }
}

/// Sends `file`, saying how far it is four times a second, until it's done or cancelled.
async fn upload(
    linked: &Linked,
    file: &std::path::Path,
    mut cancelled: oneshot::Receiver<()>,
    tell: impl Fn(Option<Sent>),
) -> Imported {
    let body = match Outgoing::file(file).await {
        Ok(body) => body,
        Err(error) => return Imported::Done(Err(error)),
    };
    let sent = body.sent();
    tell(Some(sent.clone()));
    let mut sending = std::pin::pin!(api::import(linked, body));
    loop {
        tokio::select! {
            biased;
            done = &mut sending => return Imported::Done(done),
            _ = &mut cancelled => return Imported::Stopped { all_sent: sent.all() },
            () = tokio::time::sleep(Duration::from_millis(250)) => tell(None),
        }
    }
}
