//! Signing with your own certificate: keeping it with its profiles in the data folder, and choosing the profile
//! for a device and an app.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sidelight_core::{
    CertSummary, CertificateIdentity, MobileProvision, read_p12, summary, write_private,
};

use crate::Device;

const CERT: &str = "certificate.pem";
const KEY: &str = "key.pem";
const STATUS: &str = "status.json";
const PROFILES: &str = "profiles";

/// A certificate kept in `<data>/certificates/<fingerprint>/`, with its profiles.
#[derive(Clone)]
pub struct OwnCertificate {
    pub summary: CertSummary,
    pub cert_der: Vec<u8>,
    pub folder: PathBuf,
    pub profiles: Vec<MobileProvision>,
    /// Apple's last answer about it.
    pub checked: Option<Checked>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checked {
    pub revoked: bool,
    pub at: SystemTime,
}

impl OwnCertificate {
    /// Its certificate and key, ready to sign with.
    pub async fn identity(&self) -> Result<CertificateIdentity, sidelight_core::Error> {
        let files = vec![self.folder.join(CERT), self.folder.join(KEY)];
        CertificateIdentity::new_with_paths(Some(files)).await
    }
}

impl fmt::Debug for OwnCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let profiles: Vec<_> = self.profiles.iter().map(MobileProvision::name).collect();
        let summary = (&self.summary.name, &self.summary.fingerprint);
        write!(f, "OwnCertificate {summary:?} {profiles:?}")
    }
}

/// Why a certificate or its profiles weren't added. Profile refusals carry the file's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportRefusal {
    WrongPassword,
    NoSigningKey,
    KeyMismatch,
    RanOut(SystemTime),
    NotAProfile(String),
    ProfileRanOut(String, SystemTime),
    OtherCertificate(String),
    AppStore(String),
    /// The data folder couldn't be written.
    Unwritable(String),
}

impl ImportRefusal {
    /// The refusal in the app's words: `words` gives a key's line (with `%{file}`, `%{date}`, `%{why}` left in),
    /// `day` writes a date.
    pub fn words(
        &self,
        words: impl Fn(&str) -> String,
        day: impl Fn(SystemTime) -> String,
    ) -> String {
        let (key, file, date, why) = match self {
            Self::WrongPassword => ("certificate_wrong_password", "", None, ""),
            Self::NoSigningKey => ("certificate_no_key", "", None, ""),
            Self::KeyMismatch => ("certificate_key_mismatch", "", None, ""),
            Self::RanOut(at) => ("certificate_ran_out_on", "", Some(*at), ""),
            Self::NotAProfile(file) => ("certificate_not_profile", file.as_str(), None, ""),
            Self::ProfileRanOut(file, at) => {
                ("certificate_profile_ran_out", file.as_str(), Some(*at), "")
            }
            Self::OtherCertificate(file) => {
                ("certificate_other_certificate", file.as_str(), None, "")
            }
            Self::AppStore(file) => ("certificate_app_store", file.as_str(), None, ""),
            Self::Unwritable(why) => ("certificate_unwritable", "", None, why.as_str()),
        };
        words(key)
            .replace("%{file}", file)
            .replace("%{date}", &date.map(day).unwrap_or_default())
            .replace("%{why}", why)
    }
}

/// Checks the .p12 and every profile (design order), then keeps them; nothing is written unless all pass. The same
/// certificate added again gets the new profiles.
pub fn import(
    data: &Path,
    p12: &[u8],
    password: &str,
    profiles: &[PathBuf],
    now: SystemTime,
) -> Result<OwnCertificate, ImportRefusal> {
    let Opened { cert, key_pkcs8 } = open(p12, password, profiles, now)?;
    let all = data.join("certificates");
    let folder = all.join(&cert.summary.fingerprint);
    if !folder.exists() {
        let adding = all.join(format!(".adding-{}", cert.summary.fingerprint));
        let written = write_new(&adding, &cert.cert_der, &key_pkcs8);
        if let Err(e) = written.and_then(|_| fs::rename(&adding, &folder)) {
            let _ = fs::remove_dir_all(&adding);
            return Err(ImportRefusal::Unwritable(e.to_string()));
        }
    }
    let kept =
        load(&folder).ok_or_else(|| ImportRefusal::Unwritable(folder.display().to_string()))?;
    keep(&kept, cert.profiles)
}

