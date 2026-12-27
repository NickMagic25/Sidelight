//! What the server lets an .ipa unpack to, checked from its list of files with nothing unpacked. The desktop app
//! doesn't use this: there a person chose the file, while the server fetches and signs new versions by itself.
//!
//! `sidelight-server` compiles this file by its path instead of depending on this crate, so that the library and the
//! signing helper hold every app to the same limits. It may use only `std` and `zip`.

use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
};
use zip::ZipArchive;

struct Limits {
    /// Files and folders the zip lists.
    entries: u64,
    /// Everything unpacking makes, with the folders that are only part of a longer name.
    objects: u64,
    /// One name's bytes, and those of all of them.
    name: usize,
    names: usize,
    /// The parts of one name, the file's own included.
    depth: usize,
    /// Every file's size together.
    unpacked: u64,
    /// How many times its packed size an app may unpack to, once that is more than `any_ratio`.
    ratio: u64,
    any_ratio: u64,
}

/// Server policy, independent of device-specific transfer limits.
const LIMITS: Limits = Limits {
    entries: 100_000,
    objects: 150_000,
    name: 1024,
    names: 16 << 20,
    depth: 32,
    unpacked: 4 << 30,
    ratio: 50,
    any_ratio: 64 << 20,
};

/// The most a zip's list of files may take.
const DIRECTORY: u64 = 32 << 20;
/// Left free beside an app being signed, for the server's own state on the same disk.
pub const HEADROOM: u64 = 1 << 30;
/// What a small file or a folder takes on most disks.
const BLOCK: u64 = 4096;
const SEPARATORS: [char; 2] = ['/', '\\'];

/// Why an archive was refused. Holds nothing from the archive itself.
#[derive(Debug, PartialEq)]
pub struct Refused(&'static str);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "archive refused: {}", self.0)
    }
}
impl std::error::Error for Refused {}

const UNREADABLE: Refused = Refused("unreadable");

fn within(fits: bool, limit: &'static str) -> Result<(), Refused> {
    if fits { Ok(()) } else { Err(Refused(limit)) }
}

// Unlike Read::take, this budget never resets on seek. In particular, a
// binary plist can reference the same large object many times.
pub struct Budget<R> {
    pub inner: R,
    pub remaining: u64,
}
impl<R: Read> Read for Budget<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 && !buf.is_empty() {
            return Err(io::Error::other("archive read limit reached"));
        }
        let len = buf.len().min(self.remaining as usize);
        let n = self.inner.read(&mut buf[..len])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}
impl<R: Seek> Seek for Budget<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

// zip indexes entries by their raw names, so duplicate names disappear.
// Bound allocations before opening the archive and compare the number of
// indexed entries with the count in the end-of-central-directory record.
pub fn entry_count(file: &mut File, size: u64) -> Result<u64, Refused> {
    entries_within(file, size, LIMITS.entries)
}

fn entries_within(file: &mut File, size: u64, most: u64) -> Result<u64, Refused> {
    let (count, bytes) = directory(file, size).map_err(|_| UNREADABLE)?;
    within(count <= most, "too many entries")?;
    within(
        count > 0 && bytes <= DIRECTORY && bytes <= size && bytes >= count * 46,
        "file list",
    )?;
    Ok(count)
}

/// The entries and the bytes the zip says its list of files has.
fn directory(file: &mut File, size: u64) -> io::Result<(u64, u64)> {
    let short = |b: &[u8]| u64::from(u16::from_le_bytes([b[0], b[1]]));
    let int = |b: &[u8]| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let long = |b: &[u8]| int(b) | (int(&b[4..]) << 32);

    let start = size.saturating_sub(22 + 65535 + 20);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (size - start) as usize];
    file.read_exact(&mut tail)?;
    let pos = tail
        .windows(22)
        .rposition(|block| block[..4] == *b"PK\x05\x06")
        .ok_or(io::ErrorKind::InvalidData)?;
    let end = &tail[pos..];
    if pos < 20 || &tail[pos - 20..pos - 16] != b"PK\x06\x07" {
        return Ok((short(&end[10..]), int(&end[12..])));
    }
    file.seek(SeekFrom::Start(long(&tail[pos - 12..])))?;
    let mut zip64 = [0; 56];
    file.read_exact(&mut zip64)?;
    if &zip64[..4] != b"PK\x06\x06" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((long(&zip64[32..]), long(&zip64[40..])))
}

/// Refuses an archive over any limit. Otherwise returns the bytes that must be free where it is opened and signed: a
/// copy of it, the app unpacked and the headroom. Exports budget the output separately.
///
/// The sizes are those the archive gives. `Package` stops at a file bigger than its own, so they hold for unpacking.
pub fn check(file: &mut File) -> Result<u64, Refused> {
    check_within(file, &LIMITS)
}

fn check_within(file: &mut File, limits: &Limits) -> Result<u64, Refused> {
    let size = file.metadata().map_err(|_| UNREADABLE)?.len();
    let count = entries_within(file, size, limits.entries)?;
    file.rewind().map_err(|_| UNREADABLE)?;
    // A small buffer, as it is filled anew for each entry's own header.
    let reader = Budget {
        inner: file,
        remaining: DIRECTORY + (8 << 20) + count * 2048,
    };
    let mut zip = ZipArchive::new(BufReader::with_capacity(512, reader)).map_err(|_| UNREADABLE)?;
    within(zip.len() as u64 == count, "file list")?;

    let objects = objects(zip.file_names(), limits)?;
    let (mut packed, mut unpacked) = (0u64, 0u64);
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|_| UNREADABLE)?;
        packed = packed.saturating_add(entry.compressed_size());
        unpacked = unpacked.saturating_add(entry.size());
        within(unpacked <= limits.unpacked, "unpacked size")?;
    }
    // Entries can't really hold more than the file does.
    let most = packed.min(size).saturating_mul(limits.ratio);
    within(unpacked <= limits.any_ratio.max(most), "expansion")?;
    Ok(size
        .saturating_add(unpacked)
        .saturating_add(objects * BLOCK)
        .saturating_add(HEADROOM))
}

