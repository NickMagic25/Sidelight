//! The sign-in: the password step (SRP, as Apple's own sign-in does it), then the two-factor codes, with the sign-in
//! fix's ways round Apple turning this computer away (`docs/sign-in.md`): another route, or new anisette data.

use std::time::Duration;

use aes::cipher::BlockModeDecrypt;
use cbc::cipher::{KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, KeyInit, Mac};
use plist::{Dictionary, Value};
use reqwest::header::{CONNECTION, HeaderValue};
use sha2::{Digest, Sha256};
use srp::groups::G2048;

use super::check_error;
use super::new_identity;
use super::two_factor_auth::SmsSent;
use crate::auth::anisette_data::AnisetteData;
use crate::auth::{
    Account, LoginState, Said, TrustedPhoneNumber, TwoFactorAction, TwoFactorMethod,
    TwoFactorRequest, VerifyBody, tidied,
};
use crate::routes::{Route, Routes, SavedAccounts};
use crate::{
    AnisetteConfiguration, ENTERED_WRONG, Error, WRONG_DETAILS, asked_again, results, routes,
};

/// Apple's answers at the password step that mean stale anisette data: -22410 ("could not be completed"), -45061.
pub(super) const STALE_ANISETTE: [i64; 2] = [-22410, -45061];
/// "Possible environment mismatch": a machine identity refused for good (docs/apple-changes.md).
pub(super) const REFUSED_IDENTITY: i64 = -29004;

/// Searches for a new identity in one sign-in, at most.
const SEARCHES: u32 = 4;

struct Tries<'a> {
    accounts_saved: Option<SavedAccounts>,
    reset: bool,
    faults: u32,
    refused: u32,
    searches: u32,
    /// Told of each refusal
    searching: &'a dyn Fn(u32),
}

impl Tries<'_> {
    /// Saved accounts sign in with this route's identity.
    fn kept(&self, config: &AnisetteConfiguration, route: &Route) -> bool {
        let saved = self.accounts_saved.as_ref();
        saved.is_some_and(|saved| routes::in_use(config, route, saved))
    }
}

impl Account {
    /// A sign-in with the anisette data fetched `ahead`, else through the first route whose anisette server answers
    /// (after the one that failed ahead), its outcome added to the result log. `accounts_saved`: the accounts still signed
    /// in, if any, so a machine identity they sign in with isn't thrown away. `searching` is told how many new identities
    /// Apple has refused so far.
    pub async fn login(
        appleid: impl Fn() -> Result<(String, String), String>,
        code: impl Fn(TwoFactorRequest) -> Result<TwoFactorAction, String>,
        config: AnisetteConfiguration,
        ahead: Option<Result<AnisetteData, Route>>,
        accounts_saved: Option<SavedAccounts>,
        searching: impl Fn(u32),
    ) -> Result<Account, Error> {
        let anisette = match ahead {
            Some(Ok(data)) => data,
            Some(Err(failed)) => {
                AnisetteData::first_answering(&config, Some(&failed), None).await?
            }
            None => AnisetteData::first_answering(&config, None, None).await?,
        };
        let account =
            Self::login_with_anisette(appleid, code, anisette, accounts_saved, searching).await;
        let outcome = account
            .as_ref()
            .map_or_else(results::outcome, |_| "ok".into());
        results::record(config.configuration_path(), "sign-in", None, &outcome);
        account
    }

