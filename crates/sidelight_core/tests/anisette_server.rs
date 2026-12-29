//! The anisette server's answers as Sidelight reads them (`omnisette`'s remote provider), against a server on this
//! computer answering from a list: a public server's odd bad answer (a gateway's "502 Bad Gateway" in plain text, an
//! answer that isn't JSON, a dropped connection) is asked again, so one doesn't fail a sign-in, install or refresh.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omnisette::anisette_headers_provider::AnisetteHeadersProvider;
use omnisette::remote_anisette_v3::RemoteAnisetteProviderV3;
use sidelight_core::auth::Said;

const INFO: (&str, &str, &str) = (
    "/v3/client_info",
    "200 OK",
    r#"{"client_info":"<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>","user_agent":"akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0"}"#,
);
const HEADERS: (&str, &str, &str) = (
    "/v3/get_headers",
    "200 OK",
    r#"{"result":"Headers","X-Apple-I-MD-M":"bWFjaGluZQ==","X-Apple-I-MD":"b25jZQ==","X-Apple-I-MD-RINFO":"17106176"}"#,
);
const GATEWAY: &str = "502 Bad Gateway";

/// Answers each request with the next of `answers` (path, status line, body) and notes the path asked; a request for
/// another path than the next answer's is a failure of the test.
fn server(
    answers: &[(&'static str, &'static str, &'static str)],
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let heard = Arc::new(Mutex::new(Vec::new()));
    let (mut answers, log) = (
        answers.iter().copied().collect::<VecDeque<_>>(),
        heard.clone(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut first, mut length) = (String::new(), 0);
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let path = first
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string();
            log.lock().unwrap().push(path.clone());
            let (status, body) = match answers.pop_front() {
                Some((want, status, body)) if want == path => (status, body),
                _ => ("418 I'm a teapot", "not expected"),
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = reader.get_mut().write_all(answer.as_bytes());
        }
    });
    (url, heard)
}

/// A server that counts the requests it takes, each handled by `take`.
fn counting(take: fn(TcpStream)) -> (String, Arc<Mutex<u32>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let knocks = Arc::new(Mutex::new(0));
    let counted = knocks.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            *counted.lock().unwrap() += 1;
            take(stream);
        }
    });
    (url, knocks)
}

/// A folder holding a provisioned machine identity, as Sidelight keeps one, so the provider asks for headers at once.
fn provisioned(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("sidelight-anisette-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = plist::Dictionary::from_iter([
        ("keychain_identifier", plist::Value::Data(vec![7; 16])),
        ("adi_pb", plist::Value::Data(vec![1, 2, 3])),
    ]);
    plist::to_file_xml(dir.join("state.plist"), &state).unwrap();
    dir
}

/// The headers the provider makes through `url`, or its error as the sign-in says it.
fn headers(
    url: String,
    dir: &PathBuf,
) -> Result<std::collections::HashMap<String, String>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut provider = RemoteAnisetteProviderV3::new(url, dir.clone(), "0".into(), None);
    let answer = runtime.block_on(provider.get_authentication_headers());
    let _ = std::fs::remove_dir_all(dir);
    // The log's words: the person is told the same of every server that fails
    answer.map_err(|e| {
        let (why, said) = (e.to_string(), Said::of(&e.into()));
        assert!(matches!(said, Said::AnisetteFailed | Said::NoAnisette));
        match said {
            Said::NoAnisette => said.to_string(),
            _ => why,
        }
    })
}

#[test]
fn a_gateway_error_is_asked_again() {
    let (url, heard) = server(&[
        ("/v3/client_info", GATEWAY, "Bad Gateway"),
        INFO,
        ("/v3/get_headers", GATEWAY, "Bad Gateway"),
        HEADERS,
    ]);
    let made = headers(url, &provisioned("gateway")).unwrap();
    assert_eq!(
        made.get("X-Apple-I-MD-M").map(String::as_str),
        Some("bWFjaGluZQ==")
    );
    assert_eq!(heard.lock().unwrap().len(), 4);
}

#[test]
fn an_answer_that_isnt_json_is_asked_again() {
    let (url, heard) = server(&[
        INFO,
        ("/v3/get_headers", "200 OK", "<html>busy</html>"),
        HEADERS,
    ]);
    assert!(headers(url, &provisioned("not-json")).is_ok());
    assert_eq!(heard.lock().unwrap().len(), 3);
}

