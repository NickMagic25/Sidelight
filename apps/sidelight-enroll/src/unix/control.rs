//! The server's Apple IDs for its web page: one request and its answer, a line of JSON each, between the worker
//! and this process. A sign-in asks for its codes the same way and waits. The lines hold a password, codes and
//! addresses, so they go nowhere else: not to a log, a file or another program's words.
#![allow(clippy::result_large_err)] // the shared crates' own error type
use super::execute::servers;
use super::{Result, account};
use serde::Deserialize;
use serde_json::{Value, json};
use sidelight_core::auth::{
    Account, Said, TwoFactorAction, TwoFactorMethod, TwoFactorRequest, tidied,
};
use sidelight_core::developer::DeveloperSession;
use sidelight_core::developer::qh::certs::Cert;
use sidelight_core::routes::Route;
use sidelight_core::{AnisetteError, Error, Saved, asked_again};
use sidelight_store::{AccountStore, GsaAccount, NotPlaced, SignInCopy};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

type Run<T> = std::result::Result<T, Why>;

const LINE_LIMIT: u64 = 16 * 1024;
const TEXT_LIMIT: usize = 1024;

/// Why a request ended, or why a code is asked for again. Every one there is.
#[derive(Clone, Copy, serde::Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    // A code asked for again
    CodeRefused,
    CodeEmpty,
    CodeAskedAgain,
    NewIdentity,
    /// No more are sent; the last one still works.
    CodesLimited,
    CodesPaused,
    SmsFailed,
    SmsNumberRefused,
    PushFailed,
    CodeUnchecked,
    TryAgain,
    // Either
    AppleUnavailable,
    AnisetteUnavailable,
    // The end
    CredentialsRefused,
    AccountLocked,
    ExtraStepRequired,
    SignInExpired,
    SignInRequired,
    ComputerRefused,
    /// Apple refused the Anisette data, which the saved sign-ins use too.
    NotReset,
    /// Whatever the Apple ID: only a newer Sidelight gets through.
    VersionRefused,
    AccountUnknown,
    AppleRefused,
    DeveloperRefused,
    AccountNotFound,
    CertificateNotFound,
    /// Apple didn't say whether it was revoked.
    RevokeUnconfirmed,
    TeamUnavailable,
    TeamPinned,
    // A sign-in copied from the desktop app
    /// Still signed in here. Never replaced.
    AccountExists,
    /// Another account here would be signed out.
    IdentityInUse,
    /// Made through a server or Mac this version doesn't know.
    SignInUnsupported,
    AccountsDamaged,
    SaveFailed,
    NoSpace,
    NotConfigured,
    InvalidRequest,
    Cancelled,
    InternalError,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Ask {
    Accounts {},
    Login {
        email: String,
        password: String,
    },
    /// A sign-in the desktop app already has.
    Import(Box<SignInCopy>),
    Select {
        account_id: String,
    },
    Logout {
        account_id: String,
    },
    Teams {
        account_id: String,
    },
    Team {
        account_id: String,
        team_id: String,
    },
    Certificates {
        account_id: String,
    },
    AppIds {
        account_id: String,
    },
    /// Ends one certificate at Apple, and only the one named.
    Revoke {
        account_id: String,
        certificate_id: String,
        confirm: bool,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Reply {
    Code { code: String },
    Sms { phone_id: String },
}

/// The two ends of the conversation.
struct Talk<R, W> {
    input: RefCell<R>,
    output: RefCell<W>,
}

impl<R: BufRead, W: Write> Talk<R, W> {
    fn new(input: R, output: W) -> Self {
        Self {
            input: RefCell::new(input),
            output: RefCell::new(output),
        }
    }

    fn say(&self, line: &Value) -> Run<()> {
        let mut output = self.output.borrow_mut();
        let said = writeln!(output, "{line}").and_then(|()| output.flush());
        said.map_err(|_| Why::Cancelled)
    }

    /// The next line; nobody there any more is a cancellation. What is wrong with a line isn't told: it may quote it.
    fn hear<T: for<'a> Deserialize<'a>>(&self) -> Run<T> {
        let mut line = Vec::new();
        let mut input = self.input.borrow_mut();
        let read = input.by_ref().take(LINE_LIMIT).read_until(b'\n', &mut line);
        if read.map_err(|_| Why::Cancelled)? == 0 {
            return Err(Why::Cancelled);
        }
        serde_json::from_slice(&line).map_err(|_| Why::InvalidRequest)
    }
}

/// Asks the person for a code, or which number a text goes to.
struct Asker<'a, R, W> {
    talk: &'a Talk<R, W>,
    /// What the last answer was, as Apple's own words don't tell which step they are about.
    typed: Cell<bool>,
    /// Why the asking ended.
    ended: Cell<Option<Why>>,
}

impl<R: BufRead, W: Write> Asker<'_, R, W> {
    fn ask(&self, request: TwoFactorRequest) -> std::result::Result<TwoFactorAction, String> {
        self.answer(&request).map_err(|code| {
            self.ended.set(Some(code));
            String::new()
        })
    }

    fn answer(&self, request: &TwoFactorRequest) -> Run<TwoFactorAction> {
        let numbers = &request.trusted_phone_numbers;
        let phones: Vec<_> = numbers
            .iter()
            .map(|p| json!({"id": p.id.to_string(), "ending": p.last_two_digits}))
            .collect();
        let mut code = request.error.as_ref().map(|e| said(e, self.typed.get()));
        loop {
            let mut challenge = json!({
                "status": "challenge",
                "method": match request.method {
                    TwoFactorMethod::Device => "device",
                    TwoFactorMethod::Sms => "sms",
                },
                "phones": phones,
            });
            if let Some(code) = code {
                challenge["code"] = json!(code);
            }
            self.talk.say(&challenge)?;
            match self.talk.hear()? {
                Reply::Code { code } if code.len() <= TEXT_LIMIT => {
                    self.typed.set(true);
                    return Ok(TwoFactorAction::SubmitCode(code));
                }
                Reply::Code { .. } => return Err(Why::InvalidRequest),
                Reply::Sms { phone_id } => {
                    let phone = numbers.iter().find(|p| p.id.to_string() == phone_id);
                    if let Some(phone) = phone {
                        self.typed.set(false);
                        return Ok(TwoFactorAction::SendSms(phone.id));
                    }
                    code = Some(Why::SmsNumberRefused);
                }
            }
        }
    }
}

