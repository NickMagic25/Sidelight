//! Computers whose desktop app is linked to this server, for 30 days each, and
//! the short time in which one may also manage what is sensitive. Links are
//! saved, as hashes. Codes and management tokens live in memory alone.
//!
//! Whoever holds this lock may take the identity's, never the other way round.
use super::{Identity, Person, Role, hash, off, session_only};
use crate::{
    Shared,
    auth::{Caller, Via, manage_required, signed_out},
    invalid, problem, random_id, storage_error, valid_id, write_json,
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as Param, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

pub(super) const LIFE: TimeDelta = TimeDelta::days(30);
const MANAGE: TimeDelta = TimeDelta::hours(1);
const CODE: TimeDelta = TimeDelta::minutes(2);
pub(super) const MAX_LINKS: usize = 10;
const MAX_CODES: usize = 5;
const MAX_BODY: usize = 2048;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Link {
    pub id: String,
    pub hash: String,
    /// None for the one owner of a server without an identity provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub name: String,
    /// The role of the session that approved it, which it never exceeds.
    pub role: Role,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// Written once a day at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Book {
    /// How people got in when these were made. Links don't outlast a change.
    access: String,
    pub links: Vec<Link>,
}
enum Purpose {
    Link { name: String },
    Manage { link_id: String },
}
pub(super) struct Code {
    hash: String,
    purpose: Purpose,
    challenge: String,
    /// The session that approved it, by its stored hash.
    session: String,
    user_id: String,
    pub expires_at: DateTime<Utc>,
}
pub(super) struct Management {
    hash: String,
    link_id: String,
    /// None if the owner token made it.
    session: Option<String>,
    role: Role,
    pub expires_at: DateTime<Utc>,
}
#[derive(Default)]
pub(super) struct Held {
    pub book: Book,
    pub codes: Vec<Code>,
    pub managing: Vec<Management>,
}
impl Held {
    fn link(&self, id: &str) -> Option<&Link> {
        let now = Utc::now();
        let mut links = self.book.links.iter();
        links.find(|l| l.id == id && l.expires_at > now)
    }
    /// The code, which this uses up whatever comes of it.
    fn burn(&mut self, code: &str) -> Option<Code> {
        let key = hash(code);
        let at = self.codes.iter().position(|c| c.hash == key)?;
        let code = self.codes.remove(at);
        (code.expires_at > Utc::now()).then_some(code)
    }
}

pub struct Links {
    path: PathBuf,
    held: Mutex<Held>,
    /// Told of every change that may have ended a link or its management.
    changed: watch::Sender<()>,
    /// A save failed, so the file may still hold a link that has ended.
    unsaved: AtomicBool,
}

enum Refused {
    Code,
    TooMany,
    Unknown,
    Management,
    SignedOut,
    Storage,
}
impl From<anyhow::Error> for Refused {
    fn from(_: anyhow::Error) -> Self {
        Self::Storage
    }
}
impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::Code => problem(
                400,
                "code_invalid",
                "This approval was already used or took too long. Start again in the Sidelight app.",
            ),
            Self::TooMany => problem(
                409,
                "too_many_links",
                "You already have 10 linked computers. Remove one, then try again.",
            ),
            Self::Unknown => problem(404, "not_found", "This computer isn't linked to you."),
            Self::Management => manage_required(),
            Self::SignedOut => signed_out(),
            Self::Storage => storage_error(),
        }
    }
}
type Answer<T> = std::result::Result<T, Refused>;

struct Granted {
    id: String,
    token: String,
    expires_at: DateTime<Utc>,
}

fn lower(a: Role, b: Role) -> Role {
    if a == Role::Admin { b } else { a }
}
/// What a link may be called. A page shows it before anyone has approved it.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && name.chars().count() <= 60
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}')
        })
}
fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
fn proves(verifier: &str, challenge: &str) -> bool {
    let made = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    valid_id(verifier) && bool::from(made.as_bytes().ct_eq(challenge.as_bytes()))
}
/// When the session ends, if it hasn't, and its role.
fn session(identity: &Identity, key: &str) -> Option<(DateTime<Utc>, Role)> {
    let now = Utc::now();
    let book = identity.lock();
    let mut sessions = book.sessions.iter();
    let session = sessions.find(|s| s.hash == key && s.expires_at > now)?;
    Some((session.expires_at, session.role))
}

