//! An .ipa file: a zip whose Payload folder holds the app. It is copied into a work folder first, so the
//! original can be moved or deleted while it is signed, and everything made from it goes in that folder too.

use crate::{
    Bundle, Error, PlistInfoTrait, SignerApp, SignerOptions, addons, addons::Addon, cgbi,
    ensure_room, room_to_copy, saving::copies, stage::Stage,
};
use plist::{Dictionary, Value};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, result::ZipError, write::SimpleFileOptions};

/// A file this big or bigger needs the zip's large-file form; its packed size can pass 4 GiB too.
const LARGE_FILE: u64 = 4_000_000_000;

/// How a program or library for Apple's systems begins: 64-bit, 32-bit, or for several processors.
const PROGRAMS: [[u8; 4]; 3] = [
    *b"\xcf\xfa\xed\xfe",
    *b"\xce\xfa\xed\xfe",
    *b"\xca\xfe\xba\xbe",
];

#[derive(Debug, Clone)]
pub struct Package {
    package_file: PathBuf,
    /// The work folder, removed once the last copy of this package is dropped.
    stage: Arc<Stage>,
    info: Dictionary,
    entries: Vec<String>,
    pub app_icon_data: Option<Vec<u8>>,
    /// The app's own add-ons, in the order the file lists them.
    pub addons: Vec<Addon>,
    unpacked: u64,
}

impl Package {
    pub fn new(package_file: PathBuf) -> Result<Self, Error> {
        Self::new_told(package_file, |_| true)
    }

    /// `new`, telling `going` the bytes of the file copied so far; it stops when that says false.
    pub fn new_told(package_file: PathBuf, going: impl FnMut(u64) -> bool) -> Result<Self, Error> {
        let copies = copies();
        let _copying = copies.begin(); // until the work folder is gone, if this stops
        let stage = Stage::new("stage")?;
        let copy = stage.path().join("stage.ipa");
        let size = fs::metadata(&package_file)?.len();
        let copied = ensure_room(&[(
            stage.path(),
            room_to_copy(&package_file, stage.path(), size),
        )])
        .and_then(|()| Ok(copies.copy(&package_file, &copy, going)?));
        // The room told counts the unpacking to come.
        copied.map_err(|e| match e.or_no_room(size) {
            Error::NoRoom(_) => Error::NoRoom(size.saturating_add(unpacked_size(&package_file))),
            other => other,
        })?;
        Self::from_stage(stage, copy)
    }

    /// Opens `copy`, a file already in its own work folder `stage` (an upload from the phone), with no second copy.
    pub fn from_stage(stage: Stage, copy: PathBuf) -> Result<Self, Error> {
        let mut zip = ZipArchive::new(fs::File::open(&copy)?).map_err(reading_zip)?;
        let entries: Vec<String> = zip.file_names().map(str::to_owned).collect();
        let info_path = app_info_plist(&entries).ok_or(Error::PackageInfoPlistMissing)?;
        let info = info_in(&mut zip, info_path)?;
        let app_folder = info_path.trim_end_matches("/Info.plist").to_owned();
        let app_icon_data = icon(&mut zip, &app_folder, &info);
        let addons = addons(&mut zip, &entries, &app_folder);
        let unpacked = unpacked_bytes(&mut zip);

        Ok(Self {
            package_file: copy,
            stage: Arc::new(stage),
            info,
            entries,
            app_icon_data,
            addons,
            unpacked,
        })
    }

    /// The copy in the work folder.
    pub fn package_file(&self) -> &PathBuf {
        &self.package_file
    }

    /// Unpacks the package into its work folder and returns the app in Payload.
    pub fn get_package_bundle(&self) -> Result<Bundle, Error> {
        self.get_package_bundle_showing(|_| {})
    }

