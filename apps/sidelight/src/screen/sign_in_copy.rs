//! Copies one Apple sign-in to an owner's server, once, after the Apple ID and the server are confirmed. Nothing is sent
//! before that, and the server's details last only as long as the box.
use futures::channel::oneshot;
use iced::widget::{Column, column};
use iced::{Element, Task};
use rust_i18n::t;
use sidelight_store::AccountStore;

use super::parts;
use super::tv_sync::{PAUSE, new_attempt, unless_cancelled};
use crate::appearance::{self, INTER_SEMIBOLD, Look, Symbol};
use crate::background::{self, Threads};
use crate::defaults::get_data_path;
use crate::enrollment::Private;
use crate::sign_in_copy::{self, Error};
use crate::tv_sync::{Details, Error as ServerError};

const ADDRESS: &str = "sign-in-copy-address";

#[derive(Debug, Clone)]
pub enum Message {
    Open,
    /// An Apple ID of the list.
    Pick(usize),
    Address(Private),
    Token(Private),
    Next,
    /// The confirmation `.0` has shown long enough to be answered.
    Ready(u64),
    /// Copy, from the confirmation `.0` alone.
    Send(u64),
    Finished(u64, Result<(), Error>),
    Back,
    Close,
}

#[derive(Debug, Default)]
struct Form {
    address: Private,
    token: Private,
    error: Option<ServerError>,
}

enum Step {
    Source(Vec<String>, Option<usize>),
    Server(String),
    Confirm(String, Details, bool),
    Sending(String),
    Done(String, Result<(), Error>),
}

pub(super) struct Copying {
    // New for each confirmation: an earlier one's messages must not act on it.
    attempt: u64,
    step: Step,
    /// Kept while a definite failure can still be put right, never saved.
    form: Form,
    cancel: Option<oneshot::Sender<()>>,
}

// The steps hold an Apple ID's address.
impl std::fmt::Debug for Copying {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Copying([private])")
    }
}

/// Whether the window must stay: a sending is cancelled first, and what came of it is shown until acknowledged.
pub(super) fn hold_on_hide(dialog: &mut Option<Box<Copying>>) -> bool {
    cancel_sending(dialog)
        || matches!(
            dialog.as_deref().map(|d| &d.step),
            Some(Step::Done(_, Ok(()) | Err(Error::UNKNOWN)))
        )
}

fn cancel_sending(dialog: &mut Option<Box<Copying>>) -> bool {
    if let Some(copying) = dialog.as_mut()
        && matches!(copying.step, Step::Sending(_))
    {
        copying.cancel.take();
        return true;
    }
    false
}

/// The Apple IDs still signed in, from A to Z; the only one is chosen already.
fn source() -> Step {
    let store = AccountStore::load_sync(&Some(get_data_path().join("accounts.json")));
    let mut emails: Vec<String> = store.map_or_else(
        |_| Vec::new(),
        |store| {
            let all = store.accounts().keys();
            all.filter(|email| !store.sign_in_ended(email))
                .cloned()
                .collect()
        },
    );
    emails.sort();
    let only = (emails.len() == 1).then_some(0);
    Step::Source(emails, only)
}

