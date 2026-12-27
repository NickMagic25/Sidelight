//! The app to transfer: what the lists here know of it, how it was signed in the server's words, and its original file.
//!
//! An app App Updates follows has its signing options recorded. One that is only refreshed hasn't, so they're read from
//! the signed copy kept for it. That copy is only looked at: it's never what the server gets.
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use plist::{Dictionary, Value};
use serde_json::{Map, json};
use sidelight_core::MobileProvision;
use sidelight_store::{AccountStore, AppUpdates, AppVersion, FollowedApp, Signer};
use sidelight_utils::github_releases::{Asset, page_from_link, shape, tag_is_installed};
use sidelight_utils::{Package, PlistInfoTrait, SignerApp, SignerMode, SignerOptions, addons};

use super::super::api::{App, Options, Platform};

/// Why an app can't be transferred as it is. Nothing was asked of the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// It's on neither list any more.
    Gone,
    /// It's on this Mac, which a server never signs for.
    Mac,
    /// Its team or its original identifier isn't known here.
    Unknown,
    /// Signed with a certificate of the person's own.
    Certificate,
    /// Not signed with an Apple Account.
    NotSigned,
    /// It holds a copy of the signing certificate and its key.
    Key,
    /// An icon was chosen, and only the signed copy still has it.
    Icon,
    /// LiveContainer with its one profile turned off: the server always gives it one.
    Profiles,
    /// The server takes no such name.
    Name,
    /// The server takes no such version.
    Version,
    /// Add-ons were left out, and the server doesn't list this file's add-ons.
    Addons,
    /// A signing file chosen for it is no longer here, or of a type the server doesn't take.
    FileGone(String),
}

/// A file its signing needs, by the server's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Icon,
    Entitlements,
    Tweak,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Icon => "icon",
            Kind::Entitlements => "entitlements",
            Kind::Tweak => "tweak",
        }
    }

    /// Whether the server takes this type of file for it. The desktop takes a few more.
    fn takes(self, file: &Path) -> bool {
        let endings: &[&str] = match self {
            Kind::Icon => &["png"],
            Kind::Entitlements => &["plist", "entitlements"],
            Kind::Tweak => &["dylib", "deb"],
        };
        let ending = file.extension().unwrap_or_default();
        endings
            .iter()
            .any(|known| ending.eq_ignore_ascii_case(known))
    }
}

/// The add-ons left out of it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LeftOut {
    These(Vec<String>),
    /// All but the ones the signed copy has.
    AllBut(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    pub udid: String,
    /// The device's name here.
    pub device: String,
    pub apple_tv: bool,
    pub name: String,
    pub original_id: String,
    pub installed_id: String,
    pub team: String,
    /// The version of the file it was installed from.
    pub version: AppVersion,
    /// That file's checksum, when it's known.
    pub sha256: Option<String>,
    /// The signed copy Auto Refresh keeps.
    pub kept: Option<PathBuf>,
    /// When that copy's profile ends.
    pub expires: Option<DateTime<Utc>>,
    pub followed: Option<Box<FollowedApp>>,
    /// Its signing options come from App Updates' record, not from the signed copy.
    pub recorded: bool,
    /// The signed copy holds what tweaks need, and nothing says who put it there.
    pub tweaked: bool,
    /// In the server's words, but for the name, the add-ons and the files.
    options: Map<String, serde_json::Value>,
    name_given: Option<String>,
    left_out: LeftOut,
    pub files: Vec<(Kind, PathBuf)>,
}

fn info(app: &Path) -> Option<Dictionary> {
    plist::from_file(app.join("Info.plist")).ok()
}

fn text(info: &Dictionary, key: &str) -> Option<String> {
    Some(info.get(key)?.as_string()?.to_owned())
}

/// The identifier of the signed copy in the folder `app`.
pub fn copy_id(app: &Path) -> Option<String> {
    text(&info(app)?, "CFBundleIdentifier")
}

/// The ID without the team at its end.
fn without_team<'a>(id: &'a str, team: &str) -> &'a str {
    id.strip_suffix(team)
        .and_then(|id| id.strip_suffix('.'))
        .unwrap_or(id)
}

