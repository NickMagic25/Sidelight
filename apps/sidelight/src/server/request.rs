//! One path for every call to the linked server, with either credential: JSON, a streamed file, or a form of both.
//!
//! What matters to whoever calls is whether a change may have been made. A refusal the server explained is final. No
//! answer, or one that isn't the server's, is `Unreachable` for a look and `Unknown` for a change.
pub mod download;

use std::collections::VecDeque;
use std::fmt;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use reqwest::{Client, Method, Response, StatusCode, header};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, ReadBuf};
use zeroize::Zeroizing;

use super::{Access, Error, Origin, Refusal, Result, plain, safe_id};
use crate::enrollment::{self, Private};

const REPLY: Duration = Duration::from_secs(20);
/// A list of apps or operations; everything else is far smaller.
const REPLY_LIMIT: usize = 4 * 1024 * 1024;
const PIECE: usize = 64 * 1024;

/// One credential at one server.
#[derive(Clone, Debug)]
pub struct Session {
    origin: Origin,
    access: Access,
    token: Private,
}

/// What a call may do, which says how a lost answer is told.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Look,
    Change,
}

/// One call. `Call::get` and `Call::change` start it.
pub struct Call {
    kind: Kind,
    method: Method,
    path: Vec<String>,
    query: Vec<(&'static str, String)>,
    body: Option<(String, Outgoing)>,
    timeout: Duration,
}

impl Call {
    /// `path` is below `/api/v1`, a piece at a time: IDs are checked, never pasted into an address.
    fn new(kind: Kind, method: Method, path: &[&str]) -> Self {
        Self {
            kind,
            method,
            path: path.iter().map(ToString::to_string).collect(),
            query: Vec::new(),
            body: None,
            timeout: REPLY,
        }
    }

    pub fn get(path: &[&str]) -> Self {
        Self::new(Kind::Look, Method::GET, path)
    }

    pub fn change(method: Method, path: &[&str]) -> Self {
        Self::new(Kind::Change, method, path)
    }

    /// A call that only reads, though it isn't a GET (`/accounts` with `status`): a lost answer changed nothing.
    pub fn ask(method: Method, path: &[&str]) -> Self {
        Self::new(Kind::Look, method, path)
    }

    pub fn query(mut self, name: &'static str, value: &str) -> Self {
        self.query.push((name, value.to_owned()));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// How this call's lost answer is told.
    pub(super) fn lost(&self) -> Error {
        lost(self.kind)
    }

    /// The text sent is wiped from memory afterwards: it may hold a password.
    pub fn json(mut self, body: &impl Serialize) -> Self {
        // Room enough that it isn't moved while it grows, which would leave a copy behind.
        let mut text = Zeroizing::new(Vec::with_capacity(8 * 1024));
        serde_json::to_writer(&mut *text, body).expect("a request's own JSON");
        self.body = Some(("application/json".into(), Outgoing::bytes(text)));
        self
    }

    /// The file itself as the body, read as it's sent.
    pub fn file(mut self, file: Outgoing) -> Self {
        self.body = Some(("application/octet-stream".into(), file));
        self
    }

    /// A small file already read, wiped from memory once sent.
    pub fn bytes(self, bytes: Zeroizing<Vec<u8>>) -> Self {
        self.file(Outgoing::bytes(bytes))
    }

    /// A `multipart/form-data` body.
    pub fn form(mut self, form: Form) -> Self {
        let (media, body) = form.finish();
        self.body = Some((media, body));
        self
    }
}

/// How much of a body has been handed over, for a progress bar and for telling whether all of it left.
#[derive(Clone, Default)]
pub struct Sent {
    so_far: Arc<AtomicU64>,
    whole: u64,
}

impl Sent {
    pub fn part(&self) -> f32 {
        match self.whole {
            0 => 0.0,
            whole => (self.so_far.load(Ordering::Relaxed) as f64 / whole as f64) as f32,
        }
    }

    /// Every byte was handed over, so the server may have it all.
    pub fn all(&self) -> bool {
        self.so_far.load(Ordering::Relaxed) >= self.whole
    }
}

impl fmt::Debug for Sent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sent({:.0}%)", self.part() * 100.0)
    }
}

enum Piece {
    Bytes(Bytes),
    File(tokio::fs::File, u64),
}

/// A body of known length, sent a piece at a time.
pub struct Outgoing {
    pieces: VecDeque<Piece>,
    left: u64,
    sent: Sent,
}

impl Outgoing {
    fn bytes(bytes: Zeroizing<Vec<u8>>) -> Self {
        let mut out = Self::empty();
        out.push_bytes(Bytes::from_owner(bytes));
        out
    }

    fn empty() -> Self {
        Self {
            pieces: VecDeque::new(),
            left: 0,
            sent: Sent::default(),
        }
    }

