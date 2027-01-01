//! What a device paired by a code shares, whichever kind it is: its pairing and the list it's on, and the way to it by
//! Bonjour and the RemotePairing tunnel (docs/apple-tv.md). The pairing itself is `apple_tv.rs`'s.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::{Stream, StreamExt};
use idevice::ReadWrite;
use idevice::remote_pairing::{PeerDevice, RpPairingFile};
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use sidelight_core::{DeviceName, read_or_set_aside, read_saved, replace_file};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};

use crate::remote::{TunnelLink, open_tunnel};
use crate::{Device, Error};

/// What a device offers to the computers paired with it.
const PAIRED: &str = "_remotepairing._tcp.local.";
/// The devices paired with this computer by a code, in the data folder. Each one's pairing is beside them as
/// `plume_<udid>.plist`. Phones have a list of their own: an older Sidelight would show one on the TVs' as an Apple TV.
pub(crate) const TVS: &str = "apple-tvs.json";
const PHONES: &str = "paired-phones.json";
/// How long a search of the network waits for answers.
pub const SEARCH: Duration = Duration::from_secs(4);

/// How long a locked phone may go unheard while it dozes.
pub const DOZES: Duration = crate::wifi::awake::WAKE_WAIT;

/// A device paired with this computer by a code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Paired {
    pub udid: String,
    pub name: DeviceName,
    pub model: String,
}

impl Paired {
    /// An iPhone or iPad, by its model. Anything else is an Apple TV: older lists hold some with no model, or a board's
    /// name.
    pub(crate) fn phone(&self) -> bool {
        ["iPhone", "iPad", "iPod"]
            .iter()
            .any(|kind| self.model.starts_with(kind))
    }

    /// Whether it's an Apple TV, and whether an iPad.
    fn kind(&self) -> (bool, bool) {
        (!self.phone(), self.model.starts_with("iPad"))
    }

    /// The device as a place to install, not yet reached (`reach` opens its tunnel).
    pub fn device(&self) -> Device {
        self.reached(None)
    }

    pub(crate) fn reached(&self, tunnel: Option<TunnelLink>) -> Device {
        Device::coded(self.name.clone(), self.udid.clone(), self.kind(), tunnel)
    }

    pub fn shown_name(&self) -> &str {
        let (apple_tv, tablet) = self.kind();
        self.name.or_kind(apple_tv, tablet)
    }
}

pub(crate) fn pairing_path(dir: &Path, udid: &str) -> PathBuf {
    dir.join(format!("plume_{udid}.plist"))
}

/// The Apple TVs this computer has paired with, from `dir`.
pub fn tvs(dir: &Path) -> Vec<Paired> {
    listed(dir, TVS)
}

/// The iPhones and iPads it has paired with by a code.
pub fn phones(dir: &Path) -> Vec<Paired> {
    listed(dir, PHONES)
}

pub fn all(dir: &Path) -> Vec<Paired> {
    let mut all = tvs(dir);
    all.extend(phones(dir));
    all
}

fn listed(dir: &Path, list: &str) -> Vec<Paired> {
    let saved = read_saved(&dir.join(list));
    saved.ok().flatten().unwrap_or_default()
}

/// A list to be changed and saved: one that can't be read just now is left alone, and a damaged one kept aside.
fn to_change(dir: &Path, list: &str) -> Result<Vec<Paired>, Error> {
    Ok(read_or_set_aside(&dir.join(list))?.or_new()?)
}

pub(crate) fn save(dir: &Path, list: &str, devices: &[Paired]) -> Result<(), Error> {
    let json = serde_json::to_vec_pretty(devices).map_err(|e| Error::Other(e.to_string()))?;
    Ok(replace_file(&dir.join(list), &json)?)
}

