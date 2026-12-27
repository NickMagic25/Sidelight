//! Apple TVs. Few are on Apple's device service (usbmuxd), so Sidelight pairs with one itself, by the code on its
//! Remote App and Devices page, finds it by Bonjour, and reaches it through the RemotePairing tunnel, as Xcode does
//! (docs/apple-tv.md).

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::{Stream, StreamExt};
use idevice::ReadWrite;
use idevice::remote_pairing::{PeerDevice, RemotePairingClient, RpPairingFile, RpPairingSocket};
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use sidelight_core::{DeviceName, read_or_set_aside, read_saved, replace_file};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};

use crate::remote::{TunnelLink, open_tunnel};
use crate::{Device, Error};

mod package;
#[cfg(unix)]
pub mod server;

pub use package::saved_package;

/// What a TV on its pairing page offers on the network.
const PAIRING_PAGE: &str = "_remotepairing-manual-pairing._tcp.local.";
/// What a TV offers to the computers paired with it (iPhones and iPads offer it too).
const PAIRED: &str = "_remotepairing._tcp.local.";
/// The TVs paired with this computer, in the data folder. Each one's pairing is beside it as `plume_<udid>.plist`,
/// named as a phone's is.
const LIST: &str = "apple-tvs.json";
/// Each server pairing is independent of the desktop and uses a distinct host name.
enum PairAs {
    Desktop,
    #[cfg(unix)]
    ServerFile,
    #[cfg(unix)]
    Web,
}

/// How long a search of the network waits for answers.
pub const SEARCH: Duration = Duration::from_secs(4);

/// A TV showing its pairing page.
#[derive(Clone, Debug)]
pub struct Waiting {
    pub name: String,
    pub model: String,
    pub addresses: Vec<SocketAddr>,
}

/// A TV paired with this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairedTv {
    pub udid: String,
    pub name: DeviceName,
    pub model: String,
}

impl PairedTv {
    /// The TV as a place to install, not yet reached (`reach` opens its tunnel).
    pub fn device(&self) -> Device {
        Device::apple_tv(self.name.clone(), self.udid.clone(), None)
    }

    pub fn shown_name(&self) -> &str {
        self.name.or_kind(true, false)
    }
}

fn pairing_path(dir: &Path, udid: &str) -> PathBuf {
    dir.join(format!("plume_{udid}.plist"))
}

/// The TVs this computer has paired with, from `dir`.
pub fn paired(dir: &Path) -> Vec<PairedTv> {
    let saved = read_saved(&dir.join(LIST));
    saved.ok().flatten().unwrap_or_default()
}

/// The list, to be changed and saved: one that can't be read just now is left alone, and a damaged one kept aside.
fn to_change(dir: &Path) -> Result<Vec<PairedTv>, Error> {
    Ok(read_or_set_aside(&dir.join(LIST))?.or_new()?)
}

fn save_paired(dir: &Path, list: &[PairedTv]) -> Result<(), Error> {
    let json = serde_json::to_vec_pretty(list).map_err(|e| Error::Other(e.to_string()))?;
    Ok(replace_file(&dir.join(LIST), &json)?)
}

/// Forgets the TV: off the list, its pairing moved to `bin` (the TV keeps listing Sidelight until it's removed
/// there too, in Remote App and Devices).
pub fn forget(
    dir: &Path,
    udid: &str,
    bin: impl Fn(&Path) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut list = to_change(dir)?;
    list.retain(|tv| tv.udid != udid);
    save_paired(dir, &list)?;
    let pairing = pairing_path(dir, udid);
    if pairing.exists() {
        bin(&pairing)?;
    }
    Ok(())
}

/// Whether a device showing a pairing code gives another kind's model ("RealityDevice14,1").
fn another_kind(model: &str) -> bool {
    model.contains(',') && !model.starts_with("AppleTV")
}

/// Every TV showing its pairing page, as found within `wait`.
pub async fn waiting(wait: Duration) -> Result<Vec<Waiting>, Error> {
    let found = browse(PAIRING_PAGE, wait, |_| false).await?;
    Ok(rows(&found))
}

/// The pairing box's rows for `found`.
fn rows(found: &[ResolvedService]) -> Vec<Waiting> {
    found
        .iter()
        .filter_map(|service| {
            let addresses = addresses_of(service);
            let model = text(service, "model").unwrap_or_default();
            if another_kind(&model) || addresses.is_empty() {
                return None;
            }
            Some(Waiting {
                name: text(service, "name")
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| instance_name(service)),
                model,
                addresses,
            })
        })
        .collect()
}

