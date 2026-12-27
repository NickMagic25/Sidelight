//! The main page's line while a phone on the cable doesn't trust this computer yet, and the watch behind it
//! (`sidelight_utils::trust`).

use iced::Element;
use iced::Length::Shrink;
use rust_i18n::t;
use sidelight_utils::Device;
use sidelight_utils::trust::Seen;

use super::Message;
use super::device_service::panel;
use super::remote::{Tone, status};
use crate::appearance::Look;

/// Watches a phone just plugged in by cable, telling the app each change.
pub fn watch(device: Device) -> iced::Task<Message> {
    use iced::futures::{SinkExt, StreamExt, channel::mpsc};
    let id = device.device_id;
    let messages = iced::stream::channel(10, move |mut output: mpsc::Sender<Message>| async move {
        let (tx, mut rx) = mpsc::unbounded::<Seen>();
        crate::background::thread(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(sidelight_utils::trust::watch(&device, |seen| {
                    let _ = tx.unbounded_send(seen);
                })),
                Err(e) => log::warn!("Trust: {e}"),
            }
        });
        while let Some(seen) = rx.next().await {
            let _ = output.send(Message::Trust(id, seen)).await;
        }
    });
    iced::Task::run(messages, |message| message)
}

/// The line for a phone that doesn't trust this computer yet; none for a device with no Trust to tap.
pub fn view<'a>(look: Look, device: &Device, seen: Seen) -> Option<Element<'a, Message>> {
    let (tone, words, help) = line(device, seen)?;
    let rows = vec![(help, false)];
    Some(panel(look, status(look, tone, words, rows, Shrink)))
}

fn line(device: &Device, seen: Seen) -> Option<(Tone, String, String)> {
    let phone = device.shown_name();
    let (tone, words, help) = match seen {
        _ if !device.asks_trust() => return None,
        Seen::Refused => (
            Tone::Bad,
            t!("trust_refused", phone = phone),
            t!("trust_refused_help"),
        ),
        _ => (
            Tone::Action,
            t!("trust_waiting", phone = phone),
            t!("trust_waiting_help"),
        ),
    };
    Some((tone, words.into(), help.into()))
}

/// A test build's Trust lines on the previews, a device each: `SIDELIGHT_PREVIEW_TRUST` = `waiting` or `refused`, or
/// several (`waiting,refused,waiting`).
pub fn preview() -> Vec<Seen> {
    let asked = option_env!("SIDELIGHT_TEST_SWITCHES")
        .and_then(|_| std::env::var("SIDELIGHT_PREVIEW_TRUST").ok())
        .unwrap_or_default();
    let seen = |word| match word {
        "waiting" => Some(Seen::Waiting),
        "refused" => Some(Seen::Refused),
        _ => None,
    };
    asked.split(',').filter_map(seen).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decided as it's drawn: a device silent when it was plugged in has its line once it says it's a phone.
    #[test]
    fn only_a_phone_or_ipad_has_a_trust_line() {
        rust_i18n::set_locale("en");
        let mut device = super::super::preview::devices().remove(0);
        for seen in [Seen::Waiting, Seen::Refused] {
            device.name = "Den".into();
            let (_, words, _) = line(&device, seen).unwrap();
            assert!(words.contains("Den"));
            device.apple_tv = true;
            assert!(line(&device, seen).is_none(), "an Apple TV");
            (device.apple_tv, device.name) = (false, "".into());
            assert!(line(&device, seen).is_none(), "not known yet");
        }
    }
}