pub(super) fn update(dialog: &mut Option<Box<Copying>>, message: Message) -> Task<Message> {
    if matches!(message, Message::Open) && dialog.is_none() {
        *dialog = Some(Box::new(Copying {
            attempt: new_attempt(),
            step: source(),
            form: Form::default(),
            cancel: None,
        }));
        return Task::none();
    }
    let Some(copying) = dialog else {
        return Task::none();
    };
    let attempt = copying.attempt;
    match (&mut copying.step, message) {
        (Step::Source(emails, picked), Message::Pick(place)) if place < emails.len() => {
            *picked = Some(place);
        }
        (Step::Source(emails, Some(place)), Message::Next) => {
            copying.step = Step::Server(emails[*place].clone());
            return iced::widget::operation::focus(ADDRESS);
        }
        (Step::Server(_), Message::Address(value)) => {
            copying.form.address = value;
            copying.form.error = None;
        }
        (Step::Server(_), Message::Token(value)) => {
            copying.form.token = value;
            copying.form.error = None;
        }
        (Step::Server(email), Message::Next) => {
            match Details::new(&copying.form.address.0, &copying.form.token) {
                Ok(details) => {
                    copying.step = Step::Confirm(email.clone(), details, false);
                    let attempt = new_attempt();
                    copying.attempt = attempt;
                    let shown = background::run(Threads::One, || tokio::time::sleep(PAUSE));
                    return Task::perform(shown, move |_| Message::Ready(attempt));
                }
                Err(error) => copying.form.error = Some(error),
            }
        }
        (Step::Confirm(.., ready), Message::Ready(id)) if id == attempt => *ready = true,
        (Step::Confirm(..), Message::Send(id)) => {
            let Some((email, details, cancelled)) = copying.approve(id) else {
                return Task::none();
            };
            let answer = background::run(Threads::One, move || async move {
                let _sending = crate::busy::sending_when_open(); // a quit waits for it
                let sent = sign_in_copy::send(details, get_data_path(), email);
                unless_cancelled(sent, cancelled).await
            });
            return Task::perform(answer, move |value| {
                Message::Finished(attempt, value.unwrap_or(Err(Error::UNKNOWN)))
            });
        }
        (Step::Sending(email), Message::Finished(id, result)) if id == attempt => {
            copying.cancel = None;
            if matches!(result, Ok(()) | Err(Error::UNKNOWN)) {
                copying.form = Form::default();
            }
            copying.step = Step::Done(email.clone(), result);
        }
        // This computer's sign-in was the trouble: the list is read again.
        (Step::Done(_, Err(Error::Ended | Error::Unread | Error::Route)), Message::Back) => {
            copying.step = source();
        }
        (Step::Done(email, Err(error)), Message::Back) if *error != Error::UNKNOWN => {
            copying.step = Step::Server(email.clone());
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
        Error::Server(ServerError::Address) => t!("usb_bad_address"),
        Error::Server(ServerError::Token) => t!("usb_bad_token"),
        Error::Server(ServerError::Busy) => t!("tv_sync_busy"),
        Error::UNKNOWN => t!("sign_in_copy_unknown"),
        Error::Server(_) => t!("tv_sync_bad_server"),
        Error::Ended => t!("sign_in_copy_ended"),
        Error::Unread => t!("sign_in_copy_unread"),
        Error::Route => t!("sign_in_copy_route"),
        Error::TooOld => t!("sign_in_copy_old_server"),
        Error::Exists => t!("sign_in_copy_exists"),
        Error::IdentityInUse => t!("sign_in_copy_in_use"),
        Error::Team => t!("sign_in_copy_team"),
        Error::Apple => t!("sign_in_copy_apple"),
        Error::Storage => t!("sign_in_copy_storage"),
    }
    .into()
}

impl Copying {
    /// What was confirmed, taken once: only by the confirmation showing now, and once its button can be pressed.
    fn approve(&mut self, id: u64) -> Option<(String, Details, oneshot::Receiver<()>)> {
        let Step::Confirm(email, details, true) = &self.step else {
            return None;
        };
        if id != self.attempt {
            return None;
        }
        let (email, details) = (email.clone(), details.clone());
        self.step = Step::Sending(email.clone());
        let (cancel, cancelled) = oneshot::channel();
        self.cancel = Some(cancel);
        Some((email, details, cancelled))
    }

    pub(super) fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Copy, look.accent, t!("sign_in_copy_title").into());
        let say = |text: String| parts::box_words(look, text);
        let go_on = |ready: bool| {
            parts::choices(
                look,
                (t!("cancel").into(), Some(Message::Close)),
                (t!("continue").into(), ready.then_some(Message::Next)),
            )
        };
        let single = |label: String, enabled: bool| -> Element<'_, Message> {
            parts::choice(look, label, false)
                .on_press_maybe(enabled.then_some(Message::Close))
                .into()
        };
        let (body, actions): (Element<'_, Message>, _) = match &self.step {
            Step::Source(emails, _) if emails.is_empty() => (
                say(t!("sign_in_copy_none").into()).into(),
                single(t!("update_close").into(), true),
            ),
            Step::Source(emails, picked) => {
                let rows = emails.iter().enumerate().map(|(place, email)| {
                    let press = Message::Pick(place);
                    parts::menu_row(look, email.clone(), None, *picked == Some(place), press)
                });
                (
                    column![
                        say(t!("sign_in_copy_choose").into()),
                        Column::from_iter(rows).spacing(2),
                    ]
                    .spacing(10)
                    .into(),
                    go_on(picked.is_some()),
                )
            }
            Step::Server(_) => (self.form.view(look), go_on(true)),
            Step::Confirm(email, details, ready) => {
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
                        value(t!("sign_in_copy_from").into(), email.clone()),
                        value(t!("usb_address").into(), details.origin()),
                        say(t!("sign_in_copy_consent").into()),
                    ]
                    .spacing(10)
                    .into(),
                    parts::choices(
                        look,
                        (t!("cancel").into(), Some(Message::Close)),
                        (
                            t!("sign_in_copy_send").into(),
                            ready.then_some(Message::Send(self.attempt)),
                        ),
                    ),
                )
            }
            Step::Sending(_) => (
                say(t!("sign_in_copy_sending").into()).into(),
                single(t!("cancel").into(), self.cancel.is_some()),
            ),
            Step::Done(_, Ok(())) => (
                column![
                    parts::lined(parts::words(
                        t!("sign_in_copy_saved"),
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
                match *error {
                    Error::UNKNOWN => single(t!("update_close").into(), true),
                    _ => parts::choices(
                        look,
                        (t!("update_close").into(), Some(Message::Close)),
                        (t!("back").into(), Some(Message::Back)),
                    ),
                },
            ),
        };
        let error = match &self.step {
            Step::Server(_) => self.form.error,
            _ => None,
        };
        let error = error.map(|e| parts::help(reason(e.into()), look.red));
        parts::tall_box(look, title, body, error, actions)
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
    const EMAIL: &str = "me@example.com";

    fn details() -> Details {
        Details::new(ORIGIN, &"f".repeat(64).into()).unwrap()
    }

    fn at(step: Step) -> Option<Box<Copying>> {
        Some(Box::new(Copying {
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

    fn step(dialog: &Option<Box<Copying>>) -> &Step {
        &dialog.as_ref().unwrap().step
    }

    #[test]
    fn only_this_confirmations_own_button_sends_and_only_once() {
        let emails = || vec!["a@example.com".to_owned(), EMAIL.to_owned()];
        let mut dialog = at(Step::Source(emails(), None));
        for message in [Message::Next, Message::Pick(2), Message::Next] {
            let _ = update(&mut dialog, message);
            assert!(matches!(step(&dialog), Step::Source(_, None)));
        }
        let _ = update(&mut dialog, Message::Pick(1));
        let _ = update(&mut dialog, Message::Next);
        assert!(matches!(step(&dialog), Step::Server(email) if email == EMAIL));
        // A double click on Continue only confirms.
        for _ in 0..3 {
            let _ = update(&mut dialog, Message::Next);
        }
        let own = dialog.as_ref().unwrap().attempt;
        assert_ne!(own, 42);
        for message in [
            Message::Send(own), // too soon
            Message::Ready(42),
            Message::Send(own),
            Message::Ready(own),
            Message::Send(42),
            Message::Next,
            Message::Back,
        ] {
            let _ = update(&mut dialog, message);
            assert!(matches!(step(&dialog), Step::Confirm(..)));
            assert!(dialog.as_ref().unwrap().cancel.is_none());
        }
        let copying = dialog.as_mut().unwrap();
        assert!(copying.approve(42).is_none());
        let (sent, to, _) = copying.approve(own).unwrap();
        assert_eq!((sent.as_str(), to.origin().as_str()), (EMAIL, ORIGIN));
        assert!(copying.approve(own).is_none());
        let _ = update(&mut dialog, Message::Send(own));
        assert!(matches!(step(&dialog), Step::Sending(_)));
    }

    #[test]
    fn a_bad_address_stays_on_the_form_and_secrets_stay_out_of_debug() {
        let mut dialog = at(Step::Server(EMAIL.into()));
        let address = Message::Address("http://unsafe.example".to_owned().into());
        let debug = format!("{address:?} {:?} {dialog:?}", details());
        for message in [address, Message::Next] {
            let _ = update(&mut dialog, message);
        }
        for private in ["unsafe", EMAIL, "store.example", "ffff"] {
            assert!(!debug.contains(private));
        }
        let copying = dialog.unwrap();
        assert_eq!(copying.form.error, Some(ServerError::Address));
        assert!(matches!(copying.step, Step::Server(_)));
    }

    #[test]
    fn a_cancelled_sending_waits_and_its_result_is_never_lost() {
        for hide in [false, true] {
            let mut dialog = at(Step::Sending(EMAIL.into()));
            let (cancel, mut cancelled) = oneshot::channel();
            dialog.as_mut().unwrap().cancel = Some(cancel);
            if hide {
                assert!(hold_on_hide(&mut dialog));
            } else {
                let _ = update(&mut dialog, Message::Close);
            }
            assert!(cancelled.try_recv().is_err());
            let _ = update(&mut dialog, Message::Finished(41, Ok(())));
            assert!(matches!(step(&dialog), Step::Sending(_)));
            let _ = update(&mut dialog, Message::Finished(42, Err(Error::UNKNOWN)));
            assert!(hold_on_hide(&mut dialog));
            let _ = update(&mut dialog, Message::Back);
            let copying = dialog.as_ref().unwrap();
            assert!(matches!(copying.step, Step::Done(_, Err(Error::UNKNOWN))));
            assert!(copying.form.token.0.is_empty());
            let _ = update(&mut dialog, Message::Close);
            assert!(dialog.is_none());
        }
    }

    #[test]
    fn a_definite_failure_goes_back_to_what_can_put_it_right() {
        for error in [Error::Exists, Error::Apple, ServerError::Busy.into()] {
            let mut dialog = at(Step::Done(EMAIL.into(), Err(error)));
            assert!(!hold_on_hide(&mut dialog));
            let _ = update(&mut dialog, Message::Back);
            assert!(matches!(step(&dialog), Step::Server(email) if email == EMAIL));
            assert!(!dialog.unwrap().form.token.0.is_empty());
        }
        for error in [Error::Ended, Error::Unread, Error::Route] {
            let mut dialog = at(Step::Done(EMAIL.into(), Err(error)));
            let _ = update(&mut dialog, Message::Back);
            assert!(matches!(step(&dialog), Step::Source(..)));
        }
    }

    #[test]
    fn actions_fit_and_work_in_the_smallest_window() {
        let me = || EMAIL.to_owned();
        for (frame, step, pressed) in [
            ("no account", Step::Source(Vec::new(), None), "C"),
            ("unchosen", Step::Source(vec![me(); 30], None), "C"),
            ("chosen", Step::Source(vec![me(); 30], Some(0)), "CN"),
            ("form", Step::Server(me()), "CN"),
            ("confirm", Step::Confirm(me(), details(), true), "CS"),
            (
                "confirm at first",
                Step::Confirm(me(), details(), false),
                "C",
            ),
            ("sending", Step::Sending(me()), "C"),
            ("saved", Step::Done(me(), Ok(())), "C"),
            ("unknown", Step::Done(me(), Err(Error::UNKNOWN)), "C"),
            ("ended", Step::Done(me(), Err(Error::Ended)), "CB"),
        ] {
            let mut copying = at(step).unwrap();
            copying.form.error = Some(ServerError::Address);
            copying.cancel = Some(oneshot::channel().0);
            let messages = appearance::pressed_in_smallest(frame, copying.view(Look::DARK));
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
