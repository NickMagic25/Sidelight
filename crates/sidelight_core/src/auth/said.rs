//! What the sign-in tells the person when a step fails. Written here in English (sidelight-cli, the logs); the app shows
//! each in the person's own language.
use std::fmt;

use omnisette::AnisetteError::{self, AppleFailed};

use crate::{Error, results};

#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// Apple's own words, as it gave them
    Apple(String),
    /// Apple refused with a code and no words
    AppleCode(String),
    TypeTheCode,
    NoMoreCodes,
    CodesPaused,
    CantTextNumber,
    TextNotSent(u16),
    NotSentToDevices(u16),
    NoAnswer(u16),
    NotAccepted(u16),
    KeepsAsking,
    NewAnisette,
    AskedAgain,
    /// The code didn't reach the devices, but a text can
    UseSms(Box<Said>),
    /// The connection to Apple dropped, or never opened
    Unreachable,
    /// No anisette server could be reached
    NoAnisette,
    /// Every anisette server tried was reached, but failed
    AnisetteFailed,
    /// Apple gave no answer to go on: its HTTP status, or "not readable"
    ServiceFailed(String),
    /// Apple called the email or password wrong, with this code
    EnteredWrong(i64),
    /// Apple has locked the Apple ID
    Locked,
    /// Apple refuses for now, with this code
    NotNow(i64),
    /// Apple refused with a code Sidelight has no words for, and Apple's own words
    Refused(i64, String),
    /// Apple wants a step of its own first (its name for it, such as "repair")
    ExtraStep(String),
    /// Sidelight's own files couldn't be read or written, and why
    FilesFailed(String),
    /// Anything else, in its own technical words
    Other(String),
}

/// "Unable to sign you in to your Apple Account. Try again later."
pub(crate) const NOT_NOW: i64 = -36607;

impl Said {
    /// The words for a sign-in's error at any step.
    pub fn of(e: &Error) -> Said {
        match e {
            Error::TwoFactor(said) => said.clone(),
            Error::Reqwest(_) => Said::Unreachable,
            Error::Anisette(e) => Said::of_anisette(e),
            Error::AuthSrpWithMessage(code, words) => Said::of_code(*code, words),
            Error::ExtraStep(step) => Said::ExtraStep(step.clone()),
            Error::GeneralHttpError { status, .. } => Said::ServiceFailed(format!("HTTP {status}")),
            Error::Parse | Error::Plist(_) | Error::SerdeJson(_) | Error::AesGcm(_) => {
                Said::ServiceFailed(results::outcome(e))
            }
            Error::Io(e) => Said::FilesFailed(e.kind().to_string()),
            e => Said::Other(e.to_string()),
        }
    }

    /// Every kind is named, so a new one can't reach the person without words.
    fn of_anisette(e: &AnisetteError) -> Said {
        use AnisetteError::*;
        match e {
            // A set-up asks Apple too
            ReqwestError(e)
                if e.url()
                    .and_then(|url| url.host_str())
                    .is_some_and(|host| host.ends_with(".apple.com")) =>
            {
                Said::Unreachable
            }
            AppleFailed(why) => Said::ServiceFailed(why.clone()),
            AppleRefused(0, _) => Said::ServiceFailed("not readable".into()),
            AppleRefused(code, words) => Said::of_code(*code, words),
            e if e.unreachable() => Said::NoAnisette,
            ReqwestError(_)
            | NoAnswer
            | WsError(_)
            | SerdeError(_)
            | ServerFailed(_)
            | AnisetteNotProvisioned => Said::AnisetteFailed,
            IOError(e) => Said::FilesFailed(e.kind().to_string()),
            PlistError(_) => Said::FilesFailed("not readable".into()),
        }
    }

    pub fn of_code(code: i64, words: &str) -> Said {
        match (code, words.trim()) {
            // Stopped by Sidelight or the person
            (0, words) => Said::Other(words.into()),
            (crate::ACCOUNT_LOCKED, _) => Said::Locked,
            (code, _) if crate::WRONG_DETAILS.contains(&code) => Said::EnteredWrong(code),
            (NOT_NOW, _) | (_, "") => Said::NotNow(code),
            (code, words) => Said::Refused(code, words.into()),
        }
    }

    /// Offers a text when only Apple's push failed: anything else would stop a text too.
    pub fn or_sms(self) -> Said {
        match self {
            Said::NotSentToDevices(_) => Said::UseSms(Box::new(self)),
            why => why,
        }
    }
}

