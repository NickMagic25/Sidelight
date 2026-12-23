//! One Sidelight at a time. The copy running listens on a port of this computer's own (written to `relaunch.port`
//! in the data folder); a second start finds it there, asks it to show its window, and quits. The Windows installer
//! asks it to quit before replacing it (`--quit-running`), with the key in `relaunch.key`, which only this user can
//! read: another user of the computer can't make it quit.
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const SHOW: &[u8] = b"show";
/// Followed by the key.
const QUIT: &[u8] = b"quit ";
/// The answer to `quit`. Copies before 1.2.0 give none.
const QUITTING: &[u8] = b"ok";
const PORT_FILE: &str = "relaunch.port";
const KEY_FILE: &str = "relaunch.key";
/// How long a caller has in all to say what it wants, so one that says nothing can't hold up the next.
const HEARING: Duration = Duration::from_secs(2);
/// How long a copy has to start listening once it holds the lock.
const STARTING: Duration = Duration::from_secs(10);

/// Connects to the copy running, at the port it wrote in `folder`.
fn running_copy(folder: &Path) -> Result<TcpStream, String> {
    let port =
        std::fs::read_to_string(folder.join(PORT_FILE)).map_err(|e| format!("read port: {e}"))?;
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|e| format!("parse port: {e}"))?;
    let address = (Ipv4Addr::LOCALHOST, port).into();
    TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .map_err(|e| format!("connect: {e}"))
}

/// What the single-instance lock is held on: a name per user (`app_lock_name`), but on the Mac a file in the data
/// folder, so a test copy with a data folder of its own can run beside the real one.
pub(crate) fn lock_name() -> String {
    #[cfg(target_os = "macos")]
    {
        let lock = crate::defaults::get_data_path().join("single-instance.lock");
        lock.to_string_lossy().into_owned()
    }
    #[cfg(not(target_os = "macos"))]
    sidelight_utils::wifi::app_lock_name()
}

