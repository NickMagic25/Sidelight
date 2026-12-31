//! The install page's work: the app signed (with the Apple ID's certificate, ad hoc, or not at all), then installed
//! on the device or saved as a file, and kept for Auto Refresh when that was asked for. Also the Apple ID's teams and
//! its certificate as a .p12, for Settings.
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use rust_i18n::t;
use sidelight_core::developer::DeveloperSession;
use sidelight_core::developer::qh::teams::Team;
use sidelight_core::{AnisetteConfiguration, CertificateIdentity};
use sidelight_store::{AccountStore, GsaAccount, RefreshApp, RefreshDevice};
use sidelight_utils::own_certificate::{
    self, Checked, DeviceKind, OwnCertificate, Refusal, Target,
};
use sidelight_utils::wifi::KeptAwake;
use sidelight_utils::{
    Bundle, Device, InstalledCopy, Package, PlistInfoTrait, Signer, SignerInstallMode, SignerMode,
    SignerOptions, installs,
};

use crate::certificate_reset::Asked;
use crate::defaults::get_data_path;
use crate::picker::{self, Choose};
use crate::screen::plain_error::package_error;

/// In a failure's words, ahead of its technical ones: the server didn't answer, and no other can stand in for it.
pub(crate) const FIRST_SERVER_DOWN: &str = "The first Anisette server failed";

/// Signed in to Apple's developer services as `email`, with its sign-in as saved now (a window's copy may be older); Apple
/// ending it marks the Apple ID.
pub(crate) async fn signed_in(email: &str) -> Result<DeveloperSession, String> {
    let anisette = AnisetteConfiguration::default().set_configuration_path(get_data_path());
    let saved = get_data_path().join("accounts.json");
    let store = AccountStore::load_sync(&Some(saved.clone())).map_err(|e| e.to_string())?;
    let (account, route) = store
        .sign_in(email)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| t!("error_account_gone", account = email).to_string())?;
    let (adsid, token) = (account.adsid().clone(), account.xcode_gs_token().clone());
    let session = DeveloperSession::new(adsid, token, anisette, route.clone())
        .await
        .map_err(|e| why_not(e.to_string(), store.asks_to_move(email)));
    // A sign-in that works again (the ended one came from a passing fault) is unmarked.
    let ended = match &session {
        Ok(_) => false,
        Err(e) if sidelight_core::sign_in_ended(e) => true,
        Err(_) => return session,
    };
    crate::refresh::note_sign_in_ended(&saved, account, ended);
    session
}

/// `error`, marked as the first server's if it's a server's and no other can stand in (`alone`).
fn why_not(error: String, alone: bool) -> String {
    match alone && sidelight_core::server_down(&error) {
        true => format!("{FIRST_SERVER_DOWN}: {error}"),
        false => error,
    }
}

/// The device kept awake (about 12.6 s on Wi-Fi) while Apple's part goes on; steps that reach the device wait for
/// `ready`. Dropped unfinished, the asking ends.
pub(crate) struct Waking {
    asking: Option<tokio::task::JoinHandle<Result<KeptAwake, sidelight_utils::Error>>>,
    _awake: Option<KeptAwake>,
}

impl Waking {
    pub(crate) fn start(device: Option<&Device>) -> Self {
        let asking = device.map(Device::kept_awake_task);
        Self {
            asking,
            _awake: None,
        }
    }

    /// Once the device is kept awake.
    pub(crate) async fn ready(&mut self) -> Result<(), String> {
        if let Some(asking) = self.asking.as_mut() {
            let kept = asking.await.map_err(|e| e.to_string())?;
            self._awake = Some(kept.map_err(|e| e.to_string())?);
            self.asking = None;
        }
        Ok(())
    }
}

impl Drop for Waking {
    fn drop(&mut self) {
        if let Some(asking) = &self.asking {
            asking.abort();
        }
    }
}

/// The team to sign with: the one chosen in Settings, else Apple's first.
pub(crate) fn team_to_use<'a>(teams: &'a [Team], chosen: &'a String) -> Result<&'a String, String> {
    if teams.is_empty() {
        Err(t!("error_no_teams").to_string())
    } else if chosen.is_empty() {
        Ok(&teams[0].team_id)
    } else if teams.iter().any(|t| &t.team_id == chosen) {
        Ok(chosen)
    } else {
        Err(t!("error_team_gone", team = chosen).to_string())
    }
}

/// What an install signs with: the Apple ID chosen in Settings, or your own certificate.
#[derive(Clone)]
pub(crate) enum SignWith {
    AppleId(GsaAccount),
    Certificate(OwnCertificate),
}

/// What an install did: the app's bundle ID and the team that signed it (for an app that updates from GitHub).
#[derive(Debug, Default)]
pub(crate) struct Installed {
    pub bundle_id: Option<String>,
    pub team: Option<String>,
    pub apple_tv: bool,
    /// The device's iOS as the app went on, so an app followed from a source is judged against the iOS it has now.
    pub os_version: Option<String>,
}

