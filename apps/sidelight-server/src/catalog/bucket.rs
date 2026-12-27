//! S3 and S3-compatible endpoints. A marker protects each two-object change.
//! app.json is its commit point, so startup can finish a crashed operation.
use super::{App, MAX_DOCUMENT, Records, Rejected, Stream, disk, is_id, record};
use anyhow::{Result, anyhow, bail, ensure};
use futures::{StreamExt, TryStreamExt, stream};
use object_store::{
    ClientOptions, ObjectStore, RetryConfig,
    aws::AmazonS3Builder,
    client::{HttpClient, HttpConnector},
    path::Path as Key,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const PART: usize = 8 << 20;
const REQUEST: Duration = Duration::from_secs(60);

pub(super) struct Bucket {
    store: Arc<dyn ObjectStore>,
    prefix: String,
    writer: String,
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

fn writer_id(dir: &Path) -> Result<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    if let Some(bytes) = disk::read_if_exists(&dir.join("writer-id"))? {
        ensure!(
            bytes.len() == 26 && bytes.iter().all(|b| ALPHABET.contains(b)),
            "damaged writer ID"
        );
        return Ok(String::from_utf8(bytes)?);
    }
    let id: String = rand::random::<[u8; 26]>()
        .iter()
        .map(|n| ALPHABET[(n & 31) as usize] as char)
        .collect();
    disk::replace(dir, "writer-id", id.as_bytes())?;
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
        let value = |name: &str| std::env::var(format!("SIDELIGHT_S3_{name}")).unwrap_or_default();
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
            writer: format!("writers/{}", writer_id(dir)?),
        })
    }

    fn key(&self, path: &str) -> Key {
        Key::from(format!("{}/{path}", self.prefix))
    }

    async fn list(&self, folder: &str) -> Result<BTreeMap<String, u64>> {
        let prefix = format!("{}/", self.prefix);
        let mut objects = self.store.list(Some(&self.key(folder)));
        let mut found = BTreeMap::new();
        while let Some(meta) = objects.try_next().await.map_err(safe_error)? {
            let name = meta
                .location
                .as_ref()
                .strip_prefix(&prefix)
                .ok_or_else(|| anyhow!("unexpected S3 listing"))?;
            found.insert(name.to_owned(), meta.size);
        }
        Ok(found)
    }

    pub(super) async fn acquire(&self) -> Result<()> {
        self.put(&self.writer, Vec::new()).await?;
        let mut writers = self.list("writers").await?;
        ensure!(
            writers.remove(&self.writer).is_some(),
            "could not confirm the S3 writer marker"
        );
        if !writers.is_empty() {
            let known: Vec<_> = writers
                .keys()
                .filter(|s| {
                    s.strip_prefix("writers/").is_some_and(|id| {
                        id.len() == 26
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
                    })
                })
                .collect();
            bail!("S3 prefix is in use or has a stale writer marker: {known:?}");
        }
        Ok(())
    }

    pub(super) async fn release(&self) -> Result<()> {
        self.delete(&self.writer).await
    }

    pub(super) async fn read(&self, path: &str) -> Result<Option<Vec<u8>>> {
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

    pub(super) async fn put(&self, path: &str, bytes: Vec<u8>) -> Result<()> {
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

    pub(super) async fn load(&self) -> Result<Records> {
        let mut sizes = self.list("").await?;
        let interrupted: Vec<_> = sizes
            .keys()
            .filter_map(|key| key.strip_prefix("incoming/"))
            .filter(|id| is_id(id))
            .map(str::to_owned)
            .collect();
        for id in interrupted {
            if !sizes.contains_key(&format!("apps/{id}/app.json")) {
                let path = format!("apps/{id}/app.ipa");
                self.delete(&path).await?;
                sizes.remove(&path);
            }
            self.delete(&format!("incoming/{id}")).await?;
        }
        let ids: BTreeSet<_> = sizes
            .keys()
            .filter_map(|key| {
                let (id, file) = key.strip_prefix("apps/")?.split_once('/')?;
                (is_id(id) && matches!(file, "app.ipa" | "app.json")).then(|| id.to_owned())
            })
            .collect();
        let sizes = &sizes;
        stream::iter(ids)
            .map(|id| async move {
                // A write of the record that timed out here can still land
                // after its archive was deleted. Not worth refusing to start.
                let Some(size) = sizes.get(&format!("apps/{id}/app.ipa")) else {
                    eprintln!(
                        "App {} has a record in S3 but no IPA. Leaving it out of the library.",
                        &id[..12]
                    );
                    return Ok(None);
                };
                let bytes = self
                    .read(&format!("apps/{id}/app.json"))
                    .await?
                    .ok_or_else(|| anyhow!("stored metadata is missing"))?;
                let app = record(&bytes, &id, *size)?;
                Ok::<_, anyhow::Error>(Some((id, app)))
            })
            .buffer_unordered(8)
            .try_filter_map(async |found| Ok(found))
            .try_collect()
            .await
    }

    pub(super) async fn stream(&self, id: &str) -> Result<Stream> {
        let result = self
            .store
            .get(&self.key(&format!("apps/{id}/app.ipa")))
            .await
            .map_err(safe_error)?;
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

    pub(super) async fn publish(
        &self,
        dir: &Path,
        app: &App,
        record: Vec<u8>,
        still: impl Fn() -> bool,
    ) -> Result<()> {
        let id = &app.id;
        self.put(&format!("incoming/{id}"), Vec::new()).await?;
        let result = async {
            self.upload(&dir.join("app.ipa"), app).await?;
            ensure!(still(), Rejected::SignedOut);
            self.put(&format!("apps/{id}/app.json"), record).await
        }
        .await;
        if let Err(e) = result {
            let _ = self.erase(id).await;
            return Err(e);
        }
        // If this fails, startup sees app.json and keeps the finished upload.
        let _ = self.delete(&format!("incoming/{id}")).await;
        Ok(())
    }

    async fn erase(&self, id: &str) -> Result<()> {
        self.delete(&format!("apps/{id}/app.json")).await?;
        self.delete(&format!("apps/{id}/app.ipa")).await?;
        self.delete(&format!("incoming/{id}")).await
    }

    pub(super) async fn remove(&self, id: &str) -> Result<()> {
        self.put(&format!("incoming/{id}"), Vec::new()).await?;
        self.erase(id).await
    }
}
