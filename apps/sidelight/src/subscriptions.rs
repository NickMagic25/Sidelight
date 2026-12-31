//! What the window listens to besides itself: devices coming and going (Apple TVs on the network too), the tray,
//! questions from the background work, later starts of Sidelight, files dragged over the window, and an install's
//! progress.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{StreamExt as _, future, stream};
use iced::advanced::subscription as recipe;
use iced::{Subscription, window};
use sidelight_utils::{Device, DeviceEvent, by_code, once_it_answers};
#[cfg(not(target_os = "linux"))]
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

use crate::background::{self, Threads};
use crate::menu::MenuEvent;
use crate::screen::{Message, general};

/// An install's progress: each step's words and how far it has got (-1: it failed, with the error as the words).
pub(crate) type Progress = Arc<Mutex<mpsc::Receiver<(String, i32)>>>;

/// Messages from a thread of its own, which `feed` runs.
fn fed_by<T: Send + 'static>(
    feed: impl FnOnce(UnboundedSender<T>) + Send + 'static,
) -> UnboundedReceiver<T> {
    let (send, received) = unbounded();
    std::thread::spawn(move || feed(send));
    received
}

/// How long a window's size stays put before it counts as settled.
const STILL: Duration = Duration::from_millis(100);

/// A window that changed size: told as it starts, and once more when its size has settled. Told of every size, the
/// app would draw each one twice, and the second drawing holds up the next size of a drag.
pub(crate) fn resized() -> Subscription<window::Id> {
    recipe::from_recipe(Resized)
}

struct Resized;

impl recipe::Recipe for Resized {
    type Output = window::Id;

    fn hash(&self, state: &mut recipe::Hasher) {
        std::hash::Hash::hash(&std::any::TypeId::of::<Self>(), state);
    }

    fn stream(
        self: Box<Self>,
        events: recipe::EventStream,
    ) -> stream::BoxStream<'static, window::Id> {
        let (changed, changes) = mpsc::channel();
        let told = fed_by(move |tell| tell_settled(&changes, &tell));
        let watched = events.filter_map(move |event| {
            if let recipe::Event::Interaction {
                window,
                event: iced::Event::Window(window::Event::Resized(_)),
                ..
            } = event
            {
                let _ = changed.send(window);
            }
            future::ready(None)
        });
        stream::select(told, watched).boxed()
    }
}