/// What the sign-in tells the person at its code step; `typed`: the step before was a code, not a text asked for.
fn said(said: &Said, typed: bool) -> Why {
    match said {
        Said::Apple(_) | Said::AppleCode(_) if typed => Why::CodeRefused,
        Said::Apple(_) | Said::AppleCode(_) | Said::TextNotSent(_) => Why::SmsFailed,
        Said::NotAccepted(_) => Why::CodeRefused,
        Said::TypeTheCode => Why::CodeEmpty,
        Said::NoMoreCodes => Why::CodesLimited,
        Said::CodesPaused => Why::CodesPaused,
        Said::CantTextNumber => Why::SmsNumberRefused,
        Said::NotSentToDevices(_) | Said::UseSms(_) => Why::PushFailed,
        Said::NoAnswer(_) => Why::CodeUnchecked,
        Said::KeepsAsking => Why::ComputerRefused,
        Said::NewAnisette => Why::NewIdentity,
        Said::AskedAgain => Why::CodeAskedAgain,
        Said::Unreachable | Said::ServiceFailed(_) => Why::AppleUnavailable,
        Said::NoAnisette | Said::AnisetteFailed => Why::AnisetteUnavailable,
        Said::EnteredWrong(_) => Why::CredentialsRefused,
        Said::Locked => Why::AccountLocked,
        Said::NotNow(_) | Said::Refused(..) => Why::AppleRefused,
        Said::ExtraStep(_) => Why::ExtraStepRequired,
        Said::FilesFailed(_) => Why::InternalError,
        Said::Other(_) => Why::TryAgain,
    }
}

/// Apple's answer that ended a request.
fn fault(error: &Error) -> Why {
    if error.account_locked() {
        return Why::AccountLocked;
    }
    if sidelight_core::sign_in_ended(&error.to_string()) {
        return Why::SignInRequired;
    }
    match error {
        Error::AuthSrpWithMessage(-22406 | -20101, _) => Why::CredentialsRefused,
        Error::AuthSrpWithMessage(-20970, _) => Why::AccountUnknown,
        Error::AuthSrpWithMessage(..) => Why::AppleRefused,
        Error::ExtraStep(_) => Why::ExtraStepRequired,
        Error::SignInExpired => Why::SignInExpired,
        refused if refused.turned_away() => Why::VersionRefused,
        Error::NotReset(_) => Why::NotReset,
        Error::SignInRefused(_) | Error::StillRefused(..) => Why::ComputerRefused,
        Error::RefusedAfterCode(_) => Why::AppleRefused,
        Error::TwoFactor(why) => said(why, true),
        Error::Anisette(AnisetteError::IOError(e)) | Error::Io(e)
            if e.kind() == std::io::ErrorKind::StorageFull =>
        {
            Why::NoSpace
        }
        Error::Anisette(_) => match Said::of(error) {
            Said::Other(_) => Why::AnisetteUnavailable,
            why => said(&why, true),
        },
        Error::DeveloperApi {
            http_code: Some(500..),
            ..
        }
        | Error::GeneralHttpError { .. }
        | Error::DeveloperSessionRequestFailed
        | Error::Reqwest(_)
        | Error::Plist(_)
        | Error::Parse
        | Error::SerdeJson(_)
        | Error::AesGcm(_) => Why::AppleUnavailable,
        Error::DeveloperApi { .. } => Why::DeveloperRefused,
        _ => Why::InternalError,
    }
}

fn unsaved(error: Error) -> Why {
    match error {
        Error::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => Why::NoSpace,
        _ => Why::SaveFailed,
    }
}

/// An ID and a name.
type Named = (String, String);

/// Apple as a request uses it, so the tests can stand in for it.
trait Apple {
    /// The password step and the codes: the signed-in account, its teams and its route. Nothing is saved.
    async fn sign_in(
        &self,
        email: String,
        password: String,
        ask: impl Fn(TwoFactorRequest) -> std::result::Result<TwoFactorAction, String>,
    ) -> Run<(GsaAccount, Vec<String>, Route)>;
    /// The teams Apple gives for the sign-in saved for `email` in `folder`, whatever this server has.
    async fn proven(&self, folder: &Path, email: &str) -> Run<Vec<String>>;
    async fn teams(&self, account: &GsaAccount) -> Run<Vec<Named>>;
    async fn certificates(&self, account: &GsaAccount) -> Run<Vec<Value>>;
    async fn app_ids(&self, account: &GsaAccount) -> Run<Vec<Value>>;
    async fn revoke(&self, account: &GsaAccount, certificate_id: &str) -> Run<()>;
}

struct Live(PathBuf);

impl Live {
    async fn session(&self, account: &GsaAccount) -> Run<DeveloperSession> {
        let session = account::session(&self.0, account.email()).await;
        session.map_err(|e| fault(&e))
    }
}

impl Apple for Live {
    async fn sign_in(
        &self,
        email: String,
        password: String,
        ask: impl Fn(TwoFactorRequest) -> std::result::Result<TwoFactorAction, String>,
    ) -> Run<(GsaAccount, Vec<String>, Route)> {
        let signed_in = Account::login(
            || Ok((email.clone(), password.clone())),
            ask,
            account::anisette(&self.0),
            None,
            AccountStore::accounts_saved(&account::file(&self.0)),
            // The page says from the start that it can take a minute.
            |_| (),
        )
        .await
        .map_err(|e| fault(&e))?;
        let first_name = signed_in.get_name().0;
        let session = DeveloperSession::using_account(signed_in).await;
        let session = session.map_err(|e| fault(&e))?;
        let teams = asked_again(async || session.qh_list_teams().await).await;
        let teams = teams.map_err(|e| fault(&e))?.teams;
        let account = GsaAccount::new(
            email,
            first_name,
            session.adsid().clone(),
            session.xcode_gs_token().clone(),
            String::new(),
        );
        let teams = teams.into_iter().map(|team| team.team_id).collect();
        Ok((account, teams, session.route().await))
    }

    async fn proven(&self, folder: &Path, email: &str) -> Run<Vec<String>> {
        let session = account::session(folder, email).await;
        let session = session.map_err(|e| fault(&e))?;
        let teams = asked_again(async || session.qh_list_teams().await).await;
        let teams = teams.map_err(|e| fault(&e))?.teams;
        Ok(teams.into_iter().map(|team| team.team_id).collect())
    }

