//! One Apple conversation per server. Only the helper holds Apple's sign-in
//! state. Browser challenge IDs are single use and never sent to the helper.
use super::{Helper, INTERNAL, Result, failed, invalid, request, ticket, valid_ticket};
use crate::{Shared, devices};
use axum::Json;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, sleep_until, timeout_at};

const EXCHANGE: Duration = Duration::from_secs(180);
const FLOW_LIMIT: Duration = Duration::from_secs(15 * 60);
const MAX_REPLY: u64 = 1 << 20;

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Ask {
    Accounts {},
    Login {
        email: String,
        password: String,
    },
    /// A sign-in the desktop app already has. The helper checks the rest.
    Import {
        email: String,
        first_name: String,
        adsid: String,
        token: String,
        team_id: String,
        server: String,
        client_info: String,
        user_agent: String,
        anisette: String,
    },
    Code {
        #[serde(skip_serializing)]
        challenge_id: String,
        code: String,
    },
    Sms {
        #[serde(skip_serializing)]
        challenge_id: String,
        phone_id: String,
    },
    Cancel {
        #[serde(skip_serializing)]
        challenge_id: String,
    },
    Select {
        account_id: String,
    },
    Logout {
        account_id: String,
    },
    Teams {
        account_id: String,
    },
    Team {
        account_id: String,
        team_id: String,
    },
    Certificates {
        account_id: String,
    },
    Revoke {
        account_id: String,
        certificate_id: String,
        confirm: bool,
    },
    AppIds {
        account_id: String,
    },
    Inventory {
        #[serde(default, skip_serializing)]
        device_id: String,
    },
}

impl Ask {
    fn challenge(&self) -> Option<&str> {
        match self {
            Self::Code { challenge_id, .. }
            | Self::Sms { challenge_id, .. }
            | Self::Cancel { challenge_id } => Some(challenge_id),
            _ => None,
        }
    }

    fn valid(&self) -> bool {
        let nonempty = |text: &str, limit| !text.trim().is_empty() && text.len() <= limit;
        if self.challenge().is_some_and(|id| !valid_ticket(id)) {
            return false;
        }
        match self {
            Self::Accounts {} | Self::Cancel { .. } => true,
            Self::Login { email, password } => {
                nonempty(email, 320) && !password.is_empty() && password.len() <= 4096
            }
            Self::Import {
                email,
                token,
                anisette,
                ..
            } => nonempty(email, 320) && nonempty(token, 4096) && nonempty(anisette, 8192),
            Self::Code { code, .. } => nonempty(code, 32),
            Self::Sms { phone_id, .. } => nonempty(phone_id, 64),
            Self::Team {
                account_id,
                team_id,
            } => nonempty(account_id, 320) && devices::valid_team(team_id),
            Self::Revoke {
                account_id,
                certificate_id,
                confirm,
            } => {
                *confirm
                    && nonempty(account_id, 320)
                    && nonempty(certificate_id, 256)
                    && certificate_id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
            }
            Self::Select { account_id }
            | Self::Logout { account_id }
            | Self::Teams { account_id }
            | Self::Certificates { account_id }
            | Self::AppIds { account_id } => nonempty(account_id, 320),
            Self::Inventory { device_id } => device_id.len() <= 256,
        }
    }
}

fn safe_code(code: &str) -> bool {
    matches!(
        code,
        "code_refused"
            | "code_empty"
            | "code_asked_again"
            | "new_identity"
            | "codes_limited"
            | "codes_paused"
            | "sms_failed"
            | "sms_number_refused"
            | "push_failed"
            | "code_unchecked"
            | "try_again"
            | "apple_unavailable"
            | "anisette_unavailable"
            | "credentials_refused"
            | "account_locked"
            | "account_unknown"
            | "extra_step_required"
            | "sign_in_expired"
            | "sign_in_required"
            | "computer_refused"
            | "not_reset"
            | "version_refused"
            | "apple_refused"
            | "developer_refused"
            | "account_not_found"
            | "team_unavailable"
            | "team_pinned"
            | "accounts_damaged"
            | "save_failed"
            | "no_space"
            | "not_configured"
            | "invalid_request"
            | "cancelled"
            | "internal_error"
            | "time_limit"
            | "busy"
            | "enrollment_invalid"
            | "device_identity_mismatch"
            | "pairing_refused"
            | "device_unreachable"
            | "route_unconfirmed"
            | "interrupted"
            | "certificate_not_found"
            | "revoke_unconfirmed"
            | "account_exists"
            | "identity_in_use"
            | "sign_in_unsupported"
    )
}

