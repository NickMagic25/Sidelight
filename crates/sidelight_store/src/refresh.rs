//! Auto Refresh's list: each phone's apps, as Sidelight's own signed copies.

use std::net::IpAddr;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Fields are written in this order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshDevice {
    pub udid: String,
    pub name: String,
    pub account: String, // the account's email
    pub apps: Vec<RefreshApp>,
    pub is_mac: bool,
    /// How refresh from anywhere last reached it.
    #[serde(default)]
    pub remote: RemoteLink,
    /// An Apple TV, reached on this computer's network only (`sidelight_utils::apple_tv`); left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apple_tv: bool,
}

impl RefreshDevice {
    /// Whether refresh from anywhere reaches it through Tailscale: an iPhone or iPad, not a Mac or an Apple TV.
    pub fn through_tailscale(&self) -> bool {
        !self.is_mac && !self.apple_tv
    }

    /// The app on its list that an app with the bundle ID `original_id` updates in place: matched by the ID it
    /// came with, or, for apps listed before that was kept, by the ID it was signed with, `<original_id>.<team>`.
    pub fn listed(&self, original_id: &str) -> Option<&RefreshApp> {
        let signed_default = |id: &str| {
            id.strip_prefix(original_id)
                .and_then(|team| team.strip_prefix('.'))
                .is_some_and(|team| {
                    team.len() == 10
                        && team
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                })
        };
        self.apps.iter().find(|app| match &app.original_bundle_id {
            Some(original) => original == original_id,
            None => app.bundle_id.as_deref().is_some_and(signed_default),
        })
    }

    /// Auto Refresh's starting position for an app, on both install pages: on for an update of an app on the list
    /// (`Some`, saying whether it's the last one there), off (`None`) for any other.
    pub fn on_list(&self, original_id: &str) -> Option<bool> {
        self.listed(original_id).map(|_| self.apps.len() == 1)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)] // also fills a short array, which a missing `Option` alone doesn't
pub struct RemoteLink {
    pub address: Option<IpAddr>,
    pub name: Option<String>,
    pub port: Option<u16>,
    pub last_reached: Option<DateTime<Utc>>,
    pub typed_name: Option<String>, // for a phone not found
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshApp {
    pub path: PathBuf,
    pub name: Option<String>,
    pub bundle_id: Option<String>,
    /// `DAYS_EARLY` before the profile ends.
    pub scheduled_refresh: DateTime<Utc>,
    /// After a new certificate: sign again, not only new profiles.
    #[serde(default)]
    pub resign_owed: bool,
    /// The bundle ID the app came with, before signing changed it; `None` in older entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_bundle_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(signed: &str, original: Option<&str>) -> RefreshApp {
        RefreshApp {
            path: PathBuf::new(),
            name: None,
            bundle_id: Some(signed.into()),
            scheduled_refresh: Utc::now(),
            resign_owed: false,
            original_bundle_id: original.map(Into::into),
        }
    }

    #[test]
    fn an_update_finds_the_app_it_replaces() {
        let phone = RefreshDevice {
            udid: "u".into(),
            name: "iPad".into(),
            account: "a".into(),
            apps: vec![
                kept("com.game.one.ABCDE12345", None),
                kept("my.typed.id", Some("com.game.two")),
                kept("com.game.three.extra.ABCDE12345", None),
                kept("com.example.game2", None),
                kept("com.example.thing.abcde12345", None),
            ],
            is_mac: false,
            remote: RemoteLink::default(),
            apple_tv: false,
        };
        let signed = |id: &str| phone.listed(id).and_then(|a| a.bundle_id.clone());
        assert_eq!(
            signed("com.game.one").as_deref(),
            Some("com.game.one.ABCDE12345")
        );
        assert_eq!(signed("com.game.two").as_deref(), Some("my.typed.id")); // a typed ID, kept beside it
        assert_eq!(signed("com.game").as_deref(), None); // only one part after the ID: the team
        assert_eq!(signed("com.game.three").as_deref(), None);
        assert_eq!(signed("my.typed").as_deref(), None);
        // A typed ID one part longer isn't a team: a team is 10 capitals and digits.
        assert_eq!(signed("com.example").as_deref(), None);
        assert_eq!(signed("com.example.thing").as_deref(), None);
        assert_eq!(
            signed("com.game.three.extra").as_deref(),
            Some("com.game.three.extra.ABCDE12345")
        );
    }
}
