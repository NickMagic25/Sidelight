//! The main page: the drop area for an app file, and the links under it.
use std::path::PathBuf;

use iced::widget::{Space, button, column, container, hover, mouse_area, row, stack, text};
use iced::{Center, Element, Fill, Task, mouse, padding};
use rust_i18n::t;
use sidelight_utils::Package;

use crate::appearance::{self, INTER_SEMIBOLD, Look, Symbol, style, symbol, symbol_stroke};
use crate::picker::{self, Choose};

pub(crate) const GITHUB_URL: &str = "https://github.com/second-light/Sidelight";
const DONATE_URL: &str = "https://ko-fi.com/secondlight";

/// Opens `page` in the browser. On Linux its opener is started apart (`start_apart`): xdg-open, on a desktop it
/// doesn't know (sway, i3), runs the browser itself and waits for it to close, which held the window still till then.
pub(crate) fn open_page(page: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    return sidelight_utils::start_apart(open::commands(page));
    #[cfg(not(target_os = "linux"))]
    open::that(page)
}
/// The app files Sidelight opens.
const KINDS: [&str; 2] = ["ipa", "tipa"];

#[derive(Debug, Clone)]
pub enum Message {
    /// A file is held over the window (true), or taken away again.
    Hovered(bool),
    Dropped(Vec<PathBuf>),
    Pointed(bool),
    /// The drop area clicked: the file picker, then the file chosen, if any.
    Import,
    Picked(Option<PathBuf>),
    /// An app file read: the install page takes over (screen/mod.rs).
    Opened(Package),
    GitHub,
    Support,
    /// Paste a link, Install SideStore: their boxes open (screen/mod.rs).
    PasteLink,
    InstallSideStore,
}

#[derive(Debug, Clone, Default)]
pub struct GeneralScreen {
    /// A file is held over the window: the drop area lights up.
    lit: bool,
    pointed: bool,
}

/// The first of `files` that reads as an app, as the message that opens it.
fn first_app(files: impl IntoIterator<Item = PathBuf>) -> Task<Message> {
    match files.into_iter().find_map(|file| Package::new(file).ok()) {
        Some(app) => Task::done(Message::Opened(app)),
        None => Task::none(),
    }
}

async fn pick_file() -> Option<PathBuf> {
    let (title, kind) = (t!("select_ipa"), t!("ipa"));
    let only = Some((kind.as_ref(), &KINDS[..]));
    if let Some(mut picked) = picker::without_desktop(Choose::File, &title, only, None).await {
        return picked.pop();
    }
    let picker = rfd::AsyncFileDialog::new()
        .add_filter(kind, &KINDS)
        .set_title(title);
    picker
        .pick_file()
        .await
        .map(|file| file.path().to_path_buf())
}

impl GeneralScreen {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Hovered(lit) => {
                self.lit = lit;
                Task::none()
            }
            Message::Pointed(pointed) => {
                self.pointed = pointed;
                Task::none()
            }
            Message::Dropped(files) => {
                self.lit = false;
                let is_app = |file: &PathBuf| {
                    let kind = file.extension().and_then(|kind| kind.to_str());
                    kind.is_some_and(|kind| KINDS.contains(&kind))
                };
                first_app(files.into_iter().filter(is_app))
            }
            Message::Import => Task::perform(pick_file(), Message::Picked),
            Message::Picked(file) => first_app(file),
            Message::GitHub => {
                let _ = open_page(GITHUB_URL);
                Task::none()
            }
            Message::Support => {
                let _ = open_page(DONATE_URL);
                Task::none()
            }
            Message::Opened(_) | Message::PasteLink | Message::InstallSideStore => Task::none(),
        }
    }

    /// The drop area and, under it, the quiet links; the area lights up while a file is held over it.
    /// `paste` false: a box is open, so its buttons keep their room unseen; `sidestore`: an iPhone or iPad is chosen.
    pub fn view(
        &self,
        look: Look,
        scale: f32,
        paste: bool,
        sidestore: bool,
    ) -> Element<'_, Message> {
        let lit = self.lit;
        let filled = lit || self.pointed;
        let (title, help) = if lit {
            (t!("drop_let_go"), t!("drop_let_go_help"))
        } else {
            (t!("drop_here"), t!("drop_kinds"))
        };
        let well = container(symbol_stroke(
            Symbol::Import,
            35.0,
            1.6,
            if filled { look.on_accent } else { look.accent },
        ))
        .center(80)
        .style(move |_| style::well(if filled { look.accent } else { look.well }));
        let words = column![
            container(well).padding(padding::bottom(8)),
            text(title)
                .size(appearance::TEXT_DROP)
                .font(INTER_SEMIBOLD)
                .line_height(appearance::LINE),
            text(help)
                .size(14)
                .color(look.dim)
                .line_height(appearance::LINE),
            container(
                column![
                    shown(paste, paste_link(look)),
                    shown(paste && sidestore, install_sidestore(look)),
                ]
                .spacing(8)
                .align_x(Center)
            )
            .padding(padding::top(10)),
        ]
        .spacing(6)
        .align_x(Center);
        let area = mouse_area(stack![
            appearance::drop_back(look, lit, scale),
            // A little under the middle: the circle and title weigh more than the buttons.
            container(words).center(Fill).padding(padding::top(24)),
        ])
        .on_press(Message::Import)
        .on_enter(Message::Pointed(true))
        .on_exit(Message::Pointed(false))
        .interaction(mouse::Interaction::Pointer);

        let link = |s: Symbol, words: String, message: Message| {
            let drawn = move |colour| {
                button(
                    row![symbol(s, 13.0, colour), text(words.clone()).size(12)]
                        .spacing(6)
                        .align_y(Center),
                )
                .padding(0)
                .style(move |_, status| button::Style {
                    text_color: colour,
                    ..style::bare(look, status)
                })
                .on_press(message.clone())
            };
            // Dim, and the text colour (symbol too) under the pointer.
            hover(drawn(look.dim), drawn(look.text))
        };
        let foot = container(
            row![
                link(Symbol::Star, t!("star_on_github").into(), Message::GitHub),
                link(Symbol::Heart, t!("support").into(), Message::Support),
            ]
            .spacing(24),
        )
        .center_x(Fill);

        column![area, foot].spacing(appearance::GAP).into()
    }
}

const BUTTON_H: f32 = 34.0;

fn drop_button(
    look: Look,
    label: String,
    mark: Symbol,
    message: Message,
) -> Element<'static, Message> {
    super::parts::sized_small(look, label, Some(mark), Some(message), BUTTON_H, 14.0)
}

/// The quiet buttons under the drop area's words, or their room.
fn shown(drawn: bool, button: Element<'static, Message>) -> Element<'static, Message> {
    match drawn {
        true => button,
        false => Space::new().height(BUTTON_H).into(),
    }
}

fn install_sidestore(look: Look) -> Element<'static, Message> {
    let label = t!("sidestore_install").to_string();
    drop_button(look, label, Symbol::Grid, Message::InstallSideStore)
}

fn paste_link(look: Look) -> Element<'static, Message> {
    let label = t!("github_paste_link").to_string();
    drop_button(look, label, Symbol::Link, Message::PasteLink)
}
