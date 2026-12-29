//! Adding an iPhone or iPad without a cable, on iOS 27 or later: the box with the steps, then the code to type on it
//! (`sidelight_utils::phone_code`), and the main page's offer of it.

use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use iced::Alignment::Center;
use iced::widget::{Column, Space, column, container, row};
use iced::{Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_utils::Device;
use sidelight_utils::phone_code::wait_for_phone;

use super::code_entry;
use super::device_service::{Setup, panel};
use super::parts::{self, box_words, help, lined, words};
use super::remote::{Tone, status};
use crate::appearance::{self, Look, Symbol};

/// How long nothing happens before the box says what to check.
const LONG: Duration = Duration::from_secs(60);
/// How long a phone on the cable has to be found before the offer shows.
pub const OFFER_AFTER: Duration = Duration::from_secs(5);

/// Each wait is numbered: a word from an earlier one is left out.
#[derive(Debug, Clone)]
pub enum Message {
    /// A phone has connected: the code to show.
    Code(u32, String),
    /// `LONG` has passed.
    Minute(u32),
    /// The wait ended: the phone, not reached yet (its tunnel ended with the wait's runtime), or why not.
    Paired(u32, Result<Device, String>),
    TryAgain,
    Close,
}

#[derive(Debug, PartialEq)]
enum Step {
    Waiting { long: bool },
    Code(String),
    Failed,
}

#[derive(Debug)]
pub struct Pairing {
    step: Step,
    attempt: u32,
    /// Dropped, the wait ends and this computer is no longer announced.
    stop: Option<oneshot::Sender<()>>,
    /// Ends once this computer has said it's gone.
    over: Option<std::sync::mpsc::Receiver<()>>,
}

impl Pairing {
    /// The box, waiting for a phone.
    pub fn open() -> (Self, Task<Message>) {
        let mut pairing = Self::at(Step::Failed);
        let wait = pairing.wait();
        (pairing, wait)
    }

    /// One waiting, with nothing behind it.
    #[cfg(test)]
    pub fn still() -> Self {
        Self::at(Step::Waiting { long: false })
    }

    fn at(step: Step) -> Self {
        Self {
            step,
            attempt: 0,
            stop: None,
            over: None,
        }
    }

    /// Closed as Sidelight quits: waits until this computer has said it's gone, or phones would go on listing it.
    pub fn close(mut self) {
        self.stop = None;
        if let Some(over) = &self.over {
            let _ = over.recv_timeout(Duration::from_secs(2));
        }
    }

    fn wait(&mut self) -> Task<Message> {
        self.attempt = code_entry::next_attempt();
        self.step = Step::Waiting { long: false };
        let (stop, stopped) = oneshot::channel();
        self.stop = Some(stop);
        let (told, tell) = mpsc::unbounded();
        let attempt = self.attempt;
        // A test announces nothing on the network.
        if !cfg!(test) {
            let (ending, over) = std::sync::mpsc::channel::<()>();
            self.over = Some(over);
            crate::background::thread(move || {
                let _ending = ending;
                waited(attempt, stopped, told)
            });
        }
        Task::stream(tell)
    }

    /// Whether `attempt` is this box's latest wait (one that ended, for the window to act on).
    pub fn latest(&self, attempt: u32) -> bool {
        attempt == self.attempt
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Code(attempt, code) if self.latest(attempt) => self.step = Step::Code(code),
            Message::Minute(attempt) if self.latest(attempt) => {
                if let Step::Waiting { long } = &mut self.step {
                    *long = true;
                }
            }
            Message::Paired(attempt, Err(_)) if self.latest(attempt) => {
                self.step = Step::Failed;
                self.stop = None;
            }
            Message::TryAgain => return self.wait(),
            _ => {}
        }
        Task::none()
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Phone, look.accent, t!("phone_pair_title").into());
        let (body, code): (Element<'_, Message>, _) = match &self.step {
            Step::Waiting { long } => {
                let mut said = column![box_words(look, t!("phone_pair_where").into()), steps(look)];
                said = match long {
                    true => {
                        said.push(lined(help(t!("phone_pair_check"), look.amber_dot)))
                            // The installer lets phones in; the portable copy, or a firewall once told no, doesn't.
                            .push(cfg!(windows).then(|| {
                                lined(help(t!("phone_pair_check_firewall"), look.amber_dot))
                            }))
                    }
                    false => said
                        .push(lined(help(t!("phone_pair_needs"), look.dim)))
                        .push(lined(help(t!("phone_pair_waiting"), look.dim))),
                };
                (said.spacing(10).into(), None)
            }
            Step::Code(code) => (
                box_words(look, t!("phone_pair_code").into()).into(),
                Some(code_entry::shown(code)),
            ),
            Step::Failed => {
                let failed = box_words(look, t!("phone_pair_failed").into());
                (failed.color(look.amber_dot).into(), None)
            }
        };
        let buttons = match self.step {
            Step::Failed => parts::choices(
                look,
                (t!("cancel").into(), Some(Message::Close)),
                (t!("devsvc_try_again").into(), Some(Message::TryAgain)),
            ),
            _ => parts::choice(look, t!("cancel").into(), false)
                .on_press(Message::Close)
                .into(),
        };
        let code = code.map(|code| container(code).padding(padding::top(18).bottom(6)));
        let body = column![title, container(body).padding(parts::indent(8.0, 0.0))]
            .push(code)
            .push(Space::new().height(16))
            .push(buttons);
        parts::over_window(look, body.width(Fill))
    }
}

