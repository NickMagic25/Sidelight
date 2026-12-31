//! Authenticated source previews and imports. A subscription tracks one
//! bundle in the library. Automatic device updates require a separate,
//! installation-specific authorization for each participating device.
mod feed;
mod network;
mod retention;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
    sync::Mutex as StdMutex,
    time::Duration,
};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::AsyncReadExt,
    sync::{Mutex, Semaphore},
    time::timeout,
};

use crate::{
    AppState, Shared,
    catalog::{self, App, Full, Limits, MAX_IPA, Platform, same_platform},
    ops, problem, valid_id as id,
};
use feed::Choice;

pub(crate) use feed::higher;
const AGE: chrono::Duration = chrono::Duration::hours(6);
/// After a check that couldn't reach the source, or had to give way. Doubles each time, up to `AGE`.
const RETRY: chrono::Duration = chrono::Duration::minutes(5);
const DOWNLOAD: Duration = Duration::from_secs(15 * 60);
const MAX_DOCUMENT: u64 = 4 << 20;

pub struct Sources {
    // Serialize source state transitions, never a network download. The
    // device scheduler acquires its own gate only after checking consent.
    mutations: Mutex<()>,
    checking: StdMutex<BTreeSet<String>>,
    transfers: Semaphore,
    // Reserve the remaining automatic allowance for one download at a time.
    // Owner uploads and source metadata checks don't wait on this guard.
    automatic: Mutex<()>,
    /// By source: checks in a row that ended without an answer.
    pauses: StdMutex<BTreeMap<String, Pause>>,
    max_apps: u64,
    // None if the owner's settings can't be read. Automatic imports then stop.
    limits: Option<Limits>,
}
impl Default for Sources {
    fn default() -> Self {
        Self {
            mutations: Mutex::new(()),
            checking: StdMutex::default(),
            transfers: Semaphore::new(2),
            automatic: Mutex::new(()),
            pauses: StdMutex::default(),
            max_apps: retention::max_apps(),
            limits: retention::from_env(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    InvalidSource,
    InvalidLink,
    Unavailable,
    SourceTooLarge,
    NoApps,
    AssetChanged,
    InvalidIpa,
    TooLarge,
    BundleMismatch,
    PlatformMismatch,
    VersionMismatch,
    DigestMismatch,
    VersionConflict,
    AlreadyFollowed,
    NotFound,
    NotManaged,
    Limit,
    AppFull,
    LibraryFull,
    RetentionInvalid,
    Busy,
    Storage,
}
impl From<Full> for Error {
    fn from(full: Full) -> Self {
        match full {
            Full::App => Self::AppFull,
            Full::Total => Self::LibraryFull,
        }
    }
}
type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The release isn't what the owner agreed to: device updates stop until they look.
    fn doubts_release(self) -> bool {
        use Error::*;
        matches!(
            self,
            AssetChanged
                | BundleMismatch
                | PlatformMismatch
                | VersionMismatch
                | DigestMismatch
                | VersionConflict
        )
    }

    /// The source itself didn't answer. That is cheap to ask again.
    fn passes(code: &str) -> bool {
        matches!(code, "source_unavailable" | "busy" | "storage_error")
    }

    fn details(self) -> (u16, &'static str, &'static str) {
        use Error::*;
        match self {
            InvalidSource => (
                400,
                "invalid_source",
                "Check the source format and choices.",
            ),
            InvalidLink => (
                400,
                "invalid_link",
                "Use public HTTPS on port 443, without a password, query or fragment.",
            ),
            Unavailable => (
                502,
                "source_unavailable",
                "Could not fetch this public source. Check the address or try later.",
            ),
            SourceTooLarge => (
                413,
                "source_too_large",
                "The source exceeds 20 MB or lists too many entries.",
            ),
            NoApps => (
                422,
                "no_apps",
                "No suitable apps were found in this release or feed.",
            ),
            AssetChanged => (
                409,
                "asset_changed",
                "This release changed or disappeared. Preview the link again.",
            ),
            InvalidIpa => (422, "invalid_ipa", "This release is not a usable IPA."),
            TooLarge => (413, "too_large", "The IPA exceeds the upload limit."),
            BundleMismatch => (
                422,
                "bundle_mismatch",
                "The downloaded app has a different bundle ID.",
            ),
            PlatformMismatch => (
                422,
                "platform_mismatch",
                "The downloaded app is for another kind of device.",
            ),
            VersionMismatch => (
                422,
                "version_mismatch",
                "The IPA version does not match the release.",
            ),
            DigestMismatch => (
                422,
                "digest_mismatch",
                "The IPA does not match the published checksum.",
            ),
            VersionConflict => (
                409,
                "version_conflict",
                "Review the versions in the library before updating.",
            ),
            AlreadyFollowed => (
                409,
                "already_followed",
                "Already following this app. Check or remove its source first.",
            ),
            NotFound => (404, "not_found", "This app is no longer followed."),
            NotManaged => (
                409,
                "not_managed",
                "Choose a device and install this exact version on it before enabling updates.",
            ),
            Limit => (
                409,
                "limit",
                "The follow limit is reached. Stop following an app or raise the server limit.",
            ),
            AppFull => (
                409,
                "app_import_limit",
                "This release cannot fit after removing eligible older versions. Check protected versions or raise the app limit.",
            ),
            LibraryFull => (
                409,
                "total_import_limit",
                "This release cannot fit within the shared limit. Free space in the library or raise the limit.",
            ),
            RetentionInvalid => (
                500,
                "import_limit_invalid",
                "The server's limits for followed apps are not valid numbers. Correct them and restart.",
            ),
            Busy => (
                429,
                "busy",
                "A transfer or source check is in progress. Try again shortly.",
            ),
            Storage => (
                500,
                "storage_error",
                "Could not read or save source settings. Check the library, and that the server’s storage isn’t full, before trying again.",
            ),
        }
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code, message) = self.details();
        problem(status, code, message)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Info {
    id: String,
    url: String,
    kind: String,
    key: String,
    name: String,
    bundle_id: String,
    version: String,
    app_id: String,
    // Older records have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<Platform>,
    checked_at: DateTime<Utc>,
    code: String,
    #[serde(default)]
    include_prereleases: bool,
    #[serde(default)]
    prerelease: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    #[serde(flatten)]
    info: Info,
    selector: String,
    auto_update: bool,
    // Legacy subscriptions held only a generation. Resolve it to an existing
    // installation, never to a new account or to every paired device.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    generation: String,
    #[serde(default)]
    bindings: BTreeMap<String, String>,
    // A release already found not to fit. Checks don't download it again until
    // there is room for it. Older records have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<Held>,
    /// A release read and refused. Only the owner's own check reads it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<Refused>,
    /// Why the server stopped a device's updates, shown until the owner turns them on again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Held {
    key: String,
    // At least this large. Exact once the whole file has been read.
    bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Refused {
    key: String,
    code: String,
    /// When to download it again. None: the same file would be refused the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until: Option<DateTime<Utc>>,
}

impl Refused {
    fn new(key: String, error: Error, now: DateTime<Utc>) -> Self {
        Self {
            key,
            code: error.details().1.into(),
            until: match error {
                Error::TooLarge => None,
                _ if error.doubts_release() => None,
                // The host may have sent a page in place of the file.
                Error::InvalidIpa => Some(now + chrono::Duration::days(1)),
                _ => Some(now + AGE),
            },
        }
    }
}

/// Checks that got no answer, or couldn't be saved, since the server started.
#[derive(Debug, Clone)]
struct Pause {
    tries: u32,
    until: DateTime<Utc>,
}

impl Pause {
    fn after(tries: u32, now: DateTime<Utc>) -> Self {
        let wait = RETRY * (1 << tries.saturating_sub(1).min(7));
        let until = now + wait.min(AGE);
        Self { tries, until }
    }
}

fn device(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Subscription {
    fn public(&self) -> Value {
        let mut out = json!(&self.info);
        out["autoUpdate"] = json!(!self.bindings.is_empty());
        out["autoUpdateDevices"] = json!(self.bindings.keys().collect::<Vec<_>>());
        out
    }

    fn permits(&self, device_id: &str, generation: &str) -> bool {
        !generation.is_empty()
            && self
                .bindings
                .get(device_id)
                .is_some_and(|v| v == generation)
    }

    fn disable(&mut self) {
        self.bindings.clear();
        self.auto_update = false;
    }

    /// The last check got no answer, and no download was wasted on it.
    fn unanswered(&self) -> bool {
        let code = &self.info.code;
        Error::passes(code) && self.refused.as_ref().is_none_or(|r| r.code != *code)
    }

    /// Whether the next check is due. One without an answer is tried again sooner.
    fn due(&self, pause: Option<&Pause>) -> bool {
        let wait = if self.unanswered() { RETRY } else { AGE };
        let until = pause.map_or(self.info.checked_at + wait, |p| p.until);
        Utc::now() >= until
    }

    async fn set_device(
        &mut self,
        s: &AppState,
        requested: Option<&str>,
        enabled: bool,
    ) -> Result<()> {
        let target = match requested {
            Some(value) if device(value) => value.to_owned(),
            Some(_) => return Err(Error::InvalidSource),
            None if !enabled && self.bindings.len() == 1 => {
                self.bindings.keys().next().unwrap().clone()
            }
            None if !enabled && self.bindings.is_empty() => return Ok(()),
            None if !enabled => return Err(Error::NotManaged),
            None => ops::source_device(s, "", &self.info.app_id)
                .await
                .map_err(|_| Error::Storage)?
                .ok_or(Error::NotManaged)?,
        };
        if enabled {
            let generation = ops::enable(s, &target, &self.info.app_id)
                .await
                .map_err(|code| match code.as_str() {
                    "busy" => Error::Busy,
                    "storage_unavailable" | "storage_error" => Error::Storage,
                    _ => Error::NotManaged,
                })?;
            if generation.is_empty() {
                return Err(Error::NotManaged);
            }
            self.bindings.insert(target, generation);
            self.info.code = "current".into();
            self.stopped = None;
        } else {
            self.bindings.remove(&target);
        }
        self.auto_update = !self.bindings.is_empty();
        Ok(())
    }
}

fn parse(bytes: &[u8]) -> Result<Vec<Subscription>> {
    let rows: Vec<Subscription> = serde_json::from_slice(bytes).map_err(|_| Error::Storage)?;
    let (mut ids, mut apps) = (BTreeSet::new(), HashSet::new());
    for row in &rows {
        let info = &row.info;
        if !id(&info.id)
            || !id(&info.app_id)
            || !id(&info.key)
            || row.selector.is_empty()
            || info.version.is_empty()
            || network::link(&info.url, true).is_err()
            || !crate::valid_bundle_id(&info.bundle_id)
            || !matches!(info.kind.as_str(), "feed" | "github")
            || info.include_prereleases && info.kind != "github"
            || info.prerelease && !info.include_prereleases
            || !ids.insert(&info.id)
            || !apps.insert((&info.bundle_id, info.platform))
            || row.held.as_ref().is_some_and(|h| !id(&h.key))
            || row.refused.as_ref().is_some_and(|r| !id(&r.key))
            || row.auto_update != (!row.bindings.is_empty() || !row.generation.is_empty())
            || !row.bindings.is_empty() && !row.generation.is_empty()
            || row
                .bindings
                .iter()
                .any(|(key, generation)| !device(key) || generation.is_empty())
        {
            return Err(Error::Storage);
        }
    }
    Ok(rows)
}

// Call under sources.mutations. Always re-read durable state after a write
// with unknown outcome. Invalid state cannot authorize an update.
async fn load(s: &AppState) -> Result<Vec<Subscription>> {
    let file = match tokio::fs::File::open(s.data.join("sources.json")).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Error::Storage),
    };
    let mut data = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut data)
        .await
        .map_err(|_| Error::Storage)?;
    if data.len() as u64 > MAX_DOCUMENT {
        return Err(Error::Storage);
    }
    let mut rows = parse(&data)?;
    for i in 0..rows.len() {
        // An app's versions for each platform are told apart by it. Older records have none, or a wrong one: 1.5.0 took
        // an app for iPhone, iPad and Apple TV for a TV's. Two rows alike would make a list that can't be read.
        let known = s.catalog.platform(&rows[i].info.app_id).await;
        let taken = |r: &Subscription| {
            r.info.bundle_id == rows[i].info.bundle_id && r.info.platform == known
        };
        if known.is_some() && !rows.iter().any(taken) {
            rows[i].info.platform = known;
        }
        let row = &mut rows[i];
        if !row.generation.is_empty() {
            let previous = std::mem::take(&mut row.generation);
            if let Some(target) = ops::source_device(s, &previous, &row.info.app_id)
                .await
                .map_err(|_| Error::Storage)?
            {
                row.bindings.insert(target, previous);
            } else {
                row.disable();
                row.info.code = "update_paused".into();
                row.stopped = Some(row.info.code.clone());
            }
        }
    }
    Ok(rows)
}

fn save(s: &AppState, rows: &[Subscription]) -> Result<()> {
    // Never save a subscription file too large to read back after restart.
    let bytes = serde_json::to_vec(rows).map_err(|_| Error::Storage)?;
    if bytes.len() as u64 >= MAX_DOCUMENT {
        return Err(Error::Limit);
    }
    crate::write_json(&s.data.join("sources.json"), &rows).map_err(|_| Error::Storage)
}

/// Taken before the gate, as everywhere else, and held until the removal ends.
pub(crate) async fn lock_for_removal(s: &AppState) -> tokio::sync::MutexGuard<'_, ()> {
    s.sources.mutations.lock().await
}

// Read the original bindings under the mutation lock. Unlike load(), this
// must not reacquire the scheduler gate to migrate old subscriptions.
fn read_for_removal(s: &AppState) -> anyhow::Result<Vec<Subscription>> {
    use std::io::Read;
    let mut data = Vec::new();
    match std::fs::File::open(s.data.join("sources.json")) {
        Ok(file) => file.take(MAX_DOCUMENT + 1).read_to_end(&mut data)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(data.len() as u64 <= MAX_DOCUMENT, "oversized sources");
    parse(&data).map_err(|_| anyhow::anyhow!("cannot read source subscriptions"))
}

/// Refuse to mark a slot for deletion if we cannot read its subscriptions.
pub(crate) fn check_removal(s: &AppState) -> anyhow::Result<()> {
    read_for_removal(s).map(drop)
}

/// Ends the device's automatic updates and keeps every subscription. Safe to
/// repeat. Call it before `ops::remove_device`: a legacy subscription names no
/// device, only an installation that the ledger still has to hold. Those of
/// other devices stay as they are, for `load` to resolve.
pub(crate) fn remove_device(s: &AppState, device_id: &str) -> anyhow::Result<()> {
    let mut rows = read_for_removal(s)?;
    let mut changed = false;
    for row in &mut rows {
        if row.bindings.remove(device_id).is_some() {
            row.auto_update = !row.bindings.is_empty();
            changed = true;
        } else if !row.generation.is_empty() && ops::has_generation(s, device_id, &row.generation)?
        {
            row.generation.clear();
            row.disable();
            row.info.code = "update_paused".into();
            row.stopped = Some(row.info.code.clone());
            changed = true;
        }
    }
    if changed {
        save(s, &rows).map_err(|_| anyhow::anyhow!("cannot save source subscriptions"))?;
    }
    Ok(())
}

#[cfg(test)]
pub fn follow_for_test(s: &AppState, device_id: &str, generation: &str, app_id: &str) {
    let mut row = tests::prior();
    row.generation.clear();
    row.info.app_id = app_id.into();
    row.bindings.insert(device_id.into(), generation.into());
    save(s, &[row]).unwrap();
}

/// The release the owner's consent for this installation now stands for.
/// A failed read can be retried. Only a successful read may revoke consent.
pub async fn agreed(
    s: &AppState,
    device_id: &str,
    generation: &str,
) -> std::result::Result<Option<String>, ()> {
    let _lock = s.sources.mutations.lock().await;
    let rows = load(s).await.map_err(|_| ())?;
    let row = rows.into_iter().find(|r| r.permits(device_id, generation));
    Ok(row.map(|r| r.info.app_id))
}

pub async fn authorized(
    s: &AppState,
    device_id: &str,
    generation: &str,
    app_id: &str,
) -> std::result::Result<bool, ()> {
    let agreed = agreed(s, device_id, generation).await?;
    Ok(agreed.as_deref() == Some(app_id))
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    Preview {
        url: String,
        #[serde(default)]
        include_prereleases: bool,
    },
    Import {
        url: String,
        key: String,
        #[serde(default)]
        follow: bool,
        #[serde(default)]
        auto_update: bool,
        #[serde(default)]
        include_prereleases: bool,
        device_id: Option<String>,
    },
    Check {
        id: String,
    },
    AutoUpdate {
        id: String,
        auto_update: bool,
        device_id: Option<String>,
    },
    Remove {
        id: String,
    },
}

pub fn routes() -> Router<Shared> {
    Router::new().route("/api/v1/sources", get(list).post(submit))
}

async fn list(State(s): State<Shared>) -> Result<Json<Value>> {
    let _lock = s.sources.mutations.lock().await;
    let mut sources = Vec::new();
    for row in load(&s).await? {
        sources.push(view(&s, &row).await);
    }
    Ok(Json(json!({"sources":sources})))
}

/// The subscription as every response shows it, with its use of the limits.
async fn view(s: &AppState, row: &Subscription) -> Value {
    let mut out = row.public();
    let info = &row.info;
    let used = s.catalog.usage(&info.bundle_id, info.platform).await;
    out["retention"] = retention::view(s.sources.limits, used);
    out
}

async fn submit(State(s): State<Shared>, req: Request) -> Result<Response> {
    let mime = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !mime
        .split(';')
        .next()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
    {
        return Ok(problem(
            415,
            "unsupported_media_type",
            "Send a JSON source request.",
        ));
    }
    let data = to_bytes(req.into_body(), 8192)
        .await
        .map_err(|_| Error::InvalidSource)?;
    let action: Action = serde_json::from_slice(&data).map_err(|_| Error::InvalidSource)?;
    let answer = match action {
        Action::Preview {
            url,
            include_prereleases,
        } => {
            let _slot = s.sources.transfers.try_acquire().map_err(|_| Error::Busy)?;
            let (kind, choices) = feed::preview(url.trim(), include_prereleases).await?;
            json!({"kind":kind,"choices":choices})
        }
        Action::Import {
            url,
            key,
            follow,
            auto_update,
            include_prereleases,
            device_id,
        } => {
            if !id(&key) || auto_update && !follow || device_id.is_some() && !auto_update {
                return Err(Error::InvalidSource);
            }
            let _slot = s.sources.transfers.try_acquire().map_err(|_| Error::Busy)?;
            let (kind, choices) = feed::preview(url.trim(), include_prereleases).await?;
            let choice = choices
                .into_iter()
                .find(|c| c.key == key)
                .ok_or(Error::AssetChanged)?;
            if follow && kind == "ipa" {
                return Err(Error::InvalidSource);
            }
            let candidate = download(&s.catalog.incoming(), &choice, None, MAX_IPA).await?;
            let (app, duplicate) = publish(&s, &candidate, follow, auto_update).await?;
            let mut data = json!({"app":app,"duplicate":duplicate});
            if follow {
                let mut row = Subscription {
                    info: Info {
                        id: crate::random_id(),
                        url: url.trim().into(),
                        kind: kind.into(),
                        key,
                        name: app.name.clone(),
                        bundle_id: app.bundle_id.clone(),
                        version: app.version.clone(),
                        app_id: app.id.clone(),
                        platform: candidate.app.platform,
                        checked_at: Utc::now(),
                        code: "imported".into(),
                        include_prereleases,
                        prerelease: choice.prerelease,
                    },
                    selector: choice.selector,
                    generation: String::new(),
                    auto_update: false,
                    bindings: BTreeMap::new(),
                    held: None,
                    refused: None,
                    stopped: None,
                };
                let _lock = s.sources.mutations.lock().await;
                let mut rows = load(&s).await?;
                can_follow(s.sources.max_apps, &rows, &candidate.app)?;
                if auto_update {
                    row.set_device(&s, device_id.as_deref(), true).await?
                }
                data["source"] = view(&s, &row).await;
                rows.push(row);
                save(&s, &rows)?;
            }
            data
        }
        Action::Check { id } => json!({"source":check(&s,&id,false).await?}),
        Action::Remove { id } => {
            change(&s, &id, None).await?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        Action::AutoUpdate {
            id,
            auto_update,
            device_id,
        } => {
            json!({"source":change(&s,&id,Some((device_id.as_deref(),auto_update))).await?})
        }
    };
    Ok(Json(answer).into_response())
}

async fn change(s: &AppState, key: &str, setting: Option<(Option<&str>, bool)>) -> Result<Value> {
    if !id(key) {
        return Err(Error::InvalidSource);
    }
    let _lock = s.sources.mutations.lock().await;
    if s.sources
        .checking
        .lock()
        .map_err(|_| Error::Storage)?
        .contains(key)
    {
        return Err(Error::Busy);
    }
    let mut rows = load(s).await?;
    let index = rows
        .iter()
        .position(|r| r.info.id == key)
        .ok_or(Error::NotFound)?;
    let result = if let Some((target, enabled)) = setting {
        rows[index].set_device(s, target, enabled).await?;
        view(s, &rows[index]).await
    } else {
        rows.remove(index);
        Value::Null
    };
    save(s, &rows)?;
    Ok(result)
}

fn can_follow(max_apps: u64, rows: &[Subscription], app: &App) -> Result<()> {
    let same =
        |info: &Info| info.bundle_id == app.bundle_id && same_platform(info.platform, app.platform);
    if rows.iter().any(|r| same(&r.info)) {
        return Err(Error::AlreadyFollowed);
    }
    if rows.len() as u64 >= max_apps {
        return Err(Error::Limit);
    }
    Ok(())
}

struct Candidate {
    file: tempfile::TempPath,
    app: App,
}

fn validate(c: &Choice, app: &App, prior: Option<&Info>) -> Result<()> {
    if !c.digest.is_empty() && c.digest != app.id {
        return Err(Error::DigestMismatch);
    }
    if !c.bundle_id.is_empty() && app.bundle_id != c.bundle_id
        || prior.is_some_and(|p| p.bundle_id != app.bundle_id)
    {
        return Err(Error::BundleMismatch);
    }
    if !same_platform(c.platform, app.platform)
        || prior.is_some_and(|p| !same_platform(p.platform, app.platform))
    {
        return Err(Error::PlatformMismatch);
    }
    if !c.bundle_id.is_empty() && c.version != app.version {
        return Err(Error::VersionMismatch);
    }
    if prior.is_some_and(|p| p.app_id != app.id && !feed::higher(&app.version, &p.version)) {
        return Err(Error::VersionConflict);
    }
    Ok(())
}

async fn download(dir: &Path, c: &Choice, prior: Option<&Info>, max: u64) -> Result<Candidate> {
    if !c.digest.is_empty() && !id(&c.digest) {
        return Err(Error::DigestMismatch);
    }
    let file = timeout(DOWNLOAD, network::archive(&c.link, dir, max))
        .await
        .map_err(|_| Error::Unavailable)??;
    let candidate = tokio::task::spawn_blocking(move || {
        let app = catalog::inspect(&file).map_err(|_| Error::InvalidIpa)?;
        Ok::<_, Error>(Candidate { file, app })
    })
    .await
    .map_err(|_| Error::Storage)??;
    validate(c, &candidate.app, prior)?;
    Ok(candidate)
}

async fn publish(
    s: &AppState,
    candidate: &Candidate,
    follow: bool,
    automatic: bool,
) -> Result<(App, bool)> {
    if follow {
        let _lock = s.sources.mutations.lock().await;
        can_follow(s.sources.max_apps, &load(s).await?, &candidate.app)?;
    }
    if let Ok(existing) = s.catalog.get(&candidate.app.id).await {
        return Ok((existing, true));
    }
    if automatic {
        return Err(Error::NotManaged);
    }
    let app = s
        .catalog
        .add(&candidate.file)
        .await
        .map_err(|_| Error::Storage)?;
    if app.id != candidate.app.id {
        return Err(Error::DigestMismatch);
    }
    Ok((app, false))
}

// Claiming a source is independent of the HTTP client. Dropping an unfinished
// future releases its slot even when the client cancels a download.
struct Claim<'a>(&'a Sources, &'a str);
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if let Ok(mut set) = self.0.checking.lock() {
            set.remove(self.1);
        }
    }
}

enum Latest {
    Current(Choice),
    Imported(Choice, App),
    /// Nothing was added. The library has no room for this release.
    Full(Error, Held),
    /// The release with this key was read and can't be used.
    Refused(Error, String),
    /// Refused by an earlier check, and still the newest.
    StillRefused,
}

/// What may happen with a new release before any of it is downloaded.
#[derive(Debug, PartialEq)]
enum Plan {
    /// The library already holds the file with the published checksum.
    Stored(App),
    /// Download at most this many bytes.
    Download(u64),
    Full(Error, u64),
}

async fn plan(s: &AppState, old: &Subscription, choice: &Choice) -> Result<Plan> {
    if !s.catalog.ready().await {
        return Err(Error::Storage);
    }
    if id(&choice.digest)
        && let Ok(mut app) = s.catalog.get(&choice.digest).await
    {
        app.platform = s.catalog.platform(&app.id).await;
        validate(choice, &app, Some(&old.info))?;
        return Ok(Plan::Stored(app));
    }
    let limits = s.sources.limits.ok_or(Error::RetentionInvalid)?;
    let known = old.held.as_ref().filter(|h| h.key == choice.key);
    let need = known.map_or(1, |h| h.bytes);
    Ok(match allowance(s, old, limits, need).await {
        Ok(room) => Plan::Download(room.min(MAX_IPA)),
        Err(full) => Plan::Full(full.into(), need),
    })
}

// Preflight is advisory. The catalog checks the actual size and pins again
// under the device and catalog locks before committing the replacement.
async fn allowance(
    s: &AppState,
    old: &Subscription,
    limits: Limits,
    need: u64,
) -> std::result::Result<u64, Full> {
    let pins = ops::pinned_apps(s).ok();
    let app = (old.info.bundle_id.as_str(), old.info.platform);
    s.catalog.allowance(app, limits, need, pins.as_ref()).await
}

/// Usage may have changed since `plan`, so ask again which limit refuses `size`.
async fn refused(s: &AppState, old: &Subscription, size: u64) -> Option<Error> {
    allowance(s, old, s.sources.limits?, size)
        .await
        .err()
        .map(Error::from)
}

/// The final check happens inside the catalog, together with the write.
async fn retain(s: &Shared, candidate: &Candidate) -> Result<App> {
    let limits = s.sources.limits.ok_or(Error::RetentionInvalid)?;
    let app = s
        .catalog
        .add_automatic(&candidate.file, limits, s)
        .await
        .map_err(|e| {
            e.downcast_ref::<Full>()
                .map_or(Error::Storage, |full| (*full).into())
        })?;
    if app.id != candidate.app.id {
        return Err(Error::DigestMismatch);
    }
    Ok(app)
}

async fn latest(s: &Shared, old: &Subscription, scheduled: bool) -> Result<Latest> {
    let prior = &old.info;
    let (kind, choices) = feed::preview(&prior.url, prior.include_prereleases).await?;
    if kind != prior.kind {
        return Err(Error::NoApps);
    }
    let choice = feed::followed(choices, &old.selector, prior.platform, &prior.version)?;
    // A manual library deletion must not cause a scheduled re-download.
    if choice.key == prior.key {
        return Ok(Latest::Current(choice));
    }
    take(s, old, choice, scheduled).await
}

/// Reads a release not seen before, unless an earlier check has refused it.
async fn take(s: &Shared, old: &Subscription, choice: Choice, scheduled: bool) -> Result<Latest> {
    let refused = old.refused.as_ref().filter(|r| r.key == choice.key);
    if scheduled && refused.is_some_and(|r| r.until.is_none_or(|until| until > Utc::now())) {
        return Ok(Latest::StillRefused);
    }
    // Another automatic download may take a quarter of an hour, and this check holds a transfer slot.
    let _reservation = s.sources.automatic.try_lock().map_err(|_| Error::Busy)?;
    match fetch(s, old, choice.clone()).await {
        Err(error) if error.doubts_release() => Ok(Latest::Refused(error, choice.key)),
        other => other,
    }
}

async fn fetch(s: &Shared, old: &Subscription, choice: Choice) -> Result<Latest> {
    let prior = &old.info;
    let hold = |error, bytes| {
        let key = choice.key.clone();
        Ok(Latest::Full(error, Held { key, bytes }))
    };
    let app = match plan(s, old, &choice).await? {
        Plan::Stored(app) => app,
        Plan::Full(error, bytes) => return hold(error, bytes),
        Plan::Download(max) => {
            let dir = s.catalog.incoming();
            let candidate = match download(&dir, &choice, Some(prior), max).await {
                // Larger than the room left, not than the server accepts.
                Err(Error::TooLarge) if max < MAX_IPA => {
                    return match refused(s, old, max + 1).await {
                        Some(error) => hold(error, max + 1),
                        // Room was made during the download. Try again later.
                        None => Err(Error::Busy),
                    };
                }
                // Whatever stopped it, a download this large isn't repeated within minutes.
                Err(error) => return Ok(Latest::Refused(error, choice.key)),
                Ok(candidate) => candidate,
            };
            match retain(s, &candidate).await {
                Err(error @ (Error::AppFull | Error::LibraryFull)) => {
                    return hold(error, candidate.app.size_bytes);
                }
                Err(error) => return Ok(Latest::Refused(error, choice.key)),
                Ok(app) => app,
            }
        }
    };
    if app.id == prior.app_id {
        Ok(Latest::Current(choice))
    } else {
        Ok(Latest::Imported(choice, app))
    }
}

// A digest only ties the binary to the publisher's metadata. It doesn't
// establish trust in the publisher. Do not infer ordering from test tags.
fn automatic_block(choice: &Choice, app: &App, apps: &[App]) -> Option<&'static str> {
    if choice.digest != app.id {
        return Some("unverified_release");
    }
    if choice.bundle_id.is_empty() && feed::tag_version(&choice.version) != app.version {
        return Some("version_mismatch");
    }
    if apps.iter().any(|item| {
        item.bundle_id == app.bundle_id
            && same_platform(item.platform, app.platform)
            && item.id != app.id
            && !feed::higher(&app.version, &item.version)
    }) {
        return Some("version_conflict");
    }
    None
}

