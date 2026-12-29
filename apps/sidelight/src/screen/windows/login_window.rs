use iced::Alignment::Center;
use iced::widget::{button, column, container, image, operation, row, scrollable, sensor, text};
use iced::{Element, Fill, Padding, Task, padding, window};
use rust_i18n::t;
use sidelight_core::AnisetteConfiguration;
use sidelight_core::auth::anisette_data::AnisetteData;
use sidelight_core::auth::{Account, TwoFactorAction, TwoFactorMethod, TwoFactorRequest, tidied};
use sidelight_core::routes::Route;
use sidelight_store::{AccountStore, GsaAccount};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::appearance::{self, INTER_SEMIBOLD, LINE, Look, SCALE, balance, style};
use crate::background::{Threads, run, task};
use crate::screen::code_entry::{self, DIGITS};
use crate::screen::parts::{help, labelled, text_field};
use crate::screen::plain_error::{Refusal, after_sign_in_error, not_saved, said};
use crate::window_place::Room;

/// The fields' ids, to put the typing in them.
pub const EMAIL: &str = "login-email";
pub const PASSWORD: &str = "login-password";
const CODE: &str = "login-code";
const PAGE: &str = "login-page";
/// The heading's words fit this width: the window less its sides and the heading's own.
const HEAD_W: f32 = 400.0 - 2.0 * 24.0 - 2.0 * 12.0;
/// The window's height; it grows past this only to fit a long message.
const HEIGHT: f32 = 360.0 + appearance::TITLE_BAR;
/// Kept clear under the window, and what a Wayland desktop's panel and the window's title bar take, in the screen's
/// points.
const GAP: f32 = 6.0;
const PANEL: f32 = 60.0;
const FRAME: f32 = 32.0;
/// How often the screen is asked for, a tenth of a second apart.
const MOST_ASKS: u32 = 20;
/// The page's top and bottom padding.
const TOP: f32 = appearance::PAGE_TOP + 8.0;
const BOTTOM: f32 = 16.0;
/// Anisette data fetched ahead is used while younger than this, so it outlasts the steps up to the code (Apple's
/// headers are made again after a minute).
const AHEAD: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub enum Message {
    Email(String),
    Password(String),
    Next,
    /// Cancel, or the window closed: the sign-in, and any code step, end.
    Cancel,
    BodySized(iced::Size),
    /// The room round the window, which Wayland doesn't tell, and its screen's height in the page's points.
    Placed(Option<Room>, Option<f32>),
    /// Apple asks for a code: sent by text message (`sms`) or to a trusted device; `phones` a text can go to,
    /// each by its number and last two digits; `error` why a code was refused.
    AskCode {
        sms: bool,
        phones: Vec<(u32, String)>,
        error: Option<String>,
    },
    Code(String),
    Verify,
    /// A code sent by text to the phone with this number.
    TextCode(u32),
    /// Apple has refused this many new machine identities, and others are being tried.
    Searching(u32),
    /// The account, and the route to keep once it is saved.
    SignedIn(GsaAccount, Route),
    Failed(Refusal),
    /// Apple turns this version of Sidelight away: the main window looks for a newer one, then says `Failed`.
    TurnedAway,
    /// To the update box, in the main window.
    Update,
    /// Anisette data fetched while the details are typed, or the route that failed.
    Anisette(Result<AnisetteData, Route>),
}

/// The code step: how the code comes and the phones a text can go to.
struct Asked {
    sms: bool,
    phones: Vec<(u32, String)>,
}

/// What a sign-in's code step is answered with.
type Answer = Result<TwoFactorAction, String>;

pub struct LoginWindow {
    id: window::Id,
    email: String,
    password: String,
    code: String,
    /// Shown under the step's fields: why the details or the code weren't accepted.
    error: Option<Refusal>,
    /// A sign-in is under way (or a code being checked); Next and Verify wait.
    waiting: bool,
    /// Once Apple asks for a code.
    asked: Option<Asked>,
    /// The sign-in's `Searching`, while it lasts.
    searching: Option<u32>,
    /// To the sign-in under way, for the code step's answers.
    answer: Option<mpsc::Sender<Answer>>,
    height: f32,
    /// The height the page's words need; past `height` it scrolls.
    full: f32,
    /// Not yet put in place for its first page.
    opening: bool,
    /// How often the screen has been asked for in vain since the page last changed height.
    asks: u32,
    /// Anisette data fetched ahead (`fetch_ahead`).
    ready: Option<Result<AnisetteData, Route>>,
    asked_ahead: Option<Instant>,
    fetching: bool,
    /// Settings reset the anisette data while a fetch was out: what it brings is dropped.
    forgotten: bool,
    /// The sign-in's account is in the settings, so the window has done its job.
    saved: bool,
}

