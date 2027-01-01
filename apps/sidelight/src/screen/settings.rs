//! Settings: the Apple IDs, General, Refresh from anywhere, Home server, This device, Pairing files
//! and Troubleshooting, in one page that scrolls.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use super::enrollment;
use super::guide::Guide;
use super::parts::{
    group, headed, in_group, item_then_remove, line, lined, menu, menu_row, middle, page_list,
    select, setting, setting_with, small, words,
};
use super::remote::RemoteSection;
use super::utilities::{self, UtilitiesScreen};
use super::wifi::Wifi;
use super::{sign_in_copy, tv_sync};
use crate::appearance::{
    self, Align, HACK, INTER_SEMIBOLD, Look, MENU_GAP_NEAR, Symbol, popover, radio, ringed, style,
    switch, switch_unavailable, symbol, symbol_stroke,
};
use crate::remote::{PhoneState, Snapshot};
use iced::Alignment::Center;
use iced::Length::{Fill, Shrink};
use iced::widget::{Column, button, column, container, row, scrollable, text};
use iced::{Color, Element, Task, border, padding};
use rust_i18n::t;
use sidelight_store::AccountStore;
use sidelight_utils::Device;
use sidelight_utils::own_certificate::OwnCertificate;

/// The Settings page's scroll area (the preview scrolls it to the end).
pub const SCROLL: &str = "settings";
const ACCOUNT_MENU_W: f32 = 190.0;
const LANGUAGE_W: f32 = 150.0;
/// The language menu scrolls past this many rows.
const LANGUAGE_ROWS: f32 = 8.0;

/// One of an Apple ID's teams, as the team picker lists it: its name, and its ID beside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    pub name: String,
    pub id: String,
}
/// The menu open on the page: an Apple ID's (by its place in the list), the team picker's or the language's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Account(usize),
    /// A certificate's, by its place in the list.
    Certificate(usize),
    Team,
    Language,
}

#[derive(Debug, Clone)]
pub enum Message {
    Menu(Option<Menu>),
    // The Apple IDs, each by its place in the list (`email_at`).
    ShowLogin,
    /// Sign in again as this Apple ID, whose sign-in Apple has ended.
    AppleIdAgain(String),
    SelectAccount(usize),
    ExportP12(usize),
    RemoveAccount(usize),
    // An Apple ID's teams, by its email; the team by its ID.
    FetchTeams(String),
    TeamsLoaded(String, Vec<Team>),
    TeamsFailed(String),
    SelectTeam(String, String),
    /// Your own certificates (screen/certificates.rs).
    Certificates(super::certificates::Message),
    // General
    ToggleAutoStart(bool),
    /// Show in Menu Bar (Show in System Tray), and the Quit button beside it while it is off.
    ToggleIcon(bool),
    Quit,
    ToggleUpdates(bool),
    ToggleReminder(bool),
    SelectLocale(Option<String>),
    // This device, Pairing files, Troubleshooting
    Device(utilities::Message),
    CopyUdid,
    /// Apps and Profiles, for this device.
    OpenApps,
    /// Forget This Apple TV.
    Forget,
    ResetAnisetteData,
    // Refresh from anywhere (screen/remote.rs)
    ToggleRemote(bool),
    PollRemote,
    RemoteStatus(Snapshot),
    OpenLoginLink,
    CopyLoginLink,
    SignInAgain,
    SignOutTailscale,
    SignedOut(Result<(), String>),
    CheckNow,
    PhonesChecked(Vec<(String, PhoneState)>),
    EditName(String, String),
    TypedName(String, String),
    ToggleRemindOnPhone(bool),
    TogglePhoneInstall(bool),
    /// Show me how: its box, or none to close it.
    Guide(Option<Guide>),
    OpenGuide(Guide),
    Enrollment(enrollment::Message),
    TvSync(tv_sync::Message),
    SignInCopy(sign_in_copy::Message),
}

