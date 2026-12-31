//! Apple's own error words, in plain words where Sidelight knows what they mean.
use rust_i18n::t;
use sidelight_core::auth::{Said, next_step_failed};
use sidelight_core::results;

use crate::install::FIRST_SERVER_DOWN;

/// What the failed screen shows: its title, the words in the box, and any apps it names (bundle IDs).
#[derive(Debug, Clone, PartialEq)]
pub struct PlainError {
    pub title: String,
    pub body: String,
    pub apps: Vec<String>,
}

/// iOS's limit of 3 apps at once from a free Apple ID, as the device words it.
const THREE_APPS: &str = "maximum number of installed apps using a free developer profile";

/// The phone doesn't trust this computer: no pairing record here, Don't Trust tapped, or one it no longer accepts.
const NOT_TRUSTED: [&str; 3] = [
    "missing PairRecordData",
    "user denied pairing trust",
    "device does not have pairing file",
];

/// The device stopped answering partway: unplugged, off the Wi-Fi, or asleep.
const CONNECTION_LOST: [&str; 5] = [
    "device socket io failed",
    "bad device",
    "device went to sleep",
    "heartbeat timeout",
    "no established connection",
];

pub fn connection_lost(raw: &str) -> bool {
    CONNECTION_LOST.iter().any(|words| raw.contains(words))
}

/// The device stopped answering an install: its connection was lost, or no step came until it was given up.
pub fn stopped_answering(raw: &str) -> bool {
    connection_lost(raw) || raw == t!("reason_install_stuck")
}

/// The device's system is older than the app allows, as the device words it.
const SYSTEM_TOO_OLD: &str = "DeviceOSVersionTooLow";

/// The app is there already under another App ID, as the device words it.
const SIGNED_OTHERWISE: &str = "MismatchedApplicationIdentifierEntitlement";

/// The device is locked, as pairing and the device itself word it.
const LOCKED: [&str; 2] = ["device is locked", "device locked"];

/// A failure inside a notice's sentence, in plain words where Sidelight has short ones.
pub fn notice_error(raw: &str) -> String {
    if connection_lost(raw) {
        return t!("notice_connection_lost").to_string();
    }
    if raw.contains(SYSTEM_TOO_OLD) {
        return t!("notice_system_too_old").to_string();
    }
    if LOCKED.iter().any(|words| raw.contains(words)) {
        return t!("device_view_no_answer").to_string();
    }
    if raw.contains(FIRST_SERVER_DOWN) {
        return t!("notice_older_server_down").to_string();
    }
    if sidelight_core::server_down(raw) {
        return t!("notice_server_down").to_string();
    }
    match raw.contains(SIGNED_OTHERWISE) || raw == t!("progress_signed_otherwise") {
        true => t!("notice_signed_otherwise").to_string(),
        false => raw.to_string(),
    }
}

/// The same without its last full stop, for a sentence that goes on after it.
pub fn notice_reason(raw: &str) -> String {
    notice_error(raw).trim_end_matches(['.', '。']).to_string()
}

/// An install's failure in plain words; Apple's signing block keeps its own words for your own certificate.
pub fn failure(raw: &str, apple_id_signed: bool, apple_tv: bool) -> PlainError {
    let mut failure = device_error(raw, apple_tv);
    if !apple_id_signed && sidelight_utils::signing_blocked(raw) {
        failure.body = without_error(raw).to_string();
    }
    failure
}

/// The device refusing an extension or Watch app whose ID doesn't start with its app's.
const ID_NOT_PREFIXED: [&str; 3] = [
    "BundleIDNotPrefixed",
    "does not have expected identifier prefix",
    "does not match required prefix",
];

/// That refusal in plain words, naming the extension when the device's words do (the first `.appex` in its text).
fn id_not_prefixed(raw: &str) -> Option<String> {
    ID_NOT_PREFIXED
        .iter()
        .any(|words| raw.contains(words))
        .then(|| {
            let named = raw.split_once(".appex").and_then(|(path, _)| {
                let start = path.rfind(['/', '\\', '"', '\'']).map_or(0, |i| i + 1);
                Some(format!("{}.appex", &path[start..])).filter(|_| start < path.len())
            });
            match named {
                Some(bundle) => t!("progress_bundle_id", bundle = bundle).to_string(),
                None => t!("progress_bundle_id_unnamed").to_string(),
            }
        })
}

