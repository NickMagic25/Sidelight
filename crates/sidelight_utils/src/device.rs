//! A phone or iPad: its name, the apps on it, and putting apps, profiles and pairing files onto it.

use crate::{
    Error, PlistInfoTrait,
    link::DeviceLink,
    options::{SignerApp, SignerAppReal},
    remote::TunnelLink,
    wifi::KeptPairing,
};
use idevice::{
    Idevice, IdeviceError, IdeviceService, RemoteXpcClient,
    afc::{AfcClient, errors::AfcError, opcode::AfcFopenMode},
    core_device_proxy::CoreDeviceProxy,
    lockdown::LockdownClient,
    pairing_file::PairingFile,
    provider::{IdeviceProvider, UsbmuxdProvider},
    remote_pairing::{RemotePairingClient, RpPairingFile},
    rsd::RsdHandshake,
    tcp::handle::{AdapterHandle, StreamHandle},
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdDevice},
};
use plist::{Dictionary, Value};
use sidelight_core::{CURRENT_MAC_CLIENT_INFO, DeviceName, MobileProvision, developer::Platform};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    future::Future,
    path::{Component, Path, PathBuf},
    pin::Pin,
    time::Duration,
};

// How this program names itself to the device's services.
pub(crate) const CONNECTION_LABEL: &str = "plume_info";
pub const INSTALLATION_LABEL: &str = "plume_install";
const HOUSE_ARREST_LABEL: &str = "plume_house_arrest";

pub(crate) const NOT_CONNECTED: &str = "Device is not connected";
const NOT_ON_USB: &str = "Device is not connected via USB";

#[non_exhaustive] // made only by the ways below
#[derive(Debug, Clone)]
pub struct Device {
    pub name: DeviceName,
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
    /// An Apple TV, however it's reached.
    pub apple_tv: bool,
    /// Its system's version, if it said it with its name.
    pub system: Option<String>,
    /// For a phone Sidelight found on Wi-Fi itself (Windows and Linux): this computer's pairing with it, to reach it
    /// there.
    pub wifi_pairing: Option<KeptPairing>,
    pub(crate) coded: bool,
}

/// A test build sees no real device unless `SIDELIGHT_TEST_DEVICES` asks.
pub fn no_real_devices() -> bool {
    option_env!("SIDELIGHT_TEST_SWITCHES").is_some()
        && std::env::var_os("SIDELIGHT_TEST_DEVICES").is_none()
}

pub fn device_service_left_alone() -> bool {
    let named = std::env::var_os("USBMUXD_SOCKET_ADDRESS").is_some();
    no_real_devices() && !(named && UsbmuxdAddr::from_env_var().is_ok()) // a mistyped one names none
}

pub fn usbmuxd() -> UsbmuxdAddr {
    if device_service_left_alone() {
        return UsbmuxdAddr::TcpSocket(([127, 0, 0, 1], 1).into());
    }
    UsbmuxdAddr::from_env_var().unwrap_or_default()
}

/// How long the device service has for each answer: one that takes the connection and says nothing counts as stopped.
const SERVICE_ANSWERS: Duration = Duration::from_secs(10);

/// How long it has to reach a phone's own service: one on Wi-Fi may doze for most of a minute, and macOS itself gives a
/// connection 75 seconds.
const PHONE_ANSWERS: Duration = Duration::from_secs(90);

/// What the device service answers to `asked`, within `SERVICE_ANSWERS`.
pub(crate) async fn ask_service<T>(
    asked: impl Future<Output = Result<T, IdeviceError>>,
) -> Result<T, IdeviceError> {
    within(SERVICE_ANSWERS, asked).await
}

async fn within<T>(
    limit: Duration,
    asked: impl Future<Output = Result<T, IdeviceError>>,
) -> Result<T, IdeviceError> {
    let answer = tokio::time::timeout(limit, asked).await;
    answer.map_err(|late| IdeviceError::Socket(late.into()))?
}

/// Every device the service lists.
pub async fn service_devices(service: &UsbmuxdAddr) -> Result<Vec<UsbmuxdDevice>, IdeviceError> {
    ask_service(async { service.connect(0).await?.get_devices().await }).await
}

/// The way to a phone through the device service. idevice's own waits for the service for ever.
#[derive(Debug)]
pub(crate) struct ThroughService(UsbmuxdProvider);

impl ThroughService {
    pub fn new(service: UsbmuxdAddr, device: &UsbmuxdDevice, label: &str) -> Self {
        Self(device.to_provider(service, label))
    }
}

