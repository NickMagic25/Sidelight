//! Pairing an Apple TV, from the device menu: Sidelight looks for TVs showing Remote App and Devices, asks the one
//! found (or chosen) to pair, and takes the code it then shows (`sidelight_utils::apple_tv`).
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use iced::Alignment::Center;
use iced::widget::{Column, Space, column, container, row, text};
use iced::{Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_utils::Device;
use sidelight_utils::apple_tv::{self, Waiting};
use sidelight_utils::by_code::SEARCH;

use super::code_entry::{self, DIGITS};
use super::parts::{self, choices, help, lined, menu_item};
use crate::appearance::{INTER_SEMIBOLD, Look, Symbol, style, symbol};
use crate::background::{self, Threads};

/// The code field's id, to put the typing in it.
const CODE: &str = "tv-code";

#[derive(Debug, Clone)]
pub enum Message {
    /// The TVs one look found, for attempt `.0`, or why it couldn't look.
    Found(u32, Result<Vec<Waiting>, String>),
    Chosen(usize),
    Code(String),
    Pair,
    /// Attempt `.0` ended: the TV, not reached yet (its tunnel ended with the pairing's runtime), or why not.
    Paired(u32, Result<Device, String>),
    TryAgain,
    Close,
}

#[derive(Debug)]
enum Step {
    /// Looking, the way there showing, until a TV answers; with several, the list to choose from.
    Looking(Vec<Waiting>),
    Code(Waiting),
    Pairing(Waiting),
    /// The pairing with a TV failed, or, with none, the look for one.
    Failed(Option<Waiting>),
}

#[derive(Debug)]
pub struct Pairing {
    step: Step,
    code: String,
    /// Each look and pairing is numbered: an answer from an earlier one is left out.
    attempt: u32,
    /// Where the typed code goes: the pairing waits on it.
    answer: Option<oneshot::Sender<String>>,
}

impl Pairing {
    /// The box, looking for TVs.
    pub fn open() -> (Self, Task<Message>) {
        let mut pairing = Pairing {
            step: Step::Looking(Vec::new()),
            code: String::new(),
            attempt: 0,
            answer: None,
        };
        let look = pairing.look();
        (pairing, look)
    }

    fn look(&mut self) -> Task<Message> {
        self.attempt = code_entry::next_attempt();
        self.step = Step::Looking(Vec::new());
        self.answer = None;
        let attempt = self.attempt;
        background::task(
            Threads::One,
            || async { apple_tv::waiting(SEARCH).await },
            move |found| Message::Found(attempt, found.map_err(|e| e.to_string())),
        )
    }

    /// Asks `tv` to pair; it shows its code, which `Pair` sends on.
    fn pair(&mut self, tv: Waiting) -> Task<Message> {
        sidelight_utils::log_mask::hide(&tv.name);
        self.attempt = code_entry::next_attempt();
        self.code.clear();
        let (answer, answered) = oneshot::channel();
        self.answer = Some(answer);
        self.step = Step::Code(tv.clone());
        let attempt = self.attempt;
        let answered = Arc::new(Mutex::new(Some(answered)));
        let paired = background::task(
            Threads::One,
            move || async move {
                let code = move || {
                    let answered = answered.lock().ok().and_then(|mut a| a.take());
                    // The box closed: no code is coming, and the TV refuses an empty one.
                    async move {
                        match answered {
                            Some(answered) => answered.await.unwrap_or_default(),
                            None => String::new(),
                        }
                    }
                };
                let dir = crate::defaults::get_data_path();
                match apple_tv::pair(&tv, &dir, code).await {
                    Ok(device) => Ok(Device::apple_tv(device.name, device.udid, None)),
                    Err(e) => {
                        log::warn!("Pairing with {} failed: {e}", tv.name);
                        Err(e.to_string())
                    }
                }
            },
            move |paired| Message::Paired(attempt, paired),
        );
        Task::batch([paired, iced::widget::operation::focus(CODE)])
    }

    /// Whether `message` answers this box's latest attempt (a pairing that ended, for the window to act on).
    pub fn latest(&self, attempt: u32) -> bool {
        attempt == self.attempt
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Found(attempt, found) if attempt == self.attempt => {
                if !matches!(self.step, Step::Looking(_)) {
                    return Task::none();
                }
                match found {
                    // Not straight away again: a look that can't be made fails at once, over and over.
                    Err(e) => {
                        log::warn!("Looking for an Apple TV failed: {e}");
                        self.step = Step::Failed(None);
                        Task::none()
                    }
                    Ok(found) if found.is_empty() => self.look(),
                    Ok(mut found) if found.len() == 1 => self.pair(found.remove(0)),
                    Ok(found) => {
                        self.step = Step::Looking(found);
                        Task::none()
                    }
                }
            }
            Message::Chosen(place) => match &self.step {
                Step::Looking(found) => match found.get(place).cloned() {
                    Some(tv) => self.pair(tv),
                    None => Task::none(),
                },
                _ => Task::none(),
            },
            Message::Code(typed) => {
                self.code = code_entry::digits(&typed);
                Task::none()
            }
            Message::Pair => {
                if let (Step::Code(tv), true) = (&self.step, self.code.len() == DIGITS)
                    && let Some(answer) = self.answer.take()
                {
                    let _ = answer.send(self.code.clone());
                    self.step = Step::Pairing(tv.clone());
                }
                Task::none()
            }
            Message::Paired(attempt, Err(_)) if attempt == self.attempt => {
                if let Step::Code(tv) | Step::Pairing(tv) = &self.step {
                    self.step = Step::Failed(Some(tv.clone()));
                }
                self.answer = None;
                Task::none()
            }
            Message::TryAgain => self.look(),
            _ => Task::none(),
        }
    }

    /// The box over the whole window, like a question's.
    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Tv, look.accent, t!("tv_pair_title").into());
        let said = |words: String| parts::box_words(look, words);
        let code = |sent: bool| {
            let submit = (!sent).then_some(Message::Pair);
            Some(code_entry::view(
                look,
                &self.code,
                CODE,
                Message::Code,
                submit,
            ))
        };
        let tv_row = |place: usize, tv: &Waiting| {
            let name = row![
                symbol(Symbol::Tv, 16.0, look.accent),
                text(tv.name.clone()).font(INTER_SEMIBOLD),
            ];
            let name = parts::at_start(name.spacing(8).align_y(Center));
            menu_item(look, false, name, Message::Chosen(place))
        };
        let pair = t!("tv_pair_go").to_string();
        // The words under the title, the code (centred across the box), and the main button.
        let (words, code, go): (Element<'_, Message>, _, _) = match &self.step {
            Step::Looking(found) if found.is_empty() => (
                column![
                    said(t!("tv_pair_where").into()),
                    lined(help(t!("tv_pair_looking"), look.dim)),
                ]
                .spacing(10)
                .into(),
                None,
                (pair, None),
            ),
            Step::Looking(found) => {
                let rows = found
                    .iter()
                    .enumerate()
                    .map(|(place, tv)| tv_row(place, tv));
                (
                    column![
                        said(t!("tv_pair_choose").into()),
                        Column::from_iter(rows).spacing(2)
                    ]
                    .spacing(10)
                    .into(),
                    None,
                    (pair, None),
                )
            }
            Step::Code(tv) => (
                said(t!("tv_pair_code", tv = tv.name).into()).into(),
                code(false),
                (pair, (self.code.len() == DIGITS).then_some(Message::Pair)),
            ),
            Step::Pairing(tv) => (
                said(t!("tv_pair_pairing", tv = tv.name).into()).into(),
                code(true),
                (pair, None),
            ),
            Step::Failed(tv) => (
                said(match tv {
                    Some(tv) => t!("tv_pair_failed", tv = tv.name).into(),
                    None => t!("error_apple_tv_away", tv = "Apple TV").into(),
                })
                .color(look.amber_dot)
                .into(),
                None,
                (t!("devsvc_try_again").into(), Some(Message::TryAgain)),
            ),
        };
        let dialog = container(
            column![title, container(words).padding(parts::indent(8.0, 0.0))]
                .push(code.map(|code| container(code).padding(padding::top(14))))
                .push(Space::new().height(16))
                .push(choices(
                    look,
                    (t!("cancel").into(), Some(Message::Close)),
                    go,
                ))
                .width(Fill),
        )
        .width(400)
        .padding(iced::Padding::new(18.0).bottom(16.0))
        .style(move |_| style::menu_box(look, 14.0));
        // Over the whole window, title bar too; opaque, so nothing behind it can be pressed meanwhile.
        iced::widget::opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| style::scrim(look)),
        )
    }
}

