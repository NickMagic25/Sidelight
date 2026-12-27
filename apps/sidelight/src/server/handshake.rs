//! Getting a link, and unlocking management for an hour.
//!
//! With an identity provider the person says yes in the browser, whose page comes back to a one-time address on this
//! computer with a short-lived code. The code alone is no use: only the verifier that never left this app turns it into
//! a token. With an owner token, the token is sent once and never kept.
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use futures::channel::oneshot;
use futures::stream::FuturesUnordered;
use rand::RngCore;
use reqwest::Method;
use rust_i18n::t;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use zeroize::{Zeroize, Zeroizing};

use super::request::{Call, send};
use super::vault::Vault;
use super::{Access, Error, Linked, Management, Mode, Origin, Record, Result, plain, safe_id};
use crate::enrollment::{Private, valid_token};

/// How long the person has to answer in the browser.
const PATIENCE: Duration = Duration::from_secs(600);
/// How long one visitor to the one-time address may take, and how much it may say.
const VISIT: Duration = Duration::from_secs(5);
const VISIT_LIMIT: usize = 8 * 1024;
/// Browsers open spare connections and leave them silent; more than this at once wait their turn.
const VISITORS: usize = 16;

/// 32 random bytes as 64 hexadecimal characters.
pub(super) fn secret() -> Private {
    let mut bytes = Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(&mut *bytes);
    hex::encode(bytes.as_slice()).into()
}

#[derive(Deserialize)]
struct About {
    version: u32,
    mode: Mode,
}

/// How the server signs people in, and whether it knows links at all.
pub async fn look(origin: &Origin) -> Result<Mode> {
    match send::<About>(origin, None, Call::get(&["auth", "link"])).await {
        Ok(About { version: 1, mode }) => Ok(mode),
        Ok(_) => Err(Error::TooOld),
        // An older server answers every private route with 401, and an unknown one with 404.
        Err(Error::Refused(refusal))
            if matches!(refusal.code.as_str(), "unauthorized" | "not_found") =>
        {
            Err(Error::TooOld)
        }
        Err(error) => Err(error),
    }
}

