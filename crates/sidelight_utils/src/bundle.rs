//! An app folder and the parts inside it that are signed on their own: extensions, frameworks and libraries.

use crate::{
    Error, PlistInfoTrait,
    program_name::{MAX_PROGRAM, valid_program_name},
};
use goblin::mach::{
    fat::FAT_MAGIC,
    header::{MH_BUNDLE, MH_DYLIB, MH_EXECUTE, MH_MAGIC, MH_MAGIC_64},
};
use plist::{Dictionary, Value};
use sidelight_core::MachFile;
use std::{
    collections::HashMap,
    fs,
    io::{Cursor, ErrorKind, Read},
    path::{Path, PathBuf},
};

/// A folder with an Info.plist, or a loose library (which has none).
#[derive(Debug, Clone)]
pub struct Bundle {
    bundle_dir: PathBuf,
    bundle_type: BundleType,
    info_plist_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BundleType {
    App,
    AppExtension,
    Framework,
    Dylib,
    /// Any other folder with a program of its own (a test runner's `.xctest`, a tweak's `.bundle`), signed as a
    /// framework is.
    Code,
    Unknown,
}

impl BundleType {
    /// The kind a folder's extension names; never `None`, anything unknown is `Unknown` (`Bundle::new` tells `Code`).
    pub fn from_extension(extension: &str) -> Option<Self> {
        Some(match extension {
            "app" => Self::App,
            "appex" => Self::AppExtension,
            "framework" => Self::Framework,
            "dylib" => Self::Dylib,
            _ => Self::Unknown,
        })
    }

    /// Apps and their extensions are the parts with a profile and entitlements of their own.
    pub fn should_have_entitlements(&self) -> bool {
        matches!(self, Self::App | Self::AppExtension)
    }
}

impl Bundle {
    pub fn new<P: Into<PathBuf>>(bundle_path: P) -> Result<Self, Error> {
        let bundle_dir = bundle_path.into();
        let info_plist_path = bundle_dir.join("Info.plist");
        if !info_plist_path.exists() {
            return Err(Error::BundleInfoPlistMissing);
        }
        let extension = bundle_dir
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let bundle_type = BundleType::from_extension(extension).unwrap_or(BundleType::Unknown);
        let mut bundle = Self {
            bundle_dir,
            bundle_type,
            info_plist_path,
        };
        if bundle.bundle_type == BundleType::Unknown
            && bundle.names_a_program().is_some_and(|p| can_be_signed(&p))
        {
            bundle.bundle_type = BundleType::Code;
        }
        Ok(bundle)
    }

    /// The program its Info.plist names, when the file there starts as one does.
    pub(crate) fn names_a_program(&self) -> Option<PathBuf> {
        self.program().ok().flatten().filter(|p| is_program(p))
    }

    pub fn bundle_dir(&self) -> &PathBuf {
        &self.bundle_dir
    }

    pub fn bundle_type(&self) -> &BundleType {
        &self.bundle_type
    }

    /// This bundle and every part inside it, deepest first, so each part is signed before what holds it.
    /// Parts at the same depth keep the reverse of the order they were found in.
    pub fn collect_bundles_sorted(&self) -> Result<Vec<Bundle>, Error> {
        let mut all = parts_inside(&self.bundle_dir)?;
        all.push(self.clone());
        all.sort_by_key(|b| b.bundle_dir.components().count());
        all.reverse();
        Ok(all)
    }

    /// The bundle's program, a real file directly in its folder, or `None` when its Info.plist names none (resources
    /// only, or a loose library) or a framework's isn't there. An error when another's isn't, or it isn't one to open.
    pub fn program(&self) -> Result<Option<PathBuf>, Error> {
        if self.info_plist_path.as_os_str().is_empty() {
            return Ok(None);
        }
        let Some(name) = program_named(&self.info_plist_path)? else {
            return Ok(None);
        };
        if self.bundle_type == BundleType::Unknown && name.is_empty() {
            return Ok(None);
        }
        let program = program_in(&self.bundle_dir, &name)?;
        if program.is_none() && self.bundle_type != BundleType::Framework {
            return Err(Error::BundleInfoPlistMissing);
        }
        Ok(program)
    }

