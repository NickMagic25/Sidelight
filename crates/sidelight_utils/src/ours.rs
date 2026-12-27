//! An app's files, and the copies Sidelight makes of them, made ours to read, change and remove.

use std::path::Path;
use std::{fs, io};

/// Makes `path` ours, and everything in it when it's a folder, whatever marks came with it: read-only or no access at
/// all, from an app's maker, or Locked in the Finder. The other marks stay, and a link isn't followed.
/// Another user's is left alone: they could swap a link in meanwhile.
pub fn make_ours(path: &Path) -> io::Result<()> {
    let marks = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    // SAFETY: can't fail.
    if std::os::unix::fs::MetadataExt::uid(&marks) != unsafe { libc::geteuid() } {
        return Ok(());
    }
    if marks.is_symlink() {
        return Ok(());
    }
    allow(path, &marks)?;
    if marks.is_dir() {
        for entry in fs::read_dir(path)? {
            make_ours(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn allow(path: &Path, marks: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "macos")]
    unlock(path, marks)?; // first: a locked file's other marks can't be changed
    let mode = marks.permissions().mode();
    let ours = mode | if marks.is_dir() { 0o700 } else { 0o600 };
    match ours == mode {
        true => Ok(()),
        false => fs::set_permissions(path, fs::Permissions::from_mode(ours)),
    }
}

#[cfg(windows)]
fn allow(path: &Path, marks: &fs::Metadata) -> io::Result<()> {
    let mut allowed = marks.permissions();
    if !allowed.readonly() {
        return Ok(());
    }
    allowed.set_readonly(false);
    fs::set_permissions(path, allowed)
}

/// Takes off the Finder's Locked, which goes along with a copy on the same disk.
#[cfg(target_os = "macos")]
fn unlock(path: &Path, marks: &fs::Metadata) -> io::Result<()> {
    use std::os::{macos::fs::MetadataExt, unix::ffi::OsStrExt};
    let flags = marks.st_flags();
    let unlocked = flags & !(libc::UF_IMMUTABLE | libc::UF_APPEND);
    if unlocked == flags {
        return Ok(());
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a NUL-ended path.
    match unsafe { libc::chflags(path.as_ptr(), unlocked) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::{Stage, copy_dir_recursively};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    pub(crate) fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    pub(crate) fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Locks or unlocks `path`, as the Finder's Locked box does.
    #[cfg(target_os = "macos")]
    pub(crate) fn lock(path: &Path, locked: bool) {
        let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let flags = if locked { libc::UF_IMMUTABLE } else { 0 };
        // SAFETY: a NUL-ended path.
        assert_eq!(unsafe { libc::chflags(path.as_ptr(), flags) }, 0);
    }

    #[test]
    fn everything_in_a_folder_becomes_ours_and_nothing_outside_it() {
        let stage = Stage::new("test").unwrap();
        let (app, outside) = (stage.path().join("A.app"), stage.path().join("outside"));
        fs::create_dir_all(app.join("sub")).unwrap();
        for (name, m) in [
            ("plain", 0o644),
            ("read", 0o444),
            ("none", 0),
            ("sub/run", 0o555),
        ] {
            fs::write(app.join(name), b"x").unwrap();
            set_mode(&app.join(name), m);
        }
        fs::write(&outside, b"x").unwrap();
        set_mode(&outside, 0o444);
        std::os::unix::fs::symlink(&outside, app.join("link")).unwrap();
        set_mode(&app.join("sub"), 0o555);
        make_ours(&app).unwrap();
        let modes = ["plain", "read", "none", "sub", "sub/run"].map(|n| mode(&app.join(n)));
        assert_eq!(modes, [0o644, 0o644, 0o600, 0o755, 0o755]);
        assert_eq!(mode(&outside), 0o444);
    }

    /// Another user's file stays as it is, and is no error.
    #[test]
    fn what_belongs_to_another_user_is_left_alone() {
        use std::os::unix::fs::MetadataExt;
        let ours = fs::metadata(Stage::new("test").unwrap().path()).unwrap();
        let theirs = Path::new("/etc/sudoers"); // not on every Linux
        if let Ok(marks) = fs::symlink_metadata(theirs)
            && marks.uid() != ours.uid()
        {
            make_ours(theirs).unwrap();
            assert_eq!(mode(theirs), marks.mode() & 0o777);
        }
    }

    #[tokio::test]
    async fn a_copy_of_read_only_files_can_be_changed() {
        let stage = Stage::new("test").unwrap();
        let from = stage.path().join("F.framework");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("F"), b"x").unwrap();
        set_mode(&from.join("F"), 0o555);
        let (to, one) = (stage.path().join("copy"), stage.path().join("one"));
        copy_dir_recursively(&from, &to).await.unwrap();
        crate::copy_file(&from.join("F"), &one).unwrap();
        fs::write(to.join("F"), b"changed").unwrap();
        fs::write(&one, b"changed").unwrap();
        assert_eq!((mode(&to.join("F")), mode(&from.join("F"))), (0o755, 0o555));
    }

    /// The Finder's Locked box goes along with a copy on the same disk, and a locked file can't be removed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_file_leaves_no_work_folder_behind() {
        let home = Stage::new("test").unwrap();
        let ipa = home.path().join("locked.ipa");
        fs::write(&ipa, b"x").unwrap();
        lock(&ipa, true);
        let work = Stage::new("test").unwrap();
        let name = format!("{}.ipa", uuid::Uuid::new_v4());
        let copied = crate::copy_file(&ipa, &work.path().join(&name));
        let changed = fs::write(work.path().join(&name), b"changed");
        drop(work);
        let left = left_with(&name);
        let still_locked = fs::write(&ipa, b"changed").is_err();
        lock(&ipa, false);
        copied.unwrap();
        changed.unwrap();
        assert!(left.is_empty() && still_locked, "{left:?} {still_locked}");
    }

    /// One left by an earlier version, its copy still locked, goes too.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_work_folder_with_a_locked_file_is_removed() {
        let work = Stage::new("test").unwrap();
        let name = format!("{}.ipa", uuid::Uuid::new_v4());
        fs::write(work.path().join(&name), b"x").unwrap();
        lock(&work.path().join(&name), true);
        drop(work);
        let left = left_with(&name);
        assert!(left.is_empty(), "{left:?}");
    }

    /// The work folders still holding the file `name`, which are then removed.
    #[cfg(target_os = "macos")]
    fn left_with(name: &str) -> Vec<std::path::PathBuf> {
        let folders = fs::read_dir(crate::work_dir()).unwrap().flatten();
        let left: Vec<_> = folders
            .map(|entry| entry.path().join(name))
            .filter(|file| file.exists())
            .collect();
        for file in &left {
            lock(file, false);
            fs::remove_dir_all(file.parent().unwrap()).unwrap();
        }
        left
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Windows neither changes nor removes a read-only file, and a copy of one is read-only too.
    #[test]
    fn a_read_only_file_can_be_changed_once_ours() {
        let stage = crate::Stage::new("test").unwrap();
        let app = stage.path().join("A.app");
        let (file, copy) = (app.join("sub").join("read"), stage.path().join("copy"));
        fs::create_dir_all(app.join("sub")).unwrap();
        fs::write(&file, b"x").unwrap();
        let mut marks = fs::metadata(&file).unwrap().permissions();
        marks.set_readonly(true);
        fs::set_permissions(&file, marks).unwrap();
        assert!(fs::write(&file, b"changed").is_err());
        crate::copy_file(&file, &copy).unwrap();
        fs::write(&copy, b"changed").unwrap();
        make_ours(&app).unwrap();
        fs::write(&file, b"changed").unwrap();
        fs::remove_file(&file).unwrap();
    }
}
