//! Linux's tray icon, apart from the tray library the Mac and Windows use, so switching it off removes it completely.
//! Most desktops (KDE, GNOME with its AppIndicator extension) show icons listed with a StatusNotifierWatcher on the
//! message bus, which drops an icon only when the connection that listed it closes: the library uses GLib's shared
//! one, which never does, so here the icon has its own (ksni). Without a watcher, an X11 desktop may have an older
//! XEmbed tray (i3, tint2) for GTK's own icon; with neither, Sidelight acts as with the icon off (`has_tray`). The
//! window never waits on the bus (the icon has its own thread, a look gives up after `ANSWER`), so a stuck watcher
//! can't freeze it or Quit.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gtk::glib::{self, prelude::*};
use gtk::prelude::*;
use ksni::blocking::{Handle, TrayMethods};
use muda::{ContextMenu, Menu, MenuId, MenuItemKind};
use zbus::blocking::Connection;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
/// The start of a listening tray's own name (Plasma's, Waybar's).
const LISTENER: &str = "org.kde.StatusNotifierHost-";
/// How long the look waits for each answer from the bus.
const ANSWER: Duration = Duration::from_secs(5);

/// Where the icon can go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Host {
    /// A tray listed on the message bus.
    Bus,
    /// An X11 tray of the older kind (XEmbed).
    X11,
}

/// The last look's answer: 0 none, 1 `Bus`, 2 `X11`.
static HOST: AtomicU8 = AtomicU8::new(0);
/// Whether GTK draws on X11 (its tray icon can't dock anywhere under Wayland).
static GTK_ON_X11: AtomicBool = AtomicBool::new(false);

/// Noted once GTK has started, on its thread.
pub(crate) fn note_display() {
    let x11 = gtk::gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkX11Display");
    GTK_ON_X11.store(x11, Ordering::Relaxed);
}

/// The tray found by the last look, if any.
pub(crate) fn host() -> Option<Host> {
    match HOST.load(Ordering::Relaxed) {
        1 => Some(Host::Bus),
        2 => Some(Host::X11),
        _ => None,
    }
}

/// Looks for a tray now, off the window's thread: as `subscriptions::tray_times` asks and when Settings opens.
pub(crate) fn look() -> Option<Host> {
    // Kept for the looks; made again if it failed.
    static BUS: Mutex<Option<Connection>> = Mutex::new(None);
    let mut bus = BUS.lock().unwrap_or_else(|e| e.into_inner());
    if bus.is_none() {
        let session = zbus::connection::Builder::session().map(|b| b.method_timeout(ANSWER));
        *bus = crate::notices::linux::within(ANSWER, session).ok();
    }
    let host = if bus.as_ref().is_some_and(watcher_listens) {
        Some(Host::Bus)
    } else if GTK_ON_X11.load(Ordering::Relaxed) && x11_tray() {
        Some(Host::X11)
    } else {
        None
    };
    HOST.store(host.map_or(0, |h| h as u8 + 1), Ordering::Relaxed);
    host
}

/// Whether a watcher runs and a tray shows what it lists. Its name's owner is asked first, as calling the name would
/// start KDE's watcher wherever KDE is installed. A bus that doesn't answer in time counts as no tray.
fn watcher_listens(bus: &Connection) -> bool {
    let answer = || -> zbus::Result<bool> {
        let dbus = zbus::blocking::fdo::DBusProxy::new(bus)?;
        let name = zbus::names::BusName::try_from(WATCHER)?;
        if !dbus.name_has_owner(name.clone())? {
            return Ok(false);
        }
        // Read fresh: a kept answer would miss a tray coming or going.
        let watcher = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(bus)
            .destination(WATCHER)?
            .path("/StatusNotifierWatcher")?
            .interface(WATCHER)?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()?;
        if !watcher.get_property::<bool>("IsStatusNotifierHostRegistered")? {
            return Ok(false);
        }
        let named = dbus
            .list_names()?
            .iter()
            .any(|n| n.as_str().starts_with(LISTENER));
        let kded = dbus
            .get_connection_unix_process_id(name)
            .ok()
            .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
            .is_some_and(|program| program.starts_with("kded"));
        Ok(shows(named, kded))
    };
    answer().unwrap_or(false)
}

