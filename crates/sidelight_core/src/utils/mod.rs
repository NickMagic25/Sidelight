//! The files a signing reads and changes: Mach-O programs, the signing identity and provisioning profiles.

mod certificate;
mod macho;
mod provision;
pub mod revocation;

#[cfg(any(test, feature = "test-helpers"))]
pub use certificate::test_p12;
pub use certificate::{
    AtTheLimit, CertKind, CertSummary, CertificateIdentity, P12, read_p12, summary, write_private,
};
pub use macho::{MachO, MachOExt};
pub use provision::MobileProvision;
#[cfg(any(test, feature = "test-helpers"))]
pub use provision::test_profile;
