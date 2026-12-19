//! What the window listens to besides itself: devices coming and going (Apple TVs on the network too), the tray,
//! questions from the background work, later starts of Sidelight, files dragged over the window, and an install's
//! progress.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use iced::{Subscription, window};
use idevice::usbmuxd::UsbmuxdAddr;
use sidelight_utils::{Device, DeviceEvent, apple_tv};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

use crate::background::{self, Threads};
use crate::screen::{Message, general};

/// An install's progress: each step's words and how far it has got (-1: it failed, with the error as the words).
pub(crate) type Progress = Arc<Mutex<mpsc::Receiver<(String, i32)>>>;

/// Messages from a thread of its own, which `feed` runs.
fn fed_by(
    feed: impl FnOnce(UnboundedSender<Message>) + Send + 'static,
) -> UnboundedReceiver<Message> {
    let (send, received) = unbounded();
    std::thread::spawn(move || feed(send));
    received
}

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
            let service = UsbmuxdAddr::from_env_var().unwrap_or_default();
            sidelight_utils::follow_devices(
                service,
                Duration::from_secs(2),
                Duration::from_secs(10),
                |event| {
                    let send = send.clone();
                    async move {
                        let message = match event {
                            DeviceEvent::Attached(found) => {
                                Message::DeviceConnected(Device::new(found).await)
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
            )
            .await;
        });
        received
    })
}

/// Phones paired with this computer on the same Wi-Fi, found by Sidelight itself on Windows (`sidelight_utils::wifi`);
/// elsewhere Apple's device service lists them.
pub(crate) fn wifi_phones() -> Subscription<Message> {
    #[cfg(windows)]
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
    #[cfg(not(windows))]
    Subscription::none()
}

/// How often the paired Apple TVs are looked for on the network.
const TV_LOOK: Duration = Duration::from_secs(15);
/// Looks in a row a listed Apple TV may miss (an answer can come late) before it leaves the list.
const TV_MISSES: u32 = 2;

/// Paired Apple TVs, listed while they answer on this network (asleep too), each without its tunnel.
pub(crate) fn apple_tvs() -> Subscription<Message> {
    Subscription::run(|| {
        let (send, received) = unbounded();
        let _ = background::run(Threads::One, move || async move {
            let dir = crate::defaults::get_data_path();
            // UDID to its number in the list and the looks missed in a row.
            let mut listed: HashMap<String, (u32, u32)> = HashMap::new();
            while !send.is_closed() {
                let here = match apple_tv::present(&dir, apple_tv::SEARCH).await {
                    Ok(here) => here,
                    Err(e) => {
                        log::warn!("Apple TVs not looked for: {e}");
                        tokio::time::sleep(TV_LOOK).await;
                        continue;
                    }
                };
                let paired = apple_tv::paired(&dir);
                let mut messages = Vec::new();
                for tv in &paired {
                    let device = tv.device();
                    let number = device.device_id;
                    match (here.contains(&tv.udid), listed.get_mut(&tv.udid)) {
                        (true, Some(entry)) => entry.1 = 0,
                        (true, None) => {
                            log::info!("Apple TV {} is on this network", tv.udid);
                            listed.insert(tv.udid.clone(), (number, 0));
                            messages.push(Message::DeviceConnected(device));
                        }
                        (false, Some(entry)) => entry.1 += 1,
                        (false, None) => {}
                    }
                }
                listed.retain(|udid, (number, misses)| {
                    let kept = *misses < TV_MISSES && paired.iter().any(|tv| &tv.udid == udid);
                    if !kept {
                        log::info!("Apple TV {udid} has left this network, or was forgotten");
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
                tokio::time::sleep(TV_LOOK).await;
            }
        });
        received
    })
}

/// The tray's menu and the clicks that open the window from its icon, looked for every 32 ms; that look also gives
/// Linux's tray its turn and checks whether Sidelight was opened again on the Mac.
pub(crate) fn tray() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            loop {
                if let Ok(chosen) = MenuEvent::receiver().try_recv() {
                    let _ = send.unbounded_send(Message::TrayMenu(chosen.id));
                }
                // All of them: the pointer moving over the icon sends many, which mustn't hold a click back.
                while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                    if opens_window(&event) {
                        let _ = send.unbounded_send(Message::TrayIcon);
                    }
                }
                #[cfg(target_os = "linux")]
                let _ = send.unbounded_send(Message::GtkTick);
                #[cfg(target_os = "macos")]
                let _ = send.unbounded_send(Message::FrontTick);
                std::thread::sleep(Duration::from_millis(32));
            }
        })
    })
}

/// Whether a click on the tray's icon opens the window: on Windows a left click does, as its button comes up (the menu
/// comes up only on a right click, `tray::Tray::new`). A double click asks twice, which only brings the one window
/// forward again. The Mac's icon brings up its menu, and Linux's tray sends no clicks.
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

/// The tray's menu made again every 30 s, so the time each app has left stays right.
pub(crate) fn tray_times() -> Subscription<Message> {
    Subscription::run(|| {
        fed_by(|send| {
            loop {
                std::thread::sleep(Duration::from_secs(30));
                let _ = send.unbounded_send(Message::UpdateTray);
            }
        })
    })
}

/// Each hour, for Sidelight's own updates (only in a copy that updates itself).
pub(crate) fn update_ticks() -> Subscription<Message> {
    if crate::self_update::source().is_none() {
        return Subscription::none();
    }
    Subscription::run(|| {
        fed_by(|send| {
            loop {
                std::thread::sleep(Duration::from_secs(60 * 60));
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
                    crate::busy::close();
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

/// A file held over the window, taken away, or let go on it (the main page's drop area).
pub(crate) fn dropped_files() -> Subscription<Message> {
    window::events().filter_map(|(_, event)| {
        let dropped = match event {
            window::Event::FileHovered(_) => general::Message::Hovered(true),
            window::Event::FilesHoveredLeft => general::Message::Hovered(false),
            window::Event::FileDropped(path) => general::Message::Dropped(vec![path]),
            _ => return None,
        };
        Some(Message::Main(dropped))
    })
}

/// Files let go on the window while the Add Certificate box shows: to its fields.
pub(crate) fn dropped_into_box() -> Subscription<Message> {
    window::events().filter_map(|(_, event)| match event {
        window::Event::FileDropped(path) => Some(Message::Certificates(
            crate::screen::certificates::Message::Dropped(vec![path]),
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
            while let Ok(step) = steps.recv() {
                if send.unbounded_send(step).is_err() {
                    return;
                }
            }
        });
        received
    })
}

#[cfg(test)]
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
