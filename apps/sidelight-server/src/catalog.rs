//! One immutable IPA per SHA-256. The process lock on /data must be held
//! before opening this catalog. A bucket can be shared.
mod bucket;
mod disk;
mod fields;
mod http;
mod manifest;
#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow, bail, ensure};
use bucket::Bucket;
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, OwnedSemaphorePermit, RwLock, Semaphore};

pub use http::routes;
pub use manifest::{inspect, valid_addons};
pub const MAX_IPA: u64 = 1 << 30;
const MAX_DOCUMENT: u64 = 4 << 20;
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30 * 60);
type Defaults = BTreeMap<String, String>;
type Records = BTreeMap<String, Record>;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Ios,
    Tvos,
}
/// An unknown platform could be either, so it counts as the same.
pub fn same_platform(a: Option<Platform>, b: Option<Platform>) -> bool {
    a.is_none() || b.is_none() || a == b
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct App {
    pub id: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub build: String,
    /// What it runs on. Absent until an archive from before this was noted
    /// has been read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    /// An absent list means this archive predates add-on selection or cannot
    /// be represented by a bounded list. An empty list means no add-ons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addons: Option<Vec<String>>,
    pub size_bytes: u64,
    pub uploaded_at: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub has_icon: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    app: App,
    added_at: DateTime<Utc>,
    /// Added by a followed source, not by the owner. Written with the archive
    /// in one commit, so usage is always derived from what is really stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    automatic: bool,
    /// A PNG. Kept in the record, so that it comes and goes with the archive
    /// and is there without reading that again.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "base64_png")]
    icon: Option<Bytes>,
    /// Which `DETAILS` the platform and icon are from. Zero in older records.
    #[serde(default)]
    details: u32,
}

/// Raise it when `manifest` learns to find more. Archives read by an earlier
/// one are then read again, once.
const DETAILS: u32 = 2;
/// The longest pause before reading archives again that couldn't be read.
const RETRY_AT_MOST: Duration = Duration::from_secs(6 * 60 * 60);
/// How often to look for what other servers changed in a shared bucket.
const FOLLOW: Duration = Duration::from_secs(60);
/// Stopping waits for this write, and containers get 60 seconds to stop.
const SAVE_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });

mod base64_png {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use bytes::Bytes;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(png: &Option<Bytes>, to: S) -> Result<S::Ok, S::Error> {
        png.as_ref().map(|png| STANDARD.encode(png)).serialize(to)
    }
    /// A damaged icon must not keep the library from opening.
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Bytes>, D::Error> {
        let text = Option::<String>::deserialize(from)?;
        Ok(text
            .and_then(|text| STANDARD.decode(text).ok())
            .map(Bytes::from))
    }
}

/// What followed sources have added and the library still holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub releases: u64,
    pub bytes: u64,
}
impl Usage {
    fn remove(&mut self, app: &App) {
        self.releases -= 1;
        self.bytes -= app.size_bytes;
    }

    /// Bytes left after making room for one more release, if any.
    fn room(self, limit: Usage) -> Option<u64> {
        (self.releases < limit.releases)
            .then(|| limit.bytes.checked_sub(self.bytes))
            .flatten()
            .filter(|left| *left > 0)
    }
}

/// Bounds on automatic additions. `app` is for a bundle ID on one platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub app: Usage,
    pub total: Usage,
}

/// The limit that refuses another automatic release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Full {
    App,
    Total,
}
impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "automatic import limit: {self:?}")
    }
}
impl std::error::Error for Full {}

impl Limits {
    /// Returns the largest release that fits, if `size` bytes do.
    pub fn admit(&self, app: Usage, total: Usage, size: u64) -> Result<u64, Full> {
        let fits =
            |used: Usage, limit, full| used.room(limit).filter(|left| size <= *left).ok_or(full);
        Ok(fits(app, self.app, Full::App)?.min(fits(total, self.total, Full::Total)?))
    }
}

fn is_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn record(bytes: &[u8], id: &str, size: u64) -> Result<Record> {
    let mut rec: Record = serde_json::from_slice(bytes)?;
    let app = &mut rec.app;
    ensure!(
        is_id(id) && app.id == id && app.size_bytes == size && (1..=MAX_IPA).contains(&size),
        "stored archive disagrees with its record"
    );
    ensure!(
        app.addons.as_deref().is_none_or(valid_addons),
        "invalid add-on list"
    );
    app.is_default = false; // The saved defaults alone determine the current distribution.
    app.has_icon = rec.icon.is_some();
    Ok(rec)
}

#[derive(Debug)]
enum Rejected {
    Missing,
    Duplicate,
    Invalid,
    TooLarge,
    NotDefault,
    InUse,
    Pinned,
    Unavailable,
    Interrupted,
}
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "catalog: {self:?}")
    }
}
impl std::error::Error for Rejected {}

/// The stored bytes aren't the ones the ID stands for, or not an app this
/// version accepts. Reading them again soon won't help.
#[derive(Debug)]
struct Damaged;
impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("archive changed")
    }
}
impl std::error::Error for Damaged {}

