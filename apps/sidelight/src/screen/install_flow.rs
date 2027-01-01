//! From the install page to its progress: an install waits for a sign-in when it needs an Apple ID, then runs
//! away from the window (install.rs) while the progress page shows its steps.
use std::sync::{Arc, Mutex, mpsc};

use iced::Task;
use rust_i18n::t;
use sidelight_utils::{SignerInstallMode, SignerMode, installs};

use super::{Message, Screen, Sidelight, package, progress};
use crate::background::{Threads, run};
use crate::busy::Holder;

/// How long an install from the phone stays shown after it's done.
const PHONE_INSTALL_SHOWN: std::time::Duration = std::time::Duration::from_secs(4);

/// `message`, once `wait` has passed.
fn after(wait: std::time::Duration, message: Message) -> Task<Message> {
    Task::future(async move {
        let (done, waited) = futures::channel::oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let _ = done.send(());
        });
        let _ = waited.await;
        message
    })
}
use crate::sign_with::Chosen;
use sidelight_core::developer::Platform;
use sidelight_utils::PlistInfoTrait;
use sidelight_utils::own_certificate::{self, DeviceKind, Target};

/// The chosen device kept awake from the moment the link box or install page shows, so the 12.6 s wait has mostly
/// passed when Install is pressed; the install's own hold shares it (`awake::Keeper`, `awake::through`).
/// Held on a thread of its own for 10 minutes at most, so a page left open doesn't keep the phone up all night.
pub(super) struct KeptForInstall {
    device_id: u32,
    /// Dropped, it ends the asking and the hold.
    _stop: futures::channel::oneshot::Sender<()>,
}

