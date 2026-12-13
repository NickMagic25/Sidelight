//! The install page's work: the app signed (with the Apple ID's certificate, ad hoc, or not at all), then installed
//! on the device or saved as a file, and kept for Auto Refresh when that was asked for. Also the Apple ID's teams and
//! its certificate as a .p12, for Settings.
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use rust_i18n::t;
use sidelight_core::developer::DeveloperSession;
use sidelight_core::developer::qh::teams::Team;
use sidelight_core::{AnisetteConfiguration, CertificateIdentity};
use sidelight_store::{AccountStore, GsaAccount, RefreshApp, RefreshDevice};
use sidelight_utils::own_certificate::{
    self, Checked, DeviceKind, OwnCertificate, Refusal, Target,
};
use sidelight_utils::{
    Bundle, Device, Package, PlistInfoTrait, Signer, SignerInstallMode, SignerMode, SignerOptions,
};

use crate::defaults::get_data_path;

/// Signed in to Apple's developer services as `account`.
async fn signed_in(account: &GsaAccount) -> Result<DeveloperSession, String> {
    let anisette = AnisetteConfiguration::default().set_configuration_path(get_data_path());
    let adsid = account.adsid().clone();
    DeveloperSession::new(adsid, account.xcode_gs_token().clone(), anisette)
        .await
        .map_err(|e| e.to_string())
}

/// The team to sign with: the one chosen in Settings, else Apple's first.
fn team_to_use<'a>(teams: &'a [Team], chosen: &'a String) -> Result<&'a String, String> {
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

/// Signs, installs or saves the app, sending each step to `steps` as its words and how far it has got. Gives the
/// finished page's notes (add-ons left out, a step on the device before the app opens).
pub(crate) async fn run_installation(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    sign_with: Option<&SignWith>,
    mut store: Option<&mut AccountStore>,
    steps: &Sender<(String, i32)>,
) -> Result<Vec<String>, String> {
    let step = |key: &str, done: i32| {
        let _ = steps.send((t!(key).to_string(), done));
    };
    step("progress_preparing", 10);

    // An Apple TV is reached now, so its tunnel is opened in this install's own runtime, where it lasts.
    let reached = match device {
        Some(device) if options.install_mode == SignerInstallMode::Install => {
            Some(reach_apple_tv(device).await?)
        }
        _ => device.cloned(),
    };
    let device = reached.as_ref();

    let account = match sign_with {
        Some(SignWith::AppleId(account)) => Some(account),
        _ => None,
    };
    let certificate = match sign_with {
        Some(SignWith::Certificate(cert)) if options.mode == SignerMode::Pem => Some(cert),
        _ => None,
    };
    let (mut notes, mut until) = (Vec::new(), None);
    let (app, options) = match options.mode {
        SignerMode::Pem if let Some(cert) = certificate => {
            let (app, options, left, runs_out) =
                sign_with_certificate(package, device, options, cert, steps).await?;
            (notes, until) = (left, Some(runs_out));
            (app, options)
        }
        SignerMode::Pem => {
            let account = account.ok_or_else(|| t!("error_sign_in_first").to_string())?;
            sign_with_apple_id(package, device, options, account, steps).await?
        }
        SignerMode::Adhoc => {
            step("progress_extracting", 50);
            let mut signer = Signer::new(None, options.clone());
            let app = package.get_package_bundle().map_err(|e| e.to_string())?;
            step("progress_signing", 70);
            signer
                .modify_bundle(&app, &None)
                .await
                .map_err(|e| e.to_string())?;
            signer.sign_bundle(&app).await.map_err(|e| e.to_string())?;
            (app, signer.options)
        }
        _ => {
            step("progress_extracting", 50);
            let app = package.get_package_bundle().map_err(|e| e.to_string())?;
            (app, options.clone())
        }
    };

    match options.install_mode {
        SignerInstallMode::Install => {
            let device = device.ok_or_else(|| t!("error_no_device").to_string())?;
            install(&app, device, &options, steps).await?;
        }
        SignerInstallMode::Export => {
            step("progress_exporting", 90);
            let file = package
                .get_archive_based_on_path(&app.bundle_dir())
                .map_err(|e| e.to_string())?;
            save_as(&file, t!("dialog_save_package"), "package.ipa").await?;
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
                &device.name,
                until.into(),
            )
            .await;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (cert, until);
    }
    if options.refresh && options.mode == SignerMode::Pem && certificate.is_none() {
        step("progress_saving", 75);
        keep_for_auto_refresh(&app, device, account, store).await?;
    }

    step("progress_finished", 100);
    Ok(notes)
}

/// Signs with your own certificate: Apple asked whether it's revoked (an answer within 5 s, else it goes ahead), the
/// profile chosen for the device, add-ons without one left out. Gives the finished page's notes, and when the app
/// stops opening.
async fn sign_with_certificate(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    cert: &OwnCertificate,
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

    step("progress_extracting", 50);
    let app = package.get_package_bundle().map_err(|e| e.to_string())?;
    let own_id = app.get_bundle_identifier().unwrap_or_default();
    let export = options.install_mode == SignerInstallMode::Export;
    let target = Target {
        device: device.map(|d| (d.udid.as_str(), DeviceKind::of(d))),
        apple_tv_app: app.platform() == sidelight_core::developer::Platform::Tvos,
        own_id: &own_id,
        custom_id: options.custom_identifier.as_deref(),
        export,
    };
    let device_name = device.map(|d| d.name.clone()).unwrap_or_default();
    let choice = own_certificate::choose(&cert, &target, std::time::SystemTime::now())
        .map_err(|refusal| refusal_words(&refusal, &device_name).0)?;

    step("progress_signing", 70);
    let mut options = options.clone();
    options.custom_identifier = Some(choice.app_id.clone());
    let identity = cert.identity().await.map_err(|e| e.to_string())?;
    let mut signer = Signer::new(Some(identity), options);
    signer
        .modify_bundle(&app, &cert.summary.team)
        .await
        .map_err(|e| e.to_string())?;
    let left = signer
        .use_own_profiles(&app, &choice)
        .map_err(|e| e.to_string())?;
    signer.sign_bundle(&app).await.map_err(|e| e.to_string())?;

    let mut notes = Vec::new();
    if !left.is_empty() {
        notes.push(t!("certificate_left_out", names = left.join(", ")).to_string());
    }
    // In-house apps open only once the person trusts their developer (iPhone and iPad; the Apple TV's path differs).
    let phone = device.filter(|d| DeviceKind::of(d) == DeviceKind::PhoneOrTablet && !export);
    if let Some(phone) = phone.filter(|_| choice.profile.all_devices()) {
        let developer = &cert.summary.name;
        notes.push(
            t!(
                "certificate_trust",
                device = phone.name,
                developer = developer
            )
            .to_string(),
        );
    }
    Ok((app, signer.options, notes, choice.until))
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
        Refusal::OtherApps(app) => (
            t!("sign_with_other_apps"),
            t!("sign_with_other_apps_help", app = app),
        ),
    };
    (line.to_string(), help.to_string())
}

