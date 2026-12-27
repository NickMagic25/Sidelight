//! The management screens: the parts of the server's web page that need more than the link. Each area has its own file.
//! They behave as the web page does, and say what it says (sidelight-web's account.js, people.js, assets.js, sources.js,
//! devices.js, setup.js, tv.js, inventory.js and linked.js).
//!
//! What's read or typed lasts until its area is left, and secrets go sooner: once sent, and when management locks. A
//! change goes on when its area is left, and what came of it shows at the top of the Server page.
mod accounts;
mod devices;
mod exports;
mod files;
mod library;
mod links;
mod options;
mod people;
mod preview;
mod setup;
mod sources;
mod tv;
mod tv_file;
mod usb;

#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod signing_tests;
#[cfg(test)]
mod stretch_tests;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Column, column, container, row};
use iced::{Color, Element, Task};
use rust_i18n::t;

use self::devices::Held;
use super::asking::{Dialog, Question, Then};
use super::view::{banner, boxed, dim};
use super::{Access, Busy, Error, Linked, Mode, Role, Server, Tab, words as say};
use crate::appearance::{self, INTER_SEMIBOLD, Look, Symbol};
use crate::background::{self, Threads};
use crate::screen::parts::{self, setting, small, words};
use crate::server::manage as ask;

/// How long the server gets to let go of what it holds, and then to end management, when it's locked here.
const LETTING_GO: Duration = Duration::from_secs(5);
const LOCKING: Duration = Duration::from_secs(10);
/// How often the clock is looked at for the end of management's hour.
const CLOCK: Duration = Duration::from_secs(5);

/// One screen. A device's is by its ID, and an app's by its bundle ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Area {
    Accounts,
    People,
    Files,
    Sources,
    Links,
    AddDevice,
    Device(String),
    App(String),
    /// The signing options of an install or a signed file.
    Options,
}

/// Lets the server drop a sign-in that waits for its code and the setup steps begun here, also one whose start it hasn't
/// answered yet.
async fn let_go(linked: &Linked, challenge: Option<String>, held: Vec<(String, Held)>) {
    if let Some(challenge) = challenge {
        ask::cancel_sign_in(linked, &challenge).await;
    }
    let steps = held.into_iter().map(|(device, held)| async move {
        match held {
            Held::Step(begun) => {
                if let Some(id) = begun.id().await {
                    let cancel = ask::AskSetup::Cancel(id);
                    let _ = ask::setup(linked, &device, &cancel).await;
                }
            }
            Held::Tv(begun) => {
                if let Some(id) = begun.id().await {
                    let _ = ask::cancel_tv(linked, &device, &id).await;
                }
            }
        }
    });
    futures::future::join_all(steps).await;
}

impl Area {
    /// Only an admin has it. The options of a signed file are too, but those of an install aren't.
    fn for_admins(&self) -> bool {
        matches!(
            self,
            Self::Accounts | Self::People | Self::Files | Self::Sources | Self::App(_)
        )
    }
}

/// What needs a yes first. Nothing here is sent any other way, and each yes sends it once.
#[derive(Debug, Clone, PartialEq)]
pub enum Sure {
    SignOut(String),
    /// An account, and the ID of one of its certificates.
    Revoke(String, String),
    EndSessions(String),
    RemovePerson(String),
    DeleteFile(String),
    /// A source goes on to update a device by itself.
    UpdateDevice(String, String),
    StopFollowing(String),
    /// A device, and the person who gets it.
    Give(String, String),
    RemoveDevice(String),
    PairUsb(String),
    /// A device, and the UDID of the Apple TV here whose pairing it gets.
    CopyTv(String, String),
    DeleteApp(String),
    RemoveLink(String),
}

