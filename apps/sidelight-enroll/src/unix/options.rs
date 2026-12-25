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
    /// Add-ons left out by their folder, as `addons::folders` names them, in byte order.
    removed_addons: Vec<String>,
    /// Only the app itself is registered with Apple, and its profile signs every part.
    single_profile: bool,
}

/// `Widget.appex`, `Watch/Name.app` or `AppClips/Name.app`: one plain name in one of the places add-ons are kept.
fn addon_folder(folder: &str) -> bool {
    let clip_or_watch = ["Watch/", "AppClips/"]
        .iter()
        .find_map(|place| folder.strip_prefix(place));
    let stem = match clip_or_watch {
        Some(name) => name.strip_suffix(".app"),
        None => folder.strip_suffix(".appex"),
    };
    folder.len() <= 255
        && stem.is_some_and(|stem| {
            !stem.is_empty() && !stem.contains(['/', '\\']) && !stem.chars().any(char::is_control)
        })
}

fn addon_list(folders: &[String]) -> bool {
    folders.len() <= 64
        && folders.iter().map(String::len).sum::<usize>() <= 8192
        && folders.iter().all(|folder| addon_folder(folder))
        && folders.is_sorted_by(|a, b| a < b)
}

/// Whether the unpacked app has exactly the add-ons the library lists. A name read differently here would leave
/// in an add-on that was meant to go.
pub(super) fn check_addons(bundle: &Bundle, expected: Option<&[String]>) -> Run<()> {
    match expected {
        Some(all) if addons::folders(bundle.bundle_dir()) != all => Err(Code::IpaMismatch),
        _ => Ok(()),
    }
}

impl Options {
    pub(super) fn valid(&self) -> bool {
        self.valid_name() && self.valid_addons()
    }

    fn valid_addons(&self) -> bool {
        addon_list(&self.removed_addons) && !(self.strip_addons && !self.removed_addons.is_empty())
    }

    /// Whether these choices may go with `expected`, the add-ons the library says the file has. Choosing among them
    /// needs that list, to be checked against the file. A `first` install can only leave out what is in it; a later
    /// version may have dropped an add-on.
    pub(super) fn fits(&self, expected: Option<&[String]>, first: bool) -> bool {
        match expected {
            None => self.removed_addons.is_empty(),
            Some(all) => {
                let there = |gone: &String| all.contains(gone);
                addon_list(all) && (!first || self.removed_addons.iter().all(there))
            }
        }
    }

    fn valid_name(&self) -> bool {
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
        let name = self.name.as_deref().unwrap_or_default();
        let flags = [
            self.strip_addons,
            self.file_sharing,
            self.game_mode,
            self.pro_motion,
            self.ipad_full_screen,
        ]
        .map(u8::from);
        let mut hash = Sha256::new();
        // The later options have an encoding of their own, so installs without them keep the digest they have.
        if self.removed_addons.is_empty() && !self.single_profile {
            hash.update(b"sidelight-install-options-v1");
            hash.update(flags);
            hash.update(name.as_bytes());
        } else {
            hash.update(b"sidelight-install-options-v2");
            hash.update(flags);
            hash.update([self.single_profile.into()]);
            // Each text after its length, so no two choices read the same.
            let mut text = |text: &str| {
                hash.update((text.len() as u32).to_be_bytes());
                hash.update(text.as_bytes());
            };
            text(name);
            for folder in &self.removed_addons {
                text(folder);
            }
        }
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
        options.removed_addons = match self.strip_addons {
            true => addons::folders(bundle.bundle_dir()),
            false => self.removed_addons.clone(), // those this version doesn't have are passed over
        };
        // Some apps, such as LiveContainer, have one profile without being asked.
        options.embedding.single_profile |= self.single_profile;
    }

