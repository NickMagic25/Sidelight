//! The icon in the menu bar (Mac) or the notification area (Windows, Linux), and its menu: Open, Update Available,
//! each app kept for Auto Refresh with when it runs out (Refresh Now, Forget), and Quit.
use std::collections::HashMap;

use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshApp};
use tray_icon::menu::{
    IsMenuItem, Menu, MenuId, MenuItem, MenuItemKind, PredefinedMenuItem, Result, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[cfg(target_os = "windows")]
const PICTURE: &[u8] = include_bytes!("tray_colored.png");
#[cfg(not(target_os = "windows"))]
const PICTURE: &[u8] = include_bytes!("tray.png");

/// What a menu item does.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayAction {
    Show,
    Update,
    Quit,
    RefreshApp { udid: String, app_path: String },
    ForgetApp { udid: String, app_path: String },
}

pub(crate) struct Tray {
    _icon: TrayIcon,
    menu: Menu,
    lines: Lines,
    actions: HashMap<MenuId, TrayAction>,
}

impl Tray {
    pub(crate) fn new(store: &AccountStore, update: bool) -> Self {
        let menu = Menu::new();
        let mut lines = Lines::default();
        let actions = lines.fill(&menu, store, update);
        let (pixels, width, height) = crate::defaults::png_pixels(PICTURE);
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(crate::APP_NAME)
            .with_icon(
                Icon::from_rgba(pixels, width, height).expect("the icon's pixels fill its size"),
            )
            // On the Mac, drawn in the menu bar's own colour.
            .with_icon_as_template(true);
        // On Windows a left click opens the window (subscriptions::tray); the menu comes up only on a right click.
        #[cfg(target_os = "windows")]
        let icon = icon.with_menu_on_left_click(false);
        let icon = icon.build().expect("Failed to build tray icon");
        Self {
            _icon: icon,
            menu,
            lines,
            actions,
        }
    }

    /// The menu brought up to date from the saved apps (one added or forgotten, or the time left changed), in place.
    /// On Linux made anew: GTK can't change a submenu's words there.
    pub(crate) fn update(&mut self, store: &AccountStore, update: bool) {
        #[cfg(target_os = "linux")]
        {
            let _ = self._icon.set_visible(true); // shown again if hidden (`hide`)
            (self.menu, self.lines) = (Menu::new(), Lines::default());
        }
        self.actions = self.lines.fill(&self.menu, store, update);
        #[cfg(target_os = "linux")]
        self._icon.set_menu(Some(Box::new(self.menu.clone())));
    }

    /// Linux: the icon hidden, but kept. One taken away there is only marked idle and its picture deleted: the tray
    /// library never frees it on the message bus, so each icon made after it was another, the old ones left empty.
    #[cfg(target_os = "linux")]
    pub(crate) fn hide(&mut self) {
        let _ = self._icon.set_visible(false);
    }

    pub(crate) fn action(&self, id: &MenuId) -> Option<&TrayAction> {
        self.actions.get(id)
    }
}

/// The menu's lines by an id naming what each is, each made once and kept while the menu has it. The menu is made
/// again every 30 s, and a line chosen must still be the menu's when the choice arrives: Windows names it by the
/// line's own number, sent once the menu has closed, which a line made anew wouldn't have, so the choice was lost;
/// the Mac and Linux name it by the line's id, which was new each time too. Separators are kept too: each one made
/// uses up a number.
#[derive(Default)]
struct Lines(HashMap<MenuId, MenuItemKind>);

impl Lines {
    /// The lines from the saved apps put in `menu`, and what each one that can be chosen does.
    fn fill(
        &mut self,
        menu: &Menu,
        store: &AccountStore,
        update: bool,
    ) -> HashMap<MenuId, TrayAction> {
        let mut making = Making {
            last: &mut self.0,
            lines: HashMap::new(),
            actions: HashMap::new(),
        };
        let mut top = vec![making.item("open", &t!("tray_open"), TrayAction::Show)];
        if update {
            top.push(making.item("update", &t!("update_tray"), TrayAction::Update));
        }
        top.push(making.separator("separator-top"));

        // In the same order each time (the saved list has none), so the menu isn't put together again for nothing.
        let mut phones: Vec<_> = store
            .refreshes()
            .iter()
            .filter(|(_, phone)| !phone.apps.is_empty())
            .collect();
        phones.sort_by(|(a, x), (b, y)| (&x.name, a).cmp(&(&y.name, b)));
        if !phones.is_empty() {
            let auto_refresh = making.submenu("auto-refresh", &t!("tray_auto_refresh"));
            let mut under = Vec::new();
            for (udid, phone) in phones {
                // The phone's name, as a heading that can't be chosen.
                let mut name = phone.name.clone();
                if crate::busy::holder(udid) == Some(crate::busy::Holder::PhoneInstall) {
                    name = format!("{name} · {}", t!("tray_installing_from_phone"));
                }
                let heading = making.line(&format!("header-{udid}"), &name, |id, name| {
                    MenuItemKind::MenuItem(MenuItem::with_id(id, name, false, None))
                });
                under.push(heading);
                for app in &phone.apps {
                    let app_path = app.path.to_string_lossy().into_owned();
                    let mut line = app_line(udid, app);
                    if store.signing_blocked(&phone.account) {
                        line = format!("{line} · {}", t!("tray_signing_blocked"));
                    }
                    let entry = making.submenu(&format!("app {udid} {app_path}"), &line);
                    let refresh = TrayAction::RefreshApp {
                        udid: udid.clone(),
                        app_path: app_path.clone(),
                    };
                    let refresh = making.item(
                        &format!("refresh {udid} {app_path}"),
                        &t!("tray_refresh_now"),
                        refresh,
                    );
                    let forget = TrayAction::ForgetApp {
                        udid: udid.clone(),
                        app_path: app_path.clone(),
                    };
                    let forget = making.item(
                        &format!("forget {udid} {app_path}"),
                        &t!("tray_forget"),
                        forget,
                    );
                    put(entry.as_submenu_unchecked(), &[refresh, forget]);
                    under.push(entry);
                }
                under.push(making.separator(&format!("separator-{udid}")));
            }
            put(auto_refresh.as_submenu_unchecked(), &under);
            top.extend([auto_refresh, making.separator("separator-end")]);
        }

        let quit = t!("tray_quit", app = crate::APP_NAME);
        top.push(making.item("quit", &quit, TrayAction::Quit));
        put(menu, &top);
        let Making { lines, actions, .. } = making;
        self.0 = lines; // the lines no longer in the menu go
        actions
    }
}