/// A .p12 and its profiles opened and checked as `import` does, kept only in memory (the command-line tool).
pub struct Opened {
    /// Its `folder` is empty: nothing is written.
    pub cert: OwnCertificate,
    key_pkcs8: Vec<u8>,
}

impl Opened {
    pub fn identity(&self) -> Result<CertificateIdentity, sidelight_core::Error> {
        CertificateIdentity::from_der(&self.cert.cert_der, &self.key_pkcs8)
    }
}

pub fn open(
    p12: &[u8],
    password: &str,
    profiles: &[PathBuf],
    now: SystemTime,
) -> Result<Opened, ImportRefusal> {
    let read = read_p12(p12, password).map_err(|e| match e {
        sidelight_core::Error::P12KeyMismatch => ImportRefusal::KeyMismatch,
        sidelight_core::Error::P12NoSigningKey => ImportRefusal::NoSigningKey,
        _ => ImportRefusal::WrongPassword,
    })?;
    let summary = summary(&read.cert_der).map_err(|_| ImportRefusal::NoSigningKey)?;
    if summary.not_after <= now {
        return Err(ImportRefusal::RanOut(summary.not_after));
    }
    let new = read_profiles(&read.cert_der, profiles, now)?;
    let cert = OwnCertificate {
        summary,
        cert_der: read.cert_der,
        folder: PathBuf::new(),
        profiles: merge(Vec::new(), new),
        checked: None,
    };
    Ok(Opened {
        cert,
        key_pkcs8: read.key_pkcs8,
    })
}

/// Adds profiles to a kept certificate, after the same checks as `import`.
pub fn add_profiles(
    cert: &OwnCertificate,
    profiles: &[PathBuf],
    now: SystemTime,
) -> Result<OwnCertificate, ImportRefusal> {
    let new = read_profiles(&cert.cert_der, profiles, now)?;
    keep(cert, new)
}

fn write_new(folder: &Path, cert: &[u8], key: &[u8]) -> io::Result<()> {
    fs::create_dir_all(folder.join(PROFILES))?;
    fs::write(
        folder.join(CERT),
        pem::encode(&pem::Pem::new("CERTIFICATE", cert)),
    )?;
    let key = pem::encode(&pem::Pem::new("PRIVATE KEY", key));
    write_private(&folder.join(KEY), key.as_bytes())
}

