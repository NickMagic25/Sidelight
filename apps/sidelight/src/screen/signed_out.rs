//! The box telling that Apple has ended an Apple ID's sign-in (`AccountStore::sign_in_ended`), with Sign in again.
//! It follows the saved settings: shown while the window is open, Later puts it off until the window opens again, and
//! it goes once that Apple ID signs in again or is removed. The same box asks one signed in through the first Anisette
//! server to sign in again, off it (`AccountStore::asks_to_move`): there Later is for good, and Settings still says so.
use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::channel::mpsc::UnboundedSender;
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{column, container, row, text};
use iced::{Element, Task, padding};
use rust_i18n::t;
use sidelight_store::AccountStore;

use super::{Message, Sidelight, change_settings, parts};
use crate::appearance::{INTER, INTER_SEMIBOLD, Symbol, TEXT, balance, symbol};

/// The room for the words: the box less its sides.
const ROOM: f32 = 364.0;

/// The main window is open: an ended sign-in shows as its box, not a notification.
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn window_open() -> bool {
    WINDOW_OPEN.load(Ordering::Relaxed)
}

/// An Apple ID marked away from the window: the saved settings read again at the window's next step.
static MARKED: AtomicBool = AtomicBool::new(false);

/// Gives the window that step at once: with nothing happening, its next could be half a minute away.
static WAKE: OnceLock<UnboundedSender<Message>> = OnceLock::new();

pub(crate) fn wake_by(send: UnboundedSender<Message>) {
    let _ = WAKE.set(send);
}

pub(crate) fn marked() {
    MARKED.store(true, Ordering::Relaxed);
    if let Some(wake) = WAKE.get() {
        let _ = wake.unbounded_send(Message::SignInMarked);
    }
}

fn to_move(store: &AccountStore, email: &str) -> bool {
    store.asks_to_move(email) && !store.move_put_off(email)
}

/// The Apple ID the box is for next: one whose sign-in ended, else one to move.
fn next(store: &AccountStore, put_off: &BTreeSet<String>) -> Option<String> {
    let new = |email: &&String| !put_off.contains(*email);
    let ended = store.signed_out().find(new);
    let moving = store.accounts().keys().filter(new);
    ended
        .or(moving.filter(|email| to_move(store, email)).min())
        .cloned()
}

/// Whether an open box still has something to ask.
fn still_asks(store: &AccountStore, email: &str) -> bool {
    store.sign_in_ended(email) || to_move(store, email)
}

impl Sidelight {
    /// The box for the first Apple ID that needs signing in again, unless put off or a sign-in window is open.
    pub(super) fn offer_sign_in_again(&mut self) {
        WINDOW_OPEN.store(self.main_window.is_some(), Ordering::Relaxed);
        // An install waiting on the box goes with it, unless its sign-in window is open.
        let waiting = self.login_windows.is_empty();
        if self.main_window.is_none() {
            self.put_off.clear();
            if self.sign_in_again.take().is_some() && waiting {
                self.install_after_sign_in = None;
            }
            return;
        }
        if MARKED.swap(false, Ordering::Relaxed) {
            self.store = Some(super::saved_settings());
        }
        let Some(store) = &self.store else { return };
        if self
            .sign_in_again
            .as_ref()
            .is_some_and(|email| !still_asks(store, email))
        {
            self.sign_in_again = None;
            self.install_after_sign_in.take_if(|_| waiting);
        }
        if self.sign_in_again.is_none() && self.login_windows.is_empty() {
            self.sign_in_again = next(store, &self.put_off);
        }
    }

    /// Later (false), or Sign in again (true): the sign-in window for that Apple ID.
    pub(super) fn on_sign_in_again(&mut self, go: bool) -> Task<Message> {
        let Some(email) = self.sign_in_again.take() else {
            return Task::none();
        };
        self.put_off.insert(email.clone());
        match go {
            true => self.open_login(Some(email)),
            false => {
                self.install_after_sign_in = None;
                if self.store.as_ref().is_some_and(|s| s.asks_to_move(&email)) {
                    change_settings(&mut self.store, |s| s.put_off_move_sync(&email));
                }
                Task::none()
            }
        }
    }

    /// Centred, in even lines (DECISIONS: words in a box), the buttons across the box.
    pub(super) fn view_sign_in_again<'a>(&self, email: &str) -> Element<'a, Message> {
        let look = self.look();
        let moving = self.store.as_ref().is_some_and(|s| s.asks_to_move(email));
        let title = text(match moving {
            true => t!("sign_in_move_title"),
            false => t!("sign_in_ended_title"),
        })
        .size(14)
        .font(INTER_SEMIBOLD);
        let title = row![symbol(Symbol::Alert, 16.0, look.amber_dot), title].spacing(9);
        let words = match moving {
            true => t!("sign_in_move_message", account = email),
            false => t!("sign_in_ended_message", account = email),
        };
        let lines: Vec<String> = words
            .lines()
            .map(|line| balance(line, ROOM, TEXT, INTER))
            .collect();
        let words = parts::centred(lines.join("\n"), TEXT, 1.45, look.dim, INTER);
        let answers = parts::choices(
            look,
            (t!("update_later").into(), Some(Message::SignInAgain(false))),
            (
                t!("remote_sign_in_again").into(),
                Some(Message::SignInAgain(true)),
            ),
        );
        let body = column![
            title.align_y(Center),
            container(words).padding(padding::top(8).bottom(16)),
            answers
        ];
        parts::over_window(look, body.align_x(Center).width(Fill))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidelight_store::GsaAccount;

    #[test]
    fn asked_once_to_move_and_an_ended_sign_in_first() {
        let file = std::env::temp_dir().join(format!("sidelight_move_{}.json", std::process::id()));
        for email in ["a@example.com", "b@example.com"] {
            let made = GsaAccount::new(email.into(), "N".into(), "1".into(), "t".into(), "".into());
            AccountStore::change(&file, |s| s.accounts_add_sync(made)).unwrap();
        }
        let store = || AccountStore::load_sync(&Some(file.clone())).unwrap();
        let asked = |put_off: &[&str]| {
            let put_off = put_off.iter().map(|e| e.to_string()).collect();
            next(&store(), &put_off)
        };
        assert_eq!(asked(&[]).as_deref(), Some("a@example.com"));
        AccountStore::change(&file, |s| s.put_off_move_sync("a@example.com")).unwrap();
        assert_eq!(asked(&[]).as_deref(), Some("b@example.com"));
        assert_eq!(asked(&["b@example.com"]), None);
        AccountStore::change(&file, |s| s.set_sign_in_ended_sync("a@example.com", true)).unwrap();
        assert_eq!(asked(&[]).as_deref(), Some("a@example.com"));
        assert!(still_asks(&store(), "a@example.com") && still_asks(&store(), "b@example.com"));
        // Working again, and answered Later before
        AccountStore::change(&file, |s| s.set_sign_in_ended_sync("a@example.com", false)).unwrap();
        assert!(!still_asks(&store(), "a@example.com"));
        let _ = std::fs::remove_file(file);
    }
}
