//! The main window opens at the size and place it was left: hidden at first, put there, then shown, so it never
//! jumps. The Mac keeps the place itself (the window's frame autosave); Windows and Linux in the settings file, saved
//! as it changes and as the window closes. A place off every screen opens in the middle (on Linux, where the desktop
//! puts it). Under Wayland the desktop always chooses, so only the size is kept.

use iced::{Task, window};

/// Opens the main window where it was left.
pub(crate) fn open() -> (window::Id, Task<window::Id>) {
    // A new window starts at the smallest zoom; its size then sets it.
    crate::appearance::set_zoom(crate::appearance::SCALE);
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut settings = crate::defaults::main_window();
    #[cfg(target_os = "linux")]
    if kept() {
        linux_place::size(&mut settings);
    }
    let (id, opened) = window::open(settings);
    (id, opened.then(place_and_show))
}

fn place_and_show(id: window::Id) -> Task<window::Id> {
    let place = if kept() {
        #[cfg(not(target_os = "linux"))]
        let place = window::run(id, restore).discard();
        #[cfg(target_os = "linux")]
        let place = linux_place::restore(id).discard();
        place
    } else {
        Task::none()
    };
    place
        .chain(window::set_mode(id, window::Mode::Windowed))
        .chain(Task::done(id))
}

/// A test build's pictures (`SIDELIGHT_PREVIEW_*`) open in the middle and keep nothing.
fn kept() -> bool {
    option_env!("SIDELIGHT_TEST_SWITCHES").is_none()
        || !std::env::vars_os()
            .any(|(name, _)| name.to_string_lossy().starts_with("SIDELIGHT_PREVIEW"))
}

#[cfg(target_os = "macos")]
fn restore(window: &dyn window::Window) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSView};
    use objc2_foundation::{NSIntersectsRect, NSRectFromString, NSString, NSUserDefaults};
    use window::raw_window_handle::RawWindowHandle;

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the window's own view, alive as long as `window`, on the main thread where windows run.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    let kept = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("NSWindow Frame Sidelight"))
        .map(|kept| NSRectFromString(&kept));
    let screens = NSScreen::screens(MainThreadMarker::from(view));
    // Puts the window where it was kept, then keeps it as it changes.
    if !window.setFrameAutosaveName(&NSString::from_str("Sidelight")) {
        log::warn!("The window's size and place can't be kept");
    } else if kept.is_none_or(|kept| {
        !screens
            .iter()
            .any(|screen| NSIntersectsRect(screen.frame(), kept))
    }) {
        // Nothing kept yet (iced centres the window's inside, not its frame), or a place off every screen, which
        // macOS brings back near where it was: in the middle, as on Windows.
        window.center();
    }
}

#[cfg(windows)]
pub(crate) use windows_place::keep;
#[cfg(windows)]
use windows_place::restore;

/// The window's place is kept as it changes, on the Mac.
#[cfg(target_os = "macos")]
pub(crate) fn keep() {}

#[cfg(target_os = "linux")]
pub(crate) use linux_place::{changed, keep, settled};

/// In iced's points: the window's size inside its frame, and under X11 its frame's corner.
#[cfg(target_os = "linux")]
mod linux_place {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use iced::{Point, Rectangle, Size, Task, window};
    use sidelight_store::{AccountStore, WindowPlace};
    use x11rb::connection::Connection;
    use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Gravity, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// How long the window stays put before its place is saved: a drag or resize is a stream of changes.
    const SETTLE: Duration = Duration::from_secs(1);

    /// The place last seen, and when it changed, while not yet saved.
    static SEEN: Mutex<(Option<WindowPlace>, Option<Instant>)> = Mutex::new((None, None));

    fn stored() -> Option<WindowPlace> {
        AccountStore::load_sync(&Some(crate::remote::store_path()))
            .ok()?
            .window_place()
    }

    /// The window about to open takes the size it was left at, maximised if it was. The desktop chooses where it
    /// opens (iced's middle would leave out the panels); under X11 `restore` then puts it back.
    pub(super) fn size(settings: &mut window::Settings) {
        settings.position = window::Position::Default;
        let Some(place) = stored() else {
            return;
        };
        let least = settings.min_size.unwrap_or(settings.size);
        // The place is kept in the screen's points; a window's size is asked in the page's.
        let size = Size::new(
            (place.right - place.left) as f32,
            (place.bottom - place.top) as f32,
        ) * (1.0 / crate::appearance::drawn());
        settings.size = Size::new(size.width.max(least.width), size.height.max(least.height));
        settings.maximized = place.maximised;
    }

