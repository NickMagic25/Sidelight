//! Devices: adding one, whose it is, what's on it, and removing it. Its setup is in `setup`, `usb` and `tv`.
use std::collections::HashMap;

use iced::widget::column;

use super::*;
use super::{people, setup, tv, usb};
use crate::server::api::{self, Device, Platform};
use crate::server::manage::{Inventory, OnDevice, Profile};

/// The longest name the server takes for a device.
const NAME: usize = 60;

#[derive(Debug, Clone)]
pub enum Act {
    Name(String),
    /// An Apple TV, rather than an iPhone or iPad.
    Tv(bool),
    Add,
    Added(u64, Result<Device, Error>),
    /// A device without an owner becomes this person's.
    Claim(String),
    Claimed(u64, Result<(), Error>),
    /// Choose who gets a device, or don't.
    Giving(String, bool),
    To(String, String),
    Given(u64, String, Result<(), Error>),
    Removed(u64, Result<(), Error>),
    ReadApps(String),
    Apps(String, u64, Result<Inventory, Error>),
    Setup(String, setup::Act),
    Usb(String, usb::Act),
    Pair(String, tv::Act),
}

#[derive(Default)]
struct Adding {
    name: String,
    tv: bool,
    problem: Option<String>,
    sending: Option<Wait>,
}

/// One device's screen.
#[derive(Default)]
pub(super) struct Page {
    pub(super) setup: setup::State,
    pub(super) usb: usb::State,
    pub(super) tv: tv::State,
    inventory: Option<Inventory>,
    reading: Option<Wait>,
    unreadable: Option<String>,
    /// Who gets it is being chosen, and who that is so far.
    giving: Option<Option<String>>,
}

impl Page {
    /// Something on it goes on while another screen shows.
    fn goes_on(&self) -> bool {
        self.setup.goes_on() || self.usb.active() || self.tv.active()
    }
}

/// What the server holds for a step begun here.
pub(super) enum Held {
    Step(Begun),
    Tv(Begun),
}

/// The server's ID of a step begun here, which it gives once it has answered the start.
#[derive(Clone)]
pub(super) struct Begun(Shared<oneshot::Receiver<String>>);

impl Begun {
    /// Dropping the sender says that nothing was begun.
    pub(super) fn new() -> (oneshot::Sender<String>, Self) {
        let (tell, told) = oneshot::channel();
        (tell, Self(told.shared()))
    }

    pub(super) fn known(id: String) -> Self {
        let (tell, begun) = Self::new();
        let _ = tell.send(id);
        begun
    }

    pub(super) async fn id(self) -> Option<String> {
        self.0.await.ok()
    }
}

#[derive(Default)]
pub struct State {
    pages: HashMap<String, Page>,
    adding: Adding,
    /// Devices being added whose form is gone, and their names.
    late: Vec<(Wait, String)>,
    /// A device changing hands or being removed: which one, and its name.
    change: Option<(Wait, String, String)>,
}

impl State {
    /// Giving a device to someone is an admin's.
    pub(super) fn no_longer_admin(&mut self) {
        for page in self.pages.values_mut() {
            page.giving = None;
        }
    }

    #[cfg(test)]
    pub(super) fn adding(&self) -> (&str, Option<u64>) {
        let sending = self.adding.sending.as_ref().map(|wait| wait.id);
        (&self.adding.name, sending)
    }

    /// Every step begun here ends, as management is locked. Returns what the server has to let go of.
    pub(super) fn let_go(&mut self) -> Vec<(String, Held)> {
        let mut held = self.cut_off();
        for (id, page) in &mut self.pages {
            let step = page.setup.end().map(Held::Step);
            held.extend(step.map(|step| (id.clone(), step)));
        }
        held
    }

    /// The same for what can't go on without the token: a step that the server does alone can.
    pub(super) fn cut_off(&mut self) -> Vec<(String, Held)> {
        let mut held = Vec::new();
        for (id, page) in &mut self.pages {
            let usb = page.usb.end().map(Held::Step);
            let tv = page.tv.end().map(Held::Tv);
            held.extend(usb.into_iter().chain(tv).map(|what| (id.clone(), what)));
        }
        held
    }

    pub(super) fn page(&mut self, id: &str) -> &mut Page {
        self.pages.entry(id.to_owned()).or_default()
    }

    pub(super) fn pages(&self) -> &HashMap<String, Page> {
        &self.pages
    }

    fn take(&mut self, id: u64) -> Option<(String, String)> {
        let change = self.change.take_if(|(wait, ..)| wait.id == id);
        change.map(|(_, device, name)| (device, name))
    }

