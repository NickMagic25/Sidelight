//! What an app is signed as: which bundle ID and profile it gets, by an Apple ID, a certificate the person uploaded, or
//! the signature it came with.
use super::super::deliver::{App, Ipad};
use super::options::{Options, Signing};
use super::{Action, Code, Platform, Request, Run};
use sidelight_core::revocation::{self, Revocation};
use sidelight_core::{MachO, MobileProvision};
use sidelight_utils::own_certificate::{
    self, Checked, Choice, DeviceKind, OwnCertificate, Refusal, Target,
};
use sidelight_utils::{Bundle, Device, Package, SignerApp, SignerOptions};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Only an app that signs others with the key has a place for it.
pub(super) fn check_share(options: &Options, opened: &Package) -> Run<()> {
    let mut kind = SignerOptions::default();
    opened.load_into_signer_options(&mut kind);
    let signs = matches!(
        kind.app,
        SignerApp::SideStore | SignerApp::AltStore | SignerApp::LiveContainerAndSideStore
    );
    match options.share_key && !signs {
        true => Err(Code::ShareKeyUnsupported),
        false => Ok(()),
    }
}

/// The bundle ID an Apple ID gives the app on this device. As on the desktop, an app this team already has there under
/// the app's own ID (as Xcode installs it) is the one meant, not a second beside it.
pub(super) async fn followed(ipad: &impl Ipad, request: &Request, team: &str) -> Run<String> {
    let id = request.signed_id(team)?;
    let own = &request.bundle_id;
    if request.action != Action::Install || request.options.identifier.is_some() || id == *own {
        return Ok(id);
    }
    let there = async |id: &str| {
        ipad.installed(id)
            .await
            .map_err(|_| Code::DeviceUnreachable)
    };
    if there(&id).await?.is_none()
        && let Some(app) = there(own).await?
        && app.team.as_deref() == Some(team)
    {
        return Ok(own.clone());
    }
    Ok(id)
}

fn refused(refusal: Refusal) -> Code {
    match refusal {
        Refusal::Revoked => Code::CertificateRevoked,
        Refusal::CertificateRanOut(_) => Code::CertificateExpired,
        Refusal::NoProfileFor(_) => Code::ProfileMissing,
        Refusal::ProfilesRanOut(_) => Code::ProfileExpired,
        Refusal::NotListed => Code::DeviceNotInProfile,
        Refusal::SignedOtherwise => Code::SignedOtherwise,
        Refusal::Cancelled => Code::InternalError, // it is never asked
    }
}

/// With Apple's answer on whether the certificate is revoked. No answer lets it go on, as on the desktop.
async fn checked(cert: &OwnCertificate) -> OwnCertificate {
    let mut cert = cert.clone();
    let answer = revocation::check(&cert.cert_der, Duration::from_secs(5)).await;
    if answer != Revocation::Unknown {
        cert.checked = Some(Checked {
            revoked: answer == Revocation::Revoked,
            at: SystemTime::now(),
        });
    }
    cert
}

/// The uploaded certificate's profile for the device and the copy of the app it may have. An update keeps the ID the
/// app has.
pub(super) async fn chosen(
    cert: &OwnCertificate,
    app: &Bundle,
    request: &Request,
    device: &Device,
    dir: &Path,
) -> Run<Choice> {
    let options = &request.options;
    let prior = request.installed_bundle_id.as_ref();
    if prior.is_some() && options.identifier.is_some() && prior != options.identifier.as_ref() {
        return Err(Code::AppConflict);
    }
    let mut asked = SignerOptions::default();
    options.apply(app, &mut asked);
    asked.custom_identifier = prior.or(options.identifier.as_ref()).cloned();
    let cert = checked(cert).await;
    let installed = own_certificate::installed(&cert, app, &asked, device, dir).await;
    let installed = installed.map_err(|_| Code::DeviceUnreachable)?;
    chosen_over(&cert, request, device, &installed)
}