    /// Checks the program of this bundle and of every part inside it, before any is read or written: what an app or a
    /// tweak brings says where they are.
    pub fn check_programs(&self) -> Result<(), Error> {
        self.check_programs_within(u64::MAX)
    }

    /// `check_programs`, none over `most` bytes: signing holds each in memory.
    pub fn check_programs_within(&self, most: u64) -> Result<(), Error> {
        let root = self.bundle_dir.canonicalize()?;
        for part in self.collect_bundles_sorted()? {
            part.check_program(&root, most)?;
        }
        Ok(())
    }

    fn check_program(&self, root: &Path, most: u64) -> Result<(), Error> {
        if self.info_plist_path.as_os_str().is_empty() {
            return Ok(()); // a loose library, never a link
        }
        for path in [&self.bundle_dir, &self.info_plist_path] {
            if !path.canonicalize()?.starts_with(root) {
                return Err(Error::PackageNotAsDescribed);
            }
        }
        // Resource bundles often name a program they don't have, and aren't signed on their own.
        if self.bundle_type == BundleType::Unknown {
            return Ok(());
        }
        if let Some(program) = self.program()?
            && fs::metadata(program)?.len() > most
        {
            return Err(Error::PackageNotAsDescribed);
        }
        // The code signer goes by a Mac bundle's Info.plist and folder for programs where there is one.
        let program_folder = self.bundle_dir.join("Contents/MacOS");
        for info in ["Info.plist", "Contents/Info.plist", "Resources/Info.plist"] {
            // One that can't be read stops the signer by itself, or isn't a bundle's.
            if let Ok(Some(name)) = program_named(&self.bundle_dir.join(info)) {
                program_in(&self.bundle_dir, &name)?;
                program_in(&program_folder, &name)?;
            }
        }
        Ok(())
    }

    /// Sets one top-level key; the file is always written back as XML.
    pub fn set_info_plist_key<V: Into<Value>>(&self, key: &str, value: V) -> Result<(), Error> {
        let mut info = Value::from_file(&self.info_plist_path)?;
        if let Some(keys) = info.as_dictionary_mut() {
            keys.insert(key.to_owned(), value.into());
        }
        info.to_file_xml(&self.info_plist_path)?;
        Ok(())
    }

    pub fn set_name(&self, new_name: &str) -> Result<(), Error> {
        self.set_info_plist_key("CFBundleDisplayName", new_name)?;
        self.set_info_plist_key("CFBundleName", new_name)?;
        self.forget_translated_names()
    }

    /// Takes the name out of the app's translations, which are shown over the Info.plist's. One that can't be read
    /// is left as it is.
    fn forget_translated_names(&self) -> Result<(), Error> {
        for entry in fs::read_dir(&self.bundle_dir)? {
            let language = entry?.path();
            let file = language.join("InfoPlist.strings");
            if language.extension().is_none_or(|e| e != "lproj") || !file.is_file() {
                continue;
            }
            let Some(mut words) = fs::read(&file).ok().as_deref().and_then(translated) else {
                log::warn!(
                    "{} can't be read: the app keeps its name there",
                    file.display()
                );
                continue;
            };
            let named = ["CFBundleDisplayName", "CFBundleName"].map(|key| words.remove(key));
            if named.iter().any(Option::is_some) {
                Value::Dictionary(words).to_file_binary(&file)?;
            }
        }
        Ok(())
    }

    pub fn set_version(&self, new_version: &str) -> Result<(), Error> {
        self.set_info_plist_key("CFBundleShortVersionString", new_version)?;
        self.set_info_plist_key("CFBundleVersion", new_version)
    }

