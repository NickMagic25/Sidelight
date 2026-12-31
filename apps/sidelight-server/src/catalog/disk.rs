use super::{App, MAX_DOCUMENT, Record, Records, is_id, record};
use anyhow::{Result, ensure};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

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

/// The library's own folder, and the one for files on their way in. Only with a
/// bucket can those be on another disk: a local library renames them into place.
pub(super) fn prepare(
    root: &Path,
    remote: bool,
    scratch: Option<&Path>,
) -> Result<(PathBuf, PathBuf)> {
    let base = root.join("catalog");
    ensure_dir(&base)?;
    let dir = base.join(if remote { "s3" } else { "library" });
    ensure_dir(&dir)?;
    if !remote {
        ensure_dir(&dir.join("apps"))?;
    }
    let incoming = scratch.filter(|_| remote).unwrap_or(&dir).join("incoming");
    if incoming.try_exists()? {
        ensure!(
            incoming.symlink_metadata()?.is_dir(),
            "invalid incoming folder"
        );
        fs::remove_dir_all(&incoming)?;
    }
    ensure_dir(&incoming)?;
    Ok((dir, incoming))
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
        if let Some(rec) = load_one(&item.path(), &id)? {
            records.insert(id, rec);
        } else {
            // The others, and every device's refreshes, go on without it.
            eprintln!(
                "Stored app {} is damaged and left out. Import it again.",
                &id[..12]
            );
        }
    }
    Ok(records)
}

/// None: a file is missing, or they disagree. An error: a link, or storage that can't be read.
fn load_one(folder: &Path, id: &str) -> Result<Option<Record>> {
    let file = match folder.join("app.ipa").symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    ensure!(file.is_file(), "invalid archive");
    let details = read_if_exists(&folder.join("app.json"))?;
    Ok(details.and_then(|bytes| record(&bytes, id, file.len()).ok()))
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
    let path = dir.join(name);
    crate::saving(&dir.join("incoming"), || {
        let mut f = tempfile::NamedTempFile::new_in(dir.join("incoming"))?;
        f.write_all(bytes)?;
        f.as_file().sync_all()?;
        f.persist(&path)?;
        sync(path.parent().unwrap())
    })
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
    // Only a damaged one, left out of the library, can be there still.
    if dest.symlink_metadata().is_ok() {
        remove(dir, id)?;
    }
    fs::rename(stage.path(), &dest)?;
    if let Err(error) = sync(&apps) {
        fs::rename(dest, stage.path())?;
        return Err(error);
    }
    Ok(())
}

// The atomic rename commits the deletion. A crash before cleanup leaves
// only the copy under incoming, which the next startup reclaims. It makes
// no folder of its own, as full storage would refuse one, and some
// file systems need the spare room even for the rename.
pub(super) fn remove(dir: &Path, id: &str) -> Result<()> {
    let trash = dir.join("incoming").join(crate::random_id());
    let apps = dir.join("apps");
    crate::saving(&trash, || Ok(fs::rename(apps.join(id), &trash)?))?;
    if sync(&apps).is_err() || fs::remove_dir_all(trash).is_err() {
        eprintln!("Catalog deletion committed. Check storage before restarting.");
    }
    Ok(())
}

/// Where an archive is, never through a link.
pub(super) fn file(dir: &Path, id: &str) -> Result<PathBuf> {
    let parent = dir.join("apps").join(id);
    ensure!(
        parent.symlink_metadata()?.is_dir(),
        "invalid archive directory"
    );
    let path = parent.join("app.ipa");
    ensure!(path.symlink_metadata()?.is_file(), "invalid archive");
    Ok(path)
}

pub(super) async fn open_archive(dir: &Path, app: &App) -> Result<tokio::fs::File> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(file(dir, &app.id)?)
        .await?;
    ensure!(
        file.metadata().await?.len() == app.size_bytes,
        "archive changed"
    );
    Ok(file)
}
