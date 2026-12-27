//! Install SideStore or LiveContainer: one of the two picked, got from its GitHub page, installed with its pairing file
//! and followed in App Updates; or, with it already there, just a new pairing file. The finished page's phone steps
//! are here too. A test build shows the box's states made up with SIDELIGHT_PREVIEW_SIDESTORE.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iced::widget::{Column, Space, button, column, container, responsive, row, scrollable};
use iced::{Center, Element, Fill, Padding, Top, padding};
use rust_i18n::t;
use sidelight_utils::SignerApp;
use sidelight_utils::github_releases::{
    GhRelease, Page, ReadError, Releases, offer, page_from_link, shape,
};
use sidelight_utils::self_update::Download;
use sidelight_utils::{Package, StoreApps};

use super::github_link::{FollowSetup, Origin, download_row, mb};
use super::parts::{self, choices, lined, words};
use crate::appearance::{self, INTER, INTER_MEDIUM, Look, Symbol, radio, style};

/// The two the box offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    SideStore,
    /// LiveContainer with SideStore inside.
    LiveContainer,
}

impl Store {
    const BOTH: [Self; 2] = [Self::SideStore, Self::LiveContainer];

    fn page(self) -> Page {
        let page = match self {
            Self::SideStore => "SideStore/SideStore",
            Self::LiveContainer => "LiveContainer/LiveContainer",
        };
        page_from_link(page).expect("a GitHub page")
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::SideStore => "SideStore.ipa",
            Self::LiveContainer => "LiveContainer+SideStore.ipa",
        }
    }

    pub fn app(self) -> SignerApp {
        match self {
            Self::SideStore => SignerApp::SideStore,
            Self::LiveContainer => SignerApp::LiveContainerAndSideStore,
        }
    }

    /// SideStore's Nightly can't read a pairing file put in from a computer yet. LiveContainer's can, and its makers
    /// send people from the stable version to it.
    fn use_tests(self) -> bool {
        self == Self::LiveContainer
    }

    /// Its makers' own install guide, for the phone steps.
    pub fn guide(self) -> &'static str {
        match self {
            Self::SideStore => "https://docs.sidestore.io/docs/installation/install",
            Self::LiveContainer => "https://livecontainer.github.io/docs/installation/lc_sidestore",
        }
    }

    pub fn guide_label(self) -> String {
        match self {
            Self::SideStore => t!("sidestore_guide"),
            Self::LiveContainer => t!("livecontainer_guide"),
        }
        .into()
    }

    pub fn installed_label(self) -> String {
        match self {
            Self::SideStore => t!("sidestore_installed"),
            Self::LiveContainer => t!("livecontainer_installed"),
        }
        .into()
    }

    /// Its name in the box, and what it's for.
    fn said(self) -> (String, String) {
        match self {
            Self::SideStore => ("SideStore".into(), t!("sidestore_what").into()),
            Self::LiveContainer => (
                t!("livecontainer_name").into(),
                t!("livecontainer_what").into(),
            ),
        }
    }
}

/// WireGuard in the App Store, the VPN SideStore's own set-up uses.
pub const WIREGUARD: &str = "https://apps.apple.com/app/wireguard/id1441195209";
const WIDTH: f32 = 400.0;
/// The box's margins, the gap above its buttons, and the least left between it and the window's edge.
const MARGIN: f32 = 18.0;
const BOTTOM: f32 = 16.0;
const GAP: f32 = 18.0;
const EDGE: f32 = 8.0;
/// The room for a choice's words: the box less its margins, the choice's own, and the radio and its gap.
const ABOUT_W: f32 = WIDTH - 2.0 * MARGIN - 28.0 - 26.0;

/// What the device says before anything is installed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub apps: StoreApps,
    /// Developer Mode, where the system has it (iOS 16 and later).
    pub developer_mode: Option<bool>,
    /// Its pairing file is still to be made, for which it asks to trust this computer.
    pub asks_trust: bool,
}

type Read = Result<Releases, ReadError>;

#[derive(Debug, Clone)]
pub enum Message {
    /// Both pages (SideStore's, LiveContainer's) and what's on the device, for the device with this ID.
    Read([Read; 2], Found, String),
    Pick(Store),
    Install,
    SendPairing,
    Done(u64),
    Downloaded(Result<PathBuf, String>),
    Opened(Result<Package, String>),
    Sent(Result<(), String>),
    /// What a box's own work answered, by the box's ID: it may have closed since, and another opened.
    Answer(uuid::Uuid, Box<Message>),
    Cancel,
}

