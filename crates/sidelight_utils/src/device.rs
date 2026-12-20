//! A phone or iPad: its name, the apps on it, and putting apps, profiles and pairing files onto it.

use crate::{
    Error, link::DeviceLink, options::SignerAppReal, remote::TunnelLink, wifi::KeptPairing,
};
use idevice::{
    IdeviceService, RemoteXpcClient,
    afc::opcode::AfcFopenMode,
    core_device_proxy::CoreDeviceProxy,
    house_arrest::HouseArrestClient,
    installation_proxy::InstallationProxyClient,
    lockdown::LockdownClient,
    pairing_file::PairingFile,
    provider::IdeviceProvider,
    remote_pairing::{RemotePairingClient, RpPairingFile},
    rsd::RsdHandshake,
    tcp::handle::{AdapterHandle, StreamHandle},
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdDevice},
    utils::installation,
};
use plist::{Dictionary, Value};
use sidelight_core::{MobileProvision, developer::Platform};
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    path::{Component, Path, PathBuf},
    time::Duration,
};

// How this program names itself to the device's services.
pub(crate) const CONNECTION_LABEL: &str = "plume_info";
pub const INSTALLATION_LABEL: &str = "plume_install";
const HOUSE_ARREST_LABEL: &str = "plume_house_arrest";

pub(crate) const NOT_CONNECTED: &str = "Device is not connected";
const NOT_ON_USB: &str = "Device is not connected via USB";

#[derive(Debug, Clone)]
pub struct Device {
    pub name: String,
    pub udid: String,
    pub device_id: u32,
    /// How Apple's device service (usbmuxd) reaches it, by cable or Wi-Fi; `None` for this Mac itself.
    pub usbmuxd_device: Option<UsbmuxdDevice>,
    /// Set while a refresh reaches the phone through its RemotePairing tunnel; used before usbmuxd.
    pub tunnel: Option<TunnelLink>,
    /// This Mac, added by hand as a place to install (Apple silicon only).
    pub is_mac: bool,
    /// An iPad, by its `DeviceClass`.
    pub tablet: bool,
    /// An Apple TV, reached only through its RemotePairing tunnel (`apple_tv.rs`).
    pub apple_tv: bool,
    /// For a phone Sidelight found on Wi-Fi itself (Windows and Linux): this computer's pairing with it, to reach it
    /// there.
    pub wifi_pairing: Option<KeptPairing>,
}

pub(crate) fn usbmuxd() -> UsbmuxdAddr {
    UsbmuxdAddr::from_env_var().unwrap_or_default()
}

/// A number for lists made from the UDID, from `base` up (above any the device service gives).
pub(crate) fn number_from(udid: &str, base: u32) -> u32 {
    let hash = udid.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ b as u32).wrapping_mul(16_777_619)
    });
    base | (hash % 0x0FFF_FFF0)
}

impl Device {
    pub async fn new(usbmuxd_device: UsbmuxdDevice) -> Self {
        let way = usbmuxd_device.to_provider(usbmuxd(), CONNECTION_LABEL);
        let (name, tablet) = name_of(&way, Duration::from_secs(10), None)
            .await
            .unwrap_or_default();
        Self {
            name,
            udid: usbmuxd_device.udid.clone(),
            device_id: usbmuxd_device.device_id,
            usbmuxd_device: Some(usbmuxd_device),
            tunnel: None,
            is_mac: false,
            tablet,
            apple_tv: false,
            wifi_pairing: None,
        }
    }

    /// This Mac as a place to install (Apple silicon runs iPhone apps): no device service reaches it.
    pub fn this_mac(name: String, udid: String) -> Self {
        Self {
            name,
            udid,
            device_id: u32::MAX,
            usbmuxd_device: None,
            tunnel: None,
            is_mac: true,
            tablet: false,
            apple_tv: false,
            wifi_pairing: None,
        }
    }

