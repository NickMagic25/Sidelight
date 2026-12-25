//! Import a new server pairing without Bonjour or a Tailscale address.
use super::{Result, execute, state, state::Platform};
use serde_json::json;
use sidelight_utils::apple_tv::server::{self, Package};
use std::io::{Read, Write};
use std::path::Path;

const INVALID: &str = "invalid_request";
const OCCUPIED: &str = "enrollment_invalid";

fn store(dir: &Path, kind: Result<Platform>, input: impl Read) -> Result<()> {
    if kind != Ok(Platform::Tvos) {
        return Err(INVALID);
    }
    let (device, pairing) = Package::decode(input)?;
    state::vacant(dir).map_err(|_| OCCUPIED)?;
    let _held = execute::lock(dir).map_err(|_| OCCUPIED)?;
    state::save_record(dir, &device, &pairing, Platform::Tvos).map_err(|_| OCCUPIED)
}

/// As for inventory, a refusal is a JSON answer. An I/O error means no answer.
pub(super) fn import(dir: &Path, input: impl Read, mut output: impl Write) -> Result<()> {
    let answer = match store(dir, state::platform(), input) {
        Ok(()) => json!({"status": "ok"}),
        Err(code) => json!({"status": "error", "code": code}),
    };
    writeln!(output, "{answer}")
        .and_then(|()| output.flush())
        .map_err(|_| "nobody took the answer")
}

pub(super) async fn pair(path: &Path) -> Result<()> {
    server::pair(
        path,
        |prompt, names| {
            dialoguer::Select::new()
                .with_prompt(prompt)
                .items(names)
                .interact_opt()
                .ok()
                .flatten()
        },
        |prompt| {
            dialoguer::Password::new()
                .with_prompt(prompt)
                .interact()
                .ok()
        },
    )
    .await
}
