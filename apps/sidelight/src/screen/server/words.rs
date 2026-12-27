//! The Server page's words for what the server says: its codes become advice, its dates the computer's own.
use std::path::Path;

use chrono::{DateTime, Datelike, Local, Utc};
use rust_i18n::t;

use crate::server::api::{Action, App, Platform};
use crate::server::{Error, plain};

/// Codes with advice of ours (`server_code_…` in the locale files). One that isn't here is shown as it is.
const CODES: &[&str] = &[
    "addons_unconfirmed",
    "already_managed",
    "app_conflict",
    "app_in_use",
    "app_missing",
    "apple_refused",
    "apple_unavailable",
    "archive_unavailable",
    "asset_invalid",
    "asset_missing",
    "busy",
    "certificate_consent_required",
    "certificate_expired",
    "certificate_limit",
    "certificate_revoked",
    "certificate_unconfirmed",
    "device_identity_mismatch",
    "device_not_in_profile",
    "device_unavailable",
    "device_unreachable",
    "enrollment_invalid",
    "entitlements_invalid",
    "expiry_unchanged",
    "icon_invalid",
    "install_refused",
    "internal_error",
    "interrupted",
    "invalid_request",
    "ipa_invalid",
    "ipa_mismatch",
    "key_mismatch",
    "no_signing_key",
    "no_space",
    "not_configured",
    "pairing_refused",
    "password_wrong",
    "platform_mismatch",
    "profile_app_store",
    "profile_expired",
    "profile_invalid",
    "profile_missing",
    "profile_other_certificate",
    "profile_refused",
    "receipt_invalid",
    "replace_confirmation_required",
    "route_unconfirmed",
    "share_key_confirmation_required",
    "share_key_unsupported",
    "sign_in_required",
    "signed_otherwise",
    "signing_blocked",
    "takeover_device",
    "takeover_identifier",
    "takeover_missing",
    "takeover_team",
    "target_changed",
    "team_missing",
    "team_unavailable",
    "time_limit",
    "too_large_for_route",
    "tweak_invalid",
    "use_unconfirmed",
    "verification_failed",
    "version_mismatch",
    "worker_interrupted",
    "worker_unavailable",
    "writes_not_allowed",
];

/// Codes that mean something else to a person who can't change the server (`server_user_…`).
const FOR_USERS: &[&str] = &[
    "archive_unavailable",
    "asset_missing",
    "certificate_consent_required",
    "certificate_limit",
    "certificate_unconfirmed",
    "device_not_in_profile",
    "internal_error",
    "ipa_invalid",
    "ipa_mismatch",
    "not_configured",
    "receipt_invalid",
    "share_key_confirmation_required",
    "sign_in_required",
    "target_changed",
    "team_unavailable",
    "worker_interrupted",
    "worker_unavailable",
    "writes_not_allowed",
];

fn known(code: &str, admin: bool) -> Option<String> {
    if !admin && FOR_USERS.contains(&code) {
        return Some(t!(format!("server_user_{code}")).into());
    }
    CODES
        .contains(&code)
        .then(|| t!(format!("server_code_{code}")).into())
}

/// What to do about a job's code. Empty where "look at the app" says it all.
pub(in crate::screen) fn advice(code: Option<&str>, automatic: bool, admin: bool) -> String {
    match code {
        None => t!("server_code_none").into(),
        Some("install_unconfirmed" | "profile_unconfirmed") => String::new(),
        // A scheduled refresh never replaces a copy the server can't prove is its own. One a person asks for may.
        Some("app_conflict") if automatic => t!("server_code_reclaim").into(),
        Some(code) => known(code, admin)
            .unwrap_or_else(|| t!("server_code_other", code = plain(code, 64)).into()),
    }
}

/// Why the server, or this computer, didn't do something.
pub(in crate::screen) fn trouble(error: &Error, admin: bool) -> String {
    let refusal = match error {
        Error::Address => return t!("server_error_address").into(),
        Error::Token => return t!("server_error_token").into(),
        Error::TooOld => return t!("server_error_old").into(),
        Error::Denied => return t!("server_error_denied").into(),
        Error::TimedOut => return t!("server_error_timeout").into(),
        Error::Browser => return t!("server_error_browser").into(),
        Error::Vault => return t!("server_error_vault").into(),
        Error::File => return t!("server_error_file").into(),
        // The page deals with an ended link itself; what's left is an hour of management that is over.
        Error::Ended(_) | Error::ManageRequired => return t!("server_error_management").into(),
        Error::Unreachable => return t!("server_error_unreachable").into(),
        Error::Unknown => return t!("server_error_unknown").into(),
        Error::Refused(refusal) => refusal,
    };
    match refusal.code.as_str() {
        "code_invalid" => t!("server_error_code").into(),
        "too_many_links" => t!("server_error_many").into(),
        "use_browser" => t!("server_error_mode").into(),
        "forbidden" => t!("server_error_forbidden").into(),
        code => known(code, admin).unwrap_or_else(|| match refusal.message.is_empty() {
            true => t!("server_code_other", code = code).into(),
            false => refusal.message.clone(),
        }),
    }
}

/// The same, while linking or unlocking.
pub(super) fn link_trouble(error: &Error) -> String {
    match error {
        Error::Unknown => t!("server_error_link_unknown").into(),
        error => trouble(error, true),
    }
}

