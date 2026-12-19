//! Files dropped on Sidelight's windows under Wayland, which the window library (winit 0.30) passes on only under X11:
//! a listener of Sidelight's own on the windows' Wayland connection, made the way the clipboard library makes its own
//! (smithay-clipboard), whose drags reach the same places as the window library's (`subscriptions::drags`).
//!
//! GNOME keeps one such link an app: a second one made while the app is in the background cuts the first, and drags
//! go to only one. So the listener makes its link afresh each time the windows lose the keyboard (`renew`), which cuts
//! the clipboard library's, and pastes read the clipboard through the listener's link when the library's has nothing
//! (`pasted`).

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use iced::{Task, window};
use sctk::data_device_manager::data_device::{DataDevice, DataDeviceData, DataDeviceHandler};
use sctk::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use sctk::data_device_manager::data_source::DataSourceHandler;
use sctk::data_device_manager::{DataDeviceManagerState, WritePipe};
use sctk::reexports::client::backend::Backend;
use sctk::reexports::client::globals::registry_queue_init;
use sctk::reexports::client::protocol::wl_callback::{self, WlCallback};
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_data_source::WlDataSource;
use sctk::reexports::client::protocol::wl_keyboard::{self, WlKeyboard};
use sctk::reexports::client::protocol::wl_seat::WlSeat;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use sctk::registry::{ProvidesRegistryState, RegistryState};
use sctk::seat::{Capability, SeatHandler, SeatState};
use sctk::{delegate_data_device, delegate_registry, delegate_seat, registry_handlers};
use smithay_client_toolkit as sctk;

use crate::subscriptions::Drag;

/// Files are offered as a list of their `file:` addresses (RFC 2483).
const URI_LIST: &str = "text/uri-list";
/// How long a drag's source may take to hand its files over.
const HANDED_OVER: Duration = Duration::from_secs(5);
/// Text kinds a paste takes, in the clipboard library's order.
const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
/// How long a paste waits for the copying program (the window waits with it).
const PASTED: Duration = Duration::from_secs(1);
/// When the listener checks its link again after a window opens or the main one closes: the window library then makes
/// a new clipboard link on a thread of its own, within some 50 ms.
const RECHECK: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(3)];

/// The subscriptions listening for drags.
static LISTENING: Mutex<Vec<UnboundedSender<Drag>>> = Mutex::new(Vec::new());
static STARTED: OnceLock<()> = OnceLock::new();
/// The listener's connection and links, for pastes from the windows' own thread.
static CONNECTION: OnceLock<Connection> = OnceLock::new();
static QUEUE: OnceLock<QueueHandle<Listener>> = OnceLock::new();
static LINKS: Mutex<Vec<WlDataDevice>> = Mutex::new(Vec::new());

/// Drags from now on, for a subscription.
pub fn drags() -> UnboundedReceiver<Drag> {
    let (send, received) = unbounded();
    LISTENING.lock().unwrap().push(send);
    received
}

fn tell(drag: Drag) {
    LISTENING
        .lock()
        .unwrap()
        .retain(|listening| listening.unbounded_send(drag.clone()).is_ok());
}

/// Whether Sidelight's windows are on Wayland: one has been seen there (`watch`).
pub fn on_wayland() -> bool {
    STARTED.get().is_some()
}

/// The windows' Wayland connection, for the listener's thread.
struct Display(*mut std::ffi::c_void);
// SAFETY: libwayland's connection may be used from any thread.
unsafe impl Send for Display {}

/// Starts listening, once, as the first window opens under Wayland; under X11 the window library passes drops on
/// itself.
pub fn watch<T: Send + 'static>(id: window::Id) -> Task<T> {
    window::run(id, |w| {
        use window::raw_window_handle::RawDisplayHandle;
        let Ok(display) = w.display_handle() else {
            return;
        };
        let RawDisplayHandle::Wayland(display) = display.as_raw() else {
            return;
        };
        let first = STARTED.set(()).is_ok();
        recheck_soon();
        if !first {
            return;
        }
        let display = Display(display.display.as_ptr());
        let started = std::thread::Builder::new()
            .name("Wayland drops".into())
            .spawn(move || listen(display));
        if let Err(e) = started {
            log::warn!("Files dropped on the window won't be seen: {e}");
        }
    })
    .discard()
}

