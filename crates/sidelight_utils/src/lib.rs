//! The signing tools: reading an app, changing and signing it, and putting it on a phone, an iPad or this Mac.

pub mod addons;
pub mod app_sources;
pub mod apple_tv;
mod battery;
mod blocked;
mod bundle;
mod cgbi;
pub mod contents;
mod device;
pub mod device_service_setup;
mod device_watch;
pub mod github_releases;
pub mod link;
pub mod log_mask;
mod options;
pub mod own_certificate;
mod package;
pub mod remote;
pub mod self_update;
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
pub use device::{Device, get_device_for_id, install_app_mac};
pub use device_watch::{
    DeviceEvent, choice_after_leaving, choose_again, follow_devices, left_out, on_cable,
};
pub use options::{
    SignerApp, SignerAppReal, SignerEmbedding, SignerFeatures, SignerInstallMode, SignerMode,
    SignerOptions,
};
pub use package::{Package, app_info_plist, folder_bytes};
pub use signer::Signer;
pub use stage::{Stage, free_space, free_space_at, remove_left_stages};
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

/// Copies the folder `src` to `dst`, everything inside it included, in the order each folder lists. Links are
/// made again as links to the same place (on Windows, where that needs special rights, they are left out).
pub async fn copy_dir_recursively(src: &Path, dst: &Path) -> Result<(), Error> {
    tokio::fs::create_dir_all(dst).await?;
    let mut listing = tokio::fs::read_dir(src).await?;
    while let Some(entry) = listing.next_entry().await? {
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let kind = entry.file_type().await?;
        if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(tokio::fs::read_link(&from).await?, &to)?;
        } else if kind.is_dir() {
            Box::pin(copy_dir_recursively(&from, &to)).await?;
        } else if kind.is_file() {
            tokio::fs::copy(&from, &to).await?;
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
#[cfg(target_os = "linux")]
pub fn start_apart(
    programs: impl IntoIterator<Item = std::process::Command>,
) -> std::io::Result<()> {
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
                let _ = std::thread::Builder::new().spawn(move || match started.wait() {
                    Ok(ended) if !ended.success() => {
                        log::warn!(
                            "{name}, started to open a page or a program, ended with {ended}"
                        )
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
        super::start_apart([missing, program]).unwrap();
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