/// Keeps a device just paired: its pairing first, then its place on its kind's list.
pub(crate) fn remember(dir: &Path, one: &Paired, pairing: &[u8]) -> Result<(), Error> {
    let list = match one.phone() {
        true => PHONES,
        false => TVS,
    };
    replace_file(&pairing_path(dir, &one.udid), pairing)?;
    let mut devices = to_change(dir, list)?;
    devices.retain(|old| old.udid != one.udid);
    devices.push(one.clone());
    save(dir, list, &devices)
}

/// Forgets a device: off its list, its pairing moved to `bin` (the device keeps listing Sidelight until it's removed
/// there too: Remote App and Devices on a TV, Developer Mode on a phone).
pub fn forget(
    dir: &Path,
    udid: &str,
    bin: impl Fn(&Path) -> Result<(), Error>,
) -> Result<(), Error> {
    let holds = |devices: &[Paired]| devices.iter().any(|one| one.udid == udid);
    for list in [PHONES, TVS] {
        let without = |saved: Option<Vec<Paired>>| !saved.is_some_and(|devices| holds(&devices));
        if read_saved(&dir.join(list)).is_ok_and(without) {
            continue; // the other list is left as it is
        }
        let mut devices = to_change(dir, list)?;
        let held = holds(&devices);
        devices.retain(|one| one.udid != udid);
        save(dir, list, &devices)?;
        if held {
            break;
        }
    }
    let pairing = pairing_path(dir, udid);
    if pairing.exists() {
        bin(&pairing)?;
    }
    Ok(())
}

/// Reaches a paired device on this network: finds its door by the tag only its pairing can read, opens the tunnel,
/// and gives the device as a place to install that uses it. The tunnel lasts while this runtime runs.
pub async fn reach(dir: &Path, one: &Paired) -> Result<Device, Error> {
    let mut pairing = RpPairingFile::read_from_file(pairing_path(dir, &one.udid))
        .await
        .map_err(|_| Error::Other(format!("{} isn't paired with Sidelight", one.shown_name())))?;
    let doors = find(&pairing, None).await.map_err(|_| {
        Error::Other(format!(
            "{} isn't on this network (it must be on, and on the same Wi-Fi as this computer)",
            one.shown_name()
        ))
    })?;
    let (tunnel, _) = open(doors, &mut pairing).await?;
    Ok(one.reached(Some(tunnel)))
}

/// `device` ready to use: one paired by a code is reached (its tunnel lasts while this runtime runs), and a
/// silent device asked again. One still silent isn't ready: Apple would have it for good with no name, as an iPhone.
pub async fn ready(dir: &Path, device: &Device) -> Result<Device, Error> {
    if let (true, Some(at)) = (device.silent(), &device.usbmuxd_device) {
        return heard(Device::new(at.clone()).await);
    }
    if !device.by_code() || device.tunnel.is_some() {
        return Ok(device.clone());
    }
    let one = all(dir)
        .into_iter()
        .find(|one| one.udid == device.udid)
        .ok_or_else(|| {
            Error::Other(format!(
                "{} isn't paired with Sidelight",
                device.shown_name()
            ))
        })?;
    reach(dir, &one).await
}

/// `ready`, once it's awake: a locked phone paired by a code dozes, off the network but for short wakes.
/// `asleep` is told once if it has to be waited for.
pub async fn ready_once_awake(
    dir: &Path,
    device: &Device,
    asleep: impl Fn(),
) -> Result<Device, Error> {
    if !device.phone_by_code() || device.tunnel.is_some() {
        return ready(dir, device).await;
    }
    let paired = || pairing_path(dir, &device.udid).exists();
    once_awake(paired, asleep, async || ready(dir, device).await).await
}