    pub(super) fn made_up(&mut self, id: &str, inventory: Inventory) {
        self.page(id).inventory = Some(inventory);
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        self.change.as_ref().map(|(wait, ..)| wait.id)
    }
}

impl Server {
    pub(super) fn read_device(&mut self, id: &str) -> Tasks {
        self.manage.devices.page(id);
        if !self.unlocked() {
            return Task::none();
        }
        self.resume_setup(id)
    }

    /// What was typed and read goes. A step under way goes on, and so does a pairing that has the TV's code.
    pub(super) fn leave_devices(&mut self) {
        self.pause_devices();
        let state = &mut self.manage.devices;
        state.adding = Adding::default();
        state.pages.retain(|_, page| page.goes_on());
        for page in state.pages.values_mut() {
            page.setup.leave();
            (page.inventory, page.reading, page.unreadable) = (None, None, None);
        }
    }

    /// The same when only management ends: a name or an address typed stays, and so does what's on a device, which is
    /// the link's own to read.
    pub(super) fn pause_devices(&mut self) {
        let ids: Vec<String> = self.manage.devices.pages.keys().cloned().collect();
        for id in &ids {
            self.leave_tv(id);
        }
        let state = &mut self.manage.devices;
        state.adding.problem = None;
        if let Some(wait) = state.adding.sending.take() {
            let adding = std::mem::take(&mut state.adding);
            state.late.push((wait, adding.name));
        }
        for page in state.pages.values_mut() {
            page.setup.pause();
            page.usb.leave();
            page.giving = None;
        }
    }

    pub(super) fn on_devices(&mut self, act: Act) -> Tasks {
        let state = &mut self.manage.devices;
        match act {
            Act::Name(typed) => (state.adding.name, state.adding.problem) = (typed, None),
            Act::Tv(tv) => state.adding.tv = tv,
            Act::Add => return self.add_device(),
            Act::Added(id, added) => {
                if let Some(at) = state.late.iter().position(|(wait, _)| wait.id == id) {
                    let (_, name) = state.late.remove(at);
                    return self.added_device(Some(name), added);
                }
                if answers(&mut state.adding.sending, id) {
                    return self.added_device(None, added);
                }
            }
            Act::Claim(id) => {
                if let Some(me) = self.my_id().map(str::to_owned) {
                    return self.hand_over(id, me, Act::Claimed);
                }
            }
            Act::Claimed(id, done) => {
                if let Some((_, name)) = state.take(id) {
                    let (said, warns): (String, bool) = match self.heard(done) {
                        Ok(()) => (t!("manage_device_claimed", device = name).into(), false),
                        Err(error) => (self.why_not_moved(&error), true),
                    };
                    return Task::batch([self.tell(said, warns), self.look(false)]);
                }
            }
            Act::Giving(id, on) => {
                state.page(&id).giving = on.then_some(None);
                if on {
                    return self.read_people();
                }
            }
            Act::To(id, person) => state.page(&id).giving = Some(Some(person)),
            Act::Given(id, person, done) => {
                if let Some((device, name)) = state.take(id) {
                    return match self.heard(done) {
                        Ok(()) => self.device_left(
                            &device,
                            t!("manage_device_given", device = name, person = person),
                        ),
                        Err(error) => {
                            let why = self.why_not_moved(&error);
                            Task::batch([self.tell(why, true), self.look(false)])
                        }
                    };
                }
            }
            Act::Removed(id, done) => {
                if let Some((device, name)) = state.take(id) {
                    let error = match self.heard(done) {
                        Ok(()) => {
                            return self.device_left(&device, t!("manage_removed", name = name));
                        }
                        Err(error) => error,
                    };
                    let why = match error {
                        Error::Unknown => t!("manage_device_remove_unsure").into(),
                        error => self.why(&error, |code| coded("manage_device_", &["busy"], code)),
                    };
                    return Task::batch([self.tell(why, true), self.look(false)]);
                }
            }
            Act::ReadApps(id) => return self.read_apps(id),
            Act::Apps(device, id, read) => {
                if answers(&mut state.page(&device).reading, id) {
                    let read = self.heard(read).map_err(|error| match error.code() {
                        Some(code) => say::advice(Some(code), false, self.is_admin()),
                        None => self.why(&error, |_| None),
                    });
                    let page = self.manage.devices.page(&device);
                    match read {
                        Ok(read) => page.inventory = Some(read),
                        Err(why) => page.unreadable = Some(why),
                    }
                }
            }
            Act::Setup(device, act) => return self.on_setup(device, act),
            Act::Usb(device, act) => return self.on_usb(device, act),
            Act::Pair(device, act) => return self.on_tv(device, act),
        }
        Task::none()
    }

