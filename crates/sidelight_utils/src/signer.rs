//! Signing an unpacked app, in three steps: changing it as chosen, registering it and its extensions with Apple
//! for profiles (Apple ID signing only), and signing every part, deepest first.

use crate::own_certificate::Choice;
use crate::{
    Bundle, BundleType, Device, Error, PlistInfoTrait, SignerApp, SignerMode, SignerOptions, Tweak,
};
use futures::future::try_join_all;
use plist::{Dictionary, Value};
use sidelight_core::{
    CertificateIdentity, MachO, MobileProvision, SettingsScope, SigningSettings, UnifiedSigner,
    developer::{DeveloperSession, Platform},
};

/// Entitlements for a part with no profile of its own: none at all.
const NO_ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict/>
</plist>
"#;

pub struct Signer {
    certificate: Option<CertificateIdentity>,
    pub options: SignerOptions,
    /// The profiles Apple gave, one per app and extension, in the order they were asked for.
    pub provisioning_files: Vec<MobileProvision>,
    /// The app's bundle ID and the keychain groups of its copy already on the device.
    keep_keychain: Option<(String, Vec<String>)>,
    /// Signing with your own certificate: each app's or add-on's profile, by its bundle ID.
    own: Vec<(String, MobileProvision)>,
    /// The App ID your own certificate signs the app as.
    own_app_id: Option<String>,
}

impl Signer {
    pub fn new(certificate: Option<CertificateIdentity>, options: SignerOptions) -> Self {
        Self {
            certificate,
            options,
            provisioning_files: Vec::new(),
            keep_keychain: None,
            own: Vec::new(),
            own_app_id: None,
        }
    }

    /// Before signing for `device`: signs the app with the keychain groups of its copy already there, so it
    /// still reads what it kept in the keychain (some games keep their save key there; another tool's groups
    /// would hide it). Gives back that copy's team when another Apple ID signed it: no install can reach that
    /// team's keychain. An error when the device couldn't be asked: signed anyway, the app could lose what it kept.
    pub async fn keep_installed_keychain(
        &mut self,
        bundle: &Bundle,
        device: &Device,
        team_id: &str,
    ) -> Result<Option<String>, Error> {
        let Some(id) = bundle.get_bundle_identifier() else {
            return Ok(None);
        };
        Ok(match device.installed_keychain(&id).await? {
            Some((Some(team), _)) if team != team_id => Some(team),
            Some((_, groups)) => {
                log::info!("Keeping the installed copy's keychain groups: {groups:?}");
                self.keep_keychain = Some((id, groups));
                None
            }
            None => None,
        })
    }

    /// Before `modify_bundle`, with no bundle ID chosen: an app this team already put on `device` under the app's own
    /// ID (as Xcode installs it) is updated there, keeping its saves, not installed again beside it with the team's ID.
    pub async fn follow_installed(
        &mut self,
        bundle: &Bundle,
        device: &Device,
        team_id: &str,
    ) -> Result<(), Error> {
        if self.options.custom_identifier.is_some() || self.options.mode == SignerMode::Adhoc {
            return Ok(());
        }
        let Some(id) = bundle.get_bundle_identifier() else {
            return Ok(());
        };
        let with_team = team_identifier(&id, team_id);
        if device.installed_keychain(&with_team).await?.is_none()
            && let Some((Some(team), _)) = device.installed_keychain(&id).await?
            && team == team_id
        {
            log::info!("Updating {id}, already on the device from this team under its own ID");
            self.options.custom_identifier = Some(id);
        }
        Ok(())
    }

    /// Makes the chosen changes to the app before it is signed. Without a custom bundle ID, an Apple ID
    /// signing gives the app (and its extensions) one of its own: the original with the team's ID after it.
    pub async fn modify_bundle(
        &mut self,
        bundle: &Bundle,
        team_id: &Option<String>,
    ) -> Result<(), Error> {
        let options = &self.options;
        if options.mode == SignerMode::None {
            return Ok(());
        }
        // Chosen add-ons go first: they get no ID, profile or signature.
        let removed = crate::addons::remove(bundle.bundle_dir(), &options.removed_addons)?;
        if removed > 0 {
            log::info!("Left out {removed} add-on(s) of the app");
        }
        bundle.check_programs()?;
        if let Some(name) = &options.custom_name {
            bundle.set_name(name)?;
        }
        if let Some(version) = &options.custom_version {
            bundle.set_version(version)?;
        }
        let features = &options.features;
        let keys = [
            (
                features.support_minimum_os_version,
                "MinimumOSVersion",
                Value::from("7.0"),
            ),
            (
                features.support_file_sharing,
                "UIFileSharingEnabled",
                true.into(),
            ),
            (
                features.support_file_sharing,
                "UISupportsDocumentBrowser",
                true.into(),
            ),
            (
                features.support_game_mode,
                "GCSupportsGameMode",
                true.into(),
            ),
        ];
        for (_, key, value) in keys.into_iter().filter(|(chosen, ..)| *chosen) {
            bundle.set_info_plist_key(key, value)?;
        }

        let original_id = bundle.get_bundle_identifier();
        if options.mode != SignerMode::Adhoc && options.custom_identifier.is_none() {
            if let (Some(id), Some(team)) = (&original_id, team_id) {
                self.options.custom_identifier = Some(team_identifier(id, team));
            }
        }
        let options = &self.options;
        if let Some(new_id) = options
            .custom_identifier
            .as_ref()
            .filter(|_| original_id.is_some())
        {
            bundle.rewrite_identifiers(new_id)?;
        }

        self.give_certificate(bundle).await?;
        if let Some(icon) = &options.custom_icon {
            replace_icon(bundle, icon)?;
        }

        let tweaks = options.tweaks.as_deref().unwrap_or_default();
        if options.features.support_ellekit || !tweaks.is_empty() {
            Tweak::install_ellekit(bundle).await?;
        }
        for tweak in tweaks {
            Tweak::new(tweak, bundle).await?.apply().await?;
        }
        Ok(())
    }

