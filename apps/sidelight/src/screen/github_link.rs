//! Install from a link: the box a GitHub page or a source is pasted into, the file (or the source's app) picked, and
//! the download, before the install page takes over. A test build shows its states made up with
//! SIDELIGHT_PREVIEW_GITHUB.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use iced::widget::{Column, Space, button, column, container, row};
use iced::{Center, Element, Fill, Padding, padding};
use rust_i18n::t;
use sidelight_utils::app_sources::{
    BadLink, Choice, Link, ReadError as SourceError, Source, SourceApp, Unfit, link_kind,
};
use sidelight_utils::github_releases::{
    Asset, GhRelease, Offer, Page, ReadError, Releases, first_choice, offer, page_from_link,
    release_title,
};
use sidelight_utils::self_update::Download;
use sidelight_utils::{Package, PlistInfoTrait};

use super::link_source::{Listed, SourceList};
use super::parts::{self, at_start, choices, help, labelled, lined, text_field, words};
use crate::appearance::{self, INTER_MEDIUM, Look, Symbol, radio, style, tick};

#[derive(Debug, Clone)]
pub enum Message {
    Typed(String),
    Next,
    Read(Result<Releases, ReadError>),
    /// A source read, with the device's system version if known.
    /// A source's answer, by its address (one the box no longer waits for is let go), and the device's iOS.
    SourceRead(String, Result<Source, SourceError>, Option<String>),
    /// An app's icon fetched: the source's address, the app's place in it.
    Icon(String, usize, iced::widget::image::Handle),
    Chosen(usize),
    /// Typed in a source's search.
    Search(String),
    UseTests(bool),
    /// Bytes downloaded so far.
    Done(u64),
    Downloaded(Result<PathBuf, String>),
    /// The download opened as an app, or why it couldn't be.
    Opened(Result<Package, String>),
    /// What a box's own work answered, by the box's ID: it may have closed since, and another opened.
    Answer(uuid::Uuid, Box<Message>),
    Cancel,
}

/// The box `message` is for, if it's still open: what's clicked, the one open; an answer, the one that asked for it.
/// A download that finished as its box closed is let go.
pub fn taken(open: &mut Option<LinkBox>, message: Message) -> Option<(&mut LinkBox, Message)> {
    let (asked, message) = match message {
        Message::Answer(id, message) => (Some(id), *message),
        clicked => (None, clicked),
    };
    match open {
        Some(open) if asked.is_none_or(|id| id == open.id) => Some((open, message)),
        _ => {
            if let Message::Downloaded(Ok(file)) = message {
                crate::app_updates::let_go(&file);
            }
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Enter,
    Reading,
    Pick,
    Downloading { done: u64, total: u64 },
}

/// What the window does for the box next.
#[derive(Debug)]
pub enum Action {
    Nothing,
    /// Ask GitHub for the page's releases: `Message::Read`.
    Read(Page),
    /// Read the source at this address, and ask the device its system version: `Message::SourceRead`.
    ReadSource(String),
    /// Fetch these icons (each app's place, its icon's address) while `going` holds: `Message::Icon` for each.
    Icons {
        source: String,
        icons: Vec<(usize, String)>,
        going: Arc<AtomicBool>,
    },
    /// Download the file into the downloads folder: `Message::Done` as it goes, then `Message::Downloaded`.
    Download {
        file: Download,
        ending: String,
        going: Arc<AtomicBool>,
    },
    /// Open the download as an app: `Message::Opened`.
    OpenFile(PathBuf),
    /// Close the box; the install page opens with the app, following its page.
    Open(Package, FollowSetup),
    Close,
}

/// Where an app's updates come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    Page(Page),
    Source {
        url: String,
        name: String,
        website: String,
    },
}

/// What an app installed from a link follows, handed to the install page with the app.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowSetup {
    pub from: Origin,
    pub tag: String,
    /// The release's day, year first.
    pub date: String,
    pub file_name: String,
    pub sha256: [u8; 32],
    /// The file came with a checksum.
    pub checksummed: bool,
    pub use_tests: bool,
    pub os_version: String,
}

#[derive(Debug, Clone)]
pub struct LinkBox {
    pub id: uuid::Uuid,
    pub typed: String,
    pub stage: Stage,
    pub refusal: Option<String>,
    page: Option<Page>,
    releases: Vec<GhRelease>,
    /// A source pasted in place of a GitHub page: its address, then what it lists, as read and as shown.
    source_url: Option<String>,
    read_source: Option<Source>,
    source: Option<SourceList>,
    /// The chosen device's system version, if it gave it.
    os_version: Option<String>,
    icons_going: Arc<AtomicBool>,
    pub chosen: usize,
    pub use_tests: bool,
    /// The chosen device is an Apple TV: its file is chosen first.
    apple_tv: bool,
    going: Arc<AtomicBool>,
}

const WIDTH: f32 = 400.0;
/// The width of a downloading or opening file's row, and the part its size takes: the name is cut to the rest.
pub(super) const ROW_W: f32 = WIDTH - 36.0;
const SIZE_W: f32 = 140.0;
/// The row's bar, and the space over it.
const BAR_H: f32 = 6.0;
const BAR_GAP: f32 = 8.0;
pub(super) const ROW_H: f32 = appearance::TEXT * appearance::LINE + BAR_GAP + BAR_H;

pub(super) use sidelight_utils::size_text as mb;

/// A time today as the computer's clock shows it.
pub(crate) fn clock(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M")
        .to_string()
}

/// A release's day (year first, as GitHub gives it) in the app's language.
pub(super) fn day(published: &str) -> String {
    match chrono::NaiveDate::parse_from_str(published, "%Y-%m-%d") {
        Ok(date) => crate::screen::remote::date_with_year(
            date.and_time(chrono::NaiveTime::MIN).and_utc(),
            &rust_i18n::locale(),
        ),
        Err(_) => published.into(),
    }
}