    /// The signer leaves links alone. Never register an add-on that should have gone.
    pub(super) fn check_removed(&self, bundle: &Bundle) -> Run<()> {
        if !self.strip_addons {
            let left = addons::folders(bundle.bundle_dir());
            return match self.removed_addons.iter().any(|gone| left.contains(gone)) {
                true => Err(Code::IpaInvalid),
                false => Ok(()),
            };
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

    fn parse(value: serde_json::Value) -> Options {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_removed_addon_is_one_plain_folder() {
        let ok = |folders: &[&str]| parse(json!({ "removedAddons": folders })).valid();
        let long = |bytes: usize| format!("{}.appex", "é".repeat((bytes - 6) / 2));
        for good in [
            "Widget.appex",
            "A & B.appex",
            "Watch/Sport.app",
            "AppClips/Preview.app",
            &long(254),
        ] {
            assert!(ok(&[good]), "{good}");
        }
        for bad in [
            "",
            ".appex",
            "Watch/.app",
            "AppClips/.app",
            "Widget",
            "Widget.app",
            "Widget.APPEX",
            "Watch/Widget.appex",
            "watch/Sport.app",
            "PlugIns/Widget.appex",
            "Frameworks/A.app",
            "/Widget.appex",
            "../Widget.appex",
            "Watch/../Sport.app",
            "Watch//Sport.app",
            "Watch/A/B.app",
            "A\\B.appex",
            "A\nB.appex",
            "A\0.appex",
            "A\u{85}.appex",
            &long(256),
        ] {
            assert!(!ok(&[bad]), "{bad:?}");
        }
        assert!(ok(&["A.appex", "B.appex", "Watch/A.app", "a.appex"]));
        assert!(!ok(&["B.appex", "A.appex"]), "not in order");
        assert!(!ok(&["A.appex", "A.appex"]), "twice");
        let many = |count: usize, bytes: usize| {
            let name = |n| format!("{n:03}{}.appex", "x".repeat(bytes - 9));
            let folders: Vec<_> = (0..count).map(name).collect();
            parse(json!({ "removedAddons": folders })).valid()
        };
        assert!(many(64, 128), "8192 bytes in all");
        assert!(!many(65, 10));
        assert!(!many(64, 129));
        let both = json!({"stripAddons": true, "removedAddons": ["A.appex"]});
        assert!(!parse(both).valid());
        assert!(parse(json!({"stripAddons": true, "removedAddons": []})).valid());
        for wrong in [
            json!({"removedAddons": "A.appex"}),
            json!({"removedAddons": null}),
            json!({"removedAddons": [1]}),
            json!({"singleProfile": 1}),
        ] {
            assert!(serde_json::from_value::<Options>(wrong).is_err());
        }
    }

    /// The expected digests were worked out apart from this code. Changing one disowns apps already installed.
    #[test]
    fn digests_never_change() {
        let digest = |value| parse(value).digest();
        for (options, expected) in [
            (
                json!({"name": "My App", "stripAddons": true}),
                "c6860d7fefdfaa0900bd0aa3b05dea3c103a1ffa47892872e956b3505274ef8a",
            ),
            (
                json!({"fileSharing": true, "gameMode": true, "proMotion": true,
                    "ipadFullScreen": true, "removedAddons": [], "singleProfile": false}),
                "d3219efa1b4a7a33643c6336f362ff68fd94fa169efbf293bd05362c9d83dd7f",
            ),
            (
                json!({"name": "My App", "fileSharing": true, "singleProfile": true,
                    "removedAddons": ["A.appex", "Watch/B.app"]}),
                "a10080c22776b188209803b4b2ca96ff6f5fc325e839f9c7067729f226cced5c",
            ),
        ] {
            assert_eq!(digest(options).as_deref(), Some(expected));
        }
        assert_eq!(
            digest(json!({"removedAddons": [], "singleProfile": false})),
            None
        );
        let different = [
            json!({}),
            json!({"stripAddons": true}),
            json!({"singleProfile": true}),
            json!({"stripAddons": true, "singleProfile": true}),
            json!({"removedAddons": ["A.appex"]}),
            json!({"removedAddons": ["A.appex"], "singleProfile": true}),
            json!({"removedAddons": ["A.appex", "B.appex"]}),
            json!({"removedAddons": ["A.appexB.appex"]}),
            json!({"name": "A.appex"}),
            json!({"name": "A.appex", "singleProfile": true}),
        ];
        let all: std::collections::HashSet<_> = different.iter().cloned().map(digest).collect();
        assert_eq!(all.len(), different.len());
    }

    #[tokio::test]
    async fn only_the_chosen_addons_go_and_absent_ones_are_passed_over() {
        let tmp = scratch().unwrap();
        let app = bundle(tmp.path());
        let add = |folder: &str| fs::create_dir_all(app.bundle_dir().join(folder)).unwrap();
        for folder in [
            "PlugIns/A.appex",
            "PlugIns/B.appex",
            "Watch/C.app/PlugIns/Inner.appex",
            "AppClips/D.app",
        ] {
            add(folder);
        }
        let chosen = parse(json!({"removedAddons": ["A.appex", "Gone.appex", "Watch/C.app"]}));
        assert!(chosen.valid());
        assert_eq!(chosen.check_removed(&app), Err(Code::IpaInvalid));
        let sign = async || {
            let mut settings = SignerOptions::default();
            chosen.apply(&app, &mut settings);
            let mut signer = Signer::new(None, settings);
            signer.modify_bundle(&app, &None).await.unwrap();
        };
        sign().await;
        assert_eq!(chosen.check_removed(&app), Ok(()));
        assert_eq!(
            addons::folders(app.bundle_dir()),
            ["AppClips/D.app", "B.appex"]
        );
        // A later version: its new add-on stays, and the one left out before goes again.
        add("PlugIns/A.appex");
        add("PlugIns/New.appex");
        sign().await;
        assert_eq!(chosen.check_removed(&app), Ok(()));
        assert_eq!(
            addons::folders(app.bundle_dir()),
            ["AppClips/D.app", "B.appex", "New.appex"]
        );
        // The signer passes over a link, so the app isn't taken any further.
        let link = app.bundle_dir().join("PlugIns/A.appex");
        std::os::unix::fs::symlink(tmp.path(), link).unwrap();
        sign().await;
        assert_eq!(chosen.check_removed(&app), Err(Code::IpaInvalid));
    }

    #[test]
    fn one_profile_is_added_to_an_apps_own_default() {
        let tmp = scratch().unwrap();
        let app = bundle(tmp.path());
        for (kind, asked, expected) in [
            (SignerApp::Default, false, false),
            (SignerApp::Default, true, true),
            (SignerApp::LiveContainer, false, true),
            (SignerApp::LiveContainer, true, true),
        ] {
            let mut settings = SignerOptions::new_for_app(kind);
            parse(json!({ "singleProfile": asked })).apply(&app, &mut settings);
            assert_eq!(settings.embedding.single_profile, expected);
        }
    }
}
