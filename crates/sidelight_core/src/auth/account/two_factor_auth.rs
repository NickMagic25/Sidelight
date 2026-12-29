//! The two-factor codes: pushed to the account's devices or texted to one of its numbers, then checked; and how
//! Apple's answers to a text are read (it often says no when it did send one).

use base64::{Engine, engine::general_purpose};
use plist::{Dictionary, Value};
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;

use super::check_error;
use crate::Error;
use crate::auth::anisette_data::APP_NAME;
use crate::auth::{Account, LoginState, Said, TrustedPhoneNumber, VerifyBody, VerifyCode};

/// What came of asking Apple to text a code.
pub enum SmsSent {
    /// Sent, or already on its way: ask for it.
    Yes(VerifyBody),
    /// Not sent again, but the last code sent still works (Apple's -22979 and -22981): ask for it.
    UseLastCode(VerifyBody, Said),
    /// Not sent: why, and the account's numbers if Apple listed them.
    No(Said, Vec<TrustedPhoneNumber>),
}

/// What a refused code check says when Apple gives no reason: a fault of its server's says nothing about the code.
fn unexplained(status: u16) -> Said {
    match status {
        500.. => Said::NoAnswer(status),
        _ => Said::NotAccepted(status),
    }
}

/// A code check Apple refused because the sign-in itself has run out: start again.
fn expired(status: u16) -> Option<Error> {
    matches!(status, 401 | 403).then_some(Error::SignInExpired)
}

/// The JSON Apple sends back from its code requests (fields it leaves out stay empty).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CodeAnswer {
    service_errors: Vec<ServiceError>,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    trusted_phone_numbers: Vec<TrustedPhoneNumber>,
    trusted_phone_number: Option<TrustedPhoneNumber>,
    security_code: Option<SecurityCode>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ServiceError {
    code: String,
    title: String,
    message: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SecurityCode {
    too_many_codes_sent: bool,
    too_many_codes_validated: bool,
    security_code_locked: bool,
    security_code_cooldown: bool,
}

impl ServiceError {
    fn said(&self) -> Said {
        match (self.title.is_empty(), self.message.is_empty()) {
            (false, false) => Said::Apple(format!("{} {}", self.title, self.message)),
            (true, false) => Said::Apple(self.message.clone()),
            _ => Said::AppleCode(self.code.clone()),
        }
    }
}

/// Reads Apple's answer to a request for a text to phone `id`. Apple often answers 412 with the
/// open challenge even though it sent the text (iloader issues 319, 818, 1109).
/// Apple's lock on the Apple ID (-20209) in a refused texted-code request: it ends the sign-in like the other steps.
fn locked_in(status: u16, text: &str) -> Option<Error> {
    if (200..300).contains(&status) {
        return None;
    }
    let answer: CodeAnswer = serde_json::from_str(text).ok()?;
    let error = answer.service_errors.into_iter().next()?;
    (error.code == crate::ACCOUNT_LOCKED.to_string())
        .then(|| Error::AuthSrpWithMessage(crate::ACCOUNT_LOCKED, error.message))
}

fn sms_answer(status: u16, text: &str, body: VerifyBody) -> SmsSent {
    if (200..300).contains(&status) {
        return SmsSent::Yes(body);
    }
    let answer: CodeAnswer = serde_json::from_str(text).unwrap_or_default();
    if let Some(error) = answer.service_errors.first() {
        return match error.code.as_str() {
            "-22979" | "-22981" => SmsSent::UseLastCode(body, error.said()),
            _ => SmsSent::No(error.said(), answer.trusted_phone_numbers),
        };
    }
    let id = body.phone_number.id;
    match &answer.security_code {
        Some(code) if code.too_many_codes_sent => SmsSent::UseLastCode(body, Said::NoMoreCodes),
        Some(code)
            if code.too_many_codes_validated
                || code.security_code_locked
                || code.security_code_cooldown =>
        {
            SmsSent::No(Said::CodesPaused, answer.trusted_phone_numbers)
        }
        Some(_) if status == 412 && answer.mode == "sms" && answer.kind == "verification" => {
            let listed = |id| answer.trusted_phone_numbers.iter().any(|p| p.id == id);
            if !answer.trusted_phone_numbers.is_empty() && !listed(id) {
                return SmsSent::No(Said::CantTextNumber, answer.trusted_phone_numbers);
            }
            // The code goes to the phone Apple's open challenge names
            let mut body = body;
            if let Some(phone) = answer.trusted_phone_number.filter(|p| listed(p.id)) {
                body.phone_number.id = phone.id;
            }
            SmsSent::Yes(body)
        }
        _ => SmsSent::No(Said::TextNotSent(status), answer.trusted_phone_numbers),
    }
}

/// The digits of a typed or pasted code ("123 456" is shown on Apple devices), full-width ones too.
fn digits(code: &str) -> Result<String, Error> {
    let code: String = code
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32),
            _ => None,
        })
        .collect();
    if code.is_empty() {
        return Err(Error::TwoFactor(Said::TypeTheCode));
    }
    Ok(code)
}