/// The same, once the device has said which copies it has.
fn chosen_over(
    cert: &OwnCertificate,
    request: &Request,
    device: &Device,
    installed: &[own_certificate::Installed],
) -> Run<Choice> {
    let prior = request.installed_bundle_id.as_deref();
    let target = Target {
        device: Some((&device.udid, DeviceKind::of(device))),
        apple_tv_app: device.apple_tv,
        own_id: &request.bundle_id,
        custom_id: prior.or(request.options.identifier.as_deref()),
        export: false,
        installed,
    };
    own_certificate::choose(cert, &target, SystemTime::now()).map_err(refused)
}

pub(super) async fn chosen_for_file(
    cert: &OwnCertificate,
    request: &Request,
    udid: Option<&str>,
    platform: Platform,
) -> Run<Choice> {
    let tv = platform == Platform::Tvos;
    let kind = match tv {
        true => DeviceKind::AppleTv,
        false => DeviceKind::PhoneOrTablet,
    };
    let target = Target {
        device: udid.map(|udid| (udid, kind)),
        apple_tv_app: tv,
        own_id: &request.bundle_id,
        custom_id: request.options.identifier.as_deref(),
        export: true,
        installed: &[],
    };
    own_certificate::choose(&checked(cert).await, &target, SystemTime::now()).map_err(refused)
}

/// The app with the signature it came with, which must already be good for this device.
pub(super) fn as_it_came(bundle: &Bundle, request: &Request, udid: &str) -> Run<App> {
    debug_assert_eq!(request.options.signing, Signing::Keep);
    if request
        .installed_bundle_id
        .as_ref()
        .is_some_and(|prior| *prior != request.bundle_id)
    {
        return Err(Code::AppConflict);
    }
    let folder = bundle.bundle_dir();
    let profile = std::fs::read(folder.join("embedded.mobileprovision"));
    let profile = profile.map_err(|_| Code::ProfileMissing)?;
    let profile = MobileProvision::load_with_bytes(profile).map_err(|_| Code::ProfileMissing)?;
    if profile.expires() <= SystemTime::now() {
        return Err(Code::ProfileExpired);
    }
    if !profile.lists(udid) {
        return Err(Code::DeviceNotInProfile);
    }
    bundle.check_programs().map_err(|_| Code::IpaInvalid)?;
    let program = bundle.program().map_err(|_| Code::IpaInvalid)?;
    let program = MachO::new(program.ok_or(Code::IpaInvalid)?).map_err(|_| Code::IpaInvalid)?;
    let entitled = |key| {
        let entitlements = program.entitlements().as_ref()?;
        Some(entitlements.get(key)?.as_string()?.to_owned())
    };
    let signed_as = entitled("application-identifier").ok_or(Code::IpaInvalid)?;
    let team = entitled("com.apple.developer.team-identifier").ok_or(Code::IpaInvalid)?;
    Ok(App {
        folder: folder.clone(),
        id: request.bundle_id.clone(),
        team,
        version: request.version(),
        profiles: vec![profile],
        signed_as,
        until: None,
    })
}

/// A private copy at `out`, which is whole or isn't there.
pub(super) fn save(file: &Path, out: &Path) -> Run<()> {
    let full = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::StorageFull => Code::NoSpace,
        _ => Code::InternalError,
    };
    let folder = out.parent().ok_or(Code::InternalError)?;
    let mut copy = tempfile::NamedTempFile::new_in(folder).map_err(full)?;
    let mut from = std::fs::File::open(file).map_err(full)?;
    std::io::copy(&mut from, &mut copy).map_err(full)?;
    copy.as_file().sync_all().map_err(full)?;
    let saved = copy.persist_noclobber(out);
    saved.map(drop).map_err(|e| full(e.error))
}

/// Whole exports of the repository's test app, with its made-up signing identity. Nothing here reaches a network.
#[cfg(test)]
mod tests {
    use super::super::super::assets::tests::{DEVICE, TEAM, fixture, own, profile, upload};
    use super::super::super::deliver::{Installed, Progress, Version};
    use super::super::super::scratch;
    use super::super::{Config, Done, Files, Job, With, sha256, work};
    use super::*;
    use plist::{Dictionary, Value};
    use serde_json::json;
    use sidelight_utils::{Error, PlistInfoTrait};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    const OWN: &str = "io.github.second-light.UpdateTest";

    fn id(letter: &str) -> String {
        letter.repeat(64)
    }

    struct Server(tempfile::TempDir);