    /// An Apple TV, with its tunnel once reached. Its number in lists comes from its UDID, above any the device
    /// service gives.
    pub fn apple_tv(name: String, udid: String, tunnel: Option<TunnelLink>) -> Self {
        Self {
            name,
            device_id: number_from(&udid, 0xF000_0000),
            udid,
            usbmuxd_device: None,
            tunnel,
            is_mac: false,
            tablet: false,
            apple_tv: true,
            wifi_pairing: None,
        }
    }

    /// What Apple registers it as.
    pub fn platform(&self) -> Platform {
        match self.apple_tv {
            true => Platform::Tvos,
            false => Platform::Ios,
        }
    }

    /// The way to the phone's services: the tunnel if one is open, else lockdown.
    pub fn link(&self, label: &str) -> Result<DeviceLink, Error> {
        match &self.tunnel {
            Some(tunnel) => Ok(DeviceLink::Tunnel(tunnel.clone())),
            None => Ok(DeviceLink::Lockdown(self.lockdown(label, NOT_CONNECTED)?)),
        }
    }

    /// The way in through lockdown, or `not_connected` as the error: straight to a phone Sidelight found on Wi-Fi
    /// itself, else through Apple's device service.
    pub(crate) fn lockdown(
        &self,
        label: &str,
        not_connected: &str,
    ) -> Result<Box<dyn IdeviceProvider>, Error> {
        let device = self
            .usbmuxd_device
            .as_ref()
            .ok_or_else(|| Error::Other(not_connected.into()))?;
        #[cfg(any(windows, target_os = "linux"))]
        if let (Some(kept), Connection::Network(address)) =
            (&self.wifi_pairing, &device.connection_type)
        {
            let way = crate::wifi::OnWifi::new(*address, kept.pairing.clone(), label);
            return Ok(Box::new(way));
        }
        Ok(Box::new(device.to_provider(usbmuxd(), label)))
    }

    /// This computer's pairing with the phone: the one kept for it on Wi-Fi, else the device service's.
    pub(crate) async fn pair_record(&self) -> Result<PairingFile, Error> {
        match &self.wifi_pairing {
            Some(kept) => Ok(kept.pairing.as_ref().clone()),
            None => Ok(usbmuxd()
                .connect(0)
                .await?
                .get_pair_record(&self.udid)
                .await?),
        }
    }

