//! S3 and S3-compatible endpoints. Any number of servers can share a prefix, and
//! nothing here needs a lock or a conditional write, which some endpoints accept
//! and then ignore.
//!
//! - `apps/<id>/app.ipa`, then `app.json`: the record is what makes an app exist.
//!   Both are the same whichever server writes them.
//! - `defaults/<hash of the bundle ID>`: one choice each. The last one counts.
//! - `uses/<id>/<server>`: that server still needs the archive for a device.
//! - `removing/<id>/<server>`: about to be deleted.
//!
//! Whoever deletes writes `removing` first and looks for uses and defaults after.
//! Whoever starts to need an app writes that first and looks for `removing` after.
//! So at least one of the two sees the other, if a listing shows finished writes.
use super::{App, Defaults, MAX_DOCUMENT, Record, Records, Rejected, is_id, record};
use anyhow::{Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use futures::{StreamExt, TryStreamExt, stream};
use object_store::{
    ClientOptions, ObjectMeta, ObjectStore, RetryConfig,
    aws::AmazonS3Builder,
    client::{HttpClient, HttpConnector},
    path::Path as Key,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;

#[cfg(test)]
mod tests;

const PART: usize = 8 << 20;
const REQUEST: Duration = Duration::from_secs(60);
/// A deletion gives up well before others stop waiting for it.
const REMOVE_WITHIN: Duration = Duration::from_secs(5 * 60);
const REMOVING: chrono::Duration = chrono::Duration::minutes(15);
/// How long to wait for another server's deletion to end.
const SETTLE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });
/// Uses are renewed daily. One this old is from a server that is gone.
const RENEW_AFTER: chrono::Duration = chrono::Duration::days(1);
const USE_KEPT: chrono::Duration = chrono::Duration::days(30);
/// An archive without a record may still be getting one until then.
pub(super) const ORPHAN_AFTER: chrono::Duration = chrono::Duration::days(1);

type Stream = stream::BoxStream<'static, Result<bytes::Bytes>>;

pub(super) struct Bucket {
    store: Arc<dyn ObjectStore>,
    prefix: String,
    /// Tells this server's uses from others'. If it is lost, the old ones run out.
    server: String,
    seen: Mutex<Seen>,
}

/// Documents as last read. They are read again only when they have changed.
#[derive(Default)]
struct Seen {
    records: BTreeMap<String, (Stamp, Option<Record>)>,
    defaults: BTreeMap<String, (Stamp, Choice)>,
}
type Stamp = (u64, DateTime<Utc>, Option<String>, u64);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Choice {
    bundle_id: String,
    id: String,
}

/// The library as it is now, whoever changed it.
pub(super) struct Snapshot {
    pub(super) records: Records,
    pub(super) defaults: Defaults,
    /// Needed by another server's devices.
    pub(super) used: BTreeSet<String>,
    /// This server's own uses, and when each was last renewed.
    pub(super) mine: BTreeMap<String, DateTime<Utc>>,
}

fn stamp(doc: &ObjectMeta, archive: u64) -> Stamp {
    (doc.size, doc.last_modified, doc.e_tag.clone(), archive)
}
fn older(meta: &ObjectMeta, than: chrono::Duration) -> bool {
    Utc::now() - meta.last_modified > than
}
pub(super) fn default_name(bundle: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("defaults/{}", hex::encode(Sha256::digest(bundle)))
}

// Use this configured origin exclusively, including on redirects. No system
// proxy, ambient AWS credentials or transparent content transformations.
#[derive(Debug)]
struct Direct(reqwest12::Client);
impl HttpConnector for Direct {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(self.0.clone()))
    }
}

fn server_id(dir: &Path) -> Result<String> {
    let path = dir.join("server-id.json");
    if let Some(bytes) = super::disk::read_if_exists(&path)? {
        let id: String = serde_json::from_slice(&bytes)?;
        ensure!(is_id(&id), "damaged server ID");
        return Ok(id);
    }
    let id = crate::random_id();
    crate::write_json(&path, &id)?;
    Ok(id)
}

