//! What Settings asks of the rest of the app: the saved settings changed, Apple asked for an Apple ID's teams
//! or certificate, Refresh from anywhere's helper asked; the rest the page does itself (settings.rs).
use iced::Task;
use rust_i18n::t;
use sidelight_store::AccountStore;

use super::settings::{self, Message as Asked, email_at};
use super::{Message, Screen, Sidelight, change_settings, preview, remote, utilities};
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
                if let Some(email) = self.store.as_ref().and_then(|s| email_at(s, place)) {
                    change_settings(&mut self.store, |s| s.account_select_sync(&email));
                }
                page(screen.fetch_teams(self.store.as_ref()))
            }
            Asked::RemoveAccount(place) => {
                if let Some(email) = self.store.as_ref().and_then(|s| email_at(s, place)) {
                    change_settings(&mut self.store, |s| s.accounts_remove_sync(&email));
                }
                Task::none()
            }
            Asked::ExportP12(place) => {
                let store = self.store.as_ref();
                let email = store.and_then(|s| email_at(s, place));
                let account = email.and_then(|e| store?.accounts().get(&e).cloned());
                if let Some(account) = account {
                    let _ = run(Threads::One, move || async move {
                        if let Err(e) = crate::install::export_certificate(account).await {
                            let why = super::plain_error::notice_error(&e);
                            crate::remote::notice(&t!("notice_export_failed", error = why));
                        }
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
            Asked::Forget => {
                let Some(device) = screen.to_forget().cloned() else {
                    return Task::none();
                };
                let bin = |path: &std::path::Path| {
                    crate::remote::to_bin(path).map_err(sidelight_utils::Error::Other)
                };
                let dir = crate::defaults::get_data_path();
                if let Err(e) = sidelight_utils::by_code::forget(&dir, &device.udid, bin) {
                    let text = t!("notice_not_removed", name = device.shown_name(), error = e);
                    crate::remote::notice(&text);
                    return Task::none();
                }
                crate::remote::forget_state(&device.udid);
                screen.coded.remove(&device.udid);
                self.phones_by_code = crate::remote::setup::phones_by_code().len();
                // Plugged in or listed over Wi-Fi too, that way stays.
                let mut entries = self.devices.iter();
                let by_code = entries.find(|d| d.by_code() && d.udid == device.udid);
                match by_code.map(|d| d.device_id) {
                    Some(id) => self.disconnected(id),
                    None => self.settings_device_changed(),
                }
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
                let chosen = |s: &mut AccountStore| s.update_account_team_sync(email, team.clone());
                match change_settings(&mut self.store, chosen) {
                    true => page(screen.update(message)),
                    false => Task::none(),
                }
            }
            Asked::SelectLocale(chosen) => {
                if change_settings(&mut self.store, |s| s.set_locale_sync(chosen.clone())) {
                    crate::language::use_words(chosen.as_deref());
                    self.locale = chosen;
                }
                Task::none()
            }
            Asked::ToggleRemote(on) => {
                if !change_settings(&mut self.store, |s| s.set_remote_refresh_sync(on)) {
                    return Task::none();
                }
                // The reminder tick-box takes effect with the switch (macOS asks once, here, where someone is at the
                // computer).
                #[cfg(target_os = "macos")]
                if let Some(store) = self.store.as_ref().filter(|s| on && s.remind_on_phone()) {
                    remind_every_app(store, true);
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
                        crate::remote::notice(&t!("remote_sign_in_failed", error = e));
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
                let saved = change_settings(&mut self.store, |s| {
                    let mut link = s
                        .get_refresh_device(&udid)
                        .map(|d| d.remote.clone())
                        .unwrap_or_default();
                    link.typed_name = typed;
                    s.set_remote_link_sync(&udid, link)
                });
                if !saved {
                    return Task::none();
                }
                screen.remote.name_saved(&udid);
                Task::done(Message::Settings(Asked::CheckNow))
            }
            Asked::Device(utilities::Message::ToggleRPPairing(on)) => {
                match change_settings(&mut self.store, |s| s.set_newer_pairing_files_sync(on)) {
                    true => page(screen.update(message)),
                    false => Task::none(),
                }
            }
            Asked::ToggleIcon(on) => {
                change_settings(&mut self.store, |s| s.set_show_icon_sync(on));
                Task::done(Message::UpdateTray)
            }
            Asked::Quit => Task::done(Message::Quit),
            Asked::ToggleUpdates(on) => {
                let saved = change_settings(&mut self.store, |s| s.set_check_updates_sync(on));
                // Switched on: a look straight away.
                match on && saved {
                    true => crate::self_update::check(),
                    false => Task::none(),
                }
            }
            Asked::ToggleReminder(on) => {
                change_settings(&mut self.store, |s| s.set_remind_updates_sync(on));
                self.reminder_switched()
            }
            Asked::TogglePhoneInstall(on) => {
                if !change_settings(&mut self.store, |s| s.set_phone_install_sync(on)) {
                    return Task::none();
                }
                // Telling the helper takes up to 10 s: off the window's thread.
                remote::on_thread(
                    || async { crate::phone_install::apply() },
                    |_| Message::Settings(Asked::PollRemote),
                )
            }
            Asked::ToggleRemindOnPhone(on) => {
                let saved = change_settings(&mut self.store, |s| s.set_remind_on_phone_sync(on));
                #[cfg(target_os = "macos")]
                if let Some(store) = self.store.as_ref().filter(|_| saved) {
                    remind_every_app(store, on);
                }
                #[cfg(not(target_os = "macos"))]
                let _ = saved;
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
                crate::reminders::remove_reminders(phone.shown_name(), &phone.apps).await;
                continue;
            }
            for app in &phone.apps {
                let set = crate::reminders::set_reminder(app, &phone, true, true);
                if let Err(e) = set.await {
                    log::warn!("Reminder not set: {e}");
                }
            }
        }
    });
}
