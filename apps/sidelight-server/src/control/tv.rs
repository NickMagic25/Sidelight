//! The same helper must keep its discovery results and the TV handshake alive
//! across three HTTP requests. The browser receives only display names and
//! indices, never a pairing record or a way to choose an arbitrary endpoint.
use super::{Helper, INTERNAL, Result, SIGNED_OUT, failed, request, ticket, valid_ticket};
use crate::{
    Shared,
    auth::Caller,
    devices::{self, Device},
    enabled, invalid, problem,
};
use axum::{
    Json,
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::ErrorKind,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    process::Command,
    sync::{Mutex, Notify, OwnedSemaphorePermit, oneshot},
    time::{Instant, sleep_until, timeout, timeout_at},
};

const LIFETIME: Duration = Duration::from_secs(180);
const STEP: Duration = Duration::from_secs(44); // Allow one more second to stop the child.
const OCCUPIED: &str = "enrollment_invalid";
const EXPIRED: &str = "expired";
const INVALID: &str = "invalid_request";

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Ask {
    Discover {},
    Select {
        #[serde(skip_serializing)]
        setup_id: String,
        id: String,
    },
    Code {
        #[serde(skip_serializing)]
        setup_id: String,
        code: String,
    },
    Cancel {
        #[serde(skip_serializing)]
        setup_id: String,
    },
}

impl Ask {
    fn setup_id(&self) -> Option<&str> {
        match self {
            Self::Discover {} => None,
            Self::Select { setup_id, .. }
            | Self::Code { setup_id, .. }
            | Self::Cancel { setup_id } => Some(setup_id),
        }
    }

    fn valid(&self) -> bool {
        if self.setup_id().is_some_and(|id| !valid_ticket(id)) {
            return false;
        }
        match self {
            Self::Select { id, .. } => index(id),
            Self::Code { code, .. } => code.len() == 6 && code.bytes().all(|c| c.is_ascii_digit()),
            _ => true,
        }
    }
}

fn index(id: &str) -> bool {
    id.parse::<u8>()
        .is_ok_and(|n| n < 32 && id == n.to_string())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    id: String,
    name: String,
}

impl Choice {
    // Bonjour names come from other machines. Enforce the same bounded,
    // single-line labels as the TV helper at the HTTP boundary.
    fn valid(&self) -> bool {
        let name = self.name.trim();
        index(&self.id)
            && !name.is_empty()
            && name == self.name
            && name.chars().count() <= 128
            && !name.chars().any(|c| {
                c.is_control()
                    || matches!(c,
                '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
                '\u{2066}'..='\u{2069}' | '\u{feff}')
            })
            && !name.contains("://")
            && !name.contains('@')
            && name.parse::<IpAddr>().is_err()
            && name.parse::<SocketAddr>().is_err()
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
enum Answer {
    Choose { devices: Vec<Choice> },
    Code {},
    Ok {},
    Error { code: String },
}

fn safe_error(code: &str) -> &'static str {
    [
        "no_devices",
        "discovery_failed",
        "pairing_failed",
        INVALID,
        OCCUPIED,
        "busy",
        EXPIRED,
        "time_limit",
    ]
    .into_iter()
    .find(|s| *s == code)
    .unwrap_or(INTERNAL)
}

fn vacant(device: &Device) -> bool {
    device.dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        && device
            .dir
            .join("ipad.plist")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

// The helper verifies the device identity and uses no-clobber storage. A
// successful exit alone cannot establish that this slot now has a record.
fn saved(device: &Device) -> bool {
    let Ok(meta) = device.dir.join("ipad.plist").symlink_metadata() else {
        return false;
    };
    if !meta.is_file() || !(1..=16384).contains(&meta.len()) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o777 != 0o600 || meta.nlink() != 1 {
            return false;
        }
    }
    device.identity().is_some()
}

enum Stage {
    Discovery,
    Selection(HashSet<String>),
    Code,
    Done,
}

struct Live {
    helper: Helper,
    stage: Stage,
    // Dropping an in-flight request also drops the child, its permit and
    // this signal. The timer then has no reason to retain a session.
    _permit: OwnedSemaphorePermit,
    _lifetime: oneshot::Sender<()>,
}

impl Live {
    async fn exchange(&mut self, device: &Device, ask: &Ask, id: &str) -> Result<Value> {
        if !vacant(device) {
            return Err(OCCUPIED);
        }
        match (&self.stage, ask) {
            (Stage::Discovery, Ask::Discover {}) => {} // The helper speaks first.
            (Stage::Selection(ids), Ask::Select { id, .. }) if ids.contains(id) => {
                self.helper.send(ask).await?
            }
            (Stage::Code, Ask::Code { .. }) => self.helper.send(ask).await?,
            _ => return Err(INVALID),
        }
        let line = self.helper.line(32 << 10).await?;
        let answer: Answer = serde_json::from_slice(&line).map_err(|_| INTERNAL)?;
        match (&self.stage, answer) {
            (Stage::Discovery, Answer::Choose { devices }) => {
                if devices.is_empty() {
                    return Err("no_devices");
                }
                let mut ids = HashSet::new();
                if devices.len() > 32
                    || devices
                        .iter()
                        .any(|d| !d.valid() || !ids.insert(d.id.clone()))
                {
                    return Err(INTERNAL);
                }
                self.stage = Stage::Selection(ids);
                Ok(json!({"status":"choose","setupId":id,"devices":devices}))
            }
            (Stage::Selection(_), Answer::Code {}) => {
                self.stage = Stage::Code;
                Ok(json!({"status":"code","setupId":id}))
            }
            (Stage::Code, Answer::Ok {}) => {
                self.helper.finish().await?;
                if !saved(device) {
                    return Err(OCCUPIED);
                }
                self.stage = Stage::Done;
                Ok(json!({"status":"ok"}))
            }
            (_, Answer::Error { code }) => {
                self.helper.finish().await?;
                Err(safe_error(&code))
            }
            _ => Err(INTERNAL),
        }
    }

