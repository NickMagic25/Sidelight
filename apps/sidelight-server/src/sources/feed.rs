//! Read stable releases and optional GitHub pre-releases. A preview key
//! binds an import to one exact offer. A saved selector follows its app across
//! releases without storing temporary asset URLs.
use std::{
    cmp::Ordering,
    collections::{HashMap, hash_map::Entry as Slot},
    fmt,
    hash::Hash,
    sync::LazyLock,
};

use regex::Regex;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{Error::*, Result, network};
use crate::catalog::Platform;
use crate::device_words::{
    MadeFor, app_sounds_tv, names_apple_tv, names_iphone, platform_said, tv_words,
};

#[derive(Clone, Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Choice {
    pub key: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub prerelease: bool,
    /// Only if the source says so. The file itself settles it on import.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(skip)]
    pub link: String,
    #[serde(skip)]
    pub digest: String,
    #[serde(skip)]
    pub selector: String,
    /// How much its words sound like an Apple TV app's (`device_words`).
    #[serde(skip)]
    pub tv_words: u8,
    /// Its platform is only what those words make likely.
    #[serde(skip)]
    pub guessed: bool,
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

fn stated(platform: &RawValue) -> Option<MadeFor> {
    platform_said(platform.get())
}

/// A version's file for each platform it has one for. `around` is what the app, called `name`, or the whole source says,
/// and `sounds_tv` whether their words do.
fn offered(raw: &RawValue, name: &str, around: Option<MadeFor>, sounds_tv: bool) -> Vec<Choice> {
    #[derive(Deserialize)]
    struct PlatformLink<'a> {
        #[serde(borrow)]
        platform: &'a RawValue,
        #[serde(rename = "downloadURL")]
        download: String,
    }
    let Ok(v) = serde_json::from_str::<Offer<'_>>(raw.get()) else {
        return Vec::new();
    };
    let Ok(platforms) = array(v.platforms, 32) else {
        return Vec::new();
    };
    if v.beta == Some(true) || !text(&v.version) {
        return Vec::new();
    }
    let links: Vec<_> = if platforms.is_empty() {
        let link = v.download.into_iter();
        link.map(|link| (v.platform.and_then(stated), link))
            .collect()
    } else {
        let mut links: Vec<(Option<MadeFor>, String)> = Vec::new();
        for item in platforms {
            let Ok(row) = serde_json::from_str::<PlatformLink<'_>>(item.get()) else {
                continue;
            };
            let said = stated(row.platform);
            if said.is_none_or(|said| said == MadeFor::Other) {
                continue;
            }
            // One file named for both kinds could be either's.
            match links.iter_mut().find(|(_, link)| *link == row.download) {
                Some(same) if same.0 != said => same.0 = None,
                Some(_) => {}
                None => links.push((said, row.download)),
            }
        }
        links
    };
    let digest = v.sha256.unwrap_or_default().to_ascii_lowercase();
    let is_phone = |(said, _): &&(Option<MadeFor>, String)| *said == Some(MadeFor::Phone);
    let phone = links.iter().find(is_phone).map(|(_, link)| link.clone());
    let choice = |(said, link): (Option<MadeFor>, String)| {
        // The one checksum is the iPhone file's when there's a file for each.
        let other = phone.as_ref().is_some_and(|phone| *phone != link);
        let u = network::link(&link, false).ok()?;
        let file = u.path().rsplit('/').next()?;
        // The version's own word, then the file's name, then what's said around it. Other words for a TV are only
        // weighed against the app's other files (`feed`): one app alone is settled by the file.
        let named = match file.to_ascii_lowercase().contains("tvos") {
            true => Some(MadeFor::Tv),
            false => names_iphone(file).then_some(MadeFor::Phone),
        };
        // An app marked for iPhone can have an Apple TV's file too.
        let around = around.filter(|made| *made != MadeFor::Phone || !names_apple_tv(file));
        let platform = match said.or(named).or(around) {
            Some(MadeFor::Phone) => Some(Platform::Ios),
            Some(MadeFor::Tv) => Some(Platform::Tvos),
            Some(MadeFor::Other) => return None,
            None => None,
        };
        Some(Choice {
            link,
            version: v.version.clone(),
            digest: if other { String::new() } else { digest.clone() },
            platform,
            tv_words: tv_words(name, sounds_tv, u.path()),
            ..Choice::default()
        })
    };
    links.into_iter().filter_map(choice).collect()
}

