//! Exercise the same relay and persistence path without opening usbmuxd,
//! starting Tailscale, or impersonating an Apple pairing exchange.
use super::{
    Result,
    channel::{self, Channels, Device, Exchange, Listener},
    probe, scratch, state,
};
use idevice::{ReadWrite, remote_pairing::RpPairingFile};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

const ID: &str = "00000000-1111111111111111";
const NAME: &str = "trial";
const CODE: &str = "12345678";
const IO: &str = "simulation transport failed";

struct Cable(std::vec::IntoIter<UnixStream>);
impl Device for Cable {
    fn id(&self) -> &str {
        ID
    }
    async fn open(&mut self) -> Result<Box<dyn ReadWrite>> {
        Ok(Box::new(self.0.next().ok_or(IO)?))
    }
}

struct Peer([tokio::sync::Mutex<UnixStream>; 2]);

fn stand_in() -> Result<(Cable, Peer)> {
    let (a, one) = UnixStream::pair().map_err(|_| IO)?;
    let (b, two) = UnixStream::pair().map_err(|_| IO)?;
    Ok((
        Cable(vec![a, b].into_iter()),
        Peer([one.into(), two.into()]),
    ))
}

async fn echo(server: &mut UnixStream, remote: &mut UnixStream, n: u8) -> Result<()> {
    server.write_u8(n).await.map_err(|_| IO)?;
    if remote.read_u8().await.map_err(|_| IO)? != n {
        return Err(IO);
    }
    remote.write_u8(n + 1).await.map_err(|_| IO)?;
    if server.read_u8().await.map_err(|_| IO)? != n + 1 {
        return Err(IO);
    }
    Ok(())
}

impl Exchange for Peer {
    async fn pair(
        &self,
        mut first: UnixStream,
        channels: &mut Channels<'_>,
    ) -> Result<RpPairingFile> {
        let mut one = self.0[0].lock().await;
        echo(&mut first, &mut one, 1).await?;
        let mut second = channels.next().await?;
        let mut two = self.0[1].lock().await;
        echo(&mut second, &mut two, 2).await?;
        // The first stream must still be usable after confirming on the second.
        echo(&mut first, &mut one, 3).await?;
        Ok(RpPairingFile::generate("offline-trial"))
    }
}

pub(super) async fn run() -> Result<()> {
    let tmp = scratch()?;
    let path = tmp.path().join("enroll.sock");
    let socket = Listener::bind(&path)?;
    let (cable, peer) = stand_in()?;
    let (server, mac) = tokio::join!(
        channel::receive(socket, tmp.path(), NAME, CODE, peer),
        channel::bridge(&path, NAME, CODE, async || Ok(cable)),
    );
    server?;
    mac?;
    let (expected, _) = state::load(tmp.path())?;
    probe::identity(&expected, Some(ID))?;
    if path.exists()
        || probe::identity(&expected, None).is_ok()
        || probe::identity(&expected, Some("00000000-2222222222222222")).is_ok()
    {
        return Err("simulation did not fail closed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, timeout};

    #[tokio::test]
    async fn two_live_connections_and_restart() {
        timeout(Duration::from_secs(3), run())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_browser_and_desktop_can_differ_in_hostname_case() {
        let tmp = scratch().unwrap();
        let path = tmp.path().join("enroll.sock");
        let listener = Listener::bind(&path).unwrap();
        let (cable, peer) = stand_in().unwrap();
        let (server, desktop) = tokio::join!(
            channel::receive(listener, tmp.path(), "store.example", CODE, peer),
            channel::bridge(&path, "Store.Example", CODE, async || Ok(cable)),
        );
        server.unwrap();
        desktop.unwrap();
        assert_eq!(state::load(tmp.path()).unwrap().0, ID);
    }

    #[tokio::test]
    async fn a_ready_confirmation_after_the_deadline_cannot_save() {
        let tmp = scratch().unwrap();
        let path = tmp.path().join("enroll.sock");
        let mut socket = Listener::bind(&path).unwrap();
        socket.expires = tokio::time::Instant::now();
        let (cable, peer) = stand_in().unwrap();
        let (server, mac) = tokio::join!(
            channel::receive(socket, tmp.path(), NAME, CODE, peer),
            channel::bridge(&path, NAME, CODE, async || Ok(cable)),
        );
        assert_eq!(server, Err("confirmation expired"));
        assert!(mac.is_err() && !path.exists());
        state::vacant(tmp.path()).unwrap();
    }

    #[tokio::test]
    async fn wrong_server_or_code_cannot_even_select_a_device() {
        for (name, code) in [
            ("other", CODE),
            ("Trial.example", CODE),
            ("TRIAL", "12345679"),
        ] {
            let tmp = scratch().unwrap();
            let path = tmp.path().join("enroll.sock");
            let listener = Listener::bind(&path).unwrap();
            let (_, peer) = stand_in().unwrap();
            let (server, mac) = tokio::join!(
                channel::receive(listener, tmp.path(), NAME, CODE, peer),
                channel::bridge::<Cable>(&path, name, code, async || panic!("selected device")),
            );
            assert!(server.is_err() && mac.is_err());
            assert!(!path.exists());
            state::vacant(tmp.path()).unwrap();
        }
    }

    #[tokio::test]
    async fn cancel_or_expire_without_leaving_a_socket() {
        for cancel in [false, true] {
            let tmp = scratch().unwrap();
            let path = tmp.path().join("enroll.sock");
            let socket = Listener::bind(&path).unwrap();
            let (_, peer) = stand_in().unwrap();
            let work = channel::receive(socket, tmp.path(), NAME, CODE, peer);
            if cancel {
                let (server, mac) = tokio::join!(
                    work,
                    channel::bridge::<Cable>(&path, NAME, CODE, async || Err("cancelled"))
                );
                assert!(server.is_err() && mac.is_err());
            } else {
                assert!(timeout(Duration::from_millis(25), work).await.is_err());
            }
            assert!(!path.exists());
            state::vacant(tmp.path()).unwrap();
        }
    }

    struct Reject {
        confirm: bool,
    }

    impl Exchange for Reject {
        async fn pair(
            &self,
            _first: UnixStream,
            channels: &mut Channels<'_>,
        ) -> Result<RpPairingFile> {
            if self.confirm {
                let _second = channels.next().await?;
            }
            Err("refused")
        }
    }

    #[tokio::test]
    async fn no_record_on_denial_lost_cable_or_failed_confirmation() {
        for fail in 0..3 {
            let tmp = scratch().unwrap();
            let path = tmp.path().join("enroll.sock");
            let socket = Listener::bind(&path).unwrap();
            let (cable, peer) = stand_in().unwrap();
            let server = async {
                if fail == 2 {
                    drop(peer);
                    let (_, other) = stand_in()?;
                    channel::receive(socket, tmp.path(), NAME, CODE, other).await
                } else {
                    channel::receive(
                        socket,
                        tmp.path(),
                        NAME,
                        CODE,
                        Reject { confirm: fail == 1 },
                    )
                    .await
                }
            };
            let (server, mac) = timeout(Duration::from_secs(3), async {
                tokio::join!(
                    server,
                    channel::bridge(&path, NAME, CODE, async || Ok(cable))
                )
            })
            .await
            .unwrap();
            assert!(server.is_err() && mac.is_err());
            assert!(!path.exists());
            state::vacant(tmp.path()).unwrap();
        }
    }
}