    /// As [Self::get_package_bundle], telling `shown` the share unpacked so far, from 0 to 1, as it goes.
    pub fn get_package_bundle_showing(&self, shown: impl FnMut(f32)) -> Result<Bundle, Error> {
        self.clear_unpacked()?; // a retry would meet the first try's links
        let mut zip = ZipArchive::new(fs::File::open(&self.package_file)?).map_err(reading_zip)?;
        let needed = unpacked_bytes(&mut zip);
        ensure_room(&[(self.stage.path(), needed)])?;
        unpack(&mut zip, self.stage.path(), shown).map_err(|e| {
            let _ = self.clear_unpacked(); // no part of it stays
            e.or_no_room(needed)
        })?;
        let app = fs::read_dir(self.payload())?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.is_dir() && path.extension().is_some_and(|e| e == "app"))
            .ok_or(Error::PackageInfoPlistMissing)?;
        Bundle::new(app)
    }

    /// Removes what unpacking the zip makes, never the lock.
    fn clear_unpacked(&self) -> Result<(), Error> {
        for entry in &self.entries {
            let mut parts = Path::new(entry).components();
            let Some(Component::Normal(top)) = parts.find(|part| *part != Component::CurDir) else {
                continue;
            };
            let path = self.stage.path().join(top);
            if top.to_string_lossy().starts_with(".in-use") || path == self.package_file {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&path)?,
                Ok(_) => fs::remove_file(&path)?,
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// The bytes the app takes unpacked.
    pub fn unpacked_bytes(&self) -> u64 {
        self.unpacked
    }

    /// The bytes still to be written in the work folder before the app is installed or, with `saving`, saved: what
    /// isn't unpacked yet, and a saved app's new file (about the size of the one opened).
    pub fn bytes_to_write(&self, saving: bool) -> u64 {
        let unpack = self
            .unpacked_bytes()
            .saturating_sub(folder_bytes(&self.payload()));
        unpack.saturating_add(if saving { self.bytes_to_pack() } else { 0 })
    }

    /// A saved app's new file, less the one it replaces: about the size of the one opened, and never more than
    /// everything in it.
    fn bytes_to_pack(&self) -> u64 {
        let size = |path: &Path| fs::symlink_metadata(path).map_or(0, |m| m.len());
        let whole = size(&self.package_file).min(self.unpacked_bytes());
        whole.saturating_sub(size(&self.resigned()))
    }

    fn resigned(&self) -> PathBuf {
        self.stage.path().join("resigned.ipa")
    }

    /// The file to install or export: a fresh .ipa of the unpacked Payload when `path` is a folder (the signed
    /// app), otherwise the copy as it came. Both are in the work folder, so use it before the package is dropped.
    pub fn get_archive_based_on_path(&self, path: &PathBuf) -> Result<PathBuf, Error> {
        self.get_archive_showing(path, |_| {})
    }

    /// As [Self::get_archive_based_on_path], telling `shown` the share packed so far, from 0 to 1, as it goes.
    pub fn get_archive_showing(
        &self,
        path: &PathBuf,
        shown: impl FnMut(f32),
    ) -> Result<PathBuf, Error> {
        self.archive(path, u64::MAX, shown)
    }

    /// As [Self::get_archive_based_on_path], for a file of at most `limit` bytes, the zip's own records included. A
    /// bigger one is an I/O error of the kind `FileTooLarge`, and no part of it stays.
    pub fn get_archive_at_most(&self, path: &PathBuf, limit: u64) -> Result<PathBuf, Error> {
        self.archive(path, limit, |_| {})
    }

    fn archive(
        &self,
        path: &PathBuf,
        limit: u64,
        mut shown: impl FnMut(f32),
    ) -> Result<PathBuf, Error> {
        if !path.is_dir() {
            if fs::metadata(&self.package_file)?.len() > limit {
                return Err(io::Error::from(io::ErrorKind::FileTooLarge).into());
            }
            return Ok(self.package_file.clone());
        }
        if !fs::symlink_metadata(self.payload())?.is_dir() {
            return Err(Error::PackageNotAsDescribed);
        }
        let (out, needed) = (self.resigned(), self.bytes_to_pack());
        ensure_room(&[(self.stage.path(), needed)])?;
        // An earlier try's file, or something the app's own zip put there: never written through.
        if fs::symlink_metadata(&out).is_ok() {
            fs::remove_file(&out)?;
        }
        let file = Limited::new(fs::File::create_new(&out)?, limit);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let (mut done, total) = (0, folder_bytes(&self.payload()).max(1));
        let mut packed = |bytes: u64| {
            done += bytes;
            shown(done as f32 / total as f32);
        };
        // The writer is gone when this returns: dropped after an error, it still writes to the file.
        let write = || -> Result<(), Error> {
            let mut zip = ZipWriter::new(file);
            let payload = packing::Folder::open(&self.payload())?;
            add_folder(
                &mut zip,
                payload,
                Path::new("Payload"),
                options,
                &mut packed,
            )?;
            Ok(zip.finish().map(drop)?)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&out); // no part of it stays
            match e.or_no_room(needed) {
                Error::Zip(zip::result::ZipError::Io(e))
                    if e.kind() == io::ErrorKind::FileTooLarge =>
                {
                    Error::Io(e)
                }
                other => other,
            }
        })?;
        Ok(out)
    }

    /// LiveContainer with SideStore inside is told by SideStore's framework, every other kind by its bundle ID.
    pub fn kind(&self) -> SignerApp {
        let has_sidestore = |e: &String| e.contains("SideStoreApp.framework");
        match self.entries.iter().any(has_sidestore) {
            true => SignerApp::LiveContainerAndSideStore,
            false => SignerApp::from_bundle_identifier(self.get_bundle_identifier()),
        }
    }

    /// SideStore's own WireGuard file, from the SideStore in this app, without its blank lines.
    pub fn sidestore_tunnel(&self) -> Option<String> {
        let name = self
            .entries
            .iter()
            .find(|e| undotted(e).starts_with("Payload/") && e.ends_with("/SideStore.conf"))?;
        let mut zip = ZipArchive::new(fs::File::open(&self.package_file).ok()?).ok()?;
        let tunnel = String::from_utf8(read_entry(&mut zip, name).ok()?).ok()?;
        let lines = tunnel.lines().map(str::trim).filter(|l| !l.is_empty());
        let tunnel = lines.collect::<Vec<_>>().join("\n");
        tunnel.starts_with("[Interface]").then_some(tunnel)
    }

    /// Resets the choices for this kind of app.
    pub fn load_into_signer_options(&self, settings: &mut SignerOptions) {
        *settings = SignerOptions::new_for_app(self.kind());
    }

    /// Made for the Apple TV: Xcode's `DTPlatformName`, or 3 (Apple TV) in `UIDeviceFamily`.
    pub fn for_apple_tv(&self) -> bool {
        let family = self.info.get("UIDeviceFamily").and_then(Value::as_array);
        let tv = |v: &Value| v.as_unsigned_integer() == Some(3);
        self.platform() == sidelight_core::developer::Platform::Tvos
            || family.is_some_and(|f| f.iter().any(tv))
    }

    fn payload(&self) -> PathBuf {
        self.stage.path().join("Payload")
    }
}

impl PlistInfoTrait for Package {
    fn info_string(&self, key: &str) -> Option<String> {
        Some(self.info.get(key)?.as_string()?.to_owned())
    }
}

/// An entry's name without the `./` some programs put before every one.
fn undotted(name: &str) -> &str {
    name.strip_prefix("./").unwrap_or(name)
}

/// The app's own Info.plist: `Payload/<app>/Info.plist`, the first listed if there are several.
pub fn app_info_plist(entries: &[String]) -> Option<&str> {
    entries.iter().map(String::as_str).find(|e| {
        let e = undotted(e);
        e.starts_with("Payload/") && e.ends_with("/Info.plist") && e.matches('/').count() == 2
    })
}

fn info_in(zip: &mut ZipArchive<fs::File>, info_path: &str) -> Result<Dictionary, Error> {
    Ok(plist::from_bytes(&read_entry(zip, info_path)?)?)
}

/// The Info.plist of the app in an .ipa file, read where it is, with nothing copied.
pub fn app_info(file: &Path) -> Result<Dictionary, Error> {
    let mut zip = ZipArchive::new(fs::File::open(file)?).map_err(reading_zip)?;
    let entries: Vec<String> = zip.file_names().map(str::to_owned).collect();
    let info_path = app_info_plist(&entries).ok_or(Error::PackageInfoPlistMissing)?;
    info_in(&mut zip, info_path)
}

/// The most an Info.plist or icon may unpack to: real ones are well under 1 MB.
const ENTRY_LIMIT: u64 = 8 << 20;

fn read_entry(zip: &mut ZipArchive<fs::File>, name: &str) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    zip.by_name(name)
        .map_err(reading_zip)?
        .take(ENTRY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(reading)?;
    if bytes.len() as u64 > ENTRY_LIMIT {
        return Err(Error::PackageNotAsDescribed);
    }
    Ok(bytes)
}

/// A failure reading the app file: damage inside it has its own words, this computer's trouble stays its own.
fn reading(e: io::Error) -> Error {
    use io::ErrorKind::{InvalidData, InvalidInput, UnexpectedEof};
    match e.kind() {
        InvalidData | InvalidInput | UnexpectedEof => Error::PackageDamaged,
        _ => e.into(),
    }
}

/// As [reading], for the zip's own failures.
fn reading_zip(e: ZipError) -> Error {
    match e {
        ZipError::InvalidArchive(_) => Error::PackageDamaged,
        ZipError::Io(e) => reading(e),
        e => e.into(),
    }
}

