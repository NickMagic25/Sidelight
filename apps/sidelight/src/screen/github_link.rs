//! Install from GitHub: the box a GitHub link is pasted into, the file picked when a release has several, and the
//! download, before the install page takes over. A test build shows its states made up with SIDELIGHT_PREVIEW_GITHUB.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use iced::widget::{Column, Space, button, column, container};
use iced::{Center, Element, Fill, Padding, padding};
use rust_i18n::t;
use sidelight_utils::Package;
use sidelight_utils::github_releases::{
    Asset, GhRelease, Offer, Page, ReadError, Releases, first_choice, offer, page_from_link,
    release_title,
};
use sidelight_utils::self_update::Download;

use super::parts::{self, at_start, choices, help, labelled, lined, reading, text_field, words};
use crate::appearance::{self, INTER_MEDIUM, Look, Symbol, radio, style, tick};

#[derive(Debug, Clone)]
pub enum Message {
    Typed(String),
    Next,
    Read(Result<Releases, ReadError>),
    Chosen(usize),
    UseTests(bool),
    /// Bytes downloaded so far.
    Done(u64),
    Downloaded(Result<PathBuf, String>),
    /// The download opened as an app, or why it couldn't be.
    Opened(Result<Package, String>),
    Cancel,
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

/// What an app installed from a link follows, handed to the install page with the app.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowSetup {
    pub page: Page,
    pub tag: String,
    /// The release's day, year first.
    pub date: String,
    pub file_name: String,
    pub sha256: [u8; 32],
    pub use_tests: bool,
}

#[derive(Debug, Clone)]
pub struct LinkBox {
    pub typed: String,
    pub stage: Stage,
    pub refusal: Option<String>,
    page: Option<Page>,
    releases: Vec<GhRelease>,
    pub chosen: usize,
    pub use_tests: bool,
    /// The chosen device is an Apple TV: its file is chosen first.
    apple_tv: bool,
    going: Arc<AtomicBool>,
}

const WIDTH: f32 = 400.0;

fn mb(bytes: u64) -> String {
    match bytes {
        b if b >= 1_000_000_000 => format!("{:.1} GB", b as f64 / 1e9),
        b => format!("{} MB", (b as f64 / 1e6).round().max(1.0) as u64),
    }
}

/// A time today as the computer's clock shows it.
pub(crate) fn clock(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M")
        .to_string()
}

/// A release's day (year first, as GitHub gives it) in the app's language.
fn day(published: &str) -> String {
    match chrono::NaiveDate::parse_from_str(published, "%Y-%m-%d") {
        Ok(date) => crate::screen::remote::date_with_year(
            date.and_time(chrono::NaiveTime::MIN).and_utc(),
            &rust_i18n::locale(),
        ),
        Err(_) => published.into(),
    }
}

