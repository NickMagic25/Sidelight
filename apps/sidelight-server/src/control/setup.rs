//! Steps continue while the owner switches to the desktop or Tailscale.
//! The initiating tab's random setup ID is also bound to its selected device.
use super::{Helper, INTERNAL, Result, SIGNED_OUT, failed, invalid, request, ticket, valid_ticket};
use crate::{
    Shared,
    auth::Caller,
    devices::{self, Device},
    enabled,
};
use axum::Json;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{Mutex, MutexGuard, OwnedSemaphorePermit, oneshot};
use tokio::time::timeout;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ask {
    action: String,
    #[serde(default, skip_serializing)]
    device_id: String,
    #[serde(default, skip_serializing)]
    setup_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    host: String,
}

impl Ask {
    fn valid(&self) -> bool {
        if self.device_id.len() > 256 {
            return false;
        }
        let no_host = self.host.is_empty();
        let no_address = self.address.is_empty();
        let new = self.setup_id.is_empty();
        match self.action.as_str() {
            "status" => no_host && no_address && (new || valid_ticket(&self.setup_id)),
            "cancel" => no_host && no_address && valid_ticket(&self.setup_id),
            "receive" => {
                new && no_address
                    && self.host.len() <= 128
                    && self
                        .host
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                    && self
                        .host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            }
            "link" => new && no_host && no_address,
            "probe" => new && no_host && tailnet_address(&self.address),
            _ => false,
        }
    }
}

fn tailnet_address(address: &str) -> bool {
    address.parse().is_ok_and(crate::network::device_address)
}

fn safe_link(link: &str) -> bool {
    link.len() <= 2048
        && link.starts_with("https://login.tailscale.com/")
        && !link.chars().any(char::is_control)
        && url::Url::parse(link).is_ok_and(|u| u.host_str() == Some("login.tailscale.com"))
}

