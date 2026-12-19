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

/// What the single-instance lock is held on: Sidelight's name on Windows and Linux; on the Mac a file in the data
/// folder, so a test copy with a data folder of its own can run beside the real one.
pub(crate) fn lock_name() -> String {
    if cfg!(target_os = "macos") {
        let lock = crate::defaults::get_data_path().join("single-instance.lock");
        lock.to_string_lossy().into_owned()
    } else {
        crate::APP_NAME.to_string()
    }
}

/// Asks the copy already running to show its window.
pub(crate) fn wake_running_copy() -> Result<(), String> {
    running_copy(&crate::defaults::get_data_path())?
        .write_all(SHOW)
        .map_err(|e| format!("send signal: {e}"))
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

    /// What the copy answers someone who says `words`.
    fn answer(folder: &Path, words: &[u8]) -> Vec<u8> {
        let mut caller = running_copy(folder).unwrap();
        caller.write_all(words).unwrap();
        caller.shutdown(Shutdown::Write).unwrap();
        caller.set_read_timeout(Some(HEARING * 2)).unwrap();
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
}
