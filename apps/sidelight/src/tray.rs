//! The icon in the menu bar (Mac) or the notification area (Windows, Linux), and its menu: Open, Update Available,
//! each app kept for Auto Refresh with when it runs out (Refresh Now, Stop Auto Refresh), and Quit.
use std::collections::{HashMap, HashSet};

use rust_i18n::t;
use sidelight_store::{AccountStore, AppUpdates, FollowedApp, RefreshApp, RefusedWhy};
#[cfg(not(target_os = "linux"))]
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::app_updates::{Line, Why};
#[cfg(target_os = "linux")]
use crate::linux_tray::Shown;
use crate::menu::{
    IsMenuItem, Menu, MenuId, MenuItem, MenuItemKind, PredefinedMenuItem, Result, Submenu,
};

// The Mac tints its white template picture; Windows and Linux show it as it is, so get the coloured one.
#[cfg(not(target_os = "macos"))]
const PICTURE: &[u8] = include_bytes!("tray_colored.png");
#[cfg(target_os = "macos")]
const PICTURE: &[u8] = include_bytes!("tray.png");

/// Whether the desktop has a tray: on Linux as the last look found (`linux_tray`); the Mac and Windows always do.
pub(crate) fn has_tray() -> bool {
    #[cfg(target_os = "linux")]
    return crate::linux_tray::host().is_some();
    #[cfg(not(target_os = "linux"))]
    true
}

/// Whether the icon is in the tray now: on Linux once its tray has listed it; on the Mac and Windows while switched on.
pub(crate) fn showing() -> bool {
    #[cfg(target_os = "linux")]
    return crate::linux_tray::listed();
    #[cfg(not(target_os = "linux"))]
    true
}

/// Whether the icon is shown: switched on in Settings, with a tray to show it in.
pub(crate) fn wanted(store: &AccountStore) -> bool {
    store.show_icon() && has_tray()
}

/// What a menu item does.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayAction {
    Show,
    Update,
    Quit,
    RefreshApp {
        udid: String,
        app_path: String,
    },
    ForgetApp {
        udid: String,
        app_path: String,
    },
    CheckNow {
        id: String,
    },
    OpenPage {
        url: String,
    },
    StopUpdating {
        id: String,
    },
    /// Hand an app over to the linked server, by its device and its identifier there.
    Transfer {
        udid: String,
        installed_id: String,
    },
}

/// The page line's address (a website only if it's one) and words.
fn page_of(app: &FollowedApp) -> (String, String) {
    if app.source.is_empty() {
        return (
            format!("https://github.com/{}", app.page),
            t!("tray_open_page").into(),
        );
    }
    let web = |u: &&String| u.starts_with("https://") || u.starts_with("http://");
    let url = Some(&app.source_website)
        .filter(web)
        .cloned()
        .unwrap_or_else(|| format!("https://{}", crate::screen::link_source::host(&app.source)));
    (url, t!("tray_open_website").into())
}

/// What else the menu offers.
#[derive(Clone, Copy, Default)]
pub(crate) struct Extra {
    /// Sidelight's own update.
    pub(crate) update: bool,
    /// Transfer to Server, with this computer linked to one.
    pub(crate) linked: bool,
}

impl From<bool> for Extra {
    fn from(update: bool) -> Self {
        Self {
            update,
            linked: false,
        }
    }
}

pub(crate) struct Tray {
    #[cfg(not(target_os = "linux"))]
    _icon: TrayIcon,
    /// Linux's own (`linux_tray`): taken away completely when dropped.
    #[cfg(target_os = "linux")]
    shown: Shown,
    menu: Menu,
    /// Linux makes each menu anew, so keeps no lines from one making to the next.
    #[cfg(not(target_os = "linux"))]
    lines: Lines,
    actions: HashMap<MenuId, TrayAction>,
}

