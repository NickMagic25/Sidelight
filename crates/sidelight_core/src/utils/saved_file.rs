//! Saving a file whole, as private as a sign-in needs.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use std::{fs, io, thread};

use serde::de::DeserializeOwned;

use super::write_private;

/// One read or save at a time: a file written over is half there for a moment.
fn held() -> MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads a file `replace_file` saves, never part way through this program's own save.
pub fn read_whole(file: &Path) -> io::Result<Vec<u8>> {
    let _held = held();
    fs::read(file)
}

/// A saved JSON file, as `read_or_set_aside` found it.
#[derive(Debug)]
pub enum Saved<T> {
    Missing,
    Good(T),
    /// Kept under this name, if it could be.
    Damaged(io::Result<PathBuf>),
}

impl<T: Default> Saved<T> {
    /// What to change and save: a new one for a file missing or kept aside, or why it couldn't be.
    pub fn or_new(self) -> io::Result<T> {
        match self {
            Saved::Good(saved) => Ok(saved),
            Saved::Missing => Ok(T::default()),
            Saved::Damaged(kept) => kept.map(|_| T::default()),
        }
    }
}

/// The JSON at `file`: a missing file is empty, a damaged one `None`. One that can't be read just now is the error, and
/// says nothing of what was in it.
pub fn read_saved<T: DeserializeOwned + Default>(file: &Path) -> io::Result<Option<T>> {
    settled(file, json)?.map(Saved::or_new).transpose()
}

/// Reads a saved JSON file before a new one takes its place: a damaged one is kept aside, never over one kept before.
pub fn read_or_set_aside<T: DeserializeOwned>(file: &Path) -> io::Result<Saved<T>> {
    read_or_set_aside_as(file, json)
}

