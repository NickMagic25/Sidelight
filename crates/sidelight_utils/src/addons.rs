//! An app's add-ons (extensions, Watch app, App Clips): which ones an install leaves out, and the
//! choice kept for the next install of the same app. Each takes one of a free Apple ID's 10 App IDs a week.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sidelight_core::{read_or_set_aside, read_saved, replace_file};

use crate::Error;

/// The kept choices, in the data folder.
const FILE: &str = "addon_choices.json";

/// The `point` of a Watch app, which has no extension point.
pub const WATCH: &str = "watch-app";
/// The same for an App Clip.
pub const APP_CLIP: &str = "app-clip";

/// One add-on of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addon {
    /// As a choice names it: `Widget.appex` (in `PlugIns`), `Watch/Name.app` or `AppClips/Name.app`.
    pub folder: String,
    /// What it is called: its display name, else its bundle name, else its folder's.
    pub name: String,
    /// What it plugs into (`NSExtensionPointIdentifier`), or `WATCH` or `APP_CLIP`.
    pub point: String,
}

/// One plain name, never a path.
fn plain(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none()
}

/// Where an app keeps its add-ons: the folder, how a choice names one there, its ending, and its `point`.
const PLACES: [(&str, &str, &str, &str); 3] = [
    ("PlugIns", "", ".appex", ""),
    ("Watch", "Watch/", ".app", WATCH),
    ("AppClips", "AppClips/", ".app", APP_CLIP),
];

/// An add-on's name in a choice, and its `point`, from its path inside the app.
pub(crate) fn named(inside: &str) -> Option<(String, &'static str)> {
    PLACES.iter().find_map(|(dir, prefix, ending, point)| {
        let name = inside.strip_prefix(dir)?.strip_prefix('/')?;
        (plain(name) && name.ends_with(ending)).then(|| (format!("{prefix}{name}"), *point))
    })
}

/// Where a choice is inside the app.
fn place(folder: &str) -> Option<PathBuf> {
    PLACES.iter().find_map(|(dir, prefix, ending, _)| {
        let name = folder.strip_prefix(prefix)?;
        (plain(name) && name.ends_with(ending)).then(|| Path::new(dir).join(name))
    })
}

/// The add-ons the app at `app` has, as a choice names them.
pub fn folders(app: &Path) -> Vec<String> {
    let mut found: Vec<_> = PLACES
        .iter()
        .flat_map(|(dir, ..)| {
            let inside = fs::read_dir(app.join(dir)).into_iter().flatten().flatten();
            inside.filter_map(move |entry| {
                let name = entry.file_name().into_string().ok()?;
                Some(named(&format!("{dir}/{name}"))?.0)
            })
        })
        .collect();
    found.sort();
    found
}

/// Takes the named add-ons out of the app at `app` (and a folder of `PLACES` left empty), giving how many went.
pub fn remove(app: &Path, folders: &[String]) -> Result<usize, Error> {
    let mut taken = 0;
    for inside in folders.iter().filter_map(|folder| place(folder)) {
        // Nothing is followed out of the app: neither the folder holding the add-on nor the add-on itself is a link.
        let held = inside.parent().map(|dir| app.join(dir));
        if held.is_some_and(|dir| dir.is_symlink()) {
            continue;
        }
        let path = app.join(inside);
        if path.is_dir() && !path.is_symlink() {
            fs::remove_dir_all(&path)?;
            taken += 1;
        }
    }
    if taken > 0 {
        for dir in PLACES.map(|(name, ..)| app.join(name)) {
            if dir.is_dir() && !dir.is_symlink() && fs::read_dir(&dir)?.next().is_none() {
                fs::remove_dir(&dir)?;
            }
        }
    }
    Ok(taken)
}

/// What is kept for one app.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// The add-ons left out, by their folder.
    pub removed: Vec<String>,
    /// The bundle ID the app has on the device (the one Sidelight signed it as), for finding it from there.
    pub installed_id: Option<String>,
}

type Choices = BTreeMap<String, Choice>;

fn load(data: &Path) -> Choices {
    kept(data, FILE)
}

/// The add-ons left out the last time the app with this bundle ID (as it came, before any change) was installed.
pub fn remembered(data: &Path, app_id: &str) -> Vec<String> {
    load(data)
        .remove(app_id)
        .map(|choice| choice.removed)
        .unwrap_or_default()
}

/// How many add-ons were left out of an app, found by its bundle ID as it came or as it is on the device.
pub fn removed_count(data: &Path, app_id: &str) -> usize {
    load(data)
        .into_iter()
        .find(|(id, choice)| id == app_id || choice.installed_id.as_deref() == Some(app_id))
        .map_or(0, |(_, choice)| choice.removed.len())
}

