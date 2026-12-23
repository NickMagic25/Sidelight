use std::{
    env, fs, io,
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

/// A work folder in `work_dir` (`plume_<kind>_<id>`), removed when dropped, whatever way the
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
        let dir = work_dir().join(format!("plume_{kind}_{id}"));
        let mut folder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700); // Linux's temp folder is everyone's
        folder.recursive(true).create(&dir)?;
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

/// Where work folders go: the temp folder. Many Linux systems keep that in memory, too small for a big app; there,
/// `/var/tmp`, the system's folder for big temporary files.
pub fn work_dir() -> PathBuf {
    #[cfg(target_os = "linux")]
    return roomy(env::temp_dir(), Path::new("/var/tmp"), in_memory);
    #[cfg(not(target_os = "linux"))]
    env::temp_dir()
}

/// `temp`, unless it is in memory and `on_disk` is a folder on a disk that can be written to.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn roomy(temp: PathBuf, on_disk: &Path, in_memory: impl Fn(&Path) -> bool) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let writable = || {
        let path = std::ffi::CString::new(on_disk.as_os_str().as_bytes());
        // SAFETY: a NUL-ended path.
        path.is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
    };
    match in_memory(&temp) && !in_memory(on_disk) && writable() {
        true => on_disk.into(),
        false => temp,
    }
}

#[cfg(target_os = "linux")]
fn in_memory(dir: &Path) -> bool {
    statfs(dir).is_some_and(|disk| disk.f_type == libc::TMPFS_MAGIC)
}

/// What the system says of the disk holding `dir`.
#[cfg(unix)]
pub(crate) fn statfs(dir: &Path) -> Option<libc::statfs> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut disk: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-ended path and a statfs the call fills in.
    (unsafe { libc::statfs(path.as_ptr(), &mut disk) } == 0).then_some(disk)
}

/// The bytes free on the disk holding `work_dir`, where work folders go; `None` if it can't be read.
pub fn free_space() -> Option<u64> {
    free_space_at(&work_dir())
}

/// The bytes free on the disk holding `dir` (which must exist); `None` if it can't be read.
pub fn free_space_at(dir: &std::path::Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(free) = room::Room::left() {
        return Some(free);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: a NUL-ended path and a statvfs the call fills in.
        let free = (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
            .then(|| stat.f_bavail as u64 * stat.f_frsize as u64);
        #[cfg(target_os = "macos")]
        let free = free.map(|free| free.max(free_with_purging(dir).unwrap_or(0)));
        free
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

/// Refuses unless each folder's disk has the bytes named for it free, folders on one disk counted together.
/// A disk that can't be read passes: writing there says so itself.
pub fn ensure_room(needs: &[(&Path, u64)]) -> Result<(), Error> {
    for (dir, _) in needs {
        let there = needs.iter().filter(|(other, _)| same_disk(dir, other));
        let together = there.fold(0u64, |sum, (_, bytes)| sum.saturating_add(*bytes));
        if together > 0 && free_space_at(dir).is_some_and(|free| free < together) {
            return Err(Error::NoRoom(together));
        }
    }
    Ok(())
}

/// Refuses unless a download of `size` fits in the folder `into`, and once more where it's opened, in `work_dir`.
pub fn room_to_download(into: &Path, size: u64) -> Result<(), Error> {
    room_for_both(into, &work_dir(), size)
}

fn room_for_both(into: &Path, opened_in: &Path, size: u64) -> Result<(), Error> {
    ensure_room(&[(into, size), (opened_in, size)])
}

/// The room a copy of `from`, `bytes` long, takes in the folder `into`: none where the copy shares its blocks, on one
/// Mac disk (APFS); all of it anywhere else, one Windows disk included. For `ensure_room`, before any copy.
pub fn room_to_copy(from: &Path, into: &Path, bytes: u64) -> u64 {
    #[cfg(test)]
    if room::Room::left().is_some() {
        return bytes;
    }
    #[cfg(target_os = "macos")]
    let shared = same_disk(from, into)
        && statfs(into).is_some_and(|d| d.f_fstypename.map(|c| c as u8).starts_with(b"apfs\0"));
    #[cfg(not(target_os = "macos"))]
    let shared = {
        let _ = (from, into);
        false
    };
    if shared { 0 } else { bytes }
}

fn same_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((a.metadata(), b.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())
    }
    #[cfg(windows)]
    {
        a.components().next() == b.components().next()
    }
}

/// The room macOS would make for a write: `statvfs` counts as used the caches and snapshots it frees when room runs
/// short (24 GB on a half-full Mac). Zero or nothing on a disk that doesn't say.
#[cfg(target_os = "macos")]
fn free_with_purging(dir: &Path) -> Option<u64> {
    use core_foundation_sys::base::{CFRelease, CFTypeRef, kCFAllocatorDefault};
    use core_foundation_sys::number::{CFNumberGetValue, CFNumberRef, kCFNumberSInt64Type};
    use core_foundation_sys::string::CFStringRef;
    use core_foundation_sys::url::{CFURLCreateFromFileSystemRepresentation, CFURLRef};
    use std::{ffi::c_void, os::unix::ffi::OsStrExt, ptr};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFURLVolumeAvailableCapacityForImportantUsageKey: CFStringRef;
        fn CFURLCopyResourcePropertyForKey(
            url: CFURLRef,
            key: CFStringRef,
            value: *mut c_void,
            error: *mut c_void,
        ) -> u8;
    }

    let path = dir.as_os_str().as_bytes();
    // SAFETY: the path's bytes with their length; the URL and the number are released once read.
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            kCFAllocatorDefault,
            path.as_ptr(),
            path.len() as _,
            1,
        );
        if url.is_null() {
            return None;
        }
        let mut number: CFTypeRef = ptr::null();
        let read = CFURLCopyResourcePropertyForKey(
            url,
            kCFURLVolumeAvailableCapacityForImportantUsageKey,
            (&raw mut number).cast(),
            ptr::null_mut(),
        );
        CFRelease(url.cast());
        if read == 0 || number.is_null() {
            return None;
        }
        let mut free = 0i64;
        let got = CFNumberGetValue(
            number as CFNumberRef,
            kCFNumberSInt64Type,
            (&raw mut free).cast(),
        );
        CFRelease(number);
        u64::try_from(free).ok().filter(|_| got)
    }
}

