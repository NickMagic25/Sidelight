//! Show me how: a setting's short steps in a box over Settings, and its full guide on GitHub.
use iced::Length::{Fill, Fixed};
use iced::widget::{Column, column, container, row, scrollable, text};
use iced::{Element, Padding};
use rust_i18n::t;

use super::general::GITHUB_URL;
use super::parts;
use super::settings::Message;
use crate::appearance::{self, INTER_SEMIBOLD, Look, style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guide {
    Remote,
    Phone,
    Library,
}

/// Where the library answers on the computer that runs it (compose.yaml's own port).
const LIBRARY_ADDRESS: &str = "http://127.0.0.1:8787";
/// The same command runs inside the api container on Compose and Kubernetes.
const LIBRARY_TOKEN: &str = "/usr/local/bin/sidelight-server token";
/// The library's guide, on the branch that has it so far.
const LIBRARY_REPO: &str = "https://github.com/NickMagic25/Sidelight";
const LIBRARY_BRANCH: &str = "sidelight-server/self-hosted-store";

/// One heading and its lines, numbered when they're steps.
struct Part {
    heading: String,
    lines: Vec<String>,
    numbered: bool,
}

impl Guide {
    fn title(self) -> String {
        match self {
            Guide::Remote => t!("guide_remote_title"),
            Guide::Phone => t!("guide_phone_title"),
            Guide::Library => t!("guide_library_title"),
        }
        .into()
    }

    fn parts(self) -> Vec<Part> {
        let part = |heading: std::borrow::Cow<'_, str>,
                    lines: Vec<std::borrow::Cow<'_, str>>,
                    numbered| Part {
            heading: heading.into(),
            lines: lines.into_iter().map(Into::into).collect(),
            numbered,
        };
        match self {
            Guide::Remote => vec![
                part(
                    t!("guide_need"),
                    vec![
                        t!("guide_remote_need_computer"),
                        t!("guide_remote_need_ios", version = crate::remote::OLDEST_IOS),
                        t!("guide_remote_need_tailscale"),
                        t!("guide_remote_need_apps"),
                    ],
                    false,
                ),
                part(
                    t!("guide_setting_up"),
                    vec![
                        t!("guide_remote_setup_tailscale"),
                        t!("guide_remote_setup_switch"),
                        t!("guide_remote_setup_trust"),
                        t!("guide_remote_setup_check"),
                    ],
                    true,
                ),
            ],
            Guide::Phone => vec![
                part(
                    t!("guide_need"),
                    vec![
                        t!("guide_phone_need_computer"),
                        t!("guide_phone_need_phone"),
                        t!("guide_phone_need_tailscale"),
                    ],
                    false,
                ),
                part(
                    t!("guide_setting_up"),
                    vec![t!("guide_phone_setup_scan"), t!("guide_phone_setup_home")],
                    true,
                ),
                part(
                    t!("guide_phone_installing"),
                    vec![
                        t!("guide_phone_install_download"),
                        t!("guide_phone_install_choose"),
                        t!("guide_phone_install_go"),
                    ],
                    true,
                ),
            ],
            // Its page is in English only, so its controls are named as they read there.
            Guide::Library => vec![
                part(
                    t!("guide_need"),
                    vec![
                        t!("guide_library_need_server"),
                        t!("guide_library_need_device", button = t!("usb_setup")),
                        t!("guide_library_need_address", address = LIBRARY_ADDRESS),
                        t!("guide_library_need_token", command = LIBRARY_TOKEN),
                    ],
                    false,
                ),
                part(
                    t!("guide_phone_installing"),
                    vec![
                        t!("guide_library_open", user = "sidelight"),
                        t!("guide_library_install", button = "Install"),
                        t!("guide_library_auto", switch = "Refresh automatically"),
                        t!("guide_library_update", button = "Update"),
                    ],
                    true,
                ),
            ],
        }
    }

    fn last(self) -> String {
        match self {
            Guide::Remote => t!("guide_remote_after"),
            Guide::Phone => t!("guide_phone_wifi"),
            Guide::Library => t!("guide_library_after"),
        }
        .into()
    }

    /// The full guide on GitHub.
    pub fn page(self) -> String {
        let (repo, branch, doc) = match self {
            Guide::Remote => (GITHUB_URL, "main", "refresh-from-anywhere"),
            Guide::Phone => (GITHUB_URL, "main", "install-from-your-phone"),
            Guide::Library => (LIBRARY_REPO, LIBRARY_BRANCH, "server-worker"),
        };
        format!("{repo}/blob/{branch}/docs/{doc}.md")
    }
}

const WIDTH: f32 = 530.0;
/// The steps scroll past this, so the box fits the window (Windows' page is 500 points) in every language.
const STEPS_MAX_H: f32 = 364.0 + appearance::TITLE_BAR;

pub fn view<'a>(look: Look, guide: Guide) -> Element<'a, Message> {
    let said = |words: String| parts::lined(parts::words(words, appearance::TEXT, look.text));
    let mut steps = Column::new().spacing(10);
    for part in guide.parts() {
        let mut lines = column![said(part.heading).font(INTER_SEMIBOLD)].spacing(4);
        for (i, line) in part.lines.into_iter().enumerate() {
            let mark = if part.numbered {
                format!("{}.", i + 1)
            } else {
                "•".into()
            };
            // Each step's mark on the side reading starts from.
            let mark = parts::words(mark, appearance::TEXT, look.dim)
                .width(Fixed(16.0))
                .align_x(parts::start());
            lines = lines.push(row![mark, said(line)]);
        }
        steps = steps.push(lines);
    }
    let steps = steps.push(said(guide.last()));
    let steps = scrollable(container(steps).padding(Padding::ZERO.right(14)))
        .direction(scrollable::Direction::Vertical(style::scrollbar()));
    let body = column![
        parts::lined(text(guide.title()).size(14).font(INTER_SEMIBOLD)),
        container(steps).max_height(STEPS_MAX_H),
        parts::choices(
            look,
            (t!("update_close").into(), Some(Message::Guide(None))),
            (t!("guide_full").into(), Some(Message::OpenGuide(guide))),
        ),
    ]
    .spacing(12);
    let dialog = container(body.width(Fill))
        .width(WIDTH)
        .padding(Padding::new(18.0).bottom(16.0))
        .style(move |_| style::menu_box(look, 14.0));
    // Over the whole window, title bar too; opaque, so nothing behind it can be pressed meanwhile.
    iced::widget::opaque(
        container(dialog)
            .center(Fill)
            .style(move |_| style::scrim(look)),
    )
}
