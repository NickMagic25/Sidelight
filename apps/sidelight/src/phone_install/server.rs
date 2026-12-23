//! The page's own small web server, on 127.0.0.1 only: the Tailscale helper passes it the requests of the
//! computer's own Tailscale user, each with the run's key. Everything else is refused.

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Instant;

use base64::Engine;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{CONTENT_TYPE, HOST, ORIGIN};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rust_i18n::t;
use serde_json::json;
use sidelight_utils::PlistInfoTrait;
use tokio::net::TcpListener;

use super::files::FileRefusal;
use super::upload::{self, Slice, Upload};
use crate::certificate_reset::OnPage;

pub type Body = BoxBody<Bytes, std::io::Error>;

const ICON: &[u8] = include_bytes!("icon-180.png");
/// The page, with Sidelight's icon written into it: Add to Home Screen then has the icon with no second request, even
/// when the computer can't be reached at that moment (iOS draws a plain letter when it can't fetch the icon).
static PAGE: LazyLock<String> = LazyLock::new(|| {
    let icon = base64::engine::general_purpose::STANDARD.encode(ICON);
    include_str!("page.html").replace(
        r#"rel="apple-touch-icon" href="/icon.png""#,
        &format!(r#"rel="apple-touch-icon" href="data:image/png;base64,{icon}""#),
    )
});
const MANIFEST: &str = r##"{"name":"Sidelight","short_name":"Sidelight","start_url":"/","display":"standalone","background_color":"#0e172f","theme_color":"#0e172f","icons":[{"src":"/icon.png","sizes":"180x180","type":"image/png"}]}"##;

/// Why a request was turned away.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// Not from the helper, or not to the page's own address: 403.
    Forbidden,
    /// `OPTIONS` (a browser asking whether another site may call): never answered, 405.
    NoAsking,
}

/// The checks every request passes before anything else (design, "Security"): the run's key, the page's own
/// address as `Host` (and `Origin` when sent), and `X-Sidelight-Page` on anything that changes something, which a
/// page on another site can't send without asking first (and asking is refused).
pub fn check_request(
    parts: &hyper::http::request::Parts,
    key: &str,
    hosts: &[String],
) -> Result<(), Refusal> {
    if parts.method == Method::OPTIONS {
        return Err(Refusal::NoAsking);
    }
    let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
    if key.is_empty() || header("x-sidelight-key") != Some(key) {
        return Err(Refusal::Forbidden);
    }
    // Addresses only: a name could be pointed elsewhere by a hostile network's DNS (rebinding).
    let ours = |host: &str| host.parse::<IpAddr>().is_ok() && hosts.iter().any(|h| h == host);
    let host = header(HOST.as_str()).unwrap_or_default();
    if !ours(host.strip_suffix(":80").unwrap_or(host)) {
        return Err(Refusal::Forbidden);
    }
    if let Some(origin) = header(ORIGIN.as_str()) {
        let bare = origin.strip_prefix("http://").unwrap_or("");
        if !ours(bare.strip_suffix(":80").unwrap_or(bare)) {
            return Err(Refusal::Forbidden);
        }
    }
    let changes = parts.method == Method::POST || parts.method == Method::PUT;
    if changes && header("x-sidelight-page") != Some("1") {
        return Err(Refusal::Forbidden);
    }
    Ok(())
}

/// Where an install from the phone has got to, for `/state`; what it installs and where, for a page opened again.
#[derive(Default, Clone, serde::Serialize)]
pub struct Progress {
    pub words: String,
    pub percent: i32,
    pub running: bool,
    /// When it started, in milliseconds since 1970: a page shows each install's end once.
    pub id: u64,
    /// The app's facts and the phone as `/state` and `/phones` give them, and Auto Refresh.
    pub app: serde_json::Value,
    pub phone: serde_json::Value,
    pub refresh: bool,
    /// The app's icon in the iOS shape, kept once the upload goes.
    #[serde(skip)]
    pub icon: Option<Bytes>,
    /// The caller that started it, still shown how it ended after the phone leaves the list (its last app updated
    /// with Auto Refresh off).
    #[serde(skip)]
    pub caller: Option<IpAddr>,
}

