//! Signing certificates the deployment mounts, such as from Kubernetes Secrets, instead of ones uploaded to the page.
//! Each folder holds one: a `.p12`, its `password` and its `.mobileprovision` profiles. They get the same checks as an
//! upload and are opened into a folder of their own, which the Helm chart keeps in memory. A changed one replaces the old.
use super::{Asset, inspect, private_upload};
use crate::{AppState, private_dir};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;

const EVERY: Duration = Duration::from_secs(60);
const PROFILES: usize = 64;
const SMALL: u64 = 1 << 20;
const OPENED: &str = "opened-certificates";
/// Refusals that the same files could get past on another try.
const PASSING: [&str; 3] = ["storage_unavailable", "internal_error", "no_space"];

#[derive(Default)]
pub struct Mounted {
    source: Option<PathBuf>,
    opened: PathBuf,
    known: Mutex<BTreeMap<String, Known>>,
}

/// What came of a folder the last time its files changed.
#[derive(Default)]
struct Known {
    seen: Option<[u8; 32]>,
    said: Option<String>,
    open: Option<Open>,
}

struct Open {
    asset: Asset,
    /// Holds one folder, named by the ID. Goes once nothing uses it, so a job keeps the one it started with.
    dir: Arc<TempDir>,
}

struct Files {
    p12: Vec<u8>,
    password: Vec<u8>,
    profiles: Vec<Vec<u8>>,
}

impl Mounted {
    /// Forgets what an earlier run opened. `work`: a folder that may be lost at any restart, best kept in memory.
    /// `usual`: where that is when nobody chooses, which an earlier run may have used.
    pub fn prepare(source: Option<PathBuf>, work: Option<PathBuf>, usual: &Path) -> Result<Self> {
        let work = work.unwrap_or_else(|| usual.to_owned());
        if let Some(source) = &source {
            ensure!(
                source.is_absolute() && source.is_dir(),
                "expected a folder of certificates"
            );
            // The signer runs elsewhere, and refuses every job if it is told a relative one.
            ensure!(work.is_absolute(), "expected a full path to work in");
            for name in folders(source).filter(|name| !plain(name)) {
                eprintln!(
                    "The mounted certificate folder {name:?} is passed over: use up to 63 letters, digits, - _ or ."
                );
            }
        }
        let opened = work.join(OPENED);
        for old in [usual.join(OPENED), opened.clone()] {
            match fs::remove_dir_all(&old) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    let needed = source.is_some() && old == opened;
                    ensure!(!needed, "can't clear {}: {e}", old.display());
                    eprintln!(
                        "Certificates opened earlier are still in {}: {e}",
                        old.display()
                    );
                }
                _ => (),
            }
        }
        if source.is_some() {
            private_dir(&opened)?;
            owner_only(&opened)?;
        }
        Ok(Self {
            source,
            opened,
            known: Mutex::default(),
        })
    }

    pub(super) fn list(&self) -> Vec<Asset> {
        let known = self.known.lock().unwrap();
        let open = known.values().filter_map(|k| k.open.as_ref());
        open.map(|open| open.asset.clone()).collect()
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.list().iter().any(|a| a.id == id)
    }

    /// The folder the signer finds this certificate in, by its ID. It stays as it is for as long as this is held.
    pub fn hold(&self, id: &str) -> Option<Arc<TempDir>> {
        let known = self.known.lock().unwrap();
        let mut open = known.values().filter_map(|k| k.open.as_ref());
        open.find(|open| open.asset.id == id)
            .map(|open| open.dir.clone())
    }

    /// Whether one that is set up can't be used yet. Which ID it would have isn't known until it opens.
    pub(super) fn waiting(&self) -> bool {
        let Some(source) = &self.source else {
            return false;
        };
        let known = self.known.lock().unwrap();
        let open = |name: &String| known.get(name).is_some_and(|k| k.open.is_some());
        names(source).iter().any(|name| !open(name))
    }

    /// Looks at every folder once. A certificate that can't be used leaves the one before it in place.
    async fn look<F: Future<Output = Result<Asset, String>>>(&self, check: impl Fn(PathBuf) -> F) {
        let Some(source) = &self.source else { return };
        for name in names(source) {
            let read = read(&source.join(&name));
            let seen = match &read {
                Ok(files) => digest(files),
                Err(code) => Sha256::digest(code).into(),
            };
            if (self.known.lock().unwrap().get(&name)).is_some_and(|k| k.seen == Some(seen)) {
                continue;
            }
            let opened = match read {
                Ok(files) => self.open(&name, &files, &check).await,
                Err(code) => Err(code.to_owned()),
            };
            let mut known = self.known.lock().unwrap();
            let known = known.entry(name.clone()).or_default();
            match opened {
                Ok(open) => {
                    println!("The mounted certificate {name} is ready.");
                    *known = Known {
                        seen: Some(seen),
                        said: None,
                        open: Some(open),
                    };
                }
                Err(said) => {
                    if !PASSING.contains(&said.as_str()) {
                        known.seen = Some(seen);
                    }
                    if known.said.as_ref() != Some(&said) {
                        let kept = match known.open {
                            Some(_) => " The one before it stays in use.",
                            None => "",
                        };
                        eprintln!("The mounted certificate {name} can't be used: {said}.{kept}");
                        known.said = Some(said);
                    }
                }
            }
        }
    }

    async fn open<F: Future<Output = Result<Asset, String>>>(
        &self,
        name: &str,
        files: &Files,
        check: impl Fn(PathBuf) -> F,
    ) -> Result<Open, String> {
        let unsaved = |_| "storage_unavailable".to_owned();
        let dir = private_upload(&self.opened).map_err(unsaved)?;
        let new = dir.path().join("new");
        private_dir(&new).map_err(|_| "storage_unavailable")?;
        let put = |name: &str, bytes: &[u8]| write(&new.join(name), bytes).map_err(unsaved);
        put("certificate.p12", &files.p12)?;
        put("password", &files.password)?;
        for (i, profile) in files.profiles.iter().enumerate() {
            put(&format!("{i}.mobileprovision"), profile)?;
        }
        let mut asset = check(new.clone()).await?;
        // The same for a renewed certificate, so what was signed with it still finds it. Not for another team's.
        let team = asset.team_id.as_deref().unwrap_or_default();
        asset.id = hex::encode(Sha256::digest(format!("mounted\0{name}\0{team}")));
        asset.mounted = true;
        fs::rename(&new, dir.path().join(&asset.id)).map_err(unsaved)?;
        Ok(Open {
            asset,
            dir: Arc::new(dir),
        })
    }
}

