// Implementing the SideStore Anisette v3 protocol

use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose;
use chrono::{DateTime, SubsecRound, Utc};
use futures_util::{SinkExt, stream::StreamExt};
use log::debug;
use plist::{Data, Dictionary};
use reqwest::{Client, ClientBuilder, RequestBuilder, Response};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

use crate::{
    AnisetteError::{self, ServerFailed},
    CURRENT_MAC_CLIENT_INFO, CURRENT_MAC_USER_AGENT,
    anisette_headers_provider::AnisetteHeadersProvider,
};

const LOOKUP: &str = "https://gsa.apple.com/grandslam/GsService2/lookup";
const LOOKUP_CLIENT_INFO: &str =
    "<MacBookPro13,2> <macOS;13.1;22C65> <com.apple.AuthKit/1 (com.apple.akd/1.0)>";

/// Sent as a new identity's serial number, or Apple refuses most of them at sign-in (-29004). Nobody's: the fourth
/// character of a real one this long is a letter.
const SET_UP_SERIAL: &str = "C02000000000";

fn plist_to_string<T: serde::Serialize>(value: &T) -> Result<String, plist::Error> {
    plist_to_buf(value).map(|val| String::from_utf8(val).unwrap())
}

fn plist_to_buf<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, plist::Error> {
    let mut buf: Vec<u8> = Vec::new();
    let writer = Cursor::new(&mut buf);
    plist::to_writer_xml(writer, &value)?;
    Ok(buf)
}

/// The identity in `file`: none when there's no file, or no whole identity in it. One that can't be read just now is
/// the error: a new identity in its place would end the sign-ins made under it.
fn saved_state(file: &Path) -> Result<Option<AnisetteState>, AnisetteError> {
    match fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        read => Ok(plist::from_bytes(&read?).ok()),
    }
}

/// Saved whole: half a file reads as none, and the new identity made then can end the sign-ins made under this one.
/// Where the file can't be replaced (Windows, while another program has it open), it's written over.
fn save_state(file: &Path, state: &AnisetteState) -> Result<(), AnisetteError> {
    let bytes = plist_to_buf(state)?;
    let new = file.with_extension(format!("{}.new", Uuid::new_v4().simple()));
    let placed = fs::write(&new, &bytes)
        .and_then(|()| fs::File::options().write(true).open(&new)?.sync_all())
        .and_then(|()| fs::rename(&new, file).or_else(|_| fs::write(file, &bytes)));
    let _ = fs::remove_file(&new);
    Ok(placed?)
}

/// `save_state` for an identity set up again under its own ID. It keeps its age, which says whether the saved accounts
/// sign in with it (sidelight_core's `routes::in_use`).
fn save_same_identity(file: &Path, state: &AnisetteState) -> Result<(), AnisetteError> {
    let made = fs::metadata(file).and_then(|m| m.modified());
    save_state(file, state)?;
    if let Ok(made) = made {
        let _ = fs::File::options()
            .write(true)
            .open(file)
            .and_then(|f| f.set_modified(made));
    }
    Ok(())
}

fn bin_serialize<S>(x: &[u8], s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    s.serialize_bytes(x)
}

fn bin_serialize_opt<S>(x: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    x.clone().map(|i| Data::new(i)).serialize(s)
}

fn bin_deserialize_opt<'de, D>(d: D) -> Result<Option<Vec<u8>>, D::Error>
where
    D: Deserializer<'de>,
{
    let s: Option<Data> = Deserialize::deserialize(d)?;
    Ok(s.map(|i| i.into()))
}

fn bin_deserialize_16<'de, D>(d: D) -> Result<[u8; 16], D::Error>
where
    D: Deserializer<'de>,
{
    let s: Data = Deserialize::deserialize(d)?;
    let s: Vec<u8> = s.into();
    s.try_into()
        .map_err(|_| serde::de::Error::custom("keychain identifier is not 16 bytes"))
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        write!(&mut s, "{:02x}", b).unwrap();
    }
    s
}
fn base64_encode(data: &[u8]) -> String {
    general_purpose::STANDARD.encode(data)
}

fn base64_decode(data: &str) -> Result<Vec<u8>, AnisetteError> {
    general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|e| ServerFailed(format!("The anisette server's set-up data can't be read: {e}")))
}

/// The text at `path` in one of Apple's provisioning answers: without it, Apple refused, with a code or none.
fn apple_text<'a>(answer: &'a plist::Value, path: &[&str]) -> Result<&'a str, AnisetteError> {
    let at = |path: &[&str]| {
        path.iter()
            .try_fold(answer, |value, key| value.as_dictionary()?.get(key))
    };
    let status = |key| at(&["Response", "Status", key]);
    at(path).and_then(plist::Value::as_string).ok_or_else(|| {
        let code = status("ec").and_then(plist::Value::as_signed_integer);
        let words = status("em").and_then(plist::Value::as_string);
        AnisetteError::AppleRefused(code.unwrap_or(0), words.unwrap_or_default().into())
    })
}

#[derive(Deserialize)]
struct AnisetteClientInfo {
    client_info: String,
    user_agent: String,
}

#[derive(Serialize, Deserialize)]
pub struct AnisetteState {
    #[serde(
        serialize_with = "bin_serialize",
        deserialize_with = "bin_deserialize_16"
    )]
    keychain_identifier: [u8; 16],
    #[serde(
        serialize_with = "bin_serialize_opt",
        deserialize_with = "bin_deserialize_opt"
    )]
    adi_pb: Option<Vec<u8>>,
    /// This computer's set-up only got through with `SHORT_USER_AGENT`, so sign-ins send that too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    short_line: bool,
}

impl Default for AnisetteState {
    fn default() -> Self {
        AnisetteState {
            keychain_identifier: rand::random::<[u8; 16]>(),
            adi_pb: None,
            short_line: false,
        }
    }
}