/// A file downloading: its name, how much of it is here, and a bar. A size the source didn't give leaves the bar
/// empty while the megabytes count up.
pub(super) fn download_row<'a, M: 'a>(
    look: Look,
    name: String,
    done: u64,
    total: u64,
) -> Column<'a, M> {
    let part = match total {
        0 => 0.0,
        total => done as f32 / total as f32,
    };
    let so_far = match total {
        0 => mb(done),
        _ => t!("github_box_of", done = mb(done), total = mb(total)).into(),
    };
    column![
        row![
            lined(words(
                appearance::fit(&name, ROW_W - SIZE_W, appearance::TEXT, INTER_MEDIUM),
                appearance::TEXT,
                look.text
            ))
            .font(INTER_MEDIUM),
            words(so_far, appearance::TEXT_HELP, look.dim),
        ]
        .align_y(Center),
        parts::progress(look, part, Fill, BAR_H),
    ]
    .spacing(BAR_GAP)
}

/// Why a download can't start: `needed`, the room it takes on this computer.
pub(super) fn no_room(needed: u64) -> String {
    t!("github_refused_no_room", size = mb(needed)).into()
}

/// What the box says when a page can't be read.
pub(super) fn refusal(why: &ReadError) -> String {
    match why {
        ReadError::NotGitHub => t!("github_refused_not_github"),
        ReadError::NotFound => t!("github_refused_not_found"),
        ReadError::Limit { until } => t!("github_refused_limit", time = clock(*until)),
        ReadError::Unreachable(_) | ReadError::Unreadable(_) => {
            t!("github_refused_unreachable")
        }
        ReadError::NoApp => t!("github_refused_no_app"),
        ReadError::NoChecksum => t!("github_refused_no_checksum"),
    }
    .into()
}