fn read_profiles(
    cert_der: &[u8],
    paths: &[PathBuf],
    now: SystemTime,
) -> Result<Vec<MobileProvision>, ImportRefusal> {
    let mut read = Vec::new();
    for path in paths {
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let profile = fs::read(path)
            .ok()
            .and_then(|bytes| MobileProvision::load_with_bytes(bytes).ok());
        // The UUID names its file: Apple's are hex and dashes.
        let named = |p: &MobileProvision| {
            !p.uuid().is_empty()
                && p.uuid()
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        let Some(profile) = profile.filter(named) else {
            return Err(ImportRefusal::NotAProfile(file));
        };
        if profile.expires() <= now {
            return Err(ImportRefusal::ProfileRanOut(file, profile.expires()));
        }
        if !profile.certificates().iter().any(|c| c == cert_der) {
            return Err(ImportRefusal::OtherCertificate(file));
        }
        if !profile.installs_on_devices() {
            return Err(ImportRefusal::AppStore(file));
        }
        read.push(profile);
    }
    Ok(read)
}

/// A remade profile: the same name, App ID and kind of device.
fn same(a: &MobileProvision, b: &MobileProvision) -> bool {
    a.name() == b.name() && a.bundle_id() == b.bundle_id() && a.for_apple_tv() == b.for_apple_tv()
}

fn keep(cert: &OwnCertificate, new: Vec<MobileProvision>) -> Result<OwnCertificate, ImportRefusal> {
    let unwritable = |e: io::Error| ImportRefusal::Unwritable(e.to_string());
    let folder = cert.folder.join(PROFILES);
    let all = merge(cert.profiles.clone(), new);
    let has =
        |list: &[MobileProvision], p: &MobileProvision| list.iter().any(|q| q.uuid() == p.uuid());
    for gone in cert.profiles.iter().filter(|p| !has(&all, p)) {
        fs::remove_file(folder.join(format!("{}.mobileprovision", gone.uuid())))
            .map_err(unwritable)?;
    }
    fs::create_dir_all(&folder).map_err(unwritable)?;
    for added in all.iter().filter(|p| !has(&cert.profiles, p)) {
        let file = folder.join(format!("{}.mobileprovision", added.uuid()));
        fs::write(file, &added.data).map_err(unwritable)?;
    }
    load(&cert.folder).ok_or_else(|| ImportRefusal::Unwritable(cert.folder.display().to_string()))
}

/// `new` added to `kept`, a remade profile replacing the one it remakes unless that one was made later.
fn merge(mut kept: Vec<MobileProvision>, new: Vec<MobileProvision>) -> Vec<MobileProvision> {
    for profile in new {
        if kept
            .iter()
            .any(|old| same(old, &profile) && old.created() > profile.created())
        {
            continue;
        }
        kept.retain(|old| !same(old, &profile));
        kept.push(profile);
    }
    kept
}

fn load(folder: &Path) -> Option<OwnCertificate> {
    let text = fs::read(folder.join(CERT)).ok()?;
    let cert_der = pem::parse(text).ok()?.into_contents();
    if !folder.join(KEY).is_file() {
        return None;
    }
    let files = fs::read_dir(folder.join(PROFILES))
        .into_iter()
        .flatten()
        .flatten();
    let mut profiles: Vec<_> = files
        .filter(|f| f.path().extension().is_some_and(|e| e == "mobileprovision"))
        .filter_map(|f| {
            let profile = fs::read(f.path())
                .ok()
                .and_then(|b| MobileProvision::load_with_bytes(b).ok());
            if profile.is_none() {
                log::warn!("Skipping an unreadable kept profile");
            }
            profile
        })
        .collect();
    profiles.sort_by(|a, b| (a.name(), a.uuid()).cmp(&(b.name(), b.uuid())));
    let status: Option<serde_json::Value> = fs::read(folder.join(STATUS))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let checked = status.and_then(|s| {
        Some(Checked {
            revoked: s.get("revoked")?.as_bool()?,
            at: UNIX_EPOCH + Duration::from_secs(s.get("at")?.as_u64()?),
        })
    });
    Some(OwnCertificate {
        summary: summary(&cert_der).ok()?,
        cert_der,
        folder: folder.to_path_buf(),
        profiles,
        checked,
    })
}

/// Every kept certificate, by its holder's name.
pub fn load_all(data: &Path) -> Vec<OwnCertificate> {
    let folders = fs::read_dir(data.join("certificates"))
        .into_iter()
        .flatten()
        .flatten();
    let mut all: Vec<_> = folders
        .filter(|f| !f.file_name().to_string_lossy().starts_with('.') && f.path().is_dir())
        .filter_map(|f| {
            let cert = load(&f.path());
            if cert.is_none() {
                log::warn!("Skipping an unreadable kept certificate");
            }
            cert
        })
        .collect();
    all.sort_by(|a, b| {
        (&a.summary.name, &a.summary.fingerprint).cmp(&(&b.summary.name, &b.summary.fingerprint))
    });
    all
}

/// Keeps Apple's answer about the certificate.
pub fn note_check(cert: &OwnCertificate, revoked: bool) -> io::Result<()> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let status = serde_json::json!({ "revoked": revoked, "at": at });
    fs::write(cert.folder.join(STATUS), status.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    PhoneOrTablet,
    AppleTv,
    Mac,
}

impl DeviceKind {
    pub fn of(device: &Device) -> Self {
        match (device.is_mac, device.apple_tv) {
            (true, _) => Self::Mac,
            (_, true) => Self::AppleTv,
            _ => Self::PhoneOrTablet,
        }
    }
}

/// What a profile is chosen for.
#[derive(Clone, Copy, Debug)]
pub struct Target<'a> {
    /// The device's UDID and kind; none when saving a file with no device chosen.
    pub device: Option<(&'a str, DeviceKind)>,
    /// An Apple TV app (its own kind decides when saving a file).
    pub apple_tv_app: bool,
    /// The app's own bundle ID.
    pub own_id: &'a str,
    /// A bundle ID typed in More options.
    pub custom_id: Option<&'a str>,
    /// Saving as a file: the device needn't be on the profile.
    pub export: bool,
}

#[derive(Clone)]
pub struct Choice {
    pub profile: MobileProvision,
    /// The bundle ID the app gets.
    pub app_id: String,
    /// The profile is for one app, so its ID can't be changed.
    pub fixed_id: bool,
    /// When apps signed with it stop opening: the earlier of the certificate's and the profile's end.
    pub until: SystemTime,
    /// Every profile fit for the device, for the app's add-ons.
    pub candidates: Vec<MobileProvision>,
}

impl fmt::Debug for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Choice {:?} {}", self.profile.name(), self.app_id)
    }
}

