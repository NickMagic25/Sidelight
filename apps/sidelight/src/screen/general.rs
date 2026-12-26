//! The main page: the drop area for an app file, and the links under it.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use iced::futures::channel::mpsc;
use iced::widget::{
    Space, button, column, container, hover, mouse_area, responsive, row, stack, text,
};
use iced::{Center, Element, Fill, Task, mouse, padding};
use rust_i18n::t;
use sidelight_utils::{Error, Package};

use crate::appearance::{
    self, INTER, INTER_SEMIBOLD, Look, Symbol, balance, style, symbol, symbol_stroke,
};
use crate::background::{self, Threads};
use crate::picker::{self, Choose};
use crate::screen::github_link::{ROW_H, ROW_W, download_row};

pub(crate) const GITHUB_URL: &str = "https://github.com/second-light/Sidelight";
const DONATE_URL: &str = "https://ko-fi.com/secondlight";
const X_URL: &str = "https://x.com/SecondLight98";

/// Opens `page` in the browser. On Linux its opener is started apart (`start_apart`): xdg-open, on a desktop it
/// doesn't know (sway, i3), runs the browser itself and waits for it to close, which held the window still till then.
/// A notice says so if it can't (and this is false); the log never has the error's words, which hold the link (Tailscale's signs in).
pub(crate) fn open_page(page: impl AsRef<std::ffi::OsStr>) -> bool {
    let say = || crate::remote::notice(&t!("notice_browser_failed"));
    #[cfg(target_os = "linux")]
    let opened = sidelight_utils::start_apart(open::commands(page), say);
    #[cfg(not(target_os = "linux"))]
    let opened = open::that(page);
    if let Err(e) = opened {
        log::warn!("No browser opened a page: {:?}", e.kind());
        say();
        return false;
    }
    true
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
    /// The file being opened is still not open after a moment: the drop area says so.
    StillOpening(Going),
    /// The bytes of it copied so far, of all.
    Copied(Going, u64, u64),
    Read(Going, Result<Package, String>),
    /// Cancel, while a file is being opened.
    Stop,
    /// An app file read: the install page takes over (screen/mod.rs).
    Opened(Package),
    GitHub,
    FollowX,
    Support,
    /// Paste a link, Install SideStore: their boxes open (screen/mod.rs).
    PasteLink,
    InstallSideStore,
}

/// Whether an opening goes on: false once it is cancelled, or another file or page took its place.
type Going = Arc<AtomicBool>;

/// A file being opened, away from the window; dropping this stops it.
#[derive(Debug)]
struct Opening {
    name: String,
    /// The bytes copied so far, of all; nothing until the drop area shows it.
    shown: Option<(u64, u64)>,
    going: Going,
    /// The files let go with it, tried in turn while none opens.
    next: Vec<PathBuf>,
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.going.store(false, Relaxed);
    }
}

#[derive(Debug, Default)]
pub struct GeneralScreen {
    /// A file is held over the window: the drop area lights up.
    lit: bool,
    pointed: bool,
    /// Why the last file dropped or chosen wasn't opened.
    refusal: Option<String>,
    opening: Option<Opening>,
    /// Files were let go, and none held over the window since: more now are of the same drag.
    let_go: bool,
}

/// How long a file may take to open before the drop area says it is being opened.
const MOMENT: Duration = Duration::from_millis(300);

fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// `file` read as an app, or why it can't be opened. `going` hears the bytes copied, of all, and stops it by saying
/// false.
fn read_app(file: PathBuf, mut going: impl FnMut(u64, u64) -> bool) -> Result<Package, String> {
    let named = name_of(&file);
    let kind = file.extension().unwrap_or_default();
    if !KINDS.iter().any(|known| kind.eq_ignore_ascii_case(known)) {
        return Err(t!("drop_refused", file = named).into());
    }
    let size = std::fs::metadata(&file).map_or(0, |m| m.len());
    Package::new_told(file, |copied| going(copied, size)).map_err(|e| unopened(e, &named))
}