impl LinkBox {
    /// The box, with `typed` already in (a link from the clipboard, or nothing).
    pub fn new(apple_tv: bool, typed: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            typed,
            stage: Stage::Enter,
            refusal: None,
            page: None,
            releases: Vec::new(),
            source_url: None,
            read_source: None,
            source: None,
            os_version: None,
            icons_going: Arc::new(AtomicBool::new(false)),
            chosen: 0,
            use_tests: false,
            apple_tv,
            going: Arc::new(AtomicBool::new(true)),
        }
    }

    fn offered(&self) -> Option<Offer<'_>> {
        offer(&self.releases, self.use_tests)
    }

    /// The offered release's app files.
    pub fn files(&self) -> &[Asset] {
        self.offered().map_or(&[], |o| &o.release.apps)
    }

    /// A test version newer than the stable release, ticked or not: the tick shows (and stays to untick) only then.
    /// Never on a page with test versions only, where there is nothing to switch.
    fn newer_test(&self) -> Option<&GhRelease> {
        offer(&self.releases, false).and_then(|o| o.newer_test)
    }

    /// The page puts its app out only as test versions.
    pub fn tests_only(&self) -> bool {
        offer(&self.releases, false).is_some_and(|o| o.tests_only)
    }

    /// What the app follows once installed: the page, and the file picked from the release offered.
    pub fn setup(&self) -> Option<FollowSetup> {
        if let Some((app, choice)) = self.source_choice() {
            let url = self.source_url.clone()?;
            let source = self.read_source.as_ref()?;
            let release = choice.release();
            let file = &release.apps[0];
            return Some(FollowSetup {
                from: Origin::Source {
                    name: source_name(source, &url),
                    website: source.website.clone().unwrap_or_default(),
                    url,
                },
                tag: release.tag.clone(),
                date: release.published.clone(),
                file_name: file.name.clone(),
                sha256: file.file.key(),
                checksummed: file.file.sha256.is_some(),
                use_tests: app.tests_only(self.apple_tv) || release.test,
                os_version: self.os_version.clone().unwrap_or_default(),
            });
        }
        let offered = self.offered()?;
        let asset = offered.release.apps.get(self.chosen)?;
        Some(FollowSetup {
            from: Origin::Page(self.page.clone()?),
            tag: offered.release.tag.clone(),
            date: offered.release.published.clone(),
            file_name: asset.name.clone(),
            sha256: asset.file.key(),
            checksummed: true,
            // A page with its app only in test versions is followed in them.
            use_tests: self.use_tests || self.tests_only(),
            os_version: String::new(),
        })
    }

    /// The chosen app of a source, and its newest version for the device.
    fn source_choice(&self) -> Option<(&SourceApp, Choice<'_>)> {
        let app = self.read_source.as_ref()?.apps.get(self.chosen)?;
        let choice = app
            .newest_to_offer(self.os_version.as_deref(), self.apple_tv)
            .ok()?;
        Some((app, choice))
    }

    /// The box's next step; `needs` is `app_updates::no_room`, asked only before a download.
    pub fn update(&mut self, message: Message, needs: impl Fn(u64) -> Option<u64>) -> Action {
        match message {
            Message::Typed(typed) => {
                self.typed = typed;
                self.refusal = None;
            }
            Message::Next if self.stage == Stage::Enter => match link_kind(&self.typed) {
                Ok(Link::GitHub(page)) => {
                    self.stage = Stage::Reading;
                    self.source_url = None;
                    self.page = Some(page.clone());
                    return Action::Read(page);
                }
                Ok(Link::Source(url)) => {
                    self.stage = Stage::Reading;
                    self.source_url = Some(url.clone());
                    return Action::ReadSource(url);
                }
                Err(BadLink::PlainHttp) => self.refusal = Some(t!("source_refused_http").into()),
                Err(BadLink::NotALink) => {
                    self.refusal = Some(t!("github_refused_not_github").into())
                }
            },
            Message::Next if self.stage == Stage::Pick => match &mut self.source {
                // An app that can go on: the one warning for no checksum, then its download.
                Some(source) => {
                    let Some(app) = source.apps.get(self.chosen).filter(|a| a.unfit.is_none())
                    else {
                        return Action::Nothing;
                    };
                    if !app.checksum && !source.warned {
                        source.warned = true;
                        return Action::Nothing;
                    }
                    let Some(file) = self
                        .source_choice()
                        .map(|(_, c)| c.release().apps.remove(0))
                    else {
                        return Action::Nothing;
                    };
                    self.icons_going.store(false, Ordering::Relaxed);
                    return self.start(file, needs);
                }
                None => return self.download(needs),
            },
            Message::Next => {}
            Message::Read(Ok(read)) => {
                self.page = read.moved_to.or(self.page.take());
                self.releases = read.list;
                return self.read(needs);
            }
            Message::Read(Err(why)) => {
                self.stage = Stage::Enter;
                self.refusal = Some(refusal(&why));
            }
            Message::SourceRead(url, ..)
                if self.stage != Stage::Reading || self.source_url.as_ref() != Some(&url) => {}
            Message::SourceRead(_, Ok(source), os) => {
                self.os_version = os;
                return self.source_read(source);
            }
            Message::SourceRead(_, Err(why), _) => {
                self.stage = Stage::Enter;
                self.refusal = Some(source_refusal(&why));
            }
            Message::Icon(url, i, icon) => {
                let listed = self.source.as_mut().and_then(|s| s.apps.get_mut(i));
                if let Some(app) = listed.filter(|_| self.source_url.as_ref() == Some(&url)) {
                    app.icon = Some(icon);
                }
            }
            Message::Chosen(i) => {
                self.chosen = i;
                if let Some(source) = &mut self.source {
                    source.warned = false;
                }
            }
            Message::Search(typed) => {
                if let Some(source) = &mut self.source {
                    source.search = typed;
                }
            }
            Message::UseTests(on) => {
                self.use_tests = on;
                self.chosen = first_choice(self.files(), self.apple_tv);
                self.refusal = None;
            }
            Message::Done(done) => {
                if let Stage::Downloading { total, .. } = self.stage {
                    self.stage = Stage::Downloading { done, total };
                }
            }
            Message::Downloaded(Ok(file)) => return Action::OpenFile(file),
            Message::Downloaded(Err(why)) => {
                self.stage = Stage::Pick;
                self.refusal = Some(why);
            }
            Message::Opened(Ok(app)) => {
                // A source's file must be the app it lists.
                let listed = self.source_choice().map(|(a, _)| a.bundle_id.clone());
                if listed.is_some() && app.get_bundle_identifier() != listed {
                    self.stage = Stage::Pick;
                    let name = self.source.as_ref().map_or("", |s| s.name.as_str());
                    self.refusal = Some(t!("source_refused_other_app", source = name).into());
                    return Action::Nothing;
                }
                match self.setup() {
                    Some(setup) => return Action::Open(app, setup),
                    None => return Action::Close,
                }
            }
            Message::Opened(Err(why)) => {
                self.stage = Stage::Pick;
                self.refusal = Some(why);
            }
            Message::Answer(..) => {} // unwrapped by `taken`
            Message::Cancel => {
                self.going.store(false, Ordering::Relaxed);
                self.icons_going.store(false, Ordering::Relaxed);
                return Action::Close;
            }
        }
        Action::Nothing
    }

    /// The releases are in: refused, the files shown, or (one file and nothing to choose) the download started.
    fn read(&mut self, needs: impl Fn(u64) -> Option<u64>) -> Action {
        self.stage = Stage::Enter;
        let Some(offered) = offer(&self.releases, false) else {
            self.refusal = Some(t!("github_refused_no_app").into());
            return Action::Nothing;
        };
        if offered.release.apps.is_empty() {
            self.refusal = Some(t!("github_refused_no_checksum").into());
            return Action::Nothing;
        }
        let nothing_to_choose =
            offered.release.apps.len() == 1 && !offered.tests_only && offered.newer_test.is_none();
        self.use_tests = offered.tests_only;
        self.chosen = first_choice(self.files(), self.apple_tv);
        self.stage = Stage::Pick;
        match nothing_to_choose {
            true => self.download(needs),
            false => Action::Nothing,
        }
    }

    /// Starts the chosen file's download, if this computer has room for it and for unpacking it.
    fn download(&mut self, needs: impl Fn(u64) -> Option<u64>) -> Action {
        let Some(asset) = self.files().get(self.chosen).cloned() else {
            return Action::Nothing;
        };
        self.start(asset, needs)
    }

    fn start(&mut self, asset: Asset, needs: impl Fn(u64) -> Option<u64>) -> Action {
        self.refusal = needs(asset.file.size).map(no_room);
        if self.refusal.is_some() {
            return Action::Nothing;
        }
        self.stage = Stage::Downloading {
            done: 0,
            total: asset.file.size,
        };
        self.going = Arc::new(AtomicBool::new(true));
        let ending = asset
            .name
            .rsplit('.')
            .next()
            .unwrap_or("ipa")
            .to_lowercase();
        Action::Download {
            file: asset.file,
            ending,
            going: self.going.clone(),
        }
    }

    /// The source is in: refused, or its apps listed (each as its newest version for the device) and their icons
    /// asked for.
    fn source_read(&mut self, source: Source) -> Action {
        self.stage = Stage::Enter;
        let Some(url) = self.source_url.clone() else {
            return Action::Nothing;
        };
        if source.apps.is_empty() {
            self.refusal = Some(t!("source_refused_empty").into());
            return Action::Nothing;
        }
        let os = self.os_version.as_deref();
        let apps: Vec<Listed> = source
            .apps
            .iter()
            .map(|app| listed(app, os, self.apple_tv))
            .collect();
        self.chosen = apps.iter().position(|a| a.unfit.is_none()).unwrap_or(0);
        let icons: Vec<(usize, String)> = source
            .apps
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((i, a.icon.clone()?)))
            .collect();
        self.source = Some(SourceList {
            name: source_name(&source, &url),
            apps,
            icons: !icons.is_empty(),
            ..Default::default()
        });
        self.read_source = Some(source);
        self.stage = Stage::Pick;
        self.icons_going = Arc::new(AtomicBool::new(true));
        match icons.is_empty() {
            true => Action::Nothing,
            false => Action::Icons {
                source: url,
                icons,
                going: self.icons_going.clone(),
            },
        }
    }

    /// The release line: its name and day.
    fn release_line(&self, release: &GhRelease) -> String {
        let name = self.page.as_ref().map_or("", |p| p.name.as_str());
        t!(
            "github_box_release",
            name = release_title(name, &release.tag),
            date = day(&release.published)
        )
        .into()
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let title = parts::box_title(Symbol::Link, look.accent, t!("github_box_title").into());
        let said = |words: String| {
            container(parts::box_words(look, words)).padding(parts::indent(8.0, 0.0))
        };
        let labelled = |name, field| labelled(look, name, field);
        let refused = |refusal: Option<String>| refusal.map(|r| lined(help(r, look.red)));
        let mut body = Column::new().spacing(12);
        let mut top = column![title];
        let next = match &self.stage {
            Stage::Enter | Stage::Reading => {
                top = top.push(said(t!("github_box_text").into()));
                let field = text_field(look, &t!("github_box_hint"), &self.typed)
                    .on_input(Message::Typed)
                    .width(Fill);
                let field = column![appearance::field_ring(look, field)]
                    .push(refused(self.refusal.clone()))
                    .spacing(4);
                body = body.push(labelled(t!("github_box_field"), field));
                match self.stage {
                    Stage::Reading => (t!("github_box_reading").to_string(), None),
                    _ => (
                        t!("github_box_next").to_string(),
                        (!self.typed.trim().is_empty() && self.refusal.is_none())
                            .then_some(Message::Next),
                    ),
                }
            }
            Stage::Pick if self.source.is_some() => {
                let source = self.source.as_ref().unwrap();
                let (line, parts, next) = source.view(look, self.chosen, self.refusal.clone());
                top = top.push(said(line));
                body = parts;
                (next, Some(Message::Next))
            }
            Stage::Pick => {
                let offered = self.offered();
                let release = offered.as_ref().map(|o| self.release_line(o.release));
                top = top.push(said(release.unwrap_or_default()));
                if self.tests_only() {
                    let note = words(
                        t!("github_box_tests_only"),
                        appearance::TEXT_HELP,
                        look.amber_text,
                    );
                    body = body.push(lined(note));
                }
                if let Some(newer) = self.newer_test() {
                    let name = self.page.as_ref().map_or("", |p| p.name.as_str());
                    let newer = t!(
                        "github_box_newer_test",
                        name = release_title(name, &newer.tag),
                        date = day(&newer.published)
                    );
                    // Once ticked, the line above names the test version already.
                    let note = (!self.use_tests)
                        .then(|| lined(words(newer, appearance::TEXT_HELP, look.dim)));
                    let line = row![
                        button(tick(look, self.use_tests))
                            .padding(0)
                            .style(move |_, s| style::bare(look, s))
                            .on_press(Message::UseTests(!self.use_tests)),
                        words(t!("github_box_use_tests"), appearance::TEXT, look.text),
                    ];
                    let line = at_start(line.spacing(9).align_y(Center));
                    body = body.push(Column::new().push(note).push(line).spacing(8));
                }
                let mut list = Column::new();
                for (i, file) in self.files().iter().enumerate() {
                    if i > 0 {
                        list = list.push(super::parts::line(look));
                    }
                    let on = i == self.chosen;
                    let entry = row![
                        radio(look, on),
                        lined(words(file.name.clone(), appearance::TEXT, look.text)),
                        words(mb(file.file.size), appearance::TEXT_HELP, look.dim),
                    ]
                    .spacing(10)
                    .align_y(Center);
                    list = list.push(
                        button(container(entry).padding([9, 12]))
                            .padding(0)
                            .width(Fill)
                            .style(move |_, s| style::bare(look, s))
                            .on_press(Message::Chosen(i)),
                    );
                }
                let list = container(list)
                    .padding(1)
                    .style(move |_| style::group(look));
                let which_help =
                    words(t!("github_box_which_help"), appearance::TEXT_HELP, look.dim);
                body = body.push(labelled(
                    t!("github_box_which"),
                    column![list, lined(which_help)]
                        .push(refused(self.refusal.clone()))
                        .spacing(6),
                ));
                (t!("github_box_next").to_string(), Some(Message::Next))
            }
            Stage::Downloading { done, total } => {
                let (release, name) = match self.source_choice() {
                    Some((app, choice)) => {
                        let release = choice.release();
                        let titled = format!("{} {}", app.name, release.tag);
                        let line = match release.published.is_empty() {
                            true => titled,
                            false => t!(
                                "github_box_release",
                                name = titled,
                                date = day(&release.published)
                            )
                            .into(),
                        };
                        (Some(line), Some(release.apps[0].name.clone()))
                    }
                    None => (
                        self.offered().map(|o| self.release_line(o.release)),
                        self.files().get(self.chosen).map(|f| f.name.clone()),
                    ),
                };
                top = top.push(said(release.unwrap_or_default()));
                body = body.push(download_row(look, name.unwrap_or_default(), *done, *total));
                (t!("github_box_downloading").to_string(), None)
            }
        };
        let dialog = container(
            column![top]
                .push(container(body).padding(padding::top(14)))
                .push(Space::new().height(18))
                .push(choices(
                    look,
                    (t!("cancel").into(), Some(Message::Cancel)),
                    next,
                ))
                .width(Fill),
        )
        .width(WIDTH)
        .padding(Padding::new(18.0).bottom(16.0))
        .style(move |_| style::menu_box(look, 14.0));
        iced::widget::opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| style::scrim(look)),
        )
    }

    /// The box in one of its states, made up, for test builds' pictures: `enter`, `empty`, `reading`, `notgithub`,
    /// `noapp`, `pick`, `tests`, `newertest`, `downloading`; a source's: `source-enter`, `source-short`,
    /// `source-search`, `source-unfit`, `source-warn`.
    pub fn preview() -> Option<Self> {
        option_env!("SIDELIGHT_TEST_SWITCHES")?;
        let state = std::env::var("SIDELIGHT_PREVIEW_GITHUB").ok()?;
        let made_up =
            |page: &str, tag: &str, test: bool, published: &str, files: &[(&str, u64)]| {
                let page = page_from_link(page).unwrap();
                let downloads = page.downloads();
                let apps = files
                    .iter()
                    .map(|(name, size)| Asset {
                        name: (*name).into(),
                        file: Download {
                            url: format!("{downloads}{tag}/{name}"),
                            size: *size,
                            sha256: Some([0; 32]),
                            version: String::new(),
                        },
                    })
                    .collect();
                let release = GhRelease {
                    tag: tag.into(),
                    published: published.into(),
                    test,
                    apps,
                    unchecked: Vec::new(),
                };
                (page, release)
            };
        let (page, live) = made_up(
            "LiveContainer/LiveContainer",
            "3.8.0",
            false,
            "2026-07-17",
            &[
                ("LiveContainer.ipa", 4_212_000),
                ("LiveContainer+SideStore.ipa", 35_480_000),
            ],
        );
        let mut b = LinkBox::new(
            false,
            "https://github.com/LiveContainer/LiveContainer".into(),
        );
        b.page = Some(page);
        b.releases = vec![live];
        match state.as_str() {
            "enter" => {}
            "empty" => b.typed.clear(),
            "reading" => b.stage = Stage::Reading,
            "notgithub" => {
                b.typed = "Pixel Arcade".into();
                b.refusal = Some(t!("github_refused_not_github").into());
            }
            "noapp" => {
                b.typed = "https://github.com/arichornlover/uYouEnhanced".into();
                b.refusal = Some(t!("github_refused_no_app").into());
            }
            "pick" => b.stage = Stage::Pick,
            "tests" => {
                let (page, nightly) = made_up(
                    "example/PixelArcade",
                    "nightly",
                    true,
                    "2026-12-16",
                    &[
                        ("PixelArcade-iOS.ipa", 48_200_000),
                        ("PixelArcade-tvOS.ipa", 41_700_000),
                    ],
                );
                b.typed = "https://github.com/example/PixelArcade".into();
                (b.page, b.releases, b.use_tests) = (Some(page), vec![nightly], true);
                b.stage = Stage::Pick;
            }
            "newertest" => {
                let (_, alpha) = made_up(
                    "Provenance-Emu/Provenance",
                    "alpha",
                    true,
                    "2026-12-16",
                    &[("Provenance-iOS.ipa", 1_076_407_494)],
                );
                let (page, full) = made_up(
                    "Provenance-Emu/Provenance",
                    "3.3.0",
                    false,
                    "2026-03-14",
                    &[
                        ("Provenance-3.3.0-iOS.ipa", 1_076_407_494),
                        ("Provenance-3.3.0-tvOS.ipa", 781_548_550),
                    ],
                );
                b.typed = "https://github.com/Provenance-Emu/Provenance".into();
                (b.page, b.releases) = (Some(page), vec![alpha, full]);
                b.stage = Stage::Pick;
            }
            "source-enter" => b.typed = "https://apps.harbourlabs.dev/altstore.json".into(),
            "source-row" => return None,
            name if name.starts_with("source-") => {
                b.typed = "https://apps.harbourlabs.dev/altstore.json".into();
                b.source = Some(made_up_source(name));
                b.stage = Stage::Pick;
                b.chosen = match name {
                    "source-search" => 7,
                    "source-unfit" => 1,
                    "source-warn" => 2,
                    _ => 0,
                };
                if name == "source-warn" {
                    b.source.as_mut().unwrap().warned = true;
                }
            }
            "downloading" => {
                b.chosen = 1;
                b.stage = Stage::Downloading {
                    done: 12_600_000,
                    total: 35_480_000,
                };
            }
            _ => return None,
        }
        Some(b)
    }
}