/// What `GET /auth` lists: the account's numbers, and addresses for help with them (unused, but read as strings, so
/// an answer is taken or refused as it always was).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct Numbers {
    #[serde(default)]
    trusted_phone_numbers: Vec<TrustedPhoneNumber>,
    recovery_url: Option<String>,
    cant_use_phone_number_url: Option<String>,
    dont_have_access_url: Option<String>,
    recovery_web_url: Option<String>,
    repair_phone_number_url: Option<String>,
    repair_phone_number_web_url: Option<String>,
}

impl Account {
    /// Asks Apple to push a code to the account's devices.
    pub(super) async fn send_2fa_to_devices(&self) -> Result<LoginState, Error> {
        let headers = self.code_headers(false).await?;
        let res = self
            .client
            .get("https://gsa.apple.com/auth/verify/trusteddevice")
            .headers(headers)
            .send()
            .await?;
        match res.status() {
            status if status.is_success() => Ok(LoginState::Needs2FAVerification),
            status => Err(Error::TwoFactor(Said::NotSentToDevices(status.as_u16()))),
        }
    }

    /// Asks Apple to text a code to phone `id`.
    pub(super) async fn send_sms_2fa_to_devices(&self, id: u32) -> Result<SmsSent, Error> {
        let headers = self.code_headers(true).await?;
        let body = VerifyBody::sms(id);
        let res = self
            .client
            .put("https://gsa.apple.com/auth/verify/phone")
            .headers(headers)
            .json(&body)
            .send()
            .await?;
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        if let Some(lock) = locked_in(status, &text) {
            return Err(lock);
        }
        Ok(sms_answer(status, &text, body))
    }

    /// The account's trusted phone numbers (Apple answers 201 here as a matter of course).
    pub(super) async fn trusted_numbers(&self) -> Result<Vec<TrustedPhoneNumber>, Error> {
        let mut headers = self.code_headers(true).await?;
        // Twice, as it has always been sent
        headers.append(ACCEPT, HeaderValue::from_static("application/json"));
        let res = self
            .client
            .get("https://gsa.apple.com/auth")
            .headers(headers)
            .send()
            .await?;
        Ok(res.json::<Numbers>().await?.trusted_phone_numbers)
    }

    /// Checks a code from the account's devices.
    pub(super) async fn verify_2fa(&self, code: String) -> Result<LoginState, Error> {
        let code = digits(&code)?;
        let headers = self.code_headers(false).await?;
        let typed = HeaderValue::from_str(&code).map_err(|_| Error::Parse)?;
        let validate = self
            .client
            .get("https://gsa.apple.com/grandslam/GsService2/validate")
            .headers(headers);
        let res = validate.header("security-code", typed).send().await?;

        let status = res.status().as_u16();
        if let Some(e) = expired(status) {
            return Err(e);
        }
        let reply: Dictionary = plist::from_bytes(res.text().await?.as_bytes())
            .map_err(|_| Error::TwoFactor(Said::NoAnswer(status)))?;
        if !(200..300).contains(&status)
            && !reply.contains_key("Status")
            && !reply.contains_key("ec")
        {
            return Err(Error::TwoFactor(unexplained(status)));
        }
        check_error(&reply).map_err(code_refused)?;
        Ok(LoginState::NeedsLogin)
    }

    /// Checks a texted code.
    pub(super) async fn verify_sms_2fa(
        &self,
        code: String,
        mut body: VerifyBody,
    ) -> Result<LoginState, Error> {
        let headers = self.code_headers(true).await?;
        body.security_code = Some(VerifyCode {
            code: digits(&code)?,
        });
        let check = self
            .client
            .post("https://gsa.apple.com/auth/verify/phone/securitycode")
            .headers(headers);
        let res = check.json(&body).send().await?;

        let status = res.status().as_u16();
        if let Some(e) = expired(status) {
            return Err(e);
        }
        if !(200..300).contains(&status) {
            let text = res.text().await.unwrap_or_default();
            if let Some(lock) = locked_in(status, &text) {
                return Err(lock);
            }
            let answer: CodeAnswer = serde_json::from_str(&text).unwrap_or_default();
            let said = answer
                .service_errors
                .first()
                .map_or_else(|| unexplained(status), ServiceError::said);
            return Err(Error::TwoFactor(said));
        }
        Ok(LoginState::NeedsLogin)
    }

