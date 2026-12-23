//! Reaching a phone found on this Wi-Fi straight at its address, with this computer's pairing, and answering its
//! heartbeat, as Apple's device service does. Locked, a phone there dozes between short wakes and closes every
//! connection as it falls asleep, an install's too: `awake` keeps it awake while Sidelight works on it. Whether it's
//! still there its Wi-Fi says (`arp`), or, where that can't be asked, its heartbeat.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use idevice::heartbeat::HeartbeatClient;
use idevice::lockdown::LockdownClient;
use idevice::pairing_file::PairingFile;
use idevice::provider::IdeviceProvider;
use idevice::usbmuxd::{Connection, UsbmuxdDevice};
use idevice::{HeartbeatError, Idevice, IdeviceError, IdeviceService};
use tokio::net::TcpStream;
#[cfg(any(windows, target_os = "linux"))]
use tokio::sync::Notify;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

use super::KeptPairing;
#[cfg(any(windows, target_os = "linux"))]
use super::arp;
use crate::Device;
use crate::device::{self, CONNECTION_LABEL, name_of, number_from};

/// How long reaching a phone on Wi-Fi may take.
pub(crate) const REACH: Duration = Duration::from_secs(10);
/// How long reaching it again may take once its heartbeat has ended and it has answered a knock.
const AGAIN: Duration = Duration::from_secs(5);
/// How long a phone whose heartbeat has ended has to answer a knock (a bare connection to its lockdown) before it
/// counts as gone: one that ended its heartbeat itself is awake and answers in a few hundredths of a second.
const KNOCK: Duration = Duration::from_millis(750);
/// How long a phone that says it's going to sleep is left before its heartbeat is started again, unless it's awake
/// again sooner.
const ASLEEP: Duration = Duration::from_secs(60);

/// The way straight to a phone found on this Wi-Fi, with this computer's pairing. Apple's device service drops its
/// connections to a phone that leaves the Wi-Fi; nothing would here, so each connection notices that itself, in time.
pub(crate) struct OnWifi {
    pub(crate) address: IpAddr,
    pub(crate) pairing: Arc<PairingFile>,
    pub(crate) label: String,
    /// For a heartbeat that tells when the phone leaves (where its Wi-Fi can't be asked): its connections notice
    /// within seconds that the phone has gone.
    tells_leaving: bool,
}

impl OnWifi {
    pub(crate) fn new(address: IpAddr, pairing: Arc<PairingFile>, label: &str) -> Self {
        Self {
            address,
            pairing,
            label: label.to_owned(),
            tells_leaving: false,
        }
    }
}

impl fmt::Debug for OnWifi {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut way = f.debug_struct("OnWifi");
        way.field("address", &self.address)
            .field("label", &self.label);
        way.finish_non_exhaustive()
    }
}