/// Keeps the choice for `app_id`: those of `removed` the app has (`present`), none meaning nothing is kept for it.
/// `installed_id` is the app's bundle ID as signed.
pub fn remember(
    data: &Path,
    app_id: &str,
    installed_id: Option<&str>,
    removed: &[String],
    present: &[Addon],
) -> Result<(), Error> {
    let removed: Vec<String> = removed
        .iter()
        .filter(|f| present.iter().any(|a| &a.folder == *f))
        .cloned()
        .collect();
    change_kept(data, FILE, |all: &mut Choices| {
        if removed.is_empty() {
            return all.remove(app_id).is_some();
        }
        let installed_id = installed_id.map(str::to_owned);
        all.insert(
            app_id.to_owned(),
            Choice {
                removed,
                installed_id,
            },
        );
        true
    })
}

/// What `file` in the data folder keeps, or nothing if it can't be read.
pub(crate) fn kept<T: DeserializeOwned + Default>(data: &Path, file: &str) -> T {
    let saved = read_saved(&data.join(file));
    saved.ok().flatten().unwrap_or_default()
}

/// Lets `edit` change what's kept, one at a time, and saves it if that says so. A file that can't be read just now is
/// left as it is, and a damaged one kept aside.
pub(crate) fn change_kept<T: Serialize + DeserializeOwned + Default>(
    data: &Path,
    file: &str,
    edit: impl FnOnce(&mut T) -> bool,
) -> Result<(), Error> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _held = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = data.join(file);
    let mut all = read_or_set_aside::<T>(&path)?.or_new()?;
    if !edit(&mut all) {
        return Ok(());
    }
    fs::create_dir_all(data)?;
    let json = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
    Ok(replace_file(&path, &json)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addon(folder: &str) -> Addon {
        Addon {
            folder: folder.into(),
            name: folder.into(),
            point: String::new(),
        }
    }

    fn app_with(dir: &Path, folders: &[&str]) -> std::path::PathBuf {
        let app = dir.join("Game.app");
        for folder in folders {
            fs::create_dir_all(app.join("PlugIns").join(folder)).unwrap();
        }
        app
    }

    #[test]
    fn only_an_appex_in_plug_ins_or_an_app_in_watch_is_a_place() {
        for (good, inside) in [
            ("Widget.appex", "PlugIns/Widget.appex"),
            ("A B.appex", "PlugIns/A B.appex"),
            ("Watch/Game Watch.app", "Watch/Game Watch.app"),
            ("AppClips/Try.app", "AppClips/Try.app"),
        ] {
            assert_eq!(named(inside).map(|n| n.0).as_deref(), Some(good));
            assert_eq!(place(good), Some(Path::new(inside).to_path_buf()), "{good}");
        }
        for bad in [
            "",
            "..",
            "../Widget.appex",
            "a/b.appex",
            "/etc.appex",
            "Widget",
            "Widget.app",
            "Watch/",
            "Watch/Widget.appex",
            "Watch/../Widget.app",
            "Watch/a/b.app",
            "AppClips/../Try.app",
            "Watch//x.app",
            "Frameworks/X.app",
        ] {
            assert_eq!(place(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn removing_takes_the_named_ones_and_the_empty_folder() {
        let dir = crate::Stage::new("addons").unwrap();
        let app = app_with(dir.path(), &["A.appex", "B.appex"]);
        let n = remove(
            &app,
            &["A.appex".into(), "Gone.appex".into(), "../x.appex".into()],
        )
        .unwrap();
        assert_eq!(n, 1);
        assert!(app.join("PlugIns/B.appex").is_dir() && !app.join("PlugIns/A.appex").exists());
        assert_eq!(remove(&app, &["B.appex".into()]).unwrap(), 1);
        assert!(!app.join("PlugIns").exists(), "an empty PlugIns goes too");
        assert_eq!(remove(&app, &["B.appex".into()]).unwrap(), 0);
    }

    #[test]
    fn a_watch_app_goes_with_its_folder_and_is_listed() {
        let dir = crate::Stage::new("addons").unwrap();
        let app = app_with(dir.path(), &["W.appex"]);
        fs::create_dir_all(app.join("Watch/Game Watch.app/PlugIns/Inner.appex")).unwrap();
        fs::create_dir_all(app.join("Watch/Other.app")).unwrap();
        fs::write(app.join("Watch/stray.txt"), b"x").unwrap();
        assert_eq!(
            folders(&app),
            ["W.appex", "Watch/Game Watch.app", "Watch/Other.app"]
        );
        let n = remove(&app, &["Watch/Game Watch.app".into()]).unwrap();
        assert_eq!(n, 1);
        assert!(!app.join("Watch/Game Watch.app").exists());
        assert!(app.join("Watch/Other.app").is_dir() && app.join("PlugIns/W.appex").is_dir());
        assert_eq!(remove(&app, &["Watch/Other.app".into()]).unwrap(), 1);
        assert!(
            app.join("Watch/stray.txt").is_file(),
            "a Watch folder with something left stays"
        );
        fs::remove_file(app.join("Watch/stray.txt")).unwrap();
        assert_eq!(
            remove(&app, &["W.appex".into(), "Watch/none.app".into()]).unwrap(),
            1
        );
        assert!(!app.join("Watch").exists() && !app.join("PlugIns").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_never_followed() {
        let dir = crate::Stage::new("addons").unwrap();
        let outside = dir.path().join("keep");
        fs::create_dir_all(&outside).unwrap();
        let app = dir.path().join("Game.app");
        fs::create_dir_all(app.join("PlugIns")).unwrap();
        std::os::unix::fs::symlink(&outside, app.join("PlugIns/L.appex")).unwrap();
        assert_eq!(remove(&app, &["L.appex".into()]).unwrap(), 0);
        assert!(outside.is_dir());
    }

    #[test]
    fn a_choice_is_kept_per_app_and_only_for_add_ons_it_has() {
        let dir = crate::Stage::new("addons").unwrap();
        let both = [addon("A.appex"), addon("B.appex")];
        let gone = ["A.appex".to_string(), "Old.appex".to_string()];
        remember(
            dir.path(),
            "com.example.one",
            Some("com.example.one.TEAM"),
            &gone,
            &both,
        )
        .unwrap();
        remember(
            dir.path(),
            "com.example.two",
            None,
            &["B.appex".into()],
            &both,
        )
        .unwrap();
        assert_eq!(remembered(dir.path(), "com.example.one"), ["A.appex"]);
        assert_eq!(removed_count(dir.path(), "com.example.two"), 1);
        assert_eq!(
            removed_count(dir.path(), "com.example.one.TEAM"),
            1,
            "found as signed too"
        );
        remember(dir.path(), "com.example.one", None, &[], &both).unwrap();
        assert!(remembered(dir.path(), "com.example.one").is_empty());
        assert_eq!(
            removed_count(dir.path(), "com.example.two"),
            1,
            "the other app's stays"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_plug_ins_folder_that_is_a_link_is_left_alone() {
        let dir = crate::Stage::new("addons").unwrap();
        let outside = dir.path().join("elsewhere");
        fs::create_dir_all(outside.join("X.appex")).unwrap();
        let app = dir.path().join("Game.app");
        fs::create_dir_all(&app).unwrap();
        std::os::unix::fs::symlink(&outside, app.join("PlugIns")).unwrap();
        assert_eq!(remove(&app, &["X.appex".into()]).unwrap(), 0);
        assert!(outside.join("X.appex").is_dir());
    }

    #[test]
    fn installs_finishing_together_each_keep_their_choice() {
        let dir = crate::Stage::new("addons").unwrap();
        let present = [addon("A.appex")];
        std::thread::scope(|scope| {
            for n in 0..16 {
                let (data, present) = (dir.path(), &present);
                scope.spawn(move || {
                    let id = format!("com.example.app{n}");
                    remember(data, &id, None, &["A.appex".into()], present).unwrap();
                });
            }
        });
        for n in 0..16 {
            assert_eq!(
                remembered(dir.path(), &format!("com.example.app{n}")).len(),
                1
            );
        }
    }

    #[test]
    fn a_damaged_file_is_kept_aside_when_a_choice_is_saved() {
        let dir = crate::Stage::new("addons").unwrap();
        fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        remember(
            dir.path(),
            "com.example.one",
            None,
            &["A.appex".into()],
            &[addon("A.appex")],
        )
        .unwrap();
        assert_eq!(remembered(dir.path(), "com.example.one"), ["A.appex"]);
        assert_eq!(
            fs::read(dir.path().join("addon_choices.unreadable.json")).unwrap(),
            b"{ not json"
        );
    }

    #[test]
    fn choices_caught_halfway_are_waited_for() {
        let dir = crate::Stage::new("addons").unwrap();
        let whole = r#"{"com.example.one":{"removed":["A.appex"]}}"#;
        let saving = sidelight_core::caught_halfway(&dir.path().join(FILE), whole);
        assert_eq!(remembered(dir.path(), "com.example.one"), ["A.appex"]);
        saving.join().unwrap();
    }

    /// One that can't be read just now keeps every other app's choices.
    #[cfg(unix)]
    #[test]
    fn choices_that_cant_be_read_are_never_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::Stage::new("addons").unwrap();
        let file = dir.path().join(FILE);
        let whole = r#"{"com.example.one":{"removed":["A.appex"]}}"#;
        fs::write(&file, whole).unwrap();
        let allow = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o200);
        let (left_out, present) = (["B.appex".into()], [addon("B.appex")]);
        let saved = remember(dir.path(), "com.example.two", None, &left_out, &present);
        allow(0o600);
        assert!(saved.is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), whole);
    }

    #[test]
    fn nothing_written_when_nothing_to_keep() {
        let dir = crate::Stage::new("addons").unwrap();
        remember(
            dir.path(),
            "com.example.one",
            None,
            &[],
            &[addon("A.appex")],
        )
        .unwrap();
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn an_unreadable_file_means_no_choices() {
        let dir = crate::Stage::new("addons").unwrap();
        fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        assert!(remembered(dir.path(), "com.example.one").is_empty());
    }
}