    /// A sign-in: `appleid` gives the address and password (again before each new try: an error ends
    /// it), `code` each two-factor code.
    pub async fn login_with_anisette(
        appleid: impl Fn() -> Result<(String, String), String>,
        code: impl Fn(TwoFactorRequest) -> Result<TwoFactorAction, String>,
        anisette: AnisetteData,
        accounts_saved: Option<SavedAccounts>,
        searching: impl Fn(u32),
    ) -> Result<Account, Error> {
        let details = || {
            let typed = appleid().map(|(email, password)| (tidied(&email), password));
            typed.map_err(|e| {
                Error::AuthSrpWithMessage(0, format!("Failed to get Apple ID credentials: {e}"))
            })
        };
        let (email, password) = details()?;
        let mut tries = Tries {
            accounts_saved,
            reset: false,
            faults: 0,
            refused: 0,
            searches: 0,
            searching: &searching,
        };
        let account = Account::new_with_anisette(anisette)?;
        let (mut account, mut state) = account
            .let_in(&email, &password, &details, &mut tries)
            .await?;

        // The account's numbers, fetched the first time a code is needed, so a text can be offered
        let mut phones: Vec<TrustedPhoneNumber> = Vec::new();
        // Shown with the next code prompt: why it's asked again. A refused or mistyped code keeps the sign-in going, so
        // it never has to start again (and wait for a new code)
        let mut notice: Option<Said> = None;
        let (mut accepted, mut refused) = (0, 0);
        loop {
            let waiting = matches!(
                state,
                LoginState::Needs2FAVerification | LoginState::NeedsSMS2FAVerification(_)
            );
            if waiting
                && phones.is_empty()
                && let Ok(found) = account.trusted_numbers().await
            {
                phones = found;
            }
            let ask = |method, notice: &mut Option<Said>| {
                code(TwoFactorRequest {
                    method,
                    trusted_phone_numbers: phones.clone(),
                    error: notice.take(),
                })
                .map_err(|e| Error::AuthSrpWithMessage(0, format!("Failed to get 2FA code: {e}")))
            };
            state = match state {
                LoginState::NeedsDevice2FA => match account.send_2fa_to_devices().await {
                    Ok(state) => state,
                    // A text may still get through
                    Err(e) => {
                        if let Ok(found) = account.trusted_numbers().await {
                            phones = found;
                        }
                        if phones.is_empty() {
                            return Err(e);
                        }
                        notice = Some(Said::of(&e).or_sms());
                        LoginState::Needs2FAVerification
                    }
                },
                LoginState::Needs2FAVerification => {
                    match ask(TwoFactorMethod::Device, &mut notice)? {
                        TwoFactorAction::SubmitCode(typed) => match account.verify_2fa(typed).await
                        {
                            Ok(state) => {
                                accepted += 1;
                                state
                            }
                            Err(e) => {
                                again(e, &mut refused, &mut notice)?;
                                LoginState::Needs2FAVerification
                            }
                        },
                        TwoFactorAction::SendSms(id) => {
                            account
                                .text_code(
                                    id,
                                    &mut phones,
                                    &mut notice,
                                    LoginState::Needs2FAVerification,
                                )
                                .await?
                        }
                    }
                }
                LoginState::NeedsSMS2FA => {
                    if phones.is_empty()
                        && let Ok(found) = account.trusted_numbers().await
                    {
                        phones = found;
                    }
                    let id = phones.first().map_or(1, |p| p.id);
                    let retry = LoginState::NeedsSMS2FAVerification(VerifyBody::sms(id));
                    account
                        .text_code(id, &mut phones, &mut notice, retry)
                        .await?
                }
                LoginState::NeedsSMS2FAVerification(body) => {
                    match ask(TwoFactorMethod::Sms, &mut notice)? {
                        TwoFactorAction::SubmitCode(typed) => {
                            match account.verify_sms_2fa(typed, body.clone()).await {
                                Ok(state) => {
                                    accepted += 1;
                                    state
                                }
                                Err(e) => {
                                    again(e, &mut refused, &mut notice)?;
                                    LoginState::NeedsSMS2FAVerification(body)
                                }
                            }
                        }
                        TwoFactorAction::SendSms(id) => {
                            let retry = LoginState::NeedsSMS2FAVerification(body);
                            account
                                .text_code(id, &mut phones, &mut notice, retry)
                                .await?
                        }
                    }
                }
                LoginState::NeedsLogin => {
                    let state = account.after_code(&email, &password).await?;
                    let asks_again =
                        !matches!(state, LoginState::LoggedIn | LoginState::NeedsExtraStep(_));
                    // Apple asking again after accepting codes means it doesn't recognise this computer: more codes
                    // won't change that, new anisette data may
                    if accepted >= 2 && asks_again {
                        if tries.reset {
                            return Err(Error::TwoFactor(Said::KeepsAsking));
                        }
                        tries.faults = 0;
                        accepted = 0;
                        details()?;
                        let why = "asked again after 2 codes";
                        account = account.fresh_anisette(why, &mut tries).await?;
                        notice = Some(Said::NewAnisette);
                        let state;
                        (account, state) = account
                            .let_in(&email, &password, &details, &mut tries)
                            .await
                            .map_err(right_before)?;
                        state
                    } else {
                        if asks_again {
                            notice = Some(Said::AskedAgain);
                        }
                        state
                    }
                }
                LoginState::LoggedIn => return Ok(account),
                LoginState::NeedsExtraStep(step) => {
                    return if account.get_pet().is_some() {
                        Ok(account)
                    } else {
                        Err(Error::ExtraStep(step))
                    };
                }
            };
        }
    }