impl IdeviceProvider for OnWifi {
    fn connect(
        &self,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Idevice, IdeviceError>> + Send>> {
        let (address, label, tells_leaving) =
            (self.address, self.label.clone(), self.tells_leaving);
        Box::pin(async move {
            let reaching = TcpStream::connect((address, port));
            let stream = tokio::time::timeout(REACH, reaching)
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            notice_when_gone(&stream, tells_leaving)?;
            // A message's body goes at once, not held until the phone's late acknowledgement of its length.
            stream.set_nodelay(true)?;
            Ok(Idevice::new(Box::new(stream), label))
        })
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn get_pairing_file(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<PairingFile, IdeviceError>> + Send>> {
        let pairing = self.pairing.as_ref().clone();
        Box::pin(async move { Ok(pairing) })
    }
}

/// Lets go of a phone that stops answering rather than waiting on it for good (a refresh would hang): keep-alive
/// probes after 20 s of quiet, 5 s apart, four unanswered (Windows gives up on data not taken in about 20 s by
/// itself). A heartbeat that tells when the phone leaves has them much sooner: a probe after each second of quiet (the
/// phone asks only every 10 s), and gone when it and the next, half a second later, go unanswered for a second in all.
/// Linux counts the gap in whole seconds and retries data not taken for minutes: there the gap is a second, and a time
/// limit ends it once the probes' time passes unanswered.
fn notice_when_gone(stream: &TcpStream, tells_leaving: bool) -> io::Result<()> {
    let (quiet, apart, probes) = match tells_leaving {
        true => (1_000, 500, 2),
        false => (20_000, 5_000, 4),
    };
    let socket = socket2::SockRef::from(stream);
    #[cfg(target_os = "linux")]
    socket.set_tcp_user_timeout(Some(Duration::from_millis(quiet + apart * probes as u64)))?;
    #[cfg(target_os = "linux")]
    let apart = apart.max(1_000);
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_millis(quiet))
        .with_interval(Duration::from_millis(apart))
        .with_retries(probes);
    socket.set_tcp_keepalive(&keepalive)
}

/// Answers a phone's heartbeat until dropped.
pub(crate) struct Beating(tokio::task::AbortHandle);

impl Drop for Beating {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How one heartbeat connection ended.
enum Beat {
    /// The phone couldn't be reached, or didn't take the pairing.
    Unreached,
    /// Reached, but no question came, or its answer didn't get there.
    Unanswered,
    /// At least one question answered, then it stopped.
    Answered,
    /// The phone said it's going to sleep.
    Asleep,
}

/// What a phone's heartbeat last told its watch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Said {
    /// Said it's going to sleep since its heartbeat was last answered.
    pub(crate) asleep: bool,
    /// Last heard: a question, or its saying it's going to sleep.
    pub(crate) at: Instant,
}

/// What a phone's heartbeat and the watch on its Wi-Fi tell each other.
struct Doze {
    /// The phone's number, for the log.
    device_id: u32,
    /// When the heartbeat last heard the phone, and whether it has said it's going to sleep since it was last answered.
    said: watch::Sender<Said>,
    /// Told when it answers pings again after none for a while: awake again, its heartbeat is started again at once.
    #[cfg(any(windows, target_os = "linux"))]
    woke: Notify,
}

impl Doze {
    fn new(device_id: u32) -> Self {
        Self {
            device_id,
            said: watch::Sender::new(Said {
                asleep: false,
                at: Instant::now(),
            }),
            #[cfg(any(windows, target_os = "linux"))]
            woke: Notify::new(),
        }
    }
}

/// Answers the heartbeat of phone `device_id`, which `way` reaches, until the result is dropped or the phone has gone,
/// starting it again whenever it ends. The first receiver hears when a question is first answered; the second when
/// the phone has gone (nothing heard from it for 3 s, or 30 s while asleep, as `arp` tells, or where that can't be
/// asked, as `beat_until_gone` tells), or the answering stopped because nothing holds the result any more.
fn keep_beating(
    way: OnWifi,
    device_id: u32,
) -> (Arc<Beating>, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let (answered, first) = oneshot::channel();
    let (here, gone) = oneshot::channel::<()>();
    let beating = tokio::spawn(async move {
        let _here = here;
        let doze = Doze::new(device_id);
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(ip) = arp::on_this_link(way.address).filter(|_| arp::can_watch()) {
            let watch = || arp::until_unheard(ip, device_id, doze.said.subscribe(), &doze.woke);
            beat_and_watch(&way, answered, &doze, watch).await;
            return;
        }
        // Through a router, or where `arp` can't watch, its heartbeat tells.
        let way = OnWifi {
            tells_leaving: true,
            ..way
        };
        beat_until_gone(&way, &mut Some(answered), &doze).await;
    });
    (Arc::new(Beating(beating.abort_handle())), first, gone)
}

/// Answers the heartbeat of the phone `way` reaches, as `beat_while_there` does, until `watch` ends. The watch starts
/// once a question is first answered (which `answered` hears), so a phone just back on the Wi-Fi isn't given up while
/// it settles: an iPad's Wi-Fi left asks unanswered for 3 s on its way back, which ended the first try at reaching it.
#[cfg(any(windows, target_os = "linux"))]
async fn beat_and_watch<W: Future<Output = ()>>(
    way: &OnWifi,
    answered: oneshot::Sender<()>,
    doze: &Doze,
    watch: impl FnOnce() -> W,
) {
    let (reached, first) = oneshot::channel();
    let mut reached = Some(reached);
    let watched = async {
        // Its sender is held until the select ends, so this goes on only after a first answer.
        if first.await.is_ok() {
            let _ = answered.send(());
            watch().await;
        }
    };
    tokio::select! {
        () = beat_while_there(way, &mut reached, doze) => {}
        () = watched => {}
    }
}

/// Answers the heartbeat of the phone `way` reaches, starting it again whenever it ends, until stopped: whether the
/// phone is still there its watch says (`arp`), as a phone dozing may take no connection for half a minute. Waiting to
/// start it again ends early once the phone is awake again, as `doze` hears.
#[cfg(any(windows, target_os = "linux"))]
async fn beat_while_there(way: &OnWifi, answered: &mut Option<oneshot::Sender<()>>, doze: &Doze) {
    let mut limit = REACH;
    loop {
        let wait = match beat(way, limit, answered, doze).await {
            Beat::Answered => None,
            Beat::Asleep => Some(ASLEEP),
            Beat::Unreached | Beat::Unanswered => Some(AGAIN),
        };
        if let Some(wait) = wait {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = doze.woke.notified() => {
                    log::debug!(
                        "Device {} on this Wi-Fi: awake again, so its heartbeat starts again now",
                        doze.device_id
                    );
                }
            }
        }
        limit = AGAIN;
    }
}

/// Answers the heartbeat of a phone whose Wi-Fi can't be asked, starting it again at once whenever it ends, until the
/// phone has gone: it didn't answer a knock when its heartbeat ended, couldn't be reached again, or left two
/// connections in a row unanswered.
async fn beat_until_gone(way: &OnWifi, answered: &mut Option<oneshot::Sender<()>>, doze: &Doze) {
    let (mut limit, mut misses) = (REACH, 0);
    loop {
        let knock_first = match beat(way, limit, answered, doze).await {
            Beat::Unreached => return,
            Beat::Unanswered => {
                misses += 1;
                true
            }
            Beat::Answered => {
                misses = 0;
                true
            }
            Beat::Asleep => {
                tokio::time::sleep(ASLEEP).await;
                // Awake again it answers (maybe slowly, so no knock); one that doesn't has gone.
                misses = 1;
                false
            }
        };
        if misses >= 2 || (knock_first && !knock(way).await) {
            return;
        }
        limit = AGAIN;
    }
}

/// Whether the phone at `way` still takes a connection: how a phone whose heartbeat has ended is told from one that has
/// gone, without waiting on a whole new heartbeat.
async fn knock(way: &OnWifi) -> bool {
    let knocking = TcpStream::connect((way.address, LockdownClient::LOCKDOWND_PORT));
    matches!(tokio::time::timeout(KNOCK, knocking).await, Ok(Ok(_)))
}

/// One heartbeat connection, reached within `limit`, from start to end; the first answer is told to `answered`, and
/// each question heard, its saying it's going to sleep, and its being answered again after, to `doze`.
async fn beat(
    way: &OnWifi,
    limit: Duration,
    answered: &mut Option<oneshot::Sender<()>>,
    doze: &Doze,
) -> Beat {
    let Ok(Ok(mut beat)) = tokio::time::timeout(limit, HeartbeatClient::connect(way)).await else {
        return Beat::Unreached;
    };
    // The phone asks at once, then as often as it says (every 10 s on an iPhone 17); 5 s to spare.
    let (mut heard, mut every) = (false, 10);
    let ended = loop {
        let next = match beat.get_marco(every.clamp(1, 60) + 5).await {
            Ok(next) => next,
            Err(IdeviceError::Heartbeat(HeartbeatError::SleepyTime)) => {
                log::debug!(
                    "Device {} on this Wi-Fi: going to sleep, it says",
                    doze.device_id
                );
                doze.said.send_replace(Said {
                    asleep: true,
                    at: Instant::now(),
                });
                return Beat::Asleep;
            }
            Err(e) => break e,
        };
        // A question from it: it's still there.
        doze.said.send_modify(|said| said.at = Instant::now());
        if let Err(e) = beat.send_polo().await {
            break e;
        }
        if doze
            .said
            .send_if_modified(|said| std::mem::replace(&mut said.asleep, false))
        {
            log::debug!(
                "Device {} on this Wi-Fi: heartbeat answered again, so awake",
                doze.device_id
            );
        }
        if let Some(answered) = answered.take() {
            let _ = answered.send(());
        }
        (heard, every) = (true, next);
    };
    log::debug!(
        "Device {} on this Wi-Fi: heartbeat ended: {ended:?}",
        doze.device_id
    );
    match heard {
        true => Beat::Answered,
        false => Beat::Unanswered,
    }
}

impl Device {
    /// The phone `udid`, found on this Wi-Fi at `address`: listed as Apple's device service lists a phone on Wi-Fi,
    /// with this computer's `pairing` for reaching it straight there and its heartbeat answered while the entry is
    /// kept; and a receiver that hears when it has gone. None unless, within 10 s, the device there gives its name and
    /// says it is that phone, and its heartbeat is answered (until then the phone would close any service). Both are
    /// asked at once, each on its own connection, so reaching a phone takes as long as the slower.
    pub(crate) async fn on_wifi(
        udid: &str,
        address: IpAddr,
        pairing: Arc<PairingFile>,
    ) -> Option<(Device, oneshot::Receiver<()>)> {
        let device_id = wifi_number(udid);
        let way = OnWifi::new(address, pairing.clone(), CONNECTION_LABEL);
        let (beating, answered, gone) = keep_beating(
            OnWifi::new(address, pairing.clone(), CONNECTION_LABEL),
            device_id,
        );
        let started = tokio::time::Instant::now();
        let took = |what| {
            log::debug!(
                "Device {device_id} on this Wi-Fi: {what} after {:.1} s",
                started.elapsed().as_secs_f32()
            )
        };
        let named = async {
            let named = name_of(&way, REACH, Some(udid)).await;
            took(if named.is_some() {
                "named"
            } else {
                "no name, or not the device paired,"
            });
            named.ok_or(())
        };
        let heard = async {
            let heard = matches!(tokio::time::timeout(REACH, answered).await, Ok(Ok(())));
            took(if heard {
                "heartbeat answered"
            } else {
                "heartbeat not answered"
            });
            heard.then_some(()).ok_or(())
        };
        // Either failing ends both at once.
        let (said, ()) = futures::future::try_join(named, heard).await.ok()?;
        let device = listed(udid, address, said, pairing, Some(beating));
        Some((device, gone))
    }