impl LoginWindow {
    pub fn new() -> (Self, Task<Message>) {
        // As the main window (on the Mac the page runs under the title bar), but a set size, and closing it closes it.
        let (id, opened) = window::open(window::Settings {
            size: iced::Size::new(400.0, HEIGHT),
            min_size: None,
            resizable: false,
            visible: true,
            exit_on_close_request: true,
            ..crate::defaults::main_window()
        });
        let window = Self {
            id,
            email: String::new(),
            password: String::new(),
            code: String::new(),
            error: None,
            waiting: false,
            asked: None,
            searching: None,
            answer: None,
            height: HEIGHT,
            full: HEIGHT,
            opening: true,
            asks: 0,
            ready: None,
            asked_ahead: None,
            fetching: false,
            forgotten: false,
            saved: false,
        };
        (window, opened.discard().chain(operation::focus(EMAIL)))
    }

    /// The window for signing in again as `email`: filled in, the password next.
    pub fn for_apple_id(email: String) -> (Self, Task<Message>) {
        let (mut window, opened) = Self::new();
        window.email = email;
        let ahead = window.fetch_ahead();
        (
            window,
            Task::batch([opened.chain(operation::focus(PASSWORD)), ahead]),
        )
    }

    pub fn signing_in(&self) -> bool {
        self.waiting || self.asked.is_some()
    }

    /// "Sign in again" while this window is open: that Apple ID is filled in, unless one is signing in.
    pub fn fill(&mut self, email: String) {
        if !self.signing_in() && email != self.email {
            self.email = email;
            self.password.clear();
            self.error = None;
        }
    }

    /// Test builds' board 18 while signing in (`SIDELIGHT_PREVIEW_BUSY`).
    pub fn preview_busy(&mut self) {
        self.waiting = true;
    }