pub struct Shared {
    pub key: String,
    /// The computer's own tailnet addresses and names: read when a request with the key names another (the first
    /// request, or after signing in to another tailnet).
    pub hosts: Mutex<Vec<String>>,
    /// The upload arriving or waiting to be installed; its work folder (`plume_phone_*`) goes with it.
    pub upload: Mutex<Option<Upload>>,
    pub progress: Mutex<Progress>,
    /// The install's questions, put to the page.
    pub questions: Arc<OnPage>,
    /// Awake while slices arrive.
    pub awake: Arc<crate::awake::Lingering>,
}

/// Uploads, opening and installing keep the computer from idle sleep (slices give up after 2 minutes; 3 covers one).
pub const AWAKE: &str = "Sidelight is installing an app sent from a phone";

pub fn awake() -> Arc<crate::awake::Lingering> {
    crate::awake::Lingering::new(AWAKE, std::time::Duration::from_secs(180))
}

/// Serves until the listener fails (the program ending).
pub async fn run(listener: TcpListener, shared: Arc<Shared>) {
    tokio::spawn({
        let shared = shared.clone();
        async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                let old = upload::expire(&mut shared.upload.lock().unwrap(), Instant::now());
                upload::let_go(old);
            }
        }
    });
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let shared = shared.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let shared = shared.clone();
                async move { Ok::<_, Infallible>(answer(req, shared).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn full(status: StatusCode, kind: &str, bytes: impl Into<Bytes>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, kind)
        .header("Cache-Control", "no-store")
        .body(
            Full::new(bytes.into())
                .map_err(|never| match never {})
                .boxed(),
        )
        .unwrap_or_default()
}

pub(super) fn json(status: StatusCode, value: serde_json::Value) -> Response<Body> {
    full(status, "application/json", value.to_string())
}

fn refused(words: &str) -> Response<Body> {
    json(StatusCode::BAD_REQUEST, json!({ "error": words }))
}

async fn answer(req: Request<Incoming>, shared: Arc<Shared>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let hosts = shared.hosts.lock().unwrap().clone();
    let mut checked = check_request(&parts, &shared.key, &hosts);
    let keyed = parts
        .headers
        .get("x-sidelight-key")
        .and_then(|v| v.to_str().ok());
    if checked == Err(Refusal::Forbidden) && keyed == Some(shared.key.as_str()) {
        let now = super::own_hosts().await;
        if now != hosts {
            checked = check_request(&parts, &shared.key, &now);
            *shared.hosts.lock().unwrap() = now;
        }
    }
    match checked {
        Err(Refusal::NoAsking) => {
            return full(StatusCode::METHOD_NOT_ALLOWED, "text/plain", "");
        }
        Err(Refusal::Forbidden) => {
            log::info!(
                "Phone install: a {} to {} was refused",
                parts.method,
                parts.uri.path()
            );
            return full(StatusCode::FORBIDDEN, "text/plain", "Not allowed.\n");
        }
        Ok(()) => {}
    }
    let caller: Option<IpAddr> = parts
        .headers
        .get("x-sidelight-caller")
        .and_then(|v| v.to_str().ok()?.parse().ok());
    let path = parts.uri.path();
    match (&parts.method, path) {
        (&Method::GET, "/") => full(StatusCode::OK, "text/html; charset=utf-8", PAGE.as_str()),
        (&Method::GET, "/icon.png") => full(StatusCode::OK, "image/png", ICON),
        (&Method::GET, "/app-icon") => app_icon(&shared, parts.uri.query()).await,
        (&Method::GET, "/manifest.json") => {
            full(StatusCode::OK, "application/manifest+json", MANIFEST)
        }
        (&Method::GET, "/words") => json(StatusCode::OK, words()),
        (&Method::GET, "/state") => {
            let mut progress = shared.progress.lock().unwrap().clone();
            let mut question = shared.questions.question();
            // An install (the app, the phone, its Apple ID, its questions) is shown only to a phone Sidelight
            // recognises, as nothing else is offered to another caller.
            if progress.id != 0
                && (caller.is_none() || progress.caller != caller)
                && !tokio::task::spawn_blocking(move || super::recognised(caller))
                    .await
                    .unwrap_or(false)
            {
                (progress, question) = (Progress::default(), None);
            }
            let question = question
                .map(|(number, title, words)| json!({ "number": number, "title": title, "words": words }));
            let mut state = json!(progress);
            state["question"] = json!(question);
            // An app uploaded and waiting, for a page opened again.
            let upload = shared.upload.lock().unwrap();
            state["upload"] = json!(
                upload
                    .as_ref()
                    .filter(|u| u.ready().is_some())
                    .map(Upload::facts)
            );
            json(StatusCode::OK, state)
        }
        (&Method::POST, "/answer") => {
            let said = read_json(body).await;
            match (said["number"].as_u64(), said["yes"].as_bool()) {
                (Some(n), Some(yes)) if shared.questions.answer(n, yes) => {
                    json(StatusCode::OK, json!({}))
                }
                (Some(_), Some(_)) => json(StatusCode::CONFLICT, json!({ "error": "" })),
                _ => refused(""),
            }
        }
        // Test builds only: test apps to download, and the test page's own notes in the log.
        (&Method::GET, "/test-files") if super::TEST_BUILD => {
            json(StatusCode::OK, json!(super::test_files()))
        }
        (&Method::GET, p) if super::TEST_BUILD && p.starts_with("/test-file/") => {
            test_file(&p["/test-file/".len()..]).await
        }
        (&Method::POST, "/log") if super::TEST_BUILD => {
            let Ok(said) = http_body_util::Limited::new(body, 4096).collect().await else {
                return refused("");
            };
            let said = String::from_utf8_lossy(&said.to_bytes()).into_owned();
            log::info!(
                "Phone install, the page: {}",
                said.chars().take(300).collect::<String>()
            );
            json(StatusCode::OK, json!({}))
        }
        (&Method::POST, "/upload/start") => {
            log_route(caller).await;
            start_upload(body, shared.clone()).await
        }
        (&Method::GET, p) if p.starts_with("/upload/") => {
            let id = &p["/upload/".len()..];
            match shared.upload.lock().unwrap().as_ref() {
                Some(u) if u.id == id => json(StatusCode::OK, u.facts()),
                _ => full(StatusCode::NOT_FOUND, "text/plain", ""),
            }
        }
        (&Method::PUT, p) if p.starts_with("/upload/") => {
            let range = parts
                .headers
                .get("content-range")
                .and_then(|v| v.to_str().ok());
            slice(&p["/upload/".len()..], range, body, shared.clone()).await
        }
        // `{"id"}`: only the upload the page was sending, never one another device has waiting.
        (&Method::POST, "/discard") => {
            let said = read_json(body).await;
            let mut slot = shared.upload.lock().unwrap();
            if slot.as_ref().is_some_and(|u| said["id"] == u.id.as_str()) {
                upload::let_go(slot.take());
            }
            json(StatusCode::OK, json!({}))
        }
        (&Method::GET, "/phones") => {
            let waiting = shared
                .upload
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|u| u.ready()?.get_bundle_identifier());
            let agent = parts
                .headers
                .get("user-agent")
                .and_then(|v| v.to_str().ok());
            let phones = super::phones_for(caller, waiting, agent.unwrap_or_default());
            json(StatusCode::OK, phones.await)
        }
        (&Method::POST, "/reach") => {
            let size = shared.upload.lock().unwrap().as_ref().map_or(0, |u| u.size);
            match read_json(body).await["phone"].as_str() {
                Some(phone) => json(StatusCode::OK, super::reach_check(phone, size).await),
                None => refused(""),
            }
        }
        (&Method::POST, "/install") => {
            let said = read_json(body).await;
            match (said["phone"].as_str(), said["refresh"].as_bool()) {
                (Some(phone), Some(refresh)) => {
                    let shown = said["id"].as_str();
                    super::install(shared.clone(), caller, phone.into(), refresh, shown)
                }
                _ => refused(""),
            }
        }
        _ => full(StatusCode::NOT_FOUND, "text/plain", "Not found.\n"),
    }
}

