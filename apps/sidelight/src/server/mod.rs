//! The self-hosted server this app is linked to: another way to see and do what its web page does.
//!
//! `handshake` gets a link, `vault` keeps it, `request` carries every call, `api` names the everyday ones and `manage`
//! those of the management screens. Everything works from the origin the person typed. An address in a reply is never
//! followed.
pub mod api;
pub mod handshake;
pub mod manage;
pub mod request;
pub mod transfer;
pub mod vault;

#[cfg(test)]
pub(crate) mod stand_in;

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::enrollment::{self, Private};
use request::Session;

/// The server's address as the person typed it: HTTPS, a name and maybe a port, nothing else.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin(Url);

impl Origin {
    pub fn parse(typed: &str) -> Option<Self> {
        enrollment::server_origin(typed.trim()).map(|(url, _)| Self(url))
    }

    /// `https://name` or `https://name:port`, as it's kept and shown.
    pub fn text(&self) -> String {
        self.0.origin().ascii_serialization()
    }

    /// The name alone, for a title.
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }

    /// The web page, opened at `fragment` (which never reaches the server or its logs).
    fn page(&self, fragment: &str) -> String {
        format!("{}/#{fragment}", self.text())
    }

    #[cfg(test)]
    pub(crate) fn loopback(port: u16) -> Self {
        Self(Url::parse(&format!("http://127.0.0.1:{port}")).unwrap())
    }
}

// Addresses and device names stay out of diagnostics, as in the Apple TV copy.
impl fmt::Debug for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Origin([private])")
    }
}

/// How the server signs people in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Through an identity provider, in the browser.
    Oidc,
    /// With the one owner token.
    Token,
}

/// Which of the two credentials a call goes out with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The link itself: looking, and everyday installs and refreshes.
    Everyday,
    /// The hour-long one: accounts, users, signing files, sources and device setup.
    Management,
}

/// A refusal the server explained. Nothing changed.
#[derive(Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    /// The server's own words, cleaned and cut short. May be empty.
    pub message: String,
}

impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Its message can name a device or an app.
        f.debug_tuple("Refusal").field(&self.code).finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The address isn't a plain HTTPS one.
    Address,
    /// The owner token isn't 64 hexadecimal characters, or isn't this server's.
    Token,
    /// The server has no links: it's older than this app.
    TooOld,
    /// "Don't allow" on the web page.
    Denied,
    /// Nobody answered on the web page in time.
    TimedOut,
    /// The browser couldn't be opened, or this computer couldn't listen for its answer.
    Browser,
    /// The link couldn't be saved, or read, on this computer.
    Vault,
    /// A chosen file couldn't be read.
    File,
    /// The credential no longer works (401). For `Everyday`, the link has ended.
    Ended(Access),
    /// It needs the management token, and this wasn't sent with one that covers it.
    ManageRequired,
    /// A refusal the server explained. Nothing changed.
    Refused(Refusal),
    /// No usable answer, and nothing can have changed.
    Unreachable,
    /// No usable answer, and the change may have been made. Look before trying again.
    Unknown,
}

impl Error {
    /// The code of a refusal the server explained.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Refused(refusal) => Some(&refusal.code),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// What's saved about the link in the data folder. The link token is in the `vault`, not here.
#[derive(Clone, PartialEq, Eq)]
pub struct Record {
    pub origin: Origin,
    /// The link's ID on the server, not a secret.
    pub id: String,
    /// What this computer is called in the server's list.
    pub name: String,
    pub mode: Mode,
    pub expires: DateTime<Utc>,
}

impl Record {
    /// The same link on the same server.
    pub fn is(&self, other: &Self) -> bool {
        self.origin == other.origin && self.id == other.id
    }
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Record([private])")
    }
}

/// The management token, in memory only. Its copies are one: locking takes it from whatever is under way too.
#[derive(Clone, Debug)]
pub struct Management {
    token: Arc<Mutex<Option<Private>>>,
    pub expires: DateTime<Utc>,
}

impl Management {
    pub(super) fn new(token: Private, expires: DateTime<Utc>) -> Self {
        let token = Arc::new(Mutex::new(Some(token)));
        Self { token, expires }
    }

    fn token(&self) -> Option<Private> {
        let held = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        held.clone().filter(|_| self.expires > Utc::now())
    }

    /// For previews and tests, which ask no server.
    pub fn made_up(expires: DateTime<Utc>) -> Self {
        Self::new("0".repeat(64).into(), expires)
    }
}

/// A link ready to use, with management if it's unlocked.
#[derive(Clone, Debug)]
pub struct Linked {
    pub record: Record,
    token: Private,
    management: Option<Management>,
}

impl Linked {
    pub fn new(record: Record, token: Private) -> Self {
        Self {
            record,
            token,
            management: None,
        }
    }

    /// Calls go out through this. `ManageRequired` if management is locked, without asking the server.
    pub fn session(&self, access: Access) -> Result<Session> {
        let token = match access {
            Access::Everyday => self.token.clone(),
            Access::Management => self.management_token().ok_or(Error::ManageRequired)?,
        };
        Ok(Session::new(self.record.origin.clone(), access, token))
    }

    /// The management token, while it lasts.
    pub fn management(&self) -> Option<&Management> {
        self.management
            .as_ref()
            .filter(|held| held.token().is_some())
    }

    /// Its token, for pairing a device: that has connections of its own.
    pub fn management_token(&self) -> Option<Private> {
        self.management.as_ref()?.token()
    }

    /// A copy whose management token outlives `lock`, and the hour by this computer's clock: for telling the server what
    /// ends with it. Whether the token still counts is for the server to say.
    pub fn apart(&self) -> Self {
        let own = |held: &Management| {
            let token = held.token.lock().unwrap_or_else(PoisonError::into_inner);
            let expires = held.expires.max(Utc::now() + chrono::Duration::minutes(1));
            Some(Management::new(token.clone()?, expires))
        };
        Self {
            management: self.management.as_ref().and_then(own),
            ..self.clone()
        }
    }

    pub fn unlock(&mut self, management: Management) {
        self.management = Some(management);
    }

    /// Forgets the management token, here and in every copy of this link, wiping it from memory once no call is using it.
    pub fn lock(&mut self) {
        if let Some(held) = self.management.take() {
            let mut token = held.token.lock().unwrap_or_else(PoisonError::into_inner);
            *token = None;
        }
    }
}

/// Text from the server on one line of ours: nothing that breaks it or turns the words round it.
pub fn plain(text: &str, limit: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    *c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .take(limit)
        .collect();
    text.trim().to_owned()
}

/// An ID we put in a path: the server's are hexadecimal, or short words for devices named in its settings.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !id.bytes().all(|b| b == b'.')
}