/// `last_sha256` is the newest file App Updates saw. It's the installed one's only while that is the newest, and only a
/// real checksum when the page gave one.
fn checksum(app: &FollowedApp) -> Option<String> {
    let sum = &app.last_sha256;
    let real = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
    let installed = app.last_version.as_ref() == Some(&app.installed);
    (app.checksummed && installed && real).then(|| sum.to_lowercase())
}

impl Subject {
    /// The app the device `udid` has under `installed_id`, from the lists in the data folder.
    pub fn read(data: &Path, udid: &str, installed_id: &str) -> Result<Self, Stop> {
        let store = AccountStore::load_sync(&Some(data.join("accounts.json"))).ok();
        let phone = store.as_ref().and_then(|s| s.get_refresh_device(udid));
        if phone.is_some_and(|phone| phone.is_mac) {
            return Err(Stop::Mac);
        }
        let kept = phone.and_then(|phone| {
            let mut apps = phone.apps.iter();
            apps.find(|app| super::is_kept(app, installed_id))
        });
        let list = AppUpdates::load(&data.join("app_updates.json"));
        let followed = list
            .apps
            .into_iter()
            .find(|app| app.udid == udid && app.installed_id == installed_id);
        if kept.is_none() && followed.is_none() {
            return Err(Stop::Gone);
        }
        let installs = sidelight_utils::installs::on_device(data, udid);
        let put = installs.iter().rev().find(|k| k.copy.id == installed_id);

        // The kept copy's profile is the one last put on the device.
        let folder = kept.map(|kept| kept.path.as_path());
        let profile = folder.and_then(|app| {
            MobileProvision::load_with_path(app.join("embedded.mobileprovision")).ok()
        });
        let team = (profile.as_ref().and_then(|p| p.team()).map(str::to_owned))
            .or_else(|| followed.as_ref().map(|f| f.team.clone()))
            .filter(|team| !team.is_empty())
            .or_else(|| Some(put?.copy.signed_as.split_once('.')?.0.to_owned()))
            .ok_or(Stop::Unknown)?;
        let original_id = (kept.and_then(|kept| kept.original_bundle_id.clone()))
            .or_else(|| followed.as_ref().map(|f| f.original_id.clone()))
            .or_else(|| put.map(|put| put.original_id.clone()))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| without_team(installed_id, &team).to_owned());

