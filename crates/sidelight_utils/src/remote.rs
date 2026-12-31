//! Reaching a phone through Apple's RemotePairing tunnel (docs/refresh-from-anywhere.md).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use idevice::remote_pairing::errors::RemotePairingError;
use idevice::remote_pairing::{
    RemotePairingClient, RpPairingFile, RpPairingSocket, RpPairingSocketProvider,
    connect_tls_psk_tunnel_native,
};
use idevice::rsd::RsdHandshake;
use idevice::tcp::{adapter::Adapter, handle::AdapterHandle};
use idevice::{IdeviceError, ReadWrite, RemoteXpcClient};
use plist::Value;
use serde::Serialize;
use tokio::time::timeout;

use crate::Error;

/// The largest packet sent inside any tunnel: the iPad stops acknowledging the 15,940-byte packets
/// idevice picks, so writes hang; 4,000 works (1,220 to 8,000 tested; docs/refresh-from-anywhere.md).
pub const TUNNEL_MSS: usize = 4000;

/// The ports the phone's RemotePairing door has been seen on (49152, and the next ones up when it's taken).
pub const DOOR_FIRST: u16 = 49152;
pub const DOOR_LAST: u16 = 49215;
/// The longest the door is looked for.
pub const FIND_LIMIT: Duration = Duration::from_secs(60);

/// The name Sidelight gives itself in RemotePairing messages (the pairing file holds its identity). Kept
/// from before the rename, so the pairings already made aren't put at risk.
pub(crate) const HOST: &str = "impactor";

/// The order to try the door in: the one that answered last time first, then 49152 upwards.
pub fn door_ports(stored: Option<u16>) -> Vec<u16> {
    let mut ports: Vec<u16> = stored.into_iter().collect();
    ports.extend((DOOR_FIRST..=DOOR_LAST).filter(|p| Some(*p) != stored));
    ports
}

/// True if a RemotePairing door answers the opening hello within 3 s. Uses a throwaway identity and
/// stores nothing on the phone.
pub async fn knock(stream: Box<dyn ReadWrite>) -> bool {
    let mut throwaway = RpPairingFile::generate("sidelight-knock");
    let mut rpc = RemotePairingClient::new(RpPairingSocket::new(stream), HOST, &mut throwaway);
    matches!(
        timeout(Duration::from_secs(3), rpc.attempt_pair_verify()).await,
        Ok(Ok(_))
    )
}

/// Finds the phone's RemotePairing door: the usual ports, 8 at a time, then, on a phone that refuses some, every
/// port a restarted one may take, 64 at a time. A minute in all, 3 s for a port that says nothing.
pub async fn find_door<C, F>(connect: C, stored: Option<u16>) -> Option<u16>
where
    C: Fn(u16) -> F,
    F: Future<Output = Result<Box<dyn ReadWrite>, Error>>,
{
    let passes = [
        (door_ports(stored), 8),
        ((DOOR_LAST + 1..=u16::MAX).collect(), 64),
    ];
    let search = async {
        let mut there = false;
        for (ports, at_once) in passes {
            let tries = ports.into_iter().map(|port| {
                let stream = connect(port);
                async move {
                    match timeout(Duration::from_secs(3), stream).await {
                        Ok(Ok(stream)) => (port, knock(stream).await, false),
                        refused => (port, false, refused.is_ok()),
                    }
                }
            });
            let mut tries = futures::stream::iter(tries).buffer_unordered(at_once);
            while let Some((port, door, refused)) = tries.next().await {
                if door {
                    return Some(port);
                }
                there |= refused;
            }
            if !there {
                break;
            }
        }
        None
    };
    timeout(FIND_LIMIT, search).await.ok().flatten()
}

/// Shows the device the pairing `rpc` has, which asks nothing on it: `PairingRefused` when it says it doesn't know it.
pub(crate) async fn verify<R: RpPairingSocketProvider>(
    rpc: &mut RemotePairingClient<'_, R>,
) -> Result<(), Error> {
    rpc.attempt_pair_verify().await?;
    rpc.validate_pairing().await.map_err(|e| match e {
        IdeviceError::RemotePairing(RemotePairingError::PairVerifyFailed) => Error::PairingRefused,
        e => e.into(),
    })
}

/// Whether the device itself said no to its pairing (`verify`), as one erased since does. One that's locked, busy or
/// gone hasn't said so.
pub(crate) async fn refused(asked: impl Future<Output = Result<(), Error>>) -> bool {
    match timeout(Duration::from_secs(10), asked).await {
        Ok(Err(Error::PairingRefused)) => true,
        Ok(Err(e)) => {
            log::info!("The pairing couldn't be checked, so it's kept: {e}");
            false
        }
        Ok(Ok(())) | Err(_) => false,
    }
}

/// The device's pairing service over XPC. The library's own reading of it panics when the device goes, closing
/// Sidelight: here that's an error.
#[derive(Debug)]
pub(crate) struct PairingXpc<R: ReadWrite>(pub RemoteXpcClient<R>);

type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, IdeviceError>> + Send + 'a>>;