/// Pair the desktop with `tv`, saving the new pairing and device list only after the tunnel opens.
pub async fn pair<F, Fut>(tv: &Waiting, dir: &Path, code: F) -> Result<Device, Error>
where
    F: Fn() -> Fut,
    Fut: Future<Output = String>,
{
    let (tv, pairing, tunnel) = pair_fresh(tv, PairAs::Desktop, code).await?;
    replace_file(&pairing_path(dir, &tv.udid), &pairing.to_bytes())?;
    let mut list = to_change(dir)?;
    list.retain(|old| old.udid != tv.udid);
    list.push(tv.clone());
    save_paired(dir, &list)?;
    Ok(Device::apple_tv(tv.name, tv.udid, Some(tunnel)))
}

/// Create an independent pairing using the code displayed by the selected TV.
/// The caller owns the new credentials. No existing desktop state is read or written.
async fn pair_fresh<F, Fut>(
    tv: &Waiting,
    purpose: PairAs,
    code: F,
) -> Result<(PairedTv, RpPairingFile, TunnelLink), Error>
where
    F: Fn() -> Fut,
    Fut: Future<Output = String>,
{
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let mut pairing = RpPairingFile::generate(&format!("sidelight-{unique}"));
    let stream = connect_first(&tv.addresses)
        .await
        .map_err(|e| Error::Other(format!("{} didn't answer ({e})", tv.name)))?;
    let ip = stream.peer_addr()?.ip();
    let host = match purpose {
        PairAs::Desktop => "Sidelight",
        #[cfg(unix)]
        PairAs::ServerFile | PairAs::Web => "Sidelight Server",
    };
    let mut client = RemotePairingClient::new(RpPairingSocket::new(stream), host, &mut pairing);
    client.connect(|()| code(), ()).await?;
    let peer = client.paired_peer_device()?.clone();
    drop(client);
    if another_kind(&peer.model) {
        let not_a_tv = format!("it's not an Apple TV but {}", peer.model);
        return Err(Error::Other(not_a_tv));
    }

    let doors = find(&pairing, ip).await?;
    #[cfg(unix)]
    if matches!(purpose, PairAs::Web) && doors.iter().any(|door| door.port() < 1024) {
        return Err(Error::Other("invalid TV service port".into()));
    }
    let (tunnel, udid) = open(doors, &mut pairing).await?;
    let tv = PairedTv {
        udid,
        name: peer.name.into(),
        model: peer.model,
    };
    Ok((tv, pairing, tunnel))
}

/// Reaches a paired TV on this network: finds its door by the tag only its pairing can read, opens the tunnel, and
/// gives the TV as a place to install that uses it. The tunnel lasts while this runtime runs.
pub async fn reach(dir: &Path, tv: &PairedTv) -> Result<Device, Error> {
    let mut pairing = RpPairingFile::read_from_file(pairing_path(dir, &tv.udid))
        .await
        .map_err(|_| Error::Other(format!("{} isn't paired with Sidelight", tv.shown_name())))?;
    let doors = find(&pairing, None).await.map_err(|_| {
        Error::Other(format!(
            "{} isn't on this network (it must be on, and on the same Wi-Fi as this computer)",
            tv.shown_name()
        ))
    })?;
    let (tunnel, _) = open(doors, &mut pairing).await?;
    Ok(Device::apple_tv(
        tv.name.clone(),
        tv.udid.clone(),
        Some(tunnel),
    ))
}

