//! What the sign-in tells the person at its code step. Written here in English (sidelight-cli, the logs); the app shows
//! each in the person's own language.
use std::fmt;

use omnisette::AnisetteError::ReqwestError;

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
    /// Anything else, in its own technical words
    Other(String),
}

impl Said {
    /// The code step's words for an error: its own, or the error's technical words.
    pub fn of(e: &crate::Error) -> Said {
        match e {
            crate::Error::TwoFactor(said) => said.clone(),
            crate::Error::Reqwest(_) => Said::Unreachable,
            // A set-up asks Apple too
            crate::Error::Anisette(ReqwestError(e))
                if e.url()
                    .and_then(|url| url.host_str())
                    .is_some_and(|host| host.ends_with(".apple.com")) =>
            {
                Said::Unreachable
            }
            crate::Error::Anisette(e) if e.unreachable() => Said::NoAnisette,
            e => Said::Other(e.to_string()),
        }
    }

    /// Why a code wasn't pushed, with the text to use instead.
    pub fn or_sms(self) -> Said {
        match self {
            Said::Unreachable | Said::NoAnisette => self,
            why => Said::UseSms(Box::new(why)),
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
            Said::UseSms(why) => write!(f, "{why} Use Send via SMS instead."),
        }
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
        let other = AnisetteError::AnisetteNotProvisioned;
        assert!(matches!(Said::of(&other.into()), Said::Other(_)));
    }
}