impl AnisetteState {
    pub fn new() -> AnisetteState {
        AnisetteState::default()
    }

    pub fn is_provisioned(&self) -> bool {
        self.adi_pb.is_some()
    }

    fn md_lu(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(&self.keychain_identifier);
        hasher.finalize().into()
    }

    fn device_id(&self) -> String {
        Uuid::from_bytes(self.keychain_identifier).to_string()
    }
}
pub struct AnisetteClient {
    client_info: AnisetteClientInfo,
    url: String,
    /// Apple's list of addresses, a stand-in's in the tests
    lookup: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct ProvisionBodyData {
    header: Dictionary,
    request: Dictionary,
}

#[derive(Debug)]
pub struct AnisetteData {
    machine_id: String,
    one_time_password: String,
    routing_info: String,
    device_description: String,
    user_agent: String,
    local_user_id: String,
    device_unique_identifier: String,
}

impl AnisetteData {
    pub fn get_headers(&self, serial: String) -> HashMap<String, String> {
        let dt: DateTime<Utc> = Utc::now().round_subsecs(0);

        HashMap::from_iter(
            [
                (
                    "X-Apple-I-Client-Time".to_string(),
                    dt.format("%+").to_string().replace("+00:00", "Z"),
                ),
                ("X-Apple-I-SRL-NO".to_string(), serial),
                ("X-Apple-I-TimeZone".to_string(), "UTC".to_string()),
                ("X-Apple-Locale".to_string(), "en_US".to_string()),
                ("X-Apple-I-MD-RINFO".to_string(), self.routing_info.clone()),
                ("X-Apple-I-MD-LU".to_string(), self.local_user_id.clone()),
                (
                    "X-Mme-Device-Id".to_string(),
                    self.device_unique_identifier.clone(),
                ),
                ("X-Apple-I-MD".to_string(), self.one_time_password.clone()),
                ("X-Apple-I-MD-M".to_string(), self.machine_id.clone()),
                (
                    "X-Mme-Client-Info".to_string(),
                    self.device_description.clone(),
                ),
                ("User-Agent".to_string(), self.user_agent.clone()),
            ]
            .into_iter(),
        )
    }
}

/// Old Mac OS X (10.12.6: 403 on the 2FA endpoints) or an OS written "macOS" (503 on SRP login).
fn is_refused_mac(client_info: &str) -> bool {
    let mut os = client_info.split('<').nth(2).unwrap_or("").split(';');
    match os.next() {
        Some("macOS") => true,
        Some("Mac OS X") => os
            .next()
            .and_then(|version| version.split('.').next())
            .and_then(|major| major.parse::<u32>().ok())
            .is_some_and(|major| major < 11),
        _ => false,
    }
}

fn make_reqwest() -> Result<Client, AnisetteError> {
    Ok(ClientBuilder::new()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60))
        .http1_title_case_headers()
        .danger_accept_invalid_certs(true) // TODO: pin the apple certificate
        .build()?)
}

/// How many times one question to the anisette server is asked before giving up.
const TRIES: u32 = 3;
/// The wait before the second try; it doubles for each try after.
const PAUSE: Duration = Duration::from_secs(1);
/// A question is asked again only this soon after its first try: a server slow to fail (a gateway's own wait, a 522
/// after 15 s) is left, as another answers sooner.
const RETRY_WITHIN: Duration = Duration::from_secs(10);
/// The longest wait for the server's client info, or for it to open a set-up session or say its next step (measured
/// 19 December 2026, 10 tries: it opened in 1 to 29 s, 7 within 20, or never; once open, each step came within 3 s).
/// Shorter in test builds.
const SERVER_ANSWERS: Duration = match option_env!("SIDELIGHT_TEST_SWITCHES") {
    Some(_) => Duration::from_secs(3),
    None => Duration::from_secs(20),
};

/// For some networks Apple drops a set-up that names CFNetwork and takes this (iloader issue 1690, December 2026).
const SHORT_USER_AGENT: &str = "akd/1.0";

/// The set-up session's failures on the server's side.
const WENT_QUIET: &str = "The anisette server went quiet during setup";
const HUNG_UP: &str = "The anisette server hung up during setup";

/// The connection was made and then dropped before any answer.
fn dropped(e: &reqwest::Error) -> bool {
    e.is_request() && !e.is_connect() && !e.is_timeout()
}

