//! AltStore, SideStore and Feather sources: a JSON list of apps and their versions. Read leniently, as Feather does:
//! AltStore's format with its older top-level fields, SideStore's `platformURLs` and `releaseChannels`, Provenance's
//! `platform` and `isBeta`. Entries sharing a bundle ID are one app with all their versions.

use serde_json::Value;

use crate::device_words::{
    MadeFor, app_sounds_tv, names_apple_tv, names_iphone, platform_said, tv_words,
};
use crate::github_releases::{
    AppVersion, Asset, GhRelease, Page, compare, newer, numbers, page_from_link,
};
use crate::self_update::{Source as Place, web_client};

/// The most a source's answer may be: the largest known (a mirror of thousands of versions) is about 10 MB.
pub const LARGEST_SOURCE: usize = 20_000_000;
/// The most apps a source may list: the largest known lists about 2,000.
const MOST_APPS: usize = 10_000;
/// The longest a source or icon may take to arrive, so a server trickling bytes can't hold Sidelight up.
const LONGEST_FETCH: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub name: String,
    /// Its own web page, when it gives one.
    pub website: Option<String>,
    pub apps: Vec<SourceApp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceApp {
    pub name: String,
    pub bundle_id: String,
    pub developer: String,
    pub icon: Option<String>,
    /// Newest first, by version number.
    pub versions: Vec<SourceVersion>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceVersion {
    pub version: AppVersion,
    /// As the source gives it (year first).
    pub date: String,
    /// The file marked for an iPhone or iPad, and the one marked for an Apple TV (by the source or by its name):
    /// `https` only, never a page to pay on.
    pub iphone: Option<String>,
    pub apple_tv: Option<String>,
    /// A file nothing marks for either. Only the app inside says which it's for.
    pub unmarked: Option<String>,
    /// How much the words around the iPhone's file, or the unmarked one, sound like an Apple TV app's.
    tv_words: u8,
    /// 0 when the source doesn't say.
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
    pub min_os: Option<String>,
    /// The highest iOS it runs on, that one included.
    pub max_os: Option<String>,
    /// A test version: the app marked `beta`, a nightly or alpha track, or `isBeta`.
    pub test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// Not JSON with a list of apps.
    NotASource,
    TooBig,
}

/// Why an app can't go on the chosen device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfit {
    /// Its versions need at least this iOS.
    NeedsNewer(String),
    /// Its versions run up to this iOS only.
    NeedsOlder(String),
    /// Only for the other kind of device (iPhone and iPad, or Apple TV).
    OtherDevice,
    /// No version has a file to download (only a page to pay on, or plain `http`).
    NoDownload,
}

/// The version to install and its file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice<'a> {
    pub version: &'a SourceVersion,
    pub url: &'a str,
}

impl Choice<'_> {
    /// The file's checksum. A version has one, the iPhone file's when it has a file for each kind of device.
    pub fn sha256(&self) -> Option<[u8; 32]> {
        let iphone = self.version.iphone.as_deref();
        let other = iphone.is_some_and(|file| file != self.url);
        self.version.sha256.filter(|_| !other)
    }

    /// As one release of one file, so a source's app is checked, fetched and installed as a GitHub page's is.
    pub fn release(&self) -> GhRelease {
        let path = self.url.split(['?', '#']).next().unwrap_or_default();
        let name = path
            .rsplit('/')
            .next()
            .filter(|n| n.contains('.'))
            .unwrap_or("app.ipa");
        GhRelease {
            tag: self.version.version.short.clone(),
            published: self.version.date.chars().take(10).collect(),
            test: self.version.test,
            apps: vec![Asset {
                name: name.into(),
                file: crate::self_update::Download {
                    url: self.url.into(),
                    size: self.version.size,
                    sha256: self.sha256(),
                    version: format!(
                        "{} {}",
                        self.version.version.short, self.version.version.build
                    ),
                },
            }],
            unchecked: Vec::new(),
        }
    }
}

