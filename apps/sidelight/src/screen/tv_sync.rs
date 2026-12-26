//! Copies one saved Apple TV pairing to an owner's server, once, after its exact source and destination are
//! confirmed. Nothing is sent before that, and the server's details last only as long as the box.
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::channel::oneshot;
use iced::widget::{Column, column, container, opaque, scrollable};
use iced::{Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_utils::apple_tv::{self, PairedTv};

use super::enrollment::shown;
use super::parts;
use crate::appearance::{self, INTER_SEMIBOLD, Look, Symbol, style};
use crate::background::{self, Threads};
use crate::defaults::get_data_path;
use crate::enrollment::Private;
use crate::tv_sync::{self, Details, Error, Target};

const ADDRESS: &str = "tv-sync-address";
/// Send can't be pressed until the confirmation has shown this long, so a double click on Continue never reaches it.
const PAUSE: Duration = Duration::from_millis(800);
/// The server's page and settings are in English only, so they're named as they read there.
const ADD: &str = "Add device";
const CHECK: &str = "Check connection";
const WEB_SETUP: &str = "SIDELIGHT_ALLOW_WEB_SETUP=1";

#[derive(Debug, Clone)]
pub enum Message {
    Open,
    /// A row of the list showing: a saved Apple TV, then an entry on the server.
    Pick(usize),
    Address(Private),
    Token(Private),
    Next,
    Found(u64, Result<Vec<Target>, Error>),
    /// The confirmation `.0` has shown long enough to be answered.
    Ready(u64),
    /// Send, from the confirmation `.0` alone.
    Send(u64),
    Finished(u64, Result<(), Error>),
    Back,
    Close,
}

#[derive(Debug, Default)]
struct Form {
    address: Private,
    token: Private,
    error: Option<Error>,
}

#[derive(Debug)]
enum Step {
    Source(Vec<PairedTv>, Option<usize>),
    Server(PairedTv),
    Finding(PairedTv, Details),
    Entry(PairedTv, Details, Vec<Target>, Option<usize>),
    Confirm(PairedTv, Details, Target, bool),
    Sending(PairedTv),
    Done(PairedTv, Result<(), Error>),
}

#[derive(Debug)]
pub(super) struct Sync {
    // New for each search and each confirmation: an earlier one's messages must not act on it.
    attempt: u64,
    step: Step,
    /// Kept while a definite failure can still be put right, never saved.
    form: Form,
    cancel: Option<oneshot::Sender<()>>,
}

/// Whether the window must stay: a sending is cancelled first, and what came of it is shown until acknowledged.
pub(super) fn hold_on_hide(dialog: &mut Option<Box<Sync>>) -> bool {
    cancel_sending(dialog)
        || matches!(
            dialog.as_deref().map(|d| &d.step),
            Some(Step::Done(_, Ok(()) | Err(Error::Unknown)))
        )
}

fn cancel_sending(dialog: &mut Option<Box<Sync>>) -> bool {
    if let Some(sync) = dialog.as_mut()
        && matches!(sync.step, Step::Sending(_))
    {
        sync.cancel.take();
        return true;
    }
    false
}

/// `work`, dropped once cancelled or its box is gone. An answer already there wins, so a saved pairing is said to be.
async fn unless_cancelled<T>(
    work: impl Future<Output = Result<T, Error>>,
    cancelled: oneshot::Receiver<()>,
) -> Result<T, Error> {
    tokio::select! {
        biased;
        result = work => result,
        _ = cancelled => Err(Error::Unknown),
    }
}

fn new_attempt() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn source() -> Step {
    Step::Source(apple_tv::paired(&get_data_path()), None)
}

pub(super) fn update(dialog: &mut Option<Box<Sync>>, message: Message) -> Task<Message> {
    if matches!(message, Message::Open) && dialog.is_none() {
        *dialog = Some(Box::new(Sync {
            attempt: new_attempt(),
            step: source(),
            form: Form::default(),
            cancel: None,
        }));
        return Task::none();
    }
    let Some(sync) = dialog else {
        return Task::none();
    };
    let attempt = sync.attempt;
    match (&mut sync.step, message) {
        (Step::Source(tvs, picked), Message::Pick(place)) if place < tvs.len() => {
            *picked = Some(place);
        }
        (Step::Source(tvs, Some(place)), Message::Next) => {
            sync.step = Step::Server(tvs[*place].clone());
            return iced::widget::operation::focus(ADDRESS);
        }
        (Step::Server(_), Message::Address(value)) => {
            sync.form.address = value;
            sync.form.error = None;
        }
        (Step::Server(_), Message::Token(value)) => {
            sync.form.token = value;
            sync.form.error = None;
        }
        (Step::Server(tv), Message::Next) => {
            match Details::new(&sync.form.address.0, sync.form.token.clone()) {
                Ok(details) => {
                    let tv = tv.clone();
                    return sync.find(tv, details);
                }
                Err(error) => sync.form.error = Some(error),
            }
        }
        // None there yet: looked for again once one is added.
        (Step::Entry(tv, details, targets, _), Message::Next) if targets.is_empty() => {
            let (tv, details) = (tv.clone(), details.clone());
            return sync.find(tv, details);
        }
        (Step::Entry(_, _, targets, picked), Message::Pick(place)) if place < targets.len() => {
            *picked = Some(place);
        }
        (Step::Entry(tv, details, targets, Some(place)), Message::Next) => {
            let target = targets[*place].clone();
            sync.step = Step::Confirm(tv.clone(), details.clone(), target, false);
            let attempt = new_attempt();
            sync.attempt = attempt;
            let shown = background::run(Threads::One, || tokio::time::sleep(PAUSE));
            return Task::perform(shown, move |_| Message::Ready(attempt));
        }
        (Step::Finding(tv, details), Message::Found(id, found)) if id == attempt => {
            sync.cancel = None;
            sync.step = match found {
                Ok(targets) => Step::Entry(tv.clone(), details.clone(), targets, None),
                Err(error) => {
                    sync.form.error = Some(error);
                    Step::Server(tv.clone())
                }
            };
        }
        (Step::Confirm(.., ready), Message::Ready(id)) if id == attempt => *ready = true,
        (Step::Confirm(..), Message::Send(id)) => {
            let Some((tv, details, target, cancelled)) = sync.approve(id) else {
                return Task::none();
            };
            let answer = background::run(Threads::One, move || {
                unless_cancelled(
                    tv_sync::send(details, get_data_path(), tv, target),
                    cancelled,
                )
            });
            return Task::perform(answer, move |value| {
                Message::Finished(attempt, value.unwrap_or(Err(Error::Unknown)))
            });
        }
        (Step::Sending(tv), Message::Finished(id, result)) if id == attempt => {
            sync.cancel = None;
            if matches!(result, Ok(()) | Err(Error::Unknown)) {
                sync.form = Form::default();
            }
            sync.step = Step::Done(tv.clone(), result);
        }
        // Nothing was saved: everything is chosen, read and confirmed again.
        (Step::Done(_, Err(Error::Pairing)), Message::Back) => sync.step = source(),
        (Step::Done(tv, Err(error)), Message::Back) if *error != Error::Unknown => {
            sync.step = Step::Server(tv.clone());
        }
        (_, Message::Close) => {
            if !cancel_sending(dialog) {
                *dialog = None;
            }
        }
        _ => {}
    }
    Task::none()
}

fn reason(error: Error) -> String {
    match error {
        Error::Address => t!("usb_bad_address"),
        Error::Token => t!("usb_bad_token"),
        Error::Server => t!("tv_sync_bad_server"),
        Error::Disabled => t!("tv_sync_disabled", setting = WEB_SETUP),
        Error::Missing => t!("tv_sync_missing"),
        Error::Occupied => t!("tv_sync_occupied", add = ADD),
        Error::Busy => t!("tv_sync_busy"),
        Error::Pairing => t!("tv_sync_bad_pairing", button = t!("tv_pair_menu")),
        Error::Unknown => t!("usb_unknown"),
    }
    .into()
}

/// The end of an ID, enough to tell two of the same name apart.
fn ending(id: &str) -> String {
    let from = id.char_indices().rev().nth(7).map_or(0, |(at, _)| at);
    format!("…{}", shown(&id[from..]))
}

/// A name to show, kept from turning the words round it, and the details beside it.
fn tv_label(tv: &PairedTv) -> (String, String) {
    let model = shown(&tv.model);
    let id = ending(&tv.udid);
    let about = if model.is_empty() {
        id
    } else {
        format!("{model}  ·  {id}")
    };
    (named(tv.shown_name()), about)
}

fn target_label(target: &Target) -> (String, String) {
    (named(&target.name), ending(&target.id))
}

fn named(name: &str) -> String {
    let name = shown(name);
    // Joiners are meaningful within a name, but cannot label an entry on their own.
    let blank = name.chars().all(|c| {
        c.is_whitespace()
            || matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
    });
    let name = if blank { "Apple TV" } else { &name };
    format!("\u{2068}{name}\u{2069}")
}

impl Sync {
    /// Reads the server's Apple TV entries. Only the owner's token goes there.
    fn find(&mut self, tv: PairedTv, details: Details) -> Task<Message> {
        let attempt = new_attempt();
        self.attempt = attempt;
        self.step = Step::Finding(tv, details.clone());
        let (cancel, cancelled) = oneshot::channel();
        self.cancel = Some(cancel);
        let answer = background::run(Threads::One, move || {
            unless_cancelled(tv_sync::targets(details), cancelled)
        });
        Task::perform(answer, move |value| {
            Message::Found(attempt, value.unwrap_or(Err(Error::Server)))
        })
    }

    /// What was confirmed, taken once: only by the confirmation showing now, and once its button can be pressed.
    fn approve(&mut self, id: u64) -> Option<(PairedTv, Details, Target, oneshot::Receiver<()>)> {
        let Step::Confirm(tv, details, target, true) = &self.step else {
            return None;
        };
        if id != self.attempt {
            return None;
        }
        let (tv, details, target) = (tv.clone(), details.clone(), target.clone());
        self.step = Step::Sending(tv.clone());
        let (cancel, cancelled) = oneshot::channel();
        self.cancel = Some(cancel);
        Some((tv, details, target, cancelled))
    }

    pub(super) fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Tv, look.accent, t!("tv_sync_title").into());
        let say = |text: String| parts::box_words(look, text);
        let cancel = |go: String, ready: bool| {
            parts::choices(
                look,
                (t!("cancel").into(), Some(Message::Close)),
                (go, ready.then_some(Message::Next)),
            )
        };
        let single = |label: String, enabled: bool| -> Element<'_, Message> {
            let press = enabled.then_some(Message::Close);
            parts::main_button(look, Symbol::X, label, false, press).into()
        };
        let list = |rows: Vec<(String, String)>, picked: Option<usize>| {
            Column::from_iter(rows.into_iter().enumerate().map(|(place, (name, about))| {
                let press = Message::Pick(place);
                parts::menu_row(look, name, Some(about), picked == Some(place), press)
            }))
            .spacing(2)
        };
        let (body, actions): (Element<'_, Message>, _) = match &self.step {
            Step::Source(tvs, _) if tvs.is_empty() => (
                say(t!("tv_sync_none", button = t!("tv_pair_menu")).into()).into(),
                single(t!("update_close").into(), true),
            ),
            Step::Source(tvs, picked) => (
                column![
                    say(t!("tv_sync_choose").into()),
                    list(tvs.iter().map(tv_label).collect(), *picked),
                ]
                .spacing(10)
                .into(),
                cancel(t!("continue").into(), picked.is_some()),
            ),
            Step::Server(_) => (
                self.form.view(look),
                cancel(t!("tv_sync_find").into(), true),
            ),
            Step::Finding(..) => (
                say(t!("tv_sync_finding").into()).into(),
                single(t!("cancel").into(), true),
            ),
            Step::Entry(_, _, targets, _) if targets.is_empty() => (
                say(t!("tv_sync_no_entry", add = ADD).into()).into(),
                cancel(t!("tv_sync_find").into(), true),
            ),
            Step::Entry(_, _, targets, picked) => (
                column![
                    say(t!("tv_sync_entry", add = ADD).into()),
                    list(targets.iter().map(target_label).collect(), *picked),
                ]
                .spacing(10)
                .into(),
                cancel(t!("continue").into(), picked.is_some()),
            ),
            Step::Confirm(tv, details, target, ready) => {
                let both = |(name, about): (String, String)| format!("{name}  ·  {about}");
                let value = |label: String, value: String| {
                    let value = parts::words(value, appearance::TEXT, look.text);
                    parts::labelled(
                        look,
                        label,
                        appearance::left_to_right(value.font(INTER_SEMIBOLD)),
                    )
                };
                (
                    column![
                        value(t!("tv_sync_from").into(), both(tv_label(tv))),
                        value(t!("usb_address").into(), details.origin()),
                        value(t!("tv_sync_to").into(), both(target_label(target))),
                        say(t!("tv_sync_consent").into()),
                    ]
                    .spacing(10)
                    .into(),
                    parts::choices(
                        look,
                        (t!("cancel").into(), Some(Message::Close)),
                        (
                            t!("tv_sync_send").into(),
                            ready.then_some(Message::Send(self.attempt)),
                        ),
                    ),
                )
            }
            Step::Sending(_) => (
                say(t!("tv_sync_sending").into()).into(),
                single(t!("cancel").into(), self.cancel.is_some()),
            ),
            Step::Done(_, Ok(())) => (
                column![
                    parts::lined(parts::words(
                        t!("tv_sync_saved", button = CHECK),
                        appearance::TEXT,
                        look.text,
                    )),
                    say(t!("guide_library_after").into()),
                ]
                .spacing(10)
                .into(),
                single(t!("update_close").into(), true),
            ),
            Step::Done(_, Err(error)) => (
                parts::lined(parts::words(reason(*error), appearance::TEXT, look.red)).into(),
                match error {
                    Error::Unknown => single(t!("update_close").into(), true),
                    _ => parts::choices(
                        look,
                        (t!("update_close").into(), Some(Message::Close)),
                        (t!("back").into(), Some(Message::Back)),
                    ),
                },
            ),
        };
        let body = scrollable(container(body).padding(padding::right(12)))
            .direction(scrollable::Direction::Vertical(style::scrollbar()));
        let error = match &self.step {
            Step::Server(_) => self.form.error.map(|e| parts::help(reason(e), look.red)),
            _ => None,
        };
        let content = column![title, container(body).max_height(310)]
            .push(error)
            .push(actions)
            .spacing(12)
            .width(Fill);
        let dialog = container(content)
            .width(500)
            .padding(18)
            .style(move |_| style::menu_box(look, 14.0));
        opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| style::scrim(look)),
        )
    }
}

