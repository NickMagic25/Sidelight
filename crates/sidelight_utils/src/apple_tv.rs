//! Apple TVs. Few are on Apple's device service (usbmuxd), so Sidelight pairs with one itself, by the code on its
//! Remote App and Devices page, finds it by Bonjour, and reaches it through the RemotePairing tunnel, as Xcode does
//! (docs/apple-tv.md).

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use idevice::remote_pairing::{RemotePairingClient, RpPairingFile, RpPairingSocket};
use mdns_sd::ResolvedService;
use sidelight_core::replace_file;

use crate::by_code::{
    PairedTv, addresses_of, browse, connect_first, find, open, pairing_path, save_paired, text,
    to_change,
};
use crate::remote::TunnelLink;
use crate::{Device, Error};

mod package;
#[cfg(unix)]
pub mod server;

pub use package::saved_package;

/// What a TV on its pairing page offers on the network.
const PAIRING_PAGE: &str = "_remotepairing-manual-pairing._tcp.local.";
/// Each server pairing is independent of the desktop and uses a distinct host name.
enum PairAs {
    Desktop,
    #[cfg(unix)]
    ServerFile,
    #[cfg(unix)]
    Web,
}

/// A TV showing its pairing page.
#[derive(Clone, Debug)]
pub struct Waiting {
    pub name: String,
    pub model: String,
    pub addresses: Vec<SocketAddr>,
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

/// The instance's own name, as the TV advertises it ("Living Room").
fn instance_name(service: &ResolvedService) -> String {
    let instance = service.get_fullname().trim_end_matches(&service.ty_domain);
    instance.trim_end_matches('.').replace("\\ ", " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::by_code::collect;
    use mdns_sd::ServiceEvent;
    use tokio::time::Instant;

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
    fn only_an_apple_tv_is_paired_as_one() {
        assert!(another_kind("RealityDevice14,1") && another_kind("iPhone18,3"));
        assert!(!another_kind("AppleTV14,1") && !another_kind("AppleTV5,3"));
        assert!(!another_kind("") && !another_kind("J255AP")); // no model, or a board's name: not ruled out
    }
}
