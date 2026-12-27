use super::{App, MAX_DOCUMENT, Records, Stream, is_id, record};
use anyhow::{Result, ensure};
use futures::{StreamExt, TryStreamExt};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tokio_util::io::ReaderStream;

fn ensure_dir(dir: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => sync(dir.parent().unwrap())?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            ensure!(dir.symlink_metadata()?.is_dir(), "not a private directory")
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub(super) fn prepare(root: &Path, remote: bool) -> Result<PathBuf> {
    let (base, name) = if remote {
        ("staging", "s3-staging")
    } else {
        ("catalog", "library")
    };
    let base = root.join(base);
    ensure_dir(&base)?;
    let dir = base.join(name);
    ensure_dir(&dir)?;
    if !remote {
        ensure_dir(&dir.join("apps"))?;
    }
    let incoming = dir.join("incoming");
    if incoming.try_exists()? {
        ensure!(
            incoming.symlink_metadata()?.is_dir(),
            "invalid incoming folder"
        );
        fs::remove_dir_all(&incoming)?;
    }
    ensure_dir(&incoming)?;
    Ok(dir)
}

fn sync(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

pub(super) fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match path.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    ensure!(
        meta.is_file() && meta.len() <= MAX_DOCUMENT,
        "invalid document"
    );
    let mut f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .take(MAX_DOCUMENT + 1);
    let mut data = Vec::new();
    f.read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_DOCUMENT, "document too large");
    Ok(Some(data))
}

pub(super) fn load(dir: &Path) -> Result<Records> {
    let mut records = Records::new();
    for item in fs::read_dir(dir.join("apps"))? {
        let item = item?;
        let id = item.file_name().to_string_lossy().into_owned();
        if !is_id(&id) {
            continue;
        }
        ensure!(item.file_type()?.is_dir(), "invalid library folder");
        let file = item.path().join("app.ipa").symlink_metadata()?;
        ensure!(file.is_file(), "invalid archive");
        let bytes = read_if_exists(&item.path().join("app.json"))?
            .ok_or_else(|| anyhow::anyhow!("missing archive metadata"))?;
        let rec = record(&bytes, &id, file.len())?;
        records.insert(id, rec);
    }
    Ok(records)
}

pub(super) async fn create(path: &Path) -> Result<tokio::fs::File> {
    Ok(tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .await?)
}

pub(super) fn replace(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(dir.join("incoming"))?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    let path = dir.join(name);
    f.persist(&path)?;
    sync(path.parent().unwrap())
}

pub(super) fn publish(dir: &Path, stage: TempDir, id: &str, bytes: &[u8]) -> Result<()> {
    let mut f = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(stage.path().join("app.json"))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    sync(stage.path())?;
    let apps = dir.join("apps");
    let dest = apps.join(id);
    fs::rename(stage.path(), &dest)?;
    if let Err(error) = sync(&apps) {
        fs::rename(dest, stage.path())?;
        return Err(error);
    }
    Ok(())
}

// The atomic rename commits the deletion. A crash before cleanup leaves
// only the copy under incoming, which the next startup reclaims.
pub(super) fn remove(dir: &Path, id: &str) -> Result<()> {
    let trash = TempDir::new_in(dir.join("incoming"))?;
    let apps = dir.join("apps");
    fs::rename(apps.join(id), trash.path().join("removed"))?;
    if sync(&apps).is_err() || trash.close().is_err() {
        eprintln!("Catalog deletion committed. Check storage before restarting.");
    }
    Ok(())
}

async fn open(dir: &Path, id: &str) -> Result<tokio::fs::File> {
    let parent = dir.join("apps").join(id);
    ensure!(
        parent.symlink_metadata()?.is_dir(),
        "invalid archive directory"
    );
    let path = parent.join("app.ipa");
    ensure!(path.symlink_metadata()?.is_file(), "invalid archive");
    Ok(tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .await?)
}

pub(super) async fn open_archive(dir: &Path, app: &App) -> Result<tokio::fs::File> {
    let file = open(dir, &app.id).await?;
    ensure!(
        file.metadata().await?.len() == app.size_bytes,
        "archive changed"
    );
    Ok(file)
}

pub(super) async fn stream(dir: &Path, id: &str) -> Result<Stream> {
    Ok(
        ReaderStream::with_capacity(open(dir, id).await?, 128 * 1024)
            .map_err(anyhow::Error::from)
            .boxed(),
    )
}
