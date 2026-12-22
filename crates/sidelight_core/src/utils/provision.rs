use std::path::{Path, PathBuf};

use plist::{Date, Dictionary, Value};

use super::MachO;
use crate::Error;

const TEAM_ID: &str = "com.apple.developer.team-identifier";
const KEYCHAIN_GROUPS: &str = "keychain-access-groups";
const APP_ID: &str = "application-identifier";

/// A provisioning profile: Apple's signed plist that lets apps of an App ID run on the listed devices.
#[derive(Clone)]
pub struct MobileProvision {
    pub data: Vec<u8>,
    entitlements: Dictionary,
    expiration_date: Date,
    created: Option<Date>,
    name: String,
    uuid: String,
    team: Option<String>,
    team_name: String,
    platforms: Vec<String>,
    devices: Vec<String>,
    all_devices: bool,
    certificates: Vec<Vec<u8>>,
}

impl MobileProvision {
    pub fn load_with_path<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        Self::load_with_bytes(std::fs::read(path)?)
    }

    pub fn load_with_bytes(data: Vec<u8>) -> Result<Self, Error> {
        let plist = Value::from_reader_xml(signed_plist(&data)?)?;
        let field = |key| plist.as_dictionary()?.get(key);
        let entitlements = field("Entitlements").and_then(Value::as_dictionary);
        let expiration_date = field("ExpirationDate").and_then(Value::as_date);
        let (Some(entitlements), Some(expiration_date)) = (entitlements, expiration_date) else {
            return Err(Error::ProvisioningEntitlementsUnknown);
        };
        let text = |key| {
            field(key)
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_owned()
        };
        let texts = |key| -> Vec<String> {
            let items = field(key).and_then(Value::as_array).map(Vec::as_slice);
            let items = items
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_string);
            items.map(str::to_owned).collect()
        };
        let certificates = field("DeveloperCertificates").and_then(Value::as_array);
        let certificates = certificates.map(Vec::as_slice).unwrap_or_default();
        Ok(Self {
            entitlements: entitlements.clone(),
            expiration_date,
            created: field("CreationDate").and_then(Value::as_date),
            name: text("Name"),
            uuid: text("UUID"),
            team: texts("TeamIdentifier").into_iter().next(),
            team_name: text("TeamName"),
            platforms: texts("Platform"),
            devices: texts("ProvisionedDevices"),
            all_devices: field("ProvisionsAllDevices").and_then(Value::as_boolean) == Some(true),
            certificates: certificates
                .iter()
                .filter_map(Value::as_data)
                .map(<[u8]>::to_vec)
                .collect(),
            data,
        })
    }

    pub fn entitlements(&self) -> &Dictionary {
        &self.entitlements
    }

    pub fn expiration_date(&self) -> &Date {
        &self.expiration_date
    }

    pub fn expires(&self) -> std::time::SystemTime {
        self.expiration_date.into()
    }

    pub fn created(&self) -> Option<std::time::SystemTime> {
        self.created.map(Into::into)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn uuid(&self) -> &str {
        &self.uuid
    }

    pub fn team(&self) -> Option<&str> {
        self.team.as_deref()
    }

    /// The team's name as Apple shows it (empty when the profile doesn't say).
    pub fn team_name(&self) -> &str {
        &self.team_name
    }

    pub fn for_ios(&self) -> bool {
        self.platforms.iter().any(|p| p == "iOS")
    }

    pub fn for_apple_tv(&self) -> bool {
        self.platforms.iter().any(|p| p == "tvOS")
    }

    pub fn all_devices(&self) -> bool {
        self.all_devices
    }

    /// Whether the device `udid` may run apps signed with it (UDIDs compared whatever their case).
    pub fn lists(&self, udid: &str) -> bool {
        self.all_devices || self.devices.iter().any(|d| d.eq_ignore_ascii_case(udid))
    }

    /// How many devices it lists (none for one that allows all).
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// False for an App Store profile, which lists no devices and doesn't allow all.
    pub fn installs_on_devices(&self) -> bool {
        self.all_devices || !self.devices.is_empty()
    }

    /// The certificates it was made for (DER).
    pub fn certificates(&self) -> &[Vec<u8>] {
        &self.certificates
    }

    /// Whether an app with the bundle ID `app_id` fits its App ID: the same, or after a wildcard's start.
    pub fn fits(&self, app_id: &str) -> bool {
        match self.bundle_id() {
            Some(own) => match own.strip_suffix('*') {
                Some(start) => app_id.len() > start.len() && app_id.starts_with(start),
                None => own == app_id,
            },
            None => false,
        }
    }

    /// How narrowly its App ID fits: highest for one app, else the length of a wildcard's start.
    pub fn specificity(&self) -> usize {
        match self.bundle_id() {
            Some(own) => own.strip_suffix('*').map_or(usize::MAX, str::len),
            None => 0,
        }
    }

    /// Whether an app may be signed as `app_id` (an App ID with its team's prefix).
    pub fn allows(&self, app_id: &str) -> bool {
        match self.app_id() {
            Some(own) => match own.strip_suffix('*') {
                Some(start) => app_id.len() > start.len() && app_id.starts_with(start),
                None => own == app_id,
            },
            None => false,
        }
    }

    /// The App ID an app with the bundle ID `id` is signed as: a one-app profile's own whatever the bundle ID, which iOS
    /// doesn't compare.
    pub fn signed_as(&self, id: &str) -> Option<String> {
        self.app_id().map(|own| filled(own, id))
    }

    /// Signs as `app_id` in place of what `signed_as` gives.
    pub fn sign_as(&mut self, app_id: &str) {
        self.entitlements.insert(APP_ID.into(), app_id.into());
    }

    fn app_id(&self) -> Option<&str> {
        self.entitlements.get(APP_ID).and_then(Value::as_string)
    }

    pub fn entitlements_as_bytes(&self) -> Result<Vec<u8>, Error> {
        let mut xml = Vec::new();
        Value::Dictionary(self.entitlements.clone()).to_writer_xml(&mut xml)?;
        Ok(xml)
    }

    /// The App ID the profile is for, without its team's prefix.
    pub fn bundle_id(&self) -> Option<String> {
        let app_id = self.app_id()?;
        Some(without_team(app_id).unwrap_or(app_id).to_owned())
    }

    fn team_id(&self) -> Option<&str> {
        self.entitlements.get(TEAM_ID).and_then(Value::as_string)
    }

    /// Fits the profile's entitlements to the app at `binary_path`: its wildcards become `new_application_id`, and
    /// the program's own keychain groups replace the profile's, moved to the profile's team.
    pub fn merge_entitlements(
        &mut self,
        binary_path: PathBuf,
        new_application_id: &str,
    ) -> Result<(), Error> {
        // Filled first: a program with no entitlements of its own, or one that can't be read, still needs them.
        for value in self.entitlements.values_mut() {
            fill_wildcards(value, new_application_id);
        }
        let program = MachO::new(&binary_path)?;
        let team = self.team_id().map(str::to_owned);
        if let Some(Value::Array(groups)) = program
            .entitlements()
            .as_ref()
            .and_then(|wanted| wanted.get(KEYCHAIN_GROUPS))
        {
            self.entitlements
                .insert(KEYCHAIN_GROUPS.to_string(), Value::Array(groups.clone()));
        }
        if let Some(Value::Array(groups)) = self.entitlements.get_mut(KEYCHAIN_GROUPS) {
            // A group must start with a team's ID (others, such as com.apple.token, are refused).
            groups.retain(|g| g.as_string().and_then(without_team).is_some());
            if let Some(team) = &team {
                for group in groups.iter_mut() {
                    if let Value::String(name) = group
                        && let Some(rest) = without_team(name)
                    {
                        *name = format!("{team}.{rest}");
                    }
                }
            }
        }
        Ok(())
    }

    /// Puts `groups` (only this team's) first in keychain-access-groups, so the app still reads what an earlier
    /// install of it kept in the keychain; the first group is where it writes.
    pub fn keep_keychain_groups(&mut self, groups: &[String]) {
        let Some(prefix) = self.team_id().map(|team| format!("{team}.")) else {
            return;
        };
        let mut kept: Vec<Value> = groups
            .iter()
            .filter(|g| g.starts_with(&prefix))
            .map(|g| Value::String(g.clone()))
            .collect();
        if kept.is_empty() {
            return;
        }
        if let Some(Value::Array(current)) = self.entitlements.get(KEYCHAIN_GROUPS) {
            for group in current {
                if !kept.contains(group) {
                    kept.push(group.clone());
                }
            }
        }
        self.entitlements
            .insert(KEYCHAIN_GROUPS.to_string(), Value::Array(kept));
    }
}