fn tell_settled(changes: &mpsc::Receiver<window::Id>, tell: &UnboundedSender<window::Id>) {
    // Each window still changing: when it counts as settled, and whether it changed since it was told of.
    let mut changing: HashMap<window::Id, (Instant, bool)> = HashMap::new();
    loop {
        let change = match changing.values().map(|(settled, _)| *settled).min() {
            Some(settled) => {
                changes.recv_timeout(settled.saturating_duration_since(Instant::now()))
            }
            None => changes
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        match change {
            Ok(id) => {
                let told = changing.contains_key(&id);
                changing.insert(id, (now + STILL, told));
                if !told {
                    let _ = tell.unbounded_send(id);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => changing.retain(|id, (settled, changed)| {
                let over = *settled <= now;
                if over && *changed {
                    let _ = tell.unbounded_send(*id);
                }
                !over
            }),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// How often a listed device that hasn't said what it is gets asked again.
const ASK_AGAIN: Duration = Duration::from_secs(15);

/// The devices Apple's device service lists (and, on Apple-silicon Macs, the Mac itself), followed again
/// whenever the service stops, restarts or is replaced.
pub(crate) fn devices() -> Subscription<Message> {
    Subscription::run(|| {
        let (send, received) = unbounded();
        let _ = background::run(Threads::One, move || async move {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            if let Some(udid) = sidelight_gestalt::get_udid() {
                let this_mac = Device::this_mac(rust_i18n::t!("this_mac").into(), udid);
                let _ = send.unbounded_send(Message::DeviceConnected(this_mac));
            }
            if sidelight_utils::device_service_left_alone() {
                return; // a test build: no device, and no word that the service is down
            }
            let service = sidelight_utils::usbmuxd();
            #[cfg(target_os = "macos")]
            let on_wifi = sidelight_utils::wifi::keep_listed(
                service.clone(),
                phones_refreshed,
                crate::screen::wifi::phones_ready,
            );
            let followed = sidelight_utils::follow_devices(
                service.clone(),
                Duration::from_secs(2),
                Duration::from_secs(10),
                |event| {
                    let (send, service) = (send.clone(), service.clone());
                    async move {
                        let message = match event {
                            DeviceEvent::Attached(found) => {
                                let device = Device::new(found.clone()).await;
                                if device.silent() {
                                    let send = send.clone();
                                    tokio::spawn(async move {
                                        let answer = once_it_answers(service, found, ASK_AGAIN);
                                        if let Some(device) = answer.await {
                                            let _ = send
                                                .unbounded_send(Message::DeviceAnswered(device));
                                        }
                                    });
                                }
                                Message::DeviceConnected(device)
                            }
                            DeviceEvent::Detached(number) => Message::DeviceDisconnected(number),
                            DeviceEvent::Service(answering) => {
                                Message::DeviceServiceAnswering(answering)
                            }
                        };
                        // Followed for as long as the window listens.
                        send.unbounded_send(message).is_ok()
                    }
                },
            );
            #[cfg(target_os = "macos")]
            tokio::select! { () = followed => {}, () = on_wifi => {} }
            #[cfg(not(target_os = "macos"))]
            followed.await;
        });
        received
    })
}

/// The phones with an app on Auto Refresh, so expected on the Wi-Fi.
#[cfg(target_os = "macos")]
fn phones_refreshed() -> std::collections::BTreeSet<String> {
    let store = sidelight_store::AccountStore::load_sync(&Some(crate::remote::store_path()));
    let store = store.unwrap_or_default();
    let phones = store.refreshes().values();
    phones
        .filter(|d| !d.is_mac && !d.apple_tv && !d.apps.is_empty())
        .map(|d| d.udid.clone())
        .collect()
}

/// Phones paired with this computer on the same Wi-Fi, found by Sidelight itself (`sidelight_utils::wifi`), but on
/// the Mac by Apple's device service.
pub(crate) fn wifi_phones() -> Subscription<Message> {
    #[cfg(any(windows, target_os = "linux"))]
    return Subscription::run(|| {
        use sidelight_utils::wifi::WifiEvent;
        let (send, received) = unbounded();
        let _ = background::run(Threads::One, move || async move {
            sidelight_utils::wifi::follow_wifi_phones(|event| {
                let message = match event {
                    WifiEvent::Found(phone) => Message::DeviceConnected(phone),
                    WifiEvent::Gone(number) => Message::DeviceDisconnected(number),
                };
                // Followed for as long as the window listens.
                std::future::ready(send.unbounded_send(message).is_ok())
            })
            .await;
        });
        received
    });
    #[cfg(not(any(windows, target_os = "linux")))]
    Subscription::none()
}

/// How often they're looked for.
const LOOK: Duration = Duration::from_secs(15);
/// Looks in a row one may miss (an answer can come late) before it leaves the list.
const MISSES: u32 = 2;

/// Whether a device stays on the list after `misses` looks in a row without an answer.
fn stays(device: &Device, misses: u32) -> bool {
    match device.phone_by_code() {
        true => (LOOK + by_code::SEARCH) * misses < by_code::DOZES, // locked, it dozes
        false => misses < MISSES,
    }
}

/// Devices paired by a code, listed while they answer on this network (asleep too), each without its tunnel.
pub(crate) fn by_code() -> Subscription<Message> {
    Subscription::run(|| {
        let (send, received) = unbounded();
        let _ = background::run(Threads::One, move || async move {
            let dir = crate::defaults::get_data_path();
            // UDID to its number in the list and the looks missed in a row.
            let mut listed: HashMap<String, (u32, u32)> = HashMap::new();
            while !send.is_closed() {
                let here = match by_code::present(&dir, by_code::SEARCH).await {
                    Ok(here) => here,
                    Err(e) => {
                        log::warn!("Devices paired by a code not looked for: {e}");
                        tokio::time::sleep(LOOK).await;
                        continue;
                    }
                };
                let paired = by_code::all(&dir);
                let mut messages = Vec::new();
                for one in &paired {
                    let device = one.device();
                    let number = device.device_id;
                    match (here.contains(&one.udid), listed.get_mut(&one.udid)) {
                        (true, Some(entry)) => entry.1 = 0,
                        (true, None) => {
                            log::info!("{} is on this network", one.udid);
                            listed.insert(one.udid.clone(), (number, 0));
                            messages.push(Message::DeviceConnected(device));
                        }
                        (false, Some(entry)) => entry.1 += 1,
                        (false, None) => {}
                    }
                }
                listed.retain(|udid, (number, misses)| {
                    let one = paired.iter().find(|one| &one.udid == udid);
                    let kept = one.is_some_and(|one| stays(&one.device(), *misses));
                    if !kept {
                        log::info!("{udid} has left this network, or was forgotten");
                        messages.push(Message::DeviceDisconnected(*number));
                    }
                    kept
                });
                if messages
                    .into_iter()
                    .any(|m| send.unbounded_send(m).is_err())
                {
                    return;
                }
                tokio::time::sleep(LOOK).await;
            }
        });
        received
    })
}

/// The tray's menu and the clicks that open the window from its icon, looked for every 32 ms. On Linux also whether GTK
/// waits for its turn, or the icon came or went (Settings says so): told only then, as any message draws the window.
pub(crate) fn tray() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            #[cfg(target_os = "linux")]
            let mut listed = false;
            loop {
                if let Ok(chosen) = MenuEvent::receiver().try_recv() {
                    let _ = send.unbounded_send(Message::TrayMenu(chosen.id));
                }
                // Linux's own tray (`linux_tray`).
                #[cfg(target_os = "linux")]
                for id in crate::linux_tray::chosen() {
                    let _ = send.unbounded_send(Message::TrayMenu(id));
                }
                // All of them: the pointer moving over the icon sends many, which mustn't hold a click back.
                #[cfg(not(target_os = "linux"))]
                while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                    if opens_window(&event) {
                        let _ = send.unbounded_send(Message::TrayIcon);
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    let was = std::mem::replace(&mut listed, crate::linux_tray::listed());
                    if crate::gtk_turn::waits() || listed != was {
                        let _ = send.unbounded_send(Message::GtkTurn);
                    }
                }
                std::thread::sleep(Duration::from_millis(32));
            }
        })
    })
}

/// Looks at whether Sidelight came to the front, for while no window is open: any message draws the open ones again.
#[cfg(target_os = "macos")]
pub(crate) fn front_ticks() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            while send.unbounded_send(Message::FrontTick).is_ok() {
                std::thread::sleep(Duration::from_millis(32));
            }
        })
    })
}