// Treat the helper as a narrow protocol. Only the fields of the requested
// result, including its nested rows, may cross back into a browser.
fn shape(v: &Value, strings: &[&str], flags: &[&str], extra: &[&str]) -> bool {
    v.as_object().is_some_and(|m| {
        m.keys().all(|k| {
            strings.contains(&k.as_str())
                || flags.contains(&k.as_str())
                || extra.contains(&k.as_str())
        })
    }) && strings.iter().all(|k| v[*k].is_string())
        && flags.iter().all(|k| v[*k].is_boolean())
}

fn valid_reply(ask: &Ask, v: &Value) -> bool {
    let fields = |extra: &[&str]| shape(v, &["status"], &[], extra);
    let rows = |key: &str, strings: &[&str], flags: &[&str]| {
        fields(&[key])
            && v[key]
                .as_array()
                .is_some_and(|rows| rows.iter().all(|row| shape(row, strings, flags, &[])))
    };
    let code = || v["code"].as_str().is_some_and(safe_code);
    match v["status"].as_str() {
        Some("error") => fields(&["code"]) && code(),
        Some("challenge") => {
            matches!(ask, Ask::Login { .. } | Ask::Code { .. } | Ask::Sms { .. })
                && fields(&["phones", "method", "code"])
                && (v.get("code").is_none() || code())
                && matches!(v["method"].as_str(), Some("device" | "sms"))
                && v["phones"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .all(|row| shape(row, &["id", "ending"], &[], &[]))
                })
        }
        Some("ok") => match ask {
            Ask::Teams { .. } => rows("teams", &["id", "name"], &["selected"]),
            Ask::Certificates { .. } => rows(
                "certificates",
                &["id", "name", "machine", "expiresAt"],
                &["server"],
            ),
            Ask::Revoke { .. } => fields(&[]),
            Ask::AppIds { .. } => rows("appIds", &["id", "name", "bundleId"], &[]),
            Ask::Inventory { .. } => {
                fields(&["apps", "profiles", "model", "system", "developerMode"])
                    && v.get("model").is_none_or(Value::is_string)
                    && v.get("system").is_none_or(Value::is_string)
                    && v.get("developerMode").is_none_or(Value::is_boolean)
                    && v["apps"].as_array().is_some_and(|rows| {
                        rows.iter().all(|row| {
                            shape(
                                row,
                                &["bundleId", "name", "version", "build", "teamId"],
                                &["server"],
                                &["expiresAt"],
                            ) && row.get("expiresAt").is_none_or(Value::is_string)
                        })
                    })
                    && v["profiles"].as_array().is_some_and(|rows| {
                        rows.iter().all(|row| {
                            shape(
                                row,
                                &["name", "bundleId", "teamId", "expiresAt"],
                                &["old"],
                                &[],
                            )
                        })
                    })
            }
            _ => rows(
                "accounts",
                &["id", "email", "teamId"],
                &["selected", "expired"],
            ),
        },
        _ => false,
    }
}

struct Pending {
    id: String,
    expires: Instant,
    deadline: Instant,
    helper: Helper,
    permit: OwnedSemaphorePermit,
}

#[derive(Default)]
pub(super) struct Accounts {
    pending: Arc<Mutex<Option<Pending>>>,
}

async fn discard(slot: &mut Option<Pending>) {
    if let Some(mut old) = slot.take() {
        let _ = old.helper.child.kill().await;
    }
}

async fn exchange(helper: &mut Helper, ask: &Ask) -> Result<Value> {
    if !matches!(ask, Ask::Inventory { .. }) {
        helper.send(ask).await?;
    }
    let line = helper.line(MAX_REPLY).await?;
    let reply: Value = serde_json::from_slice(&line).map_err(|_| INTERNAL)?;
    if !valid_reply(ask, &reply) {
        return Err(INTERNAL);
    }
    if reply["status"] != "challenge" {
        helper.finish().await?;
    }
    Ok(reply)
}

impl Accounts {
    pub(super) async fn shutdown(&self) {
        discard(&mut *self.pending.lock().await).await;
    }

