//! `sidelight-cli sign`: signs an app (a .app folder in place, or an .ipa) ad hoc, with PEM files, with your own .p12
//! and its profiles, or through the saved Apple ID, and can install it on a device or this Mac.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow};
use clap::Args;
use dialoguer::{Confirm, Password, Select};
use rust_i18n::t;
use sidelight_core::developer::qh::certs::Cert;
use sidelight_core::revocation::{self, Revocation};
use sidelight_core::{AtTheLimit, CertificateIdentity, MobileProvision};
use sidelight_store::AccountStore;
use sidelight_utils::own_certificate::{self, DeviceKind, ImportRefusal, Refusal, Target};
use sidelight_utils::{
    Bundle, Device, InstalledCopy, Package, PlistInfoTrait, Signer, SignerMode, SignerOptions,
    addons, installs, make_ours,
};
use zeroize::Zeroizing;

use super::device::{ThisMac, pick_device};
use super::{accounts_file, data_folder, pick_team, signed_in};

#[derive(Args)]
#[command(arg_required_else_help = true)]
pub struct SignArgs {
    /// Path to the app bundle or package to sign (.app or .ipa)
    #[arg(long, short, value_name = "PACKAGE")]
    package: PathBuf,
    /// PEM files for certificate and private key
    #[arg(long = "pem", value_name = "PEM", num_args = 1..)]
    pem_files: Option<Vec<PathBuf>>,
    /// Use Apple ID credentials for signing
    #[arg(long = "apple-id")]
    pub(crate) apple_id: bool,
    /// Your own certificate (.p12); its password is asked for in the terminal
    #[arg(long = "p12", value_name = "P12", conflicts_with_all = ["pem_files", "apple_id"])]
    p12: Option<PathBuf>,
    /// Provisioning profiles: with --pem the first is embedded; with --p12 the one that fits each part
    #[arg(long = "provision", value_name = "PROVISION", num_args = 1..)]
    provisioning_files: Option<Vec<PathBuf>>,
    /// Custom bundle identifier to set
    #[arg(long = "custom-identifier", value_name = "BUNDLE_ID")]
    bundle_identifier: Option<String>,
    /// Custom bundle name to set
    #[arg(long = "custom-name", value_name = "NAME")]
    name: Option<String>,
    /// Custom bundle version to set
    #[arg(long = "custom-version", value_name = "VERSION")]
    version: Option<String>,
    /// Tweaks to put in the app (.deb, .dylib, .framework, .bundle or .appex)
    #[arg(long, short, num_args = 1..)]
    tweaks: Option<Vec<PathBuf>>,
    /// Leave an add-on out of the install: an extension in the app's PlugIns, such as Widget or Widget.appex, or an App
    /// Clip, such as AppClips/Name.app
    #[arg(long = "remove-addon", value_name = "NAME")]
    remove_addons: Vec<String>,
    /// Leave every add-on out of the install (saves an App ID each on a free Apple ID)
    #[arg(long)]
    remove_all_addons: bool,
    /// Leave the app's Apple Watch app out of the install
    #[arg(long)]
    remove_watch_app: bool,
    /// Register device and install after signing
    #[arg(long)]
    register_and_install: bool,
    /// Send only what changed since the last install to this device
    #[arg(long, requires = "register_and_install")]
    update: bool,
    /// Device UDID to register and install to (will prompt if not provided)
    #[arg(long, value_name = "UDID")]
    udid: Option<String>,
    /// At Apple's limit on certificates, with every one made by another tool, revoke this one (its serial number)
    #[arg(long, value_name = "SERIAL", requires = "apple_id")]
    revoke_certificate: Option<String>,
    /// Output path for signed .ipa (only for .ipa input)
    #[arg(long, short, value_name = "OUTPUT")]
    output: Option<PathBuf>,
    #[command(flatten)]
    mac: ThisMac,
}