impl IdeviceProvider for ThroughService {
    fn connect(
        &self,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Idevice, IdeviceError>> + Send>> {
        Box::pin(within(PHONE_ANSWERS, self.0.connect(port)))
    }

    fn label(&self) -> &str {
        self.0.label()
    }

    fn get_pairing_file(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<PairingFile, IdeviceError>> + Send>> {
        Box::pin(ask_service(self.0.get_pairing_file()))
    }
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
        Self::listed_by(usbmuxd(), usbmuxd_device).await
    }

    pub(crate) async fn listed_by(service: UsbmuxdAddr, usbmuxd_device: UsbmuxdDevice) -> Self {
        let way = usbmuxd_device.to_provider(service, CONNECTION_LABEL);
        let said = name_of(&way, Duration::from_secs(10), None).await;
        Self::described(said.unwrap_or_default(), usbmuxd_device, None)
    }

    /// Reached through lockdown, as some Apple TVs are too.
    pub(crate) fn described(
        said: Said,
        at: UsbmuxdDevice,
        wifi_pairing: Option<KeptPairing>,
    ) -> Self {
        Self {
            name: said.name.into(),
            udid: at.udid.clone(),
            device_id: at.device_id,
            usbmuxd_device: Some(at),
            tunnel: None,
            is_mac: false,
            tablet: said.tablet,
            apple_tv: said.apple_tv,
            system: said.system,
            wifi_pairing,
            coded: false,
        }
    }

    /// Known from what's saved about it, not reached.
    pub fn saved(name: &str, udid: &str, is_mac: bool, apple_tv: bool) -> Self {
        Self {
            name: name.into(),
            udid: udid.into(),
            device_id: u32::MAX - 1,
            usbmuxd_device: None,
            tunnel: None,
            is_mac,
            tablet: false,
            apple_tv,
            system: None,
            wifi_pairing: None,
            coded: false,
        }
    }

    /// Reached from anywhere; the tunnel's handshake says what it is.
    pub async fn away(name: DeviceName, udid: &str, tunnel: TunnelLink) -> Self {
        let mut device = Self::saved("", udid, false, false);
        device.name = name;
        device.tunnel = Some(tunnel);
        let said = Said::new("", device.facts().await.0.as_deref());
        (device.tablet, device.apple_tv) = (said.tablet, said.apple_tv);
        device
    }

    /// This Mac as a place to install (Apple silicon runs iPhone apps): no device service reaches it.
    pub fn this_mac(name: String, udid: String) -> Self {
        Self {
            name: name.into(),
            udid,
            device_id: u32::MAX,
            usbmuxd_device: None,
            tunnel: None,
            is_mac: true,
            tablet: false,
            apple_tv: false,
            system: None,
            wifi_pairing: None,
            coded: false,
        }
    }

    /// An Apple TV, with its tunnel once reached. Its number in lists comes from its UDID, above any the device
    /// service gives.
    pub fn apple_tv(name: DeviceName, udid: String, tunnel: Option<TunnelLink>) -> Self {
        Self::coded(name, udid, (true, false), tunnel)
    }

    pub(crate) fn coded(
        name: DeviceName,
        udid: String,
        (apple_tv, tablet): (bool, bool),
        tunnel: Option<TunnelLink>,
    ) -> Self {
        name.given().into_iter().for_each(crate::log_mask::hide);
        Self {
            name,
            device_id: number_from(&udid, 0xF000_0000),
            udid,
            usbmuxd_device: None,
            tunnel,
            is_mac: false,
            tablet,
            apple_tv,
            system: None,
            wifi_pairing: None,
            coded: true,
        }
    }

    /// Reached by the pairing a code made (`by_code.rs`), not by the device service.
    pub fn by_code(&self) -> bool {
        self.usbmuxd_device.is_none() && (self.apple_tv || self.coded)
    }

    /// An iPhone or iPad reached that way: it has no older pairing file to give, and nothing to tap Trust for.
    pub fn phone_by_code(&self) -> bool {
        self.by_code() && !self.apple_tv
    }

    /// Its name, or its kind when it gave none.
    pub fn shown_name(&self) -> &str {
        self.name.or_kind(self.apple_tv, self.tablet)
    }

    /// Listed, but it hasn't said its name or what it is yet.
    pub fn silent(&self) -> bool {
        self.name.is_empty() && self.usbmuxd_device.is_some() && self.wifi_pairing.is_none()
    }

    /// It can show the "Trust This Computer?" box: an iPhone or iPad the device service lists. An Apple TV is paired by
    /// its code, and a silent device may be one.
    pub fn asks_trust(&self) -> bool {
        !self.is_mac && !self.apple_tv && !self.silent() && !self.by_code()
    }

    /// What Apple registers it as.
    pub fn platform(&self) -> Platform {
        match self.apple_tv {
            true => Platform::Tvos,
            false => Platform::Ios,
        }
    }

    /// Why `app` can't go on it, as a line's key: made for the other kind of device. Its Info.plist decides, whatever
    /// its source, page or file name said.
    pub fn refuses(&self, app: &impl PlistInfoTrait) -> Option<&'static str> {
        (app.platform() != self.platform()).then_some(match self.apple_tv {
            true => "error_app_not_for_tv",
            false => "error_app_only_for_tv",
        })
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
        Ok(Box::new(ThroughService::new(usbmuxd(), device, label)))
    }

    /// This computer's pairing with the phone: the one kept for it on Wi-Fi, else the device service's.
    pub(crate) async fn pair_record(&self) -> Result<PairingFile, Error> {
        match &self.wifi_pairing {
            Some(kept) => Ok(kept.pairing.as_ref().clone()),
            None => {
                let service = usbmuxd();
                let kept = async { service.connect(0).await?.get_pair_record(&self.udid).await };
                Ok(ask_service(kept).await?)
            }
        }
    }