/// The files and folders these names make, each folder counted once however many names imply it.
fn objects<'a>(names: impl Iterator<Item = &'a str>, limits: &Limits) -> Result<u64, Refused> {
    let parent = |path: &'a str| path.rsplit_once(SEPARATORS).map(|(parent, _)| parent);
    let (mut files, mut bytes, mut folders) = (0, 0, HashSet::new());
    for name in names {
        within(name.len() <= limits.name, "name length")?;
        bytes += name.len();
        within(bytes <= limits.names, "length of all names")?;
        let depth = name.split(SEPARATORS).filter(|part| !part.is_empty());
        within(depth.count() <= limits.depth, "folder depth")?;

        let path = name.trim_end_matches(SEPARATORS);
        let mut folder = Some(path);
        if path.len() == name.len() {
            files += 1;
            folder = parent(path);
        }
        // A folder already counted had those above it counted too.
        while let Some(path) = folder.filter(|path| !path.is_empty() && folders.insert(*path)) {
            folder = parent(path);
        }
        within(
            files + folders.len() as u64 <= limits.objects,
            "files and folders",
        )?;
    }
    Ok(files + folders.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    const APP: [(&str, usize); 3] = [
        ("Payload/Example.app/Info.plist", 300),
        ("Payload/Example.app/Example", 5000),
        ("Payload/Example.app/PlugIns/Widget.appex/Info.plist", 200),
    ];

    /// A small archive with files of these sizes, in a file that goes once closed.
    fn archive(files: &[(&str, usize)], method: CompressionMethod) -> File {
        let mut zip = ZipWriter::new(tempfile());
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, size) in files {
            if name.ends_with('/') {
                zip.add_directory(*name, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(&vec![b'a'; *size]).unwrap();
            }
        }
        zip.finish().unwrap()
    }

    fn tempfile() -> File {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "sidelight-server-archive-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        // Windows can't remove an open file: a few small ones stay in its temp folder.
        let _ = std::fs::remove_file(path);
        file
    }

    fn stored(files: &[(&str, usize)]) -> File {
        archive(files, CompressionMethod::Stored)
    }

    #[test]
    fn an_ordinary_app_passes_and_needs_room_for_every_copy() {
        for method in [CompressionMethod::Stored, CompressionMethod::Deflated] {
            let mut file = archive(&APP, method);
            let size = file.metadata().unwrap().len();
            // Three files, and Payload, Example.app, PlugIns and Widget.appex.
            let room = size + 5500 + 7 * BLOCK + HEADROOM;
            assert_eq!(check(&mut file), Ok(room));
        }
    }

    #[test]
    fn each_limit_is_the_most_that_passes() {
        let names = APP.map(|(name, _)| name.len());
        let exact = || Limits {
            entries: 3,
            objects: 7,
            name: names[2],
            names: names.iter().sum(),
            depth: 5,
            unpacked: 5500,
            ratio: 1,
            any_ratio: 0,
        };
        let check = |limits: Limits| check_within(&mut stored(&APP), &limits).map(drop);
        assert_eq!(check(exact()), Ok(()));
        let lower: [(fn(&mut Limits), &str); 6] = [
            (|l| l.entries -= 1, "too many entries"),
            (|l| l.objects -= 1, "files and folders"),
            (|l| l.name -= 1, "name length"),
            (|l| l.names -= 1, "length of all names"),
            (|l| l.depth -= 1, "folder depth"),
            (|l| l.unpacked -= 1, "unpacked size"),
        ];
        for (change, reason) in lower {
            let mut limits = exact();
            change(&mut limits);
            assert_eq!(check(limits), Err(Refused(reason)));
        }
    }

    #[test]
    fn expansion_counts_only_past_the_size_any_app_may_have() {
        let mut file = archive(&APP, CompressionMethod::Deflated);
        let mut check = |any_ratio| {
            let limits = Limits {
                ratio: 2,
                any_ratio,
                ..LIMITS
            };
            check_within(&mut file, &limits).map(drop)
        };
        assert_eq!(check(5500), Ok(()));
        assert_eq!(check(5499), Err(Refused("expansion")));
    }

    #[test]
    fn a_folder_is_counted_once_listed_or_not() {
        let count = |names: &[&str]| objects(names.iter().copied(), &LIMITS);
        assert_eq!(count(&["a/b/one", "a/b/two"]), Ok(4));
        assert_eq!(count(&["a/", "a/b/", "a/b/one", "a/b/two"]), Ok(4));
        assert_eq!(count(&["a/b/one", "a/b/", "a/"]), Ok(3));
        assert_eq!(count(&["one"]), Ok(1));
    }

    #[test]
    fn what_is_no_archive_is_refused() {
        let mut file = tempfile();
        assert_eq!(check(&mut file), Err(UNREADABLE));
        file.write_all(b"not an archive").unwrap();
        assert_eq!(check(&mut file), Err(UNREADABLE));
        assert_eq!(check(&mut stored(&[])), Err(Refused("file list")));
    }
}