/// The anisette server's JSON answer to `request`, read whatever its status (a server may say "not provisioned" with
/// a 500). Public servers drop the odd request: an answer that isn't the JSON expected (a gateway's "502 Bad Gateway"
/// in plain text), a server error or a connection dropped before the answer is asked again, up to `TRIES` times within
/// `RETRY_WITHIN`, so one bad answer doesn't fail a sign-in, install or refresh. A server that can't be reached, a
/// refused rate (429), any other refusal and a timeout are final at once.
async fn server_json<T: serde::de::DeserializeOwned>(
    what: &str,
    request: impl Fn() -> RequestBuilder,
) -> Result<T, AnisetteError> {
    let began = std::time::Instant::now();
    let mut why = String::new();
    for attempt in 1..=TRIES {
        if attempt > 1 {
            if began.elapsed() > RETRY_WITHIN {
                return Err(ServerFailed(format!("Anisette server, {what}: {why}")));
            }
            log::warn!("Anisette server, {what}: {why}; asking again ({attempt} of {TRIES})");
            tokio::time::sleep(PAUSE * 2u32.pow(attempt - 2)).await;
        }
        // The last drop is given as it is, a lost connection
        let again = || attempt < TRIES && began.elapsed() <= RETRY_WITHIN;
        let answer = match request().send().await {
            Ok(answer) => answer,
            Err(e) if again() && dropped(&e) => {
                why = format!("dropped the connection ({e})");
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let status = answer.status();
        let body = match answer.bytes().await {
            Ok(body) => body,
            Err(e) if again() && !e.is_timeout() => {
                why = format!("its answer was cut off ({e})");
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        match serde_json::from_slice::<T>(&body) {
            Ok(value) => return Ok(value),
            Err(_) if status.is_success() => why = "its answer isn't the JSON expected".into(),
            Err(_) if status.is_server_error() => why = format!("answered {status}"),
            Err(_) => {
                return Err(ServerFailed(format!(
                    "Anisette server, {what}: answered {status}"
                )));
            }
        }
    }
    Err(ServerFailed(format!(
        "Anisette server, {what}: {why} ({TRIES} tries); try again in a minute"
    )))
}

/// How a set-up that failed with `e` is tried again, as its try number and whether with the serial number: after a fault
/// of the server's up to `TRIES` times, with Apple busy twice in all, after Apple's refusal once without the serial.
/// `None`: it isn't.
fn again(e: &AnisetteError, attempt: u32, serial: bool) -> Option<(u32, bool)> {
    let tries = match e {
        e if servers_fault(e) => TRIES,
        e if e.apple_busy() => 2,
        e => return (serial && !e.unreachable()).then_some((attempt, false)),
    };
    (attempt < tries).then_some((attempt + 1, serial))
}

impl AnisetteClient {
    pub async fn new(
        url: String,
        identity: Option<(String, String)>,
    ) -> Result<AnisetteClient, AnisetteError> {
        let path = format!("{}/v3/client_info", url);
        let http_client = make_reqwest()?;
        // The same few words for everyone: a server slow with these is as good as down
        let ask = || http_client.get(&path).timeout(SERVER_ANSWERS);
        let mut client_info: AnisetteClientInfo = server_json("client info", ask).await?;
        if let Some((client_info_line, user_agent)) = identity {
            client_info = AnisetteClientInfo {
                client_info: client_info_line,
                user_agent,
            };
        } else if is_refused_mac(&client_info.client_info) {
            debug!(
                "Anisette server reports {}, presenting a current Mac instead",
                client_info.client_info
            );
            client_info = AnisetteClientInfo {
                client_info: CURRENT_MAC_CLIENT_INFO.to_string(),
                user_agent: CURRENT_MAC_USER_AGENT.to_string(),
            };
        }
        let lookup = LOOKUP.into();
        Ok(AnisetteClient {
            client_info,
            url,
            lookup,
        })
    }

    fn build_apple_request(
        &self,
        state: &AnisetteState,
        builder: RequestBuilder,
        client_info: &str,
        serial: bool,
    ) -> RequestBuilder {
        let dt: DateTime<Utc> = Utc::now().round_subsecs(0);
        let builder = match serial {
            true => builder.header("X-Apple-I-SRL-NO", SET_UP_SERIAL),
            false => builder,
        };

        builder
            .header("X-Mme-Client-Info", client_info)
            .header("User-Agent", self.user_agent(state))
            .header("Content-Type", "text/x-xml-plist")
            .header("X-Apple-I-MD-LU", encode_hex(&state.md_lu()))
            .header("X-Mme-Device-Id", state.device_id())
            .header("X-Apple-I-Client-Time", dt.format("%+").to_string())
            .header("X-Apple-I-TimeZone", "UTC")
            .header("X-Apple-Locale", "en_US")
    }

    fn user_agent(&self, state: &AnisetteState) -> &str {
        match state.short_line {
            true => SHORT_USER_AGENT,
            false => &self.client_info.user_agent,
        }
    }

    /// One of a set-up's two messages to Apple. Dropped without an answer twice (once can be chance), it is sent with
    /// the short line, which is kept only if Apple answers it.
    async fn post_set_up(
        &self,
        state: &mut AnisetteState,
        url: &str,
        body: String,
        serial: bool,
    ) -> Result<reqwest::Response, AnisetteError> {
        let http_client = make_reqwest()?;
        let (was, mut drops) = (state.short_line, 0);
        loop {
            let request = http_client.post(url);
            let request =
                self.build_apple_request(state, request, &self.client_info.client_info, serial);
            match request.body(body.clone()).send().await {
                Err(e) if drops < 2 && dropped(&e) => {
                    drops += 1;
                    state.short_line = was || drops == 2;
                    log::warn!("Anisette set-up: Apple dropped the connection ({e}); asking again");
                }
                Err(e) => {
                    state.short_line = was;
                    return Err(e.into());
                }
                Ok(answer) => return Ok(answer),
            }
        }
    }

    pub async fn get_headers(&self, state: &AnisetteState) -> Result<AnisetteData, AnisetteError> {
        let path = format!("{}/v3/get_headers", self.url);
        let http_client = make_reqwest()?;

        #[derive(Serialize)]
        struct GetHeadersBody {
            identifier: String,
            adi_pb: String,
        }
        let body = GetHeadersBody {
            identifier: base64_encode(&state.keychain_identifier),
            adi_pb: base64_encode(
                state
                    .adi_pb
                    .as_ref()
                    .ok_or(AnisetteError::AnisetteNotProvisioned)?,
            ),
        };

        #[derive(Deserialize)]
        #[serde(tag = "result")]
        enum AnisetteHeaders {
            GetHeadersError {
                message: String,
            },
            Headers {
                #[serde(rename = "X-Apple-I-MD-M")]
                machine_id: String,
                #[serde(rename = "X-Apple-I-MD")]
                one_time_password: String,
                #[serde(rename = "X-Apple-I-MD-RINFO")]
                routing_info: String,
            },
        }

        let headers: AnisetteHeaders =
            server_json("headers", || http_client.post(&path).json(&body)).await?;
        match headers {
            AnisetteHeaders::GetHeadersError { message } => {
                if message.contains("-45061") {
                    Err(AnisetteError::AnisetteNotProvisioned)
                } else {
                    Err(ServerFailed(format!("Anisette server error: {message}")))
                }
            }
            AnisetteHeaders::Headers {
                machine_id,
                one_time_password,
                routing_info,
            } => Ok(AnisetteData {
                machine_id,
                one_time_password,
                routing_info,
                device_description: self.client_info.client_info.clone(),
                user_agent: self.user_agent(state).into(),
                local_user_id: encode_hex(&state.md_lu()),
                device_unique_identifier: state.device_id(),
            }),
        }
    }

    /// Registers this computer with Apple through the server, giving up after a minute. A set-up the server fails
    /// partway (`servers_fault`) starts again from the top, up to `TRIES` times: its steps belong to one session, so
    /// can't be asked again one by one, and nothing is kept until the last succeeds. With Apple busy it starts again only
    /// once, so an outage there isn't met with a burst of set-ups; one Apple refuses with the `serial` is tried without.
    pub async fn provision(
        &self,
        state: &mut AnisetteState,
        serial: bool,
    ) -> Result<(), AnisetteError> {
        let tries = async {
            let (mut attempt, mut serial) = (1, serial);
            while let Err(e) = self.provision_steps(state, serial).await {
                let Some(next) = again(&e, attempt, serial) else {
                    return Err(e);
                };
                log::warn!("Anisette set-up: {e}; again (try, serial number sent: {next:?})");
                if next.0 > attempt {
                    tokio::time::sleep(PAUSE * 2u32.pow(attempt - 1)).await;
                }
                (attempt, serial) = next;
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(60), tries)
            .await
            .map_err(|_| {
                ServerFailed("The anisette server took too long to set this computer up".into())
            })?
    }

    async fn provision_steps(
        &self,
        state: &mut AnisetteState,
        serial: bool,
    ) -> Result<(), AnisetteError> {
        debug!("Provisioning Anisette, serial number sent: {serial}");
        let http_client = make_reqwest()?;
        let resp = self
            .build_apple_request(
                &state,
                http_client.get(&self.lookup),
                LOOKUP_CLIENT_INFO,
                serial,
            )
            .send()
            .await?;
        let protocol_val = apple_answer(resp).await?;
        let start_provisioning_url = apple_text(&protocol_val, &["urls", "midStartProvisioning"])?;
        let end_provisioning_url = apple_text(&protocol_val, &["urls", "midFinishProvisioning"])?;
        debug!(
            "Got provisioning urls: {} and {}",
            start_provisioning_url, end_provisioning_url
        );

        let socket = self.url.replacen("http", "ws", 1);
        let provision_ws_url = format!("{socket}/v3/provisioning_session");
        // The server answers the opening in seconds, now and then in 20 to 30 s or never: a set-up that doesn't open in
        // time, or goes quiet, is started again (`provision`) rather than holding the whole minute.
        let (mut connection, _) =
            tokio::time::timeout(SERVER_ANSWERS, connect_async(&provision_ws_url))
                .await
                .map_err(|_| AnisetteError::NoAnswer)??;

        #[derive(Deserialize)]
        #[serde(tag = "result")]
        enum ProvisionInput {
            GiveIdentifier,
            GiveStartProvisioningData,
            GiveEndProvisioningData {
                #[allow(dead_code)] // it's not even dead, rust just has problems
                cpim: String,
            },
            ProvisioningSuccess {
                #[allow(dead_code)] // it's not even dead, rust just has problems
                adi_pb: String,
            },
        }

        loop {
            let data = match tokio::time::timeout(SERVER_ANSWERS, connection.next()).await {
                Err(_) => return Err(ServerFailed(WENT_QUIET.into())),
                Ok(Some(data)) => data?,
                Ok(None) => return Err(ServerFailed(HUNG_UP.into())),
            };
            if data.is_text() {
                let txt = data.to_text()?;
                let msg: ProvisionInput = serde_json::from_str(txt)?;
                match msg {
                    ProvisionInput::GiveIdentifier => {
                        #[derive(Serialize)]
                        struct Identifier {
                            identifier: String, // base64
                        }
                        let identifier = Identifier {
                            identifier: base64_encode(&state.keychain_identifier),
                        };
                        connection
                            .send(Message::Text(serde_json::to_string(&identifier)?.into()))
                            .await?;
                    }
                    ProvisionInput::GiveStartProvisioningData => {
                        let body_data = ProvisionBodyData {
                            header: Dictionary::new(),
                            request: Dictionary::new(),
                        };
                        let body = plist_to_string(&body_data)?;
                        let resp = self
                            .post_set_up(state, &start_provisioning_url, body, serial)
                            .await?;
                        let protocol_val = apple_answer(resp).await?;
                        let spim = apple_text(&protocol_val, &["Response", "spim"])?;

                        debug!("GiveStartProvisioningData");
                        #[derive(Serialize)]
                        struct Spim {
                            spim: String, // base64
                        }
                        let spim = Spim {
                            spim: spim.to_string(),
                        };
                        connection
                            .send(Message::Text(serde_json::to_string(&spim)?.into()))
                            .await?;
                    }
                    ProvisionInput::GiveEndProvisioningData { cpim } => {
                        let body_data = ProvisionBodyData {
                            header: Dictionary::new(),
                            request: Dictionary::from_iter([("cpim", cpim)].into_iter()),
                        };
                        let body = plist_to_string(&body_data)?;
                        let resp = self
                            .post_set_up(state, &end_provisioning_url, body, serial)
                            .await?;
                        let protocol_val = apple_answer(resp).await?;

                        debug!("GiveEndProvisioningData");

                        #[derive(Serialize)]
                        struct EndProvisioning<'t> {
                            ptm: &'t str,
                            tk: &'t str,
                        }
                        let end_provisioning = EndProvisioning {
                            ptm: apple_text(&protocol_val, &["Response", "ptm"])?,
                            tk: apple_text(&protocol_val, &["Response", "tk"])?,
                        };
                        connection
                            .send(Message::Text(
                                serde_json::to_string(&end_provisioning)?.into(),
                            ))
                            .await?;
                    }
                    ProvisionInput::ProvisioningSuccess { adi_pb } => {
                        debug!("ProvisioningSuccess");
                        state.adi_pb = Some(base64_decode(&adi_pb)?);
                        // Set up: a goodbye the server doesn't take (it may have hung up already) changes nothing.
                        let _ = connection.close(None).await;
                        break;
                    }
                }
            } else if data.is_close() {
                return Err(ServerFailed(HUNG_UP.into()));
            }
        }

        Ok(())
    }
}

/// Apple's answer in a set-up. Its error gets the address, which reqwest leaves out once an answer has begun: without
/// it the anisette server would be blamed.
async fn apple_answer(resp: Response) -> std::result::Result<plist::Value, AnisetteError> {
    let url = resp.url().clone();
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| e.with_url(url))?;
    read_apple(status, &text)
}

/// The plist Apple answers with. Anything else (a busy Apple's page, a network filter's words) is named by its status,
/// not by the plist reader's complaint.
fn read_apple(status: u16, text: &str) -> std::result::Result<plist::Value, AnisetteError> {
    let read = plist::Value::from_reader(Cursor::new(text)).ok();
    read.filter(|answer| answer.as_dictionary().is_some())
        .ok_or_else(|| {
            AnisetteError::AppleFailed(match status {
                200..300 => "not readable".into(),
                status => format!("HTTP {status}"),
            })
        })
}

impl AnisetteError {
    /// Whether the anisette server couldn't be reached (or Apple: a set-up asks it too, the address in the error),
    /// rather than answering badly.
    pub fn unreachable(&self) -> bool {
        use tokio_tungstenite::tungstenite::Error::{Io, Tls};
        matches!(
            self,
            AnisetteError::ReqwestError(_)
                | AnisetteError::NoAnswer
                | AnisetteError::WsError(Io(_) | Tls(_))
        )
    }

    /// Whether Apple failed at a set-up without judging it: its server's fault, an answer that can't be read, or too
    /// many questions at once (408, 429).
    pub fn apple_busy(&self) -> bool {
        let AnisetteError::AppleFailed(why) = self else {
            return false;
        };
        !why.starts_with("HTTP 4") || ["HTTP 408", "HTTP 429"].contains(&why.as_str())
    }
}

/// Whether a set-up failed on the anisette server's side (its socket or its messages) rather than at Apple (the
/// lookup, its answers, its requests): only then is it started again.
fn servers_fault(e: &AnisetteError) -> bool {
    use AnisetteError::{NoAnswer, SerdeError, WsError};
    matches!(
        e,
        WsError(_) | SerdeError(_) | NoAnswer | ServerFailed(_)
    )
}

#[cfg(test)]
mod set_up {
    use super::*;

    #[test]
    fn only_the_servers_failures_start_a_set_up_again() {
        for words in [WENT_QUIET, HUNG_UP] {
            assert!(servers_fault(&ServerFailed(words.into())), "{words}");
        }
        assert!(servers_fault(&AnisetteError::NoAnswer), "never opened");
        let bad_message = serde_json::from_str::<u8>("{").unwrap_err();
        assert!(servers_fault(&bad_message.into()));
        let empty = plist::Value::Dictionary(Default::default());
        let apple = apple_text(&empty, &["Response", "spim"]);
        assert!(
            !servers_fault(&apple.unwrap_err()),
            "Apple's answer without its step"
        );
        let apple_page = plist::Value::from_reader(Cursor::new("<html>")).unwrap_err();
        assert!(
            !servers_fault(&apple_page.into()),
            "Apple's answer that isn't a plist"
        );
    }

    #[test]
    fn an_answer_of_apples_that_is_no_plist_is_named_plainly() {
        let said = |status, text| read_apple(status, text).unwrap_err().to_string();
        let ended = "Try again in a few minutes.";
        let busy = format!("Apple's sign-in service failed (HTTP 503). {ended}");
        assert_eq!(said(503, "Service Unavailable"), busy);
        assert_eq!(
            said(503, "<html><head><title>503</title></head></html>"),
            busy
        );
        let unread = format!("Apple's sign-in service failed (not readable). {ended}");
        assert_eq!(said(200, "Access to this site is blocked"), unread);
        assert_eq!(said(200, "OK"), unread);
        // Apple's own error, given as a plist, is still read
        let plist =
            "<plist version=\"1.0\"><dict><key>Response</key><string>x</string></dict></plist>";
        assert!(read_apple(503, plist).is_ok());
    }

    /// Busy, Apple has said nothing about the serial: without it, it would refuse nearly every new identity (-29004).
    #[test]
    fn apple_being_busy_keeps_the_serial() {
        for why in ["HTTP 503", "HTTP 429", "HTTP 408", "not readable"] {
            let busy = AnisetteError::AppleFailed(why.into());
            assert_eq!(again(&busy, 1, true), Some((2, true)), "{why}");
            assert_eq!(again(&busy, 2, true), None, "{why}: once more, no burst");
        }
        let refused = AnisetteError::AppleFailed("HTTP 403".into());
        assert_eq!(again(&refused, 1, true), Some((1, false)));
    }

    #[test]
    fn a_set_up_apple_refuses_is_tried_once_without_the_serial() {
        let answer = |status: &str| {
            let plist = format!("<plist><dict><key>Response</key><dict>{status}</dict></dict></plist>");
            let answer = read_apple(200, &plist).unwrap();
            apple_text(&answer, &["Response", "spim"]).unwrap_err()
        };
        let refused = answer("");
        assert!(matches!(&refused, AnisetteError::AppleRefused(0, words) if words.is_empty()));
        let coded = "<key>Status</key><dict><key>ec</key><integer>-29004</integer><key>em</key><string>No.</string></dict>";
        let coded = answer(coded);
        assert!(matches!(&coded, AnisetteError::AppleRefused(-29004, words) if words == "No."));
        assert_eq!(again(&coded, 1, true), Some((1, false)));
        assert_eq!(again(&refused, 1, true), Some((1, false)));
        assert_eq!(again(&refused, 1, false), None);
        // The server's fault says nothing about the serial
        let hung_up = ServerFailed(HUNG_UP.into());
        assert_eq!(again(&hung_up, 1, true), Some((2, true)));
        assert_eq!(again(&hung_up, 2, false), Some((3, false)));
        assert_eq!(again(&hung_up, 3, true), None);
    }

    #[test]
    fn the_set_up_sends_the_serial_only_when_asked() {
        let mac = |s: &str| s.to_string();
        let client = AnisetteClient {
            client_info: AnisetteClientInfo {
                client_info: mac(CURRENT_MAC_CLIENT_INFO),
                user_agent: mac(CURRENT_MAC_USER_AGENT),
            },
            url: String::new(),
            lookup: String::new(),
        };
        let sent = |serial| {
            let builder = make_reqwest().unwrap().get("https://localhost/");
            let state = AnisetteState::new();
            let request = client.build_apple_request(&state, builder, "", serial);
            let headers = request.build().unwrap().headers().clone();
            headers.get("X-Apple-I-SRL-NO").cloned()
        };
        assert_eq!(sent(true).unwrap(), "C02000000000");
        assert_eq!(sent(false), None);
    }

    #[test]
    fn a_computer_set_up_with_the_short_line_keeps_sending_it() {
        let mut state = AnisetteState::new();
        state.short_line = true;
        state.adi_pb = Some(vec![0]); // only a finished set-up is saved
        let mut saved = Vec::new();
        plist::to_writer_xml(&mut saved, &state).unwrap();
        let client = AnisetteClient {
            client_info: AnisetteClientInfo {
                client_info: CURRENT_MAC_CLIENT_INFO.into(),
                user_agent: CURRENT_MAC_USER_AGENT.into(),
            },
            url: String::new(),
            lookup: String::new(),
        };
        assert_eq!(client.user_agent(&plist::from_bytes(&saved).unwrap()), SHORT_USER_AGENT);
        assert_eq!(client.user_agent(&AnisetteState::new()), CURRENT_MAC_USER_AGENT);
    }

    #[test]
    fn a_server_that_answers_badly_was_reached() {
        use tokio_tungstenite::tungstenite::{Error, http};
        let gateway = http::Response::builder().status(502).body(None).unwrap();
        assert!(!AnisetteError::from(Error::Http(gateway.into())).unreachable());
        let offline = std::io::Error::from(std::io::ErrorKind::HostUnreachable);
        assert!(AnisetteError::from(Error::Io(offline)).unreachable());
        assert!(AnisetteError::NoAnswer.unreachable());
        assert!(!ServerFailed(HUNG_UP.into()).unreachable());
    }

    /// Without the address, Apple's connection dropping would be blamed on the anisette server.
    #[test]
    fn apples_answer_cut_off_keeps_its_address() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/lookup", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n<plist>");
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cut_off = runtime.block_on(async {
            let answer = Client::builder().no_proxy().build().unwrap().get(&url);
            apple_answer(answer.send().await.unwrap())
                .await
                .unwrap_err()
        });
        let AnisetteError::ReqwestError(cut_off) = cut_off else {
            panic!("{cut_off}")
        };
        assert_eq!(cut_off.url().map(|url| url.as_str()), Some(url.as_str()));
    }
}

/// A whole set-up against a stand-in Apple and anisette server, failing in every way at every step.
#[cfg(test)]
mod every_failure {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// One of Apple's three answers in a set-up, by its place, and what comes instead.
    #[derive(Clone, Copy)]
    struct Fault(usize, &'static str);

    const DROPPED: &str = "";
    /// Drops only a question whose line names CFNetwork (iloader #1690).
    const DROPS_LONG_LINE: &str = "drops the long line";
    const BUSY: &str = "HTTP/1.1 503 Busy\r\nContent-Length: 4\r\nConnection: close\r\n\r\nBusy";
    const PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<html>";
    const EMPTY: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const REFUSED: &str = "<key>Status</key><dict><key>ec</key><integer>-36607</integer><key>em</key><string>No.</string></dict>";

    fn plist_answer(inside: &str) -> String {
        let body = format!("<plist version=\"1.0\"><dict>{inside}</dict></plist>");
        let length = body.len();
        format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}")
    }

    fn in_response(inside: &str) -> String {
        plist_answer(&format!("<key>Response</key><dict>{inside}</dict>"))
    }

    /// Apple: its address, and for each question which it was and whether the serial number came with it.
    async fn apple(fault: Option<Fault>) -> (String, Arc<Mutex<Vec<(usize, bool)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, own) = (asked.clone(), url.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = String::new();
                while !request.contains("\r\n\r\n") {
                    let mut some = [0; 4096];
                    let read = stream.read(&mut some).await.unwrap();
                    request += &String::from_utf8_lossy(&some[..read]);
                }
                let step = ["/lookup", "/start", "/finish"]
                    .iter()
                    .position(|path| request.contains(&format!("{path} HTTP")))
                    .unwrap();
                log.lock()
                    .unwrap()
                    .push((step, request.contains(SET_UP_SERIAL)));
                let long = request.contains("CFNetwork");
                let fault = fault.filter(|f| f.1 != DROPS_LONG_LINE || long);
                let answer = match (step, fault) {
                    (step, Some(Fault(at, DROPS_LONG_LINE))) if step == at => String::new(),
                    (step, Some(Fault(at, REFUSED))) if step == at => in_response(REFUSED),
                    (step, Some(Fault(at, answer))) if step == at => answer.into(),
                    (0, _) => plist_answer(&format!(
                        "<key>urls</key><dict><key>midStartProvisioning</key><string>{own}/start</string>\
                         <key>midFinishProvisioning</key><string>{own}/finish</string></dict>"
                    )),
                    (1, _) => in_response("<key>spim</key><string>AAAA</string>"),
                    _ => in_response(
                        "<key>ptm</key><string>AAAA</string><key>tk</key><string>AAAA</string>",
                    ),
                };
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        (url + "/lookup", asked)
    }

    /// An anisette server that says these, one for each answer it gets, then nothing more; `None`: it hangs up.
    async fn server(says: &'static [Option<&'static str>]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    for words in says {
                        let Some(words) = words else { return };
                        let _ = socket.send(Message::text(*words)).await;
                        socket.next().await;
                    }
                    std::future::pending::<()>().await;
                });
            }
        });
        url
    }

    const WORKS: &[Option<&str>] = &[
        Some(r#"{"result":"GiveIdentifier"}"#),
        Some(r#"{"result":"GiveStartProvisioningData"}"#),
        Some(r#"{"result":"GiveEndProvisioningData","cpim":"AAAA"}"#),
        Some(r#"{"result":"ProvisioningSuccess","adi_pb":"AAAA"}"#),
    ];

    /// Whether the set-up took the short line.
    async fn set_up(lookup: String, url: String) -> Result<bool, AnisetteError> {
        let client = AnisetteClient {
            client_info: AnisetteClientInfo {
                client_info: CURRENT_MAC_CLIENT_INFO.into(),
                user_agent: CURRENT_MAC_USER_AGENT.into(),
            },
            url,
            lookup,
        };
        let mut state = AnisetteState::new();
        client.provision(&mut state, true).await?;
        Ok(state.short_line)
    }

    #[tokio::test]
    async fn a_dropped_set_up_is_asked_with_the_short_line() {
        for step in 1..3 {
            let (lookup, _) = apple(Some(Fault(step, DROPS_LONG_LINE))).await;
            assert!(set_up(lookup, server(WORKS).await).await.unwrap(), "{step}");
        }
        let healthy = set_up(apple(None).await.0, server(WORKS).await).await;
        assert!(!healthy.unwrap(), "nobody else's line changes");
    }

    #[tokio::test]
    async fn at_apple() {
        let trial = async |step: usize, answer: &'static str| {
            let (lookup, asked) = apple(Some(Fault(step, answer))).await;
            let failed = set_up(lookup, server(WORKS).await).await.unwrap_err();
            let asked = asked.lock().unwrap();
            let serials: Vec<_> = asked.iter().filter(|a| a.0 == step).map(|a| a.1).collect();
            (failed, serials)
        };
        for step in 0..3 {
            let ((busy, a), (page, b), (empty, c), (dropped, d), (refused, e)) = tokio::join!(
                trial(step, BUSY),
                trial(step, PAGE),
                trial(step, EMPTY),
                trial(step, DROPPED),
                trial(step, REFUSED),
            );
            assert!(matches!(&busy, AnisetteError::AppleFailed(why) if why == "HTTP 503"));
            for unread in [page, empty] {
                assert!(matches!(&unread, AnisetteError::AppleFailed(why) if why == "not readable"));
            }
            // Once more, and never without the serial
            assert_eq!([a, b, c], [[true, true], [true, true], [true, true]], "{step}");
            assert!(matches!(&dropped, AnisetteError::ReqwestError(e) if e.url().is_some()));
            // A dropped message to Apple is sent three times in all, the address book once
            assert_eq!(d, vec![true; if step == 0 { 1 } else { 3 }], "{step}");
            assert!(matches!(&refused, AnisetteError::AppleRefused(-36607, no) if no == "No."));
            assert_eq!(e, [true, false], "{step}");
        }
    }

    #[tokio::test]
    async fn at_the_anisette_server() {
        assert!(
            option_env!("SIDELIGHT_TEST_SWITCHES").is_some(),
            "build the tests with SIDELIGHT_TEST_SWITCHES=1"
        );
        let works = set_up(apple(None).await.0, server(WORKS).await);
        works.await.unwrap();
        let trial = async |says| {
            let (lookup, asked) = apple(None).await;
            let failed = set_up(lookup, server(says).await).await.unwrap_err();
            let serials: Vec<_> = asked.lock().unwrap().iter().map(|a| a.1).collect();
            assert_eq!(serials, [true; 3], "three tries, each with the serial");
            failed
        };
        // No socket at all: a gateway's 503 in its place
        let page = async {
            let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", gateway.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = gateway.accept().await {
                    let _ = stream.read(&mut [0; 4096]).await;
                    let _ = stream.write_all(BUSY.as_bytes()).await;
                }
            });
            set_up(apple(None).await.0, url).await.unwrap_err()
        };
        let (hung_up, nonsense, quiet, page) = tokio::join!(
            trial(&[None]),
            trial(&[Some("<html>")]),
            trial(&[]),
            page
        );
        assert!(servers_fault(&hung_up), "{hung_up}");
        assert!(matches!(nonsense, AnisetteError::SerdeError(_)));
        assert!(matches!(quiet, AnisetteError::ServerFailed(why) if why == WENT_QUIET));
        use tokio_tungstenite::tungstenite::Error::Http;
        assert!(
            matches!(&page, AnisetteError::WsError(Http(answer)) if answer.status() == 503),
            "{page}"
        );
    }
}