/// One making of the menu: each line taken from the last making's when it had one with the same id.
struct Making<'a> {
    last: &'a mut HashMap<MenuId, MenuItemKind>,
    lines: HashMap<MenuId, MenuItemKind>,
    actions: HashMap<MenuId, TrayAction>,
}

impl Making<'_> {
    /// The line `id`, showing `text`: the last making's, or a new one from `new`.
    fn line(
        &mut self,
        id: &str,
        text: &str,
        new: impl FnOnce(MenuId, &str) -> MenuItemKind,
    ) -> MenuItemKind {
        let id = MenuId::new(id);
        let line = match self.last.remove(&id) {
            Some(line) => {
                match &line {
                    MenuItemKind::MenuItem(l) if l.text() != text => l.set_text(text),
                    MenuItemKind::Submenu(l) if l.text() != text => l.set_text(text),
                    _ => {}
                }
                line
            }
            None => new(id.clone(), text),
        };
        self.lines.insert(id, line.clone());
        line
    }

    fn item(&mut self, id: &str, text: &str, action: TrayAction) -> MenuItemKind {
        let line = self.line(id, text, |id, text| {
            MenuItemKind::MenuItem(MenuItem::with_id(id, text, true, None))
        });
        self.actions.insert(line.id().clone(), action);
        line
    }

    fn submenu(&mut self, id: &str, text: &str) -> MenuItemKind {
        self.line(id, text, |id, text| {
            MenuItemKind::Submenu(Submenu::with_id(id, text, true))
        })
    }

    fn separator(&mut self, id: &str) -> MenuItemKind {
        self.line(id, "", |_, _| {
            MenuItemKind::Predefined(PredefinedMenuItem::separator())
        })
    }
}

/// Puts `lines` in `into`, unless it holds just these already, in this order: then it's left as it is, so a menu on
/// screen keeps its lines and only their words change.
fn put(into: &impl Holder, lines: &[MenuItemKind]) {
    if into
        .items()
        .iter()
        .map(|l| l.id())
        .eq(lines.iter().map(|l| l.id()))
    {
        return;
    }
    for line in into.items() {
        let _ = into.remove(as_line(&line));
    }
    for line in lines {
        let _ = into.append(as_line(line));
    }
}

fn as_line(line: &MenuItemKind) -> &dyn IsMenuItem {
    match line {
        MenuItemKind::MenuItem(l) => l,
        MenuItemKind::Submenu(l) => l,
        MenuItemKind::Predefined(l) => l,
        MenuItemKind::Check(l) => l,
        MenuItemKind::Icon(l) => l,
    }
}

/// A menu or a submenu, for `put`.
trait Holder {
    fn items(&self) -> Vec<MenuItemKind>;
    fn remove(&self, line: &dyn IsMenuItem) -> Result<()>;
    fn append(&self, line: &dyn IsMenuItem) -> Result<()>;
}

impl Holder for Menu {
    fn items(&self) -> Vec<MenuItemKind> {
        Menu::items(self)
    }
    fn remove(&self, line: &dyn IsMenuItem) -> Result<()> {
        Menu::remove(self, line)
    }
    fn append(&self, line: &dyn IsMenuItem) -> Result<()> {
        Menu::append(self, line)
    }
}

impl Holder for Submenu {
    fn items(&self) -> Vec<MenuItemKind> {
        Submenu::items(self)
    }
    fn remove(&self, line: &dyn IsMenuItem) -> Result<()> {
        Submenu::remove(self, line)
    }
    fn append(&self, line: &dyn IsMenuItem) -> Result<()> {
        Submenu::append(self, line)
    }
}

