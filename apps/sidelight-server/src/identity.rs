//! Who has signed in through the identity provider, and their sessions. Only
//! hashes of cookies and desktop tokens are kept, never the values.
mod links;
mod oidc;
#[cfg(test)]
pub(crate) mod tests;

use crate::{
    Shared,
    auth::{Caller, cookie, signed_out},
    devices::{self, Removal},
    invalid, problem, random_id, storage_error, valid_id, write_json,
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path as Param, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use chrono::{DateTime, TimeDelta, Utc};
pub use links::Links;
pub use oidc::Settings;
use oidc::{Failure, Oidc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

const PENDING: TimeDelta = TimeDelta::minutes(10);
const DESKTOP: TimeDelta = TimeDelta::hours(1);
// Enough for every browser someone uses. Beyond it, the oldest one goes.
const MAX_SESSIONS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
}

/// Name and email are for display. Only the ID, made from the issuer and its
/// own ID for the person, decides anything.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    #[serde(flatten)]
    person: Person,
    role: Role,
    last_sign_in_at: DateTime<Utc>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    hash: String,
    user_id: String,
    role: Role,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desktop: Option<Desktop>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Desktop {
    hash: String,
    expires_at: DateTime<Utc>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Book {
    /// The settings its sessions were granted under.
    access: String,
    users: Vec<User>,
    sessions: Vec<Session>,
}
impl Book {
    fn person(&self, id: &str) -> Option<&Person> {
        let user = self.users.iter().find(|u| u.person.id == id)?;
        Some(&user.person)
    }
}

fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret))
}

pub struct Identity {
    oidc: Oidc,
    path: PathBuf,
    book: Mutex<Book>,
    /// Told of every change that may have ended a session.
    changed: watch::Sender<()>,
}

impl Identity {
    pub fn open(state: &Path, settings: Settings) -> Result<Self> {
        let path = state.join("identity.json");
        let mut book: Book = if path.try_exists()? {
            fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                .context("cannot read identity.json, the record of who has signed in")?
        } else {
            Book::default()
        };
        // Another provider, client or group mapping may not have let them in,
        // or not as an admin. A shorter lifetime applies to old sessions too.
        let access = settings.access();
        if book.access != access {
            book.sessions.clear();
            book.access = access;
        }
        for session in &mut book.sessions {
            let limit = session.created_at + settings.life;
            session.expires_at = session.expires_at.min(limit);
        }
        let identity = Self {
            oidc: Oidc::new(settings)?,
            path,
            book: Mutex::new(Book::default()),
            changed: watch::Sender::new(()),
        };
        identity.save(&mut book)?;
        *identity.lock() = book;
        Ok(identity)
    }
    fn lock(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap()
    }
    fn save(&self, book: &mut Book) -> Result<()> {
        let now = Utc::now();
        book.sessions.retain(|s| s.expires_at > now);
        write_json(&self.path, book)
    }
    // The change counts only once it is stored, so a failed write grants nothing.
    fn grant<T>(&self, change: impl FnOnce(&mut Book) -> Option<T>) -> Result<Option<T>> {
        let mut book = self.lock();
        let mut next = book.clone();
        let Some(granted) = change(&mut next) else {
            return Ok(None);
        };
        self.save(&mut next)?;
        *book = next;
        self.changed.send_replace(());
        Ok(Some(granted))
    }
    // Ending one counts at once, even if storage fails and the caller has to
    // hear that it may come back after a restart.
    fn revoke(&self, ended: impl Fn(&Session) -> bool) -> Result<()> {
        let mut book = self.lock();
        book.sessions.retain(|s| !ended(s));
        self.changed.send_replace(());
        self.save(&mut book)
    }

