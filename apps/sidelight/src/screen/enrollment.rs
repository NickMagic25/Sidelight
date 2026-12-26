//! The Settings dialog owns the whole USB attempt. Leaving Settings drops its
//! cancellation sender and any unsubmitted values. Nothing enters the account store.
use std::sync::atomic::{AtomicU64, Ordering};

use futures::channel::oneshot;
use iced::widget::{column, container, opaque, scrollable};
use iced::{Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_utils::{Device, on_cable};

use super::parts;
use crate::appearance::{self, INTER_SEMIBOLD, Look, Symbol, style};
use crate::background::{self, Threads};
use crate::enrollment::{self, Details, Error, Private, Target};

#[derive(Debug, Clone)]
pub enum Message {
    Open,
    Address(Private),
    Token(Private),
    Code(Private),
    Check,
    Found(u64, Result<Target, Error>),
    Authorize,
    Finished(u64, Result<(), Error>),
    Close,
}

#[derive(Debug, Default)]
struct Form {
    address: Private,
    token: Private,
    code: Private,
    error: Option<Error>,
}

#[derive(Debug)]
enum Step {
    Entry(Form),
    Checking(Details),
    Confirm(Details, Target),
    Pairing,
    Done(Result<(), Error>),
}

#[derive(Debug)]
pub(super) struct Setup {
    // Messages from a closed dialog must not act on a newly opened one.
    attempt: u64,
    step: Step,
    cancel: Option<oneshot::Sender<()>>,
}

/// A window close may arrive just before or just after the receipt. Cancel an
/// in-flight attempt and keep a saved or uncertain result until acknowledged.
pub(super) fn hold_on_hide(dialog: &mut Option<Box<Setup>>) -> bool {
    cancel_pairing(dialog)
        || matches!(
            dialog.as_deref().map(|d| &d.step),
            Some(Step::Done(Ok(()) | Err(Error::Unknown)))
        )
}

fn cancel_pairing(dialog: &mut Option<Box<Setup>>) -> bool {
    if let Some(setup) = dialog.as_mut()
        && matches!(setup.step, Step::Pairing)
    {
        setup.cancel.take();
        return true;
    }
    false
}

pub(super) fn update(dialog: &mut Option<Box<Setup>>, message: Message) -> Task<Message> {
    if matches!(message, Message::Open) && dialog.is_none() {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        *dialog = Some(Box::new(Setup {
            attempt: NEXT.fetch_add(1, Ordering::Relaxed),
            step: Step::Entry(Form::default()),
            cancel: None,
        }));
        return iced::widget::operation::focus("enrollment-address");
    }
    let Some(setup) = dialog else {
        return Task::none();
    };
    let attempt = setup.attempt;
    match (&mut setup.step, message) {
        (Step::Entry(form), Message::Address(value)) => {
            form.address = value;
            form.error = None;
        }
        (Step::Entry(form), Message::Token(value)) => {
            form.token = value;
            form.error = None;
        }
        (Step::Entry(form), Message::Code(value)) => {
            form.code = value;
            form.error = None;
        }
        (Step::Entry(form), Message::Check) => {
            let details = match Details::new(&form.address.0, form.token.clone(), form.code.clone())
            {
                Ok(details) => details,
                Err(error) => {
                    form.error = Some(error);
                    return Task::none();
                }
            };
            setup.step = Step::Checking(details);
            let (cancel, cancelled) = oneshot::channel();
            setup.cancel = Some(cancel);
            let answer = background::run(Threads::One, move || enrollment::identify(cancelled));
            return Task::perform(answer, move |value| {
                Message::Found(attempt, value.unwrap_or(Err(Error::Usb)))
            });
        }
        (Step::Checking(_), Message::Found(id, found)) if id == attempt => {
            setup.cancel = None;
            if let Step::Checking(details) = std::mem::replace(&mut setup.step, Step::Pairing) {
                setup.step = match found {
                    Ok(device) => Step::Confirm(details, device),
                    Err(error) => Step::Done(Err(error)),
                };
            }
        }
        (Step::Confirm(..), Message::Authorize) => {
            let Step::Confirm(details, device) = std::mem::replace(&mut setup.step, Step::Pairing)
            else {
                unreachable!()
            };
            let (cancel, cancelled) = oneshot::channel();
            setup.cancel = Some(cancel);
            let answer = background::run(Threads::One, move || {
                enrollment::enroll(details, device, cancelled)
            });
            return Task::perform(answer, move |value| {
                Message::Finished(attempt, value.unwrap_or(Err(Error::Unknown)))
            });
        }
        (Step::Pairing, Message::Finished(id, result)) if id == attempt => {
            setup.cancel = None;
            if result == Err(Error::Cancelled) {
                *dialog = None;
            } else {
                setup.step = Step::Done(result);
            }
        }
        (_, Message::Close) => {
            if !cancel_pairing(dialog) {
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
        Error::Code => t!("usb_bad_code"),
        Error::Usb => t!("usb_check_device"),
        Error::Server => t!("usb_check_server"),
        Error::Interrupted | Error::Cancelled => t!("usb_interrupted"),
        Error::Unknown => t!("usb_unknown"),
    }
    .into()
}

impl Form {
    fn view(&self, look: Look) -> Element<'_, Message> {
        let field = |label: String, value: &Private, secure, on_input: fn(Private) -> Message| {
            let hint = if secure { "" } else { "https://server.example" };
            let mut input = parts::text_field(look, hint, &value.0)
                .secure(secure)
                .on_input(move |s| on_input(s.into()));
            if !secure {
                input = input.id("enrollment-address");
            }
            parts::labelled(
                look,
                label,
                appearance::left_to_right(appearance::field_ring(look, input)),
            )
        };
        let command = "sidelight-enroll receive /state/enrollment SERVER";
        column![
            parts::box_words(
                look,
                t!("usb_prepare", setup = "Set up device", code = "Get a code").into()
            ),
            field(
                t!("usb_address").into(),
                &self.address,
                false,
                Message::Address
            ),
            field(t!("usb_token").into(), &self.token, true, Message::Token),
            field(t!("usb_code").into(), &self.code, true, Message::Code),
            parts::box_words(look, t!("usb_terminal").into()),
            appearance::left_to_right(
                parts::words(command, appearance::TEXT_HELP, look.text).font(appearance::HACK)
            ),
        ]
        .spacing(9)
        .into()
    }
}

/// A device's name fit for one line of a box: nothing that breaks it or turns the words round it.
pub(super) fn shown(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| {
            // Keep joiners used in words and emoji. Remove line breaks and direction controls.
            !c.is_control()
                && !matches!(
                    *c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .take(60)
        .collect();
    name.trim().to_owned()
}

fn device_label(device: &Target, name: Option<&str>) -> String {
    let id = device.id.0.as_str();
    let suffix = &id[id.len() - 4..]; // validated ASCII device ID
    let name = shown(name.unwrap_or_default());
    let class = device.class;
    if name.is_empty() || name == class {
        format!("{class}  ·  …{suffix}")
    } else {
        format!("{class}  ·  \u{2068}{name}\u{2069}  ·  …{suffix}")
    }
}

impl Setup {
    pub(super) fn view<'a>(&'a self, look: Look, devices: &[Device]) -> Element<'a, Message> {
        let title = parts::box_title(Symbol::Link, look.accent, t!("usb_setup").into());
        let cancel = (t!("cancel").into(), Some(Message::Close));
        let single = |label: String, enabled: bool| {
            parts::main_button(
                look,
                Symbol::X,
                label,
                false,
                enabled.then_some(Message::Close),
            )
            .into()
        };
        let say = |text: String| parts::box_words(look, text);
        let (body, actions): (Element<'_, Message>, Element<'_, Message>) = match &self.step {
            Step::Entry(form) => (
                form.view(look),
                parts::choices(look, cancel, (t!("continue").into(), Some(Message::Check))),
            ),
            Step::Checking(_) => (
                say(t!("usb_checking").into()).into(),
                single(t!("cancel").into(), true),
            ),
            Step::Confirm(details, device) => {
                let id = device.id.0.replace('-', "");
                let name = devices
                    .iter()
                    .find(|d| on_cable(d) && d.udid.replace('-', "") == id)
                    .and_then(|d| d.name.given());
                let value = |s| {
                    appearance::left_to_right(
                        parts::words(s, appearance::TEXT, look.text).font(INTER_SEMIBOLD),
                    )
                };
                (
                    column![
                        value(details.origin()),
                        value(device_label(device, name)),
                        say(t!("usb_consent").into()),
                    ]
                    .spacing(10)
                    .into(),
                    parts::choices(
                        look,
                        cancel,
                        (t!("usb_authorize").into(), Some(Message::Authorize)),
                    ),
                )
            }
            Step::Pairing => (
                say(t!("usb_wait").into()).into(),
                single(t!("cancel").into(), self.cancel.is_some()),
            ),
            Step::Done(result) => {
                let message = match result {
                    Ok(()) => parts::words(
                        t!("usb_saved", link = "Connect to Tailscale"),
                        appearance::TEXT,
                        look.text,
                    ),
                    Err(error) => parts::words(reason(*error), appearance::TEXT, look.red),
                };
                let reminder = result
                    .is_ok()
                    .then(|| say(t!("guide_library_after").into()));
                (
                    column![parts::lined(message)]
                        .push(reminder)
                        .spacing(10)
                        .into(),
                    single(t!("update_close").into(), true),
                )
            }
        };
        let body = scrollable(container(body).padding(padding::right(12)))
            .direction(scrollable::Direction::Vertical(style::scrollbar()));
        let error = match &self.step {
            Step::Entry(form) => form.error.map(|e| parts::help(reason(e), look.red)),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn target(class: &'static str) -> Target {
        Target {
            class,
            id: "00000000-1111111111111234".to_owned().into(),
        }
    }

    #[test]
    fn consent_shows_verified_class_name_and_only_the_id_suffix() {
        for class in ["iPhone", "iPad"] {
            let device = target(class);
            let basic = format!("{class}  ·  …1234");
            assert_eq!(device_label(&device, None), basic);
            assert_eq!(device_label(&device, Some(class)), basic);
            assert_eq!(device_label(&device, Some("\n\u{202e}")), basic);
            let label = device_label(&device, Some("Sam's\n\u{2066} device"));
            assert_eq!(
                label,
                format!("{class}  ·  \u{2068}Sam's device\u{2069}  ·  …1234")
            );
            assert!(!format!("{device:?}").contains("1234"));
        }
    }

    #[test]
    fn every_language_names_both_devices_and_the_web_controls() {
        for locale in rust_i18n::available_locales!() {
            let prepare = t!(
                "usb_prepare",
                locale = locale,
                setup = "Set up device",
                code = "Get a code"
            );
            for text in ["iPhone", "iPad", "Set up device", "Get a code"] {
                assert!(prepare.contains(text), "{locale} {prepare}");
            }
            let saved = t!("usb_saved", locale = locale, link = "Connect to Tailscale");
            assert!(saved.contains("Connect to Tailscale"), "{locale} {saved}");
            let terminal = t!("usb_terminal", locale = locale);
            assert!(
                terminal.contains("worker") && terminal.contains("SERVER"),
                "{locale} {terminal}"
            );
        }
    }

    #[test]
    fn actions_fit_in_the_smallest_window() {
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
        let mut system = iced::advanced::graphics::text::font_system()
            .write()
            .unwrap();
        system.load_font(include_bytes!("../appearance/InterVariable.ttf")[..].into());
        drop(system);
        // Room inside the padded dialog, beside the scrollbar.
        for locale in rust_i18n::available_locales!() {
            for key in ["usb_address", "usb_token", "usb_code"] {
                let label = t!(key, locale = locale);
                let width =
                    appearance::text_width(&label, appearance::TEXT_HELP, appearance::INTER_MEDIUM);
                assert!(width <= 500.0 - 36.0 - 12.0, "{locale} {key} {width}");
            }
        }
        let make = iced::Renderer::new(appearance::INTER, 16.0.into(), Some("tiny-skia"));
        let renderer = futures::executor::block_on(make).unwrap();
        // The shorter Windows viewport at minimum zoom, excluding title bar.
        let zoom = appearance::zoom_for(appearance::smallest(), 1.0);
        let size = (appearance::LEAST - iced::Size::new(0.0, appearance::TITLE_BAR))
            * (appearance::SMALL / zoom);
        let details = Details::new(
            "https://store.example:8443",
            "f".repeat(64).into(),
            "00001122".to_owned().into(),
        )
        .unwrap();
        for (frame, step, count) in [
            ("form", Step::Entry(Form::default()), 2),
            (
                "error",
                Step::Entry(Form {
                    error: Some(Error::Address),
                    ..Form::default()
                }),
                2,
            ),
            ("confirm", Step::Confirm(details, target("iPhone")), 2),
            ("waiting", Step::Pairing, 1),
            ("unknown", Step::Done(Err(Error::Unknown)), 1),
            ("saved", Step::Done(Ok(())), 1),
        ] {
            let setup = Setup {
                attempt: 1,
                step,
                cancel: Some(oneshot::channel().0),
            };
            let mut dialog = appearance::reading_order(setup.view(Look::DARK, &[]));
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
            assert_eq!(messages.len(), count, "{frame}");
            assert!(matches!(messages[0], Message::Close));
            if count == 2 {
                assert!(matches!(
                    (&setup.step, &messages[1]),
                    (Step::Entry(_), Message::Check) | (Step::Confirm(..), Message::Authorize)
                ));
            }
        }
    }

    #[test]
    fn no_authorization_before_consent_and_no_stale_results_or_secrets() {
        let mut dialog = None;
        let _ = update(&mut dialog, Message::Open);
        let first = dialog.as_ref().unwrap().attempt;
        let token = Message::Token("F".repeat(64).into());
        let code = Message::Code("08001112".to_owned().into());
        let address = Message::Address("http://unsafe.example".to_owned().into());
        let messages = [token, code, address, Message::Check, Message::Authorize];
        let debug = format!("{messages:?}");
        for message in messages {
            let _ = update(&mut dialog, message);
        }
        let setup = dialog.as_ref().unwrap();
        let debug = format!("{debug} {setup:?}");
        assert!(!debug.contains("08001112") && !debug.contains(&"F".repeat(64)));
        assert!(matches!(
            setup.step,
            Step::Entry(Form {
                error: Some(Error::Address),
                ..
            })
        ));
        assert!(setup.cancel.is_none());
        let _ = update(&mut dialog, Message::Close);
        let _ = update(&mut dialog, Message::Open);
        let _ = update(&mut dialog, Message::Finished(first, Ok(())));
        let step = &dialog.as_ref().unwrap().step;
        assert!(
            matches!(step, Step::Entry(form) if form.token.0.is_empty() && form.code.0.is_empty())
        );
    }

    #[test]
    fn closing_the_window_cannot_lose_a_saved_or_uncertain_result() {
        for result in [Ok(()), Err(Error::Unknown)] {
            for hide_first in [false, true] {
                let (cancel, mut cancelled) = oneshot::channel();
                let mut dialog = Some(Box::new(Setup {
                    attempt: 42,
                    step: Step::Pairing,
                    cancel: Some(cancel),
                }));
                if hide_first {
                    assert!(hold_on_hide(&mut dialog));
                    assert!(cancelled.try_recv().is_err());
                }
                let _ = update(&mut dialog, Message::Finished(42, result));
                assert!(hold_on_hide(&mut dialog));
                assert!(matches!(dialog.as_ref().unwrap().step, Step::Done(r) if r == result));
                let _ = update(&mut dialog, Message::Close);
                assert!(dialog.is_none() && !hold_on_hide(&mut dialog));
            }
        }
        let mut dialog = None;
        let _ = update(&mut dialog, Message::Open);
        assert!(!hold_on_hide(&mut dialog));
    }

    #[test]
    fn cancelling_waits_for_the_actual_outcome_and_ignores_other_attempts() {
        let (cancel, mut cancelled) = oneshot::channel();
        let mut dialog = Some(Box::new(Setup {
            attempt: 42,
            step: Step::Pairing,
            cancel: Some(cancel),
        }));
        assert!(cancel_pairing(&mut dialog));
        assert!(cancelled.try_recv().is_err());
        let _ = update(&mut dialog, Message::Finished(41, Ok(())));
        assert!(matches!(dialog.as_ref().unwrap().step, Step::Pairing));
        let _ = update(&mut dialog, Message::Finished(42, Err(Error::Unknown)));
        assert!(!cancel_pairing(&mut dialog));
        assert!(matches!(
            dialog.unwrap().step,
            Step::Done(Err(Error::Unknown))
        ));
    }
}