    /// Every app installed by the user, by bundle ID, as the device describes it.
    async fn user_apps(&self) -> Result<HashMap<String, Value>, Error> {
        let mut apps = self.link(INSTALLATION_LABEL)?.installation_proxy().await?;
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

    /// What the device says about its copies of `ids`; on this Mac, what their folders say.
    async fn installed_infos(&self, ids: Vec<String>) -> Result<Vec<Dictionary>, Error> {
        if self.is_mac {
            return mac_infos(Path::new(MAC_APPS), &ids);
        }
        let mut apps = self.link(INSTALLATION_LABEL)?.installation_proxy().await?;
        let found = apps.get_apps(Some("User"), Some(ids)).await?;
        Ok(found
            .into_values()
            .filter_map(Value::into_dictionary)
            .collect())
    }

    /// What the device says about one installed app, if it is there.
    pub(crate) async fn installed_info(
        &self,
        bundle_id: &str,
    ) -> Result<Option<Dictionary>, Error> {
        Ok(self.installed_infos(vec![bundle_id.into()]).await?.pop())
    }

    /// The device's copies of `ids`, this Mac's too. An error when it can't say: never the same as none.
    pub async fn installed_copies(&self, ids: Vec<String>) -> Result<Vec<InstalledCopy>, Error> {
        let found = self.installed_infos(ids).await?;
        Ok(found.iter().filter_map(InstalledCopy::of_info).collect())
    }

    /// The build and version of `bundle_id` on the device, or None if it isn't installed.
    pub async fn installed_version(&self, bundle_id: &str) -> Result<Option<String>, Error> {
        Ok(self
            .installed_info(bundle_id)
            .await?
            .as_ref()
            .map(crate::update::version))
    }

    /// The team and keychain groups the copy of `bundle_id` on the device was signed with, if there is one.
    pub async fn installed_keychain(
        &self,
        bundle_id: &str,
    ) -> Result<Option<(Option<String>, Vec<String>)>, Error> {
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
        write_into_app(&self.link(HOUSE_ARREST_LABEL)?, identifier, path, &bytes).await
    }

    /// Like `install_pairing_record`, with the phone's remote pairing (iOS 17 and later) made or read from
    /// `path_to_store`; `asking` is called as the phone is about to ask for Trust, and says whether it may.
    pub async fn install_remote_pairing_record(
        &self,
        identifier: &str,
        path: &str,
        path_to_store: PathBuf,
        asking: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        let _awake = self.kept_awake().await?;
        let pairing = self.remote_pairing(HOUSE_ARREST_LABEL, path_to_store, asking);
        let pairing = pairing.await?;
        let link = self.link(HOUSE_ARREST_LABEL)?;
        write_into_app(&link, identifier, path, &pairing.to_bytes()).await
    }

    /// SideStore's settings, put in before it first opens so nobody has to find them in it: WireGuard as its VPN, and a
    /// sign-in Apple accepts (SideStore #1745). One that has settings keeps them.
    pub async fn set_up_sidestore(&self, id: &String, app: SignerApp) -> Result<(), Error> {
        let Some(path) = app.sidestore_settings_path(id) else {
            return Ok(());
        };
        let house = self.link(HOUSE_ARREST_LABEL)?.house_arrest().await?;
        let mut files = match path.starts_with("/Documents/") {
            true => house.vend_documents(id.clone()).await?,
            false => house.vend_container(id.clone()).await?,
        };
        match files.get_file_info(&path).await {
            Ok(_) => return Ok(()),
            Err(IdeviceError::Afc(AfcError::ObjectNotFound)) => {}
            Err(e) => return Err(e.into()),
        }
        write_file(&mut files, &path, &sidestore_settings()?).await
    }

    /// The phone's remote pairing (refresh from anywhere): `<dir>/plume_<udid>.plist`, made if there isn't one
    /// or the phone refuses it (the phone asks to Trust this computer: `asking`), readable only by this user either way.
    pub async fn ensure_remote_pairing(
        &self,
        dir: PathBuf,
        asking: impl FnOnce(),
    ) -> Result<RpPairingFile, Error> {
        let asking = || {
            asking();
            true
        };
        let pairing = self.remote_pairing(INSTALLATION_LABEL, dir.clone(), asking);
        let pairing = pairing.await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.join(format!("plume_{}.plist", self.udid));
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(pairing)
    }

    /// Reads the saved remote pairing, or pairs again through the phone's untrusted tunnel service and saves
    /// it. The service is reached twice: the first exchange sets up the pairing, the second confirms it. A saved one
    /// the phone refuses (it was erased since), or a damaged one, stays until the new one takes its place.
    async fn remote_pairing(
        &self,
        label: &str,
        dir: PathBuf,
        asking: impl FnOnce() -> bool,
    ) -> Result<RpPairingFile, Error> {
        let saved = dir.join(format!("plume_{}.plist", self.udid));
        if saved.exists() {
            use crate::remote;
            // An Apple TV is paired by its code, never here; and an open tunnel was opened with this very pairing.
            match RpPairingFile::from_bytes(&tokio::fs::read(&saved).await?) {
                found if self.apple_tv || self.tunnel.is_some() => return Ok(found?),
                Ok(mut pairing) => {
                    let provider = &*self.lockdown(label, NOT_CONNECTED)?;
                    let refused = remote::refused(async {
                        let (mut tunnel, port) = pairing_service(provider).await?;
                        let service = xpc_to(&mut tunnel, port).await?;
                        let mut rpc = RemotePairingClient::new(service, remote::HOST, &mut pairing);
                        remote::verify(&mut rpc).await
                    });
                    if !refused.await {
                        return Ok(pairing);
                    }
                    log::warn!("{} refuses its saved pairing: made anew", self.shown_name());
                }
                Err(e) => log::warn!("A saved pairing is damaged, so it's made anew: {e}"),
            }
        }

        let provider = self.lockdown(label, NOT_CONNECTED)?;
        let (mut tunnel, port) = pairing_service(&*provider).await?;
        if !asking() {
            return Err(Error::Other("Nobody is there to tap Trust".into()));
        }
        let id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(6)
            .collect();
        let host = format!("plume-{id}");
        let mut pairing = RpPairingFile::generate(&host);
        // Both connections stay open until the pairing is saved: the service sees the first one still there.
        let mut first =
            RemotePairingClient::new(xpc_to(&mut tunnel, port).await?, &host, &mut pairing);
        first.connect(async |_| "000000".to_owned(), ()).await?;
        let mut second =
            RemotePairingClient::new(xpc_to(&mut tunnel, port).await?, &host, &mut pairing);
        second.connect(async |_| "000000".to_owned(), ()).await?;
        sidelight_core::replace_file(&saved, &pairing.to_bytes())?;
        Ok(pairing)
    }

    /// The phone's model (`ProductType`, such as `iPad14,8`).
    pub async fn product_type(&self) -> Result<String, Error> {
        match self.tunnel {
            Some(_) => self
                .facts()
                .await
                .0
                .ok_or_else(|| Error::Other("the device didn't give its model".into())),
            None => self.text_value("ProductType").await,
        }
    }

    /// SideStore and LiveContainer, where they're on the device.
    pub async fn store_apps(&self) -> Result<StoreApps, Error> {
        Ok(StoreApps::among(&self.user_apps().await?))
    }

    /// Lockdown in a session, for what a device tells only a computer it trusts.
    pub(crate) async fn trusted(&self) -> Option<LockdownClient> {
        let provider = self.lockdown(CONNECTION_LABEL, NOT_CONNECTED).ok()?;
        let record = self.pair_record().await.ok()?;
        let mut lockdown = LockdownClient::connect(&*provider).await.ok()?;
        lockdown.start_session(&record).await.ok()?;
        Some(lockdown)
    }

    /// Developer Mode, on systems that have it (iOS 16 and later); None when the device doesn't say.
    pub async fn developer_mode(&self) -> Option<bool> {
        // A phone's tunnel doesn't say this of itself, but answers when asked.
        let mut lockdown = match self.tunnel.is_some() && !self.apple_tv {
            true => self.link(CONNECTION_LABEL).ok()?.lockdown().await.ok()?,
            false => self.trusted().await?,
        };
        let answer = lockdown
            .get_value(
                Some("DeveloperModeStatus"),
                Some("com.apple.security.mac.amfi"),
            )
            .await;
        answer.ok()?.as_boolean()
    }

    /// The system's version, such as `26.2`; an Apple TV's once reached.
    pub async fn os_version(&self) -> Result<String, Error> {
        let (_, version) = self.facts().await;
        version.ok_or_else(|| Error::Other("the device didn't give its system version".into()))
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
        let link = self.link(INSTALLATION_LABEL)?;
        crate::update::install_whole(&link, &self.udid, app_path, progress_callback).await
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
            None if self.phone_by_code() => "WiFi",
            None => "LOCAL",
        };
        write!(f, "[{how}] {}", self.shown_name())
    }
}

