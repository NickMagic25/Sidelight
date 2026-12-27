mod account;
mod assets;
mod channel;
mod control;
mod deliver;
mod execute;
mod inventory;
mod probe;
mod proof;
mod setup;
mod simulation;
mod state;
mod tailnet;
mod tv;
mod web_tv;

use rand::{Rng, rngs::OsRng};
use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

type Result<T> = std::result::Result<T, &'static str>;

const HELP: &str = "sidelight-enroll simulate
  Offline rehearsal. Uses temporary files and simulated devices only.

With explicit device-owner approval, in a private terminal:
  receive STATE SERVER   Linux: wait up to three minutes for one Mac
  bridge SOCKET SERVER   Mac: connect one trusted USB iPhone or iPad through SSH
  pair-tv TV.sltv        Mac or Linux: create a new server pairing on the TV's LAN
  link STATE             Linux: sign in a dedicated Sidelight Tailscale node
  probe STATE            Linux: check the enrolled device without installing apps

For the server's worker, with no terminal:
  execute STATE REQUEST IPA RESULT
                         Linux: install, update or refresh one app
  control                Linux: one Apple account request, JSON lines on stdin
  asset FOLDER           Linux: check and prepare one uploaded signing file
  inventory STATE        Linux: list the device's apps and profiles as JSON
  import-tv STATE        Read one private .sltv file on stdin (up to 16384 bytes)
  web-tv STATE           Linux: pair an Apple TV on the server's LAN through web setup
  setup STATE            Linux: one setup step from the web page, if allowed
  The desktop app keeps working by itself or beside a server. Let only one of
  them refresh a given install automatically.

Apple TV setup:
  1. On the TV open Settings > Remotes and Devices > Remote App and Devices.
  2. On a Mac or Linux computer on the same network run
     sidelight-cli apple-tv pair --for-server TV.sltv (or use pair-tv above).
     Select the TV and enter its six-digit code. Desktop pairings stay separate.
  3. Upload TV.sltv to that TV in your server's signed-in HTTPS page. Delete
     the local file after confirmation. It grants access to the TV.
  4. Connect to Tailscale with the same account on the TV and server, then
     check the connection. If the pairing is revoked, stop managing its apps
     in the old entry and pair again in a new one.

STATE is one device's mode-0700 directory. Set SIDELIGHT_DEVICE_PLATFORM=tvos
for import-tv and all server commands for a TV. The default is ios (iPhone
or iPad). SERVER is the verified SSH host name.
Press Ctrl-C to cancel. See docs/server-enrollment.md before live use.";

fn scratch() -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .prefix("sl-")
        .tempdir()
        .map_err(|_| "could not create a private trial directory")
}

fn interactive() -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err("live commands require a private terminal");
    }
    Ok(())
}

fn server_terminal() -> Result<()> {
    interactive()?;
    if !cfg!(target_os = "linux") {
        return Err("run the server side in the isolated Linux environment");
    }
    Ok(())
}

/// The process's output for a JSON answer alone: whatever else is printed from here on is dropped.
fn answers_only() -> Result<std::fs::File> {
    use std::os::fd::{AsFd, AsRawFd};
    const FAILED: &str = "cannot open the answer's output";
    let answers = std::io::stdout().as_fd().try_clone_to_owned();
    let nowhere = std::fs::File::options().write(true).open("/dev/null");
    let nowhere = nowhere.map_err(|_| FAILED)?;
    // SAFETY: both descriptors are open, and Rust's stdout goes on using the number 1.
    if unsafe { libc::dup2(nowhere.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
        return Err(FAILED);
    }
    Ok(answers.map_err(|_| FAILED)?.into())
}

/// Where the receiver listens: beside the pairing record, or where the server's API can reach it.
fn receiver_socket(dir: &Path, set: Option<String>) -> Result<std::path::PathBuf> {
    match set.map(std::path::PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path),
        Some(_) => Err("enrollment socket path must be absolute"),
        None => Ok(dir.join("enroll.sock")),
    }
}

// Server-side terminal commands run outside the API's worker semaphore.
// Coordinate with removal and recheck the slot after taking the lock.
fn terminal_lock(dir: &Path) -> Result<std::fs::File> {
    state::directory(dir)?;
    let lock = execute::lock(dir).map_err(|_| "cannot lock the device for setup")?;
    state::directory(dir)?;
    Ok(lock)
}

fn one_time_code() -> String {
    format!("{:08}", OsRng.gen_range(0..100_000_000u32))
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
}

async fn limited<T>(seconds: u64, work: impl Future<Output = Result<T>>) -> Result<T> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = signal(SignalKind::hangup()).map_err(|_| "cannot handle hangup")?;
    let mut terminate = signal(SignalKind::terminate()).map_err(|_| "cannot handle termination")?;
    tokio::select! {
        biased;
        _ = hangup.recv() => Err("terminal disconnected"),
        _ = terminate.recv() => Err("terminated"),
        _ = tokio::signal::ctrl_c() => Err("cancelled"),
        result = tokio::time::timeout(Duration::from_secs(seconds), work) =>
            result.map_err(|_| "time limit expired")?,
    }
}