/// Whether a watcher's icons show. KDE's (in kded) always says a tray shows them, and a KDE program can start it on
/// another desktop, so it counts only with a tray listening by name; any other watcher is the tray.
fn shows(named: bool, kded: bool) -> bool {
    named || !kded
}

/// Whether X11 has a tray of the older kind: a window owning the screen's `_NET_SYSTEM_TRAY_S<n>`.
fn x11_tray() -> bool {
    use x11rb::protocol::xproto::ConnectionExt;
    let Ok((x11, screen)) = x11rb::connect(None) else {
        return false;
    };
    let name = format!("_NET_SYSTEM_TRAY_S{screen}");
    let atom = x11
        .intern_atom(true, name.as_bytes())
        .ok()
        .and_then(|c| c.reply().ok());
    atom.filter(|a| a.atom != 0)
        .and_then(|a| x11.get_selection_owner(a.atom).ok()?.reply().ok())
        .is_some_and(|owner| owner.owner != 0)
}

/// The lines chosen in the bus tray's menu, for the window to act on (`subscriptions::tray`).
static CHOSEN: Mutex<Vec<MenuId>> = Mutex::new(Vec::new());

pub(crate) fn chosen() -> Vec<MenuId> {
    std::mem::take(&mut *CHOSEN.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Whether the bus icon is listed now, as its thread last found.
static BUS_LISTED: AtomicBool = AtomicBool::new(false);
/// Whether the bus icon's last showing failed, so the next look makes it anew (`fits`).
static BUS_FAILED: AtomicBool = AtomicBool::new(false);
/// Whether GTK's icon is shown now.
static X11_LISTED: AtomicBool = AtomicBool::new(false);

/// Whether the icon is in a tray now (Settings' Quit button).
pub(crate) fn listed() -> bool {
    BUS_LISTED.load(Ordering::Relaxed) || X11_LISTED.load(Ordering::Relaxed)
}

/// What the bus icon's thread is asked to do, done in the order asked.
enum Ask {
    Show(BusTray),
    Lines(Vec<Line>),
    Remove,
}

fn ask(ask: Ask) {
    static ASKS: OnceLock<Option<Sender<Ask>>> = OnceLock::new();
    let asks = ASKS.get_or_init(|| {
        let (asks, asked) = mpsc::channel();
        std::thread::Builder::new()
            .name("tray icon".into())
            .spawn(move || bus_icon(asked))
            .inspect_err(|e| log::warn!("The tray icon's thread couldn't start: {e}"))
            .ok()
            .map(|_| asks)
    });
    if let Some(asks) = asks {
        let _ = asks.send(ask);
    }
}

/// The bus icon's thread, alone waiting on the bus for it (ksni waits with no time limit).
fn bus_icon(asked: Receiver<Ask>) {
    let mut shown: Option<Handle<BusTray>> = None;
    for ask in asked {
        match ask {
            Ask::Show(tray) => {
                if let Some(old) = shown.take() {
                    old.shutdown().wait();
                }
                shown = tray
                    .spawn()
                    .inspect_err(|e| log::warn!("The tray icon couldn't be shown: {e}"))
                    .ok();
                BUS_FAILED.store(shown.is_none(), Ordering::Relaxed);
            }
            Ask::Lines(lines) => {
                if let Some(handle) = &shown
                    && handle.update(|tray| tray.lines = lines).is_none()
                {
                    shown = None; // its service ended
                    BUS_FAILED.store(true, Ordering::Relaxed);
                }
            }
            Ask::Remove => {
                if let Some(old) = shown.take() {
                    old.shutdown().wait();
                }
            }
        }
        BUS_LISTED.store(shown.is_some(), Ordering::Relaxed);
    }
}

/// The icon as shown.
pub(crate) enum Shown {
    /// Listed on the message bus by its thread (`bus_icon`).
    Bus,
    X11 {
        icon: glib::Object,
        menu: std::rc::Rc<std::cell::RefCell<gtk::Menu>>,
    },
}

impl Shown {
    /// The icon with `menu` in the last look's tray; none without one or if GTK's failed.
    pub(crate) fn new(menu: &Menu, (pixels, width, height): (Vec<u8>, u32, u32)) -> Option<Self> {
        match host()? {
            Host::Bus => {
                BUS_FAILED.store(false, Ordering::Relaxed);
                ask(Ask::Show(BusTray {
                    lines: lines(&menu.items()),
                    picture: argb((pixels, width, height)),
                }));
                Some(Shown::Bus)
            }
            Host::X11 => x11_icon(menu, (pixels, width, height)),
        }
    }

    /// Whether it still fits the last look's tray; if not (another kind, none, or a failed bus icon), it's made anew.
    pub(crate) fn fits(&self) -> bool {
        match self {
            Shown::Bus => host() == Some(Host::Bus) && !BUS_FAILED.load(Ordering::Relaxed),
            Shown::X11 { .. } => host() == Some(Host::X11),
        }
    }

    /// GTK's menu is open; the desktop's own takes new lines while it is.
    pub(crate) fn menu_open(&self) -> bool {
        matches!(self, Shown::X11 { menu, .. } if menu.borrow().is_mapped())
    }

    pub(crate) fn set_menu(&mut self, menu: &Menu) {
        match self {
            Shown::Bus => ask(Ask::Lines(lines(&menu.items()))),
            Shown::X11 { menu: shown, .. } => *shown.borrow_mut() = menu.gtk_context_menu(),
        }
    }
}

impl Drop for Shown {
    /// Taken away: the bus icon's connection closed by its thread so the watcher drops it, GTK's icon hidden.
    fn drop(&mut self) {
        match self {
            Shown::Bus => ask(Ask::Remove),
            Shown::X11 { icon, .. } => {
                icon.set_property("visible", false);
                X11_LISTED.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// GTK's own tray icon (GtkStatusIcon, made by type name: the bindings leave it out), opened by either button.
fn x11_icon(menu: &Menu, (pixels, width, height): (Vec<u8>, u32, u32)) -> Option<Shown> {
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
    let pixbuf = Pixbuf::from_bytes(
        &glib::Bytes::from_owned(pixels),
        Colorspace::Rgb,
        true,
        8,
        width as i32,
        height as i32,
        width as i32 * 4,
    );
    // SAFETY: GTK has started (main.rs); this only registers and returns GtkStatusIcon's type.
    let kind: glib::Type =
        unsafe { glib::translate::from_glib(gtk::ffi::gtk_status_icon_get_type()) };
    let icon = glib::Object::builder_with_type(kind)
        .property("pixbuf", &pixbuf)
        .property("title", crate::APP_NAME)
        .property("tooltip-text", crate::APP_NAME)
        .build();
    let shown = std::rc::Rc::new(std::cell::RefCell::new(menu.gtk_context_menu()));
    for signal in ["activate", "popup-menu"] {
        let shown = shown.clone();
        icon.connect_local(signal, false, move |_| {
            shown.borrow().popup_at_pointer(None);
            None
        });
    }
    X11_LISTED.store(true, Ordering::Relaxed);
    Some(Shown::X11 { icon, menu: shown })
}

/// The bus tray: its picture and its menu's lines.
pub(crate) struct BusTray {
    lines: Vec<Line>,
    picture: ksni::Icon,
}

/// A line of the menu, as the bus is sent it.
#[derive(Debug, PartialEq)]
enum Line {
    Item {
        id: MenuId,
        text: String,
        enabled: bool,
    },
    Sub {
        text: String,
        lines: Vec<Line>,
    },
    Gap,
}

/// The lines of the Mac and Windows menu (`tray::Lines`), whose only fixed lines are separators.
fn lines(items: &[MenuItemKind]) -> Vec<Line> {
    items
        .iter()
        .filter_map(|line| match line {
            MenuItemKind::MenuItem(l) => Some(Line::Item {
                id: l.id().clone(),
                text: l.text(),
                enabled: l.is_enabled(),
            }),
            MenuItemKind::Submenu(l) => Some(Line::Sub {
                text: l.text(),
                lines: lines(&l.items()),
            }),
            MenuItemKind::Predefined(_) => Some(Line::Gap),
            _ => None,
        })
        .collect()
}

/// The words for the bus, where an underscore marks a line's key letter, so a real one is doubled.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

/// The picture as the bus takes it: each pixel's alpha first.
fn argb((pixels, width, height): (Vec<u8>, u32, u32)) -> ksni::Icon {
    let data = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| [a, r, g, b])
        .collect();
    ksni::Icon {
        width: width as i32,
        height: height as i32,
        data,
    }
}

fn item(line: &Line) -> ksni::MenuItem<BusTray> {
    match line {
        Line::Item { id, text, enabled } => {
            let id = id.clone();
            ksni::menu::StandardItem {
                label: label(text),
                enabled: *enabled,
                activate: Box::new(move |_| {
                    CHOSEN
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(id.clone());
                }),
                ..Default::default()
            }
            .into()
        }
        Line::Sub { text, lines } => ksni::menu::SubMenu {
            label: label(text),
            submenu: lines.iter().map(item).collect(),
            ..Default::default()
        }
        .into(),
        Line::Gap => ksni::MenuItem::Separator,
    }
}

impl ksni::Tray for BusTray {
    /// A click opens the menu, as the tray library's did.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        crate::defaults::APP_ID.into()
    }

    /// The name desktops list the icon by.
    fn title(&self) -> String {
        crate::APP_NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.picture.clone()]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: crate::APP_NAME.into(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        self.lines.iter().map(item).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices::linux::tests::private_bus;

    /// Each kind of line keeps its id, words and state; underscores are doubled.
    #[test]
    fn the_menu_comes_across_line_by_line() {
        use muda::{MenuItem, PredefinedMenuItem, Submenu};
        gtk::init().ok(); // muda's lines need GTK where there is one
        let menu = Menu::new();
        let sub = Submenu::with_id("sub", "My_App: runs out in 5 days", true);
        sub.append(&MenuItem::with_id("refresh", "Refresh Now", true, None))
            .unwrap();
        menu.append_items(&[
            &MenuItem::with_id("head", "iPhone", false, None),
            &PredefinedMenuItem::separator(),
            &sub,
        ])
        .unwrap();
        let read = lines(&menu.items());
        assert_eq!(
            read,
            vec![
                Line::Item {
                    id: MenuId::new("head"),
                    text: "iPhone".into(),
                    enabled: false
                },
                Line::Gap,
                Line::Sub {
                    text: "My_App: runs out in 5 days".into(),
                    lines: vec![Line::Item {
                        id: MenuId::new("refresh"),
                        text: "Refresh Now".into(),
                        enabled: true,
                    }],
                },
            ]
        );
        assert_eq!(label("My_App"), "My__App");
    }

    /// A stand-in watcher (not KDE's), saying whether a tray shows what it lists.
    struct Watcher(std::sync::Arc<AtomicBool>);

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        #[zbus(property)]
        fn is_status_notifier_host_registered(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    /// No watcher, then one saying no tray, then the same saying one (read fresh).
    #[test]
    fn a_tray_is_found_only_where_a_watcher_has_one() {
        let Some(bus) = private_bus() else {
            eprintln!("no dbus-daemon here: skipped");
            return;
        };
        let connect = || zbus::blocking::connection::Builder::address(bus.1.as_str()).unwrap();
        let asking = connect().build().unwrap();
        assert!(!watcher_listens(&asking));
        let tray = std::sync::Arc::new(AtomicBool::new(false));
        let _watcher = connect()
            .name(WATCHER)
            .unwrap()
            .serve_at("/StatusNotifierWatcher", Watcher(tray.clone()))
            .unwrap()
            .build()
            .unwrap();
        assert!(!watcher_listens(&asking));
        tray.store(true, Ordering::Relaxed);
        assert!(watcher_listens(&asking));
    }

    /// KDE's watcher counts only with a tray listening by name; any other is the tray.
    #[test]
    fn kdes_watcher_needs_a_tray_listening() {
        assert!(shows(true, true));
        assert!(!shows(false, true));
        assert!(shows(false, false));
        assert!(shows(true, false));
    }

    #[test]
    fn the_picture_goes_alpha_first() {
        let icon = argb((vec![1, 2, 3, 4, 5, 6, 7, 8], 2, 1));
        assert_eq!(icon.data, [4, 1, 2, 3, 8, 5, 6, 7]);
        assert_eq!((icon.width, icon.height), (2, 1));
    }
}
