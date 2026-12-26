//! Named slots are stable across restarts and independent of the selected Apple ID.
//! Only the original slot uses the pre-migration enrollment path and environment address.
mod removal;
use crate::{
    AppState, Shared,
    auth::{Caller, signed_out},
    busy, catalog, enabled, helper, invalid, ops, private_dir, problem, random_id, sources,
    storage_error, valid_id, write_json,
};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path as Param, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
pub(crate) use removal::{Removal, recover, remove_all_of};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncWriteExt;

#[derive(Serialize, Deserialize, Clone)]
struct Slot {
    id: String,
    name: String,
    platform: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removing: bool,
    /// Who registered it, or was given it. None: only admins see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
}
impl Slot {
    // Legacy IDs were "default" or the 16-byte pairing digest. New IDs
    // always have 64 digits, even if the original slot has since gone.
    fn original(&self) -> bool {
        self.id == "default"
            || (self.id.len() == 32 && self.id.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

#[derive(Clone, Debug)]
pub struct Device {
    pub dir: PathBuf,
    pub id: String,
    pub name: String,
    pub platform: String,
    pub address: String,
    pub address_pinned: bool,
    pub external: bool,
    routed: bool,
    address_path: PathBuf,
}
fn pin() -> String {
    env::var("SIDELIGHT_TEAM_ID").unwrap_or_default()
}
fn digest(path: &Path, team: &str) -> Option<String> {
    let record = fs::read(path.join("ipad.plist")).ok()?;
    if record.is_empty() {
        return None;
    }
    let hash = Sha256::new()
        .chain_update(record)
        .chain_update([0])
        .chain_update(team)
        .finalize();
    Some(hex::encode(&hash[..16]))
}
fn registry(state: &Path) -> Result<Vec<Slot>> {
    let list: Vec<Slot> = serde_json::from_slice(&fs::read(state.join("devices.json"))?)?;
    ensure!(
        list.iter().filter(|s| s.removing).count() <= 1,
        "invalid pending removal"
    );
    let mut seen = HashSet::new();
    for (i, item) in list.iter().enumerate() {
        let valid = valid_id(&item.id) || (i == 0 && item.original());
        ensure!(
            valid
                && seen.insert(item.id.as_str())
                && item.owner.as_deref().is_none_or(valid_id)
                && matches!(item.platform.as_str(), "ios" | "tvos"),
            "invalid device registry"
        );
    }
    Ok(list)
}
pub fn init(state: &Path) -> Result<()> {
    let path = state.join("devices.json");
    if !path.try_exists()? {
        let dir = state.join("enrollment");
        let id = if dir.join("ipad.plist").try_exists()? {
            digest(&dir, &pin())
                .ok_or_else(|| anyhow::anyhow!("cannot read existing enrollment"))?
        } else {
            "default".into()
        };
        write_json(
            &path,
            &[Slot {
                id,
                name: "iPhone or iPad".into(),
                platform: "ios".into(),
                removing: false,
                owner: None,
            }],
        )?;
    }
    registry(state)?;
    Ok(())
}
pub fn available(s: &AppState) -> bool {
    registry(&s.state).is_ok()
}
fn device(s: &AppState, slot: Slot) -> Device {
    let primary = slot.original();
    let state = &s.state;
    let dir = if primary {
        state.join("enrollment")
    } else {
        state.join("devices").join(&slot.id)
    };
    let address_path = if primary { state } else { &dir }.join("device-address.json");
    let fixed = env::var("SIDELIGHT_DEVICE_ADDRESS")
        .ok()
        .filter(|x| primary && !x.is_empty());
    let address_pinned = fixed.is_some();
    let address: String = fixed
        .or_else(|| serde_json::from_slice(&fs::read(&address_path).ok()?).ok())
        .unwrap_or_default();
    Device {
        dir,
        id: slot.id,
        name: slot.name,
        platform: slot.platform,
        external: s.network.is_some(),
        routed: s.routes_device(&address),
        address,
        address_pinned,
        address_path,
    }
}
/// The registry as this caller may know it. A device that is someone else's
/// is missing from it, so it can't be told from one that never existed.
fn registered(s: &AppState, who: &Caller) -> Result<Vec<Slot>> {
    let mut all = registry(&s.state)?;
    all.retain(|slot| who.sees(slot.owner.as_deref()));
    Ok(all)
}
pub fn resolve(s: &AppState, who: &Caller, id: &str) -> Result<Device> {
    let all = registered(s, who)?;
    let only = all.len() == 1 && id.is_empty();
    let item = all
        .into_iter()
        .find(|x| !x.removing && (only || x.id == id))
        .ok_or_else(|| anyhow::anyhow!("choose a device"))?;
    Ok(device(s, item))
}
/// Every device `resolve` would find for this caller.
pub fn usable(s: &AppState, who: &Caller) -> Result<Vec<Device>> {
    let all = registered(s, who)?.into_iter();
    Ok(all.filter(|x| !x.removing).map(|x| device(s, x)).collect())
}
/// Which devices' records a caller may read or change.
pub struct Reach(Option<HashSet<String>>);
impl Reach {
    #[cfg(test)]
    pub fn everything() -> Self {
        Self(None)
    }
    pub fn has(&self, device_id: &str) -> bool {
        self.0.as_ref().is_none_or(|ids| ids.contains(device_id))
    }
    pub fn unlimited(&self) -> bool {
        self.0.is_none()
    }
}
pub fn reach(s: &AppState, who: &Caller) -> Result<Reach> {
    if who.everything() {
        return Ok(Reach(None));
    }
    let all = registered(s, who)?;
    Ok(Reach(Some(all.into_iter().map(|slot| slot.id).collect())))
}
/// How many devices each person has.
pub fn owned(s: &AppState) -> Result<HashMap<String, usize>> {
    let mut counts = HashMap::new();
    for owner in registry(&s.state)?.into_iter().filter_map(|x| x.owner) {
        *counts.entry(owner).or_default() += 1;
    }
    Ok(counts)
}
pub fn set_address(d: &Device, address: &str) -> Result<()> {
    ensure!(!d.address_pinned, "address pinned");
    address.parse::<std::net::IpAddr>()?;
    write_json(&d.address_path, &address)
}
pub fn selected(s: &AppState) -> String {
    #[derive(Deserialize)]
    struct Account {
        team_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct Saved {
        selected_account: Option<String>,
        accounts: HashMap<String, Account>,
    }
    let fixed = pin();
    let Ok(file) = fs::File::open(s.state.join("config/Sidelight/accounts.json")) else {
        return String::new();
    };
    let Ok(saved) = serde_json::from_reader::<_, Saved>(std::io::Read::take(file, 4 << 20)) else {
        return String::new();
    };
    saved
        .accounts
        .into_iter()
        .find_map(|(id, account)| {
            let team = account.team_id?;
            let choose = if fixed.is_empty() {
                Some(id) == saved.selected_account
            } else {
                team == fixed
            };
            (choose && valid_team(&team)).then_some(team)
        })
        .unwrap_or_default()
}
pub fn valid_team(team: &str) -> bool {
    team.len() == 10
        && team
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
impl Device {
    pub fn identity(&self) -> Option<String> {
        digest(&self.dir, "")
    }
    pub fn legacy_id(&self) -> Option<String> {
        digest(&self.dir, &pin())
    }
    pub fn reason(&self) -> &'static str {
        if self.identity().is_none() {
            if self.platform == "tvos" {
                "Pair your Apple TV to get started."
            } else {
                "Complete USB enrollment in desktop Settings."
            }
        } else if !self.external && !self.dir.join("approved-server.json").is_file() {
            "Link this device’s server connection to Tailscale."
        } else if self.address.parse::<std::net::IpAddr>().is_err() {
            "Check the device’s Tailscale address."
        } else if !self.routed {
            "Check the device’s Tailscale address and its route in the server deployment."
        } else if !enabled("SIDELIGHT_ALLOW_DEVICE_WRITES") {
            "Enable device changes on the server after checking the wireless connection."
        } else {
            ""
        }
    }
    fn public(&self, team: &str) -> Value {
        let reason = self.reason();
        let mut value = json!({"id":self.id,"platform":self.platform,"name":self.name,"ready":reason.is_empty(),"reason":reason});
        if !team.is_empty() {
            value["signingTeam"] = json!(team);
        }
        value
    }
}
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/devices", get(list).post(add))
        .route("/api/v1/devices/{id}", delete(removal::remove))
        .route("/api/v1/devices/{id}/owner", put(assign))
        .route("/api/v1/devices/{id}/tv-pairing", post(tv))
        .route("/api/v1/capabilities", get(capabilities))
}
async fn capabilities() -> Json<Value> {
    let on = enabled("SIDELIGHT_ALLOW_DEVICE_WRITES");
    let reason = if on {
        ""
    } else {
        "Enable device changes on the server after checking the wireless connection."
    };
    Json(
        json!({"version":"v1","uploadLimitBytes":catalog::MAX_IPA,"install":on,"update":on,"refresh":on,"export":on,"reason":reason,
            "webSetup":enabled("SIDELIGHT_ALLOW_WEB_SETUP"),"takeOver":true}),
    )
}
async fn list(State(s): State<Shared>, who: Caller) -> Response {
    let Ok(items) = registered(&s, &who) else {
        return storage_error();
    };
    let team = selected(&s);
    let rows: Vec<_> = items
        .into_iter()
        .map(|item| {
            let unowned = s.identity.is_some() && item.owner.is_none();
            // Keep a pending entry visible for a retry, but never use its
            // partially erased pairing or advertise it as a working target.
            let mut row = if item.removing {
                json!({
                    "id": item.id, "platform": item.platform, "name": item.name,
                    "ready": false,
                    "reason": "Removal is incomplete. Check the server’s storage, then choose Remove device again."
                })
            } else {
                device(&s, item).public(&team)
            };
            if unowned {
                row["unowned"] = json!(true);
            }
            row
        })
        .collect();
    Json(json!({"devices":rows})).into_response()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    name: String,
    platform: String,
}
async fn add(State(s): State<Shared>, who: Caller, Json(req): Json<New>) -> Response {
    let name = req.name.trim();
    if name.is_empty()
        || name.chars().count() > 60
        || name.chars().any(char::is_control)
        || !matches!(req.platform.as_str(), "ios" | "tvos")
    {
        return invalid();
    }
    let _guard = s.gate.lock().await;
    // Someone removed since this request was let in must not leave a device
    // behind that nobody can see.
    if !who.current(&s) {
        return signed_out();
    }
    let Ok(mut all) = registry(&s.state) else {
        return storage_error();
    };
    // A clash with someone else's device would give away that it exists.
    let owner = who.id().map(str::to_owned);
    if all
        .iter()
        .any(|d| (s.identity.is_none() || d.owner == owner) && same_name(&d.name, name))
    {
        return problem(409, "name_in_use", "Choose a different device name.");
    }
    let item = Slot {
        id: random_id(),
        name: name.into(),
        platform: req.platform,
        removing: false,
        owner,
    };
    let d = device(&s, item.clone());
    all.push(item);
    if private_dir(&d.dir).is_err() || write_json(&s.state.join("devices.json"), &all).is_err() {
        return storage_error();
    }
    (StatusCode::CREATED, Json(d.public(&selected(&s)))).into_response()
}
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}
/// The name, or the first numbered one that `taken` allows.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    let mut n = 2;
    while taken(&free) {
        let suffix = format!(" ({n})");
        let short: String = name.chars().take(60 - suffix.len()).collect();
        free = format!("{}{suffix}", short.trim_end());
        n += 1;
    }
    free
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Assign {
    user_id: String,
}
/// Admins only. Waits for no job, but refuses while any work could still be
/// acting for the previous owner: every step on a device holds the worker or
/// is in the ledger.
async fn assign(
    State(s): State<Shared>,
    who: Caller,
    Param(id): Param<String>,
    Json(req): Json<Assign>,
) -> Response {
    // In the order that a removal takes them.
    let _sources = sources::lock_for_removal(&s).await;
    let _gate = s.gate.lock().await;
    if !who.current(&s) {
        return signed_out();
    }
    let Ok(mut all) = registry(&s.state) else {
        return storage_error();
    };
    let Some(index) = all
        .iter()
        .position(|slot| slot.id == id && !slot.removing && who.sees(slot.owner.as_deref()))
    else {
        return problem(404, "device_not_found", "This device isn't on the server.");
    };
    let known = |people: &crate::identity::Identity| people.name(&req.user_id).is_some();
    if !s.identity.as_ref().is_some_and(known) {
        return problem(404, "user_not_found", "This person hasn't signed in yet.");
    }
    let owner = Some(req.user_id);
    if all[index].owner == owner {
        return StatusCode::NO_CONTENT.into_response();
    }
    let Ok(_worker) = s.worker.try_acquire() else {
        return busy();
    };
    match ops::check_removal(&s) {
        Ok(true) => (),
        Ok(false) => return busy(),
        Err(_) => return storage_error(),
    }
    // Names are unique per owner, but refusing a clash would tell the admin
    // what the other person calls theirs.
    let name = free_name(&all[index].name, |name| {
        all.iter()
            .any(|slot| slot.owner == owner && same_name(&slot.name, name))
    });
    all[index].name = name;
    // Letting a source update it was the caller's choice, and only an admin
    // could take that back. It ends before the device changes hands, so that
    // no failure in between can carry it over.
    if owner.as_deref() != who.id()
        && (sources::remove_device(&s, &id).is_err() || ops::drop_update(&s, &id).is_err())
    {
        return storage_error();
    }
    all[index].owner = owner;
    if write_json(&s.state.join("devices.json"), &all).is_err() {
        return storage_error();
    }
    StatusCode::NO_CONTENT.into_response()
}
async fn tv(
    State(s): State<Shared>,
    who: Caller,
    Param(id): Param<String>,
    req: Request,
) -> Response {
    if !enabled("SIDELIGHT_ALLOW_WEB_SETUP") {
        return problem(403, "setup_disabled", "Enable web setup on the server.");
    }
    import_tv(s, who, id, req).await
}
pub(crate) async fn import_tv(s: Shared, who: Caller, id: String, req: Request) -> Response {
    let Ok(d) = resolve(&s, &who, &id) else {
        return problem(404, "device_not_found", "Choose an Apple TV.");
    };
    if d.platform != "tvos" || req.uri().query().is_some() {
        return invalid();
    }
    let Ok(Ok(bytes)) = tokio::time::timeout(
        Duration::from_secs(15),
        axum::body::to_bytes(req.into_body(), 16384),
    )
    .await
    else {
        return invalid();
    };
    if bytes.is_empty() {
        return invalid();
    }
    let Ok(_permit) = s.worker.try_acquire() else {
        return busy();
    };
    // A slow upload may have outlived this slot. Never import into a
    // directory just because it existed before we read the body.
    let Ok(d) = resolve(&s, &who, &id) else {
        return problem(404, "device_not_found", "Choose an Apple TV.");
    };
    if !who.current(&s) {
        return signed_out();
    }
    if d.dir.join("ipad.plist").exists() {
        return problem(409, "enrollment_invalid", "This device is already paired.");
    }
    let work = async {
        let mut child = helper()
            .arg("import-tv")
            .arg(&d.dir)
            .env("SIDELIGHT_DEVICE_PLATFORM", "tvos")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(&bytes).await.ok()?;
        let result = child.wait_with_output().await.ok()?;
        if !result.status.success() {
            return None;
        }
        serde_json::from_slice::<Value>(&result.stdout).ok()
    };
    match tokio::time::timeout(Duration::from_secs(30), work).await {
        Ok(Some(v)) if v["status"] == "ok" && d.identity().is_some() => {
            Json(json!({"status":"ok"})).into_response()
        }
        Ok(Some(v)) if v["code"] == "enrollment_invalid" => problem(
            409,
            "enrollment_invalid",
            "Check the device pairing and private storage.",
        ),
        Ok(Some(v)) if v["code"] == "invalid_request" => invalid(),
        _ => problem(
            502,
            "unconfirmed",
            "Check whether the device was paired before trying again.",
        ),
    }
}
