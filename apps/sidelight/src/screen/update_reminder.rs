//! The box naming the devices with a newer iOS, iPadOS or tvOS (`crate::update_reminder` finds them), shown the next
//! time the window opens after one is found.
use std::collections::HashSet;

use iced::Length::Fill;
use iced::widget::{Column, column, container, row, text};
use iced::{Element, Task, window};
use rust_i18n::t;
use sidelight_utils::Device;

use super::update::WORDS_W;
use super::{Message, Sidelight, parts};
use crate::appearance::{INTER, INTER_MEDIUM, Symbol, TEXT, balance, fit, text_width};
use crate::background::{Threads, task};
use crate::update_reminder::{Offer, check, due, told};

/// The devices one box names; any more follow in the next.
const MOST: usize = 5;

#[derive(Default)]
pub(super) struct Reminder {
    /// The window this opening is of, and when (seconds since 1970).
    window: Option<window::Id>,
    opened: u64,
    /// Asked since they connected, and those that have answered: once for each connection.
    asked: HashSet<String>,
    checked: HashSet<String>,
    offers: Vec<Offer>,
}

impl Reminder {
    /// The window is brought forward, open already or not.
    pub(super) fn new_opening(&mut self) {
        self.window = None;
    }

    pub(super) fn keep_connected(&mut self, devices: &[Device]) {
        let connected = |udid: &String| devices.iter().any(|d| &d.udid == udid);
        self.asked.retain(connected);
        self.checked.retain(connected);
    }
}

impl Sidelight {
    fn reminds(&self) -> bool {
        self.store.as_ref().is_some_and(|s| s.remind_updates())
    }

    /// Asks each device that has connected, once: listed on the cable and on Wi-Fi, it's still the one.
    pub(super) fn check_systems(&mut self) -> Task<Message> {
        if !self.reminds() {
            return Task::none();
        }
        let ready = self.devices.iter().filter(|d| !d.is_mac && !d.silent());
        let new = ready.filter(|d| self.reminder.asked.insert(d.udid.clone()));
        Task::batch(new.cloned().map(|device| {
            let udid = device.udid.clone();
            task(
                Threads::One,
                move || check(device),
                move |answered| Message::DeviceChecked(udid.clone(), answered),
            )
        }))
    }

    /// One that didn't answer (it's asleep, or doesn't trust this computer yet) can be asked again.
    pub(super) fn device_checked(&mut self, udid: String, answered: bool) -> Task<Message> {
        if !answered {
            self.reminder.asked.remove(&udid);
        } else if self.reminder.asked.contains(&udid) {
            self.reminder.checked.insert(udid);
        }
        self.find_reminders();
        Task::none()
    }

    /// Settings' switch: on, the devices already connected are asked; off, nothing is kept to show.
    pub(super) fn reminder_switched(&mut self) -> Task<Message> {
        if !self.reminds() {
            self.reminder.asked.clear();
            self.reminder.checked.clear();
            self.reminder.offers.clear();
        }
        self.check_systems()
    }

    /// After every message: a window open that wasn't before is a new opening.
    pub(super) fn remind_at_opening(&mut self) {
        if self.reminder.window == self.main_window {
            return;
        }
        self.reminder.window = self.main_window;
        self.reminder.opened = crate::self_update::now();
        self.find_reminders();
    }

    fn find_reminders(&mut self) {
        self.reminder.offers = match (self.main_window, preview()) {
            (Some(_), Some(offers)) => offers,
            (Some(_), None) if self.reminds() => due(&self.reminder.checked, self.reminder.opened),
            _ => Vec::new(),
        };
    }

    pub(super) fn reminder_seen(&mut self) -> Task<Message> {
        let shown = self.reminder.offers.len().min(MOST);
        let shown: Vec<_> = self.reminder.offers.drain(..shown).collect();
        told(&shown);
        Task::none()
    }

    pub(super) fn view_reminder(&self) -> Option<Element<'_, Message>> {
        let look = self.look();
        if self.reminder.offers.is_empty() {
            return None;
        }
        let device = |offer: &Offer| {
            let system = text(offer.system.clone()).size(TEXT).color(look.dim);
            let room = WORDS_W - text_width(&offer.system, TEXT, INTER) - 16.0;
            let name = text(fit(&offer.name, room, TEXT, INTER_MEDIUM));
            let name = name.size(TEXT).font(INTER_MEDIUM).color(look.text);
            row![parts::at_start(name), system].into()
        };
        let devices = Column::with_children(self.reminder.offers.iter().take(MOST).map(device));
        let place = balance(&t!("newer_system_where"), WORDS_W, TEXT, INTER);
        let words = column![devices.spacing(6), parts::box_words(look, place)].spacing(12);
        let close = parts::choice(look, t!("update_close").into(), false);
        let body = column![
            parts::box_title(
                Symbol::Refresh,
                look.accent,
                t!("newer_system_title").into()
            ),
            container(words).padding(parts::indent(10.0, 16.0)),
            close.on_press(Message::ReminderSeen)
        ];
        Some(parts::over_window(look, body.width(Fill)))
    }
}

/// Test builds: `SIDELIGHT_PREVIEW_REMINDER=<how many>` shows the box with made-up devices.
fn preview() -> Option<Vec<Offer>> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    let many = std::env::var("SIDELIGHT_PREVIEW_REMINDER")
        .ok()?
        .parse()
        .ok()?;
    let all = [
        ("iPhone 17", "iOS 27.3.1"),
        ("iPad Air", "iPadOS 27.3.1"),
        ("Living Room", "tvOS 27.3.1"),
        ("iPhone 17 Pro Max of the Design Studio", "iOS 27.3.1"),
        ("iPad mini", "iPadOS 26.7.5"),
    ];
    let offer = |(name, system): (&str, &str)| Offer {
        udid: name.into(),
        name: name.into(),
        system: system.into(),
    };
    Some(all.into_iter().take(many).map(offer).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::INTER_SEMIBOLD;

    /// A new phone was asked before Trust was tapped, couldn't say, and wasn't asked again while it stayed connected.
    #[test]
    fn a_device_that_could_not_answer_is_asked_again() {
        let mut store = sidelight_store::AccountStore::default();
        store.set_remind_updates_sync(true).unwrap();
        let mut window = Sidelight::at_rest(store);
        window.devices = vec![Device::saved("iPhone", "A", false, false)];
        let id = window.devices[0].device_id;
        let _ = window.check_systems();
        let _ = window.device_checked("A".into(), false);
        assert!(window.reminder.asked.is_empty());
        let trusted = sidelight_utils::trust::Seen::Trusted;
        let _ = window.update(Message::Trust(id, trusted));
        assert!(window.reminder.asked.contains("A"));
        let _ = window.device_checked("A".into(), true);
        let _ = window.check_systems();
        assert!(window.reminder.checked.contains("A"));
    }

    /// In every language the title has one line and the words at most three, with 4 points spare for Windows' rendering.
    #[test]
    fn every_translation_fits_the_box() {
        super::super::update::load_inter();
        let mut wrong = Vec::new();
        for locale in rust_i18n::available_locales!() {
            let title = t!("newer_system_title", locale = locale);
            let place = t!("newer_system_where", locale = locale);
            let lines = balance(&place, WORDS_W - 4.0, TEXT, INTER);
            let missing = title.contains("newer_system") || place.contains("newer_system");
            if missing
                || text_width(&title, 14.0, INTER_SEMIBOLD) > WORDS_W - 4.0
                || lines.lines().count() > 3
            {
                wrong.push(format!("{locale}: {title} / {lines}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