/// What a pasted link is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    GitHub(Page),
    /// A source's address, `https://` added when typed without it.
    Source(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadLink {
    NotALink,
    /// Plain `http://`, which anyone on the way could change.
    PlainHttp,
}

/// A made-up source or file served on this computer may use plain http, in tests and test builds only: the
/// address's host is exactly 127.0.0.1, with no name or password in front (`http://127.0.0.1:1@elsewhere/` is not).
pub(crate) fn on_this_computer(url: &str) -> bool {
    let testing = cfg!(test) || option_env!("SIDELIGHT_TEST_SWITCHES").is_some();
    testing
        && reqwest::Url::parse(url).is_ok_and(|u| {
            u.scheme() == "http"
                && u.host_str() == Some("127.0.0.1")
                && u.username().is_empty()
                && u.password().is_none()
        })
}

/// Sorts a pasted link: a GitHub page (`github.com/<owner>/<name>`, or `<owner>/<name>` alone), or any other
/// address, which is read as a source: a `.json` kept in a project or its releases on github.com too.
pub fn link_kind(typed: &str) -> Result<Link, BadLink> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return Err(BadLink::NotALink);
    }
    let lower = typed.to_ascii_lowercase();
    if lower.starts_with("http://") && !on_this_computer(&lower) {
        return Err(BadLink::PlainHttp);
    }
    let bare = ["https://", "http://"]
        .iter()
        .find_map(|s| typed.get(s.len()..).filter(|_| lower.starts_with(s)));
    let rest = bare.unwrap_or(typed);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let kept_in = path.split('/').nth(3).filter(|_| path.ends_with(".json"));
    let page = host == "github.com" && !matches!(kept_in, Some("raw" | "releases"));
    if page || (bare.is_none() && !host.contains('.')) {
        return page_from_link(typed)
            .map(Link::GitHub)
            .ok_or(BadLink::NotALink);
    }
    if !host.contains('.') && !on_this_computer(&lower) {
        return Err(BadLink::NotALink);
    }
    Ok(Link::Source(match bare {
        Some(_) => typed.into(),
        None => format!("https://{typed}"),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    NotFound,
    /// Not reached, or it answered with an error.
    Unreachable(String),
    Source(SourceError),
}

/// Fetches and reads the source at `url`.
pub async fn fetch_source(url: &str) -> Result<Source, ReadError> {
    let answer = fetch_small(url, LARGEST_SOURCE).await?;
    read_source(&answer).map_err(ReadError::Source)
}

/// Fetches what's at `url` (https only), if it's no more than `most` bytes and comes within 2 minutes.
pub async fn fetch_small(url: &str, most: usize) -> Result<Vec<u8>, ReadError> {
    tokio::time::timeout(LONGEST_FETCH, fetch_whole(url, most))
        .await
        .unwrap_or_else(|_| Err(ReadError::Unreachable("it took too long".into())))
}

async fn fetch_whole(url: &str, most: usize) -> Result<Vec<u8>, ReadError> {
    let place = Place {
        latest: url.into(),
        downloads: url.into(),
    };
    let unreachable = |e: reqwest::Error| ReadError::Unreachable(e.without_url().to_string());
    let client = web_client(&place).map_err(unreachable)?;
    let mut response = client.get(url).send().await.map_err(unreachable)?;
    match response.status().as_u16() {
        200..=299 => {}
        404 | 410 => return Err(ReadError::NotFound),
        status => return Err(ReadError::Unreachable(format!("it answered {status}"))),
    }
    let mut answer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
        if answer.len() + chunk.len() > most {
            return Err(ReadError::Source(SourceError::TooBig));
        }
        answer.extend_from_slice(&chunk);
    }
    Ok(answer)
}

/// A source's answer read; anything that isn't one is `NotASource`.
pub fn read_source(answer: &[u8]) -> Result<Source, SourceError> {
    if answer.len() > LARGEST_SOURCE {
        return Err(SourceError::TooBig);
    }
    let answer = answer.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(answer); // some editors' UTF-8 mark
    let root: Value = serde_json::from_slice(answer).map_err(|_| SourceError::NotASource)?;
    let entries = root["apps"].as_array().ok_or(SourceError::NotASource)?;
    let around = Around {
        name: "",
        made: platform_said(&root["platform"].to_string()),
        sounds_tv: sounds_tv(&root, "identifier", false),
    };
    let mut apps: Vec<SourceApp> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for entry in entries {
        let Some(app) = read_app(entry, &around) else {
            continue;
        };
        match at.get(&app.bundle_id) {
            Some(&i) => apps[i].versions.extend(app.versions),
            None if apps.len() == MOST_APPS => return Err(SourceError::TooBig),
            None => {
                at.insert(app.bundle_id.clone(), apps.len());
                apps.push(app);
            }
        }
    }
    for app in &mut apps {
        app.versions.sort_by(|a, b| newer(&b.version, &a.version));
        app.versions.dedup_by(|a, b| {
            let files =
                |v: &SourceVersion| (v.iphone.clone(), v.apple_tv.clone(), v.unmarked.clone());
            a.version == b.version && files(a) == files(b)
        });
    }
    Ok(Source {
        // Shown in notices and saved with each app followed: no more than 80 characters.
        name: text(&root["name"])
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect(),
        website: text(&root["website"]).filter(|w| w.starts_with("https://")),
        apps,
    })
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// A size given as a number or as text.
fn size(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_f64().map(|f| f as u64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .unwrap_or(0)
}

fn sha256(v: &Value) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(v.as_str()?.trim(), &mut bytes).ok()?;
    Some(bytes)
}

/// A file address Sidelight will download: `https`, and not a page on Patreon (where only supporters get it).
fn download(v: &Value) -> Option<String> {
    let url = text(v)?;
    let rest = url.strip_prefix("https://").or_else(|| {
        url.strip_prefix("http://")
            .filter(|_| on_this_computer(&url))
    })?;
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let patreon = host == "patreon.com" || host.ends_with(".patreon.com");
    (!patreon).then_some(url)
}

/// What's said around a version, by its app and by the whole source.
#[derive(Clone, Copy)]
struct Around<'a> {
    name: &'a str,
    made: Option<MadeFor>,
    sounds_tv: bool,
}

fn sounds_tv(entry: &Value, id: &str, source: bool) -> bool {
    let words = |key: &str| entry[key].as_str().unwrap_or_default();
    app_sounds_tv(words("name"), words(id), source)
}

/// A file address's path, without its host.
fn path(address: &str) -> &str {
    let address = address.split(['?', '#']).next().unwrap_or_default();
    address.splitn(4, '/').nth(3).unwrap_or_default()
}

fn read_app(entry: &Value, source: &Around) -> Option<SourceApp> {
    let bundle_id = text(&entry["bundleIdentifier"])?;
    let around = &Around {
        name: entry["name"].as_str().unwrap_or_default(),
        made: platform_said(&entry["platform"].to_string()).or(source.made),
        sounds_tv: sounds_tv(entry, "bundleIdentifier", source.sounds_tv),
    };
    let beta = entry["beta"].as_bool().unwrap_or(false);
    let mut versions: Vec<SourceVersion> = Vec::new();
    for channel in entry["releaseChannels"].as_array().into_iter().flatten() {
        let test = text(&channel["track"]).is_some_and(|t| !t.eq_ignore_ascii_case("stable"));
        let releases = channel["releases"].as_array().into_iter().flatten();
        versions.extend(releases.filter_map(|r| read_version(r, beta || test, around)));
    }
    let listed = entry["versions"].as_array().into_iter().flatten();
    versions.extend(listed.filter_map(|v| read_version(v, beta, around)));
    if versions.is_empty() {
        // The older format: one version, the app's own fields.
        versions.extend(read_version(entry, beta, around));
    }
    Some(SourceApp {
        name: text(&entry["name"]).unwrap_or_else(|| bundle_id.clone()),
        developer: text(&entry["developerName"]).unwrap_or_default(),
        icon: download(&entry["iconURL"]),
        bundle_id,
        versions,
    })
}

fn read_version(v: &Value, test: bool, around: &Around) -> Option<SourceVersion> {
    let short = text(&v["version"])?;
    let (mut iphone, mut apple_tv, mut unmarked) = (None, None, None);
    let mut elsewhere = Vec::new();
    for each in v["platformURLs"].as_array().into_iter().flatten() {
        let file = download(&each["downloadURL"]);
        match platform_said(&each["platform"].to_string()) {
            Some(MadeFor::Phone) => iphone = iphone.or(file),
            Some(MadeFor::Tv) => apple_tv = apple_tv.or(file),
            Some(MadeFor::Other) => elsewhere.extend(file),
            None => {}
        }
    }
    if iphone.is_none() && apple_tv.is_none() {
        let file = download(&v["downloadURL"]).filter(|file| !elsewhere.contains(file));
        let name = path(file.as_deref().unwrap_or_default());
        let name = name.rsplit('/').next().unwrap_or_default();
        // The version's own word, then the file's name ("Tiny-tvOS.ipa"), then what's said around it.
        let made = platform_said(&v["platform"].to_string())
            .or(names_apple_tv(name).then_some(MadeFor::Tv))
            .or(names_iphone(name).then_some(MadeFor::Phone))
            .or(around.made);
        match made {
            Some(MadeFor::Phone) => iphone = file,
            Some(MadeFor::Tv) => apple_tv = file,
            Some(MadeFor::Other) => {}
            None => unmarked = file,
        }
    }
    let phones = iphone.as_deref().or(unmarked.as_deref());
    let tv_words = tv_words(
        around.name,
        around.sounds_tv,
        path(phones.unwrap_or_default()),
    );
    Some(SourceVersion {
        version: AppVersion {
            short,
            build: text(&v["buildVersion"]).unwrap_or_default(),
        },
        date: text(&v["date"])
            .or(text(&v["versionDate"]))
            .unwrap_or_default(),
        iphone,
        apple_tv,
        unmarked,
        tv_words,
        size: size(&v["size"]),
        sha256: sha256(&v["sha256"]),
        min_os: text(&v["minOSVersion"]),
        max_os: text(&v["maxOSVersion"]),
        test: test || v["isBeta"].as_bool().unwrap_or(false),
    })
}

impl SourceVersion {
    /// It has a file the source means for an Apple TV: marked for one, or unmarked and sounding like one's.
    fn meant_for_tv(&self) -> bool {
        self.apple_tv.is_some() || self.unmarked.is_some() && self.tv_words > 0
    }
}

impl SourceApp {
    /// Each version's file for this kind of device: the one marked for it, else an unmarked one, unless that is likely
    /// the other kind's. For an Apple TV: the app has files meant for one, and this doesn't sound like one more. For an
    /// iPhone: another of the app's files sounds less like a TV's.
    fn files(&self, apple_tv: bool) -> impl Fn(&SourceVersion) -> Option<&str> {
        let has_tv = self.versions.iter().any(SourceVersion::meant_for_tv);
        let phones = |v: &&SourceVersion| v.iphone.is_some() || v.unmarked.is_some();
        // A test version's file is weighed only against other tests.
        let words = |tests: bool| {
            let versions = self.versions.iter().filter(phones);
            versions
                .filter(|v| tests || !v.test)
                .map(|v| v.tv_words)
                .min()
        };
        let least = words(false).or_else(|| words(true));
        move |v| {
            let (file, fits) = match apple_tv {
                true => (&v.apple_tv, !has_tv || v.tv_words > 0),
                false => (&v.iphone, Some(v.tv_words) <= least),
            };
            let unmarked = v.unmarked.as_deref().filter(|_| fits);
            file.as_deref().or(unmarked)
        }
    }

    /// The app comes only as test versions for this kind of device.
    pub fn tests_only(&self, apple_tv: bool) -> bool {
        let file = self.files(apple_tv);
        let fits = |v: &&SourceVersion| file(v).is_some();
        // For this kind of device, when it has any; else for every kind.
        match self.versions.iter().any(|v| fits(&v)) {
            true => self.versions.iter().filter(fits).all(|v| v.test),
            false => self.versions.iter().all(|v| v.test),
        }
    }

    /// `newest`, for an app not on the device yet. An Apple TV isn't offered one that says nothing of being for it:
    /// that's nearly every iPhone app, as most sources mark none.
    pub fn newest_to_offer(&self, os: Option<&str>, apple_tv: bool) -> Result<Choice<'_>, Unfit> {
        match self.newest(os, apple_tv, false) {
            Err(Unfit::NoDownload) => Err(Unfit::NoDownload),
            _ if apple_tv && !self.versions.iter().any(SourceVersion::meant_for_tv) => {
                Err(Unfit::OtherDevice)
            }
            found => found,
        }
    }

    /// The newest version for the device (its iOS, when known): test versions only with `use_tests` or when the app
    /// has no others. Otherwise why none fits, the nearest reason first.
    pub fn newest<'s>(
        &'s self,
        os: Option<&str>,
        apple_tv: bool,
        use_tests: bool,
    ) -> Result<Choice<'s>, Unfit> {
        let tests = use_tests || self.tests_only(apple_tv);
        let offered = self.versions.iter().filter(|v| tests || !v.test);
        let file = self.files(apple_tv);
        let with_file: Vec<_> = offered
            .clone()
            .filter_map(|v| Some((v, file(v)?)))
            .collect();
        if with_file.is_empty() {
            let any = offered
                .clone()
                .any(|v| v.iphone.is_some() || v.apple_tv.is_some() || v.unmarked.is_some());
            return Err(if any {
                Unfit::OtherDevice
            } else {
                Unfit::NoDownload
            });
        }
        let os = os.map(numbers);
        let too_old = |v: &SourceVersion| matches!((&os, &v.min_os), (Some(o), Some(m)) if compare(o, &numbers(m)).is_lt());
        let too_new = |v: &SourceVersion| matches!((&os, &v.max_os), (Some(o), Some(m)) if compare(o, &numbers(m)).is_gt());
        if let Some((version, url)) = with_file.iter().find(|(v, _)| !too_old(v) && !too_new(v)) {
            return Ok(Choice { version, url });
        }
        let lowest_min = with_file
            .iter()
            .filter(|(v, _)| too_old(v))
            .filter_map(|(v, _)| v.min_os.clone())
            .min_by(|a, b| compare(&numbers(a), &numbers(b)));
        match lowest_min {
            Some(min) => Err(Unfit::NeedsNewer(min)),
            None => {
                let highest = with_file.iter().filter_map(|(v, _)| v.max_os.clone());
                Err(Unfit::NeedsOlder(
                    highest
                        .max_by(|a, b| compare(&numbers(a), &numbers(b)))
                        .unwrap_or_default(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(v: Value) -> Source {
        read_source(&serde_json::to_vec(&v).unwrap()).unwrap()
    }

    fn sha(n: u8) -> String {
        hex::encode([n; 32])
    }

    /// A source for Apple TVs that never names the platform (issue #73's page has one): the file's name says it.
    #[test]
    fn an_apple_tv_file_is_known_by_its_name() {
        let source = read(json!({ "name": "TV", "apps": [
            { "name": "Tiny", "bundleIdentifier": "com.example.tiny.tv", "versions": [
                { "version": "1.5", "downloadURL": "https://example.com/tv/Tiny-Apple-TV.ipa?raw=1" } ] },
            { "name": "MyTV", "bundleIdentifier": "com.example.mytv", "versions": [
                { "version": "2.0", "downloadURL": "https://example.com/tvos/MyTVGuide.ipa" } ] } ] }));
        assert!(source.apps[0].newest(None, true, false).is_ok());
        assert_eq!(
            source.apps[0].newest(None, false, false).err(),
            Some(Unfit::OtherDevice)
        );
        assert!(source.apps[1].newest(None, false, false).is_ok());
    }

    #[test]
    fn altstore_s_format_with_test_versions_merged_and_patreon_left_out() {
        let source = read(
            json!({ "name": "Example", "website": "https://example.com", "apps": [
                { "name": "Clip", "bundleIdentifier": "com.example.clip", "developerName": "Ex",
                  "iconURL": "https://example.com/clip.png", "versions": [
                    { "version": "1.2", "buildVersion": "15", "date": "2025-06-19", "size": 765019, "minOSVersion": "16.0",
                      "downloadURL": "https://cdn.example.com/clip/1_2.ipa", "sha256": sha(1) },
                    { "version": "1.1", "buildVersion": "14", "date": "2024-06-05", "size": 601183,
                      "downloadURL": "https://cdn.example.com/clip/1_1.ipa" } ] },
                { "name": "Clip", "bundleIdentifier": "com.example.clip", "beta": true, "versions": [
                    { "version": "1.3", "buildVersion": "17", "downloadURL": "https://www.patreon.com/file?h=1&m=2" },
                    { "version": "1.2b2", "buildVersion": "16", "downloadURL": "https://cdn.example.com/clip/1_2b2.ipa" } ] }
            ]}),
        );
        assert_eq!(
            (source.name.as_str(), source.website.as_deref()),
            ("Example", Some("https://example.com"))
        );
        assert_eq!(
            source.apps.len(),
            1,
            "two entries with one bundle ID are one app"
        );
        let clip = &source.apps[0];
        let order: Vec<_> = clip
            .versions
            .iter()
            .map(|v| v.version.short.as_str())
            .collect();
        assert_eq!(order, ["1.3", "1.2b2", "1.2", "1.1"]);
        assert_eq!(
            clip.versions[0].iphone, None,
            "only supporters get Patreon's file"
        );
        let stable = clip.newest(Some("18.1"), false, false).unwrap();
        assert_eq!(
            (stable.version.version.short.as_str(), stable.url),
            ("1.2", "https://cdn.example.com/clip/1_2.ipa")
        );
        assert_eq!(stable.version.sha256, Some([1; 32]));
        let test = clip.newest(Some("18.1"), false, true).unwrap();
        assert_eq!(test.version.version.short, "1.2b2");
        assert!(test.version.test && !stable.version.test);
    }

    #[test]
    fn the_older_format_s_one_version() {
        let source = read(
            json!({ "name": "Old", "apps": [{ "name": "Live", "bundleIdentifier": "com.kdt.live",
            "version": "3.8.0", "versionDate": "2026-08-07", "size": "4212000",
            "downloadURL": "https://github.com/o/n/releases/download/3.8.0/Live.ipa" }]}),
        );
        let v = &source.apps[0].versions[0];
        assert_eq!(
            (v.version.short.as_str(), v.size, v.date.as_str()),
            ("3.8.0", 4_212_000, "2026-08-07")
        );
        assert!(v.unmarked.is_some() && v.sha256.is_none());
    }

    /// Apple TV sources as they come (issue #106): no platform marked, and the file's name not saying it either.
    #[test]
    fn an_apple_tv_app_is_known_by_all_its_source_says() {
        let app = |source: &str, name: &str, id: &str, file: &str| {
            let url = format!("https://example.com/o/r/releases/download/{file}");
            let version = json!({ "version": "1.0", "downloadURL": url });
            let app = json!({ "name": name, "bundleIdentifier": id, "versions": [version],
                "localizedDescription": "Plays on an iPhone, or on a TV through an Apple TV." });
            read(json!({ "name": source, "apps": [app] }))
                .apps
                .remove(0)
        };
        let (name, id) = ("Harbour", "com.example.harbour");
        for app in [
            app(name, name, id, "tvos-beta-3.6.1/Harbour-unsigned.ipa"),
            app(name, name, id, "v1/HarbourTV.ipa"),
            app(name, "HarbourTV", id, "v1/Harbour.ipa"),
            app(name, name, "com.example.harbour.tvos", "v1/h.ipa"),
            app("tvOS Apps", name, id, "v1/Harbour.ipa"),
            app(name, name, "com.example.harbour.tv", "v1/h.ipa"),
        ] {
            assert!(app.newest_to_offer(None, true).is_ok(), "{app:?}");
            // Nothing says it's for Apple TV alone.
            assert!(app.newest_to_offer(None, false).is_ok(), "{app:?}");
        }
        // iPhone apps with TV in their words, or marked for iPhone in a source that has both.
        for app in [
            app(name, "IPTV Harbour", id, "v1/Harbour.ipa"),
            app(name, "Harbour.tv", id, "v1/Harbour.ipa"),
            app(name, name, id, "v1/tv.example-1.0.ipa"),
            app(name, "Harbour", "tv.example.harbour", "v1/Harbour.ipa"),
            app(name, "tvbox", "com.example.tvbox", "v1/box.ipa"),
            app("tvOS Apps", "Harbour iOS", id, "v1/Harbour.ipa"),
            app("tvOS Apps", "HarbourTV", id, "v1/HarbourTV-iOS.ipa"),
        ] {
            let other = Some(Unfit::OtherDevice);
            assert_eq!(app.newest_to_offer(None, true).err(), other, "{app:?}");
            assert!(app.newest_to_offer(None, false).is_ok(), "{app:?}");
        }
        // One already on an Apple TV goes on being updated: the file is checked once downloaded.
        let quiet = app(name, name, id, "v1/Harbour.ipa");
        assert!(quiet.newest(None, true, false).is_ok());
    }

    /// One bundle ID with files told apart only by TV in their words, or one app's file marked once and not again.
    #[test]
    fn a_file_that_sounds_like_tv_is_an_apple_tvs() {
        let got = |source: &str, files: &[(&str, &str, &str)], apple_tv: bool| {
            let entry = |(name, version, file): &(&str, &str, &str)| {
                json!({ "name": name, "bundleIdentifier": "a.b", "version": version,
                    "downloadURL": format!("https://example.com/{file}") })
            };
            let apps: Vec<_> = files.iter().map(entry).collect();
            let source = read(json!({ "name": source, "apps": apps }));
            let choice = source.apps[0].newest_to_offer(None, apple_tv).ok()?;
            Some(choice.url.rsplit('/').next()?.to_string())
        };
        let own = |file: &str| Some(file.to_string());
        let both = [("Tiny", "2", "Tiny.ipa"), ("Tiny TV", "1", "TinyTV.ipa")];
        assert_eq!(got("Tiny", &both, true), own("TinyTV.ipa"));
        assert_eq!(got("Tiny", &both, false), own("Tiny.ipa"));
        let once = [("MyTV", "1", "MyTV-iOS.ipa"), ("MyTV", "2", "MyTV.ipa")];
        assert_eq!(got("Tiny", &once, false), own("MyTV.ipa"));
        let once = [("A", "1", "A-tvOS.ipa"), ("A", "2", "A.ipa")];
        assert_eq!(got("tvOS Apps", &once, true), own("A.ipa"));
        // A source for both kinds tells nothing of each app, and a remote's file may name what it controls.
        assert_eq!(got("iOS & tvOS Apps", &[("A", "1", "A.ipa")], true), None);
        let remote = [("Remote", "1", "Remote%20for%20Apple%20TV.ipa")];
        assert_eq!(
            got("Tiny", &remote, false),
            own("Remote%20for%20Apple%20TV.ipa")
        );
        let remote = [("Remote", "1", "Apple.TV.Remote-iOS.ipa")];
        assert_eq!(got("Tiny", &remote, false), own("Apple.TV.Remote-iOS.ipa"));
        assert_eq!(got("Tiny", &remote, true), None);
    }

    /// The app or the whole source may name the platform for its versions; each version's own word comes first.
    #[test]
    fn a_platform_named_once_for_all() {
        let url = "https://example.com/Tiny.ipa";
        let plain = json!({ "version": "1", "downloadURL": url });
        let own = json!({ "version": "1", "downloadURL": url, "platform": "iOS" });
        let source = |all: Value, app: Value, version: &Value| {
            let app = json!({ "bundleIdentifier": "a.b", "platform": app, "versions": [version] });
            read(json!({ "platform": all, "apps": [app] }))
                .apps
                .remove(0)
        };
        let tv_only = |app: &SourceApp| {
            app.newest(None, true, false).is_ok() && app.newest(None, false, false).is_err()
        };
        assert!(tv_only(&source(json!("tvOS"), Value::Null, &plain)));
        assert!(tv_only(&source(Value::Null, json!(1), &plain)));
        assert!(tv_only(&source(json!("ios"), json!("appletvos"), &plain)));
        let own = source(json!("tvos"), Value::Null, &own);
        assert!(!own.versions.is_empty() && own.newest(None, true, false).is_err());
        // The older format names it beside the one version it has.
        let old = json!({ "apps": [ { "bundleIdentifier": "a.b", "version": "1", "platform": "tvos",
            "versionDate": "2026-12-01", "downloadURL": url } ] });
        let old = read(old).apps.remove(0);
        assert!(tv_only(&old) && old.versions[0].date == "2026-12-01");
    }

    /// One bundle ID with an iPhone and an Apple TV entry, only one of them marked: each device gets its own.
    #[test]
    fn two_entries_of_one_app_keep_their_devices() {
        let entry = |name: &str, version: &str, file: &str| {
            json!({ "name": name, "bundleIdentifier": "a.b", "version": version,
                "downloadURL": format!("https://example.com/{file}") })
        };
        let got = |entries: [Value; 2], apple_tv: bool| {
            let source = read(json!({ "apps": entries }));
            let choice = source.apps[0].newest_to_offer(None, apple_tv).unwrap();
            choice.url.rsplit('/').next().unwrap().to_string()
        };
        let marked_tv = || {
            [
                entry("Tiny", "2", "Tiny.ipa"),
                entry("Tiny TV", "1", "Tiny-tvOS.ipa"),
            ]
        };
        assert_eq!(got(marked_tv(), true), "Tiny-tvOS.ipa");
        assert_eq!(got(marked_tv(), false), "Tiny.ipa");
        let marked_phone = || {
            [
                entry("Tiny", "1", "Tiny-iOS.ipa"),
                entry("Tiny TV", "2", "TinyTV.ipa"),
            ]
        };
        assert_eq!(got(marked_phone(), true), "TinyTV.ipa");
        assert_eq!(got(marked_phone(), false), "Tiny-iOS.ipa");
    }

    /// The path of the file one app's `versions` give this kind of device.
    fn file_for(name: &str, versions: Value, apple_tv: bool) -> Option<String> {
        let app = json!({ "name": name, "bundleIdentifier": "a.b", "versions": versions });
        let source = read(json!({ "apps": [app] }));
        let choice = source.apps[0].newest_to_offer(None, apple_tv).ok()?;
        Some(choice.url.trim_start_matches("https://x.io/").to_string())
    }

    /// Issue #115: a file that sounds more like an Apple TV's than the app's others isn't for an iPhone, even in an
    /// app with TV in its name.
    #[test]
    fn an_iphone_keeps_its_own_file_in_an_app_named_tv() {
        let two = |new: &str, old: &str| {
            let version = |v: &str, file: &str| json!({ "version": v, "downloadURL": format!("https://x.io/{file}") });
            json!([version("2.0", new), version("1.0", old)])
        };
        for (name, tv, phone) in [
            ("Harbour TV", "tvos/Harbour.ipa", "v1/Harbour-1.0-iOS.ipa"),
            ("Harbour TV", "tv/Harbour.ipa", "v1/Harbour-iOS.ipa"),
            ("HarbourTV", "tvos/HarbourTV.ipa", "ios/HarbourTV-iOS.ipa"),
            ("Harbour TV", "tvos/Harbour.ipa", "ios/Harbour.ipa"),
            ("Harbour", "tvos/Harbour.ipa", "ios/Harbour.ipa"),
        ] {
            let got = |apple_tv| file_for(name, two(tv, phone), apple_tv);
            assert_eq!(got(false).as_deref(), Some(phone), "{name}: {tv}");
            assert_eq!(got(true).as_deref(), Some(tv), "{name}: {tv}");
        }
        // The app's name alone doesn't hold an update back.
        let plain = two("v2/Harbour.ipa", "v1/Harbour-iOS.ipa");
        assert_eq!(
            file_for("Harbour TV", plain, false).unwrap(),
            "v2/Harbour.ipa"
        );
        let row = json!({ "platform": 0, "downloadURL": "https://x.io/v1/Harbour.ipa" });
        let mixed = json!([{ "version": "2.0", "downloadURL": "https://x.io/v2/Harbour.ipa" },
            { "version": "1.0", "platformURLs": [row] }]);
        assert_eq!(
            file_for("Harbour TV", mixed, false).unwrap(),
            "v2/Harbour.ipa"
        );
    }

    /// An app's own name in a file's name says nothing, however it's spelt, so its newest version stays the newest.
    #[test]
    fn an_older_file_s_spelling_never_hides_the_newest() {
        let version = |v: &str, file: &str| json!({ "version": v, "downloadURL": format!("https://x.io/{file}") });
        for (name, new, old) in [
            ("StreamTV", "StreamTV-2.0.ipa", "streamtv-1.0.ipa"),
            ("Stream TV", "Stream-TV.ipa", "stream.ipa"),
            ("HarbourTV", "HarbourTV-2.0.ipa", "Harbour-1.0-iOS.ipa"),
        ] {
            let both = json!([version("2.0", new), version("1.0", old)]);
            assert_eq!(file_for(name, both, false).as_deref(), Some(new), "{name}");
        }
        // A file called just "TV" is no web address.
        for tv in ["TV.ipa", "tv.tipa"] {
            let both = json!([version("2.0", tv), version("1.0", "a.ipa")]);
            assert_eq!(file_for("Stream", both, false).unwrap(), "a.ipa", "{tv}");
        }
        // Nor does a test version's file hide the full one, whatever it says.
        let mut test = version("2.1", "stream.ipa");
        test["isBeta"] = json!(true);
        let both = json!([test, version("2.0", "tv/stream.ipa")]);
        assert_eq!(file_for("Stream", both, false).unwrap(), "tv/stream.ipa");
    }

    /// Issue #116: `.tv` is a web address in capitals too.
    #[test]
    fn a_tv_address_in_capitals_is_no_apple_tv() {
        let offered = |name: &str, id: &str| {
            let app = json!({ "name": name, "bundleIdentifier": id, "version": "1",
                "downloadURL": "https://x.io/Harbour.ipa" });
            read(json!({ "apps": [app] })).apps[0]
                .newest_to_offer(None, true)
                .is_ok()
        };
        for (name, id) in [
            ("Harbour.TV", "a.b"),
            ("Harbour.Tv Live", "a.b"),
            ("Harbour", "TV.example.harbour"),
            ("Harbour", "Tv.example.harbour"),
            ("tv.garden", "a.b"),
        ] {
            assert!(!offered(name, id), "{name}, {id}");
        }
        for (name, id) in [
            ("Harbour.tvOS", "a.b"),
            ("Harbour TV", "a.b"),
            ("Harbour", "com.example.harbour.TV"),
        ] {
            assert!(offered(name, id), "{name}, {id}");
        }
    }

    /// Issue #116: made for a Mac or a headset, a version is for neither device, whoever says it.
    #[test]
    fn another_system_s_version_is_left_out() {
        let version =
            |v: &str| json!({ "version": v, "downloadURL": format!("https://x.io/{v}.ipa") });
        for other in [
            json!("macOS"),
            json!("visionOS"),
            json!("watchos"),
            json!(["macos"]),
            json!(2),
        ] {
            let mut marked = version("2");
            marked["platform"] = other.clone();
            let both = json!([marked, version("1")]);
            assert_eq!(
                file_for("Tiny", both.clone(), false).unwrap(),
                "1.ipa",
                "{other}"
            );
            assert_eq!(file_for("Tiny TV", both, true).unwrap(), "1.ipa", "{other}");
            let app = json!({ "name": "Tiny TV", "bundleIdentifier": "a.b", "platform": other,
                "versions": [version("1")] });
            let app = read(json!({ "apps": [app] })).apps.remove(0);
            assert!(app.newest(None, false, false).is_err(), "{other}");
            assert!(app.newest(None, true, false).is_err(), "{other}");
            // Its file named by platform, and once more the old way.
            let row = json!({ "platform": other, "downloadURL": "https://x.io/2.ipa" });
            let mut listed = version("2");
            listed["platformURLs"] = json!([row]);
            let both = json!([listed, version("1")]);
            assert_eq!(file_for("Tiny", both, false).unwrap(), "1.ipa", "{other}");
        }
        // Several, all of them, or a word not known: still an iPhone's.
        for any in [
            json!("iOS, iPadOS"),
            json!(["ios"]),
            json!("mobile"),
            json!(true),
            json!("all"),
            json!(""),
            json!(null),
        ] {
            let mut marked = version("2");
            marked["platform"] = any.clone();
            let got = file_for("Tiny", json!([marked]), false);
            assert_eq!(got.as_deref(), Some("2.ipa"), "{any}");
        }
    }

    #[test]
    fn sidestore_s_channels_and_platform_files() {
        let source = read(
            json!({ "name": "SideStore", "version": 2, "apps": [{ "name": "SideStore",
                "bundleIdentifier": "com.sidestore", "releaseChannels": [
                    { "track": "stable", "releases": [{ "version": "0.6.2", "downloadURL": "https://x.io/0.6.2.ipa" }] },
                    { "track": "nightly", "releases": [{ "version": "0.6.3", "buildVersion": "9",
                        "downloadURL": "https://x.io/nightly.ipa" }] } ] },
                { "name": "Arcade", "bundleIdentifier": "com.arcade", "versions": [{ "version": "2.0", "platformURLs": [
                    { "platform": 0, "downloadURL": "https://x.io/arcade-ios.ipa" },
                    { "platform": 1, "downloadURL": "https://x.io/arcade-tvos.tipa" } ] }] },
                { "name": "Lantern TV", "bundleIdentifier": "com.lantern", "versions": [
                    { "version": "5.1", "platform": "tvOS", "downloadURL": "https://x.io/lantern.tipa" }] }
            ]}),
        );
        let side = &source.apps[0];
        assert_eq!(
            side.newest(None, false, false)
                .unwrap()
                .version
                .version
                .short,
            "0.6.2"
        );
        assert_eq!(
            side.newest(None, false, true).unwrap().url,
            "https://x.io/nightly.ipa"
        );
        // The version's one checksum is the iPhone file's.
        let mut one_sum = source.apps[1].clone();
        one_sum.versions[0].sha256 = Some([1; 32]);
        let sum = |apple_tv| one_sum.newest(None, apple_tv, false).unwrap().sha256();
        assert_eq!((sum(false), sum(true)), (Some([1; 32]), None));
        let arcade = &source.apps[1];
        assert_eq!(
            arcade.newest(None, true, false).unwrap().url,
            "https://x.io/arcade-tvos.tipa"
        );
        assert_eq!(
            arcade.newest(None, false, false).unwrap().url,
            "https://x.io/arcade-ios.ipa"
        );
        let lantern = &source.apps[2];
        assert_eq!(lantern.newest(None, false, false), Err(Unfit::OtherDevice));
        assert!(lantern.newest(None, true, false).is_ok());
    }

    #[test]
    fn the_newest_that_fits_the_device_s_ios() {
        let source = read(
            json!({ "name": "S", "apps": [{ "name": "Q", "bundleIdentifier": "q", "versions": [
            { "version": "3.0", "minOSVersion": "27.2", "downloadURL": "https://x.io/3.ipa" },
            { "version": "2.0", "minOSVersion": "17.0", "maxOSVersion": "26.4", "downloadURL": "https://x.io/2.ipa" },
            { "version": "1.0", "maxOSVersion": "16.1.2", "downloadURL": "https://x.io/1.ipa" } ] }]}),
        );
        let q = &source.apps[0];
        assert_eq!(
            q.newest(Some("27.2"), false, false)
                .unwrap()
                .version
                .version
                .short,
            "3.0"
        );
        assert_eq!(
            q.newest(Some("26.4"), false, false)
                .unwrap()
                .version
                .version
                .short,
            "2.0",
            "the highest is inclusive"
        );
        assert_eq!(
            q.newest(Some("16.0"), false, false)
                .unwrap()
                .version
                .version
                .short,
            "1.0"
        );
        assert_eq!(
            q.newest(Some("27.0"), false, false),
            Err(Unfit::NeedsNewer("27.2".into()))
        );
        assert_eq!(
            q.newest(None, false, false).unwrap().version.version.short,
            "3.0",
            "an unknown iOS fits"
        );
        let old = read(
            json!({ "name": "S", "apps": [{ "bundleIdentifier": "o", "versions": [
            { "version": "1.0", "maxOSVersion": "14.8", "downloadURL": "https://x.io/1.ipa" } ] }]}),
        );
        assert_eq!(
            old.apps[0].newest(Some("18.0"), false, false),
            Err(Unfit::NeedsOlder("14.8".into()))
        );
        assert_eq!(
            old.apps[0].name, "o",
            "an app with no name goes by its bundle ID"
        );
    }

    #[test]
    fn newest_by_number_not_by_place_in_the_list() {
        let source = read(
            json!({ "name": "S", "apps": [{ "bundleIdentifier": "a", "versions": [
            { "version": "1.9", "downloadURL": "https://x.io/19.ipa" },
            { "version": "1.10", "downloadURL": "https://x.io/110.ipa" },
            { "version": "1.10", "buildVersion": "2", "downloadURL": "https://x.io/110b2.ipa" } ] }]}),
        );
        assert_eq!(
            source.apps[0].newest(None, false, false).unwrap().url,
            "https://x.io/110b2.ipa"
        );
    }

    #[test]
    fn no_file_to_download() {
        let source = read(
            json!({ "name": "S", "apps": [{ "bundleIdentifier": "a", "versions": [
            { "version": "2.0", "downloadURL": "http://x.io/2.ipa" },
            { "version": "1.0", "downloadURL": "https://patreon.com/file?h=1" } ] }]}),
        );
        assert_eq!(
            source.apps[0].newest(None, false, false),
            Err(Unfit::NoDownload)
        );
    }

    #[test]
    fn a_source_kept_on_github_isn_t_its_project_s_page() {
        let on_github = |path: &str| link_kind(&format!("https://github.com/o/{path}"));
        for source in [
            "n/raw/main/apps.json",
            "n/raw/refs/heads/main/a/apps.json?raw=true",
            "n/releases/latest/download/apps.json",
        ] {
            let read = on_github(source);
            assert!(
                matches!(read, Ok(Link::Source(url)) if url.ends_with(source)),
                "{source}"
            );
        }
        for page in [
            "apps.json",
            "n/blob/main/apps.json",
            "n/releases/download/1.0/A.ipa",
        ] {
            assert!(matches!(on_github(page), Ok(Link::GitHub(_))), "{page}");
        }
    }

    /// As some Windows editors save a file: three bytes in front that say it's UTF-8.
    #[test]
    fn a_source_saved_with_a_byte_order_mark_is_read() {
        let source = br#"{ "name": "Marked", "apps": [] }"#;
        let marked = [&b"\xEF\xBB\xBF"[..], source].concat();
        assert_eq!(read_source(&marked).unwrap().name, "Marked");
    }

    #[test]
    fn what_isn_t_a_source() {
        for answer in [
            &b"<html>page</html>"[..],
            b"{\"name\": \"no apps\"}",
            b"[1, 2]",
        ] {
            assert_eq!(read_source(answer), Err(SourceError::NotASource));
        }
        assert_eq!(
            read_source(&vec![b' '; LARGEST_SOURCE + 1]),
            Err(SourceError::TooBig)
        );
        let odd = read(
            json!({ "apps": [{ "name": "no bundle ID" }, 7, { "bundleIdentifier": "b", "size": "x" }] }),
        );
        assert_eq!(
            odd.apps.len(),
            1,
            "entries without a bundle ID are passed over"
        );
        assert!(odd.apps[0].versions.is_empty());
    }

    #[test]
    fn a_choice_as_a_release() {
        let source = read(
            json!({ "apps": [{ "bundleIdentifier": "a", "versions": [{ "version": "2.1",
            "date": "2026-12-14T03:00:00Z", "size": 9, "downloadURL": "https://x.io/files/App-2.1.tipa?dl=1" }] }] }),
        );
        let release = source.apps[0].newest(None, false, false).unwrap().release();
        assert_eq!(
            (release.tag.as_str(), release.published.as_str()),
            ("2.1", "2026-12-14")
        );
        assert_eq!(release.apps[0].name, "App-2.1.tipa");
        assert_eq!(release.apps[0].file.size, 9);
        assert_eq!(release.apps[0].file.sha256, None);
    }

    #[test]
    fn links_sorted() {
        let github = |o: &str, n: &str| {
            Ok(Link::GitHub(Page {
                owner: o.into(),
                name: n.into(),
            }))
        };
        assert_eq!(
            link_kind("https://github.com/SideStore/SideStore/releases"),
            github("SideStore", "SideStore")
        );
        assert_eq!(link_kind(" www.github.com/o/n "), github("o", "n"));
        assert_eq!(
            link_kind("LiveContainer/LiveContainer"),
            github("LiveContainer", "LiveContainer")
        );
        let source = |u: &str| Ok(Link::Source(u.into()));
        assert_eq!(
            link_kind("https://cdn.altstore.io/file/altstore/apps.json"),
            source("https://cdn.altstore.io/file/altstore/apps.json")
        );
        assert_eq!(
            link_kind("apps.sidestore.io"),
            source("https://apps.sidestore.io")
        );
        let raw = "https://raw.githubusercontent.com/o/n/main/source.json";
        assert_eq!(link_kind(raw), source(raw), "a file on GitHub is a source");
        assert_eq!(
            link_kind("http://apps.example.com/s.json"),
            Err(BadLink::PlainHttp)
        );
        assert_eq!(
            link_kind("http://127.0.0.1:8123/s.json"),
            source("http://127.0.0.1:8123/s.json")
        );
        assert_eq!(
            link_kind("http://127.0.0.1:1@example.com/s.json"),
            Err(BadLink::PlainHttp),
            "127.0.0.1 only as the host, not as a name in front of another"
        );
        for bad in [
            "",
            "two words",
            "https://github.com/only-owner",
            "hello",
            "https://localhost/s.json",
        ] {
            assert_eq!(link_kind(bad), Err(BadLink::NotALink), "{bad}");
        }
    }

    #[test]
    fn test_versions_judged_for_the_device_they_are_for() {
        let source = read_source(
            &serde_json::to_vec(&json!({ "name": "S", "apps": [{ "bundleIdentifier": "a", "versions": [
                { "version": "2.0", "isBeta": true, "platformURLs": [{ "platform": 1, "downloadURL": "https://x.io/tv.ipa" }] },
                { "version": "1.0", "downloadURL": "https://x.io/a.ipa" }] }] }))
            .unwrap(),
        )
        .unwrap();
        let app = &source.apps[0];
        assert!(app.tests_only(true) && !app.tests_only(false));
        assert_eq!(
            app.newest(None, true, false).unwrap().url,
            "https://x.io/tv.ipa"
        );
        assert_eq!(
            app.newest(None, false, false).unwrap().url,
            "https://x.io/a.ipa"
        );
    }

    #[test]
    fn a_source_listing_too_many_apps_is_refused() {
        let apps = |n: usize| {
            let apps: Vec<_> = (0..n)
                .map(|i| json!({ "bundleIdentifier": format!("a{i}"), "versions": [] }))
                .collect();
            serde_json::to_vec(&json!({ "name": "S", "apps": apps })).unwrap()
        };
        assert_eq!(read_source(&apps(MOST_APPS)).unwrap().apps.len(), MOST_APPS);
        assert_eq!(read_source(&apps(MOST_APPS + 1)), Err(SourceError::TooBig));
    }

    #[test]
    fn short_odd_and_disguised_addresses_are_left_out() {
        for odd in [
            "none",
            "-",
            "1.png",
            "アイコン",
            "http://127.0.0.1:1@example.com/a.ipa",
        ] {
            let source = read_source(
                &serde_json::to_vec(&json!({ "name": "S", "apps": [{ "bundleIdentifier": "a",
                    "iconURL": odd, "versions": [{ "version": "1.0", "downloadURL": odd }] }] }))
                .unwrap(),
            );
            let app = &source.expect(odd).apps[0];
            assert_eq!(app.icon, None, "{odd}");
            assert!(app.versions.iter().all(|v| v.iphone.is_none()), "{odd}");
        }
    }

    #[tokio::test]
    async fn a_source_fetched_or_refused() {
        use crate::test_web::{answer, serve_once};
        let body = serde_json::to_vec(
            &json!({ "name": "S", "apps": [{ "bundleIdentifier": "a", "versions": [
            { "version": "1.0", "downloadURL": "https://x.io/a.ipa" }] }] }),
        )
        .unwrap();
        let url = serve_once(answer("200 OK", Some(body.len()), &body)).await;
        assert_eq!(fetch_source(&url).await.unwrap().apps.len(), 1);
        let url = serve_once(answer("404 Not Found", Some(0), b"")).await;
        assert_eq!(fetch_source(&url).await, Err(ReadError::NotFound));
        let page = b"<html>not a source</html>";
        let url = serve_once(answer("200 OK", Some(page.len()), page)).await;
        assert_eq!(
            fetch_source(&url).await,
            Err(ReadError::Source(SourceError::NotASource))
        );
    }

    /// Real sources saved on this computer (SIDELIGHT_SOURCES_DIR, a folder of their JSON) all read, with apps.
    #[test]
    #[ignore = "needs saved sources"]
    fn saved_real_sources_read() {
        let dir = std::env::var("SIDELIGHT_SOURCES_DIR").expect("SIDELIGHT_SOURCES_DIR");
        for file in std::fs::read_dir(dir).unwrap().flatten() {
            if file.path().extension().is_none_or(|e| e != "json") {
                continue;
            }
            let source = read_source(&std::fs::read(file.path()).unwrap()).unwrap();
            let fitting = source
                .apps
                .iter()
                .filter(|a| a.newest(Some("26.2"), false, false).is_ok())
                .count();
            let for_tv = source.apps.iter();
            let for_tv = for_tv.filter(|a| a.newest_to_offer(Some("26.2"), true).is_ok());
            let for_tv: Vec<_> = for_tv.map(|a| a.name.as_str()).collect();
            let checked = source
                .apps
                .iter()
                .filter(|a| a.versions.first().is_some_and(|v| v.sha256.is_some()))
                .count();
            println!(
                "{:?}: {} apps, {fitting} for iOS 26.2, {checked} with a checksum, for Apple TV: {for_tv:?}",
                file.file_name(),
                source.apps.len()
            );
            assert!(!source.name.is_empty() && !source.apps.is_empty());
        }
    }
}
