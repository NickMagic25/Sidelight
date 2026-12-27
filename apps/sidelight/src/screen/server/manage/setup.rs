//! One device's setup, step by step: pairing (`usb`, `tv`), Tailscale unless the server's deployment brings its own, a
//! check of the connection, and what else an install needs. The server's own record decides how a step went.
use std::time::Duration;

use super::devices::{Act as Devices, Begun, Page};
use iced::widget::column;

use super::*;
use crate::enrollment::Private;
use crate::server::api::{Device, Platform};
use crate::server::manage::{AskSetup, Outcome, Setup, SetupStep};

/// How often a step started here is looked at, and one that runs elsewhere. The web page's own pace.
const STEP: Duration = Duration::from_secs(2);
const ELSEWHERE: Duration = Duration::from_secs(5);

/// Codes with words of their own here (`manage_setup_…`).
pub(super) const CODES: &[&str] = &[
    "address_invalid",
    "address_pinned",
    "already_enrolled",
    "approval_required",
    "cancelled",
    "code_mismatch",
    "device_identity_mismatch",
    "device_not_found",
    "device_offline",
    "device_unreachable",
    "enrollment_invalid",
    "not_allowed",
    "not_configured",
    "not_enrolled",
    "not_linked",
    "owner_mismatch",
    "pairing_failed",
    "pairing_refused",
    "route_unconfirmed",
    "save_failed",
    "server_changed",
    "service_unavailable",
    "setup_expired",
    "sign_in_required",
    "tailscale_unavailable",
    "time_limit",
    "trust_refused",
];
/// The same troubles when the deployment runs Tailscale (`manage_setup_net_…`): nothing here can sign the server in.
pub(super) const EXTERNAL: &[&str] = &[
    "device_not_found",
    "device_unreachable",
    "not_configured",
    "owner_mismatch",
    "server_changed",
];
const UNCONNECTED: &[&str] = &[
    "approval_required",
    "sign_in_required",
    "tailscale_unavailable",
    "not_linked",
];
/// What only whoever runs the server can put right, for someone who doesn't (`manage_setup_user_…`).
pub(super) const FOR_USERS: &[&str] = &["address_pinned", "save_failed"];
/// The same with the deployment's Tailscale (`manage_setup_usernet_…`).
pub(super) const FOR_USERS_EXTERNAL: &[&str] =
    &["device_not_found", "device_unreachable", "owner_mismatch"];
const ASK_CONNECTION: &[&str] = &[
    "not_configured",
    "server_changed",
    "approval_required",
    "sign_in_required",
    "not_linked",
];
/// Connecting to Tailscale again puts these right.
const RELINK: &[&str] = &["sign_in_required", "approval_required", "not_linked"];

#[derive(Debug, Clone)]
pub enum Act {
    /// How it stands, asked for by hand.
    Look,
    Looked(u64, Result<Setup, Error>),
    /// Time to look again.
    Due(u64),
    Link,
    /// Tailscale's own sign-in page, in the browser.
    OpenTailscale,
    Address(String),
    Probe,
    Started(u64, SetupStep, Result<Setup, Error>),
    Followed(u64, Result<Setup, Error>),
    Cancel,
}

/// A step started here.
struct Run {
    step: SetupStep,
    id: String,
    /// It was saved before this step, so that says nothing about how the step went.
    before: bool,
    slow: bool,
    cancelling: bool,
}

#[derive(Default)]
pub struct State {
    /// How the server says it stands.
    pub(super) now: Option<Setup>,
    look: Option<Wait>,
    timer: Option<Wait>,
    starting: Option<Wait>,
    /// The ID of the one starting.
    begun: Option<Begun>,
    /// Management was locked before the server had answered the start: it's cancelled there once it has.
    ending: bool,
    run: Option<Run>,
    /// A step may have started, but its ID never got here.
    lost: bool,
    /// The last try says that Tailscale needs another go.
    relink: bool,
    /// A check worked just now: a saved address alone doesn't prove that one did.
    checked: bool,
    /// What was typed, or else the saved one.
    address: Option<String>,
    pub(super) problem: Option<String>,
    pub(super) notice: Option<String>,
    /// How this step ended isn't the last word: the next look says whether it was saved.
    pub(super) settle: Option<SetupStep>,
}

impl State {
    pub(super) fn goes_on(&self) -> bool {
        self.run.is_some() || self.starting.is_some()
    }