/// Opens them all, before the first job.
pub async fn load(s: &AppState) {
    let check = |dir: PathBuf| async move { inspect(&dir, "certificate", "certificate.p12").await };
    s.mounted.look(check).await;
}

/// Follows changes, such as a renewed Secret.
pub async fn follow(s: crate::Shared) {
    while s.mounted.source.is_some() {
        tokio::time::sleep(EVERY).await;
        load(&s).await;
    }
}

/// Without the hidden ones Kubernetes keeps its versions in.
fn folders(source: &Path) -> impl Iterator<Item = String> {
    let entries = fs::read_dir(source).into_iter().flatten().flatten();
    entries
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
}

fn plain(name: &str) -> bool {
    name.len() <= 63 && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn names(source: &Path) -> Vec<String> {
    let mut names: Vec<_> = folders(source).filter(|name| plain(name)).collect();
    names.sort();
    names
}

/// Kubernetes swaps `..data`, which each file is a link through. All are read from one version, or read again.
fn read(folder: &Path) -> Result<Files, &'static str> {
    let version = || fs::canonicalize(folder.join("..data")).ok();
    for _ in 0..3 {
        let now = version();
        let files = read_from(now.as_deref().unwrap_or(folder));
        if version() == now {
            return files;
        }
    }
    Err("storage_unavailable")
}

