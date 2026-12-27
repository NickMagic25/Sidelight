//! Optional, one-shot USB enrollment. The server creates its own pairing over two
//! connections to the device. Desktop trust and the server token stay out of the relay.
use std::fmt;
use std::time::Duration;

use futures::channel::oneshot;
use idevice::ReadWrite;
use reqwest::{Client, StatusCode, Url, Version, header, redirect, retry};
use sidelight_utils::enrollment::{UsbIosDevice, usb_ios_device};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout, timeout_at};
use zeroize::Zeroizing;

const PROTOCOL: &str = "sidelight-enrollment-v1";
const SESSION: Duration = Duration::from_secs(180);
const CONNECT: Duration = Duration::from_secs(15);

// Only fixed outcomes cross back to the UI. In particular, never show a
// response body or an underlying USB, TLS or HTTP error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Address,
    Token,
    Code,
    Usb,
    Server,
    Interrupted,
    Cancelled,
    Unknown,
}

type Result<T> = std::result::Result<T, Error>;

/// Also protects partially typed fields and the device ID in iced messages.
#[derive(Clone, Default)]
pub struct Private(pub Zeroizing<String>);

impl Private {
    /// Without the spaces and line ends that come with a pasted value.
    pub(crate) fn trimmed(&self) -> Self {
        self.0.trim().to_owned().into()
    }
}

impl From<String> for Private {
    fn from(text: String) -> Self {
        Self(Zeroizing::new(text))
    }
}

impl fmt::Debug for Private {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[private]")
    }
}

#[derive(Debug)]
pub struct Details {
    endpoint: Url,
    name: String,
    token: Private,
    code: Private,
}

/// Shared by the USB relay and the optional desktop Apple TV upload.
pub(crate) fn server_origin(origin: &str) -> Option<(Url, &str)> {
    // Accept only a bare HTTPS origin. Compare the literal name to the parsed
    // host so URL normalization cannot silently select another server. The
    // receiver takes this exact argument, without a port (Unix name_ok).
    let origin = origin.trim();
    let origin = origin.strip_suffix('/').unwrap_or(origin);
    let authority = origin.strip_prefix("https://")?;
    let name = match authority.split_once(':') {
        Some((host, port))
            if port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0) =>
        {
            host
        }
        Some(_) => return None,
        None => authority,
    };
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        || name.split('.').any(str::is_empty)
    {
        return None;
    }
    let endpoint = Url::parse(origin).ok()?;
    if !endpoint
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case(name))
    {
        return None;
    }
    Some((endpoint, name))
}

pub(crate) fn valid_token(token: &Private) -> bool {
    token.0.len() == 64 && token.0.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Details {
    pub fn new(origin: &str, token: &Private, code: &Private) -> Result<Self> {
        let (token, code) = (token.trimmed(), code.trimmed());
        let (mut endpoint, name) = server_origin(origin).ok_or(Error::Address)?;
        endpoint.set_path("/api/v1/enrollment");
        if !valid_token(&token) {
            return Err(Error::Token);
        }
        if code.0.len() != 8 || !code.0.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::Code);
        }
        Ok(Self {
            endpoint,
            name: name.into(),
            token,
            code,
        })
    }

    pub fn origin(&self) -> String {
        self.endpoint.origin().ascii_serialization()
    }

    fn request(&self, client: &Client) -> reqwest::RequestBuilder {
        client
            .post(self.endpoint.clone())
            .bearer_auth(self.token.0.as_str())
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, PROTOCOL)
    }

    async fn connect(&self, client: &Client) -> Result<reqwest::Upgraded> {
        timeout(CONNECT, async {
            let response = self
                .request(client)
                .send()
                .await
                .map_err(|_| Error::Server)?;
            if matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err(Error::Token);
            }
            if response.status() != StatusCode::SWITCHING_PROTOCOLS
                || response.version() != Version::HTTP_11
                || !upgraded(response.headers())
            {
                return Err(Error::Server);
            }
            response.upgrade().await.map_err(|_| Error::Server)
        })
        .await
        .map_err(|_| Error::Server)?
    }
}

