//! Test builds only (made with SIDELIGHT_TEST_SWITCHES): the app put into one of the design's numbered screens
//! with fake data, so it can be photographed beside it. `SIDELIGHT_PREVIEW_BOARD` = the number,
//! `SIDELIGHT_PREVIEW_MODE` = `dark` or `light`, `SIDELIGHT_PREVIEW_LONG` = 1 for 40-character names,
//! `_THREE` = 1 for screen 13's 3-app limit, `_PHONES` = how many trusted phones screen 19 has, `_TRUST` the Trust
//! line. Also `_WIFI` (Settings' Wi-Fi row), `_MENU` (screen 14's open menu), `_SAID` (18 and 19's longest messages, or
//! 18's `locked`, `after-code`, `service`, `not-finished`, `not-saved`), `_RESET` (15 to 17: Reset pressed), `_BLOCKED` (13 failed by Apple's block), `_LOST` (13's cable pulled), `_TV` (an Apple TV listed) and
//! `_PAIRING` (its pairing box); `_SIGNED_OUT=later` and `_AGAIN` (18) for an ended sign-in.
//! `_CERT`: your own certificate, made up: `empty`, `box`, `one` on 14; `menu`, `chosen`, `missing` on 7 (with `_TV`),
//! and the other refusals there: `notv`, `revoked`; `oneapp`: a one-app profile. `_SAID=unreachable` or `anisette` on 18 and 19: no connection.
use iced::Task;
use iced::theme::Mode;
use idevice::usbmuxd::{Connection, UsbmuxdDevice};
use rust_i18n::t;
use sidelight_utils::Device;

use super::{Message, Screen, Sidelight, general, package, progress, settings};

/// As long as SideStore's own, so its QR code is as large.
const TUNNEL: &str = "[Interface]
PrivateKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
Address = 10.7.0.10/24
[Peer]
PublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
AllowedIPs = 10.7.0.1/32
Endpoint = 127.0.0.1:51820
PersistentKeepalive = 25";

pub fn board() -> Option<u8> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    std::env::var("SIDELIGHT_PREVIEW_BOARD").ok()?.parse().ok()
}

/// Apps and Profiles' tab on `board`.
pub fn tab(board: u8) -> super::device_view::Tab {
    match board {
        22 => super::device_view::Tab::Apps,
        23 => super::device_view::Tab::Profiles,
        _ => super::device_view::Tab::Info,
    }
}

/// The wait before the picture: `SIDELIGHT_PREVIEW_WAIT` (ms), else `ms`.
pub fn wait_before_shot(ms: u64) -> Task<Message> {
    wait(
        std::env::var("SIDELIGHT_PREVIEW_WAIT")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .unwrap_or(ms),
    )
}

/// `SIDELIGHT_PREVIEW_SCREEN=<height>`: the sign-in window as on a Wayland screen that high.
pub fn placed(
    room: Option<crate::window_place::Room>,
    screen: Option<f32>,
) -> super::windows::login_window::Message {
    let short = option_env!("SIDELIGHT_TEST_SWITCHES")
        .and_then(|_| std::env::var("SIDELIGHT_PREVIEW_SCREEN").ok()?.parse().ok())
        .map(|height: f32| height / crate::appearance::SCALE);
    let room = room.filter(|_| short.is_none());
    super::windows::login_window::Message::Placed(room, short.or(screen))
}

pub fn mode() -> Option<Mode> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    match std::env::var("SIDELIGHT_PREVIEW_MODE").ok()?.as_str() {
        "dark" => Some(Mode::Dark),
        "light" => Some(Mode::Light),
        _ => None,
    }
}

/// Waits `ms` off the window's thread.
pub fn wait<T: Send + 'static>(ms: u64) -> Task<T> {
    Task::future(async move {
        let (tx, rx) = futures::channel::oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            let _ = tx.send(());
        });
        let _ = rx.await;
    })
    .discard()
}

/// A frame `t` seconds into a transition: `SIDELIGHT_PREVIEW_FRAMES` = a file it is added to, to measure smoothness;
/// `SIDELIGHT_PREVIEW_HOLD` = seconds the motion stops at, to photograph one moment. Gives the time to draw.
pub fn frame(t: f32) -> f32 {
    if option_env!("SIDELIGHT_TEST_SWITCHES").is_none() {
        return t;
    }
    if let Some(path) = std::env::var_os("SIDELIGHT_PREVIEW_FRAMES") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{t:.4}");
        }
    }
    std::env::var("SIDELIGHT_PREVIEW_HOLD")
        .ok()
        .and_then(|h| h.parse().ok())
        .map_or(t, |h: f32| t.min(h))
}

