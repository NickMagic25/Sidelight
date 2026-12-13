//! The files a signing reads and changes: Mach-O programs, the signing identity and provisioning profiles.

mod certificate;
mod macho;
mod provision;

pub use certificate::{AtTheLimit, CertificateIdentity};
pub use macho::{MachO, MachOExt};
pub use provision::MobileProvision;
#[cfg(any(test, feature = "test-helpers"))]
pub use provision::test_profile;