/// The add-ons left out: those named, the Watch apps, or all.
fn addons_to_remove(args: &SignArgs, bundle: &Bundle) -> Vec<String> {
    let has = addons::folders(bundle.bundle_dir());
    if args.remove_all_addons {
        return has;
    }
    let mut named: Vec<String> = args
        .remove_addons
        .iter()
        .filter_map(|name| {
            let lower = name.to_ascii_lowercase();
            let whole = lower.ends_with(".appex")
                || lower.starts_with("watch/")
                || lower.starts_with("appclips/");
            let wanted = match whole {
                true => name.clone(),
                false => format!("{name}.appex"),
            };
            // Matched whatever the case, to the folder's own name: a file system may or may not care about it.
            let found = has.iter().find(|f| f.eq_ignore_ascii_case(&wanted));
            if found.is_none() {
                log::warn!("The app has no add-on named {wanted}");
            }
            found.cloned()
        })
        .collect();
    if args.remove_watch_app {
        let watch: Vec<_> = has
            .into_iter()
            .filter(|f| f.starts_with("Watch/"))
            .collect();
        if watch.is_empty() {
            log::warn!("The app has no Apple Watch app");
        }
        named.extend(watch);
    }
    named
}

/// The app folder at `path`, its files made ours to sign where they are.
fn app_in_place(path: &Path) -> Result<Bundle> {
    let app = Bundle::new(path)?; // first: a folder named by mistake stays as it is
    make_ours(&path.canonicalize()?)?; // the folder itself, when `path` is a link to it
    Ok(app)
}

pub async fn execute(args: SignArgs) -> Result<()> {
    let in_place = args.package.is_dir();
    if !in_place && !args.apple_id && args.output.is_none() {
        return Err(anyhow!(
            "-o/--output is required when signing an .ipa without --apple-id (ad-hoc mode)."
        ));
    }

    super::note_unfinished();
    // An .ipa is unpacked into a work folder that lasts as long as `package`.
    let (bundle, package) = if in_place {
        log::warn!("⚠️  Signing bundle in place: {}", args.package.display());
        if args.output.is_some() {
            log::warn!(
                "Note: -o/--output flag is ignored for .app bundles (in-place signing only)"
            );
        }
        (app_in_place(&args.package)?, None)
    } else {
        sidelight_utils::remove_left_stages(); // a stopped run's
        let package = Package::new(args.package.clone())?;
        (package.get_package_bundle()?, Some(package))
    };

    let own_id = bundle.get_bundle_identifier().unwrap_or_default();
    let on_mac = args.mac.chosen();
    let device = match (args.register_and_install, on_mac) {
        (false, _) => None,
        (true, true) => Some(this_mac()?),
        (true, false) => Some(pick_device(args.udid.clone()).await?),
    };
    // A phone on Wi-Fi is kept awake to the end: locked there, it dozes, closing every connection.
    let _awake = match &device {
        Some(device) => Some(device.kept_awake().await?),
        None => None,
    };
    let options = SignerOptions {
        custom_identifier: args.bundle_identifier.clone(),
        custom_name: args.name.clone(),
        custom_version: args.version.clone(),
        tweaks: args.tweaks.clone(),
        removed_addons: addons_to_remove(&args, &bundle),
        mode: SignerMode::Pem,
        ..Default::default()
    };
    match &args.p12 {
        Some(p12) => {
            let profiles = args.provisioning_files.clone().unwrap_or_default();
            sign_own(p12, &profiles, &bundle, device.as_ref(), options).await?
        }
        None => sign(&args, &bundle, device.as_ref(), options).await?,
    }

    if let Some(device) = &device {
        log::info!("Installing to device: {}", device.shown_name());
        install(device, bundle.bundle_dir(), on_mac, args.update).await?;
        log::info!("Installation complete!");
        let (data, app) = (data_folder(), bundle.bundle_dir());
        if let Err(e) = installs::remember(&data, &device.udid, &own_id, app) {
            log::warn!("Which app was installed wasn't kept: {e}");
        }
    }

    if let Some(package) = package {
        match &args.output {
            Some(output) => {
                let signed = package.get_archive_based_on_path(bundle.bundle_dir())?;
                sidelight_utils::save_file(&signed, output, |_| ())?;
                log::info!("Saved signed package to: {}", output.display());
            }
            None => log::info!("Signed .ipa successfully (not archived, use -o to save)"),
        }
    }
    Ok(())
}

