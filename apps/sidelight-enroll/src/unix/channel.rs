//! One control connection and two ordered byte streams. The Unix socket is
//! private at both ends of an authenticated SSH forward. No network listener.
use super::{Result, state};
use idevice::{ReadWrite, remote_pairing::RpPairingFile};
use rand::{RngCore, rngs::OsRng};
use sidelight_utils::enrollment;
use std::{fs, path::Path};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream, unix::WriteHalf};
use tokio::time::{Duration, Instant};

pub const SESSION_SECONDS: u64 = 180;

const CLOSED: &str = "enrollment connection closed";
const WRONG: &str = "server name or one-time code did not match";
const BAD: &str = "unexpected enrollment message";
const READY: u8 = 3;
const COMMIT: u8 = 4;
const SAVED: u8 = 5;

pub struct Listener<'a> {
    path: &'a Path,
    socket: UnixListener,
    pub(super) expires: Instant,
}

impl<'a> Listener<'a> {
    pub fn bind(path: &'a Path) -> Result<Self> {
        state::directory(path.parent().ok_or(BAD)?)?;
        let socket =
            UnixListener::bind(path).map_err(|_| "cannot create private enrollment socket")?;
        Ok(Self {
            path,
            socket,
            expires: Instant::now() + Duration::from_secs(SESSION_SECONDS),
        })
    }
}

impl Drop for Listener<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path);
    }
}

// The wire format bounds every field before allocating it.
async fn send_text(stream: &mut UnixStream, value: &str) -> Result<()> {
    stream
        .write_u8(value.len().try_into().map_err(|_| BAD)?)
        .await
        .map_err(|_| CLOSED)?;
    stream.write_all(value.as_bytes()).await.map_err(|_| CLOSED)
}

async fn text(stream: &mut UnixStream) -> Result<String> {
    let len = stream.read_u8().await.map_err(|_| CLOSED)?;
    let mut bytes = vec![0; len as usize];
    stream.read_exact(&mut bytes).await.map_err(|_| CLOSED)?;
    String::from_utf8(bytes).map_err(|_| BAD)
}

// Data streams are tied to this control connection. Keep both descriptors
// alive until the computer has acknowledged success, even when the library returns.
pub(super) struct Channels<'a> {
    listener: &'a UnixListener,
    control: WriteHalf<'a>,
    nonce: [u8; 16],
    held: Vec<std::os::unix::net::UnixStream>,
}

impl Channels<'_> {
    pub(super) async fn next(&mut self) -> Result<UnixStream> {
        let index = match self.held.len() {
            0 => 1,
            1 => 2,
            _ => return Err(BAD),
        };
        self.control.write_u8(index).await.map_err(|_| CLOSED)?;
        let (mut incoming, _) = self.listener.accept().await.map_err(|_| CLOSED)?;
        let mut token = [0; 16];
        incoming.read_exact(&mut token).await.map_err(|_| CLOSED)?;
        if token != self.nonce || incoming.read_u8().await.map_err(|_| CLOSED)? != index {
            return Err(BAD);
        }
        let socket = incoming.into_std().map_err(|_| CLOSED)?;
        self.held.push(socket.try_clone().map_err(|_| CLOSED)?);
        UnixStream::from_std(socket).map_err(|_| CLOSED)
    }
}