    /// Gives this app a new ID and every app and extension inside it the new ID in place of the old at its start,
    /// as installd requires (an extension's ID starts with its app's). The IDs that tie a Watch app or extension to
    /// its phone app are changed with them. A part whose ID doesn't start with the ID of a part above it keeps its own. Each
    /// file is written only when something changed.
    pub fn rewrite_identifiers(&self, new_id: &str) -> Result<(), Error> {
        let parts: Vec<_> = self
            .collect_bundles_sorted()?
            .into_iter()
            .filter(|part| part.bundle_type.should_have_entitlements())
            .collect();
        let mut changes = HashMap::<String, String>::new();
        // Parents come before what they hold, so a part's new ID is worked out from its parent's.
        let mut originals = HashMap::<&Path, String>::new();
        for part in parts.iter().rev() {
            let Some(old) = part.get_bundle_identifier() else {
                continue;
            };
            // The nearest part above whose ID this one's starts with (a WatchKit 1 Watch app sits in an extension
            // but is named under the phone app).
            let mut above = part
                .bundle_dir
                .ancestors()
                .skip(1)
                .filter_map(|dir| originals.get(dir));
            let new = match above.clone().next() {
                None => Some(new_id.to_owned()),
                Some(_) => above.find_map(|parent| {
                    let rest = old
                        .strip_prefix(parent.as_str())
                        .filter(|r| r.starts_with('.'))?;
                    Some(format!("{}{rest}", changes.get(parent).unwrap_or(parent)))
                }),
            };
            if let Some(new) = new.filter(|new| *new != old) {
                changes.insert(old.clone(), new);
            }
            originals.insert(&part.bundle_dir, old);
        }
        for part in &parts {
            part.swap_identifiers(&changes)?;
        }
        Ok(())
    }

    /// Replaces the bundle's own ID and the IDs that tie it to its phone app or its Watch app, where a value is
    /// exactly one of the old IDs in `changes`. The file is written only when something changed.
    fn swap_identifiers(&self, changes: &HashMap<String, String>) -> Result<(), Error> {
        let mut info = Value::from_file(&self.info_plist_path)?;
        let Some(keys) = info.as_dictionary_mut() else {
            return Ok(());
        };
        let swap = |value: Option<&mut Value>| match value {
            Some(Value::String(id)) => changes
                .get(id.as_str())
                .is_some_and(|new| std::mem::replace(id, new.clone()) != *new),
            _ => false,
        };
        let mut changed = swap(keys.get_mut("CFBundleIdentifier"));
        changed |= swap(keys.get_mut("WKCompanionAppBundleIdentifier"));
        let watch_app = keys
            .get_mut("NSExtension")
            .and_then(Value::as_dictionary_mut)
            .and_then(|extension| extension.get_mut("NSExtensionAttributes"))
            .and_then(Value::as_dictionary_mut)
            .and_then(|attributes| attributes.get_mut("WKAppBundleIdentifier"));
        changed |= swap(watch_app);
        if changed {
            info.to_file_xml(&self.info_plist_path)?;
        }
        Ok(())
    }
}

impl PlistInfoTrait for Bundle {
    fn info_value(&self, key: &str) -> Option<Value> {
        let info = Value::from_file(&self.info_plist_path).ok()?;
        info.into_dictionary()?.remove(key)
    }
}

/// The words in a translation file: a plist, or text without the braces a plist's would have, in UTF-8 or UTF-16.
fn translated(file: &[u8]) -> Option<Dictionary> {
    let read = |plist: &str| {
        let plist = Value::from_reader(Cursor::new(plist)).ok()?;
        plist.into_dictionary()
    };
    let wide = |unit: fn([u8; 2]) -> u16| {
        let units = file.as_chunks().0.iter().map(|pair| unit(*pair));
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()
    };
    let text = match file {
        [b'b', b'p', ..] => {
            return Value::from_reader(Cursor::new(file))
                .ok()?
                .into_dictionary();
        }
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes)?,
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes)?,
        _ => String::from_utf8(file.to_vec()).ok()?,
    };
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('<') {
        return read(text);
    }
    // The plist reader takes each byte between quotes for a letter, so one of more than a byte goes in by its number.
    let mut plain = String::new();
    for letter in text.chars() {
        match letter.is_ascii() {
            true => plain.push(letter),
            false => {
                for unit in letter.encode_utf16(&mut [0; 2]) {
                    plain += &format!("\\U{unit:04x}");
                }
            }
        }
    }
    read(&format!("{{{plain}}}")).or_else(|| read(&plain))
}

/// The program an Info.plist names, if it names one.
fn program_named(info_plist: &Path) -> Result<Option<String>, Error> {
    let info = Value::from_file(info_plist)?;
    let named = info
        .as_dictionary()
        .and_then(|i| i.get("CFBundleExecutable"));
    named
        .map(|name| name.as_string().map(str::to_owned))
        .map(|name| name.ok_or(Error::PackageNotAsDescribed))
        .transpose()
}