/// Signs with PEM files, the saved Apple ID, or ad hoc. PEM files come first; the Apple ID gives a team, its
/// development certificate and its registrations.
async fn sign(
    args: &SignArgs,
    bundle: &Bundle,
    device: Option<&Device>,
    options: SignerOptions,
) -> Result<()> {
    let apple = match (&args.pem_files, args.apple_id) {
        (None, true) => {
            let session = signed_in().await?;
            let team = pick_team(&session).await?;
            Some((session, team))
        }
        _ => None,
    };
    let identity = match (&args.pem_files, &apple) {
        (Some(files), _) => Some(CertificateIdentity::new_with_paths(Some(files.clone())).await?),
        (None, Some((session, team))) => {
            let mut at_limit = AtLimit {
                named: args.revoke_certificate.clone(),
                terminal: std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
                revoked_named: false,
                cancelled: false,
            };
            let data = data_folder();
            let identity = CertificateIdentity::new_with_session(
                session,
                data,
                None,
                team,
                false,
                &mut at_limit,
            );
            let identity = identity.await;
            if at_limit.cancelled {
                return Err(anyhow!(t!("error_install_cancelled")));
            }
            Some(identity?)
        }
        (None, None) => None,
    };
    let mode = match identity {
        Some(_) => SignerMode::Pem,
        None => SignerMode::Adhoc,
    };
    let mut signer = Signer::new(identity, SignerOptions { mode, ..options });
    if let Some(path) = args.provisioning_files.iter().flatten().next() {
        signer
            .provisioning_files
            .push(MobileProvision::load_with_path(path)?);
    }

    match &apple {
        Some((session, team)) => {
            if let Some(device) = device {
                signer.follow_installed(bundle, device, team).await?;
                let typed = &signer.options;
                let other = installs::another(&data_folder(), device, bundle, typed).await?;
                let name = typed.custom_name.clone().or_else(|| bundle.get_name());
                if let Some(copy) = other
                    && !may_go_over(&copy, &name.unwrap_or_default(), false)
                {
                    return Err(anyhow!(t!("error_install_cancelled")));
                }
            }
            signer.modify_bundle(bundle, &Some(team.clone())).await?;
            if let Some(device) = device {
                log::info!(
                    "Registering device: {} ({})",
                    device.shown_name(),
                    device.udid
                );
                session
                    .qh_ensure_device(team, device.shown_name(), &device.udid, device.platform())
                    .await?;
                if let Some(other) = signer.keep_installed_keychain(bundle, device, team).await? {
                    log::warn!(
                        "This app is on the device from another Apple ID (team {other}): it won't read what it kept in the keychain (some games then start a new game)"
                    );
                }
            }
            signer.register_bundle(bundle, session, team, false).await?;
        }
        None => signer.modify_bundle(bundle, &None).await?,
    }
    signer.sign_bundle(bundle).await?;
    Ok(())
}