    async fn stop(mut self) {
        self.helper.child.stdin.take();
        if self.helper.child.id().is_some() {
            let _ = timeout(Duration::from_secs(1), self.helper.child.kill()).await;
        }
    }
}

struct Session {
    setup_id: String,
    device_id: String,
    dir: PathBuf,
    deadline: Instant,
    live: Mutex<Option<Live>>,
    cancel: Notify,
}

impl Session {
    fn start(
        s: &Shared,
        who: &Caller,
        device: &Device,
        mut cmd: Command,
        deadline: Instant,
    ) -> Result<Arc<Self>> {
        let permit = s.worker.clone().try_acquire_owned().map_err(|_| "busy")?;
        // The registry may have changed while the request body arrived.
        if !devices::resolve(s, who, &device.id)
            .is_ok_and(|current| current.platform == "tvos" && current.dir == device.dir)
        {
            return Err("device_not_found");
        }
        if !vacant(device) {
            return Err(OCCUPIED);
        }
        cmd.arg("web-tv")
            .arg(&device.dir)
            .env("SIDELIGHT_ALLOW_WEB_SETUP", "1")
            .env("SIDELIGHT_DEVICE_PLATFORM", "tvos");
        let helper = Helper::start(cmd).map_err(|_| INTERNAL)?;
        let (lifetime, ended) = oneshot::channel();
        let live = Live {
            helper,
            stage: Stage::Discovery,
            _permit: permit,
            _lifetime: lifetime,
        };
        let session = Arc::new(Self {
            setup_id: ticket(),
            device_id: device.id.clone(),
            dir: device.dir.clone(),
            deadline,
            live: Mutex::new(Some(live)),
            cancel: Notify::new(),
        });
        // One timer for the entire conversation. It owns the session while
        // waiting for input, even if the initiating tab has disappeared.
        let active = session.clone();
        let mut stop = s.stop.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _=ended => return,
                _=sleep_until(deadline) => {},
                _=stop.wait_for(|stopping| *stopping) => {},
            }
            active.close().await;
        });
        Ok(session)
    }

    async fn close(&self) {
        // Wake a blocked read first so cancellation doesn't queue behind a
        // hung network operation for the full step timeout.
        self.cancel.notify_one();
        if let Some(live) = self.live.lock().await.take() {
            live.stop().await;
        }
    }

    async fn turn(&self, device: &Device, ask: Ask, until: Instant) -> Result<Value> {
        let mut guard = self.live.try_lock().map_err(|_| "busy")?;
        let mut live = guard.take().ok_or(EXPIRED)?;
        let result = tokio::select! {
            biased;
            _=self.cancel.notified()=>Err(EXPIRED),
            _=sleep_until(self.deadline)=>Err(EXPIRED),
            r=timeout_at(until,live.exchange(device,&ask,&self.setup_id))=>r.unwrap_or(Err("time_limit")),
        };
        if result.is_ok() && !matches!(live.stage, Stage::Done) {
            *guard = Some(live);
        } else {
            live.stop().await;
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Pairing {
    active: Mutex<Weak<Session>>,
}

impl Pairing {
    pub(super) async fn shutdown(&self) {
        if let Some(session) = self.active.lock().await.upgrade() {
            session.close().await;
        }
    }

    async fn run(
        &self,
        s: &Shared,
        who: &Caller,
        device: &Device,
        ask: Ask,
        command: impl FnOnce() -> Command,
        until: Instant,
    ) -> Result<Value> {
        let mut active = self.active.lock().await;
        // Nothing below waits before it starts, stops or answers the helper.
        if !who.current(s) {
            return Err(SIGNED_OUT);
        }
        let session = if let Some(id) = ask.setup_id() {
            let session = active.upgrade().ok_or(EXPIRED)?;
            if device.id != session.device_id
                || device.dir != session.dir
                || !bool::from(id.as_bytes().ct_eq(session.setup_id.as_bytes()))
            {
                return Err(EXPIRED);
            }
            if matches!(ask, Ask::Cancel { .. }) {
                if Instant::now() >= session.deadline
                    || session.live.try_lock().is_ok_and(|live| live.is_none())
                {
                    return Err(EXPIRED);
                }
                session.close().await;
                return Ok(json!({"status":"ok"}));
            }
            session
        } else {
            let session = Session::start(s, who, device, command(), Instant::now() + LIFETIME)?;
            *active = Arc::downgrade(&session);
            session
        };
        drop(active);
        session.turn(device, ask, until).await
    }
}

pub(super) async fn handle(
    State(s): State<Shared>,
    who: Caller,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let until = Instant::now() + STEP;
    if !enabled("SIDELIGHT_ALLOW_WEB_SETUP") {
        return problem(403, "setup_disabled", "Enable web setup on the server.");
    }
    let Ok(device) = devices::resolve(&s, &who, &id) else {
        return problem(404, "device_not_found", "Choose an Apple TV.");
    };
    if device.platform != "tvos" {
        return invalid();
    }
    let Some(ask) = request::<Ask>(req).await.filter(Ask::valid) else {
        return invalid();
    };
    match s
        .control
        .tv
        .run(&s, &who, &device, ask, crate::helper, until)
        .await
    {
        Ok(answer) => Json(answer).into_response(),
        Err(code) => failed(code),
    }
}

#[cfg(all(test, unix))]
mod tests;