/// What to do on the phone, numbered.
fn steps<'a>(look: Look) -> Column<'a, Message> {
    let steps = [
        t!("phone_pair_open"),
        t!("phone_pair_turn_on"),
        t!("phone_pair_tap"),
        t!("phone_pair_passcode"),
    ];
    let lines = steps.into_iter().enumerate().map(|(i, step)| {
        let mark = words(format!("{}.", i + 1), appearance::TEXT, look.dim);
        row![
            mark.width(18).align_x(parts::start()),
            lined(words(step, appearance::TEXT, look.text))
        ]
        .into()
    });
    Column::from_iter(lines).spacing(6)
}

/// Waits for a phone until it's paired, the pairing fails or `stopped`, telling the box how it goes.
fn waited(attempt: u32, stopped: oneshot::Receiver<()>, told: mpsc::UnboundedSender<Message>) {
    let tell = |message| {
        let _ = told.unbounded_send(message);
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    let ended = match runtime {
        Err(e) => Err(e.to_string()),
        Ok(runtime) => runtime.block_on(async {
            let dir = crate::defaults::get_data_path();
            let phone = wait_for_phone(&dir, |code| tell(Message::Code(attempt, code)));
            let minute = async {
                tokio::time::sleep(LONG).await;
                tell(Message::Minute(attempt));
                std::future::pending::<()>().await
            };
            tokio::select! {
                phone = phone => phone.map_err(|e| e.to_string()),
                () = minute => Err(String::new()),
                _ = stopped => Err("the box was closed".into()),
            }
        }),
    };
    let ended = ended.map(|mut phone| {
        phone.tunnel = None;
        phone
    });
    if let Err(e) = &ended {
        log::info!("No iPhone or iPad added: {e}");
    }
    tell(Message::Paired(attempt, ended));
}

/// Whether the main page offers it: no device is found after `OFFER_AFTER`, and none of the `phones` paired by a code
/// is only away. Never while Apple's device service is being set up.
pub fn offered(
    devices: &[Device],
    phones: usize,
    setup: Option<&Setup>,
    open_for: Duration,
) -> bool {
    open_for >= OFFER_AFTER
        && phones == 0
        && devices.iter().all(|device| device.is_mac)
        && !setup.is_some_and(Setup::under_way)
}

/// The offer. Under Set up, it says it needs none of that.
pub fn offer<'a>(look: Look, setup: Option<&Setup>) -> Element<'a, super::Message> {
    let under = match setup {
        Some(Setup::Missing | Setup::Failed(_)) => t!("phone_offer_no_download"),
        _ => t!("phone_offer_help"),
    };
    let said = status(
        look,
        Tone::Quiet,
        t!("phone_offer").into(),
        vec![(under.into(), false)],
        Fill,
    );
    let add = parts::small(
        look,
        t!("phone_offer_add").into(),
        None,
        Some(super::Message::PairPhone),
    );
    panel(look, row![said, add].spacing(12).align_y(Center))
}

/// A test build's preview of the box (`SIDELIGHT_PREVIEW_PHONE_PAIRING` = `waiting`, `long`, `code` or `failed`), with a
/// made-up code and nothing waited for.
pub fn preview() -> Option<Pairing> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    let step = match std::env::var("SIDELIGHT_PREVIEW_PHONE_PAIRING")
        .ok()?
        .as_str()
    {
        "code" => Step::Code("482719".into()),
        "failed" => Step::Failed,
        shown => Step::Waiting {
            long: shown == "long",
        },
    };
    Some(Pairing::at(step))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: u32 = u32::MAX - 1;
    const NOW: u32 = u32::MAX;

    fn waiting() -> (Pairing, oneshot::Receiver<()>) {
        let mut pairing = Pairing::at(Step::Waiting { long: false });
        let (stop, stopped) = oneshot::channel();
        (pairing.attempt, pairing.stop) = (NOW, Some(stop));
        (pairing, stopped)
    }

    #[test]
    fn an_old_attempts_code_is_left_out() {
        let (mut pairing, _stopped) = waiting();
        for old in [
            Message::Code(OLD, "111111".into()),
            Message::Minute(OLD),
            Message::Paired(OLD, Err("old".into())),
        ] {
            let _ = pairing.update(old);
            assert_eq!(pairing.step, Step::Waiting { long: false });
        }
        let _ = pairing.update(Message::Code(NOW, "222222".into()));
        assert_eq!(pairing.step, Step::Code("222222".into()));
    }

    #[test]
    fn after_a_minute_it_says_what_to_check_and_goes_on_waiting() {
        let (mut pairing, mut stopped) = waiting();
        let _ = pairing.update(Message::Minute(NOW));
        assert_eq!(pairing.step, Step::Waiting { long: true });
        assert_eq!(stopped.try_recv(), Ok(None), "still waiting");
        let _ = pairing.update(Message::Code(NOW, "222222".into()));
        let _ = pairing.update(Message::Minute(NOW));
        assert_eq!(pairing.step, Step::Code("222222".into()), "the code stays");
    }

    #[test]
    fn closing_stops_the_wait() {
        let (pairing, mut stopped) = waiting();
        drop(pairing);
        assert!(stopped.try_recv().is_err());
    }

    /// Without its goodbye, phones go on listing this computer for up to two hours.
    #[test]
    fn quitting_waits_for_the_goodbye() {
        let (mut pairing, stopped) = waiting();
        let (ending, over) = std::sync::mpsc::channel::<()>();
        pairing.over = Some(over);
        let said = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saying = said.clone();
        std::thread::spawn(move || {
            let _ending = ending;
            let _ = futures::executor::block_on(stopped);
            std::thread::sleep(Duration::from_millis(100));
            saying.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        pairing.close();
        assert!(said.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn a_closed_boxs_end_isnt_the_next_ones() {
        let (closed, open) = (Pairing::open().0, Pairing::open().0);
        assert!(!open.latest(closed.attempt));
    }

    #[test]
    fn a_failure_offers_another_try_with_a_new_code() {
        let (mut pairing, mut stopped) = waiting();
        let _ = pairing.update(Message::Code(NOW, "222222".into()));
        let _ = pairing.update(Message::Paired(NOW, Err("wrong code".into())));
        assert_eq!(pairing.step, Step::Failed);
        assert!(stopped.try_recv().is_err(), "that wait is over");
        let _ = pairing.update(Message::TryAgain);
        assert_eq!(pairing.step, Step::Waiting { long: false });
        assert!(!pairing.latest(NOW), "a wait of its own");
    }

    #[test]
    fn offered_only_when_stuck() {
        let [by_code, cable, _] = super::super::tests::one_phone();
        let mac = Device::saved("This Mac", "MAC", true, false);
        let tv = Device::saved("Den", "TV", false, true);
        let after = |devices: &[Device]| offered(devices, 0, None, OFFER_AFTER);
        assert!(after(&[]) && after(std::slice::from_ref(&mac)));
        assert!(!offered(&[], 0, None, Duration::from_millis(4900)));
        for found in [by_code, cable, tv] {
            assert!(!after(&[mac.clone(), found]));
        }
        assert!(!offered(&[], 1, None, OFFER_AFTER), "only away");
        let during = |setup: Setup| offered(&[], 0, Some(&setup), OFFER_AFTER);
        let (done, total) = (1, 2);
        for setup in [
            Setup::Downloading { done, total },
            Setup::Allow,
            Setup::Installing,
        ] {
            assert!(!during(setup));
        }
        assert!(during(Setup::Missing) && during(Setup::Ready));
    }
}