/// Signs with your own .p12 and profiles, by the app's rules: the same checks and profile choice, Apple asked whether
/// it's revoked (5 s at most), the device's copy of the app looked at. No Apple registration; the key never touches the
/// disk.
async fn sign_own(
    p12: &Path,
    profiles: &[PathBuf],
    bundle: &Bundle,
    device: Option<&Device>,
    options: SignerOptions,
) -> Result<()> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(anyhow!("--p12 needs a terminal to ask for its password"));
    }
    let password = Password::new()
        .with_prompt(format!("Password for {}", p12.display()))
        .allow_empty_password(true)
        .interact()?;
    let password = Zeroizing::new(password);
    let read = std::fs::read(p12)?;
    let now = SystemTime::now();
    let opened = own_certificate::open(&read, &password, profiles, now)
        .map_err(|refusal| anyhow!(import_words(&refusal)))?;
    let cert = &opened.cert;
    match revocation::check(&cert.cert_der, Duration::from_secs(5)).await {
        Revocation::Revoked => return Err(anyhow!(refusal_words(&Refusal::Revoked, device))),
        Revocation::Good => {}
        Revocation::Unknown => log::info!("Apple didn't say whether the certificate is revoked"),
    }

    let own_id = bundle.get_bundle_identifier().unwrap_or_default();
    let custom_id = options.custom_identifier.as_deref();
    let installed = match device {
        Some(device) => {
            own_certificate::installed(cert, bundle, &options, device, &data_folder()).await?
        }
        None => Vec::new(),
    };
    let target = Target {
        device: device.map(|d| (d.udid.as_str(), DeviceKind::of(d))),
        apple_tv_app: bundle.platform() == sidelight_core::developer::Platform::Tvos,
        own_id: &own_id,
        custom_id,
        export: device.is_none(),
        installed: &installed,
    };
    let name = options.custom_name.clone().or_else(|| bundle.get_name());
    let name = name.unwrap_or_default();
    let ask = |copy: &InstalledCopy, earlier: bool| may_go_over(copy, &name, earlier);
    let choice = own_certificate::settle(cert, &target, now, ask)
        .map_err(|refusal| anyhow!(refusal_words(&refusal, device)))?;
    log::info!(
        "Signing as {} with {}",
        choice.app_id,
        choice.profile.name()
    );
    let options = SignerOptions {
        custom_identifier: Some(choice.app_id.clone()),
        ..options
    };
    let mut signer = Signer::new(Some(opened.identity()?), options);
    signer.modify_bundle(bundle, &cert.summary.team).await?;
    signer.use_own_profiles(bundle, &choice)?;
    if let (Some(device), Some(team)) = (device, &cert.summary.team) {
        signer.keep_installed_keychain(bundle, device, team).await?;
    }
    signer.sign_bundle(bundle).await?;
    if let Some(device) = device.filter(|d| DeviceKind::of(d) == DeviceKind::PhoneOrTablet)
        && choice.profile.all_devices()
    {
        log::warn!(
            "Before it opens: on {}, open Settings, General, VPN & Device Management, and trust {}.",
            device.shown_name(),
            cert.summary.name
        );
    }
    Ok(())
}

/// Asks before the app goes over `copy`: updating one that may be `earlier`, else replacing another app. No ends the
/// install.
fn may_go_over(copy: &InstalledCopy, app: &str, earlier: bool) -> bool {
    let (other, id) = (copy.known_as(), &copy.id);
    let question = match earlier {
        true => format!(
            "{other} ({id}) looks like an earlier copy of {app}. Update it, keeping what it saved? \
             (--custom-identifier installs {app} beside it)"
        ),
        false => format!(
            "{other} has the bundle ID {id} on the device. Replace it with {app}, which then opens with what {other} \
             saved?"
        ),
    };
    if !std::io::stdin().is_terminal() {
        log::warn!("{question} Going on: nobody to ask, and the ID was asked for");
        return true;
    }
    let asked = Confirm::new().with_prompt(question).default(false);
    asked.interact().unwrap_or(false)
}

/// Why the .p12 or a profile wasn't taken, in the app's words.
fn import_words(refusal: &ImportRefusal) -> String {
    refusal.words(|key| t!(key).into_owned(), day)
}

