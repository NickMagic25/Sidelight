use super::{App, MAX_DOCUMENT, MAX_IPA, Rejected, fields::Fields};
use anyhow::{Result, ensure};
use chrono::{SecondsFormat, Utc};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use zip::{ZipArchive, read::HasZipMetadata};

// Unlike Read::take, this budget never resets on seek. In particular, a
// binary plist can reference the same large object many times.
struct Budget<R> {
    inner: R,
    remaining: u64,
}
impl<R: Read> Read for Budget<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 && !buf.is_empty() {
            return Err(std::io::Error::other("archive read limit reached"));
        }
        let len = buf.len().min(self.remaining as usize);
        let n = self.inner.read(&mut buf[..len])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}
impl<R: Seek> Seek for Budget<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// Parse and hash a private archive without unpacking it. The caller should
/// run this blocking work off the async executor.
pub fn inspect(path: &Path) -> Result<App> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(len <= MAX_IPA, Rejected::TooLarge);
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut size = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= MAX_IPA, Rejected::TooLarge);
        hash.update(&buf[..n]);
    }
    ensure!(size == len, "archive changed while being inspected");
    let mut app = describe(file, size).map_err(|_| Rejected::Invalid)?;
    app.id = hex::encode(hash.finalize());
    app.size_bytes = size;
    Ok(app)
}

// zip indexes entries by their raw names, so duplicate names disappear.
// Bound allocations before opening the archive and compare the number of
// indexed entries with the count in the end-of-central-directory record.
fn entry_count(file: &mut File, size: u64) -> Result<u64> {
    let start = size.saturating_sub(22 + 65535 + 20);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (size - start) as usize];
    file.read_exact(&mut tail)?;
    let pos = tail
        .windows(22)
        .rposition(|block| block[..4] == *b"PK\x05\x06")
        .ok_or(Rejected::Invalid)?;
    let end = &tail[pos..];
    let mut count = u16::from_le_bytes([end[10], end[11]]) as u64;
    let mut bytes = u32::from_le_bytes(end[12..16].try_into()?) as u64;
    if pos >= 20 && &tail[pos - 20..pos - 16] == b"PK\x06\x07" {
        let offset = u64::from_le_bytes(tail[pos - 12..pos - 4].try_into()?);
        file.seek(SeekFrom::Start(offset))?;
        let mut zip64 = [0; 56];
        file.read_exact(&mut zip64)?;
        ensure!(&zip64[..4] == b"PK\x06\x06", Rejected::Invalid);
        count = u64::from_le_bytes(zip64[32..40].try_into()?);
        bytes = u64::from_le_bytes(zip64[40..48].try_into()?);
    }
    ensure!(
        (1..=200_000).contains(&count) && bytes <= 32 << 20 && bytes <= size && bytes >= count * 46,
        Rejected::Invalid
    );
    Ok(count)
}