    /// The phone `udid` at `address` as `on_wifi` lists it, but with no heartbeat of its own: for sidelight-cli while
    /// the Sidelight app runs, which answers the heartbeat of every phone it lists. A phone keeps one heartbeat from a
    /// computer, and a second ends the first, so two would end each other, and the phone the services of whichever lost.
    pub(crate) async fn on_wifi_beside_app(
        udid: &str,
        address: IpAddr,
        pairing: Arc<PairingFile>,
    ) -> Option<Device> {
        let way = OnWifi::new(address, pairing.clone(), CONNECTION_LABEL);
        let Some(named) = name_of(&way, REACH, Some(udid)).await else {
            log::debug!(
                "A phone paired with this computer answered on this Wi-Fi: no name, or not the device paired"
            );
            return None;
        };
        Some(listed(udid, address, named, pairing, None))
    }
}

/// The number a phone on Wi-Fi is listed under, made from its UDID.
pub(super) fn wifi_number(udid: &str) -> u32 {
    number_from(udid, 0xE000_0000)
}

/// A phone on Wi-Fi as Apple's device service lists one, with this computer's pairing kept for reaching it, and its
/// heartbeat's answering if this holds it.
fn listed(
    udid: &str,
    address: IpAddr,
    said: device::Said,
    pairing: Arc<PairingFile>,
    beating: Option<Arc<Beating>>,
) -> Device {
    let at = UsbmuxdDevice {
        connection_type: Connection::Network(address),
        udid: udid.to_owned(),
        device_id: wifi_number(udid),
    };
    let kept = KeptPairing {
        pairing,
        _beating: beating,
        keeper: Default::default(),
    };
    Device::described(said, at, Some(kept))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};

    use idevice::installation_proxy::InstallationProxyClient;
    use plist::{Dictionary, Value};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::TcpListener;

    pub(crate) const UDID: &str = "00008110-000000000000000A";
    pub(crate) const MAC: &str = "02:00:00:00:a6:4c";
    const HOST_ID: &str = "HOST-ID";
    const APP: &str = "io.github.second-light.test";

    /// Stand-in certificates, as a pairing holds them: a root, and this computer's and the phone's signed by it.
    pub(crate) struct Keys {
        root: String,
        root_der: Vec<u8>,
        root_key: String,
        host: String,
        host_key: String,
        device: String,
        /// The phone's own certificate and key, for its side of TLS.
        device_der: Vec<u8>,
        device_key: Vec<u8>,
    }

    pub(crate) fn keys() -> Keys {
        let mut root = rcgen::CertificateParams::new(Vec::<String>::new());
        root.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let root = rcgen::Certificate::from_params(root).unwrap();
        let named = |name: &str| {
            rcgen::Certificate::from_params(rcgen::CertificateParams::new(vec![name.into()]))
                .unwrap()
        };
        let (host, device) = (named("host"), named("Device"));
        Keys {
            root: root.serialize_pem().unwrap(),
            root_der: root.serialize_der().unwrap(),
            root_key: root.serialize_private_key_pem(),
            host: host.serialize_pem_with_signer(&root).unwrap(),
            host_key: host.serialize_private_key_pem(),
            device: device.serialize_pem_with_signer(&root).unwrap(),
            device_der: device.serialize_der_with_signer(&root).unwrap(),
            device_key: device.serialize_private_key_der(),
        }
    }

