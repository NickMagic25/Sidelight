//! A single trial device. Its identity belongs to the server even with zero apps.
use super::Result;
use idevice::remote_pairing::RpPairingFile;
use plist::{Dictionary, Value};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Both device types use the original path so upgrades keep existing pairings.
pub const RECORD: &str = "ipad.plist";
const INVALID: &str = "invalid enrollment record";
const PRIVATE: &str = "use a private directory you own (mode 0700)";

// Refuse shared paths instead of changing permissions on an owner directory.
fn private(metadata: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}

pub fn directory(dir: &Path) -> Result<()> {
    let meta = dir.symlink_metadata().map_err(|_| PRIVATE)?;
    if !meta.is_dir() || !private(&meta) {
        return Err(PRIVATE);
    }
    Ok(())
}

pub fn vacant(dir: &Path) -> Result<()> {
    directory(dir)?;
    match dir.join(RECORD).symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err("cannot start enrollment here, use a fresh private directory"),
    }
}

pub fn valid_device(id: &str) -> bool {
    if let Some((left, right)) = id.split_once('-') {
        left.len() == 8
            && right.len() == 16
            && left
                .bytes()
                .chain(right.bytes())
                .all(|b| b.is_ascii_hexdigit())
    } else {
        matches!(id.len(), 24 | 40) && id.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

pub fn save(dir: &Path, id: &str, pairing: &RpPairingFile) -> Result<()> {
    const FAILED: &str = "could not save the confirmed enrollment without replacing data";
    vacant(dir)?;
    if !valid_device(id) {
        return Err(INVALID);
    }
    let mut record = Dictionary::new();
    record.insert("device".into(), Value::String(id.into()));
    record.insert("pairing".into(), Value::Data(pairing.to_bytes()));
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, &record).map_err(|_| FAILED)?;
    write_once(dir, RECORD, &bytes).map_err(|_| FAILED)
}

/// `bytes` whole on the disk, private and not yet named.
fn written(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    const FAILED: &str = "cannot write a private record";
    directory(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| FAILED)?;
    tmp.write_all(bytes).map_err(|_| FAILED)?;
    tmp.as_file().sync_all().map_err(|_| FAILED)?;
    Ok(tmp)
}

pub(super) fn write_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    const FAILED: &str = "cannot create a private record without replacing data";
    let tmp = written(dir, bytes)?;
    tmp.persist_noclobber(dir.join(name)).map_err(|_| FAILED)?;
    Ok(())
}

/// Puts a record in the place of an earlier one: a crash leaves one or the other.
pub(super) fn replace(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let tmp = written(dir, bytes)?;
    tmp.persist(dir.join(name))
        .map_err(|_| "cannot replace a private record")?;
    sync(dir)
}

pub(super) fn sync(dir: &Path) -> Result<()> {
    let synced = fs::File::open(dir).and_then(|dir| dir.sync_all());
    synced.map_err(|_| "cannot save a private directory")
}

pub(super) fn read_private(dir: &Path, name: &str, limit: u64) -> Result<Vec<u8>> {
    directory(dir)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(name))
        .map_err(|_| "no readable enrollment")?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || !private(&meta) || meta.nlink() != 1 || meta.len() > limit {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(INVALID);
    }
    Ok(bytes)
}

pub fn load(dir: &Path) -> Result<(String, RpPairingFile)> {
    let bytes = read_private(dir, RECORD, 16384)?;
    let record: Dictionary = plist::from_bytes(&bytes).map_err(|_| INVALID)?;
    let id = record
        .get("device")
        .and_then(Value::as_string)
        .filter(|id| valid_device(id))
        .ok_or(INVALID)?;
    let data = record
        .get("pairing")
        .and_then(Value::as_data)
        .ok_or(INVALID)?;
    let pairing = RpPairingFile::from_bytes(data).map_err(|_| INVALID)?;
    Ok((id.into(), pairing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn another_process_can_load_the_record_without_the_bridge() {
        const CHILD: &str = "SIDELIGHT_ENROLL_CHILD_TEST";
        let id = "00000000-1111111111111111";
        if std::env::var_os(CHILD).is_some() {
            let (expected, _) = load(Path::new(".")).unwrap();
            assert_eq!(expected, id);
            return;
        }
        let dir = super::super::scratch().unwrap();
        save(dir.path(), id, &RpPairingFile::generate("offline-child")).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(CHILD, "1")
            .current_dir(dir.path())
            .args([
                "--exact",
                "unix::state::tests::another_process_can_load_the_record_without_the_bridge",
            ])
            .output()
            .unwrap();
        assert!(child.status.success());
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }

    #[test]
    fn private_single_record_survives_restart_and_refuses_replacement() {
        let dir = super::super::scratch().unwrap();
        let path = dir.path().join("ipad.plist");
        let id = "00000000-1111111111111111";
        let first = RpPairingFile::generate("test-a");
        save(dir.path(), id, &first).unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(save(dir.path(), id, &RpPairingFile::generate("test-b")).is_err());
        let (expected, saved) = load(dir.path()).unwrap();
        assert_eq!(expected, id);
        assert_eq!(saved.public_key_bytes(), first.public_key_bytes());
        let other = super::super::scratch().unwrap();
        symlink(&path, other.path().join(RECORD)).unwrap();
        assert!(load(other.path()).is_err());
        assert!(save(other.path(), id, &first).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load(dir.path()).is_err());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(directory(dir.path()).is_err());
    }
}