impl Links {
    /// `token` is the owner's, which decides who gets in without a provider.
    pub fn open(state: &Path, identity: Option<&Identity>, token: &str) -> Result<Self> {
        let path = state.join("links.json");
        let mut book: Book = if path.try_exists()? {
            fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                .context("cannot read links.json, the record of linked computers")?
        } else {
            Book::default()
        };
        let access = match identity {
            Some(identity) => format!("oidc:{}", identity.oidc.settings.access()),
            None => format!("token:{}", hash(token)),
        };
        if book.access != access {
            book.links.clear();
            book.access = access;
        }
        // A crash while someone was removed may have left theirs behind.
        if let Some(identity) = identity {
            let people = identity.lock();
            let known = |id: &String| people.person(id).is_some();
            book.links.retain(|l| l.user_id.as_ref().is_some_and(known));
        }
        let links = Self {
            path,
            held: Mutex::default(),
            changed: watch::Sender::new(()),
            unsaved: AtomicBool::new(false),
        };
        links.save(&mut book)?;
        links.lock().book = book;
        Ok(links)
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap()
    }
    fn save(&self, book: &mut Book) -> Result<()> {
        let now = Utc::now();
        book.links.retain(|l| l.expires_at > now);
        let saved = write_json(&self.path, book);
        self.unsaved.store(saved.is_err(), Ordering::Relaxed);
        saved
    }
    /// Tries a save that failed once more, if there was one. Until it works, a
    /// link that has ended would be back after a restart.
    pub fn settle(&self) -> Result<()> {
        self.settled(&mut self.lock())
    }
    fn settled(&self, held: &mut Held) -> Result<()> {
        if self.unsaved.load(Ordering::Relaxed) {
            self.save(&mut held.book)?;
        }
        Ok(())
    }
    /// Ending one counts at once, even if storage fails and the caller has to
    /// hear that it may come back after a restart.
    fn revoke(&self, held: &mut Held, ended: impl Fn(&Link) -> bool) -> Result<()> {
        held.book.links.retain(|l| !ended(l));
        let kept: HashSet<_> = held.book.links.iter().map(|l| l.id.clone()).collect();
        held.managing.retain(|m| kept.contains(&m.link_id));
        self.changed.send_replace(());
        self.save(&mut held.book)
    }
    /// Their sessions have to end first, or one could make another link.
    pub(super) fn revoke_person(&self, id: &str) -> Result<()> {
        let held = &mut *self.lock();
        held.codes.retain(|c| c.user_id != id);
        self.revoke(held, |l| l.user_id.as_deref() == Some(id))
    }
    /// Everyone with a linked computer.
    pub(super) fn people(&self) -> HashSet<String> {
        let now = Utc::now();
        let held = self.lock();
        let live = held.book.links.iter().filter(|l| l.expires_at > now);
        live.filter_map(|l| l.user_id.clone()).collect()
    }