/// A home server is optional. Opening Settings never contacts it.
fn library(look: Look) -> Element<'static, Message> {
    let show = small(
        look,
        t!("guide_show_me_how").into(),
        None,
        Some(Message::Guide(Some(Guide::Library))),
    );
    let setup = small(
        look,
        t!("usb_setup").into(),
        Some(Symbol::Link),
        Some(Message::Enrollment(enrollment::Message::Open)),
    );
    let sync = small(
        look,
        t!("tv_sync_title").into(),
        Some(Symbol::Tv),
        Some(Message::TvSync(tv_sync::Message::Open)),
    );
    let sign_in = small(
        look,
        t!("sign_in_copy_title").into(),
        Some(Symbol::Copy),
        Some(Message::SignInCopy(sign_in_copy::Message::Open)),
    );
    let body = column![
        words(t!("library_help"), appearance::TEXT, look.text),
        row![setup, sync, sign_in, show].spacing(10).wrap(),
    ]
    .spacing(8);
    group(
        look,
        t!("library_title"),
        container(body).padding(in_group(10.0, 12.0)),
    )
}

/// Show in Menu Bar (Show in System Tray on Windows and Linux); while it is off, a Quit button too, as the icon's
/// menu is then the only other way to quit.
/// With no tray (some Linux desktops) the switch is locked off; on Linux it's on only while the icon is in the tray.
fn show_icon<'a>(look: Look, shown: bool) -> Element<'a, Message> {
    let name = if cfg!(target_os = "macos") {
        t!("settings_show_in_menu_bar")
    } else {
        t!("settings_show_in_tray")
    };
    let help = Some(t!("settings_show_icon_help").to_string());
    let tray = crate::tray::has_tray();
    let shown = shown && tray && crate::tray::showing();
    let switch = if tray {
        switch(look, shown, Message::ToggleIcon)
    } else {
        switch_unavailable(look)
    };
    if shown {
        return setting(look, name, help, switch);
    }
    let quit = small(
        look,
        t!("tray_quit", app = crate::APP_NAME).into(),
        None,
        Some(Message::Quit),
    );
    setting(
        look,
        name,
        help,
        row![quit, switch].spacing(12).align_y(Center),
    )
}

/// The Apple ID at `index` in Settings' list, which runs by email from A to Z.
pub fn email_at(store: &AccountStore, index: usize) -> Option<String> {
    let mut emails: Vec<_> = store.accounts().keys().collect();
    emails.sort();
    emails.get(index).map(|email| email.to_string())
}

#[derive(Debug)]
pub struct SettingsScreen {
    /// Each Apple ID's teams as Apple last gave them, by email.
    teams: HashMap<String, Vec<Team>>,
    /// The Apple ID whose teams are being asked for, one at a time.
    asking: Option<String>,
    menu: Option<Menu>,
    /// Read once, not at every frame; read again when switched.
    pub auto_start: bool,
    /// Any app updates from GitHub or a source.
    any_updates: bool,
    pub remote: RemoteSection,
    pub device: UtilitiesScreen,
    pub guide: Option<Guide>,
    pub(super) enrollment: Option<Box<enrollment::Setup>>,
    pub(super) tv_sync: Option<Box<tv_sync::Sync>>,
    pub(super) sign_in_copy: Option<Box<sign_in_copy::Copying>>,
    /// The phones paired by a code, by UDID.
    pub(super) coded: HashSet<String>,
    /// What came of Reset Anisette Data, shown in its row until Settings is left.
    reset: Option<Result<(), String>>,
}

impl SettingsScreen {
    pub fn new(device: Option<Device>) -> Self {
        // A preview shows it on, as the design does.
        let auto_start = super::preview::board().is_some() || crate::startup::auto_start_enabled();
        Self {
            teams: HashMap::default(),
            asking: None,
            menu: None,
            auto_start,
            any_updates: !sidelight_store::AppUpdates::load(&crate::app_updates::list_path())
                .apps
                .is_empty(),
            remote: RemoteSection::default(),
            device: UtilitiesScreen::new(device),
            guide: None,
            enrollment: None,
            tv_sync: None,
            sign_in_copy: None,
            coded: crate::remote::setup::phones_by_code(),
            reset: None,
        }
    }

    /// The chosen device, if a code paired it: one plugged in too can still be forgotten.
    pub(super) fn to_forget(&self) -> Option<&Device> {
        let coded = |d: &&Device| d.by_code() || self.coded.contains(&d.udid);
        self.device.device.as_ref().filter(coded)
    }