    async fn run(
        &self,
        worker: &Arc<Semaphore>,
        mut ask: Ask,
        command: impl FnOnce(&Ask) -> Result<Command>,
    ) -> Result<Value> {
        let mut slot = self.pending.try_lock().map_err(|_| "busy")?;
        if slot.as_ref().is_some_and(|p| Instant::now() >= p.expires) {
            discard(&mut slot).await;
        }
        if let Some(id) = ask.challenge() {
            if slot.as_ref().is_none_or(|p| p.id != id) {
                return Err("challenge_expired");
            }
            if matches!(ask, Ask::Cancel { .. }) {
                discard(&mut slot).await;
                ask = Ask::Accounts {};
            }
        } else if matches!(ask, Ask::Login { .. }) {
            // A lost challenge response must not lock the owner out of a fresh attempt.
            discard(&mut slot).await;
        }

        let (mut helper, permit, deadline) = if ask.challenge().is_some() {
            let p = slot.take().ok_or("challenge_expired")?;
            (p.helper, Some(p.permit), p.deadline)
        } else {
            // A list reads only the saved file. It can run under the permit
            // held by an idle challenge, never alongside a device operation.
            let permit = if slot.is_some() && matches!(ask, Ask::Accounts {}) {
                None
            } else {
                Some(worker.clone().try_acquire_owned().map_err(|_| "busy")?)
            };
            (
                Helper::start(command(&ask)?)?,
                permit,
                Instant::now() + FLOW_LIMIT,
            )
        };
        let limit = deadline.min(Instant::now() + EXCHANGE);
        let mut reply = match timeout_at(limit, exchange(&mut helper, &ask)).await {
            Ok(Ok(reply)) => reply,
            failed => {
                let _ = helper.child.kill().await;
                // An unparseable result or timeout after dispatch cannot tell
                // us whether Apple already acted on an irreversible request.
                if matches!(ask, Ask::Revoke { .. }) {
                    return Err("revoke_unconfirmed");
                }
                // Or whether the sign-in was saved.
                if matches!(ask, Ask::Import { .. }) {
                    return Err("import_unconfirmed");
                }
                return Err(if failed.is_err() {
                    "time_limit"
                } else {
                    INTERNAL
                });
            }
        };
        if reply["status"] == "challenge" {
            let id = ticket();
            let expires = deadline.min(Instant::now() + EXCHANGE);
            reply["challengeId"] = Value::String(id.clone());
            *slot = Some(Pending {
                id,
                expires,
                deadline,
                helper,
                permit: permit.ok_or(INTERNAL)?,
            });
            // Drop the permit even if the tab disappears and no other
            // account request ever arrives. Older timers cannot cancel a retry.
            let weak = Arc::downgrade(&self.pending);
            tokio::spawn(async move {
                sleep_until(expires).await;
                if let Some(pending) = weak.upgrade() {
                    let mut slot = pending.lock().await;
                    if slot.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
                        discard(&mut slot).await;
                    }
                }
            });
        }
        Ok(reply)
    }
}

fn command(s: &Shared, ask: &Ask) -> Result<Command> {
    let mut cmd = crate::helper();
    if let Ask::Inventory { device_id } = ask {
        let device = devices::resolve(s, device_id).map_err(|_| "device_not_found")?;
        cmd.arg("inventory")
            .arg(device.dir)
            .env("SIDELIGHT_DEVICE_ADDRESS", device.address)
            .env("SIDELIGHT_DEVICE_PLATFORM", device.platform);
    } else {
        cmd.arg("control");
    }
    Ok(cmd)
}

/// The helper tries a copied sign-in in a folder of its own, and removes it. Killed halfway, by the time limit or because
/// the desktop app hung up, it can't: dropped after the helper, this does.
struct Trial(PathBuf);

impl Trial {
    fn sweep(folder: &Path) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(".sign-in-")
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        Self::sweep(&self.0);
    }
}

/// Any left when the whole server was stopped.
pub fn clear_trials(state: &Path) {
    Trial::sweep(&state.join("config/Sidelight"));
}

pub(super) async fn handle(State(s): State<Shared>, req: Request) -> Response {
    let Some(ask) = request::<Ask>(req).await.filter(Ask::valid) else {
        return invalid();
    };
    // Set only once this request has the worker, so one refused as busy leaves another's folder alone.
    let mut _trial = None;
    let response = s
        .control
        .accounts
        .run(&s.worker, ask, |ask| {
            if matches!(ask, Ask::Import { .. }) {
                _trial = Some(Trial(s.state.join("config/Sidelight")));
            }
            command(&s, ask)
        })
        .await;
    match response {
        Ok(answer) => Json(answer).into_response(),
        Err(code) => failed(code),
    }
}

#[cfg(all(test, unix))]
mod tests;