    impl Server {
        fn new() -> Self {
            let server = Self(scratch().unwrap());
            for folder in ["state", "assets", "job"] {
                upload(server.0.path(), folder, &[]);
            }
            server
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        async fn export(&self, options: serde_json::Value) -> Run<Done> {
            let ipa = fixture("UpdateTest.ipa");
            let package = Package::new(ipa.clone()).unwrap();
            let text = |key| package.info_string(key).unwrap();
            let request = json!({
                "id": "job-1", "action": "export", "appId": sha256(&ipa).unwrap(),
                "bundleId": OWN, "version": text("CFBundleShortVersionString"),
                "build": text("CFBundleVersion"), "options": options,
            });
            let file = self.at("job/request");
            std::fs::write(&file, request.to_string()).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let get = |name: &str| match name {
                "SIDELIGHT_ALLOW_DEVICE_WRITES" => Some("1".into()),
                "XDG_CONFIG_HOME" => Some("/nowhere".into()),
                "SIDELIGHT_ASSETS_DIR" => Some(self.at("assets").display().to_string()),
                _ => None,
            };
            let progress = Progress::default();
            Box::pin(work(&self.at("state"), &file, &ipa, get, &progress)).await
        }

        /// The exported app, unpacked.
        fn exported(&self) -> (Package, Bundle) {
            let file = self.at("job/signed.ipa");
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let package = Package::new(file.clone()).unwrap();
            std::fs::remove_file(file).unwrap();
            let bundle = package.get_package_bundle().unwrap();
            (package, bundle)
        }
    }

    fn entitlements(app: &Bundle) -> Option<Dictionary> {
        let program = app.bundle_dir().join(app.get_executable().unwrap());
        MachO::new(program).unwrap().entitlements().clone()
    }

    #[tokio::test]
    async fn an_uploaded_certificate_signs_a_file_with_every_choice() {
        let server = Server::new();
        let assets = server.at("assets");
        own(&assets, &id("a"), &[profile(&[])]);
        let library = std::fs::read(fixture("Tweak.dylib")).unwrap();
        for (tweak, name) in [("b", "One.dylib"), ("c", "Two.dylib")] {
            let files = [("tweak.dylib", &library[..]), ("name", name.as_bytes())];
            upload(&assets, &id(tweak), &files);
        }
        let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/images/icon.png");
        let icon = std::fs::read(icon).unwrap();
        upload(&assets, &id("d"), &[("icon.png", &icon)]);
        let done = server
            .export(json!({"certificateId": id("a"), "name": "Mine", "version": "9.9", "iconId": id("d"),
                "tweaks": [id("b"), id("c")], "olderVersions": true, "fileSharing": true}))
            .await
            .unwrap();
        let signed = format!("{OWN}.{TEAM}");
        assert_eq!((done.code, &done.id), (Code::Exported, &signed));
        assert!(done.expires.is_some());
        let (_package, app) = server.exported();
        assert_eq!(app.get_bundle_identifier().as_ref(), Some(&signed));
        assert_eq!(app.get_name().as_deref(), Some("Mine"));
        assert_eq!(app.info_string("CFBundleVersion").as_deref(), Some("9.9"));
        assert_eq!(app.info_string("MinimumOSVersion").as_deref(), Some("7.0"));
        assert!(app.bundle_dir().join("FRIcon60x60@2x.png").is_file());
        for library in ["One.dylib", "Two.dylib"] {
            assert!(app.bundle_dir().join("Frameworks").join(library).is_file());
        }
        assert!(app.bundle_dir().join("embedded.mobileprovision").is_file());
        let given = entitlements(&app).unwrap();
        let app_id = given
            .get("application-identifier")
            .and_then(Value::as_string);
        assert_eq!(app_id, Some(format!("{TEAM}.{signed}").as_str()));

        // A chosen ID is used as it is.
        let done =
            server.export(json!({"certificateId": id("a"), "identifier": "com.example.mine"}));
        assert_eq!(done.await.unwrap().id, "com.example.mine");
        // An earlier file is never replaced.
        let again = server.export(json!({"certificateId": id("a")})).await;
        assert_eq!(again.err(), Some(Code::InvalidRequest));
    }