/// A window opening, or the main one closing while another stays, brings the window library a new clipboard link,
/// which, made while Sidelight is in the background, cuts the listener's; so the listener judges again once that link
/// is made, as when the windows lose the keyboard.
pub fn recheck_soon() {
    let judging = std::thread::Builder::new()
        .name("Wayland recheck".into())
        .spawn(|| {
            for wait in RECHECK {
                std::thread::sleep(wait);
                if let (Some(connection), Some(queue)) = (CONNECTION.get(), QUEUE.get()) {
                    connection.display().sync(queue, ());
                    let _ = connection.flush();
                }
            }
        });
    if let Err(e) = judging {
        log::warn!("The drop listener won't check its link: {e}");
    }
}

/// Listens on its own queue of the windows' connection, which lasts as long as Sidelight.
fn listen(display: Display) {
    // SAFETY: the connection is the window library's, kept until Sidelight ends.
    let backend = unsafe { Backend::from_foreign_display(display.0.cast()) };
    let connection = Connection::from_backend(backend);
    let Ok((globals, mut queue)) = registry_queue_init::<Listener>(&connection) else {
        return;
    };
    let handle = queue.handle();
    let manager = match DataDeviceManagerState::bind(&globals, &handle) {
        Ok(manager) => manager,
        Err(e) => {
            log::warn!("Files dropped on the window won't be seen: {e}");
            return;
        }
    };
    let _ = CONNECTION.set(connection.clone());
    let _ = QUEUE.set(handle.clone());
    let mut listener = Listener {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &handle),
        manager,
        devices: Vec::new(),
        keyboards: Vec::new(),
        after_drag: false,
    };
    // Seats there from the start are bound without passing through `new_seat`.
    for seat in listener.seats.seats().collect::<Vec<_>>() {
        listener.new_seat(&connection, &handle, seat);
    }
    log::info!("Listening for files dropped on the window (Wayland)");
    while queue.blocking_dispatch(&mut listener).is_ok() {}
}

struct Listener {
    registry: RegistryState,
    seats: SeatState,
    manager: DataDeviceManagerState,
    /// Each seat's drags.
    devices: Vec<(WlSeat, DataDevice)>,
    keyboards: Vec<Keyboard>,
    /// A renewal put off while a drag was over a window.
    after_drag: bool,
}

/// A seat's keyboard, heard only for whether one of Sidelight's windows has it.
struct Keyboard {
    seat: WlSeat,
    keyboard: WlKeyboard,
    focused: bool,
}

impl Listener {
    fn focused(&self) -> bool {
        self.keyboards.iter().any(|keyboard| keyboard.focused)
    }

    /// Each seat's link made afresh, the old one let go first: made while Sidelight is in the background, the new link
    /// is the one GNOME keeps, so drags reach it and not the clipboard library's.
    fn renew(&mut self, handle: &QueueHandle<Self>) {
        // A new link hears nothing of a drag already over a window: put off until the drag ends.
        let dragging = self.devices.iter().any(|(_, device)| {
            device
                .data()
                .drag_offer()
                .is_some_and(|offer| !offer.dropped && !offer.left)
        });
        self.after_drag = dragging;
        if dragging {
            return;
        }
        let seats: Vec<WlSeat> = self
            .devices
            .drain(..)
            .map(|(seat, device)| {
                // A link let go of keeps its clipboard offer alive: that goes too.
                if let Some(offer) = device.data().selection_offer() {
                    offer.destroy();
                }
                seat
            })
            .collect();
        self.devices = seats
            .into_iter()
            .map(|seat| {
                let device = self.manager.get_data_device(handle, &seat);
                (seat, device)
            })
            .collect();
        self.share();
    }

