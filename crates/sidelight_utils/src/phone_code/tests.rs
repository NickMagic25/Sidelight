use super::*;
use crate::by_code::{pairing_path, phones, tvs};
use pairing_host::remote_pairing::{RpPairingSocket, RpPairingSocketProvider};
use stand_in::Phone;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

mod stand_in;

const UDID: &str = "00008150-0000000000000006";

/// A computer whose network and announcements are made up.
#[derive(Default)]
struct Made {
    /// The addresses it has at each look, the last from then on.
    links: RefCell<Vec<Vec<Ipv4Addr>>>,
    announced: RefCell<Vec<Vec<IpAddr>>>,
    still: Rc<()>,
    strangers: Cell<u32>,
    silence: Option<Duration>,
}

impl Around for Made {
    type Announced = Rc<()>;

    fn links(&self) -> Vec<Interface> {
        let mut looks = self.links.borrow_mut();
        let now = match looks.len() {
            0 => vec![Ipv4Addr::new(192, 168, 1, 5)],
            1 => looks[0].clone(),
            _ => looks.remove(0),
        };
        let mut link = if_addrs::get_if_addrs().unwrap().remove(0);
        now.into_iter()
            .map(|ip| {
                link.addr = if_addrs::IfAddr::V4(if_addrs::Ifv4Addr {
                    ip,
                    netmask: Ipv4Addr::new(255, 255, 255, 0),
                    prefixlen: 24,
                    broadcast: None,
                });
                link.clone()
            })
            .collect()
    }

    fn announce(&self, _: &Host, links: &[Interface], _: u16) -> Option<Rc<()>> {
        let at = links.iter().map(Interface::ip).collect();
        self.announced.borrow_mut().push(at);
        Some(self.still.clone())
    }

    fn near(&self, _: IpAddr, _: &[Network]) -> bool {
        let strangers = self.strangers.get();
        self.strangers.set(strangers.saturating_sub(1));
        strangers == 0
    }

    fn silence(&self) -> Duration {
        self.silence.unwrap_or(Duration::from_secs(30))
    }
}

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sidelight-code-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What a pairing saved: everything but the computer's own number.
fn files(dir: &Path) -> usize {
    let all = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap());
    all.filter(|file| file.file_name() != COMPUTER).count()
}

/// Runs the wait beside `phone`, which is given the port and the codes shown.
async fn pair(
    dir: &Path,
    made: &Made,
    reached: Result<(), Error>,
    phone: impl AsyncFnOnce(u16, mpsc::UnboundedReceiver<String>),
) -> Result<(Paired, ()), Error> {
    let listener = listen().await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (show, shown) = mpsc::unbounded_channel();
    let code = move |digits| show.send(digits).unwrap();
    let reach = async |_: &mut RpPairingFile, _| reached.map(|()| ((), UDID.to_string()));
    let both = async { tokio::join!(add(dir, made, listener, code, reach), phone(port, shown)) };
    let ended = timeout(Duration::from_secs(60), both).await;
    ended.expect("the pairing never ended").0
}

#[tokio::test]
async fn an_ipv4_visitor_gets_in() {
    let listener = listen().await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (visit, taken) = tokio::join!(TcpStream::connect(("127.0.0.1", port)), async {
        timeout(Duration::from_secs(5), listener.accept()).await
    });
    assert!(visit.is_ok() && taken.is_ok_and(|taken| taken.is_ok()));
    // A second Sidelight finds the port taken, and goes on with another.
    assert_ne!(listen().await.unwrap().local_addr().unwrap().port(), port);
}

/// Off the network without a word, it would leave its code showing, and the phone couldn't try again.
#[tokio::test]
async fn a_phone_that_vanishes_is_noticed() {
    let listener = listen().await.unwrap();
    let at = ("127.0.0.1", listener.local_addr().unwrap().port());
    let (_phone, visit) = tokio::join!(TcpStream::connect(at), visitor(&listener));
    let (stream, _) = visit.unwrap();
    let socket = socket2::SockRef::from(&stream);
    assert!(socket.keepalive().unwrap());
    let probes = socket.tcp_keepalive_retries().unwrap();
    assert_eq!(probes, 2);
    // Windows doesn't say how long it waits.
    #[cfg(unix)]
    {
        let apart = socket.tcp_keepalive_interval().unwrap();
        assert!(socket.tcp_keepalive_time().unwrap() + apart * probes <= Duration::from_secs(5));
    }
}