    /// Under X11, puts the hidden window back where it was left, if still on a screen, and maximises it if it was.
    pub(super) fn restore(id: window::Id) -> Task<()> {
        let Some(kept) = stored() else {
            return Task::none();
        };
        window::scale_factor(id).then(move |scale| {
            window::run(id, move |window| claim(window, scale, kept)).then(move |claimed| {
                let Some(inside) = claimed else {
                    return Task::none();
                };
                // In points, which the window library turns back into the same pixels. Moved first, so the place
                // read as the new size arrives is already the new one.
                let inside = inside * (1.0 / scale);
                let size = inside.size() * (1.0 / crate::appearance::drawn());
                window::move_to(id, inside.position()).chain(window::resize(id, size))
            })
        })
    }

    /// Under X11, marks the hidden window maximised if it was, and gives its kept inside in pixels if still on a
    /// screen, as the user's own choice (`USPosition`) and the inside's (`StaticGravity`): without the first the
    /// window manager places it itself as it is first shown.
    fn claim(window: &dyn window::Window, scale: f32, kept: WindowPlace) -> Option<Rectangle> {
        let (id, connection, root) = x11(window)?;
        if kept.maximised {
            maximise(connection, id);
        }
        let inside = inside_kept(kept, scale)?;
        if !on_a_screen(&screens(connection, root)?, inside) {
            return None;
        }
        let mut hints = WmSizeHints::get_normal_hints(connection, id)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .flatten()
            .unwrap_or_default();
        hints.position = Some((
            WmSizeHintsSpecification::UserSpecified,
            inside.x as i32,
            inside.y as i32,
        ));
        // The inside's place, which stays put as the window manager frames it, maximised or not.
        hints.win_gravity = Some(Gravity::STATIC);
        // Checked, so the window manager has it before the window library, on its own link, shows the window.
        hints.set_normal_hints(connection, id).ok()?.check().ok()?;
        Some(inside)
    }

    /// The kept inside in pixels: its place always (X11 counts all screens in one set of pixels); its size too at
    /// the scale it was kept at, else its size in points at this scale.
    fn inside_kept(kept: WindowPlace, scale: f32) -> Option<Rectangle> {
        let pixels = kept.pixels?;
        let [left, top, right, bottom] = pixels;
        let size = if in_points(pixels, scale) == [kept.left, kept.top, kept.right, kept.bottom] {
            Size::new((right - left) as f32, (bottom - top) as f32)
        } else {
            Size::new(
                ((kept.right - kept.left) as f32 * scale).round(),
                ((kept.bottom - kept.top) as f32 * scale).round(),
            )
        };
        Some(Rectangle::new(Point::new(left as f32, top as f32), size))
    }

    /// Edges in pixels as points, rounded: whole points can't say an odd pixel at twice the pixels per point.
    fn in_points(pixels: [i32; 4], scale: f32) -> [i32; 4] {
        pixels.map(|edge| (edge as f32 / scale).round() as i32)
    }

    /// Under X11, a hidden window's state goes in its own `_NET_WM_STATE`, read as it is shown (EWMH): the window
    /// manager ignores the window library's asks about a window not yet shown.
    fn maximise(connection: &RustConnection, id: u32) {
        let atom = |name: &[u8]| Some(connection.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let (Some(state), Some(tall), Some(wide)) = (
            atom(b"_NET_WM_STATE"),
            atom(b"_NET_WM_STATE_MAXIMIZED_VERT"),
            atom(b"_NET_WM_STATE_MAXIMIZED_HORZ"),
        ) else {
            return;
        };
        let set = connection.change_property32(
            PropMode::APPEND,
            id,
            state,
            AtomEnum::ATOM,
            &[tall, wide],
        );
        if !set.is_ok_and(|cookie| cookie.check().is_ok()) {
            log::warn!("The window wasn't marked maximised as it opened");
        }
    }

    /// Whether a place is at least partly on one of the screens, all in pixels.
    fn on_a_screen(screens: &[Rectangle], place: Rectangle) -> bool {
        screens.iter().any(|screen| screen.intersects(&place))
    }

    /// Under X11 (`None` under Wayland): the window's number, and Sidelight's own link to the display.
    fn x11(window: &dyn window::Window) -> Option<(u32, &'static RustConnection, u32)> {
        use window::raw_window_handle::RawWindowHandle;
        let id = match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => handle.window as u32,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => return None,
        };
        static DISPLAY: OnceLock<Option<(RustConnection, u32)>> = OnceLock::new();
        let (connection, root) = DISPLAY
            .get_or_init(|| {
                let (connection, screen) = x11rb::connect(None).ok()?;
                let root = connection.setup().roots.get(screen)?.root;
                Some((connection, root))
            })
            .as_ref()?;
        Some((id, connection, *root))
    }