    /// Looking stops while nobody sees it.
    pub(super) fn leave(&mut self) {
        self.pause();
        self.address = None;
    }

    /// Management ended. An address being typed stays.
    pub(super) fn pause(&mut self) {
        (self.look, self.timer) = (None, None);
        (self.problem, self.notice) = (None, None);
        if !self.goes_on() {
            (self.now, self.relink, self.checked) = (None, false, false);
        }
    }

    /// The step under way.
    fn step(&self) -> Option<String> {
        self.run.as_ref().map(|run| run.id.clone())
    }

    /// Ends the step here, and says which the server has to end.
    pub(super) fn end(&mut self) -> Option<Begun> {
        if let Some(run) = self.run.take() {
            return Some(Begun::known(run.id));
        }
        self.ending = self.starting.is_some();
        self.begun.take()
    }

    fn elsewhere(&self) -> bool {
        self.run.is_none() && self.now.as_ref().is_some_and(|now| now.step().is_some())
    }

    fn keep(&mut self, now: Setup) {
        if self.address.is_none() && !now.address.is_empty() {
            self.address = Some(now.address.clone());
        }
        if now.step().is_none() {
            self.lost = false;
        }
        self.now = Some(now);
    }

    fn saved(&self, step: SetupStep) -> bool {
        self.now.as_ref().is_some_and(|now| match step {
            SetupStep::Receive => now.enrolled,
            SetupStep::Link => now.connected(),
            SetupStep::Probe => false,
        })
    }

    pub(super) fn say(&mut self, said: impl Into<String>, warns: bool) {
        let said = Some(said.into());
        (self.problem, self.notice) = if warns { (said, None) } else { (None, said) };
    }

    pub(super) fn made_up(&mut self, now: Setup, running: Option<SetupStep>) {
        self.keep(now);
        self.run = running.map(|step| Run {
            step,
            id: "1".into(),
            before: false,
            slow: false,
            cancelling: false,
        });
    }

    #[cfg(test)]
    pub(super) fn typed(&self) -> Option<&str> {
        self.address.as_deref()
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> [Option<u64>; 3] {
        [&self.look, &self.starting, &self.timer].map(|wait| wait.as_ref().map(|wait| wait.id))
    }
}

/// Tailscale gives out 100.64.0.0/10 and fd7a:115c:a1e0::/48.
pub(super) fn is_tailscale(address: &str) -> bool {
    match address.parse() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        Err(_) => false,
    }
}

fn done_words(step: SetupStep) -> String {
    match step {
        SetupStep::Receive => t!("manage_setup_done_pair"),
        SetupStep::Link => t!("manage_setup_done_link"),
        SetupStep::Probe => t!("manage_setup_done_check"),
    }
    .into()
}

impl Server {
    /// A code of the setup's in words, for who's linked and for how the server reaches its devices.
    pub(super) fn setup_words(&self, device: &str, code: &str) -> Option<String> {
        let now = self
            .manage
            .devices
            .pages()
            .get(device)
            .and_then(|page| page.setup.now.as_ref());
        let external = now.is_some_and(Setup::external);
        if !self.is_admin() {
            if external && FOR_USERS_EXTERNAL.contains(&code) {
                return coded("manage_setup_usernet_", FOR_USERS_EXTERNAL, code);
            }
            if code == "tailscale_unavailable" || external && ASK_CONNECTION.contains(&code) {
                return Some(t!("manage_setup_user_connection").into());
            }
            if FOR_USERS.contains(&code) {
                return coded("manage_setup_user_", FOR_USERS, code);
            }
        }
        if external && UNCONNECTED.contains(&code) {
            return Some(t!("manage_setup_net_unconnected").into());
        }
        let net = external
            .then(|| coded("manage_setup_net_", EXTERNAL, code))
            .flatten();
        net.or_else(|| coded("manage_setup_", CODES, code))
    }

    pub(super) fn why_setup(&self, device: &str, error: &Error) -> String {
        self.why(error, |code| self.setup_words(device, code))
    }

    fn setup_job<M>(&self, device: &str, what: AskSetup, done: M) -> Option<(Wait, Tasks)>
    where
        M: Fn(u64, Result<Setup, Error>) -> Act + Send + 'static,
    {
        let (id, whose) = (device.to_owned(), device.to_owned());
        self.job(
            Access::Management,
            move |linked| async move { ask::setup(&linked, &id, &what).await },
            move |id, now| Devices::Setup(whose.clone(), done(id, now)),
        )
    }