    pub fn cookie_name(&self) -> &'static str {
        if self.oidc.secure() {
            "__Host-sidelight"
        } else {
            "sidelight"
        }
    }
    fn pending_name(&self) -> &'static str {
        if self.oidc.secure() {
            "__Host-sidelight-login"
        } else {
            "sidelight-login"
        }
    }
    fn set_cookie(&self, name: &str, value: &str, life: TimeDelta) -> HeaderValue {
        let secure = if self.oidc.secure() { "; Secure" } else { "" };
        // Lax, as the provider sends the browser back from another site.
        let text = format!(
            "{name}={value}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
            life.num_seconds()
        );
        HeaderValue::from_str(&text).expect("cookie values are ASCII")
    }
    fn clear_cookie(&self, name: &str) -> HeaderValue {
        self.set_cookie(name, "", TimeDelta::zero())
    }

    /// The caller behind a session cookie.
    pub fn browser(&self, value: &str) -> Option<Caller> {
        if !valid_id(value) {
            return None;
        }
        let key = hash(value);
        let book = self.lock();
        let now = Utc::now();
        let session = book
            .sessions
            .iter()
            .find(|s| s.hash == key && s.expires_at > now)?;
        let person = book.person(&session.user_id)?.clone();
        Some(Caller::browser(
            person,
            session.role,
            key,
            session.expires_at,
        ))
    }
    /// The caller behind a desktop token.
    pub fn desktop(&self, value: &str) -> Option<Caller> {
        if !valid_id(value) {
            return None;
        }
        let key = hash(value);
        let book = self.lock();
        let now = Utc::now();
        let (session, token) = book.sessions.iter().find_map(|s| {
            let token = s.desktop.as_ref()?;
            (s.expires_at > now && token.hash == key && token.expires_at > now)
                .then_some((s, token))
        })?;
        let until = session.expires_at.min(token.expires_at);
        let person = book.person(&session.user_id)?.clone();
        let login = session.hash.clone();
        Some(Caller::desktop(person, session.role, login, key, until))
    }
    fn lasts(&self, who: &Caller, still: impl Fn(&Session) -> bool) -> bool {
        let Some(login) = &who.login else {
            return true;
        };
        let now = Utc::now();
        let book = self.lock();
        let mut sessions = book.sessions.iter();
        sessions.any(|s| s.hash == *login && s.expires_at > now && still(s))
    }
    /// Whether what the caller showed still lets them in.
    pub fn current(&self, who: &Caller) -> bool {
        self.lasts(who, |session| {
            who.token.as_ref().is_none_or(|token| {
                let desktop = session.desktop.as_ref();
                desktop.is_some_and(|d| d.hash == *token && d.expires_at > Utc::now())
            })
        })
    }
    /// Waits until the caller's session is ended, or what they showed runs
    /// out. A newer desktop token ends neither.
    pub async fn ended(&self, who: &Caller) {
        let expired = async {
            match who.until {
                Some(until) => {
                    let left = (until - Utc::now()).to_std().unwrap_or_default();
                    tokio::time::sleep(left).await;
                }
                None => std::future::pending().await,
            }
        };
        let revoked = async {
            let mut changes = self.changed.subscribe();
            while self.lasts(who, |_| true) && changes.changed().await.is_ok() {}
        };
        tokio::select! {
            () = expired => {}
            () = revoked => {}
        }
    }
    /// The name of someone who has signed in.
    pub fn name(&self, id: &str) -> Option<String> {
        self.lock().person(id).map(|p| p.name.clone())
    }

    /// Records the person and starts a session. Returns its cookie's value.
    /// `previous` is the session this browser had, which the new one replaces.
    fn sign_in(&self, person: Person, role: Role, previous: Option<&str>) -> Result<String> {
        let value = random_id();
        let now = Utc::now();
        let session = Session {
            hash: hash(&value),
            user_id: person.id.clone(),
            role,
            created_at: now,
            expires_at: now + self.oidc.settings.life,
            desktop: None,
        };
        let previous = previous.map(hash);
        self.grant(|book| {
            book.users.retain(|u| u.person.id != person.id);
            book.sessions.retain(|s| Some(&s.hash) != previous.as_ref());
            // The oldest come first.
            let mine = |s: &Session| s.user_id == person.id;
            while book.sessions.iter().filter(|s| mine(s)).count() >= MAX_SESSIONS {
                let oldest = book.sessions.iter().position(mine)?;
                book.sessions.remove(oldest);
            }
            book.sessions.push(session);
            book.users.push(User {
                person,
                role,
                last_sign_in_at: now,
            });
            Some(())
        })?;
        Ok(value)
    }
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/session", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/v1/me", get(me))
        .route("/api/v1/auth/login", get(login))
        .route("/api/v1/auth/callback", get(callback))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/desktop-token", post(desktop_token))
        .route("/api/v1/users", get(users))
        .route("/api/v1/users/{id}", delete(remove))
        .route("/api/v1/users/{id}/sessions", delete(sign_out))
        .merge(links::routes())
}

