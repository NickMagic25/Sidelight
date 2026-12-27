//! Which copies in the library are the same app, and which copy is the newest, as the web page has it (sidelight-web's
//! library.js). Nothing here changes what the server keeps: limits, defaults and installs go by each copy's own bundle
//! ID and platform.
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use crate::server::api::{App, Platform};

/// One app, whatever number of copies the library has.
#[derive(Debug)]
pub struct Group<'a> {
    /// The newest first.
    pub apps: Vec<&'a App>,
    /// The newest for each platform, and a newer one that doesn't say its platform.
    pub newest: Vec<&'a App>,
}

impl<'a> Group<'a> {
    /// The newest copy that a device of this platform may take. One that doesn't say its platform may fit any.
    pub fn fitting(&self, platform: Platform) -> Option<&'a App> {
        let made = |app: &&&App| app.platform == Some(platform);
        let unsaid = |app: &&&App| app.platform.is_none();
        let found = self.apps.iter().find(made);
        found.or(self.apps.iter().find(unsaid)).copied()
    }
}

/// Each app once, the one added to last first.
pub fn groups(apps: &[App]) -> Vec<Group<'_>> {
    struct Found<'a> {
        base: &'a str,
        names: Vec<HashSet<String>>,
        apps: Vec<&'a App>,
    }
    let mut bundles: BTreeMap<&str, Vec<&App>> = BTreeMap::new();
    for app in apps {
        bundles.entry(&app.bundle_id).or_default().push(app);
    }
    // Each ID has to share a name with every other one. Those with a platform come first, as they belong together the
    // most.
    let mut bundles: Vec<_> = bundles.into_iter().collect();
    bundles.sort_by_key(|(id, _)| base(id) == *id);
    let mut found: Vec<Found<'_>> = Vec::new();
    for (id, copies) in bundles {
        let names: HashSet<String> = copies
            .iter()
            .map(|app| app.name.trim().to_lowercase())
            .collect();
        let mut same = found.iter_mut().filter(|other| {
            other.base == base(id) && other.names.iter().all(|set| !set.is_disjoint(&names))
        });
        match (same.next(), same.next()) {
            (Some(one), None) => {
                one.apps.extend(copies);
                one.names.push(names);
            }
            // Also if it could be either of two apps.
            _ => found.push(Found {
                base: base(id),
                names: vec![names],
                apps: copies,
            }),
        }
    }
    let mut groups: Vec<Group<'_>> = found
        .into_iter()
        .map(|Found { mut apps, .. }| {
            apps.sort_by(|a, b| newest_first(a, b));
            let of = |platform| apps.iter().find(|app| app.platform == Some(platform));
            let mut newest: Vec<&App> = [Platform::Phone, Platform::Tv]
                .into_iter()
                .filter_map(of)
                .copied()
                .collect();
            if !newest.iter().any(|app| app.id == apps[0].id) {
                newest.push(apps[0]);
            }
            Group { apps, newest }
        })
        .collect();
    groups
        .sort_by_key(|group| std::cmp::Reverse(group.apps.iter().map(|app| app.uploaded_at).max()));
    groups
}

/// The app that this copy is one of.
pub fn group_of<'a>(apps: &'a [App], id: &str) -> Option<Group<'a>> {
    let has = |group: &Group<'_>| group.apps.iter().any(|app| app.id == id);
    groups(apps).into_iter().find(has)
}

pub fn newest_first(a: &App, b: &App) -> Ordering {
    compare_versions(&b.version, &a.version)
        .then_with(|| compare_versions(&b.build, &a.build))
        .then_with(|| b.uploaded_at.cmp(&a.uploaded_at))
}

/// Some publishers give each platform a bundle ID of its own, like org.example.app.ios and org.example.app.tvos.
fn base(bundle: &str) -> &str {
    match bundle.rsplit_once('.') {
        Some((base, end))
            if !base.is_empty()
                && (end.eq_ignore_ascii_case("ios") || end.eq_ignore_ascii_case("tvos")) =>
        {
            base
        }
        _ => bundle,
    }
}

struct Version<'a> {
    numbers: Vec<&'a str>,
    rest: String,
    whole: bool,
}

/// What follows a + says nothing about the order.
fn parts(version: &str) -> Version<'_> {
    let version = version.trim_start();
    let version = version.strip_prefix(['v', 'V']).unwrap_or(version);
    let end = version
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(version.len());
    let (digits, rest) = version.split_at(end);
    let rest = rest.split('+').next().unwrap_or_default();
    let rest = rest.trim().to_lowercase();
    Version {
        numbers: digits.split('.').map(trimmed).collect(),
        whole: !digits.is_empty() && rest.is_empty(),
        rest,
    }
}

fn trimmed(digits: &str) -> &str {
    digits.trim_start_matches('0')
}

