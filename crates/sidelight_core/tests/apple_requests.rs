//! Apple's sign-in and developer services against a mock of Apple's servers: a small HTTPS server on this computer that
//! answers as `gsa.apple.com` and `developerservices2.apple.com` (reached through the test builds' switch in
//! `client()`), with a fake account whose password goes through the same SRP exchange Apple uses, and the fake
//! replies in `fixtures/apple`. Each test keeps what happened as text in `fixtures/apple-requests/`:
//! every request as sent (method, address, headers, body; random values named, not shown), every prompt shown to the
//! user, every outcome and every result-log line. `SIDELIGHT_RECORD_REQUESTS=1` writes the text again, for a
//! deliberate change only.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use aes::cipher::BlockModeEncrypt;
use aes_gcm::aes::Aes256;
use aes_gcm::{AeadInOut, AesGcm, KeyInit, Nonce, aes::cipher::consts::U16};
use cbc::cipher::{KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, Mac};
use plist::{Dictionary, Value};
use sha2::{Digest, Sha256};
use sidelight_core::auth::anisette_data::AnisetteData;
use sidelight_core::auth::{Account, TwoFactorAction};
use sidelight_core::developer::{DeveloperSession, Platform};
use sidelight_core::routes::{Identity, Route, Routes, SavedAccounts};
use sidelight_core::{AnisetteConfiguration, Error};
use srp::groups::G2048;

const EMAIL: &str = "name@example.com";
const PASSWORD: &str = "made-up password";
const TEAM: &str = "ABCDE12345";
const XCODE: &str = "com.apple.gs.xcode.auth";
const SESSION_KEY: [u8; 32] = [0x11; 32];
const SALT: [u8; 16] = [0x33; 16];
const ITERATIONS: i64 = 1000;
const SERVER_SECRET: [u8; 32] = [0x44; 32];
const MAC: &str =
    "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>";
const USER_AGENT: &str = "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0";
const CLIENT_TIME: &str = "2026-01-01T12:00:00Z";
const PHONES: &str = r#"{"trustedPhoneNumbers":[{"numberWithDialCode":"+44 ••••• ••••01","lastTwoDigits":"01","pushMode":"sms","id":3},{"numberWithDialCode":"+44 ••••• ••••02","lastTwoDigits":"02","pushMode":"sms","id":4}],"recoveryUrl":"https://iforgot.apple.com/phone/add"}"#;
const OPEN: &str = r#"{"trustedPhoneNumbers":[{"numberWithDialCode":"+44 ••••• ••••01","lastTwoDigits":"01","pushMode":"sms","id":3}],"securityCode":{"length":6,"tooManyCodesSent":false,"tooManyCodesValidated":false,"securityCodeLocked":false,"securityCodeCooldown":false},"mode":"sms","type":"verification","trustedPhoneNumber":{"lastTwoDigits":"01","pushMode":"sms","id":3}}"#;
const WRONG_CODE: &str = r#"{"serviceErrors":[{"code":"-21669","title":"Incorrect verification code.","message":"Please try again."}]}"#;

// ---- The mock server ----

/// In place of a status: no answer at all, the connection closed or left open.
const DROPPED: u16 = 0;
const SILENT: u16 = 1;

/// What the mock does with the next request; requests must come in this order.
enum Step {
    /// The password exchange's first half (`o` init), answered as Apple does
    Init,
    /// Its second half (`o` complete): the proof checked, then this status with Apple's proof and the account's data
    Complete(Dictionary),
    /// The token step (`o` apptokens): its checksum checked, the token sealed with the account's key
    Token,
    /// This answer (status, content type, body) to the request named (`GET /auth`, `POST /grandslam/GsService2 init`)
    Answer(&'static str, u16, &'static str, Vec<u8>),
    /// The connection closed without an answer
    Drop(&'static str),
    /// Not a word, until the one asking gives up
    Silent(&'static str),
    /// The anisette server's client info, a new machine identity (all this byte) set up in the folder meanwhile, as the
    /// set-up itself would ask Apple
    SetUp(PathBuf, u8),
}

impl Step {
    fn key(&self) -> &str {
        match self {
            Step::Init => "POST /grandslam/GsService2 init",
            Step::Complete(_) => "POST /grandslam/GsService2 complete",
            Step::Token => "POST /grandslam/GsService2 apptokens",
            Step::Answer(key, ..) | Step::Drop(key) | Step::Silent(key) => key,
            Step::SetUp(..) => "GET /v3/client_info",
        }
    }
}

/// The account as Apple holds it.
#[derive(Clone, Copy)]
struct Held {
    password: &'static str,
    scheme: &'static str,
    pet: bool,
}

const HELD: Held = Held {
    password: PASSWORD,
    scheme: "s2k",
    pet: false,
};

struct Script {
    steps: VecDeque<Step>,
    log: Vec<String>,
    /// Each request's name, as a step's `key`
    asked: Vec<String>,
    held: Held,
    /// The verifier and the person's public number of the exchange under way
    exchange: Option<(Vec<u8>, Vec<u8>)>,
}

struct Apple {
    now: Mutex<Option<Script>>,
    /// Where it listens: also the address of the second route's anisette server (`another_server`)
    address: String,
}

fn apple() -> &'static Apple {
    static APPLE: OnceLock<Apple> = OnceLock::new();
    APPLE.get_or_init(|| {
        // Without it, `client()` ignores the mock and these fake sign-ins would go to Apple itself
        assert!(
            option_env!("SIDELIGHT_TEST_SWITCHES").is_some(),
            "build the tests with SIDELIGHT_TEST_SWITCHES=1"
        );
        let (config, root) = certificates();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let file =
            std::env::temp_dir().join(format!("sidelight-mock-apple-{}.der", std::process::id()));
        std::fs::write(&file, root).unwrap();
        // Safe here: every test holds ONE_AT_A_TIME, so no other thread reads the environment meanwhile.
        unsafe {
            std::env::set_var("SIDELIGHT_TEST_AT_ONCE", "1");
            std::env::set_var(
                "SIDELIGHT_TEST_APPLE",
                format!("{address} {}", file.display()),
            )
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let config = config.clone();
                std::thread::spawn(move || serve(config, stream));
            }
        });
        Apple {
            now: Mutex::new(None),
            address: address.to_string(),
        }
    })
}

/// A certificate authority made for the run, and the mock's certificate for both of Apple's names.
fn certificates() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new());
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Mock Apple server");
    let ca = rcgen::Certificate::from_params(params).unwrap();
    let mut params = rcgen::CertificateParams::new(vec![
        "gsa.apple.com".to_string(),
        "developerservices2.apple.com".to_string(),
    ]);
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = rcgen::Certificate::from_params(params).unwrap();
    let chain = vec![rustls::pki_types::CertificateDer::from(
        leaf.serialize_der_with_signer(&ca).unwrap(),
    )];
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(leaf.serialize_private_key_der());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key.into())
        .unwrap();
    (Arc::new(config), ca.serialize_der().unwrap())
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn serve(config: Arc<rustls::ServerConfig>, tcp: TcpStream) {
    let tls = rustls::ServerConnection::new(config).unwrap();
    let mut stream = BufReader::new(rustls::StreamOwned::new(tls, tcp));
    while let Some(request) = read_request(&mut stream) {
        let close = request
            .headers
            .iter()
            .any(|(n, v)| n.eq_ignore_ascii_case("connection") && v == "close");
        let (status, kind, body) = answer(&request);
        if status == SILENT {
            read_request(&mut stream);
        }
        if [DROPPED, SILENT].contains(&status) {
            return;
        }
        // A server that closes says so, as Apple's does: else the client may reuse the connection while it closes
        let ending = if close { "Connection: close\r\n" } else { "" };
        let length = format!("Content-Length: {}\r\n", body.len());
        let head =
            format!("HTTP/1.1 {status} Answer\r\nContent-Type: {kind}\r\n{length}{ending}\r\n");
        let out = stream.get_mut();
        let sent = out
            .write_all(head.as_bytes())
            .and_then(|_| out.write_all(&body))
            .and_then(|_| out.flush());
        if sent.is_err() || close {
            out.conn.send_close_notify();
            let _ = out.flush();
            return;
        }
    }
}

fn read_request(stream: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    stream.read_line(&mut line).ok().filter(|n| *n > 0)?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).ok()?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(": ")?;
        headers.push((name.to_string(), value.to_string()));
    }
    let length = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"));
    let mut body = vec![0; length.map_or(0, |(_, v)| v.parse().unwrap())];
    stream.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

/// Notes the request, then answers it as the next step says.
fn answer(request: &Request) -> (u16, &'static str, Vec<u8>) {
    let mut now = apple().now.lock().unwrap();
    let Some(script) = now.as_mut() else {
        return (500, "text/plain", b"no test under way".to_vec());
    };
    let gsa = (request.path == "/grandslam/GsService2").then(|| gsa_request(&request.body));
    let operation = gsa
        .as_ref()
        .and_then(|r| r.get("o"))
        .and_then(Value::as_string)
        .unwrap_or_default();
    let key = format!("{} {} {operation}", request.method, request.path);
    script.log.push(described(request));
    script.asked.push(key.trim_end().to_string());
    let step = match script.steps.front() {
        Some(step) if step.key() == key.trim_end() => script.steps.pop_front().unwrap(),
        _ => {
            script
                .log
                .push(format!("< 500 (not expected: {})", key.trim_end()));
            return (500, "text/plain", b"not expected".to_vec());
        }
    };
    let (status, kind, body, label) = match step {
        _ if gsa.as_ref().is_some_and(names_no_app) => {
            let label = "(turned away: the request names no app)".to_string();
            (200, "text/x-xml-plist", turned_away(), label)
        }
        Step::Init => {
            let (body, label) = init(script, gsa.as_ref().unwrap());
            (200, "text/x-xml-plist", body, label)
        }
        Step::Complete(status) => {
            let (body, label) = complete(script, gsa.as_ref().unwrap(), status);
            (200, "text/x-xml-plist", body, label)
        }
        Step::Token => {
            let (body, label) = token(gsa.as_ref().unwrap());
            (200, "text/x-xml-plist", body, label)
        }
        Step::Answer(_, status, kind, body) => (status, kind, body, String::new()),
        Step::Drop(_) => (DROPPED, "", Vec::new(), "(the connection dropped)".into()),
        Step::Silent(_) => (SILENT, "", Vec::new(), "(silent)".into()),
        Step::SetUp(state, identity) => {
            let gone = !state.join("state.plist").exists();
            set_up(&state, identity);
            let label = format!("(identity {identity} set up, the old one gone: {gone})");
            (200, "application/json", client_info(), label)
        }
    };
    script
        .log
        .push(format!("< {status} {label}").trim_end().to_string());
    (status, kind, body)
}

/// The request as text: headers sorted by name (repeats kept), the body as sent with its random values named.
fn described(request: &Request) -> String {
    let host = request
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("host"))
        .map_or("?", |(_, v)| v);
    let mut out = vec![format!(
        "> {} https://{host}{}",
        request.method, request.path
    )];
    let mut headers = request.headers.clone();
    headers.sort_by_key(|(n, _)| n.to_ascii_lowercase());
    for (name, value) in headers {
        let value = match name.to_ascii_lowercase().as_str() {
            "content-length" if value == request.body.len().to_string() => {
                "(the body's length)".to_string()
            }
            "x-apple-i-client-time" => client_time(value),
            _ => value,
        };
        out.push(format!("  {name}: {value}"));
    }
    let body = match std::str::from_utf8(&request.body) {
        _ if request.body.is_empty() => String::new(),
        Ok(text) if text.starts_with("<?xml") => plist_text(&request.body),
        Ok(text) => text.to_string(),
        Err(_) => format!("({} bytes, not text)", request.body.len()),
    };
    out.extend(body.lines().map(|l| format!("  | {l}")));
    out.join("\n")
}

/// A plist body: checked to be exactly what the plist writer makes of it, then written again with the sign-in data's
/// headers (`cpd`, from a map in no set order) sorted and random values named.
fn plist_text(body: &[u8]) -> String {
    let value: Value = plist::from_bytes(body).unwrap();
    let mut again = Vec::new();
    value.to_writer_xml(&mut again).unwrap();
    let mut out = String::new();
    if again != body {
        out.push_str("(not as the plist writer writes it)\n");
    }
    let mut written = Vec::new();
    named(value).to_writer_xml(&mut written).unwrap();
    out + &String::from_utf8(written).unwrap()
}