    #[tokio::test]
    async fn chosen_entitlements_stand_in_for_the_profiles() {
        let server = Server::new();
        let assets = server.at("assets");
        own(&assets, &id("a"), &[profile(&[])]);
        let mut plist = Vec::new();
        let chosen = Dictionary::from_iter([("com.example.chosen".to_owned(), Value::from(true))]);
        Value::Dictionary(chosen).to_writer_xml(&mut plist).unwrap();
        upload(&assets, &id("e"), &[("entitlements.plist", &plist)]);
        let options =
            json!({"certificateId": id("a"), "singleProfile": true, "entitlementsId": id("e")});
        server.export(options).await.unwrap();
        let (_package, app) = server.exported();
        let given = entitlements(&app).unwrap();
        assert_eq!(given.keys().collect::<Vec<_>>(), ["com.example.chosen"]);
    }

    #[tokio::test]
    async fn a_file_can_go_out_unsigned_or_as_it_came() {
        let server = Server::new();
        let done = server
            .export(json!({"signing": "adhoc", "name": "Mine"}))
            .await
            .unwrap();
        assert_eq!((done.id.as_str(), done.expires), (OWN, None));
        assert_eq!(server.exported().1.get_name().as_deref(), Some("Mine"));

        let done = server.export(json!({"signing": "keep"})).await.unwrap();
        assert_eq!((done.id.as_str(), done.expires), (OWN, None));
        let came = Package::new(fixture("UpdateTest.ipa")).unwrap();
        let (came, (_package, went)) = (came.get_package_bundle().unwrap(), server.exported());
        for file in ["Info.plist".to_owned(), came.get_executable().unwrap()] {
            let read = |app: &Bundle| std::fs::read(app.bundle_dir().join(&file)).unwrap();
            assert_eq!(read(&came), read(&went));
        }
    }

    #[tokio::test]
    async fn what_cant_be_signed_leaves_no_file() {
        let server = Server::new();
        let assets = server.at("assets");
        let tv = profile(&[("Platform", Value::Array(vec!["tvOS".into()]))]);
        own(&assets, &id("d"), &[tv]);
        let library = std::fs::read(fixture("Tweak.dylib")).unwrap();
        for tweak in ["b", "c"] {
            let files = [("tweak.dylib", &library[..]), ("name", b"Same.dylib")];
            upload(&assets, &id(tweak), &files);
        }
        upload(&assets, &id("f"), &[("icon.png", b"text")]);
        for (options, code) in [
            (json!({"certificateId": id("a")}), Code::AssetMissing),
            (json!({"certificateId": id("b")}), Code::AssetInvalid),
            (json!({"certificateId": id("d")}), Code::ProfileMissing),
            (
                json!({"signing": "adhoc", "iconId": id("f")}),
                Code::AssetInvalid,
            ),
            (
                json!({"signing": "adhoc", "tweaks": [id("d")]}),
                Code::AssetInvalid,
            ),
            (
                json!({"signing": "adhoc", "tweaks": [id("b"), id("c")]}),
                Code::TweakInvalid,
            ),
            (json!({}), Code::NotConfigured), // no team
        ] {
            assert_eq!(
                server.export(options.clone()).await.err(),
                Some(code),
                "{options}"
            );
            assert!(!server.at("job/signed.ipa").exists());
        }
    }

    #[test]
    fn the_key_goes_only_to_apps_that_sign_others() {
        let opened = Package::new(fixture("UpdateTest.ipa")).unwrap();
        let options = |share: bool| serde_json::from_value(json!({"shareKey": share})).unwrap();
        assert_eq!(
            check_share(&options(true), &opened),
            Err(Code::ShareKeyUnsupported)
        );
        assert_eq!(check_share(&options(false), &opened), Ok(()));
    }