/// Why the certificate can't sign for this device and app, in the app's words.
fn refusal_words(refusal: &Refusal, device: Option<&Device>) -> String {
    match refusal {
        Refusal::Revoked => t!("sign_with_revoked"),
        Refusal::CertificateRanOut(at) => t!("sign_with_ran_out", date = day(*at)),
        Refusal::ProfilesRanOut(at) => t!("sign_with_profiles_ran_out", date = day(*at)),
        Refusal::NoProfileFor(DeviceKind::AppleTv) => t!("sign_with_no_tv_profile"),
        Refusal::NoProfileFor(_) => t!("sign_with_no_ios_profile"),
        Refusal::NotListed => {
            let name = device.map_or("This device", |d| d.shown_name());
            t!("sign_with_not_listed", device = name)
        }
        Refusal::SignedOtherwise => t!("progress_signed_otherwise"),
        Refusal::Cancelled => t!("error_install_cancelled"),
    }
    .to_string()
}

/// A date as year, month and day.
fn day(at: SystemTime) -> String {
    plist::Date::from(at).to_xml_format()[..10].to_string()
}

/// At Apple's limit on certificates, Sidelight's own go as ever; of other tools', the one `--revoke-certificate` names,
/// else one picked from a list in a terminal. With neither, none goes, and the log says how to choose one.
struct AtLimit {
    named: Option<String>,
    terminal: bool,
    /// The named one went already, and Apple is still at its limit.
    revoked_named: bool,
    /// None was picked from the list.
    cancelled: bool,
}

impl AtTheLimit for AtLimit {
    /// The app's Auto Refresh list, in the same settings, has the team's other apps.
    fn made_new(&mut self, team_id: &str) {
        let marked = AccountStore::change(&accounts_file(), |s| {
            let account = s.selected_account().map(|a| a.email().clone());
            s.mark_resign_owed_sync(&account.unwrap_or_default(), team_id)
        });
        if let Err(e) = marked {
            log::error!("Couldn't note that the team's other apps need signing again: {e}");
        }
    }

    fn revoke_other(&mut self, certs: &[Cert]) -> Option<usize> {
        let rows: Vec<String> = certs.iter().map(row).collect();
        if let Some(serial) = &self.named {
            if self.revoked_named {
                log::error!("Revoked {serial}, and Apple's limit on certificates is still reached");
                return None;
            }
            let found = certs
                .iter()
                .position(|c| c.serial_number.eq_ignore_ascii_case(serial));
            self.revoked_named = found.is_some();
            if found.is_none() {
                log::error!(
                    "No certificate has serial number {serial}. They are:\n  {}",
                    rows.join("\n  ")
                );
            }
            return found;
        }
        if !self.terminal {
            log::error!(
                "Apple's limit on certificates is reached, and every one was made by another tool. To revoke one, run \
                 again with --revoke-certificate <serial number>; apps installed with it stop opening until they're \
                 installed again:\n  {}",
                rows.join("\n  ")
            );
            return None;
        }
        let cancel = certs.len();
        let picked = Select::new()
            .with_prompt(
                "Too many certificates. Choose one to revoke (apps installed with it stop opening until they're \
                 installed again)",
            )
            .items(rows.iter().map(String::as_str).chain(["Cancel"]))
            .default(cancel)
            .interact_opt()
            .ok()
            .flatten()
            .filter(|&i| i < cancel);
        self.cancelled = picked.is_none();
        picked
    }
}

/// A certificate as one line: who made it, when, and its serial number.
fn row(cert: &Cert) -> String {
    let name = cert.machine_name.as_deref().unwrap_or("no name");
    let when = match cert.made_on() {
        Some(made) => format!("made {}", day(made)),
        None => format!("runs out {}", day(cert.expiration_date.into())),
    };
    format!("{name}, {when}, serial number {}", cert.serial_number)
}

/// This Mac, as Apple's device list knows it (by its UDID).
fn this_mac() -> Result<Device> {
    #[cfg(target_os = "macos")]
    let udid = sidelight_gestalt::get_udid();
    #[cfg(not(target_os = "macos"))]
    let udid = None::<String>;
    let udid = udid.filter(|udid| !udid.trim().is_empty());
    let udid = udid.ok_or_else(|| anyhow!("Could not determine this Mac's UDID"))?;
    Ok(Device::this_mac("My Mac".into(), udid))
}