fn due(s: &AppState, row: &Subscription) -> bool {
    let pauses = s.sources.pauses.lock();
    pauses.is_ok_and(|p| row.due(p.get(&row.info.id)))
}

async fn check(s: &Shared, key: &str, scheduled: bool) -> Result<Value> {
    if !id(key) {
        return Err(Error::InvalidSource);
    }
    let _slot = s.sources.transfers.try_acquire().map_err(|_| Error::Busy)?;
    let prior = {
        let _lock = s.sources.mutations.lock().await;
        let selected = load(s)
            .await?
            .into_iter()
            .find(|r| r.info.id == key)
            .ok_or(Error::NotFound)?;
        if scheduled && !due(s, &selected) {
            return Err(Error::Busy);
        }
        if !s
            .sources
            .checking
            .lock()
            .map_err(|_| Error::Storage)?
            .insert(key.to_owned())
        {
            return Err(Error::Busy);
        }
        selected
    };
    let _claim = Claim(&s.sources, key);
    let outcome = latest(s, &prior, scheduled).await;
    let downloaded = matches!(outcome, Ok(Latest::Refused(..)));
    let done = finish(s, &prior, outcome).await;
    // An unsaved check leaves the row due at once, so its wait is kept here.
    let passing = done.as_ref().map_or(true, |shown| {
        shown["code"].as_str().is_some_and(Error::passes)
    });
    if let Ok(mut pauses) = s.sources.pauses.lock() {
        let tries = pauses.remove(key).map_or(1, |p| p.tries.saturating_add(1));
        let now = Utc::now();
        if downloaded && done.is_err() {
            let until = now + AGE;
            pauses.insert(key.into(), Pause { tries, until });
        } else if passing && !downloaded {
            pauses.insert(key.into(), Pause::after(tries, now));
        }
    }
    done
}