impl Tray {
    /// The icon with its menu; none on Linux with no tray (`linux_tray::host`) or if it couldn't be shown.
    pub(crate) fn new(store: &AccountStore, apps: &AppUpdates, extra: Extra) -> Option<Self> {
        let menu = Menu::new();
        let mut lines = Lines::default();
        let actions = lines.fill(&menu, store, apps, extra);
        #[cfg(target_os = "linux")]
        return Some(Self {
            shown: Shown::new(&menu, crate::defaults::png_pixels(PICTURE))?,
            menu,
            actions,
        });
        #[cfg(not(target_os = "linux"))]
        let (pixels, width, height) = crate::defaults::png_pixels(PICTURE);
        #[cfg(not(target_os = "linux"))]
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
        #[cfg(not(target_os = "linux"))]
        Some(Self {
            _icon: icon.build().expect("Failed to build tray icon"),
            menu,
            lines,
            actions,
        })
    }

    /// The menu brought up to date from the saved apps (one added or forgotten, or the time left changed), in place.
    /// On Linux made anew (GTK can't change a submenu's words there) and sent only when changed. Swapping GTK's shuts
    /// it, so one open on screen waits for the next time.
    pub(crate) fn update(&mut self, store: &AccountStore, apps: &AppUpdates, extra: Extra) {
        #[cfg(not(target_os = "linux"))]
        {
            self.actions = self.lines.fill(&self.menu, store, apps, extra);
        }
        #[cfg(target_os = "linux")]
        {
            let menu = Menu::new();
            let actions = Lines::default().fill(&menu, store, apps, extra);
            if !self.shown.menu_open() && !same(&menu.items(), &self.menu.items()) {
                self.shown.set_menu(&menu);
                (self.menu, self.actions) = (menu, actions);
            }
        }
    }

