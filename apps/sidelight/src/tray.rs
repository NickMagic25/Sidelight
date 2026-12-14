//! The icon in the menu bar (Mac) or the notification area (Windows, Linux), and its menu: Open, Update Available,
//! each app kept for Auto Refresh with when it runs out (Refresh Now, Forget), and Quit.
use std::collections::HashMap;

use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshApp};
use tray_icon::menu::{Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[cfg(target_os = "windows")]
const PICTURE: &[u8] = include_bytes!("tray_colored.png");
#[cfg(not(target_os = "windows"))]
const PICTURE: &[u8] = include_bytes!("tray.png");

/// What a menu item does.
#[derive(Debug, Clone)]
pub enum TrayAction {
    Show,
    Update,
    Quit,
    RefreshApp { udid: String, app_path: String },
    ForgetApp { udid: String, app_path: String },
}

pub(crate) struct Tray {
    icon: TrayIcon,
    actions: HashMap<MenuId, TrayAction>,
}

impl Tray {
    pub(crate) fn new(store: &AccountStore, update: bool) -> Self {
        let (menu, actions) = menu(store, update);
        let (pixels, width, height) = crate::defaults::png_pixels(PICTURE);
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(crate::APP_NAME)
            .with_icon(
                Icon::from_rgba(pixels, width, height).expect("the icon's pixels fill its size"),
            )
            // On the Mac, drawn in the menu bar's own colour.
            .with_icon_as_template(true)
            .build()
            .expect("Failed to build tray icon");
        Self { icon, actions }
    }

    /// The menu made again from the saved apps (one added or forgotten, or the time left changed).
    pub(crate) fn update(&mut self, store: &AccountStore, update: bool) {
        let (menu, actions) = menu(store, update);
        self.icon.set_menu(Some(Box::new(menu)));
        self.actions = actions;
    }

    pub(crate) fn action(&self, id: &MenuId) -> Option<&TrayAction> {
        self.actions.get(id)
    }
}

fn menu(store: &AccountStore, update: bool) -> (Menu, HashMap<MenuId, TrayAction>) {
    let mut actions = HashMap::new();
    let mut item = |label: String, action: TrayAction| {
        let item = MenuItem::new(label, true, None);
        actions.insert(item.id().clone(), action);
        item
    };
    let menu = Menu::new();
    let _ = menu.append(&item(t!("tray_open").into(), TrayAction::Show));
    if update {
        let _ = menu.append(&item(t!("update_tray").into(), TrayAction::Update));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());

    let phones: Vec<_> = store
        .refreshes()
        .iter()
        .filter(|(_, phone)| !phone.apps.is_empty())
        .collect();
    if !phones.is_empty() {
        let auto_refresh = Submenu::new(t!("tray_auto_refresh"), true);
        for (udid, phone) in phones {
            // The phone's name, as a heading that can't be chosen.
            let heading = MenuId::new(format!("header-{udid}"));
            let mut name = phone.name.clone();
            if crate::busy::holder(udid) == Some(crate::busy::Holder::PhoneInstall) {
                name = format!("{name} · {}", t!("tray_installing_from_phone"));
            }
            let _ = auto_refresh.append(&MenuItem::with_id(heading, &name, false, None));
            for app in &phone.apps {
                let app_path = app.path.to_string_lossy().into_owned();
                let refresh = TrayAction::RefreshApp {
                    udid: udid.clone(),
                    app_path: app_path.clone(),
                };
                let forget = TrayAction::ForgetApp {
                    udid: udid.clone(),
                    app_path,
                };
                let mut line = app_line(udid, app);
                if store.signing_blocked(&phone.account) {
                    line = format!("{line} · {}", t!("tray_signing_blocked"));
                }
                let entry = Submenu::new(line, true);
                let _ = entry.append_items(&[
                    &item(t!("tray_refresh_now").into(), refresh),
                    &item(t!("tray_forget").into(), forget),
                ]);
                let _ = auto_refresh.append(&entry);
            }
            let _ = auto_refresh.append(&PredefinedMenuItem::separator());
        }
        let _ = menu.append_items(&[&auto_refresh, &PredefinedMenuItem::separator()]);
    }

    let quit = item(
        t!("tray_quit", app = crate::APP_NAME).into(),
        TrayAction::Quit,
    );
    let _ = menu.append(&quit);
    (menu, actions)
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