/// Stage 1's test apps, so the phone can download them from the page.
async fn test_file(name: &str) -> Response<Body> {
    let Some(path) = super::test_files_dir().map(|d| d.join(name)) else {
        return full(StatusCode::NOT_FOUND, "text/plain", "");
    };
    if !super::test_files().iter().any(|f| f == name) {
        return full(StatusCode::NOT_FOUND, "text/plain", "");
    }
    let Ok(file) = tokio::fs::File::open(&path).await else {
        return full(StatusCode::NOT_FOUND, "text/plain", "");
    };
    let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let stream = futures::stream::unfold(file, |mut file| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 1 << 20];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Frame::data(Bytes::from(buf))), file))
            }
            Err(e) => Some((Err(e), file)),
        }
    });
    Response::builder()
        .header(CONTENT_TYPE, "application/octet-stream")
        .header("Content-Length", size)
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"{name}\""),
        )
        .body(BodyExt::boxed(StreamBody::new(stream)))
        .unwrap_or_default()
}

/// Stage 1's measurements: whether the calling phone is reached direct or through a Tailscale relay.
async fn log_route(caller: Option<IpAddr>) {
    let Some(h) = crate::remote::ready_handle().await else {
        return;
    };
    let Ok(status) = h.status().await else {
        return;
    };
    let peer = caller.and_then(|ip| status.peers.iter().find(|p| p.ips.contains(&ip)));
    log::info!(
        "Phone install: the phone is reached {}",
        match peer {
            Some(p) if p.direct => "direct",
            Some(_) => "through a Tailscale relay",
            None => "by a route not in the list",
        }
    );
}