    fn let_go_of_keyboard(&mut self, seat: &WlSeat) {
        self.keyboards.retain(|kept| {
            let other = kept.seat.id() != seat.id();
            if !other && kept.keyboard.version() >= 3 {
                kept.keyboard.release();
            }
            other
        });
    }

    fn share(&self) {
        *LINKS.lock().unwrap() = self
            .devices
            .iter()
            .map(|(_, d)| d.inner().clone())
            .collect();
    }
}

/// The clipboard's text through the listener's link, for when the clipboard library's link has been cut.
pub fn pasted() -> Option<String> {
    let connection = CONNECTION.get()?;
    let offer = LINKS
        .lock()
        .unwrap()
        .iter()
        .find_map(|link| link.data::<DataDeviceData>()?.selection_offer())?;
    let kind =
        offer.with_mime_types(|kinds| TEXT.into_iter().find(|t| kinds.iter().any(|k| k == t)))?;
    let pipe = offer.receive(kind.into()).ok()?;
    // The copying program writes only once the request has reached the compositor.
    let _ = connection.flush();
    read_within(pipe, PASTED).filter(|text| !text.is_empty())
}

/// What a source writes, read on a thread of its own, so one that never finishes holds nothing up past `wait`.
fn read_within(mut pipe: impl Read + Send + 'static, wait: Duration) -> Option<String> {
    let (send, received) = mpsc::channel();
    std::thread::Builder::new()
        .name("Wayland read".into())
        .spawn(move || {
            let mut text = String::new();
            let _ = send.send(pipe.read_to_string(&mut text).map(|_| text));
        })
        .ok()?;
    received.recv_timeout(wait).ok()?.ok()
}

fn offer(device: &WlDataDevice) -> Option<DragOffer> {
    device.data::<DataDeviceData>()?.drag_offer()
}

fn offers_files(offer: &DragOffer) -> bool {
    offer.with_mime_types(|kinds| kinds.iter().any(|kind| kind == URI_LIST))
}

/// The files a drop hands over, read on a thread of their own, so a source that never sends them can't hold up the
/// drags after it.
fn take(connection: &Connection, offer: &DragOffer) -> Vec<PathBuf> {
    if !offers_files(offer) {
        return Vec::new();
    }
    let Ok(pipe) = offer.receive(URI_LIST.into()) else {
        return Vec::new();
    };
    // The source writes only once the request has reached the compositor.
    let _ = connection.flush();
    match read_within(pipe, HANDED_OVER) {
        Some(list) => files(&list),
        None => {
            log::warn!("A drop on the window handed over no files");
            Vec::new()
        }
    }
}

/// The files on this computer in a list of addresses: one a line, `#` lines left out.
fn files(list: &str) -> Vec<PathBuf> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| reqwest::Url::parse(line).ok()?.to_file_path().ok())
        .collect()
}