fn long() -> bool {
    std::env::var_os("SIDELIGHT_PREVIEW_LONG").is_some()
}

const EXPIRED: &str = "Error: Developer API error 1100: Your session has expired. Please log in.";
const LOST: &str = "Install error: Idevice error: device socket io failed";
const NOT_TRUSTED: &str = "Idevice error: unexpected response from device: missing PairRecordData in pair record response";
const BLOCKED: &str = "Install error: Idevice error: Operation failed: Failed to verify code signature of \
    /private/var/installd/Library/Caches/temp.Ab12/extracted/Payload/App.app : 0xe8008024 (The provisioning profile is \
    banned.)";

/// Apple's own words for its limit of 3 apps from a free Apple ID (as a tester met them), with fake apps.
pub const THREE_APPS: &str = "This device has reached the maximum number of installed apps using a free developer \
    profile: {(\n    \"com.example.one\",\n    \"com.example.two\",\n    \"com.example.three\"\n)}";

fn device(name: &str, udid: &str, id: u32, connection: Connection, tablet: bool) -> Device {
    let mut device = Device::saved(name, udid, false, false);
    (device.device_id, device.tablet) = (id, tablet);
    device.usbmuxd_device = Some(UsbmuxdDevice {
        connection_type: connection,
        udid: udid.into(),
        device_id: id,
    });
    device
}

/// The previews' fake iPhone 17 (on the cable) and iPad Air (on Wi-Fi).
pub fn devices() -> Vec<Device> {
    let phone = if long() {
        "iPhone 17 Pro Max of the Design Studio"
    } else {
        "iPhone 17"
    };
    vec![
        device(
            phone,
            "00008150-001A2B3C4D5E6F70",
            1,
            Connection::Usb,
            false,
        ),
        device(
            "iPad Air",
            "00008103-001122334455667A",
            2,
            Connection::Network([192, 168, 1, 20].into()),
            true,
        ),
    ]
}

