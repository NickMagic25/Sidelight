//! Apps and Profiles, opened from Settings' This device: the device's details, its sideloaded apps and the
//! provisioning profiles on it, with when each runs out.
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use iced::Alignment::{Center, End};
use iced::Length::{Fill, Shrink};
use iced::widget::{Column, button, column, container, row, text};
use iced::{Color, Element};
use rust_i18n::t;
use sidelight_utils::{Device, contents};

use super::parts::{
    gutter, headed, items_then_removals, line, middle, page_list, setting, setting_with, small,
    words,
};
use crate::appearance::{
    self, Align, HACK, INTER_MEDIUM, INTER_SEMIBOLD, Look, MENU_GAP_NEAR, Symbol, popover, ringed,
    style,
};
use crate::install::long_date;
use crate::uninstall::Outcome;

/// The page's scroll area.
pub const SCROLL: &str = "device-view";
const DAY: u64 = 24 * 3600;
/// An app's icon in its row.
const ICON: f32 = 32.0;
/// Fewer days left than this, and the words are amber.
const SOON: u64 = 2;
/// How long a device gets to answer (one asleep on Wi-Fi never does).
pub const WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Info,
    Apps,
    Profiles,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tab(Tab),
    /// Renew an Auto Refresh app now, by its kept copy's folder.
    Refresh(String),
    /// Take an app off Auto Refresh, by its kept copy's folder (the tray's Stop Auto Refresh).
    Stop(String),
    /// An app's "…" menu opened, by its bundle ID, or closed.
    Menu(Option<String>),
    /// Check Now for an app that updates from GitHub or a source, by its entry's id.
    CheckUpdate(String),
    /// Uninstall an app, by its bundle ID, once asked.
    Uninstall(String),
    /// Remove every profile no app needs: run out, or replaced by a newer one for the same app.
    RemoveOld,
    /// Read the device again.
    Reload,
    /// What a device holds, or why it couldn't be read, by its UDID.
    Read(String, Result<Read, String>),
    /// Remove All finished on a device, by its UDID.
    Removed(String, Result<(), String>),
    /// A Refresh ended (done, failed or not started) for a device and an app, by UDID and kept copy's folder.
    Refreshed(String, String),
    /// How an uninstall ended, for a device and an app, by UDID and bundle ID.
    Uninstalled(String, String, Outcome),
}

impl Message {
    /// The device a reply is for: one for another is left out (the device menu moved on while it was read).
    pub fn device(&self) -> Option<&str> {
        match self {
            Message::Read(udid, _)
            | Message::Removed(udid, _)
            | Message::Refreshed(udid, _)
            | Message::Uninstalled(udid, ..) => Some(udid),
            _ => None,
        }
    }
}

/// Everything the page shows, read from the device.
#[derive(Debug, Clone)]
pub struct Read {
    about: About,
    apps: Vec<App>,
    profiles: Vec<Profile>,
}

/// What the device says about itself.
#[derive(Debug, Clone)]
pub struct About {
    pub model: String,
    /// The system and its version, as "iOS 26.2".
    pub system: String,
    pub developer_mode: Option<bool>,
}

/// A sideloaded app on the device.
#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    /// Its kept copy's folder, when it's on Auto Refresh's list.
    pub kept: Option<String>,
    /// When the newest profile for it runs out.
    pub ends: Option<SystemTime>,
    pub icon: Option<iced::widget::image::Handle>,
    /// Add-ons (widgets, share buttons, keyboards) taken out when it was signed.
    pub addons_removed: usize,
}

/// A provisioning profile on the device.
#[derive(Debug, Clone)]
pub struct Profile {
    pub uuid: String,
    pub name: String,
    /// The name of the installed app it is for, when one is.
    pub app: Option<String>,
    pub app_id: String,
    pub team: String,
    pub ends: SystemTime,
    /// A newer profile for the same app is on the device.
    pub replaced: bool,
}

impl Profile {
    /// No app needs it: it has run out, or a newer one took over.
    pub fn old(&self, now: SystemTime) -> bool {
        self.replaced || self.ends <= now
    }
}

/// An app on the device that updates from GitHub or a source: its name, and how its updates stand.
#[derive(Debug, Clone, PartialEq)]
pub struct Updating {
    pub id: String,
    pub name: String,
    pub installed: sidelight_store::AppVersion,
    pub said: String,
    pub warns: bool,
    pub busy: bool,
}

impl Updating {
    fn of(app: &sidelight_store::FollowedApp, line: &crate::app_updates::Line) -> Self {
        Self {
            id: app.id.clone(),
            name: app.name.clone(),
            installed: app.installed.clone(),
            said: crate::tray::update_words(app, line),
            warns: line.warns(),
            busy: line.busy(),
        }
    }
}