impl<R: ReadWrite> RpPairingSocketProvider for PairingXpc<R> {
    fn send_plain(&mut self, value: impl Serialize, seq: usize) -> Answer<'_, ()> {
        self.0.send_plain(value, seq)
    }

    fn send_encrypted(&mut self, ciphertext: Vec<u8>, seq: usize) -> Answer<'_, ()> {
        self.0.send_encrypted(ciphertext, seq)
    }

    fn recv_plain<'a>(&'a mut self) -> Answer<'a, Value> {
        Box::pin(async move {
            let message = self.0.recv_root().await?.into_dictionary();
            let value = message.and_then(|mut m| m.remove("value")).ok_or_else(|| {
                IdeviceError::UnexpectedResponse("missing value field in RemoteXPC message".into())
            })?;
            let within = |value: &Value, key| value.as_dictionary()?.get(key).cloned();
            let plain = within(&value, "message")
                .and_then(|m| within(&m, "plain"))
                .and_then(|p| within(&p, "_0"));
            Ok(plain.unwrap_or(value)) // an encrypted one is taken whole
        })
    }

    fn serialize_bytes(bytes: &[u8]) -> Value {
        RemoteXpcClient::<R>::serialize_bytes(bytes)
    }

    fn deserialize_bytes(value: Value) -> Option<Vec<u8>> {
        RemoteXpcClient::<R>::deserialize_bytes(value)
    }
}

/// An open tunnel to one phone and its service list. Lives for one refresh pass only: its adapter
/// runs on the refresh daemon's runtime, which runs only during a pass.
#[derive(Clone)]
pub struct TunnelLink(
    pub Arc<tokio::sync::Mutex<(AdapterHandle, RsdHandshake)>>,
    pub(crate) Arc<crate::wifi::awake::Keeper>,
);

impl TunnelLink {
    pub fn new(handle: AdapterHandle, services: RsdHandshake) -> Self {
        let both = tokio::sync::Mutex::new((handle, services));
        Self(Arc::new(both), Default::default())
    }
}

impl fmt::Debug for TunnelLink {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("TunnelLink")
    }
}

/// Opens the tunnel through the door: pair-verify with the saved pairing file, the phone's tunnel
/// port, TLS-PSK, the packet cap, then the service list. 30 s in all.
pub async fn open_tunnel<C, F>(
    connect: C,
    door: u16,
    pairing: &mut RpPairingFile,
) -> Result<TunnelLink, Error>
where
    C: Fn(u16) -> F,
    F: Future<Output = Result<Box<dyn ReadWrite>, Error>>,
{
    open_tunnel_with_progress(connect, door, pairing, |_| {}).await
}

/// Stage about to start. No identifiers or underlying device errors.
#[derive(Clone, Copy)]
pub enum TunnelStage {
    Connect,
    Authenticate,
    Tunnel,
    Discovery,
}