    async fn teams(&self, account: &GsaAccount) -> Run<Vec<Named>> {
        let teams = self.session(account).await?.qh_list_teams().await;
        let teams = teams.map_err(|e| fault(&e))?.teams;
        Ok(teams.into_iter().map(|t| (t.team_id, t.name)).collect())
    }

    async fn certificates(&self, account: &GsaAccount) -> Run<Vec<Value>> {
        let session = self.session(account).await?;
        let listed = session.qh_list_certs(account.team_id()).await;
        let listed = listed.map_err(|e| fault(&e))?.certificates;
        let shown = listed.iter().map(|cert| {
            json!({
                "id": cert.certificate_id,
                "name": cert.name,
                "machine": cert.machine_name.as_deref().unwrap_or_default(),
                "expiresAt": cert.expiration_date.to_xml_format(),
                "server": servers(cert),
            })
        });
        Ok(shown.collect())
    }

    async fn app_ids(&self, account: &GsaAccount) -> Run<Vec<Value>> {
        let session = self.session(account).await?;
        let listed = session.qh_list_app_ids(account.team_id()).await;
        let listed = listed.map_err(|e| fault(&e))?.app_ids;
        let shown = listed
            .iter()
            .map(|id| json!({"id": id.app_id_id, "name": id.name, "bundleId": id.identifier}));
        Ok(shown.collect())
    }

    async fn revoke(&self, account: &GsaAccount, certificate_id: &str) -> Run<()> {
        let session = self.session(account).await?;
        let listed = session.qh_list_certs(account.team_id()).await;
        let listed = listed.map_err(|e| fault(&e))?.certificates;
        let serial = serial_of(&listed, certificate_id)?;
        let revoked = session.qh_revoke_cert(account.team_id(), serial).await;
        revoked.map_err(|e| revoke_fault(&e))?;
        Ok(())
    }
}

/// Apple revokes by serial number, so the certificate chosen must still be the one listed under its ID.
fn serial_of<'a>(listed: &'a [Cert], id: &str) -> Run<&'a str> {
    let mut found = listed.iter().filter(|cert| cert.certificate_id == id);
    match (found.next(), found.next()) {
        (Some(cert), None) if !cert.serial_number.is_empty() => Ok(&cert.serial_number),
        _ => Err(Why::CertificateNotFound),
    }
}

/// Without a clear answer the certificate may be gone.
fn revoke_fault(error: &Error) -> Why {
    match fault(error) {
        Why::AppleUnavailable | Why::InternalError => Why::RevokeUnconfirmed,
        refused => refused,
    }
}

/// The team a new sign-in signs for: the server's fixed one, else the one chosen before, else Apple's first (none for
/// an account without any).
fn team_for(teams: &[String], pin: Option<&str>, before: Option<&str>) -> Run<String> {
    let has = |team: &&str| teams.iter().any(|t| t == team);
    if let Some(pin) = pin {
        return Some(pin).filter(has).map(Into::into).ok_or(Why::TeamPinned);
    }
    let team = before.filter(has).map(str::to_owned);
    Ok(team.or(teams.first().cloned()).unwrap_or_default())
}

/// Where a copied sign-in is tried before it's kept. It holds the sign-in, so one left by a stopped server goes too.
const TRIAL: &str = ".sign-in-";

/// The server sweeps them too, when it stops a request halfway (sidelight-server's `accounts.rs`).
fn clear_trials(folder: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(TRIAL) && entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn trial_folder(folder: &Path) -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    clear_trials(folder)?;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .prefix(TRIAL)
        .tempdir_in(folder)
}

struct Desk<'a, A> {
    apple: A,
    folder: &'a Path,
    /// The team the server's settings fix.
    pin: Option<String>,
}