fn named(value: Value) -> Value {
    let Value::Dictionary(dict) = value else {
        return value;
    };
    let mut out = Dictionary::new();
    for (key, value) in dict {
        let value = match (key.as_str(), value) {
            ("A2k" | "M1", Value::Data(_)) => Value::String("(random)".into()),
            ("requestId" | "machineId", Value::String(id)) if is_uuid(&id) => {
                Value::String("(random UUID)".into())
            }
            ("cpd", Value::Dictionary(mut cpd)) => {
                cpd.sort_keys();
                if let Some(Value::String(time)) = cpd.get_mut("X-Apple-I-Client-Time") {
                    *time = client_time(std::mem::take(time));
                }
                Value::Dictionary(cpd)
            }
            (_, value) => named(value),
        };
        out.insert(key, value);
    }
    Value::Dictionary(out)
}

/// The time set by the test, or the moment an anisette server gave new data.
fn client_time(time: String) -> String {
    let given = time != CLIENT_TIME && time.len() == CLIENT_TIME.len() && time.ends_with('Z');
    if given { "(now)".into() } else { time }
}

fn is_uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4) && id == id.to_uppercase()
}

fn gsa_request(body: &[u8]) -> Dictionary {
    let value: Dictionary = plist::from_bytes(body).unwrap_or_default();
    value
        .get("Request")
        .and_then(Value::as_dictionary)
        .cloned()
        .unwrap_or_default()
}

/// Apple turns such a request away, whoever signs in (docs/apple-changes.md).
fn names_no_app(request: &Dictionary) -> bool {
    let cpd = request.get("cpd").and_then(Value::as_dictionary);
    cpd.is_none_or(|cpd| !cpd.contains_key("capp"))
}

fn turned_away() -> Vec<u8> {
    let words = "Your account information was entered incorrectly.";
    let status = dict([("ec", (-20970).into()), ("em", words.into())]);
    response(dict([("Status", Value::Dictionary(status))]))
}

fn verifier(held: Held, username: &str) -> Vec<u8> {
    let hashed = Sha256::digest(held.password.as_bytes());
    let hashed = match held.scheme {
        "s2k_fo" => hex::encode(hashed).into_bytes(),
        _ => hashed.to_vec(),
    };
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2::<Hmac<Sha256>>(&hashed, &SALT, ITERATIONS as u32, &mut key).unwrap();
    srp::Client::<G2048, Sha256>::new_with_options(false).compute_verifier(
        username.as_bytes(),
        &key,
        &SALT,
    )
}

fn init(script: &mut Script, request: &Dictionary) -> (Vec<u8>, String) {
    let username = request
        .get("u")
        .and_then(Value::as_string)
        .unwrap_or_default();
    let a_pub = request
        .get("A2k")
        .and_then(Value::as_data)
        .unwrap_or_default()
        .to_vec();
    let v = verifier(script.held, username);
    let b_pub = srp::Server::<G2048, Sha256>::new().compute_public_ephemeral(&SERVER_SECRET, &v);
    script.exchange = Some((v, a_pub));
    let reply = dict([
        (
            "Status",
            Value::Dictionary(dict([
                ("ec", 0.into()),
                ("em", "".into()),
                ("hsc", 200.into()),
            ])),
        ),
        ("s", Value::Data(SALT.to_vec())),
        ("B", Value::Data(b_pub)),
        ("i", ITERATIONS.into()),
        ("c", "made-up-c".into()),
        ("sp", script.held.scheme.into()),
    ]);
    (
        response(reply),
        format!("(the exchange's first half, {})", script.held.scheme),
    )
}

fn complete(script: &mut Script, request: &Dictionary, status: Dictionary) -> (Vec<u8>, String) {
    let username = request
        .get("u")
        .and_then(Value::as_string)
        .unwrap_or_default();
    let m1 = request
        .get("M1")
        .and_then(Value::as_data)
        .unwrap_or_default();
    let (v, a_pub) = script.exchange.take().expect("the first half");
    let server = srp::Server::<G2048, Sha256>::new();
    let proof = server
        .process_reply(username.as_bytes(), &SALT, &SERVER_SECRET, &v, &a_pub)
        .unwrap();
    if proof.verify_client(m1).is_err() {
        let refused = dict([
            ("ec", (-20101).into()),
            (
                "em",
                "Your Apple ID or password was entered incorrectly.".into(),
            ),
        ]);
        return (
            response(dict([("Status", Value::Dictionary(refused))])),
            "(the proof didn't match)".into(),
        );
    }
    let mut spd = dict([
        ("adsid", "000000-00-made-up-dsid".into()),
        ("GsIdmsToken", "made-up-idms-token".into()),
        ("sk", Value::Data(SESSION_KEY.to_vec())),
        ("c", Value::Data(b"made-up-token-c".to_vec())),
        ("fn", "Test".into()),
        ("ln", "Person".into()),
    ]);
    if script.held.pet {
        let pet = dict([("token", "made-up-pet".into()), ("duration", 300.into())]);
        spd.insert(
            "t".into(),
            Value::Dictionary(dict([("com.apple.gs.idms.pet", Value::Dictionary(pet))])),
        );
    }
    let mut plain = Vec::new();
    Value::Dictionary(spd).to_writer_xml(&mut plain).unwrap();
    let hmac = |name: &str| {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(proof.key()).unwrap();
        mac.update(name.as_bytes());
        mac.finalize().into_bytes().to_vec()
    };
    let (key, iv) = (hmac("extra data key:"), hmac("extra data iv:"));
    let sealed = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv[..16])
        .unwrap()
        .encrypt_padded_vec::<Pkcs7>(&plain);
    let reply = dict([
        ("Status", Value::Dictionary(status)),
        ("M2", Value::Data(proof.proof().to_vec())),
        ("spd", Value::Data(sealed)),
        ("np", Value::Data(vec![0x55; 32])),
    ]);
    (response(reply), "(the proof matched the password)".into())
}

fn token(request: &Dictionary) -> (Vec<u8>, String) {
    let text = |key| {
        request
            .get(key)
            .and_then(Value::as_string)
            .unwrap_or_default()
            .to_string()
    };
    let app = request
        .get("app")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_string);
    let app = app.unwrap_or_default();
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&SESSION_KEY).unwrap();
    mac.update(format!("apptokens{}{app}", text("u")).as_bytes());
    let checked =
        request.get("checksum").and_then(Value::as_data) == Some(&mac.finalize().into_bytes()[..]);
    let reply = dict([
        (
            "Status",
            Value::Dictionary(dict([
                ("ec", 0.into()),
                ("em", "".into()),
                ("hb", 0.into()),
            ])),
        ),
        (
            "et",
            Value::Data(sealed_token(app, "made-up-xcode-token", b"XYZ")),
        ),
    ]);
    let label = if checked {
        "(the checksum matched; the token sealed)"
    } else {
        "(the checksum didn't match)"
    };
    (response(reply), label.into())
}

/// The token as Apple seals it: a header, the IV, then AES-256-GCM with a 16-byte nonce and the header as extra data.
fn sealed_token(app: &str, token: &str, header: &[u8]) -> Vec<u8> {
    let inner = dict([("token", token.into()), ("duration", 31536000.into())]);
    let t = dict([(
        "t",
        Value::Dictionary(dict([(app, Value::Dictionary(inner))])),
    )]);
    let mut buf = Vec::new();
    Value::Dictionary(t).to_writer_xml(&mut buf).unwrap();
    let iv = [0x22; 16];
    let cipher = AesGcm::<Aes256, U16>::new(
        &aes_gcm::Key::<AesGcm<Aes256, U16>>::try_from(&SESSION_KEY[..]).unwrap(),
    );
    cipher
        .encrypt_in_place(&Nonce::<U16>::try_from(&iv[..]).unwrap(), header, &mut buf)
        .unwrap();
    [header, &iv, &buf].concat()
}