fn describe(mut file: File, size: u64) -> Result<App> {
    let count = entry_count(&mut file, size)?;
    file.rewind()?;
    let mut zip = ZipArchive::new(BufReader::new(Budget {
        inner: file,
        remaining: 40 << 20,
    }))?;
    ensure!(
        zip.len() as u64 == count
            && size.saturating_sub(zip.central_directory_start()) <= (32 << 20) + 65536,
        Rejected::Invalid
    );
    let mut folder = None;
    for entry in zip.file_names() {
        let name = entry.strip_suffix('/').unwrap_or(entry);
        ensure!(
            !name.contains(['\\', '\0']) && name.split('/').all(|p| !matches!(p, "" | "." | "..")),
            Rejected::Invalid
        );
        let Some((app, _)) = entry
            .strip_prefix("Payload/")
            .and_then(|s| s.split_once('/'))
        else {
            continue;
        };
        if let Some(base) = app.strip_suffix(".app") {
            ensure!(
                folder.is_none_or(|current| current == base),
                Rejected::Invalid
            );
            folder = Some(base);
        }
    }
    let folder = folder.ok_or(Rejected::Invalid)?.to_string();
    let root = format!("Payload/{folder}.app/");
    let mut info = zip.by_name(&format!("{root}Info.plist"))?;
    ensure!(
        info.is_file() && !info.is_symlink() && !info.encrypted() && info.size() <= MAX_DOCUMENT,
        Rejected::Invalid
    );
    if let Some(mode) = info.unix_mode() {
        ensure!(matches!(mode & 0o170000, 0 | 0o100000), Rejected::Invalid);
    }
    let mut bytes = Vec::new();
    (&mut info).take(MAX_DOCUMENT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == info.size(), Rejected::Invalid);
    drop(info);
    let info: Fields = plist::from_reader(Budget {
        inner: Cursor::new(bytes),
        remaining: 3 * MAX_DOCUMENT,
    })?;
    let bundle = info.bundle.as_deref().ok_or(Rejected::Invalid)?;
    ensure!(
        (1..=255).contains(&bundle.len())
            && bundle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        Rejected::Invalid
    );
    let name = [
        info.display.as_deref().unwrap_or_default(),
        info.name.as_deref().unwrap_or_default(),
        &folder,
    ];
    let build = info.build.as_deref().unwrap_or_default().trim();
    let short = info.version.as_deref().unwrap_or_default().trim();
    for text in name.into_iter().chain([build, short]).map(str::trim) {
        ensure!(
            text.chars().count() <= 255 && !text.chars().any(char::is_control),
            Rejected::Invalid
        );
    }
    let name = name
        .into_iter()
        .map(str::trim)
        .find(|v| !v.is_empty())
        .ok_or(Rejected::Invalid)?;
    let version = if short.is_empty() { build } else { short };
    ensure!(!version.is_empty(), Rejected::Invalid);
    Ok(App {
        id: String::new(),
        name: name.into(),
        bundle_id: bundle.into(),
        version: version.into(),
        build: build.into(),
        addons: addons(&mut zip, &root),
        size_bytes: size,
        uploaded_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        is_default: false,
    })
}

fn addons<R: Read + Seek>(zip: &mut ZipArchive<R>, root: &str) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    let mut nonascii = Vec::new();
    for (idx, file) in zip.file_names().enumerate() {
        let Some((parent, rest)) = file.strip_prefix(root).and_then(|f| f.split_once('/')) else {
            continue;
        };
        let Some((child, _)) = rest.split_once('/') else {
            continue;
        };
        let key = match parent {
            "PlugIns" if child.ends_with(".appex") => child.to_string(),
            "Watch" | "AppClips" if child.ends_with(".app") => format!("{parent}/{child}"),
            _ => continue,
        };
        let needs_utf8 = !key.is_ascii();
        if key.len() > 255 {
            return None;
        }
        names.insert(key);
        if needs_utf8 {
            nonascii.push(idx);
        }
        if names.len() > 64 {
            return None;
        }
    }
    for idx in nonascii {
        if !zip.by_index_raw(idx).ok()?.get_metadata().is_utf8 {
            return None;
        }
    }
    let names: Vec<_> = names.into_iter().collect();
    valid_addons(&names).then_some(names)
}

pub fn valid_addons(names: &[String]) -> bool {
    names.len() <= 64
        && names.iter().map(String::len).sum::<usize>() <= 8192
        && names.windows(2).all(|pair| pair[0] < pair[1])
        && names.iter().all(|name| {
            let (base, suffix) = match name.split_once('/') {
                Some(("Watch" | "AppClips", base)) => (base, ".app"),
                None => (name.as_str(), ".appex"),
                _ => return false,
            };
            name.len() <= 255
                && !name.chars().any(char::is_control)
                && !base.contains(['/', '\\'])
                && base.len() > suffix.len()
                && base.ends_with(suffix)
        })
}