    /// Whom a stored hash lets in now, by a link or its management token.
    fn find(&self, held: &Held, identity: Option<&Identity>, key: &str) -> Option<Caller> {
        let now = Utc::now();
        let links = &held.book.links;
        let (link, via, mut role, until) =
            if let Some(link) = links.iter().find(|l| l.hash == key && l.expires_at > now) {
                (link, Via::Link, link.role, link.expires_at)
            } else {
                let mut all = held.managing.iter();
                let token = all.find(|m| m.hash == key && m.expires_at > now)?;
                if let Some(key) = &token.session {
                    session(identity?, key)?;
                }
                let link = held.link(&token.link_id)?;
                let role = lower(token.role, link.role);
                (link, Via::Management, role, token.expires_at)
            };
        let user: Option<Person> = match (&link.user_id, identity) {
            (None, None) => None,
            (Some(id), Some(identity)) => {
                let people = identity.lock();
                let user = people.users.iter().find(|u| u.person.id == *id)?;
                role = lower(role, user.role);
                Some(user.person.clone())
            }
            // Made in the other mode.
            _ => return None,
        };
        let until = until.min(link.expires_at);
        Some(Caller::linked(
            via,
            user,
            role,
            link.id.clone(),
            key.into(),
            until,
        ))
    }
    /// The caller behind a link or management token.
    pub fn caller(&self, identity: Option<&Identity>, value: &str) -> Option<Caller> {
        if !valid_id(value) {
            return None;
        }
        let held = &mut *self.lock();
        let caller = self.find(held, identity, &hash(value))?;
        let now = Utc::now();
        let mut links = held.book.links.iter_mut();
        let link = links.find(|l| Some(&l.id) == caller.link.as_ref())?;
        let today = |at: DateTime<Utc>| at.date_naive() == now.date_naive();
        if !link.last_used_at.is_some_and(today) {
            link.last_used_at = Some(now);
            // Only for the list. It must not keep anyone out.
            let _ = self.save(&mut held.book);
        }
        Some(caller)
    }
    /// Whether what the caller showed still lets them in, with that role.
    pub fn current(&self, identity: Option<&Identity>, who: &Caller) -> bool {
        let Some(key) = &who.token else {
            return false;
        };
        let now = self.find(&self.lock(), identity, key);
        now.is_some_and(|now| now.via == who.via && lower(who.role, now.role) == who.role)
    }
    /// Waits until `current` no longer holds.
    pub async fn ended(&self, identity: Option<&Identity>, who: &Caller) {
        let left = who.until.map_or(TimeDelta::zero(), |at| at - Utc::now());
        let expired = tokio::time::sleep(left.to_std().unwrap_or_default());
        let revoked = async {
            let mut links = self.changed.subscribe();
            // Management ends with its session, and a role with a sign-in.
            let mut people = identity.map(|people| people.changed.subscribe());
            while self.current(identity, who) {
                let people = async {
                    match &mut people {
                        Some(people) => drop(people.changed().await),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    _ = links.changed() => {}
                    () = people => {}
                }
            }
        };
        tokio::select! {
            () = expired => {}
            () = revoked => {}
        }
    }

    fn room(held: &Held, user: Option<&str>) -> Answer<()> {
        let now = Utc::now();
        let links = held.book.links.iter();
        let mine = links.filter(|l| l.user_id.as_deref() == user && l.expires_at > now);
        if mine.count() >= MAX_LINKS {
            return Err(Refused::TooMany);
        }
        Ok(())
    }
    /// The link counts only once it is stored.
    fn add(
        &self,
        held: &mut Held,
        user_id: Option<String>,
        role: Role,
        name: String,
    ) -> Answer<Granted> {
        Self::room(held, user_id.as_deref())?;
        let (id, token, now) = (random_id(), random_id(), Utc::now());
        let expires_at = now + LIFE;
        let mut next = held.book.clone();
        next.links.push(Link {
            id: id.clone(),
            hash: hash(&token),
            user_id,
            name,
            role,
            created_at: now,
            expires_at,
            last_used_at: None,
        });
        self.save(&mut next)?;
        held.book = next;
        Ok(Granted {
            id,
            token,
            expires_at,
        })
    }
    /// A newer one replaces the link's last.
    fn unlock(
        &self,
        held: &mut Held,
        link: Link,
        session: Option<String>,
        role: Role,
        until: DateTime<Utc>,
    ) -> Granted {
        let (token, now) = (random_id(), Utc::now());
        let expires_at = (now + MANAGE).min(until).min(link.expires_at);
        let old = |m: &Management| m.link_id == link.id || m.expires_at <= now;
        held.managing.retain(|m| !old(m));
        held.managing.push(Management {
            hash: hash(&token),
            link_id: link.id.clone(),
            session,
            role: lower(role, link.role),
            expires_at,
        });
        self.changed.send_replace(());
        Granted {
            id: link.id,
            token,
            expires_at,
        }
    }

    fn approve(&self, identity: &Identity, who: &Caller, ask: Approve) -> Answer<Value> {
        let (Some(key), Some(user_id)) = (&who.session, who.id()) else {
            return Err(Refused::SignedOut);
        };
        let held = &mut *self.lock();
        let (purpose, challenge) = match ask {
            Approve::Link { name, challenge } => {
                Self::room(held, Some(user_id))?;
                (Purpose::Link { name }, challenge)
            }
            Approve::Manage { link_id, challenge } => {
                let link = held.link(&link_id).ok_or(Refused::Unknown)?;
                if link.user_id.as_deref() != Some(user_id) {
                    return Err(Refused::Unknown);
                }
                (Purpose::Manage { link_id }, challenge)
            }
        };
        let (until, _) = session(identity, key).ok_or(Refused::SignedOut)?;
        let (code, now) = (random_id(), Utc::now());
        let expires_at = (now + CODE).min(until);
        held.codes.retain(|c| c.expires_at > now);
        // The oldest come first.
        let mine = |c: &Code| c.user_id == user_id;
        while held.codes.iter().filter(|c| mine(c)).count() >= MAX_CODES {
            let Some(oldest) = held.codes.iter().position(mine) else {
                break;
            };
            held.codes.remove(oldest);
        }
        held.codes.push(Code {
            hash: hash(&code),
            purpose,
            challenge,
            session: key.clone(),
            user_id: user_id.into(),
            expires_at,
        });
        Ok(json!({"code":code,"expiresAt":expires_at}))
    }
    fn redeem_link(&self, identity: &Identity, ask: &Redeem) -> Answer<Granted> {
        let held = &mut *self.lock();
        let code = held.burn(&ask.code).ok_or(Refused::Code)?;
        let Purpose::Link { name } = code.purpose else {
            return Err(Refused::Code);
        };
        if !ask.proves(&code.challenge) {
            return Err(Refused::Code);
        }
        // Checked under this lock. A sign-out that comes later finds the link.
        let (_, role) = session(identity, &code.session).ok_or(Refused::Code)?;
        self.add(held, Some(code.user_id), role, name)
    }
    fn redeem_management(
        &self,
        identity: &Identity,
        who: &Caller,
        ask: &Redeem,
    ) -> Answer<Granted> {
        let held = &mut *self.lock();
        let code = held.burn(&ask.code).ok_or(Refused::Code)?;
        let own = who.link.as_deref().ok_or(Refused::Code)?;
        if !matches!(&code.purpose, Purpose::Manage { link_id } if link_id == own)
            || !ask.proves(&code.challenge)
        {
            return Err(Refused::Code);
        }
        let (until, role) = session(identity, &code.session).ok_or(Refused::Code)?;
        let link = held.link(own).cloned().ok_or(Refused::SignedOut)?;
        Ok(self.unlock(held, link, Some(code.session), role, until))
    }

    /// Links a computer to the one owner. Returns its token.
    #[cfg(test)]
    pub(super) fn add_for_owner(&self, name: &str) -> String {
        let made = self.add(&mut self.lock(), None, Role::Admin, name.into());
        made.ok().unwrap().token
    }

    fn list(&self, who: &Caller) -> Value {
        let now = Utc::now();
        let held = self.lock();
        let links = held.book.links.iter();
        let rows: Vec<_> = links
            .filter(|l| l.user_id.as_deref() == who.id() && l.expires_at > now)
            .map(|l| {
                let mut row = json!({"id":l.id,"name":l.name,"createdAt":l.created_at,
                    "expiresAt":l.expires_at});
                if let Some(at) = l.last_used_at {
                    row["lastUsedAt"] = json!(at);
                }
                if who.link.as_ref() == Some(&l.id) {
                    row["current"] = json!(true);
                }
                row
            })
            .collect();
        json!({"links":rows})
    }
    fn remove(&self, who: &Caller, id: &str) -> Answer<()> {
        let held = &mut *self.lock();
        // A link that is gone may be one whose end wasn't stored.
        self.settled(held)?;
        let link = held.link(id).ok_or(Refused::Unknown)?;
        if link.user_id.as_deref() != who.id() {
            return Err(Refused::Unknown);
        }
        if who.via == Via::Link && who.link.as_deref() != Some(id) {
            return Err(Refused::Management);
        }
        Ok(self.revoke(held, |l| l.id == id)?)
    }
}

pub(super) fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/auth/link", get(about))
        .route("/api/v1/auth/link/approve", post(approve))
        .route("/api/v1/auth/link/token", post(redeem_link))
        .route("/api/v1/auth/link/owner", post(link_by_owner))
        .route("/api/v1/auth/manage/token", post(redeem_management))
        .route("/api/v1/auth/manage/owner", post(manage_by_owner))
        .route("/api/v1/auth/manage", delete(lock))
        .route("/api/v1/links", get(list))
        .route("/api/v1/links/{id}", delete(remove))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}