fn upgraded(headers: &header::HeaderMap) -> bool {
    let mut protocols = headers.get_all(header::UPGRADE).iter();
    protocols
        .next()
        .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(PROTOCOL.as_bytes()))
        && protocols.next().is_none()
        && headers.get_all(header::CONNECTION).iter().any(|h| {
            h.to_str().is_ok_and(|tokens| {
                tokens
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            })
        })
}

fn valid_id(id: &str) -> bool {
    // Matches sidelight-enroll's state::valid_device.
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

async fn local_device() -> Result<UsbIosDevice> {
    // An environment override can point at a different computer's device service.
    if std::env::var_os("USBMUXD_SOCKET_ADDRESS").is_some() {
        return Err(Error::Usb);
    }
    let device = timeout(Duration::from_secs(30), usb_ios_device())
        .await
        .map_err(|_| Error::Usb)?
        .map_err(|_| Error::Usb)?;
    if !valid_id(device.udid()) {
        return Err(Error::Usb);
    }
    Ok(device)
}

#[derive(Debug, Clone)]
pub struct Target {
    pub id: Private,
    pub class: &'static str,
}

/// Identify the device for consent, without contacting the server or opening a tunnel.
pub async fn identify(cancel: oneshot::Receiver<()>) -> Result<Target> {
    tokio::select! {
        biased;
        _ = cancel => Err(Error::Cancelled),
        device = local_device() => {
            let device = device?;
            Ok(Target { id: device.udid().to_owned().into(), class: device.class() })
        },
    }
}

pub async fn enroll(
    details: Details,
    approved: Target,
    cancel: oneshot::Receiver<()>,
) -> Result<()> {
    let client = client().build().map_err(|_| Error::Server)?;
    bridge(
        &details,
        &approved,
        async || details.connect(&client).await,
        local_device,
        cancel,
        Instant::now() + SESSION,
    )
    .await
}

pub(crate) fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .https_only(true)
        .http1_only()
        .no_proxy()
        .no_gzip()
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .connect_timeout(CONNECT)
}

trait Device {
    fn id(&self) -> &str;
    fn class(&self) -> &str;
    async fn open(&mut self) -> Result<Box<dyn ReadWrite>>;
}

impl Device for UsbIosDevice {
    fn id(&self) -> &str {
        self.udid()
    }

    fn class(&self) -> &str {
        UsbIosDevice::class(self)
    }

    async fn open(&mut self) -> Result<Box<dyn ReadWrite>> {
        let stream = UsbIosDevice::open(self).await.map_err(|_| Error::Usb)?;
        Ok(Box::new(stream))
    }
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Error::Interrupted
    }
}

async fn send_text(control: &mut (impl AsyncWrite + Unpin), text: &str) -> Result<()> {
    control
        .write_u8(text.len().try_into().map_err(|_| Error::Interrupted)?)
        .await?;
    control.write_all(text.as_bytes()).await?;
    Ok(())
}

async fn expect(control: &mut (impl AsyncRead + Unpin), expected: u8) -> Result<()> {
    if control.read_u8().await? != expected {
        return Err(Error::Interrupted);
    }
    Ok(())
}

async fn relay(
    mut device: Box<dyn ReadWrite>,
    stream: impl AsyncRead + AsyncWrite + Unpin,
) -> Result<()> {
    let (mut device_in, mut device_out) = tokio::io::split(&mut device);
    let (mut server_in, mut server_out) = tokio::io::split(stream);
    tokio::select! {
        _ = tokio::io::copy(&mut device_in, &mut server_out) => Err(Error::Interrupted),
        _ = tokio::io::copy(&mut server_in, &mut device_out) => Err(Error::Interrupted),
    }
}

