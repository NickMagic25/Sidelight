//! Sidelight's windows: the main window and its pages (the main page, Settings, the install page and its
//! progress), the sign-in windows and the tray. Each page draws itself and does what is its own; what reaches
//! further (devices, saved settings, Apple, installs, the apps kept for Auto Refresh) is done here and in
//! install_flow.rs, kept_apps.rs and settings_actions.rs.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::OnceLock;

use iced::Length::{Fill, Shrink};
use iced::event::{self, Event, Status};
use iced::keyboard::{self, Key, key};
use iced::widget::operation::{focus_next, focus_previous};
use iced::widget::{Space, button, column, container, responsive, row, scrollable, stack, text};
use iced::{Element, Subscription, Task, window};
use rust_i18n::t;
use sidelight_core::Saved;
use sidelight_store::AccountStore;
use sidelight_utils::SignerApp;
use sidelight_utils::{Device, SignerInstallMode, SignerMode, on_cable};

use crate::certificate_reset::ConfirmationRequest;
use crate::refresh::ConnectedDevices;
use crate::tray::{Tray, TrayAction};
use crate::{appearance, subscriptions};
use windows::login_window;

pub(crate) mod certificates;
mod code_entry;
mod device_service;
mod device_view;
mod enrollment;
pub(crate) mod general;
pub(crate) mod github_link;
mod guide;
mod install_flow;
mod kept_apps;
pub(crate) mod link_source;
mod package;
pub(crate) use package::icon_png;
mod parts;
pub(crate) mod plain_error;
pub(crate) mod preview;
pub(crate) mod progress;
pub(crate) mod remote;
mod server;
pub(crate) mod settings;
mod settings_actions;
pub(crate) mod sidestore;
mod signed_out;
pub(crate) use signed_out::{marked, wake_by, window_open};
mod top_bar;
mod transfer;
mod trust;
mod tv_pairing;
mod tv_sync;
mod update;
mod utilities;
mod wifi;
mod windows;

/// Auto Refresh's list of the devices in reach, which the window keeps up to date as they come and go.
static CONNECTED: OnceLock<ConnectedDevices> = OnceLock::new();

/// Gives the window Auto Refresh's list, once, at start-up.
pub fn share_connected(devices: ConnectedDevices) {
    let _ = CONNECTED.set(devices);
}

pub fn connected_devices() -> Option<ConnectedDevices> {
    CONNECTED.get().cloned()
}

/// Changes the settings file as it is on disk (Auto Refresh may have written it since the window read it) and gives
/// the window the result. False when it can't be read or saved: a notice says so, and `shown` stays as it was.
fn change_settings(
    shown: &mut Option<AccountStore>,
    change: impl FnOnce(&mut AccountStore) -> Result<(), sidelight_core::Error>,
) -> bool {
    change_settings_in(&crate::remote::store_path(), shown, change)
}

fn change_settings_in(
    file: &std::path::Path,
    shown: &mut Option<AccountStore>,
    change: impl FnOnce(&mut AccountStore) -> Result<(), sidelight_core::Error>,
) -> bool {
    let changed = AccountStore::change(file, |store| {
        change(store)?;
        Ok(store.clone())
    });
    match changed {
        Ok(store) => *shown = Some(store),
        Err(e) => {
            not_saved(&e);
            return false;
        }
    }
    true
}

/// Said when a change someone asked for couldn't be saved.
pub(crate) fn not_saved(why: &sidelight_core::Error) {
    let error = settings_trouble(why);
    crate::remote::notice(&t!("notice_not_saved", error = error));
}

/// Why the settings file, or the list of followed apps, couldn't be read or saved: a damaged one in plain words.
pub(crate) fn settings_trouble(why: &sidelight_core::Error) -> String {
    match sidelight_store::damaged(why) {
        true => t!("notice_not_saved_damaged").into_owned(),
        false => why.to_string(),
    }
}

/// The settings, before anything else reads them: a damaged file is kept aside, and what a notice said is given, for
/// Auto Refresh not to say it again.
pub(crate) fn settings_at_start(file: &std::path::Path) -> (AccountStore, Option<String>) {
    let error = match AccountStore::load_or_set_aside(file) {
        Ok(Saved::Good(store)) => return (store, None),
        Ok(Saved::Missing) => return (AccountStore::empty_at(file), None),
        Ok(Saved::Damaged(_)) => t!("notice_not_saved_damaged").into_owned(),
        Err(e) => e.to_string(),
    };
    crate::remote::notice(&t!("notice_not_read", error = error));
    (AccountStore::empty_at(file), Some(error))
}

/// The settings file as saved, or empty settings if it can't be read.
pub(crate) fn saved_settings() -> AccountStore {
    let file = crate::remote::store_path();
    AccountStore::load_sync(&Some(file.clone())).unwrap_or_else(|_| AccountStore::empty_at(&file))
}

/// A "poll now" every `secs` seconds for Settings' refresh-from-anywhere section, until the
/// subscription ends (its thread stops at the next tick).
fn poll_ticks(secs: &u64) -> futures::channel::mpsc::UnboundedReceiver<Message> {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let every = std::time::Duration::from_secs(*secs);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(every);
            if tx
                .unbounded_send(Message::Settings(settings::Message::PollRemote))
                .is_err()
            {
                break;
            }
        }
    });
    rx
}

/// A test build's remote control (`SIDELIGHT_TEST_COMMANDS=<file>`): each new line of the file does what the
/// button or menu item its word names does (`settings`, `on`, `off`, `check`, `sign-out`, `end`, `add-tv`,
/// `code <digits>`, `pair`, `open <app file>`, `auto-refresh`, `install`, `refresh <udid> <kept app>`,
/// `choose-tv <udid>`, `choose <udid>`, `update`, `later`, `sign-in`, `email`, `password`, `next`, `github <link>`,
/// `github-next`, `github-cancel`, `check-now`, `notice <words>`, `sidestore…`, `again` and `put-off` (the ended
/// sign-in's box), `shot <file>`: the window's picture).
fn test_commands(path: &String) -> futures::channel::mpsc::UnboundedReceiver<Message> {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let path = path.clone();
    std::thread::spawn(move || {
        // Lines already there are from an earlier run: only new ones are done.
        let mut done = std::fs::read_to_string(&path)
            .map(|t| t.lines().count())
            .unwrap_or(0);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for line in text.lines().skip(done) {
                done += 1;
                let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
                let message = match word {
                    "add-tv" => Message::PairTv,
                    "choose-tv" => Message::DeviceChosen(
                        Device::apple_tv(<_>::default(), rest.into(), None).device_id,
                    ),
                    "choose" => Message::ChooseUdid(rest.into(), false),
                    "drop" => Message::ChooseUdid(rest.into(), true),
                    "shot" => Message::TestShot(rest.into(), None),
                    "code" => Message::TvPairing(tv_pairing::Message::Code(rest.into())),
                    "pair" => Message::TvPairing(tv_pairing::Message::Pair),
                    "open" => Message::Main(general::Message::Dropped(vec![rest.into()])),
                    "github" => Message::GitHubPaste(Some(rest.into()), false),
                    "github-next" => Message::GitHubLink(github_link::Message::Next),
                    "github-choose" => match rest.parse() {
                        Ok(i) => Message::GitHubLink(github_link::Message::Chosen(i)),
                        Err(_) => continue,
                    },
                    "github-cancel" => Message::GitHubLink(github_link::Message::Cancel),
                    "sidestore" => Message::Main(general::Message::InstallSideStore),
                    "sidestore-install" => Message::SideStore(sidestore::Message::Install),
                    "sidestore-pairing" => Message::SideStore(sidestore::Message::SendPairing),
                    "sidestore-cancel" => Message::SideStore(sidestore::Message::Cancel),
                    "check-now" => {
                        let list =
                            sidelight_store::AppUpdates::load(&crate::app_updates::list_path());
                        crate::app_updates::check_now(list.apps.into_iter().map(|a| a.id));
                        continue;
                    }
                    "notice" => {
                        crate::remote::notice(rest);
                        continue;
                    }
                    "auto-refresh" => {
                        Message::Install(package::Message::Set(package::Flag::AutoRefresh, true))
                    }
                    "install" => Message::Install(package::Message::RequestInstallation),
                    "export" => Message::Install(package::Message::Mode(SignerInstallMode::Export)),
                    "adhoc" => Message::Install(package::Message::Signing(SignerMode::Adhoc)),
                    "more" => Message::Install(package::Message::MoreOptions),
                    "addon" => match rest.parse() {
                        Ok(i) => Message::Install(package::Message::Addon(i)),
                        Err(_) => continue,
                    },
                    "all-addons" => Message::Install(package::Message::AllAddons),
                    "refresh" => match rest.split_once(' ') {
                        Some((udid, app)) => Message::RefreshNow {
                            udid: udid.into(),
                            app: app.into(),
                        },
                        None => continue,
                    },
                    "settings" => Message::OpenSettings,
                    "apps" => Message::Settings(settings::Message::OpenApps),
                    "tab" => Message::DeviceView(device_view::Message::Tab(match rest {
                        "apps" => device_view::Tab::Apps,
                        "profiles" => device_view::Tab::Profiles,
                        _ => device_view::Tab::Info,
                    })),
                    "remove-old" => Message::DeviceView(device_view::Message::RemoveOld),
                    "on" => Message::Settings(settings::Message::ToggleRemote(true)),
                    "off" => Message::Settings(settings::Message::ToggleRemote(false)),
                    "check" => Message::Settings(settings::Message::CheckNow),
                    "sign-out" => Message::Settings(settings::Message::SignOutTailscale),
                    "end" => Message::TestScrollEnd,
                    "update" => Message::Update(update::Message::Update),
                    "later" => Message::Update(update::Message::Later),
                    "again" => Message::SignInAgain(true),
                    "put-off" => Message::SignInAgain(false),
                    "sign-in" => Message::TestSignIn(None),
                    "email" => Message::TestSignIn(Some(login_window::Message::Email(rest.into()))),
                    "password" => {
                        Message::TestSignIn(Some(login_window::Message::Password(rest.into())))
                    }
                    "next" => Message::TestSignIn(Some(login_window::Message::Next)),
                    _ => continue,
                };
                let shown = if word == "password" {
                    word
                } else {
                    line.trim()
                };
                log::info!("Test command: {shown}");
                if tx.unbounded_send(message).is_err() {
                    return;
                }
            }
        }
    });
    rx
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The computer switched between light and dark (or said which it is at start-up).
    ModeChanged(iced::theme::Mode),
    /// A window opened: on Windows its title bar takes the window's colour.
    WindowOpened(window::Id),
    /// Test builds: put the app in one of the preview states (`preview.rs`).
    PreviewBoard(u8),
    /// The main page's "Set up" (or "Try again") for Apple's device service.
    SetUpDeviceService,
    /// Apple's device service stopped (false) or started (true) answering.
    DeviceServiceAnswering(bool),
    /// How setting it up is going, and how it ended (the reason in plain words); only Windows sets it up.
    #[cfg_attr(not(windows), allow(dead_code))]
    DeviceServiceStep(sidelight_utils::device_service_setup::Step),
    #[cfg_attr(not(windows), allow(dead_code))]
    DeviceServiceSetUp(Result<(), String>),
    /// Set up has waited for the service to start.
    DeviceServiceWaited,
    /// How a phone on the cable (by its number) stands with trusting this computer.
    Trust(u32, sidelight_utils::trust::Seen),
    /// How a phone's "find me over Wi-Fi" setting stands, by the number it had on the cable when checked.
    Wifi(u32, wifi::Wifi),

    // The pages
    OpenSettings,
    /// The top bar's or a page's Back.
    Back,
    TabPressed {
        shift: bool,
    },
    Main(general::Message),
    Settings(settings::Message),
    /// Apps and Profiles (device_view.rs).
    DeviceView(device_view::Message),
    /// The self-hosted server's page opened, from Settings or the main page, and its own messages.
    OpenServer,
    Server(server::Message),
    /// Handing an app over to it: the box, which opens over any page.
    Transfer(transfer::Message),
    Certificates(certificates::Message),
    GitHubLink(github_link::Message),
    /// The Install SideStore box's steps.
    SideStore(sidestore::Message),
    /// The clipboard read for the Install from GitHub box: by its button (false), or by Cmd+V (true).
    GitHubPaste(Option<String>, bool),
    /// Cmd+V (Ctrl+V) on the main page.
    PasteKey,
    Install(package::Message),
    Progress(progress::Message),
    /// The update box's buttons.
    Update(update::Message),
    /// GitHub's answer: a newer Sidelight, or none (or no answer).
    UpdateFound(Option<sidelight_utils::self_update::Release>),
    /// Each hour while Sidelight runs: a day since the last look, or since Later, shows the box again.
    UpdateTick,
    UpdateStep(sidelight_utils::self_update::Step),
    /// Ok: quit, for the new copy to open. `Err(None)` was Cancel, else why it stopped.
    UpdateEnded(Result<(), Option<String>>),

    // Devices
    /// The device menu opened (true) or closed.
    DeviceMenu(bool),
    /// A window's pixels per point, when it opens or moves to another screen (only the main window's is kept).
    Scaled(window::Id, f32),
    /// A device chosen in the device menu, by its number.
    DeviceChosen(u32),
    /// Test commands: a device chosen, or dropped for 10 seconds (`true`), by its UDID.
    ChooseUdid(String, bool),
    DeviceConnected(Device),
    /// A listed device that hadn't said its name or what it is has.
    DeviceAnswered(Device),
    DeviceDisconnected(u32),
    /// "Pair an Apple TV…" chosen in the device menu, and its box's own messages.
    PairTv,
    TvPairing(tv_pairing::Message),

    // The tray, and the apps kept for Auto Refresh (each by its device's UDID and its folder)
    TrayIcon,
    TrayMenu(crate::menu::MenuId),
    /// Linux: GTK has something to do (`gtk_turn`), or the tray's icon came or went.
    #[cfg(target_os = "linux")]
    GtkTurn,
    /// Mac: a look at whether Sidelight came to the front (opened again from the Dock or Finder).
    #[cfg(target_os = "macos")]
    FrontTick,
    RefreshNow {
        udid: String,
        app: String,
    },
    Forget {
        udid: String,
        app: String,
    },
    /// The tray's list of kept apps read again.
    UpdateTray,

    // Windows
    /// Sidelight was started again while running.
    StartedAgain,
    ShowWindow,
    HideWindow,
    /// Linux: a window gained (true) or lost the focus.
    #[cfg(target_os = "linux")]
    Focused(window::Id, bool),
    /// Linux: a window moved or changed size (the main window's are kept).
    #[cfg(target_os = "linux")]
    Placed(window::Id),
    /// Linux: a moment after the main window moved or resized, to save its place if it stayed put.
    #[cfg(target_os = "linux")]
    PlaceSettled,
    /// Linux: the main window's place, noted as it closes, is saved.
    #[cfg(target_os = "linux")]
    KeepPlace,
    /// The main window opened or changed size: measure it.
    Measure(window::Id),
    /// Its screen's size and its own, in the screen's points.
    Measured(window::Id, Option<iced::Size>, iced::Size),
    Quit,
    SignIn(window::Id, login_window::Message),
    /// A question from the work going on (certificate_reset.rs), and the answer to the first waiting.
    Asked(ConfirmationRequest),
    /// An install from the phone starting or ending.
    PhoneInstall(crate::phone_install::Heard),
    /// A while after an install from the phone ended: its progress page, if still shown, goes.
    PhoneInstallShown,
    /// A row picked in the question shown.
    Chose(usize),
    Answered(bool),
    /// An Apple ID's sign-in marked as ended or working again, away from the window (`signed_out::marked`).
    SignInMarked,
    /// signed_out.rs's Sign in again (true) or Later.
    SignInAgain(bool),

    // A test build's preview of Settings (remote::preview)
    PreviewShot(window::Screenshot),
    /// A test command: the window's picture saved to this file (as PPM), taken first if there's none yet.
    TestShot(String, Option<window::Screenshot>),
    /// A test command: Settings scrolled to its end.
    TestScrollEnd,
    /// A test command for the sign-in window (none opens it).
    TestSignIn(Option<login_window::Message>),
}

