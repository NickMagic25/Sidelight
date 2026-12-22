//! Which app was put on each device under each bundle ID (`installed_apps.json` in the data folder): a typed ID, or a
//! profile's, doesn't say whose it is, and two apps can have the same names.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

use crate::signer::team_identifier;
use crate::{Bundle, Device, Error, InstalledCopy, PlistInfoTrait, SignerOptions, addons};

const FILE: &str = "installed_apps.json";

/// What Flutter names every app's program.
const FLUTTER: &str = "Runner";

/// An app as it was put on a device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// Its bundle ID as it came, before any change.
    pub original_id: String,
    pub copy: InstalledCopy,
}

/// By the device's UDID, the last one put on it at the end.
type Devices = BTreeMap<String, Vec<Kept>>;

fn load(data: &Path) -> Devices {
    addons::kept(data, FILE)
}

/// What was put on the device `udid`, the last one at the end. Some may have been deleted there since.
pub fn on_device(data: &Path, udid: &str) -> Vec<Kept> {
    load(data).remove(udid).unwrap_or_default()
}

/// Keeps that the signed app at `app`, which came with the ID `original_id`, was put on the device `udid`.
pub fn remember(data: &Path, udid: &str, original_id: &str, app: &Path) -> Result<(), Error> {
    let copy = InstalledCopy::of_folder(app).ok_or(Error::BundleInfoPlistMissing)?;
    addons::change_kept(data, FILE, |all: &mut Devices| {
        let apps = all.entry(udid.to_owned()).or_default();
        apps.retain(|kept| kept.copy.id != copy.id);
        let original_id = original_id.to_owned();
        apps.push(Kept { original_id, copy });
        true
    })
}

/// Whether a copy found on a device is the app being installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Same {
    Yes,
    /// One of its two names is the same, under an ID that could be any app's.
    Maybe,
    No,
}

/// The ID without a team's at its end, which Sidelight and other tools add.
fn without_team(id: &str) -> &str {
    let team = |end: &str| {
        let plain = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit();
        end.len() == 10 && end.bytes().all(plain)
    };
    match id.rsplit_once('.') {
        Some((start, end)) if team(end) => start,
        _ => id,
    }
}

/// The two are one app's: the same but for a team at the end.
pub fn same_id(one: &str, other: &str) -> bool {
    without_team(one) == without_team(other)
}

/// The ID the app gets from an Apple ID of `team` when none is typed: its own with the team after it, or its own alone
/// where that's the copy kept (`Signer::follow_installed`).
pub fn id_from_apple_id(kept: &[Kept], own_id: &str, team: &str) -> String {
    let with_team = team_identifier(own_id, team);
    let there = |id: &str| kept.iter().find(|k| k.copy.id == id);
    let ours = |k: &Kept| k.copy.signed_as.split('.').next() == Some(team);
    match there(&with_team).is_none() && there(own_id).is_some_and(ours) {
        true => own_id.to_owned(),
        false => with_team,
    }
}

/// What's kept of `copy`, unless something else has been put in its place since.
pub fn kept_of<'a>(kept: &'a [Kept], copy: &InstalledCopy) -> Option<&'a Kept> {
    kept.iter().find(|k| {
        let was = &k.copy;
        (&was.id, &was.signed_as, &was.executable) == (&copy.id, &copy.signed_as, &copy.executable)
    })
}