impl fmt::Display for Said {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Said::Apple(words) | Said::Other(words) => f.write_str(words),
            Said::AppleCode(code) => write!(f, "Apple error {code}"),
            Said::TypeTheCode => f.write_str("Type the code Apple sent."),
            Said::NoMoreCodes => f.write_str("Apple won't send more codes for now. Type the last code you received."),
            Said::CodesPaused => f.write_str(
                "Apple has paused codes for this account after too many tries. Wait a while, then try again.",
            ),
            Said::CantTextNumber => f.write_str("Apple can't text that number. Choose another."),
            Said::TextNotSent(status) => write!(f, "Apple didn't send the text (HTTP {status})."),
            Said::NotSentToDevices(status) => write!(f, "Apple couldn't send the code to your devices (HTTP {status})."),
            Said::NoAnswer(status) => write!(f, "Apple gave no answer to the code (HTTP {status})."),
            Said::NotAccepted(status) => write!(f, "Apple didn't accept the code (HTTP {status})."),
            Said::KeepsAsking => f.write_str(
                "Apple accepted the code but keeps asking for a new one, so it isn't recognising this computer, even \
                 with new Anisette data. Try again later.",
            ),
            Said::NewAnisette => f.write_str(
                "Apple didn't recognise this computer, so Sidelight gave it new Anisette data. Type the new code \
                 Apple sends.",
            ),
            Said::AskedAgain => f.write_str("Apple accepted the code but asked for a new one. Type the next code it sends."),
            Said::Unreachable => f.write_str(
                "Apple's sign-in service couldn't be reached. Check the internet connection and try again.",
            ),
            Said::NoAnisette => f.write_str(
                "Sidelight couldn't reach an Anisette server, which signing in needs. Check the internet connection and \
                 try again.",
            ),
            Said::AnisetteFailed => f.write_str(
                "The Anisette servers aren't working properly just now, and signing in needs one. Try again in a few \
                 minutes.",
            ),
            Said::ServiceFailed(why) => AppleFailed(why.clone()).fmt(f),
            Said::EnteredWrong(code) => write!(
                f,
                "Apple says this email or password is wrong ({code}). Check the email for typing mistakes, then type \
                 your password again.",
            ),
            Said::Locked => f.write_str(
                "Apple has locked this Apple ID after too many sign-in attempts. Stop trying for now, unlock it at \
                 iforgot.apple.com, then sign in once.",
            ),
            Said::NotNow(code) => write!(f, "Apple can't sign you in right now ({code}). Try again later."),
            Said::Refused(code, words) => write!(f, "{words} (Apple error {code})"),
            Said::ExtraStep(step) => write!(
                f,
                "Apple wants something done on this Apple ID first ({step}). Sign in at account.apple.com, do what it \
                 asks, then sign in here again.",
            ),
            Said::FilesFailed(why) => write!(
                f,
                "Sidelight couldn't read or save its own files ({why}). Check there's free space on this computer, then \
                 try again.",
            ),
            Said::UseSms(why) => write!(f, "{why} Use Send via SMS instead."),
        }
    }
}

/// Why no account came of a sign-in Apple accepted.
pub fn after_sign_in(e: &Error) -> String {
    if e.account_locked() {
        return Said::Locked.to_string();
    }
    let why = next_step_failed(e, |code| format!("Apple error {code}"));
    format!(
        "Apple accepted the sign-in, but the next step failed ({why}), so the account wasn't added. Try again in a few \
         minutes."
    )
}

/// What failed, with Apple's own words, as they may say what to do.
pub fn next_step_failed(e: &Error, apple_error: impl Fn(i64) -> String) -> String {
    match e {
        Error::AuthSrpWithMessage(code, words)
        | Error::DeveloperApi {
            result_code: code,
            message: words,
            ..
        } if *code != 0 => match words.trim().trim_end_matches('.') {
            "" => apple_error(*code),
            words => format!("{}: {words}", apple_error(*code)),
        },
        Error::GeneralHttpError { status, .. } => format!("HTTP {status}"),
        e => results::outcome(e),
    }
}

#[cfg(test)]
mod tests {
    use super::Said;
    use omnisette::AnisetteError;

    /// A set-up asks Apple as well as the anisette server: the words name the one that couldn't be reached.
    #[test]
    fn names_what_could_not_be_reached() {
        let lost = |url: &str| {
            let e = reqwest::Client::new().get("not an address").build();
            let e = e.unwrap_err().with_url(url.parse().unwrap());
            Said::of(&AnisetteError::from(e).into())
        };
        let apple = lost("https://gsa.apple.com/grandslam/GsService2/lookup");
        assert_eq!(apple, Said::Unreachable);
        let server = lost("https://ani.example.com/v3/client_info");
        assert_eq!(
            server.to_string(),
            "Sidelight couldn't reach an Anisette server, which signing in needs. Check the internet connection and \
             try again."
        );
        // A text goes the same way as the push, so it isn't offered in the words
        assert_eq!(server.clone().or_sms(), server);
        let refused = Said::NotSentToDevices(500);
        assert_eq!(refused.clone().or_sms(), Said::UseSms(Box::new(refused)));
        let cdn = lost("https://gsas.apple.com/grandslam/MidService/startMachineProvisioning");
        assert_eq!(cdn, Said::Unreachable);
        let busy = Said::of(&AnisetteError::AppleFailed("HTTP 503".into()).into());
        let words = "Apple's sign-in service failed (HTTP 503). Try again in a few minutes.";
        assert_eq!(busy.to_string(), words);
        for why in [
            busy,
            Said::AnisetteFailed,
            Said::FilesFailed("not readable".into()),
        ] {
            assert_eq!(why.clone().or_sms(), why);
        }
        let forgotten = AnisetteError::AnisetteNotProvisioned;
        assert_eq!(Said::of(&forgotten.into()), Said::AnisetteFailed);
    }
}
