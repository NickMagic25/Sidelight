mod channel;
mod deliver;
mod execute;
mod probe;
mod proof;
mod simulation;
mod state;
mod tailnet;

use rand::{Rng, rngs::OsRng};
use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

type Result<T> = std::result::Result<T, &'static str>;

const HELP: &str = "sidelight-enroll simulate
  Offline rehearsal. Uses temporary files and simulated devices only.

With explicit device-owner approval, in a private terminal:
  receive STATE SERVER   Linux: wait up to three minutes for one Mac
  bridge SOCKET SERVER   Mac: connect one trusted USB iPad through SSH
  link STATE             Linux: sign in a dedicated Sidelight Tailscale node
  probe STATE            Linux: check the enrolled iPad without installing apps

For the server's worker, with no terminal:
  execute STATE REQUEST IPA RESULT
                         Linux: install, update or refresh one app
  The desktop app keeps working by itself or beside a server. Let only one of
  them refresh a given install automatically.

STATE is a dedicated mode-0700 directory. SERVER is the verified SSH host name.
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
                "Simulation passed: two relay streams, private record reload, identity checks. No real iPad or tailnet tested."
            );
        }
        [cmd, dir, name] if cmd == "receive" && name_ok(name) => {
            server_terminal()?;
            let dir = Path::new(dir);
            state::vacant(dir)?;
            // In the container the API may relay this single consent session.
            // The pairing record stays on the worker's private volume.
            let path = match std::env::var_os("SIDELIGHT_ENROLL_SOCKET_PATH") {
                Some(path) if Path::new(&path).is_absolute() => std::path::PathBuf::from(path),
                Some(_) => return Err("enrollment socket path must be absolute"),
                None => dir.join("enroll.sock"),
            };
            let listener = channel::Listener::bind(&path)?;
            let code = format!("{:08}", OsRng.gen_range(0..100_000_000u32));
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
                "Trusting {name} can grant access beyond app renewal. Connect only the chosen iPad. Ctrl-C cancels."
            );
            let code = dialoguer::Password::new()
                .with_prompt("Enter the code from the verified server to proceed")
                .interact()
                .map_err(|_| "cancelled")?;
            if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
                return Err("expected eight digits");
            }
            channel::bridge(Path::new(path), name, &code, async || {
                let ipad = sidelight_utils::enrollment::usb_ipad()
                    .await
                    .map_err(|e| e.0)?;
                let id = ipad.udid();
                if !state::valid_device(id) {
                    return Err("invalid iPad identity");
                }
                eprintln!(
                    "Selected USB iPad ending in {}. Approve only on this device.",
                    &id[id.len() - 4..]
                );
                Ok(ipad)
            })
            .await?;
            println!("Server confirmed enrollment. Close the SSH forward.");
        }
        [cmd, dir] if cmd == "link" => {
            server_terminal()?;
            limited(180, tailnet::link(Path::new(dir))).await?;
        }
        [cmd, dir] if cmd == "probe" => {
            server_terminal()?;
            let dir = Path::new(dir);
            let (id, pairing) = state::load(dir)?;
            let address = dialoguer::Password::new()
                .with_prompt("Enrolled iPad's Tailscale address")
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
        _ => return Err(HELP),
    }
    Ok(())
}