fn read_from(folder: &Path) -> Result<Files, &'static str> {
    // One left out could be a profile an app needs.
    let entries = fs::read_dir(folder).and_then(|entries| entries.collect::<Result<Vec<_>, _>>());
    let mut names: Vec<_> = entries
        .map_err(|_| "storage_unavailable")?
        .into_iter()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    let bytes = |name: &String, max: u64| {
        let mut bytes = Vec::new();
        let file = open_plain(&folder.join(name)).map_err(|_| "storage_unavailable")?;
        let read = file.take(max + 1).read_to_end(&mut bytes);
        read.map_err(|_| "storage_unavailable")?;
        match bytes.len() as u64 > max {
            true => Err("too_large"),
            false => Ok(bytes),
        }
    };
    let ending = |end: &'static str| {
        let matches = move |name: &&String| name.to_ascii_lowercase().ends_with(end);
        names.iter().filter(matches).collect::<Vec<_>>()
    };
    let p12 = match ending(".p12")[..] {
        [one] => bytes(one, SMALL)?,
        [] => return Err("p12_missing"),
        _ => return Err("p12_repeated"),
    };
    let profiles = ending(".mobileprovision");
    if !(1..=PROFILES).contains(&profiles.len()) {
        return Err("profile_missing");
    }
    let profiles = profiles.into_iter().map(|name| bytes(name, SMALL));
    let profiles = profiles.collect::<Result<_, _>>()?;
    let mut password = match names.iter().find(|name| *name == "password") {
        Some(name) => bytes(name, 4096)?,
        None => vec![],
    };
    // Editors and shells end a file with a new line.
    while password.last().is_some_and(|b| b"\r\n".contains(b)) {
        password.pop();
    }
    Ok(Files {
        p12,
        password,
        profiles,
    })
}

/// Opens only a real file: reading a pipe could wait for ever.
fn open_plain(path: &Path) -> std::io::Result<File> {
    let mut o = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK);
    }
    let file = o.read(true).open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(std::io::ErrorKind::InvalidInput.into()),
    }
}

fn digest(files: &Files) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in [&files.p12, &files.password]
        .into_iter()
        .chain(&files.profiles)
    {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut o = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.write(true).create_new(true).open(path)?.write_all(bytes)
}

