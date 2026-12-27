//! What the management screens ask of the server, with its own names. Passwords and codes go from their field into one
//! request and are wiped with it.
//!
//! `/accounts`, `/setup` and `/tv-setup` say no inside a 200 (`{"status": "error", "code": …}`); here that's a refusal
//! like any other.
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Method, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::api::{App, Device, Platform, Role, UPLOAD};
use super::request::{Call, Form};
use super::{Access, Error, Linked, Refusal, Result, plain, safe_id};
use crate::enrollment::Private;

/// The server gives Apple 3 minutes for each step.
const APPLE: Duration = Duration::from_secs(195);
const SOURCE: Duration = Duration::from_secs(45);
const DEVICE: Duration = Duration::from_secs(60);

/// Names, addresses and IDs of people and their devices stay out of diagnostics.
macro_rules! private {
    ($($kind:ident),+) => {$(
        impl std::fmt::Debug for $kind {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($kind), "([private])"))
            }
        }
    )+};
}
private!(
    Account,
    Phone,
    Team,
    Certificate,
    AppId,
    Challenge,
    Person,
    Asset,
    Source,
    Choice,
    Found
);
private!(Setup, Link, OnDevice, Profile, Inventory, NewAsset, Follow);

/// Dates that are missing, empty or odd are none.
fn date<'de, D: Deserializer<'de>>(
    value: D,
) -> std::result::Result<Option<DateTime<Utc>>, D::Error> {
    let said = Value::deserialize(value)?;
    Ok(said.as_str().and_then(|text| text.parse().ok()))
}

pub(crate) fn refusal(code: &str) -> Error {
    let known = !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    Error::Refused(Refusal {
        code: if known { code } else { "unknown" }.to_owned(),
        message: String::new(),
    })
}

/// Sends `call`, whose answer says whether it worked in its `status`.
async fn told<T: DeserializeOwned>(linked: &Linked, access: Access, call: Call) -> Result<T> {
    // What can't be understood is told as an answer that never came.
    let lost = call.lost();
    let reply: Value = linked.session(access)?.send(call).await?;
    if reply["status"] == "error" {
        return Err(refusal(reply["code"].as_str().unwrap_or_default()));
    }
    serde_json::from_value(reply).map_err(|_| lost)
}

// ---- Apple Accounts

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub email: String,
    #[serde(default)]
    pub team_id: String,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub expired: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Phone {
    pub id: String,
    /// The number's last digits.
    #[serde(default)]
    pub ending: String,
}