    /// SideStore and AltStore sign apps with the same certificate: they find it in their own folder, with its
    /// serial number in their Info.plist. In LiveContainer, SideStore is the framework inside.
    async fn give_certificate(&self, bundle: &Bundle) -> Result<(), Error> {
        let Some(cert) = &self.certificate else {
            return Ok(());
        };
        let (Some(p12), Some(serial)) = (&cert.p12_data, &cert.serial_number) else {
            return Ok(());
        };
        let holder = match self.options.app {
            SignerApp::SideStore | SignerApp::AltStore => Some(bundle.clone()),
            SignerApp::LiveContainerAndSideStore => bundle
                .collect_bundles_sorted()?
                .into_iter()
                .find(|part| part.bundle_dir().ends_with("SideStoreApp.framework")),
            _ => None,
        };
        if let Some(holder) = holder {
            holder.set_info_plist_key("ALTCertificateID", serial.as_str())?;
            tokio::fs::write(holder.bundle_dir().join("ALTCertificate.p12"), p12).await?;
        }
        Ok(())
    }

    /// Registers the app and each extension with Apple (Apple ID signing only), each with its capabilities and
    /// app groups, and puts the profile Apple gives into it. With `single_profile`, only the main app.
    pub async fn register_bundle(
        &mut self,
        bundle: &Bundle,
        session: &DeveloperSession,
        team_id: &String,
        is_refresh: bool,
    ) -> Result<(), Error> {
        self.register_with(bundle, session, team_id, is_refresh)
            .await
    }

    async fn register_with<S: DeveloperServices>(
        &mut self,
        bundle: &Bundle,
        apple: &S,
        team: &String,
        is_refresh: bool,
    ) -> Result<(), Error> {
        if self.options.mode != SignerMode::Pem {
            return Ok(());
        }
        bundle.check_programs()?; // again, with what the tweaks brought
        let options = &self.options;
        let parts = entitled_parts(bundle)?.into_iter().filter(|part| {
            !options.embedding.single_profile || part.bundle_dir() == bundle.bundle_dir()
        });
        let registered = try_join_all(
            parts.map(|part| register_part(part, bundle, apple, team, options, is_refresh)),
        );
        self.provisioning_files = registered.await?;
        Ok(())
    }

    /// Signing with your own certificate, after `modify_bundle`: the app takes the chosen profile, each add-on the
    /// most specific one that fits its ID, else the app's.
    pub fn use_own_profiles(&mut self, bundle: &Bundle, choice: &Choice) -> Result<(), Error> {
        let main = bundle.get_bundle_identifier().unwrap_or_default();
        self.own = vec![(main, choice.profile.clone())];
        self.own_app_id = Some(choice.signed_as.clone());
        let addons = entitled_parts(bundle)?
            .into_iter()
            .filter(|p| p.bundle_dir() != bundle.bundle_dir());
        for part in addons.filter(|_| !self.options.embedding.single_profile) {
            let id = part.get_bundle_identifier().unwrap_or_default();
            let fits = choice.candidates.iter().filter(|p| p.fits(&id));
            let best = fits.max_by_key(|p| (p.specificity(), p.expires()));
            self.own.push((id, best.unwrap_or(&choice.profile).clone()));
        }
        self.provisioning_files = self.own.iter().map(|(_, p)| p.clone()).collect();
        Ok(())
    }

    /// Signs every part, deepest first, each on its own (its insides are already signed).
    pub async fn sign_bundle(&self, bundle: &Bundle) -> Result<(), Error> {
        if self.options.mode == SignerMode::None {
            return Ok(());
        }
        bundle.check_programs()?;
        let parts = bundle.collect_bundles_sorted()?;
        let mut settings = SigningSettings::default();
        if let Some(cert) = &self.certificate {
            cert.load_into_signing_settings(&mut settings)?;
        }
        settings.set_for_notarization(false);
        settings.set_shallow(true);

        for part in &parts {
            log::info!("Signing bundle: {}", part.bundle_dir().display());
            self.sign_part(part, settings.clone())?;
        }
        if let Some(key) = self.certificate.as_ref().and_then(|cert| cert.key.as_ref()) {
            key.finish()?;
        }
        Ok(())
    }

    /// Unless ad hoc, an app or extension takes its entitlements from its own profile (or the first, if none
    /// is its own; with your own certificate, only with `single_profile`), fitted to its program; every other part
    /// gets none, or the custom ones with `single_profile`.
    fn sign_part(&self, part: &Bundle, mut settings: SigningSettings<'_>) -> Result<(), Error> {
        if *part.bundle_type() == BundleType::Unknown {
            if let Some(program) = part.names_a_program() {
                log::warn!("{program:?} can't be signed, so it's left as it came");
            }
            return Ok(());
        }
        if self.options.mode == SignerMode::Adhoc {
            UnifiedSigner::new(settings).sign_path_in_place(part.bundle_dir())?;
            return Ok(());
        }

        let mut entitlements = NO_ENTITLEMENTS.to_owned();
        let id = part.get_bundle_identifier();
        let own = self
            .provisioning_files
            .iter()
            .find(|p| id.is_some() && p.bundle_id() == id);
        let profile = match self.own.first() {
            None => own.or(self.provisioning_files.first()),
            Some((_, main)) => {
                let mine = self
                    .own
                    .iter()
                    .find(|(own_id, _)| id.as_ref() == Some(own_id));
                let main = self.options.embedding.single_profile.then_some(main);
                mine.map(|(_, p)| p).or(main)
            }
        };
        let profile = profile.filter(|_| part.bundle_type().should_have_entitlements());
        if let Some(profile) = profile {
            let mut profile = profile.clone();
            if let (Some(program), Some(id)) = (part.program()?, &id) {
                profile.merge_entitlements(program, id).ok();
                if let Some((_, groups)) =
                    self.keep_keychain.as_ref().filter(|(kept, _)| kept == id)
                {
                    profile.keep_keychain_groups(groups);
                }
                let is_app = self.own.first().is_some_and(|(app, _)| app == id);
                if let Some(app_id) = self.own_app_id.as_ref().filter(|_| is_app) {
                    profile.sign_as(app_id);
                }
            }
            std::fs::write(
                part.bundle_dir().join("embedded.mobileprovision"),
                &profile.data,
            )?;
            if let Ok(xml) = profile.entitlements_as_bytes() {
                entitlements = String::from_utf8_lossy(&xml).into_owned();
            }
        }
        let custom = self
            .options
            .custom_entitlements
            .as_ref()
            .filter(|_| self.options.embedding.single_profile);
        if let Some(custom) = custom {
            entitlements = String::from_utf8_lossy(&std::fs::read(custom)?).into_owned();
        }
        settings.set_entitlements_xml(SettingsScope::Main, entitlements)?;
        UnifiedSigner::new(settings).sign_path_in_place(part.bundle_dir())?;
        Ok(())
    }
}

