//! Read stable iOS releases and optional GitHub pre-releases. A preview key
//! binds an import to one exact offer. A saved selector follows its app across
//! releases without storing temporary asset URLs.
use std::{cmp::Ordering, collections::HashMap, fmt, sync::LazyLock};

use regex::Regex;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{Error::*, Result, network};

#[derive(Clone, Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Choice {
    pub key: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub prerelease: bool,
    #[serde(skip)]
    pub link: String,
    #[serde(skip)]
    pub digest: String,
    #[serde(skip)]
    pub selector: String,
}

fn hash(parts: &[&str]) -> String {
    hex::encode(Sha256::digest(parts.join("\0").as_bytes()))
}

fn text(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
}

fn numeric(version: &str) -> bool {
    version
        .split('.')
        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

// Compare dotted, unsigned numbers without bounded integer conversions.
// Build changes and test suffixes are never upgrades by themselves.
pub(crate) fn higher(next: &str, current: &str) -> bool {
    if !numeric(next) || !numeric(current) {
        return false;
    }
    let (mut left, mut right) = (next.split('.'), current.split('.'));
    loop {
        let (l, r) = (left.next(), right.next());
        if l.is_none() && r.is_none() {
            return false;
        }
        let l = l.unwrap_or("").trim_start_matches('0');
        let r = r.unwrap_or("").trim_start_matches('0');
        match (l.len(), l).cmp(&(r.len(), r)) {
            Ordering::Equal => {}
            Ordering::Greater => return true,
            Ordering::Less => return false,
        }
    }
}

fn ipa(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ipa") || ext.eq_ignore_ascii_case("tipa"))
}

pub(super) fn tag_version(tag: &str) -> &str {
    tag.strip_prefix(['v', 'V']).unwrap_or(tag)
}

fn route(address: &str, tests: bool) -> Result<(&'static str, String)> {
    static REPO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/([A-Za-z0-9-]+)/([A-Za-z0-9_.-]+)(/releases(/latest)?)?/?$").unwrap()
    });
    let url = network::link(address, true)?;
    if ipa(url.path()) {
        if tests {
            return Err(InvalidSource);
        }
        return Ok((
            "ipa",
            url.path().rsplit('/').next().unwrap_or("").to_owned(),
        ));
    }
    if matches!(url.domain(), Some("github.com" | "www.github.com")) {
        let parts = REPO.captures(url.path()).ok_or(InvalidLink)?;
        if matches!(&parts[2], "." | "..") {
            return Err(InvalidLink);
        }
        let suffix = if tests { "?per_page=100" } else { "/latest" };
        let endpoint = format!(
            "https://api.github.com/repos/{}/{}/releases{suffix}",
            &parts[1], &parts[2]
        );
        return Ok(("github", endpoint));
    }
    if tests {
        return Err(InvalidSource);
    }
    Ok(("feed", address.to_owned()))
}

pub(super) async fn preview(address: &str, tests: bool) -> Result<(&'static str, Vec<Choice>)> {
    let (kind, target) = route(address, tests)?;
    let mut choices = if kind == "ipa" {
        vec![Choice {
            name: target,
            link: address.to_owned(),
            ..Choice::default()
        }]
    } else {
        let bytes = network::metadata(&target).await?;
        let name = address.to_owned();
        return tokio::task::spawn_blocking(move || {
            let raw = serde_json::from_slice::<&RawValue>(&bytes).map_err(|_| InvalidSource)?;
            let mut choices = if kind == "github" {
                github(raw, tests)?
            } else {
                feed(raw)?
            };
            identify(&name, tests, &mut choices)?;
            Ok((kind, choices))
        })
        .await
        .map_err(|_| Storage)?;
    };
    identify(address, tests, &mut choices)?;
    Ok((kind, choices))
}

/// Leaves out what can't be offered, so one bad entry doesn't take the others' updates away.
fn identify(address: &str, tests: bool, choices: &mut Vec<Choice>) -> Result<()> {
    choices.retain(|c| text(&c.name) && c.digest.len() <= 128 && !c.digest.contains('\0'));
    if choices.is_empty() {
        return Err(NoApps);
    }
    for c in choices {
        c.key = hash(&[
            address,
            &c.name,
            &c.bundle_id,
            &c.version,
            &c.link,
            &c.digest,
        ]);
        if tests {
            c.key = hash(&[
                &c.key,
                "includePrereleases",
                if c.prerelease { "true" } else { "false" },
            ]);
        }
    }
    Ok(())
}

// Borrow each array member from the bounded response. Don't expand arbitrary
// metadata or huge arrays into an unbounded tree of owned JSON values.
fn array(raw: Option<&RawValue>, max: usize) -> Result<Vec<&RawValue>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    struct Bounded<'a> {
        max: usize,
        overflow: &'a mut bool,
    }
    impl<'de> Visitor<'de> for Bounded<'_> {
        type Value = Vec<&'de RawValue>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a bounded array")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() >= self.max {
                    *self.overflow = true;
                    return Err(serde::de::Error::custom("too many items"));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    let mut overflow = false;
    let result = serde_json::Deserializer::from_str(raw.get()).deserialize_seq(Bounded {
        max,
        overflow: &mut overflow,
    });
    result.map_err(|_| {
        if overflow {
            SourceTooLarge
        } else {
            InvalidSource
        }
    })
}