    /// The file at `path`, as long as it is now.
    pub async fn file(path: &Path) -> Result<Self> {
        let mut out = Self::empty();
        out.push_file(path).await?;
        Ok(out)
    }

    fn push_bytes(&mut self, bytes: Bytes) {
        self.left += bytes.len() as u64;
        self.sent.whole = self.left;
        self.pieces.push_back(Piece::Bytes(bytes));
    }

    async fn push_file(&mut self, path: &Path) -> Result<()> {
        let file = tokio::fs::File::open(path).await.map_err(|_| Error::File)?;
        let about = file.metadata().await.map_err(|_| Error::File)?;
        if !about.is_file() {
            return Err(Error::File);
        }
        self.left += about.len();
        self.sent.whole = self.left;
        self.pieces.push_back(Piece::File(file, about.len()));
        Ok(())
    }

    /// Follows the sending from outside.
    pub fn sent(&self) -> Sent {
        self.sent.clone()
    }
}

impl Body for Outgoing {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
        let this = &mut *self;
        let bytes = loop {
            match this.pieces.front_mut() {
                None => return Poll::Ready(None),
                Some(Piece::Bytes(_)) => {
                    let Some(Piece::Bytes(bytes)) = this.pieces.pop_front() else {
                        unreachable!()
                    };
                    if !bytes.is_empty() {
                        break bytes;
                    }
                }
                Some(Piece::File(_, 0)) => {
                    this.pieces.pop_front();
                }
                Some(Piece::File(file, left)) => {
                    let mut piece = vec![0; PIECE.min(usize::try_from(*left).unwrap_or(PIECE))];
                    let mut read = ReadBuf::new(&mut piece);
                    ready!(Pin::new(file).poll_read(cx, &mut read))?;
                    let filled = read.filled().len();
                    if filled == 0 {
                        // Shorter than it was: what was sent isn't the file, so don't end it as if it were.
                        return Poll::Ready(Some(Err(std::io::ErrorKind::UnexpectedEof.into())));
                    }
                    piece.truncate(filled);
                    *left -= filled as u64;
                    break piece.into();
                }
            }
        };
        this.left -= bytes.len() as u64;
        this.sent
            .so_far
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Poll::Ready(Some(Ok(Frame::data(bytes))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// A `multipart/form-data` body, for calls that send files with fields beside them.
pub struct Form {
    boundary: String,
    body: Outgoing,
}

impl Form {
    pub fn new() -> Self {
        Self {
            boundary: format!("sidelight-{}", super::handshake::secret().0.as_str()),
            body: Outgoing::empty(),
        }
    }

    /// The value may be a password, so it's wiped from memory once sent.
    pub fn field(mut self, name: &'static str, value: &Private) -> Self {
        self.head(name, None);
        let value = Zeroizing::new(value.0.as_bytes().to_vec());
        self.body.push_bytes(Bytes::from_owner(value));
        self.body.push_bytes(Bytes::from_static(b"\r\n"));
        self
    }

    /// The file at `path`, under its own name.
    pub async fn file(mut self, name: &'static str, path: &Path) -> Result<Self> {
        let called = path.file_name().unwrap_or_default().to_string_lossy();
        self.head(name, Some(&called));
        self.body.push_file(path).await?;
        self.body.push_bytes(Bytes::from_static(b"\r\n"));
        Ok(self)
    }

    fn head(&mut self, name: &str, file: Option<&str>) {
        let mut head = format!(
            "--{}\r\nContent-Disposition: form-data; name=\"{name}\"",
            self.boundary
        );
        if let Some(file) = file {
            // As browsers write it, so a file's name can't end the quotes or start a header.
            let file = file
                .replace('"', "%22")
                .replace('\r', "%0D")
                .replace('\n', "%0A");
            head += &format!("; filename=\"{file}\"\r\nContent-Type: application/octet-stream");
        }
        head += "\r\n\r\n";
        self.body.push_bytes(head.into());
    }

    fn finish(mut self) -> (String, Outgoing) {
        self.body
            .push_bytes(format!("--{}--\r\n", self.boundary).into());
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }
}

impl Session {
    pub(super) fn new(origin: Origin, access: Access, token: Private) -> Self {
        Self {
            origin,
            access,
            token,
        }
    }

    /// Sends `call` and reads its JSON answer.
    pub async fn send<T: DeserializeOwned>(&self, call: Call) -> Result<T> {
        send(&self.origin, Some((self.access, &self.token)), call).await
    }

    /// Sends `call`, whose answer has nothing in it.
    pub async fn done(&self, call: Call) -> Result<()> {
        let kind = call.kind;
        match exchange(&self.origin, Some((self.access, &self.token)), call).await? {
            Answer::Empty => Ok(()),
            Answer::Json(_) => Err(lost(kind)),
        }
    }
}

/// A call without a credential, or with one that isn't a link's yet.
pub(super) async fn send<T: DeserializeOwned>(
    origin: &Origin,
    bearer: Option<(Access, &Private)>,
    call: Call,
) -> Result<T> {
    let kind = call.kind;
    match exchange(origin, bearer, call).await? {
        Answer::Json(body) => serde_json::from_slice(&body).map_err(|_| lost(kind)),
        Answer::Empty => Err(lost(kind)),
    }
}

/// How an answer that never came, or can't be read, is told.
fn lost(kind: Kind) -> Error {
    match kind {
        Kind::Look => Error::Unreachable,
        Kind::Change => Error::Unknown,
    }
}

enum Answer {
    Empty,
    /// Wiped once read: it may hold a token.
    Json(Zeroizing<Vec<u8>>),
}

fn client(origin: &Origin) -> Result<Client> {
    let builder = enrollment::client();
    #[cfg(test)]
    let builder = builder.https_only(origin.0.scheme() != "http");
    #[cfg(not(test))]
    let _ = origin;
    builder
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|_| Error::Unreachable)
}

async fn exchange(
    origin: &Origin,
    bearer: Option<(Access, &Private)>,
    call: Call,
) -> Result<Answer> {
    let kind = call.kind;
    let response = start(origin, bearer, call, "application/json").await?;
    read(response, kind, bearer.map(|(access, _)| access)).await
}

/// Sends `call`, and gives the answer with none of its body read. `accept` is the media type wanted.
async fn start(
    origin: &Origin,
    bearer: Option<(Access, &Private)>,
    call: Call,
    accept: &'static str,
) -> Result<Response> {
    // Only the path and query change on the reviewed origin.
    let mut url = origin.0.clone();
    if !call.path.iter().all(|piece| safe_id(piece)) {
        return Err(Error::Unreachable);
    }
    url.set_path(&format!("/api/v1/{}", call.path.join("/")));
    if !call.query.is_empty() {
        url.query_pairs_mut().extend_pairs(&call.query);
    }
    let mut request = client(origin)?
        .request(call.method, url)
        .timeout(call.timeout)
        .header(header::ACCEPT, accept);
    if let Some((_, token)) = bearer {
        request = request.bearer_auth(token.0.as_str());
    }
    let mut sent = None;
    if let Some((media, body)) = call.body {
        sent = Some(body.sent());
        request = request
            .header(header::CONTENT_TYPE, media)
            .body(reqwest::Body::wrap(body));
    }
    let lost = lost(call.kind);
    request.send().await.map_err(|error| {
        // A connection never made, or a body that never all left, can't have changed anything.
        match error.is_connect() || sent.is_some_and(|sent| !sent.all()) {
            true => Error::Unreachable,
            false => lost,
        }
    })
}

/// Reads a JSON answer, or the refusal in it.
async fn read(mut response: Response, kind: Kind, access: Option<Access>) -> Result<Answer> {
    let lost = lost(kind);
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return Ok(Answer::Empty);
    }
    // Anything that isn't one JSON answer of a sensible size came from something else, or was cut short.
    let json = is_media(&response, "application/json");
    let long = response
        .content_length()
        .is_some_and(|length| length > REPLY_LIMIT as u64);
    if !json || long {
        return Err(lost);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| lost.clone())? {
        if chunk.len() > REPLY_LIMIT - body.len() {
            return Err(lost);
        }
        body.extend_from_slice(&chunk);
    }
    if status.is_success() {
        return Ok(Answer::Json(body));
    }
    // A server that broke part way may have made the change. 501 is one it doesn't know how to make.
    if kind == Kind::Change && status.is_server_error() && status != StatusCode::NOT_IMPLEMENTED {
        return Err(lost);
    }
    Err(refused(status, &body, access).unwrap_or(lost))
}

/// The answer says once what it is, and it's `wanted`.
fn is_media(response: &Response, wanted: &str) -> bool {
    let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
    let media = types.next().and_then(|media| media.to_str().ok());
    media
        .and_then(|media| media.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case(wanted))
        && types.next().is_none()
}

#[derive(serde::Deserialize)]
struct Problem {
    error: ProblemText,
}

#[derive(serde::Deserialize)]
struct ProblemText {
    code: String,
    #[serde(default)]
    message: String,
}

/// The refusal in the server's own shape. Another's 401 or 403 (a proxy in front) never ends the link.
fn refused(status: StatusCode, body: &[u8], access: Option<Access>) -> Option<Error> {
    let Problem { error } = serde_json::from_slice(body).ok()?;
    let known = error
        .code
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !known || error.code.is_empty() || error.code.len() > 64 {
        return None;
    }
    Some(match (status.as_u16(), error.code.as_str(), access) {
        (401, "unauthorized", Some(access)) => Error::Ended(access),
        (403, "manage_required", _) => Error::ManageRequired,
        _ => Error::Refused(Refusal {
            message: plain(&error.message, 300),
            code: error.code,
        }),
    })
}

#[cfg(test)]
mod tests;