/// The box `message` is for, if it's still open: what's clicked, the one open; an answer, the one that asked for it.
/// Everything goes to the device the box was opened for, so another `chosen` since closes it. A download that finished
/// as its box closed is let go.
pub fn taken<'a>(
    open: &'a mut Option<SideStoreBox>,
    message: Message,
    chosen: Option<&str>,
) -> Option<(&'a mut SideStoreBox, Message)> {
    let (asked, message) = match message {
        Message::Answer(id, message) => (Some(id), *message),
        clicked => (None, clicked),
    };
    let open = open.as_mut();
    let open = open.filter(|open| asked.is_none_or(|id| id == open.id));
    let stays = open.as_ref().is_some_and(|open| chosen == Some(&open.udid));
    if let (false, Message::Downloaded(Ok(file))) = (stays, &message) {
        crate::app_updates::let_go(file);
    }
    open.map(|open| (open, if stays { message } else { Message::Cancel }))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Reading,
    Ready,
    Downloading { done: u64, total: u64 },
    Sending,
    Sent,
}

#[derive(Debug)]
pub enum Action {
    Nothing,
    Download {
        file: Download,
        going: Arc<AtomicBool>,
    },
    OpenFile(PathBuf),
    /// Install it now, following its page; the phone steps follow a first install.
    Install(Package, FollowSetup, Option<PhoneSteps>),
    /// Send a new pairing file to the copy with this bundle ID.
    SendPairing(String, SignerApp),
    Close,
}

/// How the installed copy stands against the release offered.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Against {
    Missing,
    Older,
    Same,
    Newer,
    /// A nightly has no version in its name to compare.
    Unknown,
}

/// What one of the two pages offers, or why it offers nothing.
#[derive(Debug, Clone)]
struct Offered {
    page: Page,
    release: Option<GhRelease>,
    refusal: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SideStoreBox {
    pub id: uuid::Uuid,
    pub stage: Stage,
    /// The device as the device menu names it, whether it's an iPad, and its ID: everything goes to that device.
    device: String,
    tablet: bool,
    pub udid: String,
    picked: Store,
    /// SideStore's, then LiveContainer's.
    offered: [Offered; 2],
    found: Found,
    refusal: Option<String>,
    going: Arc<AtomicBool>,
}

/// A version's first three numbers ("v0.7.0-20260911.328+6032424a" is 0.7.0); SideStore's tags and its own version
/// differ after them.
fn short(version: &str) -> Vec<u64> {
    let from = version
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(version.len());
    let mut numbers: Vec<u64> = version[from..]
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|run| !run.is_empty())
        .filter_map(|run| run.parse().ok())
        .take(3)
        .collect();
    numbers.resize(3, 0);
    numbers
}