pub(super) trait Exchange {
    async fn pair(&self, first: UnixStream, channels: &mut Channels<'_>) -> Result<RpPairingFile>;
}

pub(super) struct Linux;

impl Exchange for Linux {
    async fn pair(&self, first: UnixStream, channels: &mut Channels<'_>) -> Result<RpPairingFile> {
        enrollment::pair(first, || async {
            channels.next().await.map_err(enrollment::Error)
        })
        .await
        .map_err(|e| e.0)
    }
}

pub(super) async fn receive(
    listener: Listener<'_>,
    dir: &Path,
    name: &str,
    code: &str,
    exchange: impl Exchange,
) -> Result<()> {
    let (mut control, _) = listener.socket.accept().await.map_err(|_| CLOSED)?;
    // Browsers lowercase the HTTPS hostname. The desktop and terminal can
    // preserve its typed case. The one-time code must still match exactly.
    if !text(&mut control).await?.eq_ignore_ascii_case(name) || text(&mut control).await? != code {
        return Err(WRONG);
    }
    let mut nonce = [0; 16];
    OsRng
        .try_fill_bytes(&mut nonce)
        .map_err(|_| "could not start session")?;
    control.write_all(&nonce).await.map_err(|_| CLOSED)?;
    let id = text(&mut control).await?;
    if !state::valid_device(&id) {
        return Err("no valid USB device identifier");
    }
    let (mut input, output) = control.split();
    let mut channels = Channels {
        listener: &listener.socket,
        control: output,
        nonce,
        held: Vec::new(),
    };
    let pairing = tokio::select! {
        biased;
        _ = input.read_u8() => return Err(CLOSED),
        result = async {
            let first = channels.next().await?;
            exchange.pair(first, &mut channels).await
        } => result?,
    };
    if channels.held.len() != 2 {
        return Err(BAD);
    }
    // A completed pairing is not durable until the computer has also confirmed
    // the two relays were still alive. No detached copy task outlives the call.
    channels.control.write_u8(READY).await.map_err(|_| CLOSED)?;
    if input.read_u8().await.map_err(|_| CLOSED)? != COMMIT {
        return Err(BAD);
    }
    // Timeout can poll ready work first when a suspended process resumes.
    if Instant::now() >= listener.expires {
        return Err("confirmation expired");
    }
    state::save(dir, &id, &pairing)?;
    channels
        .control
        .write_u8(SAVED)
        .await
        .map_err(|_| "saved on server, final receipt lost")
}

pub(super) trait Device {
    fn id(&self) -> &str;
    async fn open(&mut self) -> Result<Box<dyn ReadWrite>>;
}

impl Device for enrollment::UsbIosDevice {
    fn id(&self) -> &str {
        self.udid()
    }
    async fn open(&mut self) -> Result<Box<dyn ReadWrite>> {
        let socket = enrollment::UsbIosDevice::open(self)
            .await
            .map_err(|e| e.0)?;
        Ok(Box::new(socket))
    }
}

async fn relay(
    path: &Path,
    token: &[u8; 16],
    index: u8,
    mut device: Box<dyn ReadWrite>,
) -> Result<()> {
    let mut stream = UnixStream::connect(path).await.map_err(|_| CLOSED)?;
    stream.write_all(token).await.map_err(|_| CLOSED)?;
    stream.write_u8(index).await.map_err(|_| CLOSED)?;
    // The two directions are cancelled together at the first EOF.
    let (mut dev_in, mut dev_out) = tokio::io::split(&mut device);
    let (mut srv_in, mut srv_out) = stream.split();
    tokio::select! {
        _ = tokio::io::copy(&mut dev_in, &mut srv_out) => Err("Device disconnected during enrollment"),
        _ = tokio::io::copy(&mut srv_in, &mut dev_out) => Err(CLOSED),
    }
}

async fn expect(control: &mut UnixStream, expected: u8) -> Result<()> {
    if control.read_u8().await.map_err(|_| CLOSED)? != expected {
        return Err(BAD);
    }
    Ok(())
}

pub(super) async fn bridge<D: Device>(
    path: &Path,
    name: &str,
    code: &str,
    select: impl AsyncFnOnce() -> Result<D>,
) -> Result<()> {
    // Once COMMIT may have been sent, an interruption cannot prove rollback.
    let mut committing = false;
    let attempt = async {
        state::directory(path.parent().ok_or(BAD)?)?;
        let mut control = UnixStream::connect(path)
            .await
            .map_err(|_| "private SSH forward unavailable")?;
        send_text(&mut control, name).await?;
        send_text(&mut control, code).await?;
        let mut nonce = [0; 16];
        control.read_exact(&mut nonce).await.map_err(|_| WRONG)?;
        let mut device = select().await?;
        send_text(&mut control, device.id()).await?;
        expect(&mut control, 1).await?;
        let first = relay(path, &nonce, 1, device.open().await?);
        tokio::pin!(first);
        let second = tokio::select! {
            biased;
            err = &mut first => return err,
            result = async {
                expect(&mut control, 2).await?;
                device.open().await
            } => result?,
        };
        let second = relay(path, &nonce, 2, second);
        tokio::pin!(second);
        tokio::select! {
            biased;
            err = &mut first => return err,
            err = &mut second => return err,
            ready = expect(&mut control, READY) => ready?,
        }
        // Both pinned relays retain their device sockets until the receipt. From
        // this point only the control stream tells us whether the record was saved.
        committing = true;
        control.write_u8(COMMIT).await.map_err(|_| CLOSED)?;
        expect(&mut control, SAVED).await
    };
    match super::limited(SESSION_SECONDS, attempt).await {
        Err(_) if committing => Err("outcome unknown, check the server before retrying"),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Dummy(Vec<tokio::io::DuplexStream>);

    impl Device for Dummy {
        fn id(&self) -> &str {
            "00000000-1111111111111111"
        }
        async fn open(&mut self) -> Result<Box<dyn ReadWrite>> {
            let (one, two) = tokio::io::duplex(16);
            self.0.push(two);
            Ok(Box::new(one))
        }
    }

    #[tokio::test]
    async fn a_lost_receipt_must_not_report_a_rollback() {
        let dir = super::super::scratch().unwrap();
        let path = dir.path().join("enroll.sock");
        let listener = Listener::bind(&path).unwrap();
        let simulated_server = async {
            let (mut control, _) = listener.socket.accept().await.unwrap();
            assert_eq!(text(&mut control).await.unwrap(), "server");
            assert_eq!(text(&mut control).await.unwrap(), "12345678");
            control.write_all(&[7; 16]).await.unwrap();
            assert_eq!(text(&mut control).await.unwrap(), Dummy::default().id());
            let (_, output) = control.split();
            let mut channels = Channels {
                listener: &listener.socket,
                control: output,
                nonce: [7; 16],
                held: Vec::new(),
            };
            let _first = channels.next().await.unwrap();
            let _second = channels.next().await.unwrap();
            channels.control.write_u8(READY).await.unwrap();
            drop(channels);
            assert_eq!(control.read_u8().await.unwrap(), COMMIT);
            // The server disappears before sending SAVED.
        };
        let mac = bridge(&path, "server", "12345678", async || Ok(Dummy::default()));
        let ((), result) = tokio::join!(simulated_server, mac);
        assert_eq!(
            result,
            Err("outcome unknown, check the server before retrying")
        );
    }

    #[tokio::test]
    async fn only_the_requested_stream_from_this_session_is_allowed() {
        for stale in [false, true] {
            let dir = super::super::scratch().unwrap();
            let path = dir.path().join("enroll.sock");
            let listener = Listener::bind(&path).unwrap();
            let server = receive(listener, dir.path(), "server", "12345678", Linux);
            let unexpected = async {
                let mut control = UnixStream::connect(&path).await.unwrap();
                send_text(&mut control, "server").await.unwrap();
                send_text(&mut control, "12345678").await.unwrap();
                let mut nonce = [0; 16];
                control.read_exact(&mut nonce).await.unwrap();
                send_text(&mut control, "00000000-1111111111111111")
                    .await
                    .unwrap();
                expect(&mut control, 1).await.unwrap();
                let mut wrong = UnixStream::connect(&path).await.unwrap();
                let index = if stale {
                    nonce[0] ^= 1;
                    1
                } else {
                    2
                };
                let mut message = nonce.to_vec();
                message.push(index);
                wrong.write_all(&message).await.unwrap();
                assert!(control.read_u8().await.is_err());
            };
            let (result, ()) = tokio::join!(server, unexpected);
            assert_eq!(result, Err(BAD));
            assert!(!path.exists());
            state::vacant(dir.path()).unwrap();
        }
    }
}
