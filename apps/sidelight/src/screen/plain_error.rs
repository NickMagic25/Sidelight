//! Apple's own error words, in plain words where Sidelight knows what they mean.
use rust_i18n::t;
use sidelight_core::auth::Said;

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

/// A failure inside a notice's sentence, a lost connection in plain words.
pub fn notice_error(raw: &str) -> String {
    match connection_lost(raw) {
        true => t!("notice_connection_lost").to_string(),
        false => raw.to_string(),
    }
}

/// An install's failure in plain words; Apple's signing block keeps its own words for your own certificate.
pub fn failure(raw: &str, apple_id_signed: bool) -> PlainError {
    let mut failure = plain_error(raw);
    if !apple_id_signed && sidelight_utils::signing_blocked(raw) {
        failure.body = raw.to_string();
    }
    failure
}

/// The device refusing an extension whose ID doesn't start with its app's.
const ID_NOT_PREFIXED: [&str; 2] = [
    "AppexBundleIDNotPrefixed",
    "does not have expected identifier prefix",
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

pub fn plain_error(raw: &str) -> PlainError {
    let title = t!("progress_failed").to_string();
    let plain = |key: &str| PlainError {
        title: title.clone(),
        body: t!(key).to_string(),
        apps: Vec::new(),
    };
    if NOT_TRUSTED.iter().any(|words| raw.contains(words)) {
        return plain("progress_not_trusted");
    }
    if sidelight_utils::signing_blocked(raw) {
        return plain("progress_signing_blocked");
    }
    if connection_lost(raw) {
        return plain("progress_connection_lost");
    }
    if sidelight_core::sign_in_ended(raw) {
        return plain("progress_sign_in_ended");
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
        Said::UseSms(why) => t!("login_use_sms", why = said(why)).to_string(),
    }
}

/// Why a sign-in failed, in the person's language where the words are Sidelight's own.
pub fn sign_in_error(e: &sidelight_core::Error) -> String {
    use sidelight_core::Error;
    match e {
        e if e.account_locked() => t!("login_locked").to_string(),
        Error::TwoFactor(words) => said(words),
        Error::SignInExpired => t!("login_expired").to_string(),
        Error::SignInRefused(why) => t!("login_refused", why = why).to_string(),
        Error::StillRefused(_, apple) => t!("login_still_refused", apple = apple).to_string(),
        e => e.to_string(),
    }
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
            Said::UseSms(Box::new(Said::NotSentToDevices(500))),
            Said::Other("error sending request".into()),
        ];
        for words in all {
            assert_eq!(said(&words), words.to_string());
        }
        for e in [
            Error::SignInExpired,
            Error::SignInRefused("HTTP 503".into()),
            Error::StillRefused(-22410, "Apple's own words.".into()),
        ] {
            assert_eq!(sign_in_error(&e), e.to_string());
        }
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
        let other = Error::AuthSrpWithMessage(
            -20970,
            "Your account information was entered incorrectly.".into(),
        );
        assert_eq!(sign_in_error(&other), other.to_string());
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
        assert_eq!(failure(raw, true).body, t!("progress_signing_blocked"));
        assert_eq!(failure(raw, false).body, raw);
        let faked = sidelight_utils::Error::PackageNotAsDescribed.to_string();
        assert_eq!(failure(&faked, false).body, t!("progress_app_file_faked"));
    }

    #[test]
    fn plain_error_passes_unknown_text_through() {
        let raw = "Error: Developer API error 9999: Something unforeseen.";
        let e = plain_error(raw);
        assert_eq!(e.body, raw);
        assert!(e.apps.is_empty());
        assert_eq!(e.title, "Installation Failed");
        let ended = "Error: Developer API error 1100: Your session has expired. Please log in.";
        assert_eq!(plain_error(ended).body, t!("progress_sign_in_ended"));
    }
}
