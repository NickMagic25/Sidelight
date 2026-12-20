//! An .ipa file: a zip whose Payload folder holds the app. It is copied into a work folder first, so the
//! original can be moved or deleted while it is signed, and everything made from it goes in that folder too.

use crate::{
    Bundle, Error, PlistInfoTrait, SignerApp, SignerOptions, addons, addons::Addon, cgbi,
    stage::Stage,
};
use plist::{Dictionary, Value};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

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
}

impl Package {
    pub fn new(package_file: PathBuf) -> Result<Self, Error> {
        let stage = Stage::new("stage")?;
        let copy = stage.path().join("stage.ipa");
        fs::copy(&package_file, &copy)?;
        Self::from_stage(stage, copy)
    }

    /// Opens `copy`, a file already in its own work folder `stage` (an upload from the phone), with no second copy.
    pub fn from_stage(stage: Stage, copy: PathBuf) -> Result<Self, Error> {
        let mut zip = ZipArchive::new(fs::File::open(&copy)?)?;
        let entries: Vec<String> = (0..zip.len())
            .filter_map(|i| Some(zip.by_index(i).ok()?.name().to_owned()))
            .collect();
        let info_path = app_info_plist(&entries).ok_or(Error::PackageInfoPlistMissing)?;
        let info: Dictionary = plist::from_bytes(&read_entry(&mut zip, info_path)?)?;
        let app_folder = info_path.trim_end_matches("/Info.plist").to_owned();
        let app_icon_data = icon(&mut zip, &app_folder, &info);
        let addons = addons(&mut zip, &entries, &app_folder);

        Ok(Self {
            package_file: copy,
            stage: Arc::new(stage),
            info,
            entries,
            app_icon_data,
            addons,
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
        // Unpacked afresh (a retry would meet the first try's links); only what the zip makes goes, never the lock.
        for top in self.entries.iter().filter_map(|e| e.split('/').next()) {
            let path = self.stage.path().join(top);
            let one_name = matches!(
                Path::new(top).components().collect::<Vec<_>>()[..],
                [Component::Normal(_)]
            );
            if !one_name || top.starts_with(".in-use") || path == self.package_file {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&path)?,
                Ok(_) => fs::remove_file(&path)?,
                Err(_) => {}
            }
        }
        unpack(
            &mut ZipArchive::new(fs::File::open(&self.package_file)?)?,
            self.stage.path(),
            shown,
        )?;
        let app = fs::read_dir(self.payload())?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.is_dir() && path.extension().is_some_and(|e| e == "app"))
            .ok_or(Error::PackageInfoPlistMissing)?;
        Bundle::new(app)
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
        mut shown: impl FnMut(f32),
    ) -> Result<PathBuf, Error> {
        if !path.is_dir() {
            return Ok(self.package_file.clone());
        }
        let out = self.stage.path().join("resigned.ipa");
        let mut zip = ZipWriter::new(fs::File::create(&out)?);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let (mut done, total) = (0, folder_bytes(&self.payload()).max(1));
        let mut packed = |bytes: u64| {
            done += bytes;
            shown(done as f32 / total as f32);
        };
        add_folder(
            &mut zip,
            &self.payload(),
            self.stage.path(),
            options,
            &mut packed,
        )?;
        zip.finish()?;
        Ok(out)
    }

