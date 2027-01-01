//! The top row: the device menu and the cogwheel on the start screen and its pages; on Settings,
//! the back arrow and the page's name first, the device menu on the right.
use std::borrow::Cow;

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
    let name = match device.is_mac {
        true => t!("this_mac"),
        false => device.shown_name().into(),
    };
    appearance::fit(&name, NAME_W, appearance::TEXT, INTER_SEMIBOLD)
}

/// How `device` is connected: USB or Wi-Fi (always, for one paired by its code); none for this Mac or a device
/// reached from anywhere.
fn tag(device: &Device) -> Option<String> {
    if device.by_code() {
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
    let add = [t!("phone_pair_menu"), t!("tv_pair_menu")];
    let add = add.map(|line| appearance::text_width(&line, appearance::TEXT, INTER_SEMIBOLD));
    let widest = devices
        .iter()
        .map(|d| {
            let tag = tag(d).map_or(0.0, |t| {
                appearance::text_width(&t, TAG_SIZE, INTER_SEMIBOLD) + 12.0
            });
            appearance::text_width(&name(d), appearance::TEXT, INTER_SEMIBOLD) + tag
        })
        .chain(add)
        .fold(0.0, f32::max);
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

/// Whether `device` is also in the list by its other way (paired by its code, listed by Apple's device service), so
/// it's shown once: the chosen one, or else an Apple TV by its code and a phone by its better `way`.
fn listed_already(
    devices: &[Device],
    device: &Device,
    chosen: Option<u32>,
    way: impl Fn(&Device) -> Option<u8>,
) -> bool {
    let is_chosen = |d: &Device| chosen == Some(d.device_id);
    let first = |d: &Device| match device.apple_tv {
        true => d.by_code(),
        false => way(d) > way(device),
    };
    devices.iter().any(|d| {
        d.udid == device.udid
            && d.by_code() != device.by_code()
            && (is_chosen(d) || first(d) && !is_chosen(device))
    })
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
        let shown = self.devices.iter();
        let rows = shown.filter(|d| !listed_already(&self.devices, d, chosen, |d| self.way(d)));
        let rows = rows.map(|device| {
            let on = chosen == Some(device.device_id);
            let row = label(look, device)
                .push(Space::new().width(Fill))
                .push(on.then(|| symbol(Symbol::Check, 14.0, look.accent)));
            menu_item(look, on, row, Message::DeviceChosen(device.device_id))
        });
        let add = |words: Cow<'static, str>, message| {
            let mark = symbol(Symbol::Plus, 16.0, look.dim);
            let line = row![mark, text(words).font(INTER_SEMIBOLD)];
            menu_item(look, false, line.spacing(8).align_y(Center), message)
        };
        let add = [
            add(t!("phone_pair_menu"), Message::PairPhone),
            add(t!("tv_pair_menu"), Message::PairTv),
        ];
        let rows: Vec<_> = match self.devices.is_empty() {
            true => add.into(),
            false => rows.chain([line(look)]).chain(add).collect(),
        };
        menu(look, menu_width(&self.devices), rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Apple TV with a USB port, on the cable, is said to be on the cable.
    #[test]
    fn an_apple_tv_s_tag_says_how_it_s_reached() {
        let mut tv = Device::apple_tv("TV".into(), "UDID".into(), None);
        assert_eq!(tag(&tv).as_deref(), Some(&*t!("wifi")));
        tv.usbmuxd_device = Some(idevice::usbmuxd::UsbmuxdDevice {
            connection_type: Connection::Usb,
            udid: "UDID".into(),
            device_id: 1,
        });
        assert_eq!(tag(&tv).as_deref(), Some("USB"));
    }

    #[test]
    fn a_phone_listed_both_ways_is_one_row() {
        let [by_code, cable, wifi] = super::super::tests::one_phone();
        assert_eq!(tag(&by_code).as_deref(), Some(&*t!("wifi")));
        let code = by_code.device_id;
        let all = [by_code, cable, wifi.clone()];
        let shown = |all: &[Device], chosen, trusted: bool| {
            let way = |d: &Device| (trusted || d.device_id != 1).then(|| sidelight_utils::way(d));
            let shown = all.iter().filter(|d| !listed_already(all, d, chosen, way));
            shown.map(|d| d.device_id).collect::<Vec<_>>()
        };
        for chosen in [None, Some(1), Some(77)] {
            assert_eq!(shown(&all[..2], chosen, true), [1], "{chosen:?}");
        }
        assert_eq!(shown(&all[..2], Some(code), true), [code]);
        assert_eq!(shown(&all[..2], Some(77), false), [code], "no Trust yet");
        assert_eq!(shown(&[all[0].clone(), wifi], None, true), [2]);
        // On the cable and on Wi-Fi, the service's two entries stay as they were.
        assert_eq!(shown(&all, Some(1), true), [1, 2]);
    }

    #[test]
    fn an_apple_tv_in_reach_both_ways_is_shown_once() {
        let paired = Device::apple_tv("TV".into(), "UDID".into(), None);
        let mut listed = paired.clone();
        listed.device_id = 1;
        listed.usbmuxd_device = Some(idevice::usbmuxd::UsbmuxdDevice {
            connection_type: Connection::Usb,
            udid: "UDID".into(),
            device_id: 1,
        });
        let den = Device::apple_tv("Den".into(), "ANOTHER".into(), None);
        let (first, other) = (paired.device_id, den.device_id);
        let all = [listed, paired, den];
        let shown = |chosen| {
            let way = |d: &Device| Some(sidelight_utils::way(d));
            let shown = all.iter().filter(|d| !listed_already(&all, d, chosen, way));
            shown.map(|d| d.device_id).collect::<Vec<_>>()
        };
        assert_eq!(shown(None), [first, other]);
        assert_eq!(shown(Some(first)), [first, other]);
        assert_eq!(shown(Some(other)), [first, other]);
        assert_eq!(shown(Some(1)), [1, other]);
    }
}