/// Whether a click on the tray's icon opens the window: on Windows a left click does, as its button comes up (the menu
/// comes up only on a right click, `tray::Tray::new`). A double click asks twice, which only brings the one window
/// forward again. The Mac's icon brings up its menu, and Linux's tray sends no clicks.
#[cfg(not(target_os = "linux"))]
fn opens_window(event: &TrayIconEvent) -> bool {
    cfg!(target_os = "windows")
        && matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        )
}

/// The tray's menu made again every 30 s, so the time each app has left stays right, and as a followed app's line changes.
/// On Linux it first looks for the desktop's tray, so the icon follows one added or taken away (`tray_turn`).
pub(crate) fn tray_times() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            let mut seen = 0;
            #[cfg(target_os = "linux")]
            let mut soon = SOON;
            loop {
                #[cfg(target_os = "linux")]
                {
                    let look = || crate::linux_tray::look().is_some();
                    let there = look();
                    let _ = send.unbounded_send(Message::UpdateTray);
                    let wait = crate::app_updates::wait_for_change;
                    seen = tray_turn(seen, there, &mut soon, look, wait);
                }
                #[cfg(not(target_os = "linux"))]
                {
                    seen = crate::app_updates::wait_for_change(seen, TRAY_TURN);
                    let _ = send.unbounded_send(Message::UpdateTray);
                }
            }
        })
    })
}

const TRAY_TURN: Duration = Duration::from_secs(30);
/// The seconds a missing tray is looked for every second.
#[cfg(target_os = "linux")]
const SOON: u64 = 60;

