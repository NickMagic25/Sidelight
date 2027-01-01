//! An iPhone or iPad on iOS 27 or later, paired without a cable: this computer is announced on the home network, the
//! device connects from its Developer Mode page, and the code shown here is typed there (docs/without-the-cable.md).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use idevice::remote_pairing::RpPairingFile;
use if_addrs::Interface;
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use pairing_host::IdeviceError;
use pairing_host::remote_pairing::errors::RemotePairingError;
use pairing_host::remote_pairing::{
    PAIRABLE_HOST_SERVICE_TYPE, PairableHost, PairableHostInfo, PeerDevice,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use crate::by_code::{Paired, find, open, remember};
use crate::networks::{Network, home, local, network};
use crate::{Device, Error};
use line::Line;

mod line;

/// Where this computer's number is kept, in the data folder.
const COMPUTER: &str = "computer-id";
/// Always the same one, so that a firewall can be told of it.
pub(crate) const PORT: u16 = 27627;
/// How often the network is looked at again, before the code is shown.
const LOOK: Duration = Duration::from_secs(5);
/// How long the code can take to be typed.
const TYPING: Duration = Duration::from_secs(5 * 60);
/// How many codes can be typed wrong before the pairing ends.
const TRIES: usize = 5;
/// How long a phone told its code was wrong has to read that and hang up, before it's hung up on.
const HANG_UP: Duration = Duration::from_secs(5);

/// Waits for one iPhone or iPad to pair, telling `code` the six digits to show. Dropped, it stops announcing.
pub async fn wait_for_phone(dir: &Path, code: impl Fn(String)) -> Result<Device, Error> {
    let reach = async |pairing: &mut RpPairingFile, near| {
        let doors = find(pairing, near).await?;
        open(doors, pairing).await
    };
    let (one, tunnel) = add(dir, &Home, listen().await?, code, reach).await?;
    Ok(one.reached(Some(tunnel)))
}

/// What's around this computer.
trait Around {
    /// Announces for as long as it's kept.
    type Announced;
    fn links(&self) -> Vec<Interface>;
    fn announce(&self, host: &Host, links: &[Interface], port: u16) -> Option<Self::Announced>;
    fn near(&self, ip: IpAddr, networks: &[Network]) -> bool;
    /// How long a visitor can be silent before the code is shown.
    fn silence(&self) -> Duration {
        Duration::from_secs(30)
    }
}

/// The networks this computer is really on.
struct Home;

struct Announced(ServiceDaemon);

impl Drop for Announced {
    fn drop(&mut self) {
        // It says goodbye first, and phones stop listing it.
        if let Ok(gone) = self.0.shutdown() {
            let _ = gone.recv_timeout(Duration::from_secs(1));
        }
    }
}

impl Around for Home {
    type Announced = Announced;

    fn links(&self) -> Vec<Interface> {
        home(if_addrs::get_if_addrs().unwrap_or_default())
    }

    fn announce(&self, host: &Host, links: &[Interface], port: u16) -> Option<Announced> {
        let announced = host.announce(links, port);
        announced
            .inspect_err(|e| log::warn!("This computer couldn't be announced: {e}"))
            .ok()
    }

    fn near(&self, ip: IpAddr, networks: &[Network]) -> bool {
        local(ip, networks)
    }
}

/// Who this computer says it is: new for each try, as a phone doesn't list a computer it already has.
struct Host {
    pairing: pairing_host::remote_pairing::RpPairingFile,
    info: PairableHostInfo,
}

impl Host {
    fn new(dir: &Path) -> Self {
        let this_computer = this_computer(dir);
        let unique = format!("sidelight-{}", uuid::Uuid::new_v4().simple());
        Self {
            pairing: pairing_host::remote_pairing::RpPairingFile::generate(&unique),
            info: PairableHostInfo {
                serial_number: hex::encode_upper(this_computer),
                mac: this_computer,
                ..PairableHostInfo::generate("Sidelight", "Mac17,7")
            },
        }
    }

    fn announce(&self, links: &[Interface], port: u16) -> Result<Announced, mdns_sd::Error> {
        let id = &self.pairing.identifier;
        let txt = self.info.mdns_txt_records(id);
        let txt: Vec<_> = txt.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let at: Vec<IpAddr> = links.iter().map(Interface::ip).collect();
        let name = format!("sidelight-{}.local.", id.get(..8).unwrap_or(id));
        let kind = PAIRABLE_HOST_SERVICE_TYPE;
        let service = ServiceInfo::new(kind, id, &name, &at[..], port, &txt[..])?;

        let announced = Announced(ServiceDaemon::new()?);
        let daemon = &announced.0;
        daemon.set_service_name_len_max(30)?; // Apple's is longer than the 15 letters allowed
        daemon.disable_interface(IfKind::All)?;
        // By address: Windows names them otherwise.
        for ip in at {
            daemon.enable_interface(IfKind::Addr(ip))?;
        }
        daemon.register(service)?;
        Ok(announced)
    }
}

/// This computer's serial number and network address, as phones know it: made up once, and the same for every pairing. A
/// phone takes computers that share them for one, so each needs its own; and one that changed would be listed again.
fn this_computer(dir: &Path) -> [u8; 6] {
    let kept = dir.join(COMPUTER);
    let saved = std::fs::read_to_string(&kept).ok();
    if let Some(Ok(saved)) = saved.map(|id| hex::decode(id.trim()).unwrap_or_default().try_into()) {
        return saved;
    }
    let made = uuid::Uuid::new_v4().into_bytes();
    // Marked as one no maker gave out.
    let made = [
        made[0] & 0xFC | 0x02,
        made[1],
        made[2],
        made[3],
        made[4],
        made[5],
    ];
    if let Err(e) = sidelight_core::replace_file(&kept, hex::encode(made).as_bytes()) {
        log::warn!("This computer's number isn't kept, so a phone may list it twice: {e}");
    }
    made
}

/// On IPv4 only: on Windows a listener for both takes no IPv4 visitors.
async fn listen() -> Result<TcpListener, Error> {
    match TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => Ok(TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?),
    }
}