struct Index {
    records: Records,
    // A failed write can still have committed on the storage backend.
    uncertain: bool,
    // Unknown after an unconfirmed save. Never present a version as safe
    // to delete when the bucket may have published it as a default.
    defaults: Option<Defaults>,
    // With a bucket: what other servers need, and this one's own notes there.
    used: BTreeSet<String>,
    uses: BTreeMap<String, DateTime<Utc>>,
    closed: bool,
}
impl Index {
    /// Automatic additions of one bundle for one platform, and all of them.
    fn usage(&self, bundle: &str, platform: Option<Platform>) -> (Usage, Usage) {
        let (mut app, mut total) = (Usage::default(), Usage::default());
        for rec in self.records.values().filter(|rec| rec.automatic) {
            for sum in [
                Some(&mut total),
                (rec.app.bundle_id == bundle && same_platform(rec.app.platform, platform))
                    .then_some(&mut app),
            ]
            .into_iter()
            .flatten()
            {
                sum.releases += 1;
                sum.bytes = sum.bytes.saturating_add(rec.app.size_bytes);
            }
        }
        (app, total)
    }

    // A source can only displace its own automatic imports. Unknown defaults
    // or device state protect everything. The incoming version is known only
    // after downloading and inspecting the IPA.
    fn eligible<'a>(
        &'a self,
        (bundle, platform): (&str, Option<Platform>),
        pins: Option<&BTreeSet<String>>,
        next: Option<&str>,
    ) -> Vec<&'a Record> {
        let (Some(defaults), Some(pins)) = (&self.defaults, pins) else {
            return Vec::new();
        };
        let default = defaults.get(bundle);
        self.records
            .values()
            .filter(|rec| {
                let app = &rec.app;
                rec.automatic
                    && app.bundle_id == bundle
                    // One not read yet, or that can't be, may be for the other platform.
                    && app.platform.is_some()
                    && same_platform(app.platform, platform)
                    && default != Some(&app.id)
                    && !pins.contains(&app.id)
                    && !self.used.contains(&app.id)
                    && next.is_none_or(|version| crate::sources::higher(version, &app.version))
            })
            .collect()
    }

    // Compute the entire plan before deleting anything. A single oversized
    // release or a limit of zero must never empty the existing library.
    fn rotation(
        &self,
        app: &App,
        limits: Limits,
        pins: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>, Full> {
        let (mut used, mut total) = self.usage(&app.bundle_id, app.platform);
        let mut remove = Vec::new();
        if limits.admit(used, total, app.size_bytes).is_err() {
            let mut candidates =
                self.eligible((&app.bundle_id, app.platform), pins, Some(&app.version));
            candidates.sort_unstable_by_key(|r| (r.added_at, &r.app.id));
            for rec in candidates {
                used.remove(&rec.app);
                total.remove(&rec.app);
                remove.push(rec.app.id.clone());
                if limits.admit(used, total, app.size_bytes).is_ok() {
                    break;
                }
            }
        }
        limits.admit(used, total, app.size_bytes)?;
        Ok(remove)
    }

    fn app(&self, id: &str) -> Result<App> {
        ensure!(!self.closed, "catalog closed");
        let defaults = self.defaults.as_ref().ok_or(Rejected::Unavailable)?;
        let mut app = self.records.get(id).ok_or(Rejected::Missing)?.app.clone();
        app.is_default = defaults.get(&app.bundle_id) == Some(&app.id);
        Ok(app)
    }
}

struct Library {
    dir: PathBuf,
    incoming: PathBuf,
    bucket: Option<Bucket>,
    index: RwLock<Index>,
    changes: Mutex<()>,
    pending: AtomicUsize,
    uploads: Arc<Semaphore>,
    downloads: Arc<Semaphore>,
}

#[derive(Clone)]
pub struct Catalog(Arc<Library>);

impl Catalog {
    #[cfg(test)]
    pub async fn open_local(root: &Path) -> Result<Self> {
        Self::load(disk::prepare(root, false, None)?, None).await
    }

    pub async fn open(root: &Path, scratch: Option<&Path>) -> Result<Self> {
        let remote = match std::env::var("SIDELIGHT_STORAGE")
            .unwrap_or_default()
            .as_str()
        {
            "" | "local" => false,
            "s3" => true,
            _ => bail!("SIDELIGHT_STORAGE must be local or s3"),
        };
        let dirs = disk::prepare(root, remote, scratch)?;
        let bucket = if remote {
            Some(Bucket::from_env(&dirs.0)?)
        } else {
            None
        };
        Self::load(dirs, bucket).await
    }

    async fn load((dir, incoming): (PathBuf, PathBuf), bucket: Option<Bucket>) -> Result<Self> {
        let store = Self(Arc::new(Library {
            dir,
            incoming,
            bucket,
            index: RwLock::new(Index {
                records: Records::new(),
                uncertain: false,
                defaults: None,
                used: BTreeSet::new(),
                uses: BTreeMap::new(),
                closed: false,
            }),
            changes: Mutex::new(()),
            pending: AtomicUsize::new(0),
            uploads: Arc::new(Semaphore::new(2)),
            downloads: Arc::new(Semaphore::new(4)),
        }));
        if let Err(error) = store.initialize().await {
            let _ = store.close().await;
            return Err(error);
        }
        Ok(store)
    }

    async fn initialize(&self) -> Result<()> {
        if let Some(bucket) = &self.0.bucket {
            bucket.start().await?;
        }
        self.reload_records().await?;
        if self.0.bucket.is_some() {
            return Ok(());
        }
        self.reload_defaults().await
    }