fn dict<const N: usize>(pairs: [(&str, Value); N]) -> Dictionary {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn response(inner: Dictionary) -> Vec<u8> {
    plist_bytes(dict([("Response", Value::Dictionary(inner))]))
}

fn plist_bytes(dict: Dictionary) -> Vec<u8> {
    let mut out = Vec::new();
    Value::Dictionary(dict).to_writer_xml(&mut out).unwrap();
    out
}

fn plist_answer(key: &'static str, status: u16, dict: Dictionary) -> Step {
    Step::Answer(key, status, "text/x-xml-plist", plist_bytes(dict))
}

fn json_answer(key: &'static str, status: u16, text: &str) -> Step {
    Step::Answer(key, status, "application/json", text.as_bytes().to_vec())
}

/// One of the fake replies in `fixtures/apple`.
fn fixture(key: &'static str, name: &str) -> Step {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/apple")
        .join(name);
    let kind = if name.ends_with(".json") {
        "application/json"
    } else {
        "text/x-xml-plist"
    };
    Step::Answer(key, 200, kind, std::fs::read(path).unwrap())
}

fn code_status(fields: &[(&str, Value)]) -> Dictionary {
    let mut status = dict([("ec", 0.into()), ("em", "".into()), ("hsc", 200.into())]);
    status.extend(fields.iter().map(|(k, v)| (k.to_string(), v.clone())));
    status
}

fn validated(ec: i64, em: &str) -> Step {
    plist_answer(
        "GET /grandslam/GsService2/validate",
        200,
        dict([("ec", ec.into()), ("em", em.into())]),
    )
}

// ---- Running a test against it ----

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn note(line: impl Into<String>) {
    if let Some(script) = apple().now.lock().unwrap().as_mut() {
        script.log.push(line.into());
    }
}

/// Runs `body` with the mock answering `steps`, then checks everything noted against `<name>.txt`.
fn scenario<F, Fut>(name: &str, held: Held, steps: Vec<Step>, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut log = run(held, steps, body).join("\n") + "\n";
    // These send the same requests over and over: only which identity asked is kept, and not how often the search asked
    // whether the sign-in is still wanted, which depends on the computer's speed
    if name.starts_with("refused-identit") {
        let kept = |l: &&str| {
            (!l.starts_with("  ") || l.starts_with("  | {"))
                && !l.starts_with("asked for the Apple ID")
        };
        let lines = log.lines().filter(kept);
        log = lines.map(|l| format!("{l}\n")).collect();
    }
    let address = &apple().address;
    let named = address.replace("127.0.0.1", "localhost");
    let log = log.replace(address, "another-server");
    check(name, &log.replace(&named, "a-second-server"));
}

/// Runs `body` with the mock answering `steps`: everything noted, and the result log.
fn run<F, Fut>(held: Held, steps: Vec<Step>, body: F) -> Vec<String>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: Future<Output = ()>,
{
    let _one: MutexGuard<()> = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let apple = apple();
    let dir = std::env::temp_dir().join(format!("sidelight-requests-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let routes = Routes {
        active: Some(route()),
        servers: vec![route().server],
        identities: vec![route().identity],
        ..Routes::default()
    };
    std::fs::write(
        dir.join("sign-in-routes.json"),
        serde_json::to_vec_pretty(&routes).unwrap(),
    )
    .unwrap();
    let steps = steps.into();
    *apple.now.lock().unwrap() = Some(Script {
        steps,
        log: Vec::new(),
        asked: Vec::new(),
        held,
        exchange: None,
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(body(dir.clone()));
    let script = apple.now.lock().unwrap().take().unwrap();
    let mut log = script.log;
    log.extend(
        script
            .steps
            .iter()
            .map(|s| format!("(never asked for: {})", s.key())),
    );
    log.extend(results(&dir));
    let _ = std::fs::remove_dir_all(&dir);
    log
}

/// The result log's lines, without their times.
fn results(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("results.log")).unwrap_or_default();
    text.lines()
        .map(|line| {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            value.as_object_mut().unwrap().remove("t");
            format!("results.log: {value}")
        })
        .collect()
}

fn check(name: &str, text: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/fixtures/apple-requests/{name}.txt"));
    let recording = std::env::var("SIDELIGHT_RECORD_REQUESTS").as_deref() == Ok("1");
    if recording && std::fs::read_to_string(&path).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        panic!(
            "recorded {name}.txt: read its difference, then run again without SIDELIGHT_RECORD_REQUESTS"
        );
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    if let Some((i, (w, g))) = want
        .lines()
        .zip(text.lines())
        .enumerate()
        .find(|(_, (w, g))| w != g)
    {
        // What happened next too (requests, answers and notes; not headers), since an error shows only in a later note
        let next: Vec<&str> = text
            .lines()
            .skip(i + 1)
            .filter(|l| !l.starts_with("  "))
            .take(30)
            .collect();
        panic!(
            "{name} went differently, line {}:\n  recorded {w}\n  now      {g}\nthen:\n{}",
            i + 1,
            next.join("\n")
        );
    }
    assert_eq!(
        want.lines().count(),
        text.lines().count(),
        "{name}: a different number of lines"
    );
}

fn route() -> Route {
    let identity = Identity {
        client_info: MAC.into(),
        user_agent: USER_AGENT.into(),
    };
    Route {
        server: "https://127.0.0.1:9".into(),
        identity,
    }
}

fn base_headers(client_info: Option<&str>) -> HashMap<String, String> {
    let mut headers: HashMap<String, String> = [
        ("X-Apple-I-Client-Time", CLIENT_TIME),
        ("X-Apple-I-SRL-NO", "0"),
        ("X-Apple-I-TimeZone", "UTC"),
        ("X-Apple-Locale", "en_US"),
        ("X-Apple-I-MD-RINFO", "17106176"),
        ("X-Apple-I-MD-LU", "4D414445555041"),
        ("X-Mme-Device-Id", "00000000-0000-4000-A000-0000000000AA"),
        ("X-Apple-I-MD", "TWFkZS11cCBvbmUtdGltZQ=="),
        ("X-Apple-I-MD-M", "TWFkZS11cCBtYWNoaW5l"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    if let Some(info) = client_info {
        headers.insert("X-Mme-Client-Info".into(), info.into());
    }
    headers
}

fn anisette(dir: &Path) -> AnisetteData {
    AnisetteData {
        base_headers: base_headers(Some(MAC)),
        user_agent: USER_AGENT.into(),
        generated_at: SystemTime::now(),
        config: AnisetteConfiguration::new().set_configuration_path(dir.to_path_buf()),
        route: route(),
        through: route().server,
    }
}

fn error(e: &Error) -> String {
    match e {
        // The words come from the system's network library
        Error::Anisette(_) => "Anisette(..)".into(),
        Error::Reqwest(_) => "Reqwest(..)".into(),
        e => format!("{e:?}"),
    }
}

fn signed_in(result: &Result<Account, Error>) -> String {
    let account = match result {
        Ok(account) => account,
        Err(e) => return format!("= {}", error(e)),
    };
    let mut keys: Vec<_> = account
        .spd
        .iter()
        .flat_map(|spd| spd.keys().cloned())
        .collect();
    keys.sort();
    let appleid = account
        .spd
        .as_ref()
        .and_then(|spd| spd.get("appleId"))
        .and_then(Value::as_string);
    format!(
        "= signed in: data {keys:?}, appleId {appleid:?}, pet {:?}, name {:?}",
        account.get_pet(),
        account.get_name()
    )
}

/// A sign-in that gives the fake address and password and answers each code request in turn.
async fn sign_in(dir: PathBuf, answers: Vec<Result<TwoFactorAction, String>>) {
    sign_in_as(dir, EMAIL.into(), answers).await
}

async fn sign_in_as(dir: PathBuf, email: String, answers: Vec<Result<TwoFactorAction, String>>) {
    sign_in_with(anisette(&dir), email, answers, None).await
}

async fn sign_in_with(
    anisette: AnisetteData,
    email: String,
    answers: Vec<Result<TwoFactorAction, String>>,
    accounts_saved: Option<SavedAccounts>,
) {
    let answers = Mutex::new(VecDeque::from(answers));
    let result = Account::login_with_anisette(
        || {
            note("asked for the Apple ID and password");
            Ok((email.clone(), PASSWORD.into()))
        },
        |request| {
            note(format!("asked for a code: {request:?}"));
            answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err("no answer left".into()))
        },
        anisette,
        accounts_saved,
        |_| {},
    )
    .await;
    note(signed_in(&result));
}

fn code(code: &str) -> Result<TwoFactorAction, String> {
    Ok(TwoFactorAction::SubmitCode(code.into()))
}

fn text_to(id: u32) -> Result<TwoFactorAction, String> {
    Ok(TwoFactorAction::SendSms(id))
}

/// The exchange's two halves, signing in with this status.
fn password(status: Dictionary) -> [Step; 2] {
    [Step::Init, Step::Complete(status)]
}

fn steps<const N: usize>(groups: [Vec<Step>; N]) -> Vec<Step> {
    groups.into_iter().flatten().collect()
}

fn device_code() -> Dictionary {
    code_status(&[("au", "trustedDeviceSecondaryAuth".into())])
}

// ---- The sign-in ----

#[test]
fn password_only() {
    scenario(
        "password-only",
        HELD,
        password(code_status(&[])).into(),
        |dir| sign_in(dir, vec![]),
    );
}

#[test]
fn password_hashed_in_hex() {
    let held = Held {
        scheme: "s2k_fo",
        ..HELD
    };
    scenario(
        "password-s2k-fo",
        held,
        password(code_status(&[])).into(),
        |dir| sign_in_as(dir, EMAIL.replacen('n', "N", 1), vec![]),
    );
}

#[test]
fn password_wrong() {
    let held = Held {
        password: "another made-up password",
        ..HELD
    };
    scenario(
        "password-wrong",
        held,
        password(code_status(&[])).into(),
        |dir| sign_in(dir, vec![]),
    );
}

#[test]
fn first_step_answers() {
    let html = Step::Answer(
        "POST /grandslam/GsService2 init",
        503,
        "text/html",
        b"<html>Unavailable</html>".to_vec(),
    );
    scenario("first-step-503", HELD, vec![html], |dir| {
        sign_in(dir, vec![])
    });
    let page = Step::Answer(
        "POST /grandslam/GsService2 init",
        200,
        "text/html",
        b"<html>A web page</html>".to_vec(),
    );
    scenario("first-step-web-page", HELD, vec![page], |dir| {
        sign_in(dir, vec![])
    });
    let locked = dict([
        ("ec", (-20209).into()),
        (
            "em",
            "This Apple Account has been locked for security reasons.".into(),
        ),
    ]);
    let locked = plist_answer(
        "POST /grandslam/GsService2 init",
        200,
        dict([(
            "Response",
            Value::Dictionary(dict([("Status", Value::Dictionary(locked))])),
        )]),
    );
    scenario("first-step-locked", HELD, vec![locked], |dir| {
        sign_in(dir, vec![])
    });
    let stale = dict([
        ("ec", (-22410).into()),
        ("em", "Your request could not be completed.".into()),
    ]);
    let stale = Step::Answer(
        "POST /grandslam/GsService2 init",
        200,
        "text/x-xml-plist",
        response(stale),
    );
    scenario("first-step-stale-anisette", HELD, vec![stale], |dir| {
        sign_in(dir, vec![])
    });
}

const INIT: &str = "POST /grandslam/GsService2 init";
const COMPLETE: &str = "POST /grandslam/GsService2 complete";

/// The password step failing at its second half, `times` over: Apple's web page in place of its judgement.
fn unjudged(times: usize) -> Vec<Step> {
    let once = || [Step::Init, unavailable(COMPLETE)];
    (0..times).flat_map(|_| once()).collect()
}

/// iloader issue 1581: a 503 at the second half. One that passes costs seconds; the route stays the same.
#[test]
fn second_step_after_a_passing_fault() {
    let passing = steps([
        unjudged(1),
        vec![Step::Init, web_page(COMPLETE, 200)],
        password(code_status(&[])).into(),
    ]);
    scenario("second-step-passes", HELD, passing, |dir| async move {
        let started = std::time::Instant::now();
        sign_in(dir, vec![]).await;
        assert!(started.elapsed() >= Duration::from_secs(4), "no burst");
    });
    // The first half failing in between counts as a try too, not as a refusal by every route
    let mixed = steps([unjudged(1), vec![unavailable(INIT)], unjudged(1)]);
    scenario("second-step-and-first", HELD, mixed, |dir| {
        sign_in(dir, vec![])
    });
    // Too many requests: not asked again through this route
    let limited = steps([unjudged(1), vec![web_page(INIT, 429)]]);
    scenario("second-step-then-429", HELD, limited, |dir| {
        sign_in(dir, vec![])
    });
    // Once Apple judges the password, its answer is final
    let held = Held {
        password: "another made-up password",
        ..HELD
    };
    let wrong = steps([unjudged(1), password(code_status(&[])).into()]);
    scenario("second-step-503-then-wrong", held, wrong, |dir| {
        sign_in(dir, vec![])
    });
    let limited = vec![Step::Init, web_page(COMPLETE, 429)];
    scenario("second-step-429", HELD, limited, |dir| sign_in(dir, vec![]));
}

/// The window closed while Sidelight waits to try again: Apple isn't sent the password again.
#[test]
fn cancelled_between_tries() {
    scenario(
        "cancelled-between-tries",
        HELD,
        unjudged(1),
        |dir| async move {
            let open = Mutex::new(true);
            let details = || match std::mem::take(&mut *open.lock().unwrap()) {
                true => Ok((EMAIL.into(), PASSWORD.into())),
                false => Err("Cancelled".into()),
            };
            let never = |_| Err("never asked".into());
            let result =
                Account::login_with_anisette(details, never, anisette(&dir), None, |_| {}).await;
            note(signed_in(&result));
        },
    );
}

/// A second and a third route in the test's folder, both to the mock, the second's computer already set up.
fn another_server(dir: &Path) {
    let server = format!("https://{}", apple().address);
    let mut routes = Routes::load(dir);
    routes
        .servers
        .extend([server.clone(), server.clone() + "/"]);
    let file = dir.join("sign-in-routes.json");
    std::fs::write(file, serde_json::to_vec(&routes).unwrap()).unwrap();
    let second = Route { server, ..route() };
    let config = AnisetteConfiguration::new().set_configuration_path(dir.to_path_buf());
    let state = sidelight_core::routes::apply(&config, &second);
    set_up(state.configuration_path(), 7);
}

/// A computer already set up, its machine identity all this byte.
fn set_up(state: &Path, identity: u8) {
    std::fs::create_dir_all(state).unwrap();
    let set_up = dict([
        ("keychain_identifier", Value::Data(vec![identity; 16])),
        ("adi_pb", Value::Data(vec![1, 2, 3])),
    ]);
    plist::to_file_xml(state.join("state.plist"), &set_up).unwrap();
}

fn client_info() -> Vec<u8> {
    let info = serde_json::json!({ "client_info": MAC, "user_agent": USER_AGENT });
    info.to_string().into_bytes()
}

/// The anisette server's two answers, the machine's part of the data under the name `machine`.
fn anisette_answers(machine: &str) -> [Step; 2] {
    let info = client_info();
    let headers = serde_json::json!({ "result": "Headers", machine: "YW5vdGhlcg==", "X-Apple-I-MD": "b25jZQ==",
        "X-Apple-I-MD-RINFO": "17106176" });
    [
        Step::Answer("GET /v3/client_info", 200, "application/json", info),
        json_answer("POST /v3/get_headers", 200, &headers.to_string()),
    ]
}

/// A 503 that stays: one other route is tried, then the sign-in ends, Apple having been sent the password's proof four
/// times at most.
#[test]
fn second_step_moves_on_once() {
    let cured = steps([
        unjudged(3),
        anisette_answers("X-Apple-I-MD-M").into(),
        password(code_status(&[])).into(),
    ]);
    scenario("second-step-503-next-route", HELD, cured, |dir| {
        another_server(&dir);
        sign_in(dir, vec![])
    });
    let lasting = steps([
        unjudged(3),
        anisette_answers("X-Apple-I-MD-M").into(),
        unjudged(1),
    ]);
    scenario("second-step-503", HELD, lasting, |dir| {
        another_server(&dir);
        sign_in(dir, vec![])
    });
}

/// The first step answered with this code of Apple's.
fn judged(ec: i64, em: &str) -> Step {
    let status = dict([("ec", ec.into()), ("em", em.into())]);
    Step::Answer(INIT, 200, "text/x-xml-plist", response(status))
}

/// -20970 to an address, then what Apple says to no address at all: -80002 to a Mac it takes, -20970 again to one it
/// turns away, whoever asks.
fn entered_incorrectly(no_address: i64) -> Vec<Step> {
    let wrong = "Your account information was entered incorrectly.";
    vec![judged(-20970, wrong), judged(no_address, "Apple's words.")]
}

/// A Mac Apple turns away is told every address is wrong: the person isn't, and no password is sent.
#[test]
fn a_mac_turned_away_isnt_a_wrong_address() {
    let away = entered_incorrectly(-20970);
    scenario("mac-turned-away", HELD, away, |dir| sign_in(dir, vec![]));
}

/// What Apple gets from an address pasted with characters that don't show is the same as without them.
#[test]
fn a_pasted_address_goes_to_apple_tidied() {
    let wrong = entered_incorrectly(-80002);
    scenario("wrong-address", HELD, wrong, |dir| {
        sign_in_as(dir, format!("\u{202a}{EMAIL}\u{200b} "), vec![])
    });
}

/// From a Mac Apple takes, -20970 stays what it says; so it does when Apple can't be asked about the Mac.
#[test]
fn a_wrong_address_is_still_called_one() {
    let wrong = entered_incorrectly(-80002);
    scenario("wrong-address", HELD, wrong, |dir| sign_in(dir, vec![]));
    let mut unsure = entered_incorrectly(0);
    unsure[1] = web_page(INIT, 503);
    scenario("wrong-address-mac-unknown", HELD, unsure, |dir| {
        sign_in(dir, vec![])
    });
}

/// Another Mac may get through, but not the same one through another server, which isn't asked.
#[test]
fn a_mac_turned_away_moves_on() {
    let steps = steps([
        entered_incorrectly(-20970),
        anisette_answers("X-Apple-I-MD-M").into(),
        password(code_status(&[])).into(),
    ]);
    scenario("mac-turned-away-next-route", HELD, steps, |dir| {
        let second = Route {
            server: format!("https://{}", apple().address),
            identity: Identity {
                client_info: MAC.replace("27.2.1;26B131", "27.3;26D50"),
                user_agent: USER_AGENT.into(),
            },
        };
        let routes = Routes {
            active: Some(route()),
            servers: vec![second.server.clone()],
            identities: vec![route().identity, second.identity.clone()],
            ..Routes::default()
        };
        let file = dir.join("sign-in-routes.json");
        std::fs::write(file, serde_json::to_vec(&routes).unwrap()).unwrap();
        let config = AnisetteConfiguration::new().set_configuration_path(dir.clone());
        let state = sidelight_core::routes::apply(&config, &second);
        set_up(state.configuration_path(), 8);
        sign_in(dir, vec![])
    });
}

/// -29004: Apple refuses many new machine identities, each for good.
mod refused_identity {
    use super::*;

    fn mismatch() -> Step {
        let words = "This action could not be completed due to possible environment mismatch.";
        judged(-29004, words)
    }

    /// The mock as an anisette server under this name, and where its identity is kept.
    fn server(dir: &Path, host: &str) -> (Route, PathBuf) {
        let server = format!("https://{}", apple().address.replace("127.0.0.1", host));
        let route = Route { server, ..route() };
        let config = AnisetteConfiguration::new().set_configuration_path(dir.to_path_buf());
        let state = sidelight_core::routes::apply(&config, &route);
        (route, state.configuration_path().clone())
    }

    /// A sign-in on the first of these servers, its identity (1) already set up; `then` gives the mock's answers.
    fn refused(
        name: &str,
        servers: &'static [&'static str],
        accounts_saved: bool,
        answers: Vec<Result<TwoFactorAction, String>>,
        then: impl FnOnce(&[PathBuf]) -> Vec<Step>,
    ) {
        refused_on(0, name, servers, accounts_saved, answers, then);
    }

    /// The same on server number `on`, reached after the first and active one; its own identity is 9.
    fn refused_on(
        on: usize,
        name: &str,
        servers: &'static [&'static str],
        accounts_saved: bool,
        answers: Vec<Result<TwoFactorAction, String>>,
        then: impl FnOnce(&[PathBuf]) -> Vec<Step>,
    ) {
        scenario(name, HELD, vec![], |dir| async move {
            let all: Vec<_> = servers.iter().map(|s| server(&dir, s)).collect();
            let (routes, states): (Vec<_>, Vec<_>) = all.into_iter().unzip();
            set_up(&states[0], 1);
            if on > 0 {
                set_up(&states[on], 9);
            }
            let accounts_saved = accounts_saved.then(|| SavedAccounts {
                at: SystemTime::now(),
                routes: vec![routes[0].clone()],
            });
            let list = Routes {
                active: Some(routes[0].clone()),
                servers: routes.iter().map(|r| r.server.clone()).collect(),
                identities: vec![routes[0].identity.clone()],
                ..Routes::default()
            };
            let file = dir.join("sign-in-routes.json");
            std::fs::write(file, serde_json::to_vec(&list).unwrap()).unwrap();
            apple().now.lock().unwrap().as_mut().unwrap().steps = then(&states).into();
            let data = AnisetteData {
                route: routes[on].clone(),
                ..anisette(&dir)
            };
            sign_in_with(data, EMAIL.into(), answers, accounts_saved).await;
            for (i, state) in states.iter().enumerate() {
                let state = plist::from_file::<_, Dictionary>(state.join("state.plist")).ok();
                let id = state.and_then(|s| s.get("keychain_identifier")?.as_data().map(|d| d[0]));
                note(format!("server {}'s identity now: {id:?}", i + 1));
            }
        });
    }

    /// A new identity set up in `state`, and the anisette server's headers for it.
    fn new_identity(state: &Path, identity: u8) -> Vec<Step> {
        let [_, headers] = anisette_answers("X-Apple-I-MD-M");
        vec![Step::SetUp(state.into(), identity), headers]
    }

    /// Where the search's set-up number `n` goes (test builds know its folder), `first` being a route's own folder.
    fn trial(first: &Path, n: u32) -> PathBuf {
        let dir = first
            .ancestors()
            .find(|dir| dir.join("sign-in-routes.json").exists())
            .expect("the data folder");
        dir.join("anisette").join(".trial-test").join(n.to_string())
    }

    /// The search's set-up `n`, identity `identity`, which Apple refuses or accepts.
    fn tried(data: &Path, n: u32, identity: u8, accepted: bool) -> Vec<Step> {
        let mut steps = new_identity(&trial(data, n), identity);
        match accepted {
            true => steps.extend(entered_incorrectly(-80002)),
            false => steps.push(mismatch()),
        }
        steps
    }

    #[test]
    fn a_new_one_is_made_until_one_is_accepted() {
        refused(
            "refused-identities",
            &["127.0.0.1"],
            false,
            vec![],
            |state| {
                steps([
                    vec![mismatch()],
                    tried(&state[0], 1, 2, false),
                    tried(&state[0], 2, 3, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    /// Two of the search's refused with the serial number, and the rest are set up without it, for good in this sign-in.
    #[test]
    fn two_refused_and_new_ones_are_set_up_without_the_serial() {
        scenario(
            "refused-identities-serial",
            HELD,
            vec![],
            |dir| async move {
                let (route, state) = server(&dir, "127.0.0.1");
                let list = Routes {
                    active: Some(route.clone()),
                    servers: vec![route.server.clone()],
                    identities: vec![route.identity.clone()],
                    ..Routes::default()
                };
                let file = dir.join("sign-in-routes.json");
                std::fs::write(file, serde_json::to_vec(&list).unwrap()).unwrap();
                for refusals in [1, 2] {
                    set_up(&state, 1);
                    let refused = (1..=refusals).flat_map(|n| tried(&state, n, n as u8 + 1, false));
                    let accepted = tried(&state, refusals + 1, refusals as u8 + 2, true);
                    let then = [mismatch()].into_iter().chain(refused).chain(accepted);
                    let then = then.chain(password(code_status(&[]))).collect();
                    apple().now.lock().unwrap().as_mut().unwrap().steps = then;
                    let data = AnisetteData {
                        route: route.clone(),
                        ..anisette(&dir)
                    };
                    let details = || Ok((EMAIL.into(), PASSWORD.into()));
                    let never = |_| Err("never asked".into());
                    let account =
                        Account::login_with_anisette(details, never, data, None, |_| {}).await;
                    let account = account.map_err(|e| error(&e)).unwrap();
                    let sent = account.anisette.lock().await.config.sends_set_up_serial();
                    note(format!(
                        "after {refusals} of the search refused, the serial is sent: {sent}"
                    ));
                    assert_eq!(sent, refusals < 2);
                }
            },
        );
    }

    /// Ninety in all, then no more: nothing is left in the folder but what was there.
    #[test]
    fn ninety_refused_then_the_sign_in_ends() {
        refused(
            "refused-identities-one-server",
            &["127.0.0.1"],
            false,
            vec![],
            |state| {
                let more = (1..=89).flat_map(|n| tried(&state[0], n, n as u8 + 1, false));
                [mismatch()].into_iter().chain(more).collect()
            },
        );
    }

    /// Apple starting to turn the Mac away mid-search: "entered incorrectly" to everyone isn't an identity accepted.
    #[test]
    fn a_mac_turned_away_mid_search_accepts_none() {
        refused(
            "refused-identities-mac-turned-away",
            &["127.0.0.1"],
            false,
            vec![],
            |state| {
                let away = (1..=6).flat_map(|n| {
                    let mut steps = new_identity(&trial(&state[0], n), n as u8 + 1);
                    steps.extend(entered_incorrectly(-20970));
                    steps
                });
                [mismatch()].into_iter().chain(away).collect()
            },
        );
    }

    #[test]
    fn the_servers_take_turns() {
        refused(
            "refused-identities-everywhere",
            &["127.0.0.1", "localhost"],
            false,
            vec![],
            |state| {
                steps([
                    vec![mismatch()],
                    tried(&state[0], 1, 2, false),
                    tried(&state[0], 2, 3, false),
                    tried(&state[0], 3, 4, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    /// Losing the identity would end every saved account's sign-in, whatever came of this one.
    #[test]
    fn the_saved_accounts_one_is_left_to_them() {
        refused(
            "refused-identity-of-saved-accounts",
            &["127.0.0.1", "localhost"],
            true,
            vec![],
            |state| {
                steps([
                    vec![mismatch()],
                    tried(&state[0], 1, 2, false),
                    tried(&state[0], 2, 3, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
        refused(
            "refused-identity-of-saved-accounts-one-server",
            &["127.0.0.1"],
            true,
            vec![],
            |_| vec![mismatch()],
        );
        // Refused on another server, which a sign-in goes on to when theirs fails: the new one isn't put in its place
        refused_on(
            1,
            "refused-identity-after-the-saved-accounts-one",
            &["127.0.0.1", "localhost"],
            true,
            vec![],
            |state| {
                steps([
                    vec![mismatch()],
                    tried(&state[0], 1, 2, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    #[test]
    fn a_server_that_cant_make_one_is_passed_over() {
        refused(
            "refused-identity-server-fails",
            &["127.0.0.1", "localhost"],
            false,
            vec![],
            |state| {
                let fails = Step::Answer("GET /v3/client_info", 404, "text/plain", vec![]);
                steps([
                    vec![mismatch(), fails],
                    tried(&state[0], 2, 2, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    /// The reset after two accepted codes makes a new identity too: refused, others are tried.
    #[test]
    fn the_one_made_after_two_codes_may_be_refused() {
        let codes = vec![code("111111"), code("222222"), code("333333")];
        refused(
            "refused-identity-after-codes",
            &["127.0.0.1"],
            false,
            codes,
            |state| {
                let coded = |phones: Vec<Step>| {
                    let sent = json_answer("GET /auth/verify/trusteddevice", 200, "");
                    steps([
                        password(device_code()).into(),
                        vec![sent],
                        phones,
                        vec![validated(0, "")],
                    ])
                };
                steps([
                    coded(vec![json_answer("GET /auth", 201, PHONES)]),
                    coded(vec![]),
                    password(device_code()).into(),
                    new_identity(&state[0], 2),
                    vec![mismatch()],
                    tried(&state[0], 1, 3, true),
                    coded(vec![]),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    /// "Wrong password" from it: the codes were accepted, so the password was right.
    #[test]
    fn wrong_details_after_two_codes_are_a_refused_sign_in() {
        let codes = vec![code("111111"), code("222222")];
        refused(
            "wrong-details-after-codes",
            &["127.0.0.1"],
            false,
            codes,
            |state| {
                let coded = |phones: Vec<Step>| {
                    let sent = json_answer("GET /auth/verify/trusteddevice", 200, "");
                    steps([
                        password(device_code()).into(),
                        vec![sent],
                        phones,
                        vec![validated(0, "")],
                    ])
                };
                steps([
                    coded(vec![json_answer("GET /auth", 201, PHONES)]),
                    coded(vec![]),
                    password(device_code()).into(),
                    new_identity(&state[0], 2),
                    vec![judged(-22406, "Your password is wrong.")],
                ])
            },
        );
    }

    #[test]
    fn the_one_made_after_a_reset_may_be_refused() {
        refused(
            "refused-identity-after-a-reset",
            &["127.0.0.1", "localhost"],
            false,
            vec![],
            |state| {
                steps([
                    vec![judged(-22410, "Try again.")],
                    new_identity(&state[0], 2),
                    vec![mismatch()],
                    tried(&state[0], 1, 3, true),
                    password(code_status(&[])).into(),
                ])
            },
        );
    }

    /// The saved accounts' own isn't reset, as that would end their sign-ins: the next server is used, or none.
    #[test]
    fn a_reset_leaves_the_saved_accounts_one() {
        refused(
            "stale-identity-of-saved-accounts",
            &["127.0.0.1", "localhost"],
            true,
            vec![],
            |state| {
                steps([
                    vec![judged(-22410, "Try again.")],
                    new_identity(&state[1], 2),
                    password(code_status(&[])).into(),
                ])
            },
        );
        // An older set-up no one uses is on the next server: refused too, that one is reset
        refused(
            "stale-identity-on-the-next-server-too",
            &["127.0.0.1", "localhost"],
            true,
            vec![],
            |state| {
                set_up(&state[1], 9);
                let [info, headers] = anisette_answers("X-Apple-I-MD-M");
                steps([
                    vec![judged(-22410, "Try again."), info, headers],
                    vec![judged(-22410, "Try again.")],
                    new_identity(&state[1], 2),
                    password(code_status(&[])).into(),
                ])
            },
        );
        refused(
            "stale-identity-of-saved-accounts-one-server",
            &["127.0.0.1"],
            true,
            vec![],
            |_| vec![judged(-22410, "Try again.")],
        );
    }

    /// The window closed as Apple refuses: the identity stays as it was, for the next sign-in to replace.
    #[test]
    fn cancelled_as_apple_refuses() {
        let steps = vec![mismatch()];
        scenario(
            "refused-identity-cancelled",
            HELD,
            steps,
            |dir| async move {
                let open = Mutex::new(true);
                let details = || match std::mem::take(&mut *open.lock().unwrap()) {
                    true => Ok((EMAIL.into(), PASSWORD.into())),
                    false => Err("Cancelled".into()),
                };
                let (route, state) = server(&dir, "127.0.0.1");
                set_up(&state, 1);
                let data = AnisetteData {
                    route,
                    ..anisette(&dir)
                };
                let never = |_| Err("never asked".into());
                let result = Account::login_with_anisette(details, never, data, None, |_| {}).await;
                note(signed_in(&result));
                note(format!(
                    "identity kept: {}",
                    state.join("state.plist").exists()
                ));
            },
        );
    }
}

#[test]
fn cancelled() {
    scenario(
        "cancelled-at-the-password",
        HELD,
        vec![],
        |dir| async move {
            let result = Account::login_with_anisette(
                || Err("Cancelled".into()),
                |_| Err("never asked".into()),
                anisette(&dir),
                None,
                |_| {},
            )
            .await;
            note(signed_in(&result));
        },
    );
    let steps = steps([
        password(device_code()).into(),
        vec![json_answer("GET /auth/verify/trusteddevice", 200, "")],
    ]);
    let steps = steps
        .into_iter()
        .chain([json_answer("GET /auth", 201, PHONES)])
        .collect();
    scenario("cancelled-at-the-code", HELD, steps, |dir| {
        sign_in(dir, vec![Err("Cancelled".into())])
    });
}

#[test]
fn trusted_device_code() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
            validated(-21669, "Incorrect verification code."),
            validated(0, ""),
        ],
        password(code_status(&[])).into(),
    ]);
    scenario("trusted-device-code", HELD, steps, |dir| {
        sign_in(dir, vec![code("12345x"), code(" 123 456\n")])
    });
}

#[test]
fn code_step_refusals() {
    let not_plist = Step::Answer(
        "GET /grandslam/GsService2/validate",
        502,
        "text/html",
        b"<html>Bad gateway</html>".to_vec(),
    );
    let bare = plist_answer(
        "GET /grandslam/GsService2/validate",
        400,
        dict([("other", 1.into())]),
    );
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
        ],
        vec![not_plist, bare, validated(0, "")],
        password(code_status(&[("hsc", 409.into())])).into(),
        vec![validated(0, "")],
        password(code_status(&[])).into(),
    ]);
    let answers = vec![
        code("no digits"),
        code("111111"),
        code("222222"),
        code("333333"),
        code("444444"),
    ];
    scenario("code-step-refusals", HELD, steps, |dir| {
        sign_in(dir, answers)
    });
}

#[test]
fn code_refused_nine_times() {
    let mut list = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
        ],
    ]);
    list.extend((0..9).map(|_| validated(-21669, "Incorrect verification code.")));
    let answers = (0..10)
        .map(|i| code(&format!("{i}{i}{i}{i}{i}{i}")))
        .collect();
    scenario("code-refused-nine-times", HELD, list, |dir| {
        sign_in(dir, answers)
    });
}

#[test]
fn sign_in_expired() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
        ],
        vec![plist_answer(
            "GET /grandslam/GsService2/validate",
            401,
            dict([]),
        )],
    ]);
    scenario("sign-in-expired", HELD, steps, |dir| {
        sign_in(dir, vec![code("123456")])
    });
}

#[test]
fn device_push_refused() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 403, ""),
            json_answer("GET /auth", 201, PHONES),
            json_answer("PUT /auth/verify/phone", 412, OPEN),
            json_answer("POST /auth/verify/phone/securitycode", 400, WRONG_CODE),
            json_answer("POST /auth/verify/phone/securitycode", 401, "{}"),
        ],
    ]);
    let answers = vec![text_to(3), code("654321"), code("123456")];
    scenario("device-push-refused", HELD, steps, |dir| {
        sign_in(dir, answers)
    });
    let steps = steps_no_phones();
    scenario("device-push-refused-no-phones", HELD, steps, |dir| {
        sign_in(dir, vec![])
    });
}

fn steps_no_phones() -> Vec<Step> {
    steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 403, ""),
            json_answer("GET /auth", 201, r#"{"trustedPhoneNumbers":[]}"#),
        ],
    ])
}

/// The connection drops at the push, then at a text, then at the code: each is said, and the sign-in goes on.
#[test]
fn connection_dropped_at_the_code() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            Step::Drop("GET /auth/verify/trusteddevice"),
            json_answer("GET /auth", 201, PHONES),
            Step::Drop("PUT /auth/verify/phone"),
            json_answer("PUT /auth/verify/phone", 200, OPEN),
            Step::Drop("POST /auth/verify/phone/securitycode"),
            json_answer("POST /auth/verify/phone/securitycode", 200, "{}"),
        ],
        password(code_status(&[])).into(),
    ]);
    let answers = vec![text_to(3), text_to(3), code("123456"), code("123456")];
    scenario("connection-dropped-at-the-code", HELD, steps, |dir| {
        sign_in(dir, answers)
    });
}

/// No number known and no text sent: a code box would have nothing to go on with, so the sign-in ends.
#[test]
fn connection_dropped_before_the_text() {
    let steps = steps([
        password(code_status(&[("au", "secondaryAuth".into())])).into(),
        vec![
            Step::Drop("GET /auth"),
            Step::Drop("PUT /auth/verify/phone"),
        ],
    ]);
    scenario("connection-dropped-before-the-text", HELD, steps, |dir| {
        sign_in(dir, vec![])
    });
}

/// The anisette data ages past its minute on the code screen, and its server can't be reached: the code is asked again.
#[test]
fn anisette_server_unreachable_at_the_code() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
        ],
    ]);
    scenario(
        "anisette-unreachable-at-the-code",
        HELD,
        steps,
        |dir| async move {
            let mut aged = anisette(&dir);
            aged.generated_at -= Duration::from_secs(56);
            let state = sidelight_core::routes::apply(&aged.config, &aged.route);
            set_up(state.configuration_path(), 7);
            let asked = Mutex::new(0);
            let result = Account::login_with_anisette(
                || Ok((EMAIL.into(), PASSWORD.into())),
                |request| {
                    let mut asked = asked.lock().unwrap();
                    *asked += 1;
                    note(format!(
                        "asked for a code: {:?}",
                        request.error.map(|why| why.to_string())
                    ));
                    if *asked > 1 {
                        return Err("Cancelled".into());
                    }
                    std::thread::sleep(Duration::from_secs(6));
                    code("123456")
                },
                aged,
                None,
                |_| {},
            )
            .await;
            note(signed_in(&result));
        },
    );
}

#[test]
fn text_only_account() {
    let too_many = r#"{"serviceErrors":[{"code":"-22979","title":"Too many verification codes have been sent.","message":"Enter the last code you received or try again later."}]}"#;
    let cant = r#"{"serviceErrors":[{"code":"-28248","message":"Verification codes can't be sent to this phone number at this time."}],"trustedPhoneNumbers":[{"lastTwoDigits":"02","id":4}]}"#;
    let steps = steps([
        password(code_status(&[("au", "secondaryAuth".into())])).into(),
        vec![
            json_answer("GET /auth", 201, PHONES),
            json_answer("PUT /auth/verify/phone", 200, "{}"),
            json_answer("PUT /auth/verify/phone", 423, too_many),
            json_answer("PUT /auth/verify/phone", 400, cant),
            json_answer("PUT /auth/verify/phone", 503, "<html>"),
            json_answer("POST /auth/verify/phone/securitycode", 400, WRONG_CODE),
            json_answer("POST /auth/verify/phone/securitycode", 200, "{}"),
        ],
        password(code_status(&[])).into(),
    ]);
    let answers = vec![
        text_to(3),
        text_to(4),
        text_to(4),
        code("１２３ ４５６"),
        code("123456"),
    ];
    scenario("text-only-account", HELD, steps, |dir| {
        sign_in(dir, answers)
    });
}

#[test]
fn asked_again_after_codes() {
    let steps = steps([
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            json_answer("GET /auth", 201, PHONES),
            validated(0, ""),
        ],
        password(device_code()).into(),
        vec![
            json_answer("GET /auth/verify/trusteddevice", 200, ""),
            validated(0, ""),
        ],
        password(device_code()).into(),
    ]);
    scenario("asked-again-after-codes", HELD, steps, |dir| {
        sign_in(dir, vec![code("111111"), code("222222")])
    });
}

/// Every step against every way it can fail: what the person is told, and how often Apple was asked (each proof of the
/// password and each code counts towards a lock).
mod every_failure {
    use super::*;
    use sidelight_core::auth::{Said, after_sign_in};

    const FAULTS: [&str; 9] = [
        "503",
        "a web page",
        "empty",
        "dropped",
        "-20970",
        "-20209",
        "-36607",
        "-22406",
        "-99999",
    ];

    /// The request named, failing in this way; at the first step -20970 is followed by the check of the Mac.
    fn failing(key: &'static str, fault: &str) -> Vec<Step> {
        let Ok(code) = fault.parse::<i64>() else {
            return vec![match fault {
                "a web page" => web_page(key, 200),
                "empty" => Step::Answer(key, 200, "text/plain", Vec::new()),
                _ => Step::Drop(key),
            }];
        };
        if code > 0 {
            return vec![web_page(key, code as u16)];
        }
        let words = match code {
            -99999 => "",
            _ => "Apple's own words.",
        };
        let status = dict([("ec", code.into()), ("em", words.into())]);
        let json = || {
            let error = serde_json::json!({ "code": fault, "message": words });
            serde_json::json!({ "serviceErrors": [error] }).to_string()
        };
        match key {
            INIT if code == -20970 => entered_incorrectly(-80002),
            VALIDATE => vec![plist_answer(key, 200, status)],
            TEXT_CHECK | TEXT => vec![json_answer(key, 400, &json())],
            _ => vec![Step::Answer(
                key,
                200,
                "text/x-xml-plist",
                response(dict([("Status", Value::Dictionary(status))])),
            )],
        }
    }

    const PUSH: &str = "GET /auth/verify/trusteddevice";
    const TEXT: &str = "PUT /auth/verify/phone";
    const TEXT_CHECK: &str = "POST /auth/verify/phone/securitycode";
    const VALIDATE: &str = "GET /grandslam/GsService2/validate";
    const TOKEN: &str = "POST /grandslam/GsService2 apptokens";

    /// Signs in with `before` answered, then `key` failing each way in turn (as often as it's asked), and keeps a line
    /// for each: the words, at the code prompt or at the end, and how often the step was asked.
    fn table(
        name: &str,
        before: fn() -> Vec<Step>,
        key: &'static str,
        each_try: fn() -> Vec<Step>,
    ) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        // The push gives no codes of Apple's that are known
        let faults = FAULTS.iter().filter(|f| key != PUSH || !f.starts_with('-'));
        for fault in faults {
            let again = || steps([each_try(), failing(key, fault)]);
            // A success in no words of Apple's is taken as one: the code still comes, and a code not really accepted
            // is asked for again at the password
            let next = match (key, *fault) {
                (PUSH, "a web page" | "empty") => steps([
                    vec![json_answer("GET /auth", 201, PHONES), validated(0, "")],
                    password(code_status(&[])).into(),
                ]),
                (TEXT, "a web page" | "empty") => steps([
                    vec![json_answer(TEXT_CHECK, 200, "{}")],
                    password(code_status(&[])).into(),
                ]),
                (TEXT_CHECK, "a web page" | "empty") => code_wanted(),
                _ => steps([again(), again(), again()]),
            };
            let list = steps([before(), failing(key, fault), next]);
            let kept = lines.clone();
            let log = run(HELD, list, |dir| async move {
                let mut words = None;
                let told = Mutex::new(None);
                let asked = Mutex::new(0);
                let result = Account::login_with_anisette(
                    || Ok((EMAIL.into(), PASSWORD.into())),
                    |request| {
                        if let Some(why) = request.error {
                            *told.lock().unwrap() = Some(format!("asks again: {why}"));
                            return Err("enough".into());
                        }
                        *asked.lock().unwrap() += 1;
                        match (key, *asked.lock().unwrap()) {
                            (TEXT, 1) | (TEXT_CHECK, 1) => text_to(3),
                            _ => code("123456"),
                        }
                    },
                    anisette(&dir),
                    None,
                    |_| {},
                )
                .await;
                match result {
                    Ok(_) if key == TOKEN => {
                        let failed = DeveloperSession::using_account(signed_account(&dir)).await;
                        words = failed.err().map(|e| after_sign_in(&e));
                    }
                    Ok(_) => words = Some("signed in".into()),
                    Err(e) => words = words.or(Some(Said::of(&e).to_string())),
                }
                let words = told.into_inner().unwrap().or(words).unwrap();
                let times = asks(key);
                kept.lock()
                    .unwrap()
                    .push(format!("{fault} (asked {times}): {words}"));
            });
            let stray = log.iter().find(|line| line.contains("not expected"));
            assert_eq!(stray, None, "{name}, {fault}: the mock's own answer");
        }
        let lines = lines.lock().unwrap().join("\n") + "\n";
        for raw in [
            "SRP",
            "Authentication",
            "error:",
            "https://",
            "Reqwest",
            "Plist",
        ] {
            assert!(!lines.contains(raw), "{name} says {raw}: {lines}");
        }
        check(&format!("every-failure-{name}"), &lines);
    }

    /// How often `key` has been asked for in this run.
    fn asks(key: &str) -> usize {
        let now = apple().now.lock().unwrap();
        now.as_ref()
            .unwrap()
            .asked
            .iter()
            .filter(|asked| *asked == key)
            .count()
    }

    fn code_wanted() -> Vec<Step> {
        steps([
            password(device_code()).into(),
            vec![
                json_answer(PUSH, 200, ""),
                json_answer("GET /auth", 201, PHONES),
            ],
        ])
    }

    fn accepted() -> Vec<Step> {
        steps([code_wanted(), vec![validated(0, "")]])
    }

    #[test]
    fn first_step() {
        table("first-step", Vec::new, INIT, Vec::new);
    }

    #[test]
    fn password_step() {
        table(
            "password-step",
            || vec![Step::Init],
            COMPLETE,
            || vec![Step::Init],
        );
    }

    #[test]
    fn code_sent() {
        let before = || steps([password(device_code()).into()]);
        table("code-pushed", before, PUSH, || {
            vec![json_answer("GET /auth", 201, PHONES)]
        });
        table("code-texted", code_wanted, TEXT, Vec::new);
    }

    #[test]
    fn code_checked() {
        table("code-checked", code_wanted, VALIDATE, Vec::new);
        let texted = || steps([code_wanted(), vec![json_answer(TEXT, 200, OPEN)]]);
        table("texted-code-checked", texted, TEXT_CHECK, Vec::new);
    }

    #[test]
    fn after_the_code() {
        table("after-the-code", accepted, INIT, Vec::new);
        let before = || steps([accepted(), vec![Step::Init]]);
        table("after-the-code-password", before, COMPLETE, || {
            vec![Step::Init]
        });
    }

    #[test]
    fn token() {
        let before = || password(code_status(&[])).into();
        table("token", before, TOKEN, Vec::new);
    }

    /// Any other code with a 503 may be a fault of Apple's own: asked again, as the 503 alone would be.
    #[test]
    fn an_unknown_code_inside_a_503_is_asked_again() {
        let status = dict([("ec", (-1).into()), ("em", "Unexpected response.".into())]);
        let inside = response(dict([("Status", Value::Dictionary(status))]));
        let failed = Step::Answer(COMPLETE, 503, "text/x-xml-plist", inside);
        let list = steps([vec![Step::Init, failed], password(code_status(&[])).into()]);
        let log = run(HELD, list, |dir| async move {
            Account::login_with_anisette(
                || Ok((EMAIL.into(), PASSWORD.into())),
                |_| Err("no code".into()),
                anisette(&dir),
                None,
                |_| {},
            )
            .await
            .unwrap();
        });
        assert!(!log.iter().any(|line| line.contains("not expected")));
    }

    /// A lock Apple gives with a 503 is its answer all the same: asked again, it would only stay locked.
    #[test]
    fn a_code_inside_a_503_is_heard() {
        let status = dict([("ec", (-20209).into()), ("em", "Locked.".into())]);
        let inside = response(dict([("Status", Value::Dictionary(status))]));
        let locked = Step::Answer(COMPLETE, 503, "text/x-xml-plist", inside);
        scenario(
            "second-step-503-locked",
            HELD,
            vec![Step::Init, locked],
            |dir| sign_in(dir, vec![]),
        );
    }
}

#[test]
fn extra_step() {
    let repair = || password(code_status(&[("au", "repair".into())])).into();
    scenario(
        "extra-step-with-pet",
        Held { pet: true, ..HELD },
        repair(),
        |dir| sign_in(dir, vec![]),
    );
    scenario("extra-step-without-pet", HELD, repair(), |dir| {
        sign_in(dir, vec![])
    });
}

// ---- The token step and Apple's developer services ----

fn signed_account(dir: &Path) -> Account {
    let mut account = Account::new_with_anisette(anisette(dir)).unwrap();
    let spd = dict([
        ("adsid", "000000-00-made-up-dsid".into()),
        ("GsIdmsToken", "made-up-idms-token".into()),
        ("sk", Value::Data(SESSION_KEY.to_vec())),
        ("c", Value::Data(b"made-up-token-c".to_vec())),
    ]);
    account.spd = Some(spd);
    account
}

async fn developer(dir: &Path) -> Option<DeveloperSession> {
    match DeveloperSession::using_account(signed_account(dir)).await {
        Ok(session) => {
            note(format!(
                "= the developer services' ID {:?}, token {:?}",
                session.adsid(),
                session.xcode_gs_token()
            ));
            Some(session)
        }
        Err(e) => {
            note(format!("= {}", error(&e)));
            None
        }
    }
}

fn token_answer(et: Vec<u8>) -> Step {
    let status = dict([("ec", 0.into()), ("em", "".into())]);
    Step::Answer(
        "POST /grandslam/GsService2 apptokens",
        200,
        "text/x-xml-plist",
        response(dict([
            ("Status", Value::Dictionary(status)),
            ("et", Value::Data(et)),
        ])),
    )
}

#[test]
fn token_step() {
    scenario("token", HELD, vec![Step::Token], |dir| async move {
        developer(&dir).await;
    });
    let mut tampered = sealed_token(XCODE, "made-up-xcode-token", b"XYZ");
    *tampered.last_mut().unwrap() ^= 1;
    let refused = dict([
        ("ec", (-22406).into()),
        (
            "em",
            "Your Apple ID or password was entered incorrectly.".into(),
        ),
    ]);
    let answers = [
        Step::Answer(
            "POST /grandslam/GsService2 apptokens",
            500,
            "text/html",
            b"<html>".to_vec(),
        ),
        Step::Answer(
            "POST /grandslam/GsService2 apptokens",
            200,
            "text/x-xml-plist",
            response(dict([("Status", Value::Dictionary(refused))])),
        ),
        token_answer(b"XYZ0123456789".to_vec()),
        token_answer(sealed_token(XCODE, "made-up-xcode-token", b"ABC")),
        token_answer(tampered),
        token_answer(sealed_token(
            "com.apple.other",
            "made-up-other-token",
            b"XYZ",
        )),
    ];
    scenario("token-refusals", HELD, answers.into(), |dir| async move {
        for _ in 0..6 {
            developer(&dir).await;
        }
        let mut account = signed_account(&dir);
        account.spd.as_mut().unwrap().remove("sk");
        note(format!(
            "without its key: {}",
            error(&account.get_app_token(XCODE).await.unwrap_err())
        ));
    });
}

/// Apple's web page for "not now", at one step.
fn unavailable(key: &'static str) -> Step {
    web_page(key, 503)
}

fn web_page(key: &'static str, status: u16) -> Step {
    let page = b"<html>Unavailable</html>".to_vec();
    Step::Answer(key, status, "text/html", page)
}

/// Issue 87: Apple accepts the sign-in, then the token step fails. A passing fault mustn't lose the sign-in and its
/// code, and every end of the step is in the result log.
#[test]
fn token_step_after_a_passing_fault() {
    let steps = vec![
        unavailable("POST /grandslam/GsService2 apptokens"),
        Step::Token,
    ];
    scenario("token-after-503", HELD, steps, |dir| async move {
        assert!(developer(&dir).await.is_some(), "one 503 lost the sign-in");
        assert!(results(&dir).iter().any(|line| line.contains("app token")));
    });
    let steps = (0..3).map(|_| unavailable("POST /grandslam/GsService2 apptokens"));
    scenario("token-503", HELD, steps.collect(), |dir| async move {
        assert!(developer(&dir).await.is_none());
        let log = results(&dir).join("\n");
        assert!(
            log.contains("app token") && log.contains("http 503"),
            "{log}"
        );
    });
}

/// Issue 87's first line, "code needed" then "refused, HTTP 503": the step after an accepted code, where no other
/// server is tried, so the words mustn't say so.
#[test]
fn refused_after_an_accepted_code() {
    let first = || {
        steps([
            password(device_code()).into(),
            vec![
                json_answer("GET /auth/verify/trusteddevice", 200, ""),
                json_answer("GET /auth", 201, PHONES),
                validated(0, ""),
            ],
        ])
    };
    let passing = steps([
        first(),
        vec![unavailable(INIT)],
        password(code_status(&[])).into(),
    ]);
    scenario("after-the-code-503-once", HELD, passing, |dir| {
        sign_in(dir, vec![code("111111")])
    });
    let refused = |name, answers: Vec<Step>, why: &'static str| {
        scenario(name, HELD, steps([first(), answers]), |dir| async move {
            let result = Account::login_with_anisette(
                || Ok((EMAIL.into(), PASSWORD.into())),
                |_| code("111111"),
                anisette(&dir),
                None,
                |_| {},
            )
            .await;
            let words = result.err().unwrap().to_string();
            assert!(!words.contains("every Anisette server"), "{words}");
            assert!(words.contains(why), "{words}");
            note(words);
        });
    };
    let thrice = |step: &dyn Fn() -> Vec<Step>| (0..3).flat_map(|_| step()).collect();
    refused(
        "after-the-code-503",
        thrice(&|| vec![unavailable(INIT)]),
        "(HTTP 503)",
    );
    // Apple's own decision: asking again would only make it worse
    refused(
        "after-the-code-429",
        vec![web_page(INIT, 429)],
        "(HTTP 429)",
    );
    refused(
        "after-the-code-web-page",
        thrice(&|| vec![Step::Init, web_page(COMPLETE, 200)]),
        "(not readable)",
    );
}

/// The saved sign-in belongs to its route's machine identity, so an anisette server that keeps failing ends the call,
/// after three tries and with nothing sent to Apple; the identity is kept, and the next call goes through.
#[test]
fn developer_call_while_the_anisette_server_fails() {
    let bad = || web_page("POST /v3/get_headers", 502);
    let [info, headers] = anisette_answers("X-Apple-I-MD-M");
    let [info_again, incomplete] = anisette_answers("X-Left-Out");
    let steps = vec![
        Step::Token,
        info,
        bad(),
        bad(),
        bad(),
        info_again,
        incomplete,
        headers,
        fixture(
            "POST /services/QH65B2/listTeams.action",
            "qh-listTeams.plist",
        ),
    ];
    scenario("developer-anisette-502", HELD, steps, |dir| async move {
        another_server(&dir);
        let account = signed_account(&dir);
        let shared = account.anisette.clone();
        let session = DeveloperSession::using_account(account).await.unwrap();
        {
            let mut old = shared.lock().await;
            old.route.server = format!("https://{}", apple().address);
            old.generated_at -= Duration::from_secs(120);
        }
        let failed = session.qh_list_teams().await.err().unwrap();
        note(format!("= {failed}"));
        note(ok(session.qh_list_teams().await, |teams| {
            format!("{} teams", teams.teams.len())
        }));
    });
}

/// A saved sign-in while anisette servers fail.
mod saved_sign_in {
    use super::*;
    use omnisette::AnisetteError::AnisetteNotProvisioned;

    /// The mock under one of its names.
    fn mock(host: &str) -> String {
        format!("https://{}", apple().address.replace("127.0.0.1", host))
    }

    fn teams() -> Step {
        fixture(
            "POST /services/QH65B2/listTeams.action",
            "qh-listTeams.plist",
        )
    }

    /// The server answers, but doesn't know this computer.
    fn forgotten() -> [Step; 2] {
        let [info, _] = anisette_answers("");
        let words = r#"{"result":"GetHeadersError","message":"ADI error -45061"}"#;
        [info, json_answer("POST /v3/get_headers", 500, words)]
    }

    /// A computer set up through the first of `servers`, all answering for each other; `body` gets the configuration.
    fn with_servers<Fut: Future<Output = ()>>(
        name: &str,
        steps: Vec<Step>,
        servers: fn() -> Vec<String>,
        body: impl FnOnce(AnisetteConfiguration) -> Fut,
    ) {
        scenario(name, HELD, steps, |dir| async move {
            let servers = servers();
            let active = Route {
                server: servers[0].clone(),
                ..route()
            };
            let config = AnisetteConfiguration::new().set_configuration_path(dir.clone());
            let state = sidelight_core::routes::apply(&config, &active);
            set_up(state.configuration_path(), 7);
            let file = state.configuration_path().join("state.plist");
            let before = std::fs::read(&file).unwrap();
            let routes = Routes {
                active: Some(active),
                servers: servers.clone(),
                identities: vec![route().identity],
                shared: servers,
            };
            let list = serde_json::to_vec(&routes).unwrap();
            std::fs::write(dir.join("sign-in-routes.json"), list).unwrap();
            body(config).await;
            assert_eq!(std::fs::read(&file).unwrap(), before, "the set-up changed");
        });
    }

    async fn session(config: AnisetteConfiguration) -> Result<DeveloperSession, Error> {
        let active = Routes::load(config.configuration_path()).active();
        session_on(config, active).await
    }

    async fn session_on(
        config: AnisetteConfiguration,
        route: Route,
    ) -> Result<DeveloperSession, Error> {
        let (id, token) = ("000000-00-made-up-dsid", "made-up-xcode-token");
        DeveloperSession::new(id.into(), token.into(), config, route).await
    }

    /// `route`'s set-up as it is on the disk.
    fn state_of(config: &AnisetteConfiguration, route: &Route) -> Vec<u8> {
        let state = sidelight_core::routes::apply(config, route);
        std::fs::read(state.configuration_path().join("state.plist")).unwrap()
    }

    fn down_then_mock() -> Vec<String> {
        vec![route().server, mock("127.0.0.1")]
    }

    /// Another server answers for the same computer, and is asked first once the data is a minute old.
    #[test]
    fn another_server_stands_in() {
        let answers = || Vec::from(anisette_answers("X-Apple-I-MD-M"));
        let steps = steps([answers(), vec![teams()], answers(), answers()]);
        with_servers("saved-stand-in", steps, down_then_mock, |config| async {
            assert!(session(config.clone()).await.is_ok());
            let data = AnisetteData::new(config, route()).await.unwrap();
            let again = data.refresh().await.unwrap();
            assert_eq!(again.route.server, route().server, "its own route is kept");
        });
    }

    /// One that takes the call and never says a word is left for the next.
    #[test]
    fn a_silent_server_is_passed_over() {
        let known = anisette_answers("X-Apple-I-MD-M").into();
        let silent = vec![Step::Silent("GET /v3/client_info")];
        let steps = steps([silent, known, vec![teams()]]);
        let servers = || vec![mock("127.0.0.1"), mock("localhost")];
        with_servers("saved-silent", steps, servers, |config| async {
            assert!(session(config).await.is_ok());
        });
    }

    /// With no set-up left there's nothing to ask a server: the sign-in has ended, whoever is down.
    #[test]
    fn a_set_up_gone_ends_the_sign_in() {
        scenario("saved-set-up-gone", HELD, vec![], |dir| async move {
            let config = AnisetteConfiguration::new().set_configuration_path(dir);
            let failed = session(config).await.err().unwrap();
            assert!(sidelight_core::sign_in_ended(&failed.to_string()));
        });
    }

    /// One server forgetting the computer (or having a bad moment) doesn't end the sign-in: another still knows it.
    #[test]
    fn another_server_remembers() {
        let known = Vec::from(anisette_answers("X-Apple-I-MD-M"));
        let steps = steps([Vec::from(forgotten()), known, vec![teams()]]);
        let servers = || vec![mock("127.0.0.1"), mock("localhost")];
        with_servers("saved-forgotten-by-one", steps, servers, |config| async {
            assert!(session(config).await.is_ok());
        });
    }

    /// A new set-up would end the sign-in, so none is made; with every server sure, it's as good as ended.
    #[test]
    fn never_set_up_again() {
        let servers = || vec![mock("127.0.0.1")];
        with_servers(
            "saved-forgotten",
            forgotten().into(),
            servers,
            |config| async {
                let failed = session(config).await.err().unwrap();
                assert!(matches!(failed, Error::Anisette(AnisetteNotProvisioned)));
                assert!(sidelight_core::sign_in_ended(&failed.to_string()));
            },
        );
        // Not while one of them can't be asked
        let servers = || vec![mock("127.0.0.1"), route().server];
        with_servers(
            "saved-forgotten-one-down",
            forgotten().into(),
            servers,
            |config| async {
                let failed = session(config).await.err().unwrap();
                assert!(!sidelight_core::sign_in_ended(&failed.to_string()));
            },
        );
    }

    /// A server that shares with none is asked alone, whatever else is on the list.
    #[test]
    fn no_other_is_asked_for_a_server_of_its_own() {
        scenario("saved-alone", HELD, vec![], |dir| async move {
            another_server(&dir);
            let config = AnisetteConfiguration::new().set_configuration_path(dir.clone());
            set_up(
                sidelight_core::routes::apply(&config, &route()).configuration_path(),
                7,
            );
            let before = state_of(&config, &route());
            assert!(session(config.clone()).await.is_err());
            assert_eq!(results(&dir).len(), 1, "one server asked");
            assert_eq!(state_of(&config, &route()), before);
        });
    }

    /// Each Apple ID keeps to its own route, whichever is active.
    #[test]
    fn its_own_route_not_the_active_one() {
        let steps = steps([Vec::from(anisette_answers("X-Apple-I-MD-M")), vec![teams()]]);
        scenario("saved-own-route", HELD, steps, |dir| async move {
            another_server(&dir);
            let own = Route {
                server: mock("127.0.0.1"),
                ..route()
            };
            let config = AnisetteConfiguration::new().set_configuration_path(dir);
            let before = state_of(&config, &own);
            assert!(session_on(config.clone(), own.clone()).await.is_ok());
            assert_eq!(state_of(&config, &own), before);
        });
    }

    /// A new sign-in too uses the set-up there already, through another server, before making one.
    #[test]
    fn a_new_sign_in_keeps_the_set_up() {
        let steps = anisette_answers("X-Apple-I-MD-M").into();
        with_servers(
            "sign-in-stand-in",
            steps,
            down_then_mock,
            |config| async move {
                let data = AnisetteData::first_answering(&config, None, None)
                    .await
                    .unwrap();
                assert_eq!(data.route.server, route().server);
            },
        );
    }
}

/// A reply Apple calls a success but without the teams isn't "ok" in the result log.
#[test]
fn teams_that_do_not_read() {
    let reply = dict([
        ("creationTimestamp", "2026-01-01T12:00:00Z".into()),
        ("resultCode", 0.into()),
        ("userLocale", "en_US".into()),
        ("protocolVersion", "QH65B2".into()),
        ("responseId", "made-up".into()),
    ]);
    let mut body = Vec::new();
    plist::to_writer_xml(&mut body, &reply).unwrap();
    let list = "POST /services/QH65B2/listTeams.action";
    let steps = vec![
        Step::Token,
        Step::Answer(list, 200, "text/x-xml-plist", body),
    ];
    scenario("teams-not-readable", HELD, steps, |dir| async move {
        let session = developer(&dir).await.unwrap();
        assert!(session.qh_list_teams().await.is_err());
        let log = results(&dir);
        assert!(log.last().unwrap().contains("not readable"), "{log:?}");
    });
}

fn qh(action: &'static str, file: &str) -> Step {
    fixture(action, file)
}

fn v1_answer(key: &'static str, file: &str) -> Step {
    fixture(key, file)
}

fn ok<T>(result: Result<T, Error>, what: impl FnOnce(T) -> String) -> String {
    result.map_or_else(|e| error(&e), what)
}

#[test]
fn developer_services() {
    let team = &TEAM.to_string();
    let list = vec![
        Step::Token,
        qh(
            "POST /services/QH65B2/listTeams.action",
            "qh-listTeams.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listAllDevelopmentCerts.action",
            "qh-listAllDevelopmentCerts.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/submitDevelopmentCSR.action",
            "qh-submitDevelopmentCSR.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/revokeDevelopmentCert.action",
            "qh-revokeDevelopmentCert.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listDevices.action",
            "qh-listDevices.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listDevices.action",
            "qh-listDevices.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/addDevice.action",
            "qh-addDevice.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listAppIds.action",
            "qh-listAppIds.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listAppIds.action",
            "qh-listAppIds.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/addAppId.action",
            "qh-addAppId.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listApplicationGroups.action",
            "qh-listApplicationGroups.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/listApplicationGroups.action",
            "qh-listApplicationGroups.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/addApplicationGroup.action",
            "qh-addApplicationGroup.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/assignApplicationGroupToAppId.action",
            "qh-assignApplicationGroupToAppId.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/downloadTeamProvisioningProfile.action",
            "qh-downloadTeamProvisioningProfile.plist",
        ),
        qh(
            "POST /services/QH65B2/viewDeveloper.action",
            "qh-viewDeveloper.plist",
        ),
        v1_answer("POST /services/v1/bundleIds", "v1-bundleIds.json"),
        v1_answer("POST /services/v1/bundleIds", "v1-bundleIds.json"),
        v1_answer("POST /services/v1/capabilities", "v1-capabilities.json"),
        v1_answer("POST /services/v1/bundleIds", "v1-bundleIds.json"),
        v1_answer(
            "PATCH /services/v1/bundleIds/BUNDLE0001",
            "v1-bundleId-update.json",
        ),
        json_answer("POST /services/v1/bundleIds", 200, r#"{"data":[]}"#),
    ];
    scenario("developer-services", HELD, list, |dir| async move {
        let Some(s) = developer(&dir).await else {
            return;
        };
        let (iphone, ipad) = (
            "00008000-0000000000000001".to_string(),
            "00008000-0000000000000099".to_string(),
        );
        let found = "io.github.second-light.UpdateTest.ABCDE12345".to_string();
        let group = "group.io.github.second-light.UpdateTest.ABCDE12345".to_string();
        note(ok(s.qh_list_teams().await, |r| {
            format!(
                "= teams {:?}",
                r.teams.iter().map(|t| &t.team_id).collect::<Vec<_>>()
            )
        }));
        note(ok(s.qh_list_certs(team).await, |r| {
            format!(
                "= certificates {:?}",
                r.certificates
                    .iter()
                    .map(|c| &c.serial_number)
                    .collect::<Vec<_>>()
            )
        }));
        let csr = s
            .qh_submit_cert_csr(team, "made-up CSR".into(), "Sidelight")
            .await;
        note(ok(csr, |r| {
            format!("= certificate {}", r.cert_request.certificate_id)
        }));
        note(ok(s.qh_revoke_cert(team, "2B3C4D5E6F708192").await, |r| {
            format!("= revoked: {}", r.protocol_version)
        }));
        note(ok(
            s.qh_ensure_device(team, "Test iPhone", &iphone, Platform::Ios)
                .await,
            |d| format!("= device {}", d.name),
        ));
        note(ok(
            s.qh_ensure_device(team, "New iPad", &ipad, Platform::Ios)
                .await,
            |d| format!("= device {}", d.name),
        ));
        note(ok(
            s.qh_ensure_app_id(team, "Update Test 2!", &found).await,
            |a| format!("= app ID {}", a.app_id_id),
        ));
        let new = "com.example.new.ABCDE12345".to_string();
        note(ok(
            s.qh_ensure_app_id(team, "New: App 3", &new).await,
            |a| format!("= app ID {}", a.app_id_id),
        ));
        note(ok(
            s.qh_ensure_app_group(team, "Group", &group).await,
            |g| format!("= group {}", g.application_group),
        ));
        let other = "group.com.example.game.ABCDE12345".to_string();
        note(ok(
            s.qh_ensure_app_group(team, "group.com.example 2", &other)
                .await,
            |g| format!("= group {}", g.application_group),
        ));
        let groups = vec!["GRP0000001".to_string(), "GRP0000002".to_string()];
        note(ok(
            s.qh_assign_app_group(team, "APPID00001", &groups).await,
            |r| format!("= assigned: {}", r.protocol_version),
        ));
        note(ok(
            s.qh_get_profile(team, "APPID00001", Platform::Ios).await,
            |p| format!("= profile {}", p.provisioning_profile.filename),
        ));
        note(ok(s.qh_get_account_info(team).await, |r| {
            format!("= developer {}", r.developer.developer_status)
        }));
        note(ok(s.v1_list_app_ids(team, None).await, |r| {
            format!(
                "= bundle IDs {:?}",
                r.data.iter().map(|a| &a.id).collect::<Vec<_>>()
            )
        }));
        note(ok(s.v1_list_app_ids(team, Some(&found)).await, |r| {
            format!("= bundle IDs {}", r.data.len())
        }));
        let mut entitlements = Dictionary::new();
        for key in [
            "com.apple.security.application-groups",
            "com.apple.developer.icloud-services",
            "com.apple.developer.game-center",
            "get-task-allow",
            "keychain-access-groups",
        ] {
            entitlements.insert(key.into(), Value::Boolean(true));
        }
        note(ok(
            s.v1_request_capabilities_for_entitlements(team, &found, &entitlements)
                .await,
            |_| "= capabilities set".into(),
        ));
        note(ok(
            s.v1_update_app_id(team, "com.example.missing", vec!["APP_GROUPS".into()])
                .await,
            |_| "= updated".into(),
        ));
    });
}

/// An Apple TV is registered and given its profile as one, as Xcode asks: `DTDK_Platform` and `subPlatform`.
#[test]
fn developer_services_for_an_apple_tv() {
    let team = &TEAM.to_string();
    let list = vec![
        Step::Token,
        qh(
            "POST /services/QH65B2/ios/listDevices.action",
            "qh-listDevices.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/addDevice.action",
            "qh-addDevice.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/downloadTeamProvisioningProfile.action",
            "qh-downloadTeamProvisioningProfile.plist",
        ),
    ];
    scenario("developer-apple-tv", HELD, list, |dir| async move {
        let Some(s) = developer(&dir).await else {
            return;
        };
        let tv = "00008110-0000000000000042".to_string();
        note(ok(
            s.qh_ensure_device(team, "Living Room", &tv, Platform::Tvos)
                .await,
            |d| format!("= device {}", d.name),
        ));
        note(ok(
            s.qh_get_profile(team, "APPID00001", Platform::Tvos).await,
            |p| format!("= profile {}", p.provisioning_profile.filename),
        ));
    });
}

#[test]
fn developer_refusals() {
    let team = &TEAM.to_string();
    let list = vec![
        Step::Token,
        qh(
            "POST /services/QH65B2/ios/listAppIds.action",
            "qh-listAppIds.plist",
        ),
        qh(
            "POST /services/QH65B2/ios/addAppId.action",
            "qh-error.plist",
        ),
        v1_answer("POST /services/v1/bundleIds", "v1-error.json"),
        Step::Answer(
            "POST /services/QH65B2/ios/listDevices.action",
            503,
            "text/html",
            b"<html>Unavailable</html>".to_vec(),
        ),
        Step::Answer(
            "POST /services/QH65B2/listTeams.action",
            200,
            "text/x-xml-plist",
            plist_bytes(dict([("resultCode", 0.into())])),
        ),
        json_answer(
            "POST /services/v1/capabilities",
            502,
            "<html>Bad gateway</html>",
        ),
    ];
    scenario("developer-refusals", HELD, list, |dir| async move {
        let Some(s) = developer(&dir).await else {
            return;
        };
        let taken = "com.example.taken".to_string();
        note(ok(s.qh_ensure_app_id(team, "Taken", &taken).await, |a| {
            format!("= app ID {}", a.app_id_id)
        }));
        note(ok(s.v1_list_app_ids(team, Some(&taken)).await, |r| {
            format!("= bundle IDs {}", r.data.len())
        }));
        note(ok(s.qh_list_devices(team).await, |r| {
            format!("= devices {}", r.devices.len())
        }));
        note(ok(s.qh_list_teams().await, |r| {
            format!("= teams {}", r.teams.len())
        }));
        note(ok(s.v1_list_capabilities(team).await, |r| {
            format!("= capabilities {}", r.data.len())
        }));
    });
}

#[test]
fn route_kept_after_sign_in() {
    scenario(
        "route-kept",
        HELD,
        vec![Step::Token, Step::Token],
        |dir| async move {
            let file = dir.join("sign-in-routes.json");
            // Written compactly, so any rewrite (always spaced out) shows
            let routes = Routes {
                active: Some(route()),
                servers: vec![route().server],
                identities: vec![route().identity],
                ..Routes::default()
            };
            let compact = serde_json::to_vec(&routes).unwrap();
            std::fs::write(&file, &compact).unwrap();
            if let Some(s) = developer(&dir).await {
                Routes::keep(&dir, &s.route().await);
                note(format!(
                    "the same route: file unchanged {}",
                    std::fs::read(&file).unwrap() == compact
                ));
            }
            let other = Route {
                server: "https://ani.example.com".into(),
                ..route()
            };
            let routes = Routes {
                active: Some(other),
                servers: vec![route().server],
                identities: vec![route().identity],
                ..Routes::default()
            };
            std::fs::write(&file, serde_json::to_vec_pretty(&routes).unwrap()).unwrap();
            if let Some(s) = developer(&dir).await {
                Routes::keep(&dir, &s.route().await);
                note(format!(
                    "another route was active: now {:?}",
                    Routes::load(&dir).active.map(|r| r.server)
                ));
            }
        },
    );
}

// ---- The sign-in data's headers (no requests) ----

#[test]
fn anisette_headers() {
    // Held while reading the environment, which another test may be setting
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir();
    let mut out = Vec::new();
    let sorted = |headers: HashMap<String, String>| {
        let mut pairs: Vec<_> = headers.into_iter().collect();
        pairs.sort();
        pairs
            .iter()
            .map(|(k, v)| format!("  {k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for info in [
        Some(MAC),
        Some(
            "<MacBookPro13,2> <macOS;13.1;22C65> <com.apple.AuthKit/1 (com.apple.dt.Xcode/3594.4.19)>",
        ),
        Some("<iMac> <Mac OS X;10.15;19A583> <app> <app>"),
        Some("<iMac> <Mac OS X;10.15;19A583> <>"),
        Some("<iMac> <Mac OS X>"),
        None,
    ] {
        let data = AnisetteData {
            base_headers: base_headers(info),
            ..anisette(&dir)
        };
        out.push(format!("client info {info:?}:"));
        for (cpd, client_info, app_info) in [
            (false, false, false),
            (true, true, true),
            (false, true, true),
            (true, false, false),
        ] {
            out.push(format!(
                " headers cpd {cpd}, client info {client_info}, app info {app_info}:"
            ));
            out.push(sorted(data.generate_headers(cpd, client_info, app_info)));
        }
        let mut cpd = data.to_plist(true, false, false);
        cpd.sort_keys();
        out.push(format!(" cpd: {cpd:?}"));
        for name in [
            "x-mme-client-info",
            "X-APPLE-LOCALE",
            "x-apple-app-info",
            "loc",
            "X-Missing",
        ] {
            out.push(format!(
                " header {name}: {:?}",
                data.get_header(name).map_err(|e| error(&e))
            ));
        }
    }
    let now = anisette(&dir);
    let old = AnisetteData {
        // Well past the minute, so a clock step back meanwhile can't bring it under.
        generated_at: SystemTime::now() - Duration::from_secs(120),
        ..anisette(&dir)
    };
    let ahead = AnisetteData {
        generated_at: SystemTime::now() + Duration::from_secs(600),
        ..anisette(&dir)
    };
    // The clock stepped back a moment since (a system's own time correction).
    let stepped = AnisetteData {
        generated_at: SystemTime::now() + Duration::from_secs(1),
        ..anisette(&dir)
    };
    out.push(format!(
        "needs refreshing: now {}, a minute ago {}, ahead {}, a moment ahead {}",
        now.needs_refresh(),
        old.needs_refresh(),
        ahead.needs_refresh(),
        stepped.needs_refresh()
    ));
    let shared = tokio::sync::Mutex::new(anisette(&dir));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let current = runtime.block_on(AnisetteData::current(&shared)).unwrap();
    out.push(format!(
        "current, when fresh: the same headers {}",
        current.base_headers == base_headers(Some(MAC))
    ));
    check("anisette-headers", &(out.join("\n") + "\n"));
}