    /// Whether the icon still fits the desktop's tray: on Linux, one of another kind or none means making it anew.
    pub(crate) fn fits(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.shown.fits();
        #[cfg(not(target_os = "linux"))]
        true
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
        apps: &AppUpdates,
        extra: impl Into<Extra>,
    ) -> HashMap<MenuId, TrayAction> {
        let Extra { update, linked } = extra.into();
        let mut making = Making {
            last: &mut self.0,
            lines: HashMap::new(),
            actions: HashMap::new(),
            renamed: HashSet::new(),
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
                let mut name = phone.shown_name().to_string();
                if crate::busy::holder(udid) == Some(crate::busy::Holder::PhoneInstall) {
                    name = format!("{name} · {}", t!("tray_installing_from_phone"));
                }
                if !under.is_empty() {
                    under.push(making.separator(&format!("separator-{udid}")));
                }
                let heading = making.line(&format!("header-{udid}"), &name, |id, name| {
                    MenuItemKind::MenuItem(MenuItem::with_id(id, name, false, None))
                });
                under.push(heading);
                for app in &phone.apps {
                    let app_path = app.path.to_string_lossy().into_owned();
                    let mut line = app_line(udid, app);
                    if store.sign_in_ended(&phone.account) {
                        line = format!("{line} · {}", t!("tray_sign_in_ended"));
                    } else if store.signing_blocked(&phone.account) {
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
                    let mut choices = vec![refresh];
                    if linked && !phone.is_mac {
                        choices.extend(kept_id(app).map(|id| making.transfer(udid, id)));
                    }
                    choices.push(forget);
                    put(entry.as_submenu_unchecked(), &choices, &making.renamed);
                    under.push(entry);
                }
            }
            put(auto_refresh.as_submenu_unchecked(), &under, &making.renamed);
            top.extend([auto_refresh, making.separator("separator-end")]);
        }

        // The followed apps, by device in the order they were followed.
        if !apps.apps.is_empty() {
            let updates = making.submenu("app-updates", &t!("tray_app_updates"));
            let mut devices: Vec<&str> = Vec::new();
            for app in &apps.apps {
                if !devices.contains(&app.udid.as_str()) {
                    devices.push(&app.udid);
                }
            }
            let mut under = Vec::new();
            for udid in devices {
                let on_device: Vec<&FollowedApp> =
                    apps.apps.iter().filter(|a| a.udid == udid).collect();
                if !under.is_empty() {
                    under.push(making.separator(&format!("updates-separator-{udid}")));
                }
                let heading = making.line(
                    &format!("updates-header-{udid}"),
                    on_device[0].shown_device(),
                    |id, name| MenuItemKind::MenuItem(MenuItem::with_id(id, name, false, None)),
                );
                under.push(heading);
                for app in on_device {
                    let id = &app.id;
                    let line = update_line(app, &crate::app_updates::line(app));
                    let entry = making.submenu(&format!("update {id}"), &line);
                    let check = TrayAction::CheckNow { id: id.clone() };
                    let check =
                        making.item(&format!("check-now {id}"), &t!("tray_check_now"), check);
                    let (url, words) = page_of(app);
                    let page = TrayAction::OpenPage { url };
                    let page = making.item(&format!("open-page {id}"), &words, page);
                    let stop = TrayAction::StopUpdating { id: id.clone() };
                    let stop = making.item(
                        &format!("stop-updating {id}"),
                        &t!("tray_stop_updating"),
                        stop,
                    );
                    let mut choices = vec![check, page];
                    // One that's refreshed too has it there.
                    let kept = store.get_refresh_device(udid).is_some_and(|phone| {
                        let mut apps = phone.apps.iter();
                        phone.is_mac || apps.any(|a| kept_id(a).as_ref() == Some(&app.installed_id))
                    });
                    if linked && !kept {
                        choices.push(making.transfer(udid, app.installed_id.clone()));
                    }
                    choices.push(stop);
                    put(entry.as_submenu_unchecked(), &choices, &making.renamed);
                    under.push(entry);
                }
            }
            put(updates.as_submenu_unchecked(), &under, &making.renamed);
            top.extend([updates, making.separator("updates-separator-end")]);
        }

        let quit = t!("tray_quit", app = crate::APP_NAME);
        top.push(making.item("quit", &quit, TrayAction::Quit));
        put(menu, &top, &making.renamed);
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
    /// The lines whose words changed, for `put`.
    renamed: HashSet<MenuId>,
}

/// The identifier a kept app has on its device.
fn kept_id(app: &RefreshApp) -> Option<String> {
    let id = app.bundle_id.clone();
    id.or_else(|| crate::server::transfer::subject::copy_id(&app.path))
}

impl Making<'_> {
    fn transfer(&mut self, udid: &str, installed_id: String) -> MenuItemKind {
        let line = format!("transfer {udid} {installed_id}");
        let udid = udid.to_owned();
        let action = TrayAction::Transfer { udid, installed_id };
        self.item(&line, &t!("transfer_menu"), action)
    }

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
                let renamed = match &line {
                    MenuItemKind::MenuItem(l) => {
                        l.text() != text && {
                            l.set_text(text);
                            true
                        }
                    }
                    MenuItemKind::Submenu(l) => {
                        l.text() != text && {
                            l.set_text(text);
                            true
                        }
                    }
                    _ => false,
                };
                if renamed {
                    self.renamed.insert(id.clone());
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
/// screen keeps its lines and only their words change. Windows keeps a menu as wide as the longest words it has
/// shown, so there a line renamed is put in again, with its number, to fit the words it has now.
fn put(into: &impl Holder, lines: &[MenuItemKind], renamed: &HashSet<MenuId>) {
    let refit = cfg!(windows) && lines.iter().any(|l| renamed.contains(l.id()));
    if !refit
        && into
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

/// Whether two menus show the same lines, by id and words, in the same order (separators by their place alone: each
/// separator made gets a new id).
#[cfg(target_os = "linux")]
fn same(a: &[MenuItemKind], b: &[MenuItemKind]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (MenuItemKind::MenuItem(x), MenuItemKind::MenuItem(y)) => {
                x.id() == y.id() && x.text() == y.text()
            }
            (MenuItemKind::Submenu(x), MenuItemKind::Submenu(y)) => {
                x.id() == y.id() && x.text() == y.text() && same(&x.items(), &y.items())
            }
            (MenuItemKind::Predefined(_), MenuItemKind::Predefined(_)) => true,
            _ => false,
        })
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

/// Why a release isn't used, for the menu and notices.
pub(crate) fn refused_words(why: RefusedWhy) -> String {
    match why {
        RefusedWhy::OtherApp => t!("notice_update_reason_other_app"),
        RefusedWhy::OtherDevice => t!("notice_update_reason_other_device"),
        RefusedWhy::NotAnApp => t!("notice_update_reason_not_an_app"),
        RefusedWhy::NoFile => t!("notice_update_reason_no_file"),
        RefusedWhy::NoChecksum => t!("notice_update_reason_no_checksum"),
    }
    .to_string()
}

/// "LiveContainer: 3.9.0 next time iPhone is in reach": a followed app's line, with a test build's release and day.
pub(crate) fn update_line(app: &FollowedApp, line: &Line) -> String {
    let (name, device) = (&app.name, app.shown_device());
    // A release's tag as its version: "v1.2" is 1.2.
    let plain = |tag: &str| {
        let number = tag.strip_prefix(['v', 'V']);
        let number = number.filter(|n| n.starts_with(|c: char| c.is_ascii_digit()));
        number.unwrap_or(tag).to_string()
    };
    if let Line::Waiting {
        version,
        why: Why::Failed(again),
    } = line
    {
        let time = crate::screen::github_link::clock(*again);
        return t!(
            "app_update_failed",
            app = name,
            version = plain(version),
            time = time
        )
        .to_string();
    }
    let shown = |version: &str, tag: &str, date: &str| {
        let day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok();
        match day
            .and_then(|d| d.and_hms_opt(12, 0, 0))
            .filter(|_| app.use_tests)
        {
            Some(at) => t!(
                "app_update_test_build",
                version = version,
                tag = tag,
                date = crate::screen::remote::date(at.and_utc())
            )
            .to_string(),
            None => version.to_string(),
        }
    };
    match line {
        Line::UpToDate => {
            let version = shown(&app.installed.short, &app.last_tag, &app.last_date);
            t!("app_update_up_to_date", app = name, version = version)
        }
        Line::Waiting { version, why } => {
            let version = match &app.waiting {
                Some(w) if w.version.short == *version => shown(version, &w.tag, &w.date),
                _ => plain(version),
            };
            let key = match why {
                Why::Reach => "app_update_next_reach",
                Why::Turn => "app_update_turn",
                Why::InUse => "app_update_in_use",
                Why::InUseUnknown => "app_update_in_use_unknown",
                Why::Room => "app_update_room",
                Why::OtherTeam => "app_update_other_team",
                Why::SignIn => "app_update_sign_in",
                Why::ByHand => "app_update_by_hand",
                Why::NoChecksum => "app_update_no_checksum",
                Why::Download => "app_update_download",
                Why::Failed(_) => "app_update_failed",
                Why::Pair => "app_update_pair",
                Why::Gone => "app_update_gone",
                Why::System => "app_update_system",
            };
            t!(key, app = name, version = version, device = device)
        }
        Line::Checking => {
            let version = shown(&app.installed.short, &app.last_tag, &app.last_date);
            t!("app_update_checking", app = name, version = version)
        }
        Line::Installing { version } => {
            t!("app_update_installing", app = name, version = version)
        }
        Line::Refused { version, why } => t!(
            "app_update_refused",
            app = name,
            version = plain(version),
            reason = refused_words(*why)
        ),
        Line::CouldntCheck => t!("app_update_couldnt_check", app = name),
        Line::NoApp => t!("app_update_no_app", app = name),
    }
    .to_string()
}

/// `update_line` without the app's name, for a row that has it already.
pub(crate) fn update_words(app: &FollowedApp, line: &Line) -> String {
    let whole = update_line(app, line);
    let words = whole.strip_prefix(app.name.as_str()).unwrap_or(&whole);
    let words = words.trim_start_matches([':', '：', ' ', '\u{a0}', '\u{202f}']);
    let mut letters = words.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

#[cfg(all(test, not(target_os = "macos")))]
mod picture_tests {
    /// Off the Mac the tray picture is shown as it is, so it must be the coloured one, never the white template.
    #[test]
    fn picture_off_the_mac_has_colour() {
        let (pixels, _, _) = crate::defaults::png_pixels(super::PICTURE);
        let coloured = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0 && (p[0] != p[1] || p[1] != p[2]))
            .count();
        assert!(coloured > 0, "the tray picture has no coloured pixels");
    }
}

/// One phone keeping one app, refreshed in `days`; none with `days` 0.
#[cfg(all(test, not(target_os = "macos")))]
fn kept(days: i64) -> AccountStore {
    use sidelight_store::RefreshDevice;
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
        tablet: false,
    };
    store.add_or_update_refresh_device_sync(phone).unwrap();
    store
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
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
        lines.fill(&menu, &kept(2), &AppUpdates::default(), false);
        let (before, soon, every) = (
            numbers(menu.hpopupmenu() as _),
            app(&menu),
            ids(menu.items()),
        );
        assert_eq!(before.len(), 5); // Open, the phone's heading, Refresh Now, Forget, Quit
        lines.fill(&menu, &kept(20), &AppUpdates::default(), false);
        assert_eq!(numbers(menu.hpopupmenu() as _), before);
        assert_eq!(ids(menu.items()), every);
        assert_ne!(app(&menu), soon);
        lines.fill(&menu, &kept(20), &AppUpdates::default(), true);
        let offered = numbers(menu.hpopupmenu() as _);
        assert_eq!(
            (offered.len(), offered[0], &offered[2..]),
            (6, before[0], &before[1..])
        );
        let actions = lines.fill(&menu, &kept(0), &AppUpdates::default(), true);
        assert_eq!(
            numbers(menu.hpopupmenu() as _),
            [before[0], offered[1], before[4]]
        );
        assert_eq!(actions.len(), 3);
    }