pub(super) fn import_trouble(error: &Error, admin: bool) -> String {
    match error {
        Error::Unreachable => t!("server_import_cut").into(),
        Error::Refused(refusal) if refusal.code == "too_large" => {
            t!("server_import_too_large").into()
        }
        Error::Refused(refusal) if refusal.code == "invalid_ipa" => {
            t!("server_import_invalid", error = refusal.message).into()
        }
        error => trouble(error, admin),
    }
}

/// Why a file can't be sent at all, before anything is.
pub(super) fn unfit(file: &Path, limit: u64) -> Option<String> {
    let kind = file.extension().unwrap_or_default().to_string_lossy();
    if !["ipa", "tipa"].iter().any(|k| kind.eq_ignore_ascii_case(k)) {
        return Some(t!("server_import_kind").into());
    }
    let Ok(about) = std::fs::metadata(file) else {
        return Some(t!("server_error_file").into());
    };
    if about.len() == 0 {
        return Some(t!("server_import_empty").into());
    }
    (about.len() > limit).then(|| {
        let size = sidelight_utils::size_text(limit);
        t!("server_import_large", size = size).into()
    })
}

/// A name from the server fit for one line.
pub(super) fn plain_name(name: &str) -> String {
    plain(name, 60)
}

/// "1.2 (34)", or "1.2" where the build says nothing more.
pub(super) fn version(app: &App) -> String {
    let (version, build) = (plain(&app.version, 30), plain(&app.build, 30));
    match build.is_empty() || build == version {
        true => version,
        false => format!("{version} ({build})"),
    }
}

/// The same with what the copy is made for, where an app has copies for more than one platform.
pub(super) fn copy(app: &App, several: bool) -> String {
    match app.platform.filter(|_| several) {
        Some(platform) => format!("{} {}", system(platform), version(app)),
        None => version(app),
    }
}

/// Apple's own names, the same in every language.
pub(super) fn system(platform: Platform) -> &'static str {
    match platform {
        Platform::Phone => "iOS",
        Platform::Tv => "tvOS",
    }
}

pub(super) fn platforms_differ(apps: &[&App]) -> bool {
    apps.iter().any(|app| app.platform != apps[0].platform)
}

/// A day in the app's language, with its year when that isn't this one.
pub(super) fn day(at: DateTime<Utc>) -> String {
    match at.with_timezone(&Local).year() == Local::now().year() {
        true => super::super::remote::date(at),
        false => super::super::remote::date_with_year(at, &rust_i18n::locale()),
    }
}

/// A time today, else its day and time.
pub(super) fn when(at: DateTime<Utc>) -> String {
    let clock = clock(at);
    match at.with_timezone(&Local).date_naive() == Local::now().date_naive() {
        true => clock,
        false => format!("{}, {clock}", day(at)),
    }
}

pub(super) fn clock(at: DateTime<Utc>) -> String {
    super::super::github_link::clock(at.into())
}

pub(super) fn doing(action: Action, app: &str, device: &str) -> String {
    match action {
        Action::Install => t!("server_doing_install", app = app, device = device),
        Action::Update => t!("server_doing_update", app = app, device = device),
        Action::Refresh => t!("server_doing_refresh", app = app, device = device),
        Action::Export => t!("server_doing_export", app = app, device = device),
    }
    .into()
}

pub(super) fn done(action: Action, app: &str, device: &str) -> String {
    match action {
        Action::Install => t!("server_done_install", app = app, device = device),
        Action::Update => t!("server_done_update", app = app, device = device),
        Action::Refresh => t!("server_done_refresh", app = app, device = device),
        Action::Export => t!("server_done_export", app = app, device = device),
    }
    .into()
}

pub(super) fn failed(action: Action, app: &str, device: &str) -> String {
    match action {
        Action::Install => t!("server_failed_install", app = app, device = device),
        Action::Update => t!("server_failed_update", app = app, device = device),
        Action::Refresh => t!("server_failed_refresh", app = app, device = device),
        Action::Export => t!("server_failed_export", app = app, device = device),
    }
    .into()
}

pub(super) fn maybe(action: Action, app: &str, device: &str) -> String {
    match action {
        Action::Install => t!("server_maybe_install", app = app, device = device),
        Action::Update => t!("server_maybe_update", app = app, device = device),
        Action::Refresh => t!("server_maybe_refresh", app = app, device = device),
        Action::Export => t!("server_maybe_export", app = app, device = device),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Refusal;

    /// A code listed without its words would show a person the key.
    #[test]
    fn every_code_has_words() {
        for (codes, admin) in [(CODES, true), (FOR_USERS, false)] {
            for code in codes {
                let said = advice(Some(code), false, admin);
                assert!(
                    !said.contains("server_") && said.ends_with('.'),
                    "{code}: {said}"
                );
            }
        }
        assert!(advice(Some("moon_phase"), false, true).contains("moon_phase"));
        // The server's own words for a refusal we don't know.
        let refused = Error::Refused(Refusal {
            code: "moon_phase".into(),
            message: "The moon is wrong.".into(),
        });
        assert_eq!(trouble(&refused, true), "The moon is wrong.");
    }

    #[test]
    fn a_file_the_server_wont_take_is_never_sent() {
        let folder = crate::server::stand_in::folder("unfit");
        let file = |name: &str, size: usize| {
            let path = folder.join(name);
            std::fs::write(&path, vec![0; size]).unwrap();
            path
        };
        assert!(unfit(&file("a.zip", 5), 10).is_some());
        assert!(unfit(&file("a.ipa", 0), 10).is_some());
        assert!(unfit(&file("b.ipa", 11), 10).is_some());
        assert!(unfit(&folder.join("gone.ipa"), 10).is_some());
        assert!(unfit(&file("c.TIPA", 10), 10).is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