    /// Every app installed by the user, by bundle ID, as the device describes it.
    async fn user_apps(&self) -> Result<HashMap<String, Value>, Error> {
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_ON_USB)?;
        let mut apps = InstallationProxyClient::connect(&*provider).await?;
        Ok(apps.get_apps(Some("User"), None).await?)
    }

    /// Every app installed by the user, bundle ID to the name the device shows.
    pub async fn app_names(&self) -> Result<HashMap<String, String>, Error> {
        let apps = self.user_apps().await?;
        Ok(apps
            .into_iter()
            .filter_map(|(id, info)| Some((id, shown_name(&info)?)))
            .collect())
    }

    /// The installed apps that can take a pairing file.
    pub async fn installed_apps(&self) -> Result<Vec<SignerAppReal>, Error> {
        let apps = self.user_apps().await?.into_iter().map(|(id, info)| {
            SignerAppReal::from_bundle_identifier_and_name(Some(&id), shown_name(&info).as_deref())
        });
        Ok(apps
            .filter(|app| app.app.supports_pairing_file_alt())
            .collect())
    }

    /// What the device says about one installed app, if it is there.
    pub(crate) async fn installed_info(
        &self,
        bundle_id: &str,
    ) -> Result<Option<Dictionary>, Error> {
        let mut apps = self.link(INSTALLATION_LABEL)?.installation_proxy().await?;
        let mut found = apps
            .get_apps(Some("User"), Some(vec![bundle_id.to_owned()]))
            .await?;
        Ok(found.remove(bundle_id).and_then(Value::into_dictionary))
    }

    /// The build and version of `bundle_id` on the device, or None if it isn't installed.
    pub async fn installed_version(&self, bundle_id: &str) -> Result<Option<String>, Error> {
        Ok(self
            .installed_info(bundle_id)
            .await?
            .as_ref()
            .map(crate::update::version))
    }

    /// The copy of `bundle_id` on the device: its short version and build, if it's there.
    pub async fn installed_short_and_build(
        &self,
        bundle_id: &str,
    ) -> Result<Option<(String, String)>, Error> {
        let info = match self.is_mac {
            true => mac_installed_info(Path::new(MAC_APPS), bundle_id),
            false => self.installed_info(bundle_id).await?,
        };
        Ok(info.map(|info| {
            let get = |key| info.get(key).and_then(Value::as_string).unwrap_or_default();
            (
                get("CFBundleShortVersionString").into(),
                get("CFBundleVersion").into(),
            )
        }))
    }

    /// The team and keychain groups the copy of `bundle_id` on the device was signed with, if there is one.
    pub async fn installed_keychain(
        &self,
        bundle_id: &str,
    ) -> Result<Option<(Option<String>, Vec<String>)>, Error> {
        if self.link(INSTALLATION_LABEL).is_err() {
            return Ok(None);
        }
        let info = self.installed_info(bundle_id).await?;
        let Some(entitlements) = info
            .as_ref()
            .and_then(|i| i.get("Entitlements"))
            .and_then(Value::as_dictionary)
        else {
            return Ok(None);
        };
        let team = entitlements
            .get("com.apple.developer.team-identifier")
            .and_then(Value::as_string);
        let groups = entitlements
            .get("keychain-access-groups")
            .and_then(Value::as_array);
        let groups = groups
            .into_iter()
            .flatten()
            .filter_map(Value::as_string)
            .map(str::to_owned)
            .collect();
        Ok(Some((team.map(str::to_owned), groups)))
    }

    /// Installs a provisioning profile. Sent by hand rather than with `MisagentClient::install`, which drops a
    /// refusal's code (misagent answers with a negative status, read as "not an unsigned integer"). A phone on Wi-Fi is
    /// kept awake throughout.
    pub async fn install_profile(&self, profile: &MobileProvision) -> Result<(), Error> {
        let _awake = self.kept_awake().await?;
        let mut misagent = self.link(INSTALLATION_LABEL)?.misagent().await?;
        let request = Dictionary::from_iter([
            ("MessageType".to_owned(), Value::from("Install")),
            ("Profile".to_owned(), Value::Data(profile.data.clone())),
            ("ProfileType".to_owned(), Value::from("Provisioning")),
        ]);
        let mut body = Vec::new();
        Value::Dictionary(request).to_writer_xml(&mut body)?;
        let message = [(body.len() as u32).to_be_bytes().as_slice(), &body].concat();
        misagent.idevice.send_raw(&message).await?;

        let length = misagent.idevice.read_raw(4).await?;
        let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize;
        if length > 1 << 20 {
            return Err(Error::Other(format!(
                "misagent answered with {length} bytes"
            )));
        }
        let reply = Value::from_reader(std::io::Cursor::new(
            misagent.idevice.read_raw(length).await?,
        ))?;
        match reply.as_dictionary().and_then(|d| d.get("Status")) {
            Some(Value::Integer(status)) if status.as_signed() == Some(0) => Ok(()),
            Some(Value::Integer(status)) => {
                let code = status.as_signed().unwrap_or(-1);
                let message = format!(
                    "the device refused the new profile (misagent {code}, 0x{:08x})",
                    code as u32
                );
                Err(Error::Other(message))
            }
            _ => Err(Error::Other(format!(
                "unexpected answer from misagent: {reply:?}"
            ))),
        }
    }

    /// Gives the app `identifier` this computer's pairing record, at `path` in its Documents, so it can reach
    /// the phone's services over Wi-Fi on its own (which this also switches on). A phone on Wi-Fi is kept awake.
    pub async fn install_pairing_record(
        &self,
        identifier: &String,
        path: &str,
    ) -> Result<(), Error> {
        let _awake = self.kept_awake().await?;
        let provider = self.lockdown(HOUSE_ARREST_LABEL, NOT_ON_USB)?;
        let mut pairing = self.pair_record().await?;

        let mut lockdown = LockdownClient::connect(&*provider).await?;
        lockdown.start_session(&pairing).await.ok();
        let wifi = lockdown.set_value(
            "EnableWifiDebugging",
            true.into(),
            Some("com.apple.mobile.wireless_lockdown"),
        );
        wifi.await.ok();

        pairing.udid = Some(self.udid.clone());
        let bytes = pairing
            .serialize()
            .map_err(|e| Error::Other(e.to_string()))?;
        write_into_app(&*provider, identifier, path, &bytes).await
    }

    /// Like `install_pairing_record`, with the phone's remote pairing (iOS 17 and later) made or read from
    /// `path_to_store`.
    pub async fn install_remote_pairing_record(
        &self,
        identifier: &String,
        path: &str,
        path_to_store: PathBuf,
    ) -> Result<(), Error> {
        let provider = self.lockdown(HOUSE_ARREST_LABEL, NOT_ON_USB)?;
        let pairing = self.remote_pairing(&*provider, path_to_store).await?;
        write_into_app(&*provider, identifier, path, &pairing.to_bytes()).await
    }

    /// The phone's remote pairing (refresh from anywhere): `<dir>/plume_<udid>.plist`, made if there isn't one
    /// (the phone asks to Trust this computer), readable only by this user either way.
    pub async fn ensure_remote_pairing(&self, dir: PathBuf) -> Result<RpPairingFile, Error> {
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_CONNECTED)?;
        let pairing = self.remote_pairing(&*provider, dir.clone()).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.join(format!("plume_{}.plist", self.udid));
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(pairing)
    }

    /// Reads the saved remote pairing, or pairs again through the phone's untrusted tunnel service and saves
    /// it. The service is reached twice: the first exchange sets up the pairing, the second confirms it.
    async fn remote_pairing(
        &self,
        provider: &dyn IdeviceProvider,
        dir: PathBuf,
    ) -> Result<RpPairingFile, Error> {
        let saved = dir.join(format!("plume_{}.plist", self.udid));
        if saved.exists() {
            return Ok(RpPairingFile::read_from_file(saved).await?);
        }

        let proxy = CoreDeviceProxy::connect(provider).await?;
        let rsd_port = proxy.tunnel_info().server_rsd_port;
        let mut tunnel = proxy.create_software_tunnel()?;
        tunnel.set_mss(crate::remote::TUNNEL_MSS);
        let mut tunnel = tunnel.to_async_handle();
        let services = RsdHandshake::new(tunnel.connect(rsd_port).await?)
            .await?
            .services;
        let service = services
            .get("com.apple.internal.dt.coredevice.untrusted.tunnelservice")
            .ok_or_else(|| Error::Other("Tunnel service not found".into()))?;

        let id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(6)
            .collect();
        let host = format!("plume-{id}");
        let mut pairing = RpPairingFile::generate(&host);
        // Both connections stay open until the pairing is saved: the service sees the first one still there.
        let mut first = RemotePairingClient::new(
            xpc_to(&mut tunnel, service.port).await?,
            &host,
            &mut pairing,
        );
        first.connect(async |_| "000000".to_owned(), ()).await?;
        let mut second = RemotePairingClient::new(
            xpc_to(&mut tunnel, service.port).await?,
            &host,
            &mut pairing,
        );
        second.connect(async |_| "000000".to_owned(), ()).await?;
        crate::write_private(&saved, &pairing.to_bytes())?;
        Ok(pairing)
    }

    /// The phone's model (`ProductType`, such as `iPad14,8`).
    pub async fn product_type(&self) -> Result<String, Error> {
        self.text_value("ProductType").await
    }

    /// SideStore on the device, on its own (not inside LiveContainer): its bundle ID and version.
    pub async fn sidestore(&self) -> Result<Option<(String, String)>, Error> {
        use crate::options::SignerApp;
        let apps = self.user_apps().await?;
        Ok(apps.into_iter().find_map(|(id, info)| {
            let app = SignerApp::from_bundle_identifier_or_name(Some(&id), shown_name(&info));
            let version = info
                .as_dictionary()?
                .get("CFBundleShortVersionString")?
                .as_string()?;
            (app == SignerApp::SideStore).then(|| (id.clone(), version.to_owned()))
        }))
    }

    /// Developer Mode, on systems that have it (iOS 16 and later); None when the device doesn't say.
    pub async fn developer_mode(&self) -> Option<bool> {
        let provider = self.lockdown(CONNECTION_LABEL, NOT_CONNECTED).ok()?;
        let record = self.pair_record().await.ok()?;
        let mut lockdown = LockdownClient::connect(&*provider).await.ok()?;
        lockdown.start_session(&record).await.ok()?;
        let answer = lockdown
            .get_value(
                Some("DeveloperModeStatus"),
                Some("com.apple.security.mac.amfi"),
            )
            .await;
        answer.ok()?.as_boolean()
    }

    /// The system's version (`ProductVersion`, such as `26.2`).
    pub async fn os_version(&self) -> Result<String, Error> {
        self.text_value("ProductVersion").await
    }

    async fn text_value(&self, key: &str) -> Result<String, Error> {
        let provider = self.lockdown(CONNECTION_LABEL, NOT_CONNECTED)?;
        let mut lockdown = LockdownClient::connect(&*provider).await?;
        match lockdown.get_value(Some(key), None).await? {
            Value::String(text) => Ok(text),
            other => Err(Error::Other(format!("unexpected {key}: {other:?}"))),
        }
    }

    /// Sends the whole app and installs it, reporting progress in percent. A phone on Wi-Fi is kept awake throughout.
    pub async fn install_app<F, Fut>(
        &self,
        app_path: &PathBuf,
        progress_callback: F,
    ) -> Result<(), Error>
    where
        F: FnMut(i32) -> Fut + Send + Clone + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let _awake = self.kept_awake().await?;
        if let Some(tunnel) = &self.tunnel {
            let link = DeviceLink::Tunnel(tunnel.clone());
            return crate::update::install_whole(&link, app_path, progress_callback).await;
        }
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_ON_USB)?;
        let report = move |(percent, ()): (u64, ())| {
            let mut report = progress_callback.clone();
            async move { report(percent as i32).await }
        };
        installation::install_package_with_callback(&*provider, app_path, None, report, ()).await?;
        Ok(())
    }

    /// Like `install_app`, but keeps a record of what was sent in `records`, and with `try_changes` sends only
    /// what changed since the last install recorded there. When what must go (the changes, or the whole app) is
    /// more than `max_send` bytes, nothing is sent: `NeedsFullInstall`. A phone on Wi-Fi is kept awake throughout.
    pub async fn install_app_update<F, Fut>(
        &self,
        app_path: &PathBuf,
        records: &Path,
        try_changes: bool,
        max_send: Option<u64>,
        progress_callback: F,
    ) -> Result<(), Error>
    where
        F: FnMut(i32) -> Fut + Send + Clone + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let _awake = self.kept_awake().await?;
        let link = self.link(INSTALLATION_LABEL)?;
        crate::update::install(
            &link,
            &self.udid,
            app_path,
            records,
            try_changes,
            max_send,
            progress_callback,
        )
        .await
    }
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = match self.usbmuxd_device.as_ref().map(|d| &d.connection_type) {
            Some(Connection::Usb) => "USB",
            Some(Connection::Network(_)) => "WiFi",
            Some(Connection::Unknown(_)) => "Unknown",
            None if self.apple_tv => "Apple TV",
            None => "LOCAL",
        };
        write!(f, "[{how}] {}", self.name)
    }
}

