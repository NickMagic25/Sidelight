//! The AppImage's own update steps: the download checked, swapped in by one rename, and started once this one ends.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::{NEW, UpdateError};

/// ELF's numbers for the processors built for.
const X86_64: u16 = 62;
const AARCH64: u16 = 183;

/// Refuses a download that isn't a type 2 AppImage for this processor: the wrong file under the right name.
pub fn check(download: &Path) -> Result<(), UpdateError> {
    let mut start = [0u8; 64];
    File::open(download)
        .and_then(|mut file| file.read_exact(&mut start))
        .map_err(|_| refused("too short to be a program"))?;
    let half = |at: usize| u16::from_le_bytes([start[at], start[at + 1]]);
    let this_processor = match std::env::consts::ARCH {
        "x86_64" => Some(X86_64),
        "aarch64" => Some(AARCH64),
        _ => None,
    };
    // ELF class 2 is 64-bit, data 1 little-endian; type 2 is a program, 3 a position-independent one.
    let tests = [
        (
            start.starts_with(b"\x7fELF") && start[4] == 2 && start[5] == 1,
            "no 64-bit little-endian ELF header",
        ),
        (&start[8..11] == b"AI\x02", "no AppImage type 2 mark"),
        (
            matches!(half(16), 2 | 3),
            "neither kind of runnable program",
        ),
        (
            this_processor.is_none_or(|wanted| wanted == half(18)),
            "built for a different processor",
        ),
    ];
    match tests.into_iter().find(|(passed, _)| !passed) {
        Some((_, why)) => Err(refused(why)),
        None => Ok(()),
    }
}

fn refused(why: &str) -> UpdateError {
    UpdateError::NotSidelight(why.to_owned())
}

/// Writes `download` in over `appimage` by a rename from beside it, so the path never holds half a file. On failure
/// the copy beside it goes, as one left on a full disk would keep it full.
pub fn put_in_place(download: &Path, appimage: &Path) -> Result<(), UpdateError> {
    let incoming = beside(appimage, NEW);
    let size = fs::metadata(download).map_or(0, |m| m.len());
    super::fits(appimage.parent().unwrap_or(Path::new("/")), size)?;
    let done = write_out(download, &incoming).and_then(|()| fs::rename(&incoming, appimage));
    done.map_err(|e| {
        fs::remove_file(&incoming).ok();
        UpdateError::Replacing(e.to_string())
    })
}

/// `from` copied to a fresh, runnable `to`, synced so a power cut after the rename can't leave an empty AppImage.
fn write_out(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::remove_file(to).ok();
    let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
    std::io::copy(&mut File::open(from)?, &mut out)?;
    out.set_permissions(fs::Permissions::from_mode(0o755))?;
    out.sync_all()
}

/// `<appimage>.<ending>`, beside it.
fn beside(appimage: &Path, ending: &str) -> PathBuf {
    let mut name = appimage.as_os_str().to_owned();
    name.push(format!(".{ending}"));
    name.into()
}

/// Sidelight's ID, as its menu entry has it.
const APP_ID: &str = "io.github.second-light.Sidelight";

/// Starts `appimage` after this process (`pid`) has ended, from a shell in a systemd unit of its own where it can be, or
/// the shell could end with this process's.
pub fn open_once_gone(pid: u32, appimage: &Path) -> std::io::Result<()> {
    let mut waiter = super::once_gone(pid);
    waiter.arg(appimage);
    if crate::start_in_own_unit(APP_ID, &waiter).is_none() {
        waiter.spawn()?;
    }
    Ok(())
}