pub struct DeviceScreen {
    pub device: Device,
    pub updating: Vec<Updating>,
    pub tab: Tab,
    pub about: Option<About>,
    pub apps: Option<Vec<App>>,
    pub profiles: Option<Vec<Profile>>,
    /// Why the device couldn't be read, or its profiles removed.
    pub problem: Option<String>,
    /// Profiles being removed.
    pub removing: bool,
    /// Kept apps sent to Refresh Now from here, by folder.
    pub refreshing: Vec<String>,
    /// Apps being uninstalled, or asked about, by bundle ID.
    pub uninstalling: Vec<String>,
    /// What an uninstall that failed says, until the next press.
    pub failed: Option<String>,
    /// The app whose "…" menu is open, by bundle ID.
    pub menu: Option<String>,
    /// Its device dropped off (a phone on Wi-Fi, as it locks): what shows is from the last read.
    pub away: bool,
}

impl DeviceScreen {
    pub fn new(device: Device) -> Self {
        Self {
            device,
            updating: Vec::new(),
            tab: Tab::default(),
            about: None,
            apps: None,
            profiles: None,
            problem: None,
            removing: false,
            refreshing: Vec::new(),
            uninstalling: Vec::new(),
            failed: None,
            menu: None,
            away: false,
        }
    }

    /// Its device as it's reached now; true when it's to be read again: it had dropped off, or was silent until now.
    pub fn reached(&mut self, device: Device) -> bool {
        let again = std::mem::take(&mut self.away) || self.device.silent() && !device.silent();
        self.device = device;
        if again {
            self.problem = None;
        }
        again
    }