    /// Lists the device's apps, when there is a device whose apps can be read.
    pub fn refresh_apps(&self) -> Task<Message> {
        match &self.device.device {
            // A preview's device is made up: its apps come from preview.rs.
            _ if super::preview::board().is_some() => Task::none(),
            Some(device) if !device.is_mac && !device.apple_tv => {
                Task::done(Message::Device(utilities::Message::RefreshApps))
            }
            _ => Task::none(),
        }
    }

    /// The chosen device changed: its name, UDID and apps instead.
    pub fn device_changed(&mut self, device: Option<Device>) -> Task<Message> {
        self.coded = crate::remote::setup::phones_by_code();
        let known = |device: &Option<Device>| device.as_ref().map(|d| (d.device_id, d.silent()));
        if known(&self.device.device) == known(&device) {
            return Task::none();
        }
        self.device = UtilitiesScreen::new(device);
        self.refresh_apps()
    }

    /// The Apple IDs changed (one added or removed): their teams are read again.
    pub fn accounts_changed(&mut self) {
        self.teams.clear();
        (self.asking, self.menu) = (None, None);
    }

    /// A choice made from a menu closes it.
    pub fn close_menu_after(&mut self, message: &Message) {
        if matches!(
            message,
            Message::ExportP12(_)
                | Message::RemoveAccount(_)
                | Message::SelectTeam(..)
                | Message::SelectLocale(_)
                | Message::SelectAccount(_)
                | Message::Certificates(_)
        ) {
            self.menu = None;
        }
    }