// So that a mode without the route can say so before it reads the body.
type Body<T> = std::result::Result<Json<T>, JsonRejection>;

#[derive(Deserialize)]
#[serde(
    tag = "purpose",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Approve {
    Link { name: String, challenge: String },
    Manage { link_id: String, challenge: String },
}
// Naming a code uses it up, whatever else is wrong with the request.
#[derive(Deserialize)]
struct Redeem {
    code: String,
    #[serde(default)]
    verifier: Value,
    #[serde(flatten)]
    unknown: serde_json::Map<String, Value>,
}
impl Redeem {
    fn proves(&self, challenge: &str) -> bool {
        let verifier = self.verifier.as_str().filter(|_| self.unknown.is_empty());
        verifier.is_some_and(|verifier| proves(verifier, challenge))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByOwner {
    name: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Unlock {
    link_id: String,
}

fn linked(answer: Answer<Granted>) -> Response {
    match answer {
        Ok(it) => {
            Json(json!({"id":it.id,"token":it.token,"expiresAt":it.expires_at})).into_response()
        }
        Err(refused) => refused.into_response(),
    }
}
fn unlocked(answer: Answer<Granted>) -> Response {
    match answer {
        Ok(it) => Json(json!({"token":it.token,"expiresAt":it.expires_at})).into_response(),
        Err(refused) => refused.into_response(),
    }
}

async fn about(State(s): State<Shared>) -> Json<Value> {
    let mode = if s.identity.is_some() {
        "oidc"
    } else {
        "token"
    };
    Json(json!({"version":1,"mode":mode}))
}
async fn approve(State(s): State<Shared>, who: Caller, body: Body<Approve>) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    if who.via != Via::Page || who.session.is_none() {
        return session_only();
    }
    let Ok(Json(ask)) = body else {
        return invalid();
    };
    let valid = match &ask {
        Approve::Link { name, challenge } => valid_name(name) && valid_challenge(challenge),
        Approve::Manage { link_id, challenge } => valid_id(link_id) && valid_challenge(challenge),
    };
    if !valid {
        return invalid();
    }
    match s.links.approve(identity, &who, ask) {
        Ok(code) => Json(code).into_response(),
        Err(refused) => refused.into_response(),
    }
}
/// Public: the code and its verifier are the proof.
async fn redeem_link(State(s): State<Shared>, body: Body<Redeem>) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    let Ok(Json(ask)) = body else {
        return invalid();
    };
    linked(s.links.redeem_link(identity, &ask))
}
async fn redeem_management(State(s): State<Shared>, who: Caller, body: Body<Redeem>) -> Response {
    let Some(identity) = &s.identity else {
        return off();
    };
    if who.via != Via::Link {
        return link_only();
    }
    let Ok(Json(ask)) = body else {
        return invalid();
    };
    unlocked(s.links.redeem_management(identity, &who, &ask))
}
/// Ends this computer's management, if any. Its link goes on.
async fn lock(State(s): State<Shared>, who: Caller) -> Response {
    if who.via != Via::Link {
        return link_only();
    }
    let held = &mut *s.links.lock();
    held.managing
        .retain(|m| Some(&m.link_id) != who.link.as_ref());
    s.links.changed.send_replace(());
    StatusCode::NO_CONTENT.into_response()
}
fn link_only() -> Response {
    problem(403, "forbidden", "Only a linked computer can do this.")
}
/// Why the owner token can't make a credential here, if it can't.
fn not_by_owner(s: &Shared, who: &Caller) -> Option<Response> {
    if s.identity.is_some() {
        return Some(problem(
            403,
            "use_browser",
            "People sign in to this server in a browser. Approve the computer there.",
        ));
    }
    (who.via != Via::OwnerToken).then(|| {
        problem(
            403,
            "forbidden",
            "Send the owner token as a bearer token to do this.",
        )
    })
}
async fn link_by_owner(State(s): State<Shared>, who: Caller, body: Body<ByOwner>) -> Response {
    if let Some(refused) = not_by_owner(&s, &who) {
        return refused;
    }
    let Ok(Json(ask)) = body else {
        return invalid();
    };
    if !valid_name(&ask.name) {
        return invalid();
    }
    linked(
        s.links
            .add(&mut s.links.lock(), None, Role::Admin, ask.name),
    )
}
async fn manage_by_owner(State(s): State<Shared>, who: Caller, body: Body<Unlock>) -> Response {
    if let Some(refused) = not_by_owner(&s, &who) {
        return refused;
    }
    let Ok(Json(ask)) = body else {
        return invalid();
    };
    let held = &mut *s.links.lock();
    let Some(link) = held.link(&ask.link_id).cloned() else {
        return Refused::Unknown.into_response();
    };
    let until = link.expires_at;
    unlocked(Ok(s.links.unlock(held, link, None, Role::Admin, until)))
}
async fn list(State(s): State<Shared>, who: Caller) -> Json<Value> {
    Json(s.links.list(&who))
}
async fn remove(State(s): State<Shared>, who: Caller, Param(id): Param<String>) -> Response {
    match s.links.remove(&who, &id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refused) => refused.into_response(),
    }
}
