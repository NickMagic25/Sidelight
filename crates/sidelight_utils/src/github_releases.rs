//! An app's releases on GitHub, for apps that update from GitHub: the page a link names, its release list, the
//! file to take and whether its version is newer. Downloads use `self_update`'s client, download and checksum.

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::Regex;

use crate::self_update::{Download, Source, web_client};
pub use sidelight_store::AppVersion;

/// No app file is smaller; its room is asked before its download.
const SMALLEST: u64 = 1_000;

/// A GitHub page, `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub owner: String,
    pub name: String,
}

impl Page {
    pub fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Every app file of this page's releases is under this address.
    pub fn downloads(&self) -> String {
        format!("https://github.com/{}/releases/download/", self.path())
    }
}

/// The page a typed link names: `github.com/<owner>/<name>` with anything after it, with or without `https://` and
/// `www.`, or `<owner>/<name>` alone.
pub fn page_from_link(typed: &str) -> Option<Page> {
    // A `?tab=` or `#part` from the address bar is left off; the host may be in capitals.
    let typed = typed.trim().split(['?', '#']).next().unwrap_or_default();
    let lower = typed.to_ascii_lowercase();
    let mut skip = ["https://", "http://"]
        .iter()
        .find(|scheme| lower.starts_with(**scheme))
        .map_or(0, |scheme| scheme.len());
    skip += if lower[skip..].starts_with("www.") {
        4
    } else {
        0
    };
    let bare = &typed[skip..];
    let host = "github.com/";
    let (owner, name) = match lower[skip..].starts_with(host) {
        true => {
            let path = &bare[host.len()..];
            let (owner, rest) = path.split_once('/')?;
            // Anything after the name (`/releases`, a tag) is ignored.
            (owner, rest.split_once('/').map_or(rest, |(name, _)| name))
        }
        false => bare.split_once('/')?,
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let name_ok = (1..=100).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (owner_ok && name_ok).then(|| Page {
        owner: owner.into(),
        name: name.into(),
    })
}

/// An app file of a release.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub file: Download,
}

/// One release, as GitHub lists it (newest first).
#[derive(Debug, Clone, PartialEq)]
pub struct GhRelease {
    pub tag: String,
    /// The day it was put out, as GitHub gives it (year-month-day).
    pub published: String,
    /// A test release (GitHub's `prerelease`).
    pub test: bool,
    /// Its app files with a checksum, in GitHub's order.
    pub apps: Vec<Asset>,
    /// Its app files without a checksum (uploaded before mid-2025): never downloaded.
    pub unchecked: Vec<String>,
}

/// Why a page couldn't be read; the window has its own words for each.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ReadError {
    #[error("not a GitHub page")]
    NotGitHub,
    #[error("the page doesn't exist or is private")]
    NotFound,
    #[error("GitHub's limit was reached")]
    Limit { until: std::time::SystemTime },
    #[error("GitHub couldn't be reached: {0}")]
    Unreachable(String),
    #[error("GitHub's answer couldn't be read: {0}")]
    Unreadable(String),
    #[error("no .ipa or .tipa in its releases")]
    NoApp,
    #[error("its newest app file has no checksum")]
    NoChecksum,
}

fn is_app_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ipa") || lower.ends_with(".tipa")
}

/// GitHub's release list (`/repos/<owner>/<name>/releases`), keeping only app files under `downloads`.
pub fn read_releases(answer: &[u8], downloads: &str) -> Result<Vec<GhRelease>, ReadError> {
    let unreadable = |why: &str| ReadError::Unreadable(why.into());
    let list: serde_json::Value =
        serde_json::from_slice(answer).map_err(|_| unreadable("not JSON"))?;
    let list = list
        .as_array()
        .ok_or(unreadable("not a list of releases"))?;
    let mut releases = Vec::new();
    for release in list.iter().filter(|r| r["draft"].as_bool() != Some(true)) {
        let tag = release["tag_name"]
            .as_str()
            .ok_or(unreadable("a release without a tag"))?;
        let published = release["published_at"].as_str().unwrap_or_default();
        let mut found = GhRelease {
            tag: tag.into(),
            published: published.get(..10).unwrap_or_default().into(),
            test: release["prerelease"].as_bool() == Some(true),
            apps: Vec::new(),
            unchecked: Vec::new(),
        };
        for asset in release["assets"].as_array().into_iter().flatten() {
            let name = asset["name"].as_str().unwrap_or_default();
            let url = asset["browser_download_url"].as_str().unwrap_or_default();
            let size = asset["size"].as_u64().unwrap_or_default();
            let on_page = url
                .get(..downloads.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(downloads))
                && !url.contains("..");
            if !is_app_file(name) || !on_page || size < SMALLEST {
                continue;
            }
            // A tag made again for each build keeps its first date: its app file's is the build's.
            let built = asset["updated_at"].as_str().unwrap_or_default();
            if built.get(..10) > Some(found.published.as_str()) {
                found.published = built[..10].into();
            }
            let sha256 = asset["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .and_then(|hex| <[u8; 32]>::try_from(hex::decode(hex).ok()?).ok());
            match sha256 {
                Some(sha256) => found.apps.push(Asset {
                    name: name.into(),
                    file: Download {
                        url: url.into(),
                        size,
                        sha256: Some(sha256),
                        version: String::new(),
                    },
                }),
                None => found.unchecked.push(name.into()),
            }
        }
        releases.push(found);
    }
    Ok(releases)
}

/// Runs of 8 or more hex letters in one case, dashes allowed: a UUID, a commit or a build number.
static CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?:[0-9a-f]-?){8,}|(?:[0-9A-F]-?){8,}").unwrap());

