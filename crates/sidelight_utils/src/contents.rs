//! What a device holds, for the Apps and Profiles page: its sideloaded apps, the provisioning profiles on it, and
//! its model, system and Developer Mode.

use std::collections::HashMap;
use std::time::SystemTime;

use idevice::IdeviceService;
use idevice::lockdown::LockdownClient;
use plist::{Dictionary, Value};
use sidelight_core::MobileProvision;

use crate::device::{CONNECTION_LABEL, INSTALLATION_LABEL, NOT_CONNECTED, shown_name};
use crate::{Device, Error};

/// The end of Apple's own signature on App Store and TestFlight apps ("Apple iPhone OS Application Signing", "Apple
/// TVOS Application Signing"): every other app was sideloaded.
const APPLE_SIGNED: &str = " Application Signing";

/// Model names by `ProductType`, from Xcode's `device_traits.db` (iPhoneOS and AppleTVOS platforms; devices that
/// run iOS 15 or later).
const MODELS: &str = include_str!("models.txt");

#[derive(Debug, Default)]
pub struct Contents {
    /// Its model's name, or its `ProductType` when it's newer than the list.
    pub model: Option<String>,
    /// Such as "iOS 26.2".
    pub system: Option<String>,
    pub developer_mode: Option<bool>,
    pub apps: Vec<App>,
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    /// The PNG the Home Screen shows, when the device gives it.
    pub icon: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub uuid: String,
    pub name: String,
    /// Its App ID without the team's prefix, such as `com.example.app.ABCDE12345` or `*`.
    pub app_id: String,
    /// "Name (TEAMID)".
    pub team: String,
    pub expires: SystemTime,
    /// The certificates (DER) an app must be signed with to run under it.
    pub certificates: Vec<Vec<u8>>,
}

impl From<&MobileProvision> for Profile {
    fn from(profile: &MobileProvision) -> Self {
        let id = profile.team().unwrap_or_default();
        let team = match profile.team_name() {
            "" => id.to_owned(),
            name => format!("{name} ({id})"),
        };
        Profile {
            uuid: profile.uuid().to_owned(),
            name: profile.name().to_owned(),
            app_id: profile.bundle_id().unwrap_or_default(),
            team,
            expires: profile.expires(),
            certificates: profile.certificates().to_vec(),
        }
    }
}

impl Profile {
    /// Whether an app with `bundle_id` runs under it: the same App ID, or after a wildcard's start.
    pub fn fits(&self, bundle_id: &str) -> bool {
        match self.app_id.strip_suffix('*') {
            Some(start) => bundle_id.len() > start.len() && bundle_id.starts_with(start),
            None => self.app_id == bundle_id,
        }
    }

    /// Ran out, or replaced: another for the same App ID runs out later and takes every certificate this one does,
    /// so whatever runs under this one runs under that one too. Either way, taking it off changes nothing.
    pub fn old(&self, all: &[Profile], now: SystemTime) -> bool {
        self.expires <= now
            || all.iter().any(|other| {
                other.uuid != self.uuid
                    && other.app_id == self.app_id
                    && other.expires > self.expires
                    && self
                        .certificates
                        .iter()
                        .all(|c| other.certificates.contains(c))
            })
    }

    /// How narrowly it fits: highest for one app, else the length of a wildcard's start.
    fn specificity(&self) -> usize {
        self.app_id.strip_suffix('*').map_or(usize::MAX, str::len)
    }
}

/// The name of the model `product_type` (such as `iPhone18,3`), if it's on the list.
pub fn model_name(product_type: &str) -> Option<&'static str> {
    MODELS
        .lines()
        .find_map(|line| line.strip_prefix(product_type)?.strip_prefix('|'))
}

/// When the profile that lets `bundle_id` run ends: among those that fit it most narrowly (its own App ID before a
/// wildcard), the latest.
pub fn runs_out(profiles: &[Profile], bundle_id: &str) -> Option<SystemTime> {
    let fitting = profiles.iter().filter(|p| p.fits(bundle_id));
    let narrowest = fitting.clone().map(Profile::specificity).max()?;
    fitting
        .filter(|p| p.specificity() == narrowest)
        .map(|p| p.expires)
        .max()
}

/// An app someone sideloaded: signed by anyone but Apple.
pub fn sideloaded(info: &Dictionary) -> bool {
    let signer = info.get("SignerIdentity").and_then(Value::as_string);
    !signer.is_some_and(|signer| signer.starts_with("Apple ") && signer.ends_with(APPLE_SIGNED))
}

/// The product type, system version and Developer Mode (`None`: not said) from a tunnel's handshake.
pub fn tunnel_facts(
    properties: &HashMap<String, Value>,
) -> (Option<&str>, Option<&str>, Option<bool>) {
    let text = |key: &str| properties.get(key)?.as_string();
    (
        text("ProductType"),
        text("OSVersion"),
        properties
            .get("DeveloperModeStatus")
            .and_then(Value::as_boolean),
    )
}

fn text(info: &Dictionary, key: &str) -> String {
    info.get(key)
        .and_then(Value::as_string)
        .unwrap_or_default()
        .to_owned()
}

