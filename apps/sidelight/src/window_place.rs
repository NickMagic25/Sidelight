//! The main window opens at the size and place it was left: hidden at first, put there, then shown, so it never
//! jumps. The Mac keeps the place itself (the window's frame autosave); Windows and Linux in the settings file, saved
//! as it changes and as the window closes. A place off every screen opens in the middle (on Linux, where the desktop
//! puts it). Under Wayland the desktop always chooses, so only the size is kept.

use iced::{Point, Size, Task, window};

/// Opens the main window where it was left.
pub(crate) fn open() -> (window::Id, Task<window::Id>) {
    // A new window starts at the usual zoom; its size then sets it.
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

/// The size of the window's screen, once it is on one, and of the window, in the screen's points. iced answers in the
/// page's, at the zoom drawn at that moment, which may have changed before the answer is here: asked again until not.
pub(crate) fn sizes(id: window::Id) -> Task<(Option<Size>, Size)> {
    let zoom = move || window::run(id, |_| crate::appearance::zoom());
    zoom().then(move |before| {
        window::monitor_size(id).then(move |screen| {
            window::size(id).then(move |size| {
                zoom().then(move |now| match now == before {
                    true => Task::done((screen.map(|screen| screen * now), size * now)),
                    false => sizes(id),
                })
            })
        })
    })
}

/// Brings a window made bigger where it stood back inside its screen. The Mac does it itself.
pub(crate) fn onto_screen(id: window::Id) -> Task<()> {
    #[cfg(windows)]
    return window::run(id, windows_place::onto_screen);
    #[cfg(not(windows))]
    {
        let _ = id;
        Task::none()
    }
}

/// The room round a window on its own screen, the menu bar, Dock, taskbar and panels left out, in the screen's points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Room {
    /// Its frame's corner, as `window::move_to` takes it.
    pub corner: Point,
    pub above: f32,
    pub below: f32,
}

impl Room {
    /// From tops and feet at `scale` pixels per point.
    fn new(corner: Point, frame: [f32; 2], work: [f32; 2], scale: f32) -> Self {
        Self {
            corner: Point::new(corner.x / scale, corner.y / scale),
            above: (frame[0] - work[0]) / scale,
            below: (work[1] - frame[1]) / scale,
        }
    }
}