impl Sure {
    /// Only an admin may do it.
    fn for_admins(&self) -> bool {
        match self {
            Self::SignOut(_)
            | Self::Revoke(..)
            | Self::EndSessions(_)
            | Self::RemovePerson(_)
            | Self::DeleteFile(_)
            | Self::UpdateDevice(..)
            | Self::StopFollowing(_)
            | Self::Give(..)
            | Self::DeleteApp(_) => true,
            Self::RemoveDevice(_) | Self::PairUsb(_) | Self::CopyTv(..) | Self::RemoveLink(_) => {
                false
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The answer to something `job` asked, by its wait's ID.
    Answered(u64, Box<super::Message>),
    Open(Area),
    Back,
    Ask(Sure),
    /// The hour is over, if this is still the one that began.
    TimeUp(u64),
    /// Whether the server ended management too.
    Locked(u64, Result<(), Error>),
    Accounts(accounts::Act),
    People(people::Act),
    Files(files::Act),
    Sources(sources::Act),
    Devices(devices::Act),
    Library(library::Act),
    Options(options::Act),
    Exports(exports::Act),
    Links(links::Act),
}

macro_rules! into_message {
    ($($area:ident: $act:ty),+) => {$(
        impl From<$act> for super::Message {
            fn from(act: $act) -> Self {
                Self::Manage(Message::$area(act))
            }
        }
    )+};
}
into_message!(Accounts: accounts::Act, People: people::Act, Files: files::Act, Sources: sources::Act);
into_message!(Devices: devices::Act, Library: library::Act, Links: links::Act);
into_message!(Options: options::Act, Exports: exports::Act);

impl From<Message> for super::Message {
    fn from(message: Message) -> Self {
        Self::Manage(message)
    }
}

/// Something asked of the server. Only its own answer counts, and letting go of it stops it.
pub struct Wait {
    id: u64,
    _stop: oneshot::Sender<()>,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Takes the wait that this answer belongs to, if it's still waited for.
fn answers(wait: &mut Option<Wait>, id: u64) -> bool {
    wait.take_if(|wait| wait.id == id).is_some()
}

#[derive(Default)]
pub struct Manage {
    at: Option<Area>,
    /// The hour that management lasts.
    hour: Option<Wait>,
    /// When management last began or ended here, counted with the waits: one with a lower ID was asked before that.
    since: u64,
    /// The wait whose answer is being heard.
    hearing: Option<u64>,
    /// The server is being told to end management, until this resolves.
    locking: Option<Shared<oneshot::Receiver<()>>>,
    /// An answer said that the link itself has ended.
    ended: bool,
    accounts: accounts::State,
    people: people::State,
    files: files::State,
    sources: sources::State,
    devices: devices::State,
    library: library::State,
    options: options::State,
    exports: exports::State,
    links: links::State,
}

type Tasks = Task<super::Message>;

impl Server {
    pub(super) fn on_manage(&mut self, message: Message) -> Tasks {
        let task = match message {
            Message::Answered(id, message) => {
                let before = self.manage.hearing.replace(id);
                let task = self.update(*message);
                self.manage.hearing = before;
                task
            }
            Message::Open(area) if area.for_admins() && !self.is_admin() => Task::none(),
            Message::Open(area) => {
                self.leave_area();
                self.note = None;
                self.manage.at = Some(area);
                Task::batch([self.read_area(), to_top()])
            }
            Message::Back if self.manage.at == Some(Area::Options) => self.close_options(),
            Message::Back => {
                self.leave_area();
                to_top()
            }
            Message::Ask(sure) => {
                if let Some((title, body, yes)) = self.question(&sure) {
                    self.dialog = Some(Dialog::Question(Question {
                        title,
                        body,
                        yes,
                        then: Then::Manage(sure),
                    }));
                }
                Task::none()
            }
            Message::TimeUp(id) => {
                if answers(&mut self.manage.hour, id) {
                    self.lock_here();
                }
                Task::none()
            }
            Message::Locked(turn, told) if turn == self.turn => {
                if let Err(error) = self.heard(told) {
                    let said = match error {
                        Error::Ended(_) => String::new(),
                        _ => t!("manage_lock_untold").into(),
                    };
                    return self.tell(said, true);
                }
                Task::none()
            }
            Message::Locked(..) => Task::none(),
            Message::Accounts(act) => self.on_accounts(act),
            Message::People(act) => self.on_people(act),
            Message::Files(act) => self.on_files(act),
            Message::Sources(act) => self.on_sources(act),
            Message::Devices(act) => self.on_devices(act),
            Message::Library(act) => self.on_library(act),
            Message::Options(act) => self.on_options(act),
            Message::Exports(act) => self.on_exports(act),
            Message::Links(act) => self.on_links(act),
        };
        match std::mem::take(&mut self.manage.ended) {
            true => self.ended(),
            false => task,
        }
    }

    /// What the open area shows, asked for again.
    fn read_area(&mut self) -> Tasks {
        if self.fake {
            let said = std::env::var("SIDELIGHT_PREVIEW_SAID").unwrap_or_default();
            self.pretend(&said);
            return Task::none();
        }
        match self.manage.at.clone() {
            Some(Area::Accounts) => self.read_accounts(),
            Some(Area::People) => self.read_people(),
            Some(Area::Files) => self.read_files(),
            Some(Area::Sources) => self.read_sources(),
            Some(Area::Links) => self.read_links(),
            Some(Area::Device(id)) => self.read_device(&id),
            // Their names are part of what a signed file was made with.
            Some(Area::Options | Area::App(_)) => self.read_option_files(),
            Some(Area::AddDevice) | None => Task::none(),
        }
    }

    /// The area is left: what it was reading stops, and what was typed goes.
    pub(super) fn leave_area(&mut self) {
        if self.manage.at.take().is_none() {
            return;
        }
        self.leave_accounts();
        self.leave_devices();
        self.manage.people.leave();
        self.manage.files.leave();
        self.manage.sources.leave();
        self.manage.links.leave();
        self.manage.options.leave();
        self.manage.exports.leave();
    }

    fn question(&self, sure: &Sure) -> Option<(String, String, String)> {
        match sure {
            Sure::SignOut(account) => self.ask_sign_out(account),
            Sure::Revoke(account, certificate) => self.ask_revoke(account, certificate),
            Sure::EndSessions(person) => self.ask_end_sessions(person),
            Sure::RemovePerson(person) => self.ask_remove_person(person),
            Sure::DeleteFile(file) => self.ask_delete_file(file),
            Sure::UpdateDevice(source, device) => self.ask_update_device(source, device),
            Sure::StopFollowing(source) => self.ask_stop_following(source),
            Sure::Give(device, person) => self.ask_give(device, person),
            Sure::RemoveDevice(device) => self.ask_remove_device(device),
            Sure::PairUsb(device) => self.ask_pair_usb(device),
            Sure::CopyTv(device, tv) => self.ask_copy_tv(device, tv),
            Sure::DeleteApp(app) => self.ask_delete_app(app),
            Sure::RemoveLink(link) => self.ask_remove_link(link),
        }
    }

    /// The yes to `question`, once.
    pub(super) fn sure(&mut self, sure: Sure) -> Tasks {
        self.note = None;
        // All of it needs management, which may have run out while the question showed.
        if !self.unlocked() {
            return self.tell(t!("manage_ran_out"), true);
        }
        match sure {
            Sure::SignOut(account) => self.change_account(account, ask::AccountChange::SignOut),
            Sure::Revoke(account, certificate) => self.revoke(account, certificate),
            Sure::EndSessions(person) => self.change_person(person, false),
            Sure::RemovePerson(person) => self.change_person(person, true),
            Sure::DeleteFile(file) => self.delete_file(file),
            Sure::UpdateDevice(source, device) => self.change_source(source, Some((device, true))),
            Sure::StopFollowing(source) => self.stop_following(source),
            Sure::Give(device, person) => self.give(device, person),
            Sure::RemoveDevice(device) => self.remove_device(device),
            Sure::PairUsb(device) => self.pair_usb(device),
            Sure::CopyTv(device, tv) => self.copy_tv(device, tv),
            Sure::DeleteApp(app) => self.delete_app(app),
            Sure::RemoveLink(link) => self.remove_link(link),
        }
    }

    pub(super) fn unlocked(&self) -> bool {
        self.linked
            .as_ref()
            .is_some_and(|linked| linked.management().is_some())
    }

    /// Asks the server for something. None while that needs management and it's locked: the screens say so by themselves.
    fn job<T, F, M>(
        &self,
        access: Access,
        work: impl FnOnce(Linked) -> F + Send + 'static,
        done: impl Fn(u64, T) -> M + Send + 'static,
    ) -> Option<(Wait, Tasks)>
    where
        F: Future<Output = T> + 'static,
        T: Send + 'static,
        M: Into<super::Message>,
    {
        let linked = self.linked.clone()?;
        if access == Access::Management && linked.management().is_none() {
            return None;
        }
        let id = next_id();
        let (stop, stopped) = oneshot::channel();
        let wait = Wait { id, _stop: stop };
        if self.fake {
            return Some((wait, Task::none()));
        }
        let answered = background::run(Threads::One, move || async move {
            super::or_cancelled(work(linked), stopped).await
        });
        // Stopped: nobody waits for its answer.
        let task =
            Task::future(async move { answered.await.ok().flatten() }).and_then(move |answer| {
                let message = Box::new(done(id, answer).into());
                Task::done(Message::Answered(id, message).into())
            });
        Some((wait, task))
    }

    /// Something to be done that nobody waits for, such as letting the server drop a sign-in.
    fn aside<F: Future + 'static>(&self, work: impl FnOnce(Linked) -> F + Send + 'static)
    where
        F::Output: Send + 'static,
    {
        if let Some(linked) = self
            .linked
            .clone()
            .filter(|_| !self.fake && self.unlocked())
        {
            drop(background::run(Threads::One, move || work(linked)));
        }
    }

    /// Every answer comes through here: management that has run out locks, and a link that has ended is forgotten.
    fn heard<T>(&mut self, answer: Result<T, Error>) -> Result<T, Error> {
        match &answer {
            Err(Error::Ended(Access::Everyday)) => self.manage.ended = true,
            Err(Error::Ended(Access::Management) | Error::ManageRequired) => {
                // What was asked before the last unlock says nothing about management now.
                if self.manage.hearing.is_none_or(|id| id > self.manage.since) {
                    self.lock_here();
                }
            }
            _ => {}
        }
        answer
    }

    /// Why something wasn't done, with the words an area has of its own for a code.
    fn why(&self, error: &Error, own: impl Fn(&str) -> Option<String>) -> String {
        match error {
            Error::Ended(Access::Management) | Error::ManageRequired => match self.unlocked() {
                true => t!("manage_ran_out_before").into(),
                false => t!("manage_ran_out").into(),
            },
            Error::Unknown => t!("manage_unknown").into(),
            error => error
                .code()
                .and_then(own)
                .unwrap_or_else(|| say::trouble(error, self.is_admin())),
        }
    }

    /// Says at the top what came of something, and goes there.
    fn tell(&mut self, words: impl Into<String>, warns: bool) -> Tasks {
        let words = words.into();
        if words.is_empty() {
            return Task::none();
        }
        self.say(words, warns);
        to_top()
    }

    /// Management just unlocked: it locks by itself when its hour is over, and the open area is read.
    pub(super) fn management_began(&mut self) -> Tasks {
        self.manage.since = next_id();
        // The end of the hour before may not have been noticed, and an answer may have left something since.
        self.end_stretch();
        let held = self.linked.as_ref().and_then(|linked| linked.management());
        let Some(expires) = held.map(|held| held.expires) else {
            return Task::none();
        };
        let hour = self.job(
            Access::Management,
            move |_| until(expires, Utc::now, CLOCK),
            |id, ()| Message::TimeUp(id),
        );
        let mut tasks = vec![self.read_area()];
        if let Some((wait, task)) = hour {
            self.manage.hour = Some(wait);
            tasks.push(task);
        }
        Task::batch(tasks)
    }

    /// Drops a signed file on its way here as Sidelight quits: a program's end runs no clean-up. What it returns ends once
    /// nothing of it is left.
    pub fn quit(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        self.manage.exports.quit()
    }

    /// Which stretch of management this is: another one has another number.
    pub(super) fn stretch(&self) -> u64 {
        self.manage.since
    }

    /// Resolves once the server has been told to end management, or that has taken too long. That ends every token of
    /// this link, so a new one is asked for only afterwards.
    pub(super) fn locked_there(&self) -> impl Future<Output = ()> + Send + 'static {
        let locking = self.manage.locking.clone();
        async move {
            if let Some(locking) = locking {
                let _ = locking.await;
            }
        }
    }

    /// The person is no longer an admin here: what only an admin has closes, with its questions and its waits.
    pub(super) fn no_longer_admin(&mut self) {
        self.drop_question(Sure::for_admins);
        let area = self.manage.at.as_ref();
        if area.is_some_and(Area::for_admins) || self.options_locked() {
            self.leave_area();
        }
        let manage = &mut self.manage;
        manage.accounts = accounts::State::default();
        manage.people = people::State::default();
        manage.files = files::State::default();
        manage.sources = sources::State::default();
        manage.library = library::State::default();
        manage.exports = exports::State::default();
        manage.options.no_longer_admin();
        manage.devices.no_longer_admin();
        self.say(t!("manage_no_admin"), true);
    }

    /// Closes the question shown, if it's one of these or an order that needs management.
    fn drop_question(&mut self, ours: fn(&Sure) -> bool) -> bool {
        let asks = |dialog: &mut Dialog| {
            matches!(dialog, Dialog::Question(question) if match &question.then {
                Then::Manage(sure) => ours(sure),
                Then::Send(order) => order.access() == Access::Management,
                Then::Stop(..) | Then::Unlink => false,
            })
        };
        self.dialog.take_if(asks).is_some()
    }

    /// The token is gone from here, and with it every secret, question, and look at the server asked for while it
    /// lasted. Whoever unlocks this link again is the same person, so what else they typed stays: `lock` clears that.
    pub(super) fn lock_here(&mut self) {
        self.manage.since = next_id();
        // The server refuses an old token, so this only gets through if its own hour isn't over yet.
        let held = self.manage.devices.cut_off();
        let apart = self.linked.as_ref().map(Linked::apart);
        if let Some(linked) = apart.filter(|_| !self.fake && !held.is_empty()) {
            drop(background::run(Threads::One, move || async move {
                let _ = tokio::time::timeout(LETTING_GO, let_go(&linked, None, held)).await;
            }));
        }
        if let Some(linked) = &mut self.linked {
            linked.lock();
        }
        self.manage.hour = None;
        if self.drop_question(|_| true) {
            self.say(t!("manage_ran_out"), true);
        }
        if self.manage.accounts.challenge().is_some() {
            self.say(t!("manage_apple_over"), true);
        }
        self.end_stretch();
    }

    /// Clears what belongs to one stretch of management. A change on its way is seen through, and what came of it is
    /// said at the top. The open area stays, to be read again, with what was typed there.
    fn end_stretch(&mut self) {
        self.manage.accounts.pause();
        self.pause_devices();
        self.manage.people.pause();
        self.manage.files.pause();
        self.manage.sources.pause();
        self.manage.options.pause();
        self.manage.exports.pause();
    }

    /// The answer being heard is to something asked before management last began or ended here. What it says goes to
    /// the top of the page: the forms there are now aren't the ones it was asked from.
    fn is_late(&self) -> bool {
        self.manage.hearing.is_some_and(|id| id < self.manage.since)
    }

    /// Locks here at once, with nothing left of what was typed or chosen, then tells the server, which ends the token
    /// everywhere.
    pub(super) fn lock(&mut self) -> Tasks {
        let linked = self.linked.as_ref().filter(|_| self.unlocked());
        let linked = linked.map(Linked::apart);
        // What the server holds for a sign-in or a setup step is let go of first, with the token that began it.
        let challenge = self.manage.accounts.let_go();
        let held = self.manage.devices.let_go();
        self.leave_area();
        self.manage.exports.start_over();
        let lost = self.manage.options.end();
        self.lock_here();
        if lost {
            self.say(t!("manage_options_over"), true);
        }
        let Some(linked) = linked.filter(|_| !self.fake) else {
            return Task::none();
        };
        let turn = self.turn;
        let (over, locking) = oneshot::channel::<()>();
        self.manage.locking = Some(locking.shared());
        super::ask(
            move || async move {
                let _over = over; // let go of at the end, however it ends
                let letting_go = let_go(&linked, challenge, held);
                let _ = tokio::time::timeout(LETTING_GO, letting_go).await;
                let told = tokio::time::timeout(LOCKING, ask::lock(&linked)).await;
                told.unwrap_or(Err(Error::Unknown))
            },
            move |told| Message::Locked(turn, told).into(),
        )
    }

    // ---- What the areas share on screen

    /// The area open on this tab, if one is.
    pub(super) fn area(&self, look: Look) -> Option<Element<'_, super::Message>> {
        let area = self.manage.at.as_ref()?;
        let library = matches!(area, Area::App(_) | Area::Options);
        if library != (self.tab == Tab::Library) {
            return None;
        }
        // Linked computers are the link's own to read, and so is what's on a device.
        let needs = *area != Area::Options || self.options_locked();
        let locked = needs && !self.unlocked();
        let (title, body) = match area {
            Area::Accounts => (t!("manage_accounts").into(), self.view_accounts(look)),
            Area::People => (t!("manage_people").into(), self.view_people(look)),
            Area::Files => (t!("manage_files").into(), self.view_files(look)),
            Area::Sources => (t!("manage_sources").into(), self.view_sources(look)),
            Area::Links => (t!("manage_links").into(), self.view_links(look)),
            Area::AddDevice => (t!("manage_add_device").into(), self.view_add_device(look)),
            Area::Device(id) => (self.device_name(id), self.view_device(look, id)),
            Area::App(bundle) => {
                let app = self.apps().iter().find(|app| app.bundle_id == *bundle);
                let name = app.map_or(bundle, |app| &app.name);
                (say::plain_name(name), self.view_app(look, bundle))
            }
            Area::Options => (self.options_title(), self.view_options(look)),
        };
        let head = row![
            small(
                look,
                String::new(),
                Some(Symbol::Back),
                Some(Message::Back.into())
            ),
            words(title, appearance::TEXT + 1.0, look.text)
                .font(INTER_SEMIBOLD)
                .width(Fill),
        ]
        .spacing(10)
        .align_y(Center);
        let locked = locked.then(|| self.locked_banner(look));
        Some(column![head].push(locked).push(body).spacing(14).into())
    }

    fn locked_banner(&self, look: Look) -> Element<'_, super::Message> {
        let unlocking = self.busy == Some(Busy::Unlocking) && self.dialog.is_none();
        let (said, label, press) = match unlocking {
            true => (
                t!("server_wait_unlock"),
                t!("cancel"),
                Some(super::Message::Cancel),
            ),
            false => (
                t!("manage_locked"),
                t!("server_unlock"),
                self.busy.is_none().then_some(super::Message::Unlock),
            ),
        };
        let button = small(look, label.into(), None, press);
        banner(look, said.into(), look.amber_text, Some(button))
    }