fn shown(version: &str) -> String {
    short(version)
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// The release a page offers with its file, or why there's none: SideStore's newest Stable (one whose tag has no version
/// number isn't taken), LiveContainer's newest of either kind.
fn newest(store: Store, read: &Releases) -> (Option<GhRelease>, Option<String>) {
    let offered = offer(&read.list, store.use_tests()).filter(|o| !o.tests_only);
    let Some(offered) = offered else {
        return (None, Some(t!("github_refused_no_app").into()));
    };
    let mut release = offered.release.clone();
    let ours = |name: &str| shape(name) == shape(store.file_name());
    let file = match release.apps.as_slice() {
        // LiveContainer's only file could be the one without SideStore.
        [one] if store == Store::SideStore => Some(one.clone()),
        apps => apps.iter().find(|a| ours(&a.name)).cloned(),
    };
    let numbered = release.tag.contains(|c: char| c.is_ascii_digit());
    match file {
        Some(file) if numbered || release.test => {
            release.apps = vec![file];
            (Some(release), None)
        }
        None if release.unchecked.iter().any(|name| ours(name)) => {
            (None, Some(t!("github_refused_no_checksum").into()))
        }
        _ => (None, Some(t!("github_refused_no_app").into())),
    }
}

impl SideStoreBox {
    /// The box, reading both apps' releases and the device: `pages()` is what to read.
    pub fn new(device: String, tablet: bool, udid: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            stage: Stage::Reading,
            device,
            tablet,
            udid,
            picked: Store::SideStore,
            offered: Store::BOTH.map(|store| Offered {
                page: store.page(),
                release: None,
                refusal: None,
            }),
            found: Found::default(),
            refusal: None,
            going: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn pages(&self) -> [Page; 2] {
        self.offered.each_ref().map(|o| o.page.clone())
    }

    fn offered(&self, store: Store) -> &Offered {
        &self.offered[store as usize]
    }

    /// The picked one's release.
    fn release(&self) -> Option<&GhRelease> {
        self.offered(self.picked).release.as_ref()
    }

    /// Its copy on the device: bundle ID and version.
    fn installed(&self, store: Store) -> Option<&(String, String)> {
        match store {
            Store::SideStore => self.found.apps.sidestore.as_ref(),
            Store::LiveContainer => self.found.apps.livecontainer.as_ref(),
        }
    }

    fn against(&self, store: Store) -> Against {
        let Some((_, on)) = self.installed(store) else {
            return Against::Missing;
        };
        // LiveContainer without SideStore gets it with this install.
        let whole = store == Store::SideStore || self.found.apps.sidestore_inside;
        match &self.offered(store).release {
            Some(release) if whole && !release.test => match short(on).cmp(&short(&release.tag)) {
                std::cmp::Ordering::Less => Against::Older,
                std::cmp::Ordering::Equal => Against::Same,
                std::cmp::Ordering::Greater => Against::Newer,
            },
            _ => Against::Unknown,
        }
    }

    /// SideStore, on its own or in LiveContainer, is new to the device: its steps are still to do there.
    fn first_install(&self) -> bool {
        match self.picked {
            Store::SideStore => self.found.apps.sidestore.is_none(),
            Store::LiveContainer => !self.found.apps.sidestore_inside,
        }
    }

    fn setup(&self) -> Option<FollowSetup> {
        let release = self.release()?;
        let file = release.apps.first()?;
        Some(FollowSetup {
            from: Origin::Page(self.offered(self.picked).page.clone()),
            tag: release.tag.clone(),
            date: release.published.clone(),
            file_name: file.name.clone(),
            sha256: file.file.key(),
            checksummed: true,
            use_tests: self.picked.use_tests(),
            os_version: String::new(),
        })
    }

    pub fn update(&mut self, message: Message, needs: impl Fn(u64) -> Option<u64>) -> Action {
        match message {
            Message::Read(read, found, udid)
                if self.stage == Stage::Reading && udid == self.udid =>
            {
                self.found = found;
                self.stage = Stage::Ready;
                for ((store, offered), read) in
                    Store::BOTH.into_iter().zip(&mut self.offered).zip(read)
                {
                    match read {
                        Ok(read) => {
                            (offered.release, offered.refusal) = newest(store, &read);
                            offered.page = read.moved_to.unwrap_or(offered.page.clone());
                        }
                        Err(why) => offered.refusal = Some(super::github_link::refusal(&why)),
                    }
                }
                if self.installed(Store::SideStore).is_none()
                    && self.installed(Store::LiveContainer).is_some()
                {
                    self.picked = Store::LiveContainer;
                }
            }
            Message::Read(..) => {}
            Message::Pick(store) if self.stage == Stage::Ready => {
                self.picked = store;
                self.refusal = None;
            }
            Message::Pick(_) => {}
            Message::Install if self.stage == Stage::Ready => {
                let Some(file) = self.release().and_then(|r| r.apps.first()).cloned() else {
                    return Action::Nothing;
                };
                self.refusal = needs(file.file.size).map(super::github_link::no_room);
                if self.refusal.is_some() {
                    return Action::Nothing;
                }
                self.stage = Stage::Downloading {
                    done: 0,
                    total: file.file.size,
                };
                self.going = Arc::new(AtomicBool::new(true));
                return Action::Download {
                    file: file.file.clone(),
                    going: self.going.clone(),
                };
            }
            Message::SendPairing if self.stage == Stage::Ready => {
                let copy = self.installed(self.picked).cloned();
                // A LiveContainer without SideStore has nothing in it to read one.
                if let Some((bundle_id, _)) = copy.filter(|_| !self.first_install()) {
                    self.refusal = None;
                    self.stage = Stage::Sending;
                    return Action::SendPairing(bundle_id, self.picked.app());
                }
            }
            Message::Install | Message::SendPairing => {}
            Message::Answer(..) => {} // unwrapped by `taken`
            Message::Done(now) => {
                if let Stage::Downloading { done, .. } = &mut self.stage {
                    *done = now;
                }
            }
            Message::Downloaded(got) => match got {
                Ok(file) => return Action::OpenFile(file),
                Err(why) => (self.stage, self.refusal) = (Stage::Ready, Some(why)),
            },
            Message::Opened(_) if !matches!(self.stage, Stage::Downloading { .. }) => {}
            Message::Sent(_) if self.stage != Stage::Sending => {}
            Message::Opened(Ok(app)) => {
                if app.kind() != self.picked.app() {
                    self.stage = Stage::Ready;
                    self.refusal = Some(t!("github_refused_not_an_app").into());
                    return Action::Nothing;
                }
                let steps = self.first_install().then(|| PhoneSteps {
                    store: self.picked,
                    tablet: self.tablet,
                    developer_mode: self.found.developer_mode,
                    asks_trust: self.found.asks_trust,
                    tunnel: app.sidestore_tunnel(),
                    udid: self.udid.clone(),
                });
                return match self.setup() {
                    Some(setup) => Action::Install(app, setup, steps),
                    None => Action::Close,
                };
            }
            Message::Opened(Err(why)) => {
                self.stage = Stage::Ready;
                self.refusal = Some(why);
            }
            Message::Sent(Ok(())) => self.stage = Stage::Sent,
            Message::Sent(Err(why)) => {
                log::warn!("{:?}'s pairing file wasn't sent: {why}", self.picked);
                self.stage = Stage::Ready;
                self.refusal = Some(t!("sidestore_pairing_failed").into());
            }
            Message::Cancel => {
                self.going.store(false, Ordering::Relaxed);
                return Action::Close;
            }
        }
        Action::Nothing
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let dialog = responsive(move |room| {
            container(self.dialog(look, room.height))
                .center(Fill)
                .into()
        });
        iced::widget::opaque(container(dialog).style(move |_| appearance::style::scrim(look)))
    }

    /// The box itself; in a window too short for it, all but its two buttons scrolls.
    fn dialog(&self, look: Look, room: f32) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Grid, look.accent, t!("sidestore_install").into());
        let said = |words: String| {
            container(parts::box_words(look, words)).padding(parts::indent(8.0, 0.0))
        };
        let top = column![title].push(said(
            t!("sidestore_box_text", device = self.device.as_str()).into(),
        ));
        let picked = self.offered(self.picked);
        let refused = self
            .refusal
            .clone()
            .or_else(|| picked.refusal.clone())
            .map(|r| lined(parts::help(r, look.red)));
        let mut body = Column::new().spacing(10);
        let next = match &self.stage {
            Stage::Reading => (t!("github_box_reading").to_string(), None),
            Stage::Ready => {
                body = body.push(self.rows(look));
                if !self.first_install() {
                    body = body.push(
                        column![
                            parts::small(
                                look,
                                t!("sidestore_send_pairing").into(),
                                None,
                                Some(Message::SendPairing)
                            ),
                            lined(words(
                                t!("sidestore_send_pairing_help"),
                                appearance::TEXT_HELP,
                                look.dim
                            )),
                        ]
                        .spacing(6),
                    );
                }
                let label = match self.against(self.picked) {
                    Against::Missing | Against::Unknown => t!("install"),
                    Against::Older => t!("update_now"),
                    Against::Same => t!("sidestore_again"),
                    Against::Newer => t!(
                        "sidestore_install_version",
                        app = self.picked.app(),
                        version = picked
                            .release
                            .as_ref()
                            .map(|r| shown(&r.tag))
                            .unwrap_or_default()
                    ),
                };
                (
                    label.to_string(),
                    picked.release.is_some().then_some(Message::Install),
                )
            }
            Stage::Downloading { done, total } => {
                body = body.push(download_row(
                    look,
                    self.picked.file_name().into(),
                    *done,
                    *total,
                ));
                (t!("github_box_downloading").to_string(), None)
            }
            Stage::Sending => {
                body = body.push(self.rows(look));
                if self.found.asks_trust {
                    let device = kind(self.tablet);
                    let unlock = t!("sidestore_step_pair", device = device);
                    body = body.push(lined(words(unlock, appearance::TEXT_HELP, look.text)));
                }
                (t!("sidestore_sending").to_string(), None)
            }
            Stage::Sent => {
                let sent = row![
                    appearance::symbol(Symbol::Check, 14.0, look.green),
                    lined(words(
                        t!("sidestore_sent", device = self.device.as_str()),
                        appearance::TEXT,
                        look.text
                    )),
                ]
                .spacing(8)
                .align_y(Center);
                body = body.push(sent);
                (t!("phone_page_done").to_string(), Some(Message::Cancel))
            }
        };
        body = body.push(refused);
        let buttons: Element<'_, Message> = match self.stage {
            Stage::Sent => parts::main_button(look, Symbol::Check, next.0, true, next.1)
                .width(Fill)
                .into(),
            _ => choices(
                look,
                (t!("cancel").to_string(), Some(Message::Cancel)),
                next,
            ),
        };
        // The scroll bar runs in the box's own right margin.
        let side = padding::right(MARGIN);
        let told = column![top, container(body).padding(padding::top(14))].width(Fill);
        let told = scrollable(container(told).padding(side))
            .direction(scrollable::Direction::Vertical(style::scrollbar()))
            .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
        let under = MARGIN + GAP + appearance::MAIN_H + BOTTOM;
        container(column![
            container(told).max_height(room - under - 2.0 * EDGE),
            Space::new().height(GAP),
            container(buttons).padding(side),
        ])
        .width(WIDTH)
        .padding(Padding::new(MARGIN).right(0.0).bottom(BOTTOM))
        .style(move |_| appearance::style::menu_box(look, 14.0))
        .into()
    }

    /// The two to pick from, the picked one outlined.
    fn rows(&self, look: Look) -> Element<'_, Message> {
        let row = |store: Store| {
            let on = store == self.picked;
            let entry = row![
                container(radio(look, on)).padding(padding::top(1)),
                self.about(look, store)
            ]
            .spacing(10)
            .align_y(Top);
            let entry = container(entry)
                .width(Fill)
                .padding([11, 13])
                .style(move |_| style::choice(look, on));
            button(entry)
                .padding(0)
                .width(Fill)
                .style(move |_, status| style::bare(look, status))
                .on_press_maybe((self.stage == Stage::Ready).then_some(Message::Pick(store)))
                .into()
        };
        Column::from_iter(Store::BOTH.map(row)).spacing(8).into()
    }

    /// One of the two: its name, what it's for, the version offered and what's on the device now.
    fn about(&self, look: Look, store: Store) -> Column<'_, Message> {
        let (name, what) = store.said();
        let what = appearance::balance(&what, ABOUT_W, appearance::TEXT_HELP, INTER);
        let dim = |said: String| lined(words(said, appearance::TEXT_HELP, look.dim));
        let version = self.offered(store).release.as_ref().map(|release| {
            let version = match release.test {
                true => t!("livecontainer_newest"),
                false => t!("phone_page_version", version = shown(&release.tag)),
            };
            let date = super::github_link::day(&release.published);
            let size = mb(release.apps.first().map_or(0, |a| a.file.size));
            format!("{version} · {date} · {size}")
        });
        let now = self.installed(store).map(|(_, on)| {
            let key = match self.against(store) {
                Against::Same => "sidestore_on_device_newest",
                _ => "sidestore_on_device",
            };
            let line = t!(key, device = self.device.as_str(), version = shown(on));
            lined(words(line, appearance::TEXT_HELP, look.text))
        });
        column![
            lined(words(name, appearance::TEXT, look.text).font(INTER_MEDIUM)),
            dim(what)
        ]
        .push(version.map(dim))
        .push(now)
        .spacing(3)
        .width(Fill)
    }

    /// The box in one of its states, made up, for test builds' pictures: `reading`, `ready`, `update`, `same`,
    /// `downloading`, `sending`, `sent`, `failed`, each with LiveContainer picked when `-live` follows.
    pub fn preview(device: String, tablet: bool) -> Option<Self> {
        option_env!("SIDELIGHT_TEST_SWITCHES")?;
        let state = std::env::var("SIDELIGHT_PREVIEW_SIDESTORE").ok()?;
        let (state, live) = match state.strip_suffix("-live") {
            Some(state) => (state, true),
            None => (state.as_str(), false),
        };
        let mut b = Self::new(device, tablet, String::new());
        let made_up = [
            ("0.7.0-alpha", "2026-09-15", 27_770_821),
            ("nightly", "2026-12-18", 22_029_601),
        ];
        for ((store, offered), (tag, day, size)) in
            Store::BOTH.into_iter().zip(&mut b.offered).zip(made_up)
        {
            let name = store.file_name();
            offered.release = Some(GhRelease {
                tag: tag.into(),
                published: day.into(),
                test: tag == "nightly",
                apps: vec![sidelight_utils::github_releases::Asset {
                    name: name.into(),
                    file: Download {
                        url: format!("{}{tag}/{name}", offered.page.downloads()),
                        size,
                        sha256: Some([0; 32]),
                        version: String::new(),
                    },
                }],
                unchecked: Vec::new(),
            });
        }
        if live {
            b.picked = Store::LiveContainer;
        }
        let mut on = |version: &str| match live {
            true => {
                b.found.apps.livecontainer = Some(("com.kdt.livecontainer".into(), "3.8.0".into()));
                b.found.apps.sidestore_inside = true;
            }
            false => {
                let id = "com.SideStore.SideStore".to_string();
                b.found.apps.sidestore = Some((id, version.into()));
            }
        };
        b.stage = Stage::Ready;
        match state {
            "reading" => b.stage = Stage::Reading,
            "ready" => {}
            "update" => on("0.6.3"),
            "same" => on("0.7.0-20260911.328+6032424a"),
            "downloading" => {
                b.stage = Stage::Downloading {
                    done: 11_400_000,
                    total: b.release()?.apps[0].file.size,
                }
            }
            "sending" => {
                on("0.7.0");
                b.found.asks_trust = true;
                b.stage = Stage::Sending;
            }
            "sent" => {
                on("0.7.0");
                b.stage = Stage::Sent;
            }
            "failed" => {
                on("0.7.0");
                b.refusal = Some(t!("sidestore_pairing_failed").into());
            }
            _ => return None,
        }
        Some(b)
    }
}