/// The name an app shows under its icon.
/// A fresh connection to the tunnel service at `port`, past its opening handshake.
async fn xpc_to(
    tunnel: &mut AdapterHandle,
    port: u16,
) -> Result<RemoteXpcClient<StreamHandle>, Error> {
    let mut xpc = RemoteXpcClient::new(tunnel.connect(port).await?).await?;
    xpc.do_handshake().await?;
    let _ = xpc.recv_root().await;
    Ok(xpc)
}

pub(crate) fn shown_name(info: &Value) -> Option<String> {
    let info = info.as_dictionary()?;
    let name = ["CFBundleDisplayName", "CFBundleName", "CFBundleExecutable"]
        .iter()
        .find_map(|key| info.get(key)?.as_string())?;
    Some(name.to_owned())
}

/// Writes `bytes` to `path` in the Documents folder of the app `identifier`, making the folders above it.
async fn write_into_app(
    provider: &dyn IdeviceProvider,
    identifier: &String,
    path: &str,
    bytes: &[u8],
) -> Result<(), Error> {
    let mut documents = HouseArrestClient::connect(provider)
        .await?
        .vend_documents(identifier.clone())
        .await?;
    for folder in folders_above(path) {
        documents.mk_dir(&folder).await?;
    }
    documents
        .open(path, AfcFopenMode::Wr)
        .await?
        .write_entire(bytes)
        .await?;
    Ok(())
}

