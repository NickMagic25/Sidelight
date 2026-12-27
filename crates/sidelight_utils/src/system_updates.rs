//! Apple's public list of its systems, and whether a device has the newest it can take, for the reminder to update.
use std::collections::BTreeMap;

use serde::Deserialize;

use crate::github_releases::{compare, numbers};
use crate::{Device, Error};

/// What Apple gives those who manage many devices. Nothing is sent with the request.
const LIST: &str = "https://gdmf.apple.com/v2/pmv";

/// The newest version for each model (`ProductType`).
pub type Newest = BTreeMap<String, String>;

/// What a device runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub model: String,
    pub version: String,
    pub build: String,
}

#[derive(Deserialize)]
struct List {
    #[serde(rename = "PublicAssetSets")]
    public: Sets,
}

/// `iOS` holds iPadOS, tvOS and watchOS too.
#[derive(Deserialize)]
struct Sets {
    #[serde(rename = "iOS")]
    systems: Vec<System>,
}

#[derive(Deserialize)]
struct System {
    #[serde(rename = "ProductVersion")]
    version: String,
    #[serde(rename = "SupportedDevices")]
    models: Vec<String>,
}

/// Asks Apple for its list.
pub async fn newest() -> Result<Newest, Error> {
    let test = option_env!("SIDELIGHT_TEST_SWITCHES")
        .and_then(|_| std::env::var("SIDELIGHT_TEST_SYSTEMS").ok());
    ask(test.as_deref().unwrap_or(LIST)).await
}

async fn ask(list: &str) -> Result<Newest, Error> {
    let answer = sidelight_core::client()?.get(list).send().await;
    let answer = answer.and_then(|a| a.error_for_status());
    let unread = |e: reqwest::Error| Error::Other(format!("Apple's list of systems: {e}"));
    read(&answer.map_err(unread)?.bytes().await.map_err(unread)?)
}

fn read(list: &[u8]) -> Result<Newest, Error> {
    let list: List = serde_json::from_slice(list)
        .map_err(|e| Error::Other(format!("Apple's list of systems: {e}")))?;
    let mut newest = Newest::new();
    for system in list.public.systems {
        for model in system.models {
            let known = newest.entry(model).or_default();
            if compare(&numbers(&system.version), &numbers(known)).is_gt() {
                known.clone_from(&system.version);
            }
        }
    }
    match newest.is_empty() {
        true => Err(Error::Other("Apple's list of systems is empty".into())),
        false => Ok(newest),
    }
}

impl Running {
    /// The version to update to, if there's a newer one for this model. None for a beta, which says the finished
    /// system's number: its build ends in a small letter.
    pub fn behind<'a>(&self, newest: &'a Newest) -> Option<&'a str> {
        let beta = self.build.ends_with(|c: char| c.is_ascii_lowercase());
        let have = numbers(&self.version);
        let offered = newest.get(&self.model)?;
        (!beta && !have.is_empty() && compare(&numbers(offered), &have).is_gt()).then_some(offered)
    }
}

impl Device {
    /// What it runs, if it says; an Apple TV once reached.
    pub async fn running(&self) -> Option<Running> {
        let (model, version) = self.facts().await;
        Some(Running {
            model: model?,
            version: version?,
            build: self.build().await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_web::{answer, serve_once};

    /// Cut from Apple's own answer.
    const ANSWER: &str = r#"{"PublicAssetSets":{
        "iOS":[
            {"ProductVersion":"26.7.5","Build":"23H550","PostingDate":"2026-12-14","ExpirationDate":"2027-03-14",
             "SupportedDevices":["iPad11,3","iPhone18,3"]},
            {"ProductVersion":"27.3.1","Build":"24D72","PostingDate":"2026-12-21","ExpirationDate":"2027-03-21",
             "SupportedDevices":["iPhone18,3","iPad14,8"]},
            {"ProductVersion":"27.3.1","Build":"24K580","PostingDate":"2026-12-21","ExpirationDate":"2027-03-21",
             "SupportedDevices":["AppleTV14,1"]},
            {"ProductVersion":"9.6.4","Build":"20U512","PostingDate":"2026-12-14","ExpirationDate":"2027-03-14",
             "SupportedDevices":["Watch4,1"]}],
        "macOS":[{"ProductVersion":"27.2.1","Build":"26C60","PostingDate":"2026-12-14","ExpirationDate":"2027-03-14",
             "SupportedDevices":["J700AP"]}]},
        "AssetSets":{"iOS":[{"ProductVersion":"28.0","Build":"25A1","PostingDate":"2026-12-21",
             "ExpirationDate":"2027-03-21","SupportedDevices":["iPhone18,3"]}]}}"#;

    fn running(model: &str, version: &str, build: &str) -> Running {
        Running {
            model: model.into(),
            version: version.into(),
            build: build.into(),
        }
    }

    #[test]
    fn a_device_is_offered_the_newest_its_model_can_take() {
        let newest = read(ANSWER.as_bytes()).unwrap();
        let offered = |model, version| {
            let device = running(model, version, "24C101");
            device.behind(&newest).map(str::to_owned)
        };
        for model in ["iPhone18,3", "iPad14,8", "AppleTV14,1"] {
            assert_eq!(offered(model, "27.2.1").as_deref(), Some("27.3.1"));
            assert_eq!(offered(model, "27.3").as_deref(), Some("27.3.1"));
            assert_eq!(offered(model, "9.9").as_deref(), Some("27.3.1"));
        }
        // An older model isn't told of a system it can't take.
        assert_eq!(offered("iPad11,3", "26.2").as_deref(), Some("26.7.5"));
        assert_eq!(offered("iPad11,3", "26.7.5"), None);
        // Up to date, newer than the list, or not on it.
        for version in ["27.3.1", "27.3.1.0", "27.4", "28.0"] {
            assert_eq!(offered("iPhone18,3", version), None, "{version}");
        }
        assert_eq!(offered("iPhone99,1", "27.0"), None);
        assert_eq!(offered("iPhone18,3", ""), None);
    }

    /// A beta says the finished system's number; its build ends in a small letter.
    #[test]
    fn a_beta_is_left_alone() {
        let newest = read(ANSWER.as_bytes()).unwrap();
        let beta = running("iPhone18,3", "27.3", "24D5040f");
        assert_eq!(beta.behind(&newest), None);
        let finished = running("iPhone18,3", "27.3", "24D60");
        assert_eq!(finished.behind(&newest), Some("27.3.1"));
    }

    #[tokio::test]
    async fn the_list_is_asked_for_and_anything_else_is_an_error() {
        let ask_for = async |status, body: &str| {
            let length = Some(body.len());
            ask(&serve_once(answer(status, length, body.as_bytes())).await).await
        };
        let newest = ask_for("200 OK", ANSWER).await.unwrap();
        assert_eq!(newest["iPad14,8"], "27.3.1");
        assert!(ask_for("503 Service Unavailable", ANSWER).await.is_err());
        for body in ["", "<html>", "{}", r#"{"PublicAssetSets":{"iOS":[]}}"#] {
            assert!(ask_for("200 OK", body).await.is_err(), "{body}");
        }
    }

    /// Asks Apple itself: `cargo test -p sidelight_utils apple_answers -- --ignored`.
    #[tokio::test]
    #[ignore = "asks Apple"]
    async fn apple_answers() {
        let newest = newest().await.unwrap();
        for model in ["iPhone18,3", "iPad14,8", "AppleTV14,1", "iPad11,3"] {
            println!("{model}: {}", newest[model]);
        }
    }
}