impl Form {
    fn view(&self, look: Look) -> Element<'_, Message> {
        let field = |label: String, input: iced::widget::TextInput<'static, Message>| {
            parts::labelled(
                look,
                label,
                appearance::left_to_right(appearance::field_ring(look, input)),
            )
        };
        let address = parts::text_field(look, "https://server.example", &self.address.0)
            .id(ADDRESS)
            .on_input(|s| Message::Address(s.into()));
        let token = parts::text_field(look, "", &self.token.0)
            .secure(true)
            .on_input(|s| Message::Token(s.into()));
        column![
            parts::box_words(look, t!("tv_sync_server").into()),
            field(t!("usb_address").into(), address),
            field(t!("usb_token").into(), token),
        ]
        .spacing(9)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://store.example:8443";

    fn tv(name: &str) -> PairedTv {
        PairedTv {
            udid: "00008110-0000000012345678".into(),
            name: name.into(),
            model: "AppleTV14,1".into(),
        }
    }

    fn target(name: &str) -> Target {
        Target {
            id: format!("{:064}", 87_654_321),
            name: name.into(),
        }
    }

    fn details() -> Details {
        Details::new(ORIGIN, "f".repeat(64).into()).unwrap()
    }

    fn at(step: Step) -> Option<Box<Sync>> {
        Some(Box::new(Sync {
            attempt: 42,
            step,
            form: Form {
                address: ORIGIN.to_owned().into(),
                token: "f".repeat(64).into(),
                error: None,
            },
            cancel: None,
        }))
    }

    fn step(dialog: &Option<Box<Sync>>) -> &Step {
        &dialog.as_ref().unwrap().step
    }

    #[test]
    fn both_ends_are_chosen_and_confirmed_before_anything_is_sent() {
        let mut dialog = at(Step::Source(vec![tv("Den"), tv("Attic")], None));
        let mut go = |message| {
            let _ = update(&mut dialog, message);
        };
        go(Message::Next); // nothing chosen, even by default
        go(Message::Pick(2));
        go(Message::Next);
        assert!(matches!(step(&dialog), Step::Source(_, None)));
        let mut go = |message| {
            let _ = update(&mut dialog, message);
        };
        go(Message::Pick(1));
        go(Message::Next);
        assert!(matches!(step(&dialog), Step::Server(tv) if tv.shown_name() == "Attic"));

        let found = vec![target("Upstairs"), target("Downstairs")];
        dialog = at(Step::Finding(tv("Attic"), details()));
        let _ = update(&mut dialog, Message::Found(42, Ok(found)));
        let _ = update(&mut dialog, Message::Next);
        assert!(matches!(step(&dialog), Step::Entry(.., None)));
        let _ = update(&mut dialog, Message::Pick(0));
        let _ = update(&mut dialog, Message::Next);
        let Step::Confirm(tv, details, target, false) = step(&dialog) else {
            panic!("not confirmed yet");
        };
        assert_eq!(
            (tv.shown_name(), target.name.as_str()),
            ("Attic", "Upstairs")
        );
        assert_eq!(details.origin(), ORIGIN);
        assert!(dialog.unwrap().cancel.is_none(), "nothing was started");
    }

    #[test]
    fn only_this_confirmations_own_button_sends_and_only_once() {
        let mut dialog = at(Step::Entry(
            tv("Den"),
            details(),
            vec![target("Den")],
            Some(0),
        ));
        // A double click on Continue, or that Continue again later, only confirms.
        for _ in 0..3 {
            let _ = update(&mut dialog, Message::Next);
        }
        let own = dialog.as_ref().unwrap().attempt;
        assert_ne!(own, 42);
        // Too soon, and what an earlier confirmation left behind.
        for message in [
            Message::Send(own),
            Message::Ready(42),
            Message::Send(own),
            Message::Ready(own),
            Message::Send(42),
            Message::Next,
            Message::Back,
            Message::Pick(0),
        ] {
            let _ = update(&mut dialog, message);
            assert!(matches!(step(&dialog), Step::Confirm(..)));
            assert!(dialog.as_ref().unwrap().cancel.is_none());
        }
        // Its own button, once: `approve` is all that starts a sending.
        let sync = dialog.as_mut().unwrap();
        assert!(sync.approve(42).is_none());
        let (sent, _, target, _) = sync.approve(own).unwrap();
        assert_eq!((sent.shown_name(), target.name.as_str()), ("Den", "Den"));
        assert!(sync.approve(own).is_none() && matches!(sync.step, Step::Sending(_)));
        for message in [Message::Send(own), Message::Next, Message::Ready(own)] {
            let _ = update(&mut dialog, message);
            assert!(matches!(step(&dialog), Step::Sending(_)));
        }
        let mut dialog = at(Step::Done(tv("Den"), Err(Error::Busy)));
        let _ = update(&mut dialog, Message::Send(42));
        assert!(matches!(step(&dialog), Step::Done(..)));
    }

    #[test]
    fn a_bad_address_stays_on_the_form_and_secrets_stay_out_of_debug() {
        let mut dialog = at(Step::Server(tv("Den")));
        let token = Message::Token("e".repeat(64).into());
        let address = Message::Address("http://unsafe.example".to_owned().into());
        let mut debug = format!("{token:?} {address:?}");
        for message in [token, address, Message::Next] {
            let _ = update(&mut dialog, message);
        }
        debug += &format!("{dialog:?} {:?}", details());
        assert!(!debug.contains(&"e".repeat(64)) && !debug.contains(&"f".repeat(64)));
        assert!(!debug.contains("unsafe.example"));
        let sync = dialog.unwrap();
        assert_eq!(sync.form.error, Some(Error::Address));
        assert!(matches!(sync.step, Step::Server(_)) && sync.cancel.is_none());
    }

    #[test]
    fn answers_from_another_attempt_or_step_are_left_out() {
        let mut dialog = at(Step::Finding(tv("Den"), details()));
        let _ = update(&mut dialog, Message::Found(41, Ok(vec![target("Old")])));
        let _ = update(&mut dialog, Message::Finished(42, Ok(())));
        assert!(matches!(step(&dialog), Step::Finding(..)));
        dialog = at(Step::Sending(tv("Den")));
        let _ = update(&mut dialog, Message::Finished(41, Ok(())));
        let _ = update(&mut dialog, Message::Found(42, Ok(Vec::new())));
        assert!(matches!(step(&dialog), Step::Sending(_)));
        let _ = update(&mut dialog, Message::Finished(42, Ok(())));
        let _ = update(&mut dialog, Message::Finished(42, Err(Error::Busy)));
        assert!(matches!(step(&dialog), Step::Done(_, Ok(()))));
        // Closed and opened again: a new attempt, with none of the old details.
        let _ = update(&mut dialog, Message::Close);
        assert!(dialog.is_none());
        let _ = update(&mut dialog, Message::Finished(42, Ok(())));
        assert!(dialog.is_none());
        let _ = update(&mut dialog, Message::Open);
        let first = dialog.as_ref().unwrap().attempt;
        let _ = update(&mut dialog, Message::Close);
        let _ = update(&mut dialog, Message::Open);
        let sync = dialog.unwrap();
        assert!(sync.attempt != first && matches!(sync.step, Step::Source(_, None)));
        assert!(sync.form.address.0.is_empty() && sync.form.token.0.is_empty());
    }

    #[test]
    fn cancelling_a_search_closes_and_stops_it() {
        let mut dialog = at(Step::Finding(tv("Den"), details()));
        let (cancel, mut cancelled) = oneshot::channel();
        dialog.as_mut().unwrap().cancel = Some(cancel);
        assert!(!hold_on_hide(&mut dialog));
        let _ = update(&mut dialog, Message::Close);
        assert!(dialog.is_none() && cancelled.try_recv().is_err());
    }

    #[test]
    fn cancelling_a_sending_waits_and_its_result_is_never_lost() {
        for hide in [false, true] {
            let mut dialog = at(Step::Sending(tv("Den")));
            let (cancel, mut cancelled) = oneshot::channel();
            dialog.as_mut().unwrap().cancel = Some(cancel);
            if hide {
                assert!(hold_on_hide(&mut dialog));
            } else {
                let _ = update(&mut dialog, Message::Close);
            }
            assert!(cancelled.try_recv().is_err());
            assert!(matches!(step(&dialog), Step::Sending(_)));
            let _ = update(&mut dialog, Message::Finished(42, Err(Error::Unknown)));
            assert!(hold_on_hide(&mut dialog));
            // No way back to a second sending, and nothing left to send it with.
            for message in [Message::Back, Message::Next, Message::Pick(0)] {
                let _ = update(&mut dialog, message);
            }
            let sync = dialog.as_ref().unwrap();
            assert!(matches!(sync.step, Step::Done(_, Err(Error::Unknown))));
            assert!(sync.form.token.0.is_empty());
            let _ = update(&mut dialog, Message::Close);
            assert!(dialog.is_none());
        }
    }

    #[test]
    fn a_cancelled_request_is_dropped_but_an_answer_already_there_is_kept() {
        let run = futures::executor::block_on::<std::pin::Pin<Box<dyn Future<Output = _>>>>;
        let (cancel, cancelled) = oneshot::channel();
        drop(cancel);
        let never = std::future::pending::<Result<(), Error>>();
        assert_eq!(
            run(Box::pin(unless_cancelled(never, cancelled))),
            Err(Error::Unknown)
        );
        let (cancel, cancelled) = oneshot::channel();
        drop(cancel);
        let saved = std::future::ready(Ok(()));
        assert_eq!(run(Box::pin(unless_cancelled(saved, cancelled))), Ok(()));
    }

    #[test]
    fn a_definite_failure_goes_back_to_be_chosen_and_confirmed_again() {
        for error in [
            Error::Token,
            Error::Server,
            Error::Disabled,
            Error::Missing,
            Error::Occupied,
            Error::Busy,
        ] {
            let mut dialog = at(Step::Sending(tv("Den")));
            let _ = update(&mut dialog, Message::Finished(42, Err(error)));
            assert!(!hold_on_hide(&mut dialog));
            let _ = update(&mut dialog, Message::Back);
            assert!(matches!(step(&dialog), Step::Server(tv) if tv.shown_name() == "Den"));
            assert!(!dialog.unwrap().form.token.0.is_empty());
        }
        // The saved pairing itself was refused: the list is read again.
        let mut dialog = at(Step::Done(tv("Den"), Err(Error::Pairing)));
        let _ = update(&mut dialog, Message::Back);
        assert!(matches!(step(&dialog), Step::Source(_, None)));
        let mut dialog = at(Step::Finding(tv("Den"), details()));
        let _ = update(&mut dialog, Message::Found(42, Err(Error::Token)));
        assert!(matches!(step(&dialog), Step::Server(_)));
        assert_eq!(dialog.unwrap().form.error, Some(Error::Token));
    }

    #[test]
    fn labels_tell_devices_apart_and_cannot_turn_the_words_round_them() {
        let (name, about) = tv_label(&tv("Sam's\n\u{202e} TV"));
        assert_eq!(name, "\u{2068}Sam's TV\u{2069}");
        assert_eq!(about, "AppleTV14,1  ·  …12345678");
        let marked = "D\u{200e}e\u{200f}n\u{061c}\u{2028}\u{2029}";
        assert_eq!(target_label(&target(marked)), target_label(&target("Den")));
        let joined = "خانه\u{200c}ها 👨\u{200d}👩\u{200d}👧";
        assert_eq!(
            target_label(&target(joined)).0,
            format!("\u{2068}{joined}\u{2069}")
        );
        assert_eq!(
            named("\u{200b}\u{200c} \u{200d}\u{2060}\u{feff}"),
            named("")
        );
        let (name, about) = target_label(&target("\u{2069}\n"));
        assert_eq!(
            (name.as_str(), about.as_str()),
            ("\u{2068}Apple TV\u{2069}", "…87654321")
        );
        assert_eq!((ending(""), ending("é1")), ("…".into(), "…é1".into()));
    }

    #[test]
    fn every_language_has_the_words_and_names_the_controls() {
        for locale in rust_i18n::available_locales!() {
            let has = |words: std::borrow::Cow<'_, str>, names: &[&str]| {
                assert!(
                    !words.starts_with("tv_sync") && !words.contains("%{"),
                    "{words}"
                );
                for name in names {
                    // German joins its compounds: "Apple-TV-Kopplung".
                    let there = words.contains(name) || words.replace('-', " ").contains(name);
                    assert!(there, "{locale} {name}: {words}");
                }
            };
            has(t!("tv_sync_title", locale = locale), &["Apple TV"]);
            has(
                t!("tv_sync_bad_server", locale = locale),
                &["HTTPS", "Tailscale"],
            );
            has(
                t!("tv_sync_none", locale = locale, button = "BUTTON"),
                &["BUTTON"],
            );
            has(
                t!("tv_sync_entry", locale = locale, add = ADD),
                &[ADD, "Apple TV"],
            );
            has(
                t!("tv_sync_no_entry", locale = locale, add = ADD),
                &[ADD, "Apple TV"],
            );
            has(
                t!("tv_sync_consent", locale = locale),
                &["Sidelight", "Apple TV"],
            );
            has(
                t!("tv_sync_saved", locale = locale, button = CHECK),
                &[CHECK, "Apple TV"],
            );
            has(
                t!("tv_sync_disabled", locale = locale, setting = WEB_SETUP),
                &[WEB_SETUP],
            );
            has(t!("tv_sync_occupied", locale = locale, add = ADD), &[ADD]);
            has(
                t!("tv_sync_bad_pairing", locale = locale, button = "BUTTON"),
                &["BUTTON"],
            );
            for key in [
                "tv_sync_choose",
                "tv_sync_server",
                "tv_sync_find",
                "tv_sync_finding",
                "tv_sync_from",
                "tv_sync_to",
                "tv_sync_send",
                "tv_sync_sending",
                "tv_sync_bad_server",
                "tv_sync_missing",
                "tv_sync_busy",
            ] {
                let words = t!(key, locale = locale);
                assert!(
                    locale == "en" || words != t!(key, locale = "en"),
                    "{locale} {key}"
                );
                has(words, &[]);
            }
        }
    }

    #[test]
    fn actions_fit_and_work_in_the_smallest_window() {
        use iced::advanced::{
            Layout, Shell, clipboard, layout, mouse, renderer::Headless as _, widget::Tree,
        };
        fn buttons(node: Layout<'_>, found: &mut Vec<iced::Rectangle>) {
            let bounds = node.bounds();
            if bounds.height == appearance::MAIN_H
                && bounds.width > 120.0
                && node.children().count() == 1
            {
                found.push(bounds);
                return;
            }
            for child in node.children() {
                buttons(child, found);
            }
        }
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(include_bytes!("../appearance/InterVariable.ttf")[..].into());
        let make = iced::Renderer::new(appearance::INTER, 16.0.into(), Some("tiny-skia"));
        let renderer = futures::executor::block_on(make).unwrap();
        // The shorter Windows viewport at minimum zoom, excluding title bar.
        let zoom = appearance::zoom_for(appearance::smallest(), 1.0);
        let size = (appearance::LEAST - iced::Size::new(0.0, appearance::TITLE_BAR))
            * (appearance::SMALL / zoom);
        let many = || (0..30).map(|_| target("Living Room")).collect();
        for (frame, step, pressed) in [
            ("no TV", Step::Source(Vec::new(), None), "C"),
            ("unchosen", Step::Source(vec![tv("Den"); 30], None), "C"),
            ("chosen", Step::Source(vec![tv("Den"); 30], Some(0)), "CN"),
            ("form", Step::Server(tv("Den")), "CN"),
            ("bad server", Step::Server(tv("Den")), "CN"),
            ("finding", Step::Finding(tv("Den"), details()), "C"),
            (
                "no entry",
                Step::Entry(tv("Den"), details(), Vec::new(), None),
                "CN",
            ),
            (
                "entries",
                Step::Entry(tv("Den"), details(), many(), Some(3)),
                "CN",
            ),
            (
                "confirm",
                Step::Confirm(tv("Den"), details(), target("Den"), true),
                "CS",
            ),
            (
                "confirm at first",
                Step::Confirm(tv("Den"), details(), target("Den"), false),
                "C",
            ),
            ("sending", Step::Sending(tv("Den")), "C"),
            ("saved", Step::Done(tv("Den"), Ok(())), "C"),
            ("unknown", Step::Done(tv("Den"), Err(Error::Unknown)), "C"),
            ("busy", Step::Done(tv("Den"), Err(Error::Busy)), "CB"),
        ] {
            let mut sync = at(step).unwrap();
            sync.form.error = Some(if frame == "bad server" {
                Error::Server
            } else {
                Error::Disabled
            });
            sync.cancel = Some(oneshot::channel().0);
            let mut dialog = appearance::reading_order(sync.view(Look::DARK));
            let mut tree = Tree::new(&dialog);
            let limits = layout::Limits::new(iced::Size::ZERO, size);
            let node = dialog.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let mut actions = Vec::new();
            buttons(Layout::new(&node), &mut actions);
            let mut messages = Vec::new();
            for rect in actions {
                assert!(rect.y + rect.height <= size.height - 8.0, "{frame}");
                for event in [
                    mouse::Event::ButtonPressed(mouse::Button::Left),
                    mouse::Event::ButtonReleased(mouse::Button::Left),
                ] {
                    dialog.as_widget_mut().update(
                        &mut tree,
                        &iced::Event::Mouse(event),
                        Layout::new(&node),
                        mouse::Cursor::Available(rect.center()),
                        &renderer,
                        &mut clipboard::Null,
                        &mut Shell::new(&mut messages),
                        &iced::Rectangle::with_size(size),
                    );
                }
            }
            let said: String = messages
                .iter()
                .map(|message| match message {
                    Message::Close => 'C',
                    Message::Next => 'N',
                    Message::Send(42) => 'S',
                    Message::Back => 'B',
                    _ => '?',
                })
                .collect();
            assert_eq!(said, pressed, "{frame}");
        }
    }
}