/// Signs, installs or saves the app, sending each step to `steps` as its words and how far it has got (`finished`).
pub(crate) async fn run_installation(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    sign_with: Option<&SignWith>,
    mut store: Option<&mut AccountStore>,
    steps: &Sender<(String, i32)>,
) -> Result<Installed, String> {
    let step = |key: &str, done: i32| {
        let _ = steps.send((t!(key).to_string(), done));
    };
    step("progress_preparing", 10);
    // Room for all this install writes, before anything is asked of Apple or the device.
    let kept = match list_step(options, matches!(sign_with, Some(SignWith::Certificate(_)))) {
        ListStep::Keep => {
            let work = sidelight_utils::work_dir();
            sidelight_utils::room_to_copy(&work, &get_data_path(), package.unpacked_bytes())
        }
        _ => 0,
    };
    let saving = options.install_mode == SignerInstallMode::Export;
    sidelight_utils::ensure_room(&[
        (&sidelight_utils::work_dir(), package.bytes_to_write(saving)),
        (&get_data_path(), kept),
    ])
    .map_err(|e| package_error(&e))?;

    // A device paired by a code is reached now, so its tunnel is opened in this install's own runtime, where it lasts.
    let reached = match device {
        Some(device) if options.install_mode == SignerInstallMode::Install => {
            let reached = reach_once_awake(device, || {
                let waiting = t!("progress_waking", phone = device.shown_name());
                let _ = steps.send((waiting.to_string(), 10));
            })
            .await;
            Some(reached.map_err(|e| {
                match e == t!("device_view_no_answer") {
                    true => t!(
                        "device_view_unreadable",
                        device = device.shown_name(),
                        error = e
                    )
                    .to_string(),
                    false => e,
                }
            })?)
        }
        _ => device.cloned(),
    };
    let device = reached.as_ref();
    // First: signing the wrong app uses up an App ID.
    if let (Some(device), false) = (device, saving) {
        right_kind(device, package)?;
    }
    // A phone on Wi-Fi is kept awake to the end: locked there, it dozes, closing every connection.
    let mut waking = Waking::start(device);

    let account = match sign_with {
        Some(SignWith::AppleId(account)) => Some(account),
        _ => None,
    };
    let certificate = match sign_with {
        Some(SignWith::Certificate(cert)) if options.mode == SignerMode::Pem => Some(cert),
        _ => None,
    };
    let (mut notes, mut until, mut team) = (Vec::new(), None, None);
    let (app, options) = match options.mode {
        SignerMode::Pem if let Some(cert) = certificate => {
            let (app, options, left, runs_out) =
                sign_with_certificate(package, device, options, cert, &mut waking, steps).await?;
            (notes, until) = (left, Some(runs_out));
            team = cert.summary.team.clone();
            (app, options)
        }
        SignerMode::Pem => {
            let account = account.ok_or_else(|| t!("error_sign_in_first").to_string())?;
            let (app, options, used) =
                sign_with_apple_id(package, device, options, account, &mut waking, steps).await?;
            team = Some(used);
            (app, options)
        }
        SignerMode::Adhoc => {
            let mut signer = Signer::new(None, options.clone());
            let app = unpacked(package, steps)?;
            step("progress_signing", 50);
            signer
                .modify_bundle(&app, &None)
                .await
                .map_err(|e| package_error(&e))?;
            sign_showing(&signer, &app, steps).await?;
            (app, signer.options)
        }
        _ => {
            let app = unpacked(package, steps)?;
            (app, options.clone())
        }
    };

    match options.install_mode {
        SignerInstallMode::Install => {
            let device = device.ok_or_else(|| t!("error_no_device").to_string())?;
            waking.ready().await?;
            notes.extend(install(&app, device, &options, steps).await?);
        }
        SignerInstallMode::Export => {
            let packing = climbing(steps, t!("progress_exporting").to_string(), 90..=94);
            let file = package
                .get_archive_showing(&app.bundle_dir(), packing)
                .map_err(|e| package_error(&e))?;
            let copying = climbing(steps, t!("progress_exporting").to_string(), 95..=99);
            let title = t!("dialog_save_package");
            if !save_as(&file, title, "package.ipa", copying).await? {
                return Err(t!("error_install_cancelled").to_string());
            }
        }
    }

    let original_id = package.get_bundle_identifier();
    if let (Some(device), Some(id)) = (
        device.filter(|_| options.install_mode == SignerInstallMode::Install),
        &original_id,
    ) {
        let (data, app) = (get_data_path(), app.bundle_dir());
        if let Err(e) = sidelight_utils::installs::remember(&data, &device.udid, id, app) {
            log::warn!("Which app was installed wasn't kept: {e}");
        }
    }

    if let (Some(cert), Some(until), Some(device), Some(store)) = (
        certificate.filter(|_| options.install_mode == SignerInstallMode::Install),
        until,
        device,
        store.as_deref_mut(),
    ) {
        if let Some(id) = app.get_bundle_identifier() {
            leave_auto_refresh(store, device, &id).await;
        }
        #[cfg(target_os = "macos")]
        if store.remind_on_phone() {
            let name = &cert.summary.name;
            crate::reminders::set_certificate_reminder(
                &cert.folder,
                name,
                device.shown_name(),
                until.into(),
            )
            .await;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (cert, until);
    }
    if let Some(id) = original_id
        .as_deref()
        .filter(|_| options.mode != SignerMode::None)
    {
        let (data, gone) = (get_data_path(), &options.removed_addons);
        let signed = app.get_bundle_identifier();
        let kept =
            sidelight_utils::addons::remember(&data, id, signed.as_deref(), gone, &package.addons);
        if let Err(e) = kept {
            log::warn!("The add-ons chosen weren't kept: {e}");
        }
    }
    match list_step(&options, certificate.is_some()) {
        ListStep::Keep => {
            step("progress_saving", 95);
            let data = get_data_path();
            keep_for_auto_refresh(&data, &app, original_id, device, account, store).await;
        }
        ListStep::Leave => {
            if let (Some(id), Some(device), Some(store)) =
                (app.get_bundle_identifier(), device, store)
            {
                leave_auto_refresh(store, device, &id).await;
            }
        }
        ListStep::Nothing => {}
    }

    let os_version = match device {
        Some(device) if options.install_mode == SignerInstallMode::Install && !device.is_mac => {
            device.os_version().await.ok()
        }
        _ => None,
    };
    finished(steps, &notes);
    Ok(Installed {
        bundle_id: app.get_bundle_identifier(),
        team,
        apple_tv: device.is_some_and(|d| d.apple_tv),
        os_version,
    })
}

/// The finished page's notes, then the last step: the page stops listening at 100, so a note sent after it is lost.
fn finished(steps: &Sender<(String, i32)>, notes: &[String]) {
    for note in notes {
        let _ = steps.send((note.clone(), crate::screen::progress::NOTE));
    }
    let _ = steps.send((t!("progress_finished").to_string(), 100));
}

/// Asks before `app` goes over `copy`, on `device`: updating it when it may be an `earlier` one, else replacing another
/// app. No ends the install. App Updates has already checked whose copy it is.
fn may_go_over(copy: &InstalledCopy, app: &str, device: &str, earlier: bool) -> bool {
    if crate::certificate_reset::is_unattended() {
        return true;
    }
    let other = copy.known_as();
    let (title, message) = match earlier {
        true => (
            t!("earlier_copy_title", other = other),
            t!(
                "earlier_copy_message",
                other = other,
                device = device,
                app = app
            ),
        ),
        false => (
            t!("replace_app_title", other = other),
            t!(
                "replace_app_message",
                other = other,
                device = device,
                app = app,
                id = copy.id
            ),
        ),
    };
    crate::certificate_reset::ask(&title, &message)
}

/// Signs with your own certificate: Apple asked whether it's revoked (an answer within 5 s, else it goes ahead), the
/// profile chosen for the device and for the copy of the app it may have. Gives the finished page's notes, and when the
/// app stops opening.
async fn sign_with_certificate(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    cert: &OwnCertificate,
    waking: &mut Waking,
    steps: &Sender<(String, i32)>,
) -> Result<(Bundle, SignerOptions, Vec<String>, std::time::SystemTime), String> {
    let step = |key: &str, done: i32| {
        let _ = steps.send((t!(key).to_string(), done));
    };
    let mut cert = cert.clone();
    let wait = std::time::Duration::from_secs(5);
    match sidelight_core::revocation::check(&cert.cert_der, wait).await {
        sidelight_core::revocation::Revocation::Unknown => {}
        answer => {
            let revoked = answer == sidelight_core::revocation::Revocation::Revoked;
            if let Err(e) = own_certificate::note_check(&cert, revoked) {
                log::warn!("Revocation answer not kept: {e}");
            }
            let at = std::time::SystemTime::now();
            cert.checked = Some(Checked { revoked, at });
        }
    }

    let app = unpacked(package, steps)?;
    let own_id = app.get_bundle_identifier().unwrap_or_default();
    let export = options.install_mode == SignerInstallMode::Export;
    let custom_id = options.custom_identifier.as_deref();
    let to = device.filter(|_| !export);
    let installed = match to {
        Some(device) => {
            waking.ready().await?;
            let copies =
                own_certificate::installed(&cert, &app, options, device, &get_data_path()).await;
            copies.map_err(|e| e.to_string())?
        }
        None => Vec::new(),
    };
    let target = Target {
        device: device.map(|d| (d.udid.as_str(), DeviceKind::of(d))),
        apple_tv_app: app.platform() == sidelight_core::developer::Platform::Tvos,
        own_id: &own_id,
        custom_id,
        export,
        installed: &installed,
    };
    let device_name = device
        .map(|d| d.shown_name().to_string())
        .unwrap_or_default();
    let name = options.custom_name.clone().or_else(|| package.get_name());
    let name = name.unwrap_or_default();
    let now = std::time::SystemTime::now();
    let ask = |copy: &InstalledCopy, earlier: bool| may_go_over(copy, &name, &device_name, earlier);
    let choice = own_certificate::settle(&cert, &target, now, ask)
        .map_err(|refusal| refusal_words(&refusal, &device_name).0)?;

    step("progress_signing", 50);
    let mut options = options.clone();
    options.custom_identifier = Some(choice.app_id.clone());
    let identity = cert.identity().await.map_err(|e| e.to_string())?;
    let mut signer = Signer::new(Some(identity), options);
    signer
        .modify_bundle(&app, &cert.summary.team)
        .await
        .map_err(|e| package_error(&e))?;
    signer
        .use_own_profiles(&app, &choice)
        .map_err(|e| e.to_string())?;
    if let (Some(device), Some(team)) = (to, &cert.summary.team) {
        let kept = signer.keep_installed_keychain(&app, device, team).await;
        kept.map_err(|e| e.to_string())?;
    }
    sign_showing(&signer, &app, steps).await?;

    let mut notes = Vec::new();
    // In-house apps open only once the person trusts their developer (iPhone and iPad; the Apple TV's path differs).
    let phone = device.filter(|d| DeviceKind::of(d) == DeviceKind::PhoneOrTablet && !export);
    if let Some(phone) = phone.filter(|_| choice.profile.all_devices()) {
        let developer = &cert.summary.name;
        notes.push(
            t!(
                "certificate_trust",
                device = phone.shown_name(),
                developer = developer
            )
            .to_string(),
        );
    }
    Ok((app, signer.options, notes, choice.until))
}

/// The starting choices for `package`: those for its kind of app, and the add-ons left out when it was last installed.
pub(crate) fn start_options(package: &Package) -> SignerOptions {
    let mut options = SignerOptions::default();
    package.load_into_signer_options(&mut options);
    if let Some(id) = package.get_bundle_identifier() {
        options.removed_addons = sidelight_utils::addons::remembered(&get_data_path(), &id);
    }
    options
}

/// A date in the app's language, with its year.
pub(crate) fn long_date(at: std::time::SystemTime) -> String {
    crate::screen::remote::date_with_year(at.into(), &rust_i18n::locale())
}

/// What a refusal says, and what to do about it.
pub(crate) fn refusal_words(refusal: &Refusal, device: &str) -> (String, String) {
    let (line, help) = match refusal {
        Refusal::Revoked => (t!("sign_with_revoked"), t!("sign_with_revoked_help")),
        Refusal::CertificateRanOut(at) => (
            t!("sign_with_ran_out", date = long_date(*at)),
            t!("sign_with_ran_out_help"),
        ),
        Refusal::ProfilesRanOut(at) => (
            t!("sign_with_profiles_ran_out", date = long_date(*at)),
            t!("sign_with_ran_out_help"),
        ),
        Refusal::NoProfileFor(DeviceKind::AppleTv) => (
            t!("sign_with_no_tv_profile"),
            t!("sign_with_no_tv_profile_help"),
        ),
        Refusal::NoProfileFor(_) => (
            t!("sign_with_no_ios_profile"),
            t!("sign_with_no_ios_profile_help"),
        ),
        Refusal::NotListed => (
            t!("sign_with_not_listed", device = device),
            t!("sign_with_not_listed_help"),
        ),
        Refusal::SignedOtherwise => (t!("progress_signed_otherwise"), "".into()),
        Refusal::Cancelled => (t!("error_install_cancelled"), "".into()),
    };
    (line.to_string(), help.to_string())
}

/// Takes the app signed as `bundle_id` off the device's Auto Refresh list, with its kept copy and reminder: after an
/// install with your own certificate, so Auto Refresh never signs over it with the Apple ID, and after one with Auto
/// Refresh switched off that replaced it, as its kept copy is now the old version ("versions differ"). An app
/// installed beside it as a second copy has another ID and leaves it listed.
async fn leave_auto_refresh(store: &mut AccountStore, device: &Device, bundle_id: &str) {
    let ours = |a: &RefreshApp| a.bundle_id.as_deref() == Some(bundle_id);
    // As saved now, so a switch turned in Settings during the install stays as it was set.
    let gone = store.change_saved(|saved| crate::refresh::take_off(saved, &device.udid, ours));
    let gone = match gone {
        Ok(mut gone) => gone.pop(),
        Err(e) => return crate::screen::not_saved(&e),
    };
    let Some(gone) = gone else {
        return;
    };
    #[cfg(target_os = "macos")]
    crate::reminders::remove_reminders(device.shown_name(), std::slice::from_ref(&gone)).await;
    if gone.path.starts_with(get_data_path().join("refresh_store")) {
        remove_copy(gone.path).await;
    }
}

/// Why `package` can't go on this kind of device.
fn right_kind(device: &Device, package: &Package) -> Result<(), String> {
    match device.refuses(package) {
        Some(why) => Err(t!(why, device = device.shown_name()).to_string()),
        None => Ok(()),
    }
}

/// `device` ready to install to: one paired by a code is reached over the network first (`by_code.rs`).
pub(crate) async fn reach_by_code(device: &Device) -> Result<Device, String> {
    let ready = sidelight_utils::by_code::ready(&get_data_path(), device).await;
    ready.map_err(|e| why_not_reached(device, e))
}

/// The same for an install or a refresh, which waits for a locked phone to wake, telling `asleep` once if it must.
pub(crate) async fn reach_once_awake(device: &Device, asleep: impl Fn()) -> Result<Device, String> {
    let ready = sidelight_utils::by_code::ready_once_awake(&get_data_path(), device, asleep).await;
    ready.map_err(|e| why_not_reached(device, e))
}

fn why_not_reached(device: &Device, e: sidelight_utils::Error) -> String {
    log::warn!("{} not reached: {e}", device.shown_name());
    let kept = crate::remote::setup::pairing_path(&device.udid).exists();
    let refused = matches!(e, sidelight_utils::Error::PairingRefused);
    not_reached(device, refused || !kept)
}

/// Why `device` wasn't reached, in the words for its kind.
fn not_reached(device: &Device, needs_code: bool) -> String {
    let name = device.shown_name();
    match device.phone_by_code() {
        true if needs_code => t!("remote_needs_code_notice_phone", phone = name),
        false if !device.silent() => t!("error_apple_tv_away", tv = name),
        _ => t!("device_view_no_answer"),
    }
    .into()
}

/// Signs with the Apple ID's certificate: the device registered with the team, the app's IDs and profiles made.
async fn sign_with_apple_id(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    account: &GsaAccount,
    waking: &mut Waking,
    steps: &Sender<(String, i32)>,
) -> Result<(Bundle, SignerOptions, String), String> {
    let step = |words: String, done: i32| {
        let _ = steps.send((words, done));
    };
    step(t!("progress_account").to_string(), 20);
    let session = signed_in(account.email()).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;

    // A question shows over the window, and its words on the progress page meanwhile.
    let show = |words: String| step(words, 20);
    let (data, settings) = (get_data_path(), crate::remote::store_path());
    let mut asked = Asked::new(&settings, account.email());
    asked.show = Some(&show);
    let identity =
        CertificateIdentity::new_with_session(&session, data, None, team, false, &mut asked).await;
    let identity = identity.map_err(|e| match asked.cancelled {
        true => t!("error_install_cancelled").to_string(),
        false => e.to_string(),
    })?;

    step(t!("progress_device").to_string(), 30);
    if let Some(device) = device {
        session
            .qh_ensure_device(team, device.shown_name(), &device.udid, device.platform())
            .await
            .map_err(|e| e.to_string())?;
    }

    let mut signer = Signer::new(Some(identity), options.clone());
    let app = unpacked(package, steps)?;

    step(t!("progress_signing").to_string(), 50);
    if let Some(device) = device {
        waking.ready().await?;
        let followed = signer.follow_installed(&app, device, team).await;
        needed(followed, options)?;
        if options.install_mode == SignerInstallMode::Install {
            let other = installs::another(&get_data_path(), device, &app, options).await;
            let name = options.custom_name.clone().or_else(|| app.get_name());
            if let Some(copy) = other.map_err(|e| e.to_string())?
                && !may_go_over(&copy, &name.unwrap_or_default(), device.shown_name(), false)
            {
                return Err(t!("error_install_cancelled").to_string());
            }
        }
    }
    signer
        .modify_bundle(&app, &Some(team.clone()))
        .await
        .map_err(|e| package_error(&e))?;
    // Installed before from another Apple ID: its keychain group is kept, if the person agrees (asks the device).
    if let Some(device) = device
        && let Some(other) = needed(
            signer.keep_installed_keychain(&app, device, team).await,
            options,
        )?
    {
        let question = t!(
            "other_id_message",
            device = device.shown_name(),
            team = other
        );
        if !crate::certificate_reset::ask(&t!("other_id_title"), &question) {
            return Err(t!("error_install_cancelled").to_string());
        }
    }
    signer
        .register_bundle(&app, &session, team, false)
        .await
        .map_err(|e| e.to_string())?;
    sign_showing(&signer, &app, steps).await?;
    Ok((app, signer.options, team.clone()))
}

/// The device's `answer`, which an install can't go on without; an app saved as a file can.
fn needed<T: Default>(
    answer: Result<T, sidelight_utils::Error>,
    options: &SignerOptions,
) -> Result<T, String> {
    match answer {
        Err(e) if options.install_mode == SignerInstallMode::Export => {
            log::warn!("Saved without knowing the device's copy: {e}");
            Ok(T::default())
        }
        answer => answer.map_err(|e| e.to_string()),
    }
}

/// Unpacks `package`, Unpacking's bar climbing from 40 to 49 as it goes: a big app takes a while.
fn unpacked(package: &Package, steps: &Sender<(String, i32)>) -> Result<Bundle, String> {
    let unpacking = climbing(steps, t!("progress_extracting").to_string(), 40..=49);
    package
        .get_package_bundle_showing(unpacking)
        .map_err(|e| package_error(&e))
}

/// A step's report of its share done (0 to 1): the bar climbs through `bar` under `words`, sent only as its number
/// changes.
fn climbing(
    steps: &Sender<(String, i32)>,
    words: String,
    bar: RangeInclusive<i32>,
) -> impl FnMut(f32) + use<> {
    let (steps, mut at) = (steps.clone(), -1);
    move |share| {
        let across = (bar.end() - bar.start()) as f32;
        let now = bar.start() + (share.clamp(0.0, 1.0) * across) as i32;
        if now != at {
            at = now;
            let _ = steps.send((words.clone(), now));
        }
    }
}

/// Signs `app`, Signing's bar climbing from 50 to 69 as the signer reads its files: a big app takes minutes.
async fn sign_showing(
    signer: &Signer,
    app: &Bundle,
    steps: &Sender<(String, i32)>,
) -> Result<(), String> {
    use std::sync::{Arc, atomic::AtomicU64, atomic::Ordering::Relaxed};
    // Every file is read twice, once for each of the two lists of files a signature seals.
    let total = (2 * sidelight_utils::folder_bytes(app.bundle_dir())).max(1);
    // Only this signing's reads: it runs on this thread, never pausing, while an Auto Refresh may sign on another.
    let read = Arc::new(AtomicU64::new(0));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (ending, counted, steps, words) = (
        done.clone(),
        read.clone(),
        steps.clone(),
        t!("progress_signing").to_string(),
    );
    // The signer works without pausing, so the bar is moved from a thread of its own.
    let bar = std::thread::spawn(move || {
        let mut shown = 0;
        while !ending.load(Relaxed) {
            let now = 50 + (19 * counted.load(Relaxed) / total).min(19) as i32;
            if now != shown {
                shown = now;
                let _ = steps.send((words.clone(), now));
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    });
    sidelight_core::count_digested_bytes(Some(read));
    let signed = signer.sign_bundle(app).await;
    sidelight_core::count_digested_bytes(None);
    done.store(true, Relaxed);
    let _ = bar.join();
    signed.map_err(|e| e.to_string())
}

/// Puts the signed app on the device: a phone gets what changed since it was last sent, then a new SideStore its
/// settings and an app that takes one its pairing file (a note for each that didn't go in); the Mac installs it as its
/// own app.
async fn install(
    app: &Bundle,
    device: &Device,
    options: &SignerOptions,
    steps: &Sender<(String, i32)>,
) -> Result<Vec<String>, String> {
    let installing = t!("progress_installing_step").to_string();
    if device.is_mac {
        let _ = steps.send((installing, 90));
        return sidelight_utils::install_app_mac(&app.bundle_dir())
            .await
            .map(|()| Vec::new())
            .map_err(|e| e.to_string());
    }

    let sending = t!("progress_sending").to_string();
    let _ = steps.send((sending.clone(), 70));
    let sent = steps.clone();
    let highest = std::sync::Arc::new(AtomicI32::new(0));
    let taken = move |percent: i32| {
        let shown = on_bar(&highest, percent);
        let words = if shown < 82 { &sending } else { &installing };
        let _ = sent.send((words.clone(), shown));
        Box::pin(async {})
    };
    let id = options.custom_identifier.as_deref().unwrap_or_default();
    let sets_up = options.app.sidestore_settings_path(id).is_some();
    let new = sets_up && matches!(device.installed_version(id).await, Ok(None));
    let records = crate::defaults::get_update_records_path();
    device
        .install_app_update(&app.bundle_dir(), &records, true, None, taken)
        .await
        .map_err(|e| format!("Install error: {e}"))?;

    let mut notes = Vec::new();
    if let Some(id) = &options.custom_identifier {
        if let Err(e) = device.set_up_sidestore(id, options.app).await {
            log::warn!("SideStore's settings didn't go into {id}: {e}");
            // One already there was set up by hand (its settings can't be reached with some certificates).
            notes.extend(new.then(|| t!("sidestore_step_vpn").to_string()));
        }
        if options.app.supports_pairing_file() {
            let sent = crate::remote::setup::send_pairing_file(device, id.clone(), options.app);
            notes.extend(sent.await);
        }
    }
    Ok(notes)
}

/// The bar, 70 to 94, for how much of the app the device has taken: never back, as a failed update resends from 0.
fn on_bar(highest: &AtomicI32, percent: i32) -> i32 {
    let most = highest.fetch_max(percent, Ordering::Relaxed).max(percent);
    70 + most * 24 / 100
}

/// Looks at how an install to a device goes, and the looks in a row with no step from it before it's given up as
/// stuck: a big app takes hours, but says how far it is.
pub(crate) const STEP_LOOK: Duration = Duration::from_secs(30);
const STILL_LOOKS: u32 = 30;

/// `work`'s answer, or that it's stuck: a device that goes silent would hold its apps, and every other install, for
/// ever. `hear` is told each step as it comes, on a thread, as signing never pauses; none once it's given up.
pub(crate) async fn unless_stuck<T>(
    work: impl AsyncFnOnce(Sender<(String, i32)>) -> Result<T, String>,
    hear: impl Fn((String, i32)) + Send + 'static,
    look: Duration,
) -> Result<T, String> {
    let (steps, said) = channel();
    let (stepped, moving) = channel();
    let telling = std::thread::spawn(move || {
        for step in said {
            if stepped.send(()).is_err() {
                return;
            }
            hear(step);
        }
    });
    let mut work = std::pin::pin!(async {
        let done = work(steps).await;
        let _ = telling.join(); // every step told before the answer
        done
    });
    let mut still = 0;
    while still < STILL_LOOKS {
        if let Ok(done) = tokio::time::timeout(look, &mut work).await {
            return done;
        }
        still = if moving.try_iter().count() > 0 {
            0
        } else {
            still + 1
        };
    }
    Err(t!("reason_install_stuck").into())
}

/// What an install does to the device's Auto Refresh list.
#[derive(Debug, PartialEq)]
enum ListStep {
    Keep,
    Leave,
    Nothing,
}

/// Only an install onto a device, signed with an Apple ID, changes its list here: a saved file isn't on the device,
/// and an install with your own certificate has taken the app off already.
fn list_step(options: &SignerOptions, certificate: bool) -> ListStep {
    match (options.mode, options.install_mode, options.refresh) {
        _ if certificate => ListStep::Nothing,
        (SignerMode::Pem, SignerInstallMode::Install, true) => ListStep::Keep,
        (SignerMode::Pem, SignerInstallMode::Install, false) => ListStep::Leave,
        _ => ListStep::Nothing,
    }
}

/// Keeps a copy of the signed app in the data folder's `refresh_store`, and the app on the device's list for Auto
/// Refresh, renewed from then on by the Apple ID and team that signed it. A copy kept for an earlier install of the same
/// app goes. The app is on the device by now, so a failure here is said and the install stays finished.
async fn keep_for_auto_refresh(
    data: &Path,
    app: &Bundle,
    original_id: Option<String>,
    device: Option<&Device>,
    account: Option<&GsaAccount>,
    store: Option<&mut AccountStore>,
) {
    let (Some(device), Some(account), Some(store)) = (device, account, store) else {
        return;
    };
    let scheduled_refresh = match crate::refresh::refresh_time(&app.bundle_dir()) {
        Ok(at) => at,
        Err(e) => return log::warn!("Not kept for Auto Refresh: {e}"),
    };
    let kept_apps = data.join("refresh_store");
    let copy = kept_apps.join(unique_name(&app.bundle_dir()));
    let copied = match tokio::fs::create_dir_all(&kept_apps).await {
        Ok(()) => {
            let new = sidelight_utils::Unfinished::at(&copy);
            let copied = sidelight_utils::copy_dir_recursively(&app.bundle_dir(), &copy).await;
            copied.map(|()| new.whole())
        }
        Err(e) => Err(e.into()),
    };
    if let Err(e) = copied {
        let error = package_error(&e);
        return crate::remote::notice(&t!("notice_not_saved", error = error));
    }
    let kept = RefreshApp {
        name: app.get_name(),
        bundle_id: app.get_bundle_identifier(),
        path: copy.clone(),
        scheduled_refresh,
        resign_owed: false,
        original_bundle_id: original_id,
        account: Some(account.email().clone()),
        team: RefreshApp::team_of(app.bundle_dir()),
    };
    // As saved now, so a switch turned in Settings during the install stays as it was set.
    let earlier = store.change_saved(|saved| {
        let listed = saved.get_refresh_device(&device.udid).cloned();
        let mut phone = listed.unwrap_or_else(|| RefreshDevice {
            udid: device.udid.clone(),
            name: device.name.clone(),
            account: account.email().clone(),
            apps: Vec::new(),
            is_mac: device.is_mac,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        });
        crate::remote::note_kind(&mut phone, device);
        let same = |a: &&mut RefreshApp| a.bundle_id == kept.bundle_id;
        let earlier = match phone.apps.iter_mut().find(same) {
            Some(same) => Some(std::mem::replace(same, kept).path),
            None => {
                phone.apps.push(kept);
                None
            }
        };
        saved.add_or_update_refresh_device_sync(phone)?;
        Ok(earlier)
    });
    let earlier = match earlier {
        Ok(earlier) => earlier,
        Err(e) => {
            remove_copy(copy).await;
            return crate::screen::not_saved(&e);
        }
    };
    crate::remote::setup::pair_in_background(device.clone());
    crate::startup::switch_on_for_auto_refresh(data);

    if let Some(earlier) = earlier.filter(|old| *old != copy && old.starts_with(&kept_apps)) {
        remove_copy(earlier).await;
    }
}

/// Removes an app's kept copy, off the async threads: it can be gigabytes.
async fn remove_copy(copy: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || sidelight_utils::remove_all(&copy)).await;
}

/// The app folder's name with a new UUID before its extension: `Game-<uuid>.app`.
fn unique_name(app: &Path) -> String {
    let name = app.file_name().unwrap().to_string_lossy();
    let uuid = uuid::Uuid::new_v4();
    match name.rsplit_once('.') {
        Some((stem, extension)) => format!("{stem}-{uuid}.{extension}"),
        None => format!("{name}-{uuid}"),
    }
}

/// Asks where to save `file` (offering its own name, else `fallback`) and copies it there; false if cancelled.
async fn save_as(
    file: &Path,
    title: impl Into<String>,
    fallback: &str,
    saved: impl FnMut(f32) + Send + 'static,
) -> Result<bool, String> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback);
    let title = title.into();
    let chosen = match picker::without_desktop(Choose::SaveAs, &title, None, Some(name)).await {
        Some(mut picked) => picked.pop(),
        None => rfd::AsyncFileDialog::new()
            .set_title(title)
            .set_file_name(name)
            .save_file()
            .await
            .map(|file| file.path().to_path_buf()),
    };
    let Some(chosen) = chosen else {
        return Ok(false);
    };
    save_to(file.to_path_buf(), chosen, saved).await
}