/// What a person approves in the browser.
enum Purpose<'a> {
    Link { name: &'a str },
    Manage { id: &'a str },
}

/// A one-time address on this computer, waiting for the browser to come back to it.
struct Waiting {
    listener: TcpListener,
    port: u16,
    state: Private,
    verifier: Private,
}

enum Came {
    Approved(Private),
    Denied,
}

impl Waiting {
    async fn start() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| Error::Browser)?;
        let port = listener.local_addr().map_err(|_| Error::Browser)?.port();
        Ok(Self {
            listener,
            port,
            state: secret(),
            verifier: secret(),
        })
    }

    /// The web page to open. What follows the `#` stays in the browser.
    fn page(&self, origin: &Origin, purpose: &Purpose<'_>) -> String {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.0.as_bytes()));
        let (kind, what, value) = match purpose {
            Purpose::Link { name } => ("link", "name", *name),
            Purpose::Manage { id } => ("manage", "link", *id),
        };
        let value: String = value
            .bytes()
            .map(|b| match b.is_ascii_alphanumeric() {
                true => char::from(b).to_string(),
                false => format!("%{b:02X}"),
            })
            .collect();
        let state = self.state.0.as_str();
        origin.page(&format!(
            "{kind}?port={}&state={state}&challenge={challenge}&{what}={value}",
            self.port
        ))
    }

    /// The first visitor with our state. Everyone else is turned away and changes nothing.
    async fn answer(&self) -> Result<Came> {
        let mut visits = FuturesUnordered::new();
        loop {
            tokio::select! {
                Some(came) = visits.next(), if !visits.is_empty() => {
                    if let Some(came) = came {
                        return Ok(came);
                    }
                }
                visitor = self.listener.accept(), if visits.len() < VISITORS => match visitor {
                    Ok((stream, _)) => visits.push(async {
                        timeout(VISIT, self.visit(stream)).await.ok().flatten()
                    }),
                    // One that hung up first, or no room for another just now.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
            }
        }
    }

    async fn visit(&self, mut stream: TcpStream) -> Option<Came> {
        let mut head = Zeroizing::new(Vec::with_capacity(VISIT_LIMIT));
        while !head.windows(4).any(|end| end == b"\r\n\r\n") {
            if head.len() == VISIT_LIMIT {
                return None;
            }
            let room = (VISIT_LIMIT - head.len()) as u64;
            let read = (&mut stream).take(room).read_buf(&mut *head).await.ok()?;
            if read == 0 {
                return None;
            }
        }
        let came = self.reads(&head);
        let (status, words) = match &came {
            Some(Came::Approved(_)) => ("200 OK", t!("server_browser_done")),
            Some(Came::Denied) => ("200 OK", t!("server_browser_denied")),
            None => ("404 Not Found", t!("server_browser_other")),
        };
        // An answer that counts still counts if the browser has gone and can't be told.
        let _ = stream.write_all(reply(status, &words).as_bytes()).await;
        let _ = stream.shutdown().await;
        came
    }

    /// What a request says, if it's the one we're waiting for: `GET /callback` with exactly our state and one answer.
    fn reads(&self, head: &[u8]) -> Option<Came> {
        let head = std::str::from_utf8(head).ok()?;
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target, version) = (first.next()?, first.next()?, first.next()?);
        if method != "GET" || !version.starts_with("HTTP/1.") || first.next().is_some() {
            return None;
        }
        // A page elsewhere that points its own name at this computer sends that name.
        let mut hosts = lines.filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then(|| value.trim())
        });
        if hosts.next()? != format!("127.0.0.1:{}", self.port) || hosts.next().is_some() {
            return None;
        }
        let (mut code, mut denied, mut state) = (None, false, None);
        for pair in target.strip_prefix("/callback?")?.split('&') {
            match pair.split_once('=')? {
                ("code", value) if code.is_none() => code = Some(value),
                ("error", "denied") if !denied => denied = true,
                ("state", value) if state.is_none() => state = Some(value),
                _ => return None,
            }
        }
        if !bool::from(state?.as_bytes().ct_eq(self.state.0.as_bytes())) {
            return None;
        }
        match (code, denied) {
            (None, true) => Some(Came::Denied),
            (Some(code), false) => {
                let code = Private::from(code.to_owned());
                valid_token(&code).then_some(Came::Approved(code))
            }
            _ => None,
        }
    }
}

/// The small page the browser ends on. It loads nothing and keeps its address to itself.
fn reply(status: &str, words: &str) -> String {
    let words = words
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>Sidelight</title><style>:root{{color-scheme:light dark}}body{{font:17px/1.5 system-ui,sans-serif;\
         max-width:28em;margin:20vh auto;padding:0 1.5em;text-align:center}}</style></head>\
         <body><p>{words}</p></body></html>"
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    )
}