/// The waiting app's icon in the iOS shape, else the last installed one's; shaped off the page's thread.
/// The app's icon in the iOS shape: the waiting upload's or the install's, whichever is the app asked for
/// (`?for=<name>-<size>`, as the page names it).
async fn app_icon(shared: &Shared, query: Option<&str>) -> Response<Body> {
    let asked = query
        .and_then(|q| reqwest::Url::parse(&format!("http://page/?{q}")).ok())
        .and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "for")
                .map(|(_, v)| v.into_owned())
        });
    let is_asked = |facts: &serde_json::Value| {
        let (name, size) = (facts["name"].as_str(), facts["size"].as_u64());
        asked == Some(format!("{}-{}", name.unwrap_or(""), size.unwrap_or(0)))
    };
    let waiting = shared
        .upload
        .lock()
        .unwrap()
        .as_ref()
        .filter(|u| is_asked(&u.facts()))
        .and_then(|u| u.ready()?.app_icon_data.clone());
    let shaped = match waiting {
        Some(data) => tokio::task::spawn_blocking(move || crate::screen::icon_png(&data))
            .await
            .ok()
            .flatten()
            .map(Bytes::from),
        None => {
            let progress = shared.progress.lock().unwrap();
            progress.icon.clone().filter(|_| is_asked(&progress.app))
        }
    };
    match shaped {
        Some(png) => full(StatusCode::OK, "image/png", png),
        None => full(StatusCode::NOT_FOUND, "text/plain", ""),
    }
}

/// The words the page shows itself, in Sidelight's language, as one block (`GET /words`), with that language and
/// whether this is a test build; every other line it shows comes from Sidelight already worded.
const PAGE_WORDS: &[&str] = &[
    "phone_page_device_phone",
    "phone_page_device_ipad",
    "phone_page_subtitle",
    "phone_page_choose_title",
    "phone_page_choose_help",
    "phone_page_choose",
    "phone_page_choose_another",
    "phone_page_install_to",
    "phone_page_sending",
    "phone_page_to_computer",
    "phone_page_sent",
    "phone_page_rate",
    "phone_page_keep_open",
    "phone_page_version",
    "phone_page_auto_refresh_help",
    "phone_page_second_copy",
    "phone_page_checking",
    "phone_page_installing",
    "phone_page_can_lock",
    "phone_page_on",
    "phone_page_off",
    "phone_page_done",
    "phone_page_yes",
    "phone_page_no",
    "phone_page_no_answer",
    "phone_page_help",
    "phone_page_install_lost",
    "install",
    "cancel",
    "options_auto_refresh",
    "apple_id",
    "sign_with",
    "certificate_none",
    "not_signed_in",
    "auto_refresh_last_app",
    "progress_on",
    "progress_finished",
    "progress_failed",
];

fn words() -> serde_json::Value {
    let mut words: serde_json::Map<String, serde_json::Value> = PAGE_WORDS
        .iter()
        .map(|key| (key.to_string(), json!(t!(*key))))
        .collect();
    words.insert("test".into(), super::TEST_BUILD.into());
    words.insert("lang".into(), rust_i18n::locale().to_string().into());
    words.into()
}

/// A small JSON request body (4 KB at most); `null` if it isn't one.
async fn read_json(body: Incoming) -> serde_json::Value {
    let Ok(said) = http_body_util::Limited::new(body, 4096).collect().await else {
        return serde_json::Value::Null;
    };
    serde_json::from_slice(&said.to_bytes()).unwrap_or_default()
}