fn secret(path: &str) -> Result<String> {
    // Kubernetes Secret mounts may use symlinks.
    let value = std::fs::read_to_string(path).map_err(|_| anyhow!("missing S3 credential file"))?;
    let value = value.trim();
    ensure!(
        !value.is_empty() && !value.contains(['\r', '\n', '\0']),
        "invalid S3 credential file"
    );
    Ok(value.to_string())
}

fn safe_error(_: object_store::Error) -> anyhow::Error {
    anyhow!("S3 request failed")
}

impl Bucket {
    pub(super) fn from_env(dir: &Path) -> Result<Self> {
        Self::open(dir, |name| {
            std::env::var(format!("SIDELIGHT_S3_{name}")).unwrap_or_default()
        })
    }

    fn open(dir: &Path, value: impl Fn(&str) -> String) -> Result<Self> {
        let endpoint = value("ENDPOINT");
        let parsed = url::Url::parse(&endpoint).map_err(|_| anyhow!("invalid S3 endpoint"))?;
        let allow_http = value("ALLOW_HTTP") == "true";
        ensure!(
            parsed.host().is_some()
                && (parsed.scheme() == "https" || allow_http && parsed.scheme() == "http")
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.path() == "/"
                && parsed.query().is_none()
                && parsed.fragment().is_none()
                && !endpoint.contains('@'),
            "S3 requires an HTTPS origin with no path, credentials or query"
        );
        let bucket = value("BUCKET");
        let region = value("REGION");
        let mut prefix = value("PREFIX");
        if prefix.is_empty() {
            prefix = "sidelight".into();
        }
        ensure!(
            regex::Regex::new("^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$")?.is_match(&bucket)
                && regex::Regex::new("^[a-zA-Z0-9._-]+$")?.is_match(&region),
            "provide a valid S3 region and bucket"
        );
        ensure!(
            regex::Regex::new("^[A-Za-z0-9][A-Za-z0-9._/-]{0,254}$")?.is_match(&prefix)
                && prefix.split('/').all(|s| !matches!(s, "" | "." | "..")),
            "invalid S3 prefix"
        );
        let client = reqwest12::Client::builder()
            .no_proxy()
            .redirect(reqwest12::redirect::Policy::none())
            .no_gzip()
            .no_brotli()
            .no_zstd()
            .no_deflate()
            .https_only(!allow_http)
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(REQUEST)
            .timeout(super::TRANSFER_TIMEOUT)
            .build()
            .map_err(|_| anyhow!("could not set up S3 transport"))?;
        let store = AmazonS3Builder::new()
            .with_bucket_name(bucket)
            .with_region(region)
            .with_endpoint(parsed.origin().ascii_serialization())
            .with_virtual_hosted_style_request(false)
            .with_allow_http(allow_http)
            .with_access_key_id(secret(&value("ACCESS_KEY_FILE"))?)
            .with_secret_access_key(secret(&value("SECRET_KEY_FILE"))?)
            .with_http_connector(Direct(client))
            .with_retry(RetryConfig {
                max_retries: 2,
                retry_timeout: REQUEST,
                ..Default::default()
            })
            .build()
            .map_err(safe_error)?;
        Self::new(dir, Arc::new(store), prefix)
    }

    pub(super) fn new(dir: &Path, store: Arc<dyn ObjectStore>, prefix: String) -> Result<Self> {
        Ok(Self {
            store,
            prefix,
            server: server_id(dir)?,
            seen: Mutex::default(),
        })
    }

    fn key(&self, path: &str) -> Key {
        Key::from(format!("{}/{path}", self.prefix))
    }

    async fn list(&self, folder: &str) -> Result<BTreeMap<String, ObjectMeta>> {
        let prefix = format!("{}/", self.prefix);
        let mut objects = self.store.list(Some(&self.key(folder)));
        let mut found = BTreeMap::new();
        while let Some(meta) = objects.try_next().await.map_err(safe_error)? {
            let name = meta
                .location
                .as_ref()
                .strip_prefix(&prefix)
                .ok_or_else(|| anyhow!("unexpected S3 listing"))?;
            found.insert(name.to_owned(), meta);
        }
        Ok(found)
    }