pub struct Sidelight {
    screen: Screen,
    /// The page Settings was opened from, for its Back.
    before_settings: Option<Box<Screen>>,
    /// Settings, while Apps and Profiles is open over it.
    before_device: Option<Box<Screen>>,
    /// The page the Server page was opened from, for its Back.
    before_server: Option<Box<Screen>>,
    /// The self-hosted server this app is linked to, if any: it outlives its page.
    server: Box<server::Server>,
    transfer: Box<transfer::Transfer>,
    /// The install page, kept while its progress shows, for Back after a failure.
    install_page: Option<package::PackageScreen>,
    devices: Vec<Device>,
    selected_device: Option<Device>,
    /// The install page's device, kept awake (install_flow.rs).
    awake_for_install: Option<install_flow::KeptForInstall>,
    /// The device menu is open.
    device_menu: bool,
    /// The main window's pixels per point, for what is drawn as a picture (the drop area).
    scale: f32,
    /// The phone last chosen, by its UDID, chosen again when it comes back under a new number.
    chosen: Option<String>,
    /// Shown on the main page while Apple's device service is missing or being set up.
    device_service: Option<device_service::Setup>,
    /// Phones on the cable (by number) that don't trust this computer yet, each with a line on the main page.
    untrusted: BTreeMap<u32, sidelight_utils::trust::Seen>,
    /// Phones (by UDID) whose Wi-Fi setting was checked once they trusted this computer, for Settings' Wi-Fi row.
    wifi: BTreeMap<String, wifi::Wifi>,
    /// Since when Apple's device service hasn't answered; `None` while it answers (the listener says when that changes).
    service_silent_since: Option<std::time::Instant>,
    tray: Option<Tray>,
    /// None while Sidelight waits in the tray.
    main_window: Option<window::Id>,
    /// The main window last measured on its screen: a new one is given its size there once.
    measured: Option<window::Id>,
    /// Linux: the window that has the focus, if one of Sidelight's has.
    #[cfg(target_os = "linux")]
    focused: Option<window::Id>,
    store: Option<AccountStore>,
    /// Your own certificates, as kept in the data folder.
    certificates: Vec<sidelight_utils::own_certificate::OwnCertificate>,
    /// The Add Certificate box, while it shows.
    add_certificate: Option<certificates::AddBox>,
    /// The Install from GitHub box, while it shows.
    github_link: Option<github_link::LinkBox>,
    /// The Install SideStore box, while it shows.
    sidestore: Option<sidestore::SideStoreBox>,
    /// The certificates Apple is being asked about now, by fingerprint.
    checking: std::collections::BTreeSet<String>,
    login_windows: HashMap<window::Id, login_window::LoginWindow>,
    /// An install waits for the sign-in window to finish.
    install_after_sign_in: bool,
    /// Questions waiting for an answer, the first shown over the window.
    questions: VecDeque<ConfirmationRequest>,
    /// The Apple ID signed_out.rs's box is for.
    sign_in_again: Option<String>,
    /// Put off with Later, until the window opens again.
    put_off: BTreeSet<String>,
    /// The box pairing an Apple TV, while it shows.
    tv_pairing: Option<tv_pairing::Pairing>,
    /// A newer Sidelight offered, or being installed, over the window.
    update: Option<update::UpdateBox>,
    /// The newest release GitHub has told of, while newer than this copy.
    update_found: Option<sidelight_utils::self_update::Release>,
    /// When GitHub was last asked.
    update_checked: Option<std::time::Instant>,
    /// Set to stop the download.
    update_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The language chosen in Settings; None follows the computer's.
    locale: Option<String>,
    /// The computer's light or dark setting, which picks the look.
    mode: iced::theme::Mode,
}

/// The main window's page.
enum Screen {
    Main(general::GeneralScreen),
    Settings(settings::SettingsScreen),
    Device(device_view::DeviceScreen),
    Server,
    Install(package::PackageScreen),
    Progress(progress::ProgressScreen),
}

/// `device`, now it has said what it is, in place of its silent entry, chosen or not; false if that has gone meanwhile
/// (its number may be another device's by now).
fn answered(listed: &mut [Device], chosen: &mut Option<Device>, device: &Device) -> bool {
    let entries = listed.iter_mut().chain(chosen);
    let mut found = entries
        .filter(|d| d.silent() && d.device_id == device.device_id && d.udid == device.udid)
        .peekable();
    let here = found.peek().is_some();
    found.for_each(|entry| *entry = device.clone());
    here
}

impl Sidelight {
    pub fn new() -> (Self, Task<Message>) {
        let store = saved_settings();
        let followed = sidelight_store::AppUpdates::load(&crate::app_updates::list_path());
        // On Linux none yet: the first look for the desktop's tray (subscriptions::tray_times) makes it.
        let tray = crate::tray::wanted(&store)
            .then(|| Tray::new(&store, &followed, Default::default()))
            .flatten();
        let locale = store.locale().map(str::to_string);
        if locale.is_some() {
            crate::language::use_words(locale.as_deref());
        }
        let (main_window, mut opening) = if crate::startup::starts_in_tray() {
            (None, Task::none())
        } else {
            let (id, opened) = crate::window_place::open();
            (Some(id), Self::scale_of(id, opened))
        };
        let previewing = crate::remote::preview().is_some()
            || device_service::preview().is_some()
            || preview::board().is_some();
        if let Some(id) = main_window.filter(|_| previewing) {
            opening = Task::batch([opening, Self::preview_task(id)]);
        }
        // Started in the menu bar: no Dock icon until a window opens.
        crate::macos_app::show_in_dock(main_window.is_some());
        crate::macos_app::note_front();

        let app = Self {
            screen: Screen::Main(Default::default()),
            before_settings: None,
            before_device: None,
            before_server: None,
            server: Box::new(match preview::board() {
                Some(_) => server::Server::preview(),
                None => server::Server::new(crate::server::vault::Vault::of_app()),
            }),
            transfer: Box::new(transfer::Transfer::new(
                preview::board()
                    .is_none()
                    .then(crate::defaults::get_data_path),
            )),
            install_page: None,
            devices: Vec::new(),
            selected_device: None,
            awake_for_install: None,
            device_menu: false,
            scale: 2.0,
            chosen: None,
            device_service: device_service::preview(),
            untrusted: Default::default(),
            wifi: Default::default(),
            service_silent_since: None,
            tray,
            main_window,
            measured: None,
            #[cfg(target_os = "linux")]
            focused: None,
            store: Some(store),
            certificates: sidelight_utils::own_certificate::load_all(
                &crate::defaults::get_data_path(),
            ),
            add_certificate: None,
            github_link: github_link::LinkBox::preview(),
            sidestore: None,
            checking: Default::default(),
            login_windows: HashMap::new(),
            install_after_sign_in: false,
            questions: VecDeque::new(),
            sign_in_again: None,
            put_off: BTreeSet::new(),
            tv_pairing: None,
            update: update::preview().or_else(|| {
                crate::self_update::unfinished().map(|version| {
                    update::UpdateBox::new(
                        version,
                        Vec::new(),
                        update::Stage::Failed(t!("update_failed_installer").into()),
                    )
                })
            }),
            update_found: None,
            update_checked: None,
            update_cancel: Default::default(),
            locale,
            mode: preview::mode().unwrap_or_else(subscriptions::desktop_mode_now),
        };
        // Linux hears the desktop's changes from `subscriptions::desktop_mode`.
        #[cfg(not(target_os = "linux"))]
        let mode = iced::system::theme().map(Message::ModeChanged);
        #[cfg(target_os = "linux")]
        let mode = Task::none();
        let look = match app.store.as_ref().is_some_and(|s| s.check_updates()) {
            true => crate::self_update::check(),
            false => Task::none(),
        };
        let left = Task::done(Message::Transfer(transfer::Message::Resume));
        (app, Task::batch([opening, mode, look, left]))
    }