/// A tunnel to the phone, over the cable or this Wi-Fi, and the port in it of the service that pairs.
async fn pairing_service(provider: &dyn IdeviceProvider) -> Result<(AdapterHandle, u16), Error> {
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
    Ok((tunnel, service.port))
}

/// A fresh connection to the tunnel service at `port`, past its opening handshake.
async fn xpc_to(
    tunnel: &mut AdapterHandle,
    port: u16,
) -> Result<crate::remote::PairingXpc<StreamHandle>, Error> {
    let mut xpc = RemoteXpcClient::new(tunnel.connect(port).await?).await?;
    xpc.do_handshake().await?;
    let _ = xpc.recv_root().await;
    Ok(crate::remote::PairingXpc(xpc))
}

/// The device's copies of SideStore and LiveContainer, each its bundle ID and version.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoreApps {
    pub sidestore: Option<(String, String)>,
    pub livecontainer: Option<(String, String)>,
    /// That LiveContainer has SideStore inside.
    pub sidestore_inside: bool,
}

impl StoreApps {
    fn among(apps: &HashMap<String, Value>) -> Self {
        let mut found = Self::default();
        // In order, so that of two copies (each from its own Apple ID) it's always the same one.
        for (id, info) in apps.iter().collect::<BTreeMap<_, _>>() {
            let Some(keys) = info.as_dictionary() else {
                continue;
            };
            let version = keys
                .get("CFBundleShortVersionString")
                .and_then(Value::as_string);
            let Some(version) = version else { continue };
            let copy = Some((id.clone(), version.to_owned()));
            // By its own ID only: the extra copies it makes of itself (`com.kdt.LiveContainer2`) are other apps.
            let after = id.strip_prefix("com.kdt.livecontainer");
            if after.is_some_and(|team| team.is_empty() || team.starts_with('.')) {
                found.livecontainer = copy;
                // Its makers have only the one with SideStore inside open `sidestore` links.
                found.sidestore_inside = opens(keys, "sidestore");
            } else if SignerApp::from_bundle_identifier_or_name(Some(id), shown_name(info))
                == SignerApp::SideStore
            {
                found.sidestore = copy;
            }
        }
        found
    }
}