/// The app and its extensions, deepest first: the parts with profiles of their own.
fn entitled_parts(bundle: &Bundle) -> Result<Vec<Bundle>, Error> {
    let mut parts = bundle.collect_bundles_sorted()?;
    parts.retain(|part| part.bundle_type().should_have_entitlements());
    Ok(parts)
}

/// One app or extension: its ID registered (named by its bundle name), its capabilities and app groups asked
/// for, and its profile fetched and put into it. App groups are named per team, as Apple wants group IDs
/// unique; a refresh asks for the names the app already has.
async fn register_part<S: DeveloperServices>(
    part: Bundle,
    app: &Bundle,
    apple: &S,
    team: &String,
    options: &SignerOptions,
    is_refresh: bool,
) -> Result<MobileProvision, Error> {
    let missing = |what: &str| Error::Other(format!("Failed to get {what}."));
    let program = part
        .program()?
        .ok_or_else(|| missing("bundle executable name"))?;
    let program = MachO::new(&program)?;
    let id = part
        .get_bundle_identifier()
        .ok_or_else(|| missing("bundle identifier"))?;
    let name = part.get_bundle_name().unwrap_or_else(|| id.clone());

    apple.ensure_app_id(team, &name, &id).await?;
    let app_id_id = apple
        .app_id_id(team, &id)
        .await?
        .ok_or_else(|| missing("ensured app ID"))?;
    if let Some(entitlements) = program.entitlements() {
        apple.request_capabilities(team, &id, entitlements).await?;
    }

    if let Some(groups) = program.app_groups_for_entitlements() {
        let mut group_ids = Vec::new();
        for group in groups.iter().filter(|g| g.starts_with("group.")) {
            let group = if is_refresh {
                group.clone()
            } else {
                format!("{group}.{team}")
            };
            group_ids.push(apple.ensure_app_group(team, &group, &group).await?);
        }
        let own_group = format!("group.{id}.{team}");
        if !group_ids.contains(&own_group) {
            group_ids.push(apple.ensure_app_group(team, &own_group, &own_group).await?);
        }
        // SideStore and AltStore read their groups' new names from here.
        if !is_refresh && matches!(options.app, SignerApp::SideStore | SignerApp::AltStore) {
            let renamed = groups
                .iter()
                .map(|g| Value::String(format!("{g}.{team}")))
                .collect();
            app.set_info_plist_key("ALTAppGroups", Value::Array(renamed))?;
        }
        apple
            .assign_app_groups(team, &app_id_id, &group_ids)
            .await?;
    }

    // An Apple TV app's extensions are Apple TV parts too: the app says which.
    let profile = apple.profile(team, &app_id_id, app.platform()).await?;
    tokio::fs::write(part.bundle_dir().join("embedded.mobileprovision"), &profile).await?;
    Ok(MobileProvision::load_with_bytes(profile)?)
}

/// The picture in `file`, told by what is in it: many a .png saved from the web is really a JPEG.
pub fn picture_in(file: &std::path::Path) -> Result<image::DynamicImage, Error> {
    let file = image::ImageReader::open(file)?.with_guessed_format()?;
    Ok(file.decode()?)
}

/// The new icon, cropped to fill a square, at the iPhone's and iPad's home-screen sizes, named in the
/// Info.plist in place of the app's own.
fn replace_icon(bundle: &Bundle, icon: &std::path::Path) -> Result<(), Error> {
    let picture = picture_in(icon)?;
    // Named as the Info.plist lists them, with the scale (and device) after.
    for (name, scale, side) in [
        ("FRIcon60x60", "@2x.png", 120),
        ("FRIcon76x76", "@2x~ipad.png", 152),
    ] {
        let square = picture.resize_to_fill(side, side, image::imageops::FilterType::Lanczos3);
        square.save_with_format(
            bundle.bundle_dir().join(format!("{name}{scale}")),
            image::ImageFormat::Png,
        )?;
    }
    let icons = |files: &[&str]| {
        let files = Value::Array(files.iter().map(|&f| Value::from(f)).collect());
        let primary = Dictionary::from_iter([
            ("CFBundleIconFiles".to_owned(), files),
            ("CFBundleIconName".to_owned(), Value::from("FRIcon")),
        ]);
        Value::Dictionary(Dictionary::from_iter([(
            "CFBundlePrimaryIcon".to_owned(),
            Value::Dictionary(primary),
        )]))
    };
    bundle.set_info_plist_key("CFBundleIcons", icons(&["FRIcon60x60"]))?;
    bundle.set_info_plist_key("CFBundleIcons~ipad", icons(&["FRIcon60x60", "FRIcon76x76"]))
}

/// Apple's developer services as the signer uses them, so the tests can use a mock in Apple's place.
trait DeveloperServices {
    async fn ensure_app_id(&self, team: &String, name: &String, id: &String) -> Result<(), Error>;
    async fn app_id_id(&self, team: &String, id: &String) -> Result<Option<String>, Error>;
    async fn request_capabilities(
        &self,
        team: &String,
        id: &String,
        entitlements: &Dictionary,
    ) -> Result<(), Error>;
    /// The group's ID with Apple.
    async fn ensure_app_group(
        &self,
        team: &String,
        name: &String,
        id: &String,
    ) -> Result<String, Error>;
    async fn assign_app_groups(
        &self,
        team: &String,
        app_id_id: &String,
        groups: &Vec<String>,
    ) -> Result<(), Error>;
    /// The profile file as Apple sends it.
    async fn profile(
        &self,
        team: &String,
        app_id_id: &String,
        platform: Platform,
    ) -> Result<Vec<u8>, Error>;
}