    pub fn look(&self) -> appearance::Look {
        appearance::Look::for_mode(self.mode)
    }

    /// The new window's pixels per point, once it has opened.
    fn scale_of(id: window::Id, opened: Task<window::Id>) -> Task<Message> {
        opened
            .then(window::scale_factor)
            .map(move |scale| Message::Scaled(id, scale))
            .chain(Task::done(Message::Measure(id)))
    }

    fn measure(id: window::Id) -> Task<Message> {
        crate::window_place::sizes(id)
            .map(move |(monitor, size)| Message::Measured(id, monitor, size))
    }

    /// Wayland says which screen a new window is on only after it is first drawn: measured again until then.
    fn measure_once_on_a_screen(&self, id: window::Id) -> Task<Message> {
        #[cfg(target_os = "linux")]
        if self.measured != Some(id) {
            return Task::future(async move {
                async_io::Timer::after(std::time::Duration::from_millis(100)).await;
                Message::Measure(id)
            });
        }
        #[cfg(not(target_os = "linux"))]
        let _ = id;
        Task::none()
    }

    /// A test build's preview of Settings (`SIDELIGHT_PREVIEW_REMOTE`): opens Settings, scrolls to
    /// the new section (not with `SIDELIGHT_PREVIEW_TOP`), saves the window to
    /// `SIDELIGHT_PREVIEW_SHOT` (a PPM picture), and quits. With `SIDELIGHT_PREVIEW_IPA` (an app
    /// file) it opens the install page for that app instead, to compare the two; with
    /// `SIDELIGHT_PREVIEW_DEVICE_SERVICE` it stays on the main page.
    fn preview_task(window: window::Id) -> Task<Message> {
        let main_page = device_service::preview().is_some();
        let board = preview::board();
        let open = match std::env::var_os("SIDELIGHT_PREVIEW_IPA") {
            _ if board.is_some() => Task::done(Message::PreviewBoard(board.unwrap_or_default())),
            Some(ipa) => Task::done(Message::Main(general::Message::Dropped(vec![ipa.into()]))),
            None if main_page => Task::none(),
            None => Task::done(Message::OpenSettings),
        };
        // SIDELIGHT_PREVIEW_FRONT: in front, so macOS draws it (a window behind others gets no frames).
        let front = if std::env::var_os("SIDELIGHT_PREVIEW_FRONT").is_some() {
            window::gain_focus(window)
        } else {
            Task::none()
        };
        front
            .chain(open)
            .chain(preview::wait(2000))
            .chain(match std::env::var_os("SIDELIGHT_PREVIEW_TOP") {
                _ if board.is_some() => Task::none(),
                None if !main_page => iced::widget::operation::snap_to_end(settings::SCROLL),
                _ => Task::none(),
            })
            .chain(preview::wait_before_shot(1500))
            .chain(match board {
                Some(18 | 19) => Task::none(),
                _ => window::screenshot(window).map(Message::PreviewShot),
            })
    }

    /// The Apple ID sign-in window, filled in with `again` when that Apple ID signs in again.
    fn open_login(&mut self, again: Option<String>) -> Task<Message> {
        let (window, opened) = match again {
            Some(email) => login_window::LoginWindow::for_apple_id(email),
            None => login_window::LoginWindow::new(),
        };
        let id = window.id();
        self.login_windows.insert(id, window);
        opened.map(move |message| Message::SignIn(id, message))
    }