/// A file name's shape, the same across versions: its letters only, case ignored, then its ending, with random
/// codes left out (`Delta_1_6.ipa` and `Delta_1_7.ipa` match, `LiveContainer+SideStore.ipa` and `LiveContainer.ipa`
/// don't, nor `<uuid>App.ipa` from one release to the next).
pub fn shape(file_name: &str) -> String {
    let codes_out = CODE.replace_all(file_name, |code: &regex::Captures| {
        match code[0].contains(|c: char| c.is_ascii_digit()) {
            true => String::new(),
            false => code[0].to_string(),
        }
    });
    letters(&codes_out)
}

/// The shape before codes were left out, as saved by Sidelight 1.1.0 and earlier.
fn letters(file_name: &str) -> String {
    let (stem, ending) = file_name.rsplit_once('.').unwrap_or((file_name, ""));
    let letters: String = stem.chars().filter(|c| c.is_alphabetic()).collect();
    format!("{}.{}", letters.to_lowercase(), ending.to_lowercase())
}

/// A release as the window shows it: its tag, with the page's name in front when the tag lacks it.
pub fn release_title(page_name: &str, tag: &str) -> String {
    match tag.to_lowercase().contains(&page_name.to_lowercase()) {
        true => tag.into(),
        false => format!("{page_name} {tag}"),
    }
}

/// The file's name says it's an Apple TV's.
pub fn names_apple_tv(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    ["tvos", "appletv", "apple-tv", "apple_tv"]
        .iter()
        .any(|tv| lower.contains(tv))
}

/// Words about an app that sound like an Apple TV one: as above, or TV as a word of its own ("Harbour-TV",
/// "HarbourTV"), but not inside another ("IPTV", "tvbox").
pub(crate) fn sounds_apple_tv(words: &str) -> bool {
    let bytes = words.as_bytes();
    let lower = words.to_ascii_lowercase();
    names_apple_tv(words)
        || lower.match_indices("tv").any(|(i, _)| {
            let before = i.checked_sub(1).map_or(b' ', |b| bytes[b]);
            let starts = !before.is_ascii_alphabetic()
                || before.is_ascii_lowercase() && &bytes[i..i + 2] == b"TV";
            starts && !bytes.get(i + 2).is_some_and(u8::is_ascii_alphabetic)
        })
}

/// The name has iOS, iPhone or iPad as a word of its own ("iOS16" too).
pub(crate) fn names_iphone(name: &str) -> bool {
    name.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()))
        .any(|word| ["ios", "iphone", "ipad", "iphoneos"].contains(&word))
}

/// A file meant for an Apple TV, going by its name (the download is checked inside after).
pub fn fits_apple_tv(file_name: &str) -> bool {
    if names_apple_tv(file_name) {
        return true;
    }
    let lower = file_name.to_lowercase();
    // An app with "TV" in its own name may have its iPhone file marked so.
    !names_iphone(file_name) && (lower.ends_with(".tipa") || lower.contains("tv"))
}

/// The file chosen first in the box: the first that fits the device, else the first.
pub fn first_choice(apps: &[Asset], apple_tv: bool) -> usize {
    apps.iter()
        .position(|a| fits_apple_tv(&a.name) == apple_tv)
        .unwrap_or(0)
}

fn has_app(release: &GhRelease) -> bool {
    !release.apps.is_empty() || !release.unchecked.is_empty()
}

/// The release the Install from GitHub box offers.
#[derive(Debug)]
pub struct Offer<'a> {
    pub release: &'a GhRelease,
    /// The page puts its app out only as test versions.
    pub tests_only: bool,
    /// A test release newer than the full one offered, with an app.
    pub newer_test: Option<&'a GhRelease>,
}

/// The newest release with an app (test ones only with `use_tests`, or when there's nothing else).
pub fn offer(releases: &[GhRelease], use_tests: bool) -> Option<Offer<'_>> {
    let with_app = |tests: bool| {
        releases
            .iter()
            .position(|r| has_app(r) && (tests || !r.test))
    };
    match with_app(use_tests) {
        Some(at) => Some(Offer {
            release: &releases[at],
            tests_only: false,
            newer_test: releases[..at].iter().find(|r| r.test && has_app(r)),
        }),
        None => with_app(true).map(|at| Offer {
            release: &releases[at],
            tests_only: true,
            newer_test: None,
        }),
    }
}