    async fn head(&self, path: &str) -> Result<Option<ObjectMeta>> {
        match self.store.head(&self.key(path)).await {
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            other => Ok(Some(other.map_err(safe_error)?)),
        }
    }

    /// Forgets deletions this server had begun when it last stopped.
    pub(super) async fn start(&self) -> Result<()> {
        for name in self.list("removing").await?.into_keys() {
            if name.ends_with(&format!("/{}", self.server)) {
                self.delete(&name).await?;
            }
        }
        Ok(())
    }

    async fn read(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let result = match self.store.get(&self.key(path)).await {
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            other => other.map_err(safe_error)?,
        };
        ensure!(result.meta.size <= MAX_DOCUMENT, "S3 metadata is too large");
        let mut parts = result.into_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = parts.try_next().await.map_err(safe_error)? {
            ensure!(
                (bytes.len() + chunk.len()) as u64 <= MAX_DOCUMENT,
                "S3 metadata is too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(Some(bytes))
    }

    async fn put(&self, path: &str, bytes: Vec<u8>) -> Result<()> {
        self.store
            .put(&self.key(path), bytes.into())
            .await
            .map_err(safe_error)?;
        Ok(())
    }

    async fn delete(&self, path: &str) -> Result<()> {
        match self.store.delete(&self.key(path)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(err) => Err(safe_error(err)),
        }
    }

    pub(super) async fn snapshot(&self) -> Result<Snapshot> {
        let objects = &self.list("").await?;
        // Without its archive, a record is one that landed late or an app
        // that is just being deleted.
        let mut ids = Vec::new();
        for key in objects.keys() {
            let id = key
                .strip_prefix("apps/")
                .and_then(|k| k.strip_suffix("/app.json"));
            if let Some(id) = id.filter(|id| is_id(id))
                && objects.contains_key(&format!("apps/{id}/app.ipa"))
            {
                ids.push(id.to_owned());
            }
        }
        let records: BTreeMap<_, _> = stream::iter(ids)
            .map(|id| async move {
                let name = format!("apps/{id}/app.json");
                let size = objects[&format!("apps/{id}/app.ipa")].size;
                let stamp = stamp(&objects[&name], size);
                let known = self.seen.lock().unwrap().records.get(&id).cloned();
                if let Some(known) = known.filter(|known| known.0 == stamp) {
                    return Ok(Some((id, known)));
                }
                let Some(bytes) = self.read(&name).await? else {
                    return Ok(None); // deleted since the listing
                };
                let rec = record(&bytes, &id, size).ok();
                if rec.is_none() {
                    eprintln!(
                        "Stored app {} is damaged and left out. Import it again.",
                        &id[..12]
                    );
                }
                Ok::<_, anyhow::Error>(Some((id, (stamp, rec))))
            })
            .buffer_unordered(8)
            .try_filter_map(async |found| Ok(found))
            .try_collect()
            .await?;
        let mut names: Vec<_> = objects.keys().cloned().collect();
        names.retain(|name| name.starts_with("defaults/"));
        let defaults: BTreeMap<_, _> = stream::iter(names)
            .map(|name| async move {
                let stamp = stamp(&objects[&name], 0);
                let known = self.seen.lock().unwrap().defaults.get(&name).cloned();
                if let Some(known) = known.filter(|known| known.0 == stamp) {
                    return Ok(Some((name, known)));
                }
                let Some(bytes) = self.read(&name).await? else {
                    return Ok(None);
                };
                // Unlike a record, it can't be left out: that would let the
                // version it protects be deleted.
                let choice: Choice = serde_json::from_slice(&bytes)?;
                ensure!(default_name(&choice.bundle_id) == name, "damaged default");
                Ok::<_, anyhow::Error>(Some((name, (stamp, choice))))
            })
            .buffer_unordered(8)
            .try_filter_map(async |found| Ok(found))
            .try_collect()
            .await?;
        let (mut used, mut mine) = (BTreeSet::new(), BTreeMap::new());
        for (key, meta) in objects {
            let part = key.strip_prefix("uses/").and_then(|k| k.split_once('/'));
            match part.filter(|(id, _)| is_id(id)) {
                Some((id, server)) if server == self.server => {
                    mine.insert(id.to_owned(), meta.last_modified);
                }
                Some((id, _)) if !older(meta, USE_KEPT) => {
                    used.insert(id.to_owned());
                }
                _ => (),
            }
        }
        let found = Snapshot {
            records: records
                .iter()
                .filter_map(|(id, (_, rec))| Some((id.clone(), rec.clone()?)))
                .collect(),
            defaults: defaults
                .values()
                .map(|(_, choice)| (choice.bundle_id.clone(), choice.id.clone()))
                .collect(),
            used,
            mine,
        };
        *self.seen.lock().unwrap() = Seen { records, defaults };
        Ok(found)
    }

    /// Call it after writing what needs the app. Waits for a deletion that is
    /// under way, then says whether the app is still there.
    async fn settled(&self, id: &str) -> Result<bool> {
        let wait = async {
            loop {
                let removing = self.list(&format!("removing/{id}")).await?;
                if removing.values().all(|meta| older(meta, REMOVING)) {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        tokio::time::timeout(SETTLE, wait)
            .await
            .map_err(|_| Rejected::Unavailable)??;
        Ok(self.head(&format!("apps/{id}/app.json")).await?.is_some()
            && self.head(&format!("apps/{id}/app.ipa")).await?.is_some())
    }

    /// Keeps every server from deleting an app that a device here needs.
    pub(super) async fn claim(&self, id: &str) -> Result<()> {
        self.renew(id).await?;
        if !self.settled(id).await? {
            let _ = self.disclaim(id).await;
            return Err(Rejected::Missing.into());
        }
        Ok(())
    }
    pub(super) async fn renew(&self, id: &str) -> Result<()> {
        self.put(&format!("uses/{id}/{}", self.server), Vec::new())
            .await
    }
    pub(super) async fn disclaim(&self, id: &str) -> Result<()> {
        self.delete(&format!("uses/{id}/{}", self.server)).await
    }
    pub(super) fn due(renewed: Option<&DateTime<Utc>>) -> bool {
        renewed.is_none_or(|at| Utc::now() - *at > RENEW_AFTER)
    }

    pub(super) async fn choose(&self, bundle: &str, id: Option<&str>) -> Result<()> {
        let name = default_name(bundle);
        let Some(id) = id else {
            return self.delete(&name).await;
        };
        let choice = Choice {
            bundle_id: bundle.into(),
            id: id.into(),
        };
        self.put(&name, serde_json::to_vec(&choice)?).await?;
        if !self.settled(id).await? {
            let _ = self.delete(&name).await;
            return Err(Rejected::Missing.into());
        }
        Ok(())
    }

    pub(super) async fn stream(&self, id: &str) -> Result<Stream> {
        let result = self
            .store
            .get(&self.key(&format!("apps/{id}/app.ipa")))
            .await
            .map_err(|error| match error {
                object_store::Error::NotFound { .. } => Rejected::Missing.into(),
                other => safe_error(other),
            })?;
        Ok(result.into_stream().map_err(safe_error).boxed())
    }

    async fn upload(&self, path: &Path, app: &App) -> Result<()> {
        let name = format!("apps/{}/app.ipa", app.id);
        let mut file = tokio::fs::File::open(path).await?;
        let mut left = app.size_bytes;
        if left <= PART as u64 {
            let mut bytes = vec![0; left as usize];
            file.read_exact(&mut bytes).await?;
            return self.put(&name, bytes).await;
        }
        // One part at a time keeps memory bounded even for a 1 GiB IPA.
        let mut multi = self
            .store
            .put_multipart(&self.key(&name))
            .await
            .map_err(safe_error)?;
        let result = tokio::time::timeout(super::TRANSFER_TIMEOUT, async {
            while left > 0 {
                let n = left.min(PART as u64);
                let mut bytes = vec![0; n as usize];
                file.read_exact(&mut bytes).await?;
                multi.put_part(bytes.into()).await.map_err(safe_error)?;
                left -= n;
            }
            multi.complete().await.map_err(safe_error)?;
            Ok::<_, anyhow::Error>(())
        })
        .await
        .unwrap_or_else(|_| Err(anyhow!("S3 upload timed out")));
        if result.is_err() {
            let _ = multi.abort().await;
        }
        result
    }

    /// Nothing is taken back on failure: another server may be adding the same
    /// app. `sweep` finds an archive that never got its record.
    pub(super) async fn publish(&self, dir: &Path, app: &App, record: Vec<u8>) -> Result<()> {
        self.upload(&dir.join("app.ipa"), app).await?;
        self.put(&format!("apps/{}/app.json", app.id), record)
            .await?;
        ensure!(self.settled(&app.id).await?, Rejected::Unavailable);
        Ok(())
    }

    /// Replaces the record of an app that is there. Lists nothing.
    pub(super) async fn describe(&self, id: &str, record: Vec<u8>) -> Result<()> {
        let name = format!("apps/{id}/app.json");
        self.put(&name, record).await?;
        if self.head(&format!("apps/{id}/app.ipa")).await?.is_none() {
            self.delete(&name).await?; // deleted meanwhile
        }
        Ok(())
    }

    /// Refuses if any server chose the app as a default, or another one needs it.
    pub(super) async fn remove(&self, id: &str) -> Result<()> {
        self.removing(id, async {
            let now = self.snapshot().await?;
            ensure!(!now.defaults.values().any(|d| d == id), Rejected::InUse);
            ensure!(!now.used.contains(id), Rejected::Pinned);
            self.delete(&format!("apps/{id}/app.json")).await?;
            self.delete(&format!("apps/{id}/app.ipa")).await
        })
        .await?;
        let _ = self.disclaim(id).await;
        Ok(())
    }

    async fn removing(&self, id: &str, work: impl Future<Output = Result<()>>) -> Result<()> {
        let marker = format!("removing/{id}/{}", self.server);
        self.put(&marker, Vec::new()).await?;
        let result = tokio::time::timeout(REMOVE_WITHIN, work)
            .await
            .unwrap_or_else(|_| Err(anyhow!("S3 deletion timed out")));
        // After a fault, a deletion can still land. The marker then stays,
        // and runs out by itself.
        if result.as_ref().err().is_none_or(|e| e.is::<Rejected>()) {
            self.delete(&marker).await?;
        }
        result
    }

    /// Clears what interrupted uploads and servers that are gone left behind.
    pub(super) async fn sweep(&self, orphan_after: chrono::Duration) -> Result<()> {
        let objects = self.list("").await?;
        for (name, meta) in &objects {
            let gone = name.starts_with("uses/") && older(meta, USE_KEPT)
                || name.starts_with("removing/") && older(meta, orphan_after);
            if gone {
                self.delete(name).await?;
            }
            let archive = name
                .strip_prefix("apps/")
                .and_then(|n| n.strip_suffix("/app.ipa"))
                .filter(|id| is_id(id));
            let Some(id) = archive else { continue };
            let record = format!("apps/{id}/app.json");
            if objects.contains_key(&record) || !older(meta, orphan_after) {
                continue;
            }
            self.removing(id, async {
                // It may have been uploaded again since the listing.
                let still = self
                    .head(name)
                    .await?
                    .is_some_and(|m| older(&m, orphan_after));
                if still && self.head(&record).await?.is_none() {
                    self.delete(name).await?;
                }
                Ok(())
            })
            .await?;
        }
        Ok(())
    }
}
