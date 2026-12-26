//! The signing tools: reading an app, changing and signing it, and putting it on a phone, an iPad or this Mac.

pub mod addons;
pub mod app_sources;
pub mod apple_tv;
mod blocked;
mod bundle;
mod cgbi;
pub mod contents;
mod device;
pub mod device_service_setup;
mod device_watch;
pub mod enrollment;
pub mod github_releases;
mod in_use;
pub mod installs;
pub mod link;
pub mod log_mask;
mod options;
pub mod own_certificate;
mod package;
mod program_name;
pub mod remote;
mod saving;
pub mod self_update;
pub mod server_archive;
mod signer;
mod stage;
#[cfg(test)]
mod test_web;
pub mod trust;
mod tweak;
mod update;
pub mod wifi;

pub use blocked::signing_blocked;
pub use bundle::{Bundle, BundleType};
pub use device::{
    Device, InstalledCopy, device_service_left_alone, get_device_for_id, install_app_mac,
    no_real_devices, usbmuxd,
};
pub use device_watch::{
    DeviceEvent, choice_after_leaving, choose_again, follow_devices, left_out, on_cable,
    once_it_answers,
};
pub use options::{
    SignerApp, SignerAppReal, SignerEmbedding, SignerFeatures, SignerInstallMode, SignerMode,
    SignerOptions,
};
pub use package::{Package, app_info, app_info_plist, folder_bytes};
use saving::Copies;
pub use saving::{copy_file, save_file, stop_copies};
pub use signer::Signer;
pub use stage::{
    Stage, ensure_room, free_space, free_space_at, remove_left_stages, room_to_copy,
    room_to_download, work_dir,
};
pub use tweak::Tweak;

/// `Error::PackageNotAsDescribed`'s words, for the app to find.
pub const PACKAGE_NOT_AS_DESCRIBED: &str = "app file not as described";
pub use update::app_version;

use std::path::Path;