    /// The main window brought back when Sidelight waits in the tray.
    fn show_if_hidden(&self) -> Task<Message> {
        match self.main_window {
            None => Task::done(Message::ShowWindow),
            Some(_) => Task::none(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        self.offer_sign_in_again();
        // The install page's Auto Refresh follows the chosen device, however it changed, until switched by hand.
        let phone = self
            .selected_device
            .as_ref()
            .and_then(|d| self.store.as_ref()?.get_refresh_device(&d.udid));
        if let Screen::Install(page) = &mut self.screen {
            page.follow(phone);
            // Updates from GitHub, looked up only when the chosen device changes.
            let udid = self.selected_device.as_ref().map(|d| d.udid.as_str());
            if page.github_stale(udid) {
                let list = sidelight_store::AppUpdates::load(&crate::app_updates::list_path());
                page.github_for(&list, udid);
            }
            if page.installs.is_none() {
                let kept = |udid| {
                    sidelight_utils::installs::on_device(&crate::defaults::get_data_path(), udid)
                };
                page.installs = Some(udid.map(kept).unwrap_or_default());
            }
        }
        Task::batch([task, self.keep_awake_for_install()])
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ModeChanged(mode) => {
                self.mode = preview::mode().unwrap_or(mode);
                let windows = self
                    .main_window
                    .into_iter()
                    .chain(self.login_windows.keys().copied());
                Task::batch(
                    windows
                        .map(|id| colour_title_bar(id, self.look()))
                        .collect::<Vec<_>>(),
                )
            }
            Message::WindowOpened(id) => {
                #[cfg(target_os = "linux")]
                return Task::batch([
                    colour_title_bar(id, self.look()),
                    crate::wayland_drop::watch(id),
                ]);
                #[cfg(not(target_os = "linux"))]
                colour_title_bar(id, self.look())
            }
            Message::PreviewBoard(board) => self.preview_board(board),
            #[cfg(target_os = "linux")]
            Message::Focused(id, focused) => {
                match focused {
                    true => self.focused = Some(id),
                    false if self.focused == Some(id) => self.focused = None,
                    false => {}
                }
                Task::none()
            }
            #[cfg(target_os = "linux")]
            Message::Placed(id) if self.main_window == Some(id) => {
                crate::window_place::changed(id).map(|()| Message::PlaceSettled)
            }
            #[cfg(target_os = "linux")]
            Message::Placed(_) => Task::none(),
            #[cfg(target_os = "linux")]
            Message::PlaceSettled => {
                crate::window_place::settled();
                Task::none()
            }
            #[cfg(target_os = "linux")]
            Message::KeepPlace => {
                crate::window_place::keep();
                Task::none()
            }
            Message::Measure(id) if self.main_window == Some(id) => Self::measure(id),
            #[cfg(target_os = "linux")]
            Message::Measure(id) if self.login_windows.contains_key(&id) => self.login_windows[&id]
                .resized()
                .map(move |message| Message::SignIn(id, message)),
            Message::Measure(_) => Task::none(),
            Message::Measured(id, monitor, size) if self.main_window == Some(id) => {
                if let Some(monitor) = monitor {
                    appearance::set_screen(monitor);
                }
                let points = 1.0 / self.zoom(id);
                let Some(monitor) = monitor else {
                    return self.measure_once_on_a_screen(id);
                };
                let opening = self.measured.replace(id) != Some(id);
                // Again, as X11 took the first at the scaling it guessed. Not Windows: a later one stops following screen
                // scaling.
                let smallest = match opening && !cfg!(windows) {
                    true => window::set_min_size(id, Some(appearance::smallest() * points)),
                    false => Task::none(),
                };
                match appearance::size_for(size, monitor, opening) {
                    Some(size) => smallest
                        .chain(window::resize(id, size * points))
                        .chain(crate::window_place::onto_screen(id).discard()),
                    None => smallest,
                }
            }
            Message::Measured(..) => Task::none(),
            Message::Scaled(id, scale) => {
                if self.main_window == Some(id) {
                    self.scale = scale;
                }
                Task::none()
            }
            // Always opens: it ends with "Pair an Apple TV…".
            Message::DeviceMenu(open) => {
                self.device_menu = open;
                Task::none()
            }
            Message::PairTv => {
                self.device_menu = false;
                let (pairing, look) = tv_pairing::Pairing::open();
                self.tv_pairing = Some(pairing);
                look.map(Message::TvPairing)
            }
            Message::TvPairing(tv_pairing::Message::Close) => {
                self.tv_pairing = None;
                Task::none()
            }
            Message::TvPairing(tv_pairing::Message::Paired(attempt, Ok(tv))) => {
                if !self.tv_pairing.as_ref().is_some_and(|p| p.latest(attempt)) {
                    return Task::none();
                }
                // Paired: listed (it's on this Wi-Fi) and chosen.
                crate::remote::forget_state(&tv.udid);
                crate::app_updates::try_again();
                self.tv_pairing = None;
                self.chosen = Some(tv.udid.clone());
                let listed = self.connected(tv.clone());
                self.selected_device = self.devices.iter().find(|d| d.udid == tv.udid).cloned();
                Task::batch([listed, self.settings_device_changed()])
            }
            Message::TvPairing(message) => match &mut self.tv_pairing {
                Some(pairing) => pairing.update(message).map(Message::TvPairing),
                None => Task::none(),
            },
            Message::DeviceChosen(id) => {
                self.device_menu = false;
                let Some(device) = self.devices.iter().find(|d| d.device_id == id) else {
                    return Task::none();
                };
                self.selected_device = Some(device.clone());
                self.chosen = self.selected_device.as_ref().map(|d| d.udid.clone());
                self.settings_device_changed()
            }
            Message::ChooseUdid(udid, drop) => match self.devices.iter().find(|d| d.udid == udid) {
                // As a phone on Wi-Fi does as it locks: gone, and back 10 seconds later.
                Some(device) if drop => {
                    let (id, device) = (device.device_id, device.clone());
                    let wait =
                        || async { tokio::time::sleep(std::time::Duration::from_secs(10)).await };
                    let back =
                        crate::background::task(crate::background::Threads::One, wait, move |_| {
                            Message::DeviceConnected(device.clone())
                        });
                    Task::batch([self.disconnected(id), back])
                }
                Some(device) => self.update(Message::DeviceChosen(device.device_id)),
                None => {
                    log::info!("Test command: no device {udid} in the list");
                    Task::none()
                }
            },
            Message::DeviceConnected(device) => self.connected(device),
            Message::DeviceAnswered(device) => {
                match answered(&mut self.devices, &mut self.selected_device, &device) {
                    true => self.connected(device),
                    false => Task::none(),
                }
            }
            Message::DeviceDisconnected(id) => self.disconnected(id),
            Message::Trust(id, seen) => {
                let Some(device) = self.devices.iter().find(|d| d.device_id == id).cloned() else {
                    return Task::none();
                };
                if seen != sidelight_utils::trust::Seen::Trusted {
                    self.untrusted.insert(id, seen);
                    return Task::none();
                }
                self.untrusted.remove(&id);
                self.wifi.insert(device.udid.clone(), wifi::Wifi::Checking);
                let check = wifi::check(device.clone());
                // Refresh from anywhere: an Auto Refresh phone plugged in by cable gets its pairing, which needs this one.
                crate::remote::setup::pair_in_background(device);
                let apps = match &self.screen {
                    Screen::Settings(screen)
                        if screen.device.device.as_ref().map(|d| d.device_id) == Some(id) =>
                    {
                        Task::done(Message::Settings(settings::Message::Device(
                            utilities::Message::RefreshApps,
                        )))
                    }
                    _ => Task::none(),
                };
                Task::batch([check, apps])
            }
            // An answer from a plug-in that has gone (unplugged, or plugged in again since) is left out.
            Message::Wifi(id, state) => {
                if let Some(device) = self.devices.iter().find(|d| d.device_id == id) {
                    self.wifi.insert(device.udid.clone(), state);
                }
                Task::none()
            }
            Message::SetUpDeviceService => {
                use device_service::Setup;
                if !cfg!(windows)
                    || !matches!(self.device_service, Some(Setup::Missing | Setup::Failed(_)))
                {
                    return Task::none();
                }
                // Installed meanwhile by other means, but not answering: nothing to download.
                if !device_service::can_set_up() {
                    self.device_service = Some(Setup::Restart);
                    return Task::none();
                }
                self.device_service = Some(Setup::Downloading { done: 0, total: 0 });
                #[cfg(windows)]
                return device_service::set_up();
                #[cfg(not(windows))]
                Task::none()
            }
            Message::DeviceServiceAnswering(answering) => {
                self.service_silent_since = if answering {
                    None
                } else {
                    self.service_silent_since
                        .or_else(|| Some(std::time::Instant::now()))
                };
                // A preview keeps the state it shows.
                if device_service::preview().is_some() {
                    return Task::none();
                }
                let line = self.device_service.take();
                self.device_service =
                    device_service::after_service(line, answering, device_service::can_set_up());
                match self.device_service {
                    Some(device_service::Setup::Ready) if !answering => {
                        device_service::wait_for_service()
                    }
                    _ => Task::none(),
                }
            }
            Message::DeviceServiceStep(step) => {
                self.device_service = Some(step.into());
                Task::none()
            }
            Message::DeviceServiceSetUp(result) => {
                let phone = self
                    .devices
                    .iter()
                    .any(|device| device.device_id != u32::MAX && !device.paired_tv());
                let answering = self.service_silent_since.is_none();
                self.device_service = device_service::after_setup(result, answering, phone);
                match self.device_service {
                    Some(device_service::Setup::Ready) if !answering => {
                        device_service::wait_for_service()
                    }
                    _ => Task::none(),
                }
            }
            Message::DeviceServiceWaited => {
                let line = self.device_service.take();
                self.device_service = device_service::after_wait(
                    line,
                    self.service_silent_since.map(|since| since.elapsed()),
                );
                Task::none()
            }
            Message::OpenSettings => {
                // Its tray switch as the desktop is now (a tray added or taken away since the last look), looked for
                // away from the window, as the look waits on the message bus.
                #[cfg(target_os = "linux")]
                let looked = crate::background::task(
                    crate::background::Threads::One,
                    || async { crate::linux_tray::look() },
                    |_| Message::UpdateTray,
                );
                #[cfg(not(target_os = "linux"))]
                let looked = Task::none();
                Task::batch([self.open_settings(), looked])
            }
            Message::Back => {
                self.back();
                // Settings, under Apps and Profiles, catches up with a device chosen there.
                self.settings_device_changed()
            }
            Message::TabPressed { shift: true } => focus_previous(),
            Message::TabPressed { shift: false } => focus_next(),
            Message::Main(message) => self.on_main(message),
            Message::Settings(message) => self.on_settings(message),
            Message::DeviceView(message) => self.on_device_view(message),
            Message::OpenServer => self.open_server(),
            Message::Server(message) => {
                // Left some other way than by Back (an app opened over it): it stops looking.
                if !matches!(self.screen, Screen::Server) || self.main_window.is_none() {
                    self.server.close();
                }
                let before = self.server.record().cloned();
                self.server.transferring = self.transfer.under_way();
                let task = self.server.update(message).map(Message::Server);
                let now = self.server.record();
                let same = |link: &crate::server::Record| now.is_some_and(|now| now.is(link));
                let gone = before.as_ref().filter(|link| !same(link));
                if let Some(link) = gone {
                    self.transfer.unlinked(link);
                }
                // A new link may be to the server an earlier transfer was left with.
                match now.is_some() && (before.is_none() || gone.is_some()) {
                    true => Task::batch([task, self.resume_transfers()]),
                    false => task,
                }
            }
            Message::Transfer(message) => self.on_transfer(message),
            Message::Certificates(message) => self.on_certificates(message),
            Message::GitHubLink(message) => self.on_github_link(message),
            Message::SideStore(message) => self.on_sidestore(message),
            Message::PasteKey => {
                let free = matches!(&self.screen, Screen::Main(page) if !page.opening())
                    && self.github_link.is_none()
                    && self.sidestore.is_none()
                    && self.add_certificate.is_none();
                match free {
                    true => paste().map(|text| Message::GitHubPaste(text, true)),
                    false => Task::none(),
                }
            }
            Message::GitHubPaste(text, by_key) => {
                use sidelight_utils::app_sources::{Link, link_kind};
                // A link the box can read; by key, only a GitHub page or a whole address, not any copied words.
                let link = text.filter(|t| {
                    link_kind(t).is_ok_and(|kind| {
                        !by_key || t.contains("://") || matches!(kind, Link::GitHub(_))
                    })
                });
                if by_key && link.is_none() {
                    return Task::none();
                }
                let apple_tv = self.selected_device.as_ref().is_some_and(|d| d.apple_tv);
                self.github_link = Some(github_link::LinkBox::new(
                    apple_tv,
                    link.unwrap_or_default(),
                ));
                Task::none()
            }
            Message::Install(message) => self.on_install(message),
            Message::Progress(message) => self.on_progress(message),
            Message::Update(message) => self.on_update(message),
            Message::UpdateFound(found) => self.update_found(found),
            Message::UpdateTick => self.update_tick(),
            Message::UpdateStep(step) => {
                use sidelight_utils::self_update::Step;
                if let Some(offer) = &mut self.update {
                    offer.stage = match step {
                        Step::Downloading { done, total } => {
                            update::Stage::Downloading { done, total }
                        }
                        Step::Allow => update::Stage::Allow,
                        Step::Installing => update::Stage::Installing,
                    };
                }
                Task::none()
            }
            Message::UpdateEnded(Ok(())) => Task::done(Message::Quit),
            Message::UpdateEnded(Err(why)) => {
                if let Some(offer) = &mut self.update {
                    offer.stage = match why {
                        Some(why) => update::Stage::Failed(why),
                        None => update::Stage::Offered,
                    };
                }
                Task::none()
            }
            Message::TrayIcon => Task::done(Message::ShowWindow),
            Message::TrayMenu(id) => {
                let action = self.tray.as_ref().and_then(|tray| tray.action(&id));
                let Some(action) = action.cloned() else {
                    return Task::none();
                };
                let to = |message| Task::done(message);
                match action {
                    TrayAction::Show => to(Message::ShowWindow),
                    TrayAction::Update => to(Message::Update(update::Message::Show)),
                    TrayAction::Quit => to(Message::Quit),
                    TrayAction::RefreshApp { udid, app_path } => to(Message::RefreshNow {
                        udid,
                        app: app_path,
                    }),
                    TrayAction::ForgetApp { udid, app_path } => to(Message::Forget {
                        udid,
                        app: app_path,
                    }),
                    TrayAction::CheckNow { id } => {
                        crate::app_updates::check_now([id]);
                        Task::none()
                    }
                    TrayAction::OpenPage { url } => {
                        general::open_page(url);
                        Task::none()
                    }
                    TrayAction::StopUpdating { id } => {
                        crate::app_updates::stop_updating(&id);
                        to(Message::UpdateTray)
                    }
                    TrayAction::Transfer { udid, installed_id } => {
                        let open = transfer::Message::Open(udid, installed_id);
                        Task::done(Message::ShowWindow).chain(to(Message::Transfer(open)))
                    }
                }
            }
            #[cfg(target_os = "linux")]
            Message::GtkTurn => {
                crate::gtk_turn::take();
                Task::none()
            }
            #[cfg(target_os = "macos")]
            Message::FrontTick
                if self.main_window.is_none() && crate::macos_app::came_to_front() =>
            {
                Task::done(Message::StartedAgain)
            }
            #[cfg(target_os = "macos")]
            Message::FrontTick => Task::none(),
            Message::SignInMarked => Task::none(), // read after every message (`offer_sign_in_again`)
            Message::RefreshNow { udid, app } => self.refresh_now(udid, app),
            Message::Forget { udid, app } => self.forget(&udid, &app),
            Message::UpdateTray => self.update_tray(),
            Message::StartedAgain => Task::done(Message::ShowWindow),
            Message::ShowWindow => {
                crate::macos_app::show_in_dock(true);
                match self.main_window {
                    // Wayland lets no program raise its own window (gain_focus and un-minimising do nothing there)
                    // but fronts a new one: one behind others, or minimised, is opened anew.
                    #[cfg(target_os = "linux")]
                    Some(id) if self.focused != Some(id) && crate::wayland_drop::on_wayland() => {
                        crate::window_place::keep();
                        let (new, opened) = crate::window_place::open();
                        self.main_window = Some(new);
                        Task::batch([window::close(id), Self::scale_of(new, opened)])
                    }
                    // winit doesn't bring a minimised window forward: it's restored first.
                    Some(id) => window::minimize(id, false).chain(window::gain_focus(id)),
                    None => {
                        let (id, opened) = crate::window_place::open();
                        self.main_window = Some(id);
                        // Windows can open it behind the window in front: brought forward once open, as above.
                        #[cfg(target_os = "windows")]
                        let opened = opened.then(|id| window::gain_focus(id).chain(Task::done(id)));
                        Self::scale_of(id, opened)
                    }
                }
            }
            Message::HideWindow => {
                if let Screen::Settings(page) = &mut self.screen
                    && (enrollment::hold_on_hide(&mut page.enrollment)
                        || tv_sync::hold_on_hide(&mut page.tv_sync))
                {
                    return Task::none();
                }
                let Some(id) = self.main_window.take() else {
                    return Task::none();
                };
                // Nobody is there to answer: each waiting question counts as no.
                for question in self.questions.drain(..) {
                    question.respond(false);
                }
                crate::macos_app::show_in_dock(false);
                crate::macos_app::note_front(); // still in front for a moment: not a return to it
                self.let_go_of_package();
                // The window library moves its clipboard to a window still open, by a new link.
                #[cfg(target_os = "linux")]
                crate::wayland_drop::recheck_soon();
                #[cfg(target_os = "linux")]
                return crate::window_place::note(id)
                    .map(|()| Message::KeepPlace)
                    .chain(window::close(id));
                #[cfg(not(target_os = "linux"))]
                {
                    crate::window_place::keep();
                    window::close(id)
                }
            }
            Message::Quit => {
                crate::window_place::keep();
                self.tray = None;
                // exit runs no drops: the chosen app's work folder is removed here first
                self.install_page = None;
                self.before_settings = None;
                self.before_device = None;
                self.before_server = None;
                self.screen = Screen::Main(Default::default());
                let download = self.server.quit();
                sidelight_utils::stop_copies();
                if let Some(gone) = download {
                    // Its folder may hold a signing key. A moment is enough, and the next start clears what's left.
                    let _ = gone.recv_timeout(std::time::Duration::from_secs(2));
                }
                let _swap = crate::self_update::quitting();
                std::process::exit(0);
            }
            Message::SignIn(id, message) => self.sign_in(id, message),
            Message::Asked(question) => {
                self.questions.push_back(question);
                self.show_if_hidden()
            }
            Message::PhoneInstall(heard) => self.phone_install(heard),
            Message::PhoneInstallShown => {
                if matches!(&self.screen, Screen::Progress(p) if p.from_phone && !p.installing) {
                    self.go_home();
                }
                Task::none()
            }
            Message::Chose(row) => {
                if let Some(question) = self.questions.front_mut() {
                    question.chosen = Some(row);
                }
                Task::none()
            }
            Message::SignInAgain(go) => self.on_sign_in_again(go),
            Message::Answered(yes) => {
                if let Some(question) = self.questions.pop_front() {
                    question.respond(yes);
                }
                Task::none()
            }
            Message::TestScrollEnd => iced::widget::operation::snap_to_end(match self.screen {
                Screen::Device(_) => device_view::SCROLL,
                Screen::Server => server::SCROLL,
                _ => settings::SCROLL,
            }),
            Message::TestSignIn(step) => match (step, self.login_windows.keys().next().copied()) {
                (None, _) => self.open_login(None),
                (Some(step), Some(id)) => self.sign_in(id, step),
                (Some(_), None) => Task::none(),
            },
            Message::PreviewShot(shot) => {
                if let Some(path) = std::env::var_os("SIDELIGHT_PREVIEW_SHOT") {
                    save_shot(&shot, std::path::Path::new(&path));
                }
                iced::exit()
            }
            Message::TestShot(path, None) => match self.main_window {
                Some(window) => window::screenshot(window)
                    .map(move |shot| Message::TestShot(path.clone(), Some(shot))),
                None => Task::none(),
            },
            Message::TestShot(path, Some(shot)) => {
                save_shot(&shot, std::path::Path::new(&path));
                Task::none()
            }
        }
    }

    /// A device came: listed (a phone on the cable is watched until it trusts this computer), chosen if it is the
    /// first or the one last chosen, and handed to Auto Refresh.
    fn connected(&mut self, device: Device) -> Task<Message> {
        // u32::MAX is this Mac's own number.
        let phone = device.device_id != u32::MAX;
        if crate::remote::known_kind(&device) {
            self.store = Some(saved_settings());
        }
        // One Sidelight found on the network itself says nothing about the device service.
        if phone && !device.paired_tv() && device.wifi_pairing.is_none() {
            self.device_service = device_service::after_phone(self.device_service.take());
        }
        let mut watch = Task::none();
        if !self.devices.iter().any(|d| d.device_id == device.device_id) {
            self.devices.push(device.clone());
            if on_cable(&device) && !device.is_mac {
                watch = trust::watch(device.clone());
            }
            let first = self.selected_device.is_none() && phone;
            if first
                || sidelight_utils::choose_again(
                    self.chosen.as_deref(),
                    self.selected_device.as_ref(),
                    &device,
                )
            {
                self.chosen.get_or_insert_with(|| device.udid.clone());
                self.selected_device = Some(device.clone());
            }
        }
        // A device on the cable and on Wi-Fi is listed twice; the refresh uses the cable.
        if let Some(connected) = CONNECTED.get()
            && let Ok(mut connected) = connected.lock()
        {
            let cable_kept = connected
                .get(&device.udid)
                .is_some_and(|known| on_cable(known) && !on_cable(&device));
            if !cable_kept {
                connected.insert(device.udid.clone(), device);
            }
        }
        Task::batch([watch, self.settings_device_changed()])
    }

    /// A device went: off the list, and another chosen in its place if it was the chosen one.
    fn disconnected(&mut self, id: u32) -> Task<Message> {
        let gone = self.devices.iter().position(|d| d.device_id == id);
        let udid = gone.map(|place| self.devices.remove(place).udid);
        self.untrusted.remove(&id);
        self.wifi
            .retain(|udid, _| self.devices.iter().any(|d| &d.udid == udid));
        if self.selected_device.as_ref().map(|d| d.device_id) == Some(id) {
            self.selected_device =
                sidelight_utils::choice_after_leaving(&self.devices, udid.as_deref()).cloned();
        }
        // Unplugged but still on Wi-Fi: the refresh carries on over Wi-Fi.
        if let (Some(udid), Some(connected)) = (udid, CONNECTED.get())
            && let Ok(mut connected) = connected.lock()
        {
            let left = self.devices.iter().filter(|d| d.udid == udid);
            match left.max_by_key(|d| on_cable(d)) {
                Some(other) => connected.insert(udid, other.clone()),
                None => connected.remove(&udid),
            };
        }
        self.settings_device_changed()
    }

    /// Settings, over the page it was opened from (an install's progress isn't kept).
    fn open_settings(&mut self) -> Task<Message> {
        let page = settings::SettingsScreen::new(self.selected_device.clone());
        let reading = Task::batch([
            Task::done(Message::Settings(settings::Message::PollRemote)),
            page.refresh_apps().map(Message::Settings),
            page.fetch_teams(self.store.as_ref()).map(Message::Settings),
            self.check_due(),
        ]);
        let left = std::mem::replace(&mut self.screen, Screen::Settings(page));
        if !matches!(left, Screen::Progress(_)) {
            self.before_settings = Some(Box::new(left));
        }
        reading
    }

    /// Apps and Profiles for the chosen device, over Settings.
    fn open_device_view(&mut self) -> Task<Message> {
        let Some(device) = self.selected_device.clone() else {
            return Task::none();
        };
        let (mut page, reading) = match preview::board() {
            Some(_) => (
                device_view::preview(device, Default::default()),
                Task::none(),
            ),
            None => (
                device_view::DeviceScreen::new(device.clone()),
                self.read_device(device),
            ),
        };
        if preview::board().is_none() {
            page.note_updates(&sidelight_store::AppUpdates::load(
                &crate::app_updates::list_path(),
            ));
        }
        let left = std::mem::replace(&mut self.screen, Screen::Device(page));
        self.before_device = Some(Box::new(left));
        reading
    }

    /// The self-hosted server's page, over the main page or Settings.
    fn open_server(&mut self) -> Task<Message> {
        if !matches!(self.screen, Screen::Server) {
            let left = std::mem::replace(&mut self.screen, Screen::Server);
            self.before_server = Some(Box::new(left));
        }
        let open = self.server.open().map(Message::Server);
        Task::batch([open, self.resume_transfers()])
    }

    fn resume_transfers(&mut self) -> Task<Message> {
        for transfer::Tidy { gone, then } in self.transfer.untidy() {
            kept_apps::clear_then(&gone.phone, gone.kept, then);
        }
        self.transfer
            .resume(self.server.for_transfer())
            .map(Message::Transfer)
    }

    fn on_transfer(&mut self, message: transfer::Message) -> Task<Message> {
        let (task, after) = match message {
            transfer::Message::Open(udid, id) => {
                let open = self.transfer.open(udid, id, self.server.for_transfer());
                (open, transfer::After::Nothing)
            }
            transfer::Message::Resume => return self.resume_transfers(),
            message => self.transfer.update(message),
        };
        let task = task.map(Message::Transfer);
        let then = match after {
            transfer::After::Nothing => return task,
            // Of a link that isn't there any more: the one there is now may be to the same server.
            transfer::After::LinkEnded(link) => match self.server.link_ended(&link) {
                Some(ended) => ended.map(Message::Server),
                None => self.resume_transfers(),
            },
            transfer::After::Settled(transfer::Tidy { gone, then }) => {
                kept_apps::clear_then(&gone.phone, gone.kept, then);
                let page = match &self.screen {
                    Screen::Device(page) => self.read_device(page.device.clone()),
                    Screen::Server => Task::done(Message::Server(server::Message::Reload)),
                    _ => Task::none(),
                };
                Task::batch([Task::done(Message::UpdateTray), page])
            }
        };
        Task::batch([task, then])
    }

    /// Reads Apps and Profiles' details from `device`, reaching an Apple TV first.
    fn read_device(&self, device: Device) -> Task<Message> {
        use crate::background::{Threads, task};
        let phone = self
            .store
            .as_ref()
            .and_then(|s| s.get_refresh_device(&device.udid));
        let kept = phone.iter().flat_map(|p| &p.apps).filter_map(|kept| {
            let folder = kept.path.to_string_lossy().into_owned();
            Some((kept.bundle_id.clone()?, folder))
        });
        let kept = kept.collect();
        let udid = device.udid.clone();
        task(
            Threads::One,
            move || async move {
                let device = crate::install::reach_apple_tv(&device).await?;
                device_view::read(&device, kept).await
            },
            move |read| Message::DeviceView(device_view::Message::Read(udid.clone(), read)),
        )
    }

    fn on_device_view(&mut self, message: device_view::Message) -> Task<Message> {
        use crate::background::{Threads, task};
        let Screen::Device(page) = &mut self.screen else {
            return Task::none();
        };
        if message
            .device()
            .is_some_and(|udid| udid != page.device.udid)
        {
            return Task::none();
        }
        let (device, old) = (page.device.clone(), page.old_profiles());
        page.update(message.clone());
        match message {
            // After Remove All, failed part way too, and a Refresh: what the device holds now.
            device_view::Message::Reload
            | device_view::Message::Removed(..)
            | device_view::Message::Refreshed(..) => self.read_device(device),
            device_view::Message::CheckUpdate(id) => {
                crate::app_updates::check_now([id]);
                Task::none()
            }
            device_view::Message::Refresh(folder) => self.refresh_now(device.udid, folder),
            device_view::Message::Transfer(id) => {
                self.on_transfer(transfer::Message::Open(device.udid, id))
            }
            device_view::Message::Stop(folder) => self.forget(&device.udid, &folder),
            device_view::Message::RemoveOld => {
                let udid = device.udid.clone();
                task(
                    Threads::One,
                    move || async move {
                        let device = crate::install::reach_apple_tv(&device).await?;
                        let removing = device.remove_profiles(&old);
                        match tokio::time::timeout(device_view::WAIT, removing).await {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(e)) => Err(plain_error::notice_error(&e.to_string())),
                            Err(_) => Err(t!("device_view_no_answer").to_string()),
                        }
                    },
                    move |done| {
                        Message::DeviceView(device_view::Message::Removed(udid.clone(), done))
                    },
                )
            }
            _ => Task::none(),
        }
    }