/// As `open_tunnel`, with stage boundaries for a redacted connection report.
pub async fn open_tunnel_with_progress<C, F>(
    connect: C,
    door: u16,
    pairing: &mut RpPairingFile,
    mut starting: impl FnMut(TunnelStage),
) -> Result<TunnelLink, Error>
where
    C: Fn(u16) -> F,
    F: Future<Output = Result<Box<dyn ReadWrite>, Error>>,
{
    let open = async {
        starting(TunnelStage::Connect);
        let stream = connect(door).await?;
        starting(TunnelStage::Authenticate);
        let mut rpc = RemotePairingClient::new(RpPairingSocket::new(stream), HOST, pairing);
        verify(&mut rpc).await?;
        starting(TunnelStage::Tunnel);
        let port = rpc.create_tcp_listener().await?;
        let tunnel =
            connect_tls_psk_tunnel_native(connect(port).await?, rpc.encryption_key()).await?;
        let me = tunnel
            .info
            .client_address
            .parse()
            .map_err(|e| Error::Other(format!("tunnel address: {e}")))?;
        let phone = tunnel
            .info
            .server_address
            .parse()
            .map_err(|e| Error::Other(format!("tunnel address: {e}")))?;
        let rsd = tunnel.info.server_rsd_port;
        let mut adapter = Adapter::new(Box::new(tunnel.into_inner()), me, phone);
        adapter.set_mss(TUNNEL_MSS);
        let mut handle = adapter.to_async_handle();
        starting(TunnelStage::Discovery);
        let services = RsdHandshake::new(handle.connect(rsd).await?).await?;
        Ok(TunnelLink::new(handle, services))
    };
    timeout(Duration::from_secs(30), open)
        .await
        .map_err(|_| Error::Other("the tunnel took more than 30 s to open".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The iPad Air's answer to the hello (recorded with `TEE=<file> rp-probe rp-hello <address>`).
    const HELLO_REPLY: &[u8] = include_bytes!("testdata/rp-hello-reply.bin");

    /// A fake phone: `answers` plays the recorded hello reply; `silent` accepts the connection and says nothing;
    /// anything else is refused.
    fn fake(
        answers: u16,
        silent: bool,
    ) -> impl Fn(u16) -> std::future::Ready<Result<Box<dyn idevice::ReadWrite>, Error>> {
        move |port| {
            if port != answers && !silent {
                return std::future::ready(Err(Error::Io(
                    std::io::ErrorKind::ConnectionRefused.into(),
                )));
            }
            let (client, mut phone) = tokio::io::duplex(64 * 1024);
            let reply = port == answers;
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = phone.read(&mut buf).await;
                if reply {
                    let _ = phone.write_all(HELLO_REPLY).await;
                }
                let _ = tokio::time::sleep(Duration::from_secs(3600)).await;
            });
            std::future::ready(Ok(Box::new(client) as Box<dyn idevice::ReadWrite>))
        }
    }

    /// A phone that answers the hello, then the pairing shown to it with `answer` (nothing: the connection ends).
    async fn shown(answer: Option<&'static str>) -> bool {
        let (door, mut phone) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut asked = [0u8; 4096];
            let _ = phone.read(&mut asked).await;
            phone.write_all(HELLO_REPLY).await.unwrap();
            let _ = phone.read(&mut asked).await;
            let Some(answer) = answer else { return };
            let answer = format!(
                r#"{{"message":{{"plain":{{"_0":{{"event":{{"_0":{{"pairingData":{{"_0":{{"data":"{answer}"}}}}}}}}}}}}}}}}"#
            );
            phone.write_all(b"RPPairing").await.unwrap();
            let length = (answer.len() as u16).to_be_bytes();
            phone.write_all(&length).await.unwrap();
            phone.write_all(answer.as_bytes()).await.unwrap();
            let _ = tokio::time::sleep(Duration::from_secs(3600)).await;
        });
        let mut pairing = RpPairingFile::generate("saved");
        let mut rpc = RemotePairingClient::new(RpPairingSocket::new(door), HOST, &mut pairing);
        refused(verify(&mut rpc)).await
    }

    /// The saved pairing was handed out for good, so a phone erased since was never paired again.
    #[tokio::test(start_paused = true)]
    async fn only_the_phone_s_own_no_counts_as_a_refusal() {
        assert!(shown(Some("BgECBwEC")).await, "step 2, error 2: not known");
        assert!(!shown(Some("BgEC")).await, "an answer that makes no sense");
        assert!(!shown(None).await, "gone");
        assert!(!refused(std::future::pending()).await, "silent");
        let away = std::io::Error::from(std::io::ErrorKind::NotConnected);
        assert!(!refused(std::future::ready(Err(away.into()))).await);
    }

    /// Unplugging a phone with Trust on its screen closed Sidelight.
    #[tokio::test]
    async fn a_phone_that_goes_while_it_s_being_paired_is_an_error() {
        let (service, phone) = tokio::io::duplex(64 * 1024);
        let service = PairingXpc(RemoteXpcClient::new(service).await.unwrap());
        let mut pairing = RpPairingFile::generate("new");
        let mut rpc = RemotePairingClient::new(service, HOST, &mut pairing);
        let unplugged = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(phone);
        };
        let (paired, ()) = tokio::join!(rpc.connect(async |_| String::new(), ()), unplugged);
        assert!(paired.is_err());
    }

    #[test]
    fn door_ports_without_a_stored_door() {
        let p = door_ports(None);
        assert_eq!(&p[..3], &[49152, 49153, 49154]);
        assert_eq!(*p.last().unwrap(), 49215);
        assert_eq!(p.len(), 64);
    }

    #[test]
    fn door_ports_try_the_stored_door_first() {
        let p = door_ports(Some(49170));
        assert_eq!(&p[..3], &[49170, 49152, 49153]);
        assert_eq!(p.iter().filter(|&&x| x == 49170).count(), 1);
        assert_eq!(p.len(), 64);

        let p = door_ports(Some(50000));
        assert_eq!(&p[..2], &[50000, 49152]);
        assert_eq!(p.len(), 65);
    }

    #[tokio::test(start_paused = true)]
    async fn find_door_takes_first_open() {
        assert_eq!(find_door(fake(49155, false), None).await, Some(49155));
    }

    /// A phone's pairing service that has restarted takes any port: 56044 on a real one.
    #[tokio::test(start_paused = true)]
    async fn find_door_looks_everywhere_on_a_phone_that_answers() {
        assert_eq!(find_door(fake(56044, false), None).await, Some(56044));
        assert_eq!(find_door(fake(65535, false), None).await, Some(65535));
    }

    #[tokio::test(start_paused = true)]
    async fn find_door_none() {
        let start = tokio::time::Instant::now();
        assert_eq!(find_door(fake(0, false), None).await, None);
        assert_eq!(find_door(fake(0, true), Some(50000)).await, None);
        assert!(start.elapsed() <= Duration::from_secs(31 * 2));
        let start = tokio::time::Instant::now();
        assert_eq!(find_door(fake(0, true), None).await, None);
        assert!(
            start.elapsed() <= Duration::from_secs(31),
            "took {:?}",
            start.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn knock_answers_only_to_a_real_hello() {
        let open = fake(49152, false)(49152).await.unwrap();
        assert!(knock(open).await);
        let silent = fake(0, true)(49152).await.unwrap();
        assert!(!knock(silent).await);
    }
}