    /// Follows a step started here before, or looks how the setup stands.
    pub(super) fn resume_setup(&mut self, device: &str) -> Tasks {
        match self.manage.devices.page(device).setup.run.is_some() {
            true => self.follow(device, false),
            false => self.look_at_setup(device),
        }
    }

    pub(super) fn look_at_setup(&mut self, device: &str) -> Tasks {
        let on = self
            .fleet
            .as_ref()
            .is_some_and(|fleet| fleet.capabilities.web_setup);
        let state = &mut self.manage.devices.page(device).setup;
        if state.run.is_some() || state.starting.is_some() {
            return Task::none();
        }
        if !on {
            state.now = Some(Setup::default());
            return Task::none();
        }
        let Some((wait, task)) = self.setup_job(device, AskSetup::Look, Act::Looked) else {
            return Task::none();
        };
        let state = &mut self.manage.devices.page(device).setup;
        (state.look, state.timer) = (Some(wait), None);
        task
    }

    fn follow(&mut self, device: &str, cancel: bool) -> Tasks {
        let Some(id) = self.manage.devices.page(device).setup.step() else {
            return Task::none();
        };
        let what = if cancel {
            AskSetup::Cancel(id)
        } else {
            AskSetup::Follow(id)
        };
        let Some((wait, task)) = self.setup_job(device, what, Act::Followed) else {
            return Task::none();
        };
        let state = &mut self.manage.devices.page(device).setup;
        (state.look, state.timer) = (Some(wait), None);
        task
    }

    /// Looks again after a while, as long as something happens and the device's screen shows.
    fn plan_setup(&mut self, device: &str) -> Tasks {
        let shows = self.shown && self.manage.at.as_ref() == Some(&Area::Device(device.into()));
        let state = &mut self.manage.devices.page(device).setup;
        state.timer = None;
        let pause = match (&state.run, state.elsewhere() || state.lost) {
            (Some(_), _) => STEP,
            (None, true) => ELSEWHERE,
            (None, false) => return Task::none(),
        };
        let whose = device.to_owned();
        let timer = self.job(
            Access::Management,
            move |_| tokio::time::sleep(pause),
            move |id, ()| Devices::Setup(whose.clone(), Act::Due(id)),
        );
        let Some((wait, task)) = timer.filter(|_| shows) else {
            return Task::none();
        };
        self.manage.devices.page(device).setup.timer = Some(wait);
        task
    }

    /// Nothing else of this device's setup is under way.
    pub(super) fn setup_free(&self, page: &Page) -> bool {
        let state = &page.setup;
        !state.goes_on() && !state.elsewhere() && !page.usb.active() && !page.tv.active()
    }