/// The app's own add-ons, read from their Info.plist: each folder `addons::named` knows, directly inside it. One whose
/// plist can't be read is still listed, by its folder's name.
fn addons(zip: &mut ZipArchive<fs::File>, entries: &[String], app_folder: &str) -> Vec<Addon> {
    let mut found = Vec::new();
    for entry in entries {
        let inside = entry
            .strip_prefix(app_folder)
            .and_then(|e| e.strip_prefix('/')?.strip_suffix("/Info.plist"));
        let Some((folder, kind)) = inside.and_then(addons::named) else {
            continue;
        };
        let info: Option<Dictionary> = read_entry(zip, entry)
            .ok()
            .and_then(|bytes| plist::from_bytes(&bytes).ok());
        let text = |key: &str| {
            let value = info.as_ref()?.get(key)?.as_string()?;
            Some(value.trim().to_owned()).filter(|v| !v.is_empty())
        };
        let extension = || {
            let extension = info.as_ref()?.get("NSExtension")?.as_dictionary()?;
            extension.get("NSExtensionPointIdentifier")?.as_string()
        };
        let point = match kind {
            "" => extension().unwrap_or_default(),
            kind => kind,
        };
        let stem = folder.rsplit('/').next().unwrap_or(&folder);
        found.push(Addon {
            name: text("CFBundleDisplayName")
                .or_else(|| text("CFBundleName"))
                .unwrap_or_else(|| {
                    stem.rsplit_once('.')
                        .map_or(stem, |(name, _)| name)
                        .to_owned()
                }),
            point: point.to_owned(),
            folder,
        });
    }
    found
}

/// The app's widest icon as an ordinary PNG, from its iPhone, iPad and old lists of names (old ones end
/// in ".png"), at every scale.
fn icon(zip: &mut ZipArchive<fs::File>, app_folder: &str, info: &Dictionary) -> Option<Vec<u8>> {
    let strings = |list: Option<&Value>| {
        let list = list
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        list.iter()
            .filter_map(Value::as_string)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let primary = |key: &str| {
        let icons = info.get(key).and_then(Value::as_dictionary);
        let primary = icons
            .and_then(|d| d.get("CFBundlePrimaryIcon"))
            .and_then(Value::as_dictionary);
        strings(primary.and_then(|d| d.get("CFBundleIconFiles")))
    };
    let mut names: Vec<String> = Vec::new();
    for name in [
        primary("CFBundleIcons"),
        primary("CFBundleIcons~ipad"),
        strings(info.get("CFBundleIconFiles")),
    ]
    .concat()
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }

    let candidates = names.iter().flat_map(|name| {
        let name = name.strip_suffix(".png").unwrap_or(name);
        ["@3x.png", "@2x.png", "@1x.png", ".png"].map(|scale| format!("{app_folder}/{name}{scale}"))
    });
    let found = candidates
        .filter_map(|path| read_entry(zip, &path).ok())
        .filter(|png| !png.is_empty())
        .map(|png| cgbi::normalize(png, 4096)); // far more than any icon has
    found.fold(None, |best: Option<Vec<u8>>, png| match &best {
        Some(kept) if png_width(kept) >= png_width(&png) => best,
        _ => Some(png),
    })
}

/// A PNG's width (0 without a header).
fn png_width(png: &[u8]) -> u32 {
    match (png.get(12..16), png.get(16..20)) {
        (Some(b"IHDR"), Some(w)) => u32::from_be_bytes([w[0], w[1], w[2], w[3]]),
        _ => 0,
    }
}

mod packing;

/// Archive names are relative to the stage. Link targets must stay inside Payload.
fn add_folder<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    folder: packing::Folder,
    relative: &Path,
    options: SimpleFileOptions,
    packed: &mut dyn FnMut(u64),
) -> Result<(), Error> {
    for entry in folder.entries()? {
        let (leaf, kind) = entry.map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData => Error::PackageNotAsDescribed,
            _ => Error::Io(e),
        })?;
        let path = relative.join(leaf);
        let name = path.to_string_lossy().replace('\\', "/");
        match kind {
            packing::Entry::Link(target) => {
                points_at(Path::new("Payload"), &path, &target)
                    .ok_or(Error::PackageNotAsDescribed)?;
                let target = target.to_str().ok_or(Error::PackageNotAsDescribed)?;
                #[cfg(windows)]
                let target = &target.replace('\\', "/");
                if target.contains('\\') {
                    return Err(Error::PackageNotAsDescribed);
                }
                zip.add_symlink(name, target, options)?;
            }
            packing::Entry::File(mut file) => {
                let large = file.metadata()?.len() >= LARGE_FILE;
                zip.start_file(name, options.large_file(large))?;
                let mut buffer = vec![0u8; 1 << 20];
                loop {
                    let read = file.read(&mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    zip.write_all(&buffer[..read])?;
                    packed(read as u64);
                }
            }
            packing::Entry::Folder(child) => {
                zip.add_directory(name, options)?;
                add_folder(zip, child, &path, options, packed)?;
            }
        }
    }
    Ok(())
}

/// A file that can't grow past `limit` bytes. The zip writer goes back to fill in sizes, so what counts is where a
/// write ends, not how much was written in all.
struct Limited<W> {
    inner: W,
    at: u64,
    limit: u64,
}

impl<W> Limited<W> {
    /// `inner` is at its start.
    fn new(inner: W, limit: u64) -> Self {
        Self {
            inner,
            at: 0,
            limit,
        }
    }
}

impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.at.saturating_add(bytes.len() as u64) > self.limit {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.inner.write(bytes)?;
        self.at += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<W: Seek> Seek for Limited<W> {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.at = self.inner.seek(to)?;
        Ok(self.at)
    }
}

