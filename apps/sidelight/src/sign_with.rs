//! What each device signs with: its "Sign with" choice as saved in Settings' file, else the default.
use std::time::SystemTime;

use sidelight_store::AccountStore;
use sidelight_utils::Device;
use sidelight_utils::own_certificate::{self, DeviceKind, OwnCertificate, Refusal, Target};

use crate::install::SignWith;

/// The saved value for the Apple ID.
const APPLE_ID: &str = "apple-id";
const CERTIFICATE: &str = "certificate:";
/// The key for a file saved with no device chosen.
const NO_DEVICE: &str = "no-device";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Chosen {
    AppleId,
    /// By its fingerprint.
    Certificate(String),
}

/// Saves what `device` signs with.
pub(crate) fn remember(
    store: &mut AccountStore,
    device: Option<&Device>,
    chosen: &Chosen,
) -> Result<(), sidelight_core::Error> {
    let saved = match chosen {
        Chosen::AppleId => APPLE_ID.to_string(),
        Chosen::Certificate(fingerprint) => format!("{CERTIFICATE}{fingerprint}"),
    };
    store.set_sign_with_sync(key(device), Some(&saved))
}

/// The key a device's choice is saved under.
pub(crate) fn key(device: Option<&Device>) -> &str {
    device.map_or(NO_DEVICE, |d| d.udid.as_str())
}

/// What `device` signs with: its saved choice while that still exists; else the Apple ID when one is signed in; else
/// the first certificate with a profile for the device; else the Apple ID (which asks to sign in).
pub(crate) fn resolve(
    store: &AccountStore,
    certificates: &[OwnCertificate],
    device: Option<&Device>,
) -> Chosen {
    let signed_in = store.selected_account().is_some();
    match store.sign_with(key(device)) {
        Some(APPLE_ID) if signed_in => return Chosen::AppleId,
        Some(saved) => {
            let fingerprint = saved.strip_prefix(CERTIFICATE).unwrap_or_default();
            if certificates
                .iter()
                .any(|c| c.summary.fingerprint == fingerprint)
            {
                return Chosen::Certificate(fingerprint.to_string());
            }
        }
        None => {}
    }
    if signed_in {
        return Chosen::AppleId;
    }
    certificates
        .iter()
        .find(|cert| fits_device(cert, device))
        .map_or(Chosen::AppleId, |cert| {
            Chosen::Certificate(cert.summary.fingerprint.clone())
        })
}

/// Whether the certificate has a profile for the device at all, whatever the app.
fn fits_device(cert: &OwnCertificate, device: Option<&Device>) -> bool {
    let target = Target {
        device: device.map(|d| (d.udid.as_str(), DeviceKind::of(d))),
        apple_tv_app: device.is_some_and(|d| d.apple_tv),
        own_id: "",
        custom_id: None,
        export: device.is_none(),
        installed: &[],
    };
    !matches!(
        own_certificate::choose(cert, &target, SystemTime::now()),
        Err(Refusal::NoProfileFor(_) | Refusal::NotListed)
    )
}