impl DeveloperServices for DeveloperSession {
    async fn ensure_app_id(&self, team: &String, name: &String, id: &String) -> Result<(), Error> {
        self.qh_ensure_app_id(team, name, id).await?;
        Ok(())
    }

    async fn app_id_id(&self, team: &String, id: &String) -> Result<Option<String>, Error> {
        Ok(self
            .qh_get_app_id(team, id)
            .await?
            .map(|found| found.app_id_id))
    }

    async fn request_capabilities(
        &self,
        team: &String,
        id: &String,
        entitlements: &Dictionary,
    ) -> Result<(), Error> {
        Ok(self
            .v1_request_capabilities_for_entitlements(team, id, entitlements)
            .await?)
    }

    async fn ensure_app_group(
        &self,
        team: &String,
        name: &String,
        id: &String,
    ) -> Result<String, Error> {
        Ok(self
            .qh_ensure_app_group(team, name, id)
            .await?
            .application_group)
    }

    async fn assign_app_groups(
        &self,
        team: &String,
        app_id_id: &String,
        groups: &Vec<String>,
    ) -> Result<(), Error> {
        self.qh_assign_app_group(team, app_id_id, groups).await?;
        Ok(())
    }

    async fn profile(
        &self,
        team: &String,
        app_id_id: &String,
        platform: Platform,
    ) -> Result<Vec<u8>, Error> {
        Ok(self
            .qh_get_profile(team, app_id_id, platform)
            .await?
            .provisioning_profile
            .encoded_profile
            .into())
    }
}