/// The bytes of every file in `folder`, its folders' included.
pub fn folder_bytes(folder: &Path) -> u64 {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_bytes(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// The bytes the .ipa at `file` takes unpacked, or 0 when a brief look doesn't tell.
fn unpacked_size(file: &Path) -> u64 {
    let zip = fs::File::open(file)
        .ok()
        .and_then(|f| ZipArchive::new(Briefly(f, 64 << 20)).ok());
    zip.map_or(0, |mut zip| unpacked_bytes(&mut zip))
}

/// A file read for so many bytes and no more: a zip's list of files is looked for through all of one with something
/// before it, or that isn't a zip.
struct Briefly(fs::File, u64);

impl Read for Briefly {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(into)?;
        self.1 = (self.1.checked_sub(read as u64)).ok_or(io::ErrorKind::TimedOut)?;
        Ok(read)
    }
}

impl io::Seek for Briefly {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

/// The sizes `zip` gives its files, added up.
pub(crate) fn unpacked_bytes<R: Read + io::Seek>(zip: &mut ZipArchive<R>) -> u64 {
    (0..zip.len())
        .filter_map(|i| Some(zip.by_index_raw(i).ok()?.size()))
        .fold(0, u64::saturating_add)
}

/// Unpacks `zip` into `into`, a fresh work folder. Each file stops at the size the zip gives it, so a faked
/// app can't fill the drive; links are made last, so nothing is written through one.
fn unpack(
    zip: &mut ZipArchive<fs::File>,
    into: &Path,
    mut shown: impl FnMut(f32),
) -> Result<(), Error> {
    let into = into.canonicalize()?;
    let mut links = Vec::new();
    let total = unpacked_bytes(zip);
    let (mut done, mut buffer) = (0u64, vec![0u8; 1 << 20]);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(reading_zip)?;
        let path = into.join(entry.enclosed_name().ok_or(Error::PackageNotAsDescribed)?);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let (size, is_link, mode) = (entry.size(), entry.is_symlink(), entry.unix_mode());
        let mut capped = (&mut entry).take(size + 1);
        if is_link {
            let mut target = String::new();
            capped
                .take(4096)
                .read_to_string(&mut target)
                .map_err(reading)?;
            links.push((path, target));
            continue;
        }
        let (mut file, mut written) = (fs::File::create(&path)?, 0);
        let mut program = false;
        loop {
            let read = capped.read(&mut buffer).map_err(reading)?;
            if read == 0 {
                break;
            }
            program |= written == 0 && PROGRAMS.iter().any(|p| buffer[..read].starts_with(p));
            file.write_all(&buffer[..read])?;
            written += read as u64;
            done += read as u64;
            shown(done as f32 / total.max(1) as f32);
        }
        if written > size {
            return Err(Error::PackageNotAsDescribed);
        }
        #[cfg(unix)]
        if let Some(mode) = mode.or(program.then_some(0o644)) {
            use std::os::unix::fs::PermissionsExt;
            // Ours to read and change, whatever the zip says: signing rewrites Info.plist and more. A Mac starts no
            // program without its mark, which app files made on Windows or saved by Sidelight lack.
            let ours = if program { 0o711 } else { 0o600 };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777 | ours))?;
        }
        #[cfg(not(unix))]
        let _ = (mode, program);
    }
    make_links(&into, links)
}

/// Makes each link (where it goes, what it points at) in the folder `into` as what it points at: a real one is signed but
/// never sent to a device, and Windows seldom makes them. One pointing at nothing, or at a folder it is in, is left out.
/// One that can't be made is told once the rest are, else one that leads out of `into`.
pub(crate) fn make_links(into: &Path, links: Vec<(PathBuf, String)>) -> Result<(), Error> {
    let (mut left, mut failed) = (Vec::new(), None);
    for (path, target) in links {
        match points_at(into, &path, Path::new(&target)) {
            Some(at) if path.starts_with(&at) => {}
            Some(at) => left.push((path, at)),
            None => failed = Some(Error::PackageNotAsDescribed),
        }
    }
    let mut wait = true; // a folder's own links are made before one to that folder, while any still can be
    loop {
        let before: Vec<PathBuf> = left.iter().map(|(path, _)| path.clone()).collect();
        left.retain(|(path, at)| {
            if wait && before.iter().any(|other| other.starts_with(at)) {
                return true;
            }
            match mirror(at, path) {
                Ok(()) => false,
                Err(e) if e.kind() == io::ErrorKind::NotFound => true,
                Err(e) => {
                    failed = Some(e.into());
                    false
                }
            }
        });
        let made = left.len() < before.len();
        if left.is_empty() || !(made || wait) {
            return failed.map_or(Ok(()), Err);
        }
        wait = made;
    }
}

/// What the link at `path` points at, told from its words alone. Its target must be relative, climb only at its start
/// and stay inside `into`.
fn points_at(into: &Path, path: &Path, target: &Path) -> Option<PathBuf> {
    let mut at = path.parent()?.to_path_buf();
    let mut climbing = true;
    for part in target.components() {
        match part {
            Component::ParentDir if climbing => _ = at.pop(),
            Component::Normal(name) => {
                climbing = false;
                at.push(name);
            }
            Component::CurDir => {}
            _ => return None,
        }
        if !at.starts_with(into) {
            return None;
        }
    }
    Some(at)
}