/// Asks in the browser, and gives back the code with the verifier that makes it worth something.
async fn ask(
    origin: &Origin,
    purpose: Purpose<'_>,
    open: impl FnOnce(&str) -> bool,
    patience: Duration,
) -> Result<serde_json::Value> {
    let waiting = Waiting::start().await?;
    if !open(&waiting.page(origin, &purpose)) {
        return Err(Error::Browser);
    }
    match timeout(patience, waiting.answer()).await {
        Ok(came) => match came? {
            Came::Approved(code) => {
                Ok(json!({"code": code.0.as_str(), "verifier": waiting.verifier.0.as_str()}))
            }
            Came::Denied => Err(Error::Denied),
        },
        Err(_) => Err(Error::TimedOut),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Granted {
    #[serde(default)]
    id: String,
    token: String,
    expires_at: DateTime<Utc>,
}

impl Drop for Granted {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

impl Granted {
    /// The token, if it's one the server could have meant.
    fn token(&self) -> Result<Private> {
        let token = Private::from(self.token.clone());
        valid_token(&token).then_some(token).ok_or(Error::Unknown)
    }
}

/// What the person gives for a link or an hour of management.
pub enum Proof<F> {
    /// Opens the browser at an address, and says whether it could.
    Browser(F),
    /// Used once, and dropped with this.
    OwnerToken(Private),
}

/// A 401 to the owner token is about that token, not a link.
fn owner(error: Error) -> Error {
    match error {
        Error::Ended(_) => Error::Token,
        error => error,
    }
}

/// Links this computer, called `name` in the server's list, and saves the link. One the computer can't save is ended
/// again on the server.
///
/// `cancelled` (sent or dropped) ends the wait for the browser at once. A token that's being fetched still comes, as the
/// server may have the link by then: it's ended there again, and not saved.
pub async fn link(
    origin: Origin,
    name: &str,
    proof: Proof<impl FnOnce(&str) -> bool>,
    vault: &Vault,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<Linked> {
    let name = match plain(name, 60) {
        name if name.is_empty() => "Sidelight".to_owned(),
        name => name,
    };
    let (mode, granted): (Mode, Granted) = match proof {
        Proof::Browser(open) => {
            let body = tokio::select! {
                biased;
                body = ask(&origin, Purpose::Link { name: &name }, open, PATIENCE) => body?,
                _ = &mut cancelled => return Err(Error::Denied),
            };
            let call = Call::change(Method::POST, &["auth", "link", "token"]).json(&body);
            (Mode::Oidc, send(&origin, None, call).await?)
        }
        Proof::OwnerToken(token) => {
            if !valid_token(&token) {
                return Err(Error::Token);
            }
            let call =
                Call::change(Method::POST, &["auth", "link", "owner"]).json(&json!({"name": name}));
            let bearer = Some((Access::Everyday, &token));
            let granted = send(&origin, bearer, call).await.map_err(owner)?;
            (Mode::Token, granted)
        }
    };
    let token = granted.token()?;
    if !safe_id(&granted.id) {
        return Err(Error::Unknown);
    }
    let record = Record {
        origin,
        id: granted.id.clone(),
        name,
        mode,
        expires: granted.expires_at,
    };
    let linked = Linked::new(record, token.clone());
    // Asked as the last thing before it's written: a cancelled one never replaces the link of a later try.
    let wanted = || matches!(cancelled.try_recv(), Ok(None));
    let why = match vault.save_if(&linked.record, &token, wanted) {
        Ok(true) => return Ok(linked),
        Ok(false) => Error::Denied,
        Err(_) => Error::Vault,
    };
    // Nobody could use it, so don't leave it in the server's list.
    if let Err(error) = super::api::unlink(&linked).await {
        log::warn!("A link nobody has stays on the server: {error:?}");
    }
    Err(why)
}

/// Ends a link that was cancelled as it was saved, here and on the server. One made since stays.
pub async fn disown(linked: &Linked, vault: &Vault) {
    if let Err(error) = vault.forget(&linked.record) {
        log::warn!("A cancelled link couldn't be removed: {error}");
    }
    if let Err(error) = super::api::unlink(linked).await {
        log::warn!("A cancelled link stays on the server: {error:?}");
    }
}

/// Unlocks management for this link, for an hour at most.
pub async fn manage(
    linked: &Linked,
    proof: Proof<impl FnOnce(&str) -> bool>,
) -> Result<Management> {
    let Record { origin, id, .. } = &linked.record;
    let granted: Granted = match proof {
        Proof::Browser(open) => {
            let body = ask(origin, Purpose::Manage { id }, open, PATIENCE).await?;
            let call = Call::change(Method::POST, &["auth", "manage", "token"]).json(&body);
            linked.session(Access::Everyday)?.send(call).await?
        }
        Proof::OwnerToken(token) => {
            if !valid_token(&token) {
                return Err(Error::Token);
            }
            let call = Call::change(Method::POST, &["auth", "manage", "owner"])
                .json(&json!({"linkId": id}));
            let bearer = Some((Access::Management, &token));
            send(origin, bearer, call).await.map_err(owner)?
        }
    };
    Ok(Management::new(granted.token()?, granted.expires_at))
}

#[cfg(test)]
mod tests;
