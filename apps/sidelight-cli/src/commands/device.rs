//! `sidelight-cli device`: puts an app or a pairing record on a phone, or an app on this Mac.

use std::{io::ErrorKind, path::PathBuf};

use anyhow::{Result, anyhow};
use clap::Args;
use dialoguer::Select;
use idevice::IdeviceError;
use rust_i18n::t;
use sidelight_utils::{Bundle, Device, Package, by_code, get_device_for_id};

#[derive(Args)]
#[command(arg_required_else_help = true)]
pub struct DeviceArgs {
    /// Device UDID to target (optional, will prompt if not provided)
    #[arg(short = 'u', long = "udid", value_name = "UDID")]
    udid: Option<String>,
    /// Install app at specified path to device (.ipa, .app)
    #[arg(short = 'i', long = "install", value_name = "PATH")]
    install: Option<PathBuf>,
    /// Install pairing record from specified path to device
    #[arg(short = 'p', long = "pairing", requires = "pairing_path")]
    #[cfg_attr(
        all(target_os = "macos", target_arch = "aarch64"),
        arg(conflicts_with = "mac")
    )]
    pairing: bool,
    /// Path to pairing record to install (i.e. /Documents/pairingFile.plist)
    #[arg(long = "pairing-path", value_name = "PATH", requires = "pairing")]
    pairing_path: Option<PathBuf>,
    /// App identifier for the app to use for pairing record installation (optional, will prompt if not provided)
    #[arg(long = "pairing-app-identifier", value_name = "IDENTIFIER")]
    pairing_app_identifier: Option<String>,
    #[command(flatten)]
    mac: ThisMac,
}

// `--mac`, for the commands that install: only Apple-silicon Macs run iPhone apps, so only there does it exist.
// (A `///` comment here would become the commands' help.)
#[derive(Args)]
pub struct ThisMac {
    /// Install to connected Mac (arm64 only)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[arg(short = 'm', long = "mac", conflicts_with = "udid")]
    mac: bool,
}

impl ThisMac {
    pub fn chosen(&self) -> bool {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return self.mac;
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        false
    }
}

pub async fn execute(args: DeviceArgs) -> Result<()> {
    if args.mac.chosen() {
        if let Some(path) = args.install {
            let (_package, app) = unpacked(path)?;
            let mac = Device::this_mac("My Mac".into(), String::new());
            right_kind(&mac, &Bundle::new(&app)?)?;
            log::info!("Installing app at {app:?} to connected Mac");
            sidelight_utils::install_app_mac(&app).await?;
        }
        return Ok(());
    }

    let device = pick_device(args.udid).await?;
    if let Some(path) = args.install {
        let (_package, app) = unpacked(path)?;
        right_kind(&device, &Bundle::new(&app)?)?;
        log::info!(
            "Installing app at {app:?} to device {}",
            device.shown_name()
        );
        device
            .install_app(&app, |progress| async move { log::info!("{progress}") })
            .await?;
    }
    if let (true, Some(record)) = (args.pairing, args.pairing_path) {
        log::info!(
            "Installing pairing record from {record:?} to device {}",
            device.shown_name()
        );
        let app = match args.pairing_app_identifier {
            Some(app) => app,
            None => pick_app(&device).await?,
        };
        let record = record
            .to_str()
            .ok_or_else(|| anyhow!("The pairing record's path isn't valid text"))?;
        device.install_pairing_record(&app, record).await?;
    }
    Ok(())
}

/// The app at `path`: a folder as it is, or an .ipa unpacked into a work folder that lasts as long as its `Package`.
fn unpacked(path: PathBuf) -> Result<(Option<Package>, PathBuf)> {
    if path.is_dir() {
        return Ok((None, path));
    }
    sidelight_utils::remove_left_stages(); // a stopped run's
    let package = Package::new(path)?;
    let app = package.get_package_bundle()?.bundle_dir().clone();
    Ok((Some(package), app))
}

/// The app is made for this kind of device, else why it can't go on it.
pub fn right_kind(device: &Device, app: &Bundle) -> Result<()> {
    match device.refuses(app) {
        Some(why) => Err(anyhow!(t!(why, device = device.shown_name()))),
        None => Ok(()),
    }
}

