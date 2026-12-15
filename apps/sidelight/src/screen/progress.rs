//! The installing, finished and failed pages.
use std::collections::HashMap;

use iced::Alignment::Center;
use iced::padding;
use iced::widget::{Column, column, container, image, progress_bar, text};
use iced::{Color, Element, Fill, Font, Task};
use rust_i18n::t;
use sidelight_utils::Device;

use super::package::{icon_picture, icon_shadow};
use super::parts::{main_button, words};
use super::plain_error::{PlainError, percent_text, plain_error};
use crate::appearance::{
    self, INTER, INTER_MEDIUM, INTER_SEMIBOLD, Look, Symbol, balance, style, symbol_stroke,
    text_width,
};
use crate::subscriptions::Progress;

const ICON: f32 = 64.0;
const BAR_W: f32 = 360.0;
const NOTE_W: f32 = 320.0;
/// The error box's width (420) less its padding and border.
const ERROR_MARGIN: f32 = 16.0;
const ERROR_W: f32 = 420.0 - 2.0 * ERROR_MARGIN - 2.0;

#[derive(Debug, Clone)]
pub enum Message {
    /// A step's words and how far the install has got: -1 failed (the words say why), 100 finished.
    Step(String, i32),
    /// Failed with these words (a preview).
    Failed(String),
    Finished,
    /// The device's own names for the apps a failure lists.
    AppNames(HashMap<String, String>),
    Back,
}

/// A step's place for a note on the finished page in place of how far it has got.
pub const NOTE: i32 = 101;

#[derive(Debug, Clone, Default)]
pub struct ProgressScreen {
    pub status: String,
    pub progress: i32,
    /// Until it finishes or fails; Back waits meanwhile.
    pub installing: bool,
    /// The install's steps as it sends them.
    pub steps: Option<Progress>,
    pub app: String,
    pub icon: Option<image::Handle>,
    pub device: Option<Device>,
    pub failure: Option<PlainError>,
    /// Signed here with an Apple ID: only then can a refused signature be Apple's block on that Apple ID.
    pub apple_id_signed: bool,
    names: HashMap<String, String>,
    /// Lines for the finished page.
    notes: Vec<String>,
}

impl ProgressScreen {
    /// An install of `app` to `device` just begun, its steps arriving on `steps`.
    pub fn started(
        steps: Progress,
        app: String,
        icon: Option<image::Handle>,
        device: Option<Device>,
        apple_id_signed: bool,
    ) -> Self {
        Self {
            installing: true,
            apple_id_signed,
            steps: Some(steps),
            app,
            icon,
            device,
            ..Self::default()
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Step(why, -1) | Message::Failed(why) => self.fail(&why),
            Message::Step(note, NOTE) => {
                self.notes.push(note);
                Task::none()
            }
            Message::Step(words, done) => {
                (self.status, self.progress) = (words, done);
                if done < 100 {
                    return Task::none();
                }
                self.end();
                Task::done(Message::Finished)
            }
            Message::Finished => {
                self.progress = 100;
                self.end();
                Task::none()
            }
            Message::AppNames(names) => {
                self.names = names;
                Task::none()
            }
            Message::Back => Task::none(),
        }
    }

    fn end(&mut self) {
        self.steps = None;
        self.installing = false;
    }

    /// The device as the device menu names it ("This Mac", or iPhone or iPad when it gave no name).
    fn device_name(&self) -> String {
        self.device
            .as_ref()
            .map(super::top_bar::name)
            .unwrap_or_default()
    }

    /// The failed state; when the words name apps, asks the device what it calls them.
    fn fail(&mut self, raw: &str) -> Task<Message> {
        let mut failure = plain_error(raw);
        if !self.apple_id_signed && sidelight_utils::signing_blocked(raw) {
            failure.body = raw.to_string(); // the app's own signature, not an Apple ID's
        }
        self.progress = -1;
        self.end();
        let ask = self.device.clone().filter(|_| !failure.apps.is_empty());
        self.failure = Some(failure);
        // In a runtime of its own: the phone's connection needs Tokio's, which the window's executor isn't.
        match ask {
            Some(device) => crate::background::task(
                crate::background::Threads::Many,
                move || async move { device.app_names().await.unwrap_or_default() },
                Message::AppNames,
            ),
            None => Task::none(),
        }
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let device = self.device_name();
        let centre = match (&self.failure, self.progress >= 100) {
            (Some(failure), _) => self.failed(look, failure),
            (None, true) => column![
                well(look.green, Symbol::Check),
                words(t!("progress_finished"), appearance::TEXT_TITLE, look.text)
                    .font(INTER_SEMIBOLD),
                words(
                    t!("progress_now_on", app = self.app, device = device),
                    12.5,
                    look.dim
                ),
            ]
            .extend(self.notes.iter().map(|note| {
                let lines = balance(note, NOTE_W, appearance::TEXT_HELP, INTER);
                let note = centred(lines, appearance::TEXT_HELP, 1.4, look.dim, INTER);
                container(note).padding(padding::top(10)).into()
            })),
            (None, false) => self.installing(look, &device),
        };
        column![
            container(centre.spacing(4).align_x(Center)).center(Fill),
            self.back(look)
        ]
        .spacing(appearance::GAP)
        .into()
    }