/// Whether an app opens links that start with `scheme`.
fn opens(info: &Dictionary, scheme: &str) -> bool {
    let kinds = info.get("CFBundleURLTypes").and_then(Value::as_array);
    let schemes = kinds
        .into_iter()
        .flatten()
        .filter_map(|kind| kind.as_dictionary()?.get("CFBundleURLSchemes")?.as_array());
    schemes.flatten().any(|s| s.as_string() == Some(scheme))
}

/// The name an app shows under its icon.
pub(crate) fn shown_name(info: &Value) -> Option<String> {
    let info = info.as_dictionary()?;
    let name = ["CFBundleDisplayName", "CFBundleName", "CFBundleExecutable"]
        .iter()
        .find_map(|key| info.get(key)?.as_string())?;
    Some(name.to_owned())
}

/// Writes `bytes` to `path` in the Documents folder of the app `identifier`, making the folders above it.
async fn write_into_app(
    link: &DeviceLink,
    identifier: &str,
    path: &str,
    bytes: &[u8],
) -> Result<(), Error> {
    let mut documents = link
        .house_arrest()
        .await?
        .vend_documents(identifier)
        .await?;
    write_file(&mut documents, path, bytes).await
}

async fn write_file(files: &mut AfcClient, path: &str, bytes: &[u8]) -> Result<(), Error> {
    for folder in folders_above(path) {
        files.mk_dir(&folder).await?;
    }
    files
        .open(path, AfcFopenMode::Wr)
        .await?
        .write_entire(bytes)
        .await?;
    Ok(())
}

/// By the names SideStore 0.7 reads them under (its `UserDefaults+AltStore.swift`).
fn sidestore_settings() -> Result<Vec<u8>, Error> {
    let settings = Dictionary::from_iter([
        ("enableEMPforWireguard", Value::from(true)),
        ("useOnDeviceAnisette", false.into()),
        ("menuAnisetteURL", "https://mac-ani.jkcoxson.com".into()),
        ("customAnisetteClientInfo", CURRENT_MAC_CLIENT_INFO.into()),
    ]);
    let mut bytes = Vec::new();
    Value::Dictionary(settings).to_writer_binary(&mut bytes)?;
    Ok(bytes)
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

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Said {
    pub name: String,
    pub tablet: bool,
    pub apple_tv: bool,
    pub system: Option<String>,
}

impl Said {
    /// `kind` is its `DeviceClass` or `ProductType` ("iPad13,4", "AppleTV14,1").
    pub fn new(name: &str, kind: Option<&str>) -> Self {
        let is = |family| kind.is_some_and(|k| k.starts_with(family));
        Self {
            name: name.into(),
            tablet: is("iPad"),
            apple_tv: is("AppleTV"),
            system: None,
        }
    }
}

/// The device's name and what it is; none after `limit`, so one phone can't hold up the list, and none if `is` is
/// given and the device isn't that one (another answering at its address).
pub(crate) async fn name_of(
    provider: &dyn IdeviceProvider,
    limit: Duration,
    is: Option<&str>,
) -> Option<Said> {
    let ask = async {
        let mut lockdown = LockdownClient::connect(provider).await?;
        let values = lockdown.get_value(None, None).await?;
        let value = |key| values.as_dictionary()?.get(key)?.as_string();
        // Over Wi-Fi a phone gives no DeviceClass outside a session, but always a ProductType ("iPad13,4").
        let kind = value("DeviceClass").or(value("ProductType"));
        let mut said = Said::new(value("DeviceName").unwrap_or_default(), kind);
        said.system = value("ProductVersion").map(str::to_owned);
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
        Ok::<_, Error>(right.then_some(said))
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
    crate::log_mask::hide(&found.name);
    Some(found)
}

/// The device with this UDID, or that usbmuxd knows by this number.
pub async fn get_device_for_id(named: &str) -> Result<Device, Error> {
    let devices = service_devices(&usbmuxd()).await?;
    let found = the_one_named(devices, named);
    let found = found.ok_or_else(|| Error::Other(format!("Device {named} not found")))?;
    Ok(Device::new(found).await)
}

/// The cable's entry first: a phone on both is listed twice.
fn the_one_named(devices: Vec<UsbmuxdDevice>, named: &str) -> Option<UsbmuxdDevice> {
    let is_named = |d: &UsbmuxdDevice| d.udid == named || d.device_id.to_string() == named;
    let found = devices
        .into_iter()
        .filter(|d| !crate::left_out(d) && is_named(d));
    found.min_by_key(|d| !matches!(d.connection_type, Connection::Usb))
}

/// Where this Mac keeps the iPhone apps installed on it.
const MAC_APPS: &str = "/Applications/iOS";

/// An app on a device.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstalledCopy {
    pub id: String,
    /// The App ID it was signed as, with the team's prefix.
    pub signed_as: String,
    pub executable: String,
    /// Its bundle name, and the name under its icon when that's another.
    pub name: String,
    pub shown: String,
    /// Its short version and build.
    #[serde(skip)]
    pub version: (String, String),
}

impl InstalledCopy {
    /// From its Info.plist, `Entitlements` among its keys as a device gives them.
    pub(crate) fn of_info(info: &Dictionary) -> Option<Self> {
        let text = |info: &Dictionary, key: &str| Some(info.get(key)?.as_string()?.to_owned());
        let get = |key: &str| text(info, key).unwrap_or_default();
        let entitlements = info.get("Entitlements").and_then(Value::as_dictionary);
        Some(Self {
            id: text(info, "CFBundleIdentifier")?,
            signed_as: entitlements
                .and_then(|e| text(e, "application-identifier"))
                .unwrap_or_default(),
            executable: get("CFBundleExecutable"),
            name: get("CFBundleName"),
            shown: get("CFBundleDisplayName"),
            version: (get("CFBundleShortVersionString"), get("CFBundleVersion")),
        })
    }

    /// The signed app in the folder `app`.
    pub(crate) fn of_folder(app: &Path) -> Option<Self> {
        let info = plist::from_file(app.join("Info.plist")).ok()?;
        Self::of_info(&signed(app, info))
    }

    /// The name people know it by.
    pub fn known_as(&self) -> &str {
        let names = [&self.shown, &self.name, &self.id];
        names
            .into_iter()
            .find(|n| !n.is_empty())
            .unwrap_or(&self.id)
    }
}

/// `info`, the Info.plist of the app in the folder `app`, with the entitlements its program was signed with.
fn signed(app: &Path, mut info: Dictionary) -> Dictionary {
    let program = info.get("CFBundleExecutable").and_then(Value::as_string);
    let program = program.and_then(|name| crate::bundle::program_in(app, name).ok()?);
    let program = program.and_then(|path| sidelight_core::MachO::new(path).ok());
    if let Some(entitlements) = program.and_then(|p| p.entitlements().clone()) {
        info.insert("Entitlements".into(), entitlements.into());
    }
    info
}

fn id_of(info: &Dictionary) -> &str {
    let id = info.get("CFBundleIdentifier").and_then(Value::as_string);
    id.unwrap_or_default()
}

/// This Mac's copies of `ids` in `root`, as a phone tells of its own.
pub(crate) fn mac_infos(root: &Path, ids: &[String]) -> Result<Vec<Dictionary>, Error> {
    let theirs = |id: &str| ids.iter().any(|wanted| wanted == id);
    let found = mac_apps(root)?.filter(|(_, info)| theirs(id_of(info)));
    Ok(found.map(|(app, info)| signed(&app, info)).collect())
}

/// The iPhone apps installed on this Mac in `root`: each one's folder in its wrapper, and its Info.plist. An error when
/// `root` can't be read.
fn mac_apps(root: &Path) -> Result<impl Iterator<Item = (PathBuf, Dictionary)>, Error> {
    let wrappers = match std::fs::read_dir(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None, // no app installed yet
        wrappers => Some(wrappers?),
    };
    Ok(wrappers
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let app = entry.path().join("WrappedBundle");
            Some((app.clone(), plist::from_file(app.join("Info.plist")).ok()?))
        }))
}