    /// Back: from Settings to where it was opened, from an install's progress to its install page, else home.
    fn back(&mut self) {
        let before = match &self.screen {
            Screen::Main(_) => return,
            Screen::Install(_) => None,
            Screen::Progress(_) => self.install_page.take().map(|mut page| {
                page.installs = None; // read again: the app may be on the device now
                Screen::Install(page)
            }),
            Screen::Settings(_) => self.before_settings.take().map(|page| *page),
            Screen::Device(_) => self.before_device.take().map(|page| *page),
            Screen::Server => {
                self.server.close();
                self.before_server.take().map(|page| *page)
            }
        };
        match before {
            Some(page) => self.screen = page,
            None => self.go_home(),
        }
    }

    /// The main page, shown or behind Settings or a device's page, where it may still be opening a file.
    fn main_page(&mut self) -> Option<&mut Screen> {
        let behind = [
            &mut self.before_settings,
            &mut self.before_device,
            &mut self.before_server,
        ];
        std::iter::once(&mut self.screen)
            .chain(behind.into_iter().filter_map(|page| page.as_deref_mut()))
            .find(|page| matches!(page, Screen::Main(_)))
    }

    fn on_main(&mut self, message: general::Message) -> Task<Message> {
        match message {
            general::Message::PasteLink => {
                return paste().map(|text| Message::GitHubPaste(text, false));
            }
            general::Message::InstallSideStore => return self.open_sidestore(),
            _ => {}
        }
        let general::Message::Opened(app) = message else {
            return match self.main_page() {
                Some(Screen::Main(page)) => page.update(message).map(Message::Main),
                _ => Task::none(),
            };
        };
        if let Some(page) = self.main_page() {
            *page = install_page(app);
        }
        self.let_go_if_closed();
        Task::none()
    }

    /// The install page for `app`, as if it had been dropped on the main page.
    fn open_app(&mut self, app: sidelight_utils::Package) -> Task<Message> {
        self.screen = install_page(app);
        self.let_go_if_closed();
        Task::none()
    }

    /// Lets go of an app whose window was closed while it was read.
    fn let_go_if_closed(&mut self) {
        if self.main_window.is_none() {
            self.let_go_of_package();
        }
    }

    /// The Install from GitHub box's steps: GitHub read, the file downloaded and opened, all away from the window.
    fn on_github_link(&mut self, message: github_link::Message) -> Task<Message> {
        use crate::background::{Threads, task};
        use github_link::{Action, Message as Box};
        let Some(open) = &mut self.github_link else {
            return Task::none(); // a download's last word after Cancel
        };
        match open.update(message, crate::app_updates::no_room) {
            Action::Nothing => Task::none(),
            Action::Read(page) => task(
                Threads::One,
                move || async move { crate::app_updates::reader().releases(&page).await },
                |read| Message::GitHubLink(Box::Read(read)),
            ),
            Action::ReadSource(url) => {
                // Its system version, unless it's an Apple TV not reached yet, or this Mac.
                let device = self.selected_device.clone();
                let device = device.filter(|d| !d.is_mac && !d.paired_tv());
                let asked = url.clone();
                task(
                    Threads::One,
                    move || async move {
                        let os = match device {
                            Some(device) => device.os_version().await.ok(),
                            None => None,
                        };
                        (sidelight_utils::app_sources::fetch_source(&url).await, os)
                    },
                    move |(read, os)| Message::GitHubLink(Box::SourceRead(asked.clone(), read, os)),
                )
            }
            Action::Icons {
                source,
                icons,
                going,
            } => source_icons(source, icons, going),
            Action::Download {
                file,
                ending,
                going,
            } => github_download(
                file,
                ending,
                going,
                |done| Message::GitHubLink(github_link::Message::Done(done)),
                |got| Message::GitHubLink(github_link::Message::Downloaded(got)),
            ),
            Action::OpenFile(file) => {
                open_download(file, |app| Message::GitHubLink(Box::Opened(app)))
            }
            Action::Open(app, follow) => {
                self.github_link = None;
                let task = self.open_app(app);
                if let Screen::Install(page) = &mut self.screen {
                    page.github_from(follow);
                }
                task
            }
            Action::Close => {
                self.github_link = None;
                Task::none()
            }
        }
    }