/// Also clears the group bit a Kubernetes volume hands down.
fn owner_only(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("can't make {} private", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::valid_id;
    use std::cell::Cell;

    /// Mounts files as Kubernetes does, through a hidden folder that is swapped whole.
    fn mount(folder: &Path, version: &str, files: &[(&str, &str)]) {
        fs::create_dir_all(folder.join(version)).unwrap();
        for (name, bytes) in files {
            fs::write(folder.join(version).join(name), bytes).unwrap();
        }
        let data = folder.join("..data");
        let _ = fs::remove_file(&data);
        std::os::unix::fs::symlink(version, data).unwrap();
        for (name, _) in files {
            let _ = fs::remove_file(folder.join(name));
            let to = Path::new("..data").join(name);
            std::os::unix::fs::symlink(to, folder.join(name)).unwrap();
        }
    }

    /// Stands in for the helper: the password is right, and the .p12 names the team.
    async fn check(dir: PathBuf) -> Result<Asset, String> {
        let read = |name| fs::read_to_string(dir.join(name)).unwrap();
        if read("password") != "pw" {
            return Err("password_wrong".into());
        }
        Ok(Asset {
            id: String::new(),
            name: read("0.mobileprovision"),
            kind: "certificate".into(),
            team_id: Some(read("certificate.p12")),
            expires_at: None,
            mounted: false,
        })
    }

    #[tokio::test]
    async fn a_mounted_certificate_follows_its_files_and_outlives_a_bad_change() {
        let root = tempfile::tempdir().unwrap();
        let (source, work) = (root.path().join("mounted"), root.path().join("work"));
        fs::create_dir_all(&work).unwrap();
        let folder = source.join("work");
        let files = |team: &'static str, password: &'static str, profile: &'static str| {
            [
                ("any-name.p12", team),
                ("password", password),
                ("all.mobileprovision", profile),
            ]
        };
        mount(&folder, "..1", &files("TEAM", "pw\n", "first"));
        let leftover = work.join("opened-certificates/old");
        fs::create_dir_all(&leftover).unwrap();
        let mounted = Mounted::prepare(Some(source.clone()), None, &work).unwrap();
        assert!(!leftover.exists() && mounted.waiting());

        let checks = Cell::new(0);
        let counted = |dir| {
            checks.set(checks.get() + 1);
            check(dir)
        };
        let now = || mounted.list().pop().unwrap();
        let left = || fs::read_dir(&mounted.opened).unwrap().count();
        mounted.look(&counted).await;
        let first = now();
        assert!(first.mounted && valid_id(&first.id) && mounted.has(&first.id));
        assert!(!mounted.waiting());
        mounted.look(&counted).await;
        assert_eq!(checks.get(), 1, "unchanged files aren't opened again");

        // A bad change is tried once, and the certificate before it stays.
        mount(&folder, "..2", &files("TEAM", "wrong", "second"));
        mounted.look(&counted).await;
        mounted.look(&counted).await;
        assert_eq!((checks.get(), left()), (2, 1));
        assert!(now().name == "first" && !mounted.waiting());

        // One that may pass is tried again with the same files.
        mount(&folder, "..3", &files("TEAM", "pw", "third"));
        mounted.look(|_| async { Err("no_space".to_owned()) }).await;
        assert!(now().name == "first" && mounted.hold(&first.id).is_some());

        // A renewed one keeps its ID. A job that began with the one before it still has that, until it ends.
        let job = mounted.hold(&first.id).unwrap();
        let profile = |dir: &TempDir| {
            fs::read_to_string(dir.path().join(&first.id).join("0.mobileprovision")).unwrap()
        };
        mounted.look(&counted).await;
        assert_eq!((&*now().name, &now().id), ("third", &first.id));
        assert_eq!(profile(&job), "first");
        assert_eq!(profile(&mounted.hold(&first.id).unwrap()), "third");
        assert_eq!(left(), 2);
        drop(job);
        assert_eq!(left(), 1);

        // Another team's is another certificate.
        mount(&folder, "..4", &files("OTHER", "pw", "fourth"));
        mounted.look(&counted).await;
        assert!(now().id != first.id && mounted.hold(&first.id).is_none());
        assert_eq!(left(), 1);

        // Another that can't be opened is waited for, until its folder is gone.
        mount(&source.join("bad"), "..1", &files("TEAM", "wrong", "bad"));
        mounted.look(&counted).await;
        assert!(mounted.waiting() && mounted.list().len() == 1);
        fs::remove_dir_all(source.join("bad")).unwrap();
        assert!(!mounted.waiting());
    }

    #[test]
    fn files_come_from_one_version_and_a_pipe_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let files = [("a.p12", "new"), ("a.mobileprovision", "new")];
        mount(root.path(), "..1", &files);
        // Half-way through a change, a link of the version before can still be there.
        fs::write(root.path().join("b.p12"), "old").unwrap();
        assert_eq!(read(root.path()).unwrap().p12, b"new");

        let pipe = root.path().join("..1/password");
        let path = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: a valid path that nothing else uses.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        assert_eq!(read(root.path()).err(), Some("storage_unavailable"));
    }

    #[test]
    fn a_folder_needs_one_p12_and_a_profile() {
        let root = tempfile::tempdir().unwrap();
        let put = |name: &str, bytes: &[u8]| fs::write(root.path().join(name), bytes).unwrap();
        let refused = || read(root.path()).err();
        assert_eq!(refused(), Some("p12_missing"));
        put("a.p12", b"a");
        assert_eq!(refused(), Some("profile_missing"));
        put("a.mobileprovision", b"a");
        put("notes.txt", b"passed over");
        let files = read(root.path()).unwrap();
        assert!(files.password.is_empty() && files.profiles.len() == 1);
        put("b.P12", b"b");
        assert_eq!(refused(), Some("p12_repeated"));
        fs::remove_file(root.path().join("b.P12")).unwrap();
        put("b.mobileprovision", &vec![0; SMALL as usize + 1]);
        assert_eq!(refused(), Some("too_large"));
    }

    #[test]
    fn nothing_mounted_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        let opened = root.path().join("opened-certificates");
        fs::create_dir(&opened).unwrap();
        let mounted = Mounted::prepare(None, None, root.path()).unwrap();
        assert!(!mounted.waiting() && !opened.exists());
        for source in [root.path().join("none"), "relative".into()] {
            assert!(Mounted::prepare(Some(source), None, root.path()).is_err());
        }
        let source = || Some(root.path().join("source"));
        fs::create_dir(source().unwrap()).unwrap();
        assert!(Mounted::prepare(source(), Some("relative".into()), root.path()).is_err());
        // Nor does choosing another folder to work in.
        fs::create_dir(&opened).unwrap();
        let memory = root.path().join("memory");
        fs::create_dir(&memory).unwrap();
        Mounted::prepare(source(), Some(memory.clone()), root.path()).unwrap();
        assert!(!opened.exists() && memory.join(OPENED).is_dir());
    }
}
