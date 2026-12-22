//! The files a signing reads and changes: Mach-O programs, the signing identity and provisioning profiles.

mod certificate;
mod macho;
mod provision;
pub mod revocation;
mod saved_file;

#[cfg(any(test, feature = "test-helpers"))]
pub use certificate::test_p12;
pub use certificate::{
    AtTheLimit, CertKind, CertSummary, CertificateIdentity, P12, read_p12, summary, write_private,
};
pub use macho::{MachO, MachOExt};
pub use provision::MobileProvision;
#[cfg(any(test, feature = "test-helpers"))]
pub use provision::test_profile;
#[cfg(any(test, feature = "test-helpers"))]
pub use saved_file::caught_halfway;
pub use saved_file::{Saved, read_or_set_aside, read_saved, read_whole, replace_file};