    /// The ways into the areas, under management's lock.
    pub(super) fn management_rows(
        &self,
        look: Look,
        unlocked: bool,
    ) -> Vec<Element<'_, super::Message>> {
        let mut rows = Vec::new();
        let Some(record) = self.record.as_ref().filter(|_| self.fleet.is_some()) else {
            return rows;
        };
        let mut way = |area: Area, name: String, help: String| {
            let open = small(
                look,
                t!("manage_open").into(),
                None,
                Some(Message::Open(area).into()),
            );
            rows.push(setting(look, name, Some(help), open));
        };
        if unlocked && self.is_admin() {
            way(
                Area::Accounts,
                t!("manage_accounts").into(),
                t!("manage_accounts_way").into(),
            );
            if record.mode == Mode::Oidc {
                way(
                    Area::People,
                    t!("manage_people").into(),
                    t!("manage_people_way").into(),
                );
            }
            way(
                Area::Files,
                t!("manage_files").into(),
                t!("manage_files_way").into(),
            );
            way(
                Area::Sources,
                t!("manage_sources").into(),
                t!("manage_sources_way").into(),
            );
        }
        way(
            Area::Links,
            t!("manage_links").into(),
            t!("manage_links_way").into(),
        );
        rows
    }

    /// The first read of an area's list isn't back yet, or didn't work.
    fn unread_list(
        &self,
        look: Look,
        reading: bool,
        problem: Option<&String>,
        again: impl Into<super::Message>,
    ) -> Element<'_, super::Message> {
        match problem {
            Some(problem) if !reading => {
                let again = small(
                    look,
                    t!("server_try_again").into(),
                    None,
                    Some(again.into()),
                );
                banner(look, problem.clone(), look.red, Some(again))
            }
            _ if reading => dim(look, t!("server_loading").into()),
            _ => Column::new().into(),
        }
    }

    /// `message`, while management is unlocked and `free` says nothing else is in the way.
    fn may(&self, free: bool, message: impl Into<super::Message>) -> Option<super::Message> {
        (free && self.unlocked()).then(|| message.into())
    }

    fn sure_button(
        &self,
        look: Look,
        label: impl Into<String>,
        free: bool,
        sure: Sure,
    ) -> Element<'static, super::Message> {
        small(look, label.into(), None, self.may(free, Message::Ask(sure)))
    }

    fn mode(&self) -> Mode {
        self.record
            .as_ref()
            .map_or(Mode::Token, |record| record.mode)
    }

    /// The person linked here, where people sign in.
    fn my_id(&self) -> Option<&str> {
        let user = self.fleet.as_ref()?.me.user.as_ref()?;
        Some(user.id.as_str()).filter(|id| !id.is_empty())
    }
}