async fn save_to(
    file: PathBuf,
    chosen: PathBuf,
    mut saved: impl FnMut(f32) + Send + 'static,
) -> Result<bool, String> {
    let _saving = crate::busy::sending(); // Sidelight's own update waits for it
    let size = std::fs::metadata(&file).map_or(1, |m| m.len().max(1)) as f32;
    let saved = tokio::task::spawn_blocking(move || {
        sidelight_utils::save_file(&file, &chosen, |bytes| saved(bytes as f32 / size))
    });
    match saved.await.map_err(|e| e.to_string())? {
        Err(sidelight_utils::Error::Io(e)) => Err(t!("save_failed", error = e).into()),
        saved => saved.map(|()| true).map_err(|e| package_error(&e)),
    }
}

/// Settings' Export P12: the Apple ID's certificate and key as `<team>_certificate.p12` in the data folder, then
/// saved where the person chooses.
pub(crate) async fn export_certificate(account: GsaAccount) -> Result<(), String> {
    let session = signed_in(account.email()).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;
    let settings = crate::remote::store_path();
    let mut asked = Asked::new(&settings, account.email());
    let identity = CertificateIdentity::new_with_session(
        &session,
        get_data_path(),
        None,
        team,
        true,
        &mut asked,
    )
    .await;
    let identity = match identity {
        Err(_) if asked.cancelled => return Ok(()),
        identity => identity.map_err(|e| e.to_string())?,
    };
    let p12 = identity.p12_data.ok_or("Missing p12 data")?;
    let file: PathBuf = get_data_path().join(format!("{team}_certificate.p12"));
    tokio::fs::write(&file, p12)
        .await
        .map_err(|e| e.to_string())?;
    save_as(
        &file,
        t!("dialog_save_certificate"),
        "certificate.p12",
        |_| (),
    )
    .await?;
    Ok(())
}