fn kind(tablet: bool) -> &'static str {
    if tablet { "iPad" } else { "iPhone" }
}

/// What's left on the phone after the first install, shown on the finished page.
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneSteps {
    pub store: Store,
    pub tablet: bool,
    /// None: the system has no Developer Mode, or didn't say; the step shows unless it's known to be on.
    pub developer_mode: Option<bool>,
    /// No newer pairing with the device is kept yet: it asks to trust this computer.
    pub asks_trust: bool,
    /// SideStore's WireGuard file, for its QR code; without it, the steps say how to get it out of SideStore.
    pub tunnel: Option<String>,
    /// The device they're for: an install that goes to another device doesn't show them.
    pub udid: String,
}

impl PhoneSteps {
    /// The steps' words in order, each with what its QR code says, if it has one.
    pub fn steps(&self) -> Vec<(String, Option<&str>)> {
        let device = kind(self.tablet);
        let live = self.store == Store::LiveContainer;
        let scan = self.tunnel.as_deref();
        let steps = [
            (self.asks_trust, "sidestore_step_pair", None),
            (true, "sidestore_step_trust", None),
            (
                self.developer_mode != Some(true),
                "sidestore_step_developer",
                None,
            ),
            (true, "sidestore_step_wireguard", Some(WIREGUARD)),
            (scan.is_some(), "sidestore_step_tunnel", scan),
            (live, "livecontainer_step_open", None),
            (scan.is_none(), "sidestore_step_vpn", None),
            (!live, "sidestore_step_sign_in", None),
            (live, "livecontainer_step_sign_in", None),
            (live, "livecontainer_step_certificate", None),
        ];
        let shown = steps.into_iter().filter(|(shown, ..)| *shown);
        shown
            .map(|(_, key, code)| (t!(key, device = device).to_string(), code))
            .collect()
    }

