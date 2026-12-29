//! Signing in to Apple's account service (GrandSlam, `gsa.apple.com`): `docs/sign-in.md`.

pub mod account;
pub mod anisette_data;
mod said;

pub use said::{Said, after_sign_in, next_step_failed};

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::Error;
use anisette_data::AnisetteData;

/// A sign-in: its anisette data and, once the password is accepted, the account's data from Apple (`spd`).
#[derive(Debug, Clone)]
pub struct Account {
    pub anisette: Arc<Mutex<AnisetteData>>,
    pub spd: Option<plist::Dictionary>,
    pub client: reqwest::Client,
}

impl Account {
    pub fn new_with_anisette(anisette: AnisetteData) -> Result<Self, Error> {
        Ok(Account {
            anisette: Arc::new(Mutex::new(anisette)),
            spd: None,
            client: crate::client()?,
        })
    }
}

/// An Apple ID as typed or pasted, without its spaces and the characters that don't show (direction marks, zero-width
/// ones): Apple takes nothing off, and calls the address wrong.
pub fn tidied(typed: &str) -> String {
    let unseen = |c: char| match c {
        '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' => true,
        '\u{2060}'..='\u{2069}' | '\u{feff}' => true,
        _ => c.is_whitespace() || c.is_control(),
    };
    typed.chars().filter(|&c| !unseen(c)).collect()
}

#[derive(Debug)]
pub enum LoginState {
    LoggedIn,
    NeedsDevice2FA,
    Needs2FAVerification,
    NeedsSMS2FA,
    NeedsSMS2FAVerification(VerifyBody),
    /// Apple's `au`, such as "repair"
    NeedsExtraStep(String),
    NeedsLogin,
}

/// A text to one of the account's numbers and, with `security_code`, the code's check (JSON, in this order).
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct VerifyBody {
    phone_number: PhoneNumber,
    mode: String,
    security_code: Option<VerifyCode>,
}

impl VerifyBody {
    fn sms(id: u32) -> Self {
        VerifyBody {
            phone_number: PhoneNumber { id },
            mode: "sms".into(),
            security_code: None,
        }
    }
}

#[derive(Serialize, Debug, Clone)]
struct PhoneNumber {
    id: u32,
}

#[derive(Serialize, Debug, Clone)]
struct VerifyCode {
    code: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TrustedPhoneNumber {
    pub number_with_dial_code: String,
    pub last_two_digits: String,
    pub push_mode: String,
    pub id: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TwoFactorMethod {
    Device,
    Sms,
}

/// A code prompt: where the code went, the numbers a text could go to, and why it's asked again, if it is.
#[derive(Debug, Clone)]
pub struct TwoFactorRequest {
    pub method: TwoFactorMethod,
    pub trusted_phone_numbers: Vec<TrustedPhoneNumber>,
    pub error: Option<Said>,
}

#[derive(Debug, Clone)]
pub enum TwoFactorAction {
    SubmitCode(String),
    /// A text to this number instead
    SendSms(u32),
}

#[cfg(test)]
mod tests {
    /// Each of these looks right on the screen, and Apple calls it wrong.
    #[test]
    fn an_apple_id_loses_what_cant_be_seen() {
        for pasted in [
            " name@example.com\u{a0}",
            "\u{202a}name@example.com\u{202c}",
            "\u{61c}name@example.com",
            "name@\u{200b}example.com\u{feff}",
            "na\u{ad}me@example.com\u{2069}\r\n",
            "name @example.com",
        ] {
            assert_eq!(super::tidied(pasted), "name@example.com", "{pasted:?}");
        }
        // Everything that can be seen stays, for Apple to judge
        for typed in [
            "+44 7700 900123",
            "Name.O'Neil+x@example.com",
            "名前@example.com",
        ] {
            assert_eq!(super::tidied(typed), typed.replace(' ', ""));
        }
        assert_eq!(super::tidied(" \u{200b}"), "");
    }
}
