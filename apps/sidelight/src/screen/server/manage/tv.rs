//! Pairing an Apple TV with the server: it looks on its own network, the person picks the TV and types the code that
//! shows there. Or the server gets a copy of the pairing this computer has. The server keeps its one place for device
//! work the whole time, so whatever ends this early says so to it.
use std::time::Duration;

use sidelight_utils::apple_tv::{self, PairedTv};

use super::devices::{Act as Devices, Begun, Page};
use super::tv_file;
use super::*;
use crate::defaults::get_data_path;
use crate::enrollment::Private;
use crate::server::api::Device;
use crate::server::manage::{AskSetup, Seen, SetupStep};
use crate::tv_sync;

/// How long the server keeps one pairing going.
const HOLD: Duration = Duration::from_secs(180);
/// By when it has finished with a code, whether or not its answer got here.
const ANSWER: Duration = Duration::from_secs(50);

/// Codes with words of their own here (`manage_tv_…`).
pub(super) const CODES: &[&str] = &[
    "device_not_found",
    "discovery_failed",
    "expired",
    "no_devices",
    "pairing_failed",
    "setup_disabled",
    "time_limit",
];

#[derive(Debug, Clone)]
pub enum Act {
    Find,
    Found(u64, Result<Seen, Error>),
    Pick(String),
    Choose,
    Chosen(u64, Result<(), Error>),
    Code(Private),
    Pair,
    Paired(u64, Result<(), Error>),
    /// The server has let go of it by now.
    Over(u64),
    Cancel,
    /// Let go of on the server, or not, and what to say then.
    Stopped(u64, Option<String>, Result<(), Error>),
    /// The Apple TVs paired with this computer.
    FromHere,
    Copied(u64, Result<(), tv_sync::Error>),
    /// With a file made on another computer.
    File(tv_file::Act),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Finding,
    Choosing,
    Selecting,
    Code,
    Pairing,
}

struct Run {
    stage: Stage,
    seen: Option<Seen>,
    /// Its ID on the server, once that has found any.
    begun: Begun,
    picked: Option<String>,
    cancelling: bool,
    wait: Option<Wait>,
    hold: Option<Wait>,
}

#[derive(Default)]
pub struct State {
    run: Option<Run>,
    code: Private,
    here: Option<Vec<PairedTv>>,
    copying: Option<Wait>,
    pub(super) file: tv_file::State,
}

impl State {
    pub(super) fn active(&self) -> bool {
        self.run.is_some() || self.copying.is_some() || self.file.active()
    }

    /// What the server holds for it, unless the code is already on its way.
    fn hold(&self) -> Option<String> {
        let run = self
            .run
            .as_ref()
            .filter(|run| run.stage != Stage::Pairing)?;
        run.seen.as_ref().map(|seen| seen.setup_id.clone())
    }

    /// Ends a pairing here, and says which the server has to drop. A code already sent is seen through.
    /// A search is dropped, which ends it on the server, unless that has just answered.
    pub(super) fn end(&mut self) -> Option<Begun> {
        let run = self.run.take_if(|run| run.stage != Stage::Pairing)?;
        self.code = Private::default();
        Some(run.begun)
    }

    fn name(&self) -> Option<String> {
        let run = self.run.as_ref()?;
        let picked = run
            .seen
            .as_ref()?
            .devices
            .iter()
            .find(|tv| Some(&tv.id) == run.picked.as_ref())?;
        Some(tv_name(&picked.name))
    }

    pub(super) fn made_up(&mut self, seen: Seen, code: bool) {
        self.run = Some(Run {
            begun: Begun::known(seen.setup_id.clone()),
            stage: if code { Stage::Code } else { Stage::Choosing },
            picked: seen.devices.first().map(|tv| tv.id.clone()),
            seen: Some(seen),
            cancelling: false,
            wait: None,
            hold: None,
        });
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        self.run.as_ref()?.wait.as_ref().map(|wait| wait.id)
    }

    #[cfg(test)]
    pub(super) fn typed(&self) -> &str {
        &self.code.0
    }
}