        let copy = folder.and_then(info);
        let record = followed.as_ref().filter(|f| f.options.is_object());
        let record = record.and_then(|f| {
            let options = serde_json::from_value::<SignerOptions>(f.options.clone()).ok()?;
            Some((f, options))
        });
        let name = (kept.and_then(|kept| kept.name.clone()))
            .or_else(|| followed.as_ref().map(|f| f.name.clone()))
            .unwrap_or_else(|| original_id.clone());
        let version = match (&followed, &copy) {
            (Some(followed), _) => followed.installed.clone(),
            (None, Some(copy)) => AppVersion {
                short: text(copy, "CFBundleShortVersionString").unwrap_or_default(),
                build: text(copy, "CFBundleVersion").unwrap_or_default(),
            },
            (None, None) => return Err(Stop::Unknown),
        };
        let mut subject = Self {
            udid: udid.to_owned(),
            device: match (phone, &followed) {
                (Some(phone), _) => phone.shown_name().to_owned(),
                (None, Some(followed)) => followed.shown_device().to_owned(),
                (None, None) => String::new(),
            },
            apple_tv: phone.is_some_and(|p| p.apple_tv)
                || followed.as_ref().is_some_and(|f| f.apple_tv),
            name,
            original_id,
            installed_id: installed_id.to_owned(),
            team,
            version,
            sha256: followed.as_ref().and_then(checksum),
            kept: kept.map(|kept| kept.path.clone()),
            expires: profile.as_ref().map(|profile| profile.expires().into()),
            recorded: record.is_some(),
            tweaked: false,
            options: Map::new(),
            name_given: None,
            left_out: LeftOut::These(Vec::new()),
            files: Vec::new(),
            followed: None,
        };
        // Anything but the server's own way of naming it has to be said.
        if installed_id != format!("{}.{}", subject.original_id, subject.team) {
            subject
                .options
                .insert("identifier".into(), installed_id.into());
        }
        match (record, folder, copy) {
            (Some((followed, options)), ..) => subject.from_record(followed, options)?,
            (None, Some(folder), Some(copy)) => subject.from_copy(folder, &copy)?,
            _ => return Err(Stop::Unknown),
        }
        subject.followed = followed.map(Box::new);
        Ok(subject)
    }

    fn turn_on(&mut self, switches: &[(bool, &str)]) {
        for (_, key) in switches.iter().filter(|(on, _)| *on) {
            self.options.insert((*key).to_owned(), true.into());
        }
    }

    fn from_record(&mut self, app: &FollowedApp, options: SignerOptions) -> Result<(), Stop> {
        if matches!(app.signer, Signer::Certificate(_)) {
            return Err(Stop::Certificate);
        }
        if options.mode != SignerMode::Pem {
            return Err(Stop::NotSigned);
        }
        // They get the desktop's own certificate and key at each signing, which the server doesn't have.
        if matches!(
            options.app,
            SignerApp::SideStore | SignerApp::AltStore | SignerApp::LiveContainerAndSideStore
        ) {
            return Err(Stop::Key);
        }
        if options.app == SignerApp::LiveContainer && !options.embedding.single_profile {
            return Err(Stop::Profiles);
        }
        // `remove_url_schemes` has never changed anything, so there's nothing of it to carry over.
        let features = &options.features;
        let single = options.embedding.single_profile;
        self.turn_on(&[
            (features.support_minimum_os_version, "olderVersions"),
            (features.support_file_sharing, "fileSharing"),
            (features.support_ipad_fullscreen, "ipadFullScreen"),
            (features.support_game_mode, "gameMode"),
            (features.support_pro_motion, "proMotion"),
            (features.support_liquid_glass, "liquidGlass"),
            (features.support_ellekit, "ellekit"),
            (single, "singleProfile"),
        ]);
        if let Some(name) = options.custom_name {
            let fits = !name.is_empty()
                && name == name.trim()
                && name.chars().count() <= 60
                && !name.chars().any(char::is_control);
            self.name_given = Some(name).filter(|_| fits);
            if !fits {
                return Err(Stop::Name);
            }
        }
        if let Some(version) = app.typed_version.clone().or(options.custom_version) {
            let fits =
                (1..=64).contains(&version.len()) && version.bytes().all(|b| b.is_ascii_graphic());
            if !fits {
                return Err(Stop::Version);
            }
            self.options.insert("version".into(), version.into());
        }
        self.left_out = LeftOut::These(options.removed_addons);
        let tweaks = options.tweaks.unwrap_or_default();
        // Entitlements count only with one profile for everything.
        let entitlements = options.custom_entitlements.filter(|_| single);
        self.files = (options
            .custom_icon
            .map(|file| (Kind::Icon, file))
            .into_iter())
        .chain(entitlements.map(|file| (Kind::Entitlements, file)))
        .chain(tweaks.into_iter().map(|file| (Kind::Tweak, file)))
        .collect();
        // A framework or bundle is a folder, which the server takes only zipped.
        let fits = |(kind, file): &&(Kind, PathBuf)| file.is_file() && kind.takes(file);
        match self.files.iter().find(|file| !fits(file)) {
            Some((_, gone)) => {
                let name = gone.file_name().unwrap_or_default().to_string_lossy();
                Err(Stop::FileGone(crate::server::plain(&name, 60)))
            }
            None => Ok(()),
        }
    }

    /// Reads the options back from the signed copy. A switch that is already so in the original says the same again.
    fn from_copy(&mut self, folder: &Path, copy: &Dictionary) -> Result<(), Stop> {
        let holds_key = |app: &Path| app.join("ALTCertificate.p12").exists();
        let frameworks = folder.join("Frameworks");
        if holds_key(folder) || holds_key(&frameworks.join("SideStoreApp.framework")) {
            return Err(Stop::Key);
        }
        if folder.join("FRIcon60x60@2x.png").exists() {
            return Err(Stop::Icon);
        }
        let on = |key: &str| copy.get(key).and_then(Value::as_boolean) == Some(true);
        let oldest = text(copy, "MinimumOSVersion").as_deref() == Some("7.0");
        let glass = copy
            .get("UIDesignRequiresCompatibility")
            .and_then(Value::as_boolean)
            == Some(false);
        // With one profile for everything, the add-ons have the app's own.
        let uuid = |part: &Path| {
            let profile = MobileProvision::load_with_path(part.join("embedded.mobileprovision"));
            profile.ok().map(|profile| profile.uuid().to_owned())
        };
        let has = addons::folders(folder);
        let main = uuid(folder);
        let single = main.is_some()
            && (has.iter()).any(|addon| uuid(&folder.join("PlugIns").join(addon)) == main);
        let container = SignerApp::from_bundle_identifier(Some(&self.original_id));
        if container == SignerApp::LiveContainer && !has.is_empty() && !single {
            return Err(Stop::Profiles);
        }
        self.turn_on(&[
            (oldest, "olderVersions"),
            (
                on("UIFileSharingEnabled") && on("UISupportsDocumentBrowser"),
                "fileSharing",
            ),
            (on("UIRequiresFullScreen"), "ipadFullScreen"),
            (on("GCSupportsGameMode"), "gameMode"),
            (on("CADisableMinimumFrameDurationOnPhone"), "proMotion"),
            (glass, "liquidGlass"),
            (single, "singleProfile"),
        ]);
        self.tweaked = frameworks.join("CydiaSubstrate.framework").exists();
        self.left_out = LeftOut::AllBut(has);
        // Sidelight gives an app both names at once.
        let shown = text(copy, "CFBundleDisplayName");
        self.name_given = shown.filter(|name| {
            Some(name) == text(copy, "CFBundleName").as_ref()
                && !name.is_empty()
                && name == name.trim()
                && name.chars().count() <= 60
                && !name.chars().any(char::is_control)
        });
        Ok(())
    }

    /// Still the same app, signed the same way. What App Updates notes at each look doesn't count, nor does a refresh.
    pub fn same(&self, other: &Self) -> bool {
        let followed = |subject: &Self| subject.followed.as_deref().map(super::mark);
        let plain = |subject: &Self| Self {
            followed: None,
            sha256: None,
            expires: None,
            ..subject.clone()
        };
        plain(self) == plain(other) && followed(self) == followed(other)
    }

    /// Its signing options for `app` in the server's library, but for the files, which come with IDs of their own.
    pub fn options(&self, app: &App) -> Result<Map<String, serde_json::Value>, Stop> {
        let mut options = self.options.clone();
        // A recorded name is always sent, as it changes more than the name shown. One read from the copy may be the app's
        // own, which the library knows.
        let own = |name: &&String| !self.recorded && **name == app.name;
        if let Some(name) = self.name_given.as_ref().filter(|name| !own(name)) {
            options.insert("name".into(), json!(name));
        }
        let known = app.addons.as_deref();
        let mut out: Vec<&String> = match (&self.left_out, known) {
            (LeftOut::These(out), _) if out.is_empty() => Vec::new(),
            (LeftOut::These(out), Some(known)) => {
                known.iter().filter(|addon| out.contains(addon)).collect()
            }
            (LeftOut::AllBut(has), Some(known)) => {
                known.iter().filter(|addon| !has.contains(addon)).collect()
            }
            (_, None) => return Err(Stop::Addons),
        };
        out.sort();
        out.dedup();
        if !out.is_empty() {
            options.insert("removedAddons".into(), json!(out));
        }
        Ok(options)
    }

    /// Its original in the library: the very file where its checksum is known, else the same app and version for the same
    /// kind of device. Where the server doesn't say the kind, only a file that's the one candidate will do. One that may
    /// hold tweaks of the person's needs its file looked at first.
    pub fn in_library<'a>(&self, apps: &'a [App]) -> Option<&'a App> {
        let mut same = apps.iter().filter(|app| app.bundle_id == self.original_id);
        if let Some(sum) = &self.sha256 {
            return same.find(|app| app.id == *sum);
        }
        if self.tweaked {
            return None;
        }
        let fits = |app: &&App| {
            app.version == self.version.short
                && (app.build.is_empty() || app.build == self.version.build)
                && (app.platform).is_none_or(|kind| (kind == Platform::Tv) == self.apple_tv)
        };
        let fitting: Vec<&App> = same.filter(fits).collect();
        let known = fitting.iter().find(|app| app.platform.is_some());
        match (known, &fitting[..]) {
            (Some(app), _) | (None, [app]) => Some(app),
            _ => None,
        }
    }

    /// Whether its page or source may still have the file it came from.
    pub fn has_place(&self) -> bool {
        self.followed
            .as_ref()
            .is_some_and(|app| !app.place().is_empty())
    }

    /// The file it was installed from, among what its page or source offers now. Only one with a checksum counts.
    pub async fn offered(&self) -> Option<Asset> {
        let app = self.followed.as_ref()?;
        let releases = if app.source.is_empty() {
            let page = page_from_link(&app.page)?;
            let read = crate::app_updates::reader().releases(&page).await;
            let read = read.map_err(|why| log::warn!("The app's page wasn't read: {why}"));
            let ours = |file: &Asset| shape(&file.name) == app.shape;
            let files = |release: sidelight_utils::github_releases::GhRelease| {
                let installed = tag_is_installed(&release.tag, &app.installed);
                let files = release.apps.into_iter();
                files.filter(move |file| installed && ours(file))
            };
            read.ok()?
                .list
                .into_iter()
                .flat_map(files)
                .collect::<Vec<_>>()
        } else {
            let source = sidelight_utils::app_sources::fetch_source(&app.source).await;
            let source = source.map_err(|why| log::warn!("The app's source wasn't read: {why:?}"));
            let source = source.ok()?;
            let listed = source
                .apps
                .iter()
                .find(|a| a.bundle_id == self.original_id)?;
            let versions = listed.versions.iter().filter(|v| {
                v.version.short == app.installed.short
                    && (v.version.build.is_empty() || v.version.build == app.installed.build)
            });
            versions
                .filter_map(|version| {
                    let url = match self.apple_tv {
                        true => version.apple_tv.as_deref(),
                        false => version.iphone.as_deref(),
                    }?;
                    let choice = sidelight_utils::app_sources::Choice { version, url };
                    choice.release().apps.pop()
                })
                .collect()
        };
        releases.into_iter().find(|file| {
            let sum = file.file.sha256.map(hex::encode);
            sum.is_some() && (self.sha256.is_none() || self.sha256 == sum)
        })
    }

    /// Opens `file` as the original this app came from, and gives its checksum: what the server's library calls it.
    pub fn check(&self, file: &Path) -> Result<String, Unfit> {
        let package = Package::new(file.to_owned()).map_err(|error| {
            log::warn!("A file for a transfer doesn't open as an app: {error}");
            Unfit::NotAnApp
        })?;
        let id = package.get_bundle_identifier().unwrap_or_default();
        if id != self.original_id || package.for_apple_tv() != self.apple_tv {
            return Err(Unfit::OtherApp);
        }
        let version = AppVersion {
            short: package.get_version().unwrap_or_default(),
            build: package.info_string("CFBundleVersion").unwrap_or_default(),
        };
        if version != self.version {
            return Err(Unfit::OtherVersion(crate::server::plain(
                &version.short,
                30,
            )));
        }
        if self.tweaked && !package.holds("Frameworks/CydiaSubstrate.framework/") {
            return Err(Unfit::Tweaks);
        }
        let mut original = std::fs::File::open(file).map_err(|_| Unfit::NotAnApp)?;
        let sum = sidelight_utils::self_update::checksum(&mut original);
        let sum = sum.map(hex::encode).map_err(|_| Unfit::NotAnApp)?;
        match &self.sha256 {
            Some(known) if *known != sum => Err(Unfit::OtherFile),
            _ => Ok(sum),
        }
    }
}

/// Why a file isn't this app's original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unfit {
    NotAnApp,
    OtherApp,
    /// The same app in this version.
    OtherVersion(String),
    /// The same version, but not the file that was installed.
    OtherFile,
    /// The copy on the device has tweaks that this file hasn't.
    Tweaks,
}

/// Puts the uploaded files' IDs into the options.
pub fn with_files(
    mut options: Map<String, serde_json::Value>,
    files: &[(Kind, String)],
) -> Options {
    let mut tweaks = Vec::new();
    for (kind, id) in files {
        match kind {
            Kind::Icon => _ = options.insert("iconId".into(), json!(id)),
            Kind::Entitlements => _ = options.insert("entitlementsId".into(), json!(id)),
            Kind::Tweak => tweaks.push(id),
        }
    }
    if !tweaks.is_empty() {
        options.insert("tweaks".into(), json!(tweaks));
    }
    serde_json::Value::Object(options).into()
}