/// Linux's wait for the next making of the menu, which ends as a tray comes. At a login, or as the desktop's panel starts
/// again, the tray can be missing for some seconds: with `soon` seconds left it's looked for every second, then each turn.
#[cfg(target_os = "linux")]
fn tray_turn(
    seen: u64,
    there: bool,
    soon: &mut u64,
    look: impl Fn() -> bool,
    wait: impl Fn(u64, Duration) -> u64,
) -> u64 {
    if there {
        *soon = SOON;
        return wait(seen, TRAY_TURN);
    }
    let looks = TRAY_TURN.as_secs().min(*soon);
    for _ in 0..looks {
        *soon -= 1;
        let now = wait(seen, Duration::from_secs(1));
        if now != seen || look() {
            return now;
        }
    }
    wait(seen, TRAY_TURN - Duration::from_secs(looks))
}

/// Each hour, for Sidelight's own updates (only in a copy that updates itself).
pub(crate) fn update_ticks() -> Subscription<Message> {
    if crate::self_update::source().is_none() {
        return Subscription::none();
    }
    Subscription::run(|| {
        fed_by(|send| {
            loop {
                crate::background::sleep_by_the_clock(Duration::from_secs(60 * 60));
                let _ = send.unbounded_send(Message::UpdateTick);
            }
        })
    })
}

/// Questions the background work asks (`certificate_reset.rs`).
pub(crate) fn questions() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            while let Some(question) = crate::certificate_reset::next_question() {
                let _ = send.unbounded_send(Message::Asked(question));
            }
        })
    })
}

/// Installs from the phone starting and ending (`phone_install`).
pub(crate) fn phone_installs() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            while let Some(heard) = crate::phone_install::next_heard() {
                let _ = send.unbounded_send(Message::PhoneInstall(heard));
            }
        })
    })
}

/// Apple IDs marked by the background work (`signed_out.rs`).
pub(crate) fn marked_sign_ins() -> Subscription<Message> {
    Subscription::run(|| {
        let (send, received) = unbounded();
        crate::screen::wake_by(send);
        received
    })
}

/// Linux: the desktop's light or dark, first as it is, then each change; iced's own takes a window's theme for the
/// desktop's, and windows the desktop frames (KDE's) have none.
#[cfg(target_os = "linux")]
pub(crate) fn desktop_mode() -> Subscription<Message> {
    use futures::StreamExt;
    Subscription::run(|| {
        mundy::Preferences::stream(mundy::Interest::ColorScheme)
            .map(|preferences| Message::ModeChanged(mode_of(preferences)))
    })
}

/// The desktop's light or dark as Sidelight starts, so the first frame is right: Linux reads it here, as the
/// subscription can answer too late; the Mac and Windows hear it from `iced::system::theme` in time.
pub(crate) fn desktop_mode_now() -> iced::theme::Mode {
    #[cfg(target_os = "linux")]
    {
        let started = std::time::Instant::now();
        let wait = std::time::Duration::from_millis(500);
        let mode = mundy::Preferences::once_blocking(mundy::Interest::ColorScheme, wait)
            .map_or(iced::theme::Mode::None, mode_of);
        log::debug!(
            "The desktop's colours: {mode:?}, read in {:?}",
            started.elapsed()
        );
        mode
    }
    #[cfg(not(target_os = "linux"))]
    iced::theme::Mode::None
}

#[cfg(target_os = "linux")]
fn mode_of(preferences: mundy::Preferences) -> iced::theme::Mode {
    match preferences.color_scheme {
        mundy::ColorScheme::NoPreference => iced::theme::Mode::None,
        mundy::ColorScheme::Light => iced::theme::Mode::Light,
        mundy::ColorScheme::Dark => iced::theme::Mode::Dark,
    }
}