    fn add_device(&mut self) -> Tasks {
        let adding = &mut self.manage.devices.adding;
        let name = adding.name.trim().to_owned();
        if adding.sending.is_some() {
            return Task::none();
        }
        if name.is_empty() || name.chars().count() > NAME || name.chars().any(char::is_control) {
            adding.problem = Some(t!("manage_device_name_bad").into());
            return Task::none();
        }
        let platform = if adding.tv {
            Platform::Tv
        } else {
            Platform::Phone
        };
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::add_device(&linked, &name, platform).await },
            Act::Added,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let adding = &mut self.manage.devices.adding;
        (adding.sending, adding.problem) = (Some(wait), None);
        self.note = None;
        task
    }

    /// What came of adding a device: `late` has its name if the form it came from is gone.
    fn added_device(&mut self, late: Option<String>, added: Result<Device, Error>) -> Tasks {
        let name = late
            .clone()
            .unwrap_or(self.manage.devices.adding.name.clone());
        let added = self.heard(added);
        let here = late.is_none() && !self.is_late() && self.manage.at == Some(Area::AddDevice);
        match added {
            Ok(device) => {
                let (id, name) = (device.id.clone(), say::plain_name(&device.name));
                if let Some(fleet) = &mut self.fleet
                    && !fleet.devices.iter().any(|listed| listed.id == id)
                {
                    fleet.devices.push(device);
                }
                if late.is_none() {
                    self.manage.devices.adding = Adding::default();
                }
                let mut tasks = vec![self.look(false)];
                if here {
                    // Its setup is what comes next.
                    self.leave_area();
                    self.manage.at = Some(Area::Device(id.clone()));
                    tasks.push(self.read_device(&id));
                }
                tasks.push(self.tell(t!("manage_device_added", device = name), false));
                Task::batch(tasks)
            }
            Err(error) => {
                let why: String = match error {
                    Error::Unknown => t!("manage_device_add_unsure").into(),
                    error => self.why(&error, |_| None),
                };
                let look = self.look(false);
                if here {
                    self.manage.devices.adding.problem = Some(why);
                    return look;
                }
                let name = say::plain_name(name.trim());
                Task::batch([self.tell(format!("{name}: {why}"), true), look])
            }
        }
    }

    /// Gives a device to `person`, who may be the one linked here.
    fn hand_over(
        &mut self,
        device: String,
        person: String,
        done: fn(u64, Result<(), Error>) -> Act,
    ) -> Tasks {
        self.change_device(
            device,
            move |linked, id| async move { ask::give_device(&linked, &id, &person).await },
            done,
        )
    }

    fn change_device<F>(
        &mut self,
        device: String,
        work: impl FnOnce(Linked, String) -> F + Send + 'static,
        done: impl Fn(u64, Result<(), Error>) -> Act + Send + 'static,
    ) -> Tasks
    where
        F: Future<Output = Result<(), Error>> + 'static,
    {
        if self.manage.devices.change.is_some() {
            return Task::none();
        }
        let (name, id) = (self.device_name(&device), device.clone());
        let Some((wait, task)) = self.job(Access::Management, move |linked| work(linked, id), done)
        else {
            return Task::none();
        };
        self.note = None;
        self.manage.devices.change = Some((wait, device, name));
        task
    }

    pub(super) fn give(&mut self, device: String, person: String) -> Tasks {
        let Some(to) = self.manage.people.person(&person).map(people::called) else {
            return Task::none();
        };
        self.change_device(
            device,
            move |linked, id| async move { ask::give_device(&linked, &id, &person).await },
            move |id, done| Act::Given(id, to.clone(), done),
        )
    }

    pub(super) fn remove_device(&mut self, device: String) -> Tasks {
        if self.waits() {
            return Task::none();
        }
        self.change_device(
            device,
            |linked, id| async move {
                let removed = ask::remove_device(&linked, &id).await;
                if removed != Err(Error::Unknown) {
                    return removed;
                }
                // Its answer was lost: the list says whether it's gone.
                match api::devices(&linked).await {
                    Ok(devices) if devices.iter().all(|device| device.id != id) => Ok(()),
                    _ => Err(Error::Unknown),
                }
            },
            Act::Removed,
        )
    }

    /// A device went, to someone else or for good: nothing of it stays on the page.
    fn device_left(&mut self, id: &str, said: impl Into<String>) -> Tasks {
        if self.manage.at == Some(Area::Device(id.to_owned())) {
            self.leave_area();
        }
        self.manage.devices.pages.remove(id);
        if let Some(fleet) = &mut self.fleet {
            fleet.devices.retain(|device| device.id != id);
            fleet.work.installations.retain(|held| held.device_id != id);
            fleet.work.operations.retain(|job| job.device_id != id);
        }
        Task::batch([self.tell(said, false), self.look(false)])
    }

    fn why_not_moved(&self, error: &Error) -> String {
        match error {
            Error::Unknown => t!("manage_again_safe").into(),
            error => self.why(error, |code| {
                coded(
                    "manage_device_",
                    &["device_not_found", "user_not_found", "not_found", "busy"],
                    code,
                )
            }),
        }
    }

    fn read_apps(&mut self, device: String) -> Tasks {
        if self.manage.devices.page(&device).reading.is_some() {
            return Task::none();
        }
        let (id, whose) = (device.clone(), device.clone());
        let job = self.job(
            Access::Everyday,
            move |linked| async move { ask::inventory(&linked, &id).await },
            move |id, read| Act::Apps(whose.clone(), id, read),
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let page = self.manage.devices.page(&device);
        (page.reading, page.unreadable) = (Some(wait), None);
        task
    }

    // ---- What's asked first

    pub(super) fn ask_give(&self, device: &str, person: &str) -> Option<(String, String, String)> {
        let device = say::plain_name(&self.device(device)?.name);
        let person = people::called(self.manage.people.person(person)?);
        let title = t!("manage_device_give_title", device = device, person = person);
        let body = format!(
            "{}\n\n{}",
            t!("manage_device_give_body"),
            t!("manage_device_give_keeps")
        );
        Some((title.into(), body, t!("manage_device_give_yes").into()))
    }

    pub(super) fn ask_remove_device(&self, id: &str) -> Option<(String, String, String)> {
        let device = self.device(id).filter(|_| !self.waits())?;
        let kind = match device.platform {
            Platform::Tv => t!("manage_device_forgets_tv"),
            Platform::Phone => t!("manage_device_forgets"),
        };
        let apps = match self
            .installations()
            .iter()
            .filter(|held| held.device_id == id)
            .count()
        {
            0 => t!("manage_device_remove_none"),
            1 => t!("manage_device_remove_one"),
            count => t!("manage_device_remove_many", count = count),
        };
        let stays = match self.is_admin() {
            true => t!("manage_device_stays"),
            false => t!("manage_device_stays_user"),
        };
        let title = t!("manage_remove_title", name = say::plain_name(&device.name));
        let body = format!(
            "{kind} {apps}\n\n{stays} {}",
            t!("manage_device_remove_again")
        );
        Some((title.into(), body, t!("manage_device_remove").into()))
    }

    // ---- On screen

    pub(super) fn view_add_device(&self, look: Look) -> Element<'_, super::super::Message> {
        let adding = &self.manage.devices.adding;
        let busy = adding.sending.is_some();
        let typed: fn(String) -> super::super::Message = |typed| Act::Name(typed).into();
        let kinds = column![
            pick(
                look,
                t!("manage_device_phone").into(),
                None,
                !adding.tv,
                Act::Tv(false)
            ),
            pick(look, "Apple TV".into(), None, adding.tv, Act::Tv(true)),
        ]
        .spacing(2);
        let label = match busy {
            true => t!("manage_device_adding"),
            false => t!("manage_add_device"),
        };
        let mut parts = vec![
            body(t!("manage_device_add_help"), look.text),
            parts::labelled(look, t!("manage_device_kind"), kinds).into(),
            field(
                look,
                t!("manage_device_name"),
                &t!("manage_device_name_hint"),
                &adding.name,
                false,
                (!busy).then_some(typed),
                self.may(!busy, Act::Add),
            ),
        ];
        parts.extend(
            adding
                .problem
                .clone()
                .map(|problem| fine(problem, look.red)),
        );
        parts.push(small(
            look,
            label.into(),
            Some(Symbol::Plus),
            self.may(!busy, Act::Add),
        ));
        form(look, t!("manage_add_device").into(), parts)
    }

    pub(super) fn view_device<'a>(
        &'a self,
        look: Look,
        id: &'a str,
    ) -> Element<'a, super::super::Message> {
        let (Some(device), Some(page)) = (self.device(id), self.manage.devices.pages.get(id))
        else {
            return dim(look, t!("manage_device_gone").into());
        };
        let mut shown = column![].spacing(14);
        if self.unlocked() && device.unowned {
            shown = shown.push(self.view_unowned(look, device));
        }
        if let Some(to) = &page.giving {
            shown = shown.push(self.view_give(look, id, to.as_deref()));
        }
        if self.unlocked() {
            shown = shown.push(self.view_setup(look, device, page));
        }
        shown = shown.push(self.view_apps(look, id, page));
        let free = self.manage.devices.change.is_none();
        let mut rows = Vec::new();
        if self.is_admin() && self.mode() == Mode::Oidc && !device.unowned {
            let give = small(
                look,
                t!("manage_device_give").into(),
                None,
                self.may(free, Act::Giving(id.into(), true)),
            );
            rows.push(setting(
                look,
                t!("manage_device_give"),
                Some(t!("manage_device_give_help").into()),
                give,
            ));
        }
        let quiet = free && !self.waits() && !page.goes_on();
        let remove = self.sure_button(
            look,
            t!("manage_device_remove"),
            quiet,
            Sure::RemoveDevice(id.into()),
        );
        rows.push(setting(
            look,
            t!("manage_device_remove"),
            Some(t!("manage_device_remove_help").into()),
            remove,
        ));
        shown = shown.push(boxed(look, t!("manage_device_this").into(), None, rows));
        shown
            .push((!free).then(|| dim(look, t!("manage_working").into())))
            .into()
    }

    /// A device whose owner hasn't been settled. Only admins see one.
    fn view_unowned(&self, look: Look, device: &Device) -> Element<'_, super::super::Message> {
        let free = self.manage.devices.change.is_none();
        let mut buttons = row![].spacing(8);
        if self.my_id().is_some() {
            let claim = self.may(free, Act::Claim(device.id.clone()));
            buttons = buttons.push(small(look, t!("manage_device_claim").into(), None, claim));
        }
        if self.mode() == Mode::Oidc {
            let give = self.may(free, Act::Giving(device.id.clone(), true));
            buttons = buttons.push(small(look, t!("manage_device_give").into(), None, give));
        }
        let parts = vec![body(t!("manage_device_unowned"), look.text), buttons.into()];
        form(look, t!("manage_device_unowned_title").into(), parts)
    }

    fn view_give<'a>(
        &'a self,
        look: Look,
        id: &str,
        to: Option<&str>,
    ) -> Element<'a, super::super::Message> {
        let state = &self.manage.people;
        let close = small(
            look,
            t!("cancel").into(),
            None,
            Some(Act::Giving(id.into(), false).into()),
        );
        let mut parts = vec![
            fine(t!("manage_device_give_body"), look.amber_text),
            fine(t!("manage_device_give_keeps"), look.dim),
        ];
        match &state.list {
            None => {
                let again = Act::Giving(id.into(), true);
                parts.push(self.unread_list(look, state.reading(), state.problem(), again));
                parts.push(close);
            }
            Some(list) => {
                let others: Vec<_> = list
                    .iter()
                    .filter(|person| self.my_id() != Some(&person.id))
                    .collect();
                if others.is_empty() {
                    parts.push(body(t!("manage_device_give_nobody"), look.text));
                }
                let rows = others.into_iter().map(|person| {
                    let address =
                        Some(people::address(person)).filter(|address| !address.is_empty());
                    let choose = Act::To(id.into(), person.id.clone());
                    pick(
                        look,
                        people::called(person),
                        address,
                        to == Some(&person.id),
                        choose,
                    )
                });
                parts.push(Column::from_iter(rows).spacing(2).into());
                let free = self.manage.devices.change.is_none() && to.is_some();
                let sure = Sure::Give(id.into(), to.unwrap_or_default().into());
                let give = self.sure_button(look, t!("manage_device_give_yes"), free, sure);
                parts.push(row![give, close].spacing(8).into());
            }
        }
        form(look, t!("manage_device_give").into(), parts)
    }

    /// What's on the device now, which the link itself may read.
    fn view_apps<'a>(
        &'a self,
        look: Look,
        id: &str,
        page: &'a Page,
    ) -> Element<'a, super::super::Message> {
        let title = t!("manage_on_device").into_owned();
        let busy = page.reading.is_some();
        let label = match page.inventory.is_some() {
            true => t!("manage_on_read_again"),
            false => t!("manage_on_read"),
        };
        let press = (!busy).then(|| Act::ReadApps(id.into()).into());
        let read = small(look, label.into(), Some(Symbol::Refresh), press);
        let mut rows = Vec::new();
        if busy {
            rows.push(dim(look, t!("manage_on_reading").into()));
        } else if let Some(why) = &page.unreadable {
            rows.push(
                container(fine(why.clone(), look.red))
                    .padding([10, 12])
                    .into(),
            );
        } else if page.inventory.is_none() {
            rows.push(dim(look, t!("manage_on_help").into()));
        }
        let Some(inventory) = page.inventory.as_ref().filter(|_| !busy) else {
            return boxed(look, title, Some(read), rows);
        };
        let mode = inventory.developer_mode.map(|on| match on {
            true => t!("manage_on_developer").into_owned(),
            false => t!("manage_on_developer_off").into_owned(),
        });
        let about =
            [&inventory.model, &inventory.system].map(|part| crate::server::plain(part, 60));
        let about: Vec<_> = about
            .into_iter()
            .chain(mode)
            .filter(|part| !part.is_empty())
            .collect();
        rows.push(dim(look, about.join(" · ")));

        let mut apps: Vec<&OnDevice> = inventory.apps.iter().collect();
        apps.sort_by_cached_key(|app| {
            (!app.server, app.name.to_lowercase(), app.bundle_id.clone())
        });
        if apps.is_empty() {
            rows.push(dim(look, t!("manage_on_no_apps").into()));
        }
        rows.extend(apps.into_iter().map(|app| app_line(look, app)));
        let mut profiles: Vec<&Profile> = inventory.profiles.iter().collect();
        profiles.sort_by_key(|profile| {
            (
                profile.old,
                profile.expires_at.is_none(),
                profile.expires_at,
            )
        });
        let split = profiles.partition_point(|profile| !profile.old);
        let (current, old) = profiles.split_at(split);
        let lines = |profiles: &[&Profile]| {
            profiles
                .iter()
                .map(|profile| profile_line(look, profile))
                .collect::<Vec<_>>()
        };
        let current = match current {
            [] => vec![dim(look, t!("manage_on_no_profiles").into())],
            current => lines(current),
        };
        column![
            boxed(look, title, Some(read), rows),
            boxed(look, t!("manage_on_profiles").into(), None, current),
        ]
        .push((!old.is_empty()).then(|| boxed(look, t!("manage_on_old").into(), None, lines(old))))
        .push(fine(t!("manage_on_only_shows"), look.dim))
        .spacing(14)
        .into()
    }
}

