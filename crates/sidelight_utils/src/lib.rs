//! The signing tools: reading an app, changing and signing it, and putting it on a phone, an iPad or this Mac.

pub mod app_sources;
pub mod apple_tv;
mod battery;
mod blocked;
mod bundle;
mod cgbi;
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
pub use package::{Package, app_info_plist};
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