    /// Under X11, every screen, in pixels.
    fn screens(connection: &RustConnection, root: u32) -> Option<Vec<Rectangle>> {
        let monitors = connection
            .randr_get_monitors(root, true)
            .ok()?
            .reply()
            .ok()?
            .monitors;
        let screen = |m: &x11rb::protocol::randr::MonitorInfo| {
            Rectangle::new(
                Point::new(m.x.into(), m.y.into()),
                Size::new(m.width.into(), m.height.into()),
            )
        };
        Some(monitors.iter().map(screen).collect())
    }

    /// Under X11, the window's inside on the screen, in pixels; the window library's place is the frame's, from a frame
    /// size read before the frame exists (so the inside's under KDE).
    fn inside(window: &dyn window::Window) -> Option<Rectangle> {
        let (id, connection, root) = x11(window)?;
        let size = connection.get_geometry(id).ok()?.reply().ok()?;
        let corner = connection
            .translate_coordinates(id, root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rectangle::new(
            Point::new(corner.dst_x.into(), corner.dst_y.into()),
            Size::new(size.width.into(), size.height.into()),
        ))
    }

    /// Notes the main window's size, place and maximising once it has moved or changed size, for `settled` to save a
    /// moment later if they have stayed put.
    pub(crate) fn changed(id: window::Id) -> Task<()> {
        if !super::kept() {
            return Task::none();
        }
        window::is_maximized(id).then(move |maximised| {
            window::size(id).then(move |size| {
                window::run(id, inside).then(move |pixels| {
                    window::scale_factor(id).then(move |scale| {
                        seen(size, pixels, scale, maximised);
                        Task::future(async {
                            async_io::Timer::after(SETTLE).await;
                        })
                    })
                })
            })
        })
    }

    fn seen(size: Size, pixels: Option<Rectangle>, scale: f32, maximised: bool) {
        let mut seen = SEEN.lock().unwrap();
        let before = seen.0.or_else(stored);
        let place = if maximised {
            // A maximised window keeps the size and place it goes back to.
            WindowPlace {
                maximised: true,
                ..before.unwrap_or(WindowPlace {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                    maximised: false,
                    pixels: None,
                })
            }
        } else if let Some(p) = pixels {
            let pixels = [p.x, p.y, p.x + p.width, p.y + p.height].map(|edge| edge as i32);
            let [left, top, right, bottom] = in_points(pixels, scale);
            WindowPlace {
                left,
                top,
                right,
                bottom,
                maximised: false,
                pixels: Some(pixels),
            }
        } else {
            // Under Wayland only the size: a place kept under X11 stays for the next time there.
            let (left, top) = before.map_or((0, 0), |before| (before.left, before.top));
            WindowPlace {
                left,
                top,
                right: left + (size.width * crate::appearance::drawn()).round() as i32,
                bottom: top + (size.height * crate::appearance::drawn()).round() as i32,
                maximised: false,
                pixels: before.and_then(|before| before.pixels),
            }
        };
        if seen.0 == Some(place) {
            return;
        }
        seen.0 = Some(place);
        seen.1 = Some(Instant::now());
    }

    /// Saves the main window's size and place once they have stayed put, on the window's own thread like every save
    /// there, so none can undo another.
    pub(crate) fn settled() {
        let place = {
            let mut seen = SEEN.lock().unwrap();
            match seen.1 {
                Some(changed) if changed.elapsed() >= SETTLE => seen.1 = None,
                _ => return,
            }
            seen.0
        };
        save(place);
    }

    /// Saves the main window's size and place as it closes, and at Quit.
    pub(crate) fn keep() {
        let place = {
            let mut seen = SEEN.lock().unwrap();
            seen.1 = None;
            seen.0
        };
        save(place);
    }

