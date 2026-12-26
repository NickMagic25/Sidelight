//! Enumerate the staged tree without dereferencing links when repacking.
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) enum Entry {
    Link(PathBuf),
    File(fs::File),
    Folder(Folder),
}

#[cfg(unix)]
pub(super) struct Folder(fs::File);

#[cfg(unix)]
impl Folder {
    const FLAGS: rustix::fs::OFlags = rustix::fs::OFlags::RDONLY
        .union(rustix::fs::OFlags::CLOEXEC)
        .union(rustix::fs::OFlags::NOFOLLOW)
        .union(rustix::fs::OFlags::NONBLOCK);

    pub fn open(path: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, open};
        Ok(Self(
            open(path, Self::FLAGS | OFlags::DIRECTORY, Mode::empty())?.into(),
        ))
    }

    // All lookups use a single leaf relative to the open parent. Renaming a
    // directory and putting a link in its place cannot redirect later reads.
    fn child(&self, name: &std::ffi::CStr) -> io::Result<Entry> {
        use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, readlinkat, statat};
        use std::os::unix::ffi::OsStringExt;
        let stat = statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let open =
            |flags| openat(&self.0, name, Self::FLAGS | flags, Mode::empty()).map(fs::File::from);
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => {
                let target = readlinkat(&self.0, name, Vec::new())?;
                Ok(Entry::Link(OsString::from_vec(target.into_bytes()).into()))
            }
            FileType::Directory => Ok(Entry::Folder(Self(open(OFlags::DIRECTORY)?))),
            FileType::RegularFile => {
                let file = open(OFlags::empty())?;
                if !file.metadata()?.is_file() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Entry::File(file))
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<(OsString, Entry)>> + '_> {
        use std::os::unix::ffi::OsStrExt;
        let entries = rustix::fs::Dir::read_from(&self.0)?;
        Ok(entries.filter_map(|entry| {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => return Some(Err(e.into())),
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                return None;
            }
            let leaf = std::ffi::OsStr::from_bytes(name.to_bytes());
            Some(self.child(name).map(|child| (leaf.to_owned(), child)))
        }))
    }
}

#[cfg(not(unix))]
pub(super) struct Folder(PathBuf);

#[cfg(not(unix))]
impl Folder {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(path.to_owned()))
    }

    pub fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<(OsString, Entry)>>> {
        Ok(fs::read_dir(&self.0)?.map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            let child = if kind.is_symlink() {
                Entry::Link(fs::read_link(path)?)
            } else if kind.is_dir() {
                Entry::Folder(Self::open(&path)?)
            } else if kind.is_file() {
                Entry::File(fs::File::open(path)?)
            } else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            Ok((entry.file_name(), child))
        }))
    }
}

#[cfg(all(test, unix))]
#[test]
fn replacing_an_open_folder_cannot_redirect_the_export() {
    let stage = crate::Stage::new("test").unwrap();
    let dir = stage.path().join("App");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("original"), b"").unwrap();
    let opened = Folder::open(&dir).unwrap();
    fs::rename(&dir, stage.path().join("previous")).unwrap();
    std::os::unix::fs::symlink(stage.path(), &dir).unwrap();
    assert!(Folder::open(&dir).is_err());
    let mut entries = opened.entries().unwrap();
    assert_eq!(entries.next().unwrap().unwrap().0, "original");
    assert!(entries.next().is_none());
}
