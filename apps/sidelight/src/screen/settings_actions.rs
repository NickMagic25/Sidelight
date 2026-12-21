//! What Settings asks of the rest of the app: the saved settings changed, Apple asked for an Apple ID's teams
//! or certificate, Refresh from anywhere's helper asked; the rest the page does itself (settings.rs).
use iced::Task;
use sidelight_store::AccountStore;

use super::settings::{self, Message as Asked, email_at};
use super::{Message, Screen, Sidelight, preview, remote, saved_settings, utilities};
use crate::background::{Threads, run};

impl Sidelight {
    pub(super) fn on_settings(&mut self, message: settings::Message) -> Task<Message> {
        let Screen::Settings(screen) = &mut self.screen else {
            return Task::none();
        };
        screen.close_menu_after(&message);
        let page = |task: Task<Asked>| task.map(Message::Settings);
        match message {
            Asked::ShowLogin => self.open_login(None),
            Asked::OpenApps => self.open_device_view(),
            Asked::AppleIdAgain(email) => self.open_login(Some(email)),
            Asked::ResetAnisetteData => {
                self.login_windows
                    .values_mut()
                    .for_each(|window| window.forget_ahead());
                page(screen.update(Asked::ResetAnisetteData))
            }
            Asked::Certificates(message) => Task::done(Message::Certificates(message)),
            Asked::SelectAccount(place) => {
                if let Some(store) = super::as_saved(&mut self.store)
                    && let Some(email) = email_at(store, place)
                {
                    let _ = store.account_select_sync(&email);
                }
                page(screen.fetch_teams(self.store.as_ref()))
            }
            Asked::RemoveAccount(place) => {
                if let Some(store) = super::as_saved(&mut self.store)
                    && let Some(email) = email_at(store, place)
                {
                    let _ = store.accounts_remove_sync(&email);
                }
                Task::none()
            }
            Asked::ExportP12(place) => {
                let store = self.store.as_ref();
                let email = store.and_then(|s| email_at(s, place));
                let account = email.and_then(|e| store?.accounts().get(&e).cloned());
                if let Some(account) = account {
                    let _ = run(Threads::One, move || async move {
                        let _ = crate::install::export_certificate(account).await;
                    });
                }
                Task::none()
            }
            Asked::ToggleAutoStart(on) => {
                if let Err(e) = crate::startup::set_auto_start_enabled(on) {
                    log::error!("Launch at startup not changed: {e}");
                    crate::remote::notice(&e);
                }
                screen.auto_start = crate::startup::auto_start_enabled();
                Task::none()
            }
            Asked::ForgetTv => {
                let Some(tv) = screen.device.device.clone().filter(|d| d.apple_tv) else {
                    return Task::none();
                };
                let bin = |path: &std::path::Path| {
                    crate::remote::to_bin(path).map_err(sidelight_utils::Error::Other)
                };
                let dir = crate::defaults::get_data_path();
                if let Err(e) = sidelight_utils::apple_tv::forget(&dir, &tv.udid, bin) {
                    log::error!("{} not forgotten: {e}", tv.name);
                    return Task::none();
                }
                crate::remote::forget_state(&tv.udid);
                Task::done(Message::DeviceDisconnected(tv.device_id))
            }
            // A preview's teams are made up (preview.rs), never asked of Apple.
            Asked::FetchTeams(_) if preview::board().is_some() => Task::none(),
            Asked::FetchTeams(email) => {
                let store = self.store.as_ref();
                let account = store.and_then(|s| s.accounts().get(&email).cloned());
                // Marked as being read first, so it isn't asked for twice at once.
                let marked = page(screen.update(Asked::FetchTeams(email.clone())));
                let Some(account) = account else {
                    return marked;
                };
                remote::on_thread(
                    move || async move { crate::install::fetch_teams(&account).await },
                    // A failure isn't kept, so the teams are asked for again next time.
                    move |teams| {
                        Message::Settings(match teams {
                            Ok(teams) => Asked::TeamsLoaded(email.clone(), teams),
                            Err(e) => {
                                log::error!("Failed to fetch teams: {e}");
                                Asked::TeamsFailed(email.clone())
                            }
                        })
                    },
                )
            }
            Asked::SelectTeam(ref email, ref team) => {
                if let Some(store) = super::as_saved(&mut self.store) {
                    match store.update_account_team_sync(email, team.clone()) {
                        Ok(()) => self.store = Some(saved_settings()),
                        Err(e) => log::error!("Team not saved: {e:?}"),
                    }
                }
                page(screen.update(message))
            }
            Asked::SelectLocale(chosen) => {
                crate::language::use_words(chosen.as_deref());
                if let Some(store) = super::as_saved(&mut self.store)
                    && let Err(e) = store.set_locale_sync(chosen.clone())
                {
                    log::error!("Language not saved: {e}");
                }
                self.locale = chosen;
                Task::none()
            }
            Asked::ToggleRemote(on) => {
                match Self::change_settings(|s| s.set_remote_refresh_sync(on)) {
                    Ok(store) => {
                        // The reminder tick-box takes effect with the switch (macOS asks
                        // once, here, where someone is at the computer).
                        #[cfg(target_os = "macos")]
                        if on && store.remind_on_phone() {
                            remind_every_app(&store, true);
                        }
                        self.store = Some(store)
                    }
                    Err(e) => {
                        log::error!("Couldn't save the refresh-from-anywhere switch: {e}");
                        return Task::none();
                    }
                }
                screen.remote = remote::RemoteSection::default();
                remote::on_thread(
                    || async { crate::remote::apply_switch(crate::remote::Switched::ByOwner) },
                    |_| Message::Settings(Asked::PollRemote),
                )
            }
            Asked::PollRemote => {
                let Some(store) = self.store.as_ref().filter(|s| s.remote_refresh()) else {
                    return Task::none();
                };
                if screen.remote.polling {
                    return Task::none();
                }
                screen.remote.polling = true;
                let udids: Vec<String> = store
                    .refreshes()
                    .values()
                    .filter(|d| d.through_tailscale())
                    .map(|d| d.udid.clone())
                    .collect();
                remote::on_thread(
                    move || crate::remote::snapshot(udids),
                    |s| Message::Settings(Asked::RemoteStatus(s)),
                )
            }
            Asked::SignInAgain => remote::on_thread(
                || async {
                    if let Err(e) = crate::remote::sign_in_again().await {
                        log::warn!("Refresh from anywhere: {e}");
                    }
                },
                |_| Message::Settings(Asked::PollRemote),
            ),
            Asked::SignOutTailscale => {
                screen.remote.signing_out = true;
                remote::on_thread(crate::remote::sign_out, |r| {
                    Message::Settings(Asked::SignedOut(r))
                })
            }
            Asked::CheckNow => {
                if screen.remote.checking {
                    return Task::none();
                }
                screen.remote.checking = true;
                remote::on_thread(crate::remote::check_now, |states| {
                    Message::Settings(Asked::PhonesChecked(states))
                })
            }
            Asked::PhonesChecked(_) => {
                // Where each phone was found, saved by the check.
                if let Ok(store) = AccountStore::load_sync(&Some(crate::remote::store_path())) {
                    self.store = Some(store);
                }
                page(screen.update(message))
            }
            Asked::TypedName(udid, typed) => {
                let typed = remote::typed_value(&typed);
                let saved = Self::change_settings(|s| {
                    let mut link = s
                        .get_refresh_device(&udid)
                        .map(|d| d.remote.clone())
                        .unwrap_or_default();
                    link.typed_name = typed;
                    s.set_remote_link_sync(&udid, link)
                });
                match saved {
                    Ok(store) => self.store = Some(store),
                    Err(e) => {
                        log::error!("Couldn't save the phone's Tailscale name: {e}");
                        return Task::none();
                    }
                }
                screen.remote.name_saved(&udid);
                Task::done(Message::Settings(Asked::CheckNow))
            }
            Asked::Device(utilities::Message::ToggleRPPairing(on)) => {
                match Self::change_settings(|s| s.set_newer_pairing_files_sync(on)) {
                    Ok(store) => self.store = Some(store),
                    Err(e) => {
                        log::error!("Couldn't save the pairing-file switch: {e}");
                        return Task::none();
                    }
                }
                page(screen.update(message))
            }
            Asked::ToggleIcon(on) => {
                match Self::change_settings(|s| s.set_show_icon_sync(on)) {
                    Ok(store) => self.store = Some(store),
                    Err(e) => log::error!("Couldn't save the menu bar or tray switch: {e}"),
                }
                Task::done(Message::UpdateTray)
            }
            Asked::Quit => Task::done(Message::Quit),
            Asked::ToggleUpdates(on) => {
                match Self::change_settings(|s| s.set_check_updates_sync(on)) {
                    Ok(store) => self.store = Some(store),
                    Err(e) => log::error!("Couldn't save the update switch: {e}"),
                }
                // Switched on: a look straight away.
                match on {
                    true => crate::self_update::check(),
                    false => Task::none(),
                }
            }
            Asked::TogglePhoneInstall(on) => {
                match Self::change_settings(|s| s.set_phone_install_sync(on)) {
                    Ok(store) => self.store = Some(store),
                    Err(e) => {
                        log::error!("Couldn't save the install-from-your-phone switch: {e}");
                        return Task::none();
                    }
                }
                // Telling the helper takes up to 10 s: off the window's thread.
                remote::on_thread(
                    || async { crate::phone_install::apply() },
                    |_| Message::Settings(Asked::PollRemote),
                )
            }
            Asked::ToggleRemindOnPhone(on) => {
                match Self::change_settings(|s| s.set_remind_on_phone_sync(on)) {
                    Ok(store) => {
                        #[cfg(target_os = "macos")]
                        remind_every_app(&store, on);
                        self.store = Some(store);
                    }
                    Err(e) => log::error!("Couldn't save the reminder tick-box: {e}"),
                }
                Task::none()
            }
            message => page(screen.update(message)),
        }
    }
}

/// The tick-box "Also remind me on my iPhone or iPad": on, a reminder for every app now (macOS
/// asks once); off, every reminder Sidelight made goes.
#[cfg(target_os = "macos")]
fn remind_every_app(store: &AccountStore, on: bool) {
    let phones: Vec<_> = store
        .refreshes()
        .values()
        .filter(|d| !d.is_mac)
        .cloned()
        .collect();
    let _ = run(Threads::One, move || async move {
        for phone in phones {
            if !on {
                crate::reminders::remove_reminders(&phone.name, &phone.apps).await;
                continue;
            }
            for app in &phone.apps {
                let set =
                    crate::reminders::set_reminder(app, &phone.name, phone.apple_tv, true, true);
                if let Err(e) = set.await {
                    log::warn!("Reminder not set: {e}");
                }
            }
        }
    });
}