/// Takes the single-instance lock `name`, held until dropped; none if another copy holds it. On Linux an abstract
/// socket of std's own, which programs Sidelight starts never inherit (an inherited lock made the next start quit);
/// a stream socket, as single-instance's is, so either finds the other's.
#[cfg(target_os = "linux")]
pub(crate) fn only_copy(name: &str) -> Result<Option<impl Sized + use<>>, String> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};
    let address = SocketAddr::from_abstract_name(name).map_err(|e| e.to_string())?;
    match UnixListener::bind_addr(&address) {
        Ok(lock) => Ok(Some(lock)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn only_copy(name: &str) -> Result<Option<impl Sized + use<>>, String> {
    let lock = single_instance::SingleInstance::new(name).map_err(|e| e.to_string())?;
    Ok(lock.is_single().then_some(lock))
}

/// Asks the copy already running to show its window.
pub(crate) fn wake_running_copy() -> Result<(), String> {
    wake(&crate::defaults::get_data_path())
}

/// Tried again while nobody answers: the copy running may be the one started at login, not listening yet.
fn wake(folder: &Path) -> Result<(), String> {
    let until = Instant::now() + STARTING;
    loop {
        let woken = running_copy(folder).and_then(|mut copy| {
            copy.write_all(SHOW)
                .map_err(|e| format!("send signal: {e}"))
        });
        if woken.is_ok() || Instant::now() > until {
            return woken;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Asks the copy running to quit once nothing is being sent to a device; Ok when it agreed. Makes no data folder:
/// the installer runs this as administrator.
pub(crate) fn ask_running_copy_to_quit() -> Result<(), String> {
    ask_to_quit(&crate::defaults::data_base().join(crate::defaults::DATA_FOLDER))
}

fn ask_to_quit(folder: &Path) -> Result<(), String> {
    let key = std::fs::read(folder.join(KEY_FILE)).map_err(|e| format!("read key: {e}"))?;
    let mut running = running_copy(folder)?;
    running
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("set timeout: {e}"))?;
    running
        .write_all(&[QUIT, &key].concat())
        .and_then(|()| running.shutdown(Shutdown::Write)) // all said
        .map_err(|e| format!("send signal: {e}"))?;
    let mut answer = [0; 16];
    let n = running
        .read(&mut answer)
        .map_err(|e| format!("read answer: {e}"))?;
    if answer[..n].starts_with(QUITTING) {
        Ok(())
    } else {
        Err("the copy running didn't agree to quit".into())
    }
}

/// Listens for later starts on its own thread: `show` for each, `quit` when the installer asks with the key.
pub(crate) fn listen(
    show: impl Fn() + Send + 'static,
    quit: impl Fn() + Send + 'static,
) -> Result<(), String> {
    listen_in(&crate::defaults::get_data_path(), show, quit)
}

fn listen_in(
    folder: &Path,
    show: impl Fn() + Send + 'static,
    quit: impl Fn() + Send + 'static,
) -> Result<(), String> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("bind listener: {e}"))?;
    let address = listener
        .local_addr()
        .map_err(|e| format!("resolve listener addr: {e}"))?;
    let key = uuid::Uuid::new_v4().simple().to_string();
    if let Err(e) = sidelight_utils::write_private(&folder.join(KEY_FILE), key.as_bytes()) {
        log::warn!("No quit key, so nothing can ask Sidelight to quit: {e}");
    }
    std::fs::write(folder.join(PORT_FILE), address.port().to_string())
        .map_err(|e| format!("write port: {e}"))?;
    let asked_to_quit = [QUIT, key.as_bytes()].concat();
    std::thread::spawn(move || {
        for caller in listener.incoming() {
            let mut caller = match caller {
                Ok(caller) => caller,
                Err(e) => {
                    log::warn!("Relaunch listener: {e}");
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let (said, heard) = hear(&mut caller);
            if said.starts_with(SHOW) {
                show();
            } else if same(&said, &asked_to_quit) {
                let _ = caller.write_all(QUITTING);
                quit();
            } else if said.starts_with(QUIT) {
                log::warn!("Asked to quit without this user's key: ignored");
            } else if let Err(e) = heard {
                log::warn!("Failed to read relaunch signal: {e}");
            }
        }
    });
    Ok(())
}

/// What a caller said, up to its end of the line (a start closes it, the installer says it's done) or `HEARING`.
fn hear(caller: &mut TcpStream) -> (Vec<u8>, std::io::Result<()>) {
    let until = Instant::now() + HEARING;
    let (mut said, mut part) = (Vec::new(), [0; 64]);
    while said.len() < 64 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match caller
            .set_read_timeout(Some(left))
            .and_then(|()| caller.read(&mut part))
        {
            Ok(0) => break,
            Ok(n) => said.extend_from_slice(&part[..n]),
            Err(e) => return (said, Err(e)),
        }
    }
    (said, Ok(()))
}

/// Whether `a` is `b`, taking as long whichever byte differs.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |differ, (x, y)| differ | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    /// A copy listening in a folder of its own: what it was asked to do.
    fn listening(name: &str) -> (std::path::PathBuf, Receiver<&'static str>) {
        let folder = std::env::temp_dir().join(format!("{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder).unwrap();
        let (shown, heard) = channel();
        let quit = shown.clone();
        let show = move || shown.send("show").unwrap();
        listen_in(&folder, show, move || quit.send("quit").unwrap()).unwrap();
        (folder, heard)
    }

    /// Opened by hand while the copy started at login still starts: that one has the lock, and listens a little later.
    #[test]
    fn a_copy_still_starting_is_waited_for() {
        let (folder, heard) = listening("relaunch-early");
        let port = folder.join(PORT_FILE);
        let current = std::fs::read(&port).unwrap();
        // The port the last run left: nobody is there any more
        let gone = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let old = gone.local_addr().unwrap().port().to_string();
        drop(gone);
        std::fs::write(&port, old).unwrap();
        let starting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            std::fs::write(port, current).unwrap();
        });
        assert_eq!(wake(&folder), Ok(()));
        assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok("show"));
        starting.join().unwrap();
        let _ = std::fs::remove_dir_all(folder);
    }

    /// What the copy answers someone who says `words`.
    fn answer(folder: &Path, words: &[u8]) -> Vec<u8> {
        let mut caller = running_copy(folder).unwrap();
        // First: macOS refuses it once the copy has hung up
        caller.set_read_timeout(Some(HEARING * 2)).unwrap();
        caller.write_all(words).unwrap();
        caller.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        let _ = caller.read_to_end(&mut answer);
        answer
    }

    #[test]
    fn only_someone_with_the_key_makes_it_quit() {
        let (folder, heard) = listening("relaunch-key");
        let wrong = [QUIT, uuid::Uuid::new_v4().simple().to_string().as_bytes()].concat();
        for words in [b"quit".as_slice(), QUIT, &wrong] {
            assert_eq!(answer(&folder, words), b"", "agreed to {words:?}");
        }
        assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(ask_to_quit(&folder), Ok(()));
        assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok("quit"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key = std::fs::metadata(folder.join(KEY_FILE)).unwrap();
            assert_eq!(
                key.permissions().mode() & 0o077,
                0,
                "others can read the key"
            );
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_caller_saying_nothing_doesnt_hold_up_the_next() {
        let (folder, heard) = listening("relaunch-quiet");
        let _quiet = running_copy(&folder).unwrap();
        // Nor one saying a byte at a time: `HEARING` is for all it says.
        let mut slow = running_copy(&folder).unwrap();
        let dripping = std::thread::spawn(move || {
            for _ in 0..8 {
                let _ = slow.write_all(b"q");
                std::thread::sleep(HEARING / 2);
            }
        });
        let start = Instant::now();
        running_copy(&folder).unwrap().write_all(SHOW).unwrap();
        assert_eq!(heard.recv_timeout(HEARING * 4), Ok("show"));
        assert!(start.elapsed() < HEARING * 3, "held up by a slow caller");
        dripping.join().unwrap();
        let _ = std::fs::remove_dir_all(folder);
    }

    /// A program started while the lock is held never keeps it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_started_while_the_lock_is_held_never_keeps_it() {
        let name = format!("sidelight-test-lock-{}", std::process::id());
        let lock = super::only_copy(&name).unwrap().expect("the lock is free");
        assert!(
            super::only_copy(&name).unwrap().is_none(),
            "the lock is held"
        );
        let mut program = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        drop(lock);
        let again = super::only_copy(&name).unwrap();
        let _ = program.kill();
        let _ = program.wait();
        assert!(again.is_some(), "the program started kept the lock");
    }
}
