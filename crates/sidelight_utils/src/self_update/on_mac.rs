//! The Mac's update: the app from the release's disk image, checked to be Sidelight from the same developer and
//! accepted by Gatekeeper, swapped in where this app is, and opened again once this one has quit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use super::UpdateError;

/// The new app copied out of `dmg`, beside `app` (or into `work` if `app`'s folder needs a password), and checked:
/// signed whole by the same team as `app`, accepted by Gatekeeper, the same app and the version offered.
pub fn checked_copy(
    dmg: &Path,
    work: &Path,
    app: &Path,
    version: &str,
) -> Result<PathBuf, UpdateError> {
    let place = app.to_string_lossy();
    if place.contains("/AppTranslocation/") || place.starts_with("/Volumes/") && read_only(app) {
        return Err(UpdateError::MoveFirst);
    }
    let folder = app.parent().ok_or(UpdateError::MoveFirst)?;
    let new = match writable(folder) {
        true => folder.join(".Sidelight-update.app"),
        false => work.join("Sidelight.app"),
    };
    let _ = fs::remove_dir_all(&new);
    let mount = work.join("mount");
    fs::create_dir_all(&mount).map_err(|e| UpdateError::Saving(e.to_string()))?;
    run(Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-quiet",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(dmg))
    .map_err(UpdateError::NotSidelight)?;
    let copied = run(Command::new("/usr/bin/ditto")
        .arg(mount.join("Sidelight.app"))
        .arg(&new));
    let _ = run(Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(&mount));
    let checked = copied
        .map_err(UpdateError::Saving)
        .and_then(|()| check(&new, app, version));
    if checked.is_err() {
        let _ = fs::remove_dir_all(&new);
    }
    checked.map(|()| new)
}

fn check(new: &Path, app: &Path, version: &str) -> Result<(), UpdateError> {
    let failed = UpdateError::NotSidelight;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(new))
    .map_err(|why| failed(format!("signature: {why}")))?;
    match (team(app), team(new)) {
        (Some(ours), Some(theirs)) if ours == theirs => {}
        (None, _) => return Err(failed("this copy has no team".into())),
        _ => return Err(failed("another team".into())),
    }
    run(Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "exec"])
        .arg(new))
    .map_err(|why| failed(format!("Gatekeeper: {why}")))?;
    let ours = read(app, "CFBundleIdentifier");
    if ours.is_none() || ours != read(new, "CFBundleIdentifier") {
        return Err(failed("another app".into()));
    }
    if read(new, "CFBundleShortVersionString").as_deref() != Some(version) {
        return Err(failed("another version".into()));
    }
    // Sidelight 1.0.0's download lacked it, and macOS won't open such an app.
    match runnable(new) {
        true => Ok(()),
        false => Err(failed("its program can't be run".into())),
    }
}

/// The app's own program, as its Info.plist names it, is marked as one that can be run.
pub fn runnable(app: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    read(app, "CFBundleExecutable").is_some_and(|name| {
        fs::metadata(app.join("Contents/MacOS").join(name))
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    })
}

/// Swaps `new` in for `app`: `app` renamed out of the way, `new` into its place, and the old one removed; if the
/// second step fails, `app` goes back, and what it left goes. A folder this user can't change: the same, as root.
pub fn put_in_place(new: &Path, app: &Path, asking: &str) -> Result<(), UpdateError> {
    put_in_place_by(new, app, asking, |from, to| fs::rename(from, to))
}

pub(super) fn put_in_place_by(
    new: &Path,
    app: &Path,
    asking: &str,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), UpdateError> {
    let folder = app.parent().ok_or(UpdateError::MoveFirst)?;
    let old = folder.join(format!(".Sidelight-old-{}.app", std::process::id()));
    if new.parent() != Some(folder) {
        ADMIN_SWAP.store(true, Ordering::SeqCst);
        let swapped = as_admin(new, app, &old, asking);
        ADMIN_SWAP.store(false, Ordering::SeqCst);
        return swapped;
    }
    let swapped = {
        let _swapping = super::swapping();
        rename(app, &old).and_then(|()| {
            rename(new, app).inspect_err(|_| {
                let _ = rename(&old, app);
            })
        })
    };
    if let Err(e) = swapped {
        tidy_beside(app);
        return Err(UpdateError::Replacing(e.to_string()));
    }
    // This copy keeps running from the removed files until it quits.
    if let Err(e) = fs::remove_dir_all(&old) {
        log::warn!("The old app wasn't removed: {e}");
    }
    Ok(())
}

/// Set while the swap runs as root: no tidy then, as its copies aren't ours to judge.
pub(super) static ADMIN_SWAP: AtomicBool = AtomicBool::new(false);