/// The drop area's words for a file named `named` that didn't open.
fn unopened(e: Error, named: &str) -> String {
    match e {
        Error::NoRoom(_) => super::plain_error::package_error(&e),
        Error::Io(why) => t!("file_unreadable", file = named, error = why).into(),
        _ => t!("drop_refused", file = named).into(),
    }
}

pub(super) async fn pick_file() -> Option<PathBuf> {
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
    /// Whether a file is being opened.
    pub fn opening(&self) -> bool {
        self.opening.is_some()
    }

    /// Opens the first of `files` that reads as an app, away from the window; if none does, the drop area says why
    /// of the last.
    fn open(&mut self, files: Vec<PathBuf>) -> Task<Message> {
        self.refusal = None;
        let mut files = files.into_iter();
        let Some(file) = files.next() else {
            return Task::none();
        };
        let going = Going::new(AtomicBool::new(true));
        let shown = self.opening.take().and_then(|before| before.shown);
        self.opening = Some(Opening {
            name: name_of(&file),
            shown: shown.map(|_| (0, 0)),
            going: going.clone(),
            next: files.collect(),
        });
        let (tell, told) = mpsc::unbounded();
        let still = going.clone();
        let _ = background::run(Threads::One, move || async move {
            let app = read_app(file, |copied, size| {
                let _ = tell.unbounded_send(Message::Copied(going.clone(), copied, size));
                going.load(Relaxed)
            });
            let _ = tell.unbounded_send(Message::Read(going, app));
        });
        let moment = background::task(
            Threads::One,
            || tokio::time::sleep(MOMENT),
            move |()| Message::StillOpening(still.clone()),
        );
        Task::batch([Task::run(told, |message| message), moment])
    }

    /// The opening `going` belongs to, unless it was stopped.
    fn goes_on(&mut self, going: &Going) -> Option<&mut Opening> {
        self.opening
            .as_mut()
            .filter(|opening| Arc::ptr_eq(&opening.going, going))
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Hovered(lit) => {
                self.lit = lit;
                self.let_go &= !lit;
                self.refusal = None;
                Task::none()
            }
            Message::Pointed(pointed) => {
                self.pointed = pointed;
                Task::none()
            }
            Message::Dropped(files) => {
                self.lit = false;
                // Everywhere but Wayland, files let go together come one at a time.
                let same_drag = std::mem::replace(&mut self.let_go, true);
                match &mut self.opening {
                    Some(opening) if same_drag => {
                        opening.next.extend(files);
                        Task::none()
                    }
                    _ => self.open(files),
                }
            }
            Message::Import => Task::perform(pick_file(), Message::Picked),
            Message::Picked(file) => self.open(file.into_iter().collect()),
            Message::StillOpening(going) => {
                if let Some(opening) = self.goes_on(&going) {
                    opening.shown.get_or_insert((0, 0));
                }
                Task::none()
            }
            Message::Copied(going, copied, size) => {
                if let Some(shown) = self.goes_on(&going).and_then(|o| o.shown.as_mut()) {
                    *shown = (copied, size);
                }
                Task::none()
            }
            Message::Read(going, app) => {
                let Some(opening) = self.goes_on(&going) else {
                    std::thread::spawn(move || drop(app)); // its work folder goes, away from the window
                    return Task::none();
                };
                let next = std::mem::take(&mut opening.next);
                if app.is_err() && !next.is_empty() {
                    return self.open(next);
                }
                self.opening = None;
                match app {
                    Ok(app) => return Task::done(Message::Opened(app)),
                    Err(why) => self.refusal = Some(why),
                }
                Task::none()
            }
            Message::Stop => {
                self.opening = None;
                Task::none()
            }
            Message::GitHub => {
                open_page(GITHUB_URL);
                Task::none()
            }
            Message::FollowX => {
                open_page(X_URL);
                Task::none()
            }
            Message::Support => {
                open_page(DONATE_URL);
                Task::none()
            }
            Message::Opened(_) | Message::PasteLink | Message::InstallSideStore => Task::none(),
        }
    }

    /// The drop area and the quiet links under it. `paste` false: a box is open, so its buttons are unseen.
    pub fn view(
        &self,
        look: Look,
        screen: f32,
        paste: bool,
        sidestore: bool,
    ) -> Element<'_, Message> {
        let words_h = WORDS_H + self.more_lines();
        let mut area = mouse_area(responsive(move |room| {
            // Nearer the middle, down to it, when there is little room.
            let lower = (room.height - words_h - 2.0 * CLEAR).clamp(0.0, LOWER);
            // With less still, the circle gives way, so nothing touches the border.
            let short = (words_h + 2.0 * TIGHT - room.height).clamp(0.0, GIVES);
            let words = container(self.words(look, WELL - short, paste, sidestore)).center(Fill);
            stack![
                appearance::drop_back(look, self.lit, screen),
                words.padding(padding::top(lower)),
            ]
            .into()
        }))
        .on_enter(Message::Pointed(true))
        .on_exit(Message::Pointed(false));
        if self.shown().is_none() {
            area = area
                .on_press(Message::Import)
                .interaction(mouse::Interaction::Pointer);
        }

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
                link(Symbol::XLogo, t!("follow_on_x").into(), Message::FollowX),
                link(Symbol::Heart, t!("support").into(), Message::Support),
            ]
            .spacing(24),
        )
        .center_x(Fill);

        column![area, foot].spacing(appearance::GAP).into()
    }

    /// The file being opened, its bytes copied and all of them, once that has taken a moment.
    fn shown(&self) -> Option<(&str, (u64, u64))> {
        let opening = self.opening.as_ref()?;
        Some((&opening.name, opening.shown?))
    }

    /// The last file's refusal, on as many lines as it needs, unless a file is held over the window.
    fn refused(&self) -> Option<String> {
        let why = self.refusal.as_deref().filter(|_| !self.lit)?;
        Some(balance(why, HELP_W, HELP, INTER))
    }

    /// The height a refusal's lines add, past the first.
    fn more_lines(&self) -> f32 {
        let lines = self.refused().map_or(1, |why| why.lines().count());
        (lines - 1) as f32 * HELP * appearance::LINE
    }

    /// The least height for the words and the links, and what the lines above leave free besides: half as much under a
    /// long refusal, so two lines of it hide none of theirs. The circle gives way for the first line only.
    pub(super) fn room(&self) -> (f32, f32) {
        let more = self.more_lines();
        let clear = if more > 0.0 { CLEAR } else { 2.0 * CLEAR };
        let gives = GIVES - 2.0 * TIGHT;
        (LEAST + more - gives, clear + gives)
    }

    /// The circle, words and buttons in the drop area.
    fn words(&self, look: Look, circle: f32, paste: bool, sidestore: bool) -> Element<'_, Message> {
        let lit = self.lit;
        let opening = self.shown().filter(|_| !lit);
        let filled = lit || (self.pointed && opening.is_none());
        let (title, help) = if lit {
            (t!("drop_let_go"), t!("drop_let_go_help"))
        } else {
            (t!("drop_here"), t!("drop_kinds"))
        };
        let (help, colour) = match self.refused() {
            Some(why) => (why, look.red),
            None => (help.into(), look.dim),
        };
        let help: Element<'_, Message> = match opening {
            // Copied at once, or not begun: only its name.
            Some((name, (0, _))) => {
                super::parts::centred(name.into(), HELP, appearance::LINE, look.dim, INTER).into()
            }
            Some((name, (copied, size))) => {
                container(download_row(look, name.into(), copied, size))
                    .width(ROW_W)
                    .into()
            }
            None => super::parts::centred(help, HELP, appearance::LINE, colour, INTER).into(),
        };
        let title = opening.map_or(title, |_| t!("drop_opening"));
        let paste = paste && opening.is_none();
        let first = match opening {
            Some(_) => cancel(look),
            None => shown(paste, paste_link(look)),
        };
        let second = match opening {
            // The bar takes its room from here, so the circle and words stay where they were.
            Some((_, (1.., _))) => Space::new().height(BUTTON_H - BAR).into(),
            _ => shown(paste && sidestore, install_sidestore(look)),
        };
        let well = container(symbol_stroke(
            Symbol::Import,
            35.0 * circle / WELL,
            1.6,
            if filled { look.on_accent } else { look.accent },
        ))
        .center(circle)
        .style(move |_| style::well(if filled { look.accent } else { look.well }));
        column![
            container(well).padding(padding::bottom(8)),
            text(title)
                .size(appearance::TEXT_DROP)
                .font(INTER_SEMIBOLD)
                .line_height(appearance::LINE),
            help,
            container(column![first, second].spacing(8).align_x(Center)).padding(padding::top(10)),
        ]
        .spacing(6)
        .align_x(Center)
        .into()
    }
}

