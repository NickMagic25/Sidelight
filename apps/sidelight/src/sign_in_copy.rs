//! One explicit copy of a saved Apple sign-in to the owner's server, which then shares it with this computer. No
//! password is involved, and nothing on this computer changes.
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use reqwest::{Client, Method, header};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sidelight_store::{NotCopied, SignInCopy};
use zeroize::Zeroizing;

use crate::tv_sync::{self, Details, LIST_LIMIT, REPLY_LIMIT, answer};

/// The server gives Apple three minutes.
const PATIENCE: Duration = Duration::from_secs(195);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// What the other copy to a server can meet too. Its `Unknown` is this one's.
    Server(tv_sync::Error),
    /// Apple ended it, or this computer has only half of it.
    Ended,
    Unread,
    /// Made through an Anisette server or a Mac that isn't built in.
    Route,
    /// The server knows no copies, or not this kind of sign-in.
    TooOld,
    Exists,
    IdentityInUse,
    Team,
    Apple,
    Storage,
}

impl Error {
    /// The request could have taken effect. Check the server before retrying.
    pub const UNKNOWN: Self = Self::Server(tv_sync::Error::Unknown);
}

impl From<tv_sync::Error> for Error {
    fn from(error: tv_sync::Error) -> Self {
        match error {
            // The server's answer to a request it can't read
            tv_sync::Error::Pairing => Self::TooOld,
            error => Self::Server(error),
        }
    }
}

impl From<NotCopied> for Error {
    fn from(why: NotCopied) -> Self {
        match why {
            NotCopied::SignInAgain => Self::Ended,
            NotCopied::Unsupported => Self::Route,
            NotCopied::Unread => Self::Unread,
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    #[serde(default)]
    sign_in_copy: bool,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Reply {
    Ok { accounts: Vec<Account> },
    Error { code: String },
}

#[derive(Deserialize)]
struct Account {
    email: String,
    expired: bool,
}

impl Reply {
    /// Whether the server is signed in with `email`, once it has answered.
    fn signed_in(self, email: &str) -> Result<bool> {
        match self {
            Self::Ok { accounts } => Ok(accounts
                .iter()
                .any(|a| a.email.eq_ignore_ascii_case(email) && !a.expired)),
            Self::Error { code } => Err(match code.as_str() {
                "busy" => tv_sync::Error::Busy.into(),
                "sign_in_required" | "sign_in_expired" => Error::Ended,
                "sign_in_unsupported" | "invalid_request" => Error::TooOld,
                "account_exists" => Error::Exists,
                "identity_in_use" => Error::IdentityInUse,
                "team_pinned" => Error::Team,
                "apple_unavailable"
                | "anisette_unavailable"
                | "apple_refused"
                | "developer_refused"
                | "version_refused"
                | "account_locked"
                | "extra_step_required"
                | "computer_refused" => Error::Apple,
                "accounts_damaged" | "save_failed" | "no_space" | "not_configured" => {
                    Error::Storage
                }
                _ => Error::UNKNOWN,
            }),
        }
    }
}

async fn check(details: &Details, client: &Client, email: &str) -> Result<()> {
    // Nothing secret goes to a server that wouldn't know what to do with it.
    let request = details.request(client, Method::GET, "/api/v1/capabilities");
    let able: Capabilities = answer(request, REPLY_LIMIT, tv_sync::Error::Server).await?;
    if !able.sign_in_copy {
        return Err(Error::TooOld);
    }
    let request = details
        .request(client, Method::POST, "/api/v1/accounts")
        .json(&json!({"action": "accounts"}));
    let reply: Reply = answer(request, LIST_LIMIT, tv_sync::Error::Server).await?;
    match reply.signed_in(email) {
        Ok(false) => Ok(()),
        Ok(true) => Err(Error::Exists),
        // Only looked at so far
        Err(Error::UNKNOWN) => Err(tv_sync::Error::Server.into()),
        Err(error) => Err(error),
    }
}

#[derive(Serialize)]
struct Import<'a> {
    action: &'a str,
    #[serde(flatten)]
    copy: &'a SignInCopy,
}

/// Sends the sign-in saved for `email` in the data folder `dir`.
pub async fn send(details: Details, dir: PathBuf, email: String) -> Result<()> {
    let client = details.client()?;

    // Read first, as a sign-in that can't be copied needs no server. Dropping this future meanwhile sends nothing.
    let wanted = email.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        let copy = SignInCopy::of(&dir, &wanted)?;
        let import = Import {
            action: "import",
            copy: &copy,
        };
        serde_json::to_vec(&import)
            .map(Zeroizing::new)
            .map_err(|_| Error::Unread)
    })
    .await
    .map_err(|_| Error::Unread)??;