fn tv_name(name: &str) -> String {
    match say::plain_name(name) {
        name if name.is_empty() => "Apple TV".into(),
        name => name,
    }
}

/// Sends the code once. If the answer is lost, the server's record says whether it saved the pairing, once it has had
/// the time to.
pub(super) async fn pair(
    linked: Linked,
    device: String,
    setup: String,
    code: Private,
) -> Result<(), Error> {
    let until = tokio::time::Instant::now() + ANSWER;
    let paired = ask::pair_tv(&linked, &device, &setup, &code).await;
    drop(code);
    if paired != Err(Error::Unknown) {
        return paired;
    }
    if settled(&linked, &device, until).await {
        return Ok(());
    }
    let _ = ask::cancel_tv(&linked, &device, &setup).await;
    Err(Error::Unknown)
}

/// Whether the server says, by then, that it has a pairing.
pub(super) async fn settled(linked: &Linked, device: &str, until: tokio::time::Instant) -> bool {
    loop {
        match ask::setup(linked, device, &AskSetup::Look).await {
            Ok(now) if now.enrolled => return true,
            _ if tokio::time::Instant::now() > until => return false,
            _ => tokio::time::sleep(Duration::from_secs(3)).await,
        }
    }
}

impl Linked {
    /// For copying an Apple TV's pairing, with the management token.
    fn tv_copy(&self) -> Result<tv_sync::Details, tv_sync::Error> {
        let token = self.management_token().ok_or(tv_sync::Error::Token)?;
        tv_sync::Details::new(&self.record.origin.text(), token)
    }
}

impl Server {
    pub(super) fn why_tv(&self, device: &str, error: &Error) -> String {
        self.why(error, |code| {
            coded("manage_tv_", CODES, code).or_else(|| self.setup_words(device, code))
        })
    }

    fn tv_job<T, F>(
        &self,
        device: &str,
        work: impl FnOnce(Linked, String) -> F + Send + 'static,
        done: impl Fn(u64, T) -> Act + Send + 'static,
    ) -> Option<(Wait, Tasks)>
    where
        F: Future<Output = T> + 'static,
        T: Send + 'static,
    {
        let (id, whose) = (device.to_owned(), device.to_owned());
        self.job(
            Access::Management,
            move |linked| work(linked, id),
            move |id, answer| Devices::Pair(whose.clone(), done(id, answer)),
        )
    }

    fn tv_step(&mut self, device: &str, stage: Stage, job: Option<(Wait, Tasks)>) -> Tasks {
        let Some((wait, task)) = job else {
            return Task::none();
        };
        if let Some(run) = &mut self.manage.devices.page(device).tv.run {
            (run.stage, run.wait) = (stage, Some(wait));
        }
        task
    }

    /// The screen closed. A code already sent is seen through; anything before that would only hold up the server.
    pub(super) fn leave_tv(&mut self, device: &str) {
        let tv = &mut self.manage.devices.page(device).tv;
        (tv.code, tv.here) = (Private::default(), None);
        tv.file.leave();
        let Some(run) = &mut tv.run else {
            return;
        };
        match run.stage {
            Stage::Pairing => {}
            // What it holds isn't known until it answers, and is let go of then.
            Stage::Finding => run.cancelling = true,
            _ => {
                let (hold, whose) = (tv.hold(), device.to_owned());
                tv.run = None;
                if let Some(hold) = hold {
                    self.aside(
                        |linked| async move { ask::cancel_tv(&linked, &whose, &hold).await },
                    );
                }
            }
        }
    }