    /// The box that sets up a device for the server, if one is open.
    pub(super) fn pairing_box(
        &self,
        look: Look,
        devices: &[Device],
    ) -> Option<Element<'_, Message>> {
        if let Some(setup) = &self.enrollment {
            return Some(setup.view(look, devices).map(Message::Enrollment));
        }
        if let Some(sync) = &self.tv_sync {
            return Some(sync.view(look).map(Message::TvSync));
        }
        let copying = self.sign_in_copy.as_ref()?;
        Some(copying.view(look).map(Message::SignInCopy))
    }

    /// Whether a box that asks for the server's address and token is open.
    pub(super) fn server_box_open(&self) -> bool {
        self.enrollment.is_some() || self.tv_sync.is_some() || self.sign_in_copy.is_some()
    }

    /// What the page does itself; the rest (sign-ins, saved settings, Apple) is done by screen/mod.rs.
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Enrollment(message) => {
                enrollment::update(&mut self.enrollment, message).map(Message::Enrollment)
            }
            Message::TvSync(message) => {
                tv_sync::update(&mut self.tv_sync, message).map(Message::TvSync)
            }
            Message::SignInCopy(message) => {
                sign_in_copy::update(&mut self.sign_in_copy, message).map(Message::SignInCopy)
            }
            Message::Menu(menu) => {
                self.menu = menu;
                Task::none()
            }
            // Asked for by the app (screen/mod.rs), which sends the answer.
            Message::FetchTeams(email) => {
                self.asking = Some(email);
                Task::none()
            }
            Message::TeamsLoaded(email, teams) => {
                self.teams.insert(email, teams);
                self.asking = None;
                Task::none()
            }
            // Not kept: asked for again next time.
            Message::TeamsFailed(email) => {
                self.asking.take_if(|asked| *asked == email);
                Task::none()
            }
            Message::ResetAnisetteData => {
                let reset = sidelight_core::routes::reset(&crate::defaults::get_data_path());
                self.reset = Some(reset.map_err(|e| e.to_string()));
                Task::none()
            }
            Message::Device(message) => self.device.update(message).map(Message::Device),
            Message::CopyUdid => match &self.device.device {
                Some(device) => iced::clipboard::write(device.udid.clone()),
                None => Task::none(),
            },
            Message::RemoteStatus(snapshot) => {
                self.remote.set_snapshot(snapshot);
                Task::none()
            }
            Message::PhonesChecked(states) => {
                self.remote.checked(states);
                Task::none()
            }
            Message::EditName(udid, typed) => {
                self.remote.edit_name(udid, typed);
                Task::none()
            }
            Message::OpenLoginLink => {
                if let Some(url) = self.remote.login_link() {
                    super::general::open_page(&url);
                }
                Task::none()
            }
            Message::Guide(guide) => {
                self.guide = guide;
                Task::none()
            }
            Message::OpenGuide(guide) => {
                super::general::open_page(guide.page());
                self.guide = None;
                Task::none()
            }
            Message::CopyLoginLink => match self.remote.login_link() {
                Some(url) => iced::clipboard::write(url),
                None => Task::none(),
            },
            Message::SignedOut(result) => {
                self.remote.signing_out = false;
                if let Err(e) = result {
                    log::warn!("Refresh from anywhere: sign-out: {e}");
                    crate::remote::notice(&t!("remote_sign_out_failed", error = e));
                }
                Task::done(Message::PollRemote)
            }
            _ => Task::none(),
        }
    }

    /// The team list of the chosen Apple ID, if it hasn't been read yet (the picker shows only with two or more).
    pub fn wants_teams(&self, store: &AccountStore) -> Option<String> {
        let email = store.selected_account()?.email().clone();
        (!self.teams.contains_key(&email) && self.asking.is_none()).then_some(email)
    }

    /// Asks for the chosen Apple ID's teams, if they haven't been read yet.
    pub fn fetch_teams(&self, store: Option<&AccountStore>) -> Task<Message> {
        store
            .and_then(|s| self.wants_teams(s))
            .map_or(Task::none(), |email| Task::done(Message::FetchTeams(email)))
    }

    pub fn view<'a>(
        &'a self,
        look: Look,
        store: &'a Option<AccountStore>,
        certificates: &'a [OwnCertificate],
        locale: &'a Option<String>,
        wifi: &BTreeMap<String, Wifi>,
    ) -> Element<'a, Message> {
        let Some(store) = store else {
            return words(t!("settings_loading_accounts"), appearance::TEXT, look.dim).into();
        };
        let any_auto_refresh = store.refreshes().values().any(|d| !d.apps.is_empty());
        let mut page = column![
            self.accounts(look, store),
            self.apps_card(look),
            self.certificates(look, certificates),
            self.general(look, locale, any_auto_refresh, self.any_updates, store),
            self.remote.view(look, store),
            library(look),
            self.this_device(look, wifi),
        ]
        .spacing(14);
        if self
            .device
            .device
            .as_ref()
            .is_some_and(|d| !d.is_mac && !d.apple_tv)
        {
            page = page.push(self.pairing_files(look, store));
        }
        let reset = small(
            look,
            t!("settings_reset").into(),
            Some(Symbol::Refresh),
            Some(Message::ResetAnisetteData),
        );
        let reset_help = match &self.reset {
            None => (t!("settings_reset_adi_help").to_string(), look.dim),
            Some(Ok(())) => (t!("settings_reset_done").to_string(), look.green),
            Some(Err(why)) => (t!("settings_reset_failed", why = why).to_string(), look.red),
        };
        let version = words(
            t!("settings_version", version = env!("CARGO_PKG_VERSION")),
            appearance::TEXT_HELP,
            look.dim,
        );
        page = page
            .push(group(
                look,
                t!("settings_troubleshooting"),
                setting_with(look, t!("settings_reset_adi"), Some(reset_help), reset),
            ))
            .push(
                container(version)
                    .center_x(Fill)
                    .padding(padding::top(2).bottom(4)),
            );
        page_list(look, SCROLL, middle(page), 1.0, 1.0).into()
    }

    /// Each Apple ID with its "…" menu, the team picker beside the chosen one, then Add Account.
    fn accounts<'a>(&'a self, look: Look, store: &'a AccountStore) -> Element<'a, Message> {
        // By email, A to Z, as `email_at` counts them.
        let mut accounts = Vec::from_iter(store.accounts());
        accounts.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        let chosen = store.selected_account().map(|a| a.email());
        let mut body = Column::new();
        if accounts.is_empty() {
            body = body.push(note_row(t!("settings_no_accounts_yet").into(), look.dim));
        }
        for (index, (email, account)) in accounts.into_iter().enumerate() {
            if index > 0 {
                body = body.push(line(look));
            }
            let on = chosen == Some(email);
            // Under its email: why Auto Refresh leaves its apps alone, or that it's still on the first server.
            let ended = store.sign_in_ended(email);
            let blocked = store.signing_blocked(email);
            let to_move = store.asks_to_move(email) && !blocked;
            let why = match (ended, blocked) {
                (true, _) => Some("settings_sign_in_ended"),
                (false, true) => Some("settings_signing_blocked"),
                (false, false) => to_move.then_some("settings_older_server"),
            };
            let noted = why.is_some();
            let shade = if to_move { look.dim } else { look.amber_text };
            let why = why.map(|key| words(t!(key), appearance::TEXT_HELP, shade));
            let name = column![words(email.as_str(), appearance::TEXT, look.text)]
                .push(why)
                .spacing(2);
            let pick = button(row![radio(look, on), name].spacing(10).align_y(Center))
                .width(Fill)
                .padding(0)
                .style(move |_, status| style::bare(look, status))
                .on_press(Message::SelectAccount(index));
            let mut row = row![pick].spacing(10).align_y(Center);
            if on && let Some(teams) = self.teams.get(email.as_str()).filter(|t| t.len() > 1) {
                row = row.push(self.team_picker(look, email, account.team_id(), teams));
            }
            if ended || to_move {
                let again = Message::AppleIdAgain(email.clone());
                row = row.push(small(
                    look,
                    t!("remote_sign_in_again").into(),
                    None,
                    Some(again),
                ));
            }
            let open = self.menu == Some(Menu::Account(index));
            let toggle = Message::Menu((!open).then_some(Menu::Account(index)));
            let more = small(look, String::new(), Some(Symbol::More), Some(toggle));
            row = row.push(popover(
                ringed(open, look, appearance::RADIUS_SMALL, more),
                open.then(|| account_menu(look, index)),
                Align::Right,
                MENU_GAP_NEAR,
                Message::Menu(None),
            ));
            let row = container(row).padding([if noted { 8 } else { 0 }, 12]);
            body = body.push(if noted { row } else { row.center_y(42) });
        }
        let add = small(
            look,
            t!("settings_add_account").into(),
            Some(Symbol::Plus),
            Some(Message::ShowLogin),
        );
        body = body
            .push(line(look))
            .push(container(add).padding(in_group(9.0, 12.0)));
        group(look, t!("apple_id"), body)
    }

    /// Your own certificates; a certificate's "…" menu opens as the Apple IDs' do.
    fn certificates<'a>(
        &self,
        look: Look,
        certificates: &'a [OwnCertificate],
    ) -> Element<'a, Message> {
        let open = match self.menu {
            Some(Menu::Certificate(place)) => Some(place),
            _ => None,
        };
        super::certificates::view(look, certificates, open).map(|message| match message {
            super::certificates::Message::Menu(place) => {
                Message::Menu(place.map(Menu::Certificate))
            }
            message => Message::Certificates(message),
        })
    }

    fn team_picker(
        &self,
        look: Look,
        email: &str,
        team_id: &str,
        teams: &[Team],
    ) -> Element<'static, Message> {
        let open = self.menu == Some(Menu::Team);
        let current = teams
            .iter()
            .find(|t| t.id == team_id)
            .map_or(team_id.to_string(), |t| t.name.clone());
        let rows = || {
            teams.iter().map(|team| {
                let choose = Message::SelectTeam(email.to_string(), team.id.clone());
                menu_row(
                    look,
                    team.name.clone(),
                    Some(team.id.clone()),
                    team.id == team_id,
                    choose,
                )
            })
        };
        let toggle = Message::Menu((!open).then_some(Menu::Team));
        select(
            look,
            open,
            current,
            Shrink,
            toggle,
            Message::Menu(None),
            || menu(look, 250.0, rows()),
        )
    }

    fn general<'a>(
        &'a self,
        look: Look,
        locale: &'a Option<String>,
        any_auto_refresh: bool,
        any_updates: bool,
        store: &AccountStore,
    ) -> Element<'a, Message> {
        // Auto Refresh switched it on, and renews only while Sidelight runs.
        let note = match any_auto_refresh {
            true => Some(t!("settings_startup_note").to_string()),
            false => any_updates.then(|| t!("settings_startup_note_updates").to_string()),
        };
        let note = note.filter(|_| self.auto_start);
        let startup = switch(look, self.auto_start, Message::ToggleAutoStart);
        group(
            look,
            t!("settings_general"),
            column![
                setting(look, t!("settings_launch_on_startup"), note, startup),
                line(look),
                show_icon(look, store.show_icon()),
                line(look),
                setting(
                    look,
                    t!("settings_check_updates"),
                    Some(t!("settings_check_updates_help").into()),
                    switch(look, store.check_updates(), Message::ToggleUpdates)
                ),
                line(look),
                setting(
                    look,
                    t!("settings_remind_updates"),
                    Some(t!("settings_remind_updates_help").into()),
                    switch(look, store.remind_updates(), Message::ToggleReminder)
                ),
                line(look),
                setting(
                    look,
                    t!("settings_language"),
                    None,
                    self.language(look, locale)
                ),
            ],
        )
    }

    fn language(&self, look: Look, locale: &Option<String>) -> Element<'static, Message> {
        let name = |code: &Option<String>| match code {
            None => t!("settings_system_language").to_string(),
            Some(code) => t!("_language_name", locale = code).to_string(),
        };
        let list = || {
            let mut codes: Vec<String> = rust_i18n::available_locales!()
                .into_iter()
                .map(|s| s.to_string())
                .collect();
            codes.sort();
            let rows = std::iter::once(None)
                .chain(codes.into_iter().map(Some))
                .map(|code| {
                    let chosen = &code == locale;
                    menu_row(look, name(&code), None, chosen, Message::SelectLocale(code))
                });
            let list = scrollable(column(rows).spacing(2))
                .direction(scrollable::Direction::Vertical(style::scrollbar()))
                .style(move |_, status| style::scroll(look, status, 1.0, 1.0))
                .height((appearance::SQUARE + 2.0) * LANGUAGE_ROWS - 2.0);
            menu(look, 200.0, [list.into()])
        };
        let open = self.menu == Some(Menu::Language);
        let toggle = Message::Menu((!open).then_some(Menu::Language));
        let field = select(
            look,
            open,
            name(locale),
            Fill,
            toggle,
            Message::Menu(None),
            list,
        );
        container(field).width(LANGUAGE_W).into()
    }

    /// Opens Apps and Profiles: a whole card, for a chosen iPhone, iPad or Apple TV.
    fn apps_card(&self, look: Look) -> Option<Element<'static, Message>> {
        self.device.device.as_ref().filter(|d| !d.is_mac)?;
        let tile = container(symbol(Symbol::Grid, 19.0, look.accent))
            .center(38)
            .style(move |_| container::Style {
                background: Some(look.accent.scale_alpha(0.14).into()),
                border: border::rounded(10),
                ..container::Style::default()
            });
        let title = words(t!("device_view_title"), 14.0, look.text).font(INTER_SEMIBOLD);
        let help = t!("device_view_open_help");
        let help = words(help, appearance::TEXT_HELP, look.dim);
        // Back's arrow turned round: it points on into the page, whichever way the window reads.
        let turn = match crate::language::right_to_left() {
            true => 0.0,
            false => std::f32::consts::PI,
        };
        let on = symbol_stroke(Symbol::Back, 18.0, 2.0, look.dim).rotation(iced::Radians(turn));
        let names = column![lined(title), lined(help)].width(Fill);
        let card = button(row![tile, names, on].spacing(12).align_y(Center))
            .width(Fill)
            .padding(padding::top(11).bottom(11).left(12).right(15))
            .style(move |_, status| style::card(look, status))
            .on_press(Message::OpenApps);
        Some(card.into())
    }

    /// The chosen device's name, UDID (pressed, it is copied) and, for a phone, its Wi-Fi; for one paired by a code, Forget.
    fn this_device(&self, look: Look, wifi: &BTreeMap<String, Wifi>) -> Element<'_, Message> {
        let utilities = &self.device;
        let Some(device) = &utilities.device else {
            let none = note_row(t!("utilities_no_device_connected").into(), look.dim);
            return group(look, t!("settings_this_device"), none);
        };
        let name = words(device.shown_name(), appearance::TEXT, look.text);
        let udid = button(
            text(device.udid.clone())
                .size(11.5)
                .font(HACK)
                .color(look.text),
        )
        .padding(0)
        .style(move |_, status| style::bare(look, status))
        .on_press(Message::CopyUdid);
        let mut body = column![
            setting(look, t!("settings_device_name"), None, name),
            line(look),
            setting(look, t!("settings_udid"), None, udid),
        ];
        if self.to_forget().is_some() {
            let (forget_it, help) = forget_words(device);
            // Plugged in too, Sidelight goes on installing to it.
            let help = device.by_code().then(|| help.into());
            let forget = small(
                look,
                t!("settings_forget").into(),
                Some(Symbol::Minus),
                Some(Message::Forget),
            );
            body = body
                .push(line(look))
                .push(setting(look, forget_it, help, forget));
        }
        if device.asks_trust() {
            let state = wifi.get(&device.udid);
            body = body
                .push(line(look))
                .push(super::wifi::view(look, device, state));
        }
        if let Some(status) = &utilities.status_message {
            body = body
                .push(line(look))
                .push(note_row(status.text.clone(), status.color(look)));
        }
        group(look, t!("settings_this_device"), body)
    }

    /// The newer-file switch, then each app that takes a pairing file, with Install Pairing.
    fn pairing_files(&self, look: Look, store: &AccountStore) -> Element<'_, Message> {
        let utilities = &self.device;
        let busy = utilities.loading;
        let label = if busy {
            t!("utilities_loading")
        } else {
            t!("utilities_refresh_installed_apps")
        };
        let again = Message::Device(utilities::Message::RefreshApps);
        let refresh = small(
            look,
            label.into(),
            Some(Symbol::Refresh),
            (!busy).then_some(again),
        );
        let remote = switch(look, store.newer_pairing_files(), |on| {
            Message::Device(utilities::Message::ToggleRPPairing(on))
        });
        let help = Some(t!("settings_remote_pairing_help").into());
        let mut body = column![setting(
            look,
            t!("utilities_use_remote_pairing"),
            help,
            remote
        )];
        for app in &utilities.installed_apps {
            body = body.push(line(look));
            let id = app.bundle_id.clone().unwrap_or_default();
            let mut names = column![
                words(app.app.to_string(), appearance::TEXT, look.text),
                text(id).size(11.5).font(HACK).color(look.dim),
            ]
            .spacing(2);
            let sending = utilities.is_sending(app);
            let under = match utilities.app_status(app) {
                _ if sending => Some((t!("progress_sending").to_string(), look.dim)),
                status => status.map(|s| (s.text.clone(), s.color(look))),
            };
            names =
                names.push(under.map(|(said, color)| words(said, appearance::TEXT_HELP, color)));
            let install = Message::Device(utilities::Message::InstallPairingFile(app.clone()));
            let install = small(
                look,
                t!("utilities_install_pairing").into(),
                None,
                (!sending).then_some(install),
            );
            let row = row![names.width(Fill), install].spacing(12).align_y(Center);
            body = body.push(container(row).padding([9, 12]));
        }
        headed(
            look,
            t!("settings_pairing_files"),
            Some(refresh),
            false,
            body,
        )
    }
}