/// What an install to `device` signs with; none when nothing can (no Apple ID signed in, no certificate fits).
pub(crate) fn sign_with(
    store: &AccountStore,
    certificates: &[OwnCertificate],
    device: Option<&Device>,
) -> Option<SignWith> {
    match resolve(store, certificates, device) {
        Chosen::AppleId => store.selected_account().cloned().map(SignWith::AppleId),
        Chosen::Certificate(fingerprint) => certificates
            .iter()
            .find(|c| c.summary.fingerprint == fingerprint)
            .cloned()
            .map(SignWith::Certificate),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::SystemTime;

    use plist::Value;
    use sidelight_core::{test_p12, test_profile};
    use sidelight_store::{AccountStore, GsaAccount};
    use sidelight_utils::Device;
    use sidelight_utils::own_certificate::{OwnCertificate, import};

    use super::*;

    const PHONE: &str = "00008030-001A2B3C4D5E802E";

    fn phone(udid: &str) -> Device {
        Device::saved("Phone", udid, false, false)
    }

    /// A certificate kept in a fresh folder, its one profile listing the phone.
    fn certificate(name: &str) -> (PathBuf, OwnCertificate) {
        let data =
            std::env::temp_dir().join(format!("sidelight-sign-with-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        let (p12, cert) = test_p12("pw");
        let profile = data.join("one.mobileprovision");
        let fields = [
            (
                "DeveloperCertificates",
                Value::Array(vec![Value::Data(cert)]),
            ),
            ("ProvisionedDevices", Value::Array(vec![PHONE.into()])),
        ];
        std::fs::write(&profile, test_profile(&fields)).unwrap();
        let kept = import(&data, &p12, "pw", &[profile], SystemTime::now()).unwrap();
        (data, kept)
    }

    fn signed_in() -> AccountStore {
        let mut store = AccountStore::default();
        let account = GsaAccount::new(
            "someone@example.com".into(),
            "Someone".into(),
            "adsid".into(),
            "token".into(),
            String::new(),
        );
        store.accounts_add_sync(account).unwrap();
        store
    }

    #[test]
    fn sign_with_saved_choice_kept() {
        let (data, cert) = certificate("kept");
        let mut store = signed_in();
        let choice = format!("certificate:{}", cert.summary.fingerprint);
        store.set_sign_with_sync(PHONE, Some(&choice)).unwrap();
        let chosen = resolve(&store, std::slice::from_ref(&cert), Some(&phone(PHONE)));
        assert_eq!(
            chosen,
            Chosen::Certificate(cert.summary.fingerprint.clone())
        );
        let _ = std::fs::remove_dir_all(data);
    }

    /// The phone page knows a phone set to a certificate from its Auto Refresh listing alone, before reaching it.
    #[test]
    fn a_listed_phone_set_to_a_certificate_is_seen() {
        let (data, cert) = certificate("listed");
        let mut listed = sidelight_store::RefreshDevice {
            udid: PHONE.into(),
            name: "Phone".into(),
            account: "someone@example.com".into(),
            apps: Vec::new(),
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let certs = std::slice::from_ref(&cert);
        // With no Apple ID, a certificate that fits: one with an iPhone profile doesn't fit an Apple TV.
        let nobody = AccountStore::default();
        let signs = crate::phone_install::phones::signs_with_certificate;
        assert!(signs(&nobody, certs, &listed));
        listed.apple_tv = true;
        assert!(!signs(&nobody, certs, &listed));
        listed.apple_tv = false;
        let seen = |store: &AccountStore| signs(store, certs, &listed);
        let mut store = signed_in();
        assert!(!seen(&store)); // the Apple ID, by default
        remember(
            &mut store,
            Some(&phone(PHONE)),
            &Chosen::Certificate(cert.summary.fingerprint.clone()),
        )
        .unwrap();
        assert!(seen(&store));
        assert!(seen(&AccountStore::default())); // no Apple ID: the certificate with a profile for it
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn remembered_choice_is_resolved() {
        let (data, cert) = certificate("remembered");
        let mut store = signed_in();
        let chosen = Chosen::Certificate(cert.summary.fingerprint.clone());
        remember(&mut store, Some(&phone(PHONE)), &chosen).unwrap();
        let certs = std::slice::from_ref(&cert);
        assert_eq!(resolve(&store, certs, Some(&phone(PHONE))), chosen);
        remember(&mut store, Some(&phone(PHONE)), &Chosen::AppleId).unwrap();
        assert_eq!(resolve(&store, certs, Some(&phone(PHONE))), Chosen::AppleId);
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn sign_with_falls_back() {
        let (data, cert) = certificate("falls-back");
        let mut store = signed_in();
        store
            .set_sign_with_sync(PHONE, Some("certificate:gone"))
            .unwrap();
        let certs = std::slice::from_ref(&cert);
        assert_eq!(resolve(&store, certs, Some(&phone(PHONE))), Chosen::AppleId);

        let mut nobody = AccountStore::default();
        nobody.set_sign_with_sync(PHONE, Some("apple-id")).unwrap();
        let fingerprint = cert.summary.fingerprint.clone();
        assert_eq!(
            resolve(&nobody, certs, Some(&phone(PHONE))),
            Chosen::Certificate(fingerprint)
        );
        // A phone the profile doesn't list isn't given it.
        assert_eq!(
            resolve(&nobody, certs, Some(&phone("OTHER"))),
            Chosen::AppleId
        );
        let _ = std::fs::remove_dir_all(data);
    }

    #[test]
    fn sign_with_builds_install_value() {
        let (data, cert) = certificate("builds");
        let nobody = AccountStore::default();
        let certs = std::slice::from_ref(&cert);
        let built = sign_with(&nobody, certs, Some(&phone(PHONE)));
        assert!(
            matches!(built, Some(crate::install::SignWith::Certificate(c)) if c.summary.fingerprint == cert.summary.fingerprint)
        );
        assert!(sign_with(&nobody, certs, Some(&phone("OTHER"))).is_none());
        let _ = std::fs::remove_dir_all(data);
    }
}