/// A device's failure in plain words. An Apple TV this computer isn't paired with is paired by its code: it has no Trust
/// to tap.
pub fn device_error(raw: &str, apple_tv: bool) -> PlainError {
    let mut failure = plain_error(raw);
    if apple_tv && not_trusted(raw) {
        failure.body = t!("remote_phone_needs_code").to_string();
    }
    if failure.body == t!("device_view_no_answer") {
        failure.body = crate::tray::sentence(&failure.body); // elsewhere it follows a name
    }
    failure
}

fn not_trusted(raw: &str) -> bool {
    NOT_TRUSTED.iter().any(|words| raw.contains(words))
}

/// Why an app couldn't be opened, unpacked or saved: a disk's limits are said in the person's words.
pub(crate) fn package_error(e: &sidelight_utils::Error) -> String {
    use super::github_link::mb;
    use sidelight_utils::Error;
    match e {
        Error::NoRoom(needed) => t!("phone_file_no_space", size = mb(*needed)).into(),
        Error::NoRoomToSave(needed) => t!("save_no_room", size = mb(*needed)).into(),
        Error::NoRoomBesideOld(_) => t!("save_no_room_beside_old").into(),
        Error::TooBigForDrive => t!("save_too_big").into(),
        Error::PackageDamaged => t!("progress_app_file_damaged").into(),
        _ => e.to_string(),
    }
}

/// An install's failure without the "Error:" it's sent with, which the page's title says already.
fn without_error(raw: &str) -> &str {
    raw.strip_prefix("Error: ").unwrap_or(raw)
}

fn plain_error(raw: &str) -> PlainError {
    let raw = without_error(raw);
    let title = t!("progress_failed").to_string();
    let plain = |key: &str| PlainError {
        title: title.clone(),
        body: t!(key).to_string(),
        apps: Vec::new(),
    };
    if not_trusted(raw) {
        return plain("progress_not_trusted");
    }
    if sidelight_utils::signing_blocked(raw) {
        return plain("progress_signing_blocked");
    }
    if stopped_answering(raw) {
        return plain("progress_connection_lost");
    }
    if raw.contains(SYSTEM_TOO_OLD) {
        return plain("progress_system_too_old");
    }
    if raw.contains(SIGNED_OTHERWISE) {
        return plain("progress_signed_otherwise");
    }
    if sidelight_core::sign_in_ended(raw) {
        return plain("progress_sign_in_ended");
    }
    if raw.contains(FIRST_SERVER_DOWN) {
        return plain("progress_older_server_down");
    }
    if sidelight_core::server_down(raw) {
        return plain("progress_server_down");
    }
    if raw.contains(&format!("error {}:", sidelight_core::ACCOUNT_LOCKED)) {
        return plain("login_locked");
    }
    if raw.contains(sidelight_utils::PACKAGE_NOT_AS_DESCRIBED) {
        return plain("progress_app_file_faked");
    }
    if let Some(body) = id_not_prefixed(raw) {
        return PlainError {
            title,
            body,
            apps: Vec::new(),
        };
    }
    let Some(at) = raw.find(THREE_APPS) else {
        return PlainError {
            title,
            body: raw.to_string(),
            apps: Vec::new(),
        };
    };
    // The device lists the apps as quoted bundle IDs after its words.
    let apps = raw[at + THREE_APPS.len()..]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect();
    PlainError {
        title,
        body: t!("progress_three_apps").to_string(),
        apps,
    }
}