pub struct RemoteAnisetteProviderV3 {
    client_url: String,
    client: Option<AnisetteClient>,
    pub state: Option<AnisetteState>,
    configuration_path: PathBuf,
    serial: String,
    identity: Option<(String, String)>,
    /// Whether a new identity's set-up sends `SET_UP_SERIAL`
    pub set_up_serial: bool,
}

impl RemoteAnisetteProviderV3 {
    pub fn new(
        url: String,
        configuration_path: PathBuf,
        serial: String,
        identity: Option<(String, String)>,
    ) -> RemoteAnisetteProviderV3 {
        RemoteAnisetteProviderV3 {
            client_url: url,
            client: None,
            state: None,
            configuration_path,
            serial,
            identity,
            set_up_serial: true,
        }
    }
}

#[async_trait]
impl AnisetteHeadersProvider for RemoteAnisetteProviderV3 {
    async fn get_anisette_headers(
        &mut self,
        skip_provisioning: bool,
    ) -> Result<HashMap<String, String>, AnisetteError> {
        // Read before the server is asked, so it's the state the caller found there
        let config_path = self.configuration_path.join("state.plist");
        if self.state.is_none() {
            self.state = saved_state(&config_path)?;
        }
        // Nothing to ask a server for
        if skip_provisioning
            && !self
                .state
                .as_ref()
                .is_some_and(AnisetteState::is_provisioned)
        {
            return Err(AnisetteError::AnisetteNotProvisioned);
        }
        if self.client.is_none() {
            self.client =
                Some(AnisetteClient::new(self.client_url.clone(), self.identity.clone()).await?);
        }
        let client = self.client.as_ref().unwrap();

        fs::create_dir_all(&self.configuration_path)?;
        // Another program may have made one meanwhile
        if self.state.is_none() {
            self.state = saved_state(&config_path)?;
        }
        let state = self.state.get_or_insert_with(AnisetteState::new);
        if !state.is_provisioned() && !skip_provisioning {
            client.provision(state, self.set_up_serial).await?;
            save_state(&config_path, state)?;
        }
        let data = match client.get_headers(&state).await {
            Ok(data) => data,
            Err(err) => {
                if matches!(err, AnisetteError::AnisetteNotProvisioned) && !skip_provisioning {
                    state.adi_pb = None;
                    client.provision(state, self.set_up_serial).await?;
                    save_same_identity(&config_path, state)?;
                    client.get_headers(&state).await?
                } else {
                    return Err(err);
                }
            }
        };
        Ok(data.get_headers(self.serial.clone()))
    }
}