/// The next to connect, noticed within seconds if it goes without a word (its Wi-Fi off, say).
async fn visitor(listener: &TcpListener) -> std::io::Result<(TcpStream, SocketAddr)> {
    let (stream, from) = listener.accept().await?;
    crate::wifi::notice_when_gone(&stream, true)?;
    Ok((stream, from))
}

/// Pairs the first phone to be given the code and have it typed, and keeps it once `reach` has got to it.
async fn add<T>(
    dir: &Path,
    around: &impl Around,
    listener: TcpListener,
    code: impl Fn(String),
    reach: impl AsyncFnOnce(&mut RpPairingFile, IpAddr) -> Result<(T, String), Error>,
) -> Result<(Paired, T), Error> {
    let mut host = Host::new(dir);
    let port = listener.local_addr()?.port();
    let (mut announced, mut networks) = (None, Vec::new());
    let (peer, near) = loop {
        let links = around.links();
        let now: Vec<Network> = links.iter().map(network).collect();
        if announced.is_none() || now != networks {
            drop(announced.take());
            networks = now;
            if !links.is_empty() {
                announced = around.announce(&host, &links, port);
            }
        }
        let (stream, from) = match timeout(LOOK, visitor(&listener)).await {
            Ok(Ok(visit)) => visit,
            Ok(Err(e)) => {
                log::warn!("A visitor couldn't be taken: {e}");
                tokio::time::sleep(LOOK).await;
                continue;
            }
            Err(_) => continue,
        };
        if !around.near(from.ip(), &networks) {
            log::info!("A visitor from another network was turned away");
            continue;
        }
        if let Some(peer) = answer(&mut host, stream, &code, around.silence()).await? {
            break (peer, from.ip());
        }
    };
    drop(announced);

    crate::log_mask::hide(&peer.name);
    let mut one = Paired {
        udid: String::new(),
        name: peer.name.into(),
        model: peer.model,
    };
    if !one.phone() {
        let other = format!("it's not an iPhone or iPad but {}", one.model);
        return Err(Error::Other(other));
    }
    let mut pairing = RpPairingFile::from_bytes(&host.pairing.to_bytes())?;
    let (reached, udid) = reach(&mut pairing, near).await?;
    one.udid = udid;
    remember(dir, &one, &pairing.to_bytes())?;
    Ok((one, reached))
}

/// Pairs with one visitor. Nothing if it went no further than knocking; once the code is shown, a failure is told.
async fn answer(
    host: &mut Host,
    mut stream: TcpStream,
    code: &impl Fn(String),
    silence: Duration,
) -> Result<Option<PeerDevice>, Error> {
    let shown = AtomicBool::new(false);
    let show = async |digits| {
        shown.store(true, Relaxed);
        code(digits);
    };
    let ended = {
        let mut line = Line::new(&mut stream);
        let (mut tries, mut patience) = (1, silence);
        loop {
            if tries > 1 {
                line.again();
            }
            let mut visit = PairableHost::new(&mut line, host.info.clone());
            let mut pairing = std::pin::pin!(visit.accept(&mut host.pairing, show));
            let mut ended = timeout(patience, &mut pairing).await;
            if ended.is_err() && tries == 1 && shown.load(Relaxed) {
                ended = timeout(TYPING, &mut pairing).await;
            }
            let wrong = matches!(
                ended,
                Ok(Err(IdeviceError::RemotePairing(
                    RemotePairingError::SrpAuthFailed
                )))
            );
            if !wrong || tries == TRIES {
                break ended;
            }
            log::info!("A wrong code was typed: a new one is shown");
            (tries, patience) = (tries + 1, TYPING);
        }
    };
    let why = match ended {
        Ok(Ok(peer)) => return Ok(Some(peer)),
        Ok(Err(e)) => e.to_string(),
        Err(_) => "it went quiet".into(),
    };
    if shown.load(Relaxed) {
        let _ = timeout(
            HANG_UP,
            tokio::io::copy(&mut stream, &mut tokio::io::sink()),
        )
        .await;
        return Err(Error::Other(format!("the code wasn't accepted ({why})")));
    }
    log::info!("A visitor left without pairing: {why}");
    Ok(None)
}

#[cfg(test)]
mod tests;