/// Nothing under Wayland, which tells no window's place.
pub(crate) fn room(id: window::Id) -> Task<Option<Room>> {
    window::scale_factor(id)
        .then(move |scale| window::run(id, move |window| room_at(window, scale)))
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

/// The Mac's own window, alive as long as `window`.
#[cfg(target_os = "macos")]
fn ns_window(
    window: &dyn window::Window,
) -> Option<(
    objc2::rc::Retained<objc2_app_kit::NSWindow>,
    objc2::MainThreadMarker,
)> {
    use window::raw_window_handle::RawWindowHandle;
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: the window's own view, alive as long as `window`, on the main thread where windows run.
    let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    Some((view.window()?, objc2::MainThreadMarker::from(view)))
}

#[cfg(target_os = "macos")]
fn room_at(window: &dyn window::Window, _: f32) -> Option<Room> {
    let (window, main) = ns_window(window)?;
    // The Mac counts up from the foot of the first screen
    let first = objc2_app_kit::NSScreen::screens(main)
        .firstObject()?
        .frame();
    let down = |y: f64| (first.size.height - y) as f32;
    let edges = |rect: objc2_foundation::NSRect| {
        [down(rect.origin.y + rect.size.height), down(rect.origin.y)]
    };
    let frame = window.frame();
    let work = window.screen()?.visibleFrame();
    let corner = Point::new(frame.origin.x as f32, edges(frame)[0]);
    Some(Room::new(corner, edges(frame), edges(work), 1.0))
}

#[cfg(target_os = "macos")]
fn restore(window: &dyn window::Window) {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{NSIntersectsRect, NSRectFromString, NSString, NSUserDefaults};

    let Some((window, main)) = ns_window(window) else {
        return;
    };
    let kept = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("NSWindow Frame Sidelight"))
        .map(|kept| NSRectFromString(&kept));
    let screens = NSScreen::screens(main);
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
use windows_place::{restore, room_at};

/// The window's place is kept as it changes, on the Mac.
#[cfg(target_os = "macos")]
pub(crate) fn keep() {}

#[cfg(target_os = "linux")]
use linux_place::room_at;
#[cfg(target_os = "linux")]
pub(crate) use linux_place::{changed, keep, note, settled};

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

    use crate::appearance::{SCALE, fit_in, kept_least, screen_fit};

    /// Room for a window's frame, in pixels, past its inside: the frame itself isn't there yet to be measured.
    const FRAME: f32 = 10.0;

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
        let size = Size::new(
            (place.right - place.left) as f32,
            (place.bottom - place.top) as f32,
        );
        // Kept in the screen's points; asked in the page's, at the zoom a window opens with.
        settings.size = at_least(size) * (1.0 / SCALE);
        settings.maximized = place.maximised;
    }

    /// A size kept opens at the smallest or more, and 1.3.0's own opening size at today's.
    fn at_least(size: Size) -> Size {
        let least = kept_least(size, screen_fit());
        Size::new(size.width.max(least.width), size.height.max(least.height))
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
                let size = inside.size() * (1.0 / crate::appearance::zoom());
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
        let screen = screen_of(&screens(connection, root)?, inside)?;
        let fit = fit_in(screen.size() * (1.0 / scale));
        let work = work_area(connection, root)
            .and_then(|work| work.intersection(&screen))
            .unwrap_or(screen);
        let least = kept_least(inside.size() * (1.0 / scale), fit);
        let inside = raised(inside, least * scale, work);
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

    /// The screen with the most of a place on it, if any has, all in pixels.
    fn screen_of(screens: &[Rectangle], place: Rectangle) -> Option<Rectangle> {
        let on = |screen: &Rectangle| screen.intersection(&place).map_or(0.0, |part| part.area());
        screens
            .iter()
            .copied()
            .filter(|screen| on(screen) > 0.0)
            .max_by(|a, b| on(a).total_cmp(&on(b)))
    }

    /// A place raised to the smallest size. Where that takes it past the end of `work`, it moves back as far as it has
    /// to; one that needn't grow stays where it was left, even partly off the screen.
    fn raised(place: Rectangle, least: Size, work: Rectangle) -> Rectangle {
        let along = |at: f32, was: f32, least: f32, start: f32, length: f32| {
            let end = start + length;
            let last = (at + was).clamp(end - FRAME, end);
            if was < least && at + least > last {
                ((last - least).max(start), least)
            } else {
                (at, was.max(least))
            }
        };
        let (x, width) = along(place.x, place.width, least.width, work.x, work.width);
        let (y, height) = along(place.y, place.height, least.height, work.y, work.height);
        Rectangle::new(Point::new(x, y), Size::new(width, height))
    }

    /// Under X11, all the screens less the desktop's panels, in pixels.
    fn work_area(connection: &RustConnection, root: u32) -> Option<Rectangle> {
        let name = b"_NET_WORKAREA";
        let atom = connection.intern_atom(true, name).ok()?.reply().ok()?.atom;
        let kind = AtomEnum::CARDINAL;
        let area = connection.get_property(false, root, atom, kind, 0, 4);
        let area: Vec<u32> = area.ok()?.reply().ok()?.value32()?.collect();
        let [x, y, width, height] = <[u32; 4]>::try_from(area).ok()?.map(|side| side as f32);
        Some(Rectangle::new(Point::new(x, y), Size::new(width, height)))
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

    pub(super) fn room_at(window: &dyn window::Window, scale: f32) -> Option<super::Room> {
        let inside = inside(window)?;
        let (id, connection, root) = x11(window)?;
        let screen = screen_of(&screens(connection, root)?, inside)?;
        let work = work_area(connection, root)
            .and_then(|work| work.intersection(&screen))
            .unwrap_or(screen);
        let [left, _, top, foot] = frame(connection, id).unwrap_or_default();
        let corner = Point::new(inside.x - left, inside.y - top);
        Some(super::Room::new(
            corner,
            [corner.y, inside.y + inside.height + foot],
            [work.y, work.y + work.height],
            scale,
        ))
    }

    /// The desktop's frame round a window: left, right, top and foot, in pixels.
    fn frame(connection: &RustConnection, id: u32) -> Option<[f32; 4]> {
        let name = b"_NET_FRAME_EXTENTS";
        let atom = connection.intern_atom(true, name).ok()?.reply().ok()?.atom;
        let sides = connection.get_property(false, id, atom, AtomEnum::CARDINAL, 0, 4);
        let sides: Vec<u32> = sides.ok()?.reply().ok()?.value32()?.collect();
        Some(<[u32; 4]>::try_from(sides).ok()?.map(|side| side as f32))
    }

    /// Notes the main window's size, place and maximising once it has moved or changed size, for `settled` to save a
    /// moment later if they have stayed put.
    pub(crate) fn changed(id: window::Id) -> Task<()> {
        note(id).then(|()| {
            Task::future(async {
                async_io::Timer::after(SETTLE).await;
            })
        })
    }

    /// Notes them as they are now: also as the window is closed, which may be before a resize is told as settled.
    pub(crate) fn note(id: window::Id) -> Task<()> {
        if !super::kept() {
            return Task::none();
        }
        window::is_maximized(id).then(move |maximised| {
            super::sizes(id).then(move |(_, size)| {
                window::run(id, inside).then(move |pixels| {
                    window::scale_factor(id).map(move |scale| seen(size, pixels, scale, maximised))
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
                right: left + size.width.round() as i32,
                bottom: top + size.height.round() as i32,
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
        let saved = AccountStore::change(&crate::remote::store_path(), |store| {
            match store.window_place() == Some(place) {
                true => Ok(()),
                false => store.set_window_place_sync(place),
            }
        });
        if let Err(e) = saved {
            log::warn!("The window's place wasn't saved: {e}");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::appearance::{LEAST, smallest};

        #[test]
        fn a_kept_place_counts_if_any_part_is_on_a_screen() {
            let screens = [
                Rectangle::new(Point::ORIGIN, Size::new(1920.0, 1080.0)),
                Rectangle::new(Point::new(1920.0, 0.0), Size::new(1280.0, 1024.0)),
            ];
            let place = |x: f32| Rectangle::new(Point::new(x, 100.0), Size::new(700.0, 600.0));
            assert_eq!(screen_of(&screens, place(2000.0)), Some(screens[1]));
            // Partly on a screen is on it, as on the Mac and Windows; across two, on the one with more of it.
            assert_eq!(screen_of(&screens, place(-650.0)), Some(screens[0]));
            assert_eq!(screen_of(&screens, place(1800.0)), Some(screens[1]));
            // Off every screen: one since unplugged.
            assert_eq!(screen_of(&screens, place(3300.0)), None);
        }

        #[test]
        fn a_smaller_kept_window_grows_on_the_screen() {
            let rect =
                |x, y, width, height| Rectangle::new(Point::new(x, y), Size::new(width, height));
            // 1200 high with a panel 40 high at the bottom.
            let work = rect(0.0, 0.0, 1920.0, 1160.0);
            // 1.3.0's in the bottom right corner, inside a frame 5 wide: the frame stays in the corner.
            let corner = rect(1340.0, 655.0, 575.0, 500.0);
            assert_eq!(
                raised(corner, LEAST, work),
                rect(1215.0, 555.0, 700.0, 600.0)
            );
            // Not at the edge, but too near to grow there.
            let near = rect(1300.0, 600.0, 575.0, 500.0);
            assert_eq!(raised(near, LEAST, work), rect(1210.0, 550.0, 700.0, 600.0));
            // Room to grow, or nothing to grow: left where it is, even off the edge.
            let free = rect(100.0, 100.0, 575.0, 500.0);
            assert_eq!(raised(free, LEAST, work), rect(100.0, 100.0, 700.0, 600.0));
            let off = rect(1700.0, 900.0, 857.0, 716.0);
            assert_eq!(raised(off, LEAST, work), off);
        }

        #[test]
        fn a_kept_size_opens_the_same_and_never_under_the_smallest() {
            for (width, height) in [(857.0, 716.0), (1046.0, 875.0), (2138.0, 1786.0)] {
                let kept = Size::new(width, height);
                let shown = at_least(kept) * (1.0 / SCALE) * SCALE;
                assert_eq!(Size::new(shown.width.round(), shown.height.round()), kept);
            }
            assert_eq!(
                at_least(Size::new(400.0, 900.0)),
                Size::new(smallest().width, 900.0)
            );
            // 1.3.0's own opening size, which nobody chose.
            assert_eq!(at_least(Size::new(575.0, 500.0)), LEAST);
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
        ENDSESSION_CLOSEAPP, GetClientRect, GetWindowPlacement, GetWindowRect, IsZoomed,
        SIZE_MINIMIZED, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SWP_NOACTIVATE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT, WM_ENDSESSION,
        WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_SIZE, WPF_RESTORETOMAXIMIZED,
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

    pub(super) fn onto_screen(window: &dyn window::Window) {
        let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else {
            return;
        };
        let hwnd = handle.hwnd.get() as HWND;
        if unsafe { IsZoomed(hwnd) } != 0 {
            return;
        }
        if let Some((work, outer, inner_width)) = measure(hwnd) {
            let (x, y) = within(work, outer, inner_width);
            if (x, y) != (outer.left, outer.top) {
                move_to(hwnd, x, y);
                save(hwnd);
            }
        }
    }

    pub(super) fn room_at(window: &dyn window::Window, scale: f32) -> Option<super::Room> {
        let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let (work, outer, _) = measure(handle.hwnd.get() as HWND)?;
        Some(super::Room::new(
            iced::Point::new(outer.left as f32, outer.top as f32),
            [outer.top as f32, outer.bottom as f32],
            [work.top as f32, work.bottom as f32],
            scale,
        ))
    }

    /// The window's screen less the taskbar, the window's rectangle and its inside's width.
    fn measure(hwnd: HWND) -> Option<(RECT, RECT, i32)> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            rcMonitor: NO_RECT,
            rcWork: NO_RECT,
            dwFlags: 0,
        };
        let (mut outer, mut inner) = (NO_RECT, NO_RECT);
        let measured = unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
            GetMonitorInfoW(monitor, &mut info) != 0
                && GetWindowRect(hwnd, &mut outer) != 0
                && GetClientRect(hwnd, &mut inner) != 0
        };
        measured.then_some((info.rcWork, outer, inner.right))
    }

    fn move_to(hwnd: HWND, x: i32, y: i32) {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, flags) };
    }

    /// Where the window's corner goes to have its whole visible frame on `work`, moved no further than it has to be.
    fn within(work: RECT, outer: RECT, inner_width: i32) -> (i32, i32) {
        let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
        let edge = ((width - inner_width) / 2 - 1).max(0);
        (
            outer
                .left
                .min(work.right - width + edge)
                .max(work.left - edge),
            outer.top.min(work.bottom - height + edge).max(work.top),
        )
    }

    /// Puts the hidden window's frame in the middle of its screen, the taskbar left out (iced centres the window's
    /// inside on the whole screen).
    fn centre(hwnd: HWND) {
        if let Some((work, outer, inner_width)) = measure(hwnd) {
            let (x, y) = middle(work, outer, inner_width);
            move_to(hwnd, x, y);
        }
    }

    /// Where the window's corner goes for its visible frame to sit in the middle of `work`. The window's rectangle
    /// takes in an unseen edge for resizing at the sides and bottom: its border less the one pixel drawn.
    fn middle(work: RECT, outer: RECT, inner_width: i32) -> (i32, i32) {
        let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
        let edge = ((width - inner_width) / 2 - 1).max(0);
        // Never past the top left, so the title bar stays on screen even when the window is bigger than it.
        (
            ((work.left + work.right - width) / 2).max(work.left - edge),
            ((work.top + work.bottom - (height - edge)) / 2).max(work.top),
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
            WM_ENDSESSION if wparam != 0 => {
                save(hwnd);
                // Nothing more of it runs then. An installer only asking it to close sends it to the tray.
                if lparam & ENDSESSION_CLOSEAPP as LPARAM == 0 {
                    sidelight_utils::stop_copies();
                }
            }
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
        let saved = AccountStore::change(&crate::remote::store_path(), |store| {
            store.set_window_place_sync(place)
        });
        if let Err(e) = saved {
            log::warn!("The window's place wasn't saved: {e}");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Windows ends the program once this message is answered, as someone signs out: run again as one that saves a
        /// big file, gets it and ends, with a data folder of its own.
        #[test]
        fn a_sign_out_mid_save_leaves_no_part() {
            use std::fs;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, HWND_MESSAGE, SendMessageW,
            };
            const SAVES_IN: &str = "SIDELIGHT_TEST_SIGNED_OUT_IN";
            let part = |dir: &std::path::Path| {
                let mut files = fs::read_dir(dir).unwrap().flatten();
                files.any(|f| f.file_name().to_string_lossy().ends_with(".part"))
            };
            if let Some(dir) = std::env::var_os(SAVES_IN) {
                let dir = std::path::PathBuf::from(dir);
                let (file, chosen) = (dir.join("new"), dir.join("Game.ipa"));
                let none = std::ptr::null_mut();
                let class = windows_sys::w!("STATIC");
                let hwnd = unsafe {
                    let title = std::ptr::null();
                    let hwnd = CreateWindowExW(
                        0,
                        class,
                        title,
                        0,
                        0,
                        0,
                        0,
                        0,
                        HWND_MESSAGE,
                        none,
                        none,
                        title.cast(),
                    );
                    SetWindowSubclass(hwnd, Some(watch), 0, 0);
                    // An installer asking: saves still work after.
                    SendMessageW(hwnd, WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP as LPARAM);
                    hwnd
                };
                std::thread::spawn(move || sidelight_utils::save_file(&file, &chosen, |_| ()));
                let begun = std::time::Instant::now();
                while !part(&dir) {
                    assert!(begun.elapsed().as_secs() < 30, "nothing is saved");
                    std::thread::yield_now();
                }
                unsafe { SendMessageW(hwnd, WM_ENDSESSION, 1, 0) };
                std::process::exit(0);
            }
            let dir = std::env::temp_dir().join(format!("sidelight-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let file = fs::File::create(dir.join("new")).unwrap();
            file.set_len(400_000_000).unwrap(); // never saved whole
            let name = "window_place::windows_place::tests::a_sign_out_mid_save_leaves_no_part";
            let ended = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .envs([(SAVES_IN, &dir), ("APPDATA", &dir)])
                .status();
            let left = (part(&dir), dir.join("Game.ipa").exists());
            drop(file);
            fs::remove_dir_all(&dir).unwrap();
            assert!(ended.unwrap().success());
            assert_eq!(
                left,
                (false, false),
                "a part is left, or it was saved whole"
            );
        }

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
            // A window taller than the screen keeps its title bar on it.
            assert_eq!(
                middle(rect(0, 0, 1093, 574), rect(0, 0, 716, 639), 700).1,
                0
            );
            // Grown where it stood in the bottom right corner: back inside, its unseen edge past the sides.
            let work = rect(0, 0, 2560, 1392);
            let grown = rect(1976, 853, 2692, 1492);
            assert_eq!(within(work, grown, 700), (2560 - 716 + 7, 1392 - 639 + 7));
            // Already inside: left where it is.
            let inside = rect(100, 100, 816, 739);
            assert_eq!(within(work, inside, 700), (100, 100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second screen, 900 high, its foot level with a first one 1440 high, at 150%.
    #[test]
    fn room_is_on_the_windows_own_screen() {
        let corner = Point::new(3000.0, 700.0);
        let room = Room::new(corner, [700.0, 1100.0], [540.0, 1368.0], 1.5);
        assert_eq!(room.corner, Point::new(2000.0, 700.0 / 1.5));
        assert_eq!((room.above * 1.5).round(), 160.0);
        assert_eq!((room.below * 1.5).round(), 268.0);
    }
}