async fn me(State(s): State<Shared>, who: Caller) -> Json<Value> {
    let mode = if s.identity.is_some() {
        "oidc"
    } else {
        "token"
    };
    Json(json!({"mode":mode,"role":who.role,"user":who.user}))
}

fn off() -> Response {
    problem(
        404,
        "not_found",
        "Sign-in through an identity provider is not set up on this server.",
    )
}
fn redirect(to: &str) -> Response {
    let Ok(to) = HeaderValue::from_str(to) else {
        return storage_error();
    };
    (StatusCode::FOUND, [(header::LOCATION, to)]).into_response()
}
// The reason is one of our own fixed texts. Nothing the browser or the
// provider sent is ever logged.
fn refused(failure: Failure) -> Response {
    eprintln!("Sign-in failed: {}.", failure.reason);
    redirect(&format!("/signin?error={}", failure.code))
}

async fn login(State(s): State<Shared>, uri: Uri) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    // Otherwise the provider signs in again whoever it still remembers.
    let switch = match uri.query() {
        None => false,
        Some("switch=1") => true,
        Some(_) => return invalid(),
    };
    let start = match identity.oidc.start(switch).await {
        Ok(start) => start,
        Err(failure) => return refused(failure),
    };
    // The browser keeps it, so that nobody can fill the server with sign-ins
    // that never finish. It proves only that the same browser came back.
    let pending = [
        start.state.as_str(),
        &start.nonce,
        &start.verifier,
        &Utc::now().timestamp().to_string(),
    ]
    .join(".");
    let mut res = redirect(&start.url);
    res.headers_mut().append(
        header::SET_COOKIE,
        identity.set_cookie(identity.pending_name(), &pending, PENDING),
    );
    res
}

async fn callback(State(s): State<Shared>, headers: HeaderMap, uri: Uri) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    let query = uri.query().unwrap_or_default();
    let mut res = match finish(identity, &headers, query).await {
        Ok(session) => {
            let mut res = redirect("/");
            let life = identity.oidc.settings.life;
            res.headers_mut().append(
                header::SET_COOKIE,
                identity.set_cookie(identity.cookie_name(), &session, life),
            );
            res
        }
        Err(failure) => refused(failure),
    };
    res.headers_mut().append(
        header::SET_COOKIE,
        identity.clear_cookie(identity.pending_name()),
    );
    res
}

async fn finish(
    identity: &Identity,
    headers: &HeaderMap,
    query: &str,
) -> std::result::Result<String, Failure> {
    let pending = cookie(headers, identity.pending_name()).ok_or(Failure::expired(
        "the browser sent no pending sign-in. If this repeats, check that SIDELIGHT_PUBLIC_URL is the address people open",
    ))?;
    let unusable = Failure::failed("the pending sign-in is not usable");
    let mut parts = pending.split('.');
    let (Some(state), Some(nonce), Some(verifier), Some(at), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(unusable);
    };
    if !valid_id(state) || !valid_id(nonce) {
        return Err(unusable);
    }
    let started = at
        .parse()
        .ok()
        .and_then(|at| DateTime::from_timestamp(at, 0))
        .ok_or(unusable)?;
    if !(TimeDelta::zero()..PENDING).contains(&(Utc::now() - started)) {
        return Err(Failure::expired("it took longer than 10 minutes"));
    }

    let fields: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
    let field = |name: &str| {
        let mut found = fields.iter().filter(|(key, _)| key == name);
        let value = found.next()?;
        found.next().is_none().then_some(value.1.as_ref())
    };
    if !field("state").is_some_and(|got| bool::from(got.as_bytes().ct_eq(state.as_bytes()))) {
        return Err(Failure::failed("the state does not match"));
    }
    if field("iss").is_some_and(|issuer| issuer != identity.oidc.settings.issuer) {
        return Err(Failure::failed("the reply names a different issuer"));
    }
    if let Some(error) = field("error") {
        return Err(match error {
            "access_denied" => Failure::denied(),
            "server_error" | "temporarily_unavailable" => {
                Failure::unavailable("the identity provider reported a problem of its own")
            }
            "invalid_scope" => Failure::failed(
                "the identity provider refused a scope. Check SIDELIGHT_OIDC_SCOPES and the scopes this client may ask for",
            ),
            _ => Failure::failed("the identity provider refused the request"),
        });
    }
    let code = field("code").ok_or(Failure::failed("the reply has no code"))?;
    let (person, role) = identity.oidc.finish(code, nonce, verifier).await?;
    let previous = cookie(headers, identity.cookie_name());
    identity
        .sign_in(person, role, previous)
        .map_err(|_| Failure::unavailable("the server could not store the session"))
}