/// What the box says when a page can't be read.
fn refusal(why: &ReadError) -> String {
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
            typed,
            stage: Stage::Enter,
            refusal: None,
            page: None,
            releases: Vec::new(),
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
        let offered = self.offered()?;
        let asset = offered.release.apps.get(self.chosen)?;
        Some(FollowSetup {
            page: self.page.clone()?,
            tag: offered.release.tag.clone(),
            date: offered.release.published.clone(),
            file_name: asset.name.clone(),
            sha256: asset.file.sha256,
            // A page with its app only in test versions is followed in them.
            use_tests: self.use_tests || self.tests_only(),
        })
    }

    /// The box's next step; `free_space` is the room on this computer, asked only before a download.
    pub fn update(&mut self, message: Message, free_space: impl Fn() -> Option<u64>) -> Action {
        match message {
            Message::Typed(typed) => {
                self.typed = typed;
                self.refusal = None;
            }
            Message::Next if self.stage == Stage::Enter => match page_from_link(&self.typed) {
                Some(page) => {
                    self.stage = Stage::Reading;
                    self.page = Some(page.clone());
                    return Action::Read(page);
                }
                None => self.refusal = Some(t!("github_refused_not_github").into()),
            },
            Message::Next if self.stage == Stage::Pick => return self.download(free_space),
            Message::Next => {}
            Message::Read(Ok(read)) => {
                self.page = read.moved_to.or(self.page.take());
                self.releases = read.list;
                return self.read(free_space);
            }
            Message::Read(Err(why)) => {
                self.stage = Stage::Enter;
                self.refusal = Some(refusal(&why));
            }
            Message::Chosen(i) => self.chosen = i,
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
            Message::Opened(Ok(app)) => match self.setup() {
                Some(setup) => return Action::Open(app, setup),
                None => return Action::Close,
            },
            Message::Opened(Err(why)) => {
                log::warn!("A download from GitHub didn't open as an app: {why}");
                self.stage = Stage::Pick;
                self.refusal = Some(t!("github_refused_not_an_app").into());
            }
            Message::Cancel => {
                self.going.store(false, Ordering::Relaxed);
                return Action::Close;
            }
        }
        Action::Nothing
    }

    /// The releases are in: refused, the files shown, or (one file and nothing to choose) the download started.
    fn read(&mut self, free_space: impl Fn() -> Option<u64>) -> Action {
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
            true => self.download(free_space),
            false => Action::Nothing,
        }
    }

    /// Starts the chosen file's download, if this computer has room for it and for unpacking it.
    fn download(&mut self, free_space: impl Fn() -> Option<u64>) -> Action {
        let Some(asset) = self.files().get(self.chosen).cloned() else {
            return Action::Nothing;
        };
        let needed = asset.file.size.saturating_mul(2);
        if free_space().is_some_and(|free| free < needed) {
            self.refusal = Some(t!("github_refused_no_room", size = mb(needed)).into());
            return Action::Nothing;
        }
        self.refusal = None;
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
        let labelled = |name, field| labelled(look, name, field).align_x(parts::start());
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
                    let line = reading(vec![
                        button(tick(look, self.use_tests))
                            .padding(0)
                            .style(move |_, s| style::bare(look, s))
                            .on_press(Message::UseTests(!self.use_tests))
                            .into(),
                        words(t!("github_box_use_tests"), appearance::TEXT, look.text).into(),
                    ]);
                    let line = at_start(line.spacing(9).align_y(Center));
                    body = body.push(Column::new().push(note).push(line).spacing(8));
                }
                let mut list = Column::new();
                for (i, file) in self.files().iter().enumerate() {
                    if i > 0 {
                        list = list.push(super::parts::line(look));
                    }
                    let on = i == self.chosen;
                    let entry = reading(vec![
                        radio(look, on).into(),
                        lined(words(file.name.clone(), appearance::TEXT, look.text)).into(),
                        words(mb(file.file.size), appearance::TEXT_HELP, look.dim).into(),
                    ])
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
                let offered = self.offered();
                let release = offered.as_ref().map(|o| self.release_line(o.release));
                top = top.push(said(release.unwrap_or_default()));
                let name = self.files().get(self.chosen).map(|f| f.name.clone());
                let going = column![
                    reading(vec![
                        lined(words(name.unwrap_or_default(), appearance::TEXT, look.text))
                            .font(INTER_MEDIUM)
                            .into(),
                        words(
                            t!("github_box_of", done = mb(*done), total = mb(*total)),
                            appearance::TEXT_HELP,
                            look.dim
                        )
                        .into(),
                    ])
                    .align_y(Center),
                    parts::progress(look, *done as f32 / (*total).max(1) as f32),
                ]
                .spacing(8);
                body = body.push(going);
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
    /// `noapp`, `pick`, `tests`, `newertest`, `downloading`.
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
                            sha256: [0; 32],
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
                b.typed = "https://example.com/my-app".into();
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

    const PLENTY: fn() -> Option<u64> = || Some(u64::MAX);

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
        let mut b = LinkBox::new(false, String::new());
        b.update(Message::Typed("https://example.com/x".into()), PLENTY);
        assert!(matches!(b.update(Message::Next, PLENTY), Action::Nothing));
        assert_eq!(
            b.refusal.as_deref(),
            Some(&*t!("github_refused_not_github"))
        );
        assert_eq!(b.stage, Stage::Enter);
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
            b.update(answer, || Some(50_000_000)),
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
        assert_eq!(setup.page.path(), "o/n");
        assert_eq!(
            (setup.tag.as_str(), setup.file_name.as_str()),
            ("3.3.0", "Provenance-3.3.0-tvOS.ipa")
        );
        assert_eq!(setup.sha256, [0xab; 32]);
        assert!(!setup.use_tests);
        b.update(Message::Opened(Err("not an app".into())), PLENTY);
        assert_eq!(b.stage, Stage::Pick);
        assert!(b.refusal.is_some());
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