/// `POST /upload/start` with `{"name", "size"}`: a new upload, or the same file resumed.
async fn start_upload(body: Incoming, shared: Arc<Shared>) -> Response<Body> {
    if shared.progress.lock().unwrap().running {
        return refused(&t!("busy_phone_installing"));
    }
    let said = read_json(body).await;
    let (Some(name), Some(size)) = (said["name"].as_str(), said["size"].as_u64()) else {
        return refused("");
    };
    let name = name.to_string();
    // Off the page's thread: an upload replaced has its files removed before the space is measured.
    let started = tokio::task::spawn_blocking(move || {
        let mut slot = shared.upload.lock().unwrap();
        let started = upload::start(&mut slot, &name, size, sidelight_utils::free_space);
        started.map(|_| slot.as_ref().map(Upload::facts).unwrap_or_default())
    });
    match started.await.unwrap_or(Err(FileRefusal::CantSave)) {
        Ok(facts) => {
            log::info!(
                "Phone install: upload of {:.1} MB {}",
                size as f64 / 1e6,
                if facts["received"].as_u64() > Some(0) {
                    "resumed"
                } else {
                    "started"
                }
            );
            json(StatusCode::OK, facts)
        }
        Err(refusal) => {
            log::info!("Phone install: upload refused ({refusal:?})");
            refused(&refusal.words())
        }
    }
}

/// `PUT /upload/<id>`: one slice. Answers what has arrived; once that's everything, the app's facts.
async fn slice(
    id: &str,
    range: Option<&str>,
    body: Incoming,
    shared: Arc<Shared>,
) -> Response<Body> {
    let found = shared
        .upload
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|u| match &u.state {
            upload::State::Receiving(r) if u.id == id => Some((r.clone(), u.size, u.name.clone())),
            _ => None,
        });
    let Some((receiving, size, name)) = found else {
        return full(StatusCode::NOT_FOUND, "text/plain", "");
    };
    let Some(range) = range.and_then(|r| upload::range(r, size)) else {
        return refused("");
    };
    shared.awake.touch();
    let put = upload::put(&receiving, range, body).await;
    shared.awake.touch(); // from the slice's end
    let received = match put {
        Slice::Taken(received) => received,
        Slice::Elsewhere(received) | Slice::Cut(received) => {
            return json(StatusCode::CONFLICT, json!({ "received": received }));
        }
        Slice::Wrong => return refused(""),
        Slice::CantSave => {
            let mut slot = shared.upload.lock().unwrap();
            return refused(&upload::refuse(&mut slot, id, FileRefusal::CantSave));
        }
    };
    if received < size {
        return json(StatusCode::OK, json!({ "received": received }));
    }
    let ours = |u: &Option<Upload>| u.as_ref().is_some_and(|u| u.id == id);
    {
        let mut slot = shared.upload.lock().unwrap();
        if !ours(&slot) {
            return full(StatusCode::NOT_FOUND, "text/plain", "");
        }
        slot.as_mut().unwrap().state = upload::State::Opening;
    }
    // Opened on a task of its own: a phone that stops waiting (a big .zip unpacks for a while) finds the app ready, or
    // why not, when it asks again, rather than an upload stuck opening.
    let id = id.to_string();
    let task = tokio::spawn(async move {
        let _awake = crate::awake::KeepAwake::hold(AWAKE);
        let open = std::panic::AssertUnwindSafe(opened(&id, &receiving, name, size, &shared));
        futures::FutureExt::catch_unwind(open)
            .await
            .unwrap_or_else(|_| {
                // An open that crashed: refused, so the page asking again isn't left waiting.
                let mut slot = shared.upload.lock().unwrap_or_else(PoisonError::into_inner);
                refused(&upload::refuse(&mut slot, &id, FileRefusal::CantSave))
            })
    });
    task.await
        .unwrap_or_else(|_| refused(&FileRefusal::CantSave.words()))
}