    fn save(place: Option<WindowPlace>) {
        let Some(place) = place else {
            return;
        };
        let mut store = match AccountStore::load_sync(&Some(crate::remote::store_path())) {
            Ok(store) if store.window_place() == Some(place) => return,
            Ok(store) => store,
            Err(e) => return log::warn!("The window's place wasn't saved: {e}"),
        };
        if let Err(e) = store.set_window_place_sync(place) {
            log::warn!("The window's place wasn't saved: {e}");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_kept_place_counts_if_any_part_is_on_a_screen() {
            let screens = [
                Rectangle::new(Point::ORIGIN, Size::new(1920.0, 1080.0)),
                Rectangle::new(Point::new(1920.0, 0.0), Size::new(1280.0, 1024.0)),
            ];
            let place = |x: f32| Rectangle::new(Point::new(x, 100.0), Size::new(700.0, 600.0));
            assert!(on_a_screen(&screens, place(2000.0)));
            // Partly on a screen is on it, as on the Mac and Windows.
            assert!(on_a_screen(&screens, place(-650.0)));
            // Off every screen: one since unplugged.
            assert!(!on_a_screen(&screens, place(3300.0)));
        }

        #[test]
        fn kept_pixels_are_exact_and_the_size_in_points_survives_a_new_scale() {
            let kept = |scale: f32| {
                let pixels = [155, 149, 1306, 1150];
                let [left, top, right, bottom] = in_points(pixels, scale);
                WindowPlace {
                    left,
                    top,
                    right,
                    bottom,
                    maximised: false,
                    pixels: Some(pixels),
                }
            };
            let exact = Rectangle::new(Point::new(155.0, 149.0), Size::new(1151.0, 1001.0));
            // An odd pixel at twice the pixels per point, which whole points can't say.
            assert_eq!(inside_kept(kept(2.0), 2.0), Some(exact));
            assert_eq!(inside_kept(kept(1.5), 1.5), Some(exact));
            // Kept at twice, opened at once: the same place, and the same size in points.
            let rescaled = Rectangle::new(Point::new(155.0, 149.0), Size::new(575.0, 500.0));
            assert_eq!(inside_kept(kept(2.0), 1.0), Some(rescaled));
            // Under Wayland only the size is kept.
            let wayland = WindowPlace {
                pixels: None,
                ..kept(1.0)
            };
            assert_eq!(inside_kept(wayland, 1.0), None);
        }
    }
}

#[cfg(windows)]
mod windows_place {
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};