/// "App: runs out in 5 days", or "has run out", and " · away" while its phone is reached through Tailscale.
fn app_line(udid: &str, app: &RefreshApp) -> String {
    let left = crate::refresh::runs_out(app) - chrono::Utc::now();
    let state = if left > chrono::Duration::zero() {
        t!("tray_runs_out_in", time = crate::refresh::time_left(left))
    } else {
        t!("tray_run_out")
    };
    let away = if crate::remote::hub_lock().away.contains(udid) {
        format!(" · {}", t!("tray_away"))
    } else {
        String::new()
    };
    format!("{}: {state}{away}", crate::refresh::app_name(app))
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use sidelight_store::RefreshDevice;
    use tray_icon::menu::{ContextMenu, MenuEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetMenuItemCount, GetMenuItemID, GetMenuState, GetSubMenu,
        HMENU, HWND_MESSAGE, MF_BYPOSITION, MF_SEPARATOR, SendMessageW, WM_COMMAND,
    };

    /// Windows' number for each line that can be chosen, a submenu's after its own line.
    fn numbers(menu: HMENU) -> Vec<u32> {
        let mut out = Vec::new();
        for i in 0..unsafe { GetMenuItemCount(menu) } {
            let separator =
                unsafe { GetMenuState(menu, i as u32, MF_BYPOSITION) } & MF_SEPARATOR != 0;
            match unsafe { GetMenuItemID(menu, i) } {
                _ if separator => {}
                u32::MAX => out.extend(numbers(unsafe { GetSubMenu(menu, i) })),
                n => out.push(n),
            }
        }
        out
    }

    /// Every line's id, a submenu's after its own.
    fn ids(lines: Vec<MenuItemKind>) -> Vec<MenuId> {
        let mut out = Vec::new();
        for line in lines {
            out.push(line.id().clone());
            if let Some(submenu) = line.as_submenu() {
                out.extend(ids(submenu.items()));
            }
        }
        out
    }

    /// One phone keeping one app, refreshed in `days`; none with `days` 0.
    fn kept(days: i64) -> AccountStore {
        let mut store = AccountStore::load_sync(&None).unwrap();
        let app = RefreshApp {
            path: "kept/App".into(),
            name: Some("App".into()),
            bundle_id: None,
            scheduled_refresh: chrono::Utc::now() + chrono::Duration::days(days),
            resign_owed: false,
            original_bundle_id: None,
        };
        let phone = RefreshDevice {
            udid: "00008110-A".into(),
            name: "iPhone".into(),
            account: "a@example.com".into(),
            apps: if days > 0 { vec![app] } else { vec![] },
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
        };
        store.add_or_update_refresh_device_sync(phone).unwrap();
        store
    }

    /// Made again with new times, an update offered or an app forgotten, every line still in the menu is the same
    /// line: Windows' number for it stays, and only its words change.
    #[test]
    fn the_lines_stay_when_the_menu_is_made_again() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        // The app's line as the menu holds it: Open, a separator, Auto Refresh > the phone's heading, the app.
        let app = |menu: &Menu| {
            menu.items()[2].as_submenu_unchecked().items()[1]
                .as_submenu_unchecked()
                .text()
        };
        lines.fill(&menu, &kept(2), false);
        let (before, soon, every) = (
            numbers(menu.hpopupmenu() as _),
            app(&menu),
            ids(menu.items()),
        );
        assert_eq!(before.len(), 5); // Open, the phone's heading, Refresh Now, Forget, Quit
        lines.fill(&menu, &kept(20), false);
        assert_eq!(numbers(menu.hpopupmenu() as _), before);
        assert_eq!(ids(menu.items()), every);
        assert_ne!(app(&menu), soon);
        lines.fill(&menu, &kept(20), true);
        let offered = numbers(menu.hpopupmenu() as _);
        assert_eq!(
            (offered.len(), offered[0], &offered[2..]),
            (6, before[0], &before[1..])
        );
        let actions = lines.fill(&menu, &kept(0), true);
        assert_eq!(
            numbers(menu.hpopupmenu() as _),
            [before[0], offered[1], before[4]]
        );
        assert_eq!(actions.len(), 3);
    }

    /// The choice as Windows gives it once the menu closes (WM_COMMAND with the line's number), from a menu made
    /// again since it opened: heard, and Quit. It used to be found nowhere and dropped.
    #[test]
    fn a_choice_from_a_menu_made_again_since_it_opened_is_heard() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        lines.fill(&menu, &kept(2), false);
        let quit = *numbers(menu.hpopupmenu() as _).last().unwrap();
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let none = std::ptr::null_mut();
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                none,
                none,
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        unsafe { menu.attach_menu_subclass_for_hwnd(window as _) };
        // With an Update line, so the lines are taken out and put back.
        let actions = lines.fill(&menu, &kept(20), true);
        unsafe { SendMessageW(window, WM_COMMAND, quit as usize, 0) };
        let chosen = MenuEvent::receiver()
            .try_recv()
            .expect("the choice is heard");
        assert_eq!(actions.get(&chosen.id), Some(&TrayAction::Quit));
        unsafe {
            menu.detach_menu_subclass_from_hwnd(window as _);
            DestroyWindow(window);
        }
    }
}