const PAGE_HOLD: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl Sidelight {
    /// After every message: held while the link box, the install page or its install's progress shows for the chosen
    /// device; let go otherwise.
    pub(super) fn keep_awake_for_install(&mut self) -> Task<Message> {
        let page = match &self.screen {
            Screen::Install(page) => Some(page),
            _ if self.progress().is_some_and(|p| p.installing) => self.install_page.as_ref(),
            _ => None,
        };
        let installing =
            page.is_some_and(|page| page.options.install_mode == SignerInstallMode::Install);
        let linking = self.github_link.is_some();
        let wanted = self
            .selected_device
            .as_ref()
            .filter(|_| installing || linking);
        let held = self.awake_for_install.as_ref().map(|kept| kept.device_id);
        if held == wanted.map(|device| device.device_id) {
            return Task::none();
        }
        self.awake_for_install = None;
        let Some(device) = wanted.cloned() else {
            return Task::none();
        };
        let (stop, stopped) = futures::channel::oneshot::channel::<()>();
        let id = device.device_id;
        self.awake_for_install = Some(KeptForInstall {
            device_id: id,
            _stop: stop,
        });
        let keeping = move || async move {
            let held = async {
                // One paired by a code is asked through its tunnel.
                let device = match device.phone_by_code() {
                    true => match crate::install::reach_by_code(&device).await {
                        Ok(reached) => reached,
                        Err(_) => return,
                    },
                    false => device,
                };
                if let Ok(_kept) = device.kept_awake().await {
                    tokio::time::sleep(PAGE_HOLD).await;
                }
            };
            futures::future::select(std::pin::pin!(held), stopped).await;
        };
        let _ = crate::background::run(Threads::One, keeping);
        Task::none()
    }

    pub(super) fn on_install(&mut self, message: package::Message) -> Task<Message> {
        let Screen::Install(page) = &mut self.screen else {
            return Task::none();
        };
        let signed_in = self.store.as_ref().and_then(|s| s.selected_account());
        let ended = signed_in
            .map(|a| a.email().clone())
            .filter(|e| self.store.as_ref().is_some_and(|s| s.sign_in_ended(e)));
        let device = self.selected_device.as_ref();
        let onto = device.map(|device| device.udid.clone());
        let by_certificate = self.store.as_ref().is_some_and(|store| {
            crate::sign_with::resolve(store, &self.certificates, device) != Chosen::AppleId
        });
        match message {
            package::Message::Back => Task::done(Message::Back),
            package::Message::ChangeAccount | package::Message::AddAppleId => {
                let _ = page.update(package::Message::Menu(None));
                self.open_login(None)
            }
            package::Message::PickAppleId(email) => {
                let _ = page.update(package::Message::Menu(None));
                super::change_settings(&mut self.store, |store| {
                    store.account_select_sync(&email)?;
                    crate::sign_with::remember(store, device, &Chosen::AppleId)
                });
                Task::none()
            }
            package::Message::PickCertificate(fingerprint) => {
                let _ = page.update(package::Message::Menu(None));
                super::change_settings(&mut self.store, |store| {
                    crate::sign_with::remember(store, device, &Chosen::Certificate(fingerprint))
                });
                Task::none()
            }
            // Settings, with the Add Certificate box over it; Back comes here again.
            package::Message::AddCertificate => {
                let _ = page.update(package::Message::Menu(None));
                let opening = self.open_settings();
                self.add_certificate = Some(Default::default());
                opening
            }
            package::Message::CopyId => match device {
                Some(device) => iced::clipboard::write(device.udid.clone()),
                None => Task::none(),
            },
            package::Message::RequestInstallation if page.selected_package.is_none() => {
                Task::none()
            }
            // Signing with an Apple ID needs one: the sign-in window first, then the install.
            package::Message::RequestInstallation
                if page.options.mode == SignerMode::Pem
                    && !by_certificate
                    && signed_in.is_none() =>
            {
                self.install_after_sign_in = Some(onto);
                self.open_login(None)
            }
            // Its sign-in ended: the box first, and the install once it's signed in again.
            package::Message::RequestInstallation
                if page.options.mode == SignerMode::Pem && !by_certificate =>
            {
                match ended {
                    Some(email) => {
                        self.install_after_sign_in = Some(onto);
                        self.sign_in_again = Some(email);
                        Task::none()
                    }
                    None => self.start_install(),
                }
            }
            package::Message::RequestInstallation => self.start_install(),
            message => page.update(message).map(Message::Install),
        }
    }

    /// Whether the install that waited for a sign-in goes ahead now that has ended: a cancelled sign-in drops it, and
    /// so does another device chosen meanwhile, or its own gone.
    pub(super) fn waited_install_goes_on(&mut self, signed_in: bool) -> bool {
        let chosen = self.selected_device.as_ref().map(|d| &d.udid);
        let onto = self.install_after_sign_in.take();
        signed_in && onto.is_some_and(|onto| onto.as_ref() == chosen)
    }

    pub(super) fn on_progress(&mut self, message: progress::Message) -> Task<Message> {
        let progress = self.pages().find_map(|page| match page {
            Screen::Progress(page) => Some(page),
            _ => None,
        });
        let Some(page) = progress else {
            return Task::none();
        };
        let next = match message {
            // Its button, or an install cancelled, perhaps with Settings over it: not the window's Back.
            progress::Message::Back => {
                self.leave_progress();
                Task::none()
            }
            // The app may now be kept for Auto Refresh.
            progress::Message::Finished if page.from_phone => Task::batch([
                Task::done(Message::UpdateTray),
                after(PHONE_INSTALL_SHOWN, Message::PhoneInstallShown),
            ]),
            progress::Message::Finished => Task::done(Message::UpdateTray),
            // A failure may have stopped Auto Refresh for the Apple ID (Settings and the tray say so).
            message @ progress::Message::Step(_, -1) => Task::batch([
                page.update(message).map(Message::Progress),
                Task::done(Message::UpdateTray),
            ]),
            message => page.update(message).map(Message::Progress),
        };
        if self.main_window.is_none() && self.let_go_of_package() {
            // An install ended with the window closed: its Finished won't reach the progress page now, so the
            // tray is brought up to date here.
            return Task::batch([next, Task::done(Message::UpdateTray)]);
        }
        next
    }

    /// The install page's Sign with row: what signs for the chosen device, its menu, and with a certificate, until when
    /// and why it can't sign here.
    pub(super) fn sign_with_row(&self, page: &package::PackageScreen) -> package::SignWithRow {
        let Some(store) = &self.store else {
            return Default::default();
        };
        let device = self.selected_device.as_ref();
        let chosen = crate::sign_with::resolve(store, &self.certificates, device);
        let selected = store.selected_account().map(|a| a.email().as_str());
        let mut emails: Vec<_> = store.accounts().keys().collect();
        emails.sort();
        let apple_ids = emails.into_iter().map(|email| package::MenuChoice {
            name: email.clone(),
            help: t!("apple_id").to_string(),
            chosen: chosen == Chosen::AppleId && selected == Some(email.as_str()),
            pick: package::Message::PickAppleId(email.clone()),
        });
        let certificates = self.certificates.iter().map(|cert| {
            let fingerprint = cert.summary.fingerprint.clone();
            let until = crate::install::long_date(cert.summary.not_after);
            package::MenuChoice {
                name: cert.summary.name.clone(),
                help: t!("sign_with_certificate_help", date = until).to_string(),
                chosen: chosen == Chosen::Certificate(fingerprint.clone()),
                pick: package::Message::PickCertificate(fingerprint),
            }
        });
        let choices = apple_ids.chain(certificates).collect();
        let options = page.install_options();
        let app = page.selected_package.as_ref();
        let own_id = app
            .and_then(|a| a.get_bundle_identifier())
            .unwrap_or_default();
        let kept = page.installs.as_deref().unwrap_or_default();
        let changed = options.mode == SignerMode::Pem;
        let Chosen::Certificate(fingerprint) = chosen else {
            let team = store.selected_account().map(|a| a.team_id().as_str());
            let team = team.filter(|team| changed && !team.is_empty());
            return package::SignWithRow {
                shown: selected.unwrap_or_default().to_string(),
                certificate: None,
                choices,
                app_id: team.map(|team| installs::id_from_apple_id(kept, &own_id, team)),
            };
        };
        let Some(cert) = self
            .certificates
            .iter()
            .find(|c| c.summary.fingerprint == fingerprint)
        else {
            return Default::default();
        };
        let tv_app = app.is_some_and(|a| a.platform() == Platform::Tvos);
        let now = std::time::SystemTime::now();
        let there = own_certificate::remembered(kept, &own_id);
        let target = |custom_id, installed| Target {
            device: device.map(|d| (d.udid.as_str(), DeviceKind::of(d))),
            apple_tv_app: tv_app,
            own_id: &own_id,
            custom_id,
            export: options.install_mode == SignerInstallMode::Export,
            installed,
        };
        // A copy kept may be gone from the device since, so it never refuses the app: the install asks the device.
        let choose = |custom_id| {
            own_certificate::choose(cert, &target(custom_id, &there), now)
                .or_else(|_| own_certificate::choose(cert, &target(custom_id, &[]), now))
        };
        let chose = choose(options.custom_identifier.as_deref());
        let app_id = choose(None).ok().filter(|_| changed).map(|c| c.app_id);
        let certificate = package::CertificateRow {
            until: chose.as_ref().map_or(cert.summary.not_after, |c| c.until),
            profile_id: chose.as_ref().ok().and_then(|c| c.unused_profile_id()),
            refusal: chose.err(),
            device: device.map(super::top_bar::name).unwrap_or_default(),
        };
        let shown = cert.summary.name.clone();
        package::SignWithRow {
            shown,
            certificate: Some(certificate),
            choices,
            app_id,
        }
    }

    /// The progress page in place of the install page (kept for Back), and the install on threads of its own.
    fn start_install(&mut self) -> Task<Message> {
        let Screen::Install(page) = &self.screen else {
            return Task::none();
        };
        let Some(app_file) = page.selected_package.clone() else {
            return Task::none();
        };
        let options = page.install_options();
        let following = page.following();
        let (name, icon) = page.face();
        let device = self.selected_device.clone();
        let mut store = self.store.clone();
        let sign_with = self.store.as_ref().and_then(|store| {
            crate::sign_with::sign_with(store, &self.certificates, device.as_ref())
        });
        let signer = match &sign_with {
            Some(crate::install::SignWith::AppleId(account)) => {
                sidelight_store::Signer::AppleId(account.email().clone())
            }
            Some(crate::install::SignWith::Certificate(own)) => {
                sidelight_store::Signer::Certificate(crate::app_updates::hex_of(
                    &own.summary.serial,
                ))
            }
            None => Default::default(),
        };
        // The Apple ID only when it signs: Apple's block on an Apple ID can't come from your own certificate.
        let account = match &sign_with {
            Some(crate::install::SignWith::AppleId(account)) => Some(account.clone()),
            _ => None,
        };

        let (steps, step_by_step) = mpsc::channel();
        let shown = Arc::new(Mutex::new(step_by_step));
        let apple_id_signed = options.mode == SignerMode::Pem && account.is_some();
        let mut progress =
            progress::ProgressScreen::started(shown, name, icon, device.clone(), apple_id_signed)
                .with_phone_steps(
                    page.phone_steps
                        .clone()
                        .filter(|s| device.as_ref().is_some_and(|d| d.udid == s.udid)),
                );
        progress.to_file = options.install_mode == SignerInstallMode::Export;
        if let Screen::Install(page) =
            std::mem::replace(&mut self.screen, Screen::Progress(progress))
        {
            self.install_page = Some(page);
        }

        // The install's result arrives as its last step, so the answer itself isn't kept.
        let _ = run(Threads::Many, move || async move {
            // One install or refresh at a time on a device (busy.rs); signing to a file holds none.
            let onto = device
                .as_ref()
                .filter(|_| options.install_mode == SignerInstallMode::Install);
            let _held = match onto.map(|d| crate::busy::hold(&d.udid, Holder::ComputerInstall)) {
                Some(Err(by)) => {
                    let _ = steps.send((format!("Error: {}", crate::busy::refused(by)), -1));
                    return;
                }
                held => held,
            };
            let mut install = async |steps| {
                crate::install::run_installation(
                    &app_file,
                    device.as_ref(),
                    &options,
                    sign_with.as_ref(),
                    store.as_mut(),
                    &steps,
                )
                .await
            };
            let installed = match onto.filter(|d| !d.is_mac) {
                // One that goes silent would leave the page waiting, and hold the device, for good.
                Some(_) => {
                    let shown = steps.clone();
                    let show = move |step| {
                        let _ = shown.send(step);
                    };
                    crate::install::unless_stuck(install, show, crate::install::STEP_LOOK).await
                }
                None => install(steps.clone()).await,
            };
            // Apple's block on the Apple ID's signing stops Auto Refresh for it; an install that goes through starts it.
            let to_device = options.install_mode == SignerInstallMode::Install
                && device.as_ref().is_some_and(|d| !d.is_mac);
            if let Some(account) = account.filter(|_| to_device && options.mode == SignerMode::Pem)
            {
                let saved = crate::defaults::get_data_path().join("accounts.json");
                crate::refresh::note_signing(
                    &saved,
                    account.email(),
                    installed.as_ref().map(|_| ()),
                );
            }
            // Updates from GitHub start, carry on or stop with an install to a device, This Mac too (the row).
            let installed_on = device
                .as_ref()
                .filter(|_| options.install_mode == SignerInstallMode::Install);
            if let (Ok(done), Some(device), Some(following)) = (&installed, installed_on, following)
            {
                use crate::app_updates::{folder, follow, list_path};
                let install = follow::Install::new(device, &app_file, &options, done, signer);
                let follows = !matches!(following, follow::Following::Stop);
                let starts = matches!(following, follow::Following::Start(_));
                match follow::apply(following, &install, &list_path(), &folder()) {
                    Ok(()) if follows => {
                        crate::startup::switch_on_for_auto_refresh(
                            &crate::defaults::get_data_path(),
                        );
                        crate::app_updates::look_soon();
                    }
                    Ok(()) => {}
                    Err(e) => {
                        log::error!("Couldn't note the app's updates: {e}");
                        if starts {
                            crate::remote::notice(&t!(
                                "notice_update_not_followed",
                                app = install.name,
                                device = install
                                    .device_name
                                    .or_kind(install.apple_tv, install.tablet)
                            ));
                        } else {
                            crate::remote::notice(&t!("notice_not_saved", error = e));
                        }
                    }
                }
            }
            // A finished install already sent its last step (100); the page listens no further.
            if let Err(e) = installed {
                let _ = steps.send(progress::last_step_of_unfinished(&e));
            }
        });
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone_install::files::{open, tests::tiny_ipa};
    use package::Message::RequestInstallation;

    /// Sidelight on a made-up app's install page, with no Apple ID and `device` chosen.
    fn about_to_install(device: Option<sidelight_utils::Device>) -> Sidelight {
        let stage = sidelight_utils::Stage::new("install_flow").unwrap();
        let file = stage.path().join("Tiny.ipa");
        std::fs::write(&file, tiny_ipa()).unwrap();
        let app = open(stage, file, "Tiny.ipa").unwrap();
        let mut window = Sidelight::at_rest(Default::default());
        window.main_window = Some(iced::window::Id::unique()); // with it closed, an install's end leads home
        window.selected_device = device;
        window.screen = Screen::Install(package::PackageScreen::new(Some(app), Default::default()));
        window
    }

    fn phone(udid: &str) -> Option<sidelight_utils::Device> {
        Some(sidelight_utils::Device::saved(udid, udid, false, false))
    }

    /// The step an install to `phone("A")` sends, with Settings opened over its progress.
    fn step_behind_settings(words: &str, done: i32) -> Sidelight {
        let mut window = about_to_install(phone("A"));
        let steps = Arc::new(Mutex::new(mpsc::channel().1));
        let progress = progress::ProgressScreen::started(steps, "Tiny".into(), None, None, false);
        let page = std::mem::replace(&mut window.screen, Screen::Progress(progress));
        if let Screen::Install(page) = page {
            window.install_page = Some(page);
        }
        let _ = window.open_settings();
        let _ = window.on_progress(progress::Message::Step(words.into(), done));
        window
    }

    #[test]
    fn an_install_that_waited_for_a_sign_in_goes_only_where_it_was_asked_for() {
        for (chosen_then, chosen_now, goes) in [
            (phone("A"), phone("A"), true),
            (None, None, true),
            (phone("A"), phone("B"), false),
            (phone("A"), None, false),
        ] {
            let mut window = about_to_install(chosen_then);
            let _ = window.on_install(RequestInstallation);
            assert_eq!(window.login_windows.len(), 1, "it asks for an Apple ID");
            window.selected_device = chosen_now.clone();
            assert_eq!(window.waited_install_goes_on(true), goes, "{chosen_now:?}");
            assert!(!window.waited_install_goes_on(true), "once only");
        }
    }

    #[test]
    fn leaving_the_app_drops_the_install_that_waits() {
        let mut window = about_to_install(phone("A"));
        let _ = window.on_install(RequestInstallation);
        window.back();
        assert!(!window.waited_install_goes_on(true));
    }

    fn offer_update(window: &mut Sidelight) {
        let offered = crate::screen::update::Stage::Offered;
        let offer = crate::screen::update::UpdateBox::new("9.9".into(), Vec::new(), offered);
        window.update = Some(offer);
    }

    /// Updated then, Sidelight would restart as the install ends, its last page unseen.
    #[test]
    fn no_update_is_offered_over_settings_while_an_app_installs() {
        let mut window = step_behind_settings("Installing", 40);
        offer_update(&mut window);
        assert!(window.view_box().is_none());
        let _ = window.on_progress(progress::Message::Step("Done".into(), 100));
        assert!(window.view_box().is_some(), "once it has ended");
    }

    /// Update closes the app, and a pairing with it.
    #[test]
    fn no_update_is_offered_over_a_device_being_set_up() {
        use crate::{
            appearance,
            screen::{Screen, enrollment, settings, sign_in_copy, tv_sync},
        };
        for open in [
            settings::Message::Enrollment(enrollment::Message::Open),
            settings::Message::TvSync(tv_sync::Message::Open),
            settings::Message::SignInCopy(sign_in_copy::Message::Open),
        ] {
            let mut window = Sidelight::at_rest(Default::default());
            let mut page = settings::SettingsScreen::new(None);
            let _ = page.update(open);
            window.screen = Screen::Settings(page);
            let pressed = |window: &Sidelight| {
                let shown = window.view_box().unwrap();
                format!("{:?}", appearance::pressed_in_smallest("offer", shown))
            };
            let before = pressed(&window);
            offer_update(&mut window);
            assert_eq!(pressed(&window), before);
        }
    }

    #[test]
    fn a_link_isnt_pasted_behind_an_open_box() {
        let mut window = Sidelight::at_rest(Default::default());
        let pastes = |window: &mut Sidelight| window.handle(Message::PasteKey).units() > 0;
        assert!(pastes(&mut window));
        offer_update(&mut window);
        assert!(!pastes(&mut window));
    }

    #[test]
    fn an_install_goes_on_showing_after_settings() {
        let mut window = step_behind_settings("Installing", 40);
        assert!(
            !window.let_go_of_package(),
            "closing the window leaves it be"
        );
        window.back();
        let Screen::Progress(page) = &window.screen else {
            panic!("Back leaves Settings for the install")
        };
        assert_eq!((page.progress, page.installing), (40, true));

        let mut window = step_behind_settings("Error: it broke", -1);
        window.back();
        assert!(matches!(&window.screen, Screen::Progress(page) if page.failure.is_some()));
        window.back();
        assert!(matches!(window.screen, Screen::Install(_)), "to try again");
    }

    #[test]
    fn an_install_cancelled_behind_settings_leaves_settings_open() {
        let mut window = step_behind_settings("", progress::CANCELLED);
        let _ = window.on_progress(progress::Message::Back); // as the page asks when it's told so
        assert!(matches!(window.screen, Screen::Settings(_)));
        window.back();
        assert!(matches!(window.screen, Screen::Install(_)));
    }
}