/// Whether `copy` is `app` (as it came), perhaps under `custom_name`: by what's kept of it, else by its program's name
/// and its own. Either is enough when the ID is made from the app's; under any other ID, one alone leaves a doubt, unless
/// it's the program's and every Flutter app's.
pub fn same(
    kept: &[Kept],
    copy: &InstalledCopy,
    app: &impl PlistInfoTrait,
    custom_name: Option<&str>,
) -> Same {
    let own_id = app.get_bundle_identifier().unwrap_or_default();
    if let Some(kept) = kept_of(kept, copy) {
        return match same_id(&kept.original_id, &own_id) {
            true => Same::Yes,
            false => Same::No,
        };
    }
    let program = copy.executable == app.get_executable().unwrap_or_default();
    let named = copy.name == app.get_bundle_name().unwrap_or_default()
        || custom_name == Some(copy.name.as_str())
        || app.info_string("CFBundleDisplayName").as_ref() == Some(&copy.shown);
    let made_from_own = same_id(&copy.id, &own_id) || copy.id.ends_with(&format!(".{own_id}"));
    match (program, named) {
        (true, true) => Same::Yes,
        (false, false) => Same::No,
        _ if made_from_own => Same::Yes,
        (true, false) if copy.executable == FLUTTER => Same::No,
        _ => Same::Maybe,
    }
}