/// Each folder `path` is in, outermost first, as the phone names them.
fn folders_above(path: &str) -> Vec<String> {
    let Some(parent) = Path::new(path).parent() else {
        return Vec::new();
    };
    let mut current = if parent.has_root() {
        "/".to_owned()
    } else {
        String::new()
    };
    let mut folders = Vec::new();
    for part in parent.components() {
        if let Component::Normal(name) = part {
            if !folders.is_empty() {
                current.push('/');
            }
            current.push_str(&name.to_string_lossy());
            folders.push(current.clone());
        }
    }
    folders
}

/// The phone's name and whether it's an iPad; none after `limit`, so one phone can't hold up the list, and none if `is`
/// is given and the device isn't that one (another answering at its address).
pub(crate) async fn name_of(
    provider: &dyn IdeviceProvider,
    limit: Duration,
    is: Option<&str>,
) -> Option<(String, bool)> {
    let ask = async {
        let mut lockdown = LockdownClient::connect(provider).await?;
        let values = lockdown.get_value(None, None).await?;
        let value = |key| values.as_dictionary()?.get(key)?.as_string();
        let name = value("DeviceName").unwrap_or_default().to_owned();
        // Over Wi-Fi a phone gives no DeviceClass outside a session, but always a ProductType ("iPad13,4").
        let kind = value("DeviceClass").or(value("ProductType"));
        let tablet = kind.is_some_and(|k| k.starts_with("iPad"));
        // Over Wi-Fi it gives its UDID only in a session (with a pairing it holds). Asked for alone: all its values
        // hold its phone number and IMEI, and the library logs every answer.
        let right = match is {
            None => true,
            Some(udid) => {
                lockdown
                    .start_session(&provider.get_pairing_file().await?)
                    .await?;
                let given = lockdown.get_value(Some("UniqueDeviceID"), None).await?;
                given.as_string() == Some(udid)
            }
        };
        Ok::<_, Error>(right.then_some((name, tablet)))
    };
    let found = match tokio::time::timeout(limit, ask).await {
        Ok(Ok(found)) => found?,
        Ok(Err(e)) => {
            log::debug!("A device's name wasn't read: {e}");
            return None;
        }
        Err(_) => {
            log::debug!("A device's name wasn't read within {} s", limit.as_secs());
            return None;
        }
    };
    crate::log_mask::hide(&found.0);
    Some(found)
}