/// Forget's name and help, for a device paired by a code.
fn forget_words(device: &Device) -> (Cow<'static, str>, Cow<'static, str>) {
    let name = match device.tablet {
        _ if device.apple_tv => return (t!("settings_forget_tv"), t!("settings_forget_tv_help")),
        true => t!("settings_forget_tablet"),
        false => t!("settings_forget_phone"),
    };
    (name, t!("settings_forget_phone_help"))
}

/// A line of words in a group: what a step answered, or that there is nothing to show.
fn note_row(words_: String, color: Color) -> Element<'static, Message> {
    container(words(words_, appearance::TEXT_HELP, color))
        .padding([11, 12])
        .width(Fill)
        .into()
}

/// An Apple ID's menu: Export P12…, then Remove Account in red.
fn account_menu(look: Look, index: usize) -> Element<'static, Message> {
    let export = t!("settings_export_p12").into();
    let remove = t!("settings_remove_account").into();
    item_then_remove(
        look,
        ACCOUNT_MENU_W,
        (Symbol::Share, export, Message::ExportP12(index)),
        (remove, Message::RemoveAccount(index)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(name: &str, id: &str) -> Team {
        Team {
            name: name.into(),
            id: id.into(),
        }
    }

    #[test]
    fn forget_names_the_kind_of_device() {
        rust_i18n::set_locale("en");
        let said = |model: &str| {
            let (udid, name, model) = ("U1".into(), "Den".into(), model.into());
            let device = sidelight_utils::by_code::Paired { udid, name, model }.device();
            forget_words(&device).0.to_string()
        };
        assert_eq!(said("iPhone18,3"), "Forget This iPhone");
        assert_eq!(said("iPad14,8"), "Forget This iPad");
        assert_eq!(said("AppleTV14,1"), "Forget This Apple TV");
    }

    #[test]
    fn optional_enrollment_leaves_standalone_settings_alone() {
        use enrollment::Message as Usb;

        let mut screen = SettingsScreen::new(None);
        assert!(screen.enrollment.is_none());
        let _ = screen.update(Message::TeamsLoaded(
            "desktop@example.invalid".to_owned(),
            vec![team("Local", "T")],
        ));
        let before = (screen.auto_start, screen.any_updates, screen.teams.clone());
        let _ = screen.update(Message::Enrollment(Usb::Open));
        assert!(screen.enrollment.is_some());
        let _ = screen.update(Message::Enrollment(Usb::Close));
        assert!(screen.enrollment.is_none());
        let _ = screen.update(Message::TvSync(tv_sync::Message::Open));
        assert!(screen.tv_sync.is_some() && screen.enrollment.is_none());
        let _ = screen.update(Message::TvSync(tv_sync::Message::Close));
        assert!(screen.tv_sync.is_none());
        let _ = screen.update(Message::SignInCopy(sign_in_copy::Message::Open));
        assert!(screen.sign_in_copy.is_some() && screen.server_box_open());
        let _ = screen.update(Message::SignInCopy(sign_in_copy::Message::Close));
        assert!(!screen.server_box_open());
        assert_eq!(
            before,
            (screen.auto_start, screen.any_updates, screen.teams.clone())
        );
        let _ = screen.update(Message::Guide(Some(Guide::Library)));
        assert_eq!(screen.guide, Some(Guide::Library));
        assert!(screen.enrollment.is_none());
    }

    #[test]
    fn teams_are_asked_once_and_again_after_a_failure() {
        let email = "name@example.com".to_string();
        let mut store = AccountStore::default();
        let account = sidelight_store::GsaAccount::new(
            email.clone(),
            "N".into(),
            "a".into(),
            "t".into(),
            String::new(),
        );
        store.accounts_add_sync(account).unwrap();
        let mut screen = SettingsScreen::new(None);
        assert_eq!(screen.wants_teams(&store), Some(email.clone()));
        let _ = screen.update(Message::FetchTeams(email.clone()));
        assert_eq!(screen.wants_teams(&store), None);
        let _ = screen.update(Message::TeamsFailed(email.clone()));
        assert_eq!(screen.wants_teams(&store), Some(email.clone()));
        let _ = screen.update(Message::TeamsLoaded(
            email,
            vec![team("Personal Team", "A1B2C3D4E5")],
        ));
        assert_eq!(screen.wants_teams(&store), None);
    }

    #[test]
    fn apps_and_profiles_is_offered_for_a_phone_or_apple_tv_only() {
        let offered = |device| {
            let mut screen = SettingsScreen::new(None);
            screen.device.device = device;
            screen.apps_card(Look::DARK).is_some()
        };
        let device = |is_mac, apple_tv| Some(Device::saved("Test", "UDID", is_mac, apple_tv));
        assert!(offered(device(false, false)));
        assert!(offered(device(false, true)));
        assert!(!offered(device(true, false)));
        assert!(!offered(None));
    }

    #[test]
    fn account_menu_closes_after_a_choice() {
        let mut screen = SettingsScreen::new(None);
        for choice in [
            Message::ExportP12(0),
            Message::RemoveAccount(0),
            Message::SelectLocale(None),
        ] {
            let _ = screen.update(Message::Menu(Some(Menu::Account(0))));
            assert_eq!(screen.menu, Some(Menu::Account(0)));
            screen.close_menu_after(&choice);
            assert_eq!(screen.menu, None);
        }
        let _ = screen.update(Message::Menu(Some(Menu::Account(1))));
        let _ = screen.update(Message::Menu(None));
        assert_eq!(screen.menu, None);
    }
}
