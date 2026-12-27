//! What the page asks before it sends anything: where an app goes, and the questions the web page asks too.
use iced::Task;
use rust_i18n::t;

use super::{Message, Server, library, manage, words};
use crate::enrollment::Private;
use crate::server::Access;
use crate::server::api::{Action, App, Device, Options, Order, Platform, Status};

/// The box over the page.
#[derive(Debug, Clone)]
pub enum Dialog {
    Install(InstallBox),
    Question(Question),
    /// The owner token typed to unlock management, and why the last one wasn't taken.
    Unlock(Private, Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallBox {
    pub no: u64,
    /// The version chosen, by its ID in the library.
    pub app: String,
    /// The versions' menu is open.
    pub versions: bool,
    pub device: Option<String>,
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub title: String,
    pub body: String,
    pub yes: String,
    pub then: Then,
}

/// What a yes does.
#[derive(Debug, Clone, PartialEq)]
pub enum Then {
    Send(Order),
    Stop(String, String),
    Unlink,
    Manage(manage::Sure),
}

impl Server {
    /// The rest of `update`: what a person asks to be done to an app.
    pub(super) fn asked(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Choose(app) => {
                let (app, device) = self.first_choice(app);
                self.boxes += 1;
                self.dialog = Some(Dialog::Install(InstallBox {
                    no: self.boxes,
                    app,
                    versions: false,
                    device,
                    auto: true,
                }));
            }
            Message::Version(app) => {
                if let Some(Dialog::Install(chosen)) = &mut self.dialog {
                    (chosen.app, chosen.versions) = (app, false);
                }
            }
            Message::Versions(open) => {
                if let Some(Dialog::Install(chosen)) = &mut self.dialog {
                    chosen.versions = open;
                }
            }
            Message::On(device) => {
                let Some(Dialog::Install(chosen)) = &self.dialog else {
                    return Task::none();
                };
                let app = self.copy_for(&chosen.app, &device);
                if let Some(Dialog::Install(chosen)) = &mut self.dialog {
                    (chosen.app, chosen.device) = (app, Some(device));
                }
            }
            Message::Auto(on) => {
                if let Some(Dialog::Install(chosen)) = &mut self.dialog {
                    chosen.auto = on;
                }
            }
            Message::Go(action, app, device) => {
                (self.menu, self.dialog) = (None, None);
                // An install has a choice to make, so it comes from its box.
                if action != Action::Install {
                    return self.request(action, &app, &device, true);
                }
            }
            Message::Install(no, action, app, device) => {
                let pressed = |dialog: &mut Dialog| {
                    matches!(dialog, Dialog::Install(chosen) if chosen.no == no
                        && chosen.app == app && chosen.device.as_ref() == Some(&device))
                };
                if let Some(Dialog::Install(chosen)) = self.dialog.take_if(pressed) {
                    return self.request(action, &app, &device, chosen.auto);
                }
            }
            Message::Replace(job) => {
                let Some(job) = self.operations().iter().find(|listed| listed.id == job) else {
                    return Task::none();
                };
                if !self.may_replace(job) {
                    return Task::none();
                }
                let mut order = Order::new(Action::Install, &job.device_id, &job.app_id);
                order.auto_refresh = Some(job.auto_refresh && job.options.renewable());
                order.options = job.options.clone();
                order.confirm_replace = true;
                order.confirm_share_key = job.options.shares_key();
                let app = self.app_name(&job.app_id, &job.bundle_id);
                let device = self.device_name(&job.device_id);
                let mut body = t!("server_replace_body", app = app).into_owned();
                if order.confirm_share_key {
                    body = format!("{body}\n\n{}", t!("server_share_body"));
                }
                self.dialog = Some(Dialog::Question(Question {
                    title: t!("server_replace_title", device = device).into(),
                    body,
                    yes: t!("server_replace_yes").into(),
                    then: Then::Send(order),
                }));
            }
            Message::AutoRefresh(app, device, on) => {
                self.menu = None;
                return self.change(&app, &device, Some(on));
            }
            Message::StopManaging(app, device) => {
                self.menu = None;
                let held = self.installations().iter();
                let mut held = held.filter(|held| held.app_id == app && held.device_id == device);
                let Some(held) = held.next() else {
                    return Task::none();
                };
                let mut body =
                    t!("server_stop_body", device = self.device_name(&device)).into_owned();
                if let Some(expires) = held.expires_at.filter(|at| *at > chrono::Utc::now()) {
                    body = format!(
                        "{body} {}",
                        t!("server_stop_until", date = words::day(expires))
                    );
                }
                let name = self.app_name(&app, &held.bundle_id);
                self.dialog = Some(Dialog::Question(Question {
                    title: t!("server_stop_title", app = name).into(),
                    body,
                    yes: t!("server_stop").into(),
                    then: Then::Stop(app, device),
                }));
            }
            Message::Unlink => {
                let mut body = t!("server_unlink_body").into_owned();
                if let Some(app) = &self.transferring {
                    body = format!("{}\n\n{body}", t!("transfer_unlink", app = app));
                }
                self.dialog = Some(Dialog::Question(Question {
                    title: t!("server_unlink_title", server = self.host()).into(),
                    body,
                    yes: t!("server_unlink").into(),
                    then: Then::Unlink,
                }));
            }
            Message::CloseDialog => {
                self.dialog = None;
                // The box for the owner token may be waiting on the server.
                if self.busy == Some(super::Busy::Unlocking) {
                    self.stop_waiting();
                }
            }
            Message::Yes => {
                let Some(Dialog::Question(question)) =
                    self.dialog.take_if(|d| matches!(d, Dialog::Question(_)))
                else {
                    return Task::none();
                };
                return match question.then {
                    Then::Send(order) => self.send_unlocked(order),
                    Then::Stop(app, device) => self.change(&app, &device, None),
                    Then::Unlink => self.unlink(),
                    Then::Manage(sure) => self.sure(sure),
                };
            }
            _ => {}
        }
        Task::none()
    }

    /// Sends an order that may need management: locked, it says so instead of being refused.
    pub(super) fn send_unlocked(&mut self, order: Order) -> Task<Message> {
        let locked = |linked: &crate::server::Linked| linked.management().is_none();
        if order.access() == Access::Management && self.linked.as_ref().is_some_and(locked) {
            let said = match self.is_admin() {
                true => t!("server_needs_unlock"),
                false => t!("server_needs_admin"),
            };
            self.say(said, true);
            return Task::none();
        }
        let follow = self.follow_export(&order);
        Task::batch([follow, self.send(order)])
    }

    /// The last try stopped because another copy is there, and nothing was asked for since.
    pub(super) fn may_replace(&self, job: &crate::server::api::Job) -> bool {
        job.action == Action::Install
            && job.status == Status::NeedsAttention
            && job.code.as_deref() == Some("replace_confirmation_required")
            && self
                .last(&job.bundle_id, &job.device_id)
                .is_some_and(|last| last.id == job.id)
            && self.app(&job.app_id).is_some()
            && self.installation(&job.bundle_id, &job.device_id).is_none()
    }

    /// The options an install goes out with. A try that may have worked has to be sent again as it was; otherwise it's
    /// what was chosen here, or else what the last try had.
    pub(super) fn options_for(&self, app: &App, device: &str) -> Options {
        if !self.recovering(app, device)
            && let Some(draft) = self.drafted(&app.id, device)
        {
            return draft.clone();
        }
        self.last(&app.bundle_id, device)
            .filter(|last| {
                last.app_id == app.id
                    && last.action == Action::Install
                    && last.status != Status::Succeeded
            })
            .map(|last| last.options.clone())
            .unwrap_or_default()
    }

    /// Where the install box starts: a device that some copy of this app is made for, and the newest such copy.
    fn first_choice(&self, app: String) -> (String, Option<String>) {
        let devices = self.devices();
        let fits = |device: &&Device| self.has_copy_for(&app, device.platform);
        let device = devices
            .iter()
            .filter(|device| device.ready)
            .find(fits)
            .or(devices.iter().find(fits))
            .or(devices.first())
            .map(|device| device.id.clone());
        let copy = device
            .as_ref()
            .map(|device| self.copy_for(&app, device))
            .unwrap_or(app);
        (copy, device)
    }

    /// This copy if the device can take it, or else the newest of the same app that it can.
    fn copy_for(&self, app: &str, device: &str) -> String {
        let fits = |app: &App| self.misfit(app, device).is_none();
        let platform = self.device(device).map(|device| device.platform);
        let group = library::group_of(self.apps(), app);
        let other = platform.and_then(|platform| group?.fitting(platform));
        match (self.app(app), other) {
            (Some(own), Some(other)) if !fits(own) => other.id.clone(),
            _ => app.to_owned(),
        }
    }

    /// Some copy of this app may go on a platform.
    fn has_copy_for(&self, app: &str, platform: Platform) -> bool {
        library::group_of(self.apps(), app).is_some_and(|group| group.fitting(platform).is_some())
    }

    /// Why a copy can't go on a device, whatever else holds. The server would only turn it down after signing.
    pub(super) fn misfit(&self, app: &App, device: &str) -> Option<String> {
        let device = self.device(device)?;
        let made = app.platform.filter(|made| *made != device.platform)?;
        let name = words::plain_name(&device.name);
        let said = match made {
            Platform::Tv => t!("server_misfit_tv", device = name),
            Platform::Phone => t!("server_misfit_phone", device = name),
        };
        Some(match self.has_copy_for(&app.id, device.platform) {
            true => format!("{said} {}", t!("server_misfit_other")),
            false => said.into(),
        })
    }

    /// What pressing the button for `app` on a device does there.
    pub(super) fn action_for(&self, app: &App, device: &str) -> Action {
        match self.installation(&app.bundle_id, device) {
            None => Action::Install,
            Some(held) if held.app_id == app.id => Action::Refresh,
            Some(_) => Action::Update,
        }
    }

    /// Why an action can't be asked for now, if it can't.
    pub(super) fn why_not(&self, action: Action, device: &str) -> Option<String> {
        let fleet = self.fleet.as_ref()?;
        let can = match action {
            Action::Install => fleet.capabilities.install,
            Action::Refresh => fleet.capabilities.refresh,
            Action::Update => fleet.capabilities.update,
            Action::Export => fleet.capabilities.export,
        };
        let device = self.device(device);
        let said = |reason: Option<&String>, otherwise: String| {
            let reason = reason.map(|reason| crate::server::plain(reason, 300));
            Some(
                reason
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or(otherwise),
            )
        };
        if self.problem.is_some() {
            return Some(t!("server_why_offline").into());
        }
        if self.waits() {
            return Some(t!("server_why_busy").into());
        }
        match device {
            None => Some(t!("server_why_no_device").into()),
            // A signed file leaves the device alone.
            Some(device) if !device.ready && action != Action::Export => said(
                device.reason.as_ref(),
                t!(
                    "server_why_not_ready",
                    device = words::plain_name(&device.name)
                )
                .into(),
            ),
            Some(_) if !can => said(
                fleet.capabilities.reason.as_ref(),
                t!("server_why_not_allowed").into(),
            ),
            Some(_) => None,
        }
    }

    /// Asks first where the answer matters: when the last try may have worked, when a version is replaced, and when
    /// the signing key goes into the app. One question covers all that apply, every time.
    fn request(&mut self, action: Action, app: &str, device: &str, auto: bool) -> Task<Message> {
        if self.why_not(action, device).is_some() {
            return Task::none();
        }
        let listed = self.app(app).cloned();
        let misfit = listed.as_ref().and_then(|app| self.misfit(app, device));
        if action != Action::Refresh && misfit.is_some() {
            return Task::none();
        }
        let held = self
            .installations()
            .iter()
            .find(|held| {
                held.device_id == device
                    && match &listed {
                        Some(listed) => held.bundle_id == listed.bundle_id,
                        None => held.app_id == app,
                    }
            })
            .cloned();
        let Some(bundle) = listed
            .as_ref()
            .map(|listed| listed.bundle_id.clone())
            .or(held.as_ref().map(|held| held.bundle_id.clone()))
        else {
            return Task::none();
        };
        let last = self.last(&bundle, device).cloned();
        let mut order = Order::new(action, device, app);
        if action == Action::Install {
            let Some(listed) = &listed else {
                return Task::none();
            };
            order.options = self.options_for(listed, device);
            order.auto_refresh = Some(auto && order.options.renewable());
        }
        // Each install or update that puts the key into an app needs a yes of its own. A refresh doesn't, until the
        // server says so.
        let stopped = [
            last.as_ref().and_then(|last| last.code.as_deref()),
            held.as_ref().and_then(|held| held.attention.as_deref()),
        ]
        .contains(&Some("share_key_confirmation_required"));
        order.confirm_share_key = match action {
            Action::Install => order.options.shares_key(),
            _ => {
                held.as_ref().is_some_and(|held| held.options.shares_key())
                    && (action != Action::Refresh || stopped)
            }
        };

        let (name, on) = (self.app_name(app, &bundle), self.device_name(device));
        let doubtful = last
            .as_ref()
            .is_some_and(|last| last.status == Status::Uncertain)
            || self.starting.as_ref().is_some_and(|starting| {
                starting.bundle == bundle
                    && starting.order.device_id == device
                    && starting.order.action != Action::Export
            });
        let mut questions: Vec<(String, String, String)> = Vec::new();
        if doubtful {
            questions.push((
                t!("server_doubt_title", device = on).into(),
                t!("server_doubt_body", app = name).into(),
                t!("server_doubt_yes").into(),
            ));
        } else if action == Action::Update {
            let new = listed.as_ref().map(words::version).unwrap_or_default();
            let old = held
                .as_ref()
                .and_then(|held| self.app(&held.app_id))
                .map_or_else(|| t!("server_installed_version").into(), words::version);
            questions.push((
                t!("server_update_title", app = name, version = new).into(),
                t!("server_update_body", old = old, device = on).into(),
                t!("server_update").into(),
            ));
        }
        if order.confirm_share_key {
            questions.push((
                t!("server_share_title", app = name).into(),
                t!("server_share_body").into(),
                t!("server_share_yes").into(),
            ));
        }
        let both = questions.len() > 1;
        let mut questions = questions.into_iter();
        let Some((title, body, yes)) = questions.next() else {
            return self.send_unlocked(order);
        };
        let body = questions.fold(body, |all, (title, body, _)| {
            format!("{all}\n\n{title}\n\n{body}")
        });
        self.dialog = Some(Dialog::Question(Question {
            title,
            body,
            yes: if both { t!("server_both").into() } else { yes },
            then: Then::Send(order),
        }));
        Task::none()
    }
}