/// `attempt` until it works, the phone has gone unheard for `DOZES`, or waiting can't help: it isn't `paired`.
async fn once_awake<T>(
    paired: impl Fn() -> bool,
    asleep: impl Fn(),
    attempt: impl AsyncFn() -> Result<T, Error>,
) -> Result<T, Error> {
    let until = Instant::now() + DOZES;
    let mut waited = false;
    loop {
        match attempt().await {
            Err(Error::PairingRefused) => return Err(Error::PairingRefused),
            Err(e) if paired() && Instant::now() < until => {
                if !std::mem::replace(&mut waited, true) {
                    log::info!("The device may be asleep, so its next wake is waited for: {e}");
                    asleep();
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            done => return done,
        }
    }
}

fn heard(device: Device) -> Result<Device, Error> {
    match device.silent() {
        true => Err(Error::Other(format!(
            "{} didn't answer: wake or unlock it, keep it near, then try again",
            device.shown_name()
        ))),
        false => Ok(device),
    }
}

/// The UDIDs of the paired devices answering on this network now.
pub async fn present(dir: &Path, wait: Duration) -> Result<Vec<String>, Error> {
    let tags: Vec<(String, Vec<u8>)> = all(dir)
        .into_iter()
        .filter_map(|one| {
            let bytes = std::fs::read(pairing_path(dir, &one.udid)).ok()?;
            let irk = RpPairingFile::from_bytes(&bytes).ok()?.alt_irk?;
            Some((one.udid, irk))
        })
        .collect();
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let found = browse(PAIRED, wait, |_| false).await?;
    Ok(tags
        .into_iter()
        .filter(|(_, irk)| found.iter().any(|service| tagged_for(service, irk)))
        .map(|(udid, _)| udid)
        .collect())
}

/// The paired door of the device `pairing` is for, at `near` if given (where it was just paired), else at each address it
/// gives: its Bonjour tag is checked against the pairing's key, so another device is never taken for it.
pub(crate) async fn find(
    pairing: &RpPairingFile,
    near: impl Into<Option<IpAddr>>,
) -> Result<Vec<SocketAddr>, Error> {
    let near = near.into();
    let irk = pairing
        .alt_irk()
        .ok_or_else(|| Error::Other("the pairing has no key for finding the device".into()))?
        .to_vec();
    let doors = |service: &ResolvedService| {
        let mut doors = addresses_of(service);
        let ours = tagged_for(service, &irk);
        doors.retain(|door| ours && near.is_none_or(|ip| door.ip() == ip));
        doors
    };
    let answers = |service: &ResolvedService| !doors(service).is_empty();
    let found = browse(PAIRED, Duration::from_secs(10), answers).await?;
    found
        .iter()
        .map(doors)
        .find(|doors| !doors.is_empty())
        .ok_or_else(|| Error::Other("the device isn't answering on this network".into()))
}

/// A connection to a device that ends when the device goes quiet (asleep, switched off), not waited on for good.
async fn connection(address: SocketAddr) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(address).await?;
    crate::wifi::notice_when_gone(&stream, false)?;
    Ok(stream)
}

/// A connection to the first of `addresses` that takes one: of a device's two, one may be out of reach.
pub(crate) async fn connect_first(addresses: &[SocketAddr]) -> std::io::Result<TcpStream> {
    let mut failed = std::io::ErrorKind::NotFound.into();
    for address in addresses {
        match timeout(Duration::from_secs(5), connection(*address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => failed = e,
            Err(_) => failed = std::io::ErrorKind::TimedOut.into(),
        }
    }
    Err(failed)
}

/// Opens the tunnel through the first of `doors` that answers, and reads the device's UDID from its service list.
pub(crate) async fn open(
    doors: Vec<SocketAddr>,
    pairing: &mut RpPairingFile,
) -> Result<(TunnelLink, String), Error> {
    let door = doors.first().map_or(0, SocketAddr::port);
    let connect = move |port: u16| {
        let at: Vec<_> = doors.iter().map(|d| (d.ip(), port).into()).collect();
        async move { Ok(Box::new(connect_first(&at).await?) as Box<dyn ReadWrite>) }
    };
    let tunnel = open_tunnel(connect, door, pairing).await?;
    let udid = tunnel
        .0
        .lock()
        .await
        .1
        .properties
        .get("UniqueDeviceID")
        .and_then(|value| value.as_string())
        .map(str::to_owned)
        .ok_or_else(|| Error::Other("the device didn't give its UDID".into()))?;
    Ok((tunnel, udid))
}

fn tagged_for(service: &ResolvedService, irk: &[u8]) -> bool {
    match (text(service, "identifier"), text(service, "authTag")) {
        (Some(id), Some(tag)) => PeerDevice::validate_auth_tag(irk, &id, &tag),
        _ => false,
    }
}

pub(crate) fn text(service: &ResolvedService, key: &str) -> Option<String> {
    service.get_property_val_str(key).map(str::to_owned)
}

/// Where to reach the service, the likeliest first: IPv4, the network's own before a made-up 169.254 one, then IPv6
/// but not link-local (those need the network interface named too).
pub(crate) fn addresses_of(service: &ResolvedService) -> Vec<SocketAddr> {
    let mut addresses: Vec<IpAddr> = service
        .get_addresses()
        .iter()
        .map(|a| a.to_ip_addr())
        .filter(|ip| match ip {
            IpAddr::V4(_) => true,
            IpAddr::V6(v6) => !v6.is_unicast_link_local(),
        })
        .collect();
    addresses.sort_by_key(|ip| {
        let made_up = matches!(ip, IpAddr::V4(v4) if v4.is_link_local());
        (ip.is_ipv6(), made_up, *ip)
    });
    addresses.dedup(); // an IPv6 one comes once for each of this computer's connections
    let port = service.get_port();
    addresses
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

/// Every instance of `kind` resolved within `wait`, ending early once `enough` is true of one.
pub(crate) async fn browse(
    kind: &str,
    wait: Duration,
    enough: impl Fn(&ResolvedService) -> bool,
) -> Result<Vec<ResolvedService>, Error> {
    if crate::no_real_devices() {
        tokio::time::sleep(wait).await; // the pairing screen looks again as soon as a look ends
        return Ok(Vec::new());
    }
    let bonjour = |e: mdns_sd::Error| Error::Other(format!("Bonjour: {e}"));
    let daemon = ServiceDaemon::new().map_err(bonjour)?;
    let events = daemon.browse(kind).map_err(bonjour)?;
    let found = collect(events.into_stream(), Instant::now() + wait, enough).await;
    let _ = daemon.shutdown();
    Ok(found)
}

/// The instances `events` resolve until `end`, or until `enough` is true of one. Each is kept once, by its name: it's
/// announced again each time more is heard, as from a second network link (issue #96), with all that's known so far.
pub(crate) async fn collect(
    events: impl Stream<Item = ServiceEvent>,
    end: Instant,
    enough: impl Fn(&ResolvedService) -> bool,
) -> Vec<ResolvedService> {
    let mut events = std::pin::pin!(events);
    let mut found: Vec<ResolvedService> = Vec::new();
    while let Ok(Some(event)) = timeout_at(end, events.next()).await {
        if let ServiceEvent::ServiceResolved(service) = event {
            let done = enough(&service);
            match found
                .iter_mut()
                .find(|old| old.fullname == service.fullname)
            {
                Some(old) => *old = *service,
                None => found.push(*service),
            }
            if done {
                break;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sidelight-tv-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tv(udid: &str, name: &str) -> Paired {
        Paired {
            udid: udid.into(),
            name: name.into(),
            model: "AppleTV14,1".into(),
        }
    }

    /// Without this a TV that fell asleep during a refresh was waited on for good, and Auto Refresh with it.
    #[test]
    fn a_phone_is_labelled_wifi_and_a_tv_as_a_tv() {
        let label = |model: &str| {
            let (udid, name, model) = ("U1".into(), "Den".into(), model.into());
            Paired { udid, name, model }.device().to_string()
        };
        assert_eq!(label("iPhone18,3"), "[WiFi] Den");
        assert_eq!(label("AppleTV14,1"), "[Apple TV] Den");
    }

    #[tokio::test]
    async fn a_connection_to_a_tv_that_goes_quiet_ends() {
        let tv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = connection(tv.local_addr().unwrap()).await.unwrap();
        assert!(socket2::SockRef::from(&stream).keepalive().unwrap());
    }

    #[test]
    fn the_list_is_kept_and_forgotten() {
        let dir = dir("list");
        assert!(tvs(&dir).is_empty());
        save(
            &dir,
            TVS,
            &[
                tv("00008110-0000000000000001", "Living Room"),
                tv("00008110-0000000000000002", "Den"),
            ],
        )
        .unwrap();
        std::fs::write(pairing_path(&dir, "00008110-0000000000000001"), b"pairing").unwrap();
        assert_eq!(tvs(&dir).len(), 2);

        let binned = std::cell::RefCell::new(Vec::new());
        forget(&dir, "00008110-0000000000000001", |path| {
            binned.borrow_mut().push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(tvs(&dir), vec![tv("00008110-0000000000000002", "Den")]);
        assert_eq!(
            *binned.borrow(),
            vec![pairing_path(&dir, "00008110-0000000000000001")]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Replaced, not written over: a second name for the old list still finds it whole.
    #[test]
    fn the_list_of_tvs_is_saved_whole() {
        let dir = dir("whole");
        let one = [tv("00008110-0000000000000001", "Living Room")];
        save(&dir, TVS, &one).unwrap();
        let old = std::fs::read(dir.join(TVS)).unwrap();
        std::fs::hard_link(dir.join(TVS), dir.join("old")).unwrap();
        save(&dir, TVS, &[]).unwrap();
        assert_eq!(std::fs::read(dir.join("old")).unwrap(), old);
        assert!(tvs(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A damaged list is kept aside before a new one is written, and one that can't be read is left as it is.
    #[test]
    fn an_unreadable_list_of_tvs_is_never_written_over() {
        let dir = dir("damaged");
        std::fs::write(dir.join(TVS), b"[{\xff").unwrap();
        assert!(tvs(&dir).is_empty());
        assert!(to_change(&dir, TVS).unwrap().is_empty());
        let aside = std::fs::read(dir.join("apple-tvs.unreadable.json")).unwrap();
        assert_eq!(aside, b"[{\xff");
        std::fs::create_dir(dir.join(TVS)).unwrap(); // there, and not to be read
        assert!(to_change(&dir, TVS).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_list_of_tvs_caught_halfway_is_waited_for() {
        let dir = dir("halfway");
        let den = [tv("00008110-0000000000000002", "Den")];
        let whole = serde_json::to_string(&den).unwrap();
        for read in [|dir: &Path| to_change(dir, TVS).unwrap(), tvs] {
            let saving = sidelight_core::caught_halfway(&dir.join(TVS), &whole);
            assert_eq!(read(&dir), den);
            saving.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Registered now, it would be Apple's for good with no name, and an Apple TV as an iPhone.
    #[test]
    fn a_device_still_silent_is_not_ready() {
        let at = idevice::usbmuxd::UsbmuxdDevice {
            connection_type: idevice::usbmuxd::Connection::Usb,
            udid: "00008110-0000000000000005".into(),
            device_id: 6,
        };
        let silent = Device::described(Default::default(), at.clone(), None);
        let said = heard(silent).unwrap_err().to_string();
        assert!(said.contains("iPhone didn't answer"), "{said}");
        let tv = crate::device::Said::new("Attic", Some("AppleTV"));
        assert!(heard(Device::described(tv, at, None)).is_ok());
    }

    #[tokio::test]
    async fn only_an_apple_tv_not_reached_yet_is_reached() {
        let dir = dir("ready");
        let mac = Device::this_mac("This Mac".into(), "00008112-0000000000000009".into());
        assert_eq!(ready(&dir, &mac).await.unwrap().udid, mac.udid);
        let unknown = tv("00008110-0000000000000003", "Bedroom").device();
        let refused = ready(&dir, &unknown).await.unwrap_err().to_string();
        assert!(
            refused.contains("Bedroom isn't paired with Sidelight"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #73: it's reached as an iPhone is.
    #[tokio::test]
    async fn an_apple_tv_the_device_service_lists_needs_no_code() {
        let dir = dir("listed");
        let at = idevice::usbmuxd::UsbmuxdDevice {
            connection_type: idevice::usbmuxd::Connection::Network([192, 168, 1, 9].into()),
            udid: "00008110-0000000000000004".into(),
            device_id: 5,
        };
        let said = crate::device::Said::new("Attic", Some("AppleTV"));
        let device = Device::described(said, at, None);
        assert!(device.apple_tv && !device.by_code());
        assert_eq!(device.platform(), sidelight_core::developer::Platform::Tvos);
        let ready = ready(&dir, &device).await.unwrap();
        assert!(ready.apple_tv && ready.tunnel.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paired_tv_is_an_apple_tv_not_yet_reached() {
        let device = tv("00008110-0000000000000001", "Living Room").device();
        assert!(device.apple_tv);
        assert!(device.tunnel.is_none() && device.usbmuxd_device.is_none());
        assert_eq!(device.platform(), sidelight_core::developer::Platform::Tvos);
        assert_ne!(
            device.device_id,
            tv("00008110-0000000000000002", "Den").device().device_id
        );
    }
    fn phone(udid: &str, name: &str, model: &str) -> Paired {
        Paired {
            udid: udid.into(),
            name: name.into(),
            model: model.into(),
        }
    }

    /// Word for word as Sidelight 1.5.0 saves it.
    #[test]
    fn an_older_list_of_tvs_still_reads() {
        let dir = dir("older");
        let saved = r#"[
  {
    "udid": "00008110-0000000000000001",
    "name": "Living Room",
    "model": "AppleTV14,1"
  }
]"#;
        std::fs::write(dir.join("apple-tvs.json"), saved).unwrap();
        let living = tv("00008110-0000000000000001", "Living Room");
        assert_eq!(tvs(&dir), [living.clone()]);
        assert_eq!(all(&dir), [living.clone()]);
        remember(&dir, &living, b"pairing").unwrap();
        let again = std::fs::read_to_string(dir.join("apple-tvs.json")).unwrap();
        assert_eq!(again, saved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An older Sidelight shows whatever is on the TVs' list as an Apple TV.
    #[test]
    fn a_phone_is_never_written_into_the_tvs_list() {
        let dir = dir("phones");
        let iphone = phone("00008150-0000000000000006", "Pocket", "iPhone18,3");
        remember(&dir, &iphone, b"first").unwrap();
        remember(&dir, &iphone, b"second").unwrap();
        assert!(!dir.join("apple-tvs.json").exists());
        assert_eq!(phones(&dir), [iphone.clone()]);
        let pairing = pairing_path(&dir, &iphone.udid);
        assert_eq!(std::fs::read(&pairing).unwrap(), b"second");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&pairing).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let den = tv("00008110-0000000000000002", "Den");
        remember(&dir, &den, b"pairing").unwrap();
        assert_eq!((tvs(&dir), phones(&dir)), (vec![den], vec![iphone]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_list_of_phones_is_kept_aside() {
        let dir = dir("damaged-phones");
        std::fs::write(dir.join("paired-phones.json"), b"[{\"udid\":").unwrap();
        assert!(phones(&dir).is_empty());
        let ipad = phone("00008132-0000000000000007", "Slate", "iPad16,3");
        remember(&dir, &ipad, b"pairing").unwrap();
        let aside = std::fs::read(dir.join("paired-phones.unreadable.json")).unwrap();
        assert_eq!(aside, b"[{\"udid\":");
        assert_eq!(phones(&dir), [ipad]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_model_gives_the_kind() {
        let kind = |model: &str| {
            let one = phone("00008132-0000000000000007", "", model);
            let device = one.device();
            assert!(device.by_code() && device.tunnel.is_none());
            assert_eq!(one.shown_name(), device.shown_name());
            (device.apple_tv, device.tablet)
        };
        assert_eq!(kind("AppleTV14,1"), (true, false));
        assert_eq!(kind("iPad16,3"), (false, true));
        assert_eq!(kind("iPhone18,3"), (false, false));
        // Older lists hold a TV that gave no model, or its board's name.
        assert_eq!((kind(""), kind("J255AP")), ((true, false), (true, false)));
    }

    #[test]
    fn forgetting_a_phone_leaves_the_tvs() {
        let dir = dir("forget-phone");
        let iphone = phone("00008150-0000000000000006", "Pocket", "iPhone18,3");
        remember(&dir, &iphone, b"pairing").unwrap();
        // Even one that's damaged: it isn't set aside for a phone's sake.
        std::fs::write(dir.join("apple-tvs.json"), b"[{").unwrap();
        let binned = std::cell::RefCell::new(Vec::new());
        forget(&dir, &iphone.udid, |path| {
            binned.borrow_mut().push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert!(phones(&dir).is_empty());
        assert_eq!(*binned.borrow(), [pairing_path(&dir, &iphone.udid)]);
        assert_eq!(std::fs::read(dir.join("apple-tvs.json")).unwrap(), b"[{");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A list that can't be read may hold the device, so it isn't half forgotten.
    #[test]
    fn nothing_is_binned_while_a_list_cannot_be_read() {
        let dir = dir("forget-locked");
        std::fs::create_dir(dir.join("paired-phones.json")).unwrap(); // there, and not to be read
        let gone = forget(&dir, "00008150-0000000000000006", |_| {
            panic!("binned a pairing still listed")
        });
        assert!(gone.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An iPhone locked for 16 minutes was on the network five times, for under a minute, up to 3 1/2 minutes apart.
    #[tokio::test(start_paused = true)]
    async fn a_dozing_phone_is_waited_for_but_not_one_that_refuses() {
        let (start, tries) = (Instant::now(), std::cell::Cell::new(0));
        let asleep_for = async |minutes: u64| {
            tokio::time::sleep(Duration::from_secs(10)).await;
            match start.elapsed() > Duration::from_secs(60 * minutes) {
                true => Ok(()),
                false => Err(Error::Other("not on this network".into())),
            }
        };
        let told = std::cell::Cell::new(0);
        let tell = || told.set(told.get() + 1);
        once_awake(|| true, tell, async || asleep_for(9).await)
            .await
            .unwrap();
        assert_eq!(told.get(), 1, "told once, though it was tried many times");
        once_awake(|| true, tell, async || asleep_for(9).await)
            .await
            .unwrap();
        assert_eq!(told.get(), 1, "awake, there's nothing to tell");
        let since = Instant::now();
        let gone = once_awake(|| true, || {}, async || asleep_for(90).await).await;
        assert!(gone.is_err() && since.elapsed() < Duration::from_secs(11 * 60));

        for (paired, error) in [
            (true, Error::PairingRefused),
            (false, Error::Other("".into())),
        ] {
            tries.set(0);
            let error = std::cell::Cell::new(Some(error));
            let refused = once_awake(
                || paired,
                tell,
                async || {
                    tries.set(tries.get() + 1);
                    Err::<(), _>(error.take().unwrap())
                },
            );
            assert!(refused.await.is_err());
            assert_eq!((tries.get(), told.get()), (1, 1), "nothing to wait for");
        }
    }

    #[tokio::test(start_paused = true)] // the search's 10 seconds pass at once
    async fn errors_name_the_phone_not_an_apple_tv() {
        let dir = dir("errors");
        let iphone = phone("00008150-0000000000000006", "", "iPhone18,3");
        let unpaired = reach(&dir, &iphone).await.unwrap_err().to_string();
        assert!(
            unpaired.ends_with("iPhone isn't paired with Sidelight"),
            "{unpaired}"
        );
        let mut pairing = RpPairingFile::generate("sidelight-test");
        for key in [None, Some(vec![7; 16])] {
            pairing.alt_irk = key;
            let lost = find(&pairing, None).await.unwrap_err().to_string();
            assert!(!lost.contains("TV"), "{lost}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
