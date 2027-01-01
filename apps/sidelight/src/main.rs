#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

rust_i18n::i18n!("../../locales", fallback = "en");

mod app_updates;
mod appearance;
mod awake;
mod background;
mod busy;
mod certificate_reset;
mod defaults;
mod enrollment;
#[cfg(target_os = "linux")]
mod gtk_turn;
mod install;
mod language;
#[cfg(target_os = "linux")]
mod linux_tray;
mod macos_app;
#[cfg(target_os = "linux")]
mod menu_entry;
mod motion;
#[cfg(target_os = "linux")]
mod mount;
mod notices;
mod phone_install;
mod picker;
mod refresh;
mod relaunch;
#[cfg(target_os = "macos")]
mod reminders;
mod remote;
mod screen;
mod self_update;
mod sign_in_copy;
mod sign_with;
mod startup;
mod subscriptions;
mod takeover;
mod tray;
mod tv_sync;
mod uninstall;
mod update_reminder;
#[cfg(target_os = "linux")]
mod wayland_drop;
mod window_place;

// The tray menu's lines: tray-icon's copy of muda on the Mac and Windows, muda itself on Linux (its icon: linux_tray).
#[cfg(target_os = "linux")]
use muda as menu;
#[cfg(not(target_os = "linux"))]
use tray_icon::menu;

pub const APP_NAME: &str = "Sidelight";

fn main() -> iced::Result {
    // First of all: the shortest run ends right after.
    #[cfg(target_os = "linux")]
    let apart = mount::keep_helper_apart();
    // The Windows installer, before it replaces this program: 0 when the copy running agreed to quit.
    if std::env::args().any(|a| a == "--quit-running") {
        std::process::exit(match relaunch::ask_running_copy_to_quit() {
            Ok(()) => 0,
            Err(_) => 2,
        });
    }
    sidelight_utils::log_mask::init_logging(
        "error,sidelight=warn,sidelight::app_updates=info,sidelight::notices=info",
    );
    #[cfg(target_os = "linux")]
    if let Err(e) = apart {
        log::warn!("The AppImage's mount stays in Sidelight's own systemd unit: {e}");
    }
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    language::use_words(None);

    // Notifications as Sidelight, found by its bundle ID. (2.7.3 also looked the app up by name first, through
    // AppleScript, and threw the answer away; macOS asks "Where is ...?" and start-up waits when the name isn't known.)
    #[cfg(target_os = "macos")]
    notify_rust::set_application(defaults::APP_ID).ok();

    // Before anything makes the data folder: bring over Impactor's, the first time.
    if let Err(e) = takeover::take_over_from_impactor() {
        log::error!("{e}");
        notices::show_before_quitting(APP_NAME, &e);
        return Ok(());
    }
    sidelight_utils::note_unfinished_in(&defaults::get_data_path());

    // Before the single-instance check: a copy an update started waits for the old one to quit, then removes what
    // the update left beside it.
    self_update::tidy_after_update();

    // Before the single-instance check: a copy started while an older one (perhaps under the old
    // program name) waits in the tray still points the start-at-login entry here.
    #[cfg(windows)]
    startup::put_back_after_uninstall(&defaults::get_data_path());
    startup::keep_auto_start_current();
    #[cfg(target_os = "linux")]
    menu_entry::keep();

    // Held until Sidelight quits. A second start wakes the first and goes.
    let _only_copy = match relaunch::only_copy(&relaunch::lock_name()) {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            if let Err(e) = relaunch::wake_running_copy() {
                log::warn!("Couldn't wake the Sidelight already running: {e}");
            }
            log::info!("Sidelight is already running, so this copy quits.");
            return Ok(());
        }
        Err(e) => {
            log::warn!("No single-instance lock: {e}");
            None
        }
    };
    sidelight_utils::log_mask::keep_in(&defaults::get_data_path().join("sidelight.log"));

    // The tray's menus on Linux need GTK; its picker, GTK 3's settings descriptions, added first where missing.
    #[cfg(target_os = "linux")]
    {
        picker::carried_schemas_where_missing();
        gtk::init().expect("GTK init failed");
        linux_tray::note_display();
        gtk_turn::take();
    }

    // Half-made files, work folders and dead mounts left by a run that was quit or crashed, now and every hour.
    std::thread::spawn(|| {
        loop {
            sidelight_utils::remove_unfinished();
            sidelight_utils::remove_left_stages();
            #[cfg(target_os = "linux")]
            mount::clear_dead();
            std::thread::sleep(std::time::Duration::from_secs(60 * 60));
        }
    });

    // Before anything reads the Auto Refresh list.
    let mend = sidelight_store::AccountStore::mend_refreshes_sync;
    let mended = sidelight_store::AccountStore::change(&remote::store_path(), mend);
    if let Err(e) = mended {
        log::warn!("Couldn't fill in the Auto Refresh list's older entries: {e}");
    }

    // Refresh from anywhere: the Tailscale helper runs while the switch is on.
    let (store, unread) = screen::settings_at_start(&remote::store_path());
    let phones = store.refreshes().values();
    phones
        .filter_map(|phone| phone.name.given())
        .for_each(sidelight_utils::log_mask::hide);
    app_updates::hide_device_names(&app_updates::list_path());
    let (remote_on, phone_on) = (store.remote_refresh(), store.phone_install());
    if remote_on || phone_on {
        std::thread::spawn(move || {
            if phone_on {
                phone_install::apply(); // first, so the helper started next serves the page
            }
            if remote_on {
                remote::apply_switch(remote::Switched::AtLaunch);
            }
        });
    }

    let (_refresher, connected) = refresh::start(unread);
    screen::share_connected(connected);
    let _updater = app_updates::start();

    #[cfg(target_os = "linux")]
    choose_renderer();

    iced::daemon(
        screen::Sidelight::new,
        screen::Sidelight::update,
        screen::Sidelight::view,
    )
    .subscription(screen::Sidelight::subscription)
    .title(APP_NAME)
    .theme(|app: &screen::Sidelight, _| app.look().theme())
    .settings(defaults::app_settings())
    .scale_factor(screen::Sidelight::zoom)
    .run()
}

/// Linux graphics without half-precision shaders (or none found) draw with iced's software renderer instead.
#[cfg(target_os = "linux")]
fn choose_renderer() {
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
    };
    let adapter =
        iced::futures::executor::block_on(wgpu::Instance::default().request_adapter(&options));
    let reason = match adapter {
        Ok(found) if found.features().contains(wgpu::Features::SHADER_F16) => return,
        Ok(_) => "No FP16 support".to_string(),
        Err(e) => format!("No adapter found: {e}"),
    };
    log::warn!("{reason}, falling back to tiny-skia");
    // Set before iced starts any thread that reads the environment.
    unsafe { std::env::set_var("ICED_BACKEND", "tiny-skia") };
}