    #[test]
    fn chosen_entitlements_must_fit_the_profile_to_be_installed() {
        let server = Server::new();
        let assets = server.at("assets");
        let mobile = MobileProvision::load_with_bytes(profile(&[])).unwrap();
        for (letter, app_id, team, fits) in [
            ("a", "ABCDE12345.com.example.mine", TEAM, true),
            ("b", "OTHER12345.com.example.mine", TEAM, false),
            ("c", "ABCDE12345.com.example.mine", "OTHER12345", false),
        ] {
            let chosen = Dictionary::from_iter([
                ("application-identifier".to_owned(), Value::from(app_id)),
                (
                    "com.apple.developer.team-identifier".to_owned(),
                    team.into(),
                ),
            ]);
            let mut plist = Vec::new();
            Value::Dictionary(chosen).to_writer_xml(&mut plist).unwrap();
            upload(&assets, &id(letter), &[("entitlements.plist", &plist)]);
            let options = json!({"singleProfile": true, "entitlementsId": id(letter)});
            let options: Options = serde_json::from_value(options).unwrap();
            let kept = super::super::super::assets::Assets::from(assets.clone());
            let files = options.files(Some(&kept)).unwrap();
            let expected = match fits {
                true => Ok(Some(app_id.to_owned())),
                false => Err(Code::EntitlementsInvalid),
            };
            assert_eq!(files.signed_as(TEAM, &mobile), expected);
        }
    }

    #[test]
    fn an_app_installed_as_it_came_must_be_good_for_the_device() {
        let package = Package::new(fixture("UpdateTest.ipa")).unwrap();
        let app = package.get_package_bundle().unwrap();
        let request = json!({
            "id": "job-1", "action": "install", "appId": id("a"), "bundleId": OWN,
            "version": "1.0", "build": "1", "options": {"signing": "keep"},
        });
        let request = Request::parse(request.to_string().as_bytes()).unwrap();
        let file = app.bundle_dir().join("embedded.mobileprovision");
        let _ = std::fs::remove_file(&file);
        let check = |udid: &str| as_it_came(&app, &request, udid).err();
        assert_eq!(check(DEVICE), Some(Code::ProfileMissing));
        std::fs::write(&file, profile(&[])).unwrap();
        assert_eq!(
            check("00000000-2222222222222222"),
            Some(Code::DeviceNotInProfile)
        );
        let ended = plist::Date::from_xml_format("2020-01-01T00:00:00Z").unwrap();
        std::fs::write(&file, profile(&[("ExpirationDate", Value::Date(ended))])).unwrap();
        assert_eq!(check(DEVICE), Some(Code::ProfileExpired));
    }

    /// A device with these apps, by bundle ID and team.
    struct Has(Vec<(&'static str, &'static str)>);

    impl Ipad for Has {
        async fn installed(&self, id: &str) -> Result<Option<Installed>, Error> {
            let app = self.0.iter().find(|(there, _)| *there == id);
            Ok(app.map(|(_, team)| Installed {
                team: Some((*team).into()),
                signed_as: String::new(),
                version: Version::new("1".into(), "1".into()),
                copy: None,
            }))
        }
        async fn profiles(&self) -> Result<Vec<Vec<u8>>, Error> {
            panic!("asked for profiles")
        }
        async fn send_profile(&self, _: &MobileProvision) -> Result<(), Error> {
            panic!("wrote a profile")
        }
        async fn in_use(&self, _: &str) -> Result<Option<bool>, Error> {
            panic!("asked whether an app is in use")
        }
        async fn install(
            &self,
            _: &Path,
            _: impl Fn(i32) + Clone + Send + 'static,
        ) -> Result<(), Error> {
            panic!("installed an app")
        }
    }

    #[tokio::test]
    async fn an_install_follows_this_teams_copy_under_the_apps_own_id() {
        const NATURAL: &str = "org.example.app.ABCDE12345";
        const PLAIN: &str = "org.example.app";
        let mut asked = json!({
            "id": "job-1", "action": "install", "appId": id("a"), "bundleId": PLAIN,
            "version": "1.0", "build": "1",
        });
        for (there, expected) in [
            (vec![], NATURAL),
            (vec![(PLAIN, TEAM)], PLAIN),
            (vec![(PLAIN, "OTHER12345")], NATURAL),
            (vec![(PLAIN, TEAM), (NATURAL, TEAM)], NATURAL),
        ] {
            let request = Request::parse(asked.to_string().as_bytes()).unwrap();
            assert_eq!(
                followed(&Has(there), &request, TEAM).await.as_deref(),
                Ok(expected)
            );
        }
        asked["options"] = json!({"identifier": "com.example.mine"});
        let request = Request::parse(asked.to_string().as_bytes()).unwrap();
        let chosen = followed(&Has(vec![(PLAIN, TEAM)]), &request, TEAM).await;
        assert_eq!(chosen.as_deref(), Ok("com.example.mine"));
    }

