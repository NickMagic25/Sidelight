//! The authenticated control routes. Credentials travel only over the child's
//! standard streams. Neither a raw helper response nor a parse error is logged.
mod accounts;
mod enrollment;
mod setup;
mod tv;

use crate::{Shared, invalid, random_id as ticket, valid_id as valid_ticket};
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::process::Stdio;
#[cfg(unix)]
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
#[cfg(unix)]
use tokio::sync::Semaphore;
use tokio::time::timeout;

pub struct Control {
    accounts: accounts::Accounts,
    setup: setup::Setup,
    tv: tv::Pairing,
    #[cfg(unix)]
    relays: Arc<Semaphore>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            accounts: Default::default(),
            setup: Default::default(),
            tv: Default::default(),
            #[cfg(unix)]
            relays: Arc::new(Semaphore::new(3)),
        }
    }
}

impl Control {
    pub async fn forget_setup(&self, dir: &std::path::Path) {
        self.setup.forget(dir).await;
    }

    pub async fn shutdown(&self) {
        self.tv.shutdown().await;
        self.accounts.shutdown().await;
        self.setup.shutdown().await;
    }
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/accounts", post(accounts::handle))
        .route("/api/v1/setup", post(setup::handle))
        .route("/api/v1/enrollment", post(enrollment::handle))
        .route("/api/v1/devices/{id}/tv-setup", post(tv::handle))
}

type Result<T> = std::result::Result<T, &'static str>;
const MAX_REQUEST: usize = 16 << 10;
const INTERNAL: &str = "internal_error";

const SIGNED_OUT: &str = "unauthorized";

fn failed(code: &str) -> Response {
    if code == SIGNED_OUT {
        return crate::auth::signed_out();
    }
    Json(json!({"status":"error","code":code})).into_response()
}

async fn request<T: DeserializeOwned>(req: Request) -> Option<T> {
    let mut values = req.headers().get_all(CONTENT_TYPE).iter();
    let media = values.next()?.to_str().ok()?.split(';').next()?.trim();
    if !media.eq_ignore_ascii_case("application/json")
        || values.next().is_some()
        || req.uri().query().is_some()
    {
        return None;
    }
    let data = timeout(
        Duration::from_secs(15),
        to_bytes(req.into_body(), MAX_REQUEST),
    )
    .await
    .ok()?
    .ok()?;
    serde_json::from_slice(&data).ok()
}

struct Helper {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Helper {
    fn start(mut cmd: Command) -> Result<Self> {
        let mut child = cmd
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "worker_unavailable")?;
        let out = BufReader::new(child.stdout.take().ok_or(INTERNAL)?);
        Ok(Self { child, out })
    }

    async fn send(&mut self, value: &impl Serialize) -> Result<()> {
        let mut data = serde_json::to_vec(value).map_err(|_| INTERNAL)?;
        if data.len() >= MAX_REQUEST {
            return Err("invalid_request");
        }
        data.push(b'\n');
        self.child
            .stdin
            .as_mut()
            .ok_or(INTERNAL)?
            .write_all(&data)
            .await
            .map_err(|_| INTERNAL)
    }

    // Bound the allocation even if a faulty helper never emits a newline.
    async fn line(&mut self, limit: u64) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        (&mut self.out)
            .take(limit)
            .read_until(b'\n', &mut data)
            .await
            .map_err(|_| INTERNAL)?;
        if data.pop() != Some(b'\n') {
            return Err(INTERNAL);
        }
        Ok(data)
    }

    async fn finish(&mut self) -> Result<()> {
        self.child.stdin.take();
        if !self.out.fill_buf().await.map_err(|_| INTERNAL)?.is_empty()
            || !self.child.wait().await.map_err(|_| INTERNAL)?.success()
        {
            return Err(INTERNAL);
        }
        Ok(())
    }

    // Allow the setup helper to close its socket and stop Tailscale before killing it.
    async fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: this owned, unreaped child cannot have had its PID reused.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            if matches!(
                timeout(Duration::from_secs(5), self.child.wait()).await,
                Ok(Ok(_))
            ) {
                return;
            }
        }
        let _ = self.child.kill().await;
    }
}

#[cfg(all(test, unix))]
fn fixture(program: &'static str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.env_clear().arg("-ec").arg(program);
    cmd
}

#[cfg(test)]
#[tokio::test]
async fn authentication_precedes_request_validation_and_busy_responses() {
    use axum::body::Body;
    use tower::ServiceExt;

    let tmp = tempfile::tempdir().unwrap();
    let state = crate::test_state(tmp.path()).await;
    let app = crate::routes(state.clone(), "fixture".into());
    // Even a valid synthetic login cannot reach a helper during device work.
    let _permit = state.worker.try_acquire().unwrap();
    for (path, authenticated, origin, body, expected) in [
        ("accounts", false, None, json!({}), 401),
        ("setup", false, None, json!({}), 401),
        ("enrollment", false, None, json!({}), 401),
        (
            "accounts",
            true,
            Some("http://store.example"),
            json!({}),
            403,
        ),
        ("setup", true, Some("https://other.example"), json!({}), 403),
        (
            "accounts",
            true,
            None,
            json!({"action":"accounts","password":"private"}),
            400,
        ),
        (
            "setup",
            true,
            None,
            json!({"action":"probe","address":"127.0.0.1"}),
            400,
        ),
        (
            "accounts",
            true,
            None,
            json!({"action":"login","email":"fixture","password":"private"}),
            200,
        ),
        (
            "setup",
            true,
            Some("https://store.example"),
            json!({"action":"status"}),
            200,
        ),
    ] {
        let mut req = Request::builder()
            .uri(format!("/api/v1/{path}"))
            .method("POST")
            .header("host", "store.example")
            .header("content-type", "application/json; charset=utf-8");
        if authenticated {
            req = req.header("authorization", "Bearer fixture");
        }
        if let Some(origin) = origin {
            req = req.header("origin", origin);
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), expected);
        assert_eq!(res.headers()["cache-control"], "no-store");
        let bytes = to_bytes(res.into_body(), MAX_REQUEST).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!value.to_string().contains("private"));
        if expected == 200 && path == "accounts" {
            assert_eq!(value, json!({"status":"error","code":"busy"}));
        }
        if expected == 200 && path == "setup" {
            assert_eq!(value["status"], "ok");
        }
    }
}