#[tokio::test]
async fn the_right_code_makes_a_pairing_both_versions_read() {
    let (dir, made) = (dir("right"), Made::default());
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        let digits = shown.recv().await.unwrap();
        assert!(digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()));
        assert!(phone.type_code(&digits).await);
    };
    let (one, ()) = pair(&dir, &made, Ok(()), phone).await.unwrap();
    assert_eq!(
        (one.udid.as_str(), one.model.as_str()),
        (UDID, "iPhone18,3")
    );
    assert_eq!((phones(&dir), tvs(&dir)), (vec![one], vec![]));
    let saved = std::fs::read(pairing_path(&dir, UDID)).unwrap();
    let older = RpPairingFile::from_bytes(&saved).unwrap();
    let newer = pairing_host::remote_pairing::RpPairingFile::from_bytes(&saved).unwrap();
    assert_eq!(older.to_bytes(), newer.to_bytes());
    assert_eq!(older.alt_irk(), Some(&stand_in::KEY[..]));
    assert_eq!(Rc::strong_count(&made.still), 1, "still announced");
    let _ = std::fs::remove_dir_all(&dir);
}

fn another(digits: &str) -> String {
    format!("{:06}", (digits.parse::<u32>().unwrap() + 1) % 1_000_000)
}

#[tokio::test]
async fn after_a_wrong_code_a_new_one_can_be_typed() {
    let (dir, made) = (dir("again"), Made::default());
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        for _ in 1..TRIES {
            assert!(
                !phone
                    .type_code(&another(&shown.recv().await.unwrap()))
                    .await
            );
            assert!(!phone.hears(Duration::from_millis(200)).await);
            phone.ask_again().await;
        }
        assert!(phone.type_code(&shown.recv().await.unwrap()).await);
    };
    let (one, ()) = pair(&dir, &made, Ok(()), phone).await.unwrap();
    assert_eq!(phones(&dir), vec![one]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn wrong_codes_end_it_and_save_nothing() {
    let (dir, made) = (dir("wrong"), Made::default());
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        for tried in 1..=TRIES {
            assert!(
                !phone
                    .type_code(&another(&shown.recv().await.unwrap()))
                    .await
            );
            // Hung up on, an iPhone says "Internal logic error" in place of what it was told.
            assert!(!phone.hears(Duration::from_secs(1)).await);
            if tried < TRIES {
                phone.ask_again().await;
            }
        }
        assert!(shown.recv().await.is_none(), "one more code was shown");
    };
    assert!(pair(&dir, &made, Ok(()), phone).await.is_err());
    assert_eq!((files(&dir), Rc::strong_count(&made.still)), (0, 1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_silent_connection_gives_way_to_the_next() {
    let dir = dir("silent");
    let made = Made {
        silence: Some(Duration::from_secs(3)),
        ..Made::default()
    };
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let _silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut phone = Phone::connect(port, "iPad16,3").await;
        phone.ask().await;
        assert!(phone.type_code(&shown.recv().await.unwrap()).await);
    };
    let (one, ()) = pair(&dir, &made, Ok(()), phone).await.unwrap();
    assert!(one.device().tablet);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn rubbish_is_closed_and_the_wait_goes_on() {
    let dir = dir("rubbish");
    // The library waits for the rest of what isn't a message at all.
    let made = Made {
        silence: Some(Duration::from_secs(3)),
        ..Made::default()
    };
    made.strangers.set(1);
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let null = br#"{"message":{"plain":{"_0":null}}}"#;
        let framed = [b"RPPairing\0", &[null.len() as u8][..], null].concat();
        // The first is from another network, whatever it says.
        for said in [
            &b""[..],
            b"GET / HTTP/1.1\r\nHost: sidelight\r\n\r\n",
            &framed,
        ] {
            let mut visit = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            visit.write_all(said).await.unwrap();
            let mut answer = Vec::new();
            let _ = visit.read_to_end(&mut answer).await; // closed, or cut off
            assert!(answer.is_empty());
        }
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        assert!(phone.type_code(&shown.recv().await.unwrap()).await);
    };
    pair(&dir, &made, Ok(()), phone).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The phone gone with the code showing (cancelled there): it ends, rather than give another device the box.
#[tokio::test]
async fn a_phone_that_leaves_after_the_code_ends_it() {
    let (dir, made) = (dir("leaves"), Made::default());
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        shown.recv().await.unwrap();
    };
    assert!(pair(&dir, &made, Ok(()), phone).await.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn dropped_with_the_code_showing_nothing_is_saved() {
    let (dir, made) = (dir("dropped"), Made::default());
    let listener = listen().await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (show, mut shown) = mpsc::unbounded_channel();
    let code = move |digits| show.send(digits).unwrap();
    let reach = async |_: &mut RpPairingFile, _| Ok(((), UDID.to_string()));
    let phone = async {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        (phone, shown.recv().await.unwrap())
    };
    let (mut phone, digits) = tokio::select! {
        ended = add(&dir, &made, listener, code, reach) => panic!("{:?}", ended.map(|_| ())),
        showing = phone => showing,
    };
    assert_eq!(Rc::strong_count(&made.still), 1, "still announced");
    assert!(!phone.type_code(&digits).await);
    assert_eq!(files(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_try_has_its_own_identity() {
    let dir = dir("identity");
    let (one, other) = (Host::new(&dir), Host::new(&dir));
    assert_ne!(one.pairing.identifier, other.pairing.identifier);
    assert_ne!(
        one.pairing.public_key_bytes(),
        other.pairing.public_key_bytes()
    );
    assert_ne!(one.info.alt_irk, other.info.alt_irk);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A phone takes computers with one serial number for one: it lists a single entry, and unpairs them together.
#[tokio::test]
async fn a_phone_knows_this_computer_from_others_and_again() {
    let (here, there) = (dir("here"), dir("there"));
    let mut told = Vec::new();
    for dir in [&here, &here, &there] {
        let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
            let mut phone = Phone::connect(port, "iPhone18,3").await;
            phone.ask().await;
            assert!(phone.type_code(&shown.recv().await.unwrap()).await);
            let after = b"remotepairing_serial_number";
            let at = phone.told.windows(after.len()).position(|w| w == after);
            // Its length, then its letters.
            told.push(phone.told[at.unwrap() + after.len()..][1..13].to_vec());
        };
        pair(dir, &Made::default(), Ok(()), phone).await.unwrap();
    }
    assert_eq!(told[0], told[1]);
    assert_ne!(told[0], told[2]);
    assert!(told.iter().flatten().all(u8::is_ascii_hexdigit) && told[0] != b"AAAAAAAAAAAA");
    let _ = (
        std::fs::remove_dir_all(&here),
        std::fs::remove_dir_all(&there),
    );
}

#[tokio::test]
async fn an_old_pairing_stays_until_the_tunnel_opens() {
    let (dir, made) = (dir("old"), Made::default());
    let old = Paired {
        udid: UDID.into(),
        name: "Pocket".into(),
        model: "iPhone18,3".into(),
    };
    remember(&dir, &old, b"old").unwrap();
    let type_it = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "iPhone18,3").await;
        phone.ask().await;
        assert!(phone.type_code(&shown.recv().await.unwrap()).await);
    };
    let unreached = Err(Error::Other("no tunnel".into()));
    let ended = pair(&dir, &made, unreached, type_it).await;
    assert!(ended.unwrap_err().to_string().contains("no tunnel"));
    let saved = || std::fs::read(pairing_path(&dir, UDID)).unwrap();
    assert_eq!((saved(), phones(&dir)), (b"old".to_vec(), vec![old]));
    pair(&dir, &made, Ok(()), type_it).await.unwrap();
    assert_ne!(saved(), b"old");
    assert_eq!(phones(&dir).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn another_kind_is_refused() {
    let (dir, made) = (dir("kind"), Made::default());
    let phone = async |port, mut shown: mpsc::UnboundedReceiver<String>| {
        let mut phone = Phone::connect(port, "RealityDevice14,1").await;
        phone.ask().await;
        phone.type_code(&shown.recv().await.unwrap()).await;
    };
    let ended = pair(&dir, &made, Ok(()), phone).await.unwrap_err();
    assert!(ended.to_string().contains("RealityDevice14,1"), "{ended}");
    assert_eq!(files(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(start_paused = true)] // the looks, 5 seconds apart, pass at once
async fn a_network_that_comes_later_is_announced_on() {
    let dir = dir("later");
    let (wifi, cable) = (Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(192, 168, 1, 7));
    let made = Made::default();
    *made.links.borrow_mut() = vec![vec![], vec![], vec![wifi], vec![wifi], vec![wifi, cable]];
    let listener = listen().await.unwrap();
    let reach = async |_: &mut RpPairingFile, _| Ok(((), UDID.to_string()));
    let waiting = add(&dir, &made, listener, |_| (), reach);
    assert!(timeout(LOOK * 8, waiting).await.is_err());
    let each: Vec<Vec<IpAddr>> = vec![vec![wifi.into()], vec![wifi.into(), cable.into()]];
    assert_eq!(*made.announced.borrow(), each);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows' installer lets phones in at the port listened on, and takes its rules away again.
#[test]
fn the_windows_installer_opens_the_port_listened_on() {
    let installer = include_str!("../../../../package/windows/installer.nsi");
    assert!(installer.contains(&format!("protocol=TCP localport={PORT}\"")));
    let cleared = installer.matches("!insertmacro ClearFirewall").count();
    assert_eq!(
        cleared, 2,
        "before adding them again, and by the uninstaller"
    );
}