/// A later start of Sidelight asking this one to show its window (`relaunch.rs`).
pub(crate) fn later_starts() -> Subscription<Message> {
    Subscription::run(|| {
        let (send, received) = unbounded();
        let quit = send.clone();
        let shown = crate::relaunch::listen(
            move || {
                let _ = send.unbounded_send(Message::StartedAgain);
            },
            move || {
                log::info!(
                    "The installer asked Sidelight to quit: once nothing is being sent to a device"
                );
                let quit = quit.clone();
                std::thread::spawn(move || {
                    let _quitting = crate::busy::close();
                    let _ = quit.unbounded_send(Message::Quit);
                });
            },
        );
        if let Err(e) = shown {
            log::warn!("Failed to start relaunch listener: {e}");
        }
        received
    })
}

/// A file held over a window, taken away, or let go on it.
#[derive(Clone, Debug)]
pub(crate) enum Drag {
    Over,
    Away,
    Dropped(Vec<PathBuf>),
}

/// Drags as the window library tells them, and under Wayland, where it tells none, as `wayland_drop` does.
fn drags() -> Subscription<Drag> {
    let told = window::events().filter_map(|(_, event)| match event {
        window::Event::FileHovered(_) => Some(Drag::Over),
        window::Event::FilesHoveredLeft => Some(Drag::Away),
        window::Event::FileDropped(path) => Some(Drag::Dropped(vec![path])),
        _ => None,
    });
    Subscription::batch([told, wayland_drags()])
}

#[cfg(target_os = "linux")]
fn wayland_drags() -> Subscription<Drag> {
    Subscription::run(crate::wayland_drop::drags)
}

#[cfg(not(target_os = "linux"))]
fn wayland_drags() -> Subscription<Drag> {
    Subscription::none()
}

/// The main page's drop area.
pub(crate) fn dropped_files() -> Subscription<Message> {
    drags().map(|drag| {
        Message::Main(match drag {
            Drag::Over => general::Message::Hovered(true),
            Drag::Away => general::Message::Hovered(false),
            Drag::Dropped(files) => general::Message::Dropped(files),
        })
    })
}

/// Files let go on the window while the Add Certificate box shows: to its fields.
pub(crate) fn dropped_into_box() -> Subscription<Message> {
    drags().filter_map(|drag| match drag {
        Drag::Dropped(files) => Some(Message::Certificates(
            crate::screen::certificates::Message::Dropped(files),
        )),
        _ => None,
    })
}

/// An install's steps as it sends them, until it ends or the window stops listening.
pub(crate) fn install_progress(progress: Progress) -> Subscription<(String, i32)> {
    /// The same install keeps the same listener: told apart by the channel itself.
    struct Install(Progress);
    impl std::hash::Hash for Install {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            Arc::as_ptr(&self.0).hash(state);
        }
    }
    Subscription::run_with(Install(progress), |install| {
        let (send, received) = unbounded();
        let progress = install.0.clone();
        std::thread::spawn(move || {
            let Ok(steps) = progress.lock() else {
                return;
            };
            crate::screen::progress::pass_on(&steps, |step| send.unbounded_send(step).is_ok());
        });
        received
    })
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use tray_icon::dpi::PhysicalPosition;
    use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIconEvent, TrayIconId};

    use super::opens_window;

    fn click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: TrayIconId::new("tray"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
            button,
            button_state,
        }
    }

    fn double(button: MouseButton) -> TrayIconEvent {
        TrayIconEvent::DoubleClick {
            id: TrayIconId::new("tray"),
            position: PhysicalPosition::new(0.0, 0.0),
            rect: Rect::default(),
            button,
        }
    }

    /// How many times the window is opened by the events Windows sends for these clicks, in order.
    fn opened(events: &[TrayIconEvent]) -> usize {
        events.iter().filter(|e| opens_window(e)).count()
    }

    fn left_click() -> Vec<TrayIconEvent> {
        vec![
            click(MouseButton::Left, MouseButtonState::Down),
            click(MouseButton::Left, MouseButtonState::Up),
        ]
    }

    /// Windows sends a double click as: down, up, double click, up.
    fn left_double_click() -> Vec<TrayIconEvent> {
        vec![
            click(MouseButton::Left, MouseButtonState::Down),
            click(MouseButton::Left, MouseButtonState::Up),
            double(MouseButton::Left),
            click(MouseButton::Left, MouseButtonState::Up),
        ]
    }

    fn right_click() -> Vec<TrayIconEvent> {
        vec![
            click(MouseButton::Right, MouseButtonState::Down),
            click(MouseButton::Right, MouseButtonState::Up),
        ]
    }

    #[test]
    fn only_a_left_click_on_windows_opens_the_window() {
        let left = usize::from(cfg!(target_os = "windows"));
        assert_eq!(opened(&left_click()), left);
        assert_eq!(opened(&left_double_click()), 2 * left);
        assert_eq!(opened(&right_click()), 0);
    }
}