    /// A followed app's lines, made again, are the same lines (Open, the device's heading, Check Now, Open GitHub
    /// Page, Stop Updating, Quit), so a choice among them is heard as Auto Refresh's are.
    #[test]
    fn followed_apps_keep_their_lines_when_the_menu_is_made_again() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        let mut apps = AppUpdates::default();
        apps.apps
            .push(crate::app_updates::check::tests::followed("a", "U1"));
        lines.fill(&menu, &kept(0), &apps, false);
        let before = numbers(menu.hpopupmenu() as _);
        assert_eq!(before.len(), 6);
        let actions = lines.fill(&menu, &kept(0), &apps, false);
        assert_eq!(numbers(menu.hpopupmenu() as _), before);
        assert_eq!(actions.len(), 5);
    }

    /// An update line whose words get shorter (waiting, then up to date) is put in again to fit them, as the same
    /// lines with the same numbers: Windows kept the menu as wide as the longer words.
    #[test]
    fn a_followed_app_s_shorter_words_keep_its_lines() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        let mut apps = AppUpdates::default();
        let mut app = crate::app_updates::check::tests::followed("a", "U1");
        app.waiting = Some(sidelight_store::Waiting::default());
        apps.apps.push(app);
        let line = |menu: &Menu| {
            menu.items()[2].as_submenu_unchecked().items()[1]
                .as_submenu_unchecked()
                .text()
        };
        lines.fill(&menu, &kept(0), &apps, false);
        let (before, long) = (numbers(menu.hpopupmenu() as _), line(&menu));
        apps.apps[0].waiting = None;
        lines.fill(&menu, &kept(0), &apps, false);
        assert_eq!(numbers(menu.hpopupmenu() as _), before);
        assert!(line(&menu).len() < long.len());
    }

    /// Dividers only between devices' groups, never closing a submenu.
    #[test]
    fn dividers_only_between_devices() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        let mut apps = AppUpdates::default();
        let followed = crate::app_updates::check::tests::followed;
        apps.apps.push(followed("a", "U1"));
        // Open, a divider, Auto Refresh (2), a divider, App Updates (4).
        let dividers = |menu: &Menu, at: usize| -> Vec<bool> {
            let lines = menu.items()[at].as_submenu_unchecked().items();
            lines
                .iter()
                .map(|l| matches!(l, MenuItemKind::Predefined(_)))
                .collect()
        };
        lines.fill(&menu, &kept(2), &apps, false);
        assert_eq!(dividers(&menu, 2), [false, false]);
        assert_eq!(dividers(&menu, 4), [false, false]);
        apps.apps.push(followed("b", "U2"));
        lines.fill(&menu, &kept(2), &apps, false);
        assert_eq!(dividers(&menu, 4), [false, false, true, false, false]);
    }

    /// The choice as Windows gives it once the menu closes (WM_COMMAND with the line's number), from a menu made
    /// again since it opened: heard, and Quit. It used to be found nowhere and dropped.
    #[test]
    fn a_choice_from_a_menu_made_again_since_it_opened_is_heard() {
        let (menu, mut lines) = (Menu::new(), Lines::default());
        lines.fill(&menu, &kept(2), &AppUpdates::default(), false);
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
        let actions = lines.fill(&menu, &kept(20), &AppUpdates::default(), true);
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

#[cfg(test)]
mod update_tests {
    use super::*;
    use crate::app_updates::check::tests::followed;
    use crate::app_updates::{Line, Why};
    use sidelight_store::{AppVersion, Waiting};

    fn live_container() -> FollowedApp {
        let mut app = followed("a", "U1");
        (app.name, app.device_name) = ("LiveContainer".into(), "iPhone".into());
        app.installed = AppVersion {
            short: "3.8.0".into(),
            build: "1".into(),
        };
        app.waiting = Some(Waiting {
            version: AppVersion {
                short: "3.9.0".into(),
                build: "1".into(),
            },
            ..Default::default()
        });
        app
    }

    /// Saved before its device gave a name, or with a blank one: its kind, never a gap.
    #[test]
    fn a_nameless_device_leaves_no_gap_in_a_line() {
        rust_i18n::set_locale("en");
        let mut app = live_container();
        app.device_name = "".into();
        let line = Line::Waiting {
            version: "3.9.0".into(),
            why: Why::Reach,
        };
        for (apple_tv, kind) in [(false, "iPhone"), (true, "Apple TV")] {
            app.apple_tv = apple_tv;
            assert!(update_line(&app, &line).contains(&format!(" {kind} ")));
        }
    }

    #[test]
    fn menu_lines() {
        let app = live_container();
        let waiting = |why| Line::Waiting {
            version: "3.9.0".into(),
            why,
        };
        let cases = [
            (Line::UpToDate, "LiveContainer: 3.8.0, up to date"),
            (
                waiting(Why::Reach),
                "LiveContainer: 3.9.0 next time iPhone is in reach",
            ),
            (waiting(Why::Turn), "LiveContainer: 3.9.0 waiting its turn"),
            (
                waiting(Why::InUse),
                "LiveContainer: 3.9.0 waiting, it's in use on iPhone",
            ),
            (
                waiting(Why::InUseUnknown),
                "LiveContainer: 3.9.0 waiting, can't tell if it's in use on iPhone",
            ),
            (
                waiting(Why::Room),
                "LiveContainer: 3.9.0 waiting for room on this computer",
            ),
            (
                waiting(Why::OtherTeam),
                "LiveContainer: waiting, iPhone signs with another account",
            ),
            (
                waiting(Why::SignIn),
                "LiveContainer: 3.9.0 waiting, sign in again in Settings",
            ),
            (
                waiting(Why::ByHand),
                "LiveContainer: 3.9.0 to install from Sidelight's window",
            ),
            (
                waiting(Why::NoChecksum),
                "LiveContainer: 3.9.0 held, its source no longer gives a checksum",
            ),
            (
                waiting(Why::Download),
                "LiveContainer: 3.9.0 didn't download, Sidelight keeps trying",
            ),
            (
                waiting(Why::Pair),
                "LiveContainer: 3.9.0 waiting, pair iPhone with Sidelight again",
            ),
            (
                waiting(Why::Gone),
                "LiveContainer: 3.9.0 waiting, the app isn't on iPhone",
            ),
            (
                waiting(Why::System),
                "LiveContainer: 3.9.0 needs a newer system than iPhone has",
            ),
            (Line::Checking, "LiveContainer: 3.8.0, checking for updates"),
            (
                Line::Installing {
                    version: "3.9.0".into(),
                },
                "LiveContainer: updating to 3.9.0",
            ),
            (
                Line::Refused {
                    version: "v3.9.0".into(),
                    why: RefusedWhy::OtherDevice,
                },
                "LiveContainer: 3.9.0 not installed, it's made for another kind of device",
            ),
            (Line::CouldntCheck, "LiveContainer: couldn't check"),
            (Line::NoApp, "LiveContainer: no app in its newest releases"),
        ];
        for (line, words) in cases {
            assert_eq!(update_line(&app, &line), words);
        }
        let short = update_words(&app, &Line::CouldntCheck);
        assert_eq!(
            short, "Couldn't check",
            "beside the app's name in the window"
        );
    }

    /// A newer version that can't be used, beside an older one waiting: said by its own name.
    #[test]
    fn a_held_version_isn_t_named_after_the_waiting_one() {
        let mut app = live_container();
        app.use_tests = true;
        let waiting = app.waiting.as_mut().unwrap();
        (waiting.tag, waiting.date) = ("nightly".into(), "2026-12-16".into());
        let line = Line::Waiting {
            version: "v4.0".into(),
            why: Why::Download,
        };
        let said = update_line(&app, &line);
        assert!(
            said.contains("4.0") && !said.contains("nightly") && !said.contains("v4"),
            "{said}"
        );
    }

    #[test]
    fn test_builds_show_their_release() {
        let mut app = live_container();
        app.use_tests = true;
        (app.last_tag, app.last_date) = ("nightly".into(), "2026-12-14".into());
        assert_eq!(
            update_line(&app, &Line::UpToDate),
            "LiveContainer: 3.8.0, nightly of 14 December, up to date"
        );
        app.waiting.as_mut().unwrap().tag = "nightly".into();
        app.waiting.as_mut().unwrap().date = "2026-12-16".into();
        let line = Line::Waiting {
            version: "3.9.0".into(),
            why: Why::Reach,
        };
        assert_eq!(
            update_line(&app, &line),
            "LiveContainer: 3.9.0, nightly of 16 December next time iPhone is in reach"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    /// The menu made again from the same lists is the same, so it isn't put on the bus again (every line would get a
    /// new number there); new words, an update offered, an app forgotten or a followed app's news make it differ.
    #[test]
    fn the_menu_is_made_again_only_when_it_changed() {
        let none = AppUpdates::default();
        let made = |store: &AccountStore, apps: &AppUpdates, update: bool| {
            let menu = Menu::new();
            Lines::default().fill(&menu, store, apps, update);
            menu.items()
        };
        let first = made(&kept(2), &none, false);
        assert!(same(&first, &made(&kept(2), &none, false)));
        assert!(!same(&first, &made(&kept(20), &none, false)));
        assert!(!same(&first, &made(&kept(2), &none, true)));
        assert!(!same(&first, &made(&kept(0), &none, false)));
        let mut apps = AppUpdates::default();
        apps.apps
            .push(crate::app_updates::check::tests::followed("a", "U1"));
        let followed = made(&kept(0), &apps, false);
        assert!(!same(&made(&kept(0), &none, false), &followed));
        assert!(same(&followed, &made(&kept(0), &apps, false)));
        apps.apps[0].waiting = Some(sidelight_store::Waiting::default());
        assert!(!same(&followed, &made(&kept(0), &apps, false)));
    }
}