    /// The password step before any code, through other routes and new machine identities while Apple turns this computer
    /// away, until `details` gives an error.
    async fn let_in(
        mut self,
        email: &str,
        password: &str,
        details: &impl Fn() -> Result<(String, String), Error>,
        tries: &mut Tries<'_>,
    ) -> Result<(Account, LoginState), Error> {
        loop {
            self = match self.login_email_pass(email, password).await {
                Err(e @ Error::SignInRefused(_))
                    if !matches!(tries.faults, 1 | 2) || !e.passing() =>
                {
                    self.next_route(e).await?
                }
                // Three tries here (the first step's failures counted), then one through the next route
                Err(e) if not_judged(&e) && tries.faults < 3 => {
                    tries.faults += 1;
                    match tries.faults {
                        1 => tokio::time::sleep(Duration::from_secs(1)).await,
                        2 => tokio::time::sleep(Duration::from_secs(3)).await,
                        _ => self = self.next_route(e).await?,
                    }
                    self
                }
                Err(Error::AuthSrpWithMessage(ec, em)) if STALE_ANISETTE.contains(&ec) => {
                    if tries.reset {
                        return Err(Error::StillRefused(ec, em));
                    }
                    details()?;
                    let why = results::outcome(&Error::AuthSrpWithMessage(ec, em));
                    self.fresh_anisette(&why, tries).await?
                }
                Err(Error::AuthSrpWithMessage(REFUSED_IDENTITY, em)) => {
                    details()?;
                    self.another_identity(em, details, tries).await?
                }
                state => return state.map(|state| (self, state)),
            };
            details()?;
        }
    }

    /// After -29004: the refused identity goes, unless saved accounts sign in with it, and new ones are tried until
    /// Apple accepts one (`new_identity`).
    async fn another_identity(
        &self,
        words: String,
        details: &impl Fn() -> Result<(String, String), Error>,
        tries: &mut Tries<'_>,
    ) -> Result<Account, Error> {
        let tried = self.anisette.lock().await.clone();
        // Not the saved accounts' own, whichever was refused: the new one would take its place
        let routes = Routes::load(tried.config.configuration_path());
        let open = routes.to_search(&tried.route, |route| tries.kept(&tried.config, route));
        if !tries.kept(&tried.config, &tried.route) {
            routes::forget(&tried.config, &tried.route);
        }
        tries.refused += 1;
        tries.searches += 1;
        (tries.searching)(tries.refused);
        let left = new_identity::MOST.saturating_sub(tries.refused);
        if open.is_empty() || left == 0 || tries.searches > SEARCHES {
            return Err(Error::StillRefused(REFUSED_IDENTITY, words));
        }
        let wanted = || details().map(drop);
        let found = new_identity::find(&tried.config, &open, left, wanted, || {
            tries.refused += 1;
            (tries.searching)(tries.refused);
        });
        Account::new_with_anisette(found.await?)
    }

    /// The password step again, which signs in once a code is accepted. The code belongs to this route's machine
    /// identity, so a refusal can't move on to another.
    async fn after_code(&mut self, email: &str, password: &str) -> Result<LoginState, Error> {
        let state = asked_again(async || self.login_email_pass(email, password).await).await;
        state.map_err(|e| match e {
            Error::SignInRefused(why) => Error::RefusedAfterCode(why),
            Error::GeneralHttpError { status, .. } => {
                Error::RefusedAfterCode(format!("HTTP {status}"))
            }
            Error::Reqwest(_) | Error::Plist(_) | Error::Parse => {
                Error::RefusedAfterCode(results::outcome(&e))
            }
            e => right_before(e),
        })
    }

    /// A new sign-in through the next route whose anisette server answers; without one, `why` ends it.
    async fn next_route(&self, why: Error) -> Result<Account, Error> {
        let tried = self.anisette.lock().await.clone();
        // Refused through one server, a Mac or a request is refused through them all
        let but = why.turned_away().then_some(&tried.route.identity);
        match AnisetteData::first_answering(&tried.config, Some(&tried.route), but).await {
            Ok(next) => Account::new_with_anisette(next),
            Err(_) => Err(why),
        }
    }

    /// The automatic Reset Anisette Data, for this route only and once a sign-in. The next route instead if that would end
    /// saved sign-ins or its server fails.
    async fn fresh_anisette(&self, why: &str, tries: &mut Tries<'_>) -> Result<Account, Error> {
        let tried = self.anisette.lock().await.clone();
        if tries.kept(&tried.config, &tried.route) {
            return self.next_route(Error::NotReset(why.into())).await;
        }
        tries.reset = true;
        routes::forget(&tried.config, &tried.route);
        results::record(
            tried.config.configuration_path(),
            "anisette reset",
            Some(&tried.route),
            why,
        );
        match AnisetteData::with_route(tried.config, tried.route).await {
            Ok(fresh) => Account::new_with_anisette(fresh),
            Err(e) => self.next_route(e).await,
        }
    }