impl<A: Apple> Desk<'_, A> {
    fn file(&self) -> PathBuf {
        account::file(self.folder)
    }

    fn store(&self) -> Run<AccountStore> {
        AccountStore::load_sync(&Some(self.file())).map_err(|e| {
            match sidelight_store::damaged(&e) {
                true => Why::AccountsDamaged,
                false => Why::InternalError,
            }
        })
    }

    fn account(&self, id: &str) -> Run<GsaAccount> {
        let account = self.store()?.get_account(id).cloned();
        account.ok_or(Why::AccountNotFound)
    }

    /// An account that has a team to list things of.
    fn with_team(&self, id: &str) -> Run<GsaAccount> {
        let account = self.account(id)?;
        match account.team_id().is_empty() {
            true => Err(Why::TeamUnavailable),
            false => Ok(account),
        }
    }

    fn pinned_to_another(&self, team: &str) -> bool {
        self.pin.as_deref().is_some_and(|pin| pin != team)
    }

    fn change(
        &self,
        edit: impl FnOnce(&mut AccountStore) -> std::result::Result<(), Error>,
    ) -> Run<()> {
        AccountStore::change(&self.file(), edit).map_err(unsaved)
    }

    fn accounts(&self) -> Run<Value> {
        let store = self.store()?;
        let selected = store.selected_account().map(GsaAccount::email);
        let mut accounts: Vec<_> = store.accounts().values().collect();
        accounts.sort_by_key(|account| account.email());
        let shown: Vec<_> = accounts
            .iter()
            .map(|account| {
                json!({
                    "id": account.email(),
                    "email": account.email(),
                    "teamId": account.team_id(),
                    "selected": selected == Some(account.email()),
                    "expired": store.sign_in_ended(account.email()),
                })
            })
            .collect();
        Ok(json!({"status": "ok", "accounts": shown}))
    }

    fn make_folder(&self) -> Run<()> {
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
            .create(self.folder)
            .map_err(|e| unsaved(e.into()))
    }

    /// Saves a sign-in copied from the desktop app, once Apple has answered for it. Nothing here changes before that, and
    /// no sign-in that still works is replaced.
    async fn import(&self, copy: &SignInCopy) -> Run<()> {
        if !copy.valid() {
            return Err(Why::InvalidRequest);
        }
        if !copy.supported() {
            return Err(Why::SignInUnsupported);
        }
        self.make_folder()?;
        self.room_for(copy)?;
        let trial = trial_folder(self.folder).map_err(|e| unsaved(e.into()))?;
        let place = |folder: &Path, team| copy.place(folder, team).map_err(unsaved);
        place(trial.path(), copy.team_id.clone())?;
        let teams = self.apple.proven(trial.path(), &copy.email).await?;
        // Looked at again: someone may have signed in from a terminal while Apple was asked.
        let before = self.room_for(copy)?;
        let chosen = before.as_ref().unwrap_or(&copy.team_id);
        let team = team_for(&teams, self.pin.as_deref(), Some(chosen))?;
        place(self.folder, team)
    }

    /// Whether `copy` can be saved without ending a sign-in that works, and the team of the ended one it would replace.
    fn room_for(&self, copy: &SignInCopy) -> Run<Option<String>> {
        let store = self.store()?;
        let mut accounts = store.accounts().values();
        let before = accounts.find(|a| a.email().eq_ignore_ascii_case(&copy.email));
        if before.is_some_and(|account| !store.sign_in_ended(account.email())) {
            return Err(Why::AccountExists);
        }
        copy.fits(self.folder, &store).map_err(|why| match why {
            NotPlaced::IdentityInUse => Why::IdentityInUse,
            NotPlaced::Io(_) => Why::InternalError,
        })?;
        Ok(before.map(|account| account.team_id().clone()))
    }

    async fn login<R: BufRead, W: Write>(
        &self,
        talk: &Talk<R, W>,
        email: &str,
        password: String,
    ) -> Run<()> {
        let email = email.trim();
        let text_ok = |text: &str| !text.is_empty() && text.len() <= TEXT_LIMIT;
        if !text_ok(email) || email.chars().any(char::is_control) || !text_ok(&password) {
            return Err(Why::InvalidRequest);
        }
        let email = &tidied(email);
        if email.is_empty() {
            return Err(Why::InvalidRequest);
        }
        // A sign-in that couldn't be saved is found before Apple is asked. A damaged file is kept aside.
        self.make_folder()?;
        let store = match AccountStore::load_or_set_aside(&self.file()).map_err(unsaved)? {
            Saved::Good(store) => store,
            Saved::Missing => AccountStore::default(),
            Saved::Damaged(kept) => {
                kept.map_err(|_| Why::SaveFailed)?;
                AccountStore::default()
            }
        };
        // Apple doesn't tell capitals apart, so one account isn't saved twice.
        let mut accounts = store.accounts().values();
        let before = accounts.find(|a| a.email().eq_ignore_ascii_case(email));
        let email = before.map_or(email, |account| account.email());

        let asker = Asker {
            talk,
            typed: Cell::new(false),
            ended: Cell::new(None),
        };
        let signed_in = self
            .apple
            .sign_in(email.into(), password, |request| asker.ask(request))
            .await;
        let (account, teams, route) =
            signed_in.map_err(|code| asker.ended.get().unwrap_or(code))?;
        let chosen = before.map(|account| account.team_id().as_str());
        let team = team_for(&teams, self.pin.as_deref(), chosen)?;
        let account = GsaAccount::new(
            account.email().clone(),
            account.first_name().clone(),
            account.adsid().clone(),
            account.xcode_gs_token().clone(),
            team,
        );
        AccountStore::save_sign_in(&self.file(), account, &route).map_err(unsaved)
    }

    async fn teams(&self, id: &str) -> Run<Value> {
        let account = self.account(id)?;
        let teams = self.apple.teams(&account).await?;
        let shown: Vec<_> = teams
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name, "selected": id == account.team_id()}))
            .collect();
        Ok(json!({"status": "ok", "teams": shown}))
    }

    async fn serve<R: BufRead, W: Write>(&self, talk: &Talk<R, W>) -> Run<Value> {
        match talk.hear()? {
            Ask::Accounts {} => (),
            Ask::Login { email, password } => self.login(talk, &email, password).await?,
            Ask::Import(copy) => self.import(&copy).await?,
            Ask::Select { account_id } => {
                if self.pinned_to_another(self.account(&account_id)?.team_id()) {
                    return Err(Why::TeamPinned);
                }
                self.change(|store| store.account_select_sync(&account_id))?;
            }
            Ask::Logout { account_id } => {
                self.account(&account_id)?;
                self.change(|store| store.accounts_remove_sync(&account_id))?;
            }
            Ask::Teams { account_id } => return self.teams(&account_id).await,
            Ask::Team {
                account_id,
                team_id,
            } => {
                let account = self.account(&account_id)?;
                if self.pinned_to_another(&team_id) {
                    return Err(Why::TeamPinned);
                }
                let teams = self.apple.teams(&account).await?;
                if !teams.iter().any(|(id, _)| *id == team_id) {
                    return Err(Why::TeamUnavailable);
                }
                self.change(|store| store.update_account_team_sync(&account_id, team_id))?;
            }
            Ask::Certificates { account_id } => {
                let account = self.with_team(&account_id)?;
                let listed = self.apple.certificates(&account).await?;
                return Ok(json!({"status": "ok", "certificates": listed}));
            }
            Ask::AppIds { account_id } => {
                let account = self.with_team(&account_id)?;
                let listed = self.apple.app_ids(&account).await?;
                return Ok(json!({"status": "ok", "appIds": listed}));
            }
            Ask::Revoke {
                account_id,
                certificate_id,
                confirm,
            } => {
                if !confirm || certificate_id.is_empty() {
                    return Err(Why::InvalidRequest);
                }
                let account = self.with_team(&account_id)?;
                if self.pinned_to_another(account.team_id()) {
                    return Err(Why::TeamPinned);
                }
                self.apple.revoke(&account, &certificate_id).await?;
                return Ok(json!({"status": "ok"}));
            }
        }
        self.accounts()
    }
}

fn answer(result: Run<Value>) -> Value {
    result.unwrap_or_else(|code| json!({"status": "error", "code": code}))
}