    /// Lets the server drop the pairing, then says `why`, or that it was cancelled.
    fn stop_tv(&mut self, device: &str, why: Option<String>) -> Tasks {
        let tv = &mut self.manage.devices.page(device).tv;
        tv.code = Private::default();
        let hold = tv.hold();
        let Some(run) = &mut tv.run else {
            return Task::none();
        };
        (run.cancelling, run.wait) = (true, None);
        let Some(hold) = hold else {
            return self.tv_over(
                device,
                why.unwrap_or_else(|| t!("manage_setup_cancelled").into()),
                false,
            );
        };
        let stage = run.stage;
        let job = self.tv_job(
            device,
            move |linked, id| async move { ask::cancel_tv(&linked, &id, &hold).await },
            move |id, done| Act::Stopped(id, why.clone(), done),
        );
        if job.is_none() {
            self.manage.devices.page(device).tv.run = None;
        }
        self.tv_step(device, stage, job)
    }

    /// It's over. What the server has on record decides, whatever became of the answers.
    pub(super) fn tv_over(&mut self, device: &str, said: String, warns: bool) -> Tasks {
        let page = self.manage.devices.page(device);
        (page.tv.run, page.tv.code) = (None, Private::default());
        page.setup.settle = Some(SetupStep::Receive);
        self.step_over(device, said, warns)
    }