    pub fn title(&self) -> String {
        t!("sidestore_finish", device = kind(self.tablet)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidelight_utils::github_releases::Asset;

    fn release(tag: &str, test: bool) -> GhRelease {
        GhRelease {
            tag: tag.into(),
            published: "2026-09-15".into(),
            test,
            apps: vec![Asset {
                name: "SideStore.ipa".into(),
                file: Download {
                    url: format!(
                        "https://github.com/SideStore/SideStore/releases/download/{tag}/SideStore.ipa"
                    ),
                    size: 27_000_000,
                    sha256: Some([1; 32]),
                    version: String::new(),
                },
            }],
            unchecked: Vec::new(),
        }
    }

    fn releases(list: Vec<GhRelease>) -> Read {
        Ok(Releases {
            list,
            moved_to: None,
        })
    }

    /// SideStore's page read as `list`, LiveContainer's as having nothing.
    fn read(b: &mut SideStoreBox, list: Vec<GhRelease>, installed: Option<&str>) {
        let sidestore = installed.map(|v| ("com.SideStore.SideStore.ABCDE12345".into(), v.into()));
        let found = Found {
            apps: StoreApps {
                sidestore,
                ..Default::default()
            },
            developer_mode: Some(false),
            asks_trust: false,
        };
        let pages = [releases(list), releases(Vec::new())];
        b.update(Message::Read(pages, found, "UDID".into()), |_| None);
    }

    /// A LiveContainer release with both its files, as its page has them.
    fn live(tag: &str, test: bool) -> GhRelease {
        let mut both = release(tag, test);
        let mut plain = both.apps[0].clone();
        both.apps[0].name = "LiveContainer+SideStore.ipa".into();
        plain.name = "LiveContainer.ipa".into();
        both.apps.insert(0, plain);
        both
    }

    /// The box with LiveContainer's page read as `list`, and LiveContainer on the device at a version, with SideStore
    /// inside or not.
    fn live_box(list: Vec<GhRelease>, installed: Option<(&str, bool)>) -> SideStoreBox {
        let mut b = SideStoreBox::new("iPad".into(), true, "UDID".into());
        let found = Found {
            apps: StoreApps {
                livecontainer: installed
                    .map(|(v, _)| ("com.kdt.livecontainer.ABCDE12345".into(), v.into())),
                sidestore_inside: installed.is_some_and(|(_, inside)| inside),
                ..Default::default()
            },
            developer_mode: None,
            asks_trust: true,
        };
        let pages = [
            releases(vec![release("0.7.0-alpha", false)]),
            releases(list),
        ];
        b.update(Message::Read(pages, found, "UDID".into()), |_| None);
        b
    }

    #[test]
    fn livecontainer_comes_with_sidestore_from_the_newest_build() {
        for (list, tag) in [
            (vec![live("nightly", true), live("3.8.0", false)], "nightly"),
            (vec![live("3.9.0", false), live("nightly", true)], "3.9.0"),
        ] {
            let mut b = live_box(list, None);
            assert_eq!(b.picked, Store::SideStore);
            b.update(Message::Pick(Store::LiveContainer), |_| None);
            let setup = b.setup().unwrap();
            assert_eq!(setup.tag, tag);
            assert_eq!(setup.file_name, "LiveContainer+SideStore.ipa");
            assert!(
                setup.use_tests,
                "App Updates takes the newest of either kind"
            );
        }
        // Only the file without SideStore: refused, SideStore still on offer.
        let mut plain = live("nightly", true);
        plain.apps.pop();
        let mut b = live_box(vec![plain], None);
        assert!(b.release().is_some());
        b.update(Message::Pick(Store::LiveContainer), |_| None);
        assert!(b.release().is_none() && b.offered(b.picked).refusal.is_some());
    }

    #[test]
    fn livecontainer_on_the_device_is_picked_and_judged() {
        let nightly = || vec![live("nightly", true)];
        let stable = || vec![live("3.9.0", false)];
        for (list, on, against, first) in [
            (nightly(), ("3.8.16", true), Against::Unknown, false),
            (stable(), ("3.8.16", true), Against::Older, false),
            (stable(), ("3.9.0", true), Against::Same, false),
            // Without SideStore inside, the newest version still has it to add, and its steps to follow.
            (stable(), ("3.9.0", false), Against::Unknown, true),
        ] {
            let mut b = live_box(list, Some(on));
            assert_eq!(b.picked, Store::LiveContainer);
            assert_eq!(b.against(b.picked), against, "{on:?}");
            assert_eq!(b.first_install(), first, "{on:?}");
            match b.update(Message::SendPairing, |_| None) {
                Action::SendPairing(id, app) if on.1 => {
                    assert_eq!(id, "com.kdt.livecontainer.ABCDE12345");
                    assert_eq!(app, SignerApp::LiveContainerAndSideStore);
                }
                Action::Nothing if !on.1 => {} // no SideStore in it to read one
                other => panic!("{on:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn one_page_failing_leaves_the_other() {
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        let pages = [
            Err(ReadError::Unreachable("offline".into())),
            releases(vec![live("nightly", true)]),
        ];
        b.update(
            Message::Read(pages, Found::default(), "UDID".into()),
            |_| None,
        );
        assert!(b.release().is_none());
        b.update(Message::Pick(Store::LiveContainer), |_| None);
        assert!(b.release().is_some());
        assert!(matches!(
            b.update(Message::Install, |_| None),
            Action::Download { .. }
        ));
        // Not changed under a download.
        b.update(Message::Pick(Store::SideStore), |_| None);
        assert_eq!(b.picked, Store::LiveContainer);
    }

    #[test]
    fn stable_is_offered_never_nightly() {
        let mut b = SideStoreBox::new("iPad".into(), true, "UDID".into());
        read(
            &mut b,
            vec![release("nightly", true), release("0.7.0-alpha", false)],
            None,
        );
        assert_eq!(b.release().map(|r| r.tag.as_str()), Some("0.7.0-alpha"));
        assert_eq!(b.setup().map(|s| s.use_tests), Some(false));
    }

    #[test]
    fn a_page_with_only_test_versions_offers_nothing() {
        let mut b = SideStoreBox::new("iPad".into(), true, "UDID".into());
        read(&mut b, vec![release("nightly", true)], None);
        assert!(b.release().is_none());
        assert!(b.offered(b.picked).refusal.is_some());
        assert!(matches!(
            b.update(Message::Install, |_| None),
            Action::Nothing
        ));
    }

    #[test]
    fn the_installed_copy_is_judged_by_its_first_three_numbers() {
        assert_eq!(shown("0.7.0-20260911.328+6032424a"), "0.7.0");
        assert_eq!(shown("0.7.0-alpha"), "0.7.0");
        assert_eq!(shown("0.6"), "0.6.0");
        assert_eq!(shown("v0.7.1"), "0.7.1");
        for (on, against) in [
            (None, Against::Missing),
            (Some("0.6.3"), Against::Older),
            (Some("0.7.0-20260911.328+6032424a"), Against::Same),
            (Some("0.7.1"), Against::Newer),
        ] {
            let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
            read(&mut b, vec![release("0.7.0-alpha", false)], on);
            assert_eq!(b.against(b.picked), against, "{on:?}");
        }
    }

    #[test]
    fn the_pairing_file_goes_only_to_a_copy_on_the_device() {
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        assert!(matches!(
            b.update(Message::SendPairing, |_| None),
            Action::Nothing
        ));
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![release("0.7.0-alpha", false)], Some("0.6.3"));
        match b.update(Message::SendPairing, |_| None) {
            Action::SendPairing(id, SignerApp::SideStore) => {
                assert_eq!(id, "com.SideStore.SideStore.ABCDE12345")
            }
            other => panic!("{other:?}"),
        }
        b.update(Message::Sent(Ok(())), |_| None);
        assert_eq!(b.stage, Stage::Sent);
    }

    #[test]
    fn install_needs_room() {
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        assert!(matches!(
            b.update(Message::Install, |size| Some(2 * size)),
            Action::Nothing
        ));
        assert!(b.refusal.is_some());
        assert!(matches!(
            b.update(Message::Install, |_| None),
            Action::Download { .. }
        ));
    }

    #[test]
    fn the_steps_leave_out_what_is_done_already() {
        let steps = |store, developer_mode, asks_trust, tunnel: Option<&str>| {
            let steps = PhoneSteps {
                store,
                tablet: true,
                developer_mode,
                asks_trust,
                tunnel: tunnel.map(Into::into),
                udid: String::new(),
            };
            let said = steps.steps();
            let unsaid = said.iter().find(|(said, _)| said.contains("_step_"));
            assert!(unsaid.is_none(), "{unsaid:?}");
            let codes = said.iter().enumerate();
            let codes: Vec<_> = codes
                .filter_map(|(n, (_, code))| Some((n, (*code)?.to_owned())))
                .collect();
            (said.len(), codes)
        };
        let (shop, tunnel) = (WIREGUARD.to_owned(), "[Interface]".to_owned());
        for (store, after) in [(Store::SideStore, 1), (Store::LiveContainer, 3)] {
            let short = steps(store, Some(true), false, Some("[Interface]"));
            assert_eq!(
                short,
                (3 + after, vec![(1, shop.clone()), (2, tunnel.clone())])
            );
            assert_eq!(steps(store, Some(false), false, None).0, 4 + after);
            assert_eq!(steps(store, None, true, None).0, 5 + after);
            // Without its WireGuard file: said in words, one code only.
            assert_eq!(steps(store, Some(true), false, None).1.len(), 1);
        }
    }

    #[test]
    fn a_new_pairing_file_can_go_even_when_github_cant_be_read() {
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        let found = Found {
            apps: StoreApps {
                sidestore: Some(("com.SideStore.SideStore".into(), "0.6.3".into())),
                ..Default::default()
            },
            developer_mode: None,
            asks_trust: true,
        };
        let offline = || Err(ReadError::Unreachable("offline".into()));
        let pages = [offline(), offline()];
        b.update(Message::Read(pages, found, "UDID".into()), |_| None);
        assert!(b.release().is_none());
        assert!(matches!(
            b.update(Message::SendPairing, |_| None),
            Action::SendPairing(..)
        ));
    }

    /// A stalled download, cancelled, can fail long after: not in the next box's download.
    #[test]
    fn an_answer_for_a_closed_box_is_let_go() {
        let new = || SideStoreBox::new("iPhone".into(), false, "UDID".into());
        let first = new().id;
        let mut open = Some(new());
        let second = open.as_ref().unwrap().id;
        let failed = |by| Message::Answer(by, Message::Downloaded(Err("stalled".into())).into());
        let here = Some("UDID");
        assert!(taken(&mut open, failed(first), here).is_none());
        let (b, answer) = taken(&mut open, failed(second), here).unwrap();
        assert!(b.id == second && matches!(answer, Message::Downloaded(Err(_))));
        let (_, clicked) = taken(&mut open, Message::Install, here).unwrap();
        assert!(matches!(clicked, Message::Install));
        assert!(taken(&mut None, failed(second), here).is_none());
        // Another device chosen since, or none: whatever comes closes the box.
        for chosen in [Some("OTHER"), None] {
            for message in [Message::Install, failed(second)] {
                let (_, message) = taken(&mut open, message, chosen).unwrap();
                assert!(matches!(message, Message::Cancel), "{chosen:?}");
            }
        }
    }

    #[test]
    fn late_answers_change_nothing() {
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        // Another device's reading, from a box closed before this one opened.
        let other = [releases(vec![release("0.6.0", false)]), releases(vec![])];
        b.update(
            Message::Read(other, Found::default(), "OTHER".into()),
            |_| None,
        );
        assert_eq!(b.stage, Stage::Reading);
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        b.update(Message::Install, |_| None);
        // A second reading while it downloads doesn't put the box back to the start.
        read(&mut b, vec![release("0.7.0-alpha", false)], None);
        assert!(matches!(b.stage, Stage::Downloading { .. }));
        assert!(matches!(
            b.update(Message::Sent(Ok(())), |_| None),
            Action::Nothing
        ));
        assert!(matches!(b.stage, Stage::Downloading { .. }));
    }

    #[test]
    fn the_sidestore_file_is_picked_and_a_tag_without_a_version_refused() {
        let mut two = release("0.7.0-alpha", false);
        let mut extra = two.apps[0].clone();
        extra.name = "SideStore-LiveContainer.ipa".into();
        two.apps.insert(0, extra);
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![two], None);
        let picked = b
            .release()
            .map(|r| r.apps.iter().map(|a| a.name.clone()).collect());
        assert_eq!(picked, Some(vec!["SideStore.ipa".to_string()]));

        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![release("latest", false)], None);
        assert!(b.release().is_none());

        let mut unchecked = release("0.7.0-alpha", false);
        unchecked.apps.clear();
        unchecked.unchecked.push("SideStore.ipa".into());
        let mut b = SideStoreBox::new("iPhone".into(), false, "UDID".into());
        read(&mut b, vec![unchecked], None);
        assert_eq!(
            b.offered(b.picked).refusal.as_deref(),
            Some(t!("github_refused_no_checksum").as_ref())
        );
    }
}