#[cfg(test)]
mod tests {
    use crate::anisette_headers_provider::AnisetteHeadersProvider;
    use crate::remote_anisette_v3::RemoteAnisetteProviderV3;
    use crate::{AnisetteError, DEFAULT_ANISETTE_URL_V3};
    use log::info;

    /// Its age says whether the saved accounts sign in with it.
    #[test]
    fn an_identity_set_up_again_keeps_its_age() {
        let file = std::env::temp_dir().join(format!("anisette-age-{}", std::process::id()));
        let state = super::AnisetteState {
            adi_pb: Some(vec![1]),
            ..Default::default()
        };
        super::save_state(&file, &state).unwrap();
        let made =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let opened = std::fs::File::options().write(true).open(&file);
        opened.unwrap().set_modified(made).unwrap();
        super::save_same_identity(&file, &state).unwrap();
        let now = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(now, made);
    }

    /// The file is replaced, not written over: a second name for the old one still finds it whole.
    #[test]
    fn a_state_is_saved_whole() {
        let dir = std::env::temp_dir().join(format!("anisette-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, old) = (dir.join("state.plist"), dir.join("old"));
        let made = || super::AnisetteState {
            adi_pb: Some(vec![1]), // as Apple gives it: only then is it saved
            ..Default::default()
        };
        let (first, second) = (made(), made());
        super::save_state(&file, &first).unwrap();
        std::fs::hard_link(&file, &old).unwrap();
        super::save_state(&file, &second).unwrap();
        for (path, state) in [(&old, first), (&file, second)] {
            let read: super::AnisetteState = plist::from_file(path).unwrap();
            assert_eq!(read.keychain_identifier, state.keychain_identifier);
        }
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            2,
            "a copy was left"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A new one made over an identity that couldn't be read just now ends the sign-ins made under it.
    #[tokio::test]
    async fn an_identity_that_cant_be_read_is_never_replaced() {
        let dir = std::env::temp_dir().join(format!("anisette-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state.plist")).unwrap(); // there, and not to be read
        let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", nobody.local_addr().unwrap());
        drop(nobody);
        let identity = Some(("info".to_string(), "agent".to_string()));
        let mut provider =
            RemoteAnisetteProviderV3::new(url, dir.clone(), "0".to_string(), identity);
        let headers = provider.get_anisette_headers(false).await;
        assert!(
            matches!(headers, Err(AnisetteError::IOError(_))),
            "{headers:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    #[ignore = "talks to the real anisette server and Apple: cargo test -p omnisette -- --ignored"]
    async fn fetch_anisette_remote_v3() -> Result<(), AnisetteError> {
        crate::tests::init_logger();

        let mut provider = RemoteAnisetteProviderV3::new(
            DEFAULT_ANISETTE_URL_V3.to_string(),
            "anisette_test".into(),
            "0".to_string(),
            None,
        );
        info!(
            "Remote headers: {:?}",
            (&mut provider as &mut dyn AnisetteHeadersProvider)
                .get_authentication_headers()
                .await?
        );
        Ok(())
    }
}