#[test]
fn it_gives_up_after_three_bad_answers_and_says_why() {
    let (url, heard) = server(&[
        INFO,
        ("/v3/get_headers", GATEWAY, "Bad Gateway"),
        ("/v3/get_headers", "503 Service Unavailable", ""),
        ("/v3/get_headers", GATEWAY, "Bad Gateway"),
        HEADERS,
    ]);
    let error = headers(url, &provisioned("gives-up")).unwrap_err();
    assert!(
        error.contains("502 Bad Gateway") && error.contains("3 tries"),
        "{error}"
    );
    assert_eq!(heard.lock().unwrap().len(), 4);
}

#[test]
fn a_refusal_is_final_at_once() {
    let (url, heard) = server(&[
        ("/v3/client_info", "404 Not Found", "no such page"),
        INFO,
        HEADERS,
    ]);
    let error = headers(url, &provisioned("refusal")).unwrap_err();
    assert!(error.contains("404 Not Found"), "{error}");
    assert_eq!(heard.lock().unwrap().len(), 1);
}

#[test]
fn a_refused_rate_is_final_at_once() {
    // Asking again within seconds doesn't help a server limiting its rate.
    let (url, heard) = server(&[
        INFO,
        ("/v3/get_headers", "429 Too Many Requests", "slow down"),
        HEADERS,
    ]);
    let error = headers(url, &provisioned("rate")).unwrap_err();
    assert!(error.contains("429"), "{error}");
    assert_eq!(heard.lock().unwrap().len(), 2);
}

#[test]
fn a_server_slow_to_fail_is_not_asked_again() {
    // A gateway that says 502 only after a wait of its own: asking it again would only hold up the next server.
    let (url, knocks) = counting(|stream| {
        let mut reader = BufReader::new(stream);
        let (mut asked, mut line) = (String::new(), String::from("."));
        let _ = reader.read_line(&mut asked);
        while !matches!(line.as_str(), "\r\n" | "") {
            line.clear();
            let _ = reader.read_line(&mut line);
        }
        let mut send = |status: &str, body: &str| {
            let length = body.len();
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = reader.get_mut().write_all(answer.as_bytes());
        };
        if asked.contains(INFO.0) {
            return send(INFO.1, INFO.2);
        }
        std::thread::sleep(std::time::Duration::from_secs(11));
        send(GATEWAY, "bad");
    });
    let error = headers(url, &provisioned("slow")).unwrap_err();
    assert!(
        error.contains("502 Bad Gateway") && !error.contains("tries"),
        "{error}"
    );
    assert_eq!(*knocks.lock().unwrap(), 2, "its client info, then once");
}

/// Silent from the first question on: left in seconds (three here, 20 as it's released) for the next server.
#[test]
fn a_silent_server_is_left_soon() {
    let (url, knocks) = counting(|stream| {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(60));
            drop(stream);
        });
    });
    let began = std::time::Instant::now();
    let error = headers(url, &provisioned("silent")).unwrap_err();
    assert_eq!(error, Said::NoAnisette.to_string());
    assert!(began.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(*knocks.lock().unwrap(), 1);
}

#[test]
fn the_servers_own_error_is_taken_whatever_its_status() {
    // As before: the server's own error in its JSON (a "not provisioned" is answered by setting up again).
    let (url, heard) = server(&[
        INFO,
        (
            "/v3/get_headers",
            "500 Internal Server Error",
            r#"{"result":"GetHeadersError","message":"busy"}"#,
        ),
        HEADERS,
    ]);
    let error = headers(url, &provisioned("own-error")).unwrap_err();
    assert!(error.contains("Anisette server error: busy"), "{error}");
    assert_eq!(heard.lock().unwrap().len(), 2);
}

#[test]
fn a_dropped_connection_is_asked_again() {
    // A server that hangs up without answering (a closed port is no test here: some networks drop the knock).
    let (url, knocks) = counting(|stream| {
        let _ = BufReader::new(&stream).read_line(&mut String::new());
    });
    let error = headers(url, &provisioned("dropped")).unwrap_err();
    assert_eq!(error, Said::NoAnisette.to_string());
    assert_eq!(*knocks.lock().unwrap(), 3);
}

#[test]
#[ignore = "asks the public anisette server and Apple: run by hand with --ignored"]
fn a_fresh_set_up_through_the_public_server() {
    let _ = rustls::crypto::ring::default_provider().install_default(); // as the app does at start
    let dir = std::env::temp_dir().join(format!("sidelight-anisette-fresh-{}", std::process::id()));
    let made = headers(omnisette::DEFAULT_ANISETTE_URL_V3.into(), &dir).unwrap();
    assert!(made.contains_key("X-Apple-I-MD-M") && made.contains_key("X-Apple-I-MD"));
}