fn safe_code(code: &str) -> bool {
    matches!(
        code,
        "not_allowed"
            | "invalid_request"
            | "busy"
            | "time_limit"
            | "cancelled"
            | "internal_error"
            | "already_enrolled"
            | "code_mismatch"
            | "trust_refused"
            | "pairing_failed"
            | "not_enrolled"
            | "not_linked"
            | "owner_mismatch"
            | "server_changed"
            | "approval_required"
            | "sign_in_required"
            | "tailscale_unavailable"
            | "device_not_found"
            | "device_offline"
            | "device_unreachable"
            | "device_identity_mismatch"
            | "pairing_refused"
            | "service_unavailable"
            | "route_unconfirmed"
            | "save_failed"
            | "not_configured"
            | "address_pinned"
            | "setup_expired"
    )
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum Event {
    Pair {
        pairing_code: String,
    },
    Link {
        login_url: String,
    },
    Done {
        outcome: String,
        code: Option<String>,
    },
}

struct Attempt {
    id: String,
    step: String,
    outcome: &'static str,
    code: Option<String>,
    pairing_code: Option<String>,
    login_url: Option<String>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Attempt {
    fn new(step: &str) -> (Self, oneshot::Receiver<()>) {
        let (send, recv) = oneshot::channel();
        (
            Self {
                id: ticket(),
                step: step.into(),
                outcome: "working",
                code: None,
                pairing_code: None,
                login_url: None,
                cancel: Some(send),
            },
            recv,
        )
    }

    fn describe(&self, id: &str, status: &mut Value) -> Result<()> {
        if self.outcome == "working" {
            status["step"] = json!(self.step);
        }
        if id.is_empty() {
            return Ok(());
        }
        if id != self.id {
            return Err("setup_expired");
        }
        status["setupId"] = json!(id);
        status["outcome"] = json!(self.outcome);
        for (name, value) in [
            ("code", &self.code),
            ("pairingCode", &self.pairing_code),
            ("loginUrl", &self.login_url),
        ] {
            if let Some(value) = value {
                status[name] = json!(value);
            }
        }
        Ok(())
    }

    fn complete(&mut self, result: Result<Option<String>>) {
        self.pairing_code = None;
        self.login_url = None;
        self.cancel = None;
        self.outcome = match result {
            Ok(None) => "succeeded",
            Err("cancelled") => "cancelled",
            Ok(Some(code)) => {
                self.code = Some(code);
                "failed"
            }
            Err(code) => {
                self.code = Some(code.into());
                "failed"
            }
        };
    }
}

#[derive(Default)]
pub(super) struct Setup {
    sessions: Mutex<Sessions>,
}

#[derive(Default)]
pub(super) struct Sessions {
    // Keep a separate result per enrollment directory. Selecting a second
    // device must never reveal the first one's pairing code or sign-in URL.
    attempts: HashMap<PathBuf, Arc<Mutex<Attempt>>>,
    // The worker permit allows only one live step across all devices.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Setup {
    // Removal holds the worker permit, so only a finished attempt can remain.
    pub(super) async fn forget(&self, dir: &std::path::Path) {
        self.sessions.lock().await.attempts.remove(dir);
    }

    // The enrollment socket is shared. While a step on the web page receives,
    // it belongs to that step's device. The helper listens before it sends the
    // pairing code, so until then something else could be listening, which only
    // an admin may reach. So is a receiver started in a terminal. No other step
    // can start until the guard is dropped.
    #[cfg(unix)]
    pub(super) async fn receiver_of(
        &self,
        s: &Shared,
        who: &Caller,
    ) -> Option<MutexGuard<'_, Sessions>> {
        let sessions = self.sessions.lock().await;
        let mut allowed = who.admin();
        for (dir, attempt) in &sessions.attempts {
            let attempt = attempt.lock().await;
            if attempt.step == "receive" && attempt.outcome == "working" {
                let theirs = devices::usable(s, who).ok()?.iter().any(|d| d.dir == *dir);
                allowed = theirs && (who.admin() || attempt.pairing_code.is_some());
            }
        }
        allowed.then_some(sessions)
    }

    pub(super) async fn shutdown(&self) {
        let mut sessions = self.sessions.lock().await;
        for attempt in sessions.attempts.values() {
            if let Some(cancel) = attempt.lock().await.cancel.take() {
                let _ = cancel.send(());
            }
        }
        if let Some(task) = sessions.task.take() {
            let _ = task.await;
        }
    }
}

fn has(dir: &Path, name: &str) -> bool {
    dir.join(name)
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() != 0)
}

fn status(device: &Device) -> Value {
    json!({
        "status":"ok", "step":"idle", "enabled":enabled("SIDELIGHT_ALLOW_WEB_SETUP"),
        "enrolled":has(&device.dir, "ipad.plist"),
        // "linked" means that no sign-in step is outstanding. Only a
        // successful probe can establish a working route to this device.
        "network":if device.external { "external" } else { "embedded" },
        "linked":device.external || has(&device.dir, "approved-server.json"),
        "address":device.address,
        "deviceWrites":enabled("SIDELIGHT_ALLOW_DEVICE_WRITES"),
        "newCertificate":enabled("SIDELIGHT_ALLOW_NEW_CERTIFICATE")
    })
}

pub(super) async fn handle(State(s): State<Shared>, who: Caller, req: Request) -> Response {
    let Some(ask) = request::<Ask>(req).await.filter(Ask::valid) else {
        return invalid();
    };
    match begin(&s, &who, ask).await {
        Ok(out) => Json(out).into_response(),
        Err(code) => failed(code),
    }
}

