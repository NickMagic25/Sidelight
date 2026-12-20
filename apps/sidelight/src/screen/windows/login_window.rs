use iced::Alignment::Center;
use iced::widget::{Space, button, column, container, image, operation, row, sensor, text};
use iced::{Element, Fill, Padding, Task, padding, window};
use rust_i18n::t;
use sidelight_core::AnisetteConfiguration;
use sidelight_core::auth::anisette_data::AnisetteData;
use sidelight_core::auth::{Account, TwoFactorAction, TwoFactorMethod, TwoFactorRequest};
use sidelight_core::routes::Route;
use sidelight_store::{AccountStore, GsaAccount};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::appearance::{self, INTER_SEMIBOLD, LINE, Look, balance, style};
use crate::background::{Threads, run, task};
use crate::screen::code_entry::{self, DIGITS};
use crate::screen::parts::{help, labelled, text_field};
use crate::screen::plain_error::{said, sign_in_error};

/// The fields' ids, to put the typing in them.
pub const EMAIL: &str = "login-email";
pub const PASSWORD: &str = "login-password";
const CODE: &str = "login-code";
/// The heading's words fit this width: the window less its sides and the heading's own.
const HEAD_W: f32 = 400.0 - 2.0 * 24.0 - 2.0 * 12.0;
/// The window's height; it grows past this only to fit a long message.
const HEIGHT: f32 = 360.0 + appearance::TITLE_BAR;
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
    SignedIn(GsaAccount),
    Failed(String),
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
    error: Option<String>,
    /// A sign-in is under way (or a code being checked); Next and Verify wait.
    waiting: bool,
    /// Once Apple asks for a code.
    asked: Option<Asked>,
    /// To the sign-in under way, for the code step's answers.
    answer: Option<mpsc::Sender<Answer>>,
    height: f32,
    /// Anisette data fetched ahead (`fetch_ahead`).
    ready: Option<Result<AnisetteData, Route>>,
    asked_ahead: Option<Instant>,
    fetching: bool,
    /// Settings reset the anisette data while a fetch was out: what it brings is dropped.
    forgotten: bool,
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
            answer: None,
            height: HEIGHT,
            ready: None,
            asked_ahead: None,
            fetching: false,
            forgotten: false,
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
                self.waiting = false;
                self.password.clear();
                self.code.clear();
                self.error = error;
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
            Message::SignedIn(account) => {
                let file = crate::defaults::get_data_path().join("accounts.json");
                if let Ok(mut store) = AccountStore::load_sync(&Some(file)) {
                    let _ = store.accounts_add_sync(account);
                }
                return self.close();
            }
            // The sign-in has ended, so back to the first screen, where Next starts a new one
            Message::Failed(error) => {
                self.asked = None;
                self.waiting = false;
                self.code.clear();
                self.password.clear();
                self.error = Some(error);
                self.answer = None;
                // It may have reset the identity.
                self.ready = None;
                self.asked_ahead = None;
            }
            // Taller only while the words need it: the body, the two gaps, the buttons and the padding.
            Message::BodySized(body) => {
                let height = (TOP + body.height + 2.0 * 12.0 + appearance::MAIN_H + BOTTOM)
                    .ceil()
                    .max(HEIGHT);
                if height != self.height {
                    self.height = height;
                    return window::resize(self.id, iced::Size::new(400.0, height));
                }
            }
        }
        Task::none()
    }

    /// Starts signing in with the details typed, once both are there; the password stays until Apple answers.
    fn next(&mut self) -> Task<Message> {
        // Two presses in one turn of the window's events both send Next: only one sign-in.
        if self.waiting {
            return Task::none();
        }
        let email = self.email.trim().to_string();
        if email.is_empty() || self.password.is_empty() {
            self.error = Some(t!("login_required").to_string());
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

    /// While the details are typed, so Next goes straight to Apple: the active route only, not in tests or pictures.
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

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let (body, actions) = match &self.asked {
            Some(asked) => self.view_two_factor(look, asked),
            None => self.view_login(look),
        };
        let body = sensor(body)
            .on_show(Message::BodySized)
            .on_resize(Message::BodySized);
        let page = column![body, Space::new().height(Fill), actions].spacing(12);
        container(page)
            .padding(Padding::new(24.0).top(TOP).bottom(BOTTOM))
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

    fn error<'a>(look: Look, error: &Option<String>) -> Option<Element<'a, Message>> {
        error
            .as_ref()
            .map(|e| help(e.clone(), look.red).width(Fill).align_x(Center).into())
    }

    fn view_login(&self, look: Look) -> (Element<'_, Message>, Element<'_, Message>) {
        let field = |label: String,
                     id: &'static str,
                     hint: &str,
                     value: &str,
                     on_input: fn(String) -> Message| {
            let input = text_field(look, hint, value)
                .id(id)
                .secure(id == PASSWORD)
                .on_input_maybe((!self.waiting).then_some(on_input))
                .on_submit_maybe((!self.waiting).then_some(Message::Next));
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
        // Apple's limits, said once before the first sign-in step (docs/troubleshooting.md, "Apple ID and Apple's limits").
        let limits = help(t!("login_apple_limits"), look.dim)
            .width(Fill)
            .align_x(Center);
        body = body.push(limits);
        if let Some(error) = Self::error(look, &self.error) {
            body = body.push(error);
        }
        let go = match self.waiting {
            true => t!("login_loading"),
            false => t!("next"),
        };
        (
            body.into(),
            Self::actions(
                look,
                go.into(),
                (!self.waiting).then_some(Message::Next),
                Message::Cancel,
            ),
        )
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
        if let Some(error) = Self::error(look, &self.error) {
            body = body.push(error);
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
        let details = || Ok((email.clone(), password.clone()));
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
        let end = match Account::login(details, ask, anisette(), ready).await {
            Ok(session) => {
                match sidelight_store::account_from_session(email.clone(), session).await {
                    Ok(account) => Message::SignedIn(account),
                    Err(e) => Message::Failed(e.to_string()),
                }
            }
            Err(e) => Message::Failed(sign_in_error(&e)),
        };
        let _ = tell.unbounded_send(end);
    });
    told
}

fn anisette() -> AnisetteConfiguration {
    AnisetteConfiguration::default().set_configuration_path(crate::defaults::get_data_path())
}

/// Young enough to sign in with (`AHEAD`).
fn fresh(data: &AnisetteData) -> bool {
    data.age().is_some_and(|age| age < AHEAD)
}

#[cfg(test)]
mod tests {
    use super::{LoginWindow, Message};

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

    /// Apple's answer clears the password.
    #[test]
    fn password_cleared_when_apple_answers() {
        let ask = Message::AskCode {
            sms: false,
            phones: Vec::new(),
            error: None,
        };
        for answer in [ask, Message::Failed("refused".into())] {
            let (mut window, _) = LoginWindow::new();
            window.password = "made-up".into();
            window.waiting = true;
            let _ = window.update(answer);
            assert!(window.password.is_empty());
        }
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
