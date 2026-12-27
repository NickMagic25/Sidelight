//! Pairing an iPhone or iPad on this computer's USB with the server. The app asks the server for the one-time code
//! itself, and carries the pairing with the management token, so there's nothing to copy or paste.
use std::time::Duration;

use super::devices::{Act as Devices, Begun, Page};
use super::*;
use crate::enrollment::{self, Private, Target};
use crate::server::api::Device;
use crate::server::manage::{AskSetup, Outcome, SetupStep};

/// How long the server may take to have its code ready.
const READY: u32 = 15;
const PAUSE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub enum Act {
    /// See what's on the cable.
    Check,
    Found(u64, Result<Target, enrollment::Error>),
    Finished(u64, Result<(), Trouble>),
    Cancel,
}

/// Why it wasn't paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// On this computer, or on the way.
    Here(enrollment::Error),
    Server(Error),
}

enum Stage {
    Checking,
    /// Found, and waiting for a yes.
    Found(Target),
    Pairing,
}

#[derive(Default)]
pub struct State {
    stage: Option<(u64, Stage)>,
    /// Dropped to stop: a pairing past the point of return finishes, and says that it can't tell.
    stop: Option<oneshot::Sender<()>>,
    /// The pairing's ID on the server.
    step: Option<Begun>,
}

impl State {
    pub(super) fn active(&self) -> bool {
        matches!(self.stage, Some((_, Stage::Checking | Stage::Pairing)))
    }

    pub(super) fn stop(&mut self) {
        self.stop = None;
    }

    /// Stops a pairing here, and says which the server has to end.
    pub(super) fn end(&mut self) -> Option<Begun> {
        self.stop();
        self.step.take()
    }

    /// Only a pairing goes on. A device found but not agreed to is looked for again.
    pub(super) fn leave(&mut self) {
        if !matches!(self.stage, Some((_, Stage::Pairing))) {
            *self = Self::default();
        }
    }

    pub(super) fn made_up(&mut self, target: Target) {
        self.stage = Some((0, Stage::Found(target)));
    }
}

/// "iPhone · …1A2B": which device is on the cable.
fn label(target: &Target) -> String {
    let id = target.id.0.as_str();
    let end = id.get(id.len().saturating_sub(4)..).unwrap_or_default();
    format!("{} · …{end}", target.class)
}

impl Linked {
    /// For the pairing's own connections, which need the server's one-time code too.
    fn enrollment(&self, code: Private) -> Result<enrollment::Details, enrollment::Error> {
        let token = self.management_token().ok_or(enrollment::Error::Token)?;
        enrollment::Details::new(&self.record.origin.text(), token, code)
    }
}

