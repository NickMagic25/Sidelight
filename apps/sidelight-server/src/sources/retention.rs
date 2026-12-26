//! The owner's limits on what followed sources may keep in the library. They
//! pause imports and never delete anything. Only the deployment can set them.
use serde_json::{Value, json};

use crate::catalog::{Limits, Usage};

const MB: u64 = 1_000_000;

const APP_RELEASES: (&str, u64) = ("SIDELIGHT_FOLLOWED_APP_MAX_RELEASES", 10);
const APP_MB: (&str, u64) = ("SIDELIGHT_FOLLOWED_APP_MAX_MB", 4_000);
const TOTAL_RELEASES: (&str, u64) = ("SIDELIGHT_FOLLOWED_TOTAL_MAX_RELEASES", 100);
const TOTAL_MB: (&str, u64) = ("SIDELIGHT_FOLLOWED_TOTAL_MAX_MB", 10_000);

/// Unset and empty mean the default, as Compose passes unset values as empty.
/// Anything unreadable is refused, never replaced by a default the owner
/// didn't choose. Zero is valid and pauses automatic imports.
fn parse(get: impl Fn(&str) -> Option<String>) -> Result<Limits, &'static str> {
    let read = |(name, default): (&'static str, u64), unit: u64| {
        let value = get(name).unwrap_or_default();
        let count = match value.trim() {
            "" => Some(default),
            text if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().ok(),
            _ => None,
        };
        count.and_then(|n: u64| n.checked_mul(unit)).ok_or(name)
    };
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
    let read = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned());
    parse(read)
        .inspect_err(|name| {
            eprintln!("{name} must be a whole number. Imports from followed sources are paused.")
        })
        .ok()
}

pub(super) fn view(limits: Option<Limits>, (app, total): (Usage, Usage)) -> Value {
    let scope = |used: Usage, max: Option<Usage>| {
        json!({
            "releases":used.releases, "bytes":used.bytes,
            "maxReleases":max.map(|m| m.releases), "maxBytes":max.map(|m| m.bytes)
        })
    };
    json!({"app":scope(app, limits.map(|l| l.app)),"total":scope(total, limits.map(|l| l.total))})
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "-1",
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