async fn begin(s: &Shared, who: &Caller, ask: Ask) -> Result<Value> {
    let mut sessions = s.control.setup.sessions.lock().await;
    let resolve = || devices::resolve(s, who, &ask.device_id).map_err(|_| "device_not_found");
    if matches!(ask.action.as_str(), "status" | "cancel") {
        let device = resolve()?;
        if let Some(current) = sessions.attempts.get(&device.dir) {
            let mut current = current.lock().await;
            if ask.action == "cancel" && !who.current(s) {
                return Err(SIGNED_OUT);
            }
            let mut out = status(&resolve()?);
            current.describe(&ask.setup_id, &mut out)?;
            if ask.action == "cancel"
                && let Some(stop) = current.cancel.take()
            {
                let _ = stop.send(());
            }
            return Ok(out);
        } else if !ask.setup_id.is_empty() {
            return Err("setup_expired");
        }
        return Ok(status(&device));
    }
    if !enabled("SIDELIGHT_ALLOW_WEB_SETUP") {
        return Err("not_configured");
    }
    // First, as a missing device must not be a way to ask what others do.
    resolve()?;
    let permit = s.worker.clone().try_acquire_owned().map_err(|_| "busy")?;
    let device = resolve()?;
    if !who.current(s) {
        return Err(SIGNED_OUT);
    }
    if ask.action == "probe" && !s.routes_device(&ask.address) {
        return Err("device_not_found");
    }
    let mut command = crate::helper();
    command.env("SIDELIGHT_ENROLL_SOCKET_PATH", s.state.join("enroll.sock"));
    sessions.start(device, ask, command, permit, who.still(s))
}

impl Sessions {
    fn start(
        &mut self,
        device: Device,
        ask: Ask,
        mut command: Command,
        permit: OwnedSemaphorePermit,
        still: impl Fn() -> bool + Send + 'static,
    ) -> Result<Value> {
        let mut out = status(&device);
        let receiving = ask.action == "receive";
        if (out["enrolled"] == receiving)
            || (receiving && device.platform.eq_ignore_ascii_case("tvos"))
            || (device.external && ask.action == "link")
            || (ask.action == "probe" && out["linked"] != true)
        {
            return Err("not_configured");
        }
        if ask.action == "probe" && device.address_pinned && ask.address != device.address {
            return Err("address_pinned");
        }
        let (attempt, cancel) = Attempt::new(&ask.action);
        attempt.describe(&attempt.id, &mut out)?;
        let step = Arc::new(Mutex::new(attempt));
        command
            .arg("setup")
            .arg(&device.dir)
            .env("SIDELIGHT_DEVICE_PLATFORM", &device.platform);
        let helper = Helper::start(command).map_err(|_| INTERNAL)?;
        self.attempts.insert(device.dir.clone(), step.clone());
        self.task = Some(tokio::spawn(async move {
            let mut result = run(helper, &ask, &step, cancel).await;
            let mut attempt = step.lock().await;
            if matches!(result, Ok(None)) && ask.action == "probe" && !device.address_pinned {
                if !still() {
                    result = Err("cancelled");
                } else if devices::set_address(&device, &ask.address).is_err() {
                    result = Err("save_failed");
                }
            }
            attempt.complete(result);
            drop(permit);
        }));
        Ok(out)
    }
}

async fn run(
    mut helper: Helper,
    ask: &Ask,
    step: &Mutex<Attempt>,
    cancel: oneshot::Receiver<()>,
) -> Result<Option<String>> {
    let result = tokio::select! {
        biased;
        _ = cancel => Err("cancelled"),
        res = timeout(Duration::from_secs(210), events(&mut helper, ask, step)) => res.unwrap_or(Err("time_limit")),
    };
    if result.is_err() {
        helper.terminate().await;
    }
    result
}

async fn events(helper: &mut Helper, ask: &Ask, step: &Mutex<Attempt>) -> Result<Option<String>> {
    helper.send(ask).await?;
    helper.child.stdin.take();
    loop {
        let line = helper.line(4096).await?;
        let event: Event = serde_json::from_slice(&line).map_err(|_| INTERNAL)?;
        match event {
            Event::Pair { pairing_code }
                if ask.action == "receive"
                    && pairing_code.len() == 8
                    && pairing_code.bytes().all(|c| c.is_ascii_digit()) =>
            {
                step.lock().await.pairing_code = Some(pairing_code);
            }
            Event::Link { login_url } if ask.action == "link" && safe_link(&login_url) => {
                step.lock().await.login_url = Some(login_url);
            }
            Event::Done { outcome, code } => {
                helper.finish().await?;
                return match (outcome.as_str(), code) {
                    ("succeeded", None) => Ok(None),
                    ("failed", Some(code)) if safe_code(&code) => Ok(Some(code)),
                    _ => Err(INTERNAL),
                };
            }
            _ => return Err(INTERNAL),
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