    pub(super) fn on_tv(&mut self, device: String, act: Act) -> Tasks {
        let free = self
            .manage
            .devices
            .pages()
            .get(&device)
            .is_some_and(|page| self.setup_free(page));
        let page = self.manage.devices.page(&device);
        let tv = &mut page.tv;
        match act {
            Act::Find if free => {
                let (tell, begun) = Begun::new();
                let job = self.tv_job(
                    &device,
                    |linked, id| async move {
                        let seen = ask::find_tvs(&linked, &id).await;
                        if let Ok(seen) = &seen {
                            let _ = tell.send(seen.setup_id.clone());
                        }
                        seen
                    },
                    Act::Found,
                );
                let hold = self.tv_job(
                    &device,
                    |_, _| tokio::time::sleep(HOLD),
                    |id, ()| Act::Over(id),
                );
                let (Some((wait, find)), Some((hold, over))) = (job, hold) else {
                    return Task::none();
                };
                let page = self.manage.devices.page(&device);
                (page.setup.problem, page.setup.notice) = (None, None);
                page.tv.run = Some(Run {
                    stage: Stage::Finding,
                    seen: None,
                    begun,
                    picked: None,
                    cancelling: false,
                    wait: Some(wait),
                    hold: Some(hold),
                });
                return Task::batch([find, over]);
            }
            Act::Found(id, seen) => {
                let Some(run) = tv.run.as_mut().filter(|run| run.stage == Stage::Finding) else {
                    return Task::none();
                };
                if !answers(&mut run.wait, id) {
                    return Task::none();
                }
                let cancelled = run.cancelling;
                match self.heard(seen) {
                    Ok(seen) => {
                        if let Some(run) = &mut self.manage.devices.page(&device).tv.run {
                            run.picked =
                                (seen.devices.len() == 1).then(|| seen.devices[0].id.clone());
                            (run.seen, run.stage) = (Some(seen), Stage::Choosing);
                        }
                        if cancelled {
                            return self.stop_tv(&device, None);
                        }
                    }
                    Err(_) if cancelled => {
                        return self.tv_over(&device, t!("manage_setup_cancelled").into(), false);
                    }
                    Err(Error::Unknown) => {
                        return self.tv_over(&device, t!("manage_tv_find_unsure").into(), true);
                    }
                    Err(error) => {
                        let why = self.why_tv(&device, &error);
                        return self.tv_over(&device, why, true);
                    }
                }
            }
            Act::Pick(id) => {
                if let Some(run) = &mut tv.run {
                    run.picked = Some(id);
                }
            }
            Act::Choose => {
                let Some(run) = tv
                    .run
                    .as_ref()
                    .filter(|run| run.stage == Stage::Choosing && !run.cancelling)
                else {
                    return Task::none();
                };
                let (Some(picked), Some(hold)) = (run.picked.clone(), tv.hold()) else {
                    return Task::none();
                };
                page.setup.problem = None;
                let job =
                    self.tv_job(
                        &device,
                        move |linked, id| async move {
                            ask::choose_tv(&linked, &id, &hold, &picked).await
                        },
                        Act::Chosen,
                    );
                return self.tv_step(&device, Stage::Selecting, job);
            }
            Act::Chosen(id, chosen) => {
                let Some(run) = tv
                    .run
                    .as_mut()
                    .filter(|run| run.stage == Stage::Selecting && !run.cancelling)
                else {
                    return Task::none();
                };
                if !answers(&mut run.wait, id) {
                    return Task::none();
                }
                match self.heard(chosen) {
                    Ok(()) => {
                        if let Some(run) = &mut self.manage.devices.page(&device).tv.run {
                            run.stage = Stage::Code;
                        }
                    }
                    Err(Error::Unknown) => {
                        return self.stop_tv(&device, Some(t!("manage_tv_choice_unsure").into()));
                    }
                    Err(error) => {
                        let why = self.why_tv(&device, &error);
                        return self.tv_over(&device, why, true);
                    }
                }
            }
            Act::Code(typed) => (tv.code, page.setup.problem) = (typed, None),
            Act::Pair => {
                let code = |run: &&Run| run.stage == Stage::Code && !run.cancelling;
                let (Some(_), Some(hold)) = (tv.run.as_ref().filter(code), tv.hold()) else {
                    return Task::none();
                };
                let digits: Private = tv
                    .code
                    .0
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
                    .into();
                if digits.0.len() != 6 || !digits.0.bytes().all(|b| b.is_ascii_digit()) {
                    page.setup.say(t!("manage_tv_digits"), true);
                    return Task::none();
                }
                if !self.unlocked() {
                    return Task::none();
                }
                self.manage.devices.page(&device).tv.code = Private::default();
                let job = self.tv_job(
                    &device,
                    move |linked, id| pair(linked, id, hold, digits),
                    Act::Paired,
                );
                return self.tv_step(&device, Stage::Pairing, job);
            }
            Act::Paired(id, paired) => {
                let name = tv.name().unwrap_or_else(|| "Apple TV".into());
                let Some(run) = tv.run.as_mut().filter(|run| run.stage == Stage::Pairing) else {
                    return Task::none();
                };
                if !answers(&mut run.wait, id) {
                    return Task::none();
                }
                let (said, warns): (String, bool) = match self.heard(paired) {
                    Ok(()) => (t!("manage_tv_paired_with", tv = name).into(), false),
                    Err(Error::Unknown) => (t!("manage_tv_pair_unsure").into(), true),
                    Err(error) => (self.why_tv(&device, &error), true),
                };
                let task = self.tv_over(&device, said, warns);
                self.manage.devices.page(&device).setup.settle =
                    warns.then_some(SetupStep::Receive);
                return task;
            }
            Act::Over(id) => {
                let Some(run) = &mut tv.run else {
                    return Task::none();
                };
                if answers(&mut run.hold, id) && matches!(run.stage, Stage::Choosing | Stage::Code)
                {
                    return self.tv_over(&device, t!("manage_tv_expired").into(), true);
                }
            }
            Act::Cancel => {
                let Some(run) = tv.run.as_mut().filter(|run| !run.cancelling) else {
                    return Task::none();
                };
                match run.stage {
                    Stage::Finding => run.cancelling = true,
                    Stage::Pairing => {
                        // Its code is on its way, so only the server's record can say what came of it.
                        let hold = run.seen.as_ref().map(|seen| seen.setup_id.clone());
                        (run.stage, run.wait) = (Stage::Code, None);
                        if hold.is_some() {
                            return self.stop_tv(&device, None);
                        }
                    }
                    _ => return self.stop_tv(&device, None),
                }
            }
            Act::Stopped(id, why, done) => {
                let Some(run) = &mut tv.run else {
                    return Task::none();
                };
                if !answers(&mut run.wait, id) {
                    return Task::none();
                }
                let sure = self.heard(done) != Err(Error::Unknown);
                let (said, warns): (String, bool) = match why {
                    Some(why) => (why, true),
                    None if sure => (t!("manage_setup_cancelled").into(), false),
                    None => (t!("manage_tv_cancel_unsure").into(), true),
                };
                return self.tv_over(&device, said, warns);
            }
            Act::FromHere => {
                tv.here = match (tv.here.take(), self.fake) {
                    (Some(_), _) => None,
                    (None, true) => Some(Vec::new()),
                    (None, false) => Some(apple_tv::paired(&get_data_path())),
                };
            }
            Act::Copied(id, copied) => {
                if !answers(&mut tv.copying, id) {
                    return Task::none();
                }
                let (said, warns): (String, bool) = match copied {
                    Ok(()) => (t!("manage_setup_paired").into(), false),
                    Err(error) => (copy_words(error), true),
                };
                return self.tv_over(&device, said, warns);
            }
            Act::File(act) => return self.on_tv_file(device, act),
            Act::Find => {}
        }
        Task::none()
    }

