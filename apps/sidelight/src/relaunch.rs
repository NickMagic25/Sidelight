//! One Sidelight at a time. The copy running listens on a port of this computer's own (written to `relaunch.port`
//! in the data folder); a second start finds it there, asks it to show its window, and quits. The Windows installer
//! asks it the same way to quit before replacing it (`--quit-running`).
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

const SHOW: &[u8] = b"show";
const QUIT: &[u8] = b"quit";
/// The answer to `quit`. Copies before 1.2.0 give none.
const QUITTING: &[u8] = b"ok";
const PORT_FILE: &str = "relaunch.port";

fn port_file() -> PathBuf {
    crate::defaults::get_data_path().join(PORT_FILE)
}

/// Connects to the copy running, at the port it wrote in `port_file`.
fn running_copy(port_file: PathBuf) -> Result<TcpStream, String> {
    let port = std::fs::read_to_string(port_file).map_err(|e| format!("read port: {e}"))?;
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
    running_copy(port_file())?
        .write_all(SHOW)
        .map_err(|e| format!("send signal: {e}"))
}

/// Asks the copy running to quit once nothing is being sent to a device; Ok when it agreed. Makes no data folder:
/// the installer runs this as administrator.
pub(crate) fn ask_running_copy_to_quit() -> Result<(), String> {
    let folder = crate::defaults::data_base().join(crate::defaults::DATA_FOLDER);
    let mut running = running_copy(folder.join(PORT_FILE))?;
    running
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("set timeout: {e}"))?;
    running
        .write_all(QUIT)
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

/// Listens for later starts on its own thread: `show` for each, `quit` when the installer asks.
pub(crate) fn listen(
    show: impl Fn() + Send + 'static,
    quit: impl Fn() + Send + 'static,
) -> Result<(), String> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("bind listener: {e}"))?;
    let address = listener
        .local_addr()
        .map_err(|e| format!("resolve listener addr: {e}"))?;
    std::fs::write(port_file(), address.port().to_string())
        .map_err(|e| format!("write port: {e}"))?;
    std::thread::spawn(move || {
        for caller in listener.incoming() {
            let mut caller = match caller {
                Ok(caller) => caller,
                Err(e) => {
                    log::warn!("Relaunch listener stopped: {e}");
                    return;
                }
            };
            let mut said = [0; 16];
            match caller.read(&mut said) {
                Ok(n) if said[..n].starts_with(SHOW) && n > 0 => show(),
                Ok(n) if said[..n].starts_with(QUIT) && n > 0 => {
                    let _ = caller.write_all(QUITTING);
                    quit();
                }
                Ok(_) => {}
                Err(e) => log::warn!("Failed to read relaunch signal: {e}"),
            }
        }
    });
    Ok(())
}