    /// Before a change to a bucket, sees what other servers did. Called with changes held.
    async fn fresh(&self) -> Result<()> {
        if self.0.bucket.is_none() {
            return self.ensure_known().await;
        }
        ensure!(!self.0.index.read().await.closed, "catalog closed");
        self.reload_records()
            .await
            .map_err(|_| anyhow!(Rejected::Unavailable))
    }

    /// Follows a bucket that other servers change too, and keeps this one's
    /// uses there. A folder has nothing to follow.
    pub async fn follow(&self, s: crate::Shared) {
        let Some(bucket) = &self.0.bucket else { return };
        let mut ticks = tokio::time::interval(FOLLOW);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut turn, mut works) = (0u32, true);
        loop {
            ticks.tick().await;
            let mut done = self.catch_up(&s).await.is_ok();
            if done && turn.is_multiple_of(60) {
                done = bucket.sweep(bucket::ORPHAN_AFTER).await.is_ok();
            }
            turn = turn.wrapping_add(1);
            if works && !done {
                eprintln!("Could not read the S3 library. Showing it as it was. Trying again.");
            }
            works = done;
        }
    }

    async fn catch_up(&self, s: &crate::AppState) -> Result<()> {
        let Some(bucket) = &self.0.bucket else {
            return Ok(());
        };
        {
            let _guard = self.0.changes.lock().await;
            self.fresh().await?;
        }
        let uses = self.0.index.read().await.uses.clone();
        let pins = crate::ops::pinned_apps(s)?;
        for id in pins.iter().filter(|id| Bucket::due(uses.get(*id))) {
            bucket.renew(id).await?;
        }
        if uses.keys().any(|id| !pins.contains(id)) {
            // No job can start to need one of them until this is done.
            let _gate = s.gate.lock().await;
            let pins = crate::ops::pinned_apps(s)?;
            for id in uses.keys().filter(|id| !pins.contains(*id)) {
                bucket.disclaim(id).await?;
            }
        }
        Ok(())
    }

    // At startup or under the change lock. From a bucket, it brings the defaults too.
    async fn reload_records(&self) -> Result<()> {
        if let Some(bucket) = &self.0.bucket {
            let mut now = bucket.snapshot().await?;
            now.defaults.retain(|bundle, id| {
                let app = now.records.get(id);
                app.is_some_and(|rec| rec.app.bundle_id == *bundle)
            });
            let mut idx = self.0.index.write().await;
            idx.records = now.records;
            idx.defaults = Some(now.defaults);
            (idx.used, idx.uses) = (now.used, now.mine);
            idx.uncertain = false;
            return Ok(());
        }
        let dir = self.0.dir.clone();
        let records = tokio::task::spawn_blocking(move || disk::load(&dir)).await??;
        let mut idx = self.0.index.write().await;
        idx.records = records;
        idx.uncertain = false;
        Ok(())
    }

    pub async fn close(&self) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        self.0.index.write().await.closed = true;
        Ok(())
    }

    async fn reload_defaults(&self) -> Result<()> {
        if self.0.bucket.is_some() {
            return self.reload_records().await;
        }
        let data = disk::read_if_exists(&self.0.dir.join("defaults.json"))?;
        let mut values: Defaults = match data {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => Defaults::new(),
        };
        let mut idx = self.0.index.write().await;
        values.retain(|bundle, id| {
            let app = idx.records.get(id);
            let there = app.is_some_and(|r| r.app.bundle_id == *bundle);
            if !there {
                eprintln!("The default version of {bundle} isn't in the library. Choose another.");
            }
            there
        });
        idx.defaults = Some(values);
        Ok(())
    }

    pub async fn ready(&self) -> bool {
        {
            let idx = self.0.index.read().await;
            if idx.closed {
                return false;
            }
            if !idx.uncertain && idx.defaults.is_some() {
                return true;
            }
        }
        let Ok(_guard) = self.0.changes.try_lock() else {
            return false;
        };
        self.ensure_known().await.is_ok()
    }

    pub async fn get(&self, id: &str) -> Result<App> {
        ensure!(self.ready().await, Rejected::Unavailable);
        self.0.index.read().await.app(id)
    }

    pub async fn list(&self) -> Result<Vec<App>> {
        ensure!(self.ready().await, Rejected::Unavailable);
        let idx = self.0.index.read().await;
        let mut records: Vec<_> = idx.records.values().collect();
        records.sort_unstable_by(|a, b| {
            b.added_at
                .cmp(&a.added_at)
                .then_with(|| a.app.id.cmp(&b.app.id))
        });
        records
            .into_iter()
            .map(|rec| idx.app(&rec.app.id))
            .collect()
    }

    /// Unpublished files only. On startup, the exclusive writer reclaims the
    /// contents of this folder before accepting another source or HTTP upload.
    pub(crate) fn incoming(&self) -> PathBuf {
        self.0.incoming.clone()
    }

    fn stage(&self) -> Result<TempDir> {
        use std::os::unix::fs::PermissionsExt;
        Ok(tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(self.incoming())?)
    }

    /// Reads memory only, so it is safe under the subscription lock.
    pub async fn usage(&self, bundle: &str, platform: Option<Platform>) -> (Usage, Usage) {
        self.0.index.read().await.usage(bundle, platform)
    }

    /// What a copy runs on, if read as `DETAILS` has it. Safe under the subscription lock too.
    pub async fn platform(&self, id: &str) -> Option<Platform> {
        let index = self.0.index.read().await;
        let rec = index.records.get(id)?;
        rec.app.platform.filter(|_| rec.details == DETAILS)
    }

    /// The icon as a PNG, if the archive has one that can be shown.
    async fn icon(&self, id: &str) -> Result<Option<Bytes>> {
        ensure!(self.ready().await, Rejected::Unavailable);
        let idx = self.0.index.read().await;
        Ok(idx.records.get(id).ok_or(Rejected::Missing)?.icon.clone())
    }

    /// Finds the platform and icon of archives stored before the library kept
    /// them. Runs beside everything else, one archive at a time. Tries again
    /// after `wait`, then ever later, as storage can be out of reach for a
    /// while. An archive it can't use stays as it is until the next start.
    pub async fn fill_in(&self, mut wait: Duration) {
        let mut damaged = BTreeSet::new();
        loop {
            let old: Vec<App> = {
                let idx = self.0.index.read().await;
                let old = idx.records.values().filter(|rec| rec.details < DETAILS);
                old.map(|rec| rec.app.clone())
                    .filter(|app| !damaged.contains(&app.id))
                    .collect()
            };
            let mut failed = 0;
            for app in old {
                match self.read_again(&app).await {
                    Ok(()) => {}
                    Err(error) if error.is::<Damaged>() => {
                        eprintln!(
                            "Could not find the platform of stored app {}. It may be damaged. Trying again at the next start.",
                            &app.id[..12]
                        );
                        damaged.insert(app.id);
                    }
                    Err(_) => failed += 1,
                }
            }
            if failed == 0 {
                return;
            }
            eprintln!(
                "Could not read {failed} stored apps for their platform and icon. Trying again in {} s.",
                wait.as_secs()
            );
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RETRY_AT_MOST);
        }
    }

    async fn read_again(&self, app: &App) -> Result<()> {
        // One at a time (`fill_in`), so it takes no upload's place.
        let mut file = self.open_download(app).await?.into_std().await;
        let (id, size) = (app.id.clone(), app.size_bytes);
        let found = tokio::task::spawn_blocking(move || {
            ensure!(manifest::digest(&mut file)? == (id, size), Damaged);
            // An older version may have let in what this one refuses.
            Ok(manifest::parse(file, size).map_err(|_| Damaged)?)
        })
        .await??;
        // Like every change, it goes on once it starts, even if the server
        // stops, but not for long: nothing else waits for these details.
        let (store, id) = (self.clone(), app.id.clone());
        tokio::spawn(async move { store.save_details(&id, found).await }).await?
    }

    async fn save_details(&self, id: &str, (app, icon): (App, Option<Bytes>)) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        let current = {
            let idx = self.0.index.read().await;
            ensure!(!idx.closed && !idx.uncertain, Rejected::Unavailable);
            idx.records.get(id).cloned()
        };
        let Some(mut rec) = current else {
            return Ok(()); // deleted meanwhile
        };
        rec.app.platform = app.platform;
        rec.app.has_icon = icon.is_some();
        rec.icon = icon;
        rec.details = DETAILS;
        let bytes = serde_json::to_vec(&rec)?;
        // One whole file in place of the other: a crash leaves either. After
        // a failure too, so there is nothing to find out before trying again.
        let name = format!("apps/{id}/app.json");
        match &self.0.bucket {
            Some(b) => tokio::time::timeout(SAVE_WITHIN, b.describe(id, bytes)).await??,
            None => disk::replace(&self.0.dir, &name, &bytes)?,
        }
        let mut idx = self.0.index.write().await;
        idx.records.insert(id.into(), rec);
        Ok(())
    }

    /// Bound the transfer by the space available after rotating all eligible
    /// versions. No file is removed in anticipation of a download.
    pub async fn allowance(
        &self,
        (bundle, platform): (&str, Option<Platform>),
        limits: Limits,
        need: u64,
        pins: Option<&BTreeSet<String>>,
    ) -> Result<u64, Full> {
        let idx = self.0.index.read().await;
        let (mut used, mut total) = idx.usage(bundle, platform);
        for rec in idx.eligible((bundle, platform), pins, None) {
            used.remove(&rec.app);
            total.remove(&rec.app);
        }
        limits.admit(used, total, need)
    }

    /// Source downloads use private scratch files. Never rename or remove the
    /// caller's file. Importing an identical release again is idempotent here.
    pub async fn add(&self, path: &Path) -> Result<App> {
        self.import(path, None).await
    }

    /// Like `add`, for a release that no person chose. Fails with `Full`
    /// instead of passing a limit. A release already stored is never charged.
    pub async fn add_automatic(
        &self,
        path: &Path,
        limits: Limits,
        state: &crate::Shared,
    ) -> Result<App> {
        self.import(path, Some((limits, state.clone()))).await
    }

    async fn import(&self, path: &Path, automatic: Option<(Limits, crate::Shared)>) -> Result<App> {
        let permit = self.0.uploads.clone().acquire_owned().await?;
        let stage = self.stage()?;
        let mut src = File::open(path).await?.take(MAX_IPA + 1);
        let mut file = disk::create(&stage.path().join("app.ipa")).await?;
        let len = tokio::io::copy(&mut src, &mut file).await?;
        ensure!(len <= MAX_IPA, Rejected::TooLarge);
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        self.commit(stage, true, permit, automatic).await
    }

    async fn publish(
        &self,
        stage: TempDir,
        allow_existing: bool,
        permit: OwnedSemaphorePermit,
    ) -> Result<App> {
        self.commit(stage, allow_existing, permit, None).await
    }

    async fn commit(
        &self,
        stage: TempDir,
        allow_existing: bool,
        permit: OwnedSemaphorePermit,
        automatic: Option<(Limits, crate::Shared)>,
    ) -> Result<App> {
        let (stage, mut app, icon, permit) = tokio::task::spawn_blocking(move || {
            let (app, icon) = manifest::read(&stage.path().join("app.ipa"))?;
            Ok::<_, anyhow::Error>((stage, app, icon, permit))
        })
        .await??;
        // Once a change starts, complete it even if the HTTP client leaves.
        let store = self.clone();
        tokio::spawn(async move {
            // Keep the quota until S3 has committed or reclaimed the file,
            // even after a disconnected client's handler has been dropped.
            let _permit = permit;
            // Match manual deletion's lock order. Only take the device gate
            // for a rollover, never during the source download or inspection.
            let rotation = if let Some((limits, s)) = &automatic {
                let (used, total) = store.usage(&app.bundle_id, app.platform).await;
                if limits.admit(used, total, app.size_bytes).is_err() {
                    let gate = s.gate.lock().await;
                    Some((gate, crate::ops::pinned_apps(s).ok()))
                } else {
                    None
                }
            } else {
                None
            };
            let _guard = store.0.changes.lock().await;
            store.fresh().await?;
            let victims = {
                let idx = store.0.index.read().await;
                if idx.records.contains_key(&app.id) {
                    ensure!(allow_existing, Rejected::Duplicate);
                    return idx.app(&app.id);
                }
                if let Some((limits, _)) = &automatic {
                    let pins = rotation.as_ref().and_then(|(_, pins)| pins.as_ref());
                    idx.rotation(&app, *limits, pins)?
                } else {
                    Vec::new()
                }
            };
            let added_at = Utc::now();
            app.uploaded_at = added_at.to_rfc3339_opts(SecondsFormat::Secs, true);
            let rec = Record {
                app: app.clone(),
                added_at,
                automatic: automatic.is_some(),
                icon,
                details: DETAILS,
            };
            let bytes = serde_json::to_vec(&rec)?;
            let saved = match &store.0.bucket {
                Some(b) => b.publish(stage.path(), &app, bytes).await,
                None => disk::publish(&store.0.dir, stage, &app.id, &bytes),
            };
            if let Err(error) = saved {
                store.0.index.write().await.uncertain = true;
                // Don't spend this release's quota twice. If recovery fails,
                // later changes must reconcile before admitting anything.
                let _ = store.reload_records().await;
                return Err(error);
            }
            store
                .0
                .index
                .write()
                .await
                .records
                .insert(app.id.clone(), rec);
            // Publish first. Failed uploads must leave every old version
            // intact. If cleanup fails, the durable copy remains charged.
            for id in victims {
                match store.erase(&id).await {
                    // Another server has just begun to need it.
                    Err(error) if error.is::<Rejected>() => (),
                    done => done?,
                }
            }
            Ok(app)
        })
        .await?
    }

    // Called with changes held.
    async fn ensure_known(&self) -> Result<()> {
        let uncertain = {
            let idx = self.0.index.read().await;
            ensure!(!idx.closed, "catalog closed");
            if !idx.uncertain && idx.defaults.is_some() {
                return Ok(());
            }
            idx.uncertain
        };
        if uncertain {
            self.reload_records()
                .await
                .map_err(|_| anyhow!(Rejected::Unavailable))?;
        }
        self.reload_defaults()
            .await
            .map_err(|_| anyhow!(Rejected::Unavailable))
    }

    async fn choose(&self, id: &str, clear: bool) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        self.fresh().await?;
        let (bundle, next) = {
            let idx = self.0.index.read().await;
            let app = idx.app(id)?;
            let mut values = idx.defaults.clone().ok_or(Rejected::Unavailable)?;
            if clear {
                ensure!(app.is_default, Rejected::NotDefault);
                values.remove(&app.bundle_id);
            } else {
                values.insert(app.bundle_id.clone(), id.into());
            }
            (app.bundle_id, values)
        };
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= MAX_DOCUMENT,
            "too many distribution settings"
        );
        let saved = match &self.0.bucket {
            Some(b) => b.choose(&bundle, (!clear).then_some(id)).await,
            None => disk::replace(&self.0.dir, "defaults.json", &bytes),
        };
        if let Err(e) = saved {
            self.0.index.write().await.defaults = None;
            let _ = self.reload_defaults().await;
            return Err(e);
        }
        self.0.index.write().await.defaults = Some(next);
        Ok(())
    }

    async fn remove(&self, id: &str, pinned: bool) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        self.fresh().await?;
        let app = self.0.index.read().await.app(id)?;
        ensure!(!app.is_default, Rejected::InUse);
        ensure!(!pinned, Rejected::Pinned);
        self.erase(id).await
    }

    // Called with the catalog change lock and device gate held.
    async fn erase(&self, id: &str) -> Result<()> {
        match &self.0.bucket {
            Some(b) => {
                if let Err(error) = b.remove(id).await {
                    if error.is::<Rejected>() {
                        return Err(error);
                    }
                    self.0.index.write().await.uncertain = true;
                    let _ = self.reload_records().await;
                    return Err(error);
                }
            }
            None => disk::remove(&self.0.dir, id)?,
        }
        self.0.index.write().await.records.remove(id);
        Ok(())
    }

    /// The stored archive for the signing helper, which checks the copy it makes.
    /// One kept in a bucket is first copied to `dest`, whole and checked, and
    /// noted there as needed, so that no other server deletes it.
    pub async fn file(&self, id: &str, dest: &Path) -> Result<PathBuf> {
        let app = self.get(id).await?;
        let Some(bucket) = &self.0.bucket else {
            return disk::file(&self.0.dir, id);
        };
        bucket.claim(id).await?;
        let mut file = disk::create(dest).await?;
        checked_copy(bucket, &app, &mut file).await?;
        Ok(dest.to_owned())
    }

    async fn open_download(&self, app: &App) -> Result<File> {
        let Some(bucket) = &self.0.bucket else {
            return disk::open_archive(&self.0.dir, app).await;
        };
        let mut file = File::from_std(tempfile::tempfile_in(self.incoming())?);
        checked_copy(bucket, app, &mut file).await?;
        file.rewind().await?;
        Ok(file)
    }
}