/// Any length, so never as a number.
fn by_number(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// The digits, or everything else, that `text` starts with, and what follows.
fn piece(text: &str) -> (&str, &str) {
    let digit = text.starts_with(|c: char| c.is_ascii_digit());
    let end = text.find(|c: char| c.is_ascii_digit() != digit);
    text.split_at(end.unwrap_or(text.len()))
}

/// "2.0-beta" is below "2.0", "beta.9" below "beta.10", and a version without a number below every other.
fn compare_versions(a: &str, b: &str) -> Ordering {
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.numbers.len().max(b.numbers.len()) {
        let number = |version: &Version<'_>| {
            version
                .numbers
                .get(i)
                .copied()
                .unwrap_or_default()
                .to_owned()
        };
        let order = by_number(&number(&a), &number(&b));
        if order.is_ne() {
            return order;
        }
    }
    if a.whole != b.whole {
        return a.whole.cmp(&b.whole);
    }
    let (mut left, mut right) = (a.rest.as_str(), b.rest.as_str());
    while !left.is_empty() || !right.is_empty() {
        let ((l, more_left), (r, more_right)) = (piece(left), piece(right));
        let number = |piece: &str| piece.starts_with(|c: char| c.is_ascii_digit());
        let order = match number(l) && number(r) {
            true => by_number(trimmed(l), trimmed(r)),
            false => l.cmp(r),
        };
        if order.is_ne() {
            return order;
        }
        (left, right) = (more_left, more_right);
    }
    Ordering::Equal
}