#[cfg(test)]
mod settled_tests {
    use super::*;

    /// Off the list while it dozes, a locked phone would be refreshed only if a look fell in one of its short wakes.
    #[test]
    fn a_dozing_phone_stays_listed_and_an_apple_tv_that_left_does_not() {
        let paired = |model: &str| {
            let (udid, name, model) = ("U1".into(), "Den".into(), model.into());
            by_code::Paired { udid, name, model }.device()
        };
        let looks = |minutes: u32| minutes * 60 / (LOOK + by_code::SEARCH).as_secs() as u32;
        assert!(stays(&paired("iPhone18,3"), looks(9)));
        assert!(!stays(&paired("iPhone18,3"), looks(11)));
        assert!(stays(&paired("AppleTV14,1"), 1) && !stays(&paired("AppleTV14,1"), 2));
    }

    #[test]
    fn a_drag_is_told_of_at_its_start_and_once_settled() {
        let (changed, changes) = mpsc::channel();
        let told = fed_by(move |tell| tell_settled(&changes, &tell));
        let (dragged, opened) = (window::Id::unique(), window::Id::unique());
        for _ in 0..20 {
            changed.send(dragged).unwrap();
        }
        changed.send(opened).unwrap();
        std::thread::sleep(STILL * 4);
        drop(changed);
        let told: Vec<_> = futures::executor::block_on(told.collect());
        assert_eq!(told, [dragged, opened, dragged]);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tray_tests {
    use std::cell::{Cell, RefCell};
    use std::time::Duration;

    use super::{SOON, tray_turn};

    /// The waits of `turns` turns on a desktop whose tray comes after `comes` seconds, a followed app's line changing
    /// after `changes`, and whether the tray was found.
    fn waits(turns: usize, comes: u64, changes: u64) -> (Vec<u64>, bool) {
        let (passed, waits) = (Cell::new(0), RefCell::new(Vec::new()));
        let look = || passed.get() >= comes;
        let wait = |seen: u64, most: Duration| {
            waits
                .borrow_mut()
                .extend(Some(most.as_secs()).filter(|s| *s > 0));
            passed.set(passed.get() + most.as_secs());
            seen.max(u64::from(passed.get() >= changes))
        };
        let (mut seen, mut soon) = (0, SOON);
        for _ in 0..turns {
            seen = tray_turn(seen, look(), &mut soon, look, wait);
        }
        (waits.take(), look())
    }

    const NEVER: u64 = u64::MAX;

    /// At a login the desktop's panel starts after Sidelight: the icon came up to 30 s later.
    #[test]
    fn a_tray_that_comes_after_sidelight_is_found_within_a_second() {
        assert_eq!(waits(1, 3, NEVER), (vec![1; 3], true));
        assert_eq!(waits(2, 45, NEVER), (vec![1; 45], true));
        assert_eq!(waits(2, 0, NEVER), (vec![30, 30], true), "there at once");
    }

    #[test]
    fn a_desktop_with_no_tray_is_asked_every_second_for_a_minute_only() {
        let mut minute = vec![1; 60];
        minute.extend([30, 30]);
        assert_eq!(waits(4, NEVER, NEVER), (minute, false));
    }

    #[test]
    fn a_change_ends_the_turn_with_or_without_a_tray() {
        assert_eq!(waits(1, NEVER, 5).0, vec![1; 5]);
        let looks = waits(6, NEVER, 5).0.iter().filter(|s| **s == 1).count();
        assert_eq!(looks, 60, "the minute isn't cut short");
        let mut soon = 0;
        assert_eq!(tray_turn(0, true, &mut soon, || true, |_, _| 7), 7);
        assert_eq!(
            soon, SOON,
            "a tray that goes is looked for every second again"
        );
    }
}
