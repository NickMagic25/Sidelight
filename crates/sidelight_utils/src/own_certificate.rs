//! Signing with your own certificate: keeping it with its profiles in the data folder, and choosing the profile
//! for a device and an app.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sidelight_core::{
    CertSummary, CertificateIdentity, MobileProvision, read_p12, read_saved, replace_file, summary,
};

use crate::installs::{self, Same};
use crate::signer::team_identifier;
use crate::{Bundle, Device, Error, InstalledCopy, PlistInfoTrait, SignerOptions, Unfinished};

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
    // One kept already is written again: adding it is the only way to mend a damaged one.
    if folder.exists() {
        write_new(&folder, &cert.cert_der, &key_pkcs8)
            .map_err(|e| ImportRefusal::Unwritable(e.to_string()))?;
    }
    if !folder.exists() {
        let unwritable = |e: io::Error| ImportRefusal::Unwritable(e.to_string());
        fs::create_dir_all(&all).map_err(unwritable)?;
        let adding = Unfinished::beside(&folder);
        let written = write_new(adding.path(), &cert.cert_der, &key_pkcs8);
        (written.and_then(|()| adding.becomes(&folder))).map_err(unwritable)?;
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
    let cert = pem::encode(&pem::Pem::new("CERTIFICATE", cert));
    replace_file(&folder.join(CERT), cert.as_bytes())?;
    let key = pem::encode(&pem::Pem::new("PRIVATE KEY", key));
    replace_file(&folder.join(KEY), key.as_bytes())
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
    fs::create_dir_all(&folder).map_err(unwritable)?;
    let file = |p: &MobileProvision| folder.join(format!("{}.mobileprovision", p.uuid()));
    for added in all.iter().filter(|p| !has(&cert.profiles, p)) {
        replace_file(&file(added), &added.data).map_err(unwritable)?;
    }
    // Only now: a full disk leaves the profiles kept before.
    for gone in cert.profiles.iter().filter(|p| !has(&all, p)) {
        fs::remove_file(file(gone)).map_err(unwritable)?;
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
    let status = read_saved::<serde_json::Value>(&folder.join(STATUS)).ok();
    let checked = status.flatten().and_then(|s| {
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
    replace_file(&cert.folder.join(STATUS), status.to_string().as_bytes())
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
    /// What the device has already, once asked (`installed`).
    pub installed: &'a [Installed],
}

impl<'a> Target<'a> {
    fn copy(&self, id: &str) -> Option<&'a Installed> {
        self.installed.iter().find(|c| c.copy.id == id)
    }
}

/// A copy the device has under an ID the app could get.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// iOS updates it only with an app signed as the same App ID.
    pub copy: InstalledCopy,
    /// Whether it's this app, or another under its ID.
    pub same: Same,
}

/// What's kept of a device's copies (`installs`), for the app whose own ID is `own_id`: to show what an install would do
/// before the device is asked.
pub fn remembered(kept: &[installs::Kept], own_id: &str) -> Vec<Installed> {
    let same = |k: &installs::Kept| match installs::same_id(&k.original_id, own_id) {
        true => Same::Yes,
        false => Same::No,
    };
    let copies = kept.iter().map(|k| Installed {
        copy: k.copy.clone(),
        same: same(k),
    });
    copies.collect()
}

/// Asks `device` for the copies `app` would update or replace, before `settle`. `data`: the data folder.
pub async fn installed(
    cert: &OwnCertificate,
    app: &Bundle,
    options: &SignerOptions,
    device: &Device,
    data: &Path,
) -> Result<Vec<Installed>, Error> {
    let own_id = app.get_bundle_identifier().unwrap_or_default();
    let custom_id = options.custom_identifier.as_deref();
    let team = cert.summary.team.as_deref().unwrap_or_default();
    let mut ids: Vec<_> = cert
        .profiles
        .iter()
        .flat_map(|p| {
            let ids = ids_with(p, &own_id, team, custom_id);
            ids.new.into_iter().chain(ids.earlier)
        })
        .collect();
    ids.sort();
    ids.dedup();
    let kept = installs::on_device(data, &device.udid);
    let copies = device.installed_copies(ids).await?.into_iter();
    Ok(copies
        .map(|copy| Installed {
            same: installs::same(&kept, &copy, app, options.custom_name.as_deref()),
            copy,
        })
        .collect())
}

#[derive(Clone)]
pub struct Choice {
    pub profile: MobileProvision,
    /// The bundle ID the app gets.
    pub app_id: String,
    /// The App ID it's signed as, with the team's prefix.
    pub signed_as: String,
    /// When apps signed with it stop opening: the earlier of the certificate's and the profile's end.
    pub until: SystemTime,
    /// Every profile fit for the device, for the app's add-ons.
    pub candidates: Vec<MobileProvision>,
}

impl Choice {
    /// A one-app profile's ID, when the app gets another: some features (notifications) work only with it.
    pub fn unused_profile_id(&self) -> Option<String> {
        let id = self.profile.bundle_id()?;
        (self.profile.specificity() == usize::MAX && id != self.app_id).then_some(id)
    }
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
    /// The device's copy of this app is signed as another App ID, which no profile allows: iOS wouldn't update it.
    SignedOtherwise,
    /// The person said no to `settle`'s question.
    Cancelled,
}

/// `choose`, once `ask` has allowed the app to go over the copy it would: one that may be an earlier copy of it (true for
/// its second value), or another app.
pub fn settle(
    cert: &OwnCertificate,
    target: &Target,
    now: SystemTime,
    ask: impl FnOnce(&InstalledCopy, bool) -> bool,
) -> Result<Choice, Refusal> {
    let choice = choose(cert, target, now)?;
    let over = target.copy(&choice.app_id);
    let allowed = over.is_none_or(|c| match c.same {
        Same::Yes => true,
        Same::Maybe => target.custom_id.is_some() || ask(&c.copy, true), // a typed ID says which copy is meant
        Same::No => ask(&c.copy, false),
    });
    allowed.then_some(choice).ok_or(Refusal::Cancelled)
}

/// The profile to sign with, and the IDs the app gets. Those that can update the device's copy come first, then those
/// that replace no other app, then those for the app's own ID; among them the most specific, then the one listing the
/// device, then the one ending last.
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
    let wanted = match target.custom_id {
        Some(typed) => vec![typed.to_owned()],
        None => vec![team_identifier(target.own_id, team), target.own_id.into()],
    };
    let own = |p: &MobileProvision| wanted.iter().any(|id| p.fits(id));
    let best = candidates
        .iter()
        .filter_map(|p| {
            let app_id = id_for(p, target, team);
            let copy = target.copy(&app_id);
            let allowed = copy.filter(|c| p.allows(&c.copy.signed_as));
            // This Mac puts any app in place of the one with its ID.
            let updates = copy.is_none() || allowed.is_some() || kind == DeviceKind::Mac;
            let signed_as = match allowed {
                Some(c) => c.copy.signed_as.clone(),
                None => p.signed_as(&app_id)?,
            };
            let rank = copy.map_or(1, |c| if c.same == Same::No { 0 } else { 2 });
            Some((*p, app_id, signed_as, (updates, rank)))
        })
        .max_by_key(|(p, id, _, updates)| {
            let fit = (own(p), p.fits(id), p.specificity());
            (*updates, fit, lists(p), p.expires())
        });
    let Some((profile, app_id, signed_as, (true, _))) = best else {
        return Err(Refusal::SignedOtherwise);
    };
    Ok(Choice {
        profile: profile.clone(),
        app_id,
        signed_as,
        until: cert.summary.not_after.min(profile.expires()),
        candidates: candidates.into_iter().cloned().collect(),
    })
}

