//! The settings a server install may accept. Never deserialize SignerOptions from a job:
//! it also accepts file paths, replacement identities and modes that skip signing.
use super::super::proof::hex;
use super::{Code, Run};
use plist::Value;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sidelight_core::CertificateIdentity;
use sidelight_utils::{Bundle, Device, Signer, SignerOptions, addons};

/// The desktop can embed its PKCS#12 in a signing app. The server uses the key
/// to sign, but never hands the exportable copy to an app from the library.
pub(super) fn server_signer(mut identity: CertificateIdentity, options: SignerOptions) -> Signer {
    identity.p12_data = None;
    Signer::new(Some(identity), options)
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Options {
    name: Option<String>,
    strip_addons: bool,
    file_sharing: bool,
    game_mode: bool,
    pro_motion: bool,
    ipad_full_screen: bool,
}

impl Options {
    pub(super) fn valid(&self) -> bool {
        self.name.as_deref().is_none_or(|name| {
            !name.is_empty()
                && name.trim() == name
                && name.chars().count() <= 60
                && !name.chars().any(char::is_control)
        })
    }

    /// Preserve the meaning of proofs made before options existed. Keep this encoding
    /// stable so a different order of fields in a later request makes no difference.
    pub(super) fn digest(&self) -> Option<String> {
        if *self == Self::default() {
            return None;
        }
        let mut hash = Sha256::new();
        hash.update(b"sidelight-install-options-v1");
        hash.update([
            self.strip_addons as u8,
            self.file_sharing as u8,
            self.game_mode as u8,
            self.pro_motion as u8,
            self.ipad_full_screen as u8,
        ]);
        hash.update(self.name.as_deref().unwrap_or_default().as_bytes());
        Some(hex(hash.finalize()))
    }

    /// Start with the desktop signer's own choices for this kind of package.
    /// A new version may have different extensions, so find them for each signing.
    pub(super) fn apply(&self, bundle: &Bundle, options: &mut SignerOptions) {
        options.custom_name.clone_from(&self.name);
        options.features.support_file_sharing = self.file_sharing;
        options.features.support_game_mode = self.game_mode;
        options.features.support_pro_motion = self.pro_motion;
        options.features.support_ipad_fullscreen = self.ipad_full_screen;
        if self.strip_addons {
            options.removed_addons = addons::folders(bundle.bundle_dir());
        }
    }

    /// The signer leaves links alone. Never register an add-on that should have gone.
    pub(super) fn check_removed(&self, bundle: &Bundle) -> Run<()> {
        if !self.strip_addons {
            return Ok(());
        }
        let parts = bundle
            .collect_bundles_sorted()
            .map_err(|_| Code::IpaInvalid)?;
        let extra_profile = parts.iter().any(|part| {
            part.bundle_dir() != bundle.bundle_dir()
                && part.bundle_type().should_have_entitlements()
        });
        if extra_profile || !addons::folders(bundle.bundle_dir()).is_empty() {
            return Err(Code::IpaInvalid);
        }
        Ok(())
    }
}

/// Device::away reads the model from the authenticated tunnel. Check the actual
/// unpacked app before contacting Apple. An iPad can also run phone apps.
pub(super) fn check_device(bundle: &Bundle, device: &Device) -> Run<()> {
    let info =
        Value::from_file(bundle.bundle_dir().join("Info.plist")).map_err(|_| Code::IpaInvalid)?;
    let info = info.as_dictionary().ok_or(Code::IpaInvalid)?;
    if device.apple_tv || device.is_mac {
        return Err(Code::IpaInvalid);
    }
    if let Some(family) = info.get("UIDeviceFamily") {
        let families = family.as_array().ok_or(Code::IpaInvalid)?;
        let has = |id| families.iter().any(|v| v.as_unsigned_integer() == Some(id));
        if has(3) || !(has(1) || device.tablet && has(2)) {
            return Err(Code::IpaInvalid);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::scratch;
    use super::*;
    use serde_json::json;
    use sidelight_utils::{PlistInfoTrait, SignerApp};
    use std::fs;
    use std::path::Path;

    fn bundle(dir: &Path) -> Bundle {
        let root = dir.join("App.app");
        fs::create_dir(&root).unwrap();
        let info = plist::Dictionary::from_iter([
            (
                "CFBundleIdentifier".to_owned(),
                Value::from("org.example.app"),
            ),
            ("CFBundleDisplayName".to_owned(), Value::from("Original")),
        ]);
        Value::Dictionary(info)
            .to_file_xml(root.join("Info.plist"))
            .unwrap();
        Bundle::new(root).unwrap()
    }

    #[test]
    fn phone_refuses_tablet_only_an_ipad_also_accepts_phone_apps() {
        let tmp = scratch().unwrap();
        let app = bundle(tmp.path());
        let phone = Device::saved("Phone", "test", false, false);
        let mut tablet = phone.clone();
        tablet.tablet = true;
        assert_eq!(check_device(&app, &phone), Ok(()));
        for (family, phone_ok, tablet_ok) in [
            (vec![1], true, true),
            (vec![2], false, true),
            (vec![1, 2], true, true),
            (vec![3], false, false),
            (vec![4], false, false),
            (vec![], false, false),
        ] {
            let values = family.into_iter().map(Value::from).collect();
            app.set_info_plist_key("UIDeviceFamily", Value::Array(values))
                .unwrap();
            assert_eq!(check_device(&app, &phone).is_ok(), phone_ok);
            assert_eq!(check_device(&app, &tablet).is_ok(), tablet_ok);
        }
    }

    #[tokio::test]
    async fn a_server_install_never_packages_the_workers_key() {
        for kind in [
            SignerApp::SideStore,
            SignerApp::AltStore,
            SignerApp::LiveContainerAndSideStore,
        ] {
            let tmp = scratch().unwrap();
            let app = bundle(tmp.path());
            let holder = if kind == SignerApp::LiveContainerAndSideStore {
                let folder = app.bundle_dir().join("Frameworks/SideStoreApp.framework");
                fs::create_dir_all(&folder).unwrap();
                Value::Dictionary(plist::Dictionary::new())
                    .to_file_xml(folder.join("Info.plist"))
                    .unwrap();
                Bundle::new(folder).unwrap()
            } else {
                app.clone()
            };
            let mut identity = CertificateIdentity::new_with_paths(None).await.unwrap();
            identity.p12_data = Some(b"synthetic data".to_vec());
            identity.serial_number = Some("dummy".into());
            let mut signer = server_signer(identity, SignerOptions::new_for_app(kind));
            signer.modify_bundle(&app, &None).await.unwrap();
            assert!(!holder.bundle_dir().join("ALTCertificate.p12").exists());
            assert_eq!(holder.info_string("ALTCertificateID"), None);
        }
    }

    #[tokio::test]
    async fn the_desktop_signer_applies_only_the_selected_options() {
        let tmp = scratch().unwrap();
        let app = bundle(tmp.path());
        for addon in ["PlugIns/A.appex", "Watch/B.app", "AppClips/C.app"] {
            fs::create_dir_all(app.bundle_dir().join(addon)).unwrap();
        }
        let chosen: Options = serde_json::from_value(json!({
            "name": "My App", "stripAddons": true, "fileSharing": true,
            "gameMode": true, "proMotion": true, "ipadFullScreen": true
        }))
        .unwrap();
        let defaults = Options::default();
        assert!(defaults.digest().is_none());
        assert_eq!(chosen.check_removed(&app), Err(Code::IpaInvalid));
        for options in [&defaults, &chosen] {
            let mut settings = SignerOptions::default();
            options.apply(&app, &mut settings);
            let mut signer = Signer::new(None, settings);
            signer.modify_bundle(&app, &None).await.unwrap();
            options.check_removed(&app).unwrap();
            let changed = options != &defaults;
            let name = if changed { "My App" } else { "Original" };
            assert_eq!(app.get_name().as_deref(), Some(name));
            assert_eq!(app.get_bundle_identifier().unwrap(), "org.example.app");
            assert_eq!(addons::folders(app.bundle_dir()).is_empty(), changed);
            let info = Value::from_file(app.bundle_dir().join("Info.plist")).unwrap();
            for key in [
                "UIFileSharingEnabled",
                "UISupportsDocumentBrowser",
                "GCSupportsGameMode",
                "CADisableMinimumFrameDurationOnPhone",
                "UIRequiresFullScreen",
            ] {
                let value = info.as_dictionary().unwrap().get(key);
                assert_eq!(value.and_then(Value::as_boolean), changed.then_some(true));
            }
        }
        // The same choice strips extensions introduced by a future update too.
        fs::create_dir_all(app.bundle_dir().join("PlugIns/New.appex")).unwrap();
        let mut settings = SignerOptions::default();
        chosen.apply(&app, &mut settings);
        assert_eq!(settings.removed_addons, ["New.appex"]);
    }
}