    check(&details, &client, &email).await?;
    let request = details
        .request(&client, Method::POST, "/api/v1/accounts")
        .header(header::CONTENT_TYPE, "application/json")
        .timeout(PATIENCE)
        .body(Bytes::from_owner(bytes));
    let reply: Reply = answer(request, LIST_LIMIT, tv_sync::Error::Unknown).await?;
    match reply.signed_in(&email)? {
        true => Ok(()),
        false => Err(Error::UNKNOWN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use sidelight_core::routes::{self, Route, Routes};
    use sidelight_store::{AccountStore, GsaAccount};
    use std::path::Path;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    const EMAIL: &str = "me@example.com";
    const SESSION: &str = "made-up-session";

    struct Desktop(PathBuf);

    impl Desktop {
        fn new() -> Self {
            let id = uuid::Uuid::new_v4();
            let dir = std::env::temp_dir().join(format!("sidelight-copy-{id}"));
            std::fs::create_dir(&dir).unwrap();
            let known = Routes::default();
            let route = Route {
                server: known.servers[1].clone(),
                identity: known.identities[0].clone(),
            };
            let mut identity = plist::Dictionary::new();
            let data = |bytes: &[u8]| plist::Value::Data(bytes.to_vec());
            identity.insert("keychain_identifier".into(), data(&[7; 16]));
            identity.insert("adi_pb".into(), data(b"made up"));
            let mut text = Vec::new();
            plist::to_writer_xml(&mut text, &identity).unwrap();
            let identity = routes::whole_identity(&text).unwrap();
            routes::place_identity(&dir, &route, &identity).unwrap();
            let text = String::from;
            let account = GsaAccount::new(
                EMAIL.into(),
                text("Me"),
                text("id"),
                SESSION.into(),
                text("TEAM000001"),
            );
            AccountStore::save_sign_in(&dir.join("accounts.json"), account, &route).unwrap();
            Self(dir)
        }

        fn saved(&self) -> Vec<u8> {
            std::fs::read(self.0.join("accounts.json")).unwrap()
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn reply(code: u16, body: Value) -> String {
        let body = body.to_string();
        format!(
            "HTTP/1.1 {code} Reply\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn able() -> String {
        reply(200, json!({"version": "v1", "signInCopy": true}))
    }

    fn accounts(rows: &[(&str, bool)]) -> String {
        let rows: Vec<_> = rows
            .iter()
            .map(|(email, expired)| json!({"id": email, "email": email, "teamId": "", "selected": true, "expired": expired}))
            .collect();
        reply(200, json!({"status": "ok", "accounts": rows}))
    }

    fn error(code: &str) -> String {
        reply(200, json!({"status": "error", "code": code}))
    }

    /// What came of a copy against these replies, and the body of each request. One too many or too few fails.
    async fn copy(dir: &Path, replies: Vec<String>) -> (Result<()>, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let serve = async {
            let mut bodies = Vec::new();
            for (step, reply) in replies.into_iter().enumerate() {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
                }
                let expected = match step {
                    0 => "GET /api/v1/capabilities HTTP/1.1\r\n",
                    _ => "POST /api/v1/accounts HTTP/1.1\r\n",
                };
                assert!(request.starts_with(expected));
                let token = "ab".repeat(32);
                assert!(request.contains(&format!("\r\nauthorization: Bearer {token}\r\n")));
                let length = request
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .map_or(0, |s| s.parse().unwrap());
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                bodies.push(String::from_utf8(body).unwrap());
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            bodies
        };
        let details = Details::loopback(port, "ab".repeat(32).into());
        timeout(Duration::from_secs(5), async {
            tokio::join!(send(details, dir.into(), EMAIL.into()), serve)
        })
        .await
        .expect("unexpected or missing client request")
    }

    #[tokio::test]
    async fn the_saved_sign_in_goes_once_and_stays_here() {
        let desktop = Desktop::new();
        let before = desktop.saved();
        let done = accounts(&[("other@example.com", false), ("Me@Example.com", false)]);
        // One that Apple has ended on the server may be replaced there.
        let old = accounts(&[(EMAIL, true)]);
        let (result, bodies) = copy(&desktop.0, vec![able(), old, done]).await;
        assert_eq!(result, Ok(()));
        assert!(!bodies[0].contains(SESSION) && !bodies[1].contains(SESSION));
        let mut sent: Value = serde_json::from_str(&bodies[2]).unwrap();
        let action = sent.as_object_mut().unwrap().remove("action");
        assert_eq!(action, Some(json!("import")));
        let sent: SignInCopy = serde_json::from_value(sent).unwrap();
        assert!(sent.valid() && sent == SignInCopy::of(&desktop.0, EMAIL).unwrap());
        assert_eq!(desktop.saved(), before);
    }

    #[tokio::test]
    async fn nothing_secret_goes_to_a_server_that_cant_or_neednt_take_it() {
        let desktop = Desktop::new();
        let old = reply(200, json!({"version": "v1", "export": true}));
        let denied = reply(401, json!({"error": {"code": "unauthorized"}}));
        for (replies, expected) in [
            (vec![old], Error::TooOld),
            (vec![denied], tv_sync::Error::Token.into()),
            (
                vec![able(), accounts(&[("ME@example.com", false)])],
                Error::Exists,
            ),
            (vec![able(), error("busy")], tv_sync::Error::Busy.into()),
            (vec![able(), error("accounts_damaged")], Error::Storage),
            (vec![able(), error("else")], tv_sync::Error::Server.into()),
        ] {
            let (result, bodies) = copy(&desktop.0, replies).await;
            assert_eq!(result, Err(expected));
            assert!(bodies.iter().all(|body| !body.contains(SESSION)));
        }
        std::fs::remove_dir_all(desktop.0.join("anisette")).unwrap();
        let (result, _) = copy(&desktop.0, Vec::new()).await;
        assert_eq!(result, Err(Error::Ended));
    }

    #[tokio::test]
    async fn a_refusal_is_told_from_a_lost_answer() {
        let desktop = Desktop::new();
        for (answer, expected) in [
            (error("sign_in_required"), Error::Ended),
            (error("sign_in_unsupported"), Error::TooOld),
            (error("account_exists"), Error::Exists),
            (error("identity_in_use"), Error::IdentityInUse),
            (error("team_pinned"), Error::Team),
            (error("apple_unavailable"), Error::Apple),
            (error("no_space"), Error::Storage),
            (error("import_unconfirmed"), Error::UNKNOWN),
            (error("internal_error"), Error::UNKNOWN),
            (accounts(&[]), Error::UNKNOWN),
            (accounts(&[(EMAIL, true)]), Error::UNKNOWN),
            (String::new(), Error::UNKNOWN),
            (reply(502, json!({})), Error::UNKNOWN),
            (
                reply(400, json!({"error": {"code": "invalid_request"}})),
                Error::TooOld,
            ),
        ] {
            let (result, _) = copy(&desktop.0, vec![able(), accounts(&[]), answer]).await;
            assert_eq!(result, Err(expected));
        }
    }
}