    /// The device's apps that update by themselves, as their lines stand now; true when one has been updated, so the
    /// list below them is out of date.
    pub fn note_updates(&mut self, saved: &sidelight_store::AppUpdates) -> bool {
        let here = saved.apps.iter().filter(|a| a.udid == self.device.udid);
        let now: Vec<Updating> = here
            .map(|app| Updating::of(app, &crate::app_updates::line(app)))
            .collect();
        let updated = now.iter().any(|app| {
            let before = self.updating.iter().find(|b| b.id == app.id);
            before.is_some_and(|b| b.installed != app.installed)
        });
        self.updating = now;
        updated
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::CheckUpdate(id) => {
                let pressed = self.updating.iter_mut().filter(|u| u.id == id);
                pressed.for_each(|u| u.busy = true);
            }
            Message::Tab(tab) => (self.tab, self.failed) = (tab, None),
            Message::Menu(open) => self.menu = open,
            Message::Refresh(folder) => {
                (self.menu, self.failed) = (None, None);
                self.refreshing.push(folder);
            }
            Message::Stop(folder) => {
                self.menu = None;
                let kept = self.apps.iter_mut().flatten().map(|a| &mut a.kept);
                kept.filter(|k| k.as_ref() == Some(&folder))
                    .for_each(|k| *k = None);
            }
            Message::RemoveOld => {
                (self.removing, self.problem, self.failed) = (true, None, None);
            }
            Message::Reload => (self.problem, self.failed) = (None, None),
            Message::Read(_, Ok(read)) => {
                self.about = Some(read.about);
                self.apps = Some(read.apps);
                self.profiles = Some(read.profiles);
            }
            Message::Read(_, Err(problem)) => self.problem = Some(problem),
            Message::Refreshed(_, folder) => self.refreshing.retain(|f| *f != folder),
            Message::Uninstall(id) => {
                (self.menu, self.failed) = (None, None);
                self.uninstalling.push(id);
            }
            Message::Uninstalled(_, id, outcome) => {
                self.uninstalling.retain(|u| *u != id);
                match outcome {
                    Outcome::Failed(said) => self.failed = Some(said),
                    Outcome::Gone => self
                        .apps
                        .iter_mut()
                        .for_each(|a| a.retain(|a| a.bundle_id != id)),
                    Outcome::Kept => {}
                }
            }
            Message::Removed(_, done) => {
                self.removing = false;
                self.problem = done.err();
            }
        }
    }

    /// The app `bundle_id`, if it may be uninstalled now.
    pub fn uninstallable(&self, bundle_id: &str) -> Option<&App> {
        let mut apps = self.apps.iter().flatten();
        let app = apps.find(|a| a.bundle_id == bundle_id)?;
        (!self.away && !self.busy(app)).then_some(app)
    }

    /// Being uninstalled, or in a Refresh sent from here.
    fn busy(&self, app: &App) -> bool {
        let refreshing = |folder| self.refreshing.contains(folder);
        self.uninstalling.contains(&app.bundle_id) || app.kept.as_ref().is_some_and(refreshing)
    }

    /// The profiles no app needs, by UUID.
    pub fn old_profiles(&self) -> Vec<String> {
        let now = SystemTime::now();
        let profiles = self.profiles.iter().flatten();
        profiles
            .filter(|p| p.old(now))
            .map(|p| p.uuid.clone())
            .collect()
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let now = SystemTime::now();
        let body = match self.tab {
            Tab::Info => self.info(look, now),
            Tab::Apps if self.updating.is_empty() => self.apps(look, now),
            Tab::Apps => column![self.app_updates(look), self.apps(look, now)]
                .spacing(14)
                .into(),
            Tab::Profiles => self.profiles(look, now),
        };
        let mut page = Column::new().spacing(14);
        if self.away {
            let said = t!("device_view_away", device = self.device.shown_name());
            page = page.push(container(note(look, said.into())).style(move |_| style::group(look)));
        }
        let page = container(page.push(body)).padding(iced::padding::bottom(8));
        // Above the list, which may be scrolled far down.
        let problem = self.problem.as_ref().map(|p| self.trouble(look, p));
        let failed = self.failed.clone().map(|failed| {
            let said = words(failed, appearance::TEXT_HELP, look.red);
            let said = container(said).padding([10, 12]).width(Fill);
            said.style(move |_| style::group(look))
        });
        column![gutter(middle(tabs(look, self.tab)))]
            .push(problem.map(|p| gutter(middle(p))))
            .push(failed.map(|f| gutter(middle(f))))
            .push(page_list(look, SCROLL, middle(page), 1.0, handle()))
            .spacing(14)
            .into()
    }

    /// What went wrong, with Try Again.
    fn trouble(&self, look: Look, problem: &str) -> Element<'_, Message> {
        let said = t!(
            "device_view_unreadable",
            device = self.device.shown_name(),
            error = problem
        );
        let again = small(
            look,
            t!("devsvc_try_again").into(),
            None,
            Some(Message::Reload),
        );
        let note = words(said, appearance::TEXT_HELP, look.red);
        container(
            row![container(note).width(Fill), again]
                .spacing(12)
                .align_y(Center),
        )
        .padding([10, 12])
        .style(move |_| style::group(look))
        .into()
    }

    fn info(&self, look: Look, now: SystemTime) -> Element<'_, Message> {
        let value = |s: String| words(s, appearance::TEXT, look.text);
        let device = &self.device;
        let mut rows = vec![setting(
            look,
            t!("settings_device_name"),
            None,
            value(device.shown_name().into()),
        )];
        if let Some(about) = &self.about {
            rows.push(setting(
                look,
                t!("device_view_model"),
                None,
                value(about.model.clone()),
            ));
            rows.push(setting(
                look,
                t!("device_view_system"),
                None,
                value(about.system.clone()),
            ));
        }
        let udid = text(device.udid.clone())
            .size(11.5)
            .font(HACK)
            .color(look.text);
        rows.push(setting(look, t!("settings_udid"), None, udid));
        rows.push(setting(
            look,
            t!("device_view_connection"),
            None,
            value(connection(device)),
        ));
        if let Some(on) = self.about.as_ref().and_then(|a| a.developer_mode) {
            let said = if on {
                t!("device_view_on")
            } else {
                t!("device_view_off")
            };
            rows.push(setting(
                look,
                t!("device_view_developer_mode"),
                None,
                dot_and(look, if on { look.green } else { look.dim }, said.into()),
            ));
        }
        let mut glance = Vec::new();
        if let Some(apps) = &self.apps {
            glance.push(setting(
                look,
                t!("device_view_sideloaded_apps"),
                None,
                value(apps.len().to_string()),
            ));
            let next = apps
                .iter()
                .filter_map(|a| Some((a.ends?, a)))
                .filter(|(ends, _)| *ends > now)
                .min_by_key(|(ends, _)| *ends);
            if let Some((ends, app)) = next {
                let (when, ink) = left_words(ends, now, look);
                // Plain unless it warns, as the other values are.
                let ink = if ink == look.dim { look.text } else { ink };
                let said = t!("device_view_next_app", app = app.name, when = when);
                glance.push(setting(
                    look,
                    t!("device_view_next"),
                    None,
                    words(said, appearance::TEXT, ink),
                ));
            }
        }
        if let Some(profiles) = &self.profiles {
            let old = profiles.iter().filter(|p| p.old(now)).count();
            let said = match old {
                0 => profiles.len().to_string(),
                _ => t!(
                    "device_view_profiles_count",
                    count = profiles.len(),
                    old = old
                )
                .into(),
            };
            glance.push(setting(look, t!("device_view_profiles"), None, value(said)));
        }
        let mut page = column![boxed(look, t!("settings_this_device"), None, rows)].spacing(14);
        if !glance.is_empty() {
            page = page.push(boxed(look, t!("device_view_on_it"), None, glance));
        }
        page.into()
    }

    fn apps<'a>(&'a self, look: Look, now: SystemTime) -> Element<'a, Message> {
        let Some(apps) = &self.apps else {
            return reading(look, &self.problem);
        };
        let sorted = by_end(apps);
        // Auto Refresh apps first, what people come here for; the rest under them.
        let (kept, other): (Vec<_>, Vec<_>) = sorted.into_iter().partition(|a| a.kept.is_some());
        let group = |title: String, apps: Vec<&'a App>| {
            let count = words(apps.len().to_string(), appearance::TEXT_HELP, look.dim);
            let rows = apps
                .into_iter()
                .map(|app| self.app_row(look, app, now))
                .collect();
            boxed(look, title, Some(count.into()), rows)
        };
        if kept.is_empty() {
            return group(t!("device_view_sideloaded_apps").into(), other);
        }
        let mut page = column![group(t!("options_auto_refresh").into(), kept)].spacing(14);
        if !other.is_empty() {
            page = page.push(group(t!("device_view_other_apps").into(), other));
        }
        page.into()
    }

    /// The apps that update by themselves, each with how its updates stand and Check Now.
    fn app_updates(&self, look: Look) -> Element<'_, Message> {
        let rows = self.updating.iter().map(|app| {
            let ink = if app.warns { look.amber_text } else { look.dim };
            let press = (!app.busy).then(|| Message::CheckUpdate(app.id.clone()));
            let check = small(look, t!("tray_check_now").into(), None, press);
            setting_with(look, app.name.clone(), Some((app.said.clone(), ink)), check)
        });
        boxed(look, t!("tray_app_updates"), None, rows.collect())
    }

    fn profiles(&self, look: Look, now: SystemTime) -> Element<'_, Message> {
        let Some(profiles) = &self.profiles else {
            return reading(look, &self.problem);
        };
        let (mut old, mut used): (Vec<_>, Vec<_>) = profiles.iter().partition(|p| p.old(now));
        used.sort_by_key(|p| p.ends);
        old.sort_by_key(|p| p.ends);
        let count = |n: usize| words(n.to_string(), appearance::TEXT_HELP, look.dim).into();
        let used_rows = used.iter().map(|p| profile_row(look, p, now)).collect();
        let mut page = column![boxed(
            look,
            t!("device_view_in_use"),
            Some(count(used.len())),
            used_rows
        )]
        .spacing(14);
        if !old.is_empty() {
            let remove = small(
                look,
                t!("device_view_remove_all").into(),
                Some(Symbol::Minus),
                (!self.removing && !self.away).then_some(Message::RemoveOld),
            );
            let rows = std::iter::once(note(look, t!("device_view_old_help").into()))
                .chain(old.iter().map(|p| profile_row(look, p, now)))
                .collect();
            page = page.push(boxed(
                look,
                t!("device_view_old", count = old.len()),
                Some(remove),
                rows,
            ));
        }
        page.into()
    }
}

