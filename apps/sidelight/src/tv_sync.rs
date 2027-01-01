//! One explicit copy of a saved Apple TV pairing. The server gets this
//! computer's pairing identity. No file export or remembered credentials.
use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use sidelight_utils::apple_tv::saved_package;
use sidelight_utils::by_code::Paired;
use zeroize::Zeroizing;

use crate::enrollment::{self, Private};

#[cfg(all(test, unix))]
#[path = "../../../tools/test-tv-sync.rs"]
mod integration;

pub(crate) const LIST_LIMIT: usize = 256 * 1024;
pub(crate) const REPLY_LIMIT: usize = 16 * 1024;
const PACKAGE_LIMIT: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Address,
    Token,
    Server,
    Disabled,
    Missing,
    Occupied,
    Busy,
    Pairing,
    /// The request could have taken effect. Check the server before retrying.
    Unknown,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub struct Details {
    origin: Url,
    token: Private,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    // Keep the exact server text for the pre-send comparison. Only the label is cleaned.
    pub name: String,
}

// These values pass through iced messages. Keep even the server address and
// the user's device names out of diagnostics.
impl fmt::Debug for Details {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Details([private])")
    }
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Target([private])")
    }
}

impl Details {
    pub fn new(origin: &str, token: &Private) -> Result<Self> {
        let token = token.trimmed();
        let (origin, _) = enrollment::server_origin(origin).ok_or(Error::Address)?;
        if !enrollment::valid_token(&token) {
            return Err(Error::Token);
        }
        Ok(Self { origin, token })
    }

    pub fn origin(&self) -> String {
        self.origin.origin().ascii_serialization()
    }

    #[cfg(test)]
    pub(crate) fn loopback(port: u16, token: Private) -> Self {
        assert!(port > 0 && enrollment::valid_token(&token));
        Self {
            origin: Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            token,
        }
    }

    pub(crate) fn client(&self) -> Result<Client> {
        let builder = enrollment::client();
        #[cfg(test)]
        let builder = if self.origin.host_str() == Some("127.0.0.1") {
            builder.https_only(self.origin.scheme() != "http")
        } else {
            builder
        };
        builder
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| Error::Server)
    }

    pub(crate) fn request(&self, client: &Client, method: Method, path: &str) -> RequestBuilder {
        // Set only the path on the reviewed origin. Never follow a URL from
        // a device listing, a setup reply or a Location header.
        let mut url = self.origin.clone();
        url.set_path(path);
        client
            .request(method, url)
            .bearer_auth(self.token.0.as_str())
            .header(header::ACCEPT, "application/json")
    }
}

#[derive(Deserialize)]
struct Problem {
    error: ProblemCode,
}

#[derive(Deserialize)]
struct ProblemCode {
    code: String,
}

// Only accept known refusals from the API. An intermediary, an unexpected
// success page or a truncated reply cannot tell us whether a write stuck.
pub(crate) async fn answer<T: DeserializeOwned>(
    request: RequestBuilder,
    limit: usize,
    uncertain: Error,
) -> Result<T> {
    let mut response = request.send().await.map_err(|_| uncertain)?;
    let status = response.status();
    let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
    let media = types
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim);
    if !media.is_some_and(|s| s.eq_ignore_ascii_case("application/json"))
        || types.next().is_some()
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(uncertain);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| uncertain)? {
        if chunk.len() > limit - body.len() {
            return Err(uncertain);
        }
        body.extend_from_slice(&chunk);
    }
    if status == StatusCode::OK {
        return serde_json::from_slice(&body).map_err(|_| uncertain);
    }
    let problem: Problem = serde_json::from_slice(&body).map_err(|_| uncertain)?;
    Err(match (status.as_u16(), problem.error.code.as_str()) {
        (401, "unauthorized") | (403, "forbidden") => Error::Token,
        (403, "setup_disabled") => Error::Disabled,
        (404, "device_not_found") => Error::Missing,
        (409, "busy") => Error::Busy,
        (409, "enrollment_invalid") => Error::Occupied,
        (400, "invalid_request") if uncertain == Error::Unknown => Error::Pairing,
        _ => uncertain,
    })
}