impl Device {
    /// Everything the Apps and Profiles page shows. An Apple TV must already have its tunnel open.
    pub async fn contents(&self) -> Result<Contents, Error> {
        let link = self.link(INSTALLATION_LABEL)?;
        let mut installed = link.installation_proxy().await?;
        let found = installed.get_apps(Some("User"), None).await?;
        let mut apps = Vec::new();
        for (bundle_id, info) in found {
            let Some(dict) = info.as_dictionary().filter(|d| sideloaded(d)) else {
                continue;
            };
            apps.push(App {
                name: shown_name(&info).unwrap_or_else(|| bundle_id.clone()),
                version: text(dict, "CFBundleShortVersionString"),
                bundle_id,
                icon: None,
            });
        }
        // An icon that isn't given (or a device with no Home Screen service) leaves the plain tile.
        if let Ok(mut home) = link.springboard().await {
            for app in &mut apps {
                app.icon = home.get_icon_pngdata(app.bundle_id.clone()).await.ok();
            }
        }
        let profiles = link
            .misagent()
            .await?
            .copy_all()
            .await?
            .into_iter()
            .filter_map(|data| MobileProvision::load_with_bytes(data).ok())
            .map(|p| Profile::from(&p))
            .collect();
        let (product, version) = self.facts().await;
        Ok(Contents {
            model: product.map(|p| model_name(&p).map_or(p.clone(), str::to_owned)),
            system: version.map(|v| format!("{} {v}", self.system_name())),
            developer_mode: self.developer_mode().await,
            apps,
            profiles,
        })
    }

    /// Takes the profiles `uuids` off the device, stopping at the first it refuses.
    pub async fn remove_profiles(&self, uuids: &[String]) -> Result<(), Error> {
        let mut profiles = self.link(INSTALLATION_LABEL)?.misagent().await?;
        for uuid in uuids {
            profiles.remove(uuid).await?;
        }
        Ok(())
    }

    /// iOS, iPadOS or tvOS.
    pub fn system_name(&self) -> &'static str {
        match (self.apple_tv, self.tablet) {
            (true, _) => "tvOS",
            (_, true) => "iPadOS",
            _ => "iOS",
        }
    }

    /// Its `ProductType` and system version from the tunnel's handshake, else from lockdown.
    pub(crate) async fn facts(&self) -> (Option<String>, Option<String>) {
        if let Some(tunnel) = &self.tunnel {
            let open = tunnel.0.lock().await;
            let (product, version, _) = tunnel_facts(&open.1.properties);
            return (product.map(str::to_owned), version.map(str::to_owned));
        }
        let Ok(provider) = self.lockdown(CONNECTION_LABEL, NOT_CONNECTED) else {
            return (None, None);
        };
        let Ok(mut lockdown) = LockdownClient::connect(&*provider).await else {
            return (None, None);
        };
        let mut value = async |key| match lockdown.get_value(Some(key), None).await {
            Ok(Value::String(text)) => Some(text),
            _ => None,
        };
        (value("ProductType").await, value("ProductVersion").await)
    }

    /// The system's build, such as `24D72`: a phone tells it only to a computer it trusts, an Apple TV once reached.
    pub(crate) async fn build(&self) -> Option<String> {
        let build = match &self.tunnel {
            Some(tunnel) => {
                let open = tunnel.0.lock().await;
                open.1.properties.get("BuildVersion").cloned()
            }
            None => {
                let mut lockdown = self.trusted().await?;
                lockdown.get_value(Some("BuildVersion"), None).await.ok()
            }
        };
        build?.into_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn profile(uuid: &str, app_id: &str, days: i64) -> Profile {
        signed_with(uuid, app_id, days, b"one")
    }

    fn signed_with(uuid: &str, app_id: &str, days: i64, certificate: &[u8]) -> Profile {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let shift = Duration::from_secs(days.unsigned_abs() * 86_400);
        Profile {
            uuid: uuid.into(),
            name: String::new(),
            app_id: app_id.into(),
            team: String::new(),
            expires: if days < 0 { now - shift } else { now + shift },
            certificates: vec![certificate.to_vec()],
        }
    }

    #[test]
    fn names_models_and_leaves_new_ones_as_they_are() {
        assert_eq!(model_name("iPhone18,3"), Some("iPhone 17"));
        assert_eq!(
            model_name("AppleTV14,1"),
            Some("Apple TV 4K (3rd generation)")
        );
        assert_eq!(model_name("iPhone1,1"), None);
        // One that starts the same as another isn't taken for it.
        assert_eq!(model_name("iPhone18"), None);
    }

    #[test]
    fn only_run_out_and_replaced_profiles_are_old() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let all = [
            profile("new", "com.example.app", 5),
            profile("older", "com.example.app", 2),
            profile("gone", "com.example.other", -1),
            profile("alone", "com.example.third", 3),
            profile("any", "*", 300),
            // Made for a certificate the newer one doesn't take: an app signed with it still needs this one.
            signed_with("other certificate", "com.example.app", 1, b"two"),
        ];
        let old: Vec<_> = all
            .iter()
            .filter(|p| p.old(&all, now))
            .map(|p| &*p.uuid)
            .collect();
        assert_eq!(old, ["older", "gone"]);
    }

    #[test]
    fn an_app_runs_until_its_latest_fitting_profile_ends() {
        let all = [
            profile("a", "com.example.app", 2),
            profile("b", "com.example.app", 6),
            profile("w", "com.example.*", 4),
        ];
        let latest = all.iter().find(|p| p.uuid == "b").map(|p| p.expires);
        assert_eq!(runs_out(&all, "com.example.app"), latest);
        // Its own App ID's profile counts, though a wildcard one runs out later.
        let all = [
            all[0].clone(),
            all[1].clone(),
            all[2].clone(),
            profile("any", "*", 9),
        ];
        assert_eq!(runs_out(&all, "com.example.app"), latest);
        let wildcard = all.iter().find(|p| p.uuid == "w").map(|p| p.expires);
        assert_eq!(runs_out(&all, "com.example.game"), wildcard);
        // Any other app runs under the catch-all; with none, nothing fits.
        let any = all.iter().find(|p| p.uuid == "any").map(|p| p.expires);
        assert_eq!(runs_out(&all, "org.other.app"), any);
        assert_eq!(runs_out(&all[..3], "org.other.app"), None);
    }
}