/// How long something works, and whether that's over.
fn life(look: Look, expires: Option<chrono::DateTime<Utc>>) -> (String, Color) {
    match expires {
        None => (String::new(), look.dim),
        Some(at) if at <= Utc::now() => (
            t!("manage_expired", date = say::day(at)).into(),
            look.amber_text,
        ),
        Some(at) => (t!("manage_until", date = say::day(at)).into(), look.dim),
    }
}

fn known(name: &str, bundle: &str) -> String {
    let named = [name, bundle]
        .into_iter()
        .map(say::plain_name)
        .find(|name| !name.is_empty());
    named.unwrap_or_else(|| t!("manage_unnamed").into())
}

fn app_line<'a>(look: Look, app: &OnDevice) -> Element<'a, super::super::Message> {
    let part = |text: &str| crate::server::plain(text, 40);
    let version = match (part(&app.version), part(&app.build)) {
        (version, build) if build.is_empty() || version == build => version,
        (version, build) if version.is_empty() => build,
        (version, build) => format!("{version} ({build})"),
    };
    let team = part(&app.team_id);
    let team = (!team.is_empty()).then(|| t!("manage_team", team = team).into_owned());
    let (until, ink) = life(look, app.expires_at);
    let about = std::iter::once(version).chain(team).chain([until]);
    let about = about
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let bundle = (crate::server::plain(&app.bundle_id, 200), look.dim);
    let mark = app.server.then(|| t!("manage_this_server").into());
    entry(
        look,
        known(&app.name, &app.bundle_id),
        mark,
        vec![(about, ink), bundle],
        Vec::new(),
    )
}

fn profile_line<'a>(look: Look, profile: &Profile) -> Element<'a, super::super::Message> {
    let bundle = (crate::server::plain(&profile.bundle_id, 200), look.dim);
    let about = vec![life(look, profile.expires_at), bundle];
    entry(
        look,
        known(&profile.name, &profile.bundle_id),
        None,
        about,
        Vec::new(),
    )
}