/// Installs an iPhone app on this Mac (Apple silicon) in `/Applications/iOS`, wrapped the way macOS runs
/// them: `<name>/Wrapper/<name>`, with `<name>/WrappedBundle` a link to it.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub async fn install_app_mac(app_path: &PathBuf) -> Result<(), Error> {
    put_on_mac(Path::new(MAC_APPS), app_path).await
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) async fn put_on_mac(root: &Path, app_path: &Path) -> Result<(), Error> {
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

    fs::create_dir_all(root).await?;
    let info: Dictionary = plist::from_file(app_path.join("Info.plist"))?;
    let installed = mac_place(root, name, id_of(&info))?;
    let old = installed.clone();
    let _ = tokio::task::spawn_blocking(move || crate::remove_all(&old)).await;
    let failed = |_| Error::BundleFailedToCopy(installed.to_string_lossy().into_owned());
    fs::rename(&wrapped, &installed).await.map_err(failed)?;
    Ok(())
}

/// Where the app goes in `root`: in place of the copy with its bundle ID; else under its folder's own name, numbered
/// while another app has that, as many apps' folders are named the same (`Runner.app`).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn mac_place(root: &Path, name: &std::ffi::OsStr, bundle_id: &str) -> Result<PathBuf, Error> {
    let theirs = mac_apps(root)?.find(|(_, info)| id_of(info) == bundle_id);
    if let Some(wrapper) = theirs.as_ref().and_then(|(app, _)| app.parent()) {
        return Ok(wrapper.to_path_buf());
    }
    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy();
    let numbered = (2..).map(|n| root.join(format!("{stem} {n}.app")));
    let free = std::iter::once(root.join(name))
        .chain(numbered)
        .find(|place| place.symlink_metadata().is_err());
    Ok(free.unwrap_or_else(|| root.join(name)))
}