/// Apple waits for a code.
#[derive(Clone, PartialEq, Eq)]
pub struct Challenge {
    pub id: String,
    pub by_text: bool,
    pub phones: Vec<Phone>,
    /// Why it asks again.
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignIn {
    Done(Vec<Account>),
    Code(Challenge),
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Team {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Certificate {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub machine: String,
    #[serde(default, deserialize_with = "date")]
    pub expires_at: Option<DateTime<Utc>>,
    /// The one the server signs with.
    #[serde(default)]
    pub server: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppId {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bundle_id: String,
}

/// One account's teams, certificates and App IDs, as far as Apple gave them, and why it stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub teams: Option<Vec<Team>>,
    pub certificates: Option<Vec<Certificate>>,
    pub app_ids: Option<Vec<AppId>>,
    pub error: Option<Error>,
}

#[derive(Deserialize)]
struct Accounts {
    accounts: Vec<Account>,
}

fn account_call(change: bool, body: &impl Serialize) -> Call {
    let make = if change { Call::change } else { Call::ask };
    make(Method::POST, &["accounts"]).timeout(APPLE).json(body)
}

pub async fn accounts(linked: &Linked) -> Result<Vec<Account>> {
    let call = account_call(false, &json!({"action": "accounts"}));
    let Accounts { accounts } = told(linked, Access::Management, call).await?;
    Ok(accounts)
}

/// A step of a sign-in. Its secret is borrowed, so no copy of it is left behind.
#[derive(Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Step<'a> {
    Login {
        email: &'a str,
        password: &'a str,
    },
    #[serde(rename_all = "camelCase")]
    Code {
        challenge_id: &'a str,
        code: &'a str,
    },
    #[serde(rename_all = "camelCase")]
    Sms {
        challenge_id: &'a str,
        phone_id: &'a str,
    },
}

async fn step(linked: &Linked, step: Step<'_>) -> Result<SignIn> {
    #[derive(Deserialize)]
    #[serde(tag = "status", rename_all = "lowercase")]
    enum Reply {
        Ok {
            accounts: Vec<Account>,
        },
        #[serde(rename_all = "camelCase")]
        Challenge {
            challenge_id: String,
            #[serde(default)]
            method: String,
            #[serde(default)]
            phones: Vec<Phone>,
            #[serde(default)]
            code: Option<String>,
        },
    }
    Ok(
        match told(linked, Access::Management, account_call(true, &step)).await? {
            Reply::Ok { accounts } => SignIn::Done(accounts),
            Reply::Challenge {
                challenge_id,
                method,
                mut phones,
                code,
            } => {
                for phone in &mut phones {
                    if phone.ending.len() > 4 || !phone.ending.bytes().all(|b| b.is_ascii_digit()) {
                        phone.ending.clear();
                    }
                }
                SignIn::Code(Challenge {
                    id: challenge_id,
                    by_text: method == "sms",
                    phones,
                    code: code.filter(|code| !code.is_empty()),
                })
            }
        },
    )
}

pub async fn sign_in(linked: &Linked, email: &Private, password: &Private) -> Result<SignIn> {
    let (email, password) = (email.0.as_str(), password.0.as_str());
    step(linked, Step::Login { email, password }).await
}

pub async fn send_code(linked: &Linked, challenge: &str, code: &Private) -> Result<SignIn> {
    let code = code.0.as_str();
    step(
        linked,
        Step::Code {
            challenge_id: challenge,
            code,
        },
    )
    .await
}

pub async fn text_code(linked: &Linked, challenge: &str, phone: &str) -> Result<SignIn> {
    step(
        linked,
        Step::Sms {
            challenge_id: challenge,
            phone_id: phone,
        },
    )
    .await
}

/// The server drops the sign-in. One it forgets by itself is as good.
pub async fn cancel_sign_in(linked: &Linked, challenge: &str) {
    let body = json!({"action": "cancel", "challengeId": challenge});
    let call = account_call(true, &body).timeout(Duration::from_secs(5));
    let _: Result<Value> = told(linked, Access::Management, call).await;
}

/// A change to one account, answered with the list as it is then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountChange {
    Select,
    SignOut,
    Team(String),
}

pub async fn change_account(
    linked: &Linked,
    id: &str,
    change: &AccountChange,
) -> Result<Vec<Account>> {
    let body = match change {
        AccountChange::Select => json!({"action": "select", "accountId": id}),
        AccountChange::SignOut => json!({"action": "logout", "accountId": id}),
        AccountChange::Team(team) => json!({"action": "team", "accountId": id, "teamId": team}),
    };
    let Accounts { accounts } = told(linked, Access::Management, account_call(true, &body)).await?;
    Ok(accounts)
}

/// Asked one after another, because the server does one thing at a time.
pub async fn about_account(linked: &Linked, id: &str) -> About {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply {
        teams: Option<Vec<Team>>,
        certificates: Option<Vec<Certificate>>,
        app_ids: Option<Vec<AppId>>,
    }
    let mut about = About::default();
    for action in ["teams", "certificates", "appIds"] {
        let call = account_call(false, &json!({"action": action, "accountId": id}));
        match told::<Reply>(linked, Access::Management, call).await {
            Ok(reply) => {
                about.teams = about.teams.or(reply.teams);
                about.certificates = about.certificates.or(reply.certificates);
                about.app_ids = about.app_ids.or(reply.app_ids);
            }
            // The next one would most likely fail the same way.
            Err(error) => {
                about.error = Some(error);
                break;
            }
        }
    }
    about
}

/// Refusals that come before Apple is asked to revoke, or are Apple saying it has no such certificate.
const NOT_REVOKED: &[&str] = &[
    "account_not_found",
    "busy",
    "certificate_not_found",
    "developer_refused",
    "invalid_request",
    "not_configured",
    "sign_in_required",
    "team_pinned",
    "team_unavailable",
];

/// Apple can't undo it. Anything but a plain yes or a plain no is `Unknown`.
pub async fn revoke(linked: &Linked, account: &str, certificate: &str) -> Result<()> {
    let body = json!({"action": "revoke", "accountId": account, "certificateId": certificate, "confirm": true});
    let done: Result<Value> = told(linked, Access::Management, account_call(true, &body)).await;
    match done {
        Ok(reply) if reply["status"] == "ok" => Ok(()),
        Ok(_) => Err(Error::Unknown),
        Err(Error::Refused(why)) if !NOT_REVOKED.contains(&why.code.as_str()) => {
            Err(Error::Unknown)
        }
        Err(error) => Err(error),
    }
}

// ---- People

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub role: Role,
    #[serde(default, deserialize_with = "date")]
    pub last_sign_in_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub device_count: u64,
    #[serde(default)]
    pub signed_in: bool,
}