    /// Resets the choices for the kind of app this is: LiveContainer with SideStore inside is told by
    /// SideStore's framework, every other kind by its bundle ID.
    pub fn load_into_signer_options(&self, settings: &mut SignerOptions) {
        let app = if self
            .entries
            .iter()
            .any(|e| e.contains("SideStoreApp.framework"))
        {
            SignerApp::LiveContainerAndSideStore
        } else {
            SignerApp::from_bundle_identifier(self.get_bundle_identifier())
        };
        *settings = SignerOptions::new_for_app(app);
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

/// The app's own Info.plist: `Payload/<app>/Info.plist`, the first listed if there are several.
pub fn app_info_plist(entries: &[String]) -> Option<&str> {
    entries.iter().map(String::as_str).find(|e| {
        e.starts_with("Payload/") && e.ends_with("/Info.plist") && e.matches('/').count() == 2
    })
}

/// The most an Info.plist or icon may unpack to: real ones are well under 1 MB.
const ENTRY_LIMIT: u64 = 8 << 20;

fn read_entry(zip: &mut ZipArchive<fs::File>, name: &str) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    zip.by_name(name)?
        .take(ENTRY_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > ENTRY_LIMIT {
        return Err(Error::PackageNotAsDescribed);
    }
    Ok(bytes)
}

/// The app's own add-ons, read from their Info.plist: each folder `PlugIns/<name>.appex` directly inside it, and each
/// Apple Watch app `Watch/<name>.app`. One whose plist can't be read is still listed, by its folder's name.
fn addons(zip: &mut ZipArchive<fs::File>, entries: &[String], app_folder: &str) -> Vec<Addon> {
    let (plug_ins, watch) = (
        format!("{app_folder}/PlugIns/"),
        format!("{app_folder}/Watch/"),
    );
    let mut found = Vec::new();
    for entry in entries {
        let in_folder = |inside: &String, ending: &str| {
            let folder = entry.strip_prefix(inside)?.strip_suffix("/Info.plist")?;
            (folder.ends_with(ending) && !folder.contains('/')).then_some(folder)
        };
        let (folder, is_watch) = match (in_folder(&plug_ins, ".appex"), in_folder(&watch, ".app")) {
            (Some(folder), _) => (folder.to_owned(), false),
            (_, Some(folder)) => (format!("Watch/{folder}"), true),
            _ => continue,
        };
        let info: Option<Dictionary> = read_entry(zip, entry)
            .ok()
            .and_then(|bytes| plist::from_bytes(&bytes).ok());
        let text = |key: &str| {
            let value = info.as_ref()?.get(key)?.as_string()?;
            Some(value.trim().to_owned()).filter(|v| !v.is_empty())
        };
        let point = match is_watch {
            true => addons::WATCH,
            false => info
                .as_ref()
                .and_then(|info| info.get("NSExtension")?.as_dictionary())
                .and_then(|ext| ext.get("NSExtensionPointIdentifier")?.as_string())
                .unwrap_or_default(),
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
        .map(cgbi::normalize);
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

/// Adds everything under `folder` to the zip, named from `root` with forward slashes, in the order the
/// folder lists it: files compressed, folders as their own entries.
fn add_folder(
    zip: &mut ZipWriter<fs::File>,
    folder: &Path,
    root: &Path,
    options: SimpleFileOptions,
    packed: &mut dyn FnMut(u64),
) -> Result<(), Error> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|_| Error::PackageInfoPlistMissing)?;
        let name = relative.to_string_lossy().replace('\\', "/");
        if path.is_file() {
            zip.start_file(name, options)?;
            let (mut file, mut buffer) = (fs::File::open(&path)?, vec![0u8; 1 << 20]);
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                zip.write_all(&buffer[..read])?;
                packed(read as u64);
            }
        } else if path.is_dir() {
            zip.add_directory(name, options)?;
            add_folder(zip, &path, root, options, packed)?;
        }
    }
    Ok(())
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

/// Unpacks `zip` into `into`, a fresh work folder. Each file stops at the size the zip gives it, so a faked
/// app can't fill the drive; links are made last, so nothing is written through one.
fn unpack(
    zip: &mut ZipArchive<fs::File>,
    into: &Path,
    mut shown: impl FnMut(f32),
) -> Result<(), Error> {
    let into = into.canonicalize()?;
    let mut links = Vec::new();
    let total: u64 = (0..zip.len())
        .filter_map(|i| Some(zip.by_index_raw(i).ok()?.size()))
        .sum();
    let (mut done, mut buffer) = (0u64, vec![0u8; 1 << 20]);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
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
            capped.take(4096).read_to_string(&mut target)?;
            links.push((path, target));
            continue;
        }
        let (mut file, mut written) = (fs::File::create(&path)?, 0);
        loop {
            let read = capped.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            written += read as u64;
            done += read as u64;
            shown(done as f32 / total.max(1) as f32);
        }
        if written > size {
            return Err(Error::PackageNotAsDescribed);
        }
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    // A link to a link not made yet waits for it (Windows needs what it points at); one pointing at nothing is left out.
    loop {
        let before = links.len();
        let mut failed = None;
        links.retain(|(path, target)| match link(&into, path, target) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => {
                failed.get_or_insert(e);
                false
            }
            Ok(()) => false,
        });
        if let Some(e) = failed {
            return Err(e);
        }
        if links.is_empty() || links.len() == before {
            return Ok(());
        }
    }
}

/// Makes a link from the zip. Its target must be relative, climb only at its start and end inside `into`.
/// Every folder was made by the first pass, so no link can stand in for one.
fn link(into: &Path, path: &Path, target: &str) -> Result<(), Error> {
    let mut at = path
        .parent()
        .ok_or(Error::PackageNotAsDescribed)?
        .to_path_buf();
    let mut climbing = true;
    for part in Path::new(target).components() {
        match part {
            Component::ParentDir if climbing => _ = at.pop(),
            Component::Normal(name) => {
                climbing = false;
                at.push(name);
            }
            Component::CurDir => {}
            _ => return Err(Error::PackageNotAsDescribed),
        }
        if !at.starts_with(into) {
            return Err(Error::PackageNotAsDescribed);
        }
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, path)?;
    // Windows makes links only with Developer Mode on; hard links need no rights and no extra space.
    #[cfg(windows)]
    {
        if path.starts_with(&at) {
            return Err(Error::PackageNotAsDescribed);
        }
        mirror(&at, path)?;
    }
    Ok(())
}

/// Makes `to` hold what `from` holds, each file a hard link to the same one, folders made anew.
#[cfg(any(windows, test))]
fn mirror(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_dir() {
        return fs::hard_link(from, to);
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        mirror(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
                ("Payload/A.app/Up", "../A.app/Info.plist"),
                ("Payload/A.app/Gone", "Nothing"),
            ],
        );
        let (into, result) = unpacked(&path);
        result.unwrap();
        let app = into.path().join("Payload/A.app");
        assert_eq!(fs::read(app.join("A")).unwrap(), program);
        assert_eq!(fs::read(app.join("F.framework/F")).unwrap(), b"framework");
        assert_eq!(fs::read(app.join("Up")).unwrap(), b"plist");
        #[cfg(unix)]
        {
            assert!(
                fs::symlink_metadata(app.join("F.framework/F"))
                    .unwrap()
                    .is_symlink()
            );
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |name: &str| fs::metadata(app.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode("A"), mode("Info.plist")), (0o755, 0o644));
        }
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
        // A link inside another link's folder: that folder is already a real one, so the outer link can't be made.
        let (_stage, path) = zip_of(
            &[("Payload/A.app/x", b"x", 0o644)],
            &[
                ("Payload/A.app/Out", ".."),
                ("Payload/A.app/Out/L", "../.."),
            ],
        );
        let (into, result) = unpacked(&path);
        assert!(result.is_err());
        assert!(
            fs::symlink_metadata(into.path().join("Payload/A.app/Out"))
                .unwrap()
                .is_dir()
        );
    }
}