/// A source's name as the box shows it: its own, or else its address's host.
fn source_name(source: &Source, url: &str) -> String {
    match source.name.trim() {
        "" => super::link_source::host(url).into(),
        name => name.into(),
    }
}

/// What the box says when a source can't be read.
fn source_refusal(why: &SourceError) -> String {
    match why {
        SourceError::NotFound => t!("source_refused_not_found"),
        SourceError::Unreachable(_) => t!("source_refused_unreachable"),
        SourceError::Source(_) => t!("source_refused_not_source"),
    }
    .into()
}

/// A source's app as Which app? lists it: its newest version for the device, or why none can go on it.
fn listed(app: &SourceApp, os: Option<&str>, apple_tv: bool) -> Listed {
    let newest = app.newest_to_offer(os, apple_tv);
    let shown = newest
        .as_ref()
        .ok()
        .map(|c| c.version)
        .or(app.versions.first());
    Listed {
        name: app.name.clone(),
        developer: app.developer.clone(),
        version: shown.map(|v| v.version.short.clone()).unwrap_or_default(),
        size: shown.map_or(0, |v| v.size),
        test: shown.is_some_and(|v| v.test),
        checksum: newest.as_ref().is_ok_and(|c| c.sha256().is_some()),
        unfit: newest.err().map(|why| {
            match why {
                Unfit::NeedsNewer(v) => t!("source_app_needs_ios", version = v),
                Unfit::NeedsOlder(v) => t!("source_app_needs_older", version = v),
                Unfit::OtherDevice if apple_tv => t!("source_app_iphone_only"),
                Unfit::OtherDevice => t!("source_app_tv_only"),
                Unfit::NoDownload => t!("source_app_no_download"),
            }
            .into()
        }),
        icon: None,
    }
}