pub async fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "--help" || cmd == "-h" => println!("{HELP}"),
        [cmd] if cmd == "simulate" => {
            limited(10, simulation::run()).await?;
            println!(
                "Simulation passed: two relay streams, private record reload, identity checks. No real device or tailnet tested."
            );
        }
        [cmd, dir, name] if cmd == "receive" && name_ok(name) => {
            server_terminal()?;
            state::usb_only()?;
            let dir = Path::new(dir);
            let _lock = terminal_lock(dir)?;
            state::vacant(dir)?;
            // In the container the API may relay this single consent session.
            // The pairing record stays on the worker's private volume.
            let path = receiver_socket(dir, std::env::var("SIDELIGHT_ENROLL_SOCKET_PATH").ok())?;
            let listener = channel::Listener::bind(&path)?;
            let code = one_time_code();
            eprintln!(
                "Server {name}. One-time code {code}. Expires in 180 seconds. Ctrl-C cancels."
            );
            limited(
                channel::SESSION_SECONDS,
                channel::receive(listener, dir, name, &code, channel::Linux),
            )
            .await?;
            println!("Pairing saved. Independent access still needs a separate probe.");
        }
        [cmd, path, name] if cmd == "bridge" && name_ok(name) => {
            interactive()?;
            if !cfg!(target_os = "macos") {
                return Err("the USB bridge must run on the Mac");
            }
            if std::env::var_os("USBMUXD_SOCKET_ADDRESS").is_some() {
                return Err("the bridge requires the local Mac device service");
            }
            eprintln!(
                "Trusting {name} can grant access beyond app renewal. Connect only the chosen iPhone or iPad. Ctrl-C cancels."
            );
            let code = dialoguer::Password::new()
                .with_prompt("Enter the code from the verified server to proceed")
                .interact()
                .map_err(|_| "cancelled")?;
            if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
                return Err("expected eight digits");
            }
            channel::bridge(Path::new(path), name, &code, async || {
                let device = sidelight_utils::enrollment::usb_ios_device()
                    .await
                    .map_err(|e| e.0)?;
                let id = device.udid();
                if !state::valid_device(id) {
                    return Err("invalid device identity");
                }
                eprintln!(
                    "Selected USB {} ending in {}. Approve only on this device.",
                    device.class(),
                    &id[id.len() - 4..]
                );
                Ok(device)
            })
            .await?;
            println!("Server confirmed enrollment. Close the SSH forward.");
        }
        [cmd, path] if cmd == "pair-tv" => {
            interactive()?;
            limited(180, tv::pair(Path::new(path))).await?;
        }
        [cmd, dir] if cmd == "import-tv" => {
            tv::import(Path::new(dir), std::io::stdin().lock(), answers_only()?)?;
        }
        [cmd, dir] if cmd == "web-tv" => {
            web_tv::run(Path::new(dir), answers_only()?).await?;
        }
        [cmd, dir] if cmd == "link" => {
            server_terminal()?;
            let _lock = terminal_lock(Path::new(dir))?;
            limited(
                180,
                tailnet::link(Path::new(dir), |url| {
                    eprintln!("Sign in privately as the device owner: {url}");
                    Ok(())
                }),
            )
            .await?;
        }
        [cmd, dir] if cmd == "probe" => {
            server_terminal()?;
            let dir = Path::new(dir);
            let _lock = terminal_lock(dir)?;
            let (id, pairing) = state::load(dir)?;
            let address = dialoguer::Password::new()
                .with_prompt("Enrolled device's Tailscale address")
                .interact()
                .map_err(|_| "cancelled")?
                .parse()
                .map_err(|_| "expected an IP address")?;
            limited(120, probe::check(dir, address, &id, pairing)).await?;
        }
        [cmd, dir, request, ipa, result] if cmd == "execute" => {
            if !cfg!(target_os = "linux") {
                return Err("run the server side in the isolated Linux environment");
            }
            execute::run(
                Path::new(dir),
                Path::new(request),
                Path::new(ipa),
                Path::new(result),
            )
            .await?;
        }
        [cmd] if cmd == "control" => {
            if !cfg!(target_os = "linux") {
                return Err("run the server side in the isolated Linux environment");
            }
            control::run(answers_only()?).await?;
        }
        [cmd, folder] if cmd == "asset" => {
            if !cfg!(target_os = "linux") {
                return Err("run the server side in the isolated Linux environment");
            }
            assets::run(Path::new(folder), answers_only()?).await?;
        }
        [cmd, dir] if cmd == "inventory" => {
            if !cfg!(target_os = "linux") {
                return Err("run the server side in the isolated Linux environment");
            }
            inventory::run(Path::new(dir), answers_only()?).await?;
        }
        [cmd, dir] if cmd == "setup" => {
            if !cfg!(target_os = "linux") {
                return Err("run the server side in the isolated Linux environment");
            }
            setup::run(Path::new(dir), answers_only()?).await?;
        }
        _ => return Err(HELP),
    }
    Ok(())
}