#[derive(Deserialize)]
struct Devices {
    devices: Vec<Device>,
}

#[derive(Deserialize)]
struct Device {
    id: String,
    name: String,
    platform: String,
}

impl Target {
    fn valid(&self) -> bool {
        // Only iOS slots have legacy IDs. Match the server's generated TV IDs
        // and its exact name rules, or an entry it accepted would go missing.
        let name = self.name.as_str();
        self.id.len() == 64
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && !name.is_empty()
            && name.trim() == name
            && name.chars().count() <= 60
            && !name.chars().any(char::is_control)
    }
}

pub async fn targets(details: Details) -> Result<Vec<Target>> {
    let client = details.client()?;
    list(&details, &client).await
}

async fn list(details: &Details, client: &Client) -> Result<Vec<Target>> {
    let request = details.request(client, Method::GET, "/api/v1/devices");
    let Devices { devices } = answer(request, LIST_LIMIT, Error::Server).await?;
    let mut seen = HashSet::new();
    if !devices.iter().all(|d| seen.insert(&d.id)) {
        return Err(Error::Server);
    }
    Ok(devices
        .into_iter()
        .filter(|d| d.platform == "tvos")
        .map(|d| Target {
            id: d.id,
            name: d.name,
        })
        .filter(Target::valid)
        .collect())
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Setup {
    Ok {
        enabled: bool,
        enrolled: bool,
        step: Option<String>,
    },
    Error {
        code: String,
    },
}

async fn check(details: &Details, client: &Client, target: &Target) -> Result<()> {
    // Re-read the approved slot after the confirmation screen. Status on
    // its own does not tell us the device name or platform.
    if !target.valid() || !list(details, client).await?.contains(target) {
        return Err(Error::Missing);
    }
    let request = details
        .request(client, Method::POST, "/api/v1/setup")
        .json(&json!({"action": "status", "deviceId": target.id}));
    match answer(request, REPLY_LIMIT, Error::Server).await? {
        Setup::Ok { enabled: false, .. } => Err(Error::Disabled),
        Setup::Ok { enrolled: true, .. } => Err(Error::Occupied),
        Setup::Ok {
            step: Some(step), ..
        } if step != "idle" => Err(Error::Busy),
        Setup::Ok { .. } => Ok(()),
        Setup::Error { code } => Err(match code.as_str() {
            "device_not_found" => Error::Missing,
            "busy" => Error::Busy,
            "not_configured" => Error::Disabled,
            _ => Error::Server,
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    status: String,
}

pub async fn send(details: Details, dir: PathBuf, tv: Paired, target: Target) -> Result<()> {
    transfer(details, target, move || saved_package(&dir, &tv)).await
}

async fn transfer(
    details: Details,
    target: Target,
    package: impl FnOnce() -> std::result::Result<Vec<u8>, &'static str> + Send + 'static,
) -> Result<()> {
    let client = details.client()?;
    check(&details, &client, &target).await?;

    // Only the local read runs off-thread. Dropping this future while it
    // finishes cannot start an upload. Keep the original buffer zeroizing
    // until the HTTP stack drops its last reference.
    let bytes = tokio::task::spawn_blocking(move || package().map(Zeroizing::new))
        .await
        .map_err(|_| Error::Pairing)?
        .map_err(|_| Error::Pairing)?;
    if bytes.is_empty() || bytes.len() > PACKAGE_LIMIT {
        return Err(Error::Pairing);
    }

    let path = format!("/api/v1/devices/{}/tv-pairing", target.id);
    let request = details
        .request(&client, Method::POST, &path)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .timeout(Duration::from_secs(60))
        .body(Bytes::from_owner(bytes));
    let receipt: Receipt = answer(request, REPLY_LIMIT, Error::Unknown).await?;
    if receipt.status != "ok" {
        return Err(Error::Unknown);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    const PAIRING: &[u8] = b"synthetic pairing\x00\xff";

    fn selected() -> Target {
        Target {
            id: "ab".repeat(32),
            name: "Family room 📺".into(),
        }
    }

    fn token() -> Private {
        "CD".repeat(32).into()
    }

    #[test]
    fn only_the_reviewed_https_origin_is_used_and_debug_hides_private_fields() {
        for invalid in [
            "http://127.0.0.1:8787",
            "https://user@example.com",
            "https://example.com//",
            "https://server?address",
            "https://server/../",
            "https://127.1",
            "https://a%2eb",
        ] {
            assert_eq!(Details::new(invalid, &token()).unwrap_err(), Error::Address);
        }
        assert_eq!(
            Details::new("https://tv", &"a".repeat(63).into()).unwrap_err(),
            Error::Token
        );
        let details = Details::new(" https://Private.Example:8443/\n", &token()).unwrap();
        assert_eq!(details.origin(), "https://private.example:8443");
        let request = details
            .request(&details.client().unwrap(), Method::GET, "/api/v1/devices")
            .build()
            .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://private.example:8443/api/v1/devices"
        );
        assert!(request.headers()[header::AUTHORIZATION].is_sensitive());
        let debug = format!("{details:?} {:?}", selected());
        for private in [
            "private.example",
            token().0.as_str(),
            &selected().name,
            &selected().id,
        ] {
            assert!(!debug.contains(private));
        }
        assert!(!format!("{request:?}").contains(token().0.as_str()));
    }

    fn reply(code: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {code} Reply\r\nConnection: close\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn devices() -> String {
        listing(&selected().name)
    }

    fn listing(name: &str) -> String {
        let id = selected().id;
        reply(
            200,
            &json!({"devices":[{"id":id,"platform":"tvos","name":name}]}).to_string(),
        )
    }

    fn ready() -> String {
        reply(
            200,
            r#"{"status":"ok","enabled":true,"enrolled":false,"step":"idle"}"#,
        )
    }

    // A fresh socket per request. Verify the exact wire order, destination,
    // credentials and body, including that the preflight contains no pairing.
    async fn exercise<T>(
        replies: Vec<String>,
        run: impl AsyncFnOnce(Details) -> Result<T>,
    ) -> Result<T> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let serve = async {
            for (step, reply) in replies.into_iter().enumerate() {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
                }
                let expected = match step {
                    0 => "GET /api/v1/devices".to_owned(),
                    1 => "POST /api/v1/setup".to_owned(),
                    2 => format!("POST /api/v1/devices/{}/tv-pairing", selected().id),
                    _ => panic!("unexpected request"),
                };
                assert!(request.starts_with(&format!("{expected} HTTP/1.1\r\n")));
                assert!(request.contains(&format!(
                    "\r\nauthorization: Bearer {}\r\n",
                    token().0.as_str()
                )));
                assert!(request.contains(&format!("\r\nhost: 127.0.0.1:{port}\r\n")));
                let length = request
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .map_or(0, |s| s.parse().unwrap());
                let mut bytes = vec![0; length];
                stream.read_exact(&mut bytes).await.unwrap();
                match step {
                    0 => assert!(bytes.is_empty()),
                    1 => {
                        assert!(request.contains("content-type: application/json\r\n"));
                        assert_eq!(
                            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                            json!({"action":"status","deviceId":selected().id})
                        );
                    }
                    _ => {
                        assert!(request.contains("content-type: application/octet-stream\r\n"));
                        assert_eq!(bytes, PAIRING);
                    }
                }
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        };
        // A retried request or a missing expected step would hang one side.
        timeout(Duration::from_secs(5), async {
            let (answer, ()) = tokio::join!(run(Details::loopback(port, token())), serve);
            answer
        })
        .await
        .expect("unexpected or missing client request")
    }

    async fn upload(details: Details) -> Result<()> {
        transfer(details, selected(), || Ok(PAIRING.to_vec())).await
    }

    #[tokio::test]
    async fn selection_excludes_ios_and_invalid_or_ambiguous_targets() {
        let t = selected();
        let rows = json!({"devices":[
            {"id":"default","name":"iPad","platform":"ios"},
            {"id":t.id,"name":t.name,"platform":"tvos","ready":false},
            {"id":"../elsewhere","name":"Danger","platform":"tvos"},
            {"id":"B".repeat(64),"name":"Uppercase","platform":"tvos"},
            {"id":"1".repeat(64),"name":"Name\nbreak","platform":"tvos"},
            {"id":"2".repeat(64),"name":" Untrimmed","platform":"tvos"},
            {"id":"3".repeat(64),"name":"📺".repeat(61),"platform":"tvos"},
            {"id":"4".repeat(64),"name":" ","platform":"tvos"},
            {"id":"5".repeat(64),"name":"","platform":"tvos"}
        ]});
        assert_eq!(
            exercise(vec![reply(200, &rows.to_string())], targets).await,
            Ok(vec![t])
        );
        let repeated = json!({"devices":[rows["devices"][1], rows["devices"][1]]});
        assert_eq!(
            exercise(vec![reply(200, &repeated.to_string())], targets).await,
            Err(Error::Server)
        );
    }

    #[tokio::test]
    async fn selection_preserves_the_server_name_verbatim() {
        let longest = "📺".repeat(60);
        for name in [
            "👨\u{200d}👩\u{200d}👧 room",
            "خانه\u{200c}ها",
            longest.as_str(),
            "\u{202e}flip",
            "Den\u{200e}\u{200f}\u{061c}",
            "Up\u{2028}stairs\u{2029}TV",
            "\u{200f}",
        ] {
            let found = exercise(vec![listing(name)], targets).await.unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].name, name);
        }
    }

    #[tokio::test]
    async fn the_exact_name_is_compared_before_sending() {
        let (plain, marked) = ("Den", "D\u{200e}en");
        for (approved, current, expected) in [
            (plain, marked, Error::Missing),
            (marked, plain, Error::Missing),
            // An unchanged name goes on to the local read, which fails here.
            (marked, marked, Error::Pairing),
        ] {
            let target = Target {
                name: approved.into(),
                ..selected()
            };
            let mut replies = vec![listing(current)];
            if approved == current {
                replies.push(ready());
            }
            let run = async |details| transfer(details, target, || Err("no pairing")).await;
            assert_eq!(exercise(replies, run).await, Err(expected));
        }
    }

    #[tokio::test]
    async fn changed_or_unavailable_slots_stop_before_local_read() {
        let refused = async |details| transfer(details, selected(), || Err("no pairing")).await;
        for listing in [
            devices().replace("\"tvos\"", "\"ios\" "),
            devices().replace("Family", "Living"),
            reply(200, r#"{"devices":[]}"#),
        ] {
            assert_eq!(exercise(vec![listing], refused).await, Err(Error::Missing));
        }
        for (status, expected) in [
            (
                r#"{"status":"ok","enabled":false,"enrolled":false}"#,
                Error::Disabled,
            ),
            (
                r#"{"status":"ok","enabled":true,"enrolled":true}"#,
                Error::Occupied,
            ),
            (
                r#"{"status":"ok","enabled":true,"enrolled":false,"step":"probe"}"#,
                Error::Busy,
            ),
            (r#"{"status":"ok","enabled":true}"#, Error::Server),
            (
                r#"{"status":"error","code":"device_not_found"}"#,
                Error::Missing,
            ),
        ] {
            assert_eq!(
                exercise(vec![devices(), reply(200, status)], refused).await,
                Err(expected)
            );
        }
        assert_eq!(
            exercise(vec![devices(), ready()], refused).await,
            Err(Error::Pairing)
        );
    }

    #[tokio::test]
    async fn cancelling_during_packaging_leaves_no_upload_task() {
        let run = async |details| {
            let (started, reading) = tokio::sync::oneshot::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let (finished, returned) = tokio::sync::oneshot::channel();
            let mut work = Box::pin(transfer(details, selected(), move || {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
                finished.send(()).unwrap();
                Ok(PAIRING.to_vec())
            }));
            tokio::select! {
                _ = &mut work => panic!("finished before the file read"),
                result = reading => result.unwrap(),
            }
            drop(work);
            release.send(()).unwrap();
            returned.await.unwrap();
            Ok(())
        };
        exercise(vec![devices(), ready()], run).await.unwrap();
    }

    #[tokio::test]
    async fn the_request_timeout_also_bounds_a_stalled_receipt() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let details = Details::loopback(listener.local_addr().unwrap().port(), token());
        let request = details
            .request(&details.client().unwrap(), Method::POST, "/test")
            .timeout(Duration::from_millis(500));
        let stall = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{").await.unwrap();
            stream
        };
        // Keep the socket open until the deadline, with only a prefix of the promised JSON.
        let (_socket, result) = timeout(Duration::from_secs(4), async {
            tokio::join!(
                stall,
                answer::<Receipt>(request, REPLY_LIMIT, Error::Unknown)
            )
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(Error::Unknown)));
    }

    #[tokio::test]
    async fn only_one_complete_json_receipt_confirms_a_transfer() {
        let ok = reply(200, r#"{"status":"ok"}"#);
        assert_eq!(
            exercise(vec![devices(), ready(), ok.clone()], upload).await,
            Ok(())
        );
        let mut truncated = ok.clone();
        truncated.pop();
        for response in [
            String::new(),
            truncated,
            ok.replace("application/json", "text/html"),
            ok.replace(
                "application/json",
                "text/plain\r\nContent-Type: application/json",
            ),
            ok.replace("200 Reply", "307 Redirect\r\nLocation: /again"),
            reply(202, r#"{"status":"ok"}"#),
            reply(200, r#"{"status":"ok","status":"error"}"#),
            reply(200, r#"{"status":"ok","error":"failed"}"#),
            reply(200, r#"{"status":"unknown"}"#),
            reply(502, r#"{"error":{"code":"unconfirmed"}}"#),
            reply(500, r#"{"error":{"code":"busy"}}"#),
            reply(
                200,
                &(r#"{"status":"ok"}"#.to_string() + &" ".repeat(REPLY_LIMIT)),
            ),
        ] {
            assert_eq!(
                exercise(vec![devices(), ready(), response], upload).await,
                Err(Error::Unknown)
            );
        }
    }

    #[tokio::test]
    async fn refused_uploads_are_distinct_from_lost_replies() {
        for (http, code, error) in [
            (401, "unauthorized", Error::Token),
            (403, "setup_disabled", Error::Disabled),
            (404, "device_not_found", Error::Missing),
            (409, "busy", Error::Busy),
            (409, "enrollment_invalid", Error::Occupied),
            (400, "invalid_request", Error::Pairing),
        ] {
            let refusal = reply(
                http,
                &json!({"error":{"code":code,"message":"private"}}).to_string(),
            );
            assert_eq!(
                exercise(vec![devices(), ready(), refusal], upload).await,
                Err(error)
            );
        }
    }

    #[tokio::test]
    async fn invalid_or_oversized_replies_before_sending_are_safe_failures() {
        let mut chunked = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        let data = " ".repeat(REPLY_LIMIT);
        chunked.push_str(&format!("{:x}\r\n{data}\r\n", data.len()));
        let valid = r#"{"status":"ok","enabled":true,"enrolled":false}"#;
        chunked.push_str(&format!("{:x}\r\n{valid}\r\n0\r\n\r\n", valid.len()));
        assert_eq!(
            exercise(vec![devices(), chunked], upload).await,
            Err(Error::Server)
        );
        assert_eq!(
            exercise(
                vec![devices().replace("200 Reply", "302 Found\r\nLocation: /other")],
                targets
            )
            .await,
            Err(Error::Server)
        );
        let denied = reply(401, r#"{"error":{"code":"unauthorized"}}"#);
        assert_eq!(exercise(vec![denied], targets).await, Err(Error::Token));
    }
}