/// Resolves at `end`. Timers stop while the computer sleeps, so the clock is looked at every `step`; and a clock that's
/// put back meanwhile doesn't make it last longer.
async fn until(end: DateTime<Utc>, clock: impl Fn() -> DateTime<Utc>, step: Duration) {
    let began = tokio::time::Instant::now();
    let whole = (end - clock()).to_std().unwrap_or_default();
    loop {
        let left = (end - clock()).to_std().unwrap_or_default();
        let left = left.min(whole.saturating_sub(began.elapsed()));
        if left.is_zero() {
            return;
        }
        tokio::time::sleep(left.min(step)).await;
    }
}

fn to_top() -> Tasks {
    iced::widget::operation::snap_to(
        super::SCROLL,
        iced::widget::scrollable::RelativeOffset::START,
    )
}

/// Words of an area's own for a code: `prefix` and the code, in the locale files.
fn coded(prefix: &str, codes: &[&str], code: &str) -> Option<String> {
    codes
        .contains(&code)
        .then(|| t!(format!("{prefix}{code}")).into())
}

/// A line of a list: its name with a mark, what's known of it, and its buttons.
fn entry<'a>(
    look: Look,
    name: String,
    mark: Option<String>,
    about: Vec<(String, Color)>,
    buttons: Vec<Element<'a, super::Message>>,
) -> Element<'a, super::Message> {
    let name = row![words(name, appearance::TEXT, look.text)]
        .push(mark.map(|mark| words(mark, appearance::TEXT_HELP, look.accent).font(INTER_SEMIBOLD)))
        .spacing(8)
        .align_y(Center)
        .wrap();
    let mut lines = column![name].spacing(2).width(Fill);
    for (said, ink) in about.into_iter().filter(|(said, _)| !said.is_empty()) {
        lines = lines.push(words(said, appearance::TEXT_HELP, ink));
    }
    if !buttons.is_empty() {
        let buttons = iced::widget::Row::from_iter(buttons).spacing(8).wrap();
        lines = lines.push(container(buttons).padding(iced::padding::top(6)));
    }
    container(lines).padding([9, 12]).width(Fill).into()
}