/// Answers one request from the worker. An error here means no answer was given.
pub async fn run(output: impl Write) -> Result<()> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err("control takes its request from the worker, not a terminal");
    }
    let get = |name: &str| std::env::var(name).ok();
    let talk = Talk::new(input.lock(), output);
    let result = match account::folder(get) {
        Some(folder) => {
            // The server runs one of these at a time beside a sign-in's, which has none.
            let _ = clear_trials(&folder);
            let desk = Desk {
                apple: Live(folder.clone()),
                folder: &folder,
                pin: get("SIDELIGHT_TEAM_ID").filter(|team| !team.is_empty()),
            };
            desk.serve(&talk).await
        }
        None => Err(Why::NotConfigured),
    };
    let said = talk.say(&answer(result));
    said.map_err(|_| "nobody took the answer")
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::account::tests::saved;
    use super::*;
    use sidelight_core::auth::TrustedPhoneNumber;
    use sidelight_core::routes::Identity;

    const A: &str = "a@example.com";
    const B: &str = "b@example.com";
    const ONE: &str = "TEAM000001";
    const TWO: &str = "TEAM000002";
    const PASSWORD: &str = "made-up-password";
    const SERVER: &str = include_str!("../../../sidelight-server/src/control/accounts.rs");
    const PAGE: &str = include_str!("../../../sidelight-web/public/account.js");

    /// Apple as told: the prompts it makes, and what it says in the end.
    struct Fake {
        prompts: Vec<(TwoFactorMethod, Option<Said>)>,
        end: Option<Why>,
        teams: Vec<&'static str>,
        /// Signs in from a terminal, in this folder, while Apple is asked about a copy.
        meanwhile: Option<PathBuf>,
        /// Everything it was given.
        given: RefCell<Vec<String>>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                prompts: Vec::new(),
                end: None,
                teams: vec![ONE, TWO],
                meanwhile: None,
                given: RefCell::default(),
            }
        }
    }

    impl Apple for &Fake {
        async fn sign_in(
            &self,
            email: String,
            password: String,
            ask: impl Fn(TwoFactorRequest) -> std::result::Result<TwoFactorAction, String>,
        ) -> Run<(GsaAccount, Vec<String>, Route)> {
            self.given.borrow_mut().push(format!("{email} {password}"));
            for (method, error) in &self.prompts {
                let phone = TrustedPhoneNumber {
                    last_two_digits: "42".into(),
                    number_with_dial_code: "+1 (•••) •••-••42".into(),
                    id: 3,
                    ..Default::default()
                };
                let action = ask(TwoFactorRequest {
                    method: method.clone(),
                    trusted_phone_numbers: vec![phone],
                    error: error.clone(),
                });
                let action = action.map_err(|_| Why::AppleRefused)?;
                self.given.borrow_mut().push(format!("{action:?}"));
            }
            if let Some(code) = self.end {
                return Err(code);
            }
            let identity = Identity {
                client_info: "made up".into(),
                user_agent: "made up".into(),
            };
            let route = Route {
                server: "https://ani.example.com".into(),
                identity,
            };
            let teams = self.teams.iter().map(|t| t.to_string()).collect();
            Ok((saved(&email, ""), teams, route))
        }
        async fn proven(&self, folder: &Path, email: &str) -> Run<Vec<String>> {
            // As the live one finds it: the account with its own route and machine identity.
            let copy = SignInCopy::of(folder, email).expect("a whole sign-in to try");
            self.given
                .borrow_mut()
                .push(format!("proven {}", copy.email));
            if let Some(folder) = &self.meanwhile {
                copy.place(folder, TWO.into()).unwrap();
            }
            if let Some(code) = self.end {
                return Err(code);
            }
            Ok(self.teams.iter().map(|t| t.to_string()).collect())
        }
        async fn teams(&self, _: &GsaAccount) -> Run<Vec<Named>> {
            let named = |t: &&str| (t.to_string(), format!("{t} name"));
            Ok(self.teams.iter().map(named).collect())
        }
        async fn certificates(&self, account: &GsaAccount) -> Run<Vec<Value>> {
            Ok(vec![json!(account.team_id())])
        }
        async fn app_ids(&self, account: &GsaAccount) -> Run<Vec<Value>> {
            Ok(vec![json!(account.team_id())])
        }
        async fn revoke(&self, account: &GsaAccount, certificate_id: &str) -> Run<()> {
            let asked = format!("revoke {} {certificate_id}", account.team_id());
            self.given.borrow_mut().push(asked);
            self.end.map_or(Ok(()), Err)
        }
    }

    /// Every line said for these lines heard.
    async fn talk(folder: &Path, apple: &Fake, pin: Option<&str>, lines: &[Value]) -> Vec<Value> {
        let heard: String = lines.iter().map(|line| format!("{line}\n")).collect();
        raw(folder, apple, pin, heard.as_bytes()).await
    }

    async fn raw(folder: &Path, apple: &Fake, pin: Option<&str>, heard: &[u8]) -> Vec<Value> {
        let desk = Desk {
            apple,
            folder,
            pin: pin.map(Into::into),
        };
        let talk = Talk::new(heard, Vec::new());
        let last = answer(desk.serve(&talk).await);
        talk.say(&last).unwrap();
        let said = String::from_utf8(talk.output.into_inner()).unwrap();
        assert!(!said.contains(PASSWORD));
        let lines = said.lines().map(|line| serde_json::from_str(line).unwrap());
        lines.collect()
    }

    fn login(email: &str) -> Value {
        json!({"action": "login", "email": email, "password": PASSWORD})
    }

    fn shown(id: &str, team: &str, selected: bool) -> Value {
        json!({"id": id, "email": id, "teamId": team, "selected": selected, "expired": false})
    }

    fn ok(accounts: &[Value]) -> Value {
        json!({"status": "ok", "accounts": accounts})
    }

    fn error(code: &str) -> Value {
        json!({"status": "error", "code": code})
    }

    #[tokio::test]
    async fn only_the_named_certificate_goes_and_only_when_confirmed() {
        let dir = scratch().unwrap();
        let mut apple = Fake::default();
        talk(dir.path(), &apple, None, &[login(A)]).await;
        apple.given.borrow_mut().clear();
        let revoke =
            json!({"action": "revoke", "accountId": A, "certificateId": "C1", "confirm": true});
        for (key, value) in [
            ("confirm", json!(false)),
            ("confirm", Value::Null),
            ("certificateId", json!("")),
            ("certificateId", json!(["C1"])),
        ] {
            let mut wrong = revoke.clone();
            wrong[key] = value;
            assert_eq!(
                talk(dir.path(), &apple, None, &[wrong]).await,
                [error("invalid_request")]
            );
        }
        let mut unsaid = revoke.clone();
        unsaid.as_object_mut().unwrap().remove("confirm");
        assert_eq!(
            talk(dir.path(), &apple, None, &[unsaid]).await,
            [error("invalid_request")]
        );
        let pinned = talk(dir.path(), &apple, Some(TWO), std::slice::from_ref(&revoke)).await;
        assert_eq!(pinned, [error("team_pinned")]);
        assert!(apple.given.borrow().is_empty(), "Apple was asked");

        let done = talk(dir.path(), &apple, None, std::slice::from_ref(&revoke)).await;
        assert_eq!(done, [json!({"status": "ok"})]);
        assert_eq!(*apple.given.borrow(), [format!("revoke {ONE} C1")]);
        apple.end = Some(Why::RevokeUnconfirmed);
        let lost = talk(dir.path(), &apple, None, &[revoke]).await;
        assert_eq!(lost, [error("revoke_unconfirmed")]);
    }

    #[test]
    fn apple_failing_while_setting_up_is_apple_unavailable() {
        let busy = sidelight_core::AnisetteError::AppleFailed("HTTP 503".into());
        assert_eq!(fault(&Error::Anisette(busy)), Why::AppleUnavailable);
    }

    #[test]
    fn a_certificate_is_revoked_by_the_serial_number_listed_for_it() {
        let cert = |id: &str, serial: &str| Cert {
            name: "Apple Development".into(),
            certificate_id: id.into(),
            serial_number: serial.into(),
            status: "Issued".into(),
            status_code: 1.into(),
            expiration_date: plist::Date::from_xml_format("2999-01-01T00:00:00Z").unwrap(),
            certificate_platform: None,
            cert_type: None,
            cert_content: None,
            machine_id: None,
            machine_name: None,
        };
        let listed = [
            cert("C1", "S1"),
            cert("C2", "S2"),
            cert("C3", ""),
            cert("C4", "S4"),
            cert("C4", "S5"),
        ];
        assert_eq!(serial_of(&listed, "C2"), Ok("S2"));
        for unclear in ["S2", "C3", "C4", "C5"] {
            assert_eq!(serial_of(&listed, unclear), Err(Why::CertificateNotFound));
        }
        let lost = Error::DeveloperSessionRequestFailed;
        assert_eq!(revoke_fault(&lost), Why::RevokeUnconfirmed);
        let said_no = Error::DeveloperApi {
            url: String::new(),
            result_code: 9120,
            http_code: Some(200),
            message: String::new(),
        };
        assert_eq!(revoke_fault(&said_no), Why::DeveloperRefused);
    }

    #[tokio::test]
    async fn accounts_are_added_chosen_and_forgotten() {
        let dir = scratch().unwrap();
        let folder = dir.path().join("config/Sidelight");
        let apple = Fake::default();
        let one = async |line: Value| talk(&folder, &apple, None, &[line]).await.remove(0);
        let list = json!({"action": "accounts"});
        assert_eq!(one(list.clone()).await, ok(&[]));
        assert!(!folder.exists(), "only looked");
        assert_eq!(one(login(B)).await, ok(&[shown(B, ONE, true)]));
        let both = [shown(A, ONE, true), shown(B, ONE, false)];
        assert_eq!(one(login(A)).await, ok(&both));
        let select = json!({"action": "select", "accountId": B});
        let chosen = ok(&[shown(A, ONE, false), shown(B, ONE, true)]);
        assert_eq!(one(select).await, chosen);
        // Signed in again, in capitals: neither a second account nor another choice.
        assert_eq!(one(login("A@Example.com")).await, chosen);
        for action in ["select", "logout", "teams", "certificates", "appIds"] {
            let unknown = json!({"action": action, "accountId": "c@example.com"});
            assert_eq!(one(unknown).await, error("account_not_found"));
        }
        let logout = json!({"action": "logout", "accountId": B});
        assert_eq!(one(logout).await, ok(&[shown(A, ONE, false)]));
        assert_eq!(one(list).await, ok(&[shown(A, ONE, false)]));

        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&account::file(&folder)), 0o600);
        for file in std::fs::read_dir(&folder).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains(PASSWORD));
        }
    }

    /// A sign-in as the desktop app sends it, its machine identity different for each `mark`.
    fn copied(email: &str, team: &str, mark: u8) -> Value {
        let mut identity = plist::Dictionary::new();
        let data = |bytes: &[u8]| plist::Value::Data(bytes.to_vec());
        identity.insert("keychain_identifier".into(), data(&[mark; 16]));
        identity.insert("adi_pb".into(), data(b"made up"));
        let mut text = Vec::new();
        plist::to_writer_xml(&mut text, &identity).unwrap();
        let known = sidelight_core::routes::Routes::default();
        json!({
            "action": "import", "email": email, "firstName": "Name", "adsid": "made-up-id", "token": SESSION,
            "teamId": team, "server": known.servers[1], "clientInfo": known.identities[0].client_info,
            "userAgent": known.identities[0].user_agent,
            "anisette": sidelight_core::routes::whole_identity(&text).unwrap(),
        })
    }
    const SESSION: &str = "made-up-session";

    #[tokio::test]
    async fn a_copied_sign_in_is_kept_only_once_apple_answers_for_it() {
        let dir = scratch().unwrap();
        let folder = dir.path().join("config/Sidelight");
        let one = async |apple: &Fake, pin: Option<&str>, line: Value| {
            let said = talk(&folder, apple, pin, &[line]).await;
            assert!(!format!("{said:?}").contains(SESSION));
            said.into_iter().next().unwrap()
        };
        let mut apple = Fake {
            end: Some(Why::SignInRequired),
            ..Fake::default()
        };
        let refused = one(&apple, None, copied(A, TWO, 1)).await;
        assert_eq!(refused, error("sign_in_required"));
        let pinned = Fake::default();
        let other = one(&pinned, Some("TEAM000003"), copied(A, TWO, 1)).await;
        assert_eq!(other, error("team_pinned"));
        let left = || std::fs::read_dir(&folder).unwrap().count();
        assert_eq!(left(), 0, "nothing stays of a refused one");

        // One left by a server that stopped halfway
        std::fs::create_dir(folder.join(format!("{TRIAL}old"))).unwrap();
        apple.end = None;
        let saved = one(&apple, None, copied(A, TWO, 1)).await;
        assert_eq!(saved, ok(&[shown(A, TWO, true)]));
        let trials = std::fs::read_dir(&folder).unwrap();
        let trials = trials.filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(TRIAL)
        });
        assert_eq!(trials.count(), 0);
        assert!(SignInCopy::of(&folder, A).is_ok());

        // Still signed in: left alone, and Apple isn't asked.
        apple.given.borrow_mut().clear();
        let again = one(&apple, None, copied("A@Example.com", ONE, 2)).await;
        assert_eq!(again, error("account_exists"));
        // Another account whose identity would take the first one's place
        let clash = one(&apple, None, copied(B, ONE, 2)).await;
        assert_eq!(clash, error("identity_in_use"));
        assert!(apple.given.borrow().is_empty());
        let beside = one(&apple, None, copied(B, ONE, 1)).await;
        assert_eq!(beside, ok(&[shown(A, TWO, false), shown(B, ONE, true)]));

        // Ended by Apple: a new copy takes its place, and its team is still the one chosen here.
        one(&apple, None, json!({"action": "logout", "accountId": B})).await;
        one(&apple, None, json!({"action": "select", "accountId": A})).await;
        let end = |store: &mut AccountStore| store.set_sign_in_ended_sync(A, true).map(drop);
        AccountStore::change(&account::file(&folder), end).unwrap();
        let renewed = one(&apple, None, copied(A, ONE, 3)).await;
        assert_eq!(renewed, ok(&[shown(A, TWO, true)]));
    }

    #[tokio::test]
    async fn a_sign_in_made_meanwhile_isnt_replaced() {
        let dir = scratch().unwrap();
        let apple = Fake {
            meanwhile: Some(dir.path().into()),
            ..Fake::default()
        };
        let said = talk(dir.path(), &apple, None, &[copied(A, ONE, 1)]).await;
        assert_eq!(said, [error("account_exists")]);
        let list = json!({"action": "accounts"});
        let kept = talk(dir.path(), &apple, None, &[list]).await;
        assert_eq!(kept, [ok(&[shown(A, TWO, true)])]);
    }

    #[tokio::test]
    async fn a_copied_sign_in_that_isnt_one_never_reaches_apple() {
        let dir = scratch().unwrap();
        let apple = Fake::default();
        for (key, value, code) in [
            ("email", json!(""), "invalid_request"),
            ("token", json!("a\nb"), "invalid_request"),
            ("token", Value::Null, "invalid_request"),
            ("anisette", json!("torn"), "invalid_request"),
            ("password", json!("x"), "invalid_request"),
            ("server", json!("https://127.0.0.1"), "sign_in_unsupported"),
            ("clientInfo", json!("<Other>"), "sign_in_unsupported"),
        ] {
            let mut wrong = copied(A, ONE, 1);
            wrong[key] = value;
            let said = talk(dir.path(), &apple, None, &[wrong]).await;
            assert_eq!(said, [error(code)], "{key}");
        }
        assert!(apple.given.borrow().is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        for code in [
            Why::AccountExists,
            Why::IdentityInUse,
            Why::SignInUnsupported,
        ] {
            assert!(SERVER.contains(&json!(code).to_string()), "{code:?}");
        }
        assert!(SERVER.contains(&format!("{TRIAL:?}")));
    }

    #[tokio::test]
    async fn codes_are_asked_for_until_one_is_right() {
        let dir = scratch().unwrap();
        let refused = Said::Apple("Apple's own words".into());
        let apple = Fake {
            prompts: vec![
                (TwoFactorMethod::Device, None),
                (TwoFactorMethod::Device, Some(refused.clone())),
                (TwoFactorMethod::Device, Some(refused)),
                (TwoFactorMethod::Sms, None),
            ],
            ..Fake::default()
        };
        let code = json!({"action": "code", "code": "123456"});
        let sms = |id: &str| json!({"action": "sms", "phoneId": id});
        let heard = [login(A), code.clone(), sms("3"), sms("9"), sms("3"), code];
        let said = talk(dir.path(), &apple, None, &heard).await;
        let challenge = |method: &str, code: Option<&str>| {
            let phones = json!([{"id": "3", "ending": "42"}]);
            let mut line = json!({"status": "challenge", "method": method, "phones": phones});
            if let Some(code) = code {
                line["code"] = code.into();
            }
            line
        };
        let expected = [
            challenge("device", None),
            challenge("device", Some("code_refused")),
            challenge("device", Some("sms_failed")),
            challenge("device", Some("sms_number_refused")),
            challenge("sms", None),
            ok(&[shown(A, ONE, true)]),
        ];
        assert_eq!(said, expected);
        let given = apple.given.borrow();
        let (code, sms) = (r#"SubmitCode("123456")"#, "SendSms(3)");
        let expected = [&format!("{A} {PASSWORD}"), code, sms, sms, code];
        assert_eq!(*given, expected);
    }

    #[tokio::test]
    async fn a_sign_in_left_or_refused_saves_nothing() {
        let dir = scratch().unwrap();
        let mut apple = Fake {
            prompts: vec![(TwoFactorMethod::Device, None)],
            ..Fake::default()
        };
        let wrong = json!({"action": "code", "code": 123456});
        for (then, code) in [(None, "cancelled"), (Some(wrong), "invalid_request")] {
            let heard: Vec<_> = [login(A)].into_iter().chain(then).collect();
            let said = talk(dir.path(), &apple, None, &heard).await;
            assert_eq!(said.last(), Some(&error(code)));
        }
        apple.prompts.clear();
        apple.end = Some(Why::CredentialsRefused);
        let said = talk(dir.path(), &apple, None, &[login(A)]).await;
        assert_eq!(said, [error("credentials_refused")]);
        assert!(!account::file(dir.path()).exists());
    }

    #[tokio::test]
    async fn a_bad_request_never_reaches_apple() {
        let dir = scratch().unwrap();
        let apple = Fake::default();
        let long = format!(
            r#"{{"action":"login","email":"{A}","password":"{}"}}"#,
            "x".repeat(LINE_LIMIT as usize)
        );
        for heard in [
            "\n",
            "nonsense\n",
            r#"{"action":"revoke","accountId":"a"}"#,
            r#"{"action":"accounts","more":1}"#,
            r#"{"action":"login","email":"","password":"x"}"#,
            r#"{"action":"login","email":"a@example.com","password":""}"#,
            r#"{"action":"login","email":"a\nb","password":"x"}"#,
            r#"{"action":"login","email":"\u200b","password":"x"}"#,
            r#"{"action":"login","email":"a@example.com"}"#,
            r#"{"action":"code","code":"123456"}"#,
            &long,
        ] {
            let said = raw(dir.path(), &apple, None, heard.as_bytes()).await;
            assert_eq!(said, [error("invalid_request")], "{heard:.60}");
        }
        assert_eq!(
            raw(dir.path(), &apple, None, b"").await,
            [error("cancelled")]
        );
        assert!(apple.given.borrow().is_empty());
    }

    #[tokio::test]
    async fn a_team_is_chosen_among_the_accounts_own() {
        let dir = scratch().unwrap();
        let apple = Fake::default();
        let one = async |pin: Option<&str>, line: Value| {
            talk(dir.path(), &apple, pin, &[line]).await.remove(0)
        };
        let team = |id: &str| json!({"action": "team", "accountId": A, "teamId": id});
        one(None, login(A)).await;
        assert_eq!(one(None, team(TWO)).await, ok(&[shown(A, TWO, true)]));
        let unknown = one(None, team("TEAM000003")).await;
        assert_eq!(unknown, error("team_unavailable"));
        // The choice outlives a new sign-in.
        assert_eq!(one(None, login(A)).await, ok(&[shown(A, TWO, true)]));
        // Pasted with a character that doesn't show, too.
        let pasted = login(&format!("{A}\u{200b}"));
        assert_eq!(one(None, pasted).await, ok(&[shown(A, TWO, true)]));
        let teams = one(None, json!({"action": "teams", "accountId": A})).await;
        let named = |id: &str, selected: bool| json!({"id": id, "name": format!("{id} name"), "selected": selected});
        let expected = json!({"status": "ok", "teams": [named(ONE, false), named(TWO, true)]});
        assert_eq!(teams, expected);
        let listed = one(None, json!({"action": "certificates", "accountId": A})).await;
        assert_eq!(listed, json!({"status": "ok", "certificates": [TWO]}));
        let listed = one(None, json!({"action": "appIds", "accountId": A})).await;
        assert_eq!(listed, json!({"status": "ok", "appIds": [TWO]}));
        // With the team fixed by the server's settings
        let select = json!({"action": "select", "accountId": A});
        assert_eq!(one(Some(ONE), select.clone()).await, error("team_pinned"));
        assert_eq!(one(Some(ONE), team(TWO)).await, error("team_pinned"));
        assert_eq!(one(Some(ONE), login(A)).await, ok(&[shown(A, ONE, true)]));
        assert_eq!(one(Some(ONE), select).await, ok(&[shown(A, ONE, true)]));
        let other = one(Some("TEAM000003"), login(B)).await;
        assert_eq!(other, error("team_pinned"));
        assert_eq!(
            one(None, json!({"action": "accounts"})).await,
            ok(&[shown(A, ONE, true)])
        );
    }

    #[tokio::test]
    async fn an_account_without_a_team_is_saved_and_lists_nothing() {
        let dir = scratch().unwrap();
        let apple = Fake {
            teams: Vec::new(),
            ..Fake::default()
        };
        let said = talk(dir.path(), &apple, None, &[login(A)]).await;
        assert_eq!(said, [ok(&[shown(A, "", true)])]);
        let ask = json!({"action": "certificates", "accountId": A});
        let said = talk(dir.path(), &apple, None, &[ask]).await;
        assert_eq!(said, [error("team_unavailable")]);
    }

    #[tokio::test]
    async fn a_damaged_file_is_told_of_and_kept_aside_by_a_sign_in() {
        let dir = scratch().unwrap();
        let file = account::file(dir.path());
        std::fs::write(&file, "torn").unwrap();
        let apple = Fake::default();
        let list = [json!({"action": "accounts"})];
        let said = talk(dir.path(), &apple, None, &list).await;
        assert_eq!(said, [error("accounts_damaged")]);
        assert_eq!(std::fs::read(&file).unwrap(), b"torn");
        let said = talk(dir.path(), &apple, None, &[login(A)]).await;
        assert_eq!(said, [ok(&[shown(A, ONE, true)])]);
        let files = std::fs::read_dir(dir.path()).unwrap();
        let kept = files.filter(|f| std::fs::read(f.as_ref().unwrap().path()).unwrap() == b"torn");
        assert_eq!(kept.count(), 1);
    }

    #[test]
    fn apples_answers_become_codes_without_its_words() {
        let srp = |code| Error::AuthSrpWithMessage(code, "Apple's own words".into());
        let api = |result_code, http_code| Error::DeveloperApi {
            url: String::new(),
            result_code,
            http_code: Some(http_code),
            message: String::new(),
        };
        let full = || std::io::ErrorKind::StorageFull.into();
        for (error, code) in [
            (srp(-22406), Why::CredentialsRefused),
            (srp(-20101), Why::CredentialsRefused),
            (srp(-20970), Why::AccountUnknown),
            (srp(-20209), Why::AccountLocked),
            (srp(-1), Why::AppleRefused),
            (Error::ExtraStep("repair".into()), Why::ExtraStepRequired),
            (Error::SignInExpired, Why::SignInExpired),
            (Error::SignInRefused("".into()), Why::ComputerRefused),
            (Error::SignInRefused("-20970".into()), Why::VersionRefused),
            (Error::NotReset("-22410".into()), Why::NotReset),
            (Error::TwoFactor(Said::KeepsAsking), Why::ComputerRefused),
            (Error::TwoFactor(Said::CodesPaused), Why::CodesPaused),
            (api(1100, 200), Why::SignInRequired),
            (api(7460, 200), Why::DeveloperRefused),
            (api(1, 503), Why::AppleUnavailable),
            (Error::TwoFactor(Said::NoAnisette), Why::AnisetteUnavailable),
            (Error::Io(full()), Why::NoSpace),
            (AnisetteError::IOError(full()).into(), Why::NoSpace),
            (Error::Parse, Why::AppleUnavailable),
            (Error::RefusedAfterCode("-20970".into()), Why::AppleRefused),
            (Error::CertificatePemMissing, Why::InternalError),
        ] {
            assert_eq!(fault(&error), code, "{error}");
            // The server passes it on, and the page has words for it.
            let code = json!(code);
            assert!(SERVER.contains(&code.to_string()), "{code}");
            let words = format!("\n  {}: '", code.as_str().unwrap());
            assert!(PAGE.contains(&words), "{code}");
        }
        let words = Said::Apple("Apple's own words".into());
        assert_eq!(said(&words, true), Why::CodeRefused);
        assert_eq!(said(&words, false), Why::SmsFailed);
        let push = Said::NotSentToDevices(500).or_sms();
        assert_eq!(said(&push, false), Why::PushFailed);
        assert_eq!(json!(Why::NewIdentity), json!("new_identity"));
    }
}