impl Sidelight {
    /// Puts the app in preview screen `board`'s state; returns what has to happen next (an app dropped in, a page
    /// scrolled).
    pub(super) fn preview_board(&mut self, board: u8) -> Task<Message> {
        self.devices = if board == 5 { Vec::new() } else { devices() };
        self.selected_device = self.devices.first().cloned();
        if let Ok(tv) = std::env::var("SIDELIGHT_PREVIEW_TV") {
            let living = Device::apple_tv(
                "Living Room".into(),
                "00008110-000A1B2C3D4E5F60".into(),
                None,
            );
            self.devices.push(living.clone());
            if tv == "chosen" {
                self.selected_device = Some(living);
            }
        }
        // `SIDELIGHT_PREVIEW_STEPS=iphone|ipad|ipad-dev` (Developer Mode on): board 12 finishes SideStore's first
        // install on that device, its steps listed; LiveContainer's with `live-` in front.
        let steps = std::env::var("SIDELIGHT_PREVIEW_STEPS").ok().map(|on| {
            use super::sidestore::{PhoneSteps, Store};
            let live = on.strip_prefix("live-");
            PhoneSteps {
                store: live.map_or(Store::SideStore, |_| Store::LiveContainer),
                tablet: live.unwrap_or(&on).starts_with("ipad"),
                developer_mode: Some(on.ends_with("-dev")),
                asks_trust: !on.ends_with("-dev"),
                tunnel: Some(TUNNEL.into()),
                udid: String::new(),
            }
        });
        if steps.as_ref().is_some_and(|s| s.tablet) {
            self.selected_device = self.devices.get(1).cloned();
        }
        if let Some(device) = &self.selected_device {
            let name = super::top_bar::name(device);
            self.sidestore = super::sidestore::SideStoreBox::preview(name, device.tablet);
        }
        let certificate = certificate_preview();
        if let Some(shown) = &certificate {
            self.preview_certificates(shown);
        }
        self.tv_pairing = super::tv_pairing::preview();
        self.phone_pairing = super::phone_pairing::preview();
        self.opened -= super::phone_pairing::OFFER_AFTER;
        if std::env::var("SIDELIGHT_PREVIEW_SIGNED_OUT").as_deref() == Ok("later") {
            self.put_off.insert("name@example.com".into());
        }
        for (at, seen) in super::trust::preview().into_iter().enumerate() {
            if at >= self.devices.len() {
                let id = at as u32 + 1;
                let more = device(
                    "iPad mini",
                    &format!("more-{id}"),
                    id,
                    Connection::Usb,
                    true,
                );
                self.devices.push(more);
            }
            self.untrusted.insert(self.devices[at].device_id, seen);
        }
        if let (Some(state), Some(phone)) = (super::wifi::preview(), self.devices.first()) {
            self.wifi.insert(phone.udid.clone(), state);
        }
        let ipa = || std::env::var_os("SIDELIGHT_PREVIEW_IPA").map(std::path::PathBuf::from);
        let device = self.selected_device.clone();
        // The fake app's icon, from the design's test app.
        let icon = ipa()
            .and_then(|path| sidelight_utils::Package::new(path).ok())
            .and_then(|p| {
                p.app_icon_data
                    .as_ref()
                    .and_then(|data| package::icon_handle_from_bytes(data))
            });
        let progress = |status: &str, value: i32| {
            let mut screen = progress::ProgressScreen::default();
            screen.status = status.into();
            screen.progress = value;
            screen.installing = true;
            screen.app = "Pixel Arcade".into();
            screen.icon = icon.clone();
            screen.device = device.clone();
            screen.apple_id_signed = true;
            screen.to_file = std::env::var_os("SIDELIGHT_PREVIEW_EXPORT").is_some();
            Screen::Progress(screen)
        };
        match board {
            3 => Task::done(Message::Main(general::Message::Hovered(true))),
            4 => Task::done(Message::DeviceMenu(true)),
            // `SIDELIGHT_PREVIEW_DEVICE_SERVICE=none`: a Mac's, without that line.
            5 if std::env::var("SIDELIGHT_PREVIEW_DEVICE_SERVICE").as_deref() == Ok("none") => {
                Task::none()
            }
            5 => {
                self.device_service = Some(
                    super::device_service::preview()
                        .unwrap_or(super::device_service::Setup::Missing),
                );
                Task::none()
            }
            // `SIDELIGHT_PREVIEW_CHOOSE`: an install paused at the Apple ID's step, asking which of other tools'
            // certificates to revoke.
            10 if std::env::var_os("SIDELIGHT_PREVIEW_CHOOSE").is_some() => {
                self.screen = progress(&t!("cert_choose_title"), 20);
                let day = |d: u64| {
                    std::time::SystemTime::now() - std::time::Duration::from_secs(d * 86_400)
                };
                let made = |d: u64| {
                    let date = super::remote::date_with_year(day(d).into(), &rust_i18n::locale());
                    t!("cert_choose_made", made = date).to_string()
                };
                let (mut request, _) = crate::certificate_reset::ConfirmationRequest::with_choices(
                    &t!("cert_choose_title"),
                    &t!("cert_choose_message"),
                    vec![
                        ("iloader".into(), made(59)),
                        ("MacBook Air".into(), made(10)),
                    ],
                );
                // `=picked`: the first row picked, Revoke ready.
                if std::env::var("SIDELIGHT_PREVIEW_CHOOSE").is_ok_and(|v| v == "picked") {
                    request.chosen = Some(0);
                }
                Task::done(Message::Asked(request))
            }
            // The app read here, so what follows comes after it: Auto Refresh on, as in the design; 8 with More
            // options (a second on, so the scroll handle still shows at the shot), 9 scrolled to its end with Signing
            // open.
            7..=10 => {
                let Some(mut app) = ipa().and_then(|path| sidelight_utils::Package::new(path).ok())
                else {
                    return Task::none();
                };
                if std::env::var_os("SIDELIGHT_PREVIEW_ADDONS").is_some() {
                    app.addons = made_up_addons();
                }
                let install = |m: package::Message| Task::done(Message::Install(m));
                let refresh = std::env::var_os("SIDELIGHT_PREVIEW_REFRESH_OFF").is_none();
                let mut open = Task::done(Message::Main(general::Message::Opened(app))).chain(
                    install(package::Message::Set(package::Flag::AutoRefresh, refresh)),
                );
                // `SIDELIGHT_PREVIEW_ADDONS_OFF=0,2`: those add-ons unticked; `all`: Remove All pressed.
                let off = std::env::var("SIDELIGHT_PREVIEW_ADDONS_OFF").unwrap_or_default();
                if off == "all" {
                    open = open.chain(install(package::Message::AllAddons));
                }
                for place in off.split(',').filter_map(|n| n.parse().ok()) {
                    open = open.chain(install(package::Message::Addon(place)));
                }
                let more = wait(1000).chain(install(package::Message::MoreOptions));
                match board {
                    // `SIDELIGHT_PREVIEW_CLOSE`: More options opened and closed again first, to time the closing.
                    7 if std::env::var_os("SIDELIGHT_PREVIEW_CLOSE").is_some() => open
                        .chain(more)
                        .chain(wait(2000))
                        .chain(install(package::Message::MoreOptions)),
                    7 if certificate.as_deref() == Some("menu") => open.chain(install(
                        package::Message::Menu(Some(package::Choice::SignWith)),
                    )),
                    7 => open,
                    8 => open.chain(more),
                    // `SIDELIGHT_PREVIEW_OTHER`: a longer question: `earlier` or `replace`, for a copy already there; else
                    // an app from another Apple ID.
                    10 => open.chain(Task::done(Message::Asked({
                        let (app, other, device) = ("Pixel Arcade", "Pixel Garden", "iPhone 17");
                        let (title, message) =
                            match std::env::var("SIDELIGHT_PREVIEW_OTHER").as_deref() {
                                Ok("earlier") => (
                                    t!("earlier_copy_title", other = other),
                                    t!(
                                        "earlier_copy_message",
                                        other = other,
                                        device = device,
                                        app = app
                                    ),
                                ),
                                Ok("replace") => (
                                    t!("replace_app_title", other = other),
                                    t!(
                                        "replace_app_message",
                                        other = other,
                                        device = device,
                                        app = app,
                                        id = "com.example.app"
                                    ),
                                ),
                                Ok(_) => (
                                    t!("other_id_title"),
                                    t!("other_id_message", device = device, team = "ABCDE12345"),
                                ),
                                Err(_) => {
                                    let ends = std::time::Duration::from_secs(200 * 86_400);
                                    let ends = std::time::SystemTime::now() + ends;
                                    (
                                        t!("cert_reset_title"),
                                        crate::certificate_reset::message(ends).into(),
                                    )
                                }
                            };
                        crate::certificate_reset::ConfirmationRequest::new(&title, &message).0
                    }))),
                    _ => open
                        .chain(more)
                        .chain(wait(700))
                        .chain(iced::widget::operation::snap_to_end(package::OPTIONS))
                        .chain(install(package::Message::Menu(Some(
                            package::Choice::Signing,
                        )))),
                }
            }
            11 => {
                // `SIDELIGHT_PREVIEW_ASLEEP=1`: waiting for a locked phone to wake.
                self.screen = match std::env::var_os("SIDELIGHT_PREVIEW_ASLEEP") {
                    Some(_) => progress(&t!("progress_waking", phone = "iPhone 17"), 10),
                    None => progress(&t!("progress_signing"), 70),
                };
                Task::none()
            }
            12 => {
                // The last step at 100 finishes the screen.
                self.screen = progress(&t!("progress_installing_step"), 90);
                if let Screen::Progress(page) = &mut self.screen
                    && steps.is_some()
                {
                    page.app = "SideStore".into();
                    *page = std::mem::take(page).with_phone_steps(steps);
                }
                let note = std::env::var_os("SIDELIGHT_PREVIEW_NOPAIRING").map(|_| {
                    let note = t!("progress_no_pairing", device = "iPhone 17").to_string();
                    Task::done(Message::Progress(progress::Message::Step(
                        note,
                        progress::NOTE,
                    )))
                });
                note.unwrap_or_else(Task::none)
                    .chain(Task::done(Message::Progress(progress::Message::Step(
                        t!("progress_installing_step").to_string(),
                        100,
                    ))))
            }
            13 => {
                self.screen = progress(&t!("progress_installing_step"), 80);
                Task::done(Message::Progress(progress::Message::Failed(
                    if std::env::var_os("SIDELIGHT_PREVIEW_THREE").is_some() {
                        THREE_APPS
                    } else if !super::trust::preview().is_empty() {
                        NOT_TRUSTED
                    } else if std::env::var_os("SIDELIGHT_PREVIEW_BLOCKED").is_some() {
                        BLOCKED
                    } else if std::env::var_os("SIDELIGHT_PREVIEW_LOST").is_some() {
                        LOST
                    } else {
                        EXPIRED
                    }
                    .into(),
                )))
            }
            // Fake teams (two, so the picker shows) and, on 17, the phone's apps that take a pairing file.
            14..=17 => {
                let settings = |m: settings::Message| Task::done(Message::Settings(m));
                let team = |name: &str, id: &str| settings::Team {
                    name: name.into(),
                    id: id.into(),
                };
                let teams = vec![
                    team("Personal Team", "A1B2C3D4E5"),
                    team("Example Studio", "F6G7H8J9K0"),
                ];
                let apps = ["com.SideStore.SideStore", "com.kdt.livecontainer"]
                    .map(|id| sidelight_utils::SignerAppReal::from_bundle_identifier(Some(id)));
                Task::done(Message::OpenSettings)
                    .chain(settings(settings::Message::TeamsLoaded(
                        "name@example.com".into(),
                        teams,
                    )))
                    .chain(match board {
                        // `none`: Settings' top with no menu open.
                        14 if std::env::var("SIDELIGHT_PREVIEW_MENU").as_deref() == Ok("none") => {
                            Task::none()
                        }
                        14 => settings(settings::Message::Menu(Some(
                            match std::env::var("SIDELIGHT_PREVIEW_MENU").as_deref() {
                                Ok("language") => settings::Menu::Language,
                                Ok("team") => settings::Menu::Team,
                                _ => settings::Menu::Account(0),
                            },
                        ))),
                        // Scrolled as in the design; 17 to the end (`snap_to_end` doesn't take here).
                        15..=17 => {
                            let apps = settings(settings::Message::Device(
                                super::utilities::Message::AppsLoaded(
                                    devices()[0].udid.clone(),
                                    Ok(apps.into()),
                                ),
                            ));
                            // In points from the page's top.
                            let y = std::env::var("SIDELIGHT_PREVIEW_SCROLL")
                                .ok()
                                .and_then(|y| y.parse().ok())
                                .unwrap_or([208.0, 272.5, 10_000.0][board as usize - 15]);
                            // Troubleshooting's Reset pressed (the preview's own data folder).
                            let reset = match std::env::var_os("SIDELIGHT_PREVIEW_RESET") {
                                Some(_) => settings(settings::Message::ResetAnisetteData),
                                None => Task::none(),
                            };
                            (if board == 17 { apps } else { Task::none() })
                                .chain(reset)
                                .chain(wait(500))
                                .chain(iced::widget::operation::scroll_to(
                                    settings::SCROLL,
                                    iced::widget::scrollable::AbsoluteOffset {
                                        x: None,
                                        y: Some(y),
                                    },
                                ))
                                // `remote`, `phone` or `library`: its Show me how box open; `usb` or `tv`: the server's set-up box.
                                .chain(match std::env::var("SIDELIGHT_PREVIEW_GUIDE").as_deref() {
                                    Ok("remote") => settings(settings::Message::Guide(Some(
                                        super::guide::Guide::Remote,
                                    ))),
                                    Ok("phone") => settings(settings::Message::Guide(Some(
                                        super::guide::Guide::Phone,
                                    ))),
                                    Ok("library") => settings(settings::Message::Guide(Some(
                                        super::guide::Guide::Library,
                                    ))),
                                    Ok("usb") => settings(settings::Message::Enrollment(
                                        super::enrollment::Message::Open,
                                    )),
                                    Ok("usb-failed") => {
                                        use super::enrollment::Message::*;
                                        let typed = |s: &str| s.to_owned().into();
                                        [
                                            Open,
                                            Address(typed("https://sidelight.example.ts.net")),
                                            Token("a".repeat(64).into()),
                                            Check,
                                        ]
                                        .into_iter()
                                        .fold(
                                            Task::none(),
                                            |before, next| {
                                                before.chain(settings(
                                                    settings::Message::Enrollment(next),
                                                ))
                                            },
                                        )
                                    }
                                    Ok("tv") => settings(settings::Message::TvSync(
                                        super::tv_sync::Message::Open,
                                    )),
                                    Ok("sign-in") => settings(settings::Message::SignInCopy(
                                        super::sign_in_copy::Message::Open,
                                    )),
                                    _ => Task::none(),
                                })
                        }
                        _ => Task::none(),
                    })
            }
            // Apps and Profiles with made-up details: 21 Info, 22 Apps, 23 Profiles; `SIDELIGHT_PREVIEW_SCROLL` scrolls it.
            // `SIDELIGHT_PREVIEW_UNINSTALL`: the box asking to uninstall the app with that bundle ID.
            21..=23 => {
                let y = std::env::var("SIDELIGHT_PREVIEW_SCROLL")
                    .ok()
                    .and_then(|y| y.parse().ok())
                    .unwrap_or(0.0);
                let page = |m| Task::done(Message::DeviceView(m));
                let ask = match std::env::var("SIDELIGHT_PREVIEW_UNINSTALL") {
                    Ok(id) => page(super::device_view::Message::Uninstall(id)),
                    Err(_) => Task::none(),
                };
                Task::done(Message::OpenSettings)
                    .chain(Task::done(Message::Settings(settings::Message::OpenApps)))
                    .chain(wait(300))
                    .chain(iced::widget::operation::scroll_to(
                        super::device_view::SCROLL,
                        iced::widget::scrollable::AbsoluteOffset {
                            x: None,
                            y: Some(y),
                        },
                    ))
                    .chain(ask)
            }
            // The sign-in window, photographed in place of the main one: 18 typing the password, 19 the code half in.
            18 | 19 => {
                use super::windows::login_window::{Message as Login, PASSWORD};
                let again = std::env::var_os("SIDELIGHT_PREVIEW_AGAIN").is_some();
                let open = self.open_login(again.then(|| "name@example.com".into()));
                let Some(id) = self.login_windows.keys().copied().next() else {
                    return Task::none();
                };
                let login = move |m: Login| Task::done(Message::SignIn(id, m));
                let said = std::env::var_os("SIDELIGHT_PREVIEW_SAID").is_some();
                // Board 18 as while signing in: both fields faded, Next waiting.
                if std::env::var_os("SIDELIGHT_PREVIEW_BUSY").is_some()
                    && let Some(window) = self.login_windows.get_mut(&id)
                {
                    window.preview_busy();
                }
                // While new machine identities are tried (`SIDELIGHT_PREVIEW_SEARCHING`: how many refused so far).
                let tried = std::env::var("SIDELIGHT_PREVIEW_SEARCHING").ok();
                if let Some(refused) = tried.and_then(|n| n.parse().ok())
                    && let Some(window) = self.login_windows.get_mut(&id)
                {
                    window.preview_busy();
                    let _ = window.update(Login::Searching(refused));
                }
                let fill = if again {
                    Task::none()
                } else if board == 18 {
                    use super::plain_error::{
                        self, Refusal, after_sign_in_error, not_saved, sign_in_error,
                    };
                    use sidelight_core::{Error, auth::Said};
                    // `SIDELIGHT_PREVIEW_NEWER`: with a newer Sidelight out
                    if std::env::var_os("SIDELIGHT_PREVIEW_NEWER").is_some() {
                        self.update_found = Some(made_up_release());
                    }
                    let which = std::env::var("SIDELIGHT_PREVIEW_SAID");
                    let words = match which.as_deref() {
                        Ok("locked") => sign_in_error(&Error::AuthSrpWithMessage(
                            sidelight_core::ACCOUNT_LOCKED,
                            "This Apple Account has been locked for security reasons.".into(),
                        )),
                        Ok("after-code") => {
                            sign_in_error(&Error::RefusedAfterCode("HTTP 503".into()))
                        }
                        Ok("service") => sign_in_error(&Error::GeneralHttpError {
                            url: String::new(),
                            status: 503,
                        }),
                        Ok("unreachable") => plain_error::said(&Said::Unreachable),
                        Ok("anisette") => plain_error::said(&Said::NoAnisette),
                        Ok("anisette-failed") => plain_error::said(&Said::AnisetteFailed),
                        Ok("not-now") => plain_error::said(&Said::NotNow(-36607)),
                        Ok("files-failed") => {
                            plain_error::said(&Said::FilesFailed("no storage space".into()))
                        }
                        Ok("extra-step") => sign_in_error(&Error::ExtraStep("repair".into())),
                        Ok("not-finished") => after_sign_in_error(&Error::AuthSrpWithMessage(
                            -22410,
                            "This action could not be completed. Try again.".into(),
                        )),
                        Ok("not-saved") => {
                            not_saved(&Error::Io(std::io::ErrorKind::PermissionDenied.into()))
                        }
                        _ => sign_in_error(&Error::SignInRefused("HTTP 503".into())),
                    };
                    let why = match which.as_deref() {
                        Ok("wrong") => Refusal::EnteredWrong(-20970),
                        Ok("turned-away") => Refusal::TurnedAway { told: true },
                        Ok("turned-away-untold") => Refusal::TurnedAway { told: false },
                        _ => Refusal::Said(words),
                    };
                    let failed = match said {
                        true => login(Login::Failed(why)),
                        false => Task::none(),
                    };
                    login(Login::Email("name@example.com".into()))
                        .chain(login(Login::Password("made-up-pw".into())))
                        .chain(failed)
                        .chain(iced::widget::operation::focus(PASSWORD))
                } else {
                    let count = std::env::var("SIDELIGHT_PREVIEW_PHONES")
                        .ok()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(1);
                    let phones = (1..=count).map(|i| (i, format!("{}", 41 + i))).collect();
                    login(Login::AskCode {
                        sms: false,
                        phones,
                        error: said.then(|| {
                            use sidelight_core::auth::Said;
                            let which = std::env::var("SIDELIGHT_PREVIEW_SAID");
                            super::plain_error::said(match which.as_deref() {
                                Ok("unreachable") => &Said::Unreachable,
                                Ok("anisette") => &Said::NoAnisette,
                                _ => &Said::KeepsAsking,
                            })
                        }),
                    })
                    // Typing clears the message, so the preview with one shows the code empty.
                    .chain(match said {
                        true => Task::none(),
                        false => login(Login::Code("4812".into())),
                    })
                };
                open.chain(fill)
                    .chain(wait_before_shot(1500))
                    .chain(iced::window::screenshot(id).map(Message::PreviewShot))
            }
            _ => Task::none(),
        }
    }
}