/// The device usbmuxd knows by this number.
pub async fn get_device_for_id(device_id: &str) -> Result<Device, Error> {
    let devices = usbmuxd().connect(0).await?.get_devices().await?;
    let found = devices
        .into_iter()
        .find(|d| !crate::left_out(d) && d.device_id.to_string() == device_id);
    let found = found.ok_or_else(|| Error::Other(format!("Device ID {device_id} not found")))?;
    Ok(Device::new(found).await)
}

/// Where this Mac keeps the iPhone apps installed on it.
const MAC_APPS: &str = "/Applications/iOS";

/// The Info.plist of the app with `bundle_id` among those installed on this Mac in `root`, if there is one.
fn mac_installed_info(root: &Path, bundle_id: &str) -> Option<Dictionary> {
    std::fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let info = plist::from_file::<_, Dictionary>(entry.path().join("WrappedBundle/Info.plist"))
            .ok()?;
        let id = info.get("CFBundleIdentifier").and_then(Value::as_string);
        (id == Some(bundle_id)).then_some(info)
    })
}

/// Installs an iPhone app on this Mac (Apple silicon) in `/Applications/iOS`, wrapped the way macOS runs
/// them: `<name>/Wrapper/<name>`, with `<name>/WrappedBundle` a link to it.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub async fn install_app_mac(app_path: &PathBuf) -> Result<(), Error> {
    use tokio::fs;
    let stage = crate::stage::Stage::new("mac_stage")?;
    let name = app_path
        .file_name()
        .ok_or_else(|| Error::Other("Invalid app path".into()))?;
    let wrapped = stage.path().join(name);
    let wrapper = wrapped.join("Wrapper");
    fs::create_dir_all(&wrapper).await?;
    crate::copy_dir_recursively(app_path, &wrapper.join(name)).await?;
    fs::symlink(
        Path::new("Wrapper").join(name),
        wrapped.join("WrappedBundle"),
    )
    .await?;

    let installed = Path::new(MAC_APPS).join(name);
    fs::create_dir_all(MAC_APPS).await?;
    fs::remove_dir_all(&installed).await.ok();
    let failed = |_| Error::BundleFailedToCopy(installed.to_string_lossy().into_owned());
    fs::rename(&wrapped, &installed).await.map_err(failed)?;
    Ok(())
}