pub async fn people(linked: &Linked) -> Result<Vec<Person>> {
    #[derive(Deserialize)]
    struct Reply {
        users: Vec<Person>,
    }
    let session = linked.session(Access::Management)?;
    let Reply { users } = session.send(Call::get(&["users"])).await?;
    Ok(users)
}

pub async fn sign_out_person(linked: &Linked, id: &str) -> Result<()> {
    remove(
        linked,
        &["users", id, "sessions"],
        Duration::from_secs(20),
        "",
    )
    .await
}

pub async fn remove_person(linked: &Linked, id: &str) -> Result<()> {
    remove(linked, &["users", id], DEVICE, "user_not_found").await
}

/// Asks for something to be gone. Already gone, which the server says with `gone`, is what was asked for.
async fn remove(linked: &Linked, path: &[&str], patience: Duration, gone: &str) -> Result<()> {
    let call = Call::change(Method::DELETE, path).timeout(patience);
    match linked.session(Access::Management)?.done(call).await {
        Err(error) if !gone.is_empty() && error.code() == Some(gone) => Ok(()),
        done => done,
    }
}

// ---- Signing files

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Certificate,
    Tweak,
    Entitlements,
    Icon,
    #[serde(other)]
    Other,
}

impl Kind {
    pub const ALL: [Self; 4] = [
        Self::Certificate,
        Self::Tweak,
        Self::Entitlements,
        Self::Icon,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Certificate => "certificate",
            Self::Tweak => "tweak",
            Self::Entitlements => "entitlements",
            Self::Icon => "icon",
            Self::Other => "",
        }
    }

    /// What the server takes a file by: the end of its name.
    pub fn takes(self, file: &Path) -> bool {
        let ends: &[&str] = match self {
            Self::Certificate => &[".p12"],
            Self::Tweak => &[
                ".deb",
                ".dylib",
                ".appex.zip",
                ".framework.zip",
                ".bundle.zip",
            ],
            Self::Entitlements => &[".plist", ".entitlements"],
            Self::Icon => &[".png"],
            Self::Other => &[],
        };
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        ends.iter()
            .any(|end| name.len() > end.len() && name.ends_with(end))
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub team_id: String,
    #[serde(default, deserialize_with = "date")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// A signing file on its way. A certificate brings its password and profiles.
pub struct NewAsset {
    pub kind: Kind,
    pub file: PathBuf,
    pub password: Private,
    pub profiles: Vec<PathBuf>,
}

/// The kinds this app knows.
pub async fn assets(linked: &Linked) -> Result<Vec<Asset>> {
    #[derive(Deserialize)]
    struct Reply {
        assets: Vec<Asset>,
    }
    let session = linked.session(Access::Management)?;
    let Reply { mut assets } = session.send(Call::get(&["assets"])).await?;
    assets.retain(|asset| asset.kind != Kind::Other);
    Ok(assets)
}

pub async fn add_asset(linked: &Linked, new: &NewAsset) -> Result<Asset> {
    let mut form = Form::new().field("kind", &new.kind.name().to_owned().into());
    if new.kind == Kind::Certificate {
        form = form.field("password", &new.password);
    }
    form = form.file("file", &new.file).await?;
    for profile in &new.profiles {
        form = form.file("profile", profile).await?;
    }
    let call = Call::change(Method::POST, &["assets"])
        .form(form)
        .timeout(UPLOAD);
    linked.session(Access::Management)?.send(call).await
}

pub async fn remove_asset(linked: &Linked, id: &str) -> Result<()> {
    remove(
        linked,
        &["assets", id],
        Duration::from_secs(20),
        "asset_missing",
    )
    .await
}

// ---- Sources

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub releases: i64,
    pub bytes: i64,
    pub max_releases: i64,
    pub max_bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Retention {
    pub app: Usage,
    pub total: Usage,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    pub bundle_id: String,
    #[serde(default)]
    pub version: String,
    pub app_id: String,
    #[serde(default, deserialize_with = "date")]
    pub checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub include_prereleases: bool,
    /// The devices it updates by itself.
    #[serde(default)]
    pub auto_update_devices: Vec<String>,
    #[serde(default)]
    pub retention: Option<Retention>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bundle_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub prerelease: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Holds {
    Feed,
    Github,
    Ipa,
}

/// What a link holds.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Found {
    pub kind: Holds,
    pub choices: Vec<Choice>,
}

/// One app to bring in from a link, and whether to go on following it.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Follow {
    pub url: String,
    pub key: String,
    pub follow: bool,
    pub include_prereleases: bool,
}