    pub(super) fn ask_copy_tv(&self, device: &str, tv: &str) -> Option<(String, String, String)> {
        let here = self.manage.devices.pages().get(device)?.tv.here.as_ref()?;
        let tv = here.iter().find(|listed| listed.udid == tv)?;
        let title = t!(
            "manage_tv_copy_title",
            tv = tv_name(tv.shown_name()),
            device = self.device_name(device)
        );
        let origin = self.record.as_ref()?.origin.text();
        let body = format!("{origin}\n\n{}", t!("tv_sync_consent"));
        Some((title.into(), body, t!("tv_sync_send").into()))
    }

    /// Sends the pairing this computer has, once.
    pub(super) fn copy_tv(&mut self, device: String, tv: String) -> Tasks {
        let Some(page) = self
            .manage
            .devices
            .pages()
            .get(&device)
            .filter(|page| self.setup_free(page))
        else {
            return Task::none();
        };
        let found = page
            .tv
            .here
            .iter()
            .flatten()
            .find(|listed| listed.udid == tv)
            .cloned();
        let (Some(tv), Some(target)) = (found, self.device(&device)) else {
            return Task::none();
        };
        let target = tv_sync::Target {
            id: target.id.clone(),
            name: target.name.clone(),
        };
        let job = self.tv_job(
            &device,
            move |linked, _| async move {
                tv_sync::send(linked.tv_copy()?, get_data_path(), tv, target).await
            },
            Act::Copied,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let page = self.manage.devices.page(&device);
        (page.tv.copying, page.setup.problem, page.setup.notice) = (Some(wait), None, None);
        task
    }

    pub(super) fn view_tv<'a>(
        &'a self,
        look: Look,
        device: &Device,
        page: &'a Page,
        on: bool,
    ) -> Vec<Element<'a, super::super::Message>> {
        let send = |act| Devices::Pair(device.id.clone(), act);
        if page.tv.copying.is_some() {
            return vec![fine(t!("manage_tv_copying"), look.dim)];
        }
        if page.tv.file.active() {
            return vec![fine(t!("manage_tv_file_sending"), look.dim)];
        }
        let Some(run) = &page.tv.run else {
            return if on {
                self.view_find_tv(look, device, page)
            } else {
                Vec::new()
            };
        };
        let label = if run.cancelling {
            t!("manage_cancelling")
        } else {
            t!("cancel")
        };
        let cancel = small(
            look,
            label.into(),
            None,
            self.may(!run.cancelling, send(Act::Cancel)),
        );
        let working = |said: String, cancel| vec![fine(said, look.dim), cancel];
        match run.stage {
            Stage::Finding => working(t!("manage_tv_finding").into(), cancel),
            Stage::Selecting => working(t!("manage_tv_selecting").into(), cancel),
            Stage::Pairing => working(t!("manage_tv_pairing").into(), cancel),
            Stage::Choosing => {
                let devices = run
                    .seen
                    .as_ref()
                    .map(|seen| seen.devices.as_slice())
                    .unwrap_or_default();
                let title = match devices.len() {
                    1 => t!("manage_tv_this"),
                    _ => t!("manage_tv_which"),
                };
                let rows = devices.iter().map(|tv| {
                    let on = run.picked.as_ref() == Some(&tv.id);
                    pick(
                        look,
                        tv_name(&tv.name),
                        None,
                        on,
                        send(Act::Pick(tv.id.clone())),
                    )
                });
                let go = self.may(run.picked.is_some() && !run.cancelling, send(Act::Choose));
                vec![
                    body(title, look.text),
                    Column::from_iter(rows).spacing(2).into(),
                    fine(t!("manage_tv_hint"), look.dim),
                    row![
                        small(look, t!("manage_tv_show_code").into(), None, go),
                        cancel
                    ]
                    .spacing(8)
                    .into(),
                ]
            }
            Stage::Code => {
                let name = page.tv.name().unwrap_or_else(|| "Apple TV".into());
                let go = self.may(!run.cancelling, send(Act::Pair));
                let id = device.id.clone();
                let input = parts::text_field(look, "", &page.tv.code.0);
                let input = match run.cancelling {
                    true => input,
                    false => input.on_input(move |typed| {
                        Devices::Pair(id.clone(), Act::Code(typed.into())).into()
                    }),
                };
                let input = appearance::field_ring(look, input.on_submit_maybe(go.clone()));
                vec![
                    body(t!("manage_tv_shows", tv = name), look.text),
                    parts::labelled(look, t!("manage_tv_code"), appearance::left_to_right(input))
                        .into(),
                    row![small(look, t!("manage_tv_pair").into(), None, go), cancel]
                        .spacing(8)
                        .into(),
                ]
            }
        }
    }

    fn view_find_tv<'a>(
        &'a self,
        look: Look,
        device: &Device,
        page: &'a Page,
    ) -> Vec<Element<'a, super::super::Message>> {
        let send = |act| Devices::Pair(device.id.clone(), act);
        let trust = match self.is_admin() {
            true => t!("manage_pair_trust"),
            false => t!("manage_pair_trust_user"),
        };
        let free = self.setup_free(page);
        let mut inside = vec![
            body(t!("manage_tv_help"), look.text),
            fine(trust, look.dim),
            row![
                small(
                    look,
                    t!("manage_tv_find").into(),
                    Some(Symbol::Tv),
                    self.may(free, send(Act::Find))
                ),
                small(
                    look,
                    t!("manage_tv_from_here").into(),
                    None,
                    Some(send(Act::FromHere).into())
                ),
                small(
                    look,
                    t!("manage_tv_file_use").into(),
                    None,
                    Some(send(Act::File(tv_file::Act::Show)).into())
                ),
            ]
            .spacing(8)
            .wrap()
            .into(),
        ];
        match page.tv.here.as_deref() {
            None => {}
            Some([]) => inside.push(fine(
                t!("manage_tv_none_here", button = t!("tv_pair_menu")),
                look.dim,
            )),
            Some(here) => {
                inside.push(fine(t!("manage_tv_copy_help"), look.dim));
                for tv in here {
                    let sure = Sure::CopyTv(device.id.clone(), tv.udid.clone());
                    let button = self.sure_button(look, t!("tv_sync_send"), free, sure);
                    let name =
                        words(tv_name(tv.shown_name()), appearance::TEXT, look.text).width(Fill);
                    inside.push(row![name, button].spacing(8).align_y(Center).into());
                }
            }
        }
        inside.extend(self.view_tv_file(look, device, page));
        inside
    }
}

fn copy_words(error: tv_sync::Error) -> String {
    use tv_sync::Error as Copy;
    match error {
        Copy::Token => t!("manage_ran_out"),
        Copy::Address | Copy::Server => t!("server_error_unreachable"),
        Copy::Disabled => t!("manage_tv_setup_disabled"),
        Copy::Missing => t!("manage_tv_device_not_found"),
        Copy::Occupied => t!("manage_setup_already_enrolled"),
        Copy::Busy => t!("server_code_busy"),
        Copy::Pairing => t!("manage_tv_copy_bad", button = t!("tv_pair_menu")),
        Copy::Unknown => t!("manage_tv_copy_unsure"),
    }
    .into()
}