    fn start_step(&mut self, device: &str, step: SetupStep, what: AskSetup) -> Tasks {
        if !self
            .manage
            .devices
            .pages()
            .get(device)
            .is_some_and(|page| self.setup_free(page))
        {
            return Task::none();
        }
        let (id, whose) = (device.to_owned(), device.to_owned());
        let (tell, begun) = Begun::new();
        let job = self.job(
            Access::Management,
            move |linked| async move {
                let now = ask::setup(&linked, &id, &what).await;
                if let Some(now) = now.as_ref().ok().filter(|now| !now.setup_id.is_empty()) {
                    let _ = tell.send(now.setup_id.clone());
                }
                now
            },
            move |id, now| Devices::Setup(whose.clone(), Act::Started(id, step, now)),
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.devices.page(device).setup;
        (state.look, state.timer, state.problem, state.notice) = (None, None, None, None);
        (state.starting, state.begun, state.settle) = (Some(wait), Some(begun), None);
        task
    }

    pub(super) fn on_setup(&mut self, device: String, act: Act) -> Tasks {
        let state = &mut self.manage.devices.page(&device).setup;
        match act {
            Act::Look => {
                state.problem = None;
                return self.look_at_setup(&device);
            }
            Act::Looked(id, now) => {
                if answers(&mut state.look, id) {
                    self.looked_at_setup(&device, now);
                    return self.plan_setup(&device);
                }
            }
            Act::Due(id) => {
                if answers(&mut state.timer, id) {
                    return self.resume_setup(&device);
                }
            }
            Act::Link => return self.start_step(&device, SetupStep::Link, AskSetup::Link),
            Act::OpenTailscale => {
                let page = state
                    .now
                    .as_ref()
                    .and_then(|now| now.sign_in_page().ok().flatten());
                // The one address from a reply that's opened: only when pressed, and only Tailscale's own.
                if let Some(page) = page.filter(|_| !self.fake)
                    && !super::super::super::general::open_page(&page.0)
                {
                    self.manage
                        .devices
                        .page(&device)
                        .setup
                        .say(t!("server_error_browser"), true);
                }
            }
            Act::Address(typed) => (state.address, state.problem) = (Some(typed), None),
            Act::Probe => {
                let address = state.address.clone().unwrap_or_default().trim().to_owned();
                if !is_tailscale(&address) {
                    state.say(t!("manage_setup_address_invalid"), true);
                    return Task::none();
                }
                return self.start_step(&device, SetupStep::Probe, AskSetup::Probe(address));
            }
            Act::Started(id, step, now) => {
                if answers(&mut state.starting, id) {
                    return self.started_step(&device, step, now);
                }
            }
            Act::Followed(id, now) => {
                if answers(&mut state.look, id) {
                    return self.followed_step(&device, now);
                }
            }
            Act::Cancel => {
                if let Some(run) = state.run.as_mut().filter(|run| !run.cancelling) {
                    run.cancelling = true;
                    return self.follow(&device, true);
                }
            }
        }
        Task::none()
    }

    fn looked_at_setup(&mut self, device: &str, now: Result<Setup, Error>) {
        let now = self.heard(now);
        let why = now
            .as_ref()
            .err()
            .map(|error| self.why_setup(device, error));
        let state = &mut self.manage.devices.page(device).setup;
        match now {
            Ok(now) => state.keep(now),
            // Only its state was asked for: a device that's going has no setup.
            Err(error) if matches!(error.code(), Some("not_configured" | "device_not_found")) => {
                state.now = Some(Setup::default());
            }
            Err(_) => {
                state.problem = state.problem.take().or(why);
                return;
            }
        }
        if let Some(step) = state.settle.take().filter(|step| state.saved(*step)) {
            let said = match step {
                SetupStep::Receive => t!("manage_setup_paired").into(),
                step => done_words(step),
            };
            state.say(said, false);
        }
    }

    fn started_step(&mut self, device: &str, step: SetupStep, now: Result<Setup, Error>) -> Tasks {
        let now = self.heard(now);
        let state = &mut self.manage.devices.page(device).setup;
        state.begun = None;
        if std::mem::take(&mut state.ending) {
            state.lost = matches!(now, Err(Error::Unknown));
            return self.look_at_setup(device);
        }
        let failed: String = match now {
            Ok(now) if !now.setup_id.is_empty() => {
                let state = &mut self.manage.devices.page(device).setup;
                state.relink = false;
                state.run = Some(Run {
                    step,
                    id: now.setup_id.clone(),
                    before: state.saved(step),
                    slow: false,
                    cancelling: false,
                });
                return self.take_step(device, now);
            }
            Ok(_) => t!("manage_setup_not_started").into(),
            Err(Error::Unknown) => {
                self.manage.devices.page(device).setup.lost = true;
                t!("manage_setup_start_unsure").into()
            }
            Err(error) => self.why_setup(device, &error),
        };
        let told = self.say_setup(device, failed, true);
        Task::batch([told, self.look_at_setup(device)])
    }

    /// How a step started here stands, or how it ended.
    fn take_step(&mut self, device: &str, now: Setup) -> Tasks {
        let (outcome, code) = (now.outcome, now.code.clone());
        let state = &mut self.manage.devices.page(device).setup;
        let running = now.step();
        state.keep(now);
        let Some(run) = &mut state.run else {
            return Task::none();
        };
        if outcome == Some(Outcome::Working) || outcome.is_none() && running == Some(run.step) {
            run.slow = false;
            return self.plan_setup(device);
        }
        let (step, before) = (run.step, run.before);
        state.run = None;
        let saved = !before && state.saved(step);
        let failed = outcome == Some(Outcome::Failed);
        state.relink = step != SetupStep::Receive && failed && RELINK.contains(&code.as_str());
        if step == SetupStep::Probe {
            state.checked = outcome == Some(Outcome::Succeeded);
        }
        let (said, warns): (String, bool) = match outcome {
            _ if saved => (done_words(step), false),
            Some(Outcome::Succeeded) => (done_words(step), false),
            Some(Outcome::Cancelled) => (t!("manage_setup_cancelled").into(), false),
            _ if code.is_empty() => (t!("manage_setup_unfinished").into(), true),
            _ => (self.why_setup(device, &ask::refusal(&code)), true),
        };
        self.step_over(device, said, warns)
    }

    /// What came of a step, on its screen, or at the top of the page if that isn't open.
    pub(super) fn step_over(&mut self, device: &str, said: String, warns: bool) -> Tasks {
        let mut tasks = vec![self.look(false), self.say_setup(device, said, warns)];
        if self.setup_shows(device) {
            tasks.push(self.look_at_setup(device));
        }
        Task::batch(tasks)
    }

    fn setup_shows(&self, device: &str) -> bool {
        let at = self.manage.at.as_ref() == Some(&Area::Device(device.into()));
        self.shown && self.unlocked() && at
    }

    /// Says it on the device's screen, and at the top of the page unless that shows it. What was asked before
    /// management last ended is said at the top only.
    fn say_setup(&mut self, device: &str, said: String, warns: bool) -> Tasks {
        let ours = !self.is_late();
        if ours {
            let setup = &mut self.manage.devices.page(device).setup;
            setup.say(said.clone(), warns);
        }
        if ours && self.setup_shows(device) {
            return to_top();
        }
        self.tell(format!("{}: {said}", self.device_name(device)), warns)
    }

    fn followed_step(&mut self, device: &str, now: Result<Setup, Error>) -> Tasks {
        let gone =
            |error: &Error| matches!(error.code(), Some("setup_expired" | "invalid_request"));
        match self.heard(now) {
            Ok(now) => self.take_step(device, now),
            Err(error) if gone(&error) => {
                // The server no longer has its result, so how things stand has to do.
                let state = &mut self.manage.devices.page(device).setup;
                state.settle = state
                    .run
                    .take()
                    .filter(|run| !run.before)
                    .map(|run| run.step);
                state.say(t!("manage_setup_setup_expired"), true);
                self.look_at_setup(device)
            }
            Err(_) => {
                if let Some(run) = &mut self.manage.devices.page(device).setup.run {
                    (run.slow, run.cancelling) = (true, false);
                }
                self.plan_setup(device)
            }
        }
    }

    // ---- On screen

    pub(super) fn view_setup<'a>(
        &'a self,
        look: Look,
        device: &'a Device,
        page: &'a Page,
    ) -> Element<'a, super::super::Message> {
        let state = &page.setup;
        let title = t!("manage_setup").into_owned();
        let mut top = column![].spacing(8);
        if let Some(notice) = &state.notice {
            top = top.push(body(notice.clone(), look.green));
        }
        if let Some(problem) = &state.problem {
            top = top.push(body(problem.clone(), look.red));
        }
        let Some(now) = &state.now else {
            let top = match &state.problem {
                None => top.push(fine(t!("server_loading"), look.dim)),
                Some(_) => {
                    let again = Devices::Setup(device.id.clone(), Act::Look);
                    top.push(small(
                        look,
                        t!("server_try_again").into(),
                        None,
                        Some(again.into()),
                    ))
                }
            };
            return form(look, title, vec![top.into()]);
        };
        if !now.enabled {
            let said = match self.is_admin() {
                true => t!("manage_setup_off"),
                false => t!("manage_setup_off_user"),
            };
            return form(look, title, vec![top.push(body(said, look.text)).into()]);
        }
        if state.elsewhere() || state.lost {
            let said = match state.elsewhere() {
                true => t!("manage_setup_elsewhere"),
                false => t!("manage_setup_maybe"),
            };
            top = top.push(fine(said, look.amber_text));
        }

