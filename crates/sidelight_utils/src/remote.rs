//! Reaching a phone through Apple's RemotePairing tunnel (docs/refresh-from-anywhere.md).

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use idevice::ReadWrite;
use idevice::remote_pairing::{
    RemotePairingClient, RpPairingFile, RpPairingSocket, connect_tls_psk_tunnel_native,
};
use idevice::rsd::RsdHandshake;
use idevice::tcp::{adapter::Adapter, handle::AdapterHandle};
use tokio::time::timeout;

use crate::Error;

/// The largest packet sent inside any tunnel: the iPad stops acknowledging the 15,940-byte packets
/// idevice picks, so writes hang; 4,000 works (1,220 to 8,000 tested; docs/refresh-from-anywhere.md).
pub const TUNNEL_MSS: usize = 4000;

/// The ports the phone's RemotePairing door has been seen on (49152, and the next ones up when it's taken).
pub const DOOR_FIRST: u16 = 49152;
pub const DOOR_LAST: u16 = 49215;

/// The name Sidelight gives itself in RemotePairing messages (the pairing file holds its identity). Kept
/// from before the rename, so the pairings already made aren't put at risk.
const HOST: &str = "impactor";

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

/// Finds the phone's RemotePairing door: 8 ports at a time, 3 s each, 30 s in all.
pub async fn find_door<C, F>(connect: C, stored: Option<u16>) -> Option<u16>
where
    C: Fn(u16) -> F,
    F: Future<Output = Result<Box<dyn ReadWrite>, Error>>,
{
    let ports = door_ports(stored);
    let search = async {
        for batch in ports.chunks(8) {
            let tries = batch.iter().map(|&port| {
                let stream = connect(port);
                async move {
                    timeout(Duration::from_secs(3), async {
                        match stream.await {
                            Ok(s) => knock(s).await,
                            Err(_) => false,
                        }
                    })
                    .await
                    .unwrap_or(false)
                }
            });
            let answered = futures::future::join_all(tries).await;
            if let Some(i) = answered.iter().position(|&ok| ok) {
                return Some(batch[i]);
            }
        }
        None
    };
    timeout(Duration::from_secs(30), search)
        .await
        .ok()
        .flatten()
}

/// An open tunnel to one phone and its service list. Lives for one refresh pass only: its adapter
/// runs on the refresh daemon's runtime, which runs only during a pass.
#[derive(Clone)]
pub struct TunnelLink(pub Arc<tokio::sync::Mutex<(AdapterHandle, RsdHandshake)>>);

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
        rpc.attempt_pair_verify().await?;
        rpc.validate_pairing().await.map_err(|e| match e {
            idevice::IdeviceError::RemotePairing(
                idevice::remote_pairing::errors::RemotePairingError::PairVerifyFailed,
            ) => Error::PairingRefused,
            e => e.into(),
        })?;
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
        Ok(TunnelLink(Arc::new(tokio::sync::Mutex::new((
            handle, services,
        )))))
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