async fn finish(s: &AppState, prior: &Subscription, mut outcome: Result<Latest>) -> Result<Value> {
    // The catalog may need to contact object storage. Never do that under
    // the subscription lock. Always recheck the same record before saving.
    let mut blocked = None;
    if prior.auto_update
        && let Ok(Latest::Imported(choice, app)) = &outcome
    {
        match s.catalog.list().await {
            Ok(all) => blocked = automatic_block(choice, app, &all),
            // Offered again at the next check, which finds the file in the library.
            Err(_) => outcome = Err(Error::Storage),
        }
    }
    let _lock = s.sources.mutations.lock().await;
    let mut rows = load(s).await?;
    let index = rows.iter().position(|r| r == prior).ok_or(Error::Busy)?;
    let row = &mut rows[index];
    let now = Utc::now();
    row.info.checked_at = now;
    match outcome {
        Err(err) => {
            row.info.code = err.details().1.into();
            if err.doubts_release() {
                row.disable()
            }
        }
        Ok(Latest::Refused(err, key)) => {
            row.info.code = err.details().1.into();
            row.held = None;
            row.refused = Some(Refused::new(key, err, now));
            if err.doubts_release() {
                row.disable()
            }
        }
        Ok(Latest::StillRefused) => {
            if let Some(refused) = &row.refused {
                row.info.code = refused.code.clone();
            }
        }
        // A pause, not a doubt about the source. Keep the offer unseen, so it
        // is imported once there is room, and keep the owner's consents.
        Ok(Latest::Full(reason, held)) => {
            row.info.code = reason.details().1.into();
            row.held = Some(held);
        }
        Ok(Latest::Current(offer)) => {
            (row.held, row.refused) = (None, None);
            row.info.prerelease = offer.prerelease;
            row.info.code = "current".into();
            if row.auto_update && row.info.key != offer.key && offer.digest.is_empty() {
                row.disable();
                row.info.code = "unverified_release".into()
            }
            row.info.key = offer.key;
        }
        Ok(Latest::Imported(choice, app)) => {
            (row.held, row.refused) = (None, None);
            row.info.key = choice.key.clone();
            row.info.prerelease = choice.prerelease;
            row.info.name = app.name.clone();
            row.info.version = app.version.clone();
            row.info.app_id = app.id.clone();
            row.info.platform = app.platform.or(row.info.platform);
            row.info.code = "imported".into();
            if prior.auto_update {
                row.disable();
                if let Some(reason) = blocked {
                    row.info.code = reason.into();
                } else {
                    // Until the save below, the stored row keeps the earlier release and
                    // its consents, and the scheduler puts back what it doesn't name.
                    row.info.code = "update_paused".into();
                    let (mut waiting, mut unsaved) = (false, false);
                    for (target, generation) in &prior.bindings {
                        match ops::upgrade(s, target, generation, &prior.info.app_id, &app.id).await
                        {
                            Ok(status) => {
                                row.bindings.insert(target.clone(), generation.clone());
                                waiting |= status == "update_waiting";
                            }
                            Err(code) if code == "storage_unavailable" => unsaved = true,
                            Err(_) => (),
                        }
                    }
                    if unsaved {
                        // The next check offers the release again.
                        *row = prior.clone();
                        row.info.checked_at = now;
                        row.info.code = Error::Storage.details().1.into();
                    } else {
                        row.auto_update = !row.bindings.is_empty();
                        if row.bindings.len() == prior.bindings.len() {
                            row.info.code = if waiting {
                                "update_waiting"
                            } else {
                                "update_queued"
                            }
                            .into();
                        }
                    }
                }
            }
        }
    }
    let row = &mut rows[index];
    if row.bindings.len() < prior.bindings.len() {
        row.stopped = Some(row.info.code.clone());
    } else if row.info.code == "current"
        && let Some(why) = &row.stopped
    {
        row.info.code = why.clone();
    }
    save(s, &rows)?;
    Ok(view(s, &rows[index]).await)
}

pub async fn run(s: Shared) {
    let mut ticker = tokio::time::interval(Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        let rows = {
            let _lock = s.sources.mutations.lock().await;
            load(&s).await
        };
        let Ok(rows) = rows else {
            eprintln!("Cannot read source subscriptions.");
            continue;
        };
        for row in rows {
            if due(&s, &row) && matches!(check(&s, &row.info.id, true).await, Err(Error::Storage)) {
                eprintln!("Cannot save source check.")
            }
        }
    }
}