/// `AS_ADMIN` run as root through macOS's own password box, with its arguments and then the box's words. They're
/// passed as arguments, never put into the script.
pub(super) const ASK_AS_ADMIN: [&str; 3] = [
    "on run argv",
    "do shell script \"/bin/sh -c \" & quoted form of (item 1 of argv) & \" sh \" & quoted form of (item 2 of argv) & \" \" & quoted form of (item 3 of argv) & \" \" & quoted form of (item 4 of argv) & \" \" & quoted form of (item 5 of argv) with administrator privileges with prompt (item 6 of argv)",
    "end run",
];

fn as_admin(new: &Path, app: &Path, old: &Path, asking: &str) -> Result<(), UpdateError> {
    let (Some(id), Some(team)) = (read(app, "CFBundleIdentifier"), team(app)) else {
        return Err(UpdateError::NotSidelight("this copy has no team".into()));
    };
    let made_by = format!(
        "=identifier \"{id}\" and anchor apple generic and certificate leaf[subject.OU] = \"{team}\""
    );
    let mut osascript = Command::new("/usr/bin/osascript");
    for line in ASK_AS_ADMIN {
        osascript.args(["-e", line]);
    }
    let output = osascript
        .arg(AS_ADMIN)
        .arg(app)
        .arg(old)
        .arg(new)
        .arg(made_by)
        .arg(asking)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| UpdateError::Replacing(e.to_string()))?;
    let said = String::from_utf8_lossy(&output.stderr);
    match output.status.success() {
        true => Ok(()),
        false if said.contains("-128") => Err(UpdateError::NotAllowed), // the password box's Cancel
        false => Err(UpdateError::Replacing(said.trim().to_string())),
    }
}

/// The same swap as root (`$1` app, `$2` old copy, `$3` new), from a copy beside `$1`, root's alone, that codesign
/// finds whole and made by `$4`.
pub(super) const AS_ADMIN: &str = r#"new="${1%/*}/.Sidelight-update.app"
rm -rf "$new" "$2" || exit 1
if ! { /usr/bin/ditto "$3" "$new" && chown -R root:wheel "$new" && /usr/bin/codesign --verify --deep --strict -R "$4" "$new"; }; then rm -rf "$new"; exit 1; fi
mv "$1" "$2" || { rm -rf "$new"; exit 1; }
if mv "$new" "$1"; then rm -rf "$2"; exit 0; fi
mv "$2" "$1" && rm -rf "$new"; exit 1"#;

/// Each `.Sidelight-*.app` beside `app` removed, only while `app` is whole: else the working copy is among them.
pub(super) fn tidy_beside(app: &Path) {
    match runnable(app) {
        true => super::tidy(&super::ThisCopy {
            kind: super::Kind::Mac,
            place: app.to_path_buf(),
        }),
        false => log::warn!("No whole app in place: the copies beside it are kept"),
    }
}

/// Opens `app` once the process `pid` (this one) has gone, from a shell of its own, so the new copy finds no other
/// running and its own changes don't matter. A test copy's own settings folder goes with it.
pub fn open_once_gone(pid: u32, app: &Path) -> std::io::Result<()> {
    let wait = r#"i=0; while kill -0 "$1" 2>/dev/null && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done; shift; exec /usr/bin/open "$@""#;
    let mut open = Command::new("/bin/sh");
    open.args(["-c", wait, "sh", &pid.to_string()]);
    if let Some(folder) = std::env::var_os("XDG_CONFIG_HOME") {
        let mut env = std::ffi::OsString::from("--env=XDG_CONFIG_HOME=");
        env.push(folder);
        open.arg(env);
    }
    open.arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// The program's answer, or why it failed (its last line of error).
fn run(command: &mut Command) -> Result<(), String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    match output.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or("failed")
            .to_string()),
    }
}

/// The team an app is signed by, as codesign reports it; none for an app signed without one.
fn team(app: &Path) -> Option<String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=2"])
        .arg(app)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let said = String::from_utf8_lossy(&output.stderr);
    let team = said
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))?;
    (team != "not set" && !team.is_empty()).then(|| team.to_string())
}

/// One text from the app's Info.plist.
fn read(app: &Path, key: &str) -> Option<String> {
    let plist = plist::Value::from_file(app.join("Contents/Info.plist")).ok()?;
    Some(plist.as_dictionary()?.get(key)?.as_string()?.to_string())
}

/// Whether this user can make files in `folder`.
fn writable(folder: &Path) -> bool {
    let probe = folder.join(format!(".sidelight-probe-{}", std::process::id()));
    let made = fs::File::create_new(&probe).is_ok();
    let _ = fs::remove_file(&probe);
    made
}

fn read_only(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.permissions().readonly())
        || !writable(path.parent().unwrap_or(path))
}