/// The same for a file that isn't JSON: `parse` gives none for a damaged one.
pub(super) fn read_or_set_aside_as<T>(
    file: &Path,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> io::Result<Saved<T>> {
    if let Some(found) = settled(file, &parse)? {
        return Ok(found);
    }
    let _held = held();
    Ok(look(file, &parse)?.unwrap_or_else(|| Saved::Damaged(set_aside(file))))
}

fn json<T: DeserializeOwned>(data: &[u8]) -> Option<T> {
    serde_json::from_slice(data).ok()
}

/// What's at `file`, or `None` if it's damaged: still so after a fifth of a second, as another program (sidelight-cli)
/// may be part way through a save.
fn settled<T>(file: &Path, parse: impl Fn(&[u8]) -> Option<T>) -> io::Result<Option<Saved<T>>> {
    for again in (0..10).rev() {
        let held = held();
        let found = look(file, &parse)?;
        drop(held);
        if found.is_some() {
            return Ok(found);
        }
        if again > 0 {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(None)
}

fn look<T>(file: &Path, parse: impl Fn(&[u8]) -> Option<T>) -> io::Result<Option<Saved<T>>> {
    match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Some(Saved::Missing)),
        read => Ok(parse(&read?).map(Saved::Good)),
    }
}

/// `accounts.json` becomes `accounts.unreadable.json`, or `accounts.unreadable-2.json` and so on.
fn set_aside(file: &Path) -> io::Result<PathBuf> {
    let ending = file.extension().unwrap_or_default().to_string_lossy();
    let name = |n: u32| match n {
        1 => file.with_extension(format!("unreadable.{ending}")),
        _ => file.with_extension(format!("unreadable-{n}.{ending}")),
    };
    let free = (1..).map(name).find(|kept| !kept.exists());
    let kept = free.ok_or(io::ErrorKind::AlreadyExists)?;
    fs::rename(file, &kept).map(|()| kept)
}

/// Puts a new file in place of the old, so a save cut short leaves the old one. Only its owner can read it (on Windows,
/// whoever can read its folder); a link stays a link. A file that can't be replaced, as Windows refuses while another
/// program has it open, is written over.
pub fn replace_file(file: &Path, data: &[u8]) -> io::Result<()> {
    put(file, data, |new, file| fs::rename(new, file))
}

fn put(
    file: &Path,
    data: &[u8],
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let _held = held();
    let file = fs::canonicalize(file).unwrap_or_else(|_| file.into());
    if fs::metadata(&file).is_ok_and(|m| m.permissions().readonly()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    clear_copies(&file);
    let new = file.with_extension(format!("{}.new", std::process::id()));
    let placed = write_private(&new, data)
        .and_then(|()| rename(&new, &file).or_else(|_| write_private(&file, data)));
    let _ = fs::remove_file(&new);
    placed
}

/// Copies left by saves cut short: only old ones, as sidelight-cli may be saving now.
fn clear_copies(file: &Path) {
    let old = |path: &Path| {
        let changed = fs::metadata(path).and_then(|m| m.modified()).ok();
        let age = changed.and_then(|at| at.elapsed().ok());
        age.is_some_and(|age| age > Duration::from_secs(60))
    };
    let folder = file.parent().and_then(|folder| fs::read_dir(folder).ok());
    for path in folder.into_iter().flatten().flatten().map(|e| e.path()) {
        let copy = path.extension().is_some_and(|e| e == "new")
            && path.with_extension("").file_stem() == file.file_stem();
        if copy && old(&path) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Leaves `file` as another program's save would have it halfway, and whole a moment later.
#[cfg(any(test, feature = "test-helpers"))]
pub fn caught_halfway(file: &Path, whole: &str) -> thread::JoinHandle<()> {
    fs::write(file, &whole[..whole.len() / 2]).unwrap();
    let (file, whole) = (file.to_path_buf(), whole.to_owned());
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        fs::write(file, whole).unwrap();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-saved-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap().flatten();
        let mut names: Vec<_> = entries
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Windows' answers while another program has the file open: "Access is denied", or its error 32.
    #[test]
    fn a_file_that_cannot_be_replaced_is_written_in_place() {
        let dir = folder("held-open");
        let file = dir.join("accounts.json");
        for (n, refusal) in [5, 13, 32].into_iter().enumerate() {
            fs::write(&file, "old").unwrap();
            let data = format!("new {n}");
            let refused = |_: &Path, _: &Path| Err(io::Error::from_raw_os_error(refusal));
            put(&file, data.as_bytes(), refused).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), data);
            assert_eq!(names(&dir), ["accounts.json"], "a copy was left");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Written in place, it's half a file for a moment: a read waits for the whole one.
    #[test]
    fn a_read_waits_for_a_save_in_place() {
        let dir = folder("read");
        let file = dir.join("list.json");
        let read = || read_saved::<Vec<u32>>(&file).unwrap();
        assert_eq!(read(), Some(vec![]), "missing");
        let (began, begun) = std::sync::mpsc::channel();
        thread::scope(|threads| {
            threads.spawn(|| {
                put(&file, b"[1,2]", |_, file| {
                    fs::write(file, "[1,").unwrap();
                    began.send(()).unwrap();
                    thread::sleep(Duration::from_millis(400)); // longer than another program's save is given
                    Err(io::ErrorKind::PermissionDenied.into())
                })
                .unwrap()
            });
            begun.recv().unwrap();
            assert_eq!(read(), Some(vec![1, 2]));
        });
        fs::write(&file, "[1,").unwrap();
        assert_eq!(read(), None, "damaged");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(read_saved::<Vec<u32>>(&file).is_err(), "not to be read");
        fs::remove_dir_all(dir).unwrap();
    }

    /// The first one kept is likely the one with everything in it.
    #[test]
    fn a_damaged_file_never_replaces_one_kept_before() {
        let dir = folder("aside");
        let file = dir.join("accounts.json");
        let read = || read_or_set_aside::<Vec<u8>>(&file).unwrap();
        assert!(matches!(read(), Saved::Missing));
        let saving = caught_halfway(&file, "[7,8,9]");
        assert!(matches!(read(), Saved::Good(list) if list == [7, 8, 9]));
        saving.join().unwrap();
        for (n, damaged) in ["first", "second", "third"].into_iter().enumerate() {
            fs::write(&file, damaged).unwrap();
            let Saved::Damaged(Ok(kept)) = read() else {
                panic!("not set aside")
            };
            let count = ["", "-2", "-3"][n];
            assert_eq!(kept, dir.join(format!("accounts.unreadable{count}.json")));
            assert_eq!(fs::read_to_string(kept).unwrap(), damaged);
        }
        assert_eq!(names(&dir).len(), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    /// It holds sign-ins, so nobody else on the computer reads it: a new one, one saved before, or one written over.
    #[cfg(unix)]
    #[test]
    fn a_saved_file_is_its_owners_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("private");
        let file = dir.join("accounts.json");
        let mode = || fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        replace_file(&file, b"first").unwrap();
        assert_eq!(mode(), 0o600);
        let open = || fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        open();
        replace_file(&file, b"second").unwrap();
        assert_eq!(mode(), 0o600);
        open();
        put(&file, b"third", |_, _| Err(io::ErrorKind::Other.into())).unwrap();
        assert_eq!(mode(), 0o600);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn copies_left_by_a_save_cut_short_go() {
        let dir = folder("left");
        let file = dir.join("accounts.json");
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        for (name, old) in [
            ("accounts.1.new", true),
            ("accounts.2.new", false),
            ("other.1.new", true),
        ] {
            fs::write(dir.join(name), "x").unwrap();
            if old {
                let left = fs::File::options().write(true).open(dir.join(name));
                left.unwrap().set_modified(long_ago).unwrap();
            }
        }
        replace_file(&file, b"saved").unwrap();
        assert_eq!(
            names(&dir),
            ["accounts.2.new", "accounts.json", "other.1.new"]
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