/// A link the server may be given: public HTTPS, without a password, port, query or fragment.
pub fn public_link(link: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "?#\\".contains(c);
    if link.len() > 2048 || link.contains(odd) || !link.to_lowercase().starts_with("https://") {
        return false;
    }
    Url::parse(link).is_ok_and(|url| {
        url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.domain().is_some()
    })
}

/// A GitHub repository, which alone can have pre-releases.
pub fn is_repository(link: &str) -> bool {
    let Some(url) = Url::parse(link).ok().filter(|_| public_link(link)) else {
        return false;
    };
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let file = parts.last().is_some_and(|last| {
        let last = last.to_lowercase();
        last.ends_with(".ipa") || last.ends_with(".tipa")
    });
    matches!(url.domain(), Some("github.com" | "www.github.com"))
        && !file
        && parts.iter().all(|part| !part.is_empty())
        && matches!(
            parts[..],
            [_, _] | [_, _, "releases"] | [_, _, "releases", "latest"]
        )
}

pub async fn sources(linked: &Linked) -> Result<Vec<Source>> {
    #[derive(Deserialize)]
    struct Reply {
        sources: Vec<Source>,
    }
    let call = Call::get(&["sources"]).timeout(SOURCE);
    let Reply { sources } = linked.session(Access::Management)?.send(call).await?;
    Ok(sources)
}

pub async fn preview(linked: &Linked, url: &str, prereleases: bool) -> Result<Found> {
    let body = json!({"action": "preview", "url": url, "includePrereleases": prereleases});
    let call = Call::ask(Method::POST, &["sources"])
        .timeout(SOURCE)
        .json(&body);
    let found: Found = linked.session(Access::Management)?.send(call).await?;
    let unasked = |choice: &Choice| choice.prerelease && !prereleases;
    match found.choices.is_empty() || found.choices.iter().any(unasked) {
        true => Err(refusal("no_apps")),
        false => Ok(found),
    }
}

