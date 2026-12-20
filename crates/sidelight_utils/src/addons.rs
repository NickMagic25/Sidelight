//! An app's add-ons (its `PlugIns/*.appex` folders: widgets, share buttons, keyboards): which ones an install
//! leaves out, and the choice kept for the next install of the same app. Each add-on takes one of a free Apple
//! ID's 10 App IDs a week.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
};

use crate::Error;

/// The kept choices, in the data folder.
const FILE: &str = "addon_choices.json";

/// One add-on of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addon {
    /// Its folder inside `PlugIns`, such as `Widget.appex`: what a choice names.
    pub folder: String,
    /// What it is called: its display name, else its bundle name, else its folder's.
    pub name: String,
    /// What it plugs into (`NSExtensionPointIdentifier`), such as `com.apple.widgetkit-extension`.
    pub point: String,
}

/// The folder name a choice may hold: one plain `.appex` name, never a path.
fn plain(folder: &str) -> bool {
    let mut parts = Path::new(folder).components();
    matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && folder.ends_with(".appex")
}

/// The add-ons the app at `app` has, by their folder in `PlugIns`.
pub fn folders(app: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(app.join("PlugIns"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| plain(name))
        .collect();
    found.sort();
    found
}

/// Takes the named add-ons out of the app at `app`, and the `PlugIns` folder too when none are left. Gives
/// how many were taken out. A name that isn't there, or isn't a plain `.appex` name, changes nothing.
pub fn remove(app: &Path, folders: &[String]) -> Result<usize, Error> {
    let plug_ins = app.join("PlugIns");
    let mut taken = 0;
    for folder in folders.iter().filter(|f| plain(f)) {
        let path = plug_ins.join(folder);
        if path.is_dir() && !path.is_symlink() {
            fs::remove_dir_all(&path)?;
            taken += 1;
        }
    }
    if taken > 0 && fs::read_dir(&plug_ins)?.next().is_none() {
        fs::remove_dir(&plug_ins)?;
    }
    Ok(taken)
}

/// What is kept for one app.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Choice {
    /// The add-ons left out, by their folder.
    pub removed: Vec<String>,
    /// The bundle ID the app has on the device (the one Sidelight signed it as), for finding it from there.
    pub installed_id: Option<String>,
}

type Choices = BTreeMap<String, Choice>;

fn load(data: &Path) -> Choices {
    fs::read(data.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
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
    let mut all = load(data);
    if removed.is_empty() {
        if all.remove(app_id).is_none() {
            return Ok(());
        }
    } else {
        let installed_id = installed_id.map(str::to_owned);
        all.insert(
            app_id.to_owned(),
            Choice {
                removed,
                installed_id,
            },
        );
    }
    fs::create_dir_all(data)?;
    let temp = data.join(format!("{FILE}.new"));
    let json = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
    fs::write(&temp, json)?;
    fs::rename(&temp, data.join(FILE))?;
    Ok(())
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
    fn only_plain_appex_names_count() {
        for good in ["Widget.appex", "A B.appex"] {
            assert!(plain(good), "{good}");
        }
        for bad in [
            "",
            "..",
            "../Widget.appex",
            "a/b.appex",
            "/etc.appex",
            "Widget",
            "Widget.app",
        ] {
            assert!(!plain(bad), "{bad:?}");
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