    /// An install that keeps `reserved` for other apps, with the person's leave to replace what is there.
    fn asked(options: serde_json::Value, reserved: &str) -> Request {
        let request = json!({
            "id": "job-1", "action": "install", "appId": id("a"), "bundleId": OWN,
            "version": "1.0", "build": "1", "options": options, "confirmReplace": true,
            "reservedBundleIds": [reserved],
        });
        Request::parse(request.to_string().as_bytes()).unwrap()
    }

    /// The device can't be reached here, so an answer about the ID was given without asking it.
    #[tokio::test]
    async fn no_way_of_signing_takes_another_managed_apps_id() {
        let server = Server::new();
        let state = server.at("state");
        let device = Device::saved("Phone", DEVICE, false, false);
        let config = Config {
            address: None,
            team: Some(TEAM.into()),
            new_certificate: false,
            data: "/nowhere".into(),
            assets: None,
        };
        let progress = Progress::default();
        // An app that comes signed for the device.
        own(&server.at("assets"), &id("a"), &[profile(&[])]);
        let signed = server.export(json!({"certificateId": id("a"), "identifier": OWN}));
        signed.await.unwrap();
        let target = async |options: serde_json::Value, reserved: &str| {
            let request = asked(options, reserved);
            let opened = Package::new(server.at("job/signed.ipa")).unwrap();
            let bundle = opened.get_package_bundle().unwrap();
            let job = Job {
                dir: &state,
                request: &request,
                config: &config,
                with: With::of(&request.options, &config).unwrap(),
                files: Files::default(),
                opened,
                bundle,
                progress: &progress,
            };
            Box::pin(job.target(&device)).await.map(|(id, ..)| id)
        };
        let mine = json!({"identifier": "com.example.mine"});
        let conflict = Err(Code::AppConflict);
        assert_eq!(target(mine.clone(), "COM.example.Mine").await, conflict);
        assert_eq!(target(mine, OWN).await.as_deref(), Ok("com.example.mine"));
        let keep = json!({"signing": "keep"});
        assert_eq!(target(keep.clone(), &OWN.to_uppercase()).await, conflict);
        assert_eq!(target(keep, "com.example.mine").await.as_deref(), Ok(OWN));
    }

    /// The IDs that depend on what the device has.
    #[tokio::test]
    async fn an_id_found_on_the_device_is_checked_too() {
        let natural = format!("{OWN}.{TEAM}");
        for (there, id) in [(vec![], natural.as_str()), (vec![(OWN, TEAM)], OWN)] {
            let request = asked(json!({}), &id.to_uppercase());
            let found = followed(&Has(there), &request, TEAM).await.unwrap();
            assert_eq!(
                (found.as_str(), request.may_have(&found)),
                (id, Err(Code::AppConflict))
            );
        }

        let server = Server::new();
        let assets = server.at("assets");
        let mut only = Dictionary::new();
        only.insert(
            "application-identifier".into(),
            format!("{TEAM}.{OWN}").into(),
        );
        only.insert("com.apple.developer.team-identifier".into(), TEAM.into());
        own(&assets, &id("a"), &[profile(&[])]);
        own(
            &assets,
            &id("b"),
            &[profile(&[("Entitlements", Value::Dictionary(only))])],
        );
        let assets = super::super::super::assets::Assets::from(assets);
        let device = Device::saved("Phone", DEVICE, false, false);
        for (letter, options, expected) in [
            ("a", json!({}), natural.as_str()),
            ("b", json!({}), OWN),
            (
                "a",
                json!({"identifier": "com.example.mine"}),
                "com.example.mine",
            ),
        ] {
            let cert = assets.certificate(&id(letter)).unwrap();
            let request = asked(options, &expected.to_uppercase());
            let choice = chosen_over(&cert, &request, &device, &[]).unwrap();
            assert_eq!(choice.app_id, expected);
            assert_eq!(request.may_have(&choice.app_id), Err(Code::AppConflict));
        }
    }
}