/// A newer Sidelight that isn't there, for pictures and tests.
pub(super) fn made_up_release() -> sidelight_utils::self_update::Release {
    sidelight_utils::self_update::Release {
        version: "9.9.9".into(),
        file: sidelight_utils::self_update::Download {
            url: String::new(),
            size: 0,
            sha256: None,
            version: String::new(),
        },
        summary: Default::default(),
    }
}

fn certificate_preview() -> Option<String> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    std::env::var("SIDELIGHT_PREVIEW_CERT").ok()
}

/// The mock-ups' made-up certificate: Example Studio's, until the mock-ups' date, with an iPhone and iPad profile for 4
/// devices and an Apple TV one for the Living Room TV (another TV with `missing`; none with `notv`; both for one
/// app with `oneapp`; revoked by Apple with `revoked`).
fn made_up_certificate(shown: &str) -> sidelight_utils::own_certificate::OwnCertificate {
    use plist::Value;
    use sidelight_core::{CertKind, CertSummary, MobileProvision};
    let until = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_804_075_200);
    let tv = match shown {
        "missing" => "00008110-0000000000000099",
        _ => "00008110-000A1B2C3D4E5F60",
    };
    let app = match shown {
        "oneapp" => "ABCDE12345.com.example.studio",
        _ => "ABCDE12345.*",
    };
    let profile = |name: &str, platform: &str, devices: &[&str]| {
        let devices = devices.iter().map(|&d| Value::from(d)).collect();
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("application-identifier".into(), app.into());
        entitlements.insert(
            "com.apple.developer.team-identifier".into(),
            "ABCDE12345".into(),
        );
        let mut fields = plist::Dictionary::new();
        fields.insert("Entitlements".into(), Value::Dictionary(entitlements));
        fields.insert("Name".into(), name.into());
        fields.insert("UUID".into(), format!("preview-{platform}").into());
        fields.insert("Platform".into(), Value::Array(vec![platform.into()]));
        fields.insert("ProvisionedDevices".into(), Value::Array(devices));
        fields.insert("ExpirationDate".into(), Value::Date(until.into()));
        let mut bytes = Vec::new();
        Value::Dictionary(fields)
            .to_writer_xml(&mut bytes)
            .expect("made-up profile");
        MobileProvision::load_with_bytes(bytes).expect("made-up profile")
    };
    let phones = devices().iter().map(|d| d.udid.clone()).collect::<Vec<_>>();
    let mut four: Vec<&str> = phones.iter().map(String::as_str).collect();
    four.extend(["00008120-0000000000000003", "00008120-0000000000000004"]);
    sidelight_utils::own_certificate::OwnCertificate {
        summary: CertSummary {
            fingerprint: "preview".into(),
            name: "Example Studio".into(),
            kind: CertKind::Distribution,
            team: Some("ABCDE12345".into()),
            not_after: until,
            serial: Vec::new(),
        },
        cert_der: Vec::new(),
        folder: crate::defaults::get_data_path().join("certificates/preview"),
        profiles: [
            Some(profile("Example Studio Ad Hoc", "iOS", &four[..4])),
            (shown != "notv").then(|| profile("Example Studio TV", "tvOS", &[tv])),
        ]
        .into_iter()
        .flatten()
        .collect(),
        // Checked just now, so Settings asks Apple nothing about it.
        checked: Some(sidelight_utils::own_certificate::Checked {
            revoked: shown == "revoked",
            at: std::time::SystemTime::now(),
        }),
    }
}