/// A plain tile in a colour of the app's name, as a made-up app's icon.
fn made_up_icon(name: &str) -> Option<iced::widget::image::Handle> {
    let n = name
        .bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let colour = [
        (n % 160 + 60) as u8,
        (n / 7 % 160 + 60) as u8,
        (n / 49 % 160 + 60) as u8,
    ];
    let tile = ::image::RgbImage::from_pixel(96, 96, ::image::Rgb(colour));
    let mut png = std::io::Cursor::new(Vec::new());
    tile.write_to(&mut png, ::image::ImageFormat::Png).ok()?;
    super::package::small_icon_handle(&png.into_inner())
}

/// A source made up for test builds' pictures: a short one, a long one searched, or one with apps for other devices.
fn made_up_source(state: &str) -> SourceList {
    let app = |name: &str,
               developer: &str,
               version: &str,
               mb: u64,
               test,
               checksum,
               unfit: Option<String>| Listed {
        name: name.into(),
        developer: developer.into(),
        version: version.into(),
        size: mb * 1_000_000,
        test,
        checksum,
        unfit,
        icon: made_up_icon(name),
    };
    let needs = |v: &str| Some(t!("source_app_needs_ios", version = v).to_string());
    let mut apps = vec![
        app(
            "Pixel Arcade",
            "Harbour Labs",
            "2.4.1",
            48,
            false,
            true,
            None,
        ),
        app("Tinier", "Harbour Labs", "1.2", 4, false, true, None),
        app("Foghorn", "Mara Quill", "3.0.2", 22, false, false, None),
        app("Pixel Arcade", "Harbour Labs", "2.5", 49, true, true, None),
    ];
    match state {
        "source-search" => {
            for (name, dev, v, size) in [
                ("Lantern", "Ostrich Apps", "5.1", 31),
                ("Driftwood", "Kelp & Co", "0.9.4", 12),
                ("Notebook Plus", "Mara Quill", "7.2", 18),
                ("Pinwheel", "Ostrich Apps", "1.0.3", 9),
                ("Quayside", "Harbour Labs", "4.4", 27),
                ("Saltmarsh", "Kelp & Co", "2.2", 15),
                ("Spinnaker", "Ostrich Apps", "1.8", 40),
                ("Tidewater", "Mara Quill", "6.0.1", 21),
            ] {
                apps.push(app(name, dev, v, size, false, true, None));
            }
            SourceList {
                name: "Harbour Labs".into(),
                apps,
                search: "pi".into(),
                icons: true,
                ..Default::default()
            }
        }
        "source-unfit" => {
            apps.truncate(2);
            apps.push(app(
                "Lantern TV",
                "Ostrich Apps",
                "5.1",
                31,
                false,
                true,
                Some(t!("source_app_tv_only").into()),
            ));
            apps.push(app(
                "Quayside",
                "Harbour Labs",
                "4.4",
                27,
                false,
                true,
                needs("27.2"),
            ));
            apps.push(app(
                "Driftwood",
                "Kelp & Co",
                "0.9.4",
                12,
                false,
                true,
                Some(t!("source_app_no_download").into()),
            ));
            SourceList {
                name: "Harbour Labs and Friends — Community App Collection".into(),
                apps,
                icons: true,
                ..Default::default()
            }
        }
        _ => SourceList {
            name: "Harbour Labs".into(),
            apps,
            icons: true,
            ..Default::default()
        },
    }
}

