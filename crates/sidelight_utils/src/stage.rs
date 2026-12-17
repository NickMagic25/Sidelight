use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use uuid::Uuid;

use crate::Error;

const KINDS: [&str; 7] = [
    "stage_",
    "phone_",
    "tweak_",
    "ellekit_",
    "mac_stage_",
    "device_service_",
    "self_update_",
];
const LOCK: &str = ".in-use";
const TRASH: &str = "trash_";

/// A work folder in the temp folder (`plume_<kind>_<id>`), removed when dropped, whatever way the
/// work ended. It holds a lock on `.in-use` while it lives, so `remove_left_stages` can tell a
/// folder left by a run that was quit or crashed from one still in use.
#[derive(Debug)]
pub struct Stage {
    dir: PathBuf,
    lock: Option<fs::File>,
}

impl Stage {
    pub fn new(kind: &str) -> Result<Self, Error> {
        let id = Uuid::new_v4().to_string().to_uppercase();
        let dir = env::temp_dir().join(format!("plume_{kind}_{id}"));
        fs::create_dir_all(&dir)?;
        let mut stage = Self { dir, lock: None }; // from here, an error removes the folder
        // Locked under another name, then renamed: a `.in-use` is never seen unlocked while in use.
        let pending = stage.dir.join(".in-use.new");
        let lock = fs::File::create(&pending)?;
        if let Err(e) = lock
            .lock()
            .and_then(|()| fs::rename(&pending, stage.dir.join(LOCK)))
        {
            // Left as `.in-use.new`, it counts as a folder without a lock: removed a day on.
            log::warn!("No lock for the work folder {}: {e}", stage.dir.display());
        }
        stage.lock = Some(lock);
        Ok(stage)
    }

    pub fn path(&self) -> &PathBuf {
        &self.dir
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.lock.take(); // closed first: Windows can't remove an open file
        remove(&self.dir);
    }
}

/// The bytes free on the disk holding the temp folder, where work folders go; `None` if it can't be read.
pub fn free_space() -> Option<u64> {
    free_space_at(&env::temp_dir())
}

/// The bytes free on the disk holding `dir` (which must exist); `None` if it can't be read.
pub fn free_space_at(dir: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: a NUL-ended path and a statvfs the call fills in.
        (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
            .then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-ended path; only the caller's free bytes are asked for.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free)
    }
}

/// Removes work folders that nothing is using: left by a run that was quit or crashed, or by an
/// earlier version, which removed them only after a finished install. One of those can be 12 GB.
pub fn remove_left_stages() {
    let Ok(entries) = fs::read_dir(env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix("plume_")) else {
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue; // a link is never followed, even one named like a work folder
        } else if rest.starts_with(TRASH) {
            fs::remove_dir_all(&path).ok(); // a removal that stopped partway
        } else if KINDS.iter().any(|k| rest.starts_with(k)) && left(&path) {
            log::info!("Removing a work folder left behind: {}", path.display());
            remove(&path);
        }
    }
}

fn left(dir: &Path) -> bool {
    match fs::File::open(dir.join(LOCK)) {
        Ok(lock) => lock.try_lock().is_ok(),
        // No lock file: an earlier version's, or one being made: left if untouched for a day.
        Err(_) => dir
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(24 * 60 * 60)),
    }
}

/// Renamed to `plume_trash_<id>` first, so a removal that stops partway (a crash, a file held open
/// by another program) can't pass for a folder in use and the next sweep finishes it, and a link
/// put in a shared temp folder is moved, never followed. One that can't be renamed (on Windows, a
/// file in it held open) is left whole for the next sweep.
fn remove(dir: &Path) {
    let trash = dir.with_file_name(format!("plume_{TRASH}{}", Uuid::new_v4()));
    if let Err(e) = fs::rename(dir, &trash).and_then(|()| fs::remove_dir_all(&trash)) {
        log::warn!("Couldn't remove the work folder {}: {e}", dir.display());
    }
}

#[cfg(all(test, unix))] // it sweeps the temp folder, as Sidelight does: set TMPDIR to an empty folder
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn free_space_is_read() {
        assert!(free_space().is_some_and(|free| free > 0));
    }

    #[test]
    fn left_folders_go_and_used_ones_stay() {
        let dropped = Stage::new("tweak").unwrap();
        let dropped_dir = dropped.path().clone();
        drop(dropped);
        assert!(!dropped_dir.exists());

        let in_use = Stage::new("stage").unwrap();
        let (tmp, id) = (env::temp_dir(), Uuid::new_v4());
        let crashed = tmp.join(format!("plume_stage_{id}")); // lock file free
        let quit_upload = tmp.join(format!("plume_phone_{id}")); // a phone's upload, Sidelight quit
        let old = tmp.join(format!("plume_mac_stage_{id}")); // no lock file, 2 days old
        let recent = tmp.join(format!("plume_ellekit_{id}")); // no lock file, new
        let other = tmp.join(format!("plume_other_{id}"));
        let trash = tmp.join(format!("plume_trash_{id}")); // a removal that stopped partway
        let victim = tmp.join(format!("victim_{id}")); // no lock file, 2 days old
        let link = tmp.join(format!("plume_stage_link{id}"));
        for dir in [
            &crashed,
            &quit_upload,
            &old,
            &recent,
            &other,
            &trash,
            &victim,
        ] {
            fs::create_dir_all(dir.join("Payload")).unwrap();
        }
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        fs::File::create(crashed.join(LOCK)).unwrap();
        fs::File::create(quit_upload.join(LOCK)).unwrap();
        let two_days_ago = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        for dir in [&old, &other, &victim] {
            fs::File::open(dir)
                .unwrap()
                .set_modified(two_days_ago)
                .unwrap();
        }

        remove_left_stages();
        assert!(!crashed.exists() && !quit_upload.exists() && !old.exists() && !trash.exists());
        assert!(in_use.path().join(LOCK).exists() && recent.exists() && other.exists());
        assert!(link.exists() && victim.join("Payload").exists()); // the link isn't followed
        for dir in [&recent, &other, &victim] {
            remove(dir);
        }
        fs::remove_file(link).unwrap();
    }

    #[test]
    fn set_ups_download_folder_left_by_a_quit_goes_too() {
        let mut quit = Stage::new("device_service").unwrap();
        let dir = quit.path().clone();
        quit.lock.take(); // Sidelight quit during Set up: its lock is let go,
        std::mem::forget(quit); // and nothing removed the folder.
        remove_left_stages();
        assert!(!dir.exists());
    }
}