async fn checked_copy(bucket: &Bucket, app: &App, out: &mut File) -> Result<()> {
    use futures::TryStreamExt;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut stream = bucket.stream(&app.id).await?;
    while let Some(bytes) = stream.try_next().await? {
        count += bytes.len() as u64;
        ensure!(count <= app.size_bytes, Damaged);
        hash.update(&bytes);
        out.write_all(&bytes).await?;
    }
    ensure!(
        count == app.size_bytes && hex::encode(hash.finalize()) == app.id,
        Damaged
    );
    out.flush().await?;
    Ok(())
}

struct Change(Arc<Library>);
impl Change {
    fn new(store: &Catalog) -> Self {
        store.0.pending.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(&store.0))
    }
}
impl Drop for Change {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod automatic_limits {
    use super::*;
    use object_store::{ObjectStore, memory::InMemory};
    use std::io::Write;

    fn ipa(dir: &Path, bundle: &str, version: &str) -> PathBuf {
        ipa_for(dir, bundle, version, "iphoneos")
    }

    fn ipa_for(dir: &Path, bundle: &str, version: &str, platform: &str) -> PathBuf {
        let path = dir.join(format!("{bundle}-{version}-{platform}.ipa"));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file(
            "Payload/Demo.app/Info.plist",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        let info = serde_json::json!({
            "CFBundleDisplayName":"Demo","CFBundleIdentifier":bundle,
            "CFBundleShortVersionString":version,"CFBundleVersion":"1","DTPlatformName":platform
        });
        plist::to_writer_xml(&mut zip, &info).unwrap();
        zip.finish().unwrap().flush().unwrap();
        path
    }

    const fn usage(releases: u64, bytes: u64) -> Usage {
        Usage { releases, bytes }
    }

    fn limits(app: u64, total: u64) -> Limits {
        Limits {
            app: usage(app, u64::MAX),
            total: usage(total, u64::MAX),
        }
    }

    fn full(result: Result<App>) -> Full {
        *result.unwrap_err().downcast_ref::<Full>().unwrap()
    }

    async fn open(root: &Path, objects: Option<&Arc<InMemory>>) -> Catalog {
        let Some(objects) = objects else {
            return Catalog::open_local(root).await.unwrap();
        };
        let dirs = disk::prepare(root, true, None).unwrap();
        let store: Arc<dyn ObjectStore> = objects.clone();
        let bucket = Bucket::new(&dirs.0, store, "owner/store".into()).unwrap();
        Catalog::load(dirs, Some(bucket)).await.unwrap()
    }

    #[test]
    fn both_limits_are_inclusive_and_never_overflow() {
        let limits = Limits {
            app: usage(2, 100),
            total: usage(3, 150),
        };
        let none = Usage::default();
        assert_eq!(limits.admit(none, none, 100), Ok(100));
        assert_eq!(limits.admit(none, none, 101), Err(Full::App));
        assert_eq!(limits.admit(usage(1, 60), usage(1, 60), 40), Ok(40));
        assert_eq!(limits.admit(usage(1, 60), usage(1, 60), 41), Err(Full::App));
        assert_eq!(limits.admit(usage(2, 2), usage(2, 2), 1), Err(Full::App));
        assert_eq!(limits.admit(none, usage(2, 120), 30), Ok(30));
        assert_eq!(limits.admit(none, usage(2, 120), 31), Err(Full::Total));
        assert_eq!(limits.admit(none, usage(3, 3), 1), Err(Full::Total));
        // Nothing left, a limit lowered below current use, and a zero limit.
        for (used, app) in [
            (usage(1, 100), usage(2, 100)),
            (usage(1, 101), usage(2, 100)),
            (usage(9, 1), usage(2, 100)),
            (none, usage(0, 100)),
            (none, usage(2, 0)),
        ] {
            let limits = Limits { app, ..limits };
            assert_eq!(limits.admit(used, none, 0), Err(Full::App));
        }
        assert_eq!(
            limits.admit(usage(1, u64::MAX), none, u64::MAX),
            Err(Full::App)
        );
    }

    async fn counts_what_is_stored(objects: Option<Arc<InMemory>>) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let state = crate::test_state(&dir.join("devices")).await;
        let store = open(dir, objects.as_ref()).await;
        let [one, two, three] = ["1", "2", "3"].map(|v| ipa(dir, "org.example.a", v));
        let other = ipa(dir, "org.example.b", "1");

        // The owner's copy is free, and so is finding it again from a source.
        let manual = store.add(&one).await.unwrap();
        assert_eq!(
            store
                .add_automatic(&one, limits(0, 0), &state)
                .await
                .unwrap(),
            manual
        );
        assert_eq!(store.usage("org.example.a", None).await, Default::default());

        let kept = store
            .add_automatic(&two, limits(1, 2), &state)
            .await
            .unwrap();
        store.choose(&kept.id, false).await.unwrap();
        let held = usage(1, kept.size_bytes);
        assert_eq!(store.usage("org.example.a", None).await, (held, held));
        assert_eq!(
            store.usage("org.example.b", None).await,
            (Usage::default(), held)
        );
        assert_eq!(
            full(store.add_automatic(&three, limits(1, 2), &state).await),
            Full::App
        );
        assert_eq!(
            full(store.add_automatic(&other, limits(1, 1), &state).await),
            Full::Total
        );
        // An identical release is not a second one, even with nothing left.
        assert_eq!(
            store
                .add_automatic(&two, limits(1, 1), &state)
                .await
                .unwrap()
                .id,
            kept.id
        );
        assert_eq!(store.list().await.unwrap().len(), 2);

        store.close().await.unwrap();
        drop(store);
        let store = open(dir, objects.as_ref()).await;
        assert_eq!(store.usage("org.example.a", None).await, (held, held));
        assert_eq!(
            full(store.add_automatic(&three, limits(1, 2), &state).await),
            Full::App
        );
        // The owner can always add a copy. Only deleting an automatic one
        // makes room, and that also survives a restart.
        let by_hand = store.add(&three).await.unwrap();
        store.remove(&by_hand.id, false).await.unwrap();
        assert_eq!(
            full(store.add_automatic(&three, limits(1, 2), &state).await),
            Full::App
        );
        store.choose(&kept.id, true).await.unwrap();
        store.remove(&kept.id, false).await.unwrap();
        store.close().await.unwrap();
        drop(store);
        let store = open(dir, objects.as_ref()).await;
        assert_eq!(store.usage("org.example.a", None).await, Default::default());
        store
            .add_automatic(&three, limits(1, 1), &state)
            .await
            .unwrap();
        assert!(store.get(&manual.id).await.is_ok());
    }