/// The program `name` directly in `folder`, or `None` when nothing is there. A path, a link or a folder is an error.
pub(crate) fn program_in(folder: &Path, name: &str) -> Result<Option<PathBuf>, Error> {
    if !valid_program_name(name) {
        return Err(Error::PackageNotAsDescribed);
    }
    let program = folder.join(name);
    match fs::symlink_metadata(&program) {
        Ok(found) if found.is_file() => Ok(Some(program)),
        Ok(_) => Err(Error::PackageNotAsDescribed),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Every part inside `folder`, in the order the folder lists them, the parts of an app inside an app (a Watch app)
/// too; a subfolder that can't be read is skipped.
fn parts_inside(folder: &Path) -> Result<Vec<Bundle>, Error> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if is_library(&path, name) {
                found.push(Bundle {
                    bundle_dir: path,
                    bundle_type: BundleType::Dylib,
                    info_plist_path: PathBuf::new(),
                });
                continue;
            }
            if let Ok(bundle) = Bundle::new(&path)
                && (name.contains('.')
                    || (bundle.names_a_program().is_some() && !path.is_symlink()))
            {
                let inside = (!path.is_symlink())
                    .then(|| parts_inside(&bundle.bundle_dir).ok())
                    .flatten();
                found.push(bundle);
                found.extend(inside.into_iter().flatten());
                continue;
            }
        }
        if path.is_dir() && !path.is_symlink() {
            found.extend(parts_inside(&path).into_iter().flatten());
        }
    }
    Ok(found)
}

/// A real file (not a link) named as a library, and one.
fn is_library(path: &Path, name: &str) -> bool {
    (name.ends_with(".dylib") || name.ends_with(".so"))
        && !path.is_symlink()
        && path.is_file()
        && is_program(path)
}

/// Whether a file starts with a Mach-O or universal program's magic number in either byte order.
fn is_program(path: &Path) -> bool {
    let mut magic = [0; 4];
    let read = fs::File::open(path).and_then(|mut file| file.read_exact(&mut magic));
    let known = |m: u32| matches!(m, MH_MAGIC | MH_MAGIC_64 | FAT_MAGIC);
    read.is_ok() && (known(u32::from_be_bytes(magic)) || known(u32::from_le_bytes(magic)))
}