    /// Asks Apple to text a code to phone `id`. If it doesn't, `retry` is asked for again with Apple's reason (and its
    /// list of numbers, if it gave one). Apple's lock on the Apple ID ends the sign-in.
    async fn text_code(
        &self,
        id: u32,
        phones: &mut Vec<TrustedPhoneNumber>,
        notice: &mut Option<Said>,
        retry: LoginState,
    ) -> Result<LoginState, Error> {
        let (why, state) = match self.send_sms_2fa_to_devices(id).await {
            Ok(SmsSent::Yes(body)) => return Ok(LoginState::NeedsSMS2FAVerification(body)),
            Ok(SmsSent::UseLastCode(body, why)) => (why, LoginState::NeedsSMS2FAVerification(body)),
            Ok(SmsSent::No(why, numbers)) => {
                if !numbers.is_empty() {
                    *phones = numbers;
                }
                (why, retry)
            }
            Err(e) if e.account_locked() => return Err(e),
            // The code box would lead nowhere
            Err(e @ (Error::Reqwest(_) | Error::Anisette(_))) if phones.is_empty() => {
                return Err(e);
            }
            Err(e) => (Said::of(&e), retry),
        };
        *notice = Some(why);
        Ok(state)
    }

    /// The password step, its outcome added to the result log.
    pub async fn login_email_pass(
        &mut self,
        username: &str,
        password: &str,
    ) -> Result<LoginState, Error> {
        let result = self.password_step(username, password).await;
        let outcome = match &result {
            Ok(LoginState::LoggedIn) => "signed in".into(),
            Ok(_) => "code needed".into(),
            Err(e) => results::outcome(e),
        };
        let anisette = self.anisette.lock().await;
        results::record(
            anisette.config.configuration_path(),
            "password step",
            Some(&anisette.route),
            &outcome,
        );
        result
    }

    /// SRP-6a over 2048 bits as Apple runs it: the address left out of the password's key, the password hashed first
    /// (`s2k`, or `s2k_fo`: the hash in hex), and Apple's proof checked before its account data is read.
    pub(super) async fn password_step(
        &mut self,
        username: &str,
        password: &str,
    ) -> Result<LoginState, Error> {
        let username = username.to_lowercase();
        let srp = srp::Client::<G2048, Sha256>::new_with_options(false);
        let a: [u8; 32] = rand::random();
        let anisette = self.get_anisette().await?;

        let headers = Self::gsa_headers(&anisette)?;
        let first = async |address: &str| {
            let init = Dictionary::from_iter([
                (
                    "A2k".to_string(),
                    Value::Data(srp.compute_public_ephemeral(&a)),
                ),
                ("cpd".into(), anisette.to_plist(true, false, false).into()),
                ("o".into(), "init".into()),
                (
                    "ps".into(),
                    Value::Array(vec!["s2k".into(), "s2k_fo".into()]),
                ),
                ("u".into(), address.into()),
            ]);
            let reply = self
                .send_gsa(headers.clone(), Self::gsa_body(init)?)
                .await?;
            check_error(&reply).map(|()| reply)
        };
        let mut reply = first(&username).await;
        // To a Mac it takes, Apple gives another answer when there's no address at all
        if entered_wrong(&reply) && entered_wrong(&first("").await) {
            reply = Err(Error::SignInRefused(ENTERED_WRONG.to_string()));
        }
        // Turned away here, it's this computer Apple refuses, not the account: another route may get through
        let reply = reply.map_err(|e| match e {
            Error::GeneralHttpError { status, .. } => {
                Error::SignInRefused(format!("HTTP {status}"))
            }
            Error::Parse | Error::Plist(_) => Error::SignInRefused("a web page".into()),
            e => e,
        })?;

        let data = |key| reply.get(key).and_then(Value::as_data).ok_or(Error::Parse);
        let (salt, b_pub) = (data("s")?, data("B")?);
        let rounds = reply
            .get("i")
            .and_then(Value::as_signed_integer)
            .and_then(|i| u32::try_from(i).ok());
        let rounds = rounds
            .filter(|i| (1..=1_000_000).contains(i))
            .ok_or(Error::Parse)?;
        let c = reply
            .get("c")
            .and_then(Value::as_string)
            .ok_or(Error::Parse)?;
        // Apple picks the scheme; "s2k_fo" takes the password's hash written in hex
        let hashed = Sha256::digest(password.as_bytes());
        let hashed = match reply.get("sp").and_then(Value::as_string) {
            Some("s2k_fo") => hex::encode(hashed).into_bytes(),
            _ => hashed.to_vec(),
        };
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2::<Hmac<Sha256>>(&hashed, salt, rounds, &mut key)?;
        let exchange = srp
            .process_reply(&a, username.as_bytes(), &key, salt, b_pub)
            .map_err(|_| Error::Parse)?;

        let mut headers = headers;
        headers.insert(CONNECTION, HeaderValue::from_static("close"));
        let complete = Dictionary::from_iter([
            ("M1".to_string(), Value::Data(exchange.proof().to_vec())),
            ("cpd".into(), anisette.to_plist(true, false, false).into()),
            ("c".into(), c.into()),
            ("o".into(), "complete".into()),
            ("u".into(), username.as_str().into()),
        ]);
        let reply = self.send_gsa(headers, Self::gsa_body(complete)?).await?;
        check_error(&reply)?;

        let data = |key| reply.get(key).and_then(Value::as_data).ok_or(Error::Parse);
        exchange
            .verify_server(data("M2")?)
            .map_err(|_| Error::Parse)?;
        let spd = decrypt_spd(exchange.key(), data("spd")?)?;
        let mut spd: Dictionary = plist::from_bytes(&spd).map_err(|_| Error::Parse)?;
        if !spd.contains_key("appleId") {
            spd.insert("appleId".into(), username.into());
        }
        self.spd = Some(spd);

        let status = reply
            .get("Status")
            .and_then(Value::as_dictionary)
            .ok_or(Error::Parse)?;
        Ok(match status.get("au").and_then(Value::as_string) {
            Some("trustedDeviceSecondaryAuth") => LoginState::NeedsDevice2FA,
            Some("secondaryAuth") => LoginState::NeedsSMS2FA,
            Some(other) => LoginState::NeedsExtraStep(other.into()),
            None if status.get("hsc").and_then(Value::as_signed_integer) == Some(409) => {
                LoginState::Needs2FAVerification
            }
            None => LoginState::LoggedIn,
        })
    }