/// Run out first, then the soonest to run out; any with no profile last (no made-up far date: Windows can't hold one).
fn by_end(apps: &[App]) -> Vec<&App> {
    let mut sorted = Vec::from_iter(apps);
    sorted.sort_by_key(|a| (a.ends.is_none(), a.ends));
    sorted
}

/// The scroll handle's strength at rest: as Settings', but hidden in test builds' pictures
/// (`SIDELIGHT_PREVIEW_NOHANDLE`).
fn handle() -> f32 {
    let hidden = option_env!("SIDELIGHT_TEST_SWITCHES").is_some()
        && std::env::var_os("SIDELIGHT_PREVIEW_NOHANDLE").is_some();
    if hidden { 0.0 } else { 1.0 }
}

/// The three tabs, the chosen one raised.
fn tabs(look: Look, on: Tab) -> Element<'static, Message> {
    let tab = |which: Tab, name: String| {
        let chosen = which == on;
        let font = if chosen { INTER_SEMIBOLD } else { INTER_MEDIUM };
        button(container(text(name).size(appearance::TEXT).font(font)).center(Fill))
            .width(Fill)
            .height(28)
            .padding(0)
            .style(move |_, status| style::segment(look, chosen, status))
            .on_press(Message::Tab(which))
    };
    container(
        row![
            tab(Tab::Info, t!("device_view_tab_info").into()),
            tab(Tab::Apps, t!("device_view_tab_apps").into()),
            tab(Tab::Profiles, t!("device_view_tab_profiles").into()),
        ]
        .spacing(2),
    )
    .padding(3)
    .style(move |_| style::segments(look))
    .into()
}

/// A group of rows with lines between, under its heading (and the heading's control, if any).
fn boxed<'a>(
    look: Look,
    title: impl Into<String>,
    control: Option<Element<'a, Message>>,
    rows: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut body = Column::new();
    if rows.is_empty() {
        body = body.push(note(look, t!("device_view_none").into()));
    }
    for (i, part) in rows.into_iter().enumerate() {
        if i > 0 {
            body = body.push(line(look));
        }
        body = body.push(part);
    }
    headed(look, title, control, false, body)
}

/// A dim line across a group.
fn note(look: Look, said: String) -> Element<'static, Message> {
    container(words(said, appearance::TEXT_HELP, look.dim))
        .padding([10, 12])
        .width(Fill)
        .into()
}

/// Still reading (nothing, once reading failed: the trouble above says so).
fn reading(look: Look, problem: &Option<String>) -> Element<'static, Message> {
    if problem.is_some() {
        return Column::new().into();
    }
    container(words(
        t!("utilities_loading"),
        appearance::TEXT_HELP,
        look.dim,
    ))
    .padding([11, 12])
    .into()
}