    pub fn id(&self) -> window::Id {
        self.id
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Email(email) => {
                self.email = email;
                return self.fetch_ahead();
            }
            Message::Password(password) => {
                self.password = password;
                return self.fetch_ahead();
            }
            Message::Anisette(data) => {
                self.fetching = false;
                // A failure counts only for a Next waiting on it: a blip while typing mustn't change the route.
                let kept = data.is_ok() || self.waiting;
                self.ready = (!std::mem::take(&mut self.forgotten) && kept).then_some(data);
                // Next came while it was out.
                if self.waiting && self.answer.is_none() {
                    return self.start();
                }
            }
            Message::Next => return self.next(),
            Message::Cancel => return self.close(),
            Message::AskCode { sms, phones, error } => {
                self.asked = Some(Asked { sms, phones });
                self.searching = None;
                self.waiting = false;
                self.password.clear();
                self.code.clear();
                self.error = error.map(Refusal::Said);
                return operation::focus(CODE);
            }
            Message::Code(typed) => {
                self.code = code_entry::digits(&typed);
                self.error = None;
            }
            Message::Verify => {
                if self.code.len() == DIGITS && !self.waiting {
                    self.tell(TwoFactorAction::SubmitCode(self.code.clone()));
                    self.waiting = true;
                }
            }
            Message::TextCode(phone) => {
                self.tell(TwoFactorAction::SendSms(phone));
                self.error = None;
                self.waiting = true;
            }
            Message::Searching(refused) => self.searching = Some(refused),
            Message::SignedIn(account, route) => {
                let file = crate::defaults::get_data_path().join("accounts.json");
                return self.save(&file, account, &route);
            }
            // The sign-in has ended, so back to the first screen, where Next starts a new one
            Message::Failed(error) => {
                self.asked = None;
                self.searching = None;
                self.waiting = false;
                self.code.clear();
                self.password.clear();
                self.error = Some(error);
                self.answer = None;
                // It may have reset the identity.
                self.ready = None;
                self.asked_ahead = None;
            }
            Message::TurnedAway | Message::Update => {} // the main window's
            Message::BodySized(body) => {
                let full = page_height(body.height);
                if full != self.full {
                    self.full = full;
                    self.asks = 0;
                    return self.measure();
                }
            }
            Message::Placed(room, screen) => {
                if room.is_some() || screen.is_some() {
                    return self.keep_on_screen(room, screen);
                }
                // Wayland says which screen a new window is on only once it is drawn; one that never says keeps the page
                // scrolling
                self.asks += 1;
                if self.asks > MOST_ASKS {
                    return Task::none();
                }
                return crate::screen::preview::wait(100).chain(self.measure());
            }
        }
        Task::none()
    }

    /// Asks for the page's height. Wayland's desktops hold the window to its limits too, which a resize leaves as they
    /// were; the largest never goes under the smallest, which Wayland treats as an error.
    fn fit(&self, grows: bool) -> Task<Message> {
        let size = iced::Size::new(400.0, self.height);
        let resize = window::resize(self.id, size);
        if !cfg!(target_os = "linux") {
            return resize;
        }
        let least = window::set_min_size(self.id, Some(size));
        let most = window::set_max_size(self.id, Some(size));
        match grows {
            true => most.chain(least).chain(resize),
            false => least.chain(most).chain(resize),
        }
    }

    /// The window changed size. A Wayland desktop's answer to its first size can arrive after it grew and undo that,
    /// hiding the buttons: grown again.
    #[cfg(target_os = "linux")]
    pub fn resized(&self) -> Task<Message> {
        let wanted = iced::Size::new(400.0, self.height);
        let id = self.id;
        window::size(id).then(move |size| match too_short(size, wanted) {
            true => window::resize(id, wanted),
            false => Task::none(),
        })
    }

    fn measure(&self) -> Task<Message> {
        let id = self.id;
        crate::window_place::room(id).then(move |room| {
            window::monitor_size(id).map(move |screen| {
                crate::screen::preview::placed(room, screen.map(|screen| screen.height))
            })
        })
    }

    /// Makes the window as tall as its words need, moved up or stopped short to keep the buttons on the screen.
    fn keep_on_screen(&mut self, room: Option<Room>, screen: Option<f32>) -> Task<Message> {
        let opening = std::mem::replace(&mut self.opening, false);
        let (height, up) = fitted(opening, self.height, self.full, room, screen);
        let moved = match room {
            Some(room) if up > 0.0 => {
                window::move_to(self.id, room.corner - iced::Vector::new(0.0, up))
            }
            _ => Task::none(),
        };
        let was = std::mem::replace(&mut self.height, height);
        let resized = match height != was {
            true => self.fit(height > was),
            false => Task::none(),
        };
        // What went wrong is the last of the page.
        let shown = match self.error.is_some() {
            true => operation::snap_to_end(PAGE),
            false => operation::snap_to(PAGE, scrollable::RelativeOffset::START),
        };
        moved.chain(resized).chain(shown)
    }

    /// Whether the account was signed in and saved.
    pub fn saved(&self) -> bool {
        self.saved
    }

    /// Saves the new sign-in's account and closes; if it can't be saved, the window stays and says so.
    fn save(&mut self, file: &Path, account: GsaAccount, route: &Route) -> Task<Message> {
        match AccountStore::save_sign_in(file, account, route) {
            Ok(()) => {
                self.saved = true;
                self.close()
            }
            Err(e) => self.update(Message::Failed(Refusal::Said(not_saved(&e)))),
        }
    }

    /// Starts signing in with the details typed, once both are there; the password stays until Apple answers.
    fn next(&mut self) -> Task<Message> {
        // Two presses in one turn of the window's events both send Next: only one sign-in.
        if self.waiting {
            return Task::none();
        }
        if tidied(&self.email).is_empty() || self.password.is_empty() {
            self.error = Some(Refusal::Said(t!("login_required").to_string()));
            return Task::none();
        }
        self.waiting = true;
        self.asked = None;
        self.error = None;
        // Never two fetches at once: both could make an identity.
        if self.fetching {
            return Task::none();
        }
        self.start()
    }

    fn start(&mut self) -> Task<Message> {
        self.searching = None;
        let (answer, answers) = mpsc::channel();
        self.answer = Some(answer);
        let ready = self.ready.take().filter(|r| r.as_ref().map_or(true, fresh));
        let email = self.email.trim().to_string();
        Task::stream(sign_in(email, self.password.clone(), answers, ready))
    }

    /// Settings reset the anisette data.
    pub fn forget_ahead(&mut self) {
        self.ready = None;
        self.asked_ahead = None;
        self.forgotten = self.fetching;
    }

    /// While the details are typed, so Next goes straight to Apple: the first route only, not in tests or pictures.
    fn fetch_ahead(&mut self) -> Task<Message> {
        let recent = self.asked_ahead.is_some_and(|at| at.elapsed() < AHEAD);
        if recent || self.fetching || cfg!(test) || crate::screen::preview::board().is_some() {
            return Task::none();
        }
        self.asked_ahead = Some(Instant::now());
        self.fetching = true;
        let fetch = || async { AnisetteData::ahead(&anisette()).await };
        task(Threads::One, fetch, Message::Anisette)
    }

    /// The window closes; a sign-in waiting on the code step hears it has ended.
    fn close(&mut self) -> Task<Message> {
        self.answer = None;
        window::close(self.id)
    }

    fn tell(&self, action: TwoFactorAction) {
        if let Some(answer) = &self.answer {
            let _ = answer.send(Ok(action));
        }
    }

    /// `newer`: a newer Sidelight is out.
    pub fn view(&self, look: Look, newer: bool) -> Element<'_, Message> {
        let (body, actions) = match &self.asked {
            Some(asked) => self.view_two_factor(look, asked),
            None => self.view_login(look, newer),
        };
        let body = sized(body);
        // The sides are inside, where a field's ring and the handle have room
        let body = scrollable(container(body).padding(padding::horizontal(24)))
            .id(PAGE)
            .direction(scrollable::Direction::Vertical(style::scrollbar()))
            .style(move |_, status| style::scroll(look, status, 1.0, 1.0))
            .height(Fill);
        let page = column![body, container(actions).padding(padding::horizontal(24))].spacing(24);
        container(page)
            .padding(padding::top(TOP).bottom(BOTTOM))
            .width(Fill)
            .height(Fill)
            .style(move |_| container::Style {
                text_color: Some(look.text),
                background: Some(look.bg.into()),
                ..container::Style::default()
            })
            .into()
    }

    /// Sidelight's icon, the step's heading and its words, centred.
    fn head<'a>(look: Look, title: String, intro: String) -> Element<'a, Message> {
        static ICON: std::sync::LazyLock<image::Handle> = std::sync::LazyLock::new(|| {
            image::Handle::from_bytes(
                include_bytes!(
                    "../../../../../package/linux/icons/hicolor/128x128/apps/io.github.second-light.Sidelight.png"
                )
                .as_slice(),
            )
        });
        let intro = balance(&intro, HEAD_W, appearance::TEXT, appearance::INTER);
        container(
            column![
                container(image(ICON.clone()).width(52).height(52)).padding(padding::bottom(8)),
                text(title)
                    .size(appearance::TEXT_TITLE)
                    .font(INTER_SEMIBOLD)
                    .line_height(LINE),
                text(intro)
                    .size(appearance::TEXT)
                    .line_height(1.45)
                    .color(look.dim)
                    .align_x(Center),
            ]
            .spacing(4)
            .align_x(Center),
        )
        .padding(Padding::new(12.0).top(4.0).bottom(6.0))
        .center_x(Fill)
        .into()
    }

    /// Cancel and the step's own button across the window's foot.
    fn actions<'a>(
        look: Look,
        go: String,
        on_go: Option<Message>,
        on_cancel: Message,
    ) -> Element<'a, Message> {
        crate::screen::parts::choices(look, (t!("cancel").into(), Some(on_cancel)), (go, on_go))
    }

    fn error<'a>(&self, look: Look, newer: bool) -> Option<Element<'a, Message>> {
        let words = self.error.as_ref()?.words(newer);
        Some(help(words, look.red).width(Fill).align_x(Center).into())
    }

    /// The main button of the first step, and Return in its fields. Update once only that helps, until a password is typed for another try.
    fn go(&self, newer: bool) -> (String, Option<Message>) {
        let turned_away = matches!(self.error, Some(Refusal::TurnedAway { .. }));
        match self.waiting {
            true => (t!("login_loading").into(), None),
            false if turned_away && newer && self.password.is_empty() => {
                (t!("update_now").into(), Some(Message::Update))
            }
            false => (t!("next").into(), Some(Message::Next)),
        }
    }

    /// What's said while the sign-in tries new machine identities.
    fn searching(&self) -> Option<String> {
        let refused = self.searching.filter(|_| self.waiting)?;
        Some(t!("login_searching", count = refused).to_string())
    }

    fn view_login(&self, look: Look, newer: bool) -> (Element<'_, Message>, Element<'_, Message>) {
        let field = |label: String,
                     id: &'static str,
                     hint: &str,
                     value: &str,
                     on_input: fn(String) -> Message| {
            let input = text_field(look, hint, value)
                .id(id)
                .secure(id == PASSWORD)
                .on_input_maybe((!self.waiting).then_some(on_input))
                .on_submit_maybe(self.go(newer).1);
            // Faded while signing in; the focus is kept for another try.
            let input = match self.waiting {
                true => appearance::ringed(false, look, appearance::RADIUS, input),
                false => appearance::field_ring(look, input),
            };
            labelled(look, label, input)
        };
        let mut body = column![
            Self::head(
                look,
                t!("login_heading").into(),
                t!("login_only_set_to_fruit").into()
            ),
            field(
                t!("login_email").into(),
                EMAIL,
                "name@example.com",
                &self.email,
                Message::Email
            ),
            field(
                t!("login_password").into(),
                PASSWORD,
                "",
                &self.password,
                Message::Password
            ),
        ]
        .spacing(12);
        // Apple's limits, said once before the first sign-in step (docs/troubleshooting.md, "Apple ID and Apple's limits"),
        // unless the sign-in has something of its own to say
        let words = self
            .searching()
            .unwrap_or_else(|| t!("login_apple_limits").into());
        body = body.push(help(words, look.dim).width(Fill).align_x(Center));
        if let Some(error) = self.error(look, newer) {
            body = body.push(error);
        }
        let (go, on_go) = self.go(newer);
        let actions = Self::actions(look, go, on_go, Message::Cancel);
        (body.into(), actions)
    }

    fn view_two_factor(
        &self,
        look: Look,
        asked: &Asked,
    ) -> (Element<'_, Message>, Element<'_, Message>) {
        let description = match asked.sms {
            true => t!("login_two_fa_sms_desc"),
            false => t!("login_two_fa_desc"),
        };
        let mut body = column![
            Self::head(look, t!("login_two_fa").into(), description.into()),
            container(code_entry::view(
                look,
                &self.code,
                CODE,
                Message::Code,
                (!self.waiting).then_some(Message::Verify),
            ))
            .padding(padding::top(14).bottom(6)),
        ]
        .spacing(12);
        if let Some(error) = self.error(look, false) {
            body = body.push(error);
        }
        if let Some(words) = self.searching() {
            body = body.push(help(words, look.dim).width(Fill).align_x(Center));
        }

        if !asked.phones.is_empty() {
            let mut phones = row![help(t!("login_no_code"), look.dim)]
                .spacing(10)
                .align_y(Center);
            for (id, last_two) in &asked.phones {
                // The phone's last two digits after two dots, when Apple gives them.
                let label = match last_two.as_str() {
                    "" => t!("login_send_sms").to_string(),
                    digits => format!("{} \u{2022}\u{2022}{digits}", t!("login_send_sms")),
                };
                phones = phones.push(
                    button(container(text(label).size(12.5)).center_y(Fill))
                        .height(appearance::SMALL_H)
                        .padding([0, 12])
                        .style(move |_, status| style::small(look, status))
                        .on_press_maybe((!self.waiting).then_some(Message::TextCode(*id))),
                );
            }
            // One phone sits beside the words; more go on to further lines rather than off the window's edge.
            body = body
                .push(container(phones.wrap().vertical_spacing(8).align_x(Center)).center_x(Fill));
        }

        let go = match self.waiting {
            true => t!("login_verifying"),
            false => t!("login_verify"),
        };
        let ready = self.code.len() == DIGITS && !self.waiting;
        (
            body.into(),
            Self::actions(
                look,
                go.into(),
                ready.then_some(Message::Verify),
                Message::Cancel,
            ),
        )
    }
}