/// The saved app's offer among a source's `choices`, with the `version` it's at. An Apple TV app saved before those had a
/// selector of their own is saved by its ID alone. Which of an app's unmarked files is a TV's is a guess, so the other
/// kind's offer is taken if it's one of those and its own has gone, or is older than what's followed.
pub(super) fn followed(
    choices: Vec<Choice>,
    saved: &str,
    platform: Option<Platform>,
    version: &str,
) -> Result<Choice> {
    let id = saved.strip_suffix(" tvos").unwrap_or(saved);
    let for_tv = format!("{id} tvos");
    let (own, other) = match platform == Some(Platform::Tvos) || id != saved {
        true => (for_tv.as_str(), id),
        false => (id, for_tv.as_str()),
    };
    let find = |selector: &str| {
        let mut matched = choices.iter().filter(|c| c.selector == selector);
        match (matched.next(), matched.next()) {
            (_, Some(_)) => Err(AssetChanged),
            (found, None) => Ok(found),
        }
    };
    let newer = |c: &&Choice| !higher(version, &c.version);
    let own = find(own)?;
    let choice = match own.filter(newer) {
        Some(own) => Some(own),
        None => find(other)?
            .filter(|c| (c.guessed || c.platform.is_none()) && (own.is_none() || newer(c)))
            .or(own),
    };
    // A new release can be out before its files are.
    choice.cloned().ok_or(NoApps)
}

/// Adds the offer to `list`, or puts it in the place of a lower version with the same key.
fn keep_highest<K: Eq + Hash>(
    list: &mut Vec<Choice>,
    places: &mut HashMap<K, usize>,
    key: K,
    offer: Choice,
) {
    match places.entry(key) {
        Slot::Occupied(place) => {
            let kept = &mut list[*place.get()];
            if higher(&offer.version, &kept.version) {
                *kept = offer
            }
        }
        Slot::Vacant(place) => {
            place.insert(list.len());
            list.push(offer)
        }
    }
}

fn feed(raw: &RawValue) -> Result<Vec<Choice>> {
    #[derive(Deserialize)]
    struct Feed<'a> {
        #[serde(borrow)]
        apps: &'a RawValue,
        #[serde(borrow)]
        name: Option<&'a RawValue>,
        #[serde(borrow)]
        identifier: Option<&'a RawValue>,
        #[serde(borrow)]
        platform: Option<&'a RawValue>,
    }
    #[derive(Deserialize)]
    struct Entry<'a> {
        name: Option<String>,
        #[serde(rename = "bundleIdentifier")]
        id: String,
        beta: Option<bool>,
        #[serde(borrow)]
        platform: Option<&'a RawValue>,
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
    let word = |raw: Option<&RawValue>| -> String {
        raw.and_then(|raw| serde_json::from_str(raw.get()).ok())
            .unwrap_or_default()
    };
    let source_tv = app_sounds_tv(&word(feed.name), &word(feed.identifier), false);
    // Only the highest of each kind: a source can list hundreds of thousands of versions.
    let mut offers: Vec<Choice> = Vec::new();
    let mut places = HashMap::new();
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
        let around = [entry.platform, feed.platform];
        let around = around.into_iter().flatten().find_map(stated);
        let sounds_tv = app_sounds_tv(&name, &entry.id, source_tv);
        for offer in candidates
            .into_iter()
            .flat_map(|v| offered(v, &name, around, sounds_tv))
        {
            let key = (entry.id.clone(), offer.platform, offer.tv_words);
            let offer = Choice {
                name: name.clone(),
                bundle_id: entry.id.clone(),
                ..offer
            };
            keep_highest(&mut offers, &mut places, key, offer);
        }
    }
    Ok(newest(offers))
}