/// The other app `device` has under the ID typed for `app`, if any. `data`: the data folder.
pub async fn another(
    data: &Path,
    device: &Device,
    app: &Bundle,
    options: &SignerOptions,
) -> Result<Option<InstalledCopy>, Error> {
    let Some(id) = &options.custom_identifier else {
        return Ok(None);
    };
    let copies = device.installed_copies(vec![id.clone()]).await?;
    let kept = on_device(data, &device.udid);
    let named = options.custom_name.as_deref();
    let other = |copy: &InstalledCopy| same(&kept, copy, app, named) == Same::No;
    Ok(copies.into_iter().find(other))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use plist::Dictionary;

    use super::*;

    /// A list that can't be read just now was written over with only the app just installed.
    #[test]
    fn a_list_that_cant_be_read_is_left_as_it_is() {
        let dir = crate::Stage::new("installs").unwrap();
        let app = dir.path().join("Tiny.app");
        fs::create_dir_all(&app).unwrap();
        let info = Dictionary::from_iter([("CFBundleIdentifier", "com.example.tiny")]);
        let info = plist::Value::Dictionary(info);
        info.to_file_xml(app.join("Info.plist")).unwrap();
        let list = dir.path().join(FILE);
        let keep = || remember(dir.path(), "U", "com.example.tiny", &app);
        fs::write(&list, "torn").unwrap();
        keep().unwrap();
        let aside = dir.path().join("installed_apps.unreadable.json");
        assert_eq!(fs::read_to_string(aside).unwrap(), "torn");
        assert_eq!(on_device(dir.path(), "U").len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |m| fs::set_permissions(&list, fs::Permissions::from_mode(m)).unwrap();
            let before = fs::read(&list).unwrap();
            mode(0o000);
            assert!(keep().is_err());
            mode(0o600);
            assert_eq!(fs::read(&list).unwrap(), before);
        }
    }

    fn app(id: &str, program: &str, name: &str) -> Dictionary {
        Dictionary::from_iter([
            ("CFBundleIdentifier", id),
            ("CFBundleExecutable", program),
            ("CFBundleName", name),
        ])
    }

    fn copy(id: &str, program: &str, name: &str) -> InstalledCopy {
        InstalledCopy::of_info(&app(id, program, name)).unwrap()
    }

    #[test]
    fn what_was_put_on_says_whose_an_id_is() {
        let seller = |program, name| copy("com.seller.app", program, name);
        let kept = [Kept {
            original_id: "com.a.tube".into(),
            copy: seller("Tube", "Tube"),
        }];
        let tube = |id| app(id, "Tube", "Tube");
        // Two builds of one app, with the same names and IDs of their own.
        let there = seller("Tube", "Tube");
        assert_eq!(same(&kept, &there, &tube("com.a.tube"), None), Same::Yes);
        assert_eq!(same(&kept, &there, &tube("com.b.tube"), None), Same::No);
        // Taken back off a device, with the team at the end; and a later version that renamed everything.
        let back = tube("com.a.tube.ABCDE12345");
        assert_eq!(same(&kept, &there, &back, None), Same::Yes);
        let renamed = app("com.a.tube", "New", "New");
        assert_eq!(same(&kept, &there, &renamed, None), Same::Yes);
        // Another tool has put something else there since: its names decide.
        let since = seller("Game", "Game");
        assert_eq!(same(&kept, &since, &tube("com.a.tube"), None), Same::No);
    }

    #[test]
    fn with_nothing_kept_its_names_decide() {
        let game = app("com.example.game", "Play", "Game");
        let there = |id, program, name| same(&[], &copy(id, program, name), &game, None);
        assert_eq!(there("com.seller.app", "Play", "Game"), Same::Yes);
        assert_eq!(there("com.seller.app", "Play", "Other"), Same::Maybe);
        assert_eq!(there("com.seller.app", "Old", "Game"), Same::Maybe);
        assert_eq!(there("com.seller.app", "Old", "Other"), Same::No);
        // Under an ID made from its own, one is enough.
        for id in [
            "com.example.game",
            "com.example.game.ABCDE12345",
            "com.seller.com.example.game",
        ] {
            assert_eq!(there(id, "Play", "Typed"), Same::Yes, "{id}");
            assert_eq!(there(id, "Old", "Other"), Same::No, "{id}");
        }
        let typed = copy("com.seller.app", "Play", "Typed");
        assert_eq!(same(&[], &typed, &game, Some("Typed")), Same::Yes);
        // Two Flutter apps: beside each other, with no question.
        let notes = app("com.example.notes", "Runner", "Notes");
        let flutter = |name| copy("com.seller.app", "Runner", name);
        assert_eq!(same(&[], &flutter("Game"), &notes, None), Same::No);
        assert_eq!(same(&[], &flutter("Notes"), &notes, None), Same::Yes);
    }

    #[test]
    fn an_apple_id_keeps_the_id_of_a_copy_of_its_own() {
        let kept = |id: &str, team: &str| {
            let mut copy = copy(id, "Game", "Game");
            copy.signed_as = format!("{team}.{id}");
            let original_id = "com.a".into();
            [Kept { original_id, copy }]
        };
        let own = "com.a";
        assert_eq!(id_from_apple_id(&[], own, "TEAM"), "com.a.TEAM");
        assert_eq!(id_from_apple_id(&kept(own, "TEAM"), own, "TEAM"), own);
        assert_eq!(
            id_from_apple_id(&kept(own, "OTHER"), own, "TEAM"),
            "com.a.TEAM"
        );
    }

    #[test]
    fn the_last_app_under_an_id_is_kept_for_each_device() {
        let dir = crate::Stage::new("installs").unwrap();
        let folder = dir.path().join("Game.app");
        fs::create_dir_all(&folder).unwrap();
        let put = |udid, original, id| {
            let info = plist::Value::from(app(id, "Runner", "Game"));
            info.to_file_xml(folder.join("Info.plist")).unwrap();
            remember(dir.path(), udid, original, &folder).unwrap();
        };
        put("U1", "com.a", "com.seller.app");
        put("U1", "com.b", "com.b.T");
        put("U2", "com.a", "com.a.T");
        put("U1", "com.c", "com.seller.app");
        let ids = |udid| -> Vec<_> {
            let kept = on_device(dir.path(), udid).into_iter();
            kept.map(|k| (k.original_id, k.copy.id)).collect()
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            ids("U1"),
            [pair("com.b", "com.b.T"), pair("com.c", "com.seller.app")]
        );
        assert_eq!(ids("U2"), [pair("com.a", "com.a.T")]);
        assert!(ids("U3").is_empty());
        // Caught halfway through another program's save, what's kept is waited for; not to be read, it's left alone.
        let file = dir.path().join(FILE);
        let whole = fs::read_to_string(&file).unwrap();
        let saving = sidelight_core::caught_halfway(&file, &whole);
        assert_eq!(ids("U1").len(), 2);
        saving.join().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let allow =
                |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            allow(0o200);
            let saved = remember(dir.path(), "U3", "com.a", &folder);
            allow(0o600);
            assert!(saved.is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), whole);
        }
    }
}