/// The ID an Apple ID signing gives an app: its own with the team's ID after it, added once (an app taken back off a
/// device already has it, and doubling it would make a second app with empty saves).
pub(crate) fn team_identifier(id: &str, team: &str) -> String {
    match team.is_empty() || id.ends_with(&format!(".{team}")) {
        true => id.to_owned(),
        false => format!("{id}.{team}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn team_id_added_once() {
        use super::team_identifier;
        assert_eq!(
            team_identifier("com.game.one", "TEAM123456"),
            "com.game.one.TEAM123456"
        );
        assert_eq!(
            team_identifier("com.game.one.TEAM123456", "TEAM123456"),
            "com.game.one.TEAM123456"
        );
        assert_eq!(
            team_identifier("com.game.one.OTHER12345", "TEAM123456"),
            "com.game.one.OTHER12345.TEAM123456"
        );
    }

    use super::*;
    use crate::{PlistInfoTrait, SignerOptions};
    use sidelight_core::{SettingsScope, SigningSettings, UnifiedSigner};
    use std::cell::{Cell, RefCell};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    /// Apple, played by a list: logs each call and answers at once.
    struct Apple {
        log: RefCell<Vec<String>>,
        profile: Vec<u8>,
        /// The app ID is never found.
        no_app_id: bool,
        /// A group's ID is its name, as the app's own default group then matches.
        group_ids_are_names: bool,
        /// The nth call (counting from 1) fails.
        fail_at: Option<usize>,
        calls: Cell<usize>,
    }

    impl Apple {
        fn new() -> Self {
            Self {
                log: RefCell::new(Vec::new()),
                profile: std::fs::read(fixture("profile.mobileprovision")).unwrap(),
                no_app_id: false,
                group_ids_are_names: false,
                fail_at: None,
                calls: Cell::new(0),
            }
        }

        fn call(&self, line: String) -> Result<(), Error> {
            self.calls.set(self.calls.get() + 1);
            self.log.borrow_mut().push(line);
            if self.fail_at == Some(self.calls.get()) {
                return Err(Error::Other("Apple said no".into()));
            }
            Ok(())
        }
    }

    impl DeveloperServices for Apple {
        async fn ensure_app_id(
            &self,
            team: &String,
            name: &String,
            id: &String,
        ) -> Result<(), Error> {
            self.call(format!("ensure app ID {team} {name:?} {id}"))
        }

        async fn app_id_id(&self, team: &String, id: &String) -> Result<Option<String>, Error> {
            self.call(format!("find app ID {team} {id}"))?;
            Ok((!self.no_app_id).then(|| format!("AID-{id}")))
        }

        async fn request_capabilities(
            &self,
            team: &String,
            id: &String,
            entitlements: &plist::Dictionary,
        ) -> Result<(), Error> {
            let keys: Vec<_> = entitlements.keys().cloned().collect();
            self.call(format!("capabilities {team} {id} {keys:?}"))
        }

        async fn ensure_app_group(
            &self,
            team: &String,
            name: &String,
            id: &String,
        ) -> Result<String, Error> {
            self.call(format!("ensure group {team} {name:?} {id}"))?;
            Ok(if self.group_ids_are_names {
                id.clone()
            } else {
                format!("GID-{id}")
            })
        }

        async fn assign_app_groups(
            &self,
            team: &String,
            app_id_id: &String,
            groups: &Vec<String>,
        ) -> Result<(), Error> {
            self.call(format!("assign {team} {app_id_id} {groups:?}"))
        }

        async fn profile(
            &self,
            team: &String,
            app_id_id: &String,
            platform: Platform,
        ) -> Result<Vec<u8>, Error> {
            let tv = if platform == Platform::Tvos {
                " (Apple TV)"
            } else {
                ""
            };
            self.call(format!("profile {team} {app_id_id}{tv}"))?;
            Ok(self.profile.clone())
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/sidelight-cli/tests/fixtures/signing")
            .join(name)
    }

    fn ad_hoc(path: &Path, groups: &[&str]) {
        let groups: String = groups
            .iter()
            .map(|g| format!("<string>{g}</string>"))
            .collect();
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
             <key>com.apple.security.application-groups</key><array>{groups}</array>\
             <key>get-task-allow</key><true/></dict></plist>"
        );
        let mut settings = SigningSettings::default();
        settings
            .set_entitlements_xml(SettingsScope::Main, xml)
            .unwrap();
        UnifiedSigner::new(settings)
            .sign_path_in_place(path)
            .unwrap();
    }

    /// The test app with an extension and a framework, each program given app groups.
    fn app(dir: &Path, groups: &[&str], extension_executable: bool) -> Bundle {
        let file = std::fs::File::open(fixture("UpdateTest.ipa")).unwrap();
        zip::ZipArchive::new(file).unwrap().extract(dir).unwrap();
        let app = dir.join("Payload/UpdateTest.app");
        let ext = app.join("PlugIns/Ext.appex");
        std::fs::create_dir_all(&ext).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".into(),
            "io.github.second-light.UpdateTest.ext".into(),
        );
        info.insert("CFBundleName".into(), "Ext".into());
        if extension_executable {
            info.insert("CFBundleExecutable".into(), "Ext".into());
        }
        plist::Value::Dictionary(info)
            .to_file_xml(ext.join("Info.plist"))
            .unwrap();
        std::fs::copy(fixture("Tweak.dylib"), ext.join("Ext")).unwrap();
        let fw = app.join("Frameworks/F.framework");
        std::fs::create_dir_all(&fw).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert("CFBundleIdentifier".into(), "f.fw".into());
        info.insert("CFBundleExecutable".into(), "F".into());
        plist::Value::Dictionary(info)
            .to_file_xml(fw.join("Info.plist"))
            .unwrap();
        std::fs::copy(fixture("Tweak.dylib"), fw.join("F")).unwrap();
        if !groups.is_empty() {
            if extension_executable {
                ad_hoc(&ext, &["group.ext"]);
            }
            ad_hoc(&app, groups);
        }
        Bundle::new(app).unwrap()
    }

    fn run(
        name: &str,
        apple: Apple,
        options: SignerOptions,
        refresh: bool,
        groups: &[&str],
        ext_exec: bool,
    ) -> String {
        let dir =
            std::env::temp_dir().join(format!("sidelight-register-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = app(&dir, groups, ext_exec);
        let mut signer = Signer::new(None, options);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let team = "TEAM123456".to_string();
        let result = rt.block_on(signer.register_with(&bundle, &apple, &team, refresh));
        let mut out = format!(
            "== {name}: {}\n",
            match result {
                Ok(()) => "ok".to_string(),
                Err(e) => format!("error: {e}"),
            }
        );
        for line in apple.log.borrow().iter() {
            writeln!(out, "{line}").unwrap();
        }
        writeln!(out, "profiles kept: {}", signer.provisioning_files.len()).unwrap();
        for p in &signer.provisioning_files {
            writeln!(out, "  for {:?}", p.bundle_id()).unwrap();
        }
        for b in bundle.collect_bundles_sorted().unwrap() {
            let profile = b.bundle_dir().join("embedded.mobileprovision");
            if profile.exists() {
                let same = std::fs::read(&profile).unwrap() == apple.profile;
                writeln!(
                    out,
                    "profile in {:?}, as Apple gave it {same}",
                    b.bundle_dir().file_name().unwrap()
                )
                .unwrap();
            }
        }
        let info = plist::Value::from_file(bundle.bundle_dir().join("Info.plist")).unwrap();
        let alt = info.as_dictionary().unwrap().get("ALTAppGroups");
        writeln!(
            out,
            "ALTAppGroups {alt:?}, id {:?}",
            bundle.get_bundle_identifier()
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    /// An Apple TV app's profiles are asked for as Apple TV ones, its extension's too; an iPhone app's aren't.
    #[test]
    fn apple_tv_apps_get_apple_tv_profiles() {
        let profiles = |tv: bool| {
            let dir = std::env::temp_dir()
                .join(format!("sidelight-tv-profile-{}-{tv}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let bundle = app(&dir, &[], true);
            if tv {
                bundle
                    .set_info_plist_key("DTPlatformName", "appletvos")
                    .unwrap();
            }
            let apple = Apple::new();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let options = SignerOptions::default();
            rt.block_on(Signer::new(None, options).register_with(
                &bundle,
                &apple,
                &"TEAM123456".into(),
                false,
            ))
            .unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            let log = apple.log.borrow();
            log.iter()
                .filter(|line| line.starts_with("profile"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let tv = profiles(true);
        assert_eq!(tv.len(), 2);
        assert!(
            tv.iter().all(|line| line.ends_with(" (Apple TV)")),
            "{tv:?}"
        );
        let phone = profiles(false);
        assert_eq!(phone.len(), 2);
        assert!(
            phone.iter().all(|line| !line.contains("Apple TV")),
            "{phone:?}"
        );
    }

    /// Signs the test app with your own profiles: `profiles` (App IDs, the first for the app) all fit the device.
    /// Gives each part's embedded profile's App ID by folder, and whether the add-on is still there.
    fn own(name: &str, profiles: &[&str], single: bool) -> (Vec<(String, Option<String>)>, bool) {
        let made = |id: &str| {
            let mut entitlements = plist::Dictionary::new();
            entitlements.insert(
                "application-identifier".into(),
                format!("ABCDE12345.{id}").into(),
            );
            let fields = [
                ("Entitlements", Value::Dictionary(entitlements)),
                ("UUID", Value::from(id)),
            ];
            MobileProvision::load_with_bytes(sidelight_core::test_profile(&fields)).unwrap()
        };
        let candidates: Vec<_> = profiles.iter().map(|id| made(id)).collect();
        let main = candidates[0].clone();
        let app_id = profiles[0].replace('*', "io.github.second-light.UpdateTest");
        let choice = crate::own_certificate::Choice {
            signed_as: main.signed_as(&app_id).unwrap(),
            profile: main,
            app_id,
            until: std::time::SystemTime::now(),
            candidates,
        };
        let dir =
            std::env::temp_dir().join(format!("sidelight-own-sign-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = app(&dir, &[], true);
        let mut options = SignerOptions {
            custom_identifier: Some(choice.app_id.clone()),
            ..Default::default()
        };
        options.embedding.single_profile = single;
        let mut signer = Signer::new(None, options);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(signer.modify_bundle(&bundle, &Some("ABCDE12345".into())))
            .unwrap();
        signer.use_own_profiles(&bundle, &choice).unwrap();
        rt.block_on(signer.sign_bundle(&bundle)).unwrap();
        let mut embedded = Vec::new();
        for part in entitled_parts(&bundle).unwrap() {
            let file = part.bundle_dir().join("embedded.mobileprovision");
            let id = std::fs::read(&file).ok().map(|b| {
                MobileProvision::load_with_bytes(b)
                    .unwrap()
                    .bundle_id()
                    .unwrap()
            });
            embedded.push((
                part.bundle_dir()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                id,
            ));
        }
        let ext_kept = bundle.bundle_dir().join("PlugIns/Ext.appex").exists();
        let _ = std::fs::remove_dir_all(&dir);
        (embedded, ext_kept)
    }

    /// An app 1.3.0 put on this Mac under a one-app profile's ID is found there with the App ID it was signed as, so
    /// installing it again updates it in place; a folder that can't be read is an error.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn an_earlier_copy_on_this_mac_is_found_and_updated() {
        use crate::own_certificate::remembered;
        use crate::{InstalledCopy, device, installs};
        let dir = crate::Stage::new("mac-copy").unwrap();
        let bundle = app(dir.path(), &[], true);
        let own_id = bundle.get_bundle_identifier().unwrap();
        bundle
            .set_info_plist_key("CFBundleIdentifier", "com.seller.app")
            .unwrap();
        let mut settings = SigningSettings::default();
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                   <key>application-identifier</key><string>ABCDE12345.com.seller.app</string></dict></plist>";
        settings
            .set_entitlements_xml(SettingsScope::Main, xml)
            .unwrap();
        UnifiedSigner::new(settings)
            .sign_path_in_place(bundle.bundle_dir())
            .unwrap();

        let root = dir.path().join("iOS");
        let ids = [own_id.clone(), "com.seller.app".to_string()];
        assert!(device::mac_infos(&root, &ids).unwrap().is_empty()); // no iPhone app here yet
        device::put_on_mac(&root, bundle.bundle_dir())
            .await
            .unwrap();
        let there = device::mac_infos(&root, &ids).unwrap();
        let [copy] = &there[..] else {
            panic!("{there:?}")
        };
        let copy = InstalledCopy::of_info(copy).unwrap();
        assert_eq!(copy.id, "com.seller.app");
        assert_eq!(copy.signed_as, "ABCDE12345.com.seller.app");

        // Its record, made from the app as signed, is of that copy, and says whose it is.
        installs::remember(dir.path(), "MAC", &own_id, bundle.bundle_dir()).unwrap();
        let kept = installs::on_device(dir.path(), "MAC");
        assert!(installs::kept_of(&kept, &copy).is_some());
        assert_eq!(remembered(&kept, &own_id)[0].same, installs::Same::Yes);

        let file = dir.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(device::mac_infos(&file, &ids).is_err());
    }

    /// A signing cut short (a crash, a flat battery) leaves each program whole, and the half it was writing never
    /// becomes part of the app: iOS refuses one with a file its signature lists missing.
    #[tokio::test]
    async fn a_signing_cut_short_leaves_an_app_that_can_be_signed_again() {
        let stage = crate::Stage::new("sign-cut").unwrap();
        let bundle = app(stage.path(), &[], true);
        let programs = [
            "UpdateTest",
            "PlugIns/Ext.appex/Ext",
            "Frameworks/F.framework/F",
        ];
        let programs = programs.map(|p| bundle.bundle_dir().join(p));
        // The old file under a second name: a program written over in place changes there too.
        let old: Vec<_> = programs
            .iter()
            .zip(["1", "2", "3"])
            .map(|(program, name)| {
                let kept = stage.path().join(name);
                std::fs::hard_link(program, &kept).unwrap();
                (std::fs::read(program).unwrap(), kept)
            })
            .collect();
        let halves = programs
            .each_ref()
            .map(|p| p.with_extension("signing-part"));
        for half in &halves {
            std::fs::copy(fixture("Tweak.dylib"), half).unwrap();
        }

        let signer = Signer::new(None, SignerOptions::default());
        signer.sign_bundle(&bundle).await.unwrap();

        for (program, (before, kept)) in programs.iter().zip(old) {
            assert!(std::fs::read(program).unwrap() != before, "{program:?}");
            assert!(std::fs::read(kept).unwrap() == before, "{program:?}");
        }
        assert!(!halves.iter().any(|half| half.exists()));
        for part in ["", "PlugIns/Ext.appex", "Frameworks/F.framework"] {
            let list = bundle.bundle_dir().join(part);
            let list = std::fs::read_to_string(list.join("_CodeSignature/CodeResources"));
            assert!(!list.unwrap().contains("signing-part"), "{part}");
        }
    }

    /// A framework is always signed, so one holding no program ends the signing with an error, not the whole app.
    #[tokio::test]
    async fn a_framework_that_is_a_static_library_is_refused() {
        let stage = crate::Stage::new("sign-static").unwrap();
        let bundle = app(stage.path(), &[], true);
        let framework = bundle.bundle_dir().join("Frameworks/F.framework");
        assert!(framework.is_dir(), "the test app's own framework");
        std::fs::write(framework.join("F"), crate::bundle::tests::static_library()).unwrap();
        let signed = Signer::new(None, SignerOptions::default());
        let refused = signed.sign_bundle(&bundle).await.unwrap_err().to_string();
        assert!(refused.contains("no program inside"), "{refused}");
    }

    /// A damaged or hand-made app gives an error: no number in a program's header may end Sidelight itself.
    #[test]
    fn a_program_with_a_spoiled_header_never_ends_the_signing_app() {
        let stage = crate::Stage::new("sign-spoiled").unwrap();
        let at = stage.path().join("Spoiled.dylib");
        let signer = UnifiedSigner::new(SigningSettings::default());
        let unsigned = std::fs::read(crate::bundle::tests::TWEAK).unwrap();
        let mut stops = Vec::new();
        for good in [unsigned, crate::bundle::tests::signed_library().0] {
            let number = |at: usize| u32::from_le_bytes(good[at..at + 4].try_into().unwrap());
            for place in (0..32 + number(20) as usize).step_by(4) {
                let was = number(place);
                for spoiled in [0, 1, was ^ 16, was ^ 0x4000, i32::MAX as u32, u32::MAX] {
                    let mut file = good.clone();
                    file[place..place + 4].copy_from_slice(&spoiled.to_le_bytes());
                    std::fs::write(&at, file).unwrap();
                    let signing =
                        std::panic::AssertUnwindSafe(|| signer.sign_macho(&at, &at).is_ok());
                    if std::panic::catch_unwind(signing).is_err() {
                        stops.push((place, spoiled));
                    }
                }
            }
        }
        assert!(stops.is_empty(), "{stops:?}");
    }

    /// A device refuses a program another team signed, whatever kind of folder holds it: a test runner keeps its tests
    /// in an `.xctest`, with frameworks of their own, and a tweak can bring a `.bundle` with one.
    #[tokio::test]
    async fn every_folder_with_a_program_is_signed() {
        let stage = crate::Stage::new("sign-kinds").unwrap();
        let bundle = app(stage.path(), &[], true);
        let part = |folder: &str, program: &[u8]| {
            let folder = bundle.bundle_dir().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let info = [
                // As a test runner built by Xcode has it: the app's own ID.
                ("CFBundleIdentifier", "io.github.second-light.UpdateTest"),
                ("CFBundleExecutable", "Program"),
            ];
            let info = info.map(|(key, value)| (key.to_owned(), Value::from(value)));
            Value::Dictionary(info.into_iter().collect())
                .to_file_xml(folder.join("Info.plist"))
                .unwrap();
            std::fs::write(folder.join("Program"), program).unwrap();
            folder
        };
        let program = std::fs::read(fixture("Tweak.dylib")).unwrap();
        let signed = [
            "PlugIns/Tests.xctest",
            "PlugIns/Tests.xctest/Frameworks/Lib.framework",
            "Tweak.bundle",
            "Frameworks/Code.bundle",
            "Other/Part.plugin",
            "Frameworks/Engine",
        ]
        .map(|folder| part(folder, &program));
        let resources = part("Resources.bundle", b"no program");

        let options = SignerOptions {
            custom_identifier: Some("com.example.new".into()),
            ..Default::default()
        };
        let mut signer = Signer::new(None, options);
        signer.modify_bundle(&bundle, &None).await.unwrap();
        signer.sign_bundle(&bundle).await.unwrap();

        for folder in signed {
            let now = std::fs::read(folder.join("Program")).unwrap();
            assert!(now != program, "{folder:?} keeps its old signature");
            assert!(
                folder.join("_CodeSignature/CodeResources").is_file(),
                "{folder:?}"
            );
            assert!(
                !folder.join("embedded.mobileprovision").exists(),
                "{folder:?}"
            );
        }
        let kept = std::fs::read(resources.join("Program")).unwrap();
        assert_eq!(kept, b"no program");
        assert!(!resources.join("_CodeSignature").exists());
        assert_eq!(entitled_parts(&bundle).unwrap().len(), 2, "no App ID each");
    }

    fn named(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        pairs
            .iter()
            .map(|(f, id)| (f.to_string(), Some(id.to_string())))
            .collect()
    }

    #[test]
    fn chosen_addons_are_left_out_of_the_bundle() {
        let dir = std::env::temp_dir().join(format!("sidelight-addons-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = app(&dir, &[], true);
        let options = SignerOptions {
            removed_addons: vec!["Ext.appex".into()],
            ..Default::default()
        };
        let mut signer = Signer::new(None, options);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(signer.modify_bundle(&bundle, &Some("ABCDE12345".into())))
            .unwrap();
        let left: Vec<_> = entitled_parts(&bundle)
            .unwrap()
            .iter()
            .map(|p| {
                p.bundle_dir()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let gone = !bundle.bundle_dir().join("PlugIns").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(gone);
        assert_eq!(left, ["UpdateTest.app"]);
    }

    /// A Watch app with a widget inside it, IDs as the phone app's plus `.watch` and `.watch.widget`; the Watch app's folder.
    fn add_watch_app(bundle: &Bundle) -> std::path::PathBuf {
        let main = bundle.get_bundle_identifier().unwrap();
        let watch = bundle.bundle_dir().join("Watch/Watch.app");
        for (folder, id) in [
            (watch.clone(), format!("{main}.watch")),
            (
                watch.join("PlugIns/Widget.appex"),
                format!("{main}.watch.widget"),
            ),
        ] {
            std::fs::create_dir_all(&folder).unwrap();
            let mut info = plist::Dictionary::new();
            info.insert("CFBundleIdentifier".into(), id.into());
            info.insert("CFBundleExecutable".into(), "Program".into());
            plist::Value::Dictionary(info)
                .to_file_xml(folder.join("Info.plist"))
                .unwrap();
            std::fs::copy(fixture("Tweak.dylib"), folder.join("Program")).unwrap();
        }
        watch
    }

    #[test]
    fn a_chosen_watch_app_is_left_out_with_its_own_extensions() {
        let dir = std::env::temp_dir().join(format!("sidelight-watch-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = app(&dir, &[], true);
        add_watch_app(&bundle);
        let named = |bundle: &Bundle| {
            let mut names: Vec<_> = entitled_parts(bundle)
                .unwrap()
                .iter()
                .map(|p| {
                    p.bundle_dir()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        };
        assert!(named(&bundle).contains(&"Watch.app".to_owned()));
        let options = SignerOptions {
            removed_addons: vec!["Watch/Watch.app".into(), "Ext.appex".into()],
            ..Default::default()
        };
        let mut signer = Signer::new(None, options);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(signer.modify_bundle(&bundle, &Some("ABCDE12345".into())))
            .unwrap();
        let left = named(&bundle);
        let gone = !bundle.bundle_dir().join("Watch").exists()
            && !bundle.bundle_dir().join("PlugIns").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(gone);
        assert_eq!(left, ["UpdateTest.app"]);
    }

    #[tokio::test]
    async fn a_watch_apps_widgets_are_registered_under_the_new_id() {
        let dir = std::env::temp_dir().join(format!("sidelight-watch-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = app(&dir, &[], true);
        let main = bundle.get_bundle_identifier().unwrap();
        add_watch_app(&bundle);
        let mut signer = Signer::new(None, SignerOptions::default());
        let team = "TEAM123456".to_owned();
        signer
            .modify_bundle(&bundle, &Some(team.clone()))
            .await
            .unwrap();
        let apple = Apple::new();
        signer
            .register_with(&bundle, &apple, &team, false)
            .await
            .unwrap();
        let prefix = format!("profile {team} AID-");
        let mut asked: Vec<String> = apple
            .log
            .borrow()
            .iter()
            .filter_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        asked.sort();
        let new = format!("{main}.{team}");
        let mut expected = vec![
            new.clone(),
            format!("{new}.ext"),
            format!("{new}.watch"),
            format!("{new}.watch.widget"),
        ];
        expected.sort();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(asked, expected);
    }

    #[test]
    fn own_wildcard_signs_every_part() {
        let (embedded, kept) = own("wild", &["*"], false);
        assert!(kept);
        assert_eq!(
            embedded,
            named(&[("Ext.appex", "*"), ("UpdateTest.app", "*")])
        );
    }

    #[test]
    fn own_fixed_profile_keeps_addon() {
        let (embedded, kept) = own("kept", &["com.seller.app"], false);
        assert!(kept);
        let both = [
            ("Ext.appex", "com.seller.app"),
            ("UpdateTest.app", "com.seller.app"),
        ];
        assert_eq!(embedded, named(&both));
    }

    #[test]
    fn own_addon_profile_used() {
        let (embedded, _) = own("addon", &["com.seller.app", "com.seller.app.ext"], false);
        assert_eq!(
            embedded,
            named(&[
                ("Ext.appex", "com.seller.app.ext"),
                ("UpdateTest.app", "com.seller.app")
            ])
        );
    }

    #[test]
    fn own_single_profile_keeps_addons() {
        let (embedded, kept) = own("single", &["com.seller.app"], true);
        assert!(kept);
        assert_eq!(
            embedded,
            named(&[
                ("Ext.appex", "com.seller.app"),
                ("UpdateTest.app", "com.seller.app")
            ])
        );
    }

    #[test]
    fn registers_each_app_and_extension() {
        use crate::{SignerApp as App, SignerMode as Mode};
        let app = |app: App| SignerOptions {
            app,
            ..Default::default()
        };
        let mode = |mode: Mode| SignerOptions {
            mode,
            ..Default::default()
        };
        let plain = SignerOptions::default;
        let named = || Apple {
            group_ids_are_names: true,
            ..Apple::new()
        };
        const GROUPS: &[&str] = &["group.a", "other.b", "group.c"];
        const OWN: &[&str] = &["group.io.github.second-light.UpdateTest"];
        let mut out = String::new();
        out += &run("no groups", Apple::new(), plain(), false, &[], true);
        out += &run("groups", Apple::new(), plain(), false, GROUPS, true);
        out += &run(
            "groups, SideStore",
            Apple::new(),
            app(App::SideStore),
            false,
            GROUPS,
            true,
        );
        out += &run(
            "groups, AltStore",
            Apple::new(),
            app(App::AltStore),
            false,
            GROUPS,
            true,
        );
        out += &run(
            "groups, SideStore, refresh",
            Apple::new(),
            app(App::SideStore),
            true,
            GROUPS,
            true,
        );
        out += &run(
            "groups named by Apple as asked",
            named(),
            plain(),
            false,
            GROUPS,
            true,
        );
        out += &run(
            "own default group listed",
            named(),
            plain(),
            false,
            OWN,
            true,
        );
        let mut single = app(App::SideStore);
        single.embedding.single_profile = true;
        out += &run("one profile", Apple::new(), single, false, GROUPS, true);
        out += &run(
            "no app ID",
            Apple {
                no_app_id: true,
                ..Apple::new()
            },
            plain(),
            false,
            GROUPS,
            true,
        );
        out += &run(
            "extension without a program",
            Apple::new(),
            plain(),
            false,
            &[],
            false,
        );
        for at in [1, 4, 6] {
            let failing = Apple {
                fail_at: Some(at),
                ..Apple::new()
            };
            out += &run(
                &format!("call {at} fails"),
                failing,
                app(App::SideStore),
                false,
                GROUPS,
                true,
            );
        }
        out += &run(
            "ad hoc",
            Apple::new(),
            mode(Mode::Adhoc),
            false,
            GROUPS,
            true,
        );
        out += &run(
            "no change",
            Apple::new(),
            mode(Mode::None),
            false,
            GROUPS,
            true,
        );

        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signing-tools/register.txt");
        if std::env::var("SIDELIGHT_RECORD_TOOLS").as_deref() == Ok("1")
            && std::fs::read_to_string(&path).ok().as_deref() != Some(out.as_str())
        {
            std::fs::write(&path, &out).unwrap();
            panic!(
                "recorded register.txt: read its difference, then run again without SIDELIGHT_RECORD_TOOLS"
            );
        }
        let want = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        for (i, (w, g)) in want.lines().zip(out.lines()).enumerate() {
            assert_eq!(w, g, "register.txt differs, line {}", i + 1);
        }
        assert_eq!(want.lines().count(), out.lines().count());
    }
}