impl DataDeviceHandler for Listener {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        _: f64,
        _: f64,
        _: &WlSurface,
    ) {
        let Some(offer) = offer(device) else {
            return;
        };
        if offers_files(&offer) {
            offer.accept_mime_type(offer.serial, Some(URI_LIST.into()));
            offer.set_actions(DndAction::Copy, DndAction::Copy);
            tell(Drag::Over);
        } else {
            offer.accept_mime_type(offer.serial, None);
        }
    }

    fn leave(&mut self, connection: &Connection, handle: &QueueHandle<Self>, _: &WlDataDevice) {
        tell(Drag::Away);
        if std::mem::take(&mut self.after_drag) {
            connection.display().sync(handle, ());
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(
        &mut self,
        connection: &Connection,
        handle: &QueueHandle<Self>,
        device: &WlDataDevice,
    ) {
        let Some(offer) = offer(device) else {
            return;
        };
        let files = take(connection, &offer);
        // Finishing an offer with nothing agreed is an error that would end the windows' connection with it.
        if offers_files(&offer) && !offer.selected_action.is_empty() {
            offer.finish();
        }
        offer.destroy();
        log::info!("{} files dropped on the window (Wayland)", files.len());
        tell(match files.is_empty() {
            true => Drag::Away,
            false => Drag::Dropped(files),
        });
        if std::mem::take(&mut self.after_drag) {
            connection.display().sync(handle, ());
        }
    }
}

impl DataOfferHandler for Listener {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

/// Sidelight offers nothing to drag.
impl DataSourceHandler for Listener {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: String,
        _: WritePipe,
    ) {
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl SeatHandler for Listener {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, handle: &QueueHandle<Self>, seat: WlSeat) {
        let device = self.manager.get_data_device(handle, &seat);
        self.devices.push((seat, device));
        self.share();
    }

    fn new_capability(
        &mut self,
        _: &Connection,
        handle: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            let keyboard = seat.get_keyboard(handle, ());
            self.keyboards.push(Keyboard {
                seat,
                keyboard,
                focused: false,
            });
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.let_go_of_keyboard(&seat);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        self.devices.retain(|(kept, _)| kept.id() != seat.id());
        self.let_go_of_keyboard(&seat);
        self.share();
    }
}

impl Dispatch<WlKeyboard, ()> for Listener {
    fn event(
        listener: &mut Self,
        keyboard: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        connection: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let focused = match event {
            wl_keyboard::Event::Enter { .. } => true,
            wl_keyboard::Event::Leave { .. } => false,
            _ => return,
        };
        if let Some(kept) = listener
            .keyboards
            .iter_mut()
            .find(|kept| kept.keyboard == *keyboard)
        {
            kept.focused = focused;
        }
        // Judged once all GNOME sent with it has come: a move between Sidelight's own windows brings an Enter.
        if !focused {
            connection.display().sync(handle, ());
        }
    }
}

impl Dispatch<WlCallback, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) && !listener.focused() {
            listener.renew(handle);
        }
    }
}

impl ProvidesRegistryState for Listener {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![SeatState];
}

delegate_registry!(Listener);
delegate_seat!(Listener);
delegate_data_device!(Listener);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_on_this_computer_are_taken_from_a_list() {
        let list = "# from Files\r\nfile:///home/me/My%20Game.ipa\r\n\r\nfile://localhost/home/me/Own%20Test.p12\r\n\
                    https://example.com/App.ipa\r\nfile://another-computer/home/me/App.ipa\r\nnot an address\r\n\
                    file:///home/me/caf%C3%A9.tipa";
        assert_eq!(
            files(list),
            [
                "/home/me/My Game.ipa",
                "/home/me/Own Test.p12",
                "/home/me/café.tipa"
            ]
            .map(PathBuf::from)
        );
        assert!(files("").is_empty());
    }

    /// Names needn't be words: a Linux file name is any bytes.
    #[test]
    fn a_name_that_isnt_words_is_kept_as_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let taken = files("file:///tmp/%FF.ipa");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].as_os_str().as_bytes(), b"/tmp/\xFF.ipa");
    }

    /// A program that never finishes writing holds a paste or drop up only for its wait.
    #[test]
    fn a_source_that_never_finishes_is_given_up_on() {
        struct Never;
        impl Read for Never {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_secs(5));
                Ok(0)
            }
        }
        let started = std::time::Instant::now();
        assert_eq!(read_within(Never, Duration::from_millis(100)), None);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            read_within(&b"a link"[..], Duration::from_secs(1)).as_deref(),
            Some("a link")
        );
    }

    /// Every subscription listening hears each drag; one that has gone is let go.
    #[test]
    fn every_listener_hears_each_drag() {
        let (mut one, two) = (drags(), drags());
        drop(two);
        tell(Drag::Over);
        assert!(matches!(one.try_recv(), Ok(Drag::Over)));
        assert!(LISTENING.lock().unwrap().iter().all(|l| !l.is_closed()));
    }
}