/// Everything that can go wrong in the signing tools. The messages are shown to people as they are.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An app folder (or a tweak's framework) without an Info.plist, or one naming no program that exists.
    #[error("Info.plist not found")]
    BundleInfoPlistMissing,
    /// An iPhone app couldn't be moved into place on this Mac.
    #[error("Bundle failed to rename, make sure its available: {0}")]
    BundleFailedToCopy(String),
    #[error("Invalid tweak file path")]
    TweakInvalidPath,
    #[error("Tweak extraction failed: {0}")]
    TweakExtractionFailed(String),
    #[error("Unsupported file type: {0}")]
    UnsupportedFileType(String),
    #[error("Zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    /// A disk without room for what's to be written: the bytes it would need free.
    #[error("Not enough free space on this computer: about {} is needed", size_text(*.0))]
    NoRoom(u64),
    /// The disk a file was to be saved on has no room for it: the bytes it needs.
    #[error("Not enough free space there: about {} is needed", size_text(*.0))]
    NoRoomToSave(u64),
    /// Nor beside the older file it would replace, though there is with that one gone.
    #[error("Not enough free space there beside the old file: delete that first (about {} is needed)", size_text(*.0))]
    NoRoomBesideOld(u64),
    #[error("That drive is formatted as FAT32, which can't hold files over 4 GB")]
    TooBigForDrive,
    /// An .ipa with no app in its Payload folder.
    #[error("Info.plist not found")]
    PackageInfoPlistMissing,
    /// A file bigger than its zip says, or a link leading out.
    #[error("{}", PACKAGE_NOT_AS_DESCRIBED)]
    PackageNotAsDescribed,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Plist error: {0}")]
    Plist(#[from] plist::Error),
    #[error("Core error: {0}")]
    Core(#[from] sidelight_core::Error),
    #[error("Idevice error: {0}")]
    Idevice(#[from] idevice::IdeviceError),
    #[error("Codesign error: {0}")]
    Codesign(#[from] sidelight_core::AppleCodesignError),
    #[error("Other error: {0}")]
    Other(String),
    /// A custom icon that couldn't be read.
    #[error("Image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("The phone no longer accepts this computer's pairing")]
    PairingRefused,
    /// An update-only install that would send more than allowed.
    #[error("{0} bytes would have to be sent")]
    NeedsFullInstall(u64),
}

/// A size as people read it, in the units Apple shows.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        // From where it would round to 1000 of the smaller unit.
        b if b >= 999_950_000_000 => {
            let tb = (b as f64 / 1e11).round() / 10.0;
            format!("{tb} TB")
        }
        b if b >= 999_500_000 => format!("{:.1} GB", b as f64 / 1e9),
        b => format!("{} MB", (b as f64 / 1e6).round().max(1.0) as u64),
    }
}

impl Error {
    /// A disk that filled part way through a write is told as no room, with the bytes the whole write needs.
    pub fn or_no_room(self, needed: u64) -> Self {
        use std::io::ErrorKind::StorageFull;
        match self {
            Error::Io(e) | Error::Zip(zip::result::ZipError::Io(e)) if e.kind() == StorageFull => {
                Error::NoRoom(needed)
            }
            other => other,
        }
    }
}

/// The names and numbers an app gives in its Info.plist.
pub trait PlistInfoTrait {
    /// One string from the top level of the Info.plist.
    fn info_string(&self, key: &str) -> Option<String>;

    /// The name shown under the icon: the display name, else the bundle name, else the program's name.
    fn get_name(&self) -> Option<String> {
        self.info_string("CFBundleDisplayName")
            .or_else(|| self.info_string("CFBundleName"))
            .or_else(|| self.get_executable())
    }

    fn get_executable(&self) -> Option<String> {
        self.info_string("CFBundleExecutable")
    }

    fn get_bundle_identifier(&self) -> Option<String> {
        self.info_string("CFBundleIdentifier")
    }

    fn get_bundle_name(&self) -> Option<String> {
        self.info_string("CFBundleName")
    }

    /// What Apple signs it for: Apple TV apps say so in their Info.plist (`DTPlatformName`, written by Xcode).
    fn platform(&self) -> sidelight_core::developer::Platform {
        use sidelight_core::developer::Platform;
        match self.info_string("DTPlatformName").as_deref() {
            Some("appletvos") => Platform::Tvos,
            _ => Platform::Ios,
        }
    }

    fn get_version(&self) -> Option<String> {
        self.info_string("CFBundleShortVersionString")
    }
}

impl PlistInfoTrait for plist::Dictionary {
    fn info_string(&self, key: &str) -> Option<String> {
        Some(self.get(key)?.as_string()?.to_owned())
    }
}

/// Copies the folder `src` to `dst`, everything inside it included, in the order each folder lists. Links are
/// made again as links to the same place (on Windows, where that needs special rights, they are left out).
/// Nothing is begun that doesn't all fit, and a `dst` made here goes if the copy fails or Sidelight quits.
pub async fn copy_dir_recursively(src: &Path, dst: &Path) -> Result<(), Error> {
    copy_dir_with(saving::copies(), src, dst).await
}

async fn copy_dir_with(copies: &'static Copies, src: &Path, dst: &Path) -> Result<(), Error> {
    copy_tree(copies, src, dst, None).await
}

async fn copy_tree(
    copies: &'static Copies,
    src: &Path,
    dst: &Path,
    tweak_root: Option<&Path>,
) -> Result<(), Error> {
    let _copying = copies.begin();
    let new = !dst.exists();
    tokio::fs::create_dir_all(dst).await?;
    let size = folder_bytes(src);
    let copied = match ensure_room(&[(dst, room_to_copy(src, dst, size))]) {
        Ok(()) => copy_what_is_in(copies, src, dst, tweak_root).await,
        no_room => no_room,
    };
    if new && copied.is_err() {
        let _ = tokio::fs::remove_dir_all(dst).await;
    }
    copied.map_err(|e| e.or_no_room(size))
}

async fn copy_what_is_in(
    copies: &'static Copies,
    src: &Path,
    dst: &Path,
    tweak_root: Option<&Path>,
) -> Result<(), Error> {
    tokio::fs::create_dir_all(dst).await?;
    let mut listing = tokio::fs::read_dir(src).await?;
    while let Some(entry) = listing.next_entry().await? {
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type().await?;
        if kind.is_symlink() {
            #[cfg(unix)]
            {
                let target = tokio::fs::read_link(&from).await?;
                // Jailbreak-only references outside the tweak have no
                // destination in an exported app. Leave those links out.
                if let Some(root) = tweak_root
                    && (package::link_end(root, &to, &target).is_err()
                        || target.to_str().is_none_or(|name| name.contains('\\')))
                {
                    continue;
                }
                std::os::unix::fs::symlink(target, &to)?;
            }
        } else if kind.is_dir() {
            Box::pin(copy_what_is_in(copies, &from, &to, tweak_root)).await?;
        } else if kind.is_file() {
            let copied = tokio::task::spawn_blocking(move || {
                copies.copy(&from, &to, |_| true)?;
                std::fs::set_permissions(&to, std::fs::metadata(&from)?.permissions())
            });
            copied.await.map_err(std::io::Error::other)??;
        }
    }
    Ok(())
}

/// Writes `bytes` to `path`, readable and writable only by this user (pairing files, keys).
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    Ok(sidelight_core::write_private(path, bytes)?)
}

/// Has `command` start its program holding nothing of this one's AppImage: no handles but the standard three (the
/// runtime's pipe and mount folder keep the mount, and the AppImage's file, alive after an update), and no GLib
/// settings folder in the mount, which goes when Sidelight quits.
#[cfg(target_os = "linux")]
pub fn hand_down_nothing(command: &mut std::process::Command) {
    let mount = std::env::var_os("APPDIR").filter(|mount| !mount.is_empty());
    if let (Some(mount), Some(dirs)) = (mount, std::env::var_os("GSETTINGS_SCHEMA_DIR")) {
        match outside(&dirs, std::path::Path::new(&mount)) {
            Some(dirs) => command.env("GSETTINGS_SCHEMA_DIR", dirs),
            None => command.env_remove("GSETTINGS_SCHEMA_DIR"),
        };
    }
    // SAFETY: between fork and exec only one system call is made, which is safe there; on a kernel without it (before
    // Linux 5.11) it fails and nothing changes.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, || {
            let (first, last, cloexec): (libc::c_uint, _, _) =
                (3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC);
            libc::syscall(libc::SYS_close_range, first, last, cloexec);
            Ok(())
        });
    }
}