    use iced::window::{self, raw_window_handle::RawWindowHandle};
    use sidelight_store::{AccountStore, WindowPlace};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromRect, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowPlacement, GetWindowRect, SIZE_MINIMIZED, SW_HIDE,
        SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT, WM_ENDSESSION, WM_ENTERSIZEMOVE,
        WM_EXITSIZEMOVE, WM_NCDESTROY, WM_SIZE, WPF_RESTORETOMAXIMIZED,
    };

    /// The open main window, for `keep`; 0 while there's none.
    static OPEN: AtomicIsize = AtomicIsize::new(0);
    /// While the window is dragged or resized by hand.
    static DRAGGED: AtomicBool = AtomicBool::new(false);

    fn store() -> Option<AccountStore> {
        AccountStore::load_sync(&Some(crate::remote::store_path())).ok()
    }

    const NO_RECT: RECT = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    fn placement() -> WINDOWPLACEMENT {
        WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            flags: 0,
            showCmd: 0,
            ptMinPosition: POINT { x: -1, y: -1 },
            ptMaxPosition: POINT { x: -1, y: -1 },
            rcNormalPosition: NO_RECT,
        }
    }

    pub(super) fn restore(window: &dyn window::Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = handle.hwnd.get() as HWND;
        let kept = store().and_then(|store| store.window_place()).map(|place| {
            let rect = RECT {
                left: place.left,
                top: place.top,
                right: place.right,
                bottom: place.bottom,
            };
            (rect, place.maximised)
        });
        // A place on no screen (one since unplugged) is tested before placing, as Windows would move it onto one.
        // It's in workspace coordinates, off screen coordinates by a taskbar's width at most: near enough.
        match kept
            .filter(|(rect, _)| !unsafe { MonitorFromRect(rect, MONITOR_DEFAULTTONULL) }.is_null())
        {
            Some((rect, maximised)) => put(hwnd, rect, maximised),
            None => centre(hwnd),
        }
        OPEN.store(hwnd as isize, Relaxed);
        unsafe { SetWindowSubclass(hwnd, Some(watch), 0, 0) };
    }

    /// Puts the hidden window where it was left.
    fn put(hwnd: HWND, rect: RECT, maximised: bool) {
        let mut at = WINDOWPLACEMENT {
            showCmd: SW_HIDE as u32,
            rcNormalPosition: rect,
            ..placement()
        };
        unsafe {
            SetWindowPlacement(hwnd, &at);
            // Again: moved to a screen at another scaling, the first is resized by the change.
            if maximised {
                at.showCmd = SW_SHOWMAXIMIZED as u32;
            }
            SetWindowPlacement(hwnd, &at);
        }
    }

    /// Puts the hidden window's frame in the middle of its screen, the taskbar left out (iced centres the window's
    /// inside on the whole screen).
    fn centre(hwnd: HWND) {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            rcMonitor: NO_RECT,
            rcWork: NO_RECT,
            dwFlags: 0,
        };
        let (mut outer, mut inner) = (NO_RECT, NO_RECT);
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
            if GetMonitorInfoW(monitor, &mut info) != 0
                && GetWindowRect(hwnd, &mut outer) != 0
                && GetClientRect(hwnd, &mut inner) != 0
            {
                let (x, y) = middle(info.rcWork, outer, inner.right);
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, flags);
            }
        }
    }

    /// Where the window's corner goes for its visible frame to sit in the middle of `work`. The window's rectangle
    /// takes in an unseen edge for resizing at the sides and bottom: its border less the one pixel drawn.
    fn middle(work: RECT, outer: RECT, inner_width: i32) -> (i32, i32) {
        let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
        let edge = ((width - inner_width) / 2 - 1).max(0);
        (
            (work.left + work.right - width) / 2,
            (work.top + work.bottom - (height - edge)) / 2,
        )
    }

    /// Saves the place when a drag ends, on maximise, restore or snap, and as Windows shuts down.
    unsafe extern "system" fn watch(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        match message {
            WM_ENTERSIZEMOVE => DRAGGED.store(true, Relaxed),
            WM_EXITSIZEMOVE => {
                DRAGGED.store(false, Relaxed);
                save(hwnd);
            }
            WM_SIZE if wparam != SIZE_MINIMIZED as usize && !DRAGGED.load(Relaxed) => save(hwnd),
            WM_ENDSESSION if wparam != 0 => save(hwnd),
            WM_NCDESTROY => {
                unsafe { RemoveWindowSubclass(hwnd, Some(watch), 0) };
            }
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    /// Saves where the main window is as it closes, and at Quit.
    pub(crate) fn keep() {
        let hwnd = OPEN.swap(0, Relaxed);
        if hwnd != 0 {
            save(hwnd as HWND);
        }
    }

    fn save(hwnd: HWND) {
        let mut placement = placement();
        if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
            return;
        }
        let r = placement.rcNormalPosition;
        let place = WindowPlace {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
            // Minimised from maximised comes back maximised.
            maximised: placement.showCmd == SW_SHOWMAXIMIZED as u32
                || placement.showCmd == SW_SHOWMINIMIZED as u32
                    && placement.flags & WPF_RESTORETOMAXIMIZED != 0,
            pixels: None,
        };
        if let Some(Err(e)) = store().map(|mut store| store.set_window_place_sync(place)) {
            log::warn!("The window's place wasn't saved: {e}");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_frame_goes_in_the_middle_of_the_work_area() {
            let rect = |left, top, right, bottom| RECT {
                left,
                top,
                right,
                bottom,
            };
            // As measured on a 2560 x 1440 screen at 100%: the window 591 x 539, its frame 577 x 532, its inside
            // 575 wide.
            let (x, y) = middle(rect(0, 0, 2560, 1440), rect(993, 470, 1584, 1009), 575);
            assert_eq!((x + 7 + 577 / 2, y + 532 / 2), (1279, 720));
            // A taskbar 48 high at the bottom.
            assert_eq!(
                middle(rect(0, 0, 2560, 1392), rect(0, 0, 591, 539), 575).1,
                430
            );
        }
    }
}