/// How the device is reached: by its cable, or over Wi-Fi.
fn connection(device: &Device) -> String {
    use idevice::usbmuxd::Connection;
    let cable = device
        .usbmuxd_device
        .as_ref()
        .is_some_and(|d| matches!(d.connection_type, Connection::Usb));
    match cable {
        true => t!("device_view_cable").into(),
        false => t!("wifi").into(),
    }
}

/// A coloured dot, then words.
fn dot_and(look: Look, dot: Color, said: String) -> Element<'static, Message> {
    let mark = container(iced::widget::Space::new())
        .width(7)
        .height(7)
        .style(move |_| container::Style {
            background: Some(dot.into()),
            border: iced::border::rounded(4),
            ..Default::default()
        });
    row![mark, words(said, appearance::TEXT, look.text)]
        .spacing(7)
        .align_y(Center)
        .into()
}

/// A small outlined word beside a name, as the device menu's USB.
fn tag(look: Look, said: String) -> Element<'static, Message> {
    container(text(said).size(10.5).font(INTER_SEMIBOLD).line_height(1.2))
        .padding([1, 5])
        .style(move |_| style::tag(look))
        .into()
}

/// How long is left, and its colour: red once run out, amber under `SOON` days.
fn left_words(ends: SystemTime, now: SystemTime, look: Look) -> (String, Color) {
    let Ok(left) = ends.duration_since(now) else {
        return (t!("device_view_ran_out").into(), look.red);
    };
    let days = left.as_secs() / DAY;
    let said = match days {
        0 => t!("certificate_runs_out_today"),
        1 => t!("certificate_runs_out_tomorrow"),
        _ => t!("device_view_days_left", days = days),
    };
    let ink = if days < SOON {
        look.amber_text
    } else {
        look.dim
    };
    (said.into(), ink)
}

/// The "…" menus, each wide enough for its longest wording on one line: an Auto Refresh app's, and any other's.
const KEPT_MENU_W: f32 = 290.0;
const APP_MENU_W: f32 = 210.0;

impl DeviceScreen {
    /// Its name, bundle ID and version; on the right, how long it has and its "…" menu: Uninstall, after Refresh and
    /// Stop Auto Refresh for an Auto Refresh app.
    fn app_row<'a>(&'a self, look: Look, app: &'a App, now: SystemTime) -> Element<'a, Message> {
        let name = words(app.name.clone(), appearance::TEXT, look.text);
        let below = format!("{} · {}", app.bundle_id, app.version);
        let mut names = column![name, words(below, appearance::TEXT_HELP, look.dim)]
            .spacing(2)
            .width(Fill);
        if app.addons_removed > 0 {
            let said = match app.addons_removed {
                1 => t!("device_view_addon_removed"),
                n => t!("device_view_addons_removed", count = n),
            };
            names = names.push(words(said, appearance::TEXT_HELP, look.dim));
        }
        let icon = super::package::icon_picture(look, app.icon.clone(), ICON, 1.0);
        let mut parts = row![icon, names].spacing(12).align_y(Center);
        if let Some(ends) = app.ends {
            let (said, ink) = left_words(ends, now, look);
            parts = parts.push(words(said, appearance::TEXT_HELP, ink));
        }
        let id = &app.bundle_id;
        let open = self.menu.as_ref() == Some(id);
        // Greyed while a Refresh or Uninstall sent from here runs, or with nothing in it to press.
        let usable = !self.busy(app) && (app.kept.is_some() || !self.away);
        let toggle = usable.then(|| Message::Menu((!open).then(|| id.clone())));
        let more = small(look, String::new(), Some(Symbol::More), toggle);
        parts = parts.push(popover(
            ringed(open, look, appearance::RADIUS_SMALL, more),
            open.then(|| self.app_menu(look, app)),
            Align::Right,
            MENU_GAP_NEAR,
            Message::Menu(None),
        ));
        container(parts).padding([8, 12]).into()
    }

    fn app_menu(&self, look: Look, app: &App) -> Element<'static, Message> {
        let uninstall = self
            .uninstallable(&app.bundle_id)
            .map(|a| Message::Uninstall(a.bundle_id.clone()));
        let uninstall = (Symbol::Trash, t!("device_view_uninstall").into(), uninstall);
        let Some(folder) = &app.kept else {
            return items_then_removals(look, APP_MENU_W, [], [uninstall]);
        };
        let refresh = (
            Symbol::Refresh,
            t!("device_view_refresh").into(),
            Some(Message::Refresh(folder.clone())),
        );
        let stop = (
            Symbol::Minus,
            t!("tray_forget").into(),
            Some(Message::Stop(folder.clone())),
        );
        items_then_removals(look, KEPT_MENU_W, [refresh], [stop, uninstall])
    }
}