/// The plist inside the profile's signature, from the first `<plist` to the last `</plist>`.
fn signed_plist(data: &[u8]) -> Result<&[u8], Error> {
    const OPEN: &[u8] = b"<plist";
    const CLOSE: &[u8] = b"</plist>";
    let start = data.windows(OPEN.len()).position(|w| w == OPEN);
    let end = data.windows(CLOSE.len()).rposition(|w| w == CLOSE);
    match (start, end) {
        (Some(start), Some(end)) => data
            .get(start..end + CLOSE.len())
            .ok_or(Error::ProvisioningEntitlementsUnknown),
        _ => Err(Error::ProvisioningEntitlementsUnknown),
    }
}

/// What follows a team's prefix (ten capital letters or digits, and a dot), if `id` has one.
fn without_team(id: &str) -> Option<&str> {
    let (team, rest) = id.split_at_checked(10)?;
    let rest = rest.strip_prefix('.')?;
    team.bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .then_some(rest)
}

/// `pattern` with its wildcard filled for the bundle ID `id`: a partial one's start isn't repeated.
fn filled(pattern: &str, id: &str) -> String {
    let start = pattern.strip_suffix('*').filter(|s| !s.contains('*'));
    let Some(start) = start else {
        return pattern.replace('*', id);
    };
    let named = without_team(start).unwrap_or(start);
    format!("{start}{}", id.strip_prefix(named).unwrap_or(id))
}