    /// The Install SideStore box for the iPhone or iPad chosen, reading SideStore's releases and what's on the device.
    fn open_sidestore(&mut self) -> Task<Message> {
        use crate::background::{Threads, task};
        let Some(device) = self.selected_device.clone().filter(phone_or_ipad) else {
            return Task::none();
        };
        let udid = device.udid.clone();
        let open = sidestore::SideStoreBox::new(top_bar::name(&device), device.tablet, udid);
        let page = open.page();
        self.sidestore = Some(open);
        task(
            Threads::One,
            move || async move {
                // A device that doesn't answer (asleep on Wi-Fi) counts as not known.
                let wait = std::time::Duration::from_secs(10);
                let reader = crate::app_updates::reader();
                let (read, installed, developer_mode) = tokio::join!(
                    reader.releases(&page),
                    tokio::time::timeout(wait, device.sidestore()),
                    tokio::time::timeout(wait, device.developer_mode())
                );
                let installed = match installed {
                    Ok(Ok(installed)) => installed,
                    Ok(Err(e)) => {
                        log::warn!("SideStore: the device's apps weren't read: {e}");
                        None
                    }
                    Err(_) => None,
                };
                let found = sidestore::Found {
                    installed,
                    developer_mode: developer_mode.ok().flatten(),
                };
                (read, found, device.udid)
            },
            |(read, found, udid)| Message::SideStore(sidestore::Message::Read(read, found, udid)),
        )
    }

    /// The Install SideStore box's steps: the download as the Install from GitHub box's, then the install page, which
    /// goes straight on to install; or a new pairing file sent.
    fn on_sidestore(&mut self, message: sidestore::Message) -> Task<Message> {
        use crate::background::{Threads, task};
        use sidestore::{Action, Message as Box};
        let chosen = self.selected_device.as_ref().map(|d| d.udid.as_str());
        let (open, message) = match &mut self.sidestore {
            // Everything goes to the device the box was opened for: another chosen since closes it.
            Some(open) if chosen != Some(open.udid.as_str()) => (open, Box::Cancel),
            Some(open) => (open, message),
            None => {
                // A download's last word after Cancel.
                if let Box::Downloaded(Ok(file)) = message {
                    crate::app_updates::let_go(&file);
                }
                return Task::none();
            }
        };
        match open.update(message, crate::app_updates::no_room) {
            Action::Nothing => Task::none(),
            Action::Download { file, going } => github_download(
                file,
                "ipa".into(),
                going,
                |done| Message::SideStore(Box::Done(done)),
                |got| Message::SideStore(Box::Downloaded(got)),
            ),
            Action::OpenFile(file) => {
                open_download(file, |app| Message::SideStore(Box::Opened(app)))
            }
            Action::Install(app, follow, steps) => {
                self.sidestore = None;
                let opening = self.open_app(app);
                let Screen::Install(page) = &mut self.screen else {
                    return opening;
                };
                page.github_from(follow);
                page.phone_steps = steps;
                // Straight on, unless the install page would grey Install out; then it says why.
                let Screen::Install(page) = &self.screen else {
                    return opening;
                };
                if page.blocked(&self.sign_with_row(page)) {
                    return opening;
                }
                let install = Message::Install(package::Message::RequestInstallation);
                opening.chain(Task::done(install))
            }
            Action::SendPairing(bundle_id) => {
                let device = self.selected_device.clone();
                let place = SignerApp::SideStore.pairing_file_path().unwrap_or_default();
                task(
                    Threads::One,
                    move || async move {
                        let device = device.ok_or("no device chosen")?;
                        let _sending = crate::busy::sending_when_open(); // a quit waits for it
                        crate::remote::setup::pairing_file(&device, &bundle_id, place).await
                    },
                    |sent| Message::SideStore(Box::Sent(sent)),
                )
            }
            Action::Close => {
                self.sidestore = None;
                Task::none()
            }
        }
    }

    /// The sign-in window's own steps; at its end (signed in, or cancelled) it closes and the Apple IDs are read
    /// again, and an install waiting for it goes ahead.
    fn sign_in(&mut self, id: window::Id, message: login_window::Message) -> Task<Message> {
        let Some(window) = self.login_windows.get_mut(&id) else {
            return Task::none();
        };
        let cancelled = matches!(message, login_window::Message::Cancel);
        let next = window.update(message);
        let signed_in = window.saved();
        if !signed_in && !cancelled {
            return next.map(move |message| Message::SignIn(id, message));
        }
        self.login_windows.remove(&id);
        self.store = Some(saved_settings());
        if signed_in {
            crate::app_updates::try_again();
        }
        if let Screen::Settings(page) = &mut self.screen {
            page.accounts_changed();
        }
        // A cancelled sign-in drops the install waiting for it too.
        if std::mem::take(&mut self.install_after_sign_in) && signed_in {
            let install = Message::Install(package::Message::RequestInstallation);
            return Task::batch([window::close(id), Task::done(install)]);
        }
        if self.main_window.is_none() {
            self.let_go_of_package(); // the main window was closed during the sign-in
        }
        window::close(id)
    }