    /// The headers of the code requests: the anisette data, the account's identity, and JSON or a plist.
    async fn code_headers(&self, json: bool) -> Result<HeaderMap, Error> {
        let spd = self.spd.as_ref().ok_or(Error::Parse)?;
        let text = |key| spd.get(key).and_then(Value::as_string).ok_or(Error::Parse);
        let identity = general_purpose::STANDARD.encode(format!(
            "{}:{}",
            text("adsid")?,
            text("GsIdmsToken")?
        ));
        let value = |v: &str| HeaderValue::from_str(v).map_err(|_| Error::Parse);

        let anisette = self.get_anisette().await?;
        let mut headers = anisette.header_map()?;
        let kind = HeaderValue::from_static(if json {
            "application/json"
        } else {
            "text/x-xml-plist"
        });
        headers.insert(CONTENT_TYPE, kind.clone());
        headers.insert(ACCEPT, kind);
        headers.insert(USER_AGENT, value(&anisette.user_agent)?);
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-us"));
        headers.insert(
            "X-Apple-Client-App-Name",
            HeaderValue::from_static(APP_NAME),
        );
        headers.append("X-Apple-Identity-Token", value(&identity)?);
        if let Ok(locale) = anisette.get_header("x-apple-locale") {
            headers.insert("Loc", value(&locale)?);
        }
        Ok(headers)
    }
}

/// A code Apple refused, in its own words, so another can be typed; a locked Apple ID ends the sign-in instead.
fn code_refused(e: Error) -> Error {
    match e {
        Error::AuthSrpWithMessage(ec, message) if ec != crate::ACCOUNT_LOCKED => {
            Error::TwoFactor(match message.is_empty() {
                true => Said::AppleCode(ec.to_string()),
                false => Said::Apple(message),
            })
        }
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_at_the_code_step_is_not_a_refused_code() {
        let wrong = code_refused(Error::AuthSrpWithMessage(
            -21669,
            "Incorrect verification code.".into(),
        ));
        assert!(matches!(wrong, Error::TwoFactor(Said::Apple(_))));
        let locked = code_refused(Error::AuthSrpWithMessage(
            -20209,
            "This Apple Account has been locked.".into(),
        ));
        assert!(locked.account_locked());
        // The same lock answered to a texted-code request ends the sign-in too
        let answer = r#"{"serviceErrors":[{"code":"-20209","title":"","message":"This Apple Account has been locked."}]}"#;
        assert!(locked_in(423, answer).is_some_and(|e| e.account_locked()));
        assert!(locked_in(200, answer).is_none());
        assert!(locked_in(400, &answer.replace("-20209", "-21669")).is_none());
        assert!(locked_in(400, "<html>").is_none());
    }

    fn body(id: u32) -> VerifyBody {
        VerifyBody::sms(id)
    }

    // Apple's 412 after sending the text (as in iloader issue 818, number made up)
    const OPEN: &str = r#"{"success":0,"trustedPhoneNumbers":[{"numberWithDialCode":"+1 (•••) •••-••00","nonFTEU":true,"obfuscatedNumber":"(•••) •••-••00","lastTwoDigits":"00","pushMode":"sms","id":3}],"phoneNumber":{"nonFTEU":false},"securityCode":{"length":6,"tooManyCodesSent":false,"tooManyCodesValidated":false,"securityCodeLocked":false,"securityCodeCooldown":false},"mode":"sms","type":"verification","authenticationType":"hsa2","trustedPhoneNumber":{"lastTwoDigits":"00","pushMode":"sms","id":3}}"#;

    #[test]
    fn sms_answers() {
        assert!(matches!(sms_answer(200, "", body(1)), SmsSent::Yes(_)));
        assert!(matches!(sms_answer(412, OPEN, body(3)), SmsSent::Yes(_)));
        match sms_answer(412, OPEN, body(1)) {
            SmsSent::No(_, phones) => assert_eq!(phones[0].id, 3),
            _ => panic!("a number Apple doesn't list must not count as sent"),
        }
        // Apple's open challenge is for another of the account's phones: the code is for that one
        let two = OPEN.replace(r#""id":3}],"#, r#""id":3},{"lastTwoDigits":"11","id":2}],"#);
        match sms_answer(412, &two, body(2)) {
            SmsSent::Yes(sent) => assert_eq!(sent.phone_number.id, 3),
            _ => panic!("an open challenge counts as sent"),
        }
        let locked = OPEN.replace(
            "\"securityCodeLocked\":false",
            "\"securityCodeLocked\":true",
        );
        assert!(matches!(sms_answer(412, &locked, body(3)), SmsSent::No(..)));
        let too_many = r#"{"serviceErrors":[{"code":"-22979","title":"Too many verification codes have been sent.","message":"Enter the last code you received or try again later."}]}"#;
        assert!(matches!(
            sms_answer(423, too_many, body(3)),
            SmsSent::UseLastCode(..)
        ));
        let cant = r#"{"serviceErrors":[{"code":"-28248","message":"Verification codes can't be sent to this phone number at this time."}]}"#;
        assert!(matches!(sms_answer(400, cant, body(3)), SmsSent::No(..)));
        assert!(matches!(
            sms_answer(503, "<html>", body(3)),
            SmsSent::No(..)
        ));
    }

    #[test]
    fn codes() {
        assert_eq!(digits(" 123 456\n").unwrap(), "123456");
        assert_eq!(digits("123-456").unwrap(), "123456");
        assert_eq!(digits("１２３ ４５６").unwrap(), "123456");
        assert!(digits("  ").is_err());
        assert!(expired(401).is_some() && expired(400).is_none());
    }
}