/// Under the height asked for by more than rounding to whole pixels.
#[cfg(target_os = "linux")]
fn too_short(size: iced::Size, wanted: iced::Size) -> bool {
    size.height < wanted.height - 1.0
}

/// Signs in on a thread of its own. Apple's request for a code comes back as AskCode, and the code step's answers
/// reach it through `answers`; it ends with SignedIn or Failed.
fn sign_in(
    email: String,
    password: String,
    answers: mpsc::Receiver<Answer>,
    ready: Option<Result<AnisetteData, Route>>,
) -> impl futures::Stream<Item = Message> {
    let (tell, told) = futures::channel::mpsc::unbounded();
    let _ = run(Threads::One, move || async move {
        let details = || match closed(&answers) {
            true => Err("cancelled".to_string()),
            false => Ok((email.clone(), password.clone())),
        };
        let ask = |request: TwoFactorRequest| {
            let phones = request
                .trusted_phone_numbers
                .iter()
                .map(|phone| (phone.id, phone.last_two_digits.clone()))
                .collect();
            let sms = request.method == TwoFactorMethod::Sms;
            let error = request.error.as_ref().map(said);
            let _ = tell.unbounded_send(Message::AskCode { sms, phones, error });
            // The window closed: no answer is coming.
            answers
                .recv()
                .unwrap_or_else(|_| Err("Two-factor authentication cancelled".to_string()))
        };
        let accounts = crate::defaults::get_data_path().join("accounts.json");
        let saved = AccountStore::accounts_saved(&accounts);
        let searching = |refused| {
            let _ = tell.unbounded_send(Message::Searching(refused));
        };
        let end = match Account::login(details, ask, anisette(), ready, saved, searching).await {
            Ok(session) => {
                match sidelight_store::account_from_session(email.clone(), session).await {
                    Ok((account, route)) => Message::SignedIn(account, route),
                    Err(e) => Message::Failed(Refusal::Said(after_sign_in_error(&e))),
                }
            }
            Err(e) if e.turned_away() => Message::TurnedAway,
            Err(e) => Message::Failed(Refusal::of(&e)),
        };
        let _ = tell.unbounded_send(end);
    });
    told
}