/// `device` ready to use: an Apple TV paired by its code is reached (its tunnel lasts while this runtime runs), and a
/// silent device asked again. One still silent isn't ready: Apple would have it for good with no name, as an iPhone.
pub async fn ready(dir: &Path, device: &Device) -> Result<Device, Error> {
    if let (true, Some(at)) = (device.silent(), &device.usbmuxd_device) {
        return heard(Device::new(at.clone()).await);
    }
    if !device.paired_tv() || device.tunnel.is_some() {
        return Ok(device.clone());
    }
    let tv = paired(dir)
        .into_iter()
        .find(|tv| tv.udid == device.udid)
        .ok_or_else(|| {
            Error::Other(format!(
                "{} isn't paired with Sidelight",
                device.shown_name()
            ))
        })?;
    reach(dir, &tv).await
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

/// The UDIDs of the paired TVs answering on this network now.
pub async fn present(dir: &Path, wait: Duration) -> Result<Vec<String>, Error> {
    let tags: Vec<(String, Vec<u8>)> = paired(dir)
        .into_iter()
        .filter_map(|tv| {
            let bytes = std::fs::read(pairing_path(dir, &tv.udid)).ok()?;
            let irk = RpPairingFile::from_bytes(&bytes).ok()?.alt_irk?;
            Some((tv.udid, irk))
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

/// The paired door of the TV `pairing` is for, at `near` if given (where it was just paired), else at each address it
/// gives: its Bonjour tag is checked against the pairing's key, so another TV or phone is never taken for it.
async fn find(
    pairing: &RpPairingFile,
    near: impl Into<Option<IpAddr>>,
) -> Result<Vec<SocketAddr>, Error> {
    let near = near.into();
    let irk = pairing
        .alt_irk()
        .ok_or_else(|| Error::Other("the pairing has no key for finding the TV".into()))?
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
        .ok_or_else(|| Error::Other("the Apple TV isn't answering on this network".into()))
}

/// A connection to a TV that ends when the TV goes quiet (asleep, switched off), not waited on for good.
async fn connection(address: SocketAddr) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(address).await?;
    crate::wifi::notice_when_gone(&stream, false)?;
    Ok(stream)
}

/// A connection to the first of `addresses` that takes one: of a TV's two, one may be out of reach.
async fn connect_first(addresses: &[SocketAddr]) -> std::io::Result<TcpStream> {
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

/// Opens the tunnel through the first of `doors` that answers, and reads the TV's UDID from its service list.
async fn open(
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
        .ok_or_else(|| Error::Other("the Apple TV didn't give its UDID".into()))?;
    Ok((tunnel, udid))
}

fn tagged_for(service: &ResolvedService, irk: &[u8]) -> bool {
    match (text(service, "identifier"), text(service, "authTag")) {
        (Some(id), Some(tag)) => PeerDevice::validate_auth_tag(irk, &id, &tag),
        _ => false,
    }
}

fn text(service: &ResolvedService, key: &str) -> Option<String> {
    service.get_property_val_str(key).map(str::to_owned)
}

/// The instance's own name, as the TV advertises it ("Living Room").
fn instance_name(service: &ResolvedService) -> String {
    let instance = service.get_fullname().trim_end_matches(&service.ty_domain);
    instance.trim_end_matches('.').replace("\\ ", " ")
}

/// Where to reach the service, the likeliest first: IPv4, the network's own before a made-up 169.254 one, then IPv6
/// but not link-local (those need the network interface named too).
fn addresses_of(service: &ResolvedService) -> Vec<SocketAddr> {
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
async fn browse(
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
async fn collect(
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

    fn tv(udid: &str, name: &str) -> PairedTv {
        PairedTv {
            udid: udid.into(),
            name: name.into(),
            model: "AppleTV14,1".into(),
        }
    }

    /// Without this a TV that fell asleep during a refresh was waited on for good, and Auto Refresh with it.
    #[tokio::test]
    async fn a_connection_to_a_tv_that_goes_quiet_ends() {
        let tv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = connection(tv.local_addr().unwrap()).await.unwrap();
        assert!(socket2::SockRef::from(&stream).keepalive().unwrap());
    }

    /// What the network library announces for one TV: the whole of what it knows, each time it learns more.
    fn announced(name: &str, addresses: &str) -> ServiceEvent {
        let txt = [("name", name), ("model", "AppleTV11,1")];
        let host = format!("{name}.local.");
        let service =
            mdns_sd::ServiceInfo::new(PAIRING_PAGE, name, &host, addresses, 49152, &txt[..]);
        ServiceEvent::ServiceResolved(Box::new(service.unwrap().as_resolved_service()))
    }

    /// Issue #96: a computer on Ethernet and Wi-Fi hears the one TV on both.
    #[tokio::test]
    async fn a_tv_announced_again_is_one_row() {
        let events = [
            announced("Lounge", "192.168.4.30"),
            announced("Den", "192.168.4.31"),
            announced("Lounge", "192.168.4.30"),
            announced(
                "Lounge",
                "fd00::30,169.254.4.30,192.168.5.30,fe80::30,192.168.4.30",
            ),
        ];
        let end = Instant::now() + Duration::from_secs(5);
        let found = collect(futures::stream::iter(events), end, |_| false).await;
        let rows = rows(&found);
        let names: Vec<_> = rows.iter().map(|tv| tv.name.as_str()).collect();
        assert_eq!(names, ["Lounge", "Den"]);
        let lounge: Vec<_> = rows[0].addresses.iter().map(ToString::to_string).collect();
        let likeliest_first = [
            "192.168.4.30:49152",
            "192.168.5.30:49152",
            "169.254.4.30:49152",
            "[fd00::30]:49152",
        ];
        assert_eq!(lounge, likeliest_first);
    }

    /// The network library gives an IPv6 address once for each connection it was heard on.
    #[test]
    fn an_address_heard_on_two_connections_is_tried_once() {
        let ServiceEvent::ServiceResolved(mut tv) = announced("Lounge", "192.168.4.30") else {
            unreachable!()
        };
        let mut heard_on = if_addrs::get_if_addrs().unwrap().remove(0);
        heard_on.addr = if_addrs::IfAddr::V6(if_addrs::Ifv6Addr {
            ip: "fd00::30".parse().unwrap(),
            netmask: std::net::Ipv6Addr::UNSPECIFIED,
            prefixlen: 64,
            broadcast: None,
        });
        for connection in [1, 2] {
            heard_on.index = Some(connection);
            tv.addresses.insert((&heard_on).into());
        }
        assert_eq!(tv.addresses.len(), 3);
        assert_eq!(addresses_of(&tv).len(), 2);
    }

    #[tokio::test]
    async fn a_tv_out_of_reach_on_one_address_is_reached_on_another() {
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let out_of_reach = closed.local_addr().unwrap();
        drop(closed);
        let tv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let there = tv.local_addr().unwrap();
        let stream = connect_first(&[out_of_reach, there]).await.unwrap();
        assert_eq!(stream.peer_addr().unwrap(), there);
        assert!(socket2::SockRef::from(&stream).keepalive().unwrap());
        let gone = Waiting {
            name: "Attic".into(),
            model: String::new(),
            addresses: vec![out_of_reach],
        };
        let said = pair(&gone, Path::new(""), || async { String::new() }).await;
        let said = said.unwrap_err().to_string();
        assert!(said.contains("Attic didn't answer"), "{said}");
    }

    #[test]
    fn the_list_is_kept_and_forgotten() {
        let dir = dir("list");
        assert!(paired(&dir).is_empty());
        save_paired(
            &dir,
            &[
                tv("00008110-0000000000000001", "Living Room"),
                tv("00008110-0000000000000002", "Den"),
            ],
        )
        .unwrap();
        std::fs::write(pairing_path(&dir, "00008110-0000000000000001"), b"pairing").unwrap();
        assert_eq!(paired(&dir).len(), 2);

        let binned = std::cell::RefCell::new(Vec::new());
        forget(&dir, "00008110-0000000000000001", |path| {
            binned.borrow_mut().push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(paired(&dir), vec![tv("00008110-0000000000000002", "Den")]);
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
        save_paired(&dir, &one).unwrap();
        let old = std::fs::read(dir.join(LIST)).unwrap();
        std::fs::hard_link(dir.join(LIST), dir.join("old")).unwrap();
        save_paired(&dir, &[]).unwrap();
        assert_eq!(std::fs::read(dir.join("old")).unwrap(), old);
        assert!(paired(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A damaged list is kept aside before a new one is written, and one that can't be read is left as it is.
    #[test]
    fn an_unreadable_list_of_tvs_is_never_written_over() {
        let dir = dir("damaged");
        std::fs::write(dir.join(LIST), b"[{\xff").unwrap();
        assert!(paired(&dir).is_empty());
        assert!(to_change(&dir).unwrap().is_empty());
        let aside = std::fs::read(dir.join("apple-tvs.unreadable.json")).unwrap();
        assert_eq!(aside, b"[{\xff");
        std::fs::create_dir(dir.join(LIST)).unwrap(); // there, and not to be read
        assert!(to_change(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_list_of_tvs_caught_halfway_is_waited_for() {
        let dir = dir("halfway");
        let den = [tv("00008110-0000000000000002", "Den")];
        let whole = serde_json::to_string(&den).unwrap();
        for read in [|dir: &Path| to_change(dir).unwrap(), paired] {
            let saving = sidelight_core::caught_halfway(&dir.join(LIST), &whole);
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

    #[test]
    fn only_an_apple_tv_is_paired_as_one() {
        assert!(another_kind("RealityDevice14,1") && another_kind("iPhone18,3"));
        assert!(!another_kind("AppleTV14,1") && !another_kind("AppleTV5,3"));
        assert!(!another_kind("") && !another_kind("J255AP")); // no model, or a board's name: not ruled out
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
        assert!(device.apple_tv && !device.paired_tv());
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
}
