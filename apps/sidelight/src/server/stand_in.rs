//! A server that says what a test tells it to, on this computer only, and remembers what it was asked.
use std::path::PathBuf;

use chrono::{Duration, Utc};
use futures::channel::oneshot;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::{Linked, Management, Mode, Origin, Record};
use crate::enrollment::Private;

pub enum Reply {
    Json(u16, String),
    /// Anything at all, such as a proxy's own page.
    Raw(String),
    /// A file of this media type.
    File(&'static str, Vec<u8>),
    /// 204.
    Nothing,
    /// The whole request is read, and then the line goes dead.
    Dies,
    /// The whole request is read, which is then said here, and never answered.
    Stalls(oneshot::Sender<()>),
    /// The whole request is read, which is then said here, and never answered. Then it's said that whoever asked hung up.
    Hangs(oneshot::Sender<()>, oneshot::Sender<()>),
    /// The whole request is read, which is then said here, and answered with this JSON once told to.
    Waits(oneshot::Sender<()>, oneshot::Receiver<()>, String),
    /// The line goes dead part way through the request.
    DiesEarly,
}

pub fn refusal(status: u16, code: &str) -> Reply {
    Reply::Json(
        status,
        format!(r#"{{"error":{{"code":"{code}","message":"Because."}}}}"#),
    )
}

#[derive(Debug)]
pub struct Asked {
    /// `GET /api/v1/apps`
    pub line: String,
    pub bearer: Option<String>,
    pub head: String,
    pub body: Vec<u8>,
}

impl Asked {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// Answers one request with each reply, in order, and then gives back what it was asked.
pub async fn serve(replies: Vec<Reply>) -> (Origin, JoinHandle<Vec<Asked>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Origin::loopback(listener.local_addr().unwrap().port());
    let serving = tokio::spawn(async move {
        let mut asked = Vec::new();
        for reply in replies {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
            }
            if matches!(reply, Reply::DiesEarly) {
                stream.read_exact(&mut [0; 10]).await.unwrap();
                continue;
            }
            let header = |name: &str| {
                head.lines()
                    .find_map(|line| line.strip_prefix(&format!("{name}: ")))
                    .map(str::to_owned)
            };
            assert!(header("origin").is_none() && header("cookie").is_none());
            let length = header("content-length").map_or(0, |length| length.parse().unwrap());
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            asked.push(Asked {
                line: head
                    .lines()
                    .next()
                    .unwrap()
                    .trim_end_matches(" HTTP/1.1")
                    .into(),
                bearer: header("authorization")
                    .map(|value| value.trim_start_matches("Bearer ").into()),
                head,
                body,
            });
            let reply = match reply {
                Reply::Waits(read, go, body) => {
                    let _ = read.send(());
                    go.await.unwrap();
                    Reply::Json(200, body)
                }
                reply => reply,
            };
            let answer = match reply {
                Reply::File(media, bytes) => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {media}\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                    // Whoever asked may have heard enough.
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.shutdown().await;
                    continue;
                }
                Reply::Json(status, body) => format!(
                    "HTTP/1.1 {status} Reply\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
                Reply::Raw(answer) => answer,
                Reply::Nothing => "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".into(),
                Reply::Dies | Reply::DiesEarly => continue,
                Reply::Waits(..) => unreachable!(),
                Reply::Hangs(read, over) => {
                    let _ = read.send(());
                    tokio::spawn(async move {
                        let _ = stream.read(&mut [0]).await;
                        let _ = over.send(());
                    });
                    continue;
                }
                Reply::Stalls(read) => {
                    let _ = read.send(());
                    tokio::spawn(async move {
                        let _open = stream;
                        std::future::pending::<()>().await;
                    });
                    continue;
                }
            };
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        asked
    });
    (origin, serving)
}

pub const LINK: char = 'a';
pub const MANAGE: char = 'b';

pub fn token(digit: char) -> Private {
    digit.to_string().repeat(64).into()
}

/// A link to the server at `origin`, with management locked.
pub fn linked(origin: Origin, mode: Mode) -> Linked {
    Linked::new(
        Record {
            origin,
            id: "11".repeat(32),
            name: "Desk".into(),
            mode,
            expires: Utc::now() + Duration::days(30),
        },
        token(LINK),
    )
}

pub fn management(minutes: i64) -> Management {
    Management::new(token(MANAGE), Utc::now() + Duration::minutes(minutes))
}

/// An empty folder of the test's own.
pub fn folder(name: &str) -> PathBuf {
    let folder =
        std::env::temp_dir().join(format!("sidelight-server-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}