fn fill_wildcards(value: &mut Value, app_id: &str) {
    match value {
        Value::String(s) => *s = filled(s, app_id),
        Value::Array(items) => items.iter_mut().for_each(|v| fill_wildcards(v, app_id)),
        Value::Dictionary(dict) => dict.values_mut().for_each(|v| fill_wildcards(v, app_id)),
        _ => {}
    }
}

/// A profile as bare plist bytes, for tests: an iOS development profile for any app of team ABCDE12345, running out
/// a year from now, with `fields` replacing or adding top-level keys.
#[cfg(any(test, feature = "test-helpers"))]
pub fn test_profile(fields: &[(&str, Value)]) -> Vec<u8> {
    let year = std::time::SystemTime::now() + std::time::Duration::from_secs(365 * 24 * 3600);
    let mut entitlements = Dictionary::new();
    entitlements.insert("application-identifier".into(), "ABCDE12345.*".into());
    entitlements.insert(TEAM_ID.into(), "ABCDE12345".into());
    let mut profile = Dictionary::new();
    profile.insert("Name".into(), "Test".into());
    profile.insert("UUID".into(), "11111111-2222-3333-4444-555555555555".into());
    profile.insert(
        "TeamIdentifier".into(),
        Value::Array(vec!["ABCDE12345".into()]),
    );
    profile.insert("Platform".into(), Value::Array(vec!["iOS".into()]));
    profile.insert("ExpirationDate".into(), Value::Date(year.into()));
    profile.insert("Entitlements".into(), Value::Dictionary(entitlements));
    for (key, value) in fields {
        profile.insert((*key).into(), value.clone());
    }
    let mut out = Vec::new();
    Value::Dictionary(profile).to_writer_xml(&mut out).unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(fields: &[(&str, Value)]) -> MobileProvision {
        MobileProvision::load_with_bytes(test_profile(fields)).unwrap()
    }

    fn app_id(id: &str) -> Value {
        let mut entitlements = Dictionary::new();
        entitlements.insert("application-identifier".into(), id.into());
        Value::Dictionary(entitlements)
    }

    fn strings(items: &[&str]) -> Value {
        Value::Array(items.iter().map(|s| Value::from(*s)).collect())
    }

    #[test]
    fn reads_name_uuid_team_platform() {
        let p = load(&[]);
        assert_eq!(p.name(), "Test");
        assert_eq!(p.uuid(), "11111111-2222-3333-4444-555555555555");
        assert_eq!(p.team(), Some("ABCDE12345"));
        assert!(p.for_ios());
        assert!(!p.for_apple_tv());
    }

    #[test]
    fn tvos_profile_is_for_apple_tv() {
        let p = load(&[("Platform", strings(&["tvOS"]))]);
        assert!(p.for_apple_tv());
        assert!(!p.for_ios());
    }

    #[test]
    fn lists_device_whatever_the_case() {
        let p = load(&[(
            "ProvisionedDevices",
            strings(&["00008030-001A2B3C4D5E802E"]),
        )]);
        assert!(p.lists("00008030-001a2b3c4d5e802e"));
        assert!(!p.lists("00008030-001A2B3C4D5E8000"));
        assert!(p.installs_on_devices());
    }

    #[test]
    fn all_devices_lists_any() {
        let p = load(&[("ProvisionsAllDevices", true.into())]);
        assert!(p.all_devices());
        assert!(p.lists("anything"));
        assert!(p.installs_on_devices());
    }

    #[test]
    fn app_store_profile_installs_nowhere() {
        assert!(!load(&[]).installs_on_devices());
    }

    #[test]
    fn wildcards_fit() {
        assert!(load(&[]).fits("a.b"));
        let partial = load(&[("Entitlements", app_id("ABCDE12345.com.seller.*"))]);
        assert!(partial.fits("com.seller.x"));
        assert!(!partial.fits("com.sellerx"));
        assert!(!partial.fits("com.seller"));
        let exact = load(&[("Entitlements", app_id("ABCDE12345.com.seller.app"))]);
        assert!(exact.fits("com.seller.app"));
        assert!(!exact.fits("com.seller.app.ext"));
    }

    #[test]
    fn signed_as_fills_the_wildcard_once() {
        let profile = |id: &str| load(&[("Entitlements", app_id(id))]);
        let signed = |of: &str, id: &str| profile(of).signed_as(id).unwrap();
        assert_eq!(signed("ABCDE12345.*", "a.b"), "ABCDE12345.a.b");
        assert_eq!(signed("ABCDE12345.a.*", "a.b"), "ABCDE12345.a.b");
        assert_eq!(signed("ABCDE12345.a.*", "x.b"), "ABCDE12345.a.x.b");
        assert_eq!(signed("ABCDE12345.a.b", "x.y"), "ABCDE12345.a.b");
        for (of, app, may) in [
            ("ABCDE12345.*", "ABCDE12345.a.b", true),
            ("ABCDE12345.*", "ZZZZZ12345.a.b", false),
            ("ABCDE12345.a.*", "ABCDE12345.x.b", false),
            ("ABCDE12345.a.b", "ABCDE12345.a.b", true),
            ("ABCDE12345.a.b", "ABCDE12345.a.c", false),
        ] {
            assert_eq!(profile(of).allows(app), may, "{of} {app}");
        }
    }

    #[test]
    fn exact_is_most_specific() {
        let exact = load(&[("Entitlements", app_id("ABCDE12345.com.seller.app"))]);
        let partial = load(&[("Entitlements", app_id("ABCDE12345.com.seller.*"))]);
        assert_eq!(exact.specificity(), usize::MAX);
        assert_eq!(partial.specificity(), 11);
        assert_eq!(load(&[]).specificity(), 0);
    }

    #[test]
    fn certificates_and_expiry_read() {
        let p = load(&[(
            "DeveloperCertificates",
            Value::Array(vec![Value::Data(vec![1, 2, 3])]),
        )]);
        assert_eq!(p.certificates(), &[vec![1u8, 2, 3]]);
        assert!(p.expires() > std::time::SystemTime::now());
    }
}