/// A program, library or loadable bundle for each processor that the signer can sign: not an object file, a static
/// library or one cut short. One over `MAX_PROGRAM` isn't read to see: `check_programs_within` refuses it.
fn can_be_signed(path: &Path) -> bool {
    if fs::metadata(path).is_ok_and(|file| file.len() > MAX_PROGRAM) {
        return true;
    }
    let Ok(data) = fs::read(path) else {
        return false;
    };
    MachFile::parse(&data).is_ok_and(|file| {
        file.iter_macho().count() > 0
            && file.iter_macho().all(|part| {
                matches!(
                    part.macho.header.filetype,
                    MH_EXECUTE | MH_DYLIB | MH_BUNDLE
                ) && part.check_signing_capability().is_ok()
            })
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A bundle folder with an Info.plist holding `values` (string keys), and an empty program.
    fn made(at: &Path, values: &[(&str, &str)]) -> PathBuf {
        fs::create_dir_all(at).unwrap();
        let mut info = plist::Dictionary::new();
        for (key, value) in values {
            info.insert((*key).into(), (*value).into());
        }
        info.insert("CFBundleExecutable".into(), "Program".into());
        Value::Dictionary(info)
            .to_file_xml(at.join("Info.plist"))
            .unwrap();
        fs::write(at.join("Program"), b"").unwrap();
        at.to_path_buf()
    }

    fn id_of(at: &Path) -> String {
        Bundle::new(at).unwrap().get_bundle_identifier().unwrap()
    }

    #[test]
    fn a_watch_apps_widgets_follow_the_new_id_and_unrelated_ones_keep_theirs() {
        let dir = crate::Stage::new("ids").unwrap();
        let app = made(
            &dir.path().join("Game.app"),
            &[("CFBundleIdentifier", "a.b")],
        );
        let watch = app.join("Watch/Watch.app");
        made(
            &watch,
            &[
                ("CFBundleIdentifier", "a.b.watch"),
                ("WKCompanionAppBundleIdentifier", "a.b"),
            ],
        );
        made(
            &watch.join("PlugIns/Widget.appex"),
            &[("CFBundleIdentifier", "a.b.watch.widget")],
        );
        made(
            &app.join("PlugIns/Share.appex"),
            &[("CFBundleIdentifier", "a.b.share")],
        );
        made(
            &app.join("PlugIns/Lookalike.appex"),
            &[("CFBundleIdentifier", "a.bad.ext")],
        );
        made(
            &app.join("PlugIns/Other.appex"),
            &[("CFBundleIdentifier", "other.ext")],
        );
        let mut hand_over = plist::Dictionary::new();
        hand_over.insert("WKAppBundleIdentifier".into(), "a.b.watch".into());
        let mut extension = plist::Dictionary::new();
        extension.insert("NSExtensionAttributes".into(), Value::Dictionary(hand_over));
        let kit = app.join("PlugIns/Kit.appex");
        made(&kit, &[("CFBundleIdentifier", "a.b.kit")]);
        let mut info = Value::from_file(kit.join("Info.plist")).unwrap();
        info.as_dictionary_mut()
            .unwrap()
            .insert("NSExtension".into(), Value::Dictionary(extension));
        info.to_file_xml(kit.join("Info.plist")).unwrap();

        Bundle::new(&app)
            .unwrap()
            .rewrite_identifiers("a.b.TEAM")
            .unwrap();

        assert_eq!(id_of(&app), "a.b.TEAM");
        assert_eq!(id_of(&watch), "a.b.TEAM.watch");
        assert_eq!(
            id_of(&watch.join("PlugIns/Widget.appex")),
            "a.b.TEAM.watch.widget"
        );
        assert_eq!(id_of(&app.join("PlugIns/Share.appex")), "a.b.TEAM.share");
        assert_eq!(id_of(&app.join("PlugIns/Lookalike.appex")), "a.bad.ext");
        assert_eq!(id_of(&app.join("PlugIns/Other.appex")), "other.ext");
        let companion = Bundle::new(&watch)
            .unwrap()
            .info_string("WKCompanionAppBundleIdentifier");
        assert_eq!(companion.as_deref(), Some("a.b.TEAM"));
        let info = Value::from_file(kit.join("Info.plist")).unwrap();
        let tie = info.as_dictionary().unwrap()["NSExtension"]
            .as_dictionary()
            .unwrap()["NSExtensionAttributes"]
            .as_dictionary()
            .unwrap()["WKAppBundleIdentifier"]
            .as_string()
            .unwrap()
            .to_owned();
        assert_eq!(tie, "a.b.TEAM.watch");
    }

    #[test]
    fn an_old_watch_app_inside_its_extension_is_named_under_the_phone_app() {
        let dir = crate::Stage::new("ids").unwrap();
        let app = made(
            &dir.path().join("Game.app"),
            &[("CFBundleIdentifier", "a.b")],
        );
        let kit = app.join("PlugIns/Kit.appex");
        made(&kit, &[("CFBundleIdentifier", "a.b.watchkitextension")]);
        let watch = kit.join("Kit App.app");
        made(&watch, &[("CFBundleIdentifier", "a.b.watchkitapp")]);
        Bundle::new(&app)
            .unwrap()
            .rewrite_identifiers("a.b.TEAM")
            .unwrap();
        assert_eq!(id_of(&kit), "a.b.TEAM.watchkitextension");
        assert_eq!(id_of(&watch), "a.b.TEAM.watchkitapp");
    }

    /// A real library, with no signature.
    pub(crate) const TWEAK: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/sidelight-cli/tests/fixtures/signing/Tweak.dylib"
    );

    /// `TWEAK` signed, and where in it its signature's place and size are kept.
    pub(crate) fn signed_library() -> (Vec<u8>, usize) {
        let stage = crate::Stage::new("signed-library").unwrap();
        let at = stage.path().join("Tweak.dylib");
        let signer = sidelight_core::UnifiedSigner::new(sidelight_core::SigningSettings::default());
        signer.sign_macho(TWEAK, &at).unwrap();
        let signed = fs::read(at).unwrap();
        // LC_CODE_SIGNATURE, and its own size
        let command = [0x1d, 0, 0, 0, 16, 0, 0, 0];
        let found = signed.windows(8).position(|bytes| bytes == command);
        (signed, found.unwrap() + 8)
    }

    /// `one` for each of two processors, in one file.
    fn for_two(one: &[u8]) -> Vec<u8> {
        let size = one.len() as u32;
        let first = [0x0100_0007, 3, 48, size, 0];
        let second = [0x0100_000c, 0, 48 + size, size, 0];
        let header = [&[FAT_MAGIC, 2][..], &first, &second].concat();
        let mut both: Vec<u8> = header.iter().flat_map(|f| f.to_be_bytes()).collect();
        both.extend(one.repeat(2));
        both
    }

    /// A static library for two processors: it starts as a program for two does, and holds none.
    pub(crate) fn static_library() -> Vec<u8> {
        let one = format!(
            "!<arch>\n{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            "a.o/", 0, 0, 0, 644, 0
        );
        for_two(one.as_bytes())
    }

    /// Files that start as a program does but that the signer can't sign: the first bytes alone, one cut short, an
    /// object file, a static library for two processors, one with something after its signature's segment, and one whose
    /// signature starts before that segment.
    fn not_programs() -> [(&'static str, Vec<u8>); 7] {
        let program = fs::read(TWEAK).unwrap();
        let mut object = program.clone();
        let thin = u32::from_le_bytes(object[..4].try_into().unwrap()) == MH_MAGIC_64;
        assert!(thin, "the test library is for one processor");
        object[12] = 1; // MH_OBJECT, the header's file type
        let mut protected = program.clone();
        let last = b"__LINKEDIT";
        let at = program.windows(last.len()).position(|w| w == last);
        protected[at.unwrap()] = b'x';
        let (mut early, at) = signed_library();
        let number = |at: usize| u32::from_le_bytes(early[at..at + 4].try_into().unwrap());
        let end = number(at) + number(at + 4);
        early[at..at + 8].copy_from_slice(&[0_u32.to_le_bytes(), end.to_le_bytes()].concat());
        [
            ("its first bytes alone", program[..4].to_vec()),
            ("cut in its header", program[..200].to_vec()),
            ("cut in half", program[..program.len() / 2].to_vec()),
            ("an object file", object),
            ("a static library", static_library()),
            ("another last segment", protected),
            ("a signature outside its segment", early),
        ]
    }

    /// Too big to read just to see, it still counts, so the server's limit refuses the app.
    #[test]
    fn a_program_over_the_limit_is_refused_unread() {
        let dir = crate::Stage::new("huge").unwrap();
        let app = made(&dir.path().join("A.app"), &[]);
        let program = made(&app.join("Tweak.bundle"), &[]).join("Program");
        fs::write(&program, MH_MAGIC_64.to_le_bytes()).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&program).unwrap();
        file.set_len(MAX_PROGRAM + 1).unwrap();
        let app = Bundle::new(app).unwrap();
        assert!(app.check_programs_within(MAX_PROGRAM).is_err());
        file.set_len(MAX_PROGRAM / 1024).unwrap();
        app.check_programs_within(MAX_PROGRAM).unwrap();
    }

    /// Told by its program, not its name; only a real one, in the folder itself.
    #[test]
    fn a_folder_with_a_program_is_code_and_one_without_is_resources() {
        let dir = crate::Stage::new("code").unwrap();
        let kind = |at: &Path| Bundle::new(at).unwrap().bundle_type().clone();
        let program = fs::read(TWEAK).unwrap();
        for name in ["Tests.xctest", "Tweak.bundle", "Part.plugin", "Engine"] {
            let at = made(&dir.path().join(name), &[]);
            assert_eq!(kind(&at), BundleType::Unknown, "{name}: an empty file");
            for (what, file) in not_programs() {
                fs::write(at.join("Program"), file).unwrap();
                assert_eq!(kind(&at), BundleType::Unknown, "{name}: {what}");
            }
            for real in [for_two(&program), program.clone()] {
                fs::write(at.join("Program"), real).unwrap();
                assert_eq!(kind(&at), BundleType::Code, "{name}");
            }
            fs::write(dir.path().join("Beside"), &program).unwrap();
            names(&at, "../Beside");
            assert_eq!(kind(&at), BundleType::Unknown, "{name}: not its own");
        }
        let extension = made(&dir.path().join("Share.appex"), &[]);
        fs::write(extension.join("Program"), program).unwrap();
        assert_eq!(kind(&extension), BundleType::AppExtension);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_app_above_is_not_followed_forever() {
        let dir = crate::Stage::new("ids").unwrap();
        let app = made(
            &dir.path().join("Game.app"),
            &[("CFBundleIdentifier", "a.b")],
        );
        std::os::unix::fs::symlink(&app, app.join("Loop.app")).unwrap();
        let found = Bundle::new(&app).unwrap().collect_bundles_sorted().unwrap();
        assert!(found.len() <= 2, "{}", found.len());
    }

    /// The phone shows a language's own name for an app before the one in its Info.plist.
    #[test]
    fn a_new_name_is_shown_in_every_language() {
        let dir = crate::Stage::new("name").unwrap();
        let app = made(&dir.path().join("Game.app"), &[("CFBundleName", "Game")]);
        let words = |language: &str| app.join(language).join("InfoPlist.strings");
        for language in ["en.lproj", "de.lproj", "fr.lproj", "ja.lproj"] {
            fs::create_dir(app.join(language)).unwrap();
        }
        let said = [
            ("CFBundleDisplayName", "Spiel"),
            ("NSCameraUsageDescription", "Fotos"),
        ];
        let said = said.map(|(key, value)| (key.to_owned(), Value::from(value)));
        let binary = Value::Dictionary(said.into_iter().collect());
        binary.to_file_binary(words("de.lproj")).unwrap();
        // As Xcode's own template writes one, and as older apps ship it (UTF-16)
        let text = "/* The name */\nCFBundleName = \"Game\";\n\"CFBundleDisplayName\" = \"Jeu\";\n\
            NSCameraUsageDescription = \"Photographier l'été 📷 \\\"ici\\\"\";\n";
        fs::write(words("en.lproj"), text).unwrap();
        let wide = [0xff, 0xfe].into_iter();
        let wide = wide.chain(text.encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(words("fr.lproj"), wide.collect::<Vec<u8>>()).unwrap();
        fs::write(words("ja.lproj"), [0xff, 0xfe, 0x00]).unwrap();
        let before = fs::read(words("ja.lproj")).unwrap();

        Bundle::new(&app).unwrap().set_name("Mine").unwrap();

        for language in ["de.lproj", "en.lproj", "fr.lproj"] {
            let left = translated(&fs::read(words(language)).unwrap());
            let left = left.expect(language);
            assert!(!left.contains_key("CFBundleDisplayName"), "{language}");
            assert!(!left.contains_key("CFBundleName"), "{language}");
            let camera = match language {
                "de.lproj" => "Fotos",
                _ => "Photographier l'été 📷 \"ici\"",
            };
            assert_eq!(left["NSCameraUsageDescription"].as_string(), Some(camera));
        }
        assert_eq!(
            fs::read(words("ja.lproj")).unwrap(),
            before,
            "not one it can read"
        );
    }

    fn names(at: &Path, program: impl Into<Value>) {
        let bundle = Bundle::new(at).unwrap();
        bundle
            .set_info_plist_key("CFBundleExecutable", program)
            .unwrap();
    }

    #[test]
    fn a_program_is_a_real_file_in_its_own_bundle() {
        let dir = crate::Stage::new("programs").unwrap();
        let app = made(&dir.path().join("Game.app"), &[]);
        let bundle = Bundle::new(&app).unwrap();
        assert_eq!(bundle.program().unwrap(), Some(app.join("Program")));
        bundle.check_programs().unwrap();

        fs::write(dir.path().join("Beside"), b"").unwrap();
        fs::create_dir(app.join("Folder")).unwrap();
        for name in ["", ".", "../Beside", "Folder/../Program", "Folder"] {
            names(&app, name);
            let refused = bundle.program();
            assert!(
                matches!(refused, Err(Error::PackageNotAsDescribed)),
                "{name:?}"
            );
            assert!(bundle.check_programs().is_err(), "{name:?}");
        }
        names(&app, 5);
        assert!(matches!(
            bundle.program(),
            Err(Error::PackageNotAsDescribed)
        ));
        names(&app, "Gone");
        assert!(matches!(
            bundle.program(),
            Err(Error::BundleInfoPlistMissing)
        ));

        // Only its size is looked at: the file takes no room.
        let big = fs::File::create(app.join("Big")).unwrap();
        if big.set_len(1 << 31).is_ok() {
            names(&app, "Big");
            bundle.check_programs().unwrap();
            bundle.check_programs_within(1 << 31).unwrap();
            assert!(bundle.check_programs_within((1 << 31) - 1).is_err());
        }
    }

    #[test]
    fn every_part_is_checked_and_resources_need_no_program() {
        let dir = crate::Stage::new("programs").unwrap();
        let app = made(&dir.path().join("Game.app"), &[]);
        let bundle = Bundle::new(&app).unwrap();
        let plain = app.join("Plain.bundle");
        fs::create_dir(&plain).unwrap();
        Value::Dictionary(plist::Dictionary::new())
            .to_file_xml(plain.join("Info.plist"))
            .unwrap();
        assert_eq!(Bundle::new(&plain).unwrap().program().unwrap(), None);
        let resources = made(&app.join("Res.bundle"), &[]);
        fs::remove_file(resources.join("Program")).unwrap();
        bundle.check_programs().unwrap();
        names(&resources, "");
        bundle.check_programs().unwrap();
        for name in ["../Program", "Folder/Program"] {
            names(&resources, name);
            bundle.check_programs().unwrap();
        }
        names(&resources, 5);
        bundle.check_programs().unwrap();
        fs::write(app.join("Contents"), b"").unwrap();
        bundle.check_programs().unwrap();

        for part in [
            "PlugIns/Share.appex",
            "Frameworks/F.framework",
            "Watch/W.app/PlugIns/Deep.appex",
        ] {
            let part = made(&app.join(part), &[]);
            bundle.check_programs().unwrap();
            names(&part, "../Program");
            assert!(bundle.check_programs().is_err(), "{part:?}");
            names(&part, "Program");
            fs::remove_file(part.join("Program")).unwrap();
            let framework = part.extension().is_some_and(|e| e == "framework");
            assert_eq!(bundle.check_programs().is_ok(), framework, "{part:?}");
            fs::write(part.join("Program"), b"").unwrap();
        }
        bundle.check_programs().unwrap();

        // The code signer would go by this one.
        let mac = made(&app.join("Frameworks/F.framework/Resources"), &[]);
        bundle.check_programs().unwrap();
        names(&mac, "../Program");
        assert!(bundle.check_programs().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_never_reached_through_a_link() {
        use std::os::unix::fs::symlink;
        let dir = crate::Stage::new("programs").unwrap();
        let app = made(&dir.path().join("Game.app"), &[]);
        let bundle = Bundle::new(&app).unwrap();
        symlink("Program", app.join("Link")).unwrap();
        names(&app, "Link");
        assert!(matches!(
            bundle.program(),
            Err(Error::PackageNotAsDescribed)
        ));
        names(&app, "Program");

        // A part linked from inside the app is there twice; one from outside isn't the app's.
        let inside = made(&app.join("Real.framework"), &[]);
        symlink(&inside, app.join("Again.framework")).unwrap();
        bundle.check_programs().unwrap();
        let outside = made(&dir.path().join("Other.framework"), &[]);
        symlink(&outside, app.join("Other.framework")).unwrap();
        assert!(matches!(
            bundle.check_programs(),
            Err(Error::PackageNotAsDescribed)
        ));
    }

    #[test]
    fn a_file_with_nothing_to_change_is_not_written() {
        let dir = crate::Stage::new("ids").unwrap();
        let app = made(
            &dir.path().join("Game.app"),
            &[("CFBundleIdentifier", "a.b")],
        );
        let res = made(
            &app.join("Res.bundle"),
            &[("CFBundleIdentifier", "org.other")],
        );
        let before = fs::read(res.join("Info.plist")).unwrap();
        let same = made(
            &app.join("PlugIns/Same.appex"),
            &[("CFBundleIdentifier", "a.b.same")],
        );
        let kept = fs::read(same.join("Info.plist")).unwrap();
        Bundle::new(&app)
            .unwrap()
            .rewrite_identifiers("a.b")
            .unwrap();
        assert_eq!(fs::read(res.join("Info.plist")).unwrap(), before);
        assert_eq!(
            fs::read(same.join("Info.plist")).unwrap(),
            kept,
            "the same ID changes nothing"
        );
    }
}