/// The app brought in, and whether the library had it already.
pub async fn bring_in(linked: &Linked, what: &Follow) -> Result<(App, bool)> {
    #[derive(Serialize)]
    struct Body<'a> {
        action: &'static str,
        #[serde(flatten)]
        what: &'a Follow,
    }
    #[derive(Deserialize)]
    struct Reply {
        app: App,
        #[serde(default)]
        duplicate: bool,
        source: Option<Source>,
    }
    let body = Body {
        action: "import",
        what,
    };
    let call = Call::change(Method::POST, &["sources"])
        .timeout(UPLOAD)
        .json(&body);
    let reply: Reply = linked.session(Access::Management)?.send(call).await?;
    match what.follow && reply.source.is_none() {
        true => Err(Error::Unknown),
        false => Ok((reply.app, reply.duplicate)),
    }
}

/// Checks a source now, or changes whether it updates a device by itself.
pub async fn change_source(
    linked: &Linked,
    id: &str,
    update: Option<(&str, bool)>,
) -> Result<Source> {
    #[derive(Deserialize)]
    struct Reply {
        source: Source,
    }
    let (body, patience) = match update {
        None => (json!({"action": "check", "id": id}), UPLOAD),
        Some((device, on)) => (
            json!({"action": "autoUpdate", "id": id, "deviceId": device, "autoUpdate": on}),
            SOURCE,
        ),
    };
    let call = Call::change(Method::POST, &["sources"])
        .timeout(patience)
        .json(&body);
    let Reply { source } = linked.session(Access::Management)?.send(call).await?;
    let done = update.is_none_or(|(device, on)| {
        source
            .auto_update_devices
            .iter()
            .any(|listed| listed == device)
            == on
    });
    match done && source.id == id {
        true => Ok(source),
        false => Err(Error::Unknown),
    }
}

pub async fn stop_following(linked: &Linked, id: &str) -> Result<()> {
    let body = json!({"action": "remove", "id": id});
    let call = Call::change(Method::POST, &["sources"])
        .timeout(SOURCE)
        .json(&body);
    match linked.session(Access::Management)?.done(call).await {
        Err(error) if error.code() == Some("not_found") => Ok(()),
        done => done,
    }
}

// ---- Devices

pub async fn add_device(linked: &Linked, name: &str, platform: Platform) -> Result<Device> {
    let platform = match platform {
        Platform::Tv => "tvos",
        Platform::Phone => "ios",
    };
    let call =
        Call::change(Method::POST, &["devices"]).json(&json!({"name": name, "platform": platform}));
    linked.session(Access::Management)?.send(call).await
}

pub async fn remove_device(linked: &Linked, id: &str) -> Result<()> {
    remove(linked, &["devices", id], DEVICE, "device_not_found").await
}

pub async fn give_device(linked: &Linked, id: &str, person: &str) -> Result<()> {
    let call = Call::change(Method::PUT, &["devices", id, "owner"])
        .timeout(DEVICE)
        .json(&json!({"userId": person}));
    linked.session(Access::Management)?.done(call).await
}

/// A step of a device's setup, by the server's names for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStep {
    /// Pairing over USB.
    Receive,
    /// Tailscale.
    Link,
    /// The connection check.
    Probe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Working,
    Succeeded,
    Cancelled,
    #[serde(other)]
    Failed,
}

/// How a device's setup stands. It may hold a one-time code and a sign-in link: shown, never kept elsewhere.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Setup {
    pub enabled: bool,
    pub enrolled: bool,
    linked: bool,
    network: String,
    pub address: String,
    pub device_writes: bool,
    pub new_certificate: bool,
    step: String,
    pub setup_id: String,
    #[serde(deserialize_with = "secret")]
    pairing_code: Private,
    #[serde(deserialize_with = "secret")]
    login_url: Private,
    pub outcome: Option<Outcome>,
    pub code: String,
}

fn secret<'de, D: Deserializer<'de>>(value: D) -> std::result::Result<Private, D::Error> {
    Ok(Option::<String>::deserialize(value)?
        .unwrap_or_default()
        .into())
}

impl Setup {
    /// Its network is part of its deployment, so there's nothing to sign in to.
    pub fn external(&self) -> bool {
        self.network == "external"
    }

    pub fn connected(&self) -> bool {
        self.linked || self.external()
    }