fn session_only() -> Response {
    problem(
        403,
        "forbidden",
        "Only someone signed in to the web page can do this.",
    )
}
async fn logout(State(s): State<Shared>, who: Caller) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    let Some(session) = who.session else {
        return session_only();
    };
    let mut res = match identity.revoke(|s| s.hash == session) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    };
    res.headers_mut().append(
        header::SET_COOKIE,
        identity.clear_cookie(identity.cookie_name()),
    );
    res
}

async fn desktop_token(State(s): State<Shared>, who: Caller) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    let Some(key) = who.session else {
        return session_only();
    };
    let value = random_id();
    let granted = identity.grant(|book| {
        // It may have ended since the request was let in.
        let session = book.sessions.iter_mut().find(|s| s.hash == key)?;
        let expires_at = session.expires_at.min(Utc::now() + DESKTOP);
        session.desktop = Some(Desktop {
            hash: hash(&value),
            expires_at,
        });
        Some(expires_at)
    });
    match granted {
        Ok(Some(expires_at)) => Json(json!({"token":value,"expiresAt":expires_at})).into_response(),
        Ok(None) => signed_out(),
        Err(_) => storage_error(),
    }
}

async fn users(State(s): State<Shared>) -> Response {
    let Some(identity) = &s.identity else {
        return Json(json!({"users":[]})).into_response();
    };
    let Ok(counts) = devices::owned(&s) else {
        return storage_error();
    };
    let now = Utc::now();
    let linked = s.links.people();
    let book = identity.lock().clone();
    let mut users = book.users;
    users.sort_by_cached_key(|u| (u.person.name.to_lowercase(), u.person.id.clone()));
    let rows: Vec<_> = users
        .iter()
        .map(|user| {
            let id = &user.person.id;
            let mut row = json!(user);
            row["deviceCount"] = json!(counts.get(id).copied().unwrap_or_default());
            let mut sessions = book.sessions.iter();
            let signed_in = sessions.any(|s| s.user_id == *id && s.expires_at > now);
            row["signedIn"] = json!(signed_in || linked.contains(id));
            row
        })
        .collect();
    Json(json!({"users":rows})).into_response()
}

fn known<'a>(s: &'a Shared, id: &str) -> Option<&'a Identity> {
    s.identity.as_ref().filter(|x| x.name(id).is_some())
}
fn unknown() -> Response {
    problem(404, "user_not_found", "This person hasn't signed in yet.")
}

/// Offboarding. The devices go without a word about them. The record goes
/// last, so that after a crash or a refusal the same request can go on.
async fn remove(State(s): State<Shared>, who: Caller, Param(id): Param<String>) -> Response {
    let Some(identity) = known(&s, &id) else {
        return unknown();
    };
    if who.id() == Some(&id) {
        return problem(
            409,
            "own_account",
            "Another admin has to remove your account.",
        );
    }
    if end(&s, identity, &id).is_err() {
        return storage_error();
    }
    // They may have signed in again since, if the provider still lets them.
    let forget = || {
        identity
            .grant(|book| {
                book.users.retain(|u| u.person.id != id);
                book.sessions.retain(|s| s.user_id != id);
                Some(())
            })
            .and_then(|_| s.links.revoke_person(&id))
    };
    Removal::answer(devices::remove_all_of(&s, &who, &id, forget).await)
}

async fn sign_out(State(s): State<Shared>, Param(id): Param<String>) -> Response {
    let Some(identity) = known(&s, &id) else {
        return unknown();
    };
    match end(&s, identity, &id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}
/// Every session and linked computer of theirs. The second goes even if the
/// first can't be stored.
fn end(s: &Shared, identity: &Identity, id: &str) -> Result<()> {
    let sessions = identity.revoke(|s| s.user_id == id);
    sessions.and(s.links.revoke_person(id))
}
