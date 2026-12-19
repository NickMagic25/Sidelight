#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

rust_i18n::i18n!("../../locales", fallback = "en");

mod app_updates;
mod appearance;
mod awake;
mod background;
mod busy;
mod certificate_reset;
mod defaults;
mod install;
mod language;
mod macos_app;
mod motion;
mod phone_install;
mod refresh;
mod relaunch;
#[cfg(target_os = "macos")]
mod reminders;
mod remote;
mod screen;
mod self_update;
mod sign_with;
mod startup;
mod subscriptions;
mod takeover;
mod tray;
mod window_place;

pub const APP_NAME: &str = "Sidelight";

fn main() -> iced::Result {
    // The Windows installer, before it replaces this program: 0 when the copy running agreed to quit.
    if std::env::args().any(|a| a == "--quit-running") {
        std::process::exit(match relaunch::ask_running_copy_to_quit() {
            Ok(()) => 0,
            Err(_) => 2,
        });
    }
    sidelight_utils::log_mask::init_logging("error");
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
        notify_rust::Notification::new()
            .summary(APP_NAME)
            .body(&e)
            .show()
            .ok();
        return Ok(());
    }

    // Before the single-instance check: a copy an update started waits for the old one to quit, then removes what
    // the update left beside it.
    self_update::tidy_after_update();

    // Before the single-instance check: a copy started while an older one (perhaps under the old
    // program name) waits in the tray still points the start-at-login entry here.
    startup::keep_auto_start_current();

    // Held until Sidelight quits. A second start wakes the first and goes.
    let _only_copy = match single_instance::SingleInstance::new(&relaunch::lock_name()) {
        Ok(lock) if lock.is_single() => Some(lock),
        Ok(_) => {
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

    // The tray's menus on Linux need GTK.
    #[cfg(target_os = "linux")]
    gtk::init().expect("GTK init failed");

    // Work folders left by a run that was quit or crashed, now and every hour.
    std::thread::spawn(|| {
        loop {
            sidelight_utils::remove_left_stages();
            std::thread::sleep(std::time::Duration::from_secs(60 * 60));
        }
    });

    // Refresh from anywhere: the Tailscale helper runs while the switch is on.
    let store = sidelight_store::AccountStore::load_sync(&Some(
        defaults::get_data_path().join("accounts.json"),
    ));
    for device in store.iter().flat_map(|s| s.refreshes().values()) {
        sidelight_utils::log_mask::hide(&device.name);
    }
    app_updates::hide_device_names(&app_updates::list_path());
    let (remote_on, phone_on) = store
        .map(|s| (s.remote_refresh(), s.phone_install()))
        .unwrap_or_default();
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

    let (_refresher, connected) = refresh::start();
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