/// The folders of the path list `dirs` that aren't in `mount`, or none.
#[cfg(target_os = "linux")]
fn outside(dirs: &std::ffi::OsStr, mount: &Path) -> Option<std::ffi::OsString> {
    let kept: Vec<_> = std::env::split_paths(dirs)
        .filter(|dir| !dir.starts_with(mount))
        .collect();
    (!kept.is_empty()).then(|| std::env::join_paths(kept).ok())?
}

/// Starts the first of `programs` that can be started, holding none of this one's handles (`hand_down_nothing`), and
/// waits on a thread of its own, logging a failed end by name alone (its arguments can hold a sign-in link).
/// `refused` hears of an end that comes at once: no browser.
#[cfg(target_os = "linux")]
pub fn start_apart(
    programs: impl IntoIterator<Item = std::process::Command>,
    refused: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    const AT_ONCE: std::time::Duration = std::time::Duration::from_secs(10);
    use std::process::Stdio;
    let mut tried = None;
    for mut program in programs {
        program
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hand_down_nothing(&mut program);
        match program.spawn() {
            Ok(mut started) => {
                let name = program.get_program().to_string_lossy().into_owned();
                let since = std::time::Instant::now();
                let _ = std::thread::Builder::new().spawn(move || match started.wait() {
                    Ok(ended) if !ended.success() => {
                        log::warn!(
                            "{name}, started to open a page or a program, ended with {ended}"
                        );
                        if since.elapsed() < AT_ONCE {
                            refused();
                        }
                    }
                    _ => {}
                });
                return Ok(());
            }
            Err(e) => tried = Some(e),
        }
    }
    Err(tried.unwrap_or_else(|| std::io::ErrorKind::NotFound.into()))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::time::{Duration, Instant};

    /// A program started apart is left to run, holding none of this one's handles.
    #[test]
    fn a_program_started_apart_is_left_running_holding_nothing() {
        let held = std::env::temp_dir().join(format!("sidelight-apart-{}", std::process::id()));
        let _ = std::fs::remove_file(&held);
        // A pipe open across exec, as an AppImage runtime's is.
        let mut ends = [0; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let pipe = std::fs::read_link(format!("/proc/self/fd/{}", ends[1])).unwrap();
        let list = format!(
            "ls -l /proc/$$/fd > {0}.part && mv {0}.part {0}; sleep 5",
            held.display()
        );
        let mut program = std::process::Command::new("/bin/sh");
        program.args(["-c", &list]);
        let missing = std::process::Command::new("/nonexistent/opener");
        let started = Instant::now();
        super::start_apart([missing, program], || {}).unwrap();
        let took = started.elapsed();
        for end in ends {
            unsafe { libc::close(end) };
        }
        let mut listing = None;
        for _ in 0..50 {
            listing = std::fs::read_to_string(&held).ok();
            if listing.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(&held);
        let listing = listing.expect("the second program ran");
        assert!(took < Duration::from_secs(2), "waited {took:?} for it");
        assert!(!listing.contains(&*pipe.to_string_lossy()), "{listing}");
    }

    #[test]
    fn an_opener_that_fails_at_once_is_told_of() {
        for (ends, told) in [("exit 3", true), ("exit 0", false)] {
            let mut opener = std::process::Command::new("/bin/sh");
            opener.args(["-c", ends]);
            let (tell, heard) = std::sync::mpsc::channel();
            super::start_apart([opener], move || tell.send(()).unwrap()).unwrap();
            let heard = heard.recv_timeout(Duration::from_secs(10)).is_ok();
            assert_eq!(heard, told, "{ends}");
        }
    }

    /// A program started from Sidelight isn't sent to read GLib's settings descriptions from the AppImage's mount.
    #[test]
    fn the_mounts_settings_folders_are_left_out() {
        use std::{ffi::OsStr, path::Path};
        let mount = Path::new("/tmp/.mount_SidelixYz");
        let out = |dirs: &str| super::outside(OsStr::new(dirs), mount);
        let carried = "/tmp/.mount_SidelixYz/usr/share/glib-2.0/schemas";
        assert_eq!(out(carried), None);
        assert_eq!(
            out(&format!("{carried}:/opt/own/schemas")),
            Some("/opt/own/schemas".into())
        );
        assert_eq!(out("/opt/a:/opt/b"), Some("/opt/a:/opt/b".into()));
        // Only folders inside the mount: one whose name merely starts the same is kept.
        assert_eq!(
            out("/tmp/.mount_SidelixYz2/schemas"),
            Some("/tmp/.mount_SidelixYz2/schemas".into())
        );
    }
}