/// Takes the app off the device's Auto Refresh list, with its kept copy and reminder, so Auto Refresh never signs it
/// again with the Apple ID over an install made with your own certificate.
async fn leave_auto_refresh(store: &mut AccountStore, device: &Device, bundle_id: &str) {
    // As saved now, so a switch turned in Settings during the install stays as it was set.
    if let Ok(saved) = AccountStore::load_sync(&store.path()) {
        *store = saved;
    }
    let Some(gone) = off_auto_refresh(store, &device.udid, bundle_id) else {
        return;
    };
    #[cfg(target_os = "macos")]
    crate::reminders::remove_reminders(&device.name, std::slice::from_ref(&gone)).await;
    if gone.path.starts_with(get_data_path().join("refresh_store")) {
        tokio::fs::remove_dir_all(&gone.path).await.ok();
    }
}

/// The app `bundle_id` taken off device `udid`'s Auto Refresh list (and the device with it when none are left).
fn off_auto_refresh(store: &mut AccountStore, udid: &str, bundle_id: &str) -> Option<RefreshApp> {
    let mut phone = store.get_refresh_device(udid).cloned()?;
    let at = phone
        .apps
        .iter()
        .position(|a| a.bundle_id.as_deref() == Some(bundle_id))?;
    let gone = phone.apps.remove(at);
    let saved = match phone.apps.is_empty() {
        true => store.remove_refresh_device_sync(udid),
        false => store.add_or_update_refresh_device_sync(phone),
    };
    if let Err(e) = saved {
        log::error!("Auto Refresh list not saved: {e}");
    }
    Some(gone)
}