impl Sidelight {
    /// Puts in the made-up certificate (not with `empty` or `box`), the Add box filled in (`box`), and the Living
    /// Room TV signing with the certificate (`chosen`, `missing`), saved in the preview's own data folder.
    fn preview_certificates(&mut self, shown: &str) {
        if shown == "box" {
            let mut add = super::certificates::AddBox::default();
            let files = [
                "ExampleStudio.p12",
                "Ad Hoc.mobileprovision",
                "TV.mobileprovision",
            ];
            add.take(files.map(std::path::PathBuf::from).into());
            self.add_certificate = Some(add);
            let typed = super::certificates::Secret("made-up-pw".into());
            let _ = self.on_certificates(super::certificates::Message::Password(typed));
        }
        if matches!(shown, "empty" | "box") {
            return;
        }
        self.certificates = vec![made_up_certificate(shown)];
        let tv = Device::apple_tv(
            "Living Room".into(),
            "00008110-000A1B2C3D4E5F60".into(),
            None,
        );
        if shown != "one"
            && shown != "menu"
            && let Some(store) = &mut self.store
        {
            let chosen = crate::sign_with::Chosen::Certificate("preview".into());
            let on = self.selected_device.as_ref().filter(|_| shown == "oneapp");
            let _ = crate::sign_with::remember(store, Some(on.unwrap_or(&tv)), &chosen);
        }
    }
}