    /// How big a window draws: the main one grows with its size, the sign-in windows don't.
    pub(crate) fn zoom(&self, id: window::Id) -> f32 {
        if self.login_windows.contains_key(&id) {
            return appearance::SCALE;
        }
        // Asked by iced at every size the window takes, before it is laid out at it.
        if let Some(size) = iced_winit::inner_size(id).filter(|_| self.main_window == Some(id)) {
            appearance::set_zoom(appearance::zoom_for(size, appearance::screen_fit()));
        }
        appearance::zoom()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let resized = subscriptions::resized().map(Message::Measure);
        #[cfg(target_os = "linux")]
        let resized = Subscription::batch([resized, subscriptions::resized().map(Message::Placed)]);
        // A preview shows only its fake devices.
        let devices = match preview::board() {
            Some(_) => Subscription::none(),
            None => Subscription::batch([
                subscriptions::devices(),
                subscriptions::wifi_phones(),
                subscriptions::apple_tvs(),
            ]),
        };
        let dropped_files = match (&self.add_certificate, &self.screen) {
            (Some(_), _) => subscriptions::dropped_into_box(),
            (None, Screen::Main(_)) => subscriptions::dropped_files(),
            _ => Subscription::none(),
        };
        let install_steps = match &self.screen {
            Screen::Progress(progress::ProgressScreen {
                steps: Some(steps), ..
            }) => subscriptions::install_progress(steps.clone())
                .map(|(words, done)| Message::Progress(progress::Message::Step(words, done))),
            _ => Subscription::none(),
        };
        let tab = event::listen_with(|event, status, _| match (event, status) {
            (
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(key::Named::Tab),
                    modifiers,
                    ..
                }),
                Status::Ignored,
            ) => Some(Message::TabPressed {
                shift: modifiers.shift(),
            }),
            (
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key,
                    physical_key,
                    modifiers,
                    ..
                }),
                Status::Ignored,
            ) if github_link::is_paste(&key, physical_key, modifiers) => Some(Message::PasteKey),
            _ => None,
        });
        // Settings asks the helper every 2 s while a sign-in waits, else every 30 s.
        let remote = match &self.screen {
            Screen::Settings(screen) if self.store.as_ref().is_some_and(|s| s.remote_refresh()) => {
                Subscription::run_with(
                    remote::poll_every(screen.remote.status()).as_secs(),
                    poll_ticks,
                )
            }
            _ => Subscription::none(),
        };
        // Each frame while the install screen's two views swap.
        let motion = match &self.screen {
            Screen::Install(screen) if screen.moving() => {
                window::frames().map(|now| Message::Install(package::Message::Frame(now)))
            }
            _ => Subscription::none(),
        };
        let windows = event::listen_with(|event, _status, id| match event {
            Event::Window(window::Event::CloseRequested) => Some(Message::HideWindow),
            Event::Window(window::Event::Rescaled(scale)) => Some(Message::Scaled(id, scale)),
            #[cfg(target_os = "linux")]
            Event::Window(window::Event::Focused) => Some(Message::Focused(id, true)),
            #[cfg(target_os = "linux")]
            Event::Window(window::Event::Unfocused) => Some(Message::Focused(id, false)),
            #[cfg(target_os = "linux")]
            Event::Window(window::Event::Moved(_)) => Some(Message::Placed(id)),
            // A sign-in window closed with its own button is a cancel (other windows are ignored).
            Event::Window(window::Event::Closed) => {
                Some(Message::SignIn(id, login_window::Message::Cancel))
            }
            _ => None,
        });
        let test_commands = match std::env::var("SIDELIGHT_TEST_COMMANDS") {
            Ok(path) if option_env!("SIDELIGHT_TEST_SWITCHES").is_some() => {
                Subscription::run_with(path, test_commands)
            }
            _ => Subscription::none(),
        };
        #[cfg(target_os = "macos")]
        let front = match self.main_window {
            Some(_) => Subscription::none(),
            None => subscriptions::front_ticks(),
        };
        #[cfg(not(target_os = "macos"))]
        let front = Subscription::none();
        #[cfg(not(target_os = "linux"))]
        let mode = iced::system::theme_changes().map(Message::ModeChanged);
        #[cfg(target_os = "linux")]
        let mode = subscriptions::desktop_mode();
        Subscription::batch([
            test_commands,
            devices,
            subscriptions::tray(),
            front,
            dropped_files,
            install_steps,
            subscriptions::tray_times(),
            subscriptions::update_ticks(),
            subscriptions::questions(),
            subscriptions::phone_installs(),
            subscriptions::marked_sign_ins(),
            subscriptions::later_starts(),
            windows,
            resized,
            tab,
            remote,
            motion,
            mode,
            window::open_events().map(Message::WindowOpened),
        ])
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        appearance::reading_order(appearance::pasting(self.view_window(window_id)))
    }

    fn view_window(&self, window_id: window::Id) -> Element<'_, Message> {
        if let Some(login_window) = self.login_windows.get(&window_id) {
            return login_window
                .view(self.look())
                .map(move |message| Message::SignIn(window_id, message));
        }
        let top = match self.screen {
            // Settings' header keeps to its page's width.
            Screen::Settings(_) | Screen::Device(_) | Screen::Server => {
                parts::middle(self.view_top_bar())
            }
            _ => self.view_top_bar(),
        };
        let mut page = vec![parts::gutter(top)];
        page.push(match &self.screen {
            Screen::Main(main) if !self.main_lines().is_empty() => responsive(|room| {
                let left = room.height - appearance::GAP;
                under_lines(
                    self.look(),
                    left,
                    main.room(),
                    self.main_lines(),
                    self.view_page(),
                )
            })
            .into(),
            _ => self.view_page(),
        });
        let margins = iced::Padding::new(appearance::MARGIN)
            .top(match self.screen {
                // Their top rows have a title and no Settings button.
                Screen::Settings(_) | Screen::Device(_) | Screen::Server => appearance::PAGE_TOP,
                _ => appearance::PAGE_TOP_GEAR,
            })
            .right(appearance::MARGIN - appearance::GUTTER);
        let base: Element<'_, Message> = container(column(page).spacing(appearance::GAP))
            .padding(margins)
            .into();
        // An install to a phone finishes first.
        let installing = matches!(&self.screen, Screen::Progress(p) if p.installing);
        // It waits for any other box (a pairing code half typed) to close.
        let settings_box = matches!(&self.screen, Screen::Settings(page)
            if page.guide.is_some() || page.enrollment.is_some() || page.tv_sync.is_some());
        let other_box = self.add_certificate.is_some()
            || self.github_link.is_some()
            || self.sidestore.is_some()
            || self.tv_pairing.is_some()
            || (self.update.is_some() && !installing)
            || settings_box
            || self.transfer.has_dialog()
            || matches!(&self.screen, Screen::Server if self.server.has_dialog());
        if self.questions.is_empty()
            && !installing
            && !other_box
            && let Some(email) = &self.sign_in_again
        {
            return stack![base, self.view_sign_in_again(email)].into();
        }
        if self.questions.is_empty()
            && let Some(add) = &self.add_certificate
        {
            let add = add.view(self.look(), &self.certificates);
            return stack![base, add.map(Message::Certificates)].into();
        }
        if let Some(link) = &self.github_link {
            return stack![base, link.view(self.look()).map(Message::GitHubLink)].into();
        }
        if let Some(open) = &self.sidestore {
            return stack![base, open.view(self.look()).map(Message::SideStore)].into();
        }
        if self.questions.is_empty()
            && let Some(dialog) = self.transfer.view(self.look())
        {
            // Keep Tab and pastes out of any field behind it.
            return stack![
                appearance::standby(false, base),
                dialog.map(Message::Transfer)
            ]
            .into();
        }
        match (self.questions.front(), &self.tv_pairing, &self.update) {
            (Some(question), _, _) => stack![base, self.view_question(question)].into(),
            (None, Some(pairing), _) => {
                stack![base, pairing.view(self.look()).map(Message::TvPairing)].into()
            }
            (None, None, Some(offer)) if !installing => {
                stack![base, offer.view(self.look()).map(Message::Update)].into()
            }
            _ => match &self.screen {
                Screen::Settings(page) if let Some(setup) = &page.enrollment => {
                    let dialog = setup.view(self.look(), &self.devices);
                    // Keep Tab and pastes out of device-name fields behind the secrets.
                    stack![
                        appearance::standby(false, base),
                        dialog
                            .map(settings::Message::Enrollment)
                            .map(Message::Settings)
                    ]
                    .into()
                }
                Screen::Settings(page) if let Some(sync) = &page.tv_sync => {
                    let dialog = sync.view(self.look()).map(settings::Message::TvSync);
                    stack![
                        appearance::standby(false, base),
                        dialog.map(Message::Settings)
                    ]
                    .into()
                }
                Screen::Server if let Some(dialog) = self.server.view_dialog(self.look()) => {
                    // Keep Tab and pastes out of the fields behind the owner token's.
                    stack![
                        appearance::standby(false, base),
                        dialog.map(Message::Server)
                    ]
                    .into()
                }
                Screen::Settings(page) if let Some(guide) = page.guide => {
                    stack![base, guide::view(self.look(), guide).map(Message::Settings)].into()
                }
                _ => base,
            },
        }
    }

    /// The main page's lines above its drop area: Apple's device service, and each phone to be trusted.
    fn main_lines(&self) -> Vec<Element<'_, Message>> {
        let Screen::Main(_) = &self.screen else {
            return Vec::new();
        };
        let look = self.look();
        let service = self.device_service.iter();
        let phones = self.untrusted.iter().filter_map(|(id, seen)| {
            let phone = self.devices.iter().find(|d| d.device_id == *id)?;
            trust::view(look, phone, *seen)
        });
        service
            .map(|setup| device_service::view(look, setup))
            .chain(phones)
            .collect()
    }

    fn view_page(&self) -> Element<'_, Message> {
        let look = self.look();
        let page = match &self.screen {
            // Runs its list into the scroll handle's gutter itself.
            Screen::Install(page) => {
                let device = self.selected_device.is_some();
                let row = self.sign_with_row(page);
                return page.view(look, device, &row).map(Message::Install);
            }
            Screen::Main(page) => {
                let free = self.github_link.is_none() && self.sidestore.is_none();
                let sidestore = self.selected_device.as_ref().is_some_and(phone_or_ipad);
                page.view(look, self.scale, free, sidestore)
                    .map(Message::Main)
            }
            Screen::Settings(page) => {
                return page
                    .view(
                        look,
                        &self.store,
                        &self.certificates,
                        &self.locale,
                        &self.wifi,
                    )
                    .map(Message::Settings);
            }
            Screen::Device(page) => {
                let linked = self.server.has_link();
                let moving = linked.then(|| self.transfer.moving(&page.device.udid));
                return page.view(look, moving.as_deref()).map(Message::DeviceView);
            }
            Screen::Server => return self.server.view(look).map(Message::Server),
            Screen::Progress(page) => page.view(look).map(Message::Progress),
        };
        parts::gutter(page)
    }

    /// A question before going on (a certificate reset, an app from another Apple ID), over the page it came from.
    fn view_question<'a>(&self, question: &'a ConfirmationRequest) -> Element<'a, Message> {
        use appearance::Symbol;
        let look = self.look();
        let title = parts::box_title(Symbol::Alert, look.amber_dot, question.title.clone());
        let words = parts::box_words(look, question.message.clone());
        // A question with rows: Revoke once one is picked.
        let go = match question.choices.is_empty() {
            true => (t!("continue").into(), Some(Message::Answered(true))),
            false => (
                t!("cert_choose_revoke").into(),
                question.chosen.map(|_| Message::Answered(true)),
            ),
        };
        let answers = parts::choices(
            look,
            (t!("cancel").into(), Some(Message::Answered(false))),
            go,
        );
        let mut body = column![title, container(words).padding(parts::indent(8.0, 16.0)),];
        if !question.choices.is_empty() {
            body = body.push(
                container(Self::view_choices(look, question)).padding(iced::padding::bottom(16)),
            );
        }
        parts::over_window(look, body.push(answers).width(Fill))
    }

    /// A question's rows, each with a ring that fills in when it's picked, its name and the line below.
    fn view_choices<'a>(
        look: appearance::Look,
        question: &'a ConfirmationRequest,
    ) -> Element<'a, Message> {
        use appearance::{INTER_MEDIUM, style};
        let rows = question
            .choices
            .iter()
            .enumerate()
            .map(|(i, (name, below))| {
                let picked = question.chosen == Some(i);
                let ring = container(container(Space::new()).width(8).height(8).style(move |_| {
                    container::Style {
                        background: picked.then(|| look.on_accent.into()),
                        border: iced::border::rounded(4),
                        ..Default::default()
                    }
                }))
                .center(18)
                .style(move |_| container::Style {
                    background: picked.then(|| look.gold_fill()),
                    border: iced::Border {
                        color: if picked { look.gold } else { look.dash },
                        width: 1.5,
                        radius: 9.0.into(),
                    },
                    ..Default::default()
                });
                let words = column![
                    parts::lined(
                        text(name.as_str())
                            .size(appearance::TEXT)
                            .font(INTER_MEDIUM)
                    ),
                    parts::lined(
                        text(below.as_str())
                            .size(appearance::TEXT_HELP)
                            .color(look.dim)
                    ),
                ]
                .spacing(2);
                button(row![ring, words].spacing(12).align_y(iced::Center))
                    .width(Fill)
                    .padding([9, 12])
                    .style(move |_, status| style::menu_row(look, picked, status))
                    .on_press(Message::Chose(i))
                    .into()
            });
        let list = column(rows).spacing(2).padding(4);
        container(scrollable(list).height(Shrink))
            .max_height(220)
            .style(move |_| style::group(look))
            .into()
    }

    fn on_update(&mut self, message: update::Message) -> Task<Message> {
        use std::sync::atomic::Ordering;
        match message {
            update::Message::Later => {
                // Close after a failure isn't Later: the box comes back with the next look.
                if matches!(&self.update, Some(o) if o.stage == update::Stage::Offered) {
                    crate::self_update::later();
                }
                self.update = None;
            }
            update::Message::WhatsNew => {
                if let Some(offer) = &self.update {
                    let page = format!("{}/releases/tag/v{}", general::GITHUB_URL, offer.version);
                    general::open_page(page);
                }
            }
            update::Message::Update => {
                let Some(offer) = &mut self.update else {
                    return Task::none();
                };
                let release = self
                    .update_found
                    .clone()
                    .filter(|r| r.version == offer.version);
                let total = release.as_ref().map_or(0, |r| r.file.size);
                offer.stage = update::Stage::Downloading { done: 0, total };
                self.update_cancel = Default::default();
                return crate::self_update::run(release, self.update_cancel.clone());
            }
            update::Message::Cancel => self.update_cancel.store(true, Ordering::Relaxed),
            update::Message::Show => {
                if let Some(release) = &self.update_found
                    && self.update.is_none()
                {
                    self.update = Some(update::UpdateBox::new(
                        release.version.clone(),
                        update::summary_in_use(&release.summary),
                        update::Stage::Offered,
                    ));
                }
                return Task::done(Message::ShowWindow);
            }
        }
        Task::none()
    }

    /// GitHub's answer. The tray says so while a newer Sidelight waits.
    fn update_found(
        &mut self,
        found: Option<sidelight_utils::self_update::Release>,
    ) -> Task<Message> {
        self.update_checked = Some(std::time::Instant::now());
        let changed =
            self.update_found.as_ref().map(|r| &r.version) != found.as_ref().map(|r| &r.version);
        self.update_found = found;
        let read = match changed {
            true => self.update_tray(),
            false => Task::none(),
        };
        self.offer_update();
        read
    }

    /// The box for the newer Sidelight, unless Later was chosen less than a day ago or an update is under way; told
    /// once by a notification if Sidelight waits in the tray.
    fn offer_update(&mut self) {
        let Some(release) = &self.update_found else {
            return;
        };
        let busy = self
            .update
            .as_ref()
            .is_some_and(|o| o.stage != update::Stage::Offered);
        if busy || crate::self_update::waiting_after_later() {
            return;
        }
        self.update = Some(update::UpdateBox::new(
            release.version.clone(),
            update::summary_in_use(&release.summary),
            update::Stage::Offered,
        ));
        if crate::self_update::first_telling(&release.version) && self.main_window.is_none() {
            let title = t!("update_title", version = &release.version);
            crate::notices::show(&title, &t!("update_notice"));
        }
    }

    /// Hourly while the switch is on: GitHub asked again once a day has passed; the box back once Later's day is up.
    fn update_tick(&mut self) -> Task<Message> {
        if !self.store.as_ref().is_some_and(|s| s.check_updates()) {
            return Task::none();
        }
        let due = self
            .update_checked
            .is_none_or(|at| at.elapsed() >= crate::self_update::DAY);
        if due {
            return crate::self_update::check();
        }
        self.offer_update();
        Task::none()
    }

    /// Back to the start unless an install is running or waiting for a sign-in, so the chosen
    /// app's work folder (12 GB for a big game) isn't kept while Sidelight waits in the menu bar.
    /// An install from the phone: shown as if Install had been pressed here when the window is open on its first
    /// page with nothing in hand (and gone a few seconds after it ends), otherwise only in the tray.
    fn phone_install(&mut self, heard: crate::phone_install::Heard) -> Task<Message> {
        use crate::phone_install::Heard;
        let idle = matches!(&self.screen, Screen::Main(page) if !page.opening())
            && self.main_window.is_some()
            && self.questions.is_empty()
            && !self.install_after_sign_in;
        if let Heard::Started {
            steps,
            app,
            icon,
            device,
            apple_id_signed,
        } = heard
            && idle
        {
            let icon = icon.and_then(|data| package::icon_handle_from_bytes(&data));
            let mut page =
                progress::ProgressScreen::started(steps, app, icon, Some(device), apple_id_signed);
            page.from_phone = true;
            self.screen = Screen::Progress(page);
        }
        Task::done(Message::UpdateTray)
    }

    fn let_go_of_package(&mut self) -> bool {
        let installing = matches!(&self.screen, Screen::Progress(p) if p.installing);
        if installing || self.install_after_sign_in {
            return false;
        }
        self.go_home();
        true
    }

    /// Settings shows the chosen device: when another is chosen, or it is unplugged, its name and apps instead.
    fn settings_device_changed(&mut self) -> Task<Message> {
        match &mut self.screen {
            Screen::Settings(screen) => screen
                .device_changed(self.selected_device.clone())
                .map(Message::Settings),
            // Apps and Profiles follows the device menu: another device is read; this Mac goes back to Settings.
            // Its own device only dropped off (a phone on Wi-Fi, as it locks): the page stays, and reads it again on its return.
            Screen::Device(page) if self.chosen.as_deref() == Some(page.device.udid.as_str()) => {
                let back = self
                    .selected_device
                    .clone()
                    .filter(|d| d.udid == page.device.udid);
                // Back, or reached another way (on Wi-Fi once its cable is out): reached as it is now from here on.
                match back {
                    Some(device) => {
                        if !page.reached(device.clone()) {
                            return Task::none();
                        }
                        self.read_device(device)
                    }
                    None => {
                        page.away = true;
                        Task::none()
                    }
                }
            }
            Screen::Device(page) => match self.selected_device.clone() {
                Some(device) if !device.is_mac => {
                    *page = device_view::DeviceScreen::new(device.clone());
                    self.read_device(device)
                }
                _ => {
                    self.back();
                    self.settings_device_changed()
                }
            },
            _ => Task::none(),
        }
    }

    /// The main page, letting go of the chosen app. Its work folder (12 GB for a big game) is removed on another
    /// thread, so the window keeps responding, once any install using it ends.
    fn go_home(&mut self) {
        let start = Screen::Main(Default::default());
        let old = (
            self.install_page.take(),
            self.before_settings.take(),
            self.before_device.take(),
            self.before_server.take(),
            std::mem::replace(&mut self.screen, start),
        );
        self.server.close();
        std::thread::spawn(move || drop(old));
    }
}