    /// The account's PET (a short-lived token Apple gives with some extra steps), which lets the sign-in past them.
    pub fn get_pet(&self) -> Option<String> {
        let tokens = self.spd.as_ref()?.get("t")?.as_dictionary()?;
        let pet = tokens.get("com.apple.gs.idms.pet")?.as_dictionary()?;
        Some(pet.get("token")?.as_string()?.into())
    }

    /// The account holder's first and last names, empty where Apple gave none.
    pub fn get_name(&self) -> (String, String) {
        let text = |key| {
            self.spd
                .as_ref()
                .and_then(|spd| spd.get(key))
                .and_then(Value::as_string)
                .unwrap_or_default()
        };
        (text("fn").into(), text("ln").into())
    }
}

fn entered_wrong(reply: &Result<Dictionary, Error>) -> bool {
    reply.as_ref().is_err_and(Error::entered_wrong)
}

/// Apple's server failed before judging the password (behind a dropped connection it may have).
fn not_judged(e: &Error) -> bool {
    e.passing() && !matches!(e, Error::Reqwest(_))
}

/// A refused code or a dropped connection asks again, with why; anything else (an expired sign-in) ends the sign-in,
/// and so does the ninth refusal.
fn again(e: Error, refused: &mut u32, notice: &mut Option<Said>) -> Result<(), Error> {
    match e {
        Error::TwoFactor(_) | Error::Reqwest(_) | Error::Anisette(_) if *refused < 8 => {
            *refused += 1;
            *notice = Some(Said::of(&e));
            Ok(())
        }
        e => Err(e),
    }
}

/// The account data in Apple's last reply, sealed with AES-256-CBC under keys made from the exchange's shared secret.
fn decrypt_spd(secret: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    let key = |name: &str| {
        Hmac::<Sha256>::new_from_slice(secret)
            .unwrap()
            .chain_update(name)
            .finalize()
            .into_bytes()
    };
    let (key, iv) = (key("extra data key:"), key("extra data iv:"));
    let cipher = cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv[..16])
        .map_err(|_| Error::Parse)?;
    cipher
        .decrypt_padded_vec::<Pkcs7>(sealed)
        .map_err(|_| Error::Parse)
}

/// "Wrong email or password" once a code was accepted: they were right a moment ago, so it's the sign-in Apple refuses.
fn right_before(e: Error) -> Error {
    match e {
        Error::AuthSrpWithMessage(code, _) if WRONG_DETAILS.contains(&code) => {
            Error::RefusedAfterCode(code.to_string())
        }
        e => e,
    }
}