/// `SIDELIGHT_PREVIEW_ADDONS`: the preview app's made-up add-ons: `few` (3, a Watch app and an App Clip), `many` (7 and a
/// Watch app), `long` (3, with long names), `same` (3 with one name), `one`; none when not set.
fn made_up_addons() -> Vec<sidelight_utils::addons::Addon> {
    let list: &[(&str, &str, &str)] = match std::env::var("SIDELIGHT_PREVIEW_ADDONS").as_deref() {
        Ok("few") => &[
            ("Widgets", "Widgets", "com.apple.widgetkit-extension"),
            ("Share", "Save to Arcade", "com.apple.share-services"),
            ("Keys", "Pixel Keys", "com.apple.keyboard-service"),
            (
                "Watch/Pixel Arcade.app",
                "Pixel Arcade",
                sidelight_utils::addons::WATCH,
            ),
            (
                "AppClips/Pixel Try.app",
                "Pixel Try",
                sidelight_utils::addons::APP_CLIP,
            ),
        ],
        Ok("many") => &[
            ("Widgets", "Widgets", "com.apple.widgetkit-extension"),
            ("Share", "Save to Arcade", "com.apple.share-services"),
            ("Keys", "Pixel Keys", "com.apple.keyboard-service"),
            (
                "Notify",
                "Notification Content",
                "com.apple.usernotifications.content-extension",
            ),
            ("Intents", "Siri Shortcuts", "com.apple.intents-service"),
            (
                "Sticker",
                "Sticker Pack",
                "com.apple.message-payload-provider",
            ),
            ("Helper", "Arcade Helper", "com.apple.example"),
            (
                "Watch/Pixel Arcade.app",
                "Pixel Arcade",
                sidelight_utils::addons::WATCH,
            ),
        ],
        Ok("long") => &[
            (
                "A",
                "Pixel Arcade Home Screen and Lock Screen Widgets",
                "com.apple.widgetkit-extension",
            ),
            (
                "B",
                "Save the Current Level to Pixel Arcade Cloud",
                "com.apple.share-services",
            ),
            ("C", "Pixel Keys", "com.apple.keyboard-service"),
        ],
        Ok("same") => &[
            ("Widgets", "Pixel Arcade", "com.apple.widgetkit-extension"),
            ("Share", "Pixel Arcade", "com.apple.share-services"),
            ("Intents", "Pixel Arcade", "com.apple.example"),
        ],
        Ok("one") => &[("Widgets", "Widgets", "com.apple.widgetkit-extension")],
        _ => &[],
    };
    list.iter()
        .map(|(folder, name, point)| sidelight_utils::addons::Addon {
            folder: match folder.ends_with(".app") {
                true => (*folder).into(),
                false => format!("{folder}.appex"),
            },
            name: (*name).into(),
            point: (*point).into(),
        })
        .collect()
}
