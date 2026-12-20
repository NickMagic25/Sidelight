//! An app folder and the parts inside it that are signed on their own: extensions, frameworks and libraries.

use crate::{Error, PlistInfoTrait};
use goblin::mach::{
    fat::FAT_MAGIC,
    header::{MH_MAGIC, MH_MAGIC_64},
};
use plist::Value;
use std::{
    collections::HashMap,
    fs,
    io::Read,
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
    Unknown,
}

impl BundleType {
    /// The kind a folder's extension names; never `None`, anything unknown is `Unknown`.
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
        Ok(Self {
            bundle_dir,
            bundle_type,
            info_plist_path,
        })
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
        self.set_info_plist_key("CFBundleName", new_name)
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
    fn info_string(&self, key: &str) -> Option<String> {
        let info = Value::from_file(&self.info_plist_path).ok()?;
        Some(info.as_dictionary()?.get(key)?.as_string()?.to_owned())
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
            if name.contains('.') {
                if let Ok(bundle) = Bundle::new(&path) {
                    let inside = (!path.is_symlink())
                        .then(|| parts_inside(&bundle.bundle_dir).ok())
                        .flatten();
                    found.push(bundle);
                    found.extend(inside.into_iter().flatten());
                    continue;
                }
            }
        }
        if path.is_dir() && !path.is_symlink() {
            found.extend(parts_inside(&path).into_iter().flatten());
        }
    }
    Ok(found)
}

/// A real file (not a link) named as a library, starting with a Mach-O or universal program's magic number in
/// either byte order.
fn is_library(path: &Path, name: &str) -> bool {
    if !(name.ends_with(".dylib") || name.ends_with(".so")) || path.is_symlink() || !path.is_file()
    {
        return false;
    }
    let mut magic = [0; 4];
    let read = fs::File::open(path).and_then(|mut file| file.read_exact(&mut magic));
    let known = |m: u32| matches!(m, MH_MAGIC | MH_MAGIC_64 | FAT_MAGIC);
    read.is_ok() && (known(u32::from_be_bytes(magic)) || known(u32::from_le_bytes(magic)))
}

#[cfg(test)]
mod tests {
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
