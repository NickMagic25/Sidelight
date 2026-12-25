//! A trusted computer relays two connections to an iPhone or iPad over USB. The server
//! creates its own identity and pairs over those connections. The caller sets the time
//! limit and can cancel by dropping the futures. Nothing is saved here.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use idevice::core_device_proxy::CoreDeviceProxy;
use idevice::lockdown::LockdownClient;
use idevice::provider::{IdeviceProvider, UsbmuxdProvider};
use idevice::remote_pairing::errors::RemotePairingError;
use idevice::remote_pairing::{RemotePairingClient, RpPairingFile, RpPairingSocketProvider};
use idevice::rsd::RsdHandshake;
use idevice::tcp::handle::{AdapterHandle, StreamHandle};
use idevice::usbmuxd::{Connection, UsbmuxdAddr};
use idevice::{IdeviceError, IdeviceService, ReadWrite, RemoteXpcClient};
use plist::Value;
use serde::Serialize;
use tokio::time::timeout;

use crate::device::CONNECTION_LABEL;
use sidelight_core::developer::Platform;

/// The UDID formats accepted by the server, including older Apple TVs.
pub fn valid_device(id: &str) -> bool {
    if let Some((left, right)) = id.split_once('-') {
        left.len() == 8
            && right.len() == 16
            && left
                .bytes()
                .chain(right.bytes())
                .all(|b| b.is_ascii_hexdigit())
    } else {
        matches!(id.len(), 24 | 40) && id.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// A hardware product type, including newer models absent from the display-name table.
pub fn matches_product(kind: Platform, product: &str) -> bool {
    let version = match kind {
        Platform::Tvos => product.strip_prefix("AppleTV"),
        Platform::Ios => product
            .strip_prefix("iPad")
            .or_else(|| product.strip_prefix("iPhone")),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    version
        .and_then(|v| v.split_once(','))
        .is_some_and(|(a, b)| digits(a) && digits(b))
}

/// The only device service that `UsbIosDevice::open` reaches.
const PAIRING_SERVICE: &str = "com.apple.internal.dt.coredevice.untrusted.tunnelservice";
/// Pairing takes two connections: one to pair, one to confirm it.
const OPENS: u8 = 2;
/// How long each device on a cable has to say what it is.
const ASK: Duration = Duration::from_secs(10);
/// How long a connection to the pairing service may take, the tunnel to it included.
const OPEN: Duration = Duration::from_secs(30);

/// Only predetermined messages cross the terminal boundary. The library's
/// underlying errors may contain details about the device or pairing.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("{0}")]
pub struct Error(pub &'static str);

impl From<IdeviceError> for Error {
    fn from(_: IdeviceError) -> Self {
        Self("The device connection failed")
    }
}

/// One trusted iPhone or iPad. Its pairing service is only contacted on `open`.
pub struct UsbIosDevice {
    class: &'static str,
    udid: String,
    provider: UsbmuxdProvider,
    /// The tunnel both connections go through, and the pairing service's port in it.
    route: Option<(AdapterHandle, u16)>,
    opens_left: u8,
}

/// Find exactly one USB iPhone or iPad that already trusts this computer.
/// A second candidate or an unidentified USB device makes the selection ambiguous.
pub async fn usb_ios_device() -> Result<UsbIosDevice, Error> {
    usb_ios_device_at(crate::usbmuxd()).await
}

async fn usb_ios_device_at(service: UsbmuxdAddr) -> Result<UsbIosDevice, Error> {
    let list = async { service.connect(0).await?.get_devices().await };
    let devices = timeout(ASK, list)
        .await
        .map_err(|_| Error("This computer's device service didn't answer"))??;
    let mut selected = None;
    for device in devices {
        if device.connection_type != Connection::Usb || crate::left_out(&device) {
            continue;
        }
        let provider = device.to_provider(service.clone(), CONNECTION_LABEL);
        let class = timeout(ASK, async {
            let mut lockdown = LockdownClient::connect(&provider).await?;
            text(&mut lockdown, "DeviceClass").await
        });
        let class =
            class.await.ok().and_then(Result::ok).ok_or_else(|| {
                Error("A USB device didn't say what it is. Unlock it or unplug it.")
            })?;
        let class = match class.as_str() {
            "iPhone" => "iPhone",
            "iPad" => "iPad",
            _ => continue,
        };
        if selected.is_some() {
            return Err(Error(
                "More than one iPhone or iPad is connected by USB. Leave only the one to pair.",
            ));
        }
        selected = Some((provider, class));
    }
    let (provider, class) = selected.ok_or(Error("No iPhone or iPad is connected by USB"))?;
    let udid = timeout(ASK, trusted_udid(&provider, class))
        .await
        .map_err(|_| Error("The device didn't answer. Unlock it and try again."))??;
    Ok(UsbIosDevice {
        class,
        udid,
        provider,
        route: None,
        opens_left: OPENS,
    })
}

/// Recheck the device and its software in a session only a trusted computer can start.
async fn trusted_udid(provider: &UsbmuxdProvider, expected_class: &str) -> Result<String, Error> {
    let record = provider.get_pairing_file().await.map_err(|_| {
        Error("The device doesn't trust this computer yet. Connect by USB and tap Trust first.")
    })?;
    let mut lockdown = LockdownClient::connect(provider).await?;
    lockdown
        .start_session(&record)
        .await
        .map_err(|_| Error("The device did not accept this computer's USB trust session"))?;
    let udid = text(&mut lockdown, "UniqueDeviceID").await?;
    let class = text(&mut lockdown, "DeviceClass").await?;
    if class != expected_class || !same_udid(&udid, &provider.udid) {
        return Err(Error("The device identity changed during USB selection"));
    }
    if !supported_version(&text(&mut lockdown, "ProductVersion").await?) {
        return Err(Error("The device needs iOS or iPadOS 17.4 or later"));
    }
    Ok(udid)
}

fn supported_version(version: &str) -> bool {
    if !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return false;
    }
    let mut parts = version.split('.').map(str::parse::<u32>);
    let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) else {
        return false;
    };
    // A patch number is optional. Reject malformed or extra components.
    let valid_patch = matches!(parts.next(), None | Some(Ok(_))) && parts.next().is_none();
    (major, minor) >= (17, 4) && valid_patch
}

/// One value, asked for alone: the library logs every answer, and all of them together hold the serial number and more.
async fn text(lockdown: &mut LockdownClient, key: &str) -> Result<String, Error> {
    let value = lockdown.get_value(Some(key), None).await?;
    let text = value.as_string().filter(|text| !text.is_empty());
    Ok(text
        .ok_or_else(|| Error("The device gave an unexpected answer"))?
        .to_owned())
}

/// Apple's device service can list a UDID without the hyphen the device itself gives.
fn same_udid(a: &str, b: &str) -> bool {
    let bare = |udid: &str| udid.replace('-', "");
    !bare(a).is_empty() && bare(a) == bare(b)
}

impl UsbIosDevice {
    pub fn class(&self) -> &'static str {
        self.class
    }

    pub fn udid(&self) -> &str {
        &self.udid
    }

    /// A raw connection to the device's pairing service, for the server to pair over. There are only two, both through
    /// the one tunnel; after a failed or cancelled one there are no more, and pairing starts again from `usb_ios_device`.
    pub async fn open(&mut self) -> Result<StreamHandle, Error> {
        let left = std::mem::take(&mut self.opens_left);
        if left == 0 {
            return Err(Error("This pairing's connections are used up: start again"));
        }
        let stream = timeout(OPEN, self.connect())
            .await
            .map_err(|_| Error("The device's pairing service took too long to answer"))??;
        self.opens_left = left - 1;
        Ok(stream)
    }

    async fn connect(&mut self) -> Result<StreamHandle, Error> {
        let (tunnel, port) = match &mut self.route {
            Some(route) => route,
            None => {
                let route = route(&self.provider, &self.udid).await?;
                self.route.insert(route)
            }
        };
        tunnel
            .connect(*port)
            .await
            .map_err(|_| Error("The USB pairing stream did not open"))
    }
}

/// The tunnel to the device `udid` and its pairing service's port there.
async fn route(provider: &UsbmuxdProvider, udid: &str) -> Result<(AdapterHandle, u16), Error> {
    let proxy = CoreDeviceProxy::connect(provider)
        .await
        .map_err(|_| Error("Could not open the USB device tunnel"))?;
    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let mut tunnel = proxy.create_software_tunnel()?;
    tunnel.set_mss(crate::remote::TUNNEL_MSS);
    let mut tunnel = tunnel.to_async_handle();
    let rsd = tunnel
        .connect(rsd_port)
        .await
        .map_err(|_| Error("USB service discovery connection failed"))?;
    let services = RsdHandshake::new(rsd)
        .await
        .map_err(|_| Error("USB service discovery failed"))?;
    let port = pairing_port(&services, udid)?;
    Ok((tunnel, port))
}

/// The pairing service's port, once the far end of the tunnel has said it's the device `udid`.
fn pairing_port(services: &RsdHandshake, udid: &str) -> Result<u16, Error> {
    let given = services.properties.get("UniqueDeviceID");
    let given = given
        .and_then(Value::as_string)
        .ok_or_else(|| Error("The device didn't give its UDID through the tunnel"))?;
    if !same_udid(given, udid) {
        return Err(Error("The tunnel leads to another device"));
    }
    let service = services.services.get(PAIRING_SERVICE);
    Ok(service
        .ok_or_else(|| Error("The device has no pairing service"))?
        .port)
}

/// Pairs with the device at the other end of `first`, under an identity made here, then has the device confirm it over a
/// connection from `second`, asked for only once the device has agreed. The pairing is returned only when confirmed, and
/// is saved nowhere. The device asks its owner, so this can wait as long as they do.
pub async fn pair<S, F, Fut>(first: S, second: F) -> Result<RpPairingFile, Error>
where
    S: ReadWrite + 'static,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<S, Error>>,
{
    // The identifier comes from this name, so the whole of the UUID is in it.
    let host = format!("sidelight-{}", uuid::Uuid::new_v4().simple());
    let mut pairing = RpPairingFile::generate(&host);

    // The library's `connect` isn't used: it pairs after any failure to verify, so over the second connection it would
    // pair again rather than say the first pairing didn't hold.
    // The first connection stays open to the end: the service sees it still there while it confirms.
    let first = Channel::over(first)
        .await
        .map_err(|_| Error("Could not open the first pairing stream"))?;
    let mut enrolling = RemotePairingClient::new(first, &host, &mut pairing);
    enrolling
        .attempt_pair_verify()
        .await
        .map_err(|_| Error("Could not start the pairing exchange"))?;
    match enrolling.validate_pairing().await {
        Err(IdeviceError::RemotePairing(RemotePairingError::PairVerifyFailed)) => {}
        Err(_) => return Err(Error("The initial pairing check failed")),
        Ok(()) => return Err(Error("The device accepted an identity it can't know")),
    }
    enrolling
        .pair(async |()| "000000".to_owned(), ())
        .await
        .map_err(|e| match e {
            IdeviceError::RemotePairing(RemotePairingError::PairingRejected(_)) => {
                Error("The device rejected the trust request")
            }
            _ => Error("Pairing failed before confirmation"),
        })?;

    let second = Channel::over(second().await?)
        .await
        .map_err(|_| Error("Could not open the confirmation stream"))?;
    let mut confirming = RemotePairingClient::new(second, &host, &mut pairing);
    confirming
        .attempt_pair_verify()
        .await
        .map_err(|_| Error("The confirmation stream closed"))?;
    confirming.validate_pairing().await.map_err(|e| match e {
        IdeviceError::RemotePairing(RemotePairingError::PairVerifyFailed) => {
            Error("The device didn't confirm the pairing")
        }
        _ => Error("Could not verify the second pairing exchange"),
    })?;
    Ok(pairing)
}

/// The pairing service's messages over one connection. The library's own reader panics when the connection ends, which
/// would end the whole program in a release build; this one gives the error.
#[derive(Debug)]
struct Channel<S: ReadWrite>(RemoteXpcClient<S>);

impl<S: ReadWrite> Channel<S> {
    /// Past the opening handshake, and the service's own first message.
    async fn over(stream: S) -> Result<Self, Error> {
        let mut xpc = RemoteXpcClient::new(stream).await?;
        xpc.do_handshake().await?;
        xpc.recv_root().await?;
        Ok(Self(xpc))
    }
}

type Sending<'a> = Pin<Box<dyn Future<Output = Result<(), IdeviceError>> + Send + 'a>>;
type Receiving<'a> = Pin<Box<dyn Future<Output = Result<Value, IdeviceError>> + Send + 'a>>;

impl<S: ReadWrite> RpPairingSocketProvider for Channel<S> {
    fn send_plain(&mut self, value: impl Serialize, seq: usize) -> Sending<'_> {
        self.0.send_plain(value, seq)
    }

    fn send_encrypted(&mut self, ciphertext: Vec<u8>, seq: usize) -> Sending<'_> {
        self.0.send_encrypted(ciphertext, seq)
    }

    fn recv_plain<'a>(&'a mut self) -> Receiving<'a> {
        Box::pin(async move {
            let message = self.0.recv_root().await?;
            let value = message
                .into_dictionary()
                .and_then(|mut message| message.remove("value"))
                .ok_or_else(|| {
                    IdeviceError::UnexpectedResponse("no value in the pairing message".into())
                })?;
            let plain = ["message", "plain", "_0"]
                .iter()
                .try_fold(&value, |at, key| at.as_dictionary()?.get(key));
            Ok(plain.cloned().unwrap_or(value)) // whole when encrypted, as the library expects
        })
    }

    fn serialize_bytes(bytes: &[u8]) -> Value {
        RemoteXpcClient::<S>::serialize_bytes(bytes)
    }

    fn deserialize_bytes(value: Value) -> Option<Vec<u8>> {
        RemoteXpcClient::<S>::deserialize_bytes(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use idevice::rsd::RsdService;
    use idevice::xpc::XPCMessage;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    const UDID: &str = "00008103-000000000000000A";

    fn dict<const N: usize>(pairs: [(&str, Value); N]) -> Value {
        let pairs = pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value));
        Value::Dictionary(pairs.collect())
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        /// Its owner taps Don't Trust.
        Refuses,
        /// Its owner doesn't answer.
        Waits,
        /// Leaves instead of giving this answer (0 its first message).
        Leaves(usize),
    }

    type Events = Arc<Mutex<Vec<&'static str>>>;

    async fn say(socket: &mut DuplexStream, message: Value) -> Option<()> {
        let body = XPCMessage::new(None, Some(message.into()), None);
        let body = body.encode(1).unwrap();
        let mut frame = (body.len() as u32).to_be_bytes()[1..].to_vec();
        frame.extend([0, 0, 0, 0, 0, 1]); // data, no flags, the root stream
        frame.extend(body);
        socket.write_all(&frame).await.ok()
    }

    fn event(event: Value) -> Value {
        let plain = dict([(
            "plain",
            dict([("_0", dict([("event", dict([("_0", event)]))]))]),
        )]);
        dict([("value", dict([("message", plain)]))])
    }

    /// The next message with something in it.
    async fn hear(socket: &mut DuplexStream) -> Option<Value> {
        loop {
            let mut head = [0; 9];
            socket.read_exact(&mut head).await.ok()?;
            let length = u32::from_be_bytes([0, head[0], head[1], head[2]]);
            let mut body = vec![0; length as usize];
            socket.read_exact(&mut body).await.ok()?;
            if head[3] != 0 {
                continue; // not data
            }
            let message = XPCMessage::decode(&body).unwrap().message;
            let message = message.map(|message| message.to_plist());
            if let Some(value) = message
                .as_ref()
                .and_then(|m| m.as_dictionary()?.get("value"))
            {
                return Some(value.clone());
            }
        }
    }

    async fn ipad(mut socket: DuplexStream, how: How, events: Events) {
        // Held until the server lets go, unless this one left.
        if serve(&mut socket, how, &events).await.is_some() {
            while hear(&mut socket).await.is_some() {}
        }
        events.lock().unwrap().push("closed");
    }

    /// A stand-in for the pairing service as far as its owner's answer. None when either side leaves before that.
    async fn serve(socket: &mut DuplexStream, how: How, events: &Events) -> Option<()> {
        let stays = |answer| (how != How::Leaves(answer)).then_some(());
        socket.read_exact(&mut [0; 24]).await.ok()?; // HTTP/2's opening words
        stays(0)?;
        say(socket, dict([("ServiceVersion", 1.into())])).await?;

        hear(socket).await?;
        stays(1)?;
        let hello = dict([("_1", dict([("handshake", dict([("_0", dict([]))]))]))]);
        let hello = dict([("plain", dict([("_0", dict([("response", hello)]))]))]);
        say(socket, dict([("value", dict([("message", hello)]))])).await?;

        // It doesn't know the server yet: an error entry.
        hear(socket).await?;
        stays(2)?;
        let unknown = dict([("data", Value::Data(vec![7, 1, 2]))]);
        let unknown = dict([("pairingData", dict([("_0", unknown)]))]);
        say(socket, event(unknown)).await?;
        hear(socket).await?; // told that verifying failed

        hear(socket).await?;
        events.lock().unwrap().push("asked its owner");
        stays(3)?;
        if how == How::Refuses {
            let why = dict([("NSLocalizedDescription", "declined".into())]);
            let why = dict([("wrappedError", dict([("userInfo", why)]))]);
            return say(socket, event(dict([("pairingRejectedWithError", why)]))).await;
        }
        say(socket, event(dict([("awaitingUserConsent", dict([]))]))).await?;
        stays(4)
    }

    /// Pairs with a stand-in iPad behaving as `how`, for up to a minute: what came of it, and what the iPad saw. The
    /// second connection is never to be asked for.
    async fn paired(how: How) -> (Option<Result<RpPairingFile, Error>>, Vec<&'static str>) {
        let events = Events::default();
        let (server, end) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(ipad(end, how, events.clone()));
        let second = async || -> Result<DuplexStream, Error> {
            panic!("the second connection was asked for before the iPad agreed")
        };
        let result = timeout(Duration::from_secs(60), pair(server, second)).await;
        serving.await.unwrap();
        let events = events.lock().unwrap().clone();
        (result.ok(), events)
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_is_an_error() {
        let (result, events) = paired(How::Refuses).await;
        let error = result.unwrap().unwrap_err().to_string();
        assert!(error.contains("rejected"), "{error}");
        assert_eq!(events, ["asked its owner", "closed"]);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_lets_the_ipad_go() {
        let (result, events) = paired(How::Waits).await;
        assert!(result.is_none(), "it waits for the owner until cancelled");
        assert_eq!(events, ["asked its owner", "closed"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_ipad_that_leaves_before_agreeing_is_an_error() {
        for answer in 0..5 {
            let (result, _) = paired(How::Leaves(answer)).await;
            assert!(result.unwrap().is_err(), "{answer}");
        }
    }

    fn handshake(properties: &[(&str, &str)], services: &[(&str, u16)]) -> RsdHandshake {
        let service = |port| RsdService {
            entitlement: String::new(),
            port,
            uses_remote_xpc: true,
            features: None,
            service_version: None,
        };
        let properties = properties.iter().map(|(k, v)| (k.to_string(), (*v).into()));
        let services = services
            .iter()
            .map(|(k, port)| (k.to_string(), service(*port)));
        RsdHandshake {
            services: services.collect::<HashMap<_, _>>(),
            protocol_version: 1,
            properties: properties.collect(),
            uuid: String::new(),
        }
    }

    #[test]
    fn only_the_same_ipads_pairing_service_is_reached() {
        let id = |udid| [("UniqueDeviceID", udid)];
        let both = [
            ("com.apple.mobile.lockdown.remote.trusted", 1),
            (PAIRING_SERVICE, 2),
        ];
        let port = |properties: &[_], services: &[_]| {
            pairing_port(&handshake(properties, services), UDID).ok()
        };
        assert_eq!(port(&id(UDID), &both), Some(2));
        assert_eq!(port(&id("00008103-000000000000000B"), &both), None);
        assert_eq!(port(&id(""), &both), None);
        assert_eq!(port(&[], &both), None, "it must say which it is");
        assert_eq!(port(&id(UDID), &both[..1]), None);
    }

    /// Both sides can run as tasks of their own.
    #[test]
    fn both_sides_can_be_spawned() {
        fn spawnable(_: impl Send) {}
        spawnable(async { usb_ios_device().await?.open().await });
        let (first, second) = tokio::io::duplex(1);
        spawnable(pair(first, || std::future::ready(Ok(second))));
    }

    #[test]
    fn a_udid_is_the_same_without_its_hyphen() {
        assert!(same_udid(UDID, "00008103000000000000000A"));
        assert!(!same_udid(UDID, "00008103000000000000000B"));
        assert!(!same_udid("", ""));
    }

    #[test]
    fn ios_and_ipados_require_at_least_17_4() {
        for version in ["17.4", "17.4.1", "17.10", "18.0", "26.2"] {
            assert!(supported_version(version), "{version}");
        }
        for version in [
            "", "16.7.10", "17.3.9", "18", "17.+4", "17.4.", "17.4.x", "18.0.0.1",
        ] {
            assert!(!supported_version(version), "{version}");
        }
    }

    /// The device service and lockdown of stand-in devices, with real TLS for trusted sessions.
    #[cfg(any(windows, target_os = "linux"))]
    mod usb {
        use super::*;
        use plist::Dictionary;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        use tokio::io::{AsyncRead, AsyncWrite};
        use tokio::net::{TcpListener, TcpStream};

        /// A device the service lists: its UDID there, how it's connected, and the class and UDID it gives.
        #[derive(Clone, Copy)]
        struct Listed {
            udid: &'static str,
            way: &'static str,
            class: Option<&'static str>,
            session_class: Option<&'static str>,
            version: &'static str,
            says: &'static str,
            trusts: bool,
        }

        const IPAD: Listed = Listed {
            udid: "00008103000000000000000A", // as Apple's service can list it
            way: "USB",
            class: Some("iPad"),
            session_class: None,
            version: "26.2",
            says: UDID,
            trusts: true,
        };
        const IPHONE: Listed = Listed {
            udid: "00008110-000000000000000C",
            class: Some("iPhone"),
            version: "17.4",
            says: "00008110-000000000000000C",
            ..IPAD
        };
        const TV: Listed = Listed {
            udid: "00008110-000000000000000D",
            class: Some("AppleTV"),
            says: "00008110-000000000000000D",
            ..IPAD
        };

        struct Service {
            devices: Vec<Listed>,
            record: Vec<u8>,
            tls: tokio_rustls::TlsAcceptor,
            /// Every request, those to a device after its UDID.
            asked: Mutex<Vec<String>>,
        }

        async fn service(devices: &[Listed]) -> (UsbmuxdAddr, Arc<Service>) {
            let made = |name: &str| {
                let params = rcgen::CertificateParams::new(vec![name.to_owned()]);
                rcgen::Certificate::from_params(params).unwrap()
            };
            let (host, device) = (made("host"), made("device"));
            let data = |text: String| Value::Data(text.into_bytes());
            let record = dict([
                ("DeviceCertificate", data(device.serialize_pem().unwrap())),
                ("HostPrivateKey", data(host.serialize_private_key_pem())),
                ("HostCertificate", data(host.serialize_pem().unwrap())),
                ("RootPrivateKey", data(host.serialize_private_key_pem())),
                ("RootCertificate", data(host.serialize_pem().unwrap())),
                ("SystemBUID", "BUID".into()),
                ("HostID", "HOST".into()),
                ("EscrowBag", Value::Data(vec![0])),
                ("WiFiMACAddress", "02:00:00:00:00:01".into()),
            ]);
            let mut bytes = Vec::new();
            record.to_writer_xml(&mut bytes).unwrap();
            let ring = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ServerConfig::builder_with_provider(ring)
                .with_protocol_versions(&[&rustls::version::TLS12])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from(device.serialize_der().unwrap())],
                    PrivateKeyDer::Pkcs8(device.serialize_private_key_der().into()),
                )
                .unwrap();
            let service = Arc::new(Service {
                devices: devices.to_vec(),
                record: bytes,
                tls: Arc::new(config).into(),
                asked: Mutex::default(),
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = UsbmuxdAddr::TcpSocket(listener.local_addr().unwrap());
            let serving = service.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    tokio::spawn(serving.clone().serve(socket));
                }
            });
            (address, service)
        }

        fn field<'a>(request: &'a Dictionary, key: &str) -> &'a str {
            request.get(key).and_then(Value::as_string).unwrap_or("")
        }

        impl Service {
            async fn serve(self: Arc<Self>, mut socket: TcpStream) -> Option<()> {
                loop {
                    let mut head = [0; 16];
                    socket.read_exact(&mut head).await.ok()?;
                    let length = u32::from_le_bytes(head[..4].try_into().unwrap()) - 16;
                    let mut body = vec![0; length as usize];
                    socket.read_exact(&mut body).await.ok()?;
                    let request: Dictionary = plist::from_bytes(&body).unwrap();
                    let kind = field(&request, "MessageType");
                    self.asked.lock().unwrap().push(kind.into());
                    let mut reached = None;
                    let answer = match kind {
                        "ListDevices" => {
                            let listed = self.devices.iter().zip(1u32..).map(|(device, id)| {
                                let mut address = vec![0x10, 2, 0, 0, 192, 0, 2, 1];
                                address.resize(16, 0);
                                let properties = dict([
                                    ("ConnectionType", device.way.into()),
                                    ("NetworkAddress", Value::Data(address)),
                                    ("SerialNumber", device.udid.into()),
                                ]);
                                dict([("DeviceID", id.into()), ("Properties", properties)])
                            });
                            dict([("DeviceList", Value::Array(listed.collect()))])
                        }
                        "ReadPairRecord" => {
                            let id = field(&request, "PairRecordID");
                            let device = self.devices.iter().find(|d| d.udid == id).unwrap();
                            match device.trusts {
                                true => {
                                    dict([("PairRecordData", Value::Data(self.record.clone()))])
                                }
                                false => dict([("Number", 2.into())]),
                            }
                        }
                        "Connect" => {
                            let id = request.get("DeviceID").unwrap();
                            let id = id.as_unsigned_integer().unwrap() as usize;
                            reached = Some(self.devices[id - 1]);
                            dict([("Number", 0.into())])
                        }
                        other => panic!("asked for {other}"),
                    };
                    let mut body = Vec::new();
                    answer.to_writer_xml(&mut body).unwrap();
                    let head = [16 + body.len() as u32, 1, 8, 0].map(u32::to_le_bytes);
                    socket.write_all(&head.concat()).await.ok()?;
                    socket.write_all(&body).await.ok()?;
                    if let Some(device) = reached {
                        if !self.lockdown(&mut socket, device, false).await? {
                            return None;
                        }
                        let mut secure = self.tls.accept(socket).await.ok()?;
                        self.lockdown(&mut secure, device, true).await?;
                        return None;
                    }
                }
            }

            /// Answers until a session is asked for (true).
            async fn lockdown(
                &self,
                stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
                device: Listed,
                session: bool,
            ) -> Option<bool> {
                loop {
                    let mut body = vec![0; stream.read_u32().await.ok()? as usize];
                    stream.read_exact(&mut body).await.ok()?;
                    let request: Dictionary = plist::from_bytes(&body).unwrap();
                    let (kind, key) = (field(&request, "Request"), field(&request, "Key"));
                    let asked = format!("{} {kind} {key}", device.says);
                    self.asked.lock().unwrap().push(asked.trim_end().into());
                    let value = |value: &str| dict([("Value", value.into())]);
                    let class = if session {
                        device.session_class.or(device.class)
                    } else {
                        device.class
                    };
                    let answer = match (kind, key) {
                        ("GetValue", "DeviceClass") if let Some(class) = class => value(class),
                        ("GetValue", "ProductVersion") if session => value(device.version),
                        // The library asks once before starting TLS to choose the protocol.
                        ("GetValue", "ProductVersion") => value("26.2"),
                        ("GetValue", "UniqueDeviceID") if session => value(device.says),
                        ("StartSession", _) => dict([("EnableSessionSSL", true.into())]),
                        _ => dict([("Error", "MissingValue".into())]),
                    };
                    let mut body = Vec::new();
                    answer.to_writer_xml(&mut body).unwrap();
                    stream.write_u32(body.len() as u32).await.ok()?;
                    stream.write_all(&body).await.ok()?;
                    stream.flush().await.ok()?;
                    if kind == "StartSession" {
                        return Some(true);
                    }
                }
            }
        }

        async fn found(devices: &[Listed]) -> (Result<UsbIosDevice, String>, Vec<String>) {
            let (address, service) = service(devices).await;
            let found = usb_ios_device_at(address).await.map_err(|e| e.to_string());
            let asked = service.asked.lock().unwrap().clone();
            (found, asked)
        }

        #[tokio::test]
        async fn one_trusted_phone_or_tablet_is_found_without_opening_services() {
            let on_wifi = Listed {
                way: "Network",
                udid: "00008110-000000000000000E",
                says: "ON-WIFI",
                ..IPAD
            };
            for listed in [IPAD, IPHONE] {
                let (device, asked) = found(&[on_wifi, TV, listed]).await;
                let device = device.unwrap();
                assert_eq!(device.udid(), listed.says);
                assert_eq!(Some(device.class()), listed.class);
                let tv = asked
                    .iter()
                    .filter(|a| a.starts_with(TV.says))
                    .collect::<Vec<_>>();
                assert_eq!(tv, [&format!("{} GetValue DeviceClass", TV.says)]);
                for never in ["ON-WIFI", "StartService", " Pair", "SetValue"] {
                    assert!(!asked.iter().any(|a| a.contains(never)), "{asked:?}");
                }
            }
        }

        #[tokio::test]
        async fn ambiguous_untrusted_changed_or_unsupported_devices_are_refused() {
            let second = Listed {
                udid: "00008103-000000000000000B",
                says: "00008103-000000000000000B",
                ..IPAD
            };
            let on_wifi = Listed {
                way: "Network",
                ..IPAD
            };
            let silent = Listed {
                class: None,
                ..second
            };
            let another = Listed {
                says: second.says,
                ..IPAD
            };
            let other_phone = Listed {
                class: IPHONE.class,
                ..second
            };
            let watch = Listed {
                class: Some("Watch"),
                ..second
            };
            let changed = Listed {
                session_class: IPHONE.class,
                ..IPAD
            };
            let old = Listed {
                version: "17.3.1",
                ..IPHONE
            };
            let unknown = Listed {
                version: "unknown",
                ..IPAD
            };
            for (devices, why) in [
                (&[][..], "No iPhone or iPad"),
                (&[on_wifi], "No iPhone or iPad"),
                (&[TV, watch], "No iPhone or iPad"),
                (&[IPAD, second], "More than one"),
                (&[IPHONE, other_phone], "More than one"),
                (&[IPHONE, IPAD], "More than one"),
                (&[IPAD, silent], "didn't say what it is"),
                (
                    &[Listed {
                        trusts: false,
                        ..IPAD
                    }],
                    "doesn't trust this computer",
                ),
                (
                    &[Listed {
                        trusts: false,
                        ..IPHONE
                    }],
                    "doesn't trust this computer",
                ),
                (&[another], "identity changed"),
                (&[changed], "identity changed"),
                (&[old], "17.4"),
                (&[unknown], "17.4"),
            ] {
                let (found, asked) = found(devices).await;
                let error = found.err().expect(why);
                assert!(error.contains(why), "{error}");
                for never in ["StartService", " Pair", "SetValue"] {
                    assert!(!asked.iter().any(|a| a.contains(never)), "{asked:?}");
                }
                if why == "More than one" {
                    assert!(!asked.iter().any(|a| a == "ReadPairRecord"), "{asked:?}");
                }
            }
        }

        /// The stand-in starts no services, so the tunnel can't be had.
        #[tokio::test]
        async fn after_a_connection_fails_there_are_no_more() {
            let (address, service) = service(&[IPAD]).await;
            let mut ipad = usb_ios_device_at(address).await.ok().unwrap();
            assert!(ipad.open().await.is_err());
            let asked = service.asked.lock().unwrap().len();
            let error = ipad.open().await.unwrap_err().to_string();
            assert!(error.contains("used up"), "{error}");
            assert_eq!(service.asked.lock().unwrap().len(), asked);
        }
    }
}