// Wire peer of sidelight-enroll/src/unix/channel.rs. No detached relay tasks.
// Disconnect, cancellation and the session deadline drop all three connections.
async fn bridge<S: AsyncRead + AsyncWrite + Unpin, D: Device>(
    details: &Details,
    approved: &Target,
    connect: impl AsyncFn() -> Result<S>,
    select: impl AsyncFnOnce() -> Result<D>,
    cancel: oneshot::Receiver<()>,
    deadline: Instant,
) -> Result<()> {
    const READY: u8 = 3;
    const COMMIT: u8 = 4;
    const SAVED: u8 = 5;
    let mut committing = false;
    let attempt = async {
        // Recheck after consent: another device could have taken its place.
        let mut device = select().await?;
        if device.class() != approved.class
            || device.id() != approved.id.0.as_str()
            || !valid_id(device.id())
        {
            return Err(Error::Usb);
        }
        let mut control = connect().await?;
        send_text(&mut control, &details.name).await?;
        send_text(&mut control, &details.code.0).await?;
        control.flush().await?;
        let mut nonce = [0; 16];
        timeout(CONNECT, control.read_exact(&mut nonce))
            .await
            .map_err(|_| Error::Server)?
            .map_err(|_| Error::Code)?;
        send_text(&mut control, device.id()).await?;
        control.flush().await?;
        let mut channel = async |index| {
            expect(&mut control, index).await?;
            let usb = device.open().await?;
            let mut stream = connect().await?;
            stream.write_all(&nonce).await?;
            stream.write_u8(index).await?;
            stream.flush().await?;
            Ok::<_, Error>(relay(usb, stream))
        };
        let first = channel(1).await?;
        tokio::pin!(first);
        let second = tokio::select! {
            biased;
            result = &mut first => return result,
            second = channel(2) => second?,
        };
        tokio::pin!(second);
        tokio::select! {
            biased;
            result = &mut first => return result,
            result = &mut second => return result,
            ready = expect(&mut control, READY) => ready?,
        }
        if Instant::now() >= deadline {
            return Err(Error::Interrupted);
        }
        // Keep both sockets alive until the receipt. After COMMIT a lost
        // connection or a cancel cannot prove the server discarded its pairing.
        committing = true;
        control.write_u8(COMMIT).await?;
        control.flush().await?;
        expect(&mut control, SAVED).await
    };
    let outcome = tokio::select! {
        biased;
        _ = cancel => Err(Error::Cancelled),
        result = timeout_at(deadline, attempt) => result.unwrap_or(Err(Error::Interrupted)),
    };
    if committing && outcome.is_err() {
        Err(Error::Unknown)
    } else {
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{DuplexStream, duplex};

    const ID: &str = "00000000-1111111111111111";
    const CODE: &str = "00123456";

    fn details(origin: &str) -> Result<Details> {
        Details::new(origin, &"A".repeat(64).into(), &CODE.to_owned().into())
    }

    #[test]
    fn only_an_unambiguous_origin_and_valid_credentials_are_accepted() {
        for address in [
            "",
            "http://server",
            "https://",
            "https://name@server",
            "https://@server",
            "https://server/path",
            "https://server/..",
            "https://server//",
            "https://server?token=private",
            "https://server#",
            "https://server%2eexample",
            "https://server\n.example",
            "https://127.1",
            "https://server:0",
            "https://server:",
            "https://server:65536",
            "https://server\\other",
            "https://[::1]",
        ] {
            assert_eq!(details(address).unwrap_err(), Error::Address);
        }
        assert_eq!(
            details(&format!("https://{}", "a".repeat(129))).unwrap_err(),
            Error::Address
        );
        assert_eq!(details("https://192.0.2.1").unwrap().name, "192.0.2.1");
        for token in [
            "a".repeat(63),
            "g".repeat(64),
            "A".repeat(32) + " " + &"A".repeat(31),
        ] {
            assert_eq!(
                Details::new("https://server", &token.into(), &CODE.to_owned().into()).unwrap_err(),
                Error::Token
            );
        }
        for code in ["1234567", "123456789", "1234567A"] {
            assert_eq!(
                Details::new(
                    "https://server",
                    &"a".repeat(64).into(),
                    &code.to_owned().into()
                )
                .unwrap_err(),
                Error::Code
            );
        }
    }

    #[test]
    fn spaces_pasted_round_a_value_are_left_off() {
        let details = Details::new(
            " https://server/\n",
            &format!("\t{}\r\n", "a".repeat(64)).into(),
            &format!(" {CODE} ").into(),
        )
        .unwrap();
        assert_eq!(details.origin(), "https://server");
        assert_eq!((details.token.0.len(), details.code.0.as_str()), (64, CODE));
    }

    #[test]
    fn requests_are_bodyless_authenticated_upgrades_and_debug_is_redacted() {
        let details = details("https://Test.example:8443/").unwrap();
        assert_eq!(details.name, "Test.example");
        let request = details.request(&client().build().unwrap()).build().unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://test.example:8443/api/v1/enrollment"
        );
        assert_eq!(request.method(), reqwest::Method::POST);
        assert!(request.body().is_none());
        let headers = request.headers();
        assert_eq!(
            headers[header::AUTHORIZATION],
            format!("Bearer {}", "A".repeat(64))
        );
        assert!(headers[header::AUTHORIZATION].is_sensitive());
        assert_eq!(headers[header::CONNECTION], "Upgrade");
        assert_eq!(headers[header::UPGRADE], PROTOCOL);
        let debug = format!("{details:?} {request:?}");
        assert!(!debug.contains(CODE) && !debug.contains(&"A".repeat(64)));
        let mut response = header::HeaderMap::new();
        assert!(!upgraded(&response));
        response.insert(header::CONNECTION, "upgrade".parse().unwrap());
        response.insert(header::UPGRADE, "other".parse().unwrap());
        assert!(!upgraded(&response));
        response.insert(header::UPGRADE, PROTOCOL.parse().unwrap());
        assert!(upgraded(&response));
        response.append(header::UPGRADE, "other".parse().unwrap());
        assert!(!upgraded(&response));
    }

    fn target() -> Target {
        Target {
            id: ID.to_owned().into(),
            class: "iPhone",
        }
    }

    struct Phone(std::vec::IntoIter<DuplexStream>);

    impl Device for Phone {
        fn id(&self) -> &str {
            ID
        }
        fn class(&self) -> &str {
            "iPhone"
        }
        async fn open(&mut self) -> Result<Box<dyn ReadWrite>> {
            Ok(Box::new(self.0.next().expect("unexpected USB stream")))
        }
    }

    #[tokio::test]
    async fn a_changed_device_or_class_stops_before_contacting_the_server() {
        for approved in [
            Target {
                id: "00000000-2222222222222222".to_owned().into(),
                ..target()
            },
            Target {
                class: "iPad",
                ..target()
            },
        ] {
            let (_cancel, cancelled) = oneshot::channel();
            let answer = bridge::<DuplexStream, _>(
                &details("https://server").unwrap(),
                &approved,
                async || panic!("no server connection"),
                async || Ok(Phone(Vec::new().into_iter())),
                cancelled,
                Instant::now() + SESSION,
            )
            .await;
            assert_eq!(answer, Err(Error::Usb));
        }
    }

    #[tokio::test]
    async fn session_deadline_includes_usb_discovery() {
        let (_cancel, cancelled) = oneshot::channel();
        let answer = bridge::<DuplexStream, Phone>(
            &details("https://server").unwrap(),
            &target(),
            async || panic!("no server connection"),
            std::future::pending,
            cancelled,
            Instant::now(),
        )
        .await;
        assert_eq!(answer, Err(Error::Interrupted));
    }

    #[derive(Clone, Copy, PartialEq)]
    enum End {
        Saved,
        WrongCode,
        Cancel,
        Disconnect,
        LostReceipt,
        CancelAfterCommit,
    }

    async fn read_text(stream: &mut DuplexStream, expected: &str) {
        assert_eq!(stream.read_u8().await.unwrap() as usize, expected.len());
        let mut bytes = vec![0; expected.len()];
        stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, expected.as_bytes());
    }

    /// A synthetic receiver and phone, with a fresh duplex stream for each upgrade.
    async fn exercise(end: End) -> Result<()> {
        let details = details("https://server:8443").unwrap();
        let (cancel, cancelled) = oneshot::channel();
        let (opened, mut incoming) = tokio::sync::mpsc::unbounded_channel();
        let connect = async || {
            let (desktop, server) = duplex(64);
            opened.send(server).unwrap();
            Ok(desktop)
        };
        let (first, mut phone1) = duplex(8);
        let (second, mut phone2) = duplex(8);
        let select = async move || Ok(Phone(vec![first, second].into_iter()));
        let approved = target();
        let desktop = bridge(
            &details,
            &approved,
            connect,
            select,
            cancelled,
            Instant::now() + Duration::from_secs(2),
        );
        let receiver = async move {
            let mut control = incoming.recv().await.unwrap();
            read_text(&mut control, "server").await;
            read_text(&mut control, CODE).await;
            if end == End::WrongCode {
                // No device ID before the server accepts the code.
                control.shutdown().await.unwrap();
                assert!(control.read_u8().await.is_err());
                return;
            }
            control.write_all(&[9; 16]).await.unwrap();
            read_text(&mut control, ID).await;
            let mut held = Vec::new();
            for (index, phone) in [(1, &mut phone1), (2, &mut phone2)] {
                control.write_u8(index).await.unwrap();
                let mut stream = incoming.recv().await.unwrap();
                let mut nonce = [0; 16];
                stream.read_exact(&mut nonce).await.unwrap();
                assert_eq!(nonce, [9; 16]);
                assert_eq!(stream.read_u8().await.unwrap(), index);
                stream.write_u8(10 + index).await.unwrap();
                assert_eq!(phone.read_u8().await.unwrap(), 10 + index);
                phone.write_u8(20 + index).await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), 20 + index);
                held.push(stream);
            }
            // Both relays are still being driven while we wait for approval.
            phone1.write_u8(73).await.unwrap();
            assert_eq!(held[0].read_u8().await.unwrap(), 73);
            match end {
                End::Cancel => cancel.send(()).unwrap(),
                End::Disconnect => drop(phone1),
                _ => {
                    control.write_u8(3).await.unwrap();
                    assert_eq!(control.read_u8().await.unwrap(), 4);
                    match end {
                        End::Saved => control.write_u8(5).await.unwrap(),
                        End::CancelAfterCommit => cancel.send(()).unwrap(),
                        End::LostReceipt => control.shutdown().await.unwrap(),
                        _ => unreachable!(),
                    }
                }
            }
            assert!(control.read_u8().await.is_err());
            for mut stream in held {
                assert!(stream.read_u8().await.is_err());
            }
            assert!(incoming.try_recv().is_err());
        };
        let (answer, ()) = tokio::join!(desktop, receiver);
        answer
    }

    #[tokio::test]
    async fn both_relays_close_and_only_a_receipt_means_success() {
        timeout(Duration::from_secs(5), async {
            assert_eq!(exercise(End::Saved).await, Ok(()));
            assert_eq!(exercise(End::WrongCode).await, Err(Error::Code));
            assert_eq!(exercise(End::Cancel).await, Err(Error::Cancelled));
            assert_eq!(exercise(End::Disconnect).await, Err(Error::Interrupted));
            assert_eq!(exercise(End::LostReceipt).await, Err(Error::Unknown));
            assert_eq!(exercise(End::CancelAfterCommit).await, Err(Error::Unknown));
        })
        .await
        .unwrap();
    }
}
