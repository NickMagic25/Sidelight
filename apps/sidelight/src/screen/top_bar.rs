//! The top row: the device menu and the cogwheel on the start screen and its pages; on Settings,
//! the back arrow and the page's name first, the device menu on the right.
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::alignment::Vertical;
use iced::widget::{Row, Space, button, container, row, text};
use iced::{Element, padding};
use idevice::usbmuxd::Connection;
use rust_i18n::t;
use sidelight_utils::Device;

use super::parts::{line, menu, menu_item};
use super::{Message, Screen, Sidelight};
use crate::appearance::{self, Align, INTER_SEMIBOLD, Look, MENU_GAP, Symbol, style, symbol};

/// The widest a device's name is drawn, in the menu and on its button.
const NAME_W: f32 = 200.0;
/// The menu's width in the design, wider only for a long name.
const MENU_W: f32 = 250.0;
const TAG_SIZE: f32 = 10.5;

/// The name shown for `device`: "This Mac" in the reader's language, or its kind when it didn't say its name.
pub(super) fn name(device: &Device) -> String {
    let name = if device.is_mac {
        t!("this_mac").to_string()
    } else if device.name.trim().is_empty() {
        match (device.apple_tv, device.tablet) {
            (true, _) => "Apple TV",
            (false, true) => "iPad",
            (false, false) => "iPhone",
        }
        .to_string()
    } else {
        device.name.clone()
    };
    appearance::fit(&name, NAME_W, appearance::TEXT, INTER_SEMIBOLD)
}

/// How `device` is connected: USB or Wi-Fi (an Apple TV's); none for this Mac or a device reached from anywhere.
fn tag(device: &Device) -> Option<String> {
    if device.apple_tv {
        return Some(t!("wifi").to_string());
    }
    match device.usbmuxd_device.as_ref()?.connection_type {
        Connection::Usb => Some("USB".into()),
        Connection::Network(_) => Some(t!("wifi").to_string()),
        Connection::Unknown(_) => None,
    }
}

/// A device's symbol in the accent, its name in 600 and its connection as a small tag.
fn label<'a>(look: Look, device: &Device) -> Row<'a, Message> {
    let kind = if device.is_mac {
        Symbol::Laptop
    } else if device.apple_tv {
        Symbol::Tv
    } else if device.tablet {
        Symbol::Tablet
    } else {
        Symbol::Phone
    };
    let mut parts = row![
        symbol(kind, 16.0, look.accent),
        text(name(device)).font(INTER_SEMIBOLD),
    ];
    if let Some(tag) = tag(device) {
        parts = parts.push(
            container(
                text(tag)
                    .size(TAG_SIZE)
                    .font(INTER_SEMIBOLD)
                    .line_height(1.2),
            )
            .padding([2, 6])
            .style(move |_| style::tag(look)),
        );
    }
    parts.spacing(8).align_y(Center)
}

/// The menu's width: the design's 250, or enough for its longest line.
fn menu_width(devices: &[Device]) -> f32 {
    let pair = appearance::text_width(&t!("tv_pair_menu"), appearance::TEXT, INTER_SEMIBOLD);
    let widest = devices
        .iter()
        .map(|d| {
            let tag = tag(d).map_or(0.0, |t| {
                appearance::text_width(&t, TAG_SIZE, INTER_SEMIBOLD) + 12.0
            });
            appearance::text_width(&name(d), appearance::TEXT, INTER_SEMIBOLD) + tag
        })
        .fold(pair, f32::max);
    // Around the name and tag: the menu's padding and border 12, a row's padding 18, symbol 16, tick 14, gaps 32.
    MENU_W.max((92.0 + widest).ceil())
}

fn square<'a>(look: Look, s: Symbol, message: Message) -> Element<'a, Message> {
    sized(look, s, appearance::SQUARE, 16.0, message)
}

fn sized<'a>(
    look: Look,
    s: Symbol,
    side: f32,
    drawn: f32,
    message: Message,
) -> Element<'a, Message> {
    button(container(symbol(s, drawn, look.text)).center(Fill))
        .width(side)
        .height(side)
        .padding(0)
        .style(move |_, status| style::square(look, status))
        .on_press(message)
        .into()
}

impl Sidelight {
    pub(super) fn view_top_bar(&self) -> Element<'_, Message> {
        let look = self.look();
        let title = match &self.screen {
            Screen::Settings(_) => Some(t!("settings")),
            Screen::Device(_) => Some(t!("device_view_title")),
            _ => None,
        };
        let align = if title.is_some() {
            Align::Right
        } else {
            Align::Left
        };
        let devices = self.device_menu_button(look, align);
        let (tall, beside) = match title {
            Some(_) => (appearance::SQUARE, Vertical::Center),
            // The device's chip keeps its place under a taller Settings button.
            None => (appearance::GEAR, Vertical::Bottom),
        };
        let top = match title {
            Some(title) => row![
                square(look, Symbol::Back, Message::Back),
                text(title)
                    .size(appearance::TEXT_TITLE)
                    .font(INTER_SEMIBOLD),
                Space::new().width(Fill),
                devices,
            ],
            None => row![
                devices,
                Space::new().width(Fill),
                sized(
                    look,
                    Symbol::Cog,
                    appearance::GEAR,
                    23.0,
                    Message::OpenSettings
                ),
            ],
        };
        top.spacing(10).height(tall).align_y(beside).into()
    }

    fn device_menu_button(&self, look: Look, align: Align) -> Element<'_, Message> {
        let chev = symbol(Symbol::Chev, 14.0, look.dim);
        let label = match &self.selected_device {
            Some(device) => label(look, device).push(chev),
            None => row![
                symbol(Symbol::Phone, 16.0, look.dim),
                text(t!("no_device")).color(look.dim),
                chev,
            ]
            .spacing(8)
            .align_y(Center),
        };
        let open = self.device_menu;
        let chip = button(container(label).height(Fill).align_y(Center))
            .height(appearance::SQUARE)
            .padding(padding::left(12).right(11))
            .style(move |_, status| style::chip(look, open, status))
            .on_press(Message::DeviceMenu(true));
        appearance::popover(
            appearance::ringed(open, look, appearance::RADIUS, chip),
            open.then(|| self.device_menu(look)),
            align,
            MENU_GAP,
            Message::DeviceMenu(false),
        )
    }

    fn device_menu(&self, look: Look) -> Element<'_, Message> {
        let chosen = self.selected_device.as_ref().map(|d| d.device_id);
        let rows = self.devices.iter().map(|device| {
            let on = chosen == Some(device.device_id);
            let row = label(look, device)
                .push(Space::new().width(Fill))
                .push(on.then(|| symbol(Symbol::Check, 14.0, look.accent)));
            menu_item(look, on, row, Message::DeviceChosen(device.device_id))
        });
        let pair = row![
            symbol(Symbol::Plus, 16.0, look.dim),
            text(t!("tv_pair_menu")).font(INTER_SEMIBOLD),
        ]
        .spacing(8)
        .align_y(Center);
        let pair = menu_item(look, false, pair, Message::PairTv);
        let rows: Vec<_> = match self.devices.is_empty() {
            true => vec![pair],
            false => rows.chain([line(look), pair]).collect(),
        };
        menu(look, menu_width(&self.devices), rows)
    }
}