/// The bundle ID the app gets with `profile`: that of its copy the profile can update; else that of its copy from this
/// team, refused rather than joined by a second one with nothing saved; else the first that isn't another app's.
fn id_for(profile: &MobileProvision, target: &Target, team: &str) -> String {
    let ids = ids_with(profile, target.own_id, team, target.custom_id);
    let mine = |id: &str| target.copy(id).filter(|c| c.same != Same::No);
    let updated = ids
        .new
        .iter()
        .chain(&ids.earlier)
        .find(|id| mine(id).is_some_and(|c| profile.allows(&c.copy.signed_as)));
    let stuck = ids.earlier.first().filter(|id| mine(id).is_some());
    let free = |id: &&String| target.copy(id).is_none() || mine(id).is_some();
    let free = ids.new.iter().find(free);
    updated.or(stuck).or(free).unwrap_or(&ids.new[0]).clone()
}

/// The bundle IDs an app can have with a profile.
struct Ids {
    /// Those it may be given, the best first.
    new: Vec<String>,
    /// Those it may be on the device under: its own with the team after it, its own (as Xcode installs it), and what
    /// 1.3.0 gave it. None for a typed one.
    earlier: Vec<String>,
}

/// An app is given the typed ID; else the profile's, if it's for this very app; else its own with the team after it, or
/// behind a partial wildcard's start.
fn ids_with(profile: &MobileProvision, own_id: &str, team: &str, custom_id: Option<&str>) -> Ids {
    if let Some(typed) = custom_id {
        return Ids {
            new: vec![typed.to_owned()],
            earlier: Vec::new(),
        };
    }
    let natural = team_identifier(own_id, team);
    let last = own_id.rsplit('.').next().unwrap_or(own_id);
    let id = profile.bundle_id().unwrap_or_default();
    let (new, before) = match id.strip_suffix('*') {
        None if id == own_id => (vec![id, natural.clone()], None),
        None => (vec![natural.clone()], Some(id)),
        Some(start) if natural.starts_with(start) => (vec![natural.clone()], None),
        Some(start) => (
            vec![format!("{start}{own_id}")],
            Some(format!("{start}{last}")),
        ),
    };
    let earlier = [natural, own_id.to_owned()].into_iter().chain(before);
    Ids {
        new,
        earlier: earlier.collect(),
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
        /// Numbered, so tests running together never share one.
        fn new(name: &str) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static MADE: AtomicU32 = AtomicU32::new(0);
            let (id, n) = (std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(format!("sidelight-own-{name}-{id}-{n}"));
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
            installed: &[],
        }
    }

    /// A damaged one isn't in Settings' list, so there's nothing to remove: adding it again is the only way back.
    #[test]
    fn a_damaged_certificate_added_again_is_whole() {
        let folder = Folder::new("damaged");
        let profiles = [folder.profile("any", &[])];
        let cert = import_with(&folder, &profiles).unwrap();
        for file in [CERT, KEY] {
            let file = cert.folder.join(file);
            let whole = fs::read(&file).unwrap();
            fs::write(&file, &whole[..whole.len() / 2]).unwrap();
            let again = import_with(&folder, &[]).unwrap();
            assert_eq!(fs::read(&file).unwrap(), whole, "{file:?}");
            assert_eq!(again.profiles.len(), 1, "its profiles are kept");
        }
        assert_eq!(load_all(&folder.0).len(), 1);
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

    /// A full disk, here a folder in the new profile's place: the profile kept before stays.
    #[test]
    fn a_remade_profile_that_cant_be_saved_leaves_the_old_one() {
        let folder = Folder::new("unsaved");
        let cert = import_with(&folder, &[folder.profile("same", &[])]).unwrap();
        let remade = folder.profile("same", &[("UUID", Value::from("uuid-new"))]);
        let taken = cert.folder.join("profiles/uuid-new.mobileprovision");
        fs::create_dir(&taken).unwrap();
        let refused = add_profiles(&cert, &[remade], now());
        assert!(matches!(refused, Err(ImportRefusal::Unwritable(_))));
        fs::remove_dir(&taken).unwrap();
        assert_eq!(load(&cert.folder).unwrap().profiles[0].uuid(), "uuid-same");
    }

    /// Replaced, not written over: a second name for the old answer still finds it whole.
    #[test]
    fn apples_answer_is_saved_whole() {
        let folder = Folder::new("answer");
        let cert = import_with(&folder, &[folder.profile("any", &[])]).unwrap();
        note_check(&cert, true).unwrap();
        let old = cert.folder.join("old");
        fs::hard_link(cert.folder.join(STATUS), &old).unwrap();
        note_check(&cert, false).unwrap();
        assert!(fs::read_to_string(old).unwrap().contains("true"));
        assert!(!load(&cert.folder).unwrap().checked.unwrap().revoked);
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
        assert_eq!(choice.signed_as, "ABCDE12345.com.example.app.ABCDE12345");
        assert_eq!(choice.unused_profile_id(), None);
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
    fn a_one_app_profile_signs_as_its_own_app() {
        let (_f, cert) = one(
            "fixed",
            &[("Entitlements", app_id("ABCDE12345.com.seller.app"))],
        );
        let choice = choose(&cert, &phone(), now()).unwrap();
        assert_eq!(choice.app_id, "com.example.app.ABCDE12345");
        assert_eq!(choice.signed_as, "ABCDE12345.com.seller.app");
        assert_eq!(choice.unused_profile_id().unwrap(), "com.seller.app");
    }

    /// `com.example.app`'s ID and App ID on a phone that has `copies` (bundle ID, App ID, name), with `profiles`.
    fn updating(
        name: &str,
        profiles: &[&str],
        copies: &[(&str, &str, &str)],
    ) -> Result<(String, String), Refusal> {
        let folder = Folder::new(name);
        let files: Vec<_> = (profiles.iter().enumerate())
            .map(|(n, id)| {
                let entitlements = app_id(&format!("ABCDE12345.{id}"));
                folder.profile(&format!("p{n}"), &[("Entitlements", entitlements)])
            })
            .collect();
        let cert = import_with(&folder, &files).unwrap();
        let copies: Vec<_> = copies.iter().map(there).collect();
        let target = Target {
            installed: &copies,
            ..phone()
        };
        choose(&cert, &target, now()).map(|c| (c.app_id, c.signed_as))
    }

    /// A copy (bundle ID, App ID, name): this app when it's called Game, perhaps when Maybe.
    fn there((id, signed_as, name): &(&str, &str, &str)) -> Installed {
        Installed {
            copy: InstalledCopy {
                id: id.to_string(),
                signed_as: signed_as.to_string(),
                name: name.to_string(),
                ..Default::default()
            },
            same: match *name {
                "Game" => Same::Yes,
                "Maybe" => Same::Maybe,
                _ => Same::No,
            },
        }
    }

    fn ids(id: &str, signed_as: &str) -> Result<(String, String), Refusal> {
        Ok((id.into(), signed_as.into()))
    }

    #[test]
    fn a_copy_is_updated_by_a_profile_that_can() {
        let (natural, seller) = ("com.example.app.ABCDE12345", "ABCDE12345.com.seller.app");
        let there = [(natural, seller, "Game")];
        // A one-app copy stays updatable once a profile for any app is added, and by that one alone.
        let both = updating("both", &["com.seller.app", "*"], &there);
        assert_eq!(both, ids(natural, seller));
        assert_eq!(updating("any", &["*"], &there), ids(natural, seller));
        // Of two one-app profiles, the one that signed it.
        let two = ["com.seller.app", "com.seller.zeta"];
        assert_eq!(updating("two", &two, &there), ids(natural, seller));
        // An Apple ID's copy can't be updated with a one-app profile.
        let apple = [(natural, "ABCDE12345.com.example.app.ABCDE12345", "Game")];
        let refused = updating("refused", &["com.seller.app"], &apple);
        assert_eq!(refused, Err(Refusal::SignedOtherwise));
    }

    #[test]
    fn a_copy_from_1_3_0_keeps_its_id_and_saves() {
        let seller = "ABCDE12345.com.seller.app";
        let ours = [("com.seller.app", seller, "Game")];
        let kept = updating("kept", &["com.seller.app"], &ours);
        assert_eq!(kept, ids("com.seller.app", seller));
        // Another app has it: this one goes beside it.
        let others = [("com.seller.app", seller, "Other")];
        let beside = updating("beside", &["com.seller.app"], &others);
        assert_eq!(beside, ids("com.example.app.ABCDE12345", seller));
        // Also once a profile for any app is added, or beside an Apple ID's copy, which a one-app profile can't update.
        let added = updating("added", &["com.seller.app", "*"], &ours);
        assert_eq!(added, ids("com.seller.app", seller));
        let natural = "com.example.app.ABCDE12345";
        let apple = (natural, "ABCDE12345.com.example.app.ABCDE12345", "Game");
        let two = updating("apple-too", &["com.seller.app"], &[apple, ours[0]]);
        assert_eq!(two, ids("com.seller.app", seller));
        // 1.3.0 repeated a partial wildcard's start.
        let twice = "ABCDE12345.com.seller.com.seller.app";
        let partial = [("com.seller.app", twice, "Game")];
        let kept = updating("partial-kept", &["com.seller.*"], &partial);
        assert_eq!(kept, ids("com.seller.app", twice));
    }

    #[test]
    fn an_app_whose_id_another_has_goes_beside_it() {
        let own = [("com.example.app", "ABCDE12345.com.example.app", "Other")];
        let natural = "com.example.app.ABCDE12345";
        let its_own = updating("others-own", &["com.example.app"], &own);
        assert_eq!(its_own, ids(natural, "ABCDE12345.com.example.app"));
        let any = updating("others-any", &["*"], &own);
        assert_eq!(any, ids(natural, &format!("ABCDE12345.{natural}")));
        // Installed again, it's found there.
        let both = [own[0], (natural, "ABCDE12345.com.example.app", "Game")];
        let again = updating("others-again", &["com.example.app"], &both);
        assert_eq!(again, ids(natural, "ABCDE12345.com.example.app"));
    }

    #[test]
    fn an_apple_ids_copy_is_never_joined_by_an_empty_one() {
        let natural = "com.example.app.ABCDE12345";
        let apple = [(natural, "ABCDE12345.com.example.app.ABCDE12345", "Game")];
        for (n, profile) in ["com.example.app", "com.seller.*"].into_iter().enumerate() {
            let refused = updating(&format!("joined-{n}"), &[profile], &apple);
            assert_eq!(refused, Err(Refusal::SignedOtherwise), "{profile}");
        }
    }

    /// What `settle` gives, with a one-app profile, on `kind` of device with `copies`, each question answered `yes`;
    /// and the questions: the copy's name, and whether it may be an earlier one.
    fn settled(
        kind: DeviceKind,
        custom_id: Option<&str>,
        copies: &[(&str, &str, &str)],
        yes: bool,
    ) -> (Result<String, Refusal>, Vec<(String, bool)>) {
        let seller = app_id("ABCDE12345.com.seller.app");
        let (_f, cert) = one("settled", &[("Entitlements", seller)]);
        let copies: Vec<_> = copies.iter().map(there).collect();
        let target = Target {
            device: Some((PHONE, kind)),
            custom_id,
            installed: &copies,
            ..phone()
        };
        let mut asked = Vec::new();
        let choice = settle(&cert, &target, now(), |copy, earlier| {
            asked.push((copy.name.clone(), earlier));
            yes
        });
        (choice.map(|c| c.app_id), asked)
    }

    #[test]
    fn a_copy_that_may_be_another_app_is_asked_about() {
        let phone = DeviceKind::PhoneOrTablet;
        let (own, seller) = ("com.example.app.ABCDE12345", "com.seller.app");
        let copy = |name| [(seller, "ABCDE12345.com.seller.app", name)];
        let question = |name: &str, earlier| vec![(name.to_string(), earlier)];
        // Perhaps an earlier copy: updated, or nothing installed.
        let maybe = question("Maybe", true);
        let yes = settled(phone, None, &copy("Maybe"), true);
        assert_eq!(yes, (Ok(seller.into()), maybe.clone()));
        let no = settled(phone, None, &copy("Maybe"), false);
        assert_eq!(no, (Err(Refusal::Cancelled), maybe));
        // A typed ID (or the profile's, by its button) that another app has: replaced, or nothing installed.
        let other = question("Other", false);
        let yes = settled(phone, Some(seller), &copy("Other"), true);
        assert_eq!(yes, (Ok(seller.into()), other.clone()));
        let no = settled(phone, Some(seller), &copy("Other"), false);
        assert_eq!(no, (Err(Refusal::Cancelled), other));
        // Nothing to ask.
        for (typed, name, id) in [
            (None, "Game", seller),
            (None, "Other", own),
            (Some(seller), "Game", seller),
            (Some(seller), "Maybe", seller),
        ] {
            let done = settled(phone, typed, &copy(name), false);
            assert_eq!(done, (Ok(id.into()), vec![]), "{typed:?} {name}");
        }
    }

    /// This Mac's copy from 1.3.0 keeps its ID, and so its saves. One signed otherwise is replaced, as macOS lets it be.
    #[test]
    fn a_copy_on_this_mac_keeps_its_id() {
        let earlier = [("com.seller.app", "ABCDE12345.com.seller.app", "Game")];
        let kept = settled(DeviceKind::Mac, None, &earlier, false);
        assert_eq!(kept, (Ok("com.seller.app".into()), vec![]));
        let natural = "com.example.app.ABCDE12345";
        let apple = [(natural, "ABCDE12345.com.example.app.ABCDE12345", "Game")];
        let replaced = settled(DeviceKind::Mac, None, &apple, false);
        assert_eq!(replaced, (Ok(natural.into()), vec![]));
    }

    #[test]
    fn a_copy_under_its_own_id_is_updated_there() {
        let xcode = [("com.example.app", "ABCDE12345.com.example.app", "Game")];
        let updated = updating("xcode", &["*"], &xcode);
        assert_eq!(
            updated,
            ids("com.example.app", "ABCDE12345.com.example.app")
        );
        // The App Store's is another team's.
        let store = [("com.example.app", "ZZZZZ12345.com.example.app", "Game")];
        let natural = "com.example.app.ABCDE12345";
        let beside = updating("store", &["*"], &store);
        assert_eq!(beside, ids(natural, &format!("ABCDE12345.{natural}")));
    }

    /// The ID `own_id` gets with a profile for `profile`, a typed one if any.
    fn id_with(profile: &str, own_id: &str, custom_id: Option<&str>) -> Option<String> {
        let name = format!("{profile}-{own_id}-{}", custom_id.unwrap_or_default());
        let name = name.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let entitlements = app_id(&format!("ABCDE12345.{profile}"));
        let (_f, cert) = one(&name, &[("Entitlements", entitlements)]);
        let target = Target {
            own_id,
            custom_id,
            ..phone()
        };
        Some(choose(&cert, &target, now()).ok()?.app_id)
    }

    #[test]
    fn every_app_keeps_an_id_of_its_own() {
        for profile in ["com.seller.app", "com.seller.*", "*"] {
            let first = id_with(profile, "com.first.game", None).unwrap();
            let second = id_with(profile, "com.second.game", None).unwrap();
            assert_ne!(first, second, "with a profile for {profile}");
        }
        let own = id_with("com.seller.app", "com.first.game", None);
        assert_eq!(own.as_deref(), Some("com.first.game.ABCDE12345"));
        // The profile's own app keeps its ID, as notifications and the like need.
        let own = id_with("com.first.game", "com.first.game", None);
        assert_eq!(own.as_deref(), Some("com.first.game"));
        // Taken back off a device, it has the team already.
        let again = id_with("*", "com.first.game.ABCDE12345", None);
        assert_eq!(again.as_deref(), Some("com.first.game.ABCDE12345"));
    }

    #[test]
    fn a_typed_id_is_used_with_any_profile() {
        for profile in ["com.seller.app", "com.seller.*", "*"] {
            for typed in ["org.mine.app", "com.seller.app"] {
                let id = id_with(profile, "com.first.game", Some(typed));
                assert_eq!(id.as_deref(), Some(typed), "with a profile for {profile}");
            }
        }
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
        let id = |own_id| id_with("com.seller.*", own_id, None).unwrap();
        assert_eq!(
            id("com.example.pixelarcade"),
            "com.seller.com.example.pixelarcade"
        );
        assert_eq!(id("com.seller.game"), "com.seller.game.ABCDE12345");
    }
}
