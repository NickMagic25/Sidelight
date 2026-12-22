//! An upload made into an app (design, "3. The file"): an .ipa or .tipa as it is; a .zip that is itself an app, or
//! holds exactly one .ipa or .tipa (`__MACOSX` ignored, no zips in zips); nothing else. The name the file had on the
//! phone only says which kind it is: it is never used as a path.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rust_i18n::t;
use sidelight_utils::{Package, Stage, app_info_plist};
use zip::ZipArchive;

/// The biggest file taken, and the most an app may unpack to (small in tests, to try it).
#[cfg(not(test))]
pub const CAP: u64 = 8_000_000_000;
#[cfg(test)]
pub const CAP: u64 = 4_096;

/// Why an upload isn't an app Sidelight can install.
#[derive(Debug, PartialEq)]
pub enum FileRefusal {
    NotAnApp,
    NoAppInside,
    SeveralApps,
    TooBig,
    /// Not enough free space for this many bytes.
    NoSpace(u64),
    CantSave,
}

impl FileRefusal {
    pub fn words(&self) -> String {
        match self {
            FileRefusal::NotAnApp => t!("phone_file_not_an_app"),
            FileRefusal::NoAppInside => t!("phone_file_no_app_inside"),
            FileRefusal::SeveralApps => t!("phone_file_several_apps"),
            FileRefusal::TooBig => t!("phone_file_too_big"),
            FileRefusal::NoSpace(bytes) => {
                t!(
                    "phone_file_no_space",
                    size = sidelight_utils::size_text(*bytes)
                )
            }
            FileRefusal::CantSave => t!("phone_file_cant_save"),
        }
        .to_string()
    }
}

/// The kind of file, from the name it had on the phone: `ipa`, `tipa` or `zip`.
pub fn kind(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    ["ipa", "tipa", "zip"].into_iter().find(|k| *k == ext)
}

/// Opens the upload `file`, in its own work folder `stage`, as an app.
pub fn open(stage: Stage, file: PathBuf, name: &str) -> Result<Package, FileRefusal> {
    open_with(stage, file, name, &sidelight_utils::free_space)
}

/// `open`, with the room reader given.
fn open_with(
    stage: Stage,
    file: PathBuf,
    name: &str,
    free: &dyn Fn() -> Option<u64>,
) -> Result<Package, FileRefusal> {
    match kind(name) {
        Some("zip") => open_zip(stage, file, free),
        Some(_) => app(stage, file, free),
        None => Err(FileRefusal::NotAnApp),
    }
}

/// An app package: refused if an entry climbs out of its folder or it unpacks to more than the cap.
fn app(
    stage: Stage,
    file: PathBuf,
    free: &dyn Fn() -> Option<u64>,
) -> Result<Package, FileRefusal> {
    let mut zip = archive(&file)?;
    let mut unpacked = 0u64;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|_| FileRefusal::NotAnApp)?;
        entry.enclosed_name().ok_or(FileRefusal::NotAnApp)?;
        unpacked = unpacked.saturating_add(entry.size());
    }
    if unpacked > CAP {
        return Err(FileRefusal::TooBig);
    }
    // Beside the upload already here: the app unpacked, and Auto Refresh's copy of it once signed.
    let needed = unpacked.saturating_mul(2);
    if free().is_some_and(|free| free < needed) {
        return Err(FileRefusal::NoSpace(needed));
    }
    drop(zip);
    Package::from_stage(stage, file).map_err(|_| FileRefusal::NotAnApp)
}

fn open_zip(
    stage: Stage,
    file: PathBuf,
    free: &dyn Fn() -> Option<u64>,
) -> Result<Package, FileRefusal> {
    let mut zip = archive(&file)?;
    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    if app_info_plist(&names).is_some() {
        drop(zip);
        return app(stage, file, free);
    }
    let apps: Vec<usize> = (0..zip.len())
        .filter(|&i| {
            zip.by_index(i).is_ok_and(|e| {
                let name = e.name().to_ascii_lowercase();
                e.is_file()
                    && !name.starts_with("__macosx/")
                    && !name.contains("/__macosx/")
                    && kind(&name).is_some_and(|k| k != "zip")
            })
        })
        .collect();
    let one = match apps[..] {
        [] => return Err(FileRefusal::NoAppInside),
        [one] => one,
        _ => return Err(FileRefusal::SeveralApps),
    };
    let inner = stage.path().join("inner.ipa");
    {
        let entry = zip.by_index(one).map_err(|_| FileRefusal::NotAnApp)?;
        entry.enclosed_name().ok_or(FileRefusal::NotAnApp)?;
        let size = entry.size();
        if size > CAP {
            return Err(FileRefusal::TooBig);
        }
        if free().is_some_and(|free| free < size) {
            return Err(FileRefusal::NoSpace(size));
        }
        let mut out = fs::File::create(&inner).map_err(|_| FileRefusal::NotAnApp)?;
        // No further than the .zip says, so a faked one can't fill the disk.
        let copied = io::copy(&mut entry.take(size + 1), &mut out).map_err(|e| match e.kind() {
            io::ErrorKind::StorageFull => FileRefusal::NoSpace(size),
            _ => FileRefusal::NotAnApp,
        })?;
        if copied > size {
            return Err(FileRefusal::NotAnApp);
        }
    }
    drop(zip);
    let _ = fs::remove_file(&file); // only the app inside is kept
    app(stage, inner, free)
}