/// Where a followed app's file is in a page's releases.
#[derive(Debug)]
pub enum Followed<'a> {
    File(&'a GhRelease, &'a Asset),
    /// Its file there has no checksum: never downloaded.
    Unchecked(&'a GhRelease),
    /// The newest release with an app has no file of its shape.
    NoShape(&'a GhRelease),
    /// None of the releases read has an app.
    NoApp,
}

/// The followed app's file: in the newest release with an app (test ones only with `use_tests`), the first file of
/// its shape, or else the only one for the device (renamed; the download's bundle ID check stops another app).
pub fn followed_file<'a>(
    releases: &'a [GhRelease],
    use_tests: bool,
    shape_of: &str,
    apple_tv: bool,
) -> Followed<'a> {
    let Some(release) = releases
        .iter()
        .find(|r| has_app(r) && (use_tests || !r.test))
    else {
        return Followed::NoApp;
    };
    let fits = |name: &str| shape(name) == shape_of || letters(name) == shape_of;
    if let Some(asset) = release.apps.iter().find(|a| fits(&a.name)) {
        return Followed::File(release, asset);
    }
    if release.unchecked.iter().any(|name| fits(name)) {
        return Followed::Unchecked(release);
    }
    let for_device = |name: &&str| fits_apple_tv(name) == apple_tv;
    let checked: Vec<_> = release
        .apps
        .iter()
        .filter(|a| for_device(&a.name.as_str()))
        .collect();
    let unchecked = release
        .unchecked
        .iter()
        .map(String::as_str)
        .filter(for_device)
        .count();
    match (checked.as_slice(), unchecked) {
        ([only], 0) => Followed::File(release, only),
        ([], 1) => Followed::Unchecked(release),
        _ => Followed::NoShape(release),
    }
}

/// Whether a downloaded version goes on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Install,
    Leave,
}

/// The runs of digits in a version, letters ignored ("3.8.0-beta2" is 3, 8, 0, 2).
pub(crate) fn numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|run| run.parse().ok())
        .collect()
}