/// Installs the signed app: on this Mac, or on the device whole or (`update`) only what changed since the last time.
async fn install(device: &Device, app: &PathBuf, on_mac: bool, update: bool) -> Result<()> {
    let progress = |percent| async move { log::info!("Installation progress: {percent}%") };
    if on_mac {
        sidelight_utils::install_app_mac(app).await?;
    } else if update {
        device
            .install_app_update(app, &data_folder().join("updates"), true, None, progress)
            .await?;
    } else {
        device.install_app(app, progress).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sidelight_core::developer::qh::certs::CertsResponse;

    use super::*;

    #[test]
    fn refusals_in_the_apps_words() {
        assert_eq!(
            import_words(&ImportRefusal::WrongPassword),
            "Wrong password, or not a .p12 file"
        );
        assert_eq!(
            refusal_words(&Refusal::NoProfileFor(DeviceKind::AppleTv), None),
            "This certificate has no Apple TV profile"
        );
        assert_eq!(
            refusal_words(&Refusal::NotListed, None),
            "This device isn't on this certificate's profiles"
        );
    }

    /// A read-only file in the app folder can be changed, through a link to the folder too; one in a folder that turns
    /// out not to be an app stays as it was.
    #[cfg(unix)]
    #[test]
    fn only_an_app_s_files_are_made_ours() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;
        let work = sidelight_utils::Stage::new("test").unwrap();
        let (app, link) = (work.path().join("A.app"), work.path().join("Link.app"));
        let file = app.join("file");
        fs::create_dir(&app).unwrap();
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o444)).unwrap();
        let mode = || fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert!(app_in_place(&app).is_err());
        assert_eq!(mode(), 0o444, "not an app: no Info.plist");
        fs::write(app.join("Info.plist"), "").unwrap();
        std::os::unix::fs::symlink(&app, &link).unwrap();
        app_in_place(&link).unwrap();
        assert_eq!(mode(), 0o644);
    }

    /// The recorded list's two certificates, made by "iloader" and by a tool Apple keeps no name for.
    fn certificates() -> Vec<Cert> {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/sidelight_core/tests/fixtures/apple/qh-listAllDevelopmentCerts.plist"
        );
        let mut certs = plist::from_file::<_, CertsResponse>(file)
            .unwrap()
            .certificates;
        certs[0].machine_name = Some("iloader".into());
        certs[1].machine_name = None;
        certs[1].cert_content = None;
        certs[0].serial_number = "AB12".into();
        certs[1].serial_number = "CD34".into();
        certs
    }

    #[test]
    fn another_tools_certificate_goes_only_when_named_or_picked() {
        let certs = certificates();
        let named = |serial: &str, terminal| AtLimit {
            named: Some(serial.into()),
            terminal,
            revoked_named: false,
            cancelled: false,
        };
        // Found ignoring case, and offered only once: still at the limit after it, none more goes
        let mut cd34 = named("cd34", false);
        assert_eq!(cd34.revoke_other(&certs), Some(1));
        assert_eq!(cd34.revoke_other(&certs[..1]), None);
        assert_eq!(named("EF56", true).revoke_other(&certs), None);
        // No option and no terminal to ask in: none, and no prompt waiting for ever
        let mut unasked = AtLimit {
            named: None,
            terminal: false,
            revoked_named: false,
            cancelled: false,
        };
        assert_eq!(unasked.revoke_other(&certs), None);
        assert!(unasked.revoke_own(&certs[0]));
    }

    #[test]
    fn each_line_says_who_made_it_when_and_its_serial_number() {
        let certs = certificates();
        let made = certs[0].made_on().unwrap();
        let day = plist::Date::from(made).to_xml_format()[..10].to_string();
        assert_eq!(
            row(&certs[0]),
            format!("iloader, made {day}, serial number AB12")
        );
        let ends = plist::Date::from(SystemTime::from(certs[1].expiration_date)).to_xml_format();
        assert_eq!(
            row(&certs[1]),
            format!("no name, runs out {}, serial number CD34", &ends[..10])
        );
    }
}