const BUTTON_H: f32 = 34.0;
const WELL: f32 = 80.0;
/// The most the circle shrinks where there is too little room, and what is then kept clear above and below.
const GIVES: f32 = 40.0;
const TIGHT: f32 = 8.0;
/// How far under the middle the words sit, given `CLEAR` under them.
const LOWER: f32 = 24.0;
const CLEAR: f32 = 12.0;
const WORDS_H: f32 = (WELL + 8.0)
    + (appearance::TEXT_DROP + HELP) * appearance::LINE
    + (10.0 + 2.0 * BUTTON_H + 8.0)
    + 3.0 * 6.0;
/// The least height for the words and the links.
const LEAST: f32 = WORDS_H + appearance::GAP + 16.0;
/// A refused file's words, on as many lines as they need.
const HELP_W: f32 = 380.0;
/// The help's words, and a file's name before its bar.
const HELP: f32 = 14.0;
/// The height a file's bar adds.
const BAR: f32 = ROW_H - HELP * appearance::LINE;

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

fn cancel(look: Look) -> Element<'static, Message> {
    super::parts::sized_small(
        look,
        t!("cancel").into(),
        None,
        Some(Message::Stop),
        BUTTON_H,
        14.0,
    )
}

fn paste_link(look: Look) -> Element<'static, Message> {
    let label = t!("github_paste_link").to_string();
    drop_button(look, label, Symbol::Link, Message::PasteLink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::layout::Node;

    /// The window answers while an app is opened: here a file that gives nothing until something is written to it.
    #[cfg(unix)]
    #[test]
    fn a_slow_file_doesnt_hold_the_window() {
        let slow = std::env::temp_dir().join(format!("{}.ipa", uuid::Uuid::new_v4()));
        let made = std::process::Command::new("mkfifo").arg(&slow).status();
        assert!(made.unwrap().success());
        let (tx, answered) = std::sync::mpsc::channel();
        let file = slow.clone();
        std::thread::spawn(move || {
            let _ = GeneralScreen::default().update(Message::Dropped(vec![file]));
            let _ = tx.send(());
        });
        let answered = answered.recv_timeout(std::time::Duration::from_secs(5));
        drop(std::fs::OpenOptions::new().write(true).open(&slow)); // lets the reading end
        let _ = std::fs::remove_file(slow);
        assert!(answered.is_ok(), "the window waited for the file");
    }

    /// The circle and words keep their place from a file let go to its bar: all are in the middle of the room.
    #[test]
    fn the_words_keep_their_height_while_a_file_opens() {
        let height = |shown| {
            let mut page = GeneralScreen::default();
            page.opening = Some(Opening {
                name: "Game.ipa".into(),
                shown,
                going: Going::default(),
                next: Vec::new(),
            });
            let words = page.words(Look::DARK, WELL, true, true);
            laid(words, iced::Size::new(600.0, 600.0)).size().height
        };
        for shown in [(0, 0), (1, 2), (7_000_000, 5_000_000_000)] {
            let moved = height(Some(shown)) - height(None);
            assert!(moved.abs() < 0.01, "{shown:?}: {moved}");
        }
    }

    /// The window's own font, so lines break in a test where they do on screen.
    fn load_inter() {
        let mut system = iced::advanced::graphics::text::font_system()
            .write()
            .unwrap();
        system.load_font(include_bytes!("../appearance/InterVariable.ttf")[..].into());
    }

    fn laid<M>(mut view: Element<'_, M>, size: iced::Size) -> Node {
        use iced::advanced::{layout, renderer::Headless as _, widget::Tree};
        let new = iced::Renderer::new(INTER, 16.0.into(), Some("tiny-skia"));
        let renderer = iced::futures::executor::block_on(new).unwrap();
        let mut tree = Tree::new(&view);
        let limits = layout::Limits::new(iced::Size::ZERO, size);
        view.as_widget_mut().layout(&mut tree, &renderer, &limits)
    }

    /// Where the circle starts and the last button ends in a drop area laid out, from its top and to its foot.
    fn gaps(area: &Node) -> (f32, f32) {
        fn find(node: &Node, at: f32, is: fn(iced::Size) -> bool, found: &mut Vec<f32>) {
            for child in node.children() {
                let y = at + child.bounds().y;
                if is(child.size()) {
                    found.push(y);
                }
                find(child, y, is, found);
            }
        }
        let (mut wells, mut buttons) = (Vec::new(), Vec::new());
        // The symbol in the circle is square too, but smaller.
        let round = |size: iced::Size| size.width == size.height && size.width >= 38.0;
        find(area, 0.0, round, &mut wells);
        find(area, 0.0, |size| size.height == BUTTON_H, &mut buttons);
        let last = buttons.into_iter().fold(0.0, f32::max) + BUTTON_H;
        (wells[0], area.size().height - last)
    }

    /// Found on Windows: in the smallest window a Trust line and a refusal of three lines left too little room, and the
    /// circle and the last button touched the border. Every language, and a refusal longer than any of them.
    #[test]
    fn nothing_touches_the_border_in_the_smallest_window() {
        use super::super::{device_service::panel, remote, under_lines};
        load_inter();
        // Windows' page is the shorter one: its smallest window, less the row above, its gap and the margins.
        let zoom = appearance::zoom_for(appearance::smallest(), 1.0);
        let least = (appearance::LEAST - iced::Size::new(0.0, appearance::TITLE_BAR))
            * (appearance::SMALL / zoom);
        let above = 12.0 + appearance::GEAR + appearance::GAP;
        let size = iced::Size::new(
            least.width - 2.0 * appearance::MARGIN + appearance::GUTTER,
            least.height - above - appearance::MARGIN,
        );
        let mut wrong = Vec::new();
        for locale in rust_i18n::available_locales!() {
            let why = t!("phone_file_no_space", locale = locale, size = "2 TB");
            for refusal in [why.to_string(), format!("{why} {why}")] {
                for state in ["trust_waiting", "trust_refused"] {
                    let page = GeneralScreen {
                        refusal: Some(refusal.clone()),
                        ..Default::default()
                    };
                    let line = || {
                        let words = t!(state, locale = locale, phone = "iPhone 17").into();
                        let help = t!(format!("{state}_help"), locale = locale).into();
                        let (tone, rows) = (remote::Tone::Action, vec![(help, false)]);
                        let line = remote::status(Look::DARK, tone, words, rows, iced::Shrink);
                        super::super::parts::gutter(panel(Look::DARK, line))
                    };
                    let whole = laid(line(), size).size().height;
                    let view = page.view(Look::DARK, 1.0, true, true);
                    let view = super::super::parts::gutter(view.map(super::super::Message::Main));
                    let left = size.height - appearance::GAP;
                    let both = under_lines(Look::DARK, left, page.room(), vec![line()], view);
                    let both = laid(both, size);
                    let shown = both.children()[0].size().height;
                    let (top, foot) = gaps(&both.children()[1].children()[0].children()[0]);
                    // A refusal of two sentences may leave less than the line, which then scrolls.
                    let cut = shown < whole - 0.1 && refusal == why;
                    if top < 5.5 || foot < 5.5 || cut {
                        wrong.push(format!(
                            "{locale} {state}: {top:.1} {foot:.1}, line {shown:.1} of {whole:.1}"
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Found on Linux: two Trust lines leave 270 points, and a refusal's second line pushed the last button to the
    /// border. However many lines it takes, the page asks for room for them.
    #[test]
    fn a_refusal_of_several_lines_keeps_clear_of_the_border() {
        load_inter();
        let mut most = 0;
        for locale in rust_i18n::available_locales!() {
            let why = t!("phone_file_no_space", locale = locale, size = "800 MB");
            let long = format!("{why} {why}");
            for refusal in [why.to_string(), long] {
                let lines = balance(&refusal, HELP_W, HELP, INTER).lines().count();
                most = most.max(lines);
                let page = GeneralScreen {
                    refusal: Some(refusal),
                    ..Default::default()
                };
                let (least, clear) = page.room();
                let mut rooms = vec![least + clear - (LEAST - WORDS_H)];
                rooms.extend((lines == 2).then_some(270.0));
                for high in rooms {
                    let size = iced::Size::new(575.0, high + LEAST - WORDS_H);
                    let view = laid(page.view(Look::DARK, 1.0, true, true), size);
                    let (top, foot) = gaps(&view.children()[0]);
                    assert!(
                        top > 5.5 && foot > 5.5,
                        "{locale}, {lines} lines in {high}: {top}, {foot}"
                    );
                }
            }
        }
        assert!(most > 3, "{most}");
        // Two lines hide neither Trust line.
        let page = GeneralScreen {
            refusal: Some("There isn't enough free space on this computer for that app. It needs about 800 MB free.".into()),
            ..Default::default()
        };
        let (least, clear) = page.room();
        assert!(least + clear <= 270.0 + LEAST - WORDS_H);
        let (least, clear) = GeneralScreen::default().room();
        assert_eq!(least + clear, LEAST + 2.0 * CLEAR);
    }

    /// A full disk isn't a file that's no app.
    #[test]
    fn a_full_disk_is_told_as_no_room() {
        rust_i18n::set_locale("en");
        let words = unopened(Error::NoRoom(5_000_000_000), "Game.ipa");
        assert_eq!(words, t!("phone_file_no_space", size = "5.0 GB"));
    }

    /// The drop area's refusal after `name`, holding `bytes`, is dropped on it.
    fn refusal_of(name: &str, bytes: Option<&[u8]>) -> Option<String> {
        rust_i18n::set_locale("en");
        let folder = std::env::temp_dir().join(format!("drop-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        if let Some(bytes) = bytes {
            std::fs::write(&file, bytes).unwrap();
        }
        let read = read_app(file, |_, _| true);
        let _ = std::fs::remove_dir_all(folder);
        read.err()
    }

    /// A file still opening, and what its messages carry.
    fn opening() -> (GeneralScreen, Going) {
        let mut page = GeneralScreen::default();
        let _ = page.update(Message::Dropped(vec!["/no such folder/Game.ipa".into()]));
        let going = page.opening.as_ref().unwrap().going.clone();
        (page, going)
    }

    #[test]
    fn a_file_opening_is_shown_after_a_moment_and_refused_in_place() {
        let (mut page, going) = opening();
        let _ = page.update(Message::Copied(going.clone(), 1, 9));
        assert_eq!(page.shown(), None);
        let _ = page.update(Message::StillOpening(going.clone()));
        let _ = page.update(Message::Copied(going.clone(), 5, 9));
        assert_eq!(page.shown(), Some(("Game.ipa", (5, 9))));
        let _ = page.update(Message::Read(going, Err("no".into())));
        assert!(!page.opening());
        assert_eq!(page.refusal.as_deref(), Some("no"));
    }

    #[test]
    fn a_cancelled_file_stops_and_has_no_last_word() {
        let (mut page, going) = opening();
        let _ = page.update(Message::Stop);
        assert!(!going.load(Relaxed) && !page.opening());
        let _ = page.update(Message::Read(going, Err("no".into())));
        assert_eq!(page.refusal, None);
        // Another file in its place stops the first; so does leaving the page.
        let (mut page, first) = opening();
        let _ = page.update(Message::Hovered(true));
        let _ = page.update(Message::Dropped(vec!["/no such folder/Other.ipa".into()]));
        assert!(!first.load(Relaxed) && page.opening());
        let second = page.opening.as_ref().unwrap().going.clone();
        drop(page);
        assert!(!second.load(Relaxed));
    }

    /// Files let go at once come as one list under Wayland, and one at a time elsewhere.
    #[test]
    fn files_dropped_together_are_tried_in_turn() {
        let name = |page: &GeneralScreen| page.opening.as_ref().map(|o| o.name.clone());
        let going = |page: &GeneralScreen| page.opening.as_ref().unwrap().going.clone();
        for as_a_list in [true, false] {
            let dropped = || {
                let mut page = GeneralScreen::default();
                let _ = page.update(Message::Hovered(true));
                let files = ["Game.ipa", "notes.txt"].map(|f| Path::new("/no such folder").join(f));
                let events = match as_a_list {
                    true => vec![files.to_vec()],
                    false => files.map(|file| vec![file]).to_vec(),
                };
                for files in events {
                    let _ = page.update(Message::Dropped(files));
                }
                page
            };
            let mut page = dropped();
            assert_eq!(name(&page).as_deref(), Some("Game.ipa"), "{as_a_list}");
            let first = going(&page);
            assert!(first.load(Relaxed));
            let _ = page.update(Message::Read(first, Err("first".into())));
            assert_eq!(name(&page).as_deref(), Some("notes.txt"), "{as_a_list}");
            assert_eq!(page.refusal, None);
            let second = going(&page);
            let _ = page.update(Message::Read(second, Err("last".into())));
            assert!(!page.opening());
            assert_eq!(page.refusal.as_deref(), Some("last"));
            // Cancel stops them all.
            let mut page = dropped();
            let first = going(&page);
            let _ = page.update(Message::Stop);
            let _ = page.update(Message::Read(first, Err("first".into())));
            assert_eq!((name(&page), &page.refusal), (None, &None), "{as_a_list}");
        }
    }

    #[test]
    fn a_file_that_wont_open_is_refused_by_name() {
        let refused = |name: &str| Some(format!("{name} isn't an app Sidelight can open."));
        assert_eq!(refusal_of("Broken.ipa", Some(b"no")), refused("Broken.ipa"));
        assert_eq!(refusal_of("notes.txt", Some(b"no")), refused("notes.txt"));
        let gone = refusal_of("Gone.tipa", None).unwrap();
        assert!(gone.starts_with("Couldn't open Gone.tipa: "), "{gone}");
    }

    #[test]
    fn an_app_opens_whatever_the_case_of_its_ending() {
        let app = crate::phone_install::files::tests::tiny_ipa();
        assert_eq!(refusal_of("Tiny.IPA", Some(&app)), None);
    }

    #[test]
    fn a_refusal_goes_with_the_next_file() {
        let mut page = GeneralScreen {
            refusal: Some("no".into()),
            ..Default::default()
        };
        let _ = page.update(Message::Picked(None));
        assert_eq!(page.refusal, None);
        page.refusal = Some("no".into());
        let _ = page.update(Message::Hovered(true));
        assert_eq!(page.refusal, None);
    }
}