fn github(raw: &RawValue, tests: bool) -> Result<Vec<Choice>> {
    #[derive(Deserialize)]
    struct Release<'a> {
        tag_name: Option<String>,
        draft: Option<bool>,
        prerelease: Option<bool>,
        #[serde(borrow)]
        assets: Option<&'a RawValue>,
    }
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        state: String,
        browser_download_url: String,
        digest: Option<String>,
    }
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[0-9]+(\.[0-9]+)*([-+][A-Za-z0-9][A-Za-z0-9.-]*)?$").unwrap()
    });
    let releases = if tests {
        array(Some(raw), 100)?
    } else {
        vec![raw]
    };
    let mut choices = Vec::new();
    for item in releases {
        let r: Release<'_> = serde_json::from_str(item.get()).map_err(|_| InvalidSource)?;
        let prerelease = r.prerelease.unwrap_or(false);
        if r.draft == Some(true) || (prerelease && !tests) {
            continue;
        }
        let tag = r.tag_name.filter(|s| text(s)).ok_or(InvalidSource)?;
        let version = tag_version(&tag);
        for raw in array(r.assets, 10_000)? {
            let Ok(asset) = serde_json::from_str::<Asset>(raw.get()) else {
                continue;
            };
            if !text(&asset.name)
                || !ipa(&asset.name)
                || asset.state != "uploaded"
                || network::link(&asset.browser_download_url, false).is_err()
            {
                continue;
            }
            let selector = if numeric(version) || (tests && TAG.is_match(version)) {
                asset.name.replace(version, "{version}")
            } else {
                asset.name.clone()
            };
            let digest = asset.digest.unwrap_or_default().to_ascii_lowercase();
            choices.push(Choice {
                selector,
                version: tag.clone(),
                prerelease,
                name: asset.name,
                link: asset.browser_download_url,
                digest: digest.strip_prefix("sha256:").unwrap_or(&digest).to_owned(),
                ..Choice::default()
            });
        }
        if !choices.is_empty() {
            break;
        }
    }
    Ok(choices)
}

#[derive(Deserialize)]
struct Offer<'a> {
    version: String,
    sha256: Option<String>,
    #[serde(rename = "downloadURL")]
    download: Option<String>,
    #[serde(rename = "isBeta")]
    beta: Option<bool>,
    #[serde(borrow)]
    platform: Option<&'a RawValue>,
    #[serde(borrow, rename = "platformURLs")]
    platforms: Option<&'a RawValue>,
}

fn ios(platform: &RawValue) -> bool {
    platform.get() == "0" || platform.get().eq_ignore_ascii_case("\"ios\"")
}

fn offered(raw: &RawValue) -> Option<Choice> {
    #[derive(Deserialize)]
    struct PlatformLink<'a> {
        #[serde(borrow)]
        platform: &'a RawValue,
        #[serde(rename = "downloadURL")]
        download: String,
    }
    let v = serde_json::from_str::<Offer<'_>>(raw.get()).ok()?;
    if v.beta == Some(true) || !text(&v.version) {
        return None;
    }
    let platforms = array(v.platforms, 32).ok()?;
    let link = if platforms.is_empty() {
        if v.platform.is_some_and(|p| !ios(p)) {
            return None;
        }
        v.download?
    } else {
        platforms.into_iter().find_map(|item| {
            let row = serde_json::from_str::<PlatformLink<'_>>(item.get()).ok()?;
            ios(row.platform).then_some(row.download)
        })?
    };
    let u = network::link(&link, false).ok()?;
    if u.path()
        .rsplit('/')
        .next()?
        .to_ascii_lowercase()
        .contains("tvos")
    {
        return None;
    }
    Some(Choice {
        link,
        version: v.version,
        digest: v.sha256.unwrap_or_default().to_ascii_lowercase(),
        ..Choice::default()
    })
}