/// The device `number` names, else one picked from those in reach.
pub async fn pick_device(number: Option<String>) -> Result<Device> {
    let dir = super::data_folder();
    let paired = by_code::all(&dir);
    if let Some(number) = number {
        if let Some(one) = paired.iter().find(|one| one.udid == number) {
            log::info!("Reaching {} over the network...", one.shown_name());
            return Ok(by_code::reach(&dir, one).await?);
        }
        let found = get_device_for_id(&number).await;
        #[cfg(target_os = "macos")]
        let found = match found {
            Err(_) if sidelight_utils::wifi::listed_again(sidelight_utils::usbmuxd()).await => {
                get_device_for_id(&number).await
            }
            found => found,
        };
        #[cfg(any(windows, target_os = "linux"))]
        if found.is_err()
            && let Some(phone) = sidelight_utils::wifi::on_wifi_named(&number).await
        {
            return Ok(phone);
        }
        return Ok(by_code::ready(&dir, &found.map_err(asking_failed)?).await?);
    }
    let here = match paired.is_empty() {
        true => Vec::new(),
        false => by_code::present(&dir, by_code::SEARCH).await?,
    };
    let paired: Vec<_> = paired
        .into_iter()
        .filter(|one| here.contains(&one.udid))
        .collect();
    let usbmuxd = sidelight_utils::usbmuxd();
    #[cfg(target_os = "macos")]
    sidelight_utils::wifi::listed_again(usbmuxd.clone()).await;
    // Without the service, a phone on Wi-Fi or an Apple TV can still be picked.
    let (mut connected, failed) = match sidelight_utils::service_devices(&usbmuxd).await {
        Ok(listed) => (listed, None),
        // Linux's usbmuxd runs only while a phone is plugged in.
        Err(IdeviceError::Socket(e))
            if cfg!(target_os = "linux") && e.kind() != ErrorKind::TimedOut =>
        {
            (Vec::new(), None)
        }
        Err(e) => (Vec::new(), Some(asking_failed(e.into()))),
    };
    connected.retain(|dev| !sidelight_utils::left_out(dev));
    let mut devices = futures::future::join_all(connected.into_iter().map(Device::new)).await;
    #[cfg(any(windows, target_os = "linux"))]
    devices.extend(sidelight_utils::wifi::on_wifi_now().await);
    if devices.is_empty() && paired.is_empty() {
        return Err(failed.unwrap_or_else(|| {
            anyhow!("No devices connected. Please connect a device or give its UDID with --udid")
        }));
    }
    if let Some(e) = failed {
        log::warn!("{e}");
    }
    devices.retain(|d| !paired.iter().any(|one| one.udid == d.udid));
    devices.extend(paired.iter().map(by_code::Paired::device));
    let names: Vec<_> = devices.iter().map(Device::to_string).collect();
    let select = Select::new().with_prompt("Select a device to register and install to");
    let picked = select.items(&names).default(0).interact()?;
    Ok(by_code::ready(&dir, &devices[picked]).await?)
}

/// An app the user installed on `device`, picked by its bundle ID.
async fn pick_app(device: &Device) -> Result<String> {
    let mut installer = device
        .link("App Installation")?
        .installation_proxy()
        .await
        .map_err(|e| anyhow!("Failed to create installation proxy client: {e}"))?;
    let apps = installer.get_apps(Some("User"), None).await;
    let mut ids: Vec<_> = apps
        .map_err(|e| anyhow!("Failed to get installed apps: {e}"))?
        .into_keys()
        .collect();
    ids.sort();
    let picked = Select::new()
        .with_prompt("Select an installed app")
        .items(&ids)
        .default(0)
        .interact()?;
    Ok(ids.swap_remove(picked))
}

/// What to do when the service that finds devices on the cable doesn't answer.
const NO_SERVICE: &str = if cfg!(windows) {
    "Apple's device service isn't answering on this PC. Restart the PC, or if it was never set up, open Sidelight and \
     press Set up."
} else if cfg!(target_os = "linux") {
    "usbmuxd isn't answering, so no device can be found. Check it's installed, and that your device is plugged in."
} else {
    "This Mac's device service isn't answering. Restart the Mac, then try again."
};

/// Asking the service for its devices went wrong: said with what to do, above the library's own words.
fn asking_failed(e: sidelight_utils::Error) -> anyhow::Error {
    let no_service = matches!(e, sidelight_utils::Error::Idevice(_));
    let e = anyhow::Error::from(e);
    match no_service {
        true => e.context(NO_SERVICE),
        false => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A service that isn't there is told from a device that isn't: only the first is about this computer.
    #[tokio::test]
    async fn a_missing_device_service_says_what_to_do() {
        let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = nobody.local_addr().unwrap();
        drop(nobody);
        let refused = tokio::net::TcpStream::connect(at).await.unwrap_err();
        let e = asking_failed(sidelight_utils::Error::Idevice(refused.into()));
        assert_eq!(e.to_string(), NO_SERVICE);
        assert!(format!("{e:#}").contains("socket"), "{e:#}");
        let e = asking_failed(sidelight_utils::Error::Other("Device X not found".into()));
        assert!(e.to_string().ends_with("Device X not found"), "{e}");
    }
}
