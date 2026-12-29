use super::{App, MAX_DOCUMENT, MAX_IPA, Platform, Rejected, fields::Fields};
use anyhow::{Result, ensure};
use bytes::Bytes;
use chrono::{SecondsFormat, Utc};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;
use zip::{ZipArchive, read::HasZipMetadata};

mod icon;
#[cfg(test)]
pub(super) use icon::tests as icon_tests;
mod program;

// Hold uploads and source downloads to the same limits as the signing helper,
// without depending on its device and signing libraries.
#[path = "../../../../crates/sidelight_utils/src/server_archive.rs"]
mod server_archive;
use server_archive::{Budget, entry_count};

/// Parse and hash a private archive without unpacking it. The caller should
/// run this blocking work off the async executor.
pub fn inspect(path: &Path) -> Result<App> {
    read(path).map(|(app, _)| app)
}

/// `inspect`, with the app's icon as a PNG if it has one that can be shown.
pub(super) fn read(path: &Path) -> Result<(App, Option<Bytes>)> {
    let mut file = File::open(path)?;
    let (id, size) = digest(&mut file)?;
    let (mut app, icon) = parse(file, size)?;
    app.id = id;
    Ok((app, icon))
}

pub(super) fn digest(file: &mut File) -> Result<(String, u64)> {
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
    Ok((hex::encode(hash.finalize()), size))
}

/// The app comes without its ID.
pub(super) fn parse(mut file: File, size: u64) -> Result<(App, Option<Bytes>), Rejected> {
    server_archive::check(&mut file).map_err(|_| Rejected::Invalid)?;
    describe(file, size).map_err(|_| Rejected::Invalid)
}

fn describe(mut file: File, size: u64) -> Result<(App, Option<Bytes>)> {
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
    if let Some(name) = &info.program {
        program::check(&mut zip, &root, name)?;
    }
    let bundle = info.bundle.as_deref().ok_or(Rejected::Invalid)?;
    ensure!(crate::valid_bundle_id(bundle), Rejected::Invalid);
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
    // As the signing helper tells them apart before it installs one.
    let built_for = |platform: &str| info.platform.iter().any(|name| name == platform);
    let family = |kind: &str| info.families.iter().any(|family| family == kind);
    let tv = built_for("appletvos")
        || !built_for("iphoneos") && family("3") && !family("1") && !family("2");
    let addons = addons(&mut zip, &root);
    // Last, as it may use up what the archive may still have read of it.
    let icon = icon::find(&mut zip, &root, &info.icons);
    let app = App {
        id: String::new(),
        name: name.into(),
        bundle_id: bundle.into(),
        version: version.into(),
        build: build.into(),
        platform: Some(if tv { Platform::Tvos } else { Platform::Ios }),
        addons,
        size_bytes: size,
        uploaded_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        is_default: false,
        has_icon: icon.is_some(),
    };
    Ok((app, icon))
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