/// Makes `to` hold what `from` holds, each file a hard link to the same one (no rights needed, no extra space).
fn mirror(from: &Path, to: &Path) -> io::Result<()> {
    let folder = fs::metadata(from)?.is_dir();
    if to.is_symlink() || to.is_file() {
        fs::remove_file(to)?; // from the copy this one goes over
    }
    if !folder {
        return fs::hard_link(from, to);
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        mirror(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::room::Room;

    const MB: usize = 1 << 20;

    /// A zip of `files` (name, bytes, mode) and `links` (name, target), in a work folder of its own.
    fn zip_of(files: &[(&str, &[u8], u32)], links: &[(&str, &str)]) -> (Stage, PathBuf) {
        let stage = Stage::new("test").unwrap();
        let path = stage.path().join("app.ipa");
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, bytes, mode) in files {
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(*mode);
            zip.start_file(*name, options).unwrap();
            io::Write::write_all(&mut zip, bytes).unwrap();
        }
        for (name, target) in links {
            zip.add_symlink(*name, *target, SimpleFileOptions::default())
                .unwrap();
        }
        zip.finish().unwrap();
        (stage, path)
    }

    fn unpacked(path: &Path) -> (Stage, Result<(), Error>) {
        let into = Stage::new("test").unwrap();
        let result = unpack(
            &mut ZipArchive::new(fs::File::open(path).unwrap()).unwrap(),
            into.path(),
            |_| {},
        );
        (into, result)
    }

    #[test]
    fn sidestores_wireguard_file_is_read_from_the_app() {
        let info = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict/></plist>"#;
        let tunnel = |place: &str, said: &str| {
            let files = [
                ("Payload/A.app/Info.plist", &info[..], 0o644),
                (place, said.as_bytes(), 0o644),
            ];
            let (_stage, path) = zip_of(&files, &[]);
            Package::new(path).unwrap().sidestore_tunnel()
        };
        let inside = "Payload/A.app/Frameworks/SideStoreApp.framework/SideStore.conf";
        let said =
            "[Interface]\r\nAddress = 10.7.0.10/24\r\n\r\n[Peer]\r\nPersistentKeepalive = 25\r\n";
        let kept = "[Interface]\nAddress = 10.7.0.10/24\n[Peer]\nPersistentKeepalive = 25";
        assert_eq!(tunnel(inside, said).as_deref(), Some(kept));
        assert_eq!(
            tunnel("Payload/A.app/SideStore.conf", said).as_deref(),
            Some(kept)
        );
        assert_eq!(tunnel(inside, "something else"), None);
        assert_eq!(tunnel("Payload/A.app/Other.conf", said), None);
    }

    #[test]
    fn add_ons_are_listed_by_folder_with_their_name_and_kind() {
        let info = |body: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>{body}</dict></plist>"#
            )
        };
        let widget = info(
            "<key>CFBundleDisplayName</key><string>Weather</string><key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string></dict>",
        );
        let watch = info("<key>CFBundleName</key><string>Game</string>");
        let (_stage, path) = zip_of(
            &[
                (
                    "Payload/A.app/PlugIns/Widget.appex/Info.plist",
                    widget.as_bytes(),
                    0o644,
                ),
                (
                    "Payload/A.app/PlugIns/Odd.appex/Info.plist",
                    b"not a plist",
                    0o644,
                ),
                (
                    "Payload/A.app/PlugIns/Widget.appex/Deep.appex/Info.plist",
                    b"",
                    0o644,
                ),
                (
                    "Payload/A.app/Frameworks/F.framework/Info.plist",
                    b"",
                    0o644,
                ),
                ("Payload/B.app/PlugIns/Other.appex/Info.plist", b"", 0o644),
                (
                    "Payload/A.app/Watch/Game Watch.app/Info.plist",
                    watch.as_bytes(),
                    0o644,
                ),
                (
                    "Payload/A.app/Watch/Game Watch.app/PlugIns/Inner.appex/Info.plist",
                    widget.as_bytes(),
                    0o644,
                ),
                ("Payload/A.app/Watch/Bare.app/Info.plist", b"", 0o644),
            ],
            &[],
        );
        let mut zip = ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        let entries: Vec<String> = zip.file_names().map(str::to_owned).collect();
        let found = addons(&mut zip, &entries, "Payload/A.app");
        let mut got: Vec<_> = found
            .iter()
            .map(|a| (a.folder.as_str(), a.name.as_str(), a.point.as_str()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                ("Odd.appex", "Odd", ""),
                ("Watch/Bare.app", "Bare", addons::WATCH),
                ("Watch/Game Watch.app", "Game", addons::WATCH),
                ("Widget.appex", "Weather", "com.apple.widgetkit-extension")
            ]
        );
    }

    #[test]
    fn a_file_bigger_than_it_says_is_stopped() {
        let (_stage, path) = zip_of(&[("Payload/A.app/big", &vec![0; MB], 0o644)], &[]);
        // Claim 100 bytes in both headers, as a faked app would.
        let mut bytes = fs::read(&path).unwrap();
        let real = (MB as u32).to_le_bytes();
        let places: Vec<usize> = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == real)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(places.len(), 2);
        for at in places {
            bytes[at..at + 4].copy_from_slice(&100u32.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let (into, result) = unpacked(&path);
        assert!(
            matches!(result, Err(Error::PackageNotAsDescribed)),
            "{result:?}"
        );
        let written = fs::metadata(into.path().join("Payload/A.app/big")).map_or(0, |m| m.len());
        assert!(written <= 101, "wrote {written} bytes");
    }

    const PLIST: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>a.b</string></dict></plist>"#;

    /// An app claiming to unpack to more than any disk here holds is refused before a file of it is written.
    #[test]
    fn unpacking_more_than_the_disk_holds_is_refused_first() {
        let big: Vec<String> = (0..500).map(|i| format!("Payload/A.app/big{i}")).collect();
        let mut files = vec![("Payload/A.app/Info.plist", PLIST, 0o644)];
        files.extend(big.iter().map(|name| (name.as_str(), &b"x"[..], 0o644)));
        let (stage, path) = zip_of(&files, &[]);
        // The zip's directory is told that each of those files is 4 GB.
        let mut zip = fs::read(&path).unwrap();
        let mut told = 0;
        for at in 0..zip.len() - 46 {
            if zip[at..at + 4] == *b"PK\x01\x02" && zip[at + 24..at + 28] == 1u32.to_le_bytes() {
                zip[at + 24..at + 28].copy_from_slice(&4_000_000_000u32.to_le_bytes());
                told += 1;
            }
        }
        assert_eq!(told, 500);
        fs::write(&path, zip).unwrap();
        let package = Package::from_stage(stage, path).unwrap();
        let unpacked = package.get_package_bundle();
        assert!(matches!(unpacked, Err(Error::NoRoom(n)) if n >= 2_000_000_000_000));
        assert!(!package.stage.path().join("Payload").exists());
    }

    /// A file longer than the disk's room isn't begun, whatever little of it is really written (a sparse one).
    #[test]
    fn opening_a_file_that_doesnt_fit_is_refused_before_a_byte() {
        let (_stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let size = fs::metadata(&path).unwrap().len();
        let _disk = Room::only(size - 1);
        let opened = Package::new_told(path.clone(), |_| panic!("begun with no room"));
        let needed = size + PLIST.len() as u64;
        assert!(matches!(opened, Err(Error::NoRoom(n)) if n == needed));
        let _disk = Room::only(size);
        Package::new(path).unwrap();
    }

    /// As a made-up file on a test PC, 2 TB of nothing with an app at its end: refused at once, not read through.
    #[cfg(unix)] // Windows would really set the room aside
    #[test]
    fn a_vast_file_is_refused_without_reading_it_through() {
        use io::Seek;
        let (_stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let app = fs::read(&path).unwrap();
        let mut file = fs::File::create(&path).unwrap();
        let start = file.seek(io::SeekFrom::Start(2_000_000_000_000)).unwrap();
        file.write_all(&app).unwrap();
        let _disk = Room::only(1_000_000_000);
        let opened = Package::new_told(path, |_| panic!("begun with no room"));
        assert!(matches!(opened, Err(Error::NoRoom(n)) if n == start + app.len() as u64));
    }

    #[test]
    fn packing_an_app_that_doesnt_fit_isnt_begun() {
        let (_stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        let _disk = Room::only(10);
        let packed = package.get_archive_showing(&app, |_| {});
        assert!(matches!(packed, Err(Error::NoRoom(_))), "{packed:?}");
        assert!(!package.resigned().exists());
    }

    /// Files marked read-only, or with no access at all, in the .ipa are ours to change once unpacked, one the zip
    /// holds twice included; a program stays one.
    #[cfg(unix)]
    #[test]
    fn every_unpacked_file_can_be_read_and_changed() {
        use crate::ours::tests::mode;
        let files: [(&str, &[u8], u32); 6] = [
            ("Payload/A.app/Info.plist", PLIST, 0o444),
            ("Payload/A.app/A", b"program", 0o555),
            ("Payload/A.app/closed", b"x", 0o001),
            ("Payload/A.app/PlugIns/B.appex/Info.plist", PLIST, 0o400),
            ("Payload/A.app/shared", b"x", 0o664),
            ("Payload/A.app/_CodeSignature/CodeResources", b"x", 0o444),
        ];
        let (_stage, path) = zip_of(&files, &[]);
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        let modes = files.map(|(name, ..)| {
            let file = app.join(name.strip_prefix("Payload/A.app/").unwrap());
            fs::write(&file, b"changed").unwrap();
            mode(&file)
        });
        assert_eq!(modes, [0o644, 0o755, 0o601, 0o600, 0o664, 0o644]);
    }

    #[cfg(target_os = "macos")] // root reads any file, as on a Linux test machine
    #[test]
    fn packing_that_stops_part_way_leaves_no_part() {
        use std::os::unix::fs::PermissionsExt;
        let (_stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        let unreadable = fs::Permissions::from_mode(0o000);
        fs::set_permissions(app.join("Info.plist"), unreadable).unwrap();
        assert!(package.get_archive_showing(&app, |_| {}).is_err());
        assert!(!package.resigned().exists());
    }

    /// The zip's directory says a file is a byte shorter than it is: found once it's written.
    #[test]
    fn unpacking_that_stops_part_way_leaves_no_part() {
        let (stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let mut zip = fs::read(&path).unwrap();
        let entry = zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let short = (PLIST.len() as u32 - 1).to_le_bytes();
        zip[entry + 24..entry + 28].copy_from_slice(&short);
        fs::write(&path, zip).unwrap();
        let into = Stage::new("test").unwrap();
        let _ = &stage;
        let copy = into.path().join("stage.ipa");
        fs::copy(&path, &copy).unwrap();
        let Ok(package) = Package::from_stage(into, copy) else {
            panic!("it opens")
        };
        assert!(package.get_package_bundle().is_err());
        assert!(!package.stage.path().join("Payload").exists());
    }

    /// Saving a signed app whose one file is over 4 GiB needs the zip's large-file form.
    #[cfg(unix)] // Windows would really set the room aside
    #[test]
    fn a_file_over_4_gib_is_saved() {
        let (_stage, path) = zip_of(&[("Payload/A.app/Info.plist", PLIST, 0o644)], &[]);
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        let size = u64::from(u32::MAX) + 100_000_000;
        // A file of zeros that takes no room on the disk.
        fs::File::create(app.join("Big"))
            .unwrap()
            .set_len(size)
            .unwrap();
        let saved = package.get_archive_showing(&app, |_| {}).unwrap();
        let mut zip = ZipArchive::new(fs::File::open(saved).unwrap()).unwrap();
        assert_eq!(zip.by_name("Payload/A.app/Big").unwrap().size(), size);
    }

    /// An unpacked app to pack again, with `links` in it.
    #[cfg(unix)]
    fn app_with(links: &[(&str, &str)]) -> (Stage, Package, PathBuf) {
        let files: [(&str, &[u8], u32); 2] = [
            ("Payload/A.app/Info.plist", PLIST, 0o644),
            ("Payload/A.app/F.framework/Versions/A/F", b"F", 0o755),
        ];
        let (stage, path) = zip_of(&files, &[]);
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        for (name, target) in links {
            std::os::unix::fs::symlink(target, app.join(name)).unwrap();
        }
        (stage, package, app)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exporting_a_tweak_keeps_local_links_and_skips_external_ones() {
        let (stage, package, app) = app_with(&[]);
        let bundle = package.get_package_bundle().unwrap();
        let tweak = stage.path().join("Extra.bundle");
        fs::create_dir(&tweak).unwrap();
        fs::write(tweak.join("Resource"), b"test").unwrap();
        std::os::unix::fs::symlink("Resource", tweak.join("Local")).unwrap();
        std::os::unix::fs::symlink("/var/jb/Other", tweak.join("External")).unwrap();
        crate::Tweak::new(&tweak, &bundle)
            .await
            .unwrap()
            .apply()
            .await
            .unwrap();
        let packed = package.get_archive_showing(&app, |_| {}).unwrap();
        let mut zip = ZipArchive::new(fs::File::open(&packed).unwrap()).unwrap();
        assert!(
            zip.by_name("Payload/A.app/Extra.bundle/Local")
                .unwrap()
                .is_file()
        );
        assert!(zip.by_name("Payload/A.app/Extra.bundle/External").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_packed_as_links_and_never_followed() {
        let links = [
            ("F.framework/Versions/Current", "A"),
            ("F.framework/F", "Versions/Current/F"),
            ("Up", "../A.app/Info.plist"),
            ("Loop", "."),
            ("Gone", "Nothing"),
        ];
        let (_stage, package, app) = app_with(&links);
        let packed = package.get_archive_showing(&app, |_| {}).unwrap();
        let mut zip = ZipArchive::new(fs::File::open(&packed).unwrap()).unwrap();
        for (name, target) in links {
            let mut entry = zip.by_name(&format!("Payload/A.app/{name}")).unwrap();
            assert!(entry.is_symlink(), "{name}");
            let mut held = String::new();
            entry.read_to_string(&mut held).unwrap();
            assert_eq!(held, target);
        }
        // Nothing is packed a second time through a link.
        let files = (0..zip.len())
            .filter(|i| zip.by_index(*i).unwrap().is_file())
            .count();
        assert_eq!(files, 2);
        let (into, result) = unpacked(&packed);
        result.unwrap();
        let f = into.path().join("Payload/A.app/F.framework/F");
        assert_eq!(fs::read(f).unwrap(), b"F");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_app_isnt_packed() {
        for target in [
            "/etc/hosts",
            "../../stage.ipa",
            "../..",
            "F.framework/../Info.plist",
            r"..\..\stage.ipa",
        ] {
            let (_stage, package, app) = app_with(&[("L", target)]);
            let packed = package.get_archive_showing(&app, |_| {});
            assert!(
                matches!(packed, Err(Error::PackageNotAsDescribed)),
                "{target}: {packed:?}"
            );
            assert!(!package.resigned().exists(), "{target}");
        }
    }

    /// A pipe would hold up whoever opens it.
    #[cfg(unix)]
    #[test]
    fn only_files_folders_and_links_are_packed() {
        use std::os::unix::ffi::OsStrExt;
        let (_stage, package, app) = app_with(&[]);
        let pipe = std::ffi::CString::new(app.join("Pipe").as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-ended path.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let packed = package.get_archive_showing(&app, |_| {});
        assert!(
            matches!(packed, Err(Error::PackageNotAsDescribed)),
            "{packed:?}"
        );
        assert!(!package.resigned().exists());
    }

    /// The new file is never written through a link left where it goes.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_new_files_place_is_replaced() {
        let (_stage, package, app) = app_with(&[]);
        std::os::unix::fs::symlink(app.join("Info.plist"), package.resigned()).unwrap();
        let packed = package.get_archive_showing(&app, |_| {}).unwrap();
        assert!(fs::symlink_metadata(packed).unwrap().is_file());
        assert_eq!(fs::read(app.join("Info.plist")).unwrap(), PLIST);
    }

    #[test]
    fn a_packed_file_stops_at_its_limit() {
        // Bytes that don't pack smaller.
        let mut seed = 1u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .take(MB)
        .collect();
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/A", &noise, 0o755),
                ("Payload/A.app/Info.plist", PLIST, 0o644),
            ],
            &[],
        );
        let package = Package::new(path).unwrap();
        let app = package.get_package_bundle().unwrap().bundle_dir().clone();
        let whole = package.get_archive_based_on_path(&app).unwrap();
        let size = fs::metadata(whole).unwrap().len();
        let whole = package.get_archive_at_most(&app, size).unwrap();
        assert_eq!(fs::metadata(whole).unwrap().len(), size);
        // Part way through a file, and at the last byte of the zip's own records.
        for limit in [0, MB as u64 / 2, size - 1] {
            let packed = package.get_archive_at_most(&app, limit);
            assert!(
                matches!(&packed, Err(Error::Io(e)) if e.kind() == io::ErrorKind::FileTooLarge),
                "{limit}: {packed:?}"
            );
            assert!(!package.resigned().exists(), "{limit}");
        }
        // The file as it came, when nothing was unpacked to pack.
        let came = package.package_file().clone();
        let size = fs::metadata(&came).unwrap().len();
        assert_eq!(package.get_archive_at_most(&came, size).unwrap(), came);
        assert!(package.get_archive_at_most(&came, size - 1).is_err());
    }

    /// Room is asked for what's still to write: the unpacking once, and a saved file when saving.
    #[test]
    fn what_is_still_to_write_shrinks_as_it_is_written() {
        let program = vec![7u8; MB];
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/A", &program, 0o755),
                ("Payload/A.app/Info.plist", PLIST, 0o644),
            ],
            &[],
        );
        let package = Package::new(path).unwrap();
        let (unpacked, file) = (
            package.unpacked_bytes(),
            fs::metadata(package.package_file()).unwrap().len(),
        );
        assert_eq!(unpacked, (MB + PLIST.len()) as u64);
        assert_eq!(package.bytes_to_write(false), unpacked);
        assert_eq!(package.bytes_to_write(true), unpacked + file);
        package.get_package_bundle().unwrap();
        assert_eq!(package.bytes_to_write(false), 0);
    }

    /// An install tried again unpacks the same package a second time: the first try's links mustn't be in the way.
    /// An Info.plist or icon that swells when unpacked is refused before it fills the memory.
    #[test]
    fn an_info_plist_too_big_to_be_real_is_refused() {
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>a.b</string><key>Pad</key><string>{}</string></dict></plist>"#,
            "a".repeat(9 * MB)
        );
        let (stage, path) = zip_of(
            &[("Payload/A.app/Info.plist", plist.as_bytes(), 0o644)],
            &[],
        );
        assert!(matches!(
            Package::from_stage(stage, path),
            Err(Error::PackageNotAsDescribed)
        ));
    }

    /// Scrambles what `name` is stored as in the zip at `path`, as a download gone wrong does.
    fn scramble(path: &Path, name: &str) {
        let (start, len) = {
            let mut zip = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
            let entry = zip.by_name(name).unwrap();
            (entry.data_start().unwrap(), entry.compressed_size())
        };
        let mut bytes = fs::read(path).unwrap();
        bytes[start as usize..(start + len) as usize].fill(0xFF);
        fs::write(path, bytes).unwrap();
    }

    fn assert_damaged<T>(result: Result<T, Error>) {
        let error = result.err();
        assert!(matches!(error, Some(Error::PackageDamaged)), "{error:?}");
    }

    fn small_app() -> (Stage, PathBuf) {
        zip_of(
            &[
                ("Payload/A.app/Info.plist", PLIST, 0o644),
                ("Payload/A.app/Big", &[7; MB], 0o644),
            ],
            &[],
        )
    }

    #[test]
    fn a_scrambled_file_inside_says_the_app_file_is_damaged() {
        let (stage, path) = small_app();
        scramble(&path, "Payload/A.app/Big");
        let package = Package::from_stage(stage, path).unwrap();
        assert_damaged(package.get_package_bundle());
    }

    #[test]
    fn a_scrambled_info_plist_says_the_app_file_is_damaged() {
        let (stage, path) = small_app();
        scramble(&path, "Payload/A.app/Info.plist");
        assert_damaged(app_info(&path));
        assert_damaged(Package::from_stage(stage, path));
    }

    #[test]
    fn a_cut_off_app_file_says_it_is_damaged() {
        let (stage, path) = small_app();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        assert_damaged(app_info(&path));
        assert_damaged(Package::from_stage(stage, path));
    }

    #[test]
    fn a_file_that_fails_its_checksum_says_the_app_file_is_damaged() {
        let stage = Stage::new("test").unwrap();
        let path = stage.path().join("app.ipa");
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in [
            ("Payload/A.app/Info.plist", PLIST),
            ("Payload/A.app/Big", &[7; MB][..]),
        ] {
            zip.start_file(name, stored).unwrap();
            io::Write::write_all(&mut zip, bytes).unwrap();
        }
        zip.finish().unwrap();
        scramble(&path, "Payload/A.app/Big");
        let package = Package::from_stage(stage, path).unwrap();
        assert_damaged(package.get_package_bundle());
    }

    #[test]
    fn names_that_begin_with_a_dot_are_an_app_s_too() {
        let files: [(&str, &[u8], u32); 3] = [
            ("./Payload/A.app/Info.plist", PLIST, 0o644),
            ("./Payload/A.app/PlugIns/B.appex/Info.plist", PLIST, 0o644),
            ("./Payload/A.app/SideStore.conf", b"[Interface]", 0o644),
        ];
        let (_stage, path) = zip_of(&files, &[("./Payload/A.app/Same", "Info.plist")]);
        let package = Package::new(path.clone()).unwrap();
        assert_eq!(package.addons.len(), 1);
        for _ in 0..2 {
            let app = package.get_package_bundle().unwrap().bundle_dir().clone();
            assert_eq!(fs::read(app.join("Same")).unwrap(), PLIST);
            let added = app.join("PlugIns/Added.appex");
            assert!(!added.exists(), "left from the first try");
            fs::create_dir(added).unwrap();
        }
        assert!(app_info(&path).is_ok());
        assert_eq!(package.sidestore_tunnel().as_deref(), Some("[Interface]"));
    }

    /// A copy leaves out a link that leads out of it, so that one mustn't hide a file that couldn't be made.
    #[test]
    fn a_link_that_cant_be_made_is_told_before_one_that_leads_out() {
        let stage = Stage::new("test").unwrap();
        let into = stage.path();
        fs::write(into.join("file"), b"").unwrap();
        fs::create_dir(into.join("taken")).unwrap();
        let out = (into.join("out"), "../../file".to_owned());
        let taken = (into.join("taken"), "file".to_owned());
        let told = make_links(into, vec![out.clone(), taken]);
        assert!(matches!(told, Err(Error::Io(_))), "{told:?}");
        let told = make_links(into, vec![out]);
        assert!(
            matches!(told, Err(Error::PackageNotAsDescribed)),
            "{told:?}"
        );
    }

    #[test]
    fn an_app_with_links_unpacks_again_for_a_second_try() {
        let plist = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>a.b</string></dict></plist>"#;
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/Info.plist", plist, 0o644),
                (
                    "Payload/A.app/F.framework/Versions/A/F",
                    b"framework",
                    0o755,
                ),
                ("Symbols/x", b"symbols", 0o644),
            ],
            &[
                ("Payload/A.app/F.framework/Versions/Current", "A"),
                ("Symbols/S", "x"),
            ],
        );
        let package = Package::new(path).unwrap();
        package.get_package_bundle().unwrap();
        let app = package.get_package_bundle().unwrap();
        assert!(package.stage.path().join(".in-use").exists());
        let f = app.bundle_dir().join("F.framework/Versions/Current/F");
        assert_eq!(fs::read(f).unwrap(), b"framework");
    }

    /// Unpacking and packing report their share piece by piece, climbing to the whole.
    #[test]
    fn unpacking_and_packing_climb_as_they_go() {
        let plist = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>a.b</string></dict></plist>"#;
        let program = vec![7u8; 3 * MB];
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/A", &program, 0o755),
                ("Payload/A.app/Info.plist", plist, 0o644),
            ],
            &[],
        );
        let package = Package::new(path).unwrap();
        let climbs = |shares: &[f32]| {
            assert!(shares.len() > 3, "{shares:?}");
            assert!(shares.windows(2).all(|w| w[0] <= w[1]));
            assert_eq!(*shares.last().unwrap(), 1.0);
        };
        let mut unpacking = Vec::new();
        let app = package.get_package_bundle_showing(|share| unpacking.push(share));
        climbs(&unpacking);
        let mut packing = Vec::new();
        let dir = app.unwrap().bundle_dir().clone();
        package
            .get_archive_showing(&dir, |share| packing.push(share))
            .unwrap();
        climbs(&packing);
    }

    #[test]
    fn an_ordinary_app_unpacks_as_it_was() {
        let program = vec![7u8; 3 * MB];
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/A", &program, 0o755),
                ("Payload/A.app/Info.plist", b"plist", 0o644),
                (
                    "Payload/A.app/F.framework/Versions/A/F",
                    b"framework",
                    0o755,
                ),
            ],
            &[
                ("Payload/A.app/F.framework/F", "Versions/Current/F"),
                ("Payload/A.app/F.framework/Versions/Current", "A"),
                ("Payload/A.app/F.framework/Versions/A/Same", "F"),
                ("Payload/A.app/F.framework/Versions/A/A", "A"),
                ("Payload/A.app/F.framework/Versions/A/Gone", "Nothing"),
                ("Payload/A.app/Up", "../A.app/Info.plist"),
                ("Payload/A.app/Gone", "Nothing"),
            ],
        );
        let (into, result) = unpacked(&path);
        result.unwrap();
        let app = into.path().join("Payload/A.app");
        assert_eq!(fs::read(app.join("A")).unwrap(), program);
        assert_eq!(fs::read(app.join("F.framework/F")).unwrap(), b"framework");
        let current = app.join("F.framework/Versions/Current");
        assert_eq!(fs::read(current.join("Same")).unwrap(), b"framework");
        assert_eq!(fs::read_dir(current).unwrap().count(), 2); // not the link to itself, nor to nothing
        assert_eq!(fs::read(app.join("Up")).unwrap(), b"plist");
        #[cfg(unix)]
        {
            let real = |name: &str| !app.join(name).is_symlink();
            assert!(real("F.framework/F") && real("F.framework/Versions/Current") && real("Up"));
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |name: &str| fs::metadata(app.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode("A"), mode("Info.plist")), (0o755, 0o644));
        }
    }

    /// As one made on Windows is, and one Sidelight saved: it opens on a Mac all the same.
    #[cfg(unix)]
    #[test]
    fn a_program_without_its_mark_gets_it_back() {
        use std::os::unix::fs::PermissionsExt;
        let program = [&PROGRAMS[0][..], b"the rest"].concat();
        let (_stage, path) = zip_of(
            &[
                ("Payload/A.app/A", &program, 0o664),
                ("Payload/A.app/Info.plist", PLIST, 0o664),
            ],
            &[],
        );
        let (into, result) = unpacked(&path);
        result.unwrap();
        let mode = |name| {
            let file = into.path().join("Payload/A.app").join(name);
            fs::metadata(file).unwrap().permissions().mode() & 0o777
        };
        assert_eq!((mode("A"), mode("Info.plist")), (0o775, 0o664));
    }

    #[test]
    fn a_mirror_holds_the_same_files_without_copying_them() {
        let stage = Stage::new("test").unwrap();
        let from = stage.path().join("A");
        fs::create_dir_all(from.join("Sub")).unwrap();
        fs::write(from.join("x"), b"x").unwrap();
        fs::write(from.join("Sub/y"), b"y").unwrap();
        mirror(&from, &stage.path().join("B")).unwrap();
        assert_eq!(fs::read(stage.path().join("B/Sub/y")).unwrap(), b"y");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let inode = |p: &str| fs::metadata(stage.path().join(p)).unwrap().ino();
            assert_eq!(inode("A/x"), inode("B/x"));
        }
    }

    #[test]
    fn a_link_out_of_the_app_is_refused() {
        for (name, target) in [
            ("Payload/A.app/L", "/etc"),
            ("Payload/A.app/L", "../../../.."),
            ("Payload/A.app/L", "x/../../../.."),
            ("Payload/A.app/L", "Sub/../../../../.."),
        ] {
            let (_stage, path) = zip_of(&[("Payload/A.app/Sub/x", b"x", 0o644)], &[(name, target)]);
            let (into, result) = unpacked(&path);
            assert!(
                matches!(result, Err(Error::PackageNotAsDescribed)),
                "{target}: {result:?}"
            );
            assert!(
                fs::symlink_metadata(into.path().join(name)).is_err(),
                "{target}"
            );
        }
        // A link climbing back out through another link: inside on paper, outside on disk.
        let (_stage, path) = zip_of(
            &[("Payload/A.app/x", b"x", 0o644)],
            &[("Payload/A.app/U", ".."), ("Payload/A.app/L", "U/../../..")],
        );
        let (into, result) = unpacked(&path);
        assert!(
            matches!(result, Err(Error::PackageNotAsDescribed)),
            "{result:?}"
        );
        assert!(fs::symlink_metadata(into.path().join("Payload/A.app/L")).is_err());
        // A link inside another link's folder, both leading back round to one they are in: left out.
        let (_stage, path) = zip_of(
            &[("Payload/A.app/x", b"x", 0o644)],
            &[
                ("Payload/A.app/Out", ".."),
                ("Payload/A.app/Out/L", "../.."),
            ],
        );
        let (into, result) = unpacked(&path);
        result.unwrap();
        assert!(!into.path().join("Payload/A.app/Out/L").exists());
        assert!(
            fs::symlink_metadata(into.path().join("Payload/A.app/Out"))
                .unwrap()
                .is_dir()
        );
    }
}