/// A test build's preview of the box (`SIDELIGHT_PREVIEW_PAIRING` = `looking`, `several`, `code`, `pairing`,
/// `no-look` or `failed`), with made-up TVs and nothing looked for.
pub fn preview() -> Option<Pairing> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    let tv = |name: &str| Waiting {
        name: name.into(),
        model: "AppleTV14,1".into(),
        addresses: vec![([192, 168, 1, 30], 56484).into()],
    };
    let (step, code) = match std::env::var("SIDELIGHT_PREVIEW_PAIRING").ok()?.as_str() {
        "looking" => (Step::Looking(Vec::new()), ""),
        "several" => (Step::Looking(vec![tv("Living Room"), tv("Bedroom")]), ""),
        "code" => (Step::Code(tv("Living Room")), "2001"),
        "pairing" => (Step::Pairing(tv("Living Room")), "200149"),
        "no-look" => (Step::Failed(None), ""),
        _ => (Step::Failed(Some(tv("Living Room"))), ""),
    };
    Some(Pairing {
        step,
        code: code.into(),
        attempt: 0,
        answer: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u32 = u32::MAX;

    fn tv(name: &str) -> Waiting {
        Waiting {
            name: name.into(),
            model: "AppleTV14,1".into(),
            addresses: vec!["192.168.1.30:56484".parse().unwrap()],
        }
    }

    fn looking() -> Pairing {
        Pairing {
            step: Step::Looking(Vec::new()),
            code: String::new(),
            attempt: NOW,
            answer: None,
        }
    }

    #[test]
    fn a_closed_boxs_end_isnt_the_next_ones() {
        let (closed, open) = (Pairing::open().0, Pairing::open().0);
        assert!(!open.latest(closed.attempt));
    }

    #[test]
    fn several_tvs_are_listed_and_an_old_look_is_left_out() {
        let mut box_ = looking();
        let _ = box_.update(Message::Found(0, Ok(vec![tv("Den")])));
        assert!(matches!(&box_.step, Step::Looking(found) if found.is_empty()));
        let _ = box_.update(Message::Found(NOW, Ok(vec![tv("Den"), tv("Living Room")])));
        assert!(matches!(&box_.step, Step::Looking(found) if found.len() == 2));
    }

    /// It looked again at once, for as long as the box was open, using a processor core.
    #[test]
    fn a_look_that_cant_be_made_waits_for_try_again() {
        let mut box_ = looking();
        let _ = box_.update(Message::Found(NOW, Err("no network".into())));
        assert!(matches!(box_.step, Step::Failed(None)));
        assert!(box_.latest(NOW), "no other look was started");
        let _ = box_.update(Message::TryAgain);
        assert!(matches!(box_.step, Step::Looking(_)) && !box_.latest(NOW));
        let look = box_.attempt;
        let _ = box_.update(Message::Found(look, Ok(Vec::new())));
        assert!(!box_.latest(look), "a look that found none goes on looking");
    }

    #[test]
    fn the_code_goes_to_the_pairing_once_six_digits_are_in() {
        let mut box_ = looking();
        let (answer, mut answered) = oneshot::channel();
        box_.step = Step::Code(tv("Living Room"));
        box_.answer = Some(answer);
        let _ = box_.update(Message::Code("20 01".into()));
        let _ = box_.update(Message::Pair);
        assert!(
            matches!(box_.step, Step::Code(_)),
            "four digits aren't sent"
        );
        let _ = box_.update(Message::Code("200149".into()));
        let _ = box_.update(Message::Pair);
        assert!(matches!(box_.step, Step::Pairing(_)));
        assert_eq!(answered.try_recv().unwrap(), Some("200149".to_string()));
    }

    #[test]
    fn a_failed_pairing_offers_another_try() {
        let mut box_ = looking();
        box_.step = Step::Pairing(tv("Living Room"));
        let _ = box_.update(Message::Paired(0, Err("old".into())));
        assert!(
            matches!(box_.step, Step::Pairing(_)),
            "an earlier attempt's end is left out"
        );
        let _ = box_.update(Message::Paired(NOW, Err("refused".into())));
        assert!(matches!(box_.step, Step::Failed(_)));
    }

    /// A pairing that fails is in the log: its TV isn't.
    #[test]
    fn a_tv_s_name_is_hidden_before_it_s_paired() {
        let _ = looking().pair(tv("Attic Projector"));
        assert_eq!(
            sidelight_utils::log_mask::mask("Pairing with Attic Projector failed"),
            "Pairing with <device> failed"
        );
    }
}