/// Its name, app ID and team; on the right, the date it runs out and how long that is, or Replaced.
fn profile_row<'a>(look: Look, profile: &'a Profile, now: SystemTime) -> Element<'a, Message> {
    let below = format!("{} · {}", profile.app_id, profile.team);
    // Without its app, its own name, less the App ID shown below ("iOS Team Provisioning Profile: com.example").
    let title = profile.app.clone().unwrap_or_else(|| {
        let name = profile.name.strip_suffix(&profile.app_id);
        let name = name
            .map(|n| n.trim_end_matches([':', ' ']))
            .filter(|n| !n.is_empty());
        name.unwrap_or(&profile.name).to_owned()
    });
    let names = column![
        words(title, appearance::TEXT, look.text),
        words(below, appearance::TEXT_HELP, look.dim)
    ]
    .spacing(2)
    .width(Fill);
    let (said, ink) = left_words(profile.ends, now, look);
    let status: Element<'_, Message> = if profile.replaced && profile.ends > now {
        tag(look, t!("device_view_replaced").into())
    } else {
        words(said, appearance::TEXT_HELP, ink).into()
    };
    let when = column![
        words(long_date(profile.ends), appearance::TEXT_HELP, look.text),
        status
    ]
    .spacing(3)
    .align_x(End)
    .width(Shrink);
    container(row![names, when].spacing(12).align_y(Center))
        .padding([8, 12])
        .into()
}

/// Test builds: made-up details for the preview boards, `days` from now.
pub fn preview(device: Device, tab: Tab) -> DeviceScreen {
    let now = SystemTime::now();
    let at = |days: i64| {
        let span = Duration::from_secs(days.unsigned_abs() * DAY + 3 * 3600);
        if days < 0 { now - span } else { now + span }
    };
    let team = "Alex Doe (A1B2C3D4E5)";
    // `SIDELIGHT_PREVIEW_LONG`: a long name, to see it wrap clear of the row's right side.
    let long = std::env::var_os("SIDELIGHT_PREVIEW_LONG").is_some();
    let app = |name: &str, id: &str, version: &str, kept: bool, days: i64| App {
        name: match (long, name) {
            (true, "Pixel Arcade") => "Pixel Arcade: The Complete Retro Collection".into(),
            _ => name.into(),
        },
        bundle_id: id.into(),
        version: version.into(),
        kept: kept.then(|| name.to_owned()),
        ends: Some(at(days)),
        // `SIDELIGHT_PREVIEW_ICONS`: a folder of made-up icons, each named as the app, lower case, no spaces.
        addons_removed: 0,
        icon: std::env::var_os("SIDELIGHT_PREVIEW_ICONS")
            .map(|dir| {
                std::path::PathBuf::from(dir)
                    .join(format!("{}.png", name.replace(' ', "").to_lowercase()))
            })
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|data| super::package::icon_handle_from_bytes(&data)),
    };
    let mut apps = vec![
        app(
            "Pixel Arcade",
            "com.example.pixelarcade.A1B2C3D4E5",
            "2.4.1",
            true,
            5,
        ),
        app("Tune Box", "com.example.tunebox.A1B2C3D4E5", "1.8", true, 6),
        app(
            "Star Maps",
            "com.example.starmaps.A1B2C3D4E5",
            "3.0.2",
            false,
            1,
        ),
        app(
            "Sky Journal",
            "com.example.skyjournal.A1B2C3D4E5",
            "1.2",
            false,
            -3,
        ),
        app("Retro Notes", "com.example.retronotes", "1.0.3", false, 300),
    ];
    apps[0].addons_removed = 2;
    apps[1].addons_removed = 1;
    let profile = |id: &str, days: i64, replaced: bool| Profile {
        uuid: format!("{id}{days}"),
        name: format!("iOS Team Provisioning Profile: {id}"),
        app: apps
            .iter()
            .find(|a| a.bundle_id == id)
            .map(|a| a.name.clone()),
        app_id: id.into(),
        team: team.into(),
        ends: at(days),
        replaced,
    };
    let profiles = vec![
        profile("com.example.pixelarcade.A1B2C3D4E5", 5, false),
        profile("com.example.tunebox.A1B2C3D4E5", 6, false),
        profile("com.example.starmaps.A1B2C3D4E5", 1, false),
        Profile {
            uuid: "retronotes".into(),
            name: "Retro Notes Development".into(),
            app: Some("Retro Notes".into()),
            app_id: "com.example.retronotes".into(),
            team: "Example Studio (F6G7H8J9K0)".into(),
            ends: at(300),
            replaced: false,
        },
        profile("com.example.pixelarcade.A1B2C3D4E5", -2, true),
        profile("com.example.pixelarcade.A1B2C3D4E5", 4, true),
        profile("com.example.tunebox.A1B2C3D4E5", -9, true),
        profile("com.example.skyjournal.A1B2C3D4E5", -3, false),
    ];
    let (mut apps, mut profiles) = (apps, profiles);
    let about = match device.apple_tv {
        // An Apple TV: two apps, their profiles for tvOS.
        true => {
            apps.retain(|a| a.name == "Pixel Arcade" || a.name == "Retro Notes");
            profiles.retain(|p| {
                p.app
                    .as_deref()
                    .is_some_and(|a| a == "Pixel Arcade" || a == "Retro Notes")
            });
            for p in &mut profiles {
                p.name = p.name.replace("iOS", "tvOS");
            }
            About {
                model: "Apple TV 4K".into(),
                system: "tvOS 26.2".into(),
                developer_mode: None,
            }
        }
        false => About {
            model: "iPhone 17".into(),
            system: "iOS 26.2".into(),
            developer_mode: Some(true),
        },
    };
    let udid = device.udid.clone();
    let mut page = DeviceScreen::new(device);
    page.update(Message::Read(
        udid,
        Ok(Read {
            about,
            apps,
            profiles,
        }),
    ));
    page.tab = tab;
    // `SIDELIGHT_PREVIEW_UPDATES`: made-up apps that update by themselves, one for each kind of line.
    if std::env::var_os("SIDELIGHT_PREVIEW_UPDATES").is_some() {
        use crate::app_updates::{Line, Why};
        let version = String::from("2.5");
        let again = now + Duration::from_secs(30 * 60);
        let lines = [
            ("Pixel Arcade", Line::UpToDate),
            (
                "Tune Box",
                Line::Installing {
                    version: version.clone(),
                },
            ),
            (
                "Paper Planes",
                Line::Waiting {
                    version: version.clone(),
                    why: Why::Turn,
                },
            ),
            (
                "Star Maps",
                Line::Waiting {
                    version: version.clone(),
                    why: Why::Failed(again),
                },
            ),
            (
                "Sky Journal",
                Line::Refused {
                    version,
                    why: sidelight_store::RefusedWhy::OtherDevice,
                },
            ),
        ];
        page.updating = lines
            .into_iter()
            .map(|(name, line)| {
                let app = sidelight_store::FollowedApp {
                    id: name.into(),
                    name: name.into(),
                    device_name: page.device.name.clone(),
                    installed: sidelight_store::AppVersion {
                        short: "2.4.1".into(),
                        build: "1".into(),
                    },
                    ..Default::default()
                };
                Updating::of(&app, &line)
            })
            .collect();
    }
    // `SIDELIGHT_PREVIEW_MENU`: an app's "…" menu open, by bundle ID, or the first Auto Refresh app's.
    if let Ok(which) = std::env::var("SIDELIGHT_PREVIEW_MENU") {
        let named = |a: &&App| a.bundle_id == which || which == "1" && a.kept.is_some();
        let app = page.apps.iter().flatten().find(named);
        page.menu = app.map(|a| a.bundle_id.clone());
    }
    page.failed = std::env::var("SIDELIGHT_PREVIEW_FAILED").ok();
    page
}