/// Opens an upload that has all arrived and keeps the app, or why it isn't one, for the page to be told.
async fn opened(
    id: &str,
    receiving: &upload::Receiving,
    name: String,
    size: u64,
    shared: &Shared,
) -> Response<Body> {
    let ours = |u: &Option<Upload>| u.as_ref().is_some_and(|u| u.id == id);
    let opened_at = Instant::now();
    let opened = upload::open(receiving, name).await;
    let mut slot = shared.upload.lock().unwrap();
    if !ours(&slot) {
        return full(StatusCode::NOT_FOUND, "text/plain", "");
    }
    match opened {
        Some(Ok(package)) => {
            log::info!(
                "Phone install: upload done, {:.1} MB, opened in {:.1} s",
                size as f64 / 1e6,
                opened_at.elapsed().as_secs_f64()
            );
            let upload = slot.as_mut().unwrap();
            upload.state = upload::State::Ready(package);
            json(StatusCode::OK, upload.facts())
        }
        other => {
            let refusal = other.map_or(FileRefusal::NotAnApp, |r| {
                r.err().unwrap_or(FileRefusal::NotAnApp)
            });
            log::info!("Phone install: the upload isn't an app ({refusal:?})");
            refused(&upload::refuse(&mut slot, id, refusal))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone_install::files::tests::tiny_ipa;

    fn parts(method: Method, headers: &[(&str, &str)]) -> hyper::http::request::Parts {
        let mut b = Request::builder().method(method).uri("/");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(()).unwrap().into_parts().0
    }

    const KEY: &str = "k3y";

    fn hosts() -> Vec<String> {
        vec!["100.64.0.1".into(), "mac.example.ts.net".into()]
    }

    #[test]
    fn only_the_helpers_requests_to_the_pages_own_address() {
        let ok = [("x-sidelight-key", KEY), ("host", "100.64.0.1")];
        assert_eq!(
            check_request(&parts(Method::GET, &ok), KEY, &hosts()),
            Ok(())
        );
        // A name can be pointed elsewhere by a hostile network's DNS (rebinding); the address can't.
        let by_name = [("x-sidelight-key", KEY), ("host", "MAC.example.ts.net:80")];
        assert_eq!(
            check_request(&parts(Method::GET, &by_name), KEY, &hosts()),
            Err(Refusal::Forbidden)
        );
        let named_origin = [
            ("x-sidelight-key", KEY),
            ("host", "100.64.0.1"),
            ("origin", "http://mac.example.ts.net"),
        ];
        assert_eq!(
            check_request(&parts(Method::GET, &named_origin), KEY, &hosts()),
            Err(Refusal::Forbidden)
        );
        let refused = |h: &[(&str, &str)], m: Method| check_request(&parts(m, h), KEY, &hosts());
        // No key, a wrong key, or an empty run key.
        assert_eq!(
            refused(&[("host", "100.64.0.1")], Method::GET),
            Err(Refusal::Forbidden)
        );
        assert_eq!(
            refused(
                &[("x-sidelight-key", "nope"), ("host", "100.64.0.1")],
                Method::GET
            ),
            Err(Refusal::Forbidden)
        );
        assert_eq!(
            check_request(
                &parts(
                    Method::GET,
                    &[("x-sidelight-key", ""), ("host", "100.64.0.1")]
                ),
                "",
                &hosts()
            ),
            Err(Refusal::Forbidden)
        );
        // Another address (a name a web page made point here), or a foreign origin.
        assert_eq!(
            refused(
                &[("x-sidelight-key", KEY), ("host", "evil.example")],
                Method::GET
            ),
            Err(Refusal::Forbidden)
        );
        assert_eq!(
            refused(
                &[
                    ("x-sidelight-key", KEY),
                    ("host", "100.64.0.1"),
                    ("origin", "http://evil.example")
                ],
                Method::GET
            ),
            Err(Refusal::Forbidden)
        );
        // Changes need the page's own header; asking is never answered.
        assert_eq!(refused(&ok, Method::POST), Err(Refusal::Forbidden));
        assert_eq!(refused(&ok, Method::PUT), Err(Refusal::Forbidden));
        let page = [
            ("x-sidelight-key", KEY),
            ("host", "100.64.0.1"),
            ("origin", "http://100.64.0.1"),
            ("x-sidelight-page", "1"),
        ];
        assert_eq!(refused(&page, Method::POST), Ok(()));
        assert_eq!(refused(&page, Method::OPTIONS), Err(Refusal::NoAsking));
    }

    /// A tiny app file: just Payload/Tiny.app/Info.plist.
    /// The whole path a phone's upload takes on this side: refused without the key; started, sent in two
    /// slices (a repeat answered with where to go on from) and read back as the app; thrown away on request.
    /// The Home Screen icon is Sidelight's own, inside the page, so adding the page never has to fetch it.
    #[test]
    fn the_home_screen_icon_is_inside_the_page() {
        let at = PAGE
            .find(r#"rel="apple-touch-icon" href="data:image/png;base64,"#)
            .unwrap();
        let rest = PAGE[at..].split_once("base64,").unwrap().1;
        let icon = base64::engine::general_purpose::STANDARD
            .decode(&rest[..rest.find('"').unwrap()])
            .unwrap();
        assert_eq!(icon, ICON);
        assert!(!PAGE.contains(r#"href="/icon.png""#));
    }

    /// Every line the page is handed is worded in the word files, none left as its key.
    #[test]
    fn the_pages_words_are_all_written() {
        let words = words();
        for key in PAGE_WORDS {
            let line = words[*key].as_str().unwrap();
            assert!(
                !line.is_empty() && !line.contains(key),
                "{key} has no words"
            );
        }
        assert_eq!(words["lang"], rust_i18n::locale().to_string());
    }

    #[test]
    fn an_upload_is_taken_in_slices_and_read() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let shared = Arc::new(Shared {
                key: KEY.into(),
                hosts: Mutex::new(hosts()),
                upload: Mutex::new(None),
                progress: Mutex::new(Progress::default()),
                questions: Default::default(),
                awake: awake(),
            });
            tokio::spawn(run(listener, shared.clone()));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let call = |method: reqwest::Method, path: &str, key: &str| {
                client
                    .request(method, format!("http://127.0.0.1:{port}{path}"))
                    .header("Host", "100.64.0.1")
                    .header("X-Sidelight-Key", key)
                    .header("X-Sidelight-Page", "1")
            };
            let ipa = tiny_ipa();
            let size = ipa.len();
            let start = json!({ "name": "Tiny.ipa", "size": size }).to_string();
            let refused = call(reqwest::Method::POST, "/upload/start", "wrong");
            assert_eq!(
                refused.body(start.clone()).send().await.unwrap().status(),
                403
            );
            let started: serde_json::Value = call(reqwest::Method::POST, "/upload/start", KEY)
                .body(start.clone())
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let path = format!("/upload/{}", started["id"].as_str().unwrap());
            let half = size / 2;
            let put = |from: usize, to: usize| {
                call(reqwest::Method::PUT, &path, KEY)
                    .header("Content-Range", format!("bytes {from}-{}/{size}", to - 1))
                    .body(ipa[from..to].to_vec())
                    .send()
            };
            assert!(!shared.awake.held());
            assert_eq!(put(0, half).await.unwrap().status(), 200);
            assert!(shared.awake.held(), "the computer may sleep between slices");
            let again = put(0, half).await.unwrap();
            assert_eq!(again.status(), 409);
            let again: serde_json::Value = again.json().await.unwrap();
            assert_eq!(again["received"], half);
            let asked: serde_json::Value = call(reqwest::Method::GET, &path, KEY)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                (asked["received"].as_u64(), asked["size"].as_u64()),
                (Some(half as u64), Some(size as u64))
            );
            let facts: serde_json::Value = put(half, size).await.unwrap().json().await.unwrap();
            assert_eq!(
                (facts["name"].as_str(), facts["version"].as_str()),
                (Some("Tiny"), Some("1.2"))
            );
            // A lost answer to the last slice, or the page reopened: the app's facts are asked for again.
            let get = |path: String| call(reqwest::Method::GET, &path, KEY).send();
            let asked: serde_json::Value = get(path.clone()).await.unwrap().json().await.unwrap();
            assert_eq!(asked["name"].as_str(), Some("Tiny"));
            let state: serde_json::Value =
                get("/state".into()).await.unwrap().json().await.unwrap();
            assert_eq!(state["upload"]["name"].as_str(), Some("Tiny"));
            let again: serde_json::Value = call(reqwest::Method::POST, "/upload/start", KEY)
                .body(start)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                (&again["id"], again["name"].as_str()),
                (&started["id"], Some("Tiny"))
            );
            // Only a phone Sidelight recognises may install.
            let install = json!({ "phone": "U", "refresh": false }).to_string();
            let stranger = call(reqwest::Method::POST, "/install", KEY)
                .header("X-Sidelight-Caller", "100.64.0.77")
                .body(install)
                .send()
                .await;
            assert_eq!(stranger.unwrap().status(), 403);
            let dir = {
                let slot = shared.upload.lock().unwrap();
                let package = slot.as_ref().unwrap().ready().unwrap().clone();
                package.package_file().parent().unwrap().to_path_buf()
            };
            assert!(dir.exists());
            // While an install runs, another Install and a new upload are refused.
            shared.progress.lock().unwrap().running = true;
            let again = json!({ "phone": "U", "refresh": false }).to_string();
            let busy = call(reqwest::Method::POST, "/install", KEY)
                .body(again)
                .send()
                .await;
            assert_eq!(busy.unwrap().status(), 409);
            let another = json!({ "name": "B.ipa", "size": 9 }).to_string();
            let busy = call(reqwest::Method::POST, "/upload/start", KEY)
                .body(another)
                .send()
                .await;
            assert_eq!(busy.unwrap().status(), 400);
            shared.progress.lock().unwrap().running = false;
            // An install's end is shown to the caller that started it, even once its phone has left the list
            // (its last app updated with Auto Refresh off), and to no one else Sidelight doesn't recognise.
            {
                let mut progress = shared.progress.lock().unwrap();
                (progress.id, progress.caller) = (5, "100.64.0.7".parse().ok());
            }
            let state_for = |caller: &str| {
                call(reqwest::Method::GET, "/state", KEY)
                    .header("X-Sidelight-Caller", caller)
                    .send()
            };
            let mine: serde_json::Value =
                state_for("100.64.0.7").await.unwrap().json().await.unwrap();
            assert_eq!(mine["id"], 5);
            let other: serde_json::Value = state_for("100.64.0.77")
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(other["id"], 0);
            shared.progress.lock().unwrap().id = 0;
            // An install is shown only to a phone Sidelight recognises (none here); the icon is the app asked for's.
            *shared.progress.lock().unwrap() = Progress {
                id: 7,
                app: json!({ "name": "A b", "size": 5 }),
                phone: json!({ "name": "Phone" }),
                icon: Some(Bytes::from_static(b"png")),
                ..Progress::default()
            };
            let state = call(reqwest::Method::GET, "/state", KEY)
                .header("X-Sidelight-Caller", "100.64.0.77")
                .send();
            let state: serde_json::Value = state.await.unwrap().json().await.unwrap();
            assert_eq!(
                (state["id"].as_u64(), state["phone"].is_null()),
                (Some(0), true)
            );
            let icon = |asked: &str| get(format!("/app-icon?for={asked}"));
            assert_eq!(icon("A%20b-5").await.unwrap().status(), 200);
            assert_eq!(icon("Tiny-5").await.unwrap().status(), 404);
            *shared.progress.lock().unwrap() = Progress::default();
            // A question during the install is in the page's state; the page's answer goes back to the install.
            let answer = |number: u64, yes: bool| {
                let said = json!({ "number": number, "yes": yes }).to_string();
                call(reqwest::Method::POST, "/answer", KEY)
                    .body(said)
                    .send()
            };
            assert_eq!(answer(1, true).await.unwrap().status(), 409);
            let questions = shared.questions.clone();
            let asking = std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(
                    questions.around(async { crate::certificate_reset::ask("Keep?", "Words") }),
                )
            });
            let asked_by = Instant::now() + std::time::Duration::from_secs(5);
            let state = loop {
                assert!(
                    Instant::now() < asked_by,
                    "the question never reached the page"
                );
                let state = call(reqwest::Method::GET, "/state", KEY)
                    .send()
                    .await
                    .unwrap();
                let state: serde_json::Value = state.json().await.unwrap();
                if !state["question"].is_null() {
                    break state;
                }
            };
            assert_eq!(state["question"]["title"], "Keep?");
            let number = state["question"]["number"].as_u64().unwrap();
            assert_eq!(answer(number + 1, true).await.unwrap().status(), 409);
            assert_eq!(answer(number, true).await.unwrap().status(), 200);
            assert!(asking.join().unwrap());
            let discard = |id: &str| {
                call(reqwest::Method::POST, "/discard", KEY)
                    .body(json!({ "id": id }).to_string())
                    .send()
            };
            discard("another").await.unwrap();
            assert!(shared.upload.lock().unwrap().is_some());
            discard(started["id"].as_str().unwrap()).await.unwrap();
            assert!(shared.upload.lock().unwrap().is_none());
            let gone_by = Instant::now() + std::time::Duration::from_secs(5); // removed on a thread of its own
            while dir.exists() && Instant::now() < gone_by {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(!dir.exists());
        });
    }
}