    /// The step under way, if any.
    pub fn step(&self) -> Option<SetupStep> {
        match self.step.as_str() {
            "receive" => Some(SetupStep::Receive),
            "link" => Some(SetupStep::Link),
            "probe" => Some(SetupStep::Probe),
            _ => None,
        }
    }

    pub fn pairing_code(&self) -> Option<&Private> {
        let code = &self.pairing_code;
        (code.0.len() == 8 && code.0.bytes().all(|b| b.is_ascii_digit())).then_some(code)
    }

    /// Tailscale's own sign-in page. `Err` for any other address, which is never opened.
    pub fn sign_in_page(&self) -> std::result::Result<Option<Private>, ()> {
        let text = self.login_url.0.as_str();
        if text.is_empty() {
            return Ok(None);
        }
        let ours = text.len() <= 2048
            && text.starts_with("https://login.tailscale.com/")
            && Url::parse(text).is_ok_and(|url| {
                url.origin().ascii_serialization() == "https://login.tailscale.com"
                    && url.username().is_empty()
                    && url.password().is_none()
            });
        if ours {
            Ok(Some(self.login_url.clone()))
        } else {
            Err(())
        }
    }
}

/// What to ask of a device's setup.
#[derive(Clone, Debug)]
pub enum AskSetup {
    Look,
    /// Pair over USB: `.0` is the server's name, exactly as this computer will use it.
    Receive(String),
    Link,
    Probe(String),
    /// Follow or cancel a step started here, by its ID.
    Follow(String),
    Cancel(String),
}

pub async fn setup(linked: &Linked, device: &str, ask: &AskSetup) -> Result<Setup> {
    let (change, body) = match ask {
        AskSetup::Look => (false, json!({"action": "status", "deviceId": device})),
        AskSetup::Receive(host) => (
            true,
            json!({"action": "receive", "host": host, "deviceId": device}),
        ),
        AskSetup::Link => (true, json!({"action": "link", "deviceId": device})),
        AskSetup::Probe(address) => (
            true,
            json!({"action": "probe", "address": address, "deviceId": device}),
        ),
        AskSetup::Follow(id) => (
            false,
            json!({"action": "status", "setupId": id, "deviceId": device}),
        ),
        AskSetup::Cancel(id) => (
            true,
            json!({"action": "cancel", "setupId": id, "deviceId": device}),
        ),
    };
    let make = if change { Call::change } else { Call::ask };
    let starts = matches!(
        ask,
        AskSetup::Receive(_) | AskSetup::Link | AskSetup::Probe(_)
    );
    unless_busy(starts, async || {
        told(
            linked,
            Access::Management,
            make(Method::POST, &["setup"]).json(&body),
        )
        .await
    })
    .await
}

/// Reading the accounts holds the server's one place for a moment. Busy means nothing started, so asking again is safe.
async fn unless_busy<T>(again: bool, ask: impl AsyncFn() -> Result<T>) -> Result<T> {
    let mut tries = if again { 3 } else { 0 };
    loop {
        let answer = ask().await;
        match &answer {
            Err(error) if tries > 0 && error.code() == Some("busy") => {
                tries -= 1;
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
            _ => return answer,
        }
    }
}

/// The Apple TVs the server sees on its network, for one pairing that it holds for 3 minutes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub setup_id: String,
    pub devices: Vec<Tv>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Tv {
    pub id: String,
    #[serde(default)]
    pub name: String,
}
private!(Tv);

fn tv_call(device: &str, body: &impl Serialize) -> Call {
    Call::change(Method::POST, &["devices", device, "tv-setup"])
        .timeout(DEVICE)
        .json(body)
}

/// Sends the pairing that `sidelight-cli` made for this server.
pub async fn send_tv_file(linked: &Linked, device: &str, bytes: Zeroizing<Vec<u8>>) -> Result<()> {
    let call = Call::change(Method::POST, &["devices", device, "tv-pairing"])
        .bytes(bytes)
        .timeout(Duration::from_secs(60));
    let reply: Value = told(linked, Access::Management, call).await?;
    match reply["status"] == "ok" {
        true => Ok(()),
        false => Err(Error::Unknown),
    }
}

pub async fn find_tvs(linked: &Linked, device: &str) -> Result<Seen> {
    let seen: Seen = unless_busy(true, async || {
        told(
            linked,
            Access::Management,
            tv_call(device, &json!({"action": "discover"})),
        )
        .await
    })
    .await?;
    match seen.devices.is_empty() {
        true => Err(refusal("no_devices")),
        false => Ok(seen),
    }
}

/// The chosen TV shows its code.
pub async fn choose_tv(linked: &Linked, device: &str, setup: &str, tv: &str) -> Result<()> {
    let body = json!({"action": "select", "setupId": setup, "id": tv});
    expect(linked, tv_call(device, &body), "code").await
}

pub async fn pair_tv(linked: &Linked, device: &str, setup: &str, code: &Private) -> Result<()> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        action: &'static str,
        setup_id: &'a str,
        code: &'a str,
    }
    let body = Body {
        action: "code",
        setup_id: setup,
        code: code.0.as_str(),
    };
    expect(linked, tv_call(device, &body), "ok").await
}