fn feed(raw: &RawValue) -> Result<Vec<Choice>> {
    #[derive(Deserialize)]
    struct Feed<'a> {
        #[serde(borrow)]
        apps: &'a RawValue,
    }
    #[derive(Deserialize)]
    struct Entry<'a> {
        name: Option<String>,
        #[serde(rename = "bundleIdentifier")]
        id: String,
        beta: Option<bool>,
        #[serde(borrow)]
        versions: Option<&'a RawValue>,
        #[serde(borrow, rename = "releaseChannels")]
        channels: Option<&'a RawValue>,
    }
    #[derive(Deserialize)]
    struct Channel<'a> {
        track: Option<String>,
        #[serde(borrow)]
        releases: Option<&'a RawValue>,
    }

    let feed: Feed<'_> = serde_json::from_str(raw.get()).map_err(|_| InvalidSource)?;
    let mut choices: Vec<Choice> = Vec::new();
    let mut seen = HashMap::<String, usize>::new();
    for item in array(Some(feed.apps), 10_000)? {
        let Ok(entry) = serde_json::from_str::<Entry<'_>>(item.get()) else {
            continue;
        };
        if !crate::valid_bundle_id(&entry.id) || entry.beta == Some(true) {
            continue;
        }
        let mut candidates = Vec::new();
        for channel in array(entry.channels, 128).unwrap_or_default() {
            let Ok(ch) = serde_json::from_str::<Channel<'_>>(channel.get()) else {
                continue;
            };
            if ch
                .track
                .is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("stable"))
            {
                candidates.extend(array(ch.releases, 10_000).unwrap_or_default());
            }
        }
        candidates.extend(array(entry.versions, 10_000).unwrap_or_default());
        if entry.channels.is_none() && entry.versions.is_none() {
            candidates.push(item)
        }
        let name = entry
            .name
            .filter(|s| text(s))
            .unwrap_or_else(|| entry.id.clone());
        for mut offer in candidates.into_iter().filter_map(offered) {
            offer.name = name.clone();
            offer.bundle_id = entry.id.clone();
            offer.selector = entry.id.clone();
            if let Some(&idx) = seen.get(&entry.id) {
                if higher(&offer.version, &choices[idx].version) {
                    choices[idx] = offer
                }
            } else {
                seen.insert(entry.id.clone(), choices.len());
                choices.push(offer)
            }
        }
    }
    Ok(choices)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn raw(s: &str) -> &RawValue {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn versions_are_strict() {
        for (a, b) in [
            ("1.20", "1.2"),
            ("1.0001.3", "1.1.02"),
            ("1000000000000000000000000000", "99"),
        ] {
            assert!(higher(a, b));
            assert!(!higher(b, a));
        }
        for v in ["1.0.00", "..2", "2.0-beta", "2.0.", "01", "١٢", "2rc1"] {
            assert!(!higher(v, "1"))
        }
    }

    #[test]
    fn stable_ios_versions_only() {
        let data = raw(r#"{"apps":[
            {"name":"Demo","bundleIdentifier":"demo","releaseChannels":[
             {"track":"beta","releases":[{"version":"9","downloadURL":"https://a.example/beta.ipa"}]},
             {"track":"stable","releases":[{"version":"1.2","platformURLs":[{"platform":"tvos","downloadURL":"https://a.example/tv.ipa"},{"platform":"ios","downloadURL":"https://a.example/phone.ipa"}]}]}]},
            {"name":"Legacy","bundleIdentifier":"older","version":"1.0","downloadURL":"https://a.example/old.ipa"},
            {"name":"Legacy","bundleIdentifier":"older","version":"1.00.1","downloadURL":"https://a.example/new.ipa"},
            {"name":"TV","bundleIdentifier":"tv","version":"3","platform":"tvos","downloadURL":"https://a.example/tv.ipa"},
            {"name":"Beta","bundleIdentifier":"beta","version":"3","isBeta":true,"downloadURL":"https://a.example/beta.ipa"}
        ]}"#);
        let list = feed(data).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].link, "https://a.example/phone.ipa");
        assert_eq!(list[1].version, "1.00.1");
        // An entry that can't be read or offered takes no other app's updates away.
        let spoilt = data.get().replacen(
            '[',
            r#"[{"bundleIdentifier":"a","versions":"none"},{"bundleIdentifier":"b","version":"1","downloadURL":"https://a.example/b.ipa","sha256":"LONG"},"#,
            1,
        );
        let mut list = feed(raw(&spoilt.replace("LONG", &"0".repeat(129)))).unwrap();
        identify("https://a.example/feed.json", false, &mut list).unwrap();
        assert_eq!(list.len(), 2);
        assert!(matches!(
            array(Some(raw("[1,2,3]")), 2),
            Err(SourceTooLarge)
        ));
    }

    #[test]
    fn github_previews_bind_opt_in_and_ignore_drafts() {
        let address = "https://github.com/demo/app";
        assert_eq!(
            route(address, false).unwrap().1,
            "https://api.github.com/repos/demo/app/releases/latest"
        );
        assert_eq!(
            route(address, true).unwrap().1,
            "https://api.github.com/repos/demo/app/releases?per_page=100"
        );
        assert!(route("https://download.example/demo.ipa", true).is_err());
        let release = r#"{"tag_name":"v1.0","assets":[{"name":"app-v1.0.ipa","state":"uploaded","browser_download_url":"https://download.example/a.ipa?token=private"}]}"#;
        let list = format!(r#"[{{"draft":true}},{{"tag_name":"no-app"}},{release}]"#);
        let mut regular = github(raw(release), false).unwrap();
        let mut opted = github(raw(&list), true).unwrap();
        identify(address, false, &mut regular).unwrap();
        identify(address, true, &mut opted).unwrap();
        assert_ne!(regular[0].key, opted[0].key);
        assert!(!serde_json::to_string(&regular).unwrap().contains("private"));
        let test = release.replacen('{', r#"{"prerelease":true,"#, 1);
        assert!(github(raw(&test), false).unwrap().is_empty());
        assert!(github(raw(&format!("[{test}]")), true).unwrap()[0].prerelease);
    }
}