    fn installing(&self, look: Look, device: &str) -> Column<'_, Message> {
        let step = match percent_text(self.progress) {
            Some(percent) if !self.status.is_empty() => format!("{} · {percent}", self.status),
            Some(percent) => percent,
            None => self.status.clone(),
        };
        let bar = progress_bar(0.0..=100.0, self.progress.clamp(0, 100) as f32)
            .length(BAR_W)
            .girth(6.0)
            .style(move |_| style::bar(look, 6.0));
        let note = balance(
            &t!("progress_keep_connected"),
            NOTE_W,
            appearance::TEXT_HELP,
            INTER,
        );
        column![
            gap_below(
                icon_shadow(icon_picture(look, self.icon.clone(), ICON, 1.0), ICON, 0.25),
                10.0
            ),
            words(
                t!("progress_installing", app = self.app),
                appearance::TEXT_TITLE,
                look.text
            )
            .font(INTER_SEMIBOLD),
            words(t!("progress_on", device = device), 12.5, look.dim),
            container(bar).padding(padding::top(14).bottom(4)),
            words(step, 12.5, look.dim),
            container(centred(note, appearance::TEXT_HELP, 1.4, look.dim, INTER))
                .padding(padding::top(10)),
        ]
    }

    /// The error's words in a box, and the apps it names by the device's own names where it gave them.
    fn failed(&self, look: Look, failure: &PlainError) -> Column<'_, Message> {
        let body = balance(&failure.body, ERROR_W, appearance::TEXT_HELP, INTER);
        let names: Vec<String> = failure
            .apps
            .iter()
            .map(|id| self.names.get(id).unwrap_or(id).clone())
            .collect();
        // As wide as the widest line, words or app name, with an even margin: no empty band either side.
        // The words measured whole, as they are drawn: a line alone could be shaped differently.
        let widest = names
            .iter()
            .map(|name| text_width(name, appearance::TEXT_HELP, INTER_MEDIUM))
            .fold(text_width(&body, appearance::TEXT_HELP, INTER), f32::max);
        let mut inside = column![centred(body, appearance::TEXT_HELP, 1.45, look.text, INTER)]
            .spacing(6)
            .width(Fill)
            .align_x(Center);
        if !names.is_empty() {
            inside = inside.push(
                Column::from_iter(names.into_iter().map(|name| {
                    centred(name, appearance::TEXT_HELP, 1.45, look.text, INTER_MEDIUM).into()
                }))
                .align_x(Center),
            );
        }
        let error = container(inside)
            .padding([10.0, ERROR_MARGIN])
            .width(widest.ceil().min(ERROR_W) + 2.0 * ERROR_MARGIN + 2.0)
            .style(move |_| style::field_box(look));
        column![
            well(look.red, Symbol::X),
            words(failure.title.clone(), appearance::TEXT_TITLE, look.text).font(INTER_SEMIBOLD),
            container(error).padding(padding::top(12)),
        ]
    }

    /// Back, which waits while the app is installing.
    fn back(&self, look: Look) -> Element<'_, Message> {
        let back = (!self.installing).then_some(Message::Back);
        main_button(look, Symbol::Back, t!("back").into(), false, back)
            .width(Fill)
            .into()
    }
}

/// Lines already balanced, each centred.
fn centred<'a>(lines: String, size: f32, height: f32, color: Color, font: Font) -> text::Text<'a> {
    text(lines)
        .size(size)
        .line_height(height)
        .color(color)
        .font(font)
        .align_x(Center)
}

fn gap_below<'a>(part: impl Into<Element<'a, Message>>, gap: f32) -> Element<'a, Message> {
    container(part).padding(padding::bottom(gap)).into()
}

/// The finished tick or the failed cross in its tinted round well.
fn well<'a>(color: Color, mark: Symbol) -> Element<'a, Message> {
    gap_below(
        container(symbol_stroke(mark, 28.0, 1.6, color))
            .center(ICON)
            .style(move |_| style::well(color.scale_alpha(0.14))),
        10.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_is_named_as_the_device_menu_names_it() {
        let mut screen = ProgressScreen::default();
        let device = |name: &str, is_mac: bool| Device {
            name: name.into(),
            udid: "u".into(),
            device_id: 1,
            usbmuxd_device: None,
            tunnel: None,
            is_mac,
            tablet: true,
            apple_tv: false,
            wifi_pairing: None,
        };
        screen.device = Some(device("", false));
        assert_eq!(screen.device_name(), "iPad");
        screen.device = Some(device("Studio Mac", true));
        assert_eq!(screen.device_name(), "This Mac");
        screen.device = Some(device("Fern's iPad", false));
        assert_eq!(screen.device_name(), "Fern's iPad");
    }
}