/// Cmd+V (Ctrl+V elsewhere): the V key's place, as iced's own text fields read it, so every layout pastes.
pub(crate) fn is_paste(
    key: &iced::keyboard::Key,
    physical: iced::keyboard::key::Physical,
    modifiers: iced::keyboard::Modifiers,
) -> bool {
    modifiers.command() && key.to_latin(physical) == Some('v')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Never four figures before the unit, a whole number of terabytes said plainly.
    #[test]
    fn a_size_is_said_in_its_own_unit() {
        let said = |bytes| {
            let phone = crate::phone_install::files::FileRefusal::NoSpace(bytes).words();
            assert_eq!(phone, t!("phone_file_no_space", size = mb(bytes)));
            mb(bytes)
        };
        assert_eq!(said(2_000_000_000_000), "2 TB");
        assert_eq!(said(1_540_000_000_000), "1.5 TB");
        assert_eq!(said(999_960_000_000), "1 TB");
        assert_eq!(said(999_900_000_000), "999.9 GB");
        assert_eq!(said(5_000_000_000), "5.0 GB");
        assert_eq!(said(999_600_000), "1.0 GB");
        assert_eq!(
            (said(800_000_000), said(1)),
            ("800 MB".into(), "1 MB".into())
        );
    }

    #[test]
    fn a_size_has_room_beside_any_name() {
        for locale in rust_i18n::available_locales!() {
            let size = t!(
                "github_box_of",
                locale = locale,
                done = "999 MB",
                total = "999.9 GB"
            );
            let wide = appearance::text_width(&size, appearance::TEXT_HELP, appearance::INTER);
            assert!(wide <= SIZE_W - 8.0, "{locale}: {size} is {wide}");
        }
    }

    /// Cmd+V (Ctrl+V) is the V key whatever the keyboard's layout: a Russian one types "м" there.
    #[test]
    fn paste_is_the_v_key_on_any_layout() {
        use iced::keyboard::{Key, Modifiers, key::Code, key::Physical};
        let v = Physical::Code(Code::KeyV);
        assert!(is_paste(&Key::Character("v".into()), v, Modifiers::COMMAND));
        assert!(is_paste(&Key::Character("м".into()), v, Modifiers::COMMAND));
        assert!(!is_paste(
            &Key::Character("v".into()),
            v,
            Modifiers::empty()
        ));
        let b = Physical::Code(Code::KeyB);
        assert!(!is_paste(
            &Key::Character("и".into()),
            b,
            Modifiers::COMMAND
        ));
    }
    use serde_json::{Value, json};
    use sidelight_utils::github_releases::{ReadError, Releases, read_releases};

    const DOWNLOADS: &str = "https://github.com/o/n/releases/download/";

    fn asset(name: &str, size: u64, digest: bool) -> Value {
        let mut a = json!({ "name": name, "size": size,
                            "browser_download_url": format!("{DOWNLOADS}v/{name}") });
        if digest {
            a["digest"] = json!(format!("sha256:{}", "ab".repeat(32)));
        }
        a
    }

    fn release(tag: &str, test: bool, assets: Vec<Value>) -> Value {
        json!({ "tag_name": tag, "prerelease": test, "published_at": "2026-12-14T03:00:00Z", "assets": assets })
    }

    fn read(list: Vec<Value>) -> Message {
        let list = read_releases(&serde_json::to_vec(&list).unwrap(), DOWNLOADS).unwrap();
        Message::Read(Ok(Releases {
            list,
            moved_to: None,
        }))
    }

    fn provenance() -> Message {
        read(vec![
            release(
                "alpha",
                true,
                vec![
                    asset("Provenance-iOS-NoExtensions.ipa", 900_000_000, true),
                    asset("Provenance-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-tvOS.ipa", 781_548_550, true),
                ],
            ),
            release(
                "3.3.0",
                false,
                vec![
                    asset("Provenance-3.3.0-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-3.3.0-tvOS.ipa", 781_548_550, true),
                ],
            ),
        ])
    }

    const PLENTY: fn(u64) -> Option<u64> = |_| None;

    /// A box with page `o/n` read.
    fn opened(apple_tv: bool, answer: Message) -> (LinkBox, Action) {
        let mut b = LinkBox::new(apple_tv, "o/n".into());
        assert!(matches!(b.update(Message::Next, PLENTY), Action::Read(p) if p.path() == "o/n"));
        assert_eq!(b.stage, Stage::Reading);
        let action = b.update(answer, PLENTY);
        (b, action)
    }

    #[test]
    fn a_bad_link_is_refused_without_asking() {
        for (typed, said) in [
            ("hello", t!("github_refused_not_github")),
            ("http://example.com/s.json", t!("source_refused_http")),
        ] {
            let mut b = LinkBox::new(false, String::new());
            b.update(Message::Typed(typed.into()), PLENTY);
            assert!(matches!(b.update(Message::Next, PLENTY), Action::Nothing));
            assert_eq!(b.refusal.as_deref(), Some(&*said));
            assert_eq!(b.stage, Stage::Enter);
        }
    }

    /// A source with a fitting app with a checksum, one without, one for iOS 30 only, one for Apple TV only.
    fn source_box(os: Option<&str>) -> (LinkBox, Action) {
        let mut b = LinkBox::new(false, "apps.example.com/s.json".into());
        let asked = b.update(Message::Next, PLENTY);
        assert!(
            matches!(asked, Action::ReadSource(ref u) if u == "https://apps.example.com/s.json")
        );
        let version = |v: &str, sum: bool, extra: serde_json::Value| {
            let mut entry = serde_json::json!({ "version": v, "date": "2026-12-14", "size": 4_000_000,
                "downloadURL": format!("https://apps.example.com/{v}.ipa") });
            if sum {
                entry["sha256"] = "cd".repeat(32).into();
            }
            for (k, x) in extra.as_object().unwrap() {
                entry[k] = x.clone();
            }
            serde_json::json!([entry])
        };
        let answer = serde_json::json!({ "name": "Example Apps", "website": "https://example.com", "apps": [
            { "name": "Later", "bundleIdentifier": "a.later", "iconURL": "https://i.example.com/l.png",
              "versions": version("3.0", true, serde_json::json!({ "minOSVersion": "30.0" })) },
            { "name": "Sure", "bundleIdentifier": "a.sure", "versions": version("1.0", true, serde_json::json!({})) },
            { "name": "Bare", "bundleIdentifier": "a.bare", "iconURL": "https://i.example.com/b.png",
              "versions": version("2.0", false, serde_json::json!({})) },
            { "name": "Telly", "bundleIdentifier": "a.tv", "versions": [{ "version": "1.0",
              "platformURLs": [{ "platform": 1, "downloadURL": "https://apps.example.com/tv.ipa" }] }] },
        ]});
        let source =
            sidelight_utils::app_sources::read_source(&serde_json::to_vec(&answer).unwrap())
                .unwrap();
        let url = b.source_url.clone().unwrap();
        let action = b.update(
            Message::SourceRead(url, Ok(source), os.map(Into::into)),
            PLENTY,
        );
        (b, action)
    }

    #[test]
    fn a_late_answer_for_another_source_is_let_go() {
        let mut b = LinkBox::new(false, "apps.example.com/s.json".into());
        b.update(Message::Next, PLENTY);
        let other = Err(SourceError::NotFound);
        let late = Message::SourceRead("https://old.example.com/s.json".into(), other, None);
        b.update(late, PLENTY);
        assert_eq!(b.stage, Stage::Reading, "still waiting for its own source");
        assert!(b.refusal.is_none());
    }

    /// Cancel, then another link: the first link's answer must not fill the second's box.
    #[test]
    fn an_answer_for_a_closed_box_is_let_go() {
        let first = LinkBox::new(false, "o/first".into()).id;
        let mut open = Some(LinkBox::new(false, "o/second".into()));
        let second = open.as_ref().unwrap().id;
        let read = |by| Message::Answer(by, provenance().into());
        assert!(taken(&mut open, read(first)).is_none());
        let (b, answer) = taken(&mut open, read(second)).unwrap();
        assert!(b.id == second && matches!(answer, Message::Read(Ok(_))));
        assert!(taken(&mut open, Message::Next).is_some());
        assert!(taken(&mut None, read(second)).is_none());
    }

    #[test]
    fn a_source_lists_its_apps_and_asks_for_their_icons() {
        let (b, action) = source_box(Some("26.2"));
        assert_eq!(b.stage, Stage::Pick);
        let Action::Icons { icons, source, .. } = action else {
            panic!("{action:?}");
        };
        assert_eq!(source, "https://apps.example.com/s.json");
        assert_eq!(icons.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 2]);
        let list = b.source.as_ref().unwrap();
        let unfit: Vec<_> = list.apps.iter().map(|a| a.unfit.clone()).collect();
        assert_eq!(
            unfit,
            [
                Some(t!("source_app_needs_ios", version = "30.0").into()),
                None,
                None,
                Some(t!("source_app_tv_only").into())
            ]
        );
        assert_eq!(b.chosen, 1, "the first app that can go on");
        // Not knowing the device's version, none is refused for it.
        assert_eq!(source_box(None).0.chosen, 0);
    }

    #[test]
    fn a_source_s_app_without_a_checksum_warns_once_then_downloads() {
        let (mut b, _) = source_box(Some("26.2"));
        b.update(Message::Chosen(2), PLENTY);
        assert!(matches!(b.update(Message::Next, PLENTY), Action::Nothing));
        assert!(b.source.as_ref().unwrap().warned);
        let Action::Download { file, ending, .. } = b.update(Message::Next, PLENTY) else {
            panic!("Install Anyway downloads");
        };
        assert_eq!(
            (file.url.as_str(), file.sha256, ending.as_str()),
            ("https://apps.example.com/2.0.ipa", None, "ipa")
        );
        let setup = b.setup().unwrap();
        assert_eq!(
            setup.from,
            Origin::Source {
                url: "https://apps.example.com/s.json".into(),
                name: "Example Apps".into(),
                website: "https://example.com".into()
            }
        );
        assert_eq!(
            (
                setup.tag.as_str(),
                setup.checksummed,
                setup.os_version.as_str()
            ),
            ("2.0", false, "26.2")
        );
    }

    #[test]
    fn a_source_s_app_with_a_checksum_downloads_at_once_and_one_that_cant_go_on_never() {
        let (mut b, _) = source_box(Some("26.2"));
        b.update(Message::Chosen(3), PLENTY);
        assert!(matches!(b.update(Message::Next, PLENTY), Action::Nothing));
        b.update(Message::Chosen(1), PLENTY);
        let Action::Download { file, .. } = b.update(Message::Next, PLENTY) else {
            panic!("downloads at once");
        };
        assert_eq!(file.sha256, Some([0xcd; 32]));
        assert!(b.setup().unwrap().checksummed);
    }

    #[test]
    fn icons_land_only_in_their_own_source() {
        let (mut b, _) = source_box(Some("26.2"));
        let icon = || iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]);
        b.update(
            Message::Icon("https://other.example/s.json".into(), 0, icon()),
            PLENTY,
        );
        b.update(
            Message::Icon("https://apps.example.com/s.json".into(), 2, icon()),
            PLENTY,
        );
        let list = b.source.as_ref().unwrap();
        assert!(list.apps[0].icon.is_none() && list.apps[2].icon.is_some());
    }

    #[test]
    fn one_file_goes_straight_to_downloading() {
        let (b, action) = opened(
            false,
            read(vec![release(
                "1.0",
                false,
                vec![asset("A.ipa", 30_000_000, true)],
            )]),
        );
        assert!(matches!(action, Action::Download { ref ending, .. } if ending == "ipa"));
        assert_eq!(
            b.stage,
            Stage::Downloading {
                done: 0,
                total: 30_000_000
            }
        );
    }

    #[test]
    fn apple_tv_file_chosen_first() {
        let (b, action) = opened(true, provenance());
        assert!(matches!(action, Action::Nothing));
        assert_eq!(b.stage, Stage::Pick);
        assert_eq!(b.files()[b.chosen].name, "Provenance-3.3.0-tvOS.ipa");
    }

    #[test]
    fn use_tests_switches_release() {
        let (mut b, _) = opened(false, provenance());
        assert_eq!(b.files().len(), 2);
        b.update(Message::UseTests(true), PLENTY);
        let names: Vec<_> = b.files().iter().map(|a| a.name.clone()).collect();
        assert_eq!(
            names,
            [
                "Provenance-iOS-NoExtensions.ipa",
                "Provenance-iOS.ipa",
                "Provenance-tvOS.ipa"
            ]
        );
    }

    #[test]
    fn use_tests_can_be_unticked() {
        let (mut b, _) = opened(false, provenance());
        b.update(Message::UseTests(true), PLENTY);
        assert_eq!(b.newer_test().map(|r| r.tag.as_str()), Some("alpha"));
        b.update(Message::UseTests(false), PLENTY);
        assert_eq!(b.offered().unwrap().release.tag, "3.3.0");
    }

    #[test]
    fn no_tick_with_test_versions_only() {
        let nightly = release(
            "nightly",
            true,
            vec![
                asset("A.ipa", 30_000_000, true),
                asset("B.ipa", 30_000_000, true),
            ],
        );
        let (b, _) = opened(false, read(vec![nightly]));
        assert!(b.tests_only());
        assert!(b.newer_test().is_none());
    }

    #[test]
    fn no_checksum_refused() {
        let (b, action) = opened(
            false,
            read(vec![release(
                "1.0",
                false,
                vec![asset("A.ipa", 30_000_000, false)],
            )]),
        );
        assert!(matches!(action, Action::Nothing));
        assert_eq!(
            b.refusal.as_deref(),
            Some(&*t!("github_refused_no_checksum"))
        );
        assert_eq!(b.stage, Stage::Enter);
    }

    #[test]
    fn no_app_refused() {
        let (b, _) = opened(false, read(vec![release("1.0", false, vec![])]));
        assert_eq!(b.refusal.as_deref(), Some(&*t!("github_refused_no_app")));
    }

    #[test]
    fn not_enough_room_refused() {
        let mut b = LinkBox::new(false, "o/n".into());
        b.update(Message::Next, PLENTY);
        let answer = read(vec![release(
            "1.0",
            false,
            vec![asset("A.ipa", 30_000_000, true)],
        )]);
        assert!(matches!(
            b.update(answer, |size| Some(2 * size)),
            Action::Nothing
        ));
        assert_eq!(b.stage, Stage::Pick);
        assert!(b.refusal.as_deref().unwrap().contains("60 MB"));
    }

    #[test]
    fn githubs_limit_and_missing_pages_are_said() {
        let until = std::time::SystemTime::now();
        let (b, _) = opened(false, Message::Read(Err(ReadError::Limit { until })));
        assert_eq!(
            b.refusal,
            Some(t!("github_refused_limit", time = clock(until)).into())
        );
        assert_eq!(b.stage, Stage::Enter);
        let (b, _) = opened(false, Message::Read(Err(ReadError::NotFound)));
        assert_eq!(b.refusal.as_deref(), Some(&*t!("github_refused_not_found")));
    }

    #[test]
    fn a_finished_download_is_opened_and_names_what_to_follow() {
        let (mut b, _) = opened(false, provenance());
        b.update(Message::Chosen(1), PLENTY);
        assert!(matches!(
            b.update(Message::Next, PLENTY),
            Action::Download { .. }
        ));
        let file = std::path::PathBuf::from("/x/ab.ipa");
        assert!(
            matches!(b.update(Message::Downloaded(Ok(file.clone())), PLENTY), Action::OpenFile(f) if f == file)
        );
        let setup = b.setup().unwrap();
        assert_eq!(setup.from, Origin::Page(page_from_link("o/n").unwrap()));
        assert_eq!(
            (setup.tag.as_str(), setup.file_name.as_str()),
            ("3.3.0", "Provenance-3.3.0-tvOS.ipa")
        );
        assert_eq!(setup.sha256, [0xab; 32]);
        assert!(!setup.use_tests);
        b.update(Message::Opened(Err("no room".into())), PLENTY);
        assert_eq!(b.stage, Stage::Pick);
        assert_eq!(b.refusal.as_deref(), Some("no room"));
    }

    #[test]
    fn a_failed_download_goes_back_to_the_files() {
        let (mut b, _) = opened(false, provenance());
        b.update(Message::Next, PLENTY);
        b.update(Message::Downloaded(Err("cut off".into())), PLENTY);
        assert_eq!(b.stage, Stage::Pick);
        assert_eq!(
            b.refusal.as_deref(),
            Some("cut off"),
            "said as the download said it"
        );
    }

    #[test]
    fn cancel_stops_the_download() {
        let (mut b, _) = opened(false, provenance());
        let Action::Download { going, .. } = b.update(Message::Next, PLENTY) else {
            panic!()
        };
        assert!(matches!(b.update(Message::Cancel, PLENTY), Action::Close));
        assert!(!going.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn a_test_only_page_follows_its_tests() {
        let (b, _) = opened(
            false,
            read(vec![release(
                "nightly",
                true,
                vec![
                    asset("A-iOS.ipa", 3_000_000, true),
                    asset("A-tvOS.ipa", 3_000_000, true),
                ],
            )]),
        );
        assert!(b.tests_only() && b.use_tests);
    }
}