/// `device` ready to install to: an Apple TV is reached over the network first (`apple_tv.rs`).
pub(crate) async fn reach_apple_tv(device: &Device) -> Result<Device, String> {
    sidelight_utils::apple_tv::ready(&get_data_path(), device)
        .await
        .map_err(|e| {
            log::warn!("{} not reached: {e}", device.name);
            t!("error_apple_tv_away", tv = device.name).to_string()
        })
}

/// Signs with the Apple ID's certificate: the device registered with the team, the app's IDs and profiles made.
async fn sign_with_apple_id(
    package: &Package,
    device: Option<&Device>,
    options: &SignerOptions,
    account: &GsaAccount,
    steps: &Sender<(String, i32)>,
) -> Result<(Bundle, SignerOptions), String> {
    let step = |words: String, done: i32| {
        let _ = steps.send((words, done));
    };
    step(t!("progress_account").to_string(), 20);
    let session = signed_in(account).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;

    // A question shows over the window, and its words on the progress page meanwhile.
    let show = |words: String| step(words, 20);
    let mut asked = crate::certificate_reset::Asked::showing(&show);
    let data = get_data_path();
    let identity =
        CertificateIdentity::new_with_session(&session, data, None, team, false, &mut asked).await;
    let identity = identity.map_err(|e| match asked.cancelled {
        true => t!("error_install_cancelled").to_string(),
        false => e.to_string(),
    })?;

    step(t!("progress_device").to_string(), 30);
    if let Some(device) = device {
        session
            .qh_ensure_device(team, &device.name, &device.udid, device.platform())
            .await
            .map_err(|e| e.to_string())?;
    }

    step(t!("progress_extracting").to_string(), 50);
    let mut signer = Signer::new(Some(identity), options.clone());
    let app = package.get_package_bundle().map_err(|e| e.to_string())?;

    step(t!("progress_signing").to_string(), 70);
    signer
        .modify_bundle(&app, &Some(team.clone()))
        .await
        .map_err(|e| e.to_string())?;
    // Installed before from another Apple ID: its keychain group is kept, if the person agrees.
    if let Some(device) = device
        && let Some(other) = signer.keep_installed_keychain(&app, device, team).await
    {
        let question = t!("other_id_message", device = device.name, team = other);
        if !crate::certificate_reset::ask(&t!("other_id_title"), &question) {
            return Err(t!("error_install_cancelled").to_string());
        }
    }
    signer
        .register_bundle(&app, &session, team, false)
        .await
        .map_err(|e| e.to_string())?;
    signer.sign_bundle(&app).await.map_err(|e| e.to_string())?;
    Ok((app, signer.options))
}

/// Puts the signed app on the device: a phone or tablet gets only what changed since this computer last sent it
/// (all of it the first time), and a pairing file when the app takes one; the Mac installs it as its own app.
async fn install(
    app: &Bundle,
    device: &Device,
    options: &SignerOptions,
    steps: &Sender<(String, i32)>,
) -> Result<(), String> {
    let installing = t!("progress_installing_step").to_string();
    if device.is_mac {
        let _ = steps.send((installing, 90));
        return sidelight_utils::install_app_mac(&app.bundle_dir())
            .await
            .map_err(|e| e.to_string());
    }

    let _ = steps.send((t!("progress_sending").to_string(), 70));
    let sent = steps.clone();
    // How much the device has taken, out of 100: the bar's last fifth.
    let taken = move |percent: i32| {
        let _ = sent.send((installing.clone(), 70 + percent / 5));
        Box::pin(async {})
    };
    let records = crate::defaults::get_update_records_path();
    device
        .install_app_update(&app.bundle_dir(), &records, true, None, taken)
        .await
        .map_err(|e| format!("Install error: {e}"))?;

    if options.app.supports_pairing_file()
        && let (Some(bundle_id), Some(place)) =
            (&options.custom_identifier, options.app.pairing_file_path())
    {
        crate::remote::setup::send_pairing_file(device, bundle_id.clone(), place.to_string()).await;
    }
    Ok(())
}