        let tv = device.platform == Platform::Tv;
        let admin = self.is_admin();
        let signs = device
            .signing_team
            .as_deref()
            .is_some_and(|team| !team.is_empty());
        let mut steps: Vec<(Option<SetupStep>, String, bool)> = Vec::new();
        let pair = if tv {
            t!("manage_setup_pair_tv")
        } else {
            t!("manage_setup_pair")
        };
        steps.push((Some(SetupStep::Receive), pair.into(), now.enrolled));
        if !now.external() {
            steps.push((
                Some(SetupStep::Link),
                t!("manage_setup_link").into(),
                now.connected(),
            ));
        }
        steps.push((
            Some(SetupStep::Probe),
            t!("manage_setup_check").into(),
            state.checked,
        ));
        let account = if admin {
            t!("manage_setup_account")
        } else {
            t!("manage_setup_account_user")
        };
        steps.push((None, account.into(), signs));
        let count = steps.len();
        steps.push((None, t!("manage_setup_allow").into(), now.device_writes));
        // The step to do now: the one that runs, or the first that isn't done. A saved address is enough to go past the check.
        let doing = match &state.run {
            Some(run) => steps.iter().position(|(step, ..)| *step == Some(run.step)),
            None => steps.iter().position(|(step, _, done)| {
                !done
                    && !(*step == Some(SetupStep::Probe)
                        && !now.address.is_empty()
                        && now.device_writes)
            }),
        };
        let mut rows = Vec::new();
        for (index, (step, name, done)) in steps.into_iter().enumerate() {
            let on = doing == Some(index);
            let inside = match step {
                Some(SetupStep::Receive) if done => {
                    vec![fine(
                        if tv {
                            t!("manage_tv_paired")
                        } else {
                            t!("manage_usb_paired")
                        },
                        look.dim,
                    )]
                }
                Some(SetupStep::Receive) if tv => self.view_tv(look, device, page, on),
                Some(SetupStep::Receive) => self.view_usb(look, device, page, on),
                Some(SetupStep::Link) => self.view_link(look, device, page, on, done),
                Some(SetupStep::Probe) => self.view_check(look, device, page, tv),
                None if index == count => view_allow(look, now, admin, on, done),
                None => view_signing(look, admin, on, done),
            };
            rows.push(step_row(look, index + 1, name, on, done, inside));
        }
        if doing.is_none() {
            let said = match state.checked {
                true => t!("manage_setup_complete"),
                false => t!("manage_setup_all"),
            };
            rows.push(dim(look, said.into()));
        }
        let said =
            state.notice.is_some() || state.problem.is_some() || state.elsewhere() || state.lost;
        column![]
            .push(said.then(|| container(top).padding([0, 4])))
            .push(boxed(look, title, None, rows))
            .spacing(10)
            .into()
    }

    /// A step that runs: how it goes, and Cancel.
    fn view_running(
        &self,
        look: Look,
        device: &str,
        run: &Run,
        said: String,
    ) -> Vec<Element<'_, super::super::Message>> {
        let label = if run.cancelling {
            t!("manage_cancelling")
        } else {
            t!("cancel")
        };
        let said = match run.slow {
            true => fine(t!("manage_setup_slow"), look.amber_text),
            false => fine(said, look.dim),
        };
        let cancel = self.may(!run.cancelling, Devices::Setup(device.into(), Act::Cancel));
        vec![said, small(look, label.into(), None, cancel)]
    }

    fn view_link(
        &self,
        look: Look,
        device: &Device,
        page: &Page,
        on: bool,
        done: bool,
    ) -> Vec<Element<'_, super::super::Message>> {
        let press = |act| {
            self.may(
                self.setup_free(page),
                Devices::Setup(device.id.clone(), act),
            )
        };
        if let Some(run) = page
            .setup
            .run
            .as_ref()
            .filter(|run| run.step == SetupStep::Link)
        {
            let sign_in: Result<Option<Private>, ()> = page
                .setup
                .now
                .as_ref()
                .map_or(Ok(None), Setup::sign_in_page);
            let (first, waiting) = match &sign_in {
                Err(()) => (
                    fine(t!("manage_link_bad"), look.red),
                    t!("manage_link_running"),
                ),
                Ok(None) => (
                    body(t!("manage_link_same_user"), look.text),
                    t!("manage_link_getting"),
                ),
                Ok(Some(_)) => (
                    body(t!("manage_link_same_user"), look.text),
                    t!("manage_link_waiting"),
                ),
            };
            let mut inside = vec![first];
            if matches!(sign_in, Ok(Some(_))) {
                let open = self.may(true, Devices::Setup(device.id.clone(), Act::OpenTailscale));
                inside.push(small(
                    look,
                    t!("manage_link_open").into(),
                    Some(Symbol::Link),
                    open,
                ));
                inside.push(fine(t!("manage_link_opens"), look.dim));
            }
            inside.extend(self.view_running(look, &device.id, run, waiting.into()));
            return inside;
        }
        match (done, on) {
            (true, _) => {
                let mut inside = vec![fine(t!("manage_link_done"), look.dim)];
                if page.setup.relink {
                    inside.push(small(
                        look,
                        t!("manage_link_again").into(),
                        None,
                        press(Act::Link),
                    ));
                }
                inside
            }
            (false, true) => vec![
                body(t!("manage_link_help"), look.text),
                small(look, t!("manage_setup_link").into(), None, press(Act::Link)),
            ],
            (false, false) => Vec::new(),
        }
    }

    fn view_check<'a>(
        &'a self,
        look: Look,
        device: &Device,
        page: &'a Page,
        tv: bool,
    ) -> Vec<Element<'a, super::super::Message>> {
        let state = &page.setup;
        if let Some(run) = state
            .run
            .as_ref()
            .filter(|run| run.step == SetupStep::Probe)
        {
            return self.view_running(look, &device.id, run, t!("manage_check_running").into());
        }
        let Some(now) = state
            .now
            .as_ref()
            .filter(|now| now.enrolled && now.connected())
        else {
            return Vec::new();
        };
        let mut inside = Vec::new();
        if now.external() {
            inside.push(fine(t!("manage_check_external"), look.dim));
        }
        let help = match (tv, state.checked) {
            (true, true) => t!("manage_check_tv_done"),
            (true, false) => t!("manage_check_tv"),
            (false, true) => t!("manage_check_done"),
            (false, false) => t!("manage_check_help"),
        };
        inside.push(body(help, look.text));
        let free = self.setup_free(page);
        let id = device.id.clone();
        let input = parts::text_field(look, "100.", state.address.as_deref().unwrap_or_default());
        let input = match free {
            true => {
                input.on_input(move |typed| Devices::Setup(id.clone(), Act::Address(typed)).into())
            }
            false => input,
        };
        let press = self.may(free, Devices::Setup(device.id.clone(), Act::Probe));
        let input = appearance::left_to_right(appearance::field_ring(
            look,
            input.on_submit_maybe(press.clone()),
        ));
        inside.push(parts::labelled(look, t!("manage_check_address"), input).into());
        let label = match state.checked {
            true => t!("manage_check_again"),
            false => t!("manage_check"),
        };
        inside.push(small(look, label.into(), None, press));
        inside
    }
}