/// Compares two lists of numbers one by one, a missing one counting 0.
pub(crate) fn compare(a: &[u64], b: &[u64]) -> Ordering {
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// A version's number, and a test version's own number apart from it: "1.2b3" is 1.2's 3, "2.0-rc" 2.0's none.
/// Other letters mark none and count for nothing (a commit's, a "nightly", which may follow its final version).
fn test_version(short: &str) -> (Vec<u64>, Option<Vec<u64>>) {
    let short = short.trim_start_matches(['v', 'V']);
    let end = short.find(|c: char| !c.is_ascii_digit() && c != '.');
    let (number, rest) = short.split_at(end.unwrap_or(short.len()));
    let rest = rest.to_ascii_lowercase();
    let mark = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
    let words = ["alpha", "beta", "preview", "pre", "rc"];
    let own = words.iter().find_map(|w| mark.strip_prefix(w));
    let letter = || mark.strip_prefix(['a', 'b']); // "1.2b" may be a fix to 1.2; "1.2b3" isn't
    let own = own.or_else(|| letter().filter(|n| n.starts_with(|c: char| c.is_ascii_digit())));
    match own.filter(|n| !numbers(number).is_empty() && !n.contains(char::is_alphabetic)) {
        Some(own) => (numbers(number), Some(numbers(own))),
        None => (numbers(short), None),
    }
}

/// Which version is newer: its number says, then its build. With both the same, a final version is newer than its
/// test versions, and those go by their own numbers.
pub(crate) fn newer(a: &AppVersion, b: &AppVersion) -> Ordering {
    let ((a_number, a_test), (b_number, b_test)) = (test_version(&a.short), test_version(&b.short));
    compare(&a_number, &b_number)
        .then_with(|| compare(&numbers(&a.build), &numbers(&b.build)))
        .then_with(|| match (a_test, b_test) {
            (Some(a), Some(b)) => compare(&a, &b),
            (a, b) => b.is_some().cmp(&a.is_some()),
        })
}

/// Newer installs; the same installs only with test versions on (a test build keeps its number); older never.
pub fn judge(installed: &AppVersion, offered: &AppVersion, use_tests: bool) -> Verdict {
    match newer(offered, installed) {
        Ordering::Greater => Verdict::Install,
        Ordering::Equal if use_tests => Verdict::Install,
        _ => Verdict::Leave,
    }
}

/// Whether a release's tag reads as a newer version than the copy installed.
pub fn tag_is_newer(tag: &str, installed: &AppVersion) -> bool {
    compare(&numbers(tag), &numbers(&installed.short)).is_gt()
}

/// Whether a release's tag names the version installed ("v1.8" is 1.8.0).
pub fn tag_is_installed(tag: &str, installed: &AppVersion) -> bool {
    let tag = numbers(tag);
    !tag.is_empty() && compare(&tag, &numbers(&installed.short)).is_eq()
}

/// GitHub's answer for one page is mostly under a megabyte, but every file adds 1.7 KB: 100 releases of 30 make 5 MB.
/// The most a source may be; far more is not its answer.
const LARGEST_ANSWER: usize = crate::app_sources::LARGEST_SOURCE;

/// GitHub's own answer for a status, and its limit's headers.
fn answer_state(
    status: u16,
    remaining: Option<&str>,
    reset: Option<&str>,
) -> Result<(), ReadError> {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    match status {
        200..=299 => Ok(()),
        404 => Err(ReadError::NotFound),
        403 | 429 if status == 429 || remaining == Some("0") => {
            let until = reset
                .and_then(|r| r.parse().ok())
                .map(|secs| UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap_or_else(|| SystemTime::now() + Duration::from_secs(3600));
            Err(ReadError::Limit { until })
        }
        _ => Err(ReadError::Unreachable(format!("GitHub answered {status}"))),
    }
}

/// The page an app file's address belongs to.
fn page_from_download(url: &str, web: &str) -> Option<Page> {
    let path = url.strip_prefix(web)?.strip_prefix('/')?;
    let mut parts = path.splitn(4, '/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let page = page_from_link(&format!("{owner}/{name}"))?;
    (parts.next() == Some("releases") && parts.next()?.starts_with("download/")).then_some(page)
}

/// A renamed or moved page's new name, from its app files' addresses: all must agree.
fn moved_page(answer: &[u8], web: &str) -> Result<Page, ReadError> {
    let unreadable = |why: &str| ReadError::Unreadable(why.into());
    let list: serde_json::Value =
        serde_json::from_slice(answer).map_err(|_| unreadable("not JSON"))?;
    let urls = list.as_array().into_iter().flatten().flat_map(|r| {
        r["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                let name = a["name"].as_str()?;
                is_app_file(name).then(|| a["browser_download_url"].as_str().unwrap_or_default())
            })
    });
    let mut found: Option<Page> = None;
    for url in urls {
        let page = page_from_download(url, web).ok_or(unreadable("a file outside the page"))?;
        match &found {
            Some(seen) if *seen != page => return Err(unreadable("files from two pages")),
            _ => found = Some(page),
        }
    }
    found.ok_or(unreadable(
        "the page moved and has no app files to say where",
    ))
}

/// A page's releases, and its new name if GitHub sent the request on to a renamed page.
#[derive(Debug, Clone)]
pub struct Releases {
    pub list: Vec<GhRelease>,
    pub moved_to: Option<Page>,
}

/// Asks GitHub (or, in test builds, a made-up GitHub on this computer) for pages' releases.
#[derive(Debug, Clone)]
pub struct Reader {
    api: String,
    web: String,
}

impl Reader {
    pub fn github() -> Self {
        Self {
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
        }
    }

    /// A made-up GitHub at `base` (test builds only).
    pub fn local(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            api: base.into(),
            web: base.into(),
        }
    }

    fn downloads(&self, page: &Page) -> String {
        format!("{}/{}/releases/download/", self.web, page.path())
    }

    /// The page's newest 100 releases, in one request.
    pub async fn releases(&self, page: &Page) -> Result<Releases, ReadError> {
        let asked = format!("{}/repos/{}/releases?per_page=100", self.api, page.path());
        let source = Source {
            latest: asked.clone(),
            downloads: self.downloads(page),
        };
        let unreachable = |e: reqwest::Error| ReadError::Unreachable(e.without_url().to_string());
        let client = web_client(&source).map_err(unreachable)?;
        let mut response = client
            .get(&asked)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(unreachable)?;
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        answer_state(
            response.status().as_u16(),
            header("x-ratelimit-remaining"),
            header("x-ratelimit-reset"),
        )?;
        let moved = response.url().as_str() != asked;
        let mut answer = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            if answer.len() + chunk.len() > LARGEST_ANSWER {
                return Err(ReadError::Unreadable("far too long".into()));
            }
            answer.extend_from_slice(&chunk);
        }
        let moved_to = match moved {
            true => Some(moved_page(&answer, &self.web)?),
            // Typed in another case: GitHub's own spelling, from its app files' addresses.
            false => moved_page(&answer, &self.web)
                .ok()
                .filter(|named| named != page && named.path().eq_ignore_ascii_case(&page.path())),
        };
        let list = read_releases(&answer, &self.downloads(moved_to.as_ref().unwrap_or(page)))?;
        Ok(Releases { list, moved_to })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const DOWNLOADS: &str = "https://github.com/o/n/releases/download/";

    fn asset(name: &str, size: u64, digest: bool) -> Value {
        let mut a = json!({
            "name": name,
            "size": size,
            "browser_download_url": format!("{DOWNLOADS}v/{name}"),
        });
        if digest {
            a["digest"] = json!(format!("sha256:{}", "ab".repeat(32)));
        }
        a
    }

    fn release(tag: &str, test: bool, assets: Vec<Value>) -> Value {
        json!({ "tag_name": tag, "prerelease": test, "draft": false,
                "published_at": "2026-12-14T03:00:00Z", "assets": assets })
    }

    /// An app with "TV" in its own name: its iPhone file is never taken for the Apple TV's.
    #[test]
    fn an_app_named_tv_still_has_an_iphone_file() {
        for name in [
            "MyTV-tvOS.ipa",
            "MyTV-AppleTV.ipa",
            "AIOStreams-tvOS.ipa",
            "Tiny_TV.ipa",
        ] {
            assert!(fits_apple_tv(name), "{name}");
        }
        for name in [
            "MyTV-iOS.ipa",
            "MyTV-iOS16.ipa",
            "MyTV-iOS16.4.ipa",
            "MyTV_iphone.ipa",
            "MyTV.ios.ipa",
            "AIOStreams.ipa",
        ] {
            assert!(!fits_apple_tv(name), "{name}");
        }
    }

    /// A tag made again for each build (SideStore's "nightly") is dated by its app file.
    #[test]
    fn a_rebuilt_release_is_dated_by_its_app_file() {
        let mut nightly = release(
            "nightly",
            true,
            vec![asset("SideStore.ipa", 30_000_000, true)],
        );
        nightly["published_at"] = json!("2023-01-04T14:07:28Z");
        nightly["assets"][0]["updated_at"] = json!("2026-10-27T04:19:38Z");
        let mut logs = asset("build-logs.zip", 1_000_000, true);
        logs["updated_at"] = json!("2026-12-01T00:00:00Z");
        nightly["assets"].as_array_mut().unwrap().push(logs);
        let mut first = release("1.0", false, vec![asset("App.ipa", 30_000_000, true)]);
        first["assets"][0]["updated_at"] = json!("2026-12-13T23:00:00Z");
        let list = read(vec![nightly, first]);
        assert_eq!(
            list[0].published, "2026-10-27",
            "the app file's date, not the logs'"
        );
        assert_eq!(
            list[1].published, "2026-12-14",
            "published after its file went up"
        );
    }

    fn read(list: Vec<Value>) -> Vec<GhRelease> {
        read_releases(&serde_json::to_vec(&list).unwrap(), DOWNLOADS).unwrap()
    }

    #[test]
    fn links_taken() {
        for typed in [
            "https://github.com/o/n",
            "github.com/o/n/releases/tag/v1",
            "www.github.com/o/n.git",
            "o/n",
            "https://github.com/o/n/releases/latest",
            "  https://github.com/o/n/ ",
            "http://www.github.com/o/n",
            "https://github.com/o/n?tab=readme-ov-file",
            "https://github.com/o/n#installation",
            "HTTPS://GitHub.com/o/n",
        ] {
            assert_eq!(
                page_from_link(typed).map(|p| p.path()),
                Some("o/n".into()),
                "{typed}"
            );
        }
        let page = page_from_link("github.com/LiveContainer/LiveContainer.git").unwrap();
        assert_eq!(page.path(), "LiveContainer/LiveContainer");
        assert_eq!(
            page.downloads(),
            "https://github.com/LiveContainer/LiveContainer/releases/download/"
        );
    }

    #[test]
    fn links_refused() {
        for typed in [
            "https://example.com/my-app",
            "https://github.com/o",
            "https://gitlab.com/o/n",
            "o n/x",
            "o/n/x",
            "https://github.com/o/n%2F..",
            "https://github.com/../n",
            "",
        ] {
            assert!(page_from_link(typed).is_none(), "{typed}");
        }
    }

    #[test]
    fn app_files_read() {
        let list = read(vec![
            release(
                "3.8.0",
                false,
                vec![
                    asset("LiveContainer.ipa", 30_000_000, true),
                    asset("LiveContainer+SideStore.ipa", 35_000_000, true),
                    asset("Source.zip", 1_000_000, true),
                    asset("Mac.dmg", 1_000_000, true),
                ],
            ),
            release("nightly", true, vec![asset("LC.IPA", 30_000_000, true)]),
            release("old", false, vec![asset("Old.ipa", 30_000_000, false)]),
        ]);
        let names: Vec<_> = list[0].apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["LiveContainer.ipa", "LiveContainer+SideStore.ipa"]);
        assert_eq!(list[0].published, "2026-12-14");
        assert_eq!(list[0].apps[0].file.sha256, Some([0xab; 32]));
        assert!(!list[0].test && list[1].test);
        assert_eq!(list[1].apps[0].name, "LC.IPA");
        assert!(list[2].apps.is_empty());
        assert_eq!(list[2].unchecked, ["Old.ipa"]);
    }

    #[test]
    fn drafts_skipped() {
        let mut draft = release("next", false, vec![asset("A.ipa", 30_000_000, true)]);
        draft["draft"] = json!(true);
        assert!(read(vec![draft]).is_empty());
    }

    #[test]
    fn files_outside_the_page_or_unbelievable_are_ignored() {
        let mut elsewhere = asset("A.ipa", 30_000_000, true);
        elsewhere["browser_download_url"] = json!("https://example.com/A.ipa");
        let mut climbing = asset("B.ipa", 30_000_000, true);
        climbing["browser_download_url"] = json!(format!("{DOWNLOADS}../x/B.ipa"));
        let list = read(vec![release(
            "1",
            false,
            vec![elsewhere, climbing, asset("Empty.ipa", 0, true)],
        )]);
        assert!(list[0].apps.is_empty() && list[0].unchecked.is_empty());
    }

    #[test]
    fn an_app_of_any_size_is_offered() {
        let size = 2_000_000_000_000;
        let list = read(vec![release(
            "1",
            false,
            vec![asset("Huge.ipa", size, true)],
        )]);
        assert_eq!(list[0].apps[0].file.size, size);
    }

    #[test]
    fn an_answer_that_isnt_a_list_is_unreadable() {
        assert!(matches!(
            read_releases(b"{\"message\":\"x\"}", DOWNLOADS),
            Err(ReadError::Unreadable(_))
        ));
    }

    /// Provenance's real list, shortened: test builds first, its last full release last.
    fn provenance() -> Vec<GhRelease> {
        read(vec![
            release(
                "alpha",
                true,
                vec![
                    asset("Provenance-iOS-NoExtensions.ipa", 1_000_000_000, true),
                    asset("Provenance-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-tvOS.ipa", 781_548_550, true),
                ],
            ),
            release("ppsspp-engine-1", false, vec![]),
            release("ppsspp-engine-2", false, vec![]),
            release(
                "3.3.1",
                true,
                vec![asset("Provenance.ipa", 1_000_000_000, true)],
            ),
            release(
                "3.3.0",
                false,
                vec![
                    asset("Provenance-3.3.0-iOS.ipa", 1_076_407_494, true),
                    asset("Provenance-3.3.0-tvOS.ipa", 781_548_550, true),
                ],
            ),
        ])
    }

    #[test]
    fn shapes_match_across_versions() {
        assert_eq!(shape("Delta_1_6.ipa"), shape("Delta_1_7.ipa"));
        assert_eq!(
            shape("Provenance-3.3.0-iOS.ipa"),
            shape("Provenance-iOS.ipa")
        );
        assert_ne!(
            shape("LiveContainer.ipa"),
            shape("LiveContainer+SideStore.ipa")
        );
        assert_eq!(shape("App.IPA"), shape("app.ipa"));
        assert_ne!(shape("x.tipa"), shape("x.ipa"));
    }

    #[test]
    fn random_codes_in_names_are_left_out() {
        assert_eq!(
            shape("3f2a9c1e-4b5d-4e6f-8a9b-0c1d2e3f4a5bApp.ipa"),
            shape("8d0e7b2f-1a3c-4c5d-9e8f-7a6b5c4d3e2fApp.ipa")
        );
        assert_eq!(
            shape("8D0E7B2F1A3C4C5D9E8F7A6B5C4D3E2FApp.ipa"),
            shape("1C2B3A4D5E6F7A8B9C0D1E2F3A4B5C6DApp.ipa")
        );
        assert_eq!(
            shape("citra_ios_ci_4865233241_Release_5af330c0e6cac9c183a432d5839cf78780873951.ipa"),
            shape("citra_ios_ci_4901112233_Release_0bd9e1f2a3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8.ipa")
        );
        assert_eq!(shape("Feed-1.2.ipa"), "feed.ipa");
        assert_ne!(shape("Cafe.ipa"), shape("Bead.ipa"));
    }

    #[test]
    fn a_shape_saved_by_the_old_rule_still_matches() {
        let name = "Tool-ab12cd34ef.ipa";
        let old = "toolabcdef.ipa";
        assert_ne!(shape(name), old);
        let list = read(vec![release(
            "2",
            false,
            vec![asset(name, 2_000, true), asset("Other.ipa", 2_000, true)],
        )]);
        let Followed::File(_, a) = followed_file(&list, false, old, false) else {
            panic!()
        };
        assert_eq!(a.name, name);
    }

    #[test]
    fn titles() {
        assert_eq!(release_title("Provenance", "alpha"), "Provenance alpha");
        assert_eq!(
            release_title("LiveContainer", "3.8.0"),
            "LiveContainer 3.8.0"
        );
        assert_eq!(
            release_title("SideStore", "SideStore-0.7.0"),
            "SideStore-0.7.0"
        );
    }

    #[test]
    fn provenance_offers_its_last_full_release() {
        let list = provenance();
        let o = offer(&list, false).unwrap();
        assert_eq!((o.release.tag.as_str(), o.tests_only), ("3.3.0", false));
        assert_eq!(o.newer_test.unwrap().tag, "alpha");
        let o = offer(&list, true).unwrap();
        assert_eq!(o.release.tag, "alpha");
        assert!(o.newer_test.is_none());
    }

    #[test]
    fn a_test_only_page_offers_its_tests() {
        let list = read(vec![release(
            "nightly",
            true,
            vec![
                asset("PixelArcade-iOS.ipa", 48_200_000, true),
                asset("PixelArcade-tvOS.ipa", 41_700_000, true),
            ],
        )]);
        let o = offer(&list, false).unwrap();
        assert_eq!((o.release.tag.as_str(), o.tests_only), ("nightly", true));
        assert!(o.newer_test.is_none());
    }

    #[test]
    fn no_app_anywhere() {
        let list = read(vec![
            release("v1", false, vec![]),
            release("v0", false, vec![]),
        ]);
        assert!(offer(&list, true).is_none());
        assert!(matches!(
            followed_file(&list, true, &shape("A.ipa"), false),
            Followed::NoApp
        ));
    }

    #[test]
    fn the_followed_file_is_found_by_shape() {
        let list = provenance();
        let ios = shape("Provenance-iOS.ipa");
        let Followed::File(r, a) = followed_file(&list, false, &ios, false) else {
            panic!()
        };
        assert_eq!(
            (r.tag.as_str(), a.name.as_str()),
            ("3.3.0", "Provenance-3.3.0-iOS.ipa")
        );
        let Followed::File(r, a) = followed_file(&list, true, &ios, false) else {
            panic!()
        };
        assert_eq!(
            (r.tag.as_str(), a.name.as_str()),
            ("alpha", "Provenance-iOS.ipa")
        );
        let twice = read(vec![release(
            "2",
            false,
            vec![
                asset("App-1.ipa", 2_000, true),
                asset("App-2.ipa", 3_000, true),
            ],
        )]);
        let Followed::File(_, a) = followed_file(&twice, false, &shape("App.ipa"), false) else {
            panic!()
        };
        assert_eq!(a.name, "App-1.ipa");
    }

    #[test]
    fn a_newer_release_without_the_shape_is_noted() {
        let list = read(vec![
            release(
                "2.0",
                false,
                vec![
                    asset("Other.ipa", 2_000, true),
                    asset("Else.ipa", 2_000, true),
                ],
            ),
            release("1.0", false, vec![asset("App.ipa", 2_000, true)]),
        ]);
        let Followed::NoShape(r) = followed_file(&list, false, &shape("App.ipa"), false) else {
            panic!()
        };
        assert_eq!(r.tag, "2.0");
    }

    #[test]
    fn the_only_file_for_the_device_is_taken_when_renamed() {
        let list = read(vec![release(
            "2.0",
            false,
            vec![
                asset("Renamed-iOS.ipa", 2_000, true),
                asset("Renamed-tvOS.ipa", 2_000, true),
            ],
        )]);
        let Followed::File(_, a) = followed_file(&list, false, &shape("App.ipa"), false) else {
            panic!()
        };
        assert_eq!(a.name, "Renamed-iOS.ipa");
        let Followed::File(_, a) = followed_file(&list, false, &shape("App.tipa"), true) else {
            panic!()
        };
        assert_eq!(a.name, "Renamed-tvOS.ipa");
        let unchecked = read(vec![release(
            "2.0",
            false,
            vec![asset("Renamed.ipa", 2_000, false)],
        )]);
        assert!(matches!(
            followed_file(&unchecked, false, &shape("App.ipa"), false),
            Followed::Unchecked(_)
        ));
    }

    #[test]
    fn a_followed_file_without_a_checksum_is_unchecked() {
        let list = read(vec![release(
            "2.0",
            false,
            vec![asset("App.ipa", 2_000, false)],
        )]);
        let Followed::Unchecked(r) = followed_file(&list, false, &shape("App.ipa"), false) else {
            panic!()
        };
        assert_eq!(r.tag, "2.0");
    }

    #[test]
    fn apple_tv_file_chosen_first() {
        assert!(fits_apple_tv("Provenance-tvOS.ipa") && fits_apple_tv("x.tipa"));
        assert!(!fits_apple_tv("LiveContainer.ipa"));
        let list = provenance();
        assert_eq!(first_choice(&list[0].apps, true), 2);
        assert_eq!(first_choice(&list[0].apps, false), 0);
    }

    fn v(short: &str, build: &str) -> AppVersion {
        AppVersion {
            short: short.into(),
            build: build.into(),
        }
    }

    #[test]
    fn newer_installs_same_only_for_tests_older_never() {
        assert_eq!(
            judge(&v("3.8.0", "1"), &v("3.9.0", "1"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.8.0", "5"), &v("3.8.0", "6"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.8.0", "6"), &v("3.8.0", "6"), false),
            Verdict::Leave
        );
        assert_eq!(
            judge(&v("3.8.0", "6"), &v("3.8.0", "6"), true),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("3.9.0", "1"), &v("3.8.0", "9"), true),
            Verdict::Leave
        );
        assert_eq!(
            judge(&v("1.9", "1"), &v("1.10", "1"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("0.7.0", "1"), &v("0.7.0-alpha", "1"), false),
            Verdict::Leave
        );
        assert_eq!(judge(&v("1.0", ""), &v("1.0.0", ""), false), Verdict::Leave);
    }

    /// "1.2b2" is a test version of 1.2: the final one replaces it, unless the test version is the later build.
    #[test]
    fn a_final_version_replaces_its_test_versions() {
        let tests = [
            ("3.8.0-beta2", "3.8.0"),
            ("3.8.0-alpha", "3.8.0"),
            ("v2.0-rc.1", "2.0"),
            ("2.0 Beta 3", "2.0.0"),
            ("1.2b2", "1.2"),
        ];
        for (test, last) in tests {
            for (from, to) in [("", ""), ("1", "1"), ("7", "8")] {
                let up = judge(&v(test, from), &v(last, to), false);
                assert_eq!(up, Verdict::Install, "{test} ({from}) to {last} ({to})");
                let back = judge(&v(last, to), &v(test, from), true);
                assert_eq!(back, Verdict::Leave, "{last} ({to}) to {test} ({from})");
            }
            assert_eq!(judge(&v(test, "8"), &v(last, "7"), true), Verdict::Leave);
            assert_eq!(judge(&v(last, "7"), &v(test, "8"), true), Verdict::Install);
        }
        assert_eq!(
            judge(&v("1.2b2", "1"), &v("1.2b10", "1"), false),
            Verdict::Install
        );
        assert_eq!(
            judge(&v("1.1", "9"), &v("1.2b2", "1"), true),
            Verdict::Install
        );
    }

    /// One order, as a sort needs; versions without a letter by their numbers, then their builds.
    #[test]
    fn versions_have_one_order() {
        let shorts = [
            "",
            "1",
            "1.2",
            "1.2.0",
            "1.2b2",
            "1.2b10",
            "1.2-rc.1",
            "1.2 Beta",
            "1.2a",
            "1.2-nightly.3",
            "1.2-3f2a91c",
            "1.3",
            "0.7.0-20260911.328+6032424a",
            "beta 3",
            "v1.2",
        ];
        let versions = shorts.iter().flat_map(|s| ["", "1", "2"].map(|b| v(s, b)));
        let versions: Vec<AppVersion> = versions.collect();
        for a in &versions {
            for b in &versions {
                let order = newer(a, b);
                assert_eq!(order, newer(b, a).reverse());
                if !format!("{}{}", a.short, b.short).contains(char::is_alphabetic) {
                    let builds = compare(&numbers(&a.build), &numbers(&b.build));
                    let by_numbers = compare(&numbers(&a.short), &numbers(&b.short));
                    assert_eq!(order, by_numbers.then(builds), "{a:?} {b:?}");
                }
                let after = |c: &&AppVersion| order.is_ge() && newer(b, c).is_ge();
                for c in versions.iter().filter(after) {
                    assert!(newer(a, c).is_ge(), "{a:?} {b:?} {c:?}");
                }
            }
        }
    }

    #[test]
    fn githubs_answers_understood() {
        use std::time::{Duration, UNIX_EPOCH};
        assert!(answer_state(200, Some("59"), None).is_ok());
        assert!(matches!(
            answer_state(404, None, None),
            Err(ReadError::NotFound)
        ));
        let until = UNIX_EPOCH + Duration::from_secs(1_765_900_000);
        assert!(matches!(answer_state(403, Some("0"), Some("1765900000")),
            Err(ReadError::Limit { until: u }) if u == until));
        assert!(matches!(
            answer_state(429, None, Some("1765900000")),
            Err(ReadError::Limit { .. })
        ));
        assert!(matches!(
            answer_state(500, None, None),
            Err(ReadError::Unreachable(_))
        ));
    }

    #[test]
    fn a_moved_page_is_found_from_its_files() {
        let web = "https://github.com";
        let p = page_from_download(
            "https://github.com/New/Name/releases/download/v1/A.ipa",
            web,
        )
        .unwrap();
        assert_eq!(p.path(), "New/Name");
        assert!(
            page_from_download(
                "https://example.com/New/Name/releases/download/v1/A.ipa",
                web
            )
            .is_none()
        );
        let moved = |urls: &[&str]| {
            let assets: Vec<Value> = urls
                .iter()
                .map(|u| json!({ "name": "A.ipa", "size": 2_000, "browser_download_url": u }))
                .collect();
            moved_page(
                &serde_json::to_vec(&vec![release("1", false, assets)]).unwrap(),
                web,
            )
        };
        let new = "https://github.com/New/Name/releases/download/v1/A.ipa";
        assert_eq!(moved(&[new, new]).unwrap().path(), "New/Name");
        assert!(
            moved(&[
                new,
                "https://github.com/Other/Name/releases/download/v1/A.ipa"
            ])
            .is_err()
        );
        assert!(moved(&[]).is_err());
    }

    /// Page `asked`'s releases from a made-up GitHub whose one app file is on page `files_on`.
    async fn read_locally(asked: &str, files_on: &str) -> Releases {
        let list = json!([{
            "tag_name": "1.0", "prerelease": false, "published_at": "2026-12-14T03:00:00Z",
            "assets": [{ "name": "A.ipa", "size": 2_000, "digest": format!("sha256:{}", "ab".repeat(32)),
                         "browser_download_url": format!("SERVER/{files_on}/releases/download/1.0/A.ipa") }]
        }]);
        read_answer(asked, &list).await.unwrap()
    }

    /// `list` as a made-up GitHub answers it, "SERVER" its own address.
    async fn read_answer(asked: &str, list: &Value) -> Result<Releases, ReadError> {
        // The files' addresses name the server, so the server's port is taken before the answer is made.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let body = list.to_string().replace("SERVER", &base);
        let response = crate::test_web::answer("200 OK", Some(body.len()), body.as_bytes());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let _ = socket.write_all(&response).await;
        });
        let page = page_from_link(asked).unwrap();
        Reader::local(&base).releases(&page).await
    }

    /// 100 releases for five kinds of computer, each file with its installer's checksum and signature: over 5 MB.
    #[tokio::test]
    async fn a_page_with_many_files_is_read() {
        let release = |n: usize| {
            let file = |i: usize| {
                let name = match i {
                    0 => "A.ipa".into(),
                    _ => format!("A-{i}.zip"),
                };
                json!({ "name": name, "size": 2_000, "digest": format!("sha256:{}", "ab".repeat(32)),
                        "browser_download_url": format!("SERVER/o/n/releases/download/{n}/{name}"),
                        "uploader": "u".repeat(1_500) })
            };
            json!({ "tag_name": n.to_string(), "prerelease": false, "published_at": "2026-12-14T03:00:00Z",
                    "body": "n".repeat(2_000), "assets": (0..30).map(file).collect::<Vec<_>>() })
        };
        let list: Vec<Value> = (1..=100).rev().map(release).collect();
        let read = read_answer("o/n", &json!(list)).await.unwrap();
        assert_eq!(offer(&read.list, false).unwrap().release.tag, "100");
    }

    #[tokio::test]
    async fn releases_read_from_a_local_github() {
        let read = read_locally("o/n", "o/n").await;
        assert!(read.moved_to.is_none());
        assert_eq!(read.list[0].apps[0].name, "A.ipa");
    }

    #[tokio::test]
    async fn a_page_typed_in_another_case_takes_github_s_own() {
        let read = read_locally("livecontainer/livecontainer", "LiveContainer/LiveContainer").await;
        assert_eq!(
            read.moved_to.map(|p| p.path()).as_deref(),
            Some("LiveContainer/LiveContainer")
        );
        assert_eq!(read.list[0].apps[0].name, "A.ipa");
    }

    /// Reads five real pages (5 of GitHub's 60 requests an hour): run by hand with `--ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn reads_real_pages() {
        for link in [
            "LiveContainer/LiveContainer",
            "Provenance-Emu/Provenance",
            "SideStore/SideStore",
            "rileytestut/Delta",
            "arichornlover/uYouEnhanced",
        ] {
            let page = page_from_link(link).unwrap();
            match Reader::github().releases(&page).await {
                Ok(read) => match offer(&read.list, false) {
                    Some(o) => println!(
                        "{link}: {} ({} files, {} unchecked, tests only {}, newer test {:?})",
                        release_title(&page.name, &o.release.tag),
                        o.release.apps.len(),
                        o.release.unchecked.len(),
                        o.tests_only,
                        o.newer_test.map(|r| &r.tag),
                    ),
                    None => println!("{link}: no app file"),
                },
                Err(e) => println!("{link}: {e}"),
            }
        }
    }
}