/// The sign-in's words at the code step, in the person's language (Apple's own and technical words as they came).
pub fn said(words: &Said) -> String {
    match words {
        Said::Apple(words) | Said::Other(words) => words.clone(),
        Said::AppleCode(code) => t!("login_apple_error", code = code).to_string(),
        Said::TypeTheCode => t!("login_type_code").to_string(),
        Said::NoMoreCodes => t!("login_no_more_codes").to_string(),
        Said::CodesPaused => t!("login_codes_paused").to_string(),
        Said::CantTextNumber => t!("login_cant_text").to_string(),
        Said::TextNotSent(code) => t!("login_text_not_sent", code = code).to_string(),
        Said::NotSentToDevices(code) => t!("login_not_sent_to_devices", code = code).to_string(),
        Said::NoAnswer(code) => t!("login_no_answer", code = code).to_string(),
        Said::NotAccepted(code) => t!("login_not_accepted", code = code).to_string(),
        Said::KeepsAsking => t!("login_keeps_asking").to_string(),
        Said::NewAnisette => t!("login_new_anisette").to_string(),
        Said::AskedAgain => t!("login_asked_again").to_string(),
        Said::Unreachable => t!("login_unreachable").to_string(),
        Said::NoAnisette => t!("login_no_anisette").to_string(),
        Said::AnisetteFailed => t!("login_anisette_failed").to_string(),
        Said::ServiceFailed(why) => {
            t!("login_service_failed", why = why.replace(' ', "\u{a0}")).to_string()
        }
        Said::EnteredWrong(code) => t!("login_entered_wrong", code = code).to_string(),
        Said::Locked => t!("login_locked").to_string(),
        Said::NotNow(code) => t!("login_not_now", code = code).to_string(),
        Said::Refused(code, words) => {
            format!("{words} ({})", t!("login_apple_error", code = code))
        }
        Said::ExtraStep(step) => t!("login_extra_step", step = step).to_string(),
        Said::FilesFailed(why) => t!("login_files_failed", why = why).to_string(),
        Said::UseSms(why) => t!("login_use_sms", why = said(why)).to_string(),
    }
}

/// Why a sign-in failed, in the person's language where the words are Sidelight's own.
pub fn sign_in_error(e: &sidelight_core::Error) -> String {
    use sidelight_core::Error;
    match e {
        Error::SignInExpired => t!("login_expired").to_string(),
        Error::SignInRefused(why) => t!("login_refused", why = why).to_string(),
        Error::RefusedAfterCode(why) => t!("login_refused_after_code", why = why).to_string(),
        Error::StillRefused(code, apple) => {
            let apple = said(&Said::of_code(*code, apple));
            t!("login_still_refused", apple = apple).to_string()
        }
        Error::NotReset(why) => t!("login_not_reset", why = why).to_string(),
        e => said(&Said::of(e)),
    }
}

/// Why the sign-in window's details or code weren't taken.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Said(String),
    /// Apple called the email or password wrong with this code, though it takes this computer.
    EnteredWrong(i64),
    /// Apple turns this version away, whatever the Apple ID. `told`: Sidelight looks for a newer one and will say.
    TurnedAway {
        told: bool,
    },
}

impl Refusal {
    pub fn of(e: &sidelight_core::Error) -> Self {
        match Said::of(e) {
            Said::EnteredWrong(code) => Refusal::EnteredWrong(code),
            _ => Refusal::Said(sign_in_error(e)),
        }
    }

    /// In the person's language; `newer`: a newer Sidelight is out.
    pub fn words(&self, newer: bool) -> String {
        match self {
            Refusal::Said(words) => words.clone(),
            Refusal::EnteredWrong(code) => {
                let wrong = said(&Said::EnteredWrong(*code));
                match newer {
                    true => format!("{wrong}\n{}", t!("login_update_first")),
                    false => wrong,
                }
            }
            Refusal::TurnedAway { .. } if newer => t!("login_version_ended").to_string(),
            Refusal::TurnedAway { told: true } => t!("login_turned_away").to_string(),
            Refusal::TurnedAway { told: false } => t!("login_turned_away_untold").to_string(),
        }
    }
}

/// Why no account came of a sign-in Apple accepted: its next steps (Xcode's token, the teams) failed. Apple's own words
/// come with its code, as they may say what to do.
pub fn after_sign_in_error(e: &sidelight_core::Error) -> String {
    if e.account_locked() {
        return sign_in_error(e);
    }
    let why = next_step_failed(e, |code| t!("login_apple_error", code = code).into());
    t!("login_not_finished", why = why).to_string()
}

/// The new sign-in's account couldn't be written to the settings.
pub fn not_saved(e: &sidelight_core::Error) -> String {
    let why = match e {
        sidelight_core::Error::Io(_) => e.to_string(),
        e => results::outcome(e),
    };
    t!("login_not_saved", why = why).to_string()
}