/// Removes work folders that nothing is using: left by a run that was quit or crashed, or by an
/// earlier version, which removed them only after a finished install. One of those can be 12 GB.
pub fn remove_left_stages() {
    // Both: an earlier version's are in the temp folder even where that is in memory.
    let mut folders = vec![env::temp_dir(), work_dir()];
    folders.dedup();
    let entries = folders.iter().filter_map(|dir| fs::read_dir(dir).ok());
    for entry in entries.flatten().flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix("plume_")) else {
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue; // a link is never followed, even one named like a work folder
        } else if rest.starts_with(TRASH) {
            remove_all(&path).ok(); // a removal that stopped partway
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

/// Removes `dir` and everything in it, locked and read-only files too.
pub fn remove_all(dir: &Path) -> io::Result<()> {
    fs::remove_dir_all(dir).or_else(|_| {
        crate::make_ours(dir)?;
        fs::remove_dir_all(dir)
    })
}

/// Renamed to `plume_trash_<id>` first, so a removal that stops partway (a crash, a file held open
/// by another program) can't pass for a folder in use and the next sweep finishes it, and a link
/// put in a shared temp folder is moved, never followed. One that can't be renamed (on Windows, a
/// file in it held open) is left whole for the next sweep.
fn remove(dir: &Path) {
    let trash = dir.with_file_name(format!("plume_{TRASH}{}", Uuid::new_v4()));
    if let Err(e) = fs::rename(dir, &trash).and_then(|()| remove_all(&trash)) {
        log::warn!("Couldn't remove the work folder {}: {e}", dir.display());
    }
}

#[cfg(test)]
pub(crate) mod room {
    use std::cell::Cell;

    thread_local!(static ROOM: Cell<Option<u64>> = const { Cell::new(None) });

    /// While it lives, every disk is, for this thread, one with so many bytes free where a copy takes its full room.
    pub(crate) struct Room;

    impl Room {
        pub(crate) fn only(bytes: u64) -> Self {
            ROOM.set(Some(bytes));
            Self
        }

        pub(crate) fn left() -> Option<u64> {
            ROOM.get()
        }
    }

    impl Drop for Room {
        fn drop(&mut self) {
            ROOM.set(None);
        }
    }
}

#[cfg(all(test, unix))] // it sweeps the temp folder, as Sidelight does: set TMPDIR to an empty folder
mod tests {
    use super::{room::Room, *};
    use std::time::SystemTime;

    /// The file and the copy opened are counted together on one disk, and each on its own (here `/dev`) on two.
    #[test]
    fn a_download_needs_room_on_each_disk_it_uses() {
        let here = env::temp_dir();
        let _disk = Room::only(1_000);
        room_for_both(&here, Path::new("/dev"), 1_000).unwrap();
        let refused = |opened_in, size| room_for_both(&here, opened_in, size).unwrap_err();
        assert!(matches!(refused(&here, 501), Error::NoRoom(1_002)));
        assert!(matches!(
            refused(Path::new("/dev"), 1_001),
            Error::NoRoom(1_001)
        ));
    }

    /// A temp folder kept in memory is passed over for one on the disk, if there is one to write in.
    #[test]
    fn a_big_app_is_not_unpacked_in_memory() {
        let disk = env::temp_dir();
        let (memory, gone) = (PathBuf::from("/in-memory"), Path::new("/no-such-folder"));
        let in_memory = |dir: &Path| dir == memory;
        assert_eq!(roomy(memory.clone(), &disk, in_memory), disk);
        assert_eq!(roomy(memory.clone(), gone, in_memory), memory);
        assert_eq!(roomy(memory.clone(), &memory, in_memory), memory);
        assert_eq!(roomy(disk.clone(), gone, in_memory), disk);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_says_which_folders_are_in_memory() {
        assert!(in_memory(Path::new("/dev/shm")));
        assert!(!in_memory(Path::new("/proc")));
    }

    #[test]
    fn free_space_is_read() {
        assert!(free_space().is_some_and(|free| free > 0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_says_what_it_would_free() {
        let free = free_with_purging(&env::temp_dir());
        println!("{free:?} of statvfs and more: {:?}", free_space());
        assert!(free.is_some_and(|free| free > 0));
    }

    /// Two writes to one disk are asked for together: each alone would fit.
    #[test]
    fn room_on_one_disk_adds_up() {
        let tmp = env::temp_dir();
        let most = free_space().unwrap() / 10 * 6;
        assert!(ensure_room(&[(&tmp, most)]).is_ok());
        let both = ensure_room(&[(&tmp, most), (&tmp, most)]);
        assert!(matches!(both, Err(Error::NoRoom(n)) if n == 2 * most));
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

    /// Linux's temp folder is everyone's: nobody else may look in a work folder, or put anything there.
    #[test]
    fn a_work_folder_is_this_user_s_alone() {
        let stage = Stage::new("test").unwrap();
        assert_eq!(crate::ours::tests::mode(stage.path()), 0o700);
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