/// The Apple ID's teams, for Settings' team menu.
pub(crate) async fn fetch_teams(
    account: &GsaAccount,
) -> Result<Vec<crate::screen::settings::Team>, String> {
    let session = signed_in(account.email()).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let teams = teams
        .teams
        .into_iter()
        .map(|team| crate::screen::settings::Team {
            name: team.name,
            id: team.team_id,
        });
    Ok(teams.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidelight_core::AtTheLimit;

    #[test]
    fn a_device_not_reached_is_said_in_its_own_words() {
        let by_code = |model: &str| {
            let (udid, name, model) = ("no-such".into(), "Den".into(), model.into());
            sidelight_utils::by_code::Paired { udid, name, model }.device()
        };
        let (phone, tv) = (by_code("iPhone18,3"), by_code("AppleTV14,1"));
        assert!(not_reached(&phone, false).starts_with("it didn't answer. Unlock it"));
        let again =
            "Add Den again (device menu, Add an iPhone or iPad…), so Sidelight can reach it.";
        assert_eq!(not_reached(&phone, true), again);
        for needs_code in [false, true] {
            assert!(not_reached(&tv, needs_code).starts_with("Den isn't answering."));
        }
    }

    #[tokio::test]
    async fn a_stuck_install_is_given_up() {
        let look = Duration::from_millis(10);
        let told = std::sync::Arc::new(AtomicI32::new(0));
        let hear = || {
            let told = told.clone();
            move |_| {
                told.fetch_add(1, Ordering::Relaxed);
            }
        };
        let step = || (String::new(), 0);
        let slow = async |steps: Sender<_>| {
            for _ in 0..STILL_LOOKS * 2 {
                let _ = steps.send(step());
                tokio::time::sleep(look).await;
            }
            Ok(())
        };
        assert_eq!(unless_stuck(slow, hear(), look).await, Ok(()));
        assert_eq!(told.swap(0, Ordering::Relaxed), STILL_LOOKS as i32 * 2);

        let mut late = None;
        let stuck = async |steps| {
            late = Some(steps);
            std::future::pending::<Result<(), String>>().await
        };
        assert!(unless_stuck(stuck, hear(), look).await.is_err());
        while late.as_ref().unwrap().send(step()).is_ok() {
            tokio::time::sleep(look).await;
        }
        assert_eq!(told.load(Ordering::Relaxed), 0, "none once it's given up");
    }

    /// Sidelight's own update and the installer wait for a file being saved: here one that gives nothing until
    /// something is written to it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_quit_that_waits_counts_a_save() {
        let _turn = crate::busy::installs_in_turn();
        let slow = std::env::temp_dir().join(format!("{}.ipa", uuid::Uuid::new_v4()));
        let made = std::process::Command::new("mkfifo").arg(&slow).status();
        assert!(made.unwrap().success());
        let saving = tokio::spawn(save_to(slow.clone(), slow.with_extension("saved"), |_| ()));
        let wait = std::time::Duration::from_millis(20);
        let mut counted = false;
        for _ in 0..100 {
            tokio::time::sleep(wait).await;
            counted |= crate::busy::sends() == 1;
            if counted {
                break;
            }
        }
        drop(std::fs::OpenOptions::new().write(true).open(&slow)); // lets the reading end
        let _ = saving.await.unwrap();
        let _ = std::fs::remove_file(slow.with_extension("saved"));
        let _ = std::fs::remove_file(slow);
        assert!(counted, "a quit wouldn't wait");
        assert_eq!(crate::busy::sends(), 0);
    }

    #[test]
    fn the_notes_go_before_the_last_step() {
        let (steps, said) = std::sync::mpsc::channel();
        finished(&steps, &["left out".into(), "no pairing file".into()]);
        drop(steps);
        let said: Vec<(String, i32)> = said.into_iter().collect();
        let note = crate::screen::progress::NOTE;
        assert_eq!(
            said[..2],
            [("left out".into(), note), ("no pairing file".into(), note)]
        );
        assert_eq!(said[2].1, 100);
        assert_eq!(said.len(), 3);
    }

    #[test]
    fn a_step_climbs_through_its_part_of_the_bar() {
        let (steps, said) = std::sync::mpsc::channel();
        let mut saving = climbing(&steps, "Saving".into(), 95..=99);
        for part in [0.0, 0.3, 0.31, 0.6, 1.0, 1.2] {
            saving(part);
        }
        drop((steps, saving));
        let said: Vec<i32> = said.into_iter().map(|(_, percent)| percent).collect();
        assert_eq!(said, [95, 96, 97, 99]);
    }

    #[test]
    fn the_bar_never_goes_back_while_the_device_takes_the_app() {
        let highest = AtomicI32::new(0);
        let shown: Vec<i32> = [0, 40, 80, 10, 50, 90, 100]
            .into_iter()
            .map(|percent| on_bar(&highest, percent))
            .collect();
        assert_eq!(shown, [70, 79, 89, 89, 89, 91, 94]);
    }

    /// Only an install onto a device, signed with an Apple ID, changes the device's Auto Refresh list: a file saved
    /// on the computer leaves it alone, Auto Refresh on or off.
    #[test]
    fn only_an_install_to_a_device_changes_the_list() {
        let options = |mode, install_mode, refresh| SignerOptions {
            mode,
            install_mode,
            refresh,
            ..Default::default()
        };
        use SignerInstallMode::{Export, Install};
        assert_eq!(
            list_step(&options(SignerMode::Pem, Install, true), false),
            ListStep::Keep
        );
        assert_eq!(
            list_step(&options(SignerMode::Pem, Install, false), false),
            ListStep::Leave
        );
        assert_eq!(
            list_step(&options(SignerMode::Pem, Export, true), false),
            ListStep::Nothing
        );
        assert_eq!(
            list_step(&options(SignerMode::Pem, Export, false), false),
            ListStep::Nothing
        );
        assert_eq!(
            list_step(&options(SignerMode::None, Install, true), false),
            ListStep::Nothing
        );
        assert_eq!(
            list_step(&options(SignerMode::Pem, Install, true), true),
            ListStep::Nothing
        ); // your own certificate has taken it off already
    }

    #[test]
    fn an_app_switched_off_comes_off_the_list_only_when_it_was_replaced() {
        let dir = std::env::temp_dir().join(format!("leave-{}", uuid::Uuid::new_v4().simple()));
        let kept = |name: &str, id: &str| {
            let path = dir.join(name);
            std::fs::create_dir_all(&path).unwrap();
            RefreshApp {
                path,
                name: None,
                bundle_id: Some(id.into()),
                scheduled_refresh: chrono::Utc::now(),
                resign_owed: false,
                ..Default::default()
            }
        };
        let (tiny, other) = (
            kept("Tiny.app", "com.example.tiny.TEAM1234AB"),
            kept("Other.app", "com.other.TEAM1234AB"),
        );
        let mut store = AccountStore::load_sync(&Some(dir.join("accounts.json"))).unwrap();
        store
            .add_or_update_refresh_device_sync(RefreshDevice {
                udid: "U".into(),
                name: "Test iPad".into(),
                account: "a@example.com".into(),
                apps: vec![tiny, other],
                is_mac: false,
                remote: Default::default(),
                apple_tv: false,
                tablet: false,
            })
            .unwrap();
        let device = Device::saved("Test iPad", "U", false, false);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let leave = |store: &mut AccountStore, signed: &str| {
            runtime.block_on(leave_auto_refresh(store, &device, signed));
        };
        let listed = |store: &AccountStore| store.get_refresh_device("U").map(|d| d.apps.len());
        leave(&mut store, "com.example.tiny.OTHERTEAM1"); // a second copy beside it
        assert_eq!(listed(&store), Some(2));
        leave(&mut store, "com.example.tiny.TEAM1234AB"); // replaced in place
        assert_eq!(listed(&store), Some(1));
        leave(&mut store, "com.other.TEAM1234AB"); // its last app: the record goes
        assert_eq!(listed(&store), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An app called `id` in `dir`, signed by `team`.
    fn signed_app(dir: &Path, id: &str, team: &str) -> Bundle {
        let app = dir.join(format!("{id}.app"));
        std::fs::create_dir_all(&app).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert("CFBundleIdentifier".into(), id.into());
        plist::Value::Dictionary(info)
            .to_file_xml(app.join("Info.plist"))
            .unwrap();
        let team = plist::Value::Array(vec![team.into()]);
        let profile = sidelight_core::test_profile(&[("TeamIdentifier", team)]);
        std::fs::write(app.join("embedded.mobileprovision"), profile).unwrap();
        Bundle::new(app).unwrap()
    }

    /// Two Apple IDs' apps on one device: each app's App ID is its own team's, which no other Apple ID can renew.
    #[test]
    fn each_app_is_renewed_with_the_apple_id_that_installed_it() {
        let (mut store, dir) = crate::phone_install::phones::tests::store(
            &["first@example.com", "second@example.com"],
            None,
            &[],
        );
        let mark = dir.join(crate::startup::AUTO_REFRESH_MARK);
        std::fs::write(mark, "").unwrap(); // leaves this computer's Launch on Startup alone
        let device = Device::saved("Test Mac", "U", true, false); // nor is a Mac ever paired
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut keep = |id: &str, team: &str, email: &str| {
            let app = signed_app(&dir, id, team);
            let account = store.get_account(email).cloned();
            let (device, account) = (Some(&device), account.as_ref());
            let keeping =
                keep_for_auto_refresh(&dir, &app, None, device, account, Some(&mut store));
            runtime.block_on(keeping);
        };
        keep("com.a.TEAMA", "TEAMA", "first@example.com");
        keep("com.b.TEAMB", "TEAMB", "second@example.com");
        let signer = |store: &AccountStore, id: &str| {
            let phone = store.get_refresh_device("U").unwrap();
            let app = phone
                .apps
                .iter()
                .find(|a| a.bundle_id.as_deref() == Some(id));
            let app = app.unwrap();
            (
                store.signer_of(phone, app).to_string(),
                app.team.clone().unwrap(),
            )
        };
        let first = ("first@example.com".to_string(), "TEAMA".to_string());
        let second = ("second@example.com".to_string(), "TEAMB".to_string());
        assert_eq!(signer(&store, "com.a.TEAMA"), first);
        assert_eq!(signer(&store, "com.b.TEAMB"), second);
        // A certificate made for an install, or for Export P12, is the team's: its other apps are signed again
        let (settings, account) = (dir.join("accounts.json"), "someone.else@example.com");
        Asked::new(&settings, account).made_new("TEAMA");
        let store = AccountStore::load_sync(&Some(settings)).unwrap();
        let owed = |id: &str| {
            let apps = &store.get_refresh_device("U").unwrap().apps;
            let app = apps.iter().find(|a| a.bundle_id.as_deref() == Some(id));
            app.unwrap().resign_owed
        };
        assert!(owed("com.a.TEAMA") && !owed("com.b.TEAMB"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The app is on the device by then: the page must not call the install failed, nor a copy nothing refreshes stay.
    #[test]
    fn settings_that_cant_be_saved_leave_the_install_finished() {
        rust_i18n::set_locale("en");
        let dir = std::env::temp_dir().join(format!("keep-{}", uuid::Uuid::new_v4().simple()));
        let app = signed_app(&dir, "com.example.tiny", "ABCDE12345");
        let file = dir.join("accounts.json");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        let account = GsaAccount::new(
            "name@example.com".into(),
            "Test".into(),
            "made-up-id".into(),
            "made-up-token".into(),
            String::new(),
        );
        let device = Device::saved("Test iPad", "U", false, false);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut keep = || {
            let (device, account) = (Some(&device), Some(&account));
            let keeping =
                keep_for_auto_refresh(&dir, &app, None, device, account, Some(&mut store));
            runtime.block_on(keeping);
            crate::notices::shown()
        };
        let _ = crate::notices::shown();
        let start = "Sidelight couldn't save its settings: ";
        std::fs::write(&file, "torn").unwrap();
        assert_eq!(keep(), [format!("{start}the settings file is damaged")]);
        let copies = std::fs::read_dir(dir.join("refresh_store")).unwrap();
        assert_eq!(copies.count(), 0, "its copy was left");
        // Nor when the copy itself can't be made
        std::fs::remove_dir(dir.join("refresh_store")).unwrap();
        std::fs::write(dir.join("refresh_store"), "in the way").unwrap();
        let said = keep();
        assert!(said.len() == 1 && said[0].starts_with(start), "{said:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn kept(id: &str) -> RefreshApp {
        RefreshApp {
            path: PathBuf::from(format!("/kept/{id}.app")),
            name: Some(id.into()),
            bundle_id: Some(id.into()),
            scheduled_refresh: chrono::Utc::now(),
            resign_owed: false,
            ..Default::default()
        }
    }

    fn store(devices: &[(&str, &[&str])]) -> AccountStore {
        let mut store = AccountStore::default();
        for (udid, apps) in devices {
            let device = RefreshDevice {
                udid: udid.to_string(),
                name: format!("Phone {udid}").into(),
                account: "someone@example.com".into(),
                apps: apps.iter().map(|id| kept(id)).collect(),
                is_mac: false,
                remote: Default::default(),
                apple_tv: false,
                tablet: false,
            };
            store.add_or_update_refresh_device_sync(device).unwrap();
        }
        store
    }

    fn off_auto_refresh(store: &mut AccountStore, udid: &str, id: &str) -> Option<RefreshApp> {
        crate::refresh::take_off(store, udid, |a| a.bundle_id.as_deref() == Some(id))
            .unwrap()
            .pop()
    }

    #[test]
    fn the_first_server_failing_is_named() {
        let down = || "Anisette error: Request Error error sending request".to_string();
        assert!(why_not(down(), true).starts_with(FIRST_SERVER_DOWN));
        assert_eq!(why_not(down(), false), down());
        let ended = "Anisette error: Anisette not provisioned!".to_string();
        assert_eq!(why_not(ended.clone(), true), ended);
    }

    #[test]
    fn off_auto_refresh_takes_app_off() {
        let mut store = store(&[("A", &["a.one", "a.two"])]);
        let gone = off_auto_refresh(&mut store, "A", "a.one").unwrap();
        assert_eq!(gone.bundle_id.as_deref(), Some("a.one"));
        let left = &store.get_refresh_device("A").unwrap().apps;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].bundle_id.as_deref(), Some("a.two"));
    }

    #[test]
    fn off_auto_refresh_removes_empty_device() {
        let mut store = store(&[("A", &["a.one"])]);
        assert!(off_auto_refresh(&mut store, "A", "a.one").is_some());
        assert!(store.get_refresh_device("A").is_none());
    }

    #[test]
    fn off_auto_refresh_leaves_others_alone() {
        let mut store = store(&[("A", &["a.one"]), ("B", &["a.one"])]);
        assert!(off_auto_refresh(&mut store, "A", "a.other").is_none());
        assert!(off_auto_refresh(&mut store, "C", "a.one").is_none());
        off_auto_refresh(&mut store, "A", "a.one");
        assert_eq!(store.get_refresh_device("B").unwrap().apps.len(), 1);
    }
}
