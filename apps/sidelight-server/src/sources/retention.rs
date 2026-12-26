//! Deployment limits on subscriptions and retained automatic imports.
use serde_json::{Value, json};

use crate::catalog::{Limits, Usage};

const MB: u64 = 1_000_000;

const APPS: (&str, u64) = ("SIDELIGHT_FOLLOWED_MAX_APPS", 64);
const APP_RELEASES: (&str, u64) = ("SIDELIGHT_FOLLOWED_APP_MAX_RELEASES", 10);
const APP_MB: (&str, u64) = ("SIDELIGHT_FOLLOWED_APP_MAX_MB", 4_000);
const TOTAL_RELEASES: (&str, u64) = ("SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES", 100);
const TOTAL_MB: (&str, u64) = ("SIDELIGHT_FOLLOWED_TOTAL_MAX_MB", 10_000);

// Compose passes unset values as empty. Keep zero as a pause on upgrades.
// Reserve u64::MAX for unlimited and serialize it as -1, never as a large
// integer that would lose precision in the browser.
fn limit(
    (name, default): (&'static str, u64),
    value: Option<String>,
    unit: u64,
) -> Result<u64, &'static str> {
    let value = value.unwrap_or_default();
    let count = match value.trim() {
        "" => Some(default),
        "-1" => return Ok(u64::MAX),
        text if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().ok(),
        _ => None,
    };
    count
        .and_then(|n: u64| n.checked_mul(unit))
        .filter(|n| *n <= i64::MAX as u64)
        .ok_or(name)
}

fn setting(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

pub(super) fn max_apps() -> u64 {
    limit(APPS, setting(APPS.0), 1).unwrap_or_else(|name| {
        eprintln!("{name} must be -1 or a nonnegative integer. New subscriptions are paused.");
        0
    })
}

fn parse(get: impl Fn(&str) -> Option<String>) -> Result<Limits, &'static str> {
    let read = |key: (&'static str, u64), unit| limit(key, get(key.0), unit);
    Ok(Limits {
        app: Usage {
            releases: read(APP_RELEASES, 1)?,
            bytes: read(APP_MB, MB)?,
        },
        total: Usage {
            releases: read(TOTAL_RELEASES, 1)?,
            bytes: read(TOTAL_MB, MB)?,
        },
    })
}

/// None pauses automatic imports. The rest of the server keeps working, so
/// the owner can still reach the library and read why.
pub(super) fn from_env() -> Option<Limits> {
    parse(setting)
        .inspect_err(|name| {
            eprintln!("{name} must be -1 or a nonnegative integer. Imports from followed sources are paused.")
        })
        .ok()
}

pub(super) fn view(limits: Option<Limits>, (app, total): (Usage, Usage)) -> Value {
    let display = |n: u64| i64::try_from(n).unwrap_or(-1);
    let scope = |used: Usage, max: Option<Usage>| {
        json!({
            "releases":used.releases, "bytes":used.bytes,
            "maxReleases":max.map(|m| display(m.releases)), "maxBytes":max.map(|m| display(m.bytes))
        })
    };
    json!({"app":scope(app, limits.map(|l| l.app)),"total":scope(total, limits.map(|l| l.total))})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlimited_is_independent_of_zero_and_of_other_limits() {
        let all = parse(|_| Some("-1".into())).unwrap();
        assert_eq!(
            all.app,
            Usage {
                releases: u64::MAX,
                bytes: u64::MAX
            }
        );
        assert_eq!(all.total, all.app);
        assert_eq!(limit(APPS, Some("-1".into()), 1), Ok(u64::MAX));
        assert_eq!(limit(APPS, None, 1), Ok(64));
        let mixed = parse(|key| (key == APP_MB.0).then(|| "-1".into())).unwrap();
        let shown = view(Some(mixed), Default::default());
        assert_eq!(shown["app"]["maxBytes"], -1);
        assert_eq!(shown["app"]["maxReleases"], 10);
        assert_eq!(shown["total"]["maxBytes"], 10000 * MB);
    }

    #[test]
    fn owner_settings_are_strict_and_default_to_bounded() {
        let one = |name: &'static str, value: &'static str| {
            parse(move |key| (key == name).then(|| value.to_owned()))
        };
        let default = parse(|_| None).unwrap();
        assert_eq!((default.app.releases, default.app.bytes), (10, 4_000 * MB));
        assert_eq!(
            (default.total.releases, default.total.bytes),
            (100, 10_000 * MB)
        );
        assert!(default.app.bytes >= crate::catalog::MAX_IPA);
        assert_eq!(one(APP_MB.0, ""), Ok(default));
        assert_eq!(one(APP_MB.0, " 7 ").unwrap().app.bytes, 7 * MB);
        assert_eq!(one(TOTAL_MB.0, "8").unwrap().total.bytes, 8 * MB);
        assert_eq!(one(APP_RELEASES.0, "0").unwrap().app.releases, 0);
        assert_eq!(one(TOTAL_RELEASES.0, "3").unwrap().total.releases, 3);
        for bad in [
            "-2",
            "+1",
            "1.5",
            "10GB",
            "unlimited",
            "18446744073709551615",
        ] {
            assert_eq!(one(TOTAL_MB.0, bad), Err(TOTAL_MB.0), "{bad}");
        }
    }
}