fn archive(file: &Path) -> Result<ZipArchive<fs::File>, FileRefusal> {
    let opened = fs::File::open(file).map_err(|_| FileRefusal::NotAnApp)?;
    ZipArchive::new(opened).map_err(|_| FileRefusal::NotAnApp)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    /// A zip holding `entries` (name, contents).
    pub fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// A tiny app file: just an Info.plist naming Tiny 1.2.
    pub fn tiny_ipa() -> Vec<u8> {
        zip_of(&[("Payload/Tiny.app/Info.plist", TINY_PLIST)])
    }

    const TINY_PLIST: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
        <key>CFBundleIdentifier</key><string>com.example.tiny</string>
        <key>CFBundleDisplayName</key><string>Tiny</string>
        <key>CFBundleShortVersionString</key><string>1.2</string></dict></plist>"#;

    /// `bytes` uploaded under `name`, opened.
    fn opened(name: &str, bytes: &[u8]) -> Result<(String, PathBuf), FileRefusal> {
        let stage = Stage::new("phone").unwrap();
        let dir = stage.path().clone();
        let file = dir.join(format!("upload.{}", kind(name).unwrap_or("bin")));
        fs::write(&file, bytes).unwrap();
        open(stage, file, name).map(|p| {
            use sidelight_utils::PlistInfoTrait;
            (p.get_name().unwrap_or_default(), dir)
        })
    }

    #[test]
    fn apps_are_opened_whatever_they_came_as() {
        let ipa = tiny_ipa();
        assert_eq!(opened("Tiny.ipa", &ipa).unwrap().0, "Tiny");
        assert_eq!(opened("Tiny.TIPA", &ipa).unwrap().0, "Tiny");
        assert_eq!(opened("Tiny.ipa.zip", &ipa).unwrap().0, "Tiny"); // an .ipa renamed .zip
        let holding = zip_of(&[
            ("__MACOSX/Games/._Tiny.ipa", b"resource fork"),
            ("Games/Tiny.ipa", &ipa),
            ("Games/readme.txt", b"hello"),
        ]);
        let (name, dir) = opened("Games.zip", &holding).unwrap();
        assert_eq!(name, "Tiny");
        assert!(!dir.join("upload.zip").exists()); // the zip goes once its app is out
    }

    #[test]
    fn anything_else_is_refused_with_its_reason() {
        let ipa = tiny_ipa();
        assert_eq!(
            opened("notes.pdf", &ipa).unwrap_err(),
            FileRefusal::NotAnApp
        );
        assert_eq!(
            opened("Tiny.ipa", b"not a zip").unwrap_err(),
            FileRefusal::NotAnApp
        );
        let none = zip_of(&[("photo.jpg", b"jpeg"), ("__MACOSX/._x.ipa", b"fork")]);
        assert_eq!(
            opened("x.zip", &none).unwrap_err(),
            FileRefusal::NoAppInside
        );
        let two = zip_of(&[("a.ipa", &ipa), ("b.tipa", &ipa)]);
        assert_eq!(opened("x.zip", &two).unwrap_err(), FileRefusal::SeveralApps);
        let nested = zip_of(&[("inner.zip", &zip_of(&[("Tiny.ipa", &ipa)]))]);
        assert_eq!(
            opened("x.zip", &nested).unwrap_err(),
            FileRefusal::NoAppInside
        );
        let climbing = zip_of(&[
            ("Payload/Tiny.app/Info.plist", TINY_PLIST),
            ("../../outside.txt", b"x"),
        ]);
        assert_eq!(
            opened("Tiny.ipa", &climbing).unwrap_err(),
            FileRefusal::NotAnApp
        );
    }

    #[test]
    fn apps_unpacking_past_the_cap_are_refused() {
        let zeros = vec![0u8; CAP as usize + 1]; // squeezes to a few bytes in the zip
        let big = zip_of(&[
            ("Payload/Tiny.app/Info.plist", TINY_PLIST),
            ("Payload/Tiny.app/data", &zeros),
        ]);
        assert!(big.len() < CAP as usize);
        assert_eq!(opened("Big.ipa", &big).unwrap_err(), FileRefusal::TooBig);
        let holding = zip_of(&[("Big.ipa", &zip_of(&[("filler", &zeros)]))]);
        let inner_big = zip_of(&[("Big.ipa", &vec![1u8; CAP as usize + 1])]);
        assert_eq!(
            opened("x.zip", &inner_big).unwrap_err(),
            FileRefusal::TooBig
        );
        assert_eq!(opened("x.zip", &holding).unwrap_err(), FileRefusal::TooBig); // the app inside unpacks past it
    }

    /// The app inside a .zip is measured before it's taken out, as the .zip stays until it is.
    #[test]
    fn an_app_that_doesnt_fit_isnt_taken_out_of_its_zip() {
        let ipa = tiny_ipa();
        let stage = Stage::new("phone").unwrap();
        let file = stage.path().join("upload.zip");
        fs::write(&file, zip_of(&[("Tiny.ipa", &ipa)])).unwrap();
        let (needed, inner) = (ipa.len() as u64, stage.path().join("inner.ipa"));
        let asked_with_it_out = std::cell::Cell::new(false);
        let refused = open_with(stage, file, "Tiny.zip", &|| {
            asked_with_it_out.set(asked_with_it_out.get() || inner.exists());
            Some(needed - 1)
        });
        assert_eq!(refused.unwrap_err(), FileRefusal::NoSpace(needed));
        assert!(!asked_with_it_out.get());
    }

    #[test]
    fn the_name_is_never_a_path() {
        // Only its last letters count.
        assert_eq!(kind("../../etc/x.ipa"), Some("ipa"));
        assert_eq!(kind("🎮 Game.IPA"), Some("ipa"));
        assert_eq!(kind(&"a".repeat(300)), None);
        assert_eq!(opened("../../escape.ipa", &tiny_ipa()).unwrap().0, "Tiny");
    }
}