/// The step's percentage, or none when the number isn't one (-1 marks a failure).
pub fn percent_text(progress: i32) -> Option<String> {
    (0..=100)
        .contains(&progress)
        .then(|| format!("{progress}%"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_app_file_is_said_in_plain_words() {
        rust_i18n::set_locale("en");
        let words = package_error(&sidelight_utils::Error::PackageDamaged);
        assert!(words.starts_with("This app file is damaged"), "{words}");
        assert_eq!(plain_error(&format!("Error: {words}")).body, words);
    }

    #[test]
    fn no_room_is_said_with_what_it_needs() {
        rust_i18n::set_locale("en");
        let words = package_error(&sidelight_utils::Error::NoRoom(32_000_000_000));
        assert_eq!(words, t!("phone_file_no_space", size = "32.0 GB"));
        assert_eq!(plain_error(&format!("Error: {words}")).body, words);
        let full = package_error(&sidelight_utils::Error::NoRoomToSave(5_000_000_000));
        assert!(full.contains("where you chose to save it"), "{full}");
        assert_eq!(plain_error(&format!("Error: {full}")).body, full);
        let beside = package_error(&sidelight_utils::Error::NoRoomBesideOld(5_000_000_000));
        assert!(beside.contains("Delete the old file first"), "{beside}");
        assert_eq!(plain_error(&format!("Error: {beside}")).body, beside);
        let fat = package_error(&sidelight_utils::Error::TooBigForDrive);
        assert!(fat.contains("FAT32"), "{fat}");
        assert_eq!(plain_error(&format!("Error: {fat}")).body, fat);
    }

    #[test]
    fn a_reason_inside_a_notice_ends_with_one_full_stop() {
        for lang in rust_i18n::available_locales!() {
            let gone = t!(
                "error_account_gone",
                locale = lang,
                account = "a@example.com"
            );
            let said = t!(
                "notice_refresh_failed_again",
                locale = lang,
                app = "Tune Box",
                phone = "iPad",
                error = notice_reason(&gone),
                time = "2 h"
            );
            assert!(said.contains("a@example.com"), "{lang}: {said}");
            let doubled = ["..", "。。", "。.", ".。"];
            assert!(!doubled.iter().any(|d| said.contains(d)), "{lang}: {said}");
        }
    }

    #[test]
    fn a_copy_signed_otherwise_in_plain_words() {
        rust_i18n::set_locale("en");
        let device = "Install error: Idevice error: unknown error `MismatchedApplicationIdentifierEntitlement \
                      (Upgrade's application-identifier entitlement string does not match)`";
        let ours = t!("progress_signed_otherwise");
        for raw in [device, &ours] {
            assert_eq!(plain_error(&format!("Error: {raw}")).body, ours);
            assert_eq!(notice_error(raw), t!("notice_signed_otherwise"));
        }
        // Any refusal, without the word its title says already; Apple's block as it came.
        let refused = t!("error_install_cancelled");
        assert_eq!(plain_error(&format!("Error: {refused}")).body, refused);
    }

    /// As an Apple TV words it.
    #[test]
    fn a_system_too_old_in_plain_words() {
        let raw = "Install error: Idevice error: unknown error `DeviceOSVersionTooLow (The system version is lower \
                   than the minimum OS version specified for bundle at /var/x/Tiny.app. Have 27.2.1; need 99.0)`";
        assert_eq!(plain_error(raw).body, t!("progress_system_too_old"));
        assert_eq!(notice_error(raw), t!("notice_system_too_old"));
    }

    #[test]
    fn a_lost_connection_in_plain_words() {
        let raw = "Install error: Idevice error: device socket io failed";
        assert_eq!(plain_error(raw).body, t!("progress_connection_lost"));
        assert_eq!(notice_error(raw), t!("notice_connection_lost"));
        assert_eq!(notice_error("Anything else"), "Anything else");
        let between_steps = "Install error: Idevice error: bad device";
        assert_eq!(
            plain_error(between_steps).body,
            t!("progress_connection_lost")
        );
        let given_up = format!("Error: {}", t!("reason_install_stuck"));
        assert_eq!(plain_error(&given_up).body, t!("progress_connection_lost"));
    }

    /// Both ways the device says it.
    /// The words follow a name in a notice; on a page of their own they begin a sentence.
    #[test]
    fn a_phone_that_didnt_answer_is_a_whole_sentence_on_its_own() {
        let words = t!("device_view_no_answer");
        assert!(notice_error(&words).starts_with("it didn't answer."));
        for raw in [words.to_string(), format!("Error: {words}")] {
            let body = device_error(&raw, false).body;
            assert!(body.starts_with("It didn't answer. Unlock it"), "{body}");
        }
    }

    #[test]
    fn a_locked_device_says_to_unlock_it() {
        for raw in [
            "Idevice error: device is locked",
            "Idevice error: device locked",
        ] {
            assert_eq!(notice_error(raw), t!("device_view_no_answer"));
        }
    }

    #[test]
    fn percent_text_hides_minus_one() {
        assert_eq!(percent_text(-1), None);
    }

    #[test]
    fn percent_text_shows_0_to_100() {
        assert_eq!(percent_text(42).as_deref(), Some("42%"));
        assert_eq!(percent_text(0).as_deref(), Some("0%"));
        assert_eq!(percent_text(100).as_deref(), Some("100%"));
    }

    #[test]
    fn percent_text_hides_over_100() {
        assert_eq!(percent_text(101), None);
    }

    #[test]
    fn an_extension_whose_id_does_not_start_with_its_apps_is_named_in_plain_words() {
        let raw = "Appex bundle at \"/Payload/Spotify.app/Watch/WatchApp.app/PlugIns/WatchWidgetExtension.appex\" with identifier \"old.widget\" does not have expected identifier prefix \"new.watch.\"";
        let shown = plain_error(raw).body;
        for words in [
            "WatchWidgetExtension.appex",
            "Add-ons list",
            "Apple Watch",
            "Tweaks list",
        ] {
            assert!(shown.contains(words), "{shown}");
        }
        assert_eq!(
            plain_error(&format!("AppexBundleIDNotPrefixed ({raw})")).body,
            shown
        );
        let unnamed = plain_error("AppexBundleIDNotPrefixed").body;
        assert!(unnamed.starts_with("An add-on has an ID"), "{unnamed}");
        for raw in [
            "Attempted to set app extension placeholder promise with bundle ID a.b.widget that does not match \
             required prefix of a.b.TEAM. for parent",
            "WatchKitAppBundleIDNotPrefixed",
        ] {
            assert_eq!(plain_error(raw).body, unnamed, "{raw}");
        }
    }

    #[test]
    fn plain_error_three_apps() {
        let raw = "Install error: This device has reached the maximum number of installed apps using a free \
            developer profile: {(\n    \"com.example.one\",\n    \"com.example.two\",\n    \"com.example.three\"\n)}";
        let e = plain_error(raw);
        assert_eq!(
            e.body,
            "This device already has 3 apps from a free Apple ID. Delete one of them, then try again."
        );
        assert_eq!(
            e.apps,
            ["com.example.one", "com.example.two", "com.example.three"]
        );
    }

    #[test]
    fn plain_error_not_trusted() {
        for raw in [
            "Idevice error: Unexpected response: missing PairRecordData in pair record response",
            "Idevice error: user denied pairing trust",
            "Idevice error: device does not have pairing file",
        ] {
            assert!(
                plain_error(raw)
                    .body
                    .starts_with("This device doesn't trust this computer yet.")
            );
            let tv = failure(raw, true, true).body;
            assert_eq!(tv, "Pair it again from the device menu");
        }
    }

    #[test]
    fn sign_in_words_in_english_match_the_cli() {
        use sidelight_core::Error;
        let all = [
            Said::Apple("Apple's own words.".into()),
            Said::AppleCode("-22981".into()),
            Said::TypeTheCode,
            Said::NoMoreCodes,
            Said::CodesPaused,
            Said::CantTextNumber,
            Said::TextNotSent(412),
            Said::NotSentToDevices(500),
            Said::NoAnswer(502),
            Said::NotAccepted(400),
            Said::KeepsAsking,
            Said::NewAnisette,
            Said::AskedAgain,
            Said::Unreachable,
            Said::NoAnisette,
            Said::UseSms(Box::new(Said::NotSentToDevices(500))),
            Said::AnisetteFailed,
            Said::EnteredWrong(-22406),
            Said::Locked,
            Said::NotNow(-36607),
            Said::Refused(-99999, "Apple's own words.".into()),
            Said::ExtraStep("repair".into()),
            Said::FilesFailed("permission denied".into()),
            Said::Other("Failed to parse".into()),
        ];
        for words in all {
            assert_eq!(said(&words), words.to_string());
        }
        for e in [
            Error::SignInExpired,
            Error::SignInRefused("HTTP 503".into()),
            Error::RefusedAfterCode("HTTP 503".into()),
            Error::StillRefused(-22410, "Apple's own words.".into()),
            Error::NotReset("apple -22410".into()),
        ] {
            assert_eq!(sign_in_error(&e), e.to_string());
        }
    }

    /// A failure at Apple while the password is checked, in plain words: no address, no library's error.
    #[test]
    fn apple_failing_at_the_password_says_to_wait() {
        use sidelight_core::Error;
        let failed = |why: &str| {
            format!("Apple's sign-in service failed ({why}).\nTry again in a few minutes.")
        };
        let url = "https://gsa.apple.com/grandslam/GsService2".to_string();
        let down = Error::GeneralHttpError { url, status: 503 };
        assert_eq!(sign_in_error(&down), failed("HTTP\u{a0}503"));
        let page = plist::from_bytes::<plist::Dictionary>(b"<html></html>").unwrap_err();
        for unreadable in [Error::Plist(page), Error::Parse] {
            assert_eq!(sign_in_error(&unreadable), failed("not\u{a0}readable"));
        }
    }

    /// A dropped connection in plain words, at the password and at the code: no address, no library's error.
    #[test]
    fn a_dropped_connection_says_to_check_the_internet() {
        let dropped = reqwest::Client::new().get("not an address").build();
        let dropped = sidelight_core::Error::from(dropped.unwrap_err());
        let words = "Apple's sign-in service couldn't be reached. Check the internet connection and try again.";
        assert_eq!(sign_in_error(&dropped), words);
        assert_eq!(said(&Said::of(&dropped)), words);
    }

    /// No anisette server in reach, offline from the start or on the code screen.
    #[test]
    fn no_anisette_server_says_to_check_the_internet() {
        use sidelight_core::auth::anisette_data::AnisetteData;
        use sidelight_core::{AnisetteConfiguration, routes::Routes};
        let dir =
            std::env::temp_dir().join(format!("sidelight-no-anisette-{}", std::process::id()));
        let mut route = Routes::load(&dir).active();
        route.server = "https://127.0.0.1:9".into();
        let config = AnisetteConfiguration::default().set_configuration_path(dir);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let failed = runtime.block_on(AnisetteData::with_route(config, route));
        let words = "Sidelight couldn't reach an Anisette server, which signing in needs. Check the internet \
            connection and try again.";
        assert_eq!(sign_in_error(&failed.unwrap_err()), words);
        let silent = sidelight_core::Error::Anisette(sidelight_core::AnisetteError::NoAnswer);
        assert_eq!(sign_in_error(&silent), words);
        assert!(sidelight_core::server_down(&silent.to_string()));
    }

    #[test]
    fn apple_failing_while_setting_up_is_said_as_apples_fault() {
        rust_i18n::set_locale("en");
        let busy = sidelight_core::AnisetteError::AppleFailed("HTTP 503".into());
        let words = sign_in_error(&sidelight_core::Error::Anisette(busy));
        assert_eq!(
            words,
            "Apple's sign-in service failed (HTTP\u{a0}503).\nTry again in a few minutes."
        );
    }

    /// The same on every way in: an install's page, a refresh's notice.
    #[test]
    fn a_server_down_says_the_sign_in_is_kept() {
        let raw = "Failed to create session: Anisette error: Request Error error sending request";
        assert_eq!(plain_error(raw).body, t!("progress_server_down"));
        assert_eq!(notice_error(raw), t!("notice_server_down"));
        let first = format!("Failed to create session: {FIRST_SERVER_DOWN}: Anisette error: x");
        assert_eq!(plain_error(&first).body, t!("progress_older_server_down"));
        assert_eq!(notice_error(&first), t!("notice_older_server_down"));
        // No server knowing the computer is a sign-in that has ended, as Apple's 1100 is
        let forgotten = "Anisette error: Anisette not provisioned!";
        assert_eq!(plain_error(forgotten).body, t!("progress_sign_in_ended"));
        assert!(!sidelight_core::server_down(forgotten));
        // Nor is a file of Sidelight's own that can't be read
        assert!(!sidelight_core::server_down(
            "Anisette error: IO error Permission denied (os error 13)"
        ));
    }

    #[test]
    fn an_app_signed_otherwise_says_what_to_do() {
        let raw = "Install error: MismatchedApplicationIdentifierEntitlement: Upgrade's application-identifier \
            entitlement string (A.one) does not match installed application's (A.two); rejecting upgrade.";
        assert_eq!(plain_error(raw).body, t!("progress_signed_otherwise"));
    }

    #[test]
    fn plain_error_signing_blocked() {
        let raw = "Install error: Idevice error: Operation failed: Failed to verify code signature of \
            /private/var/installd/Library/Caches/temp.Ab12/extracted/Payload/App.app : 0xe8008024 (The provisioning \
            profile is banned.)";
        let e = plain_error(raw);
        assert_eq!(e.body, t!("progress_signing_blocked"));
        assert!(!e.body.contains("0xe8008024") && !e.body.to_lowercase().contains("revok"));
        let identity = "Error: Failed to install app: 0xe8008018 (The identity used to sign the executable is no \
            longer valid.)";
        assert_eq!(plain_error(identity).body, e.body);
    }

    #[test]
    fn a_locked_apple_id_says_how_to_unlock_it() {
        use sidelight_core::Error;
        let locked = Error::AuthSrpWithMessage(
            -20209,
            "This Apple Account has been locked for security reasons.".into(),
        );
        let words = sign_in_error(&locked);
        assert!(words.contains("iforgot.apple.com"), "{words}");
        assert_eq!(plain_error(&format!("Error: {locked}")).body, words);
    }

    /// Whatever goes wrong: a sentence, with Apple's code and none of the program's own words.
    #[test]
    fn no_sign_in_failure_shows_the_programs_words() {
        use sidelight_core::{AnisetteError, Error};
        rust_i18n::set_locale("en");
        let apple = |code, words: &str| Error::AuthSrpWithMessage(code, words.into());
        let failed = |why: &str| AnisetteError::ServerFailed(why.into());
        let page = serde_json::from_str::<u8>("<html>").unwrap_err();
        let every: [(Error, &str); 18] = [
            (apple(-36607, "Unable to sign you in."), "-36607"),
            (apple(-99999, ""), "-99999"),
            (apple(-80045, "Apple's own words."), "-80045"),
            (apple(-22406, "Entered incorrectly."), "-22406"),
            (apple(-20101, "Entered incorrectly."), "-20101"),
            (apple(-20970, "Entered incorrectly."), "-20970"),
            (apple(-20209, "Locked."), "iforgot.apple.com"),
            (Error::ExtraStep("repair".into()), "repair"),
            (Error::StillRefused(-22410, String::new()), "-22410"),
            (Error::StillRefused(-45061, "No.".into()), "-45061"),
            (
                Error::Io(std::io::ErrorKind::PermissionDenied.into()),
                "permission denied",
            ),
            (
                AnisetteError::IOError(std::io::ErrorKind::StorageFull.into()).into(),
                "no storage space",
            ),
            (
                failed("Anisette server, headers: answered 502").into(),
                "Anisette",
            ),
            (AnisetteError::from(page).into(), "Anisette"),
            (AnisetteError::NoAnswer.into(), "Anisette"),
            (AnisetteError::AnisetteNotProvisioned.into(), "Anisette"),
            (
                AnisetteError::AppleRefused(-36607, "No.".into()).into(),
                "-36607",
            ),
            (
                AnisetteError::AppleRefused(0, String::new()).into(),
                "Apple",
            ),
        ];
        for (e, holds) in &every {
            let words = Refusal::of(e).words(false);
            assert!(words.contains(holds), "{words}");
            for raw in [
                "SRP",
                "Authentication",
                "error:",
                "JSON",
                "headers",
                "login_",
                "%{",
            ] {
                assert!(!words.contains(raw), "{raw}: {words}");
            }
        }
    }

    /// Apple's one answer for wrong details and for a version it no longer takes: never told apart by the person.
    #[test]
    fn details_apple_calls_wrong_and_a_version_it_turns_away() {
        rust_i18n::set_locale("en");
        let wrong = sidelight_core::Error::AuthSrpWithMessage(-20970, "Apple's words.".into());
        let wrong = Refusal::of(&wrong);
        let words = "Apple says this email or password is wrong (-20970). Check the email for typing mistakes, then \
            type your password again.";
        assert_eq!(wrong.words(false), words);
        let first =
            "Sure they're right? Update Sidelight first, as Apple may have changed something.";
        assert_eq!(wrong.words(true), format!("{words}\n{first}"));

        let [told, untold] = [true, false].map(|told| Refusal::TurnedAway { told });
        let ended = "This version of Sidelight can't sign in any more, because Apple changed something. There's \
            nothing wrong with your email or password.";
        assert_eq!([told.words(true), untold.words(true)], [ended, ended]);
        let away = "Apple is turning this version of Sidelight away, whatever email and password you type. Yours may \
            be fine. Try again later";
        let tells = "Sidelight will tell you when there's an update.";
        assert_eq!(told.words(false), format!("{away}: {tells}"));
        // Its look for updates is off, or the copy has none: nothing would tell
        assert_eq!(untold.words(false), format!("{away}, or update Sidelight."));
    }

    #[test]
    fn a_failure_after_the_sign_in_says_which_and_shows_no_address() {
        use sidelight_core::Error;
        let url = "https://gsa.apple.com/grandslam/GsService2".to_string();
        let words = after_sign_in_error(&Error::GeneralHttpError { url, status: 503 });
        assert!(words.contains("(HTTP 503)") && !words.contains("gsa.apple.com"));
        let refused =
            Error::AuthSrpWithMessage(-22410, "This action could not be completed.".into());
        let words = after_sign_in_error(&refused);
        assert!(
            words.contains("(Apple error -22410: This action could not be completed)"),
            "{words}"
        );
        let agreement = Error::DeveloperApi {
            url: "https://developerservices2.apple.com/services/QH65B2/listTeams.action".into(),
            result_code: 1200,
            http_code: Some(200),
            message: "Accept the latest agreement.".into(),
        };
        let words = after_sign_in_error(&agreement);
        assert!(words.contains("(Apple error 1200: Accept the latest agreement)"));
        assert!(!words.contains("services"));
        // Neither the library's words nor what the settings hold
        let library = reqwest::Client::new().get("no address").build();
        let words = after_sign_in_error(&library.unwrap_err().into());
        assert!(words.contains("(no connection)"), "{words}");
        let file = serde_json::from_str::<u8>(r#""made-up-token""#);
        let words = not_saved(&file.unwrap_err().into());
        assert!(words.contains("(not readable)"), "{words}");
        let locked = Error::AuthSrpWithMessage(-20209, "Locked.".into());
        assert_eq!(after_sign_in_error(&locked), t!("login_locked"));
    }

    #[test]
    fn a_faked_app_file_gets_plain_words() {
        let raw = sidelight_utils::Error::PackageNotAsDescribed.to_string();
        let shown = plain_error(&raw);
        assert_eq!(shown.body, t!("progress_app_file_faked"));
        assert_ne!(shown.body, raw);
    }

    #[test]
    fn a_signing_block_keeps_its_words_for_your_own_certificate() {
        let raw = "Install failed: 0xe8008024";
        assert!(sidelight_utils::signing_blocked(raw));
        assert_eq!(
            failure(raw, true, false).body,
            t!("progress_signing_blocked")
        );
        assert_eq!(failure(raw, false, false).body, raw);
        let faked = sidelight_utils::Error::PackageNotAsDescribed.to_string();
        assert_eq!(
            failure(&faked, false, false).body,
            t!("progress_app_file_faked")
        );
    }

    #[test]
    fn plain_error_passes_unknown_text_through() {
        let raw = "Developer API error 9999: Something unforeseen.";
        let e = plain_error(&format!("Error: {raw}"));
        assert_eq!(e.body, raw);
        assert!(e.apps.is_empty());
        assert_eq!(e.title, "Installation Failed");
        let ended = "Error: Developer API error 1100: Your session has expired. Please log in.";
        assert_eq!(plain_error(ended).body, t!("progress_sign_in_ended"));
    }
}