/// Keeps a copy of the signed app in the data folder's `refresh_store`, and the app on the device's list for Auto
/// Refresh. A copy kept for an earlier install of the same app goes.
async fn keep_for_auto_refresh(
    app: &Bundle,
    device: Option<&Device>,
    account: Option<&GsaAccount>,
    store: Option<&mut AccountStore>,
) -> Result<(), String> {
    let kept_apps = get_data_path().join("refresh_store");
    tokio::fs::create_dir_all(&kept_apps)
        .await
        .map_err(|e| e.to_string())?;
    let copy = kept_apps.join(unique_name(&app.bundle_dir()));
    sidelight_utils::copy_dir_recursively(&app.bundle_dir(), &copy)
        .await
        .map_err(|e| e.to_string())?;

    let (Some(device), Some(account), Some(store)) = (device, account, store) else {
        return Ok(());
    };
    // As saved now, so a switch turned in Settings during the install stays as it was set.
    if let Ok(saved) = AccountStore::load_sync(&store.path()) {
        *store = saved;
    }
    let Ok(scheduled_refresh) = crate::refresh::refresh_time(&copy) else {
        return Ok(());
    };
    let kept = RefreshApp {
        name: app.get_name(),
        bundle_id: app.get_bundle_identifier(),
        path: copy.clone(),
        scheduled_refresh,
        resign_owed: false,
    };
    let mut phone = store
        .get_refresh_device(&device.udid)
        .cloned()
        .unwrap_or_else(|| RefreshDevice {
            udid: device.udid.clone(),
            name: device.name.clone(),
            account: account.email().clone(),
            apps: Vec::new(),
            is_mac: device.is_mac,
            remote: Default::default(),
            apple_tv: device.apple_tv,
        });
    // Apple's block on the phone's Apple ID: its apps can only be renewed with the one that just installed here.
    if phone.account != *account.email() && store.signing_blocked(&phone.account) {
        phone.account = account.email().clone();
    }
    let earlier = match phone
        .apps
        .iter_mut()
        .find(|a| a.bundle_id == kept.bundle_id)
    {
        Some(same) => Some(std::mem::replace(same, kept).path),
        None => {
            phone.apps.push(kept);
            None
        }
    };
    store
        .add_or_update_refresh_device_sync(phone)
        .map_err(|e| e.to_string())?;
    crate::remote::setup::pair_in_background(device.clone());
    crate::startup::switch_on_for_auto_refresh(&get_data_path());

    if let Some(earlier) = earlier.filter(|old| *old != copy && old.starts_with(&kept_apps)) {
        tokio::fs::remove_dir_all(earlier).await.ok();
    }
    Ok(())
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

/// Asks where to save `file` (offering its own name, else `fallback`) and copies it there; nothing if cancelled.
async fn save_as(file: &Path, title: impl Into<String>, fallback: &str) -> Result<(), String> {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback);
    let chosen = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(name)
        .save_file()
        .await;
    if let Some(chosen) = chosen {
        tokio::fs::copy(file, chosen.path())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Settings' Export P12: the Apple ID's certificate and key as `<team>_certificate.p12` in the data folder, then
/// saved where the person chooses.
pub(crate) async fn export_certificate(account: GsaAccount) -> Result<(), String> {
    let session = signed_in(&account).await?;
    let teams = session.qh_list_teams().await.map_err(|e| e.to_string())?;
    let team = team_to_use(&teams.teams, account.team_id())?;
    let mut asked = crate::certificate_reset::Asked::default();
    let identity = CertificateIdentity::new_with_session(
        &session,
        get_data_path(),
        None,
        team,
        true,
        &mut asked,
    )
    .await
    .map_err(|e| e.to_string())?;
    let p12 = identity.p12_data.ok_or("Missing p12 data")?;
    let file: PathBuf = get_data_path().join(format!("{team}_certificate.p12"));
    tokio::fs::write(&file, p12)
        .await
        .map_err(|e| e.to_string())?;
    save_as(&file, t!("dialog_save_certificate"), "certificate.p12").await
}

/// The Apple ID's teams, for Settings' team menu.
pub(crate) async fn fetch_teams(
    account: &GsaAccount,
) -> Result<Vec<crate::screen::settings::Team>, String> {
    let session = signed_in(account).await?;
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

    fn kept(id: &str) -> RefreshApp {
        RefreshApp {
            path: PathBuf::from(format!("/kept/{id}.app")),
            name: Some(id.into()),
            bundle_id: Some(id.into()),
            scheduled_refresh: chrono::Utc::now(),
            resign_owed: false,
        }
    }

    fn store(devices: &[(&str, &[&str])]) -> AccountStore {
        let mut store = AccountStore::default();
        for (udid, apps) in devices {
            let device = RefreshDevice {
                udid: udid.to_string(),
                name: format!("Phone {udid}"),
                account: "someone@example.com".into(),
                apps: apps.iter().map(|id| kept(id)).collect(),
                is_mac: false,
                remote: Default::default(),
                apple_tv: false,
            };
            store.add_or_update_refresh_device_sync(device).unwrap();
        }
        store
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