/// The cases of tools/test-library.mjs, which the web page is held to.
#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn copies(list: &[(&str, &str, &str, &str)]) -> Vec<App> {
        let app = |(at, (bundle, version, platform, name)): (usize, &(&str, &str, &str, &str))| {
            copy(
                json!({"id": at.to_string(), "bundleId": bundle, "version": version, "platform": platform,
                "name": if name.is_empty() { "Nightjar" } else { name }}),
            )
        };
        list.iter().enumerate().map(app).collect()
    }

    fn copy(more: Value) -> App {
        let mut app = json!({"id": "0", "name": "Nightjar", "bundleId": "a.b", "version": "1", "build": "1",
            "uploadedAt": "2026-12-01T00:00:00Z"});
        app.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(app).unwrap()
    }

    fn bundles(apps: &[App]) -> Vec<Vec<&str>> {
        let mut all: Vec<Vec<&str>> = groups(apps)
            .iter()
            .map(|group| {
                let mut ids: Vec<&str> = group.apps.iter().map(|a| a.bundle_id.as_str()).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            })
            .collect();
        all.sort();
        all
    }

    fn count(list: &[(&str, &str, &str, &str)]) -> usize {
        groups(&copies(list)).len()
    }

    #[test]
    fn an_app_for_both_platforms_is_one_app_whichever_way_it_names_them() {
        let apps = copies(&[
            ("org.example.app.tvos", "8.1.3", "tvos", ""),
            ("org.example.app.ios", "8.1.5", "ios", ""),
            ("org.example.app.ios", "8.1.2", "ios", ""),
        ]);
        let found = groups(&apps);
        assert_eq!(found.len(), 1);
        let versions = |apps: &[&App]| apps.iter().map(|a| a.version.clone()).collect::<Vec<_>>();
        assert_eq!(versions(&found[0].apps), ["8.1.5", "8.1.3", "8.1.2"]);
        assert_eq!(versions(&found[0].newest), ["8.1.5", "8.1.3"]);
        assert_eq!(found[0].fitting(Platform::Tv).unwrap().version, "8.1.3");
        let one = "org.example.app";
        assert_eq!(count(&[(one, "1", "ios", ""), (one, "1", "tvos", "")]), 1);
        assert_eq!(
            count(&[
                (one, "1", "ios", ""),
                ("org.example.app.tvos", "1", "tvos", "")
            ]),
            1
        );
    }

    #[test]
    fn unrelated_apps_stay_apart() {
        for (one, other) in [
            (("org.one.app", "1", "", ""), ("org.two.app", "1", "", "")),
            (
                ("org.example.ios", "1", "ios", "Chess"),
                ("org.example.tvos", "1", "tvos", "Radio"),
            ),
            (
                ("org.example.app.ios", "1", "", ""),
                ("org.example.app.macos", "1", "", ""),
            ),
            (
                ("org.example.appios", "1", "", ""),
                ("org.example.apptvos", "1", "", ""),
            ),
            ((".ios", "1", "", ""), (".tvos", "1", "", "")),
        ] {
            assert_eq!(count(&[one, other]), 2, "{one:?} {other:?}");
        }
    }

    #[test]
    fn an_id_without_a_platform_never_joins_two_different_apps() {
        let chess = ("a.b.ios", "1", "ios", "Chess");
        let radio = ("a.b.tvos", "1", "tvos", "Radio");
        let both = [("a.b", "1", "", "Chess"), ("a.b", "2", "", "Radio")];
        for list in [
            [chess, radio, both[0], both[1]],
            [both[0], both[1], radio, chess],
        ] {
            assert_eq!(
                bundles(&copies(&list)),
                [["a.b"], ["a.b.ios"], ["a.b.tvos"]]
            );
        }
        let one = copies(&[both[0], radio, chess]);
        assert_eq!(bundles(&one), [vec!["a.b", "a.b.ios"], vec!["a.b.tvos"]]);
    }

    #[test]
    fn every_id_in_a_group_shares_a_name_with_every_other() {
        let apps = copies(&[
            ("a.b.ios", "2", "ios", "Chess"),
            ("a.b.ios", "1", "ios", "Radio"),
            ("a.b.tvos", "1", "tvos", "Chess"),
            ("a.b", "1", "", "Radio"),
        ]);
        assert_eq!(bundles(&apps), [vec!["a.b"], vec!["a.b.ios", "a.b.tvos"]]);
        // A renamed version stays with its app.
        let mut list = [
            ("a.b.ios", "2", "ios", "New"),
            ("a.b.ios", "1", "ios", "Old"),
            ("a.b.tvos", "1", "tvos", " old "),
        ];
        assert_eq!(count(&list), 1);
        list.reverse();
        assert_eq!(count(&list), 1);
    }

    #[test]
    fn the_newest_is_the_highest_version_not_the_last_one_added() {
        let sorted = |list: &[&str]| -> Vec<String> {
            let list: Vec<_> = list
                .iter()
                .map(|version| ("a.b", *version, "", ""))
                .collect();
            let apps = copies(&list);
            groups(&apps)[0]
                .apps
                .iter()
                .map(|a| a.version.clone())
                .collect()
        };
        assert_eq!(
            sorted(&["1.9", "1.10", "v2", "1.10.1", "1.9.9"]),
            ["v2", "1.10.1", "1.10", "1.9.9", "1.9"]
        );
        assert_eq!(
            sorted(&["2.0-beta", "1.9", "2.0", "nightly", ""]),
            ["2.0", "2.0-beta", "1.9", "nightly", ""]
        );
        assert_eq!(
            sorted(&[
                "2.0-beta.9",
                "2.0-rc.1",
                "2.0-beta.10",
                "2.0",
                "2.0-beta",
                "2.0-Beta.11"
            ]),
            [
                "2.0",
                "2.0-rc.1",
                "2.0-Beta.11",
                "2.0-beta.10",
                "2.0-beta.9",
                "2.0-beta"
            ]
        );
        assert_eq!(
            sorted(&["2.0.0-rc.1+9", "2.0.0+ci.7", "1.9+ci.8"]),
            ["2.0.0+ci.7", "2.0.0-rc.1+9", "1.9+ci.8"]
        );
        assert_eq!(
            sorted(&["1.99999999999999999999", "1.100000000000000000000"]),
            ["1.100000000000000000000", "1.99999999999999999999"]
        );
        let apps = [
            copy(
                json!({"id": "1", "version": "1.0", "build": "9", "uploadedAt": "2026-12-09T00:00:00Z"}),
            ),
            copy(json!({"id": "2", "version": "1", "build": "10"})),
            copy(
                json!({"id": "3", "version": "1.0", "build": "10", "uploadedAt": "2026-12-02T00:00:00Z"}),
            ),
        ];
        let ids: Vec<_> = groups(&apps)[0].apps.iter().map(|a| a.id.clone()).collect();
        assert_eq!(ids, ["3", "2", "1"]);
    }

    #[test]
    fn a_newer_copy_that_doesnt_say_its_platform_counts_too() {
        let newest = |last: &str| -> Vec<String> {
            let apps = copies(&[
                ("a.b", "2", "ios", ""),
                ("a.b", "1", "tvos", ""),
                ("a.b", last, "", ""),
            ]);
            groups(&apps)[0]
                .newest
                .iter()
                .map(|a| a.version.clone())
                .collect()
        };
        assert_eq!(newest("3"), ["2", "1", "3"]);
        assert_eq!(newest("1.5"), ["2", "1"]);
        // The apps added to last come first.
        let apps = [
            copy(json!({"id": "1", "bundleId": "a.old"})),
            copy(json!({"id": "2", "bundleId": "a.new", "uploadedAt": "2026-12-05T00:00:00Z"})),
            copy(json!({"id": "3", "bundleId": "a.new", "version": "2"})),
        ];
        let found = groups(&apps);
        assert_eq!(
            [&found[0].apps[0].bundle_id, &found[1].apps[0].bundle_id],
            ["a.new", "a.old"]
        );
        assert_eq!(found[0].newest[0].version, "2");
        // An older server says neither platform nor icon, and a newer one may name a platform this app doesn't know.
        assert!(apps[0].platform.is_none() && !apps[0].has_icon);
        assert!(copy(json!({"platform": "visionos"})).platform.is_none());
    }
}