    /// This computer's pairing with a phone, as Apple's service keeps it, with the HostID `host_id`.
    pub(crate) fn pairing(keys: &Keys, host_id: &str) -> Arc<PairingFile> {
        let data = |text: &str| Value::Data(text.as_bytes().to_vec());
        let pairing = dict([
            ("DeviceCertificate", data(&keys.device)),
            ("HostPrivateKey", data(&keys.host_key)),
            ("HostCertificate", data(&keys.host)),
            ("RootPrivateKey", data(&keys.root_key)),
            ("RootCertificate", data(&keys.root)),
            ("SystemBUID", "BUID".into()),
            ("HostID", host_id.into()),
            ("EscrowBag", Value::Data(vec![0])),
            ("WiFiMACAddress", MAC.into()),
        ]);
        Arc::new(PairingFile::from_value(&Value::Dictionary(pairing)).unwrap())
    }

    fn dict<const N: usize>(pairs: [(&str, Value); N]) -> Dictionary {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }

    /// A connection to the stand-in phone, plain or TLS.
    trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
    impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}
    type Stream = Box<dyn Duplex>;

    /// One message, framed as lockdown and its services frame them: its length, then a plist.
    async fn read(stream: &mut Stream) -> Option<Dictionary> {
        let length = stream.read_u32().await.ok()?;
        let mut body = vec![0; length as usize];
        stream.read_exact(&mut body).await.ok()?;
        plist::from_bytes(&body).ok()
    }

    async fn write(stream: &mut Stream, message: Dictionary) -> Option<()> {
        let mut body = Vec::new();
        Value::Dictionary(message).to_writer_xml(&mut body).ok()?;
        stream.write_u32(body.len() as u32).await.ok()?;
        stream.write_all(&body).await.ok()?;
        stream.flush().await.ok()
    }

    /// What a stand-in phone has heard.
    #[derive(Default)]
    pub(crate) struct Heard {
        /// Whether a heartbeat is connected and answering.
        pub(crate) beating: AtomicBool,
        /// Heartbeat connections so far.
        pub(crate) heartbeats: AtomicUsize,
        /// Whether all its values were asked for in a session, where a real phone's hold its number and IMEI.
        asked_all_in_session: AtomicBool,
        /// Set to make it leave the Wi-Fi: it stops answering anything, and takes no new connections.
        pub(crate) left: AtomicBool,
        /// Power assertions granted so far, and how many it holds now (their connections still open).
        pub(crate) assertions: AtomicUsize,
        pub(crate) asserting: AtomicUsize,
        /// How many times the last one held was let go, however briefly.
        pub(crate) emptied: AtomicUsize,
        /// The last assertion asked for.
        pub(crate) asked: Mutex<Option<Dictionary>>,
        /// When set, the first assertion granted is ended this many milliseconds after, as a phone ends one taken
        /// too early in a wake.
        pub(crate) ends_first: AtomicU64,
        /// When set, every assertion granted within this many milliseconds of the first is ended then, as a phone
        /// ends everything opened before Apple's device service has settled in.
        pub(crate) cuts_early: AtomicU64,
        first_granted: Mutex<Option<std::time::Instant>>,
        /// Notified to make it fall asleep regardless, ending every assertion.
        pub(crate) sleep: tokio::sync::Notify,
        /// Set to make its assertion agent refuse, or say a 4 GB answer follows.
        pub(crate) refuses: AtomicBool,
        pub(crate) oversized: AtomicBool,
        /// Set once its app has been uninstalled; `cuts_uninstall` makes it close the connection instead of saying so.
        app_gone: AtomicBool,
        cuts_uninstall: AtomicBool,
    }

    struct FakePhone {
        address: IpAddr,
        name: &'static str,
        product_type: &'static str,
        udid: &'static str,
        /// Answers it takes on each heartbeat before ending it, then whether it says it's going to sleep.
        beats: usize,
        sleeps: bool,
        tls: tokio_rustls::TlsAcceptor,
        heard: Arc<Heard>,
    }

    /// Starts a stand-in phone at `address`, with this name, model and UDID, acting as an iPhone 17 did on Wi-Fi:
    /// outside a session its lockdown gives only 8 values, no UDID or class among them; a session
    /// needs this computer's HostID, then TLS 1.2 with this computer's certificate; services start only in one, each
    /// on a port of its own with TLS; and it closes them while no heartbeat is answered. It asks its heartbeat every
    /// second (saying it'll ask again after the longest time there is: nothing stops a phone saying so), the first
    /// time half a second in (the iPhone asked at once: the half second shows a service used before the first
    /// answer), and ends it after `beats` answers, saying it's going to sleep if `sleeps`. What it hears is returned.
    pub(crate) async fn fake_phone(
        address: &str,
        (name, product_type, udid): (&'static str, &'static str, &'static str),
        keys: &Keys,
        (beats, sleeps): (usize, bool),
    ) -> Arc<Heard> {
        let address: IpAddr = address.parse().unwrap();
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        let mut root = rustls::RootCertStore::empty();
        root.add(CertificateDer::from(keys.root_der.clone()))
            .unwrap();
        let computer =
            rustls::server::WebPkiClientVerifier::builder_with_provider(root.into(), ring.clone())
                .build()
                .unwrap();
        let config = rustls::ServerConfig::builder_with_provider(ring)
            .with_protocol_versions(&[&rustls::version::TLS12])
            .unwrap()
            .with_client_cert_verifier(computer)
            .with_single_cert(
                vec![CertificateDer::from(keys.device_der.clone())],
                PrivateKeyDer::Pkcs8(keys.device_key.clone().into()),
            )
            .unwrap();
        let heard = Arc::new(Heard::default());
        let phone = Arc::new(FakePhone {
            address,
            name,
            product_type,
            udid,
            beats,
            sleeps,
            tls: Arc::new(config).into(),
            heard: heard.clone(),
        });
        let lockdown = idevice::lockdown::LockdownClient::LOCKDOWND_PORT;
        let listener = TcpListener::bind((address, lockdown)).await.unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                socket.set_nodelay(true).unwrap();
                if phone.heard.left.load(SeqCst) {
                    continue;
                }
                tokio::spawn(phone.clone().lockdown(Box::new(socket)));
            }
        });
        heard
    }

    impl FakePhone {
        /// Its values: only the iPhone's 8 outside a session, its UDID and class too in one.
        fn values(&self, session: bool) -> Dictionary {
            let mut values = dict([
                ("CPUArchitecture", "arm64e".into()),
                ("DeviceName", self.name.into()),
                ("HardwareModel", "J720AP".into()),
                ("HumanReadableProductVersionString", "26.2".into()),
                ("ProductName", "iPhone OS".into()),
                ("ProductType", self.product_type.into()),
                ("ProductVersion", "26.2".into()),
                ("SupportedDeviceFamilies", vec![Value::from(1u64)].into()),
            ]);
            if session {
                let class = self
                    .product_type
                    .trim_end_matches(|c: char| !c.is_alphabetic());
                values.insert("UniqueDeviceID".into(), self.udid.into());
                values.insert("DeviceClass".into(), class.into());
            }
            values
        }

        async fn lockdown(self: Arc<Self>, mut stream: Stream) {
            let mut session = false;
            while let Some(request) = read(&mut stream).await {
                let field = |key: &str| request.get(key).and_then(Value::as_string);
                let asked = field("Request").unwrap_or_default();
                let mut answer = match (asked, field("Key")) {
                    ("GetValue", None) => {
                        if session {
                            self.heard.asked_all_in_session.store(true, SeqCst);
                        }
                        dict([("Value", self.values(session).into())])
                    }
                    ("GetValue", Some(key)) => match self.values(session).remove(key) {
                        Some(value) => dict([("Key", key.into()), ("Value", value)]),
                        None => dict([("Error", "MissingValue".into())]),
                    },
                    ("StartSession", _) if field("HostID") == Some(HOST_ID) => {
                        dict([("SessionID", "1".into()), ("EnableSessionSSL", true.into())])
                    }
                    ("StartSession", _) => dict([("Error", "InvalidHostID".into())]),
                    ("StartService", _) if session => {
                        let service = field("Service").unwrap_or_default();
                        let port = self.clone().service(service.to_owned()).await;
                        dict([
                            ("Service", service.into()),
                            ("Port", u64::from(port).into()),
                            ("EnableServiceSSL", true.into()),
                        ])
                    }
                    _ => dict([("Error", "SessionInactive".into())]),
                };
                answer.insert("Request".into(), asked.into());
                let starting = answer.contains_key("SessionID");
                if write(&mut stream, answer).await.is_none() {
                    return;
                }
                if starting {
                    let Ok(secure) = self.tls.accept(stream).await else {
                        return;
                    };
                    stream = Box::new(secure);
                    session = true;
                }
            }
        }

        /// Starts the service `name` on a port of its own, with TLS: that port.
        async fn service(self: Arc<Self>, name: String) -> u16 {
            let listener = TcpListener::bind((self.address, 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                socket.set_nodelay(true).unwrap();
                let Ok(secure) = self.tls.accept(socket).await else {
                    return;
                };
                match name.as_str() {
                    "com.apple.mobile.heartbeat" => self.heartbeat(Box::new(secure)).await,
                    "com.apple.mobile.installation_proxy" => self.apps(Box::new(secure)).await,
                    "com.apple.mobile.assertion_agent" => self.agent(Box::new(secure)).await,
                    _ => {}
                }
            });
            port
        }

        /// Asks every second whether this computer is there, `beats` times. Once it has left the Wi-Fi the connection
        /// breaks, as keep-alive breaks it to a phone that has gone silent (which can't be had on this computer's own
        /// network: the system answers keep-alive for a stand-in that's still running).
        async fn heartbeat(&self, mut stream: Stream) {
            self.heard.heartbeats.fetch_add(1, SeqCst);
            tokio::time::sleep(Duration::from_millis(500)).await;
            for _ in 0..self.beats {
                if self.heard.left.load(SeqCst) {
                    self.heard.beating.store(false, SeqCst);
                    return;
                }
                let marco = dict([("Command", "Marco".into()), ("Interval", u64::MAX.into())]);
                let answer = async {
                    write(&mut stream, marco).await?;
                    read(&mut stream).await
                };
                match tokio::time::timeout(Duration::from_secs(3), answer).await {
                    Ok(Some(polo)) if polo.get("Command") == Some(&"Polo".into()) => {
                        self.heard.beating.store(true, SeqCst);
                    }
                    _ => break,
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            self.heard.beating.store(false, SeqCst);
            if self.sleeps {
                write(&mut stream, dict([("Command", "SleepyTime".into())])).await;
            }
        }

        /// The user's apps while a heartbeat is answered; otherwise the connection closed, as the iPhone did.
        async fn apps(&self, mut stream: Stream) {
            while let Some(request) = read(&mut stream).await {
                if !self.heard.beating.load(SeqCst) {
                    return;
                }
                if request.get("Command") == Some(&"Uninstall".into()) {
                    assert_eq!(request.get("ApplicationIdentifier"), Some(&APP.into()));
                    self.heard.app_gone.store(true, SeqCst);
                    if self.heard.cuts_uninstall.load(SeqCst) {
                        return;
                    }
                    let step = dict([
                        ("Status", "RemovingApplication".into()),
                        ("PercentComplete", 50u64.into()),
                    ]);
                    write(&mut stream, step).await;
                    write(&mut stream, dict([("Status", "Complete".into())])).await;
                    continue;
                }
                assert_eq!(request.get("Command"), Some(&"Lookup".into()));
                let app = dict([("CFBundleDisplayName", "Sidelight Test".into())]);
                let asked = request.get("ClientOptions").and_then(Value::as_dictionary);
                let ids = asked
                    .and_then(|o| o.get("BundleIDs"))
                    .and_then(Value::as_array);
                let wanted = ids.is_none_or(|ids| ids.contains(&APP.into()));
                let found = match wanted && !self.heard.app_gone.load(SeqCst) {
                    true => dict([(APP, app.into())]),
                    false => Dictionary::new(),
                };
                let answer = dict([
                    ("LookupResult", found.into()),
                    ("Status", "Complete".into()),
                ]);
                if write(&mut stream, answer).await.is_none() {
                    return;
                }
            }
        }

        /// Holds a power assertion while its connection stays open, up to the time asked for, answering the asking with
        /// an empty dictionary, as the iPhone did.
        async fn agent(&self, mut stream: Stream) {
            let Some(asked) = read(&mut stream).await else {
                return;
            };
            if self.heard.oversized.load(SeqCst) {
                let _ = stream.write_u32(u32::MAX).await;
                let _ = stream.flush().await;
                return std::future::pending().await;
            }
            if self.heard.refuses.load(SeqCst) {
                let refused = dict([("Error", "InvalidAssertion".into())]);
                write(&mut stream, refused).await;
                return;
            }
            let first = self.heard.assertions.fetch_add(1, SeqCst) == 0;
            let lasts = asked.get("AssertionTimeoutKey").and_then(Value::as_real);
            *self.heard.asked.lock().unwrap() = Some(asked);
            let granted = std::time::Instant::now();
            let first_granted = *self
                .heard
                .first_granted
                .lock()
                .unwrap()
                .get_or_insert(granted);
            if write(&mut stream, Dictionary::new()).await.is_none() {
                return;
            }
            self.heard.asserting.fetch_add(1, SeqCst);
            let cut = first_granted + Duration::from_millis(self.heard.cuts_early.load(SeqCst));
            let ends = match self.heard.ends_first.load(SeqCst) {
                ends if first && ends > 0 => Duration::from_millis(ends),
                _ if granted < cut => cut - granted,
                _ => Duration::MAX,
            };
            let ends = ends.min(lasts.map_or(Duration::MAX, Duration::from_secs_f64));
            let mut byte = [0];
            tokio::select! {
                _ = stream.read(&mut byte) => {}
                () = tokio::time::sleep(ends) => {}
                () = self.heard.sleep.notified() => {}
            }
            if self.heard.asserting.fetch_sub(1, SeqCst) == 1 {
                self.heard.emptied.fetch_add(1, SeqCst);
            }
        }
    }

    /// Whether `what` comes true within `limit`.
    pub(crate) async fn within(limit: Duration, what: impl Fn() -> bool) -> bool {
        let start = std::time::Instant::now();
        while !what() {
            if start.elapsed() > limit {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    fn at(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    #[tokio::test]
    async fn a_phone_on_wifi_is_listed_as_wifi_and_reached_at_its_own_address() {
        let keys = keys();
        let ours = pairing(&keys, HOST_ID);
        let ipad = ("Test iPad", "iPad13,4", UDID);
        let heard = fake_phone("127.0.0.2", ipad, &keys, (usize::MAX, false)).await;

        let (phone, _gone) = Device::on_wifi(UDID, at("127.0.0.2"), ours.clone())
            .await
            .expect("the phone gave its name");
        assert_eq!((phone.shown_name(), phone.tablet), ("Test iPad", true));
        assert_eq!(phone.to_string(), "[WiFi] Test iPad");
        assert!(
            !heard.asked_all_in_session.load(SeqCst),
            "its UDID asked for alone"
        );
        assert!(!crate::on_cable(&phone));
        assert!((0xE000_0000..0xF000_0000).contains(&phone.device_id));
        // Its pairing is the one given, with no device service asked.
        assert_eq!(phone.pair_record().await.unwrap().host_id, HOST_ID);
        assert!(matches!(
            phone.link("test"),
            Ok(crate::link::DeviceLink::Lockdown(_))
        ));
        // Neither the phone nor its way in prints the pairing (its private key).
        let key = keys.host_key.lines().nth(1).unwrap();
        assert!(!format!("{phone:?}").contains(HOST_ID));
        assert!(!format!("{phone:?}").contains(key));
        let way = phone.lockdown("test", "not connected").unwrap();
        assert!(!format!("{way:?}").contains(key));

        // Nothing answering there, another device answering, or a phone that doesn't take this computer's pairing:
        // not listed.
        assert!(
            Device::on_wifi(UDID, at("127.0.0.3"), ours.clone())
                .await
                .is_none()
        );
        let other = "00008110-000000000000000B";
        let someone = ("Someone else", "iPhone18,1", other);
        fake_phone("127.0.0.4", someone, &keys, (usize::MAX, false)).await;
        assert!(
            Device::on_wifi(UDID, at("127.0.0.4"), ours.clone())
                .await
                .is_none()
        );
        let refused = pairing(&keys, "ANOTHER-COMPUTER");
        fake_phone("127.0.0.5", ipad, &keys, (usize::MAX, false)).await;
        assert!(
            Device::on_wifi(UDID, at("127.0.0.5"), refused)
                .await
                .is_none()
        );
    }

    /// Outside a session a device on Wi-Fi gives no class, but its model says what it is.
    #[tokio::test]
    async fn outside_a_session_a_device_is_known_by_its_model() {
        let keys = keys();
        let ours = pairing(&keys, HOST_ID);
        let ipad = ("Test iPad", "iPad13,4", UDID);
        let iphone = ("Test iPhone", "iPhone18,1", UDID);
        fake_phone("127.0.0.6", ipad, &keys, (usize::MAX, false)).await;
        fake_phone("127.0.0.7", iphone, &keys, (usize::MAX, false)).await;
        let named = async |address: &str| {
            let way = OnWifi::new(at(address), ours.clone(), "test");
            name_of(&way, Duration::from_secs(5), None).await
        };
        let is = |name, kind| Some(device::Said::new(name, Some(kind)));
        assert_eq!(named("127.0.0.6").await, is("Test iPad", "iPad"));
        assert_eq!(named("127.0.0.7").await, is("Test iPhone", "iPhone"));
        let tv = ("Test TV", "AppleTV14,1", UDID);
        fake_phone("127.0.0.45", tv, &keys, (usize::MAX, false)).await;
        let (tv, _gone) = Device::on_wifi(UDID, at("127.0.0.45"), ours.clone())
            .await
            .expect("the Apple TV gave its name");
        assert!(tv.apple_tv && !tv.tablet && !tv.paired_tv());
    }

    /// A listed phone's heartbeat is answered, as Apple's device service answers it, until the listing is dropped (an
    /// install failed while none was, though the phone may have been falling asleep).
    #[tokio::test]
    async fn a_listed_phone_has_its_heartbeat_answered_until_dropped() {
        let keys = keys();
        let ours = pairing(&keys, HOST_ID);
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.8", phone, &keys, (usize::MAX, false)).await;
        // Unanswered, the stand-in closes a service as the phone did.
        let way = OnWifi::new(at("127.0.0.8"), ours.clone(), "test");
        let mut apps = InstallationProxyClient::connect(&way).await.unwrap();
        assert!(apps.get_apps(Some("User"), None).await.is_err());

        // Listed once its heartbeat is answered, so usable at once (before the stand-in's first question, listed or
        // not, it would close this).
        let (phone, gone) = Device::on_wifi(UDID, at("127.0.0.8"), ours)
            .await
            .expect("listed");
        assert_eq!(phone.app_names().await.unwrap()[APP], "Sidelight Test");
        let beating = || heard.beating.load(SeqCst);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(beating(), "and stays answered");
        assert_eq!(phone.app_names().await.unwrap().len(), 1);

        drop(phone);
        assert!(
            within(Duration::from_secs(5), || !beating()).await,
            "it stops with the listing"
        );
        assert!(gone.await.is_err(), "and the listing hears it");
        tokio::time::sleep(AGAIN + Duration::from_secs(1)).await;
        assert_eq!(heard.heartbeats.load(SeqCst), 1, "for good");
    }

    /// Told so by the phone, or found out by asking again when the connection goes first.
    #[tokio::test]
    async fn an_app_is_uninstalled_even_if_the_phone_never_says_so() {
        use crate::Uninstalled::Gone;
        for (address, cuts) in [("127.0.0.46", false), ("127.0.0.47", true)] {
            let keys = keys();
            let phone = ("Test iPhone", "iPhone18,1", UDID);
            let heard = fake_phone(address, phone, &keys, (usize::MAX, false)).await;
            heard.cuts_uninstall.store(cuts, SeqCst);
            let (phone, _gone) = Device::on_wifi(UDID, at(address), pairing(&keys, HOST_ID))
                .await
                .expect("listed");
            assert!(matches!(phone.uninstall("another.app").await, Gone));
            assert!(!heard.app_gone.load(SeqCst), "one that isn't there");
            assert!(matches!(phone.uninstall(APP).await, Gone), "cut: {cuts}");
            assert!(heard.app_gone.load(SeqCst));
            assert_eq!(phone.app_names().await.unwrap().len(), 0);
        }
    }

    /// The phone ends the heartbeat (it closed it, or the connection broke) while still there: it's answered again at
    /// once, and the phone stays listed.
    #[tokio::test]
    async fn the_heartbeat_starts_again_at_once_when_the_phone_ends_it() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.9", phone, &keys, (2, false)).await;
        let (_phone, mut gone) = Device::on_wifi(UDID, at("127.0.0.9"), pairing(&keys, HOST_ID))
            .await
            .expect("listed");
        let again = || heard.heartbeats.load(SeqCst) >= 3;
        assert!(
            within(Duration::from_secs(10), again).await,
            "started again"
        );
        assert!(
            gone.try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Empty)
        );
    }

    /// Where its Wi-Fi can't be asked (as a stand-in's on this computer can't), a phone that leaves the Wi-Fi: its
    /// heartbeat breaks and it can't be reached again, so it's gone at once, though the listing is still held.
    #[tokio::test]
    async fn a_phone_leaving_the_wifi_is_gone_at_once() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.12", phone, &keys, (usize::MAX, false)).await;
        let (_phone, gone) = Device::on_wifi(UDID, at("127.0.0.12"), pairing(&keys, HOST_ID))
            .await
            .expect("listed");
        heard.left.store(true, SeqCst);
        let start = std::time::Instant::now();
        let noticed = tokio::time::timeout(Duration::from_secs(10), gone).await;
        assert!(noticed.is_ok(), "noticed");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    /// The leave watch starts only once the phone's heartbeat is first answered, so a phone slow to take a connection
    /// on its way back isn't given up before it's reached.
    #[cfg(any(windows, target_os = "linux"))]
    #[tokio::test]
    async fn a_phone_is_watched_for_leaving_only_once_reached() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.19", phone, &keys, (usize::MAX, false)).await;
        heard.left.store(true, SeqCst);
        let way = OnWifi::new(at("127.0.0.19"), pairing(&keys, HOST_ID), "test");
        let (tell, answered) = oneshot::channel();
        let watching = Arc::new(AtomicBool::new(false));
        let watch = {
            let watching = watching.clone();
            move || async move { watching.store(true, SeqCst) }
        };
        let beating =
            tokio::spawn(async move { beat_and_watch(&way, tell, &Doze::new(0), watch).await });
        tokio::time::sleep(AGAIN).await;
        assert!(!watching.load(SeqCst), "not watched before it's reached");
        assert!(!beating.is_finished(), "still trying to reach it");
        heard.left.store(false, SeqCst);
        let first = tokio::time::timeout(AGAIN * 2 + Duration::from_secs(2), answered).await;
        assert!(matches!(first, Ok(Ok(()))), "answered");
        assert!(
            within(Duration::from_secs(2), || watching.load(SeqCst)).await,
            "watched"
        );
        let ended = tokio::time::timeout(Duration::from_secs(2), beating).await;
        assert!(ended.is_ok(), "ends with its watch");
    }

    /// Where its Wi-Fi says whether it's there, a phone dozing that takes no connection for a while (half a minute was
    /// seen) isn't given up, and its heartbeat is answered again once it takes one.
    #[cfg(any(windows, target_os = "linux"))]
    #[tokio::test]
    async fn where_its_wifi_is_asked_a_phone_taking_no_connection_isnt_given_up() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.18", phone, &keys, (usize::MAX, false)).await;
        let way = OnWifi::new(at("127.0.0.18"), pairing(&keys, HOST_ID), "test");
        let (tell, answered) = oneshot::channel();
        let beating =
            tokio::spawn(
                async move { beat_while_there(&way, &mut Some(tell), &Doze::new(0)).await },
            );
        let first = tokio::time::timeout(REACH, answered).await;
        assert!(matches!(first, Ok(Ok(()))), "answered");

        heard.left.store(true, SeqCst);
        tokio::time::sleep(AGAIN * 2).await;
        assert!(!beating.is_finished(), "not given up");
        let before = heard.heartbeats.load(SeqCst);
        heard.left.store(false, SeqCst);
        let again = || heard.heartbeats.load(SeqCst) > before && heard.beating.load(SeqCst);
        assert!(
            within(AGAIN * 2 + Duration::from_secs(2), again).await,
            "answered again"
        );
        beating.abort();
    }

    /// Where its Wi-Fi says whether it's there, a phone saying it's going to sleep is dozing (its watch allows it
    /// longer) until its heartbeat is answered again, which is started again at once when its watch hears it awake,
    /// not a minute later; and each question its heartbeat hears tells the watch it's still there.
    #[cfg(any(windows, target_os = "linux"))]
    #[tokio::test]
    async fn a_phone_going_to_sleep_dozes_until_its_heartbeat_is_answered_again() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        // Two answers on each heartbeat, then it says it's going to sleep.
        let heard = fake_phone("127.0.0.20", phone, &keys, (2, true)).await;
        let way = OnWifi::new(at("127.0.0.20"), pairing(&keys, HOST_ID), "test");
        let doze = Arc::new(Doze::new(0));
        let mut said = doze.said.subscribe();
        let beating = {
            let doze = doze.clone();
            tokio::spawn(async move { beat_while_there(&way, &mut None, &doze).await })
        };
        let asleep = tokio::time::timeout(REACH, said.wait_for(|said| said.asleep)).await;
        assert!(
            asleep.is_ok_and(|seen| seen.is_ok()),
            "dozing once it says so"
        );
        let slept = said.borrow().at;
        tokio::time::sleep(AGAIN).await;
        assert_eq!(heard.heartbeats.load(SeqCst), 1, "left alone");
        assert!(said.borrow().asleep, "still dozing");
        doze.woke.notify_waiters();
        let answered = tokio::time::timeout(AGAIN, said.wait_for(|said| !said.asleep)).await;
        assert!(
            answered.is_ok_and(|seen| seen.is_ok()),
            "awake once answered"
        );
        assert!(said.borrow().at > slept, "heard by its heartbeat");
        assert_eq!(heard.heartbeats.load(SeqCst), 2, "started again at once");
        beating.abort();
    }

    /// A phone going to sleep says so: its heartbeat is started again only a minute later, so as not to keep waking
    /// it, and it stays listed meanwhile.
    #[tokio::test]
    async fn a_phone_going_to_sleep_is_left_alone_a_while() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.10", phone, &keys, (1, true)).await;
        let (_phone, mut gone) = Device::on_wifi(UDID, at("127.0.0.10"), pairing(&keys, HOST_ID))
            .await
            .expect("listed");
        tokio::time::sleep(AGAIN * 2 + Duration::from_secs(2)).await;
        assert_eq!(heard.heartbeats.load(SeqCst), 1);
        assert!(
            gone.try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Empty)
        );
    }

    /// Beside the app, which answers the phone's heartbeat, sidelight-cli lists it without one of its own: a second
    /// from this computer ends the app's, and the phone closes the services of whichever lost (an install failed so).
    #[tokio::test]
    async fn beside_the_app_a_phone_is_listed_without_a_heartbeat_of_its_own() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.15", phone, &keys, (usize::MAX, false)).await;
        let listed = Device::on_wifi_beside_app(UDID, at("127.0.0.15"), pairing(&keys, HOST_ID))
            .await
            .expect("the phone gave its name");
        assert_eq!(listed.to_string(), "[WiFi] Test iPhone");
        assert_eq!(listed.pair_record().await.unwrap().host_id, HOST_ID);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(heard.heartbeats.load(SeqCst), 0);
        let someone = ("Someone else", "iPhone18,1", "00008110-000000000000000B");
        fake_phone("127.0.0.16", someone, &keys, (usize::MAX, false)).await;
        assert!(
            Device::on_wifi_beside_app(UDID, at("127.0.0.16"), pairing(&keys, HOST_ID))
                .await
                .is_none()
        );
    }
    /// A phone whose heartbeat isn't answered would close every service, so it isn't listed.
    #[tokio::test]
    async fn a_phone_whose_heartbeat_goes_unanswered_isnt_listed() {
        let keys = keys();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.11", phone, &keys, (0, false)).await;
        let listed = Device::on_wifi(UDID, at("127.0.0.11"), pairing(&keys, HOST_ID)).await;
        assert!(listed.is_none());
        assert!(heard.heartbeats.load(SeqCst) >= 1, "it was tried");
    }

    #[tokio::test]
    async fn connections_let_go_of_a_phone_that_stops_answering() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        for (heartbeat, probes) in [(false, 4), (true, 2)] {
            let stream = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            notice_when_gone(&stream, heartbeat).unwrap();
            let socket = socket2::SockRef::from(&stream);
            assert!(socket.keepalive().unwrap());
            assert_eq!(socket.tcp_keepalive_retries().unwrap(), probes);
            // Linux: a gap of at least a second, and a time limit between the first probe and the last.
            #[cfg(target_os = "linux")]
            {
                let quiet = socket.tcp_keepalive_time().unwrap();
                let gap = socket.tcp_keepalive_interval().unwrap();
                let limit = socket.tcp_user_timeout().unwrap().expect("a limit");
                assert!(gap >= Duration::from_secs(1), "{gap:?}");
                assert!(limit > quiet && limit <= quiet + gap * probes, "{limit:?}");
            }
        }
    }
}