/// Elsewhere, there is nothing to install on.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub async fn install_app_mac(_app_path: &PathBuf) -> Result<(), Error> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        CURRENT_MAC_CLIENT_INFO, Connection, Device, Dictionary, StoreApps, UsbmuxdDevice, Value,
        folders_above, sidestore_settings, the_one_named,
    };
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    use super::{InstalledCopy, Path, PathBuf, mac_apps};

    /// The app's own Info.plist decides which device it goes on: an Apple TV app may be marked only by its family, and
    /// an iPhone app may list the Apple TV's family too.
    #[test]
    fn an_app_goes_on_its_own_kind_of_device_only() {
        let app = |platform: Option<&str>, families: &[u64]| {
            let families = families.iter().map(|f| Value::from(*f)).collect();
            let mut info = Dictionary::from_iter([("UIDeviceFamily", Value::Array(families))]);
            if let Some(name) = platform {
                info.insert("DTPlatformName".into(), name.into());
            }
            info
        };
        let phone = Device::saved("Phone", "U1", false, false);
        let mac = Device::saved("Mac", "U2", true, false);
        let tv = Device::saved("TV", "U3", false, true);
        for (info, for_tv) in [
            (app(Some("iphoneos"), &[1, 2]), false),
            (app(Some("iphoneos"), &[1, 2, 3]), false),
            (app(None, &[1]), false),
            (app(None, &[1, 2, 3]), false),
            (Dictionary::new(), false),
            (app(Some("appletvos"), &[3]), true),
            (app(None, &[3]), true),
        ] {
            let (on_tv, elsewhere) = match for_tv {
                true => (None, Some("error_app_only_for_tv")),
                false => (Some("error_app_not_for_tv"), None),
            };
            assert_eq!(tv.refuses(&info), on_tv, "{info:?}");
            assert_eq!(phone.refuses(&info), elsewhere, "{info:?}");
            assert_eq!(mac.refuses(&info), elsewhere, "{info:?}");
        }
    }

    #[test]
    fn sidestore_and_livecontainer_are_told_apart_on_the_device() {
        // SideStore and AltStore write `ALTAppGroups` and a link of their own into every app they install.
        let app = |id: &str, name: &str, links: &[&str]| {
            let links = links.iter().map(|link| {
                let schemes = Value::Array(vec![(*link).into()]);
                Value::Dictionary(Dictionary::from_iter([("CFBundleURLSchemes", schemes)]))
            });
            let keys = Dictionary::from_iter([
                ("CFBundleDisplayName", name.into()),
                ("CFBundleShortVersionString", "3.8.0".into()),
                ("ALTAppGroups", Value::Array(Vec::new())),
                ("CFBundleURLTypes", Value::Array(links.collect())),
            ]);
            (id.to_string(), Value::Dictionary(keys))
        };
        let id = |copy: Option<(String, String)>| copy.map(|(id, _)| id);
        let side = "com.SideStore.SideStore.ABCDE12345";
        let live = "com.kdt.livecontainer.ABCDE12345";

        let both = [
            app(side, "SideStore", &["sidestore"]),
            app(live, "LiveContainer", &["livecontainer", "sidestore"]),
        ];
        let found = StoreApps::among(&both.into());
        assert_eq!(id(found.sidestore).as_deref(), Some(side));
        assert_eq!(id(found.livecontainer).as_deref(), Some(live));
        assert!(found.sidestore_inside);

        let second = "com.kdt.LiveContainer2.ABCDE12345";
        let plain = [
            app(
                live,
                "LiveContainer",
                &["livecontainer", "sidestore-com.kdt.livecontainer"],
            ),
            app(second, "LiveContainer2", &["sidestore"]),
            app("com.example.game", "Game", &[]),
        ];
        let found = StoreApps::among(&plain.into());
        assert_eq!(id(found.livecontainer).as_deref(), Some(live));
        assert!(found.sidestore.is_none() && !found.sidestore_inside);

        for _ in 0..20 {
            let copies = ["AAAAA11111", "ZZZZZ99999", "MMMMM55555"];
            let copies = copies.map(|team| {
                let id = format!("com.SideStore.SideStore.{team}");
                app(&id, "SideStore", &["sidestore"])
            });
            let found = id(StoreApps::among(&copies.into()).sidestore);
            assert_eq!(found.as_deref(), Some("com.SideStore.SideStore.ZZZZZ99999"));
        }
    }

    #[test]
    fn a_device_is_named_by_its_udid_or_number_the_cable_first() {
        let wifi = Connection::Network("192.168.1.20".parse().unwrap());
        let phone = |device_id, udid: &str, connection_type| UsbmuxdDevice {
            connection_type,
            udid: udid.into(),
            device_id,
        };
        let listed = vec![
            phone(3, "00008112-A", Connection::Usb),
            phone(4, "00008150-B", wifi),
            phone(5, "00008150-B", Connection::Usb),
        ];
        let on_wifi = cfg!(target_os = "macos").then_some(4); // elsewhere Sidelight finds those itself
        let number = |named| the_one_named(listed.clone(), named).map(|d| d.device_id);
        let found = ["00008150-B", "4", "00008112-A", "00008150"].map(number);
        assert_eq!(found, [Some(5), on_wifi, Some(3), None]);
    }

    #[test]
    fn a_device_with_no_name_is_shown_as_its_kind() {
        let mut device = Device::saved(" ", "UDID", false, false);
        assert_eq!(device.shown_name(), "iPhone");
        device.tablet = true;
        assert_eq!(device.shown_name(), "iPad");
        device.apple_tv = true;
        assert_eq!(device.shown_name(), "Apple TV");
        assert_eq!(device.to_string(), "[Apple TV] Apple TV");
        device.name = "Den".into();
        assert_eq!(device.shown_name(), "Den");
        assert!(!device.asks_trust(), "an Apple TV has no Trust to tap");
        device.apple_tv = false;
        assert!(device.asks_trust());
        let by_code = Device::coded("Den".into(), "U1".into(), (false, false), None);
        assert!(!by_code.asks_trust(), "its code did that already");
    }

    /// An app's folder `name` in `dir`, with `keys` in its Info.plist.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn app_folder(dir: &Path, name: &str, keys: &[(&str, &str)]) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(&app).unwrap();
        let info = Dictionary::from_iter(keys.iter().copied());
        let info = plist::Value::from(info);
        info.to_file_xml(app.join("Info.plist")).unwrap();
        app
    }

    /// This Mac's apps are told apart by their bundle IDs: two with one folder name go side by side, and the same one
    /// again takes its own place, whatever its folder is called.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn an_app_on_this_mac_only_ever_replaces_itself() {
        let dir = crate::Stage::new("mac-apps").unwrap();
        let (root, from) = (dir.path().join("iOS"), dir.path().join("from"));
        let put = async |folder: &str, id: &str, version: &str| {
            let keys = [
                ("CFBundleIdentifier", id),
                ("CFBundleShortVersionString", version),
            ];
            let app = app_folder(&from, folder, &keys);
            super::put_on_mac(&root, &app).await.unwrap();
        };
        put("Runner.app", "com.example.one", "1").await;
        put("Runner.app", "com.example.two", "1").await;
        // One a tweak Locked in the Finder went into, up to 1.4.2.
        crate::ours::tests::lock(&root.join("Runner.app/Wrapper/Runner.app/Info.plist"), true);
        put("Runner-kept.app", "com.example.one", "2").await;
        let mut there: Vec<_> = mac_apps(&root)
            .unwrap()
            .map(|(app, info)| {
                let copy = InstalledCopy::of_info(&info).unwrap();
                let folder = app.parent().unwrap().file_name().unwrap();
                (
                    folder.to_string_lossy().into_owned(),
                    copy.id,
                    copy.version.0,
                )
            })
            .collect();
        there.sort();
        let row = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(
            there,
            [
                row("Runner 2.app", "com.example.two", "1"),
                row("Runner.app", "com.example.one", "2"),
            ]
        );
    }

    /// A phone reached through a tunnel that says `facts` of itself; nothing answers at its other end.
    fn tunnelled(facts: &[(&str, Value)]) -> Device {
        let (ours, _) = tokio::io::duplex(64);
        let here = std::net::Ipv4Addr::LOCALHOST.into();
        let adapter = idevice::tcp::adapter::Adapter::new(Box::new(ours), here, here);
        let services = idevice::rsd::RsdHandshake {
            services: Default::default(),
            protocol_version: 1,
            properties: facts
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            uuid: String::new(),
        };
        let mut phone = Device::saved("Phone", "U1", false, false);
        phone.tunnel = Some(crate::remote::TunnelLink::new(
            adapter.to_async_handle(),
            services,
        ));
        phone
    }

    #[tokio::test]
    async fn a_phone_on_a_tunnel_says_what_it_is_there() {
        let phone = tunnelled(&[("ProductType", "iPhone18,3".into())]);
        assert_eq!(phone.product_type().await.unwrap(), "iPhone18,3");
        let quiet = tunnelled(&[]);
        assert!(quiet.product_type().await.is_err());
        assert_eq!(quiet.developer_mode().await, None);
    }

    #[tokio::test]
    async fn a_phone_on_a_tunnel_gives_its_saved_pairing_as_it_is() {
        let dir = std::env::temp_dir().join(format!("sidelight-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved = idevice::remote_pairing::RpPairingFile::generate("host").to_bytes();
        std::fs::write(dir.join("plume_U1.plist"), &saved).unwrap();
        let phone = tunnelled(&[]);
        let given = phone.remote_pairing("test", dir.clone(), || panic!("no Trust is asked for"));
        let given = given.await.map(|pairing| pairing.to_bytes());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(given.unwrap(), saved);
    }

    #[tokio::test]
    async fn a_phone_that_cant_be_asked_is_never_one_without_the_app() {
        let phone = Device::saved("Phone", "U1", false, false);
        assert!(phone.installed_copies(vec!["com.a".into()]).await.is_err());
        assert!(phone.installed_keychain("com.a").await.is_err());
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

    #[test]
    fn sidestore_starts_with_wireguard_on_and_a_sign_in_apple_accepts() {
        let settings: Dictionary = plist::from_bytes(&sidestore_settings().unwrap()).unwrap();
        let on = |key: &str| settings[key].as_boolean();
        assert_eq!(on("enableEMPforWireguard"), Some(true));
        assert_eq!(on("useOnDeviceAnisette"), Some(false));
        // The Mac Sidelight signs in as: Apple has refused SideStore's own (docs/sign-in.md).
        let client = settings["customAnisetteClientInfo"].as_string();
        assert_eq!(client, Some(CURRENT_MAC_CLIENT_INFO));
    }
}