/// Why a certificate can't sign for this device and app (shown in this order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Revoked,
    CertificateRanOut(SystemTime),
    NoProfileFor(DeviceKind),
    ProfilesRanOut(SystemTime),
    NotListed,
    /// Its profiles' App ID, which the app's typed ID doesn't fit.
    OtherApps(String),
}

/// The profile to sign with, and the ID the app gets. Profiles that fit the app's own ID come first; among them the
/// most specific, then the one listing the device, then the one ending last.
pub fn choose(cert: &OwnCertificate, target: &Target, now: SystemTime) -> Result<Choice, Refusal> {
    if cert.checked.is_some_and(|c| c.revoked) {
        return Err(Refusal::Revoked);
    }
    if cert.summary.not_after <= now {
        return Err(Refusal::CertificateRanOut(cert.summary.not_after));
    }
    let kind = match target.device {
        Some((_, kind)) if !target.export => kind,
        _ if target.apple_tv_app => DeviceKind::AppleTv,
        _ => DeviceKind::PhoneOrTablet,
    };
    let tv = kind == DeviceKind::AppleTv;
    let made_for: Vec<_> = cert
        .profiles
        .iter()
        .filter(|p| if tv { p.for_apple_tv() } else { p.for_ios() })
        .collect();
    let Some(last) = made_for.iter().map(|p| p.expires()).max() else {
        return Err(Refusal::NoProfileFor(kind));
    };
    let live: Vec<_> = made_for.into_iter().filter(|p| p.expires() > now).collect();
    if live.is_empty() {
        return Err(Refusal::ProfilesRanOut(last));
    }
    let lists = |p: &MobileProvision| target.device.is_some_and(|(udid, _)| p.lists(udid));
    let candidates: Vec<_> = live
        .into_iter()
        .filter(|p| target.export || lists(p))
        .collect();
    if candidates.is_empty() {
        return Err(Refusal::NotListed);
    }
    let team = cert.summary.team.as_deref().unwrap_or_default();
    let natural = target
        .custom_id
        .map_or_else(|| format!("{}.{team}", target.own_id), str::to_owned);
    let own = |p: &MobileProvision| {
        p.fits(&natural) || (target.custom_id.is_none() && p.fits(target.own_id))
    };
    let best = candidates
        .iter()
        .filter_map(|p| Some((*p, app_id_for(p, target.own_id, team, target.custom_id)?)))
        .max_by_key(|(p, _)| (own(p), p.specificity(), lists(p), p.expires()));
    let Some((profile, app_id)) = best else {
        let widest = candidates.iter().max_by_key(|p| p.specificity());
        let id = widest.and_then(|p| p.bundle_id()).unwrap_or_default();
        return Err(Refusal::OtherApps(id.to_owned()));
    };
    Ok(Choice {
        profile: profile.clone(),
        app_id,
        fixed_id: profile.specificity() == usize::MAX,
        until: cert.summary.not_after.min(profile.expires()),
        candidates: candidates.into_iter().cloned().collect(),
    })
}