/// The clipboard's text, by Sidelight's own link where the window library's finds none (`appearance::own_paste`).
fn paste() -> Task<Option<String>> {
    iced::clipboard::read().map(|text| {
        text.filter(|text| !text.is_empty())
            .or_else(appearance::own_paste)
    })
}

/// Windows' title bar in the window's own colour, its words in the text's, dark or light with the computer.
/// Its background too (winit sets none).
fn colour_title_bar(id: window::Id, look: appearance::Look) -> Task<Message> {
    #[cfg(windows)]
    return window::run(id, move |w| {
        use window::raw_window_handle::RawWindowHandle;
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DwmSetWindowAttribute,
        };
        use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GCLP_HBRBACKGROUND, SetClassLongPtrW};
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        // A COLORREF: 0x00BBGGRR.
        let colorref = |c: iced::Color| {
            let [r, g, b, _] = c.into_rgba8();
            u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16
        };
        let set = |attribute, value: u32| unsafe {
            DwmSetWindowAttribute(
                handle.hwnd.get() as _,
                attribute as u32,
                (&raw const value).cast(),
                4,
            );
        };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(look.dark));
        set(DWMWA_CAPTION_COLOR, colorref(look.bg));
        set(DWMWA_TEXT_COLOR, colorref(look.text));
        // The brush before was ours, or none: the windows share a class.
        unsafe {
            let brush = CreateSolidBrush(colorref(look.bg));
            let before = SetClassLongPtrW(handle.hwnd.get() as _, GCLP_HBRBACKGROUND, brush as _);
            DeleteObject(before as _);
        }
    })
    .discard();
    #[cfg(not(windows))]
    {
        let _ = (id, look);
        Task::none()
    }
}

/// Downloads a file the Install from GitHub box chose, telling it the bytes so far and, at the end, where it is.
/// A source's icons, a few at a time from their own sites, while the list is open; never kept on disk.
fn source_icons(
    source: String,
    icons: Vec<(usize, String)>,
    going: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Task<Message> {
    use iced::futures::{StreamExt, channel::mpsc, stream};
    use std::sync::atomic::Ordering::Relaxed;
    const MOST: usize = 2_000_000;
    let messages = iced::stream::channel(100, move |output: mpsc::Sender<Message>| async move {
        let (tx, rx) = mpsc::unbounded::<Message>();
        let _ = crate::background::run(crate::background::Threads::One, move || async move {
            let fetched = stream::iter(icons).map(|(i, url)| {
                let going = going.clone();
                async move {
                    if !going.load(Relaxed) {
                        return None;
                    }
                    let bytes = sidelight_utils::app_sources::fetch_small(&url, MOST)
                        .await
                        .ok()?;
                    Some((i, package::small_icon_handle(&bytes)?))
                }
            });
            let mut fetched = fetched.buffer_unordered(4);
            while let Some(got) = fetched.next().await {
                if let Some((i, icon)) = got {
                    let icon = github_link::Message::Icon(source.clone(), i, icon);
                    let _ = tx.unbounded_send(Message::GitHubLink(icon));
                }
            }
        });
        let _ = rx.map(Ok).forward(output).await;
    });
    Task::run(messages, |message| message)
}

/// An iPhone or iPad: what Install SideStore is for.
fn phone_or_ipad(device: &Device) -> bool {
    !device.is_mac && !device.apple_tv
}

/// A window's picture saved as PPM, for test builds' pictures.
fn save_shot(shot: &window::Screenshot, path: &std::path::Path) {
    let (w, h) = (shot.size.width, shot.size.height);
    let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
    for px in shot.rgba.chunks_exact(4) {
        ppm.extend_from_slice(&px[..3]);
    }
    if let Err(e) = std::fs::write(path, ppm) {
        log::error!("Preview picture not saved: {e}");
    }
}

fn install_page(app: sidelight_utils::Package) -> Screen {
    let options = crate::install::start_options(&app);
    Screen::Install(package::PackageScreen::new(Some(app), options))
}

/// What a box says of a download that didn't open: no room, or that it isn't an app.
fn unopened_download(e: sidelight_utils::Error) -> String {
    log::warn!("A download didn't open as an app: {e}");
    match e {
        sidelight_utils::Error::NoRoom(_) => plain_error::package_error(&e),
        _ => t!("github_refused_not_an_app").into(),
    }
}

/// A downloaded app opened, copied into its own work folder so the download can go at once.
fn open_download(
    file: std::path::PathBuf,
    opened: fn(Result<sidelight_utils::Package, String>) -> Message,
) -> Task<Message> {
    crate::background::task(
        crate::background::Threads::One,
        move || async move {
            let app = sidelight_utils::Package::new(file.clone()).map_err(unopened_download);
            crate::app_updates::let_go(&file);
            app
        },
        opened,
    )
}

/// A checksummed download into App Updates' folder, its bytes so far as `done` and its end as `finished`.
fn github_download(
    file: sidelight_utils::self_update::Download,
    ending: String,
    going: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: fn(u64) -> Message,
    finished: fn(Result<std::path::PathBuf, String>) -> Message,
) -> Task<Message> {
    use iced::futures::{StreamExt, channel::mpsc};
    let messages = iced::stream::channel(100, move |output: mpsc::Sender<Message>| async move {
        let (tx, rx) = mpsc::unbounded::<Message>();
        let _ = crate::background::run(crate::background::Threads::One, move || async move {
            let (size, mut shown) = (file.size, 0);
            let into = crate::app_updates::downloads_folder();
            let got = crate::app_updates::fetch(&file, &ending, &into, |bytes| {
                if bytes >= shown + 500_000 || bytes == size {
                    shown = bytes;
                    let _ = tx.unbounded_send(done(bytes));
                }
                going.load(std::sync::atomic::Ordering::Relaxed)
            })
            .await;
            let _ = tx.unbounded_send(finished(got.map_err(crate::app_updates::said)));
        });
        let _ = rx.map(Ok).forward(output).await;
    });
    Task::run(messages, |message| message)
}

/// The main page under its lines, `left` high together. The drop area keeps the `room` its words need: of the lines, as
/// many as fit whole; the rest scroll.
fn under_lines<'a>(
    look: appearance::Look,
    left: f32,
    room: (f32, f32),
    lines: Vec<Element<'a, Message>>,
    page: Element<'a, Message>,
) -> Element<'a, Message> {
    let (least, clear) = room;
    let lines = column(lines).spacing(appearance::GAP);
    let lines = parts::page_list(look, "main-lines", lines, 1.0, 1.0);
    let lines = appearance::whole_parts(clear, lines.height(Shrink));
    column![container(lines).max_height(left - least), page]
        .spacing(appearance::GAP)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_is_no_app_unless_the_disk_is_why() {
        rust_i18n::set_locale("en");
        let full = unopened_download(sidelight_utils::Error::NoRoom(5_000_000_000));
        assert_eq!(full, t!("phone_file_no_space", size = "5.0 GB"));
        let other = unopened_download(sidelight_utils::Error::PackageInfoPlistMissing);
        assert_eq!(other, t!("github_refused_not_an_app"));
    }

    #[test]
    fn a_device_that_answers_late_replaces_its_silent_entry() {
        let silent = |id| {
            let mut device = Device::saved("", "TV", false, false);
            device.device_id = id;
            device.usbmuxd_device = Some(idevice::usbmuxd::UsbmuxdDevice {
                connection_type: idevice::usbmuxd::Connection::Usb,
                udid: "TV".into(),
                device_id: id,
            });
            device
        };
        let (mut listed, mut chosen) = (vec![silent(1), silent(2)], Some(silent(2)));
        let mut tv = Device::saved("Den", "TV", false, true);
        tv.device_id = 2;
        assert!(answered(&mut listed, &mut chosen, &tv));
        assert!(!listed[0].apple_tv && listed[1].apple_tv && chosen.unwrap().apple_tv);
        assert!(!answered(&mut listed[..1], &mut None, &tv), "gone");
        assert!(!answered(&mut listed, &mut None, &tv), "it has answered");
        let mut other = silent(2);
        other.udid = "PHONE".into();
        assert!(
            !answered(&mut [other], &mut None, &tv),
            "its number is another's"
        );
    }

    #[test]
    fn a_change_that_isnt_saved_is_said_and_not_shown() {
        rust_i18n::set_locale("en");
        let dir = std::env::temp_dir().join(format!("saved-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let _ = crate::notices::shown();

        let mut store = Some(AccountStore::default());
        let on = |s: &mut AccountStore| s.set_remote_refresh_sync(true);
        assert!(change_settings_in(&file, &mut store, on));
        assert!(store.as_ref().unwrap().remote_refresh());
        assert!(crate::notices::shown().is_empty());

        // A settings file it can't read is never written over.
        std::fs::write(&file, "torn").unwrap();
        let off = |s: &mut AccountStore| s.set_remote_refresh_sync(false);
        assert!(!change_settings_in(&file, &mut store, off));
        assert!(store.as_ref().unwrap().remote_refresh());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "torn");
        let said = crate::notices::shown();
        assert_eq!(said.len(), 1);
        let start = "Sidelight couldn't save its settings: ";
        assert_eq!(said[0], format!("{start}the settings file is damaged"));
        // Starting with it looks like no settings at all, so that is said too.
        assert!(settings_at_start(&file).0.accounts().is_empty());
        let start = "Sidelight couldn't read its settings: ";
        assert_eq!(
            crate::notices::shown(),
            [format!("{start}the settings file is damaged")]
        );
        // Kept aside, so settings save again.
        let aside = dir.join("accounts.unreadable.json");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "torn");
        assert!(change_settings_in(&file, &mut store, off));
        std::fs::write(&file, b"\xff\xfe").unwrap();
        settings_at_start(&file);
        assert_eq!(
            crate::notices::shown(),
            [format!("{start}the settings file is damaged")]
        );
        let second = dir.join("accounts.unreadable-2.json");
        assert_eq!(std::fs::read(&second).unwrap(), b"\xff\xfe");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "torn"); // the first kept too
        settings_at_start(&file); // no file: nothing to say
        assert!(crate::notices::shown().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