/// The highest version of each app for each platform.
fn newest(offers: Vec<Choice>) -> Vec<Choice> {
    let mut least = HashMap::<String, u8>::new();
    for offer in &offers {
        if offer.platform != Some(Platform::Tvos) {
            let words = least.entry(offer.bundle_id.clone()).or_insert(u8::MAX);
            *words = offer.tv_words.min(*words);
        }
    }
    let mut choices: Vec<Choice> = Vec::new();
    let mut seen = HashMap::<String, usize>::new();
    for mut offer in offers {
        // Unmarked, and it sounds more like an Apple TV's than another of the app's files.
        if offer.platform.is_none() && offer.tv_words > least[&offer.bundle_id] {
            offer.platform = Some(Platform::Tvos);
            offer.guessed = true;
        }
        // An app's Apple TV version is an offer of its own, beside the one for iPhone and iPad.
        offer.selector = match offer.platform {
            Some(Platform::Tvos) => format!("{} tvos", offer.bundle_id),
            _ => offer.bundle_id.clone(),
        };
        keep_highest(&mut choices, &mut seen, offer.selector.clone(), offer);
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    use Platform::{Ios, Tvos};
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
    fn stable_versions_only_for_each_platform() {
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
        let kinds: Vec<_> = list
            .iter()
            .map(|c| (c.selector.as_str(), c.platform, c.link.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("demo tvos", Some(Tvos), "https://a.example/tv.ipa"),
                ("demo", Some(Ios), "https://a.example/phone.ipa"),
                ("older", None, "https://a.example/new.ipa"),
                ("tv tvos", Some(Tvos), "https://a.example/tv.ipa"),
            ]
        );
        assert_eq!(list[2].version, "1.00.1");
        // An entry that can't be read or offered takes no other app's updates away.
        let spoilt = data.get().replacen(
            '[',
            r#"[{"bundleIdentifier":"a","versions":"none"},{"bundleIdentifier":"b","version":"1","downloadURL":"https://a.example/b.ipa","sha256":"LONG"},"#,
            1,
        );
        let mut list = feed(raw(&spoilt.replace("LONG", &"0".repeat(129)))).unwrap();
        identify("https://a.example/feed.json", false, &mut list).unwrap();
        assert_eq!(list.len(), 4);
        assert!(matches!(
            array(Some(raw("[1,2,3]")), 2),
            Err(SourceTooLarge)
        ));
    }

    /// Issue #106: an Apple TV app is offered, whether the version, the app, the source or the file's name says so.
    #[test]
    fn apple_tv_apps_are_offered_as_such() {
        let app = r#"{"name":"A","bundleIdentifier":"a","version":"1","downloadURL":"https://a.example/a.ipa"}"#;
        let marked = app.replace('{', r#"{"platform":"tvOS","#);
        for source in [
            format!(r#"{{"apps":[{marked}]}}"#),
            format!(r#"{{"platform":1,"apps":[{app}]}}"#),
            format!(r#"{{"apps":[{}]}}"#, app.replace("a.ipa", "A-tvOS.ipa")),
        ] {
            let list = feed(raw(&source)).unwrap();
            assert_eq!(list.len(), 1, "{source}");
            assert_eq!(list[0].platform, Some(Tvos), "{source}");
            assert_eq!(list[0].selector, "a tvos", "{source}");
        }
        // Several, or a word for all, on the app or the source: never an Apple TV's alone. The version is still offered.
        let list = r#""versions":[{"version":"1","downloadURL":"https://a.example/a.ipa"}]"#;
        for odd in [r#""iOS, iPadOS""#, r#"["ios"]"#, r#""all""#] {
            for source in [
                format!(r#"{{"apps":[{{"bundleIdentifier":"a","platform":{odd},{list}}}]}}"#),
                format!(r#"{{"platform":{odd},"apps":[{{"bundleIdentifier":"a",{list}}}]}}"#),
            ] {
                let list = feed(raw(&source)).unwrap();
                assert_eq!(list.len(), 1, "{source}");
                assert_eq!(list[0].selector, "a", "{source}");
            }
        }
        // Made for neither, it isn't offered. One that nothing marks is, and the file settles it.
        let other = app.replace('{', r#"{"platform":"visionos","#);
        let list = feed(raw(&format!(r#"{{"apps":[{other}]}}"#))).unwrap();
        assert!(list.is_empty());
        let list = feed(raw(&format!(r#"{{"platform":2,"apps":[{app}]}}"#))).unwrap();
        assert!(list.is_empty());
        let list = feed(raw(&format!(r#"{{"apps":[{app}]}}"#))).unwrap();
        assert_eq!((list[0].platform, list[0].selector.as_str()), (None, "a"));
    }

    /// Issue #114: an app's two builds are two offers, however the source tells them apart.
    #[test]
    fn two_builds_of_one_app_are_both_offered() {
        let offers = |files: &[&str], name: &str| {
            let rows: Vec<_> = files
                .iter()
                .map(|f| format!(r#"{{"name":"{name}","bundleIdentifier":"a","version":"1","downloadURL":"https://a.example/{f}"}}"#))
                .collect();
            let list = feed(raw(&format!(r#"{{"apps":[{}]}}"#, rows.join(",")))).unwrap();
            let shown = |c: Choice| (c.link.replace("https://a.example/", ""), c.selector);
            list.into_iter().map(shown).collect::<Vec<_>>()
        };
        for (phone, tv, name) in [
            ("App-iOS.ipa", "App-AppleTV.ipa", "App"),
            ("ios/App.ipa", "tvos/App.ipa", "App"),
            ("App.ipa", "AppTV.ipa", "App"),
            ("App-iOS.ipa", "tvos/App.ipa", "App TV"),
        ] {
            let mut want = vec![
                (phone.into(), "a".to_owned()),
                (tv.into(), "a tvos".to_owned()),
            ];
            assert_eq!(offers(&[phone, tv], name), want);
            want.reverse();
            assert_eq!(offers(&[tv, phone], name), want);
        }
        // The app's own name in a file's name says nothing, so the newest stays the iPhone's.
        let one = r#"{"name":"StreamTV","bundleIdentifier":"a","versions":[
            {"version":"2","downloadURL":"https://a.example/StreamTV-2.ipa"},
            {"version":"1","downloadURL":"https://a.example/streamtv-1.ipa"}]}"#;
        let list = feed(raw(&format!(r#"{{"apps":[{one}]}}"#))).unwrap();
        assert_eq!((list.len(), list[0].version.as_str()), (1, "2"));
        // An app marked for iPhone can still have a file named for an Apple TV, and a file's name beats the mark.
        for (phone, tv) in [("App.ipa", "App-AppleTV.ipa"), ("App.ipa", "App-tvOS.ipa")] {
            let row = |v: u8, f: &str| {
                format!(r#"{{"version":"{v}","downloadURL":"https://a.example/{f}"}}"#)
            };
            let app = format!(
                r#"{{"platform":"ios","bundleIdentifier":"a","versions":[{},{}]}}"#,
                row(2, tv),
                row(1, phone)
            );
            let list = feed(raw(&format!(r#"{{"apps":[{app}]}}"#))).unwrap();
            let shown: Vec<_> = list
                .iter()
                .map(|c| (c.selector.as_str(), c.platform))
                .collect();
            assert_eq!(shown, [("a tvos", Some(Tvos)), ("a", Some(Ios))], "{tv}");
        }
        // Alone, a word is no proof: the file settles it, and whoever follows it as an iPhone's still finds it.
        for one in ["AppTV.ipa", "App-AppleTV-remote.ipa"] {
            assert_eq!(offers(&[one], "App"), [(one.into(), "a".to_owned())]);
        }
    }

    #[test]
    fn a_saved_apple_tv_app_is_still_found() {
        let one = r#"{"bundleIdentifier":"a","platform":"tvos","versions":[{"version":"2","downloadURL":"https://a.example/tv.ipa"}]}"#;
        let phone = one.replace("tvos", "ios").replace("tv.ipa", "phone.ipa");
        let found = |apps: &str, saved: &str, tv: bool| {
            let list = feed(raw(&format!(r#"{{"apps":[{apps}]}}"#))).unwrap();
            followed(list, saved, tv.then_some(Tvos), "1").map(|c| c.link)
        };
        let both = format!("{one},{phone}");
        let (tv, phone) = ("https://a.example/tv.ipa", "https://a.example/phone.ipa");
        assert_eq!(found(one, "a", true).unwrap(), tv);
        assert_eq!(found(one, "a tvos", true).unwrap(), tv);
        assert_eq!(found(&both, "a", true).unwrap(), tv);
        assert_eq!(found(&both, "a", false).unwrap(), phone);
        assert!(matches!(found(one, "a", false), Err(NoApps)));
        assert!(matches!(
            found(&one.replace("tvos", "ios"), "a tvos", true),
            Err(NoApps)
        ));
    }

    /// Which of an app's unmarked files sounds like a TV's is a guess, and can change with its other files.
    #[test]
    fn a_followed_app_outlives_a_guess() {
        let found = |files: &[(&str, &str)], saved: &str, tv: bool, has: &str| {
            let row = |(v, f): &(&str, &str)| {
                format!(r#"{{"version":"{v}","downloadURL":"https://a.example/{f}"}}"#)
            };
            let rows: Vec<_> = files.iter().map(row).collect();
            let app = format!(
                r#"{{"name":"Demo","bundleIdentifier":"a","versions":[{}]}}"#,
                rows.join(",")
            );
            let list = feed(raw(&format!(r#"{{"apps":[{app}]}}"#))).unwrap();
            followed(list, saved, tv.then_some(Tvos), has)
                .unwrap()
                .link
                .replace("https://a.example/", "")
        };
        // The iPhone's file has left the source.
        assert_eq!(
            found(&[("2", "tvos.d/x.ipa")], "a tvos", true, "1"),
            "tvos.d/x.ipa"
        );
        // The one followed, or a newer one, is never passed over for one older than it.
        let files = [("3", "Demo-3.ipa"), ("1", "DemoTV-1.ipa")];
        for has in ["2", "3"] {
            assert_eq!(found(&files, "a", true, has), "Demo-3.ipa");
        }
        let files = [("3", "Demo-TV-3.ipa"), ("1", "Demo-1.ipa")];
        assert_eq!(found(&files, "a", false, "3"), "Demo-TV-3.ipa");
        assert_eq!(found(&files, "a", false, "1"), "Demo-1.ipa");
        assert_eq!(found(&files, "a", true, "1"), "Demo-TV-3.ipa");
    }

    /// One link named for both kinds is one offer, and could be either's.
    #[test]
    fn one_file_for_both_kinds_is_offered_once() {
        let link = "https://a.example/a.ipa";
        let row = |n: u8| format!(r#"{{"platform":{n},"downloadURL":"{link}"}}"#);
        for rows in [[1, 0], [0, 1]] {
            let source = format!(
                r#"{{"apps":[{{"bundleIdentifier":"a","versions":[{{"version":"1","platformURLs":[{},{}]}}]}}]}}"#,
                row(rows[0]),
                row(rows[1])
            );
            let list = feed(raw(&source)).unwrap();
            assert_eq!((list.len(), list[0].platform), (1, None));
            assert_eq!(list[0].selector, "a");
        }
    }

    #[test]
    fn a_versions_one_checksum_is_its_iphone_files() {
        let rows = r#"{"platform":1,"downloadURL":"https://a.example/tv.ipa"},{"platform":0,"downloadURL":"https://a.example/phone.ipa"}"#;
        let source = format!(
            r#"{{"apps":[{{"bundleIdentifier":"a","versions":[{{"version":"1","sha256":"AB","platformURLs":[{rows}]}}]}}]}}"#
        );
        let list = feed(raw(&source)).unwrap();
        let sums: Vec<_> = list
            .iter()
            .map(|c| (c.platform, c.digest.as_str()))
            .collect();
        assert_eq!(sums, [(Some(Tvos), ""), (Some(Ios), "ab")]);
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