/// The bundle ID an app gets with `profile`: a one-app profile's own; for any app, the typed ID or the app's own with
/// the team after it; for a partial wildcard, that if it fits, else the wildcard's start and the app's last part.
/// None when a typed ID doesn't fit a partial wildcard.
pub fn app_id_for(
    profile: &MobileProvision,
    own_id: &str,
    team: &str,
    custom_id: Option<&str>,
) -> Option<String> {
    let id = profile.bundle_id()?;
    let natural = || custom_id.map_or_else(|| format!("{own_id}.{team}"), str::to_owned);
    match id.strip_suffix('*') {
        None => Some(id.to_owned()),
        Some("") => Some(natural()),
        Some(_) if custom_id.is_some() => custom_id.filter(|c| profile.fits(c)).map(str::to_owned),
        Some(_) if profile.fits(&natural()) => Some(natural()),
        Some(start) => Some(format!(
            "{start}{}",
            own_id.rsplit('.').next().unwrap_or(own_id)
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn refusal_words_fill_their_names() {
        let words = |key: &str| match key {
            "certificate_profile_ran_out" => "%{file} ran out on %{date}".to_string(),
            "certificate_unwritable" => "Couldn't save: %{why}".to_string(),
            other => other.to_string(),
        };
        let day = |_| "1 May".to_string();
        let ran_out =
            ImportRefusal::ProfileRanOut("x.mobileprovision".into(), SystemTime::UNIX_EPOCH);
        assert_eq!(
            ran_out.words(words, day),
            "x.mobileprovision ran out on 1 May"
        );
        assert_eq!(
            ImportRefusal::Unwritable("full".into()).words(words, day),
            "Couldn't save: full"
        );
        assert_eq!(
            ImportRefusal::WrongPassword.words(words, day),
            "certificate_wrong_password"
        );
    }

    use plist::Value;
    use sidelight_core::{test_p12, test_profile};

    use super::*;

    const PHONE: &str = "00008030-001A2B3C4D5E802E";
    const YEAR: Duration = Duration::from_secs(365 * 24 * 3600);

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("sidelight-own-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// A profile file `name` for the test identity, `fields` replacing its defaults (any app, the phone).
        fn profile(&self, name: &str, fields: &[(&str, Value)]) -> PathBuf {
            let (_, cert) = test_p12("");
            let mut all = vec![
                ("Name", Value::from(name)),
                ("UUID", Value::from(format!("uuid-{name}"))),
                (
                    "DeveloperCertificates",
                    Value::Array(vec![Value::Data(cert)]),
                ),
                ("ProvisionedDevices", Value::Array(vec![PHONE.into()])),
            ];
            all.extend(fields.iter().cloned().map(|(k, v)| (k, v)));
            let path = self.0.join(format!("{name}.mobileprovision"));
            fs::write(&path, test_profile(&all)).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn app_id(id: &str) -> Value {
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("application-identifier".into(), id.into());
        Value::Dictionary(entitlements)
    }

    fn now() -> SystemTime {
        SystemTime::now()
    }

    fn import_with(folder: &Folder, profiles: &[PathBuf]) -> Result<OwnCertificate, ImportRefusal> {
        import(&folder.0, &test_p12("pw").0, "pw", profiles, now())
    }

    fn phone<'a>() -> Target<'a> {
        Target {
            device: Some((PHONE, DeviceKind::PhoneOrTablet)),
            apple_tv_app: false,
            own_id: "com.example.app",
            custom_id: None,
            export: false,
        }
    }

    #[test]
    fn import_keeps_files_owner_only() {
        let folder = Folder::new("keeps");
        let password = "Example-Passw0rd-71";
        let profiles = [folder.profile("any", &[])];
        let cert = import(&folder.0, &test_p12(password).0, password, &profiles, now()).unwrap();
        for file in ["certificate.pem", "key.pem"] {
            let text = fs::read_to_string(cert.folder.join(file)).unwrap();
            assert!(!text.contains(password));
        }
        assert_eq!(cert.profiles.len(), 1);
        assert!(
            cert.folder
                .join("profiles/uuid-any.mobileprovision")
                .exists()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(cert.folder.join("key.pem"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(load_all(&folder.0).len(), 1);
    }

    #[test]
    fn import_wrong_password() {
        let folder = Folder::new("password");
        let refused = import(&folder.0, &test_p12("pw").0, "nope", &[], now());
        assert_eq!(refused.unwrap_err(), ImportRefusal::WrongPassword);
    }

    #[test]
    fn import_profile_for_other_certificate() {
        let folder = Folder::new("other");
        let good = folder.profile("good", &[]);
        let other = folder.profile(
            "b",
            &[(
                "DeveloperCertificates",
                Value::Array(vec![Value::Data(vec![1, 2])]),
            )],
        );
        let refused = import_with(&folder, &[good, other]);
        assert_eq!(
            refused.unwrap_err(),
            ImportRefusal::OtherCertificate("b.mobileprovision".into())
        );
        assert!(load_all(&folder.0).is_empty());
    }

    #[test]
    fn import_app_store_profile() {
        let folder = Folder::new("store");
        let store = folder.profile("store", &[("ProvisionedDevices", Value::Array(vec![]))]);
        let refused = import_with(&folder, &[store]);
        assert_eq!(
            refused.unwrap_err(),
            ImportRefusal::AppStore("store.mobileprovision".into())
        );
    }

    #[test]
    fn import_ran_out_profile() {
        let folder = Folder::new("ranout");
        let ended = now() - YEAR;
        let old = folder.profile("old", &[("ExpirationDate", Value::Date(ended.into()))]);
        assert!(
            matches!(import_with(&folder, &[old]), Err(ImportRefusal::ProfileRanOut(f, _)) if f == "old.mobileprovision")
        );
        let junk = folder.0.join("junk.mobileprovision");
        fs::write(&junk, b"not a profile").unwrap();
        assert_eq!(
            import_with(&folder, &[junk]).unwrap_err(),
            ImportRefusal::NotAProfile("junk.mobileprovision".into())
        );
    }

    #[test]
    fn import_same_certificate_twice_adds_profiles() {
        let folder = Folder::new("twice");
        import_with(&folder, &[folder.profile("one", &[])]).unwrap();
        let tv = folder.profile("two", &[("Platform", Value::Array(vec!["tvOS".into()]))]);
        let cert = import_with(&folder, &[tv]).unwrap();
        assert_eq!(cert.profiles.len(), 2);
        assert_eq!(load_all(&folder.0).len(), 1);
    }

    #[test]
    fn remade_profile_replaces_old() {
        let folder = Folder::new("remade");
        let cert = import_with(&folder, &[folder.profile("same", &[])]).unwrap();
        let remade = folder.profile("same", &[("UUID", Value::from("uuid-new"))]);
        let cert = add_profiles(&cert, &[remade], now()).unwrap();
        assert_eq!(cert.profiles.len(), 1);
        assert_eq!(cert.profiles[0].uuid(), "uuid-new");
        assert!(
            !cert
                .folder
                .join("profiles/uuid-same.mobileprovision")
                .exists()
        );
    }

    #[test]
    fn newest_remade_profile_wins() {
        let folder = Folder::new("newest");
        let made = |name: &str, uuid: &str, at: SystemTime| {
            let fields = [
                ("Name", Value::from("Studio")),
                ("UUID", Value::from(uuid)),
                ("CreationDate", Value::Date(at.into())),
            ];
            folder.profile(name, &fields)
        };
        let new = made("studio-new", "uuid-new", now() - YEAR / 12);
        let old = made("studio-old", "uuid-old", now() - YEAR / 2);
        let cert = import_with(&folder, &[new, old.clone()]).unwrap();
        assert_eq!(cert.profiles.len(), 1);
        assert_eq!(cert.profiles[0].uuid(), "uuid-new");
        let cert = add_profiles(&cert, &[old], now()).unwrap();
        assert_eq!(cert.profiles[0].uuid(), "uuid-new");
    }

    #[test]
    fn opened_certificate_stays_in_memory() {
        let folder = Folder::new("memory");
        let profiles = [folder.profile("any", &[])];
        let opened = open(&test_p12("pw").0, "pw", &profiles, now()).unwrap();
        assert!(opened.cert.folder.as_os_str().is_empty());
        assert_eq!(opened.cert.profiles.len(), 1);
        assert!(opened.identity().is_ok());
        assert!(load_all(&folder.0).is_empty());
    }

    #[test]
    fn signed_profile_file_loads() {
        let folder = Folder::new("signed");
        let signed = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/sidelight-cli/tests/fixtures/signing/profile.mobileprovision");
        let cert = import_with(&folder, &[signed]).unwrap();
        assert_eq!(cert.profiles[0].name(), "Test Profile");
        assert_eq!(cert.summary.team.as_deref(), Some("ABCDE12345"));
    }

    fn one(name: &str, fields: &[(&str, Value)]) -> (Folder, OwnCertificate) {
        let folder = Folder::new(name);
        let cert = import_with(&folder, &[folder.profile(name, fields)]).unwrap();
        (folder, cert)
    }

    #[test]
    fn choose_for_listed_phone() {
        let (_f, cert) = one("listed", &[]);
        let choice = choose(&cert, &phone(), now()).unwrap();
        assert_eq!(choice.app_id, "com.example.app.ABCDE12345");
        assert!(!choice.fixed_id);
        assert_eq!(choice.candidates.len(), 1);
    }

    #[test]
    fn choose_refuses_unlisted() {
        let (_f, cert) = one("unlisted", &[]);
        let target = Target {
            device: Some(("00008030-0000000000000000", DeviceKind::PhoneOrTablet)),
            ..phone()
        };
        assert_eq!(
            choose(&cert, &target, now()).unwrap_err(),
            Refusal::NotListed
        );
    }

    #[test]
    fn choose_refuses_ios_profile_for_tv() {
        let (_f, cert) = one("tv", &[]);
        let target = Target {
            device: Some((PHONE, DeviceKind::AppleTv)),
            ..phone()
        };
        assert_eq!(
            choose(&cert, &target, now()).unwrap_err(),
            Refusal::NoProfileFor(DeviceKind::AppleTv)
        );
    }

    #[test]
    fn choose_export_skips_device() {
        let (_f, cert) = one("export", &[]);
        let target = Target {
            device: None,
            export: true,
            ..phone()
        };
        assert!(choose(&cert, &target, now()).is_ok());
    }

    #[test]
    fn choose_fixed_id() {
        let (_f, cert) = one(
            "fixed",
            &[("Entitlements", app_id("ABCDE12345.com.seller.app"))],
        );
        let choice = choose(&cert, &phone(), now()).unwrap();
        assert_eq!(
            (choice.app_id.as_str(), choice.fixed_id),
            ("com.seller.app", true)
        );
    }

    #[test]
    fn choose_most_specific() {
        let folder = Folder::new("specific");
        let any = folder.profile("any", &[]);
        let exact = folder.profile(
            "exact",
            &[(
                "Entitlements",
                app_id("ABCDE12345.com.example.app.ABCDE12345"),
            )],
        );
        let cert = import_with(&folder, &[any, exact]).unwrap();
        assert_eq!(
            choose(&cert, &phone(), now()).unwrap().profile.name(),
            "exact"
        );
    }

    #[test]
    fn profile_for_another_app_not_taken_over_any() {
        let folder = Folder::new("another");
        let any = folder.profile("any", &[]);
        let other = folder.profile(
            "other",
            &[("Entitlements", app_id("ABCDE12345.com.seller.other"))],
        );
        let cert = import_with(&folder, &[any, other]).unwrap();
        let choice = choose(&cert, &phone(), now()).unwrap();
        assert_eq!(
            (choice.profile.name(), choice.app_id.as_str()),
            ("any", "com.example.app.ABCDE12345")
        );
    }

    #[test]
    fn choose_other_apps() {
        let (_f, cert) = one(
            "partial",
            &[("Entitlements", app_id("ABCDE12345.com.seller.*"))],
        );
        let target = Target {
            custom_id: Some("org.mine.app"),
            ..phone()
        };
        assert_eq!(
            choose(&cert, &target, now()).unwrap_err(),
            Refusal::OtherApps("com.seller.*".into())
        );
    }

    #[test]
    fn choose_revoked_first() {
        let (_f, mut cert) = one("revoked", &[]);
        note_check(&cert, true).unwrap();
        cert = load_all(
            &cert
                .folder
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .to_path_buf(),
        )
        .remove(0);
        assert!(cert.checked.as_ref().is_some_and(|c| c.revoked));
        assert_eq!(
            choose(&cert, &phone(), now()).unwrap_err(),
            Refusal::Revoked
        );
    }

    #[test]
    fn until_is_the_earlier_date() {
        let soon = now() + Duration::from_secs(10 * 24 * 3600);
        let (_f, cert) = one("until", &[("ExpirationDate", Value::Date(soon.into()))]);
        let until = choose(&cert, &phone(), now()).unwrap().until;
        let secs = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs(until), secs(soon));
    }

    #[test]
    fn profiles_ran_out_refused() {
        let (_f, mut cert) = one("later", &[]);
        let later = now() + 2 * YEAR;
        assert!(matches!(
            choose(&cert, &phone(), later),
            Err(Refusal::ProfilesRanOut(_))
        ));
        cert.summary.not_after = now();
        assert!(matches!(
            choose(&cert, &phone(), later),
            Err(Refusal::CertificateRanOut(_))
        ));
    }

    #[test]
    fn partial_wildcard_ids() {
        let profile = |id: &str| {
            MobileProvision::load_with_bytes(test_profile(&[("Entitlements", app_id(id))])).unwrap()
        };
        let partial = profile("ABCDE12345.com.seller.*");
        assert_eq!(
            app_id_for(&partial, "com.example.pixelarcade", "ABCDE12345", None).as_deref(),
            Some("com.seller.pixelarcade")
        );
        assert_eq!(
            app_id_for(&partial, "com.seller.game", "ABCDE12345", None).as_deref(),
            Some("com.seller.game.ABCDE12345")
        );
        assert_eq!(
            app_id_for(&partial, "x", "ABCDE12345", Some("com.seller.mine")).as_deref(),
            Some("com.seller.mine")
        );
        assert_eq!(
            app_id_for(&partial, "x", "ABCDE12345", Some("org.mine")),
            None
        );
        let any = profile("ABCDE12345.*");
        assert_eq!(
            app_id_for(&any, "a.b", "ABCDE12345", Some("c.d")).as_deref(),
            Some("c.d")
        );
    }
}
