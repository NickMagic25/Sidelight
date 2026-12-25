//! One immutable IPA per SHA-256. The process lock on /data must be held
//! before opening this catalog. S3 additionally protects the bucket prefix.
mod bucket;
mod disk;
mod fields;
mod http;
mod manifest;
#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow, bail, ensure};
use bucket::Bucket;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, OwnedSemaphorePermit, RwLock, Semaphore};

pub use http::routes;
pub use manifest::{inspect, valid_addons};
pub const MAX_IPA: u64 = 1 << 30;
const MAX_DOCUMENT: u64 = 4 << 20;
const TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
type Defaults = BTreeMap<String, String>;
type Records = BTreeMap<String, Record>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct App {
    pub id: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub build: String,
    /// An absent list means this archive predates add-on selection or cannot
    /// be represented by a bounded list. An empty list means no add-ons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addons: Option<Vec<String>>,
    pub size_bytes: u64,
    pub uploaded_at: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    app: App,
    added_at: DateTime<Utc>,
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
    app.is_default = false; // defaults.json alone determines the current distribution.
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

struct Index {
    records: Records,
    // Unknown after an unconfirmed save. Never present a version as safe
    // to delete when the bucket may have published it as a default.
    defaults: Option<Defaults>,
    closed: bool,
}
impl Index {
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
        Self::load(disk::prepare(root, false)?, None).await
    }

    pub async fn open(root: &Path) -> Result<Self> {
        let remote = match std::env::var("SIDELIGHT_STORAGE")
            .unwrap_or_default()
            .as_str()
        {
            "" | "local" => false,
            "s3" => true,
            _ => bail!("SIDELIGHT_STORAGE must be local or s3"),
        };
        let dir = disk::prepare(root, remote)?;
        let bucket = if remote {
            Some(Bucket::from_env(&dir)?)
        } else {
            None
        };
        Self::load(dir, bucket).await
    }

    async fn load(dir: PathBuf, bucket: Option<Bucket>) -> Result<Self> {
        let store = Self(Arc::new(Library {
            dir,
            bucket,
            index: RwLock::new(Index {
                records: Records::new(),
                defaults: None,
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
        let records = match &self.0.bucket {
            Some(bucket) => {
                bucket.acquire().await?;
                bucket.load().await?
            }
            None => {
                let dir = self.0.dir.clone();
                tokio::task::spawn_blocking(move || disk::load(&dir)).await??
            }
        };
        self.0.index.write().await.records = records;
        self.reload_defaults().await
    }

    pub async fn close(&self) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        self.0.index.write().await.closed = true;
        if let Some(bucket) = &self.0.bucket {
            bucket.release().await?;
        }
        Ok(())
    }

    async fn reload_defaults(&self) -> Result<()> {
        let data = match &self.0.bucket {
            Some(b) => b.read("defaults.json").await?,
            None => disk::read_if_exists(&self.0.dir.join("defaults.json"))?,
        };
        let values: Defaults = match data {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => Defaults::new(),
        };
        let mut idx = self.0.index.write().await;
        for (bundle, id) in &values {
            ensure!(
                idx.records
                    .get(id)
                    .is_some_and(|r| r.app.bundle_id == *bundle),
                "stored default does not match a library release"
            );
        }
        idx.defaults = Some(values);
        Ok(())
    }

    pub async fn ready(&self) -> bool {
        {
            let idx = self.0.index.read().await;
            if idx.closed {
                return false;
            }
            if idx.defaults.is_some() {
                return true;
            }
        }
        let Ok(_guard) = self.0.changes.try_lock() else {
            return false;
        };
        let closed = self.0.index.read().await.closed;
        !closed && self.reload_defaults().await.is_ok()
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
        self.0.dir.join("incoming")
    }

    fn stage(&self) -> Result<TempDir> {
        use std::os::unix::fs::PermissionsExt;
        Ok(tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(self.incoming())?)
    }

    /// Source downloads use private scratch files. Never rename or remove the
    /// caller's file. Importing an identical release again is idempotent here.
    pub async fn add(&self, path: &Path) -> Result<App> {
        let permit = self.0.uploads.clone().acquire_owned().await?;
        let stage = self.stage()?;
        let mut src = File::open(path).await?.take(MAX_IPA + 1);
        let mut file = disk::create(&stage.path().join("app.ipa")).await?;
        let len = tokio::io::copy(&mut src, &mut file).await?;
        ensure!(len <= MAX_IPA, Rejected::TooLarge);
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        self.publish(stage, true, permit).await
    }

    async fn publish(
        &self,
        stage: TempDir,
        allow_existing: bool,
        permit: OwnedSemaphorePermit,
    ) -> Result<App> {
        let (stage, mut app, permit) = tokio::task::spawn_blocking(move || {
            let app = inspect(&stage.path().join("app.ipa"))?;
            Ok::<_, anyhow::Error>((stage, app, permit))
        })
        .await??;
        // Once a change starts, complete it even if the HTTP client leaves.
        let store = self.clone();
        tokio::spawn(async move {
            // Keep the quota until S3 has committed or reclaimed the file,
            // even after a disconnected client's handler has been dropped.
            let _permit = permit;
            let _guard = store.0.changes.lock().await;
            store.ensure_known().await?;
            {
                let idx = store.0.index.read().await;
                if idx.records.contains_key(&app.id) {
                    ensure!(allow_existing, Rejected::Duplicate);
                    return idx.app(&app.id);
                }
            }
            let added_at = Utc::now();
            app.uploaded_at = added_at.to_rfc3339_opts(SecondsFormat::Secs, true);
            let rec = Record {
                app: app.clone(),
                added_at,
            };
            let bytes = serde_json::to_vec(&rec)?;
            match &store.0.bucket {
                Some(b) => b.publish(stage.path(), &app, bytes).await?,
                None => disk::publish(&store.0.dir, stage, &app.id, &bytes)?,
            }
            store
                .0
                .index
                .write()
                .await
                .records
                .insert(app.id.clone(), rec);
            Ok(app)
        })
        .await?
    }

    // Called with changes held.
    async fn ensure_known(&self) -> Result<()> {
        {
            let idx = self.0.index.read().await;
            ensure!(!idx.closed, "catalog closed");
            if idx.defaults.is_some() {
                return Ok(());
            }
        }
        self.reload_defaults()
            .await
            .map_err(|_| anyhow!(Rejected::Unavailable))
    }

    async fn choose(&self, id: &str, clear: bool) -> Result<()> {
        let _guard = self.0.changes.lock().await;
        self.ensure_known().await?;
        let next = {
            let idx = self.0.index.read().await;
            let app = idx.app(id)?;
            let mut values = idx.defaults.clone().ok_or(Rejected::Unavailable)?;
            if clear {
                ensure!(app.is_default, Rejected::NotDefault);
                values.remove(&app.bundle_id);
            } else {
                values.insert(app.bundle_id, id.into());
            }
            values
        };
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= MAX_DOCUMENT,
            "too many distribution settings"
        );
        let saved = match &self.0.bucket {
            Some(b) => b.put("defaults.json", bytes).await,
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
        self.ensure_known().await?;
        let app = self.0.index.read().await.app(id)?;
        ensure!(!app.is_default, Rejected::InUse);
        ensure!(!pinned, Rejected::Pinned);
        match &self.0.bucket {
            Some(b) => b.remove(id).await?,
            None => disk::remove(&self.0.dir, id)?,
        }
        self.0.index.write().await.records.remove(id);
        Ok(())
    }

    /// Publish a checked private file only once, after the complete digest
    /// matches. On interruption the temporary path is removed by its owner.
    pub async fn copy_to(&self, id: &str, dest: &Path) -> Result<()> {
        let app = self.get(id).await?;
        let (file, path) =
            tempfile::NamedTempFile::new_in(dest.parent().ok_or_else(|| anyhow!("no parent"))?)?
                .into_parts();
        let mut file = File::from_std(file);
        self.checked_copy(&app, &mut file).await?;
        file.sync_all().await?;
        drop(file);
        path.persist_noclobber(dest)?;
        Ok(())
    }

    async fn checked_copy(&self, app: &App, out: &mut File) -> Result<()> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut count = 0u64;
        let mut stream = match &self.0.bucket {
            Some(b) => b.stream(&app.id).await?,
            None => disk::stream(&self.0.dir, &app.id).await?,
        };
        use futures::TryStreamExt;
        while let Some(bytes) = stream.try_next().await? {
            count += bytes.len() as u64;
            ensure!(count <= app.size_bytes, "archive grew");
            hash.update(&bytes);
            out.write_all(&bytes).await?;
        }
        ensure!(
            count == app.size_bytes && hex::encode(hash.finalize()) == app.id,
            "archive changed"
        );
        out.flush().await?;
        Ok(())
    }

    async fn open_download(&self, app: &App) -> Result<File> {
        if self.0.bucket.is_none() {
            return disk::open_archive(&self.0.dir, app).await;
        }
        let mut file = File::from_std(tempfile::tempfile_in(self.incoming())?);
        self.checked_copy(app, &mut file).await?;
        file.rewind().await?;
        Ok(file)
    }
}

type Stream = futures::stream::BoxStream<'static, Result<bytes::Bytes>>;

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
