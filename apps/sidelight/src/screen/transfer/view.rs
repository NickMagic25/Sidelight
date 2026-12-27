//! How the box looks.
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Column, column, container, row};
use iced::{Color, Element};
use rust_i18n::t;

use super::super::parts::{
    self, box_title, box_words, choices, indent, menu_item, over_window, progress, small, words,
};
use super::{Choice, Message, Run, Shown, Transfer, files, unsaved};
use crate::appearance::{self, Look, Symbol, style, symbol};
use crate::server::api::Platform;
use crate::server::plain;
use crate::server::transfer::run::{Original, Step};

/// The devices before they scroll.
const DEVICES_H: f32 = 100.0;

impl Transfer {
    pub fn view(&self, look: Look) -> Option<Element<'_, Message>> {
        let close = || (t!("transfer_close").to_string(), Some(Message::Close));
        Some(match self.shown.as_ref()? {
            Shown::Asking(_, name) => {
                let title = t!("transfer_title", app = plain(name, 60));
                let cancel = small(look, t!("cancel").into(), None, Some(Message::Close));
                over_window(
                    look,
                    column![
                        box_title(Symbol::Share, look.accent, title.into()),
                        container(box_words(look, t!("transfer_asking").into()))
                            .padding(indent(8.0, 16.0)),
                        cancel
                    ],
                )
            }
            Shown::Choosing(_, choice) => choice.view(look),
            Shown::Running(no) => {
                let run = self.runs.iter().find(|run| run.no == *no)?;
                run.view(look)
            }
            Shown::Said { words, warns } => {
                let (mark, tint) = match warns {
                    true => (Symbol::Alert, look.amber_dot),
                    false => (Symbol::Check, look.accent),
                };
                let (label, press) = close();
                over_window(
                    look,
                    column![
                        box_title(mark, tint, t!("transfer_name").into()),
                        container(box_words(look, words.clone())).padding(indent(8.0, 16.0)),
                        small(look, label, None, press)
                    ],
                )
            }
        })
    }
}

impl Choice {
    fn view(&self, look: Look) -> Element<'_, Message> {
        let subject = &self.found.subject;
        let print = |said: String, ink: Color| words(said, appearance::TEXT_HELP, ink);
        let mut inside = column![box_words(
            look,
            t!("transfer_body", device = subject.device).into()
        )]
        .spacing(10);

        let devices = self.devices().map(|device| {
            let on = self.device.as_ref() == Some(&device.id);
            let kind = match device.platform {
                Platform::Tv => Symbol::Tv,
                Platform::Phone => Symbol::Phone,
            };
            let name = row![
                symbol(kind, 16.0, look.dim),
                words(plain(&device.name, 60), appearance::TEXT, look.text).width(Fill),
            ]
            .push(on.then(|| symbol(Symbol::Check, 14.0, look.accent)))
            .spacing(8)
            .align_y(Center);
            menu_item(look, on, name, Message::Device(device.id.clone()))
        });
        let devices = iced::widget::scrollable(Column::from_iter(devices).spacing(2))
            .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
        inside = inside.push(parts::labelled(
            look,
            t!("transfer_which", device = subject.device),
            container(devices).max_height(DEVICES_H),
        ));
        if let Some(trouble) = self.trouble() {
            inside = inside.push(print(trouble, look.amber_text));
        }

        let place = || {
            let app = subject.followed.as_ref();
            let place = app.map(|app| match app.source.is_empty() {
                true => app.page.clone(),
                false => app.source_name.clone(),
            });
            plain(&place.unwrap_or_default(), 60)
        };
        let from = match &self.original {
            Some(Original::Library(_)) => Some(t!("transfer_from_library").to_string()),
            Some(Original::Place) => Some(t!("transfer_from_place", place = place()).into()),
            Some(Original::File(file)) => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                Some(t!("transfer_from_file", name = plain(&name, 60)).into())
            }
            None => None,
        };
        if let Some(from) = from {
            inside = inside.push(print(from, look.dim));
        }
        if let Some(why) = &self.why {
            inside = inside.push(print(why.clone(), look.amber_text));
        }
        if !matches!(self.original, Some(Original::Library(_))) {
            let label = match self.original {
                Some(_) => t!("transfer_choose_other"),
                None => t!("transfer_choose_file"),
            };
            let pick = small(look, label.into(), Some(Symbol::File), Some(Message::Pick));
            inside = inside.push(pick);
        }
        if !subject.files.is_empty() {
            let sent = t!("transfer_sends_files", what = files(subject));
            inside = inside.push(print(sent.into(), look.dim));
        }
        if !subject.recorded {
            inside = inside.push(print(t!("transfer_not_recorded").into(), look.dim));
        }
        if subject.followed.is_some() {
            inside = inside.push(print(t!("transfer_updates_stop").into(), look.dim));
        }
        let title = t!("transfer_title", app = plain(&subject.name, 60));
        let go = self.plan().map(|_| Message::Go);
        over_window(
            look,
            column![
                box_title(Symbol::Share, look.accent, title.into()),
                container(inside).padding(indent(8.0, 16.0)),
                choices(
                    look,
                    (t!("cancel").into(), Some(Message::Close)),
                    (t!("transfer_go").into(), go),
                )
            ],
        )
    }
}

impl Run {
    fn view(&self, look: Look) -> Element<'_, Message> {
        let device = &self.device;
        let (said, done) = match &self.step {
            Step::Turn => (t!("transfer_step_turn"), None),
            Step::Downloading(done) => (t!("transfer_step_download"), Some(*done)),
            Step::Checking => (t!("transfer_step_check"), None),
            Step::Uploading(sent) if sent.part() >= 1.0 => (t!("transfer_step_added"), None),
            Step::Uploading(sent) => (t!("transfer_step_upload"), Some(sent.part())),
            // `FilesLeft` is no step of its own.
            Step::Files | Step::FilesLeft => (t!("transfer_step_files"), None),
            Step::Ordering => (t!("transfer_step_order"), None),
            Step::Unsure => (t!("transfer_step_unsure"), None),
            Step::Quiet => (t!("transfer_step_quiet"), None),
            Step::Queued => (t!("transfer_step_queued"), None),
            Step::Working => (t!("transfer_step_working", device = device), None),
            Step::Silent => (t!("transfer_step_silent"), None),
            Step::Unsaved(why) => (unsaved(&self.name, why).into(), None),
            Step::Lapsed => (t!("transfer_step_lapsed", app = self.name), None),
        };
        let mut inside = column![box_words(look, said.into())].spacing(10);
        if let Some(done) = done {
            inside = inside.push(progress(look, done, Fill, 6.0));
        }
        let cancel = self.cancel.is_some();
        let help = match cancel {
            true => t!("transfer_can_stop"),
            false => t!("transfer_goes_on"),
        };
        inside = inside.push(words(help, appearance::TEXT_HELP, look.dim));
        let mut buttons = row![small(
            look,
            t!("transfer_close").into(),
            None,
            Some(Message::Close)
        )]
        .spacing(10);
        if cancel {
            let stop = Some(Message::Cancel);
            buttons = buttons.push(small(look, t!("transfer_stop").into(), None, stop));
        }
        let title = t!("transfer_title", app = self.name);
        over_window(
            look,
            column![
                box_title(Symbol::Share, look.accent, title.into()),
                container(inside).padding(indent(8.0, 16.0)),
                buttons
            ],
        )
    }
}