/// Reads what the page shows from `device` (an Apple TV already reached): its apps with their kept copy's
/// folder from `kept` (by bundle ID).
pub async fn read(device: &Device, kept: HashMap<String, String>) -> Result<Read, String> {
    let found = tokio::time::timeout(WAIT, device.contents()).await;
    let found = found
        .map_err(|_| t!("device_view_no_answer").to_string())?
        .map_err(|e| super::plain_error::notice_error(&e.to_string()))?;
    let now = SystemTime::now();
    let data = crate::defaults::get_data_path();
    let apps: Vec<App> = found
        .apps
        .into_iter()
        .map(|app| App {
            kept: kept.get(&app.bundle_id).cloned(),
            ends: contents::runs_out(&found.profiles, &app.bundle_id),
            icon: app
                .icon
                .and_then(|png| super::package::icon_handle_from_bytes(&png)),
            addons_removed: sidelight_utils::addons::removed_count(&data, &app.bundle_id),
            name: app.name,
            bundle_id: app.bundle_id,
            version: app.version,
        })
        .collect();
    let profiles = found
        .profiles
        .iter()
        .map(|p| Profile {
            uuid: p.uuid.clone(),
            name: p.name.clone(),
            app: apps
                .iter()
                .find(|a| a.bundle_id == p.app_id)
                .map(|a| a.name.clone()),
            app_id: p.app_id.clone(),
            team: p.team.clone(),
            ends: p.expires,
            replaced: p.old(&found.profiles, now) && p.expires > now,
        })
        .collect();
    let about = About {
        model: found.model.unwrap_or_default(),
        system: found.system.unwrap_or_default(),
        developer_mode: found.developer_mode,
    };
    Ok(Read {
        about,
        apps,
        profiles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, ends: Option<SystemTime>) -> App {
        App {
            name: name.into(),
            bundle_id: name.into(),
            version: "1".into(),
            kept: None,
            ends,
            icon: None,
            addons_removed: 0,
        }
    }

    #[test]
    fn apps_run_out_first_and_those_without_a_profile_last() {
        let now = SystemTime::now();
        let apps = [
            app("none", None),
            app("later", Some(now + Duration::from_secs(9 * DAY))),
            app("ran out", Some(now - Duration::from_secs(DAY))),
            app("soon", Some(now + Duration::from_secs(DAY))),
        ];
        let names: Vec<_> = by_end(&apps).iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["ran out", "soon", "later", "none"]);
    }

    #[test]
    fn an_app_uninstalled_leaves_the_list_at_once() {
        let mut page = DeviceScreen::new(Device::saved("iPad", "UDID", false, false));
        page.apps = Some(vec![app("stays", None), app("goes", None)]);
        let mut ended = |id: &str, outcome| {
            page.update(Message::Uninstalled("UDID".into(), id.into(), outcome));
            page.apps.as_ref().unwrap().len()
        };
        assert_eq!(ended("stays", Outcome::Kept), 2);
        assert_eq!(ended("stays", Outcome::Failed("asleep".into())), 2);
        assert_eq!(ended("goes", Outcome::Gone), 1);
        assert_eq!(page.apps.unwrap()[0].bundle_id, "stays");
    }

    /// Asleep, it couldn't be read; once it answers it's read again and the page no longer says so.
    #[test]
    fn a_device_that_drops_off_or_answers_late_is_read_again() {
        let mut silent = Device::saved("", "UDID", false, false);
        silent.usbmuxd_device = Some(idevice::usbmuxd::UsbmuxdDevice {
            connection_type: idevice::usbmuxd::Connection::Usb,
            udid: "UDID".into(),
            device_id: 1,
        });
        let mut den = silent.clone();
        (den.name, den.apple_tv) = ("Den".into(), true);
        let mut page = DeviceScreen::new(silent.clone());
        page.problem = Some("asleep".into());
        assert!(!page.reached(silent) && page.problem.is_some());
        assert!(page.reached(den.clone()) && page.problem.is_none());
        assert_eq!(page.device.shown_name(), "Den");
        assert!(!page.reached(den.clone()), "read already");
        page.away = true;
        assert!(page.reached(den) && !page.away);
    }

    /// The list below is read again once an update has gone on, and only then.
    #[test]
    fn an_update_makes_the_list_out_of_date() {
        let mut page = DeviceScreen::new(Device::apple_tv("TV".into(), "UDID".into(), None));
        let mut saved = sidelight_store::AppUpdates::default();
        saved.apps.push(sidelight_store::FollowedApp {
            id: "a".into(),
            udid: "UDID".into(),
            ..Default::default()
        });
        assert!(!page.note_updates(&saved));
        assert!(!page.note_updates(&saved));
        saved.apps[0].installed.short = "2.0".into();
        assert!(page.note_updates(&saved));
        assert!(!page.note_updates(&saved));
    }

    fn page_with(app: App) -> DeviceScreen {
        let mut page = DeviceScreen::new(Device::apple_tv("TV".into(), "UDID".into(), None));
        page.apps = Some(vec![app]);
        page
    }

    #[test]
    fn an_uninstall_is_asked_for_once_at_a_time() {
        let mut page = page_with(app("a", None));
        page.menu = Some("a".into());
        assert!(page.uninstallable("a").is_some() && page.uninstallable("b").is_none());
        page.update(Message::Uninstall("a".into()));
        assert!(page.uninstallable("a").is_none() && page.menu.is_none());
        let kept = Message::Uninstalled("UDID".into(), "a".into(), Outcome::Kept);
        assert_eq!(kept.device(), Some("UDID"));
        page.update(kept);
        assert!(page.uninstallable("a").is_some());
    }

    #[test]
    fn no_uninstall_while_its_device_is_away_or_it_refreshes() {
        let mut page = page_with(App {
            kept: Some("kept/a".into()),
            ..app("a", None)
        });
        page.away = true;
        assert!(page.uninstallable("a").is_none());
        page.away = false;
        page.update(Message::Refresh("kept/a".into()));
        assert!(page.uninstallable("a").is_none());
        page.update(Message::Refreshed("UDID".into(), "kept/a".into()));
        assert!(page.uninstallable("a").is_some());
    }

    /// The device is read again straight after: that mustn't take the words away.
    #[test]
    fn a_failed_uninstall_is_told_of_until_the_next_press() {
        let mut page = page_with(app("a", None));
        let failed = Outcome::Failed("words".into());
        page.update(Message::Uninstalled("UDID".into(), "a".into(), failed));
        let read = preview(page.device.clone(), Tab::Apps);
        page.update(Message::Read(
            "UDID".into(),
            Ok(Read {
                about: read.about.unwrap(),
                apps: vec![app("a", None)],
                profiles: Vec::new(),
            }),
        ));
        assert_eq!(page.failed.as_deref(), Some("words"));
        page.update(Message::Uninstall("a".into()));
        assert_eq!(page.failed, None);
    }

    #[test]
    fn a_refresh_ending_frees_its_menu() {
        let mut page = DeviceScreen::new(Device::apple_tv("TV".into(), "UDID".into(), None));
        page.update(Message::Refresh("kept/app".into()));
        assert_eq!(page.refreshing, ["kept/app"]);
        let ended = Message::Refreshed("UDID".into(), "kept/app".into());
        assert_eq!(ended.device(), Some("UDID"));
        page.update(ended);
        assert!(page.refreshing.is_empty());
    }
}