    #[tokio::test]
    async fn rotate_only_the_oldest_eligible_releases_on_disk_and_s3() {
        for objects in [None, Some(Arc::new(InMemory::new()))] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let state = crate::test_state(&dir.join("devices")).await;
            let store = open(dir, objects.as_ref()).await;
            let [one, two, three, four, five] =
                ["1", "2", "3", "4", "5"].map(|v| ipa(dir, "org.example.a", v));
            let other = ipa(dir, "org.example.b", "1");
            let manual = store.add(&one).await.unwrap();
            let cap = limits(2, 3);
            let unrelated = store.add_automatic(&other, cap, &state).await.unwrap();
            let oldest = store.add_automatic(&two, cap, &state).await.unwrap();
            let next = store.add_automatic(&three, cap, &state).await.unwrap();
            let newest = store.add_automatic(&four, cap, &state).await.unwrap();
            assert!(store.get(&oldest.id).await.is_err());
            assert!(store.get(&next.id).await.is_ok());
            assert_eq!(store.list().await.unwrap().len(), 4);
            // A stale release cannot displace either newer release.
            assert_eq!(
                full(store.add_automatic(&two, cap, &state).await),
                Full::App
            );
            let size = inspect(&five).unwrap().size_bytes;
            let mut bytes = limits(u64::MAX, u64::MAX);
            bytes.app.bytes = size - 1;
            assert_eq!(
                full(store.add_automatic(&five, bytes, &state).await),
                Full::App
            );
            assert_eq!(store.list().await.unwrap().len(), 4);
            // The global byte cap needs both old releases. Never remove
            // another app even if it was added first.
            bytes.app.bytes = u64::MAX;
            bytes.total.bytes = size + unrelated.size_bytes;
            let last = store.add_automatic(&five, bytes, &state).await.unwrap();
            store.close().await.unwrap();
            drop(store);
            let store = open(dir, objects.as_ref()).await;
            for gone in [oldest, next, newest] {
                assert!(store.get(&gone.id).await.is_err());
            }
            for kept in [manual, unrelated, last] {
                assert!(store.get(&kept.id).await.is_ok());
            }
            assert_eq!(
                store.usage("org.example.a", None).await,
                (usage(1, size), usage(2, bytes.total.bytes))
            );
            store.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn platforms_with_one_bundle_id_have_limits_of_their_own() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let state = crate::test_state(&dir.join("devices")).await;
        let store = open(dir, None).await;
        let add = async |version: &str, platform: &str, cap: Limits| {
            let path = ipa_for(dir, "org.example.a", version, platform);
            store.add_automatic(&path, cap, &state).await
        };
        let (ios, tvos) = (Some(Platform::Ios), Some(Platform::Tvos));
        let cap = limits(1, 9);
        let phone = add("1", "iphoneos", cap).await.unwrap();
        let tv = add("1", "appletvos", cap).await.unwrap();
        assert_eq!((phone.platform, tv.platform), (ios, tvos));
        assert_eq!(store.platform(&tv.id).await, tvos);
        // An older reading could be wrong.
        let details = async |to| {
            let mut index = store.0.index.write().await;
            index.records.get_mut(&tv.id).unwrap().details = to;
        };
        details(DETAILS - 1).await;
        assert_eq!(store.platform(&tv.id).await, None);
        details(DETAILS).await;
        assert_eq!(store.list().await.unwrap().len(), 2);
        // Only the older copy for the same platform makes room.
        let next = add("2", "appletvos", cap).await.unwrap();
        assert!(store.get(&phone.id).await.is_ok() && store.get(&tv.id).await.is_err());
        let (own, total) = store.usage("org.example.a", ios).await;
        assert_eq!((own.releases, total.releases), (1, 2));
        // The shared limit stays shared, yet never costs the other platform its copy.
        let refused = add("3", "iphoneos", limits(9, 1)).await;
        assert_eq!(full(refused), Full::Total);
        assert_eq!(store.list().await.unwrap().len(), 2);

        // One not read again yet could be for either. It counts, and it stays.
        {
            let mut idx = store.0.index.write().await;
            let rec = idx.records.get_mut(&next.id).unwrap();
            (rec.app.platform, rec.details) = (None, 0);
        }
        let app = ("org.example.a", tvos);
        let none = BTreeSet::new();
        let room = async || store.allowance(app, cap, 1, Some(&none)).await;
        assert_eq!(room().await, Err(Full::App));
        assert_eq!(full(add("3", "appletvos", cap).await), Full::App);
        store.fill_in(Duration::from_secs(60)).await;
        assert!(room().await.is_ok());
        add("3", "appletvos", cap).await.unwrap();
        assert!(store.get(&next.id).await.is_err() && store.get(&phone.id).await.is_ok());

        // One that was read and still says nothing is never displaced either, for whichever platform.
        store
            .0
            .index
            .write()
            .await
            .records
            .get_mut(&phone.id)
            .unwrap()
            .app
            .platform = None;
        assert_eq!(full(add("9", "iphoneos", cap).await), Full::App);
        for platform in [ios, tvos, None] {
            let app = ("org.example.a", platform);
            let room = store.allowance(app, cap, 1, Some(&none)).await;
            assert_eq!(room, Err(Full::App));
        }
        assert!(store.get(&phone.id).await.is_ok());
    }