/// Lets go of the server's one place for device work.
pub async fn cancel_tv(linked: &Linked, device: &str, setup: &str) -> Result<()> {
    let body = json!({"action": "cancel", "setupId": setup});
    expect(linked, tv_call(device, &body), "ok").await
}

async fn expect(linked: &Linked, call: Call, status: &str) -> Result<()> {
    let reply: Value = told(linked, Access::Management, call).await?;
    match reply["status"] == status {
        true => Ok(()),
        false => Err(Error::Unknown),
    }
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OnDevice {
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub build: String,
    pub team_id: String,
    /// This server installed it.
    pub server: bool,
    #[serde(deserialize_with = "date")]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub name: String,
    pub bundle_id: String,
    #[serde(deserialize_with = "date")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Expired, or replaced by a newer one.
    pub old: bool,
}

/// What's on a device now.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub developer_mode: Option<bool>,
    pub apps: Vec<OnDevice>,
    pub profiles: Vec<Profile>,
}

/// The one thing on `/accounts` the link itself may ask.
pub async fn inventory(linked: &Linked, device: &str) -> Result<Inventory> {
    let body = json!({"action": "inventory", "deviceId": device});
    told(linked, Access::Everyday, account_call(false, &body)).await
}

// ---- The library, linked computers, and the lock

/// Sets the version other clients get, or stops offering one.
pub async fn set_default(linked: &Linked, app: &str, on: bool) -> Result<()> {
    let method = if on { Method::PUT } else { Method::DELETE };
    let call = Call::change(method, &["apps", app, "default"]);
    linked.session(Access::Management)?.done(call).await
}

pub async fn delete_app(linked: &Linked, app: &str) -> Result<()> {
    remove(linked, &["apps", app], DEVICE, "not_found").await
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "date")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "date")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "date")]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// The person's linked computers, which the link itself may see.
pub async fn links(linked: &Linked) -> Result<Vec<Link>> {
    #[derive(Deserialize)]
    struct Reply {
        links: Vec<Link>,
    }
    let session = linked.session(Access::Everyday)?;
    let Reply { mut links } = session.send(Call::get(&["links"])).await?;
    links.retain(|link| safe_id(&link.id));
    Ok(links)
}

/// Ends another computer's link. This one's is ended with `api::unlink`.
pub async fn remove_link(linked: &Linked, id: &str) -> Result<()> {
    remove(linked, &["links", id], Duration::from_secs(20), "not_found").await
}

/// Ends every management token of this link on the server. It takes the link's own token.
pub async fn lock(linked: &Linked) -> Result<()> {
    let call = Call::change(Method::DELETE, &["auth", "manage"]);
    linked.session(Access::Everyday)?.done(call).await
}

impl Person {
    /// Their name, or what else is known of them.
    pub fn called(&self) -> Option<String> {
        let mut known = [&self.name, &self.email]
            .into_iter()
            .map(|name| plain(name, 60));
        known.find(|name| !name.is_empty())
    }
}

#[cfg(test)]
mod tests;
