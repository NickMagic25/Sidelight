//! Durable, single-writer scheduler. Consent to share a signing key or replace
//! an app is consumed by one attempt and never copied into an installation.
mod dispatch;
mod schedule;
#[cfg(test)]
mod tests;
use crate::{
    AppState, Shared, assets, busy, catalog, devices, enabled, invalid, problem, storage_error,
    unsaved, valid_id, write_json,
};
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as Param, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use chrono::{DateTime, TimeDelta, Utc};
pub use schedule::{enable, source_device, upgrade};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::atomic::Ordering, time::Duration};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    app_id: String,
    after: DateTime<Utc>,
    #[serde(default)]
    skipped: bool,
    /// The release the device had refused when this one took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
}
impl Pending {
    fn new(app_id: &str, after: DateTime<Utc>) -> Self {
        Self {
            app_id: app_id.into(),
            after,
            skipped: false,
            refused: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    device_id: String,
    app_id: String,
    bundle_id: String,
    installed_bundle_id: String,
    #[serde(default)]
    generation: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    options: Value,
    #[serde(default)]
    signing_team: String,
    #[serde(default)]
    identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<DateTime<Utc>>,
    auto_refresh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_refresh_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attention: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_update: Option<Pending>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    id: String,
    action: String,
    device_id: String,
    app_id: String,
    bundle_id: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    created_at: DateTime<Utc>,
    automatic: bool,
    auto_refresh: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    options: Value,
    #[serde(default)]
    signing_team: String,
    #[serde(default)]
    identity: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    confirm_replace: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    confirm_share_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    export_until: Option<DateTime<Utc>>,
}
impl Job {
    fn active(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "running")
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    operations: Vec<Job>,
    installations: Vec<Installation>,
}
fn read(data: &Path) -> Result<Ledger> {
    Ok(serde_json::from_reader(fs::File::open(
        data.join("operations.json"),
    )?)?)
}
fn load(s: &AppState) -> Result<Ledger> {
    read(&s.data)
}
impl Ledger {
    fn active(&self) -> bool {
        self.operations.first().is_some_and(Job::active)
    }
    fn index(&self, d: &str, b: &str) -> Option<usize> {
        self.installations
            .iter()
            .position(|i| i.device_id == d && i.bundle_id == b)
    }
    fn reserved_ids(&self, device: &str) -> Vec<String> {
        self.installations
            .iter()
            .filter(|i| i.device_id == device)
            .map(|i| i.installed_bundle_id.clone())
            .collect()
    }

    // Reject IDs we already know at submission. A profile or an existing
    // Xcode install can change the final ID, so the signer checks again.
    fn collides(&self, device: &str, bundle: &str, options: &Value, team: &str) -> bool {
        let chosen = if let Some(id) = options["identifier"].as_str() {
            id.to_owned()
        } else if by_account(options) && !bundle.ends_with(&format!(".{team}")) {
            format!("{bundle}.{team}")
        } else if options.get("certificateId").is_some() {
            return false;
        } else {
            bundle.to_owned()
        };
        self.installations
            .iter()
            .any(|i| i.device_id == device && i.installed_bundle_id.eq_ignore_ascii_case(&chosen))
    }
    fn queue(&mut self, job: Job) {
        self.operations.insert(0, job);
        self.operations.truncate(100);
    }
    fn save(&self, s: &AppState) -> Result<()> {
        write_json(&s.data.join("operations.json"), self)
    }
}
pub fn healthy(s: &AppState) -> bool {
    load(s).is_ok()
}
pub fn pinned_apps(s: &AppState) -> Result<std::collections::BTreeSet<String>> {
    let ledger = load(s)?;
    let mut ids: std::collections::BTreeSet<_> = ledger
        .operations
        .into_iter()
        .filter(Job::active)
        .map(|op| op.app_id)
        .collect();
    for install in ledger.installations {
        ids.insert(install.app_id);
        if let Some(pending) = install.pending_update {
            ids.insert(pending.app_id);
        }
    }
    Ok(ids)
}
pub fn pinned(s: &AppState, id: &str) -> bool {
    pinned_apps(s).map_or(true, |ids| ids.contains(id))
}
pub fn asset_pinned(s: &AppState, id: &str) -> bool {
    let uses = |v: &Value| {
        ["certificateId", "entitlementsId", "iconId"]
            .iter()
            .any(|k| v[*k] == id)
            || v["tweaks"]
                .as_array()
                .is_some_and(|xs| xs.iter().any(|x| x == id))
    };
    load(s).map_or(true, |l| {
        l.operations
            .iter()
            .any(|op| op.active() && uses(&op.options))
            || l.installations.iter().any(|i| uses(&i.options))
    })
}
pub fn init(data: &Path, scratch: &Path) -> Result<()> {
    let path = data.join("operations.json");
    let mut ledger = if path.try_exists()? {
        read(data)?
    } else {
        Ledger::default()
    };
    anyhow::ensure!(
        !ledger.operations.iter().skip(1).any(Job::active),
        "inconsistent operation history"
    );
    for i in &mut ledger.installations {
        if i.signing_team.is_empty() && by_account(&i.options) {
            i.signing_team = i
                .installed_bundle_id
                .rsplit_once('.')
                .map(|x| x.1.to_owned())
                .unwrap_or_default();
        }
    }
    // An export lost with its disk can't be offered any more.
    let mut lost = false;
    for op in &mut ledger.operations {
        let file = scratch.join("exports").join(format!("{}.ipa", op.id));
        if op.export_until.is_some() && !file.try_exists()? {
            op.export_until = None;
            lost = true;
        }
    }
    if lost || !path.exists() || ledger.installations.iter().any(|i| i.identity.is_empty()) {
        write_json(&path, &ledger)?;
    }
    dispatch::clean(scratch, &ledger, true)?;
    Ok(())
}

/// Whether a device can be removed now: nothing is queued or running, for any device.
/// The caller holds the gate and the worker permit until the removal ends.
pub(crate) fn check_removal(s: &AppState) -> Result<bool> {
    Ok(!load(s)?.operations.iter().any(Job::active))
}
/// Forgets the device's managed apps, history and exports. Safe to repeat.
/// Call it after `sources::remove_device`, which still needs these records.
pub(crate) fn remove_device(s: &AppState, id: &str) -> Result<()> {
    let mut ledger = load(s)?;
    let (gone, kept): (Vec<_>, Vec<_>) = ledger
        .operations
        .into_iter()
        .partition(|op| op.device_id == id);
    anyhow::ensure!(
        !gone.iter().any(Job::active),
        "device has an active operation"
    );
    // Files go first: once the history is gone, nothing names them.
    for op in &gone {
        if op.action == "export" && valid_id(&op.id) {
            match fs::remove_file(s.scratch.join("exports").join(format!("{}.ipa", op.id))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => (),
            }
        }
    }
    ledger.operations = kept;
    let before = ledger.installations.len();
    ledger.installations.retain(|i| i.device_id != id);
    if !gone.is_empty() || ledger.installations.len() != before {
        ledger.save(s)?;
    }
    Ok(())
}
/// Whether an app on this device has the generation an old subscription names.
pub(crate) fn has_generation(s: &AppState, id: &str, generation: &str) -> Result<bool> {
    let ledger = load(s)?;
    Ok(ledger
        .installations
        .iter()
        .any(|i| i.device_id == id && i.generation == generation))
}

fn by_account(o: &Value) -> bool {
    o.get("certificateId").is_none() && o.get("signing").is_none_or(|mode| mode == "certificate")
}
fn valid_options(o: &Value, app: &catalog::App, action: &str) -> bool {
    if o.is_null() {
        return true;
    }
    let Some(values) = o.as_object() else {
        return false;
    };
    for (k, v) in values {
        let ok = match k.as_str() {
            "stripAddons" | "fileSharing" | "gameMode" | "singleProfile" | "olderVersions"
            | "ellekit" | "shareKey" => v.is_boolean(),
            "name" => v.as_str().is_some_and(|x| {
                !x.is_empty()
                    && x == x.trim()
                    && x.chars().count() <= 60
                    && !x.chars().any(char::is_control)
            }),
            "identifier" => v.as_str().is_some_and(dispatch::bundle),
            "version" => v.as_str().is_some_and(|x| {
                (1..=64).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_graphic())
            }),
            "certificateId" | "entitlementsId" | "iconId" => v.as_str().is_some_and(valid_id),
            "signing" => v == "certificate" || v == "keep" || (v == "adhoc" && action == "export"),
            "tweaks" => v.as_array().is_some_and(|a| {
                a.len() <= 32
                    && a.iter()
                        .enumerate()
                        .all(|(i, x)| x.as_str().is_some_and(valid_id) && !a[..i].contains(x))
            }),
            "removedAddons" => serde_json::from_value::<Vec<String>>(v.clone()).is_ok_and(|ids| {
                ids.is_empty()
                    || o["stripAddons"] != true
                        && catalog::valid_addons(&ids)
                        && app
                            .addons
                            .as_ref()
                            .is_some_and(|all| ids.iter().all(|id| all.contains(id)))
            }),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    (o["shareKey"] != true || by_account(o))
        && (o.get("entitlementsId").is_none()
            || o["singleProfile"] == true && o["signing"] != "adhoc")
        && (o.get("certificateId").is_none() || o["signing"] != "adhoc")
        && (o["signing"] != "keep" || values.len() == 1)
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/operations", get(history).post(submit))
        .route("/api/v1/operations/{id}", get(job))
        .route("/api/v1/operations/{id}/ipa", get(dispatch::download))
        .route("/api/v1/installations/{id}", put(change).delete(forget))
        .layer(DefaultBodyLimit::max(64 * 1024))
}
// The job ledger also holds local pairing fingerprints and scheduler state.
fn public_record(record: &impl Serialize) -> Value {
    let mut value = json!(record);
    if let Some(row) = value.as_object_mut() {
        for key in [
            "identity",
            "generation",
            "pendingUpdate",
            "confirmShareKey",
            "confirmReplace",
        ] {
            row.remove(key);
        }
    }
    value
}
/// A job as the owner sees it. One that has ended but can't be saved yet says so.
fn shown(s: &AppState, job: &Job) -> Value {
    let mut row = public_record(job);
    if job.status == "running" && s.unsaved.load(Ordering::Relaxed) {
        row["code"] = "storage_error".into();
    }
    row
}
async fn history(State(s): State<Shared>) -> Response {
    match load(&s) {
        Ok(l) => Json(json!({
            "operations": l.operations.iter().map(|job| shown(&s, job)).collect::<Vec<_>>(),
            "installations":l.installations.iter().map(public_record).collect::<Vec<_>>()
        }))
        .into_response(),
        Err(_) => storage_error(),
    }
}
fn missing() -> Response {
    problem(404, "not_found", "No matching operation or installation.")
}
async fn job(State(s): State<Shared>, Param(id): Param<String>) -> Response {
    let Ok(ledger) = load(&s) else {
        return storage_error();
    };
    ledger
        .operations
        .into_iter()
        .find(|op| op.id == id)
        .map_or_else(missing, |op| Json(shown(&s, &op)).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Submit {
    device_id: String,
    action: String,
    app_id: String,
    auto_refresh: Option<bool>,
    #[serde(default)]
    options: Value,
    #[serde(default)]
    confirm_replace: bool,
    #[serde(default)]
    confirm_share_key: bool,
}
async fn submit(State(s): State<Shared>, Json(req): Json<Submit>) -> Response {
    let export = req.action == "export";
    let first = export || req.action == "install";
    if !valid_id(&req.app_id)
        || req.device_id.is_empty()
        || !matches!(
            req.action.as_str(),
            "install" | "refresh" | "update" | "export"
        )
        || !first && (req.confirm_replace || !req.options.is_null())
    {
        return invalid();
    }
    let _gate = s.gate.lock().await;
    let Ok(mut ledger) = load(&s) else {
        return storage_error();
    };
    if ledger.active() || s.worker.available_permits() == 0 {
        return busy();
    }
    let Ok(d) = devices::resolve(&s, &req.device_id) else {
        return problem(404, "device_not_found", "Choose an enrolled device.");
    };
    if !enabled("SIDELIGHT_ALLOW_DEVICE_WRITES") || !export && !d.reason().is_empty() {
        return problem(
            409,
            "device_unavailable",
            "Check the device setup and the server write setting.",
        );
    }
    let Ok(app) = s.catalog.get(&req.app_id).await else {
        return problem(404, "not_found", "Choose an app in the library.");
    };
    let previous = ledger
        .index(&d.id, &app.bundle_id)
        .map(|n| &ledger.installations[n]);
    let (options, team, automatic) = if first {
        if !export && previous.is_some() {
            return problem(
                409,
                "app_conflict",
                "Use Update or Refresh for a managed app.",
            );
        }
        if !valid_options(&req.options, &app, &req.action) {
            return problem(
                400,
                "invalid_option",
                "Check signing choices and the add-ons in this version.",
            );
        }
        let uses_apple = by_account(&req.options);
        (
            req.options,
            if uses_apple {
                devices::selected(&s)
            } else {
                String::new()
            },
            uses_apple && !export,
        )
    } else {
        let Some(prior) = previous else {
            return problem(
                409,
                "app_missing",
                "Install this app on the selected device first.",
            );
        };
        if (req.action == "refresh") != (prior.app_id == req.app_id) || !prior.matches(&d) {
            return problem(
                409,
                "app_conflict",
                "Refresh the managed copy or update to a different version on the same device.",
            );
        }
        (
            prior.options.clone(),
            prior.signing_team.clone(),
            prior.auto_refresh,
        )
    };
    if !assets::present(&s, &options) {
        return problem(409, "asset_missing", "Choose an available signing file.");
    }
    let auto_refresh = !export && req.auto_refresh.unwrap_or(automatic);
    if !by_account(&options) && (auto_refresh || req.action == "refresh")
        || req.confirm_share_key && options["shareKey"] != true
    {
        return invalid();
    }
    if by_account(&options) && !devices::valid_team(&team) {
        return problem(
            409,
            "team_unavailable",
            "Sign in to Apple and choose a team.",
        );
    }
    if req.action == "install" && ledger.collides(&d.id, &app.bundle_id, &options, &team) {
        return problem(
            409,
            "app_conflict",
            "That identifier belongs to another managed app on this device. Choose a different identifier.",
        );
    }
    let op = Job {
        id: crate::random_id(),
        action: req.action,
        app_id: app.id,
        bundle_id: app.bundle_id,
        device_id: d.id.clone(),
        status: "queued".into(),
        code: None,
        created_at: Utc::now(),
        automatic: false,
        auto_refresh,
        options,
        signing_team: team,
        identity: d.identity().unwrap_or_default(),
        confirm_replace: req.confirm_replace,
        confirm_share_key: req.confirm_share_key,
        export_until: None,
    };
    let location = format!("/api/v1/operations/{}", op.id);
    let response = (
        StatusCode::ACCEPTED,
        [(header::LOCATION, location)],
        Json(public_record(&op)),
    )
        .into_response();
    ledger.queue(op);
    if let Err(e) = ledger.save(&s) {
        return unsaved(e);
    }
    response
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    device_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    auto_refresh: bool,
}
async fn change(
    State(s): State<Shared>,
    Param(id): Param<String>,
    Query(target): Query<Target>,
    Json(req): Json<Change>,
) -> Response {
    manage(&s, target, id, Some(req.auto_refresh)).await
}
async fn forget(
    State(s): State<Shared>,
    Param(id): Param<String>,
    Query(target): Query<Target>,
) -> Response {
    manage(&s, target, id, None).await
}
async fn manage(s: &AppState, target: Target, id: String, auto: Option<bool>) -> Response {
    let _guard = s.gate.lock().await;
    let Ok(mut ledger) = load(s) else {
        return storage_error();
    };
    if ledger.active() {
        return busy();
    }
    let Some(pos) = ledger
        .installations
        .iter()
        .position(|i| i.app_id == id && i.device_id == target.device_id)
    else {
        return missing();
    };
    let result = if let Some(on) = auto {
        let item = &mut ledger.installations[pos];
        if on
            && (!by_account(&item.options)
                || item.attention.is_some()
                || !devices::resolve(s, &target.device_id).is_ok_and(|d| item.matches(&d)))
        {
            return problem(
                409,
                "needs_attention",
                "Check signing settings and manually refresh the app first.",
            );
        }
        if item.auto_refresh != on {
            item.auto_refresh = on;
            item.schedule(Utc::now());
        }
        Json(public_record(item)).into_response()
    } else {
        ledger.installations.remove(pos);
        StatusCode::NO_CONTENT.into_response()
    };
    if let Err(e) = ledger.save(s) {
        return unsaved(e);
    }
    result
}

/// Says a fault once, however often what failed is tried again.
fn told(worked: &mut bool, works: bool, fault: &str) {
    if std::mem::replace(worked, works) && !works {
        eprintln!("{fault}")
    }
}

pub async fn run(s: Shared) {
    let mut stop = s.stop.subscribe();
    let mut ticks = tokio::time::interval(Duration::from_millis(450));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sweep = tokio::time::interval(Duration::from_secs(30));
    let (mut swept, mut stepped) = (true, true);
    loop {
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            _=stop.changed()=>break,
            _=sweep.tick()=>{
                let done=load(&s).and_then(|l|dispatch::clean(&s.scratch,&l,false)).is_ok();
                told(&mut swept,done,"Unable to remove expired exports.");
                for dir in [&s.data,&s.state] {
                    let _=crate::keep_spare(dir); // Later, if there's no room now.
                }
            }
            _=ticks.tick()=>{
                let done=dispatch::step(&s).await.is_ok();
                told(&mut stepped,done,"Unable to persist server job state. Check storage.")
            }
        }
    }
}