    #[tokio::test]
    async fn a_failed_publication_preserves_the_previous_version() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let state = crate::test_state(&dir.join("devices")).await;
        let store = open(dir, None).await;
        let [one, two] = ["1", "2"].map(|v| ipa(dir, "org.example.a", v));
        let cap = limits(1, 1);
        let old = store.add_automatic(&one, cap, &state).await.unwrap();
        // Simulate an unavailable destination at the final rename.
        let apps = store.0.dir.join("apps");
        std::fs::rename(&apps, dir.join("saved")).unwrap();
        assert!(store.add_automatic(&two, cap, &state).await.is_err());
        std::fs::rename(dir.join("saved"), &apps).unwrap();
        assert_eq!(store.get(&old.id).await.unwrap(), old);
    }

    #[tokio::test]
    async fn uncertain_publication_is_counted_before_another_import() {
        let dir = tempfile::tempdir().unwrap();
        let objects = Arc::new(InMemory::new());
        let state = crate::test_state(&dir.path().join("devices")).await;
        let store = open(dir.path(), Some(&objects)).await;
        let first = ipa(dir.path(), "example.app", "1");
        let second = ipa(dir.path(), "example.app", "2");
        let added = store
            .add_automatic(&first, limits(1, 1), &state)
            .await
            .unwrap();
        store.choose(&added.id, false).await.unwrap();
        // Simulate a committed record whose acknowledgement never arrived.
        {
            let mut index = store.0.index.write().await;
            index.records.clear();
            index.uncertain = true;
        }
        assert_eq!(
            full(store.add_automatic(&second, limits(1, 1), &state).await),
            Full::App
        );
        assert!(store.get(&added.id).await.is_ok());
    }