/// Asks for a code, then carries the pairing. Nothing here is tried twice.
pub(super) async fn pair(
    linked: Linked,
    device: String,
    target: Target,
    mut stop: oneshot::Receiver<()>,
    begun: oneshot::Sender<String>,
) -> Result<(), Trouble> {
    let host = linked.record.origin.host().to_owned();
    let mut now = ask::setup(&linked, &device, &AskSetup::Receive(host))
        .await
        .map_err(Trouble::Server)?;
    let step = now.setup_id.clone();
    if step.is_empty() {
        return Err(Trouble::Server(ask::refusal("not_started")));
    }
    let _ = begun.send(step.clone());
    let mut looks = 0;
    let paired = loop {
        if let Some(code) = now.pairing_code() {
            break match linked.enrollment(code.clone()) {
                Ok(details) => enrollment::enroll(details, target, stop).await,
                Err(error) => Err(error),
            };
        }
        if matches!(now.outcome, Some(Outcome::Failed | Outcome::Cancelled)) {
            return Err(Trouble::Server(ask::refusal(&now.code)));
        }
        if !matches!(stop.try_recv(), Ok(None)) {
            break Err(enrollment::Error::Cancelled);
        }
        if looks == READY {
            break Err(enrollment::Error::Server);
        }
        looks += 1;
        tokio::time::sleep(PAUSE).await;
        // A look that failed is no answer: the next one may be.
        if let Ok(next) = ask::setup(&linked, &device, &AskSetup::Follow(step.clone())).await {
            now = next;
        }
    };
    let error = match paired {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    // The server's own record decides, and it knows best why a pairing failed.
    let after = ask::setup(&linked, &device, &AskSetup::Follow(step.clone())).await;
    if let Ok(now) = &after {
        if now.enrolled {
            return Ok(());
        }
        if now.outcome == Some(Outcome::Failed)
            && !now.code.is_empty()
            && error != enrollment::Error::Cancelled
        {
            return Err(Trouble::Server(ask::refusal(&now.code)));
        }
    }
    let over = after.is_ok_and(|now| {
        now.outcome
            .is_some_and(|outcome| outcome != Outcome::Working)
    });
    if !over && error != enrollment::Error::Unknown {
        // Ends by itself within minutes if this doesn't get there.
        let _ = ask::setup(&linked, &device, &AskSetup::Cancel(step)).await;
    }
    Err(Trouble::Here(error))
}

impl Server {
    pub(super) fn on_usb(&mut self, device: String, act: Act) -> Tasks {
        match act {
            Act::Check => {
                let free = self
                    .manage
                    .devices
                    .pages()
                    .get(&device)
                    .is_some_and(|page| self.setup_free(page));
                if !free || !self.unlocked() || self.fake {
                    return Task::none();
                }
                let (id, whose) = (next_id(), device.clone());
                let (stop, stopped) = oneshot::channel();
                let page = self.manage.devices.page(&device);
                (page.setup.problem, page.setup.notice) = (None, None);
                page.usb = State {
                    stage: Some((id, Stage::Checking)),
                    stop: Some(stop),
                    step: None,
                };
                let found = background::run(Threads::One, move || enrollment::identify(stopped));
                Task::perform(found, move |found| {
                    let found = found.unwrap_or(Err(enrollment::Error::Usb));
                    Devices::Usb(whose.clone(), Act::Found(id, found)).into()
                })
            }
            Act::Found(id, found) => {
                let page = self.manage.devices.page(&device);
                if !matches!(page.usb.stage, Some((now, Stage::Checking)) if now == id) {
                    return Task::none();
                }
                page.usb = State::default();
                match found {
                    Ok(target) => {
                        page.usb.stage = Some((id, Stage::Found(target)));
                        let here = self.manage.at.as_ref() == Some(&Area::Device(device.clone()));
                        match here && self.dialog.is_none() {
                            true => self.on_manage(Message::Ask(Sure::PairUsb(device))),
                            false => Task::none(),
                        }
                    }
                    Err(enrollment::Error::Cancelled) => Task::none(),
                    Err(error) => self.step_over(&device, usb_words(error), true),
                }
            }
            Act::Finished(id, done) => {
                let usb = &mut self.manage.devices.page(&device).usb;
                if !matches!(usb.stage, Some((now, Stage::Pairing)) if now == id) {
                    return Task::none();
                }
                *usb = State::default();
                self.manage.devices.page(&device).setup.settle =
                    done.is_err().then_some(SetupStep::Receive);
                let (said, warns): (String, bool) = match done {
                    Ok(()) => (t!("manage_setup_done_pair").into(), false),
                    Err(Trouble::Here(enrollment::Error::Cancelled)) => {
                        (t!("manage_setup_cancelled").into(), false)
                    }
                    Err(Trouble::Here(error)) => (usb_words(error), true),
                    Err(Trouble::Server(error)) => {
                        let _ = self.heard::<()>(Err(error.clone()));
                        (self.why_pairing(&device, &error), true)
                    }
                };
                self.step_over(&device, said, warns)
            }
            Act::Cancel => {
                let usb = &mut self.manage.devices.page(&device).usb;
                usb.stop();
                if matches!(usb.stage, Some((_, Stage::Found(_)))) {
                    usb.stage = None;
                }
                Task::none()
            }
        }
    }

    fn why_pairing(&self, device: &str, error: &Error) -> String {
        match error {
            Error::Unknown => t!("manage_setup_start_unsure").into(),
            error if error.code() == Some("not_started") => t!("manage_setup_not_started").into(),
            error if error.code() == Some("unknown") => t!("manage_setup_unfinished").into(),
            error => self.why_setup(device, error),
        }
    }

    pub(super) fn ask_pair_usb(&self, device: &str) -> Option<(String, String, String)> {
        let Some((_, Stage::Found(target))) = &self.manage.devices.pages().get(device)?.usb.stage
        else {
            return None;
        };
        let origin = self.record.as_ref()?.origin.text();
        let body = format!("{origin}\n{}\n\n{}", label(target), t!("usb_consent"));
        let title = t!("manage_usb_title", device = self.device_name(device));
        Some((title.into(), body, t!("usb_authorize").into()))
    }

    pub(super) fn pair_usb(&mut self, device: String) -> Tasks {
        let Some(linked) = self.linked.clone().filter(|_| self.unlocked()) else {
            return Task::none();
        };
        let usb = &mut self.manage.devices.page(&device).usb;
        let Some((_, Stage::Found(target))) = usb.stage.take() else {
            return Task::none();
        };
        let id = next_id();
        let (stop, stopped) = oneshot::channel();
        let (tell, begun) = Begun::new();
        *usb = State {
            stage: Some((id, Stage::Pairing)),
            stop: Some(stop),
            step: Some(begun),
        };
        if self.fake {
            return Task::none();
        }
        let whose = device.clone();
        let paired = background::run(Threads::One, move || {
            pair(linked, device, target, stopped, tell)
        });
        Task::perform(paired, move |done| {
            let done = done.unwrap_or(Err(Trouble::Here(enrollment::Error::Unknown)));
            let finished = Devices::Usb(whose.clone(), Act::Finished(id, done));
            Message::Answered(id, Box::new(finished.into())).into()
        })
    }

    pub(super) fn view_usb(
        &self,
        look: Look,
        device: &Device,
        page: &Page,
        on: bool,
    ) -> Vec<Element<'_, super::super::Message>> {
        let send = |act| Devices::Usb(device.id.clone(), act);
        let cancel = || {
            small(
                look,
                t!("cancel").into(),
                None,
                page.usb.stop.as_ref().map(|_| send(Act::Cancel).into()),
            )
        };
        match &page.usb.stage {
            Some((_, Stage::Checking)) => vec![fine(t!("usb_checking"), look.dim), cancel()],
            Some((_, Stage::Pairing)) => vec![body(t!("usb_wait"), look.text), cancel()],
            Some((_, Stage::Found(target))) => {
                let pair = self.sure_button(
                    look,
                    t!("usb_authorize"),
                    true,
                    Sure::PairUsb(device.id.clone()),
                );
                let again = small(
                    look,
                    t!("manage_usb_other").into(),
                    None,
                    Some(send(Act::Cancel).into()),
                );
                vec![
                    body(label(target), look.text),
                    row![pair, again].spacing(8).into(),
                ]
            }
            None if on => {
                let trust = match self.is_admin() {
                    true => t!("manage_pair_trust"),
                    false => t!("manage_pair_trust_user"),
                };
                let check = self.may(self.setup_free(page), send(Act::Check));
                vec![
                    body(t!("manage_usb_help"), look.text),
                    fine(trust, look.dim),
                    small(
                        look,
                        t!("manage_usb_check").into(),
                        Some(Symbol::Phone),
                        check,
                    ),
                ]
            }
            None => Vec::new(),
        }
    }
}

fn usb_words(error: enrollment::Error) -> String {
    use enrollment::Error as Usb;
    match error {
        Usb::Usb => t!("usb_check_device"),
        Usb::Code => t!("manage_setup_code_mismatch"),
        Usb::Token => t!("manage_ran_out"),
        Usb::Address | Usb::Server => t!("manage_usb_server"),
        Usb::Interrupted | Usb::Cancelled => t!("manage_usb_interrupted"),
        Usb::Unknown => t!("manage_usb_unknown"),
    }
    .into()
}