/// What's asked for in a group: fields and buttons with room between.
fn form<'a>(
    look: Look,
    title: String,
    parts: Vec<Element<'a, super::Message>>,
) -> Element<'a, super::Message> {
    let parts = Column::from_iter(parts).spacing(10);
    parts::group(
        look,
        title,
        container(parts).padding(parts::in_group(12.0, 12.0)),
    )
}

fn body<'a>(said: impl Into<String>, ink: Color) -> Element<'a, super::Message> {
    words(said, appearance::TEXT, ink).width(Fill).into()
}

fn fine<'a>(said: impl Into<String>, ink: Color) -> Element<'a, super::Message> {
    words(said, appearance::TEXT_HELP, ink).width(Fill).into()
}

/// A typed field under its name. `None` for `typed` while it can't be changed.
fn field<'a>(
    look: Look,
    name: impl Into<String>,
    hint: &str,
    value: &str,
    secret: bool,
    typed: Option<fn(String) -> super::Message>,
    enter: Option<super::Message>,
) -> Element<'a, super::Message> {
    let input = parts::text_field(look, hint, value)
        .secure(secret)
        .on_input_maybe(typed)
        .on_submit_maybe(enter);
    let input = appearance::left_to_right(appearance::field_ring(look, input));
    parts::labelled(look, name, input).into()
}

/// One of a few to choose from, ticked when it's chosen.
fn pick<'a>(
    look: Look,
    name: String,
    help: Option<String>,
    on: bool,
    message: impl Into<super::Message>,
) -> Element<'a, super::Message> {
    parts::menu_row(look, name, help, on, message.into())
}