    #[tokio::test]
    async fn local_usage_survives_restart_and_resets_on_deletion() {
        counts_what_is_stored(None).await;
    }

    #[tokio::test]
    async fn s3_usage_survives_restart_and_resets_on_deletion() {
        counts_what_is_stored(Some(Arc::new(InMemory::new()))).await;
    }

    #[tokio::test]
    async fn concurrent_imports_cannot_share_the_last_place() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::test_state(&root.path().join("devices")).await;
        let store = open(root.path(), None).await;
        let [a, b] = ["org.example.a", "org.example.b"].map(|id| ipa(root.path(), id, "1"));
        let (a, b) = tokio::join!(
            store.add_automatic(&a, limits(1, 1), &state),
            store.add_automatic(&b, limits(1, 1), &state)
        );
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(full(if a.is_ok() { b } else { a }), Full::Total);
        assert_eq!(store.usage("", None).await.1.releases, 1);
    }

    #[test]
    fn records_without_an_origin_belong_to_the_owner() {
        let mut value = serde_json::json!({
            "app":{"id":"a".repeat(64),"name":"Demo","bundleId":"org.example.a","version":"1",
                "build":"1","sizeBytes":9,"uploadedAt":"2026-01-01T00:00:00Z"},
            "addedAt":"2026-01-01T00:00:00Z"
        });
        let rec: Record = serde_json::from_value(value.clone()).unwrap();
        assert!(!rec.automatic);
        assert!(!serde_json::to_string(&rec).unwrap().contains("automatic"));
        value["automatic"] = true.into();
        let rec: Record = serde_json::from_value(value).unwrap();
        assert!(rec.automatic);
    }
}