fn view_signing<'a>(
    look: Look,
    admin: bool,
    on: bool,
    done: bool,
) -> Vec<Element<'a, super::super::Message>> {
    match (done, on, admin) {
        (true, ..) => vec![fine(t!("manage_setup_signs"), look.dim)],
        (false, false, _) => Vec::new(),
        (false, true, false) => vec![body(t!("manage_setup_signs_not_user"), look.text)],
        (false, true, true) => vec![
            body(t!("manage_setup_signs_not"), look.text),
            small(
                look,
                t!("manage_accounts").into(),
                None,
                Some(Message::Open(Area::Accounts).into()),
            ),
        ],
    }
}

fn view_allow<'a>(
    look: Look,
    now: &Setup,
    admin: bool,
    on: bool,
    done: bool,
) -> Vec<Element<'a, super::super::Message>> {
    if !on && !done {
        return Vec::new();
    }
    let said = match (done, admin) {
        (true, _) => fine(t!("manage_setup_allowed"), look.dim),
        (false, true) => body(t!("manage_setup_allow_how"), look.text),
        (false, false) => body(t!("manage_setup_allow_user"), look.text),
    };
    let certificate = admin.then(|| match now.new_certificate {
        true => fine(t!("manage_setup_certificate_on"), look.dim),
        false => fine(t!("manage_setup_certificate"), look.dim),
    });
    std::iter::once(said).chain(certificate).collect()
}

/// One step: its number or a tick, its name, and what there is to do.
fn step_row<'a>(
    look: Look,
    number: usize,
    name: String,
    on: bool,
    done: bool,
    inside: Vec<Element<'a, super::super::Message>>,
) -> Element<'a, super::super::Message> {
    let ink = if on || done { look.text } else { look.dim };
    let mark: Element<'_, _> = match done {
        true => appearance::symbol(Symbol::Check, 14.0, look.green).into(),
        false => words(number.to_string(), appearance::TEXT, ink)
            .font(INTER_SEMIBOLD)
            .into(),
    };
    let name = words(name, appearance::TEXT, ink)
        .font(INTER_SEMIBOLD)
        .width(Fill);
    let mut lines = column![name].spacing(8).width(Fill);
    for part in inside {
        lines = lines.push(part);
    }
    container(row![container(mark).width(16), lines].spacing(8))
        .padding([10, 12])
        .width(Fill)
        .into()
}