/// The window closed, which drops the answers' other end (no answer waits when this is asked).
fn closed(answers: &mpsc::Receiver<Answer>) -> bool {
    matches!(answers.try_recv(), Err(mpsc::TryRecvError::Disconnected))
}

fn anisette() -> AnisetteConfiguration {
    AnisetteConfiguration::default().set_configuration_path(crate::defaults::get_data_path())
}

/// Young enough to sign in with (`AHEAD`).
fn fresh(data: &AnisetteData) -> bool {
    data.age().is_some_and(|age| age < AHEAD)
}

/// Tells of every size the page's words take, however far they are scrolled.
fn sized<'a, R: iced::advanced::Renderer + 'a>(
    body: impl Into<Element<'a, Message, iced::Theme, R>>,
) -> Element<'a, Message, iced::Theme, R> {
    sensor(body)
        .anticipate(f32::INFINITY)
        .on_show(Message::BodySized)
        .on_resize(Message::BodySized)
        .into()
}

/// The words, gaps, buttons and padding, and half of the whole pixel or point a window is rounded to.
fn page_height(body: f32) -> f32 {
    let page = (TOP + body + 2.0 * 12.0 + appearance::MAIN_H + BOTTOM).ceil();
    page.max(HEIGHT) + 0.5 / SCALE
}