/// Elsewhere, there is nothing to install on.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub async fn install_app_mac(_app_path: &PathBuf) -> Result<(), Error> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{folders_above, mac_installed_info};

    /// An iPhone app installed on this Mac is found by its bundle ID in `/Applications/iOS`, inside its wrapper.
    #[test]
    fn an_app_on_this_mac_is_found_by_its_bundle_id() {
        let root = std::env::temp_dir().join(format!("sidelight-mac-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (name, id) in [
            ("Other.app", "com.example.other"),
            ("Tiny.app", "com.example.tiny"),
        ] {
            let inside = root.join(name).join("WrappedBundle");
            std::fs::create_dir_all(&inside).unwrap();
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string><key>CFBundleShortVersionString</key><string>1.2</string></dict></plist>"#
            );
            std::fs::write(inside.join("Info.plist"), plist).unwrap();
        }
        let found = mac_installed_info(&root, "com.example.tiny").unwrap();
        assert_eq!(
            found
                .get("CFBundleShortVersionString")
                .and_then(|v| v.as_string()),
            Some("1.2")
        );
        assert!(mac_installed_info(&root, "com.example.gone").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn folders_made_for_a_pairing_file() {
        let cases: [(&str, &[&str]); 10] = [
            ("/Documents/pairingFile.plist", &["/Documents"]),
            (
                "/Documents/SideStore/Documents/ALTPairingFile.mobiledevicepairing",
                &[
                    "/Documents",
                    "/Documents/SideStore",
                    "/Documents/SideStore/Documents",
                ],
            ),
            (
                "/Documents/pairing file/pairingFile.plist",
                &["/Documents", "/Documents/pairing file"],
            ),
            ("/Documents/rpPairingFile.plist", &["/Documents"]),
            ("file.plist", &[]),
            ("a/b/c.txt", &["a", "a/b"]),
            ("/x.plist", &[]),
            ("./a/../b/c", &["a", "a/b"]),
            ("", &[]),
            ("/", &[]),
        ];
        for (path, want) in cases {
            assert_eq!(folders_above(path), want, "{path:?}");
        }
        #[cfg(unix)] // Windows reads a leading "//" as a network share.
        assert_eq!(folders_above("//a//b/c"), ["/a", "/a/b"]);
    }
}