/// For a page `was` high now and needing `full`: the window's height, and how far up it has to go.
fn fitted(
    opening: bool,
    was: f32,
    full: f32,
    room: Option<Room>,
    screen: Option<f32>,
) -> (f32, f32) {
    match (room, screen) {
        // Only a window that grows is moved: up by half as it opens, staying in the middle; later, only off the foot
        (Some(room), _) if full > was => {
            let grown = (full - was) * SCALE;
            let past = grown - (room.below - GAP);
            let least = if opening { grown / 2.0 } else { 0.0 };
            let up = past.max(least).clamp(0.0, room.above.max(0.0));
            let short = (past - up).max(0.0) / SCALE;
            ((full - short).max(HEIGHT), up)
        }
        (Some(_), _) => (full, 0.0),
        // Opened in the middle of what a panel at the foot leaves, and grown downwards
        (None, Some(screen)) => {
            let free = screen * SCALE - PANEL - FRAME;
            (full.min((free / SCALE + HEIGHT) / 2.0).max(HEIGHT), 0.0)
        }
        // Not known yet: the page scrolls above the buttons
        (None, None) => (was, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BOTTOM, FRAME, GAP, GsaAccount, HEIGHT, LoginWindow, Message, PANEL, Refusal, Room, SCALE,
        TOP, fitted, page_height,
    };

    fn room(above: f32, below: f32) -> Option<Room> {
        let corner = iced::Point::new(100.0, 100.0);
        Some(Room {
            corner,
            above,
            below,
        })
    }

    /// The longest message, wherever the window stands on its own screen and however big the Dock or taskbar.
    #[test]
    fn the_buttons_stay_on_a_short_screen() {
        const LONG: f32 = 560.0;
        let was = 398.0;
        for work in [500.0, 574.0, 640.0, 728.0, 797.0, 1040.0] {
            let free = work - FRAME - was * SCALE;
            for above in [0.0, free / 2.0, free - GAP, free + 80.0] {
                let below = free - above;
                let (height, up) = fitted(false, was, LONG, room(above, below), None);
                assert!((0.0..=above).contains(&up), "{work}, {above}: up {up}");
                assert!((HEIGHT..=LONG).contains(&height));
                let left = below + up - (height - was) * SCALE;
                assert!(left >= GAP - 0.5, "{work}, {above}: {left} left under it");
            }
        }
        // Under Wayland: opened in the middle of what the panel leaves
        for screen in [576.0, 768.0, 800.0, 1080.0] {
            let (height, up) = fitted(false, was, LONG, None, Some(screen / SCALE));
            let top = (screen - PANEL - HEIGHT * SCALE - FRAME) / 2.0;
            assert_eq!(up, 0.0);
            let foot = top + FRAME + height * SCALE;
            assert!(height == HEIGHT || foot <= screen - PANEL + 0.5);
        }
    }

    /// How many were refused shows only while the sign-in is looking: not on the code step, nor beside an error.
    #[test]
    fn it_says_it_is_still_trying_until_apple_answers() {
        let ends = [
            Message::AskCode {
                sms: false,
                phones: vec![],
                error: None,
            },
            Message::Failed(Refusal::Said("No.".into())),
        ];
        for end in ends {
            let (mut window, _) = LoginWindow::new();
            window.preview_busy();
            assert_eq!(window.searching(), None);
            let _ = window.update(Message::Searching(12));
            assert!(window.searching().unwrap().contains("12"));
            let _ = window.update(end);
            window.preview_busy(); // the code typed, or Next again
            assert_eq!(window.searching(), None);
        }
    }

    #[test]
    fn a_new_window_grows_from_its_middle() {
        let grown = 42.0 * SCALE;
        let full = HEIGHT + 42.0;
        assert_eq!(
            fitted(true, HEIGHT, full, room(300.0, 300.0), None),
            (full, grown / 2.0)
        );
        // A message later on makes it longer at its foot only.
        assert_eq!(
            fitted(false, full, full + 42.0, room(300.0, 300.0), None),
            (full + 42.0, 0.0)
        );
    }

    /// An error after the window has opened, whether its first page fitted or the screen was too short for it.
    #[test]
    fn a_first_error_never_moves_the_window_from_where_it_was_put() {
        for (above, below) in [(300.0, 300.0), (0.0, 0.0)] {
            let (mut window, _) = LoginWindow::new();
            let _ = window.update(Message::BodySized(iced::Size::new(400.0, 200.0)));
            let _ = window.update(Message::Placed(room(above, below), None));
            let full = window.height + 42.0;
            let (_, up) = fitted(
                window.opening,
                window.height,
                full,
                room(300.0, 300.0),
                None,
            );
            assert_eq!(up, 0.0, "opened with {below} below");
        }
    }

    #[test]
    fn a_shorter_message_leaves_the_window_where_it_was_put() {
        // Parked at the foot of the screen, or past it
        for below in [10.0, 0.0, -80.0] {
            for full in [420.0, 555.0, 560.0] {
                assert_eq!(
                    fitted(false, 560.0, full, room(300.0, below), None),
                    (full, 0.0)
                );
            }
        }
    }

    /// Rounded to whole pixels, never less than the words need.
    #[test]
    fn the_words_fit_in_whole_pixels() {
        for body in (0..400).map(|tenths| 300.0 + tenths as f32 / 10.0) {
            let needed = (TOP + body + 2.0 * 12.0 + crate::appearance::MAIN_H + BOTTOM).ceil();
            let needed = needed.max(HEIGHT);
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                let pixels = SCALE * scale;
                let given = (page_height(body) * pixels).round() / pixels;
                assert!(given >= needed, "{body} at {scale}: {given} for {needed}");
            }
        }
    }

    /// Scrolled so that neither end of the page shows.
    #[cfg(debug_assertions)] // iced's headless renderer `()` exists only in debug builds
    #[test]
    fn a_new_size_is_told_while_scrolled() {
        use iced::advanced::{Layout, Shell, clipboard, layout, mouse, widget::Tree};
        use iced::{Rectangle, Size, widget::space};
        let mut tree: Option<Tree> = None;
        let mut sizes = |height: f32, scrolled: f32| {
            let page = space().width(350).height(height);
            let mut page: iced::Element<'_, Message, iced::Theme, ()> = super::sized(page);
            let tree = tree.get_or_insert_with(|| Tree::new(&page));
            tree.diff(&page);
            let room = layout::Limits::new(Size::ZERO, Size::new(350.0, f32::INFINITY));
            let node = page.as_widget_mut().layout(tree, &(), &room);
            let mut told = Vec::new();
            page.as_widget_mut().update(
                tree,
                &iced::Event::Window(iced::window::Event::RedrawRequested(
                    std::time::Instant::now(),
                )),
                Layout::new(&node),
                mouse::Cursor::Unavailable,
                &(),
                &mut clipboard::Null,
                &mut Shell::new(&mut told),
                &Rectangle::new(iced::Point::new(0.0, scrolled), Size::new(350.0, 200.0)),
            );
            let size = |message: &Message| match message {
                Message::BodySized(size) => size.height,
                other => panic!("{other:?}"),
            };
            told.iter().map(size).collect::<Vec<_>>()
        };
        assert_eq!(sizes(500.0, 0.0), [500.0]);
        assert_eq!(sizes(600.0, 100.0), [600.0]);
    }

    #[test]
    fn a_roomy_screen_changes_nothing() {
        assert_eq!(
            fitted(false, 398.0, 560.0, room(400.0, 400.0), None),
            (560.0, 0.0)
        );
        let screen = |height: f32| Some(height / SCALE);
        assert_eq!(
            fitted(false, 398.0, 560.0, None, screen(1440.0)),
            (560.0, 0.0)
        );
        // As measured under KDE at 1280 x 800: English fits whole
        assert_eq!(fitted(false, 398.0, 462.0, None, screen(800.0)).0, 462.0);
    }

    /// Not known at first under Wayland: no taller than it opened, buttons and all, until it is.
    #[test]
    fn an_unknown_screen_is_asked_for_again() {
        let (mut window, _) = LoginWindow::new();
        let _ = window.update(Message::BodySized(iced::Size::new(400.0, 400.0)));
        assert!(window.update(Message::Placed(None, None)).units() > 0);
        assert_eq!(window.height, HEIGHT);
        let _ = window.update(Message::Placed(None, Some(1000.0)));
        assert_eq!(window.height, window.full);
        assert!(window.full > HEIGHT);
    }

    /// Not for ever: after two seconds only a new message asks again.
    #[test]
    fn a_screen_never_told_is_left_alone() {
        let (mut window, _) = LoginWindow::new();
        let _ = window.update(Message::BodySized(iced::Size::new(400.0, 400.0)));
        let asked = |window: &mut LoginWindow| {
            let asks = (0..100).map(|_| window.update(Message::Placed(None, None)).units());
            asks.take_while(|units| *units > 0).count()
        };
        assert_eq!(asked(&mut window), 20);
        let _ = window.update(Message::BodySized(iced::Size::new(400.0, 440.0)));
        assert_eq!(asked(&mut window), 20);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_window_cut_short_grows_again() {
        let size = |height| iced::Size::new(400.0, height);
        assert!(super::too_short(size(360.0), size(398.0)));
        assert!(!super::too_short(size(397.4), size(398.0)));
        assert!(!super::too_short(size(700.0), size(398.0))); // maximised by the desktop
    }

    /// Nothing but characters that don't show is no address at all.
    #[test]
    fn an_address_that_cant_be_seen_is_asked_for() {
        let (mut window, _) = LoginWindow::new();
        (window.email, window.password) = (" \u{200b}".into(), "made-up".into());
        let _ = window.update(Message::Next);
        assert!(window.error.is_some() && !window.waiting);
    }

    #[test]
    fn next_while_signing_in_does_nothing() {
        let (mut window, _) = LoginWindow::new();
        (window.email, window.password) = ("name@example.com".into(), "made-up".into());
        window.waiting = true;
        let _ = window.update(Message::Next);
        assert!(window.answer.is_none());
        assert_eq!(window.password, "made-up");
    }

    #[test]
    fn next_waits_for_the_early_fetch() {
        let (mut window, _) = LoginWindow::new();
        (window.email, window.password) = ("name@example.com".into(), "made-up".into());
        window.fetching = true;
        let _ = window.update(Message::Next);
        assert!(window.waiting && window.answer.is_none());
    }

    /// Cancel during the password step: no further try goes to Apple.
    #[test]
    fn cancel_reaches_the_password_step() {
        let mut login = LoginWindow::for_apple_id("name@example.com".into()).0;
        login.password = "made-up password".into();
        let (answer, answers) = super::mpsc::channel();
        login.answer = Some(answer);
        assert!(!super::closed(&answers));
        let _ = login.close();
        assert!(super::closed(&answers));
    }

    /// Apple's answer clears the password.
    #[test]
    fn password_cleared_when_apple_answers() {
        let ask = Message::AskCode {
            sms: false,
            phones: Vec::new(),
            error: None,
        };
        for answer in [ask, Message::Failed(Refusal::EnteredWrong(-20970))] {
            let (mut window, _) = LoginWindow::new();
            window.password = "made-up".into();
            window.waiting = true;
            let _ = window.update(answer);
            assert!(window.password.is_empty());
        }
    }

    /// Update only where nothing else helps, and never in the way of another try.
    #[test]
    fn update_takes_nexts_place_when_apple_turns_this_version_away() {
        let (mut window, _) = LoginWindow::new();
        let away = Refusal::TurnedAway { told: true };
        let pressed = |window: &LoginWindow, newer| window.go(newer).1;
        for (why, newer, update) in [
            (away.clone(), true, true),
            (away.clone(), false, false),
            (Refusal::EnteredWrong(-22406), true, false),
        ] {
            let _ = window.update(Message::Failed(why));
            let go = pressed(&window, newer);
            assert_eq!(matches!(go, Some(Message::Update)), update);
            assert_eq!(matches!(go, Some(Message::Next)), !update);
        }
        let _ = window.update(Message::Failed(away));
        let _ = window.update(Message::Password("made-up".into()));
        assert!(matches!(pressed(&window, true), Some(Message::Next)));
        window.waiting = true;
        assert!(pressed(&window, true).is_none());
    }

    /// Issue 87: an account that couldn't be saved closed the window as if all was well.
    #[test]
    fn an_account_that_cannot_be_saved_keeps_the_window_open() {
        let dir = std::env::temp_dir().join(format!("sidelight-login-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let text = |s: &str| s.to_string();
        let account = GsaAccount::new(
            text("name@example.com"),
            text("Test"),
            text("made-up-id"),
            text("made-up-token"),
            String::new(),
        );
        let (mut window, _) = LoginWindow::new();
        window.waiting = true;
        std::fs::write(&file, "not the settings").unwrap();
        let route = sidelight_core::routes::Routes::default().active();
        let _ = window.save(&file, account.clone(), &route);
        assert!(!window.saved() && !window.waiting && window.error.is_some());
        std::fs::remove_file(&file).unwrap();
        let _ = window.save(&file, account, &route);
        assert!(window.saved() && file.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// iced's headless renderer `()` exists only in debug builds, so release test runs leave this out.
    #[cfg(debug_assertions)]
    mod typing {
        use super::super::{CODE, LoginWindow, Message};
        use iced::advanced::widget::Tree;
        use iced::advanced::{Clipboard, Layout, Shell, clipboard, layout, mouse};
        use iced::keyboard::{self, Key, Location, Modifiers, key};
        use iced::{Event, Point, Rectangle, Size};

        struct Pasted;
        impl Clipboard for Pasted {
            fn read(&self, _: clipboard::Kind) -> Option<String> {
                Some("123 456".into())
            }
            fn write(&mut self, _: clipboard::Kind, _: String) {}
        }

        fn press(key: Key, modifiers: Modifiers, text: Option<&str>) -> Event {
            Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: Location::Standard,
                modifiers,
                text: text.map(Into::into),
                repeat: false,
            })
        }

        /// The code step's own field, sent `events` as a window would, each change handed to the sign-in window.
        fn typed(events: &[Event]) -> String {
            let (mut window, _) = LoginWindow::new();
            let mut tree: Option<Tree> = None;
            let bounds = Size::new(256.0, 40.0);
            for event in events {
                let mut field: iced::Element<'_, Message, iced::Theme, ()> =
                    crate::screen::code_entry::field(
                        &window.code,
                        CODE,
                        Message::Code,
                        Some(Message::Verify),
                    )
                    .into();
                let tree = tree.get_or_insert_with(|| Tree::new(&field));
                tree.diff(&field);
                let node = field.as_widget_mut().layout(
                    tree,
                    &(),
                    &layout::Limits::new(Size::ZERO, bounds),
                );
                let mut messages = Vec::new();
                field.as_widget_mut().update(
                    tree,
                    event,
                    Layout::new(&node),
                    mouse::Cursor::Available(Point::new(10.0, 10.0)),
                    &(),
                    &mut Pasted,
                    &mut Shell::new(&mut messages),
                    &Rectangle::with_size(bounds),
                );
                drop(field);
                for message in messages {
                    let _ = window.update(message);
                }
            }
            window.code
        }

        #[test]
        fn code_field_types_pastes_and_deletes() {
            let click = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
            let key = |c: &str| press(Key::Character(c.into()), Modifiers::default(), Some(c));
            let back = press(
                Key::Named(key::Named::Backspace),
                Modifiers::default(),
                None,
            );
            // As a window sends it: Command held, V, then Command let go.
            let held = |m: Modifiers| Event::Keyboard(keyboard::Event::ModifiersChanged(m));
            let paste = [
                click.clone(),
                held(Modifiers::COMMAND),
                press(Key::Character("v".into()), Modifiers::COMMAND, None),
                held(Modifiers::default()),
            ];
            let typing = [click, key("4"), key("8"), key("a"), key("1"), key("2")];
            assert_eq!(typed(&typing), "4812");
            assert_eq!(typed(&[&typing[..], &[back.clone()]].concat()), "481");
            assert_eq!(typed(&paste), "123456");
            assert_eq!(typed(&[&paste[..], &[back.clone()]].concat()), "12345");
            assert_eq!(
                typed(&[&paste[..], &[back, key("6"), key("7")]].concat()),
                "123456"
            );
        }
    }
}
