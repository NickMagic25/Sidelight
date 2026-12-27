//! `accounts.json` as a whole. Every change is written straight back to the file it came from. The async calls are
//! for code on a tokio runtime, the `_sync` ones for everywhere else.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sidelight_core::routes::{Route, Routes, SavedAccounts};
use sidelight_core::{
    Error, Saved, read_or_set_aside, read_saved, read_whole, replace_file, results,
};

use crate::{GsaAccount, RefreshApp, RefreshDevice, RemoteLink};

/// The whole file. Its fields are written in this order, so a file read and saved unchanged comes back the same;
/// an older file, or one brought over from Impactor, may lack the later fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountStore {
    /// The account in use, by email.
    selected_account: Option<String>,
    /// Every signed-in account, by email.
    accounts: HashMap<String, GsaAccount>,
    /// The phones (and this Mac) with apps to refresh, by UDID.
    #[serde(default)]
    refreshes: HashMap<String, RefreshDevice>,
    /// The language chosen in Settings; none follows the computer's.
    #[serde(default)]
    locale: Option<String>,
    /// Settings' "Refresh from anywhere".
    #[serde(default)]
    remote_refresh: bool,
    /// Settings' "Install from your phone": the page served on the tailnet while refresh from anywhere is on too
    /// (written only when on).
    #[serde(default, skip_serializing_if = "is_off")]
    phone_install: bool,
    /// Settings' "Remind Me to Update My Devices" (written only when on).
    #[serde(default, skip_serializing_if = "is_off")]
    remind_updates: bool,
    /// The reminder on the phone (Mac only): on unless switched off.
    #[serde(default = "switched_on")]
    remind_on_phone: bool,
    /// Settings' "Give apps the newer pairing file".
    #[serde(default)]
    newer_pairing_files: bool,
    /// Settings' "Check for Updates": on unless switched off (written only then).
    #[serde(default = "switched_on", skip_serializing_if = "is_on")]
    check_updates: bool,
    /// Settings' "Show in Menu Bar" ("Show in System Tray" on Windows and Linux): on unless switched off (written
    /// only then).
    #[serde(default = "switched_on", skip_serializing_if = "is_on")]
    show_icon: bool,
    /// Apple IDs whose apps Auto Refresh leaves alone: Apple stopped them signing apps (written only when there are some).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    signing_blocked: BTreeSet<String>,
    /// Apple IDs whose saved sign-in Apple has ended: nothing is signed with them until they sign in again (written
    /// only when there are some).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    sign_in_ended: BTreeSet<String>,
    /// Apple IDs whose move off the first server (`asks_to_move`) was answered Later (written only when there are some).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    move_put_off: BTreeSet<String>,
    /// What each device signs with, by UDID ("no-device" for a file saved with none): "apple-id" or
    /// "certificate:<fingerprint>" (written only when there are some).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sign_with: BTreeMap<String, String>,
    /// Where the main window was left (Windows, Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<WindowPlace>,
    /// Where it was read from and is saved to; none for one that is never saved.
    #[serde(skip)]
    path: Option<PathBuf>,
    /// The active route beside the file when it was read, which accounts saved without one use.
    #[serde(skip)]
    active: Option<Route>,
}

/// The main window's place: its edges when not maximised, and whether it was. On Linux in points, inside the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    #[serde(default, skip_serializing_if = "is_off")]
    pub maximised: bool,
    /// X11 only: the same edges in exact pixels (Wayland's desktop picks the place).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<[i32; 4]>,
}

/// Whether a file was read but isn't its JSON, or not even text.
pub fn damaged(why: &Error) -> bool {
    match why {
        Error::SerdeJson(_) => true,
        Error::Io(e) => e.kind() == std::io::ErrorKind::InvalidData,
        _ => false,
    }
}

/// The active route kept in the folder of the accounts' `file`, unless it can't be read just now.
fn active_beside(file: &Path) -> Option<Route> {
    let routes = Routes::read(file.parent().unwrap_or(Path::new("")));
    routes.ok().map(|routes| routes.active())
}

/// An account that says no route of its own, while the active one can't be read: never guessed.
fn route_unread() -> Error {
    std::io::Error::other("the file sign-in-routes.json can't be read just now").into()
}

fn switched_on() -> bool {
    true
}

fn is_on(on: &bool) -> bool {
    *on
}

fn is_off(on: &bool) -> bool {
    !*on
}

/// Puts `email` in `set` or takes it out; `true` when that changed it.
fn mark(set: &mut BTreeSet<String>, email: &str, on: bool) -> bool {
    match on {
        true => set.insert(email.to_string()),
        false => set.remove(email),
    }
}

impl Default for AccountStore {
    fn default() -> Self {
        Self {
            selected_account: None,
            accounts: HashMap::new(),
            refreshes: HashMap::new(),
            locale: None,
            remote_refresh: false,
            phone_install: false,
            remind_updates: false,
            remind_on_phone: switched_on(),
            newer_pairing_files: false,
            check_updates: switched_on(),
            show_icon: switched_on(),
            signing_blocked: BTreeSet::new(),
            sign_in_ended: BTreeSet::new(),
            move_put_off: BTreeSet::new(),
            sign_with: BTreeMap::new(),
            window: None,
            path: None,
            active: None,
        }
    }
}

impl AccountStore {
    /// Reads the file at `path`. One not written yet gives an empty store that saves there; no path at all, an
    /// empty store that never saves.
    pub async fn load(path: &Option<PathBuf>) -> Result<Self, Error> {
        Self::load_sync(path)
    }

    /// `load` for code off the tokio runtime.
    pub fn load_sync(path: &Option<PathBuf>) -> Result<Self, Error> {
        let Some(file) = path else {
            return Ok(Self::default());
        };
        let active = active_beside(file);
        let store = match read_saved::<Self>(file)? {
            Some(store) => store,
            None => serde_json::from_slice(&read_whole(file)?)?, // for what's wrong with it
        };
        Ok(store.read_from(file, active))
    }

    /// `active` was read before the file, as `save_sign_in` writes it after: the accounts say it's theirs until then.
    fn read_from(mut self, file: &Path, active: Option<Route>) -> Self {
        self.path = Some(file.into());
        self.active = active;
        self
    }

    /// The accounts in the file at `path` still signed in, if any; a file that can't be read may have some, on any route.
    pub fn accounts_saved(path: &Path) -> Option<SavedAccounts> {
        let written = || std::fs::metadata(path).and_then(|m| m.modified());
        let any = || Routes::load(path.parent().unwrap_or(Path::new(""))).candidates();
        let routes: Vec<Route> = match Self::load_sync(&Some(path.into())) {
            Ok(store) => store
                .accounts
                .keys()
                .filter(|e| !store.sign_in_ended(e))
                .flat_map(|e| store.route(e).map_or_else(any, |own| vec![own.clone()]))
                .collect(),
            Err(_) => any(),
        };
        (!routes.is_empty()).then(|| SavedAccounts {
            at: written().unwrap_or_else(|_| SystemTime::now()),
            routes,
        })
    }

    /// Empty settings for a file that can't be read: a change still goes to the file, or says why not.
    pub fn empty_at(path: &Path) -> Self {
        Self {
            path: Some(path.into()),
            ..Self::default()
        }
    }

    /// `load_sync`, with a damaged file kept aside so a new one can be saved.
    pub fn load_or_set_aside(path: &Path) -> Result<Saved<Self>, Error> {
        let active = active_beside(path);
        Ok(match read_or_set_aside::<Self>(path)? {
            Saved::Good(store) => Saved::Good(store.read_from(path, active)),
            found => found,
        })
    }

    /// Reads the file again for `edit` to change and save, one at a time, so none undoes another's. `edit` mustn't come
    /// back here.
    pub fn change<T>(
        path: &Path,
        edit: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        edit(&mut Self::load_sync(&Some(path.into()))?)
    }

    /// `change` for a store read earlier, which becomes what is saved; one without a file is only edited.
    pub fn change_saved<T>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let Some(path) = self.path() else {
            return edit(self);
        };
        Self::change(&path, |saved| {
            let done = edit(saved)?;
            *self = saved.clone();
            Ok(done)
        })
    }

    /// Writes the file (pretty JSON, no line break at the end), making its folder first if need be.
    pub fn save_sync(&self) -> Result<(), Error> {
        if let Some(file) = &self.path {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            replace_file(file, serde_json::to_string_pretty(self)?.as_bytes())?;
        }
        Ok(())
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.path.clone()
    }

    // The accounts

    pub fn accounts(&self) -> &HashMap<String, GsaAccount> {
        &self.accounts
    }

    pub fn get_account(&self, email: &str) -> Option<&GsaAccount> {
        self.accounts.get(email)
    }

    pub fn selected_account(&self) -> Option<&GsaAccount> {
        self.selected_account
            .as_ref()
            .and_then(|email| self.accounts.get(email))
    }

    /// Saves an account (replacing one with its email) and puts it in use.
    pub fn accounts_add_sync(&mut self, account: GsaAccount) -> Result<(), Error> {
        self.put_in_use(account);
        self.save_sync()
    }

    /// The route an account signs in through, if it's known.
    pub fn route(&self, email: &str) -> Option<&Route> {
        let own = self.accounts.get(email)?.route.as_ref();
        own.or(self.active.as_ref())
    }

    /// An account and the route its sign-in was made through. They go together: Apple ends a sign-in used through another
    /// computer's set-up, so never one of them from an earlier read.
    pub fn sign_in(&self, email: &str) -> Result<Option<(&GsaAccount, &Route)>, Error> {
        let account = self.accounts.get(email);
        let with_route = |account| Ok((account, self.route(email).ok_or_else(route_unread)?));
        account.map(with_route).transpose()
    }

    /// Saves a new sign-in's account in the file at `path` with its route and puts it in use, the outcome added to the
    /// result log. The others keep theirs, though the active route is then this one.
    pub fn save_sign_in(path: &Path, mut account: GsaAccount, route: &Route) -> Result<(), Error> {
        account.route = Some(route.clone());
        let dir = path.parent().unwrap_or(Path::new(""));
        let saved = Self::change(path, |store| {
            for other in store.accounts.values_mut().filter(|a| a.route.is_none()) {
                other.route = Some(store.active.clone().ok_or_else(route_unread)?);
            }
            store.accounts_add_sync(account)
        });
        let outcome = saved
            .as_ref()
            .map_or_else(results::outcome, |_| "ok".into());
        results::record(dir, "save account", None, &outcome);
        if saved.is_ok() {
            Routes::keep(dir, route);
        }
        saved
    }

    /// A new Apple ID becomes the one in use; one signed in again leaves the choice as it was. Typed in other capitals,
    /// which are all one to Apple, it's still the one saved.
    fn put_in_use(&mut self, mut account: GsaAccount) {
        if !self.accounts.contains_key(&account.email) {
            let mut saved = self.accounts.keys();
            if let Some(saved) = saved.find(|e| e.eq_ignore_ascii_case(&account.email)) {
                account.email.clone_from(saved);
            }
        }
        self.sign_in_ended.remove(&account.email);
        // On the first server again only when no other answered: nothing to ask for yet, though Settings says so
        let on_first = account.route.as_ref().is_some_and(Route::on_first_server);
        mark(&mut self.move_put_off, &account.email, on_first);
        if !self.accounts.contains_key(&account.email) || self.selected_account.is_none() {
            self.selected_account = Some(account.email.clone());
        }
        self.accounts.insert(account.email.clone(), account);
    }

    /// Forgets an account; if it was in use, none is.
    pub fn accounts_remove_sync(&mut self, email: &str) -> Result<(), Error> {
        self.forget(email);
        self.save_sync()
    }

    fn forget(&mut self, email: &str) {
        self.accounts.remove(email);
        self.signing_blocked.remove(email);
        self.sign_in_ended.remove(email);
        self.move_put_off.remove(email);
        if self.selected_account.as_deref() == Some(email) {
            self.selected_account = None;
        }
    }

    /// Puts a saved account in use; one not saved is refused (`Error::Parse`) and nothing is written.
    pub fn account_select_sync(&mut self, email: &str) -> Result<(), Error> {
        self.choose(email)?;
        self.save_sync()
    }

    fn choose(&mut self, email: &str) -> Result<(), Error> {
        if !self.accounts.contains_key(email) {
            return Err(Error::Parse);
        }
        self.selected_account = Some(email.to_string());
        Ok(())
    }

    /// Changes the team a saved account signs for; one not saved is refused (`Error::Parse`).
    pub fn update_account_team_sync(&mut self, email: &str, team_id: String) -> Result<(), Error> {
        let account = self.accounts.get_mut(email).ok_or(Error::Parse)?;
        account.team_id = team_id;
        self.save_sync()
    }

    // Auto Refresh's list

    pub fn refreshes(&self) -> &HashMap<String, RefreshDevice> {
        &self.refreshes
    }

    pub fn get_refresh_device(&self, udid: &str) -> Option<&RefreshDevice> {
        self.refreshes.get(udid)
    }

    /// Adds a phone to the list, or replaces its entry.
    pub fn add_or_update_refresh_device_sync(
        &mut self,
        device: RefreshDevice,
    ) -> Result<(), Error> {
        self.refreshes.insert(device.udid.clone(), device);
        self.save_sync()
    }

    pub fn remove_refresh_device_sync(&mut self, udid: &str) -> Result<(), Error> {
        self.refreshes.remove(udid);
        self.save_sync()
    }

    /// The Apple ID that renews `app` on `phone`: the one that installed it, or in an older entry the device's, if it
    /// signs for the app's team. One not signed in here now leaves the app to another on that team, if there is one.
    pub fn signer_of<'a>(&'a self, phone: &'a RefreshDevice, app: &'a RefreshApp) -> &'a str {
        let own = app.account.as_ref().unwrap_or(&phone.account);
        let signed_in = |e: &String| self.accounts.contains_key(e) && !self.sign_in_ended(e);
        let on_team = |e: &String| {
            let team = self.accounts.get(e).map(GsaAccount::team_id);
            team.is_some() && team == app.team.as_ref()
        };
        if signed_in(own) && (app.account.is_some() || on_team(own)) {
            return own;
        }
        let others = self.accounts.keys().filter(|e| signed_in(e) && on_team(e));
        others.min().unwrap_or(own)
    }

    /// Fills in the team that signed each app in an older entry, from its kept copy, as Sidelight starts, and finds the
    /// copies Impactor kept: its folder is Sidelight's now. Written only when something changed.
    pub fn mend_refreshes_sync(&mut self) -> Result<(), Error> {
        let kept_apps = self
            .path
            .as_ref()
            .map(|p| p.with_file_name("refresh_store"));
        let mut mended = false;
        for app in self.refreshes.values_mut().flat_map(|d| &mut d.apps) {
            if let (Some(kept_apps), Some(name)) = (&kept_apps, app.path.file_name()) {
                let moved = kept_apps.join(name);
                if !app.path.exists() && moved.exists() {
                    app.path = moved;
                    mended = true;
                }
            }
            if app.team.is_none() {
                app.team = RefreshApp::team_of(&app.path);
                mended |= app.team.is_some();
            }
        }
        if mended { self.save_sync() } else { Ok(()) }
    }

    /// After a new certificate for `team`: every app it signed must be signed and installed again. An older entry
    /// with no team goes by its Apple ID, `account`.
    pub fn mark_resign_owed_sync(&mut self, account: &str, team: &str) -> Result<(), Error> {
        for device in self.refreshes.values_mut() {
            for app in &mut device.apps {
                app.resign_owed |= match &app.team {
                    Some(signed) => signed == team,
                    None => app.account.as_ref().unwrap_or(&device.account) == account,
                };
            }
        }
        self.save_sync()
    }

    /// Apple has stopped this Apple ID signing apps that devices accept: Auto Refresh leaves its apps alone.
    pub fn signing_blocked(&self, email: &str) -> bool {
        self.signing_blocked.contains(email)
    }

    /// Notes whether the Apple ID's signing is blocked; `true` when that changed (only then is the file written).
    pub fn set_signing_blocked_sync(&mut self, email: &str, blocked: bool) -> Result<bool, Error> {
        let changed = mark(&mut self.signing_blocked, email, blocked);
        if changed {
            self.save_sync()?;
        }
        Ok(changed)
    }

    /// Apple has ended this Apple ID's saved sign-in: it signs nothing until signed in again.
    pub fn sign_in_ended(&self, email: &str) -> bool {
        self.sign_in_ended.contains(email)
    }

    /// The Apple IDs whose sign-in Apple has ended, A to Z.
    pub fn signed_out(&self) -> impl Iterator<Item = &String> {
        self.sign_in_ended.iter()
    }

    /// Notes whether Apple has ended the Apple ID's sign-in (only for an account still saved); `true` when that
    /// changed (only then is the file written). A new sign-in clears it.
    pub fn set_sign_in_ended_sync(&mut self, email: &str, ended: bool) -> Result<bool, Error> {
        let changed =
            self.accounts.contains_key(email) && mark(&mut self.sign_in_ended, email, ended);
        if changed {
            self.save_sync()?;
        }
        Ok(changed)
    }

    /// `set_sign_in_ended_sync` in the file at `path`, for what came of `used`: nothing if the Apple ID has signed in
    /// again meanwhile.
    pub fn note_sign_in(path: &Path, used: &GsaAccount, ended: bool) -> Result<bool, Error> {
        Self::change(path, |store| match store.get_account(&used.email) {
            Some(now) if now.xcode_gs_token() == used.xcode_gs_token() => {
                store.set_sign_in_ended_sync(&used.email, ended)
            }
            _ => Ok(false),
        })
    }

    /// Signed in through the first server, which no other can stand in for: signing in again moves it to those that can.
    pub fn asks_to_move(&self, email: &str) -> bool {
        !self.sign_in_ended(email) && self.route(email).is_some_and(Route::on_first_server)
    }

    pub fn move_put_off(&self, email: &str) -> bool {
        self.move_put_off.contains(email)
    }

    /// Later: the box asking an account to move isn't shown for it again.
    pub fn put_off_move_sync(&mut self, email: &str) -> Result<(), Error> {
        if self.accounts.contains_key(email) && mark(&mut self.move_put_off, email, true) {
            self.save_sync()?;
        }
        Ok(())
    }

    /// Nothing happens (and nothing is written) for a phone not in the list.
    pub fn set_remote_link_sync(&mut self, udid: &str, link: RemoteLink) -> Result<(), Error> {
        match self.refreshes.get_mut(udid) {
            Some(device) => {
                device.remote = link;
                self.save_sync()
            }
            None => Ok(()),
        }
    }

    // Settings

    pub fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }

    pub fn set_locale_sync(&mut self, locale: Option<String>) -> Result<(), Error> {
        self.locale = locale;
        self.save_sync()
    }

    pub fn remote_refresh(&self) -> bool {
        self.remote_refresh
    }

    pub fn set_remote_refresh_sync(&mut self, on: bool) -> Result<(), Error> {
        self.remote_refresh = on;
        self.save_sync()
    }

    pub fn phone_install(&self) -> bool {
        self.phone_install
    }

    pub fn set_phone_install_sync(&mut self, on: bool) -> Result<(), Error> {
        self.phone_install = on;
        self.save_sync()
    }

    pub fn remind_updates(&self) -> bool {
        self.remind_updates
    }

    pub fn set_remind_updates_sync(&mut self, on: bool) -> Result<(), Error> {
        self.remind_updates = on;
        self.save_sync()
    }

    pub fn remind_on_phone(&self) -> bool {
        self.remind_on_phone
    }

    pub fn set_remind_on_phone_sync(&mut self, on: bool) -> Result<(), Error> {
        self.remind_on_phone = on;
        self.save_sync()
    }

    pub fn check_updates(&self) -> bool {
        self.check_updates
    }

    pub fn set_check_updates_sync(&mut self, on: bool) -> Result<(), Error> {
        self.check_updates = on;
        self.save_sync()
    }

    pub fn show_icon(&self) -> bool {
        self.show_icon
    }

    pub fn set_show_icon_sync(&mut self, on: bool) -> Result<(), Error> {
        self.show_icon = on;
        self.save_sync()
    }

    pub fn window_place(&self) -> Option<WindowPlace> {
        self.window
    }

    pub fn set_window_place_sync(&mut self, place: WindowPlace) -> Result<(), Error> {
        self.window = Some(place);
        self.save_sync()
    }

    pub fn sign_with(&self, key: &str) -> Option<&str> {
        self.sign_with.get(key).map(String::as_str)
    }

    /// Remembers what `key` (a UDID, or "no-device") signs with; none forgets it.
    pub fn set_sign_with_sync(&mut self, key: &str, choice: Option<&str>) -> Result<(), Error> {
        match choice {
            Some(choice) => self.sign_with.insert(key.to_string(), choice.to_string()),
            None => self.sign_with.remove(key),
        };
        self.save_sync()
    }

    pub fn newer_pairing_files(&self) -> bool {
        self.newer_pairing_files
    }

    pub fn set_newer_pairing_files_sync(&mut self, on: bool) -> Result<(), Error> {
        self.newer_pairing_files = on;
        self.save_sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RemoteLink;
    use chrono::{TimeZone, Utc};

    // A device and its app as Impactor 2.7.3 wrote them: no `remote`, no `remote_refresh`.
    const OLD_FILE: &str = r#"{
      "selected_account": null,
      "accounts": {},
      "refreshes": {
        "U1": {
          "udid": "U1", "name": "My iPad", "account": "name@example.com", "is_mac": false,
          "apps": [{ "path": "/tmp/App.app", "name": "App", "bundle_id": "com.x",
                     "scheduled_refresh": "2026-12-09T09:00:00Z" }]
        }
      },
      "locale": null
    }"#;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sidelight_store_test_{}_{name}.json",
            std::process::id()
        ))
    }

    /// Unsure counts as saved: the sign-in then leaves the machine identity those accounts may sign in with.
    #[test]
    fn when_accounts_were_saved() {
        let file = scratch("accounts_saved");
        assert_eq!(AccountStore::accounts_saved(&file), None, "no file yet");
        std::fs::write(&file, OLD_FILE).unwrap();
        assert_eq!(AccountStore::accounts_saved(&file), None);
        let email = "name@example.com".to_string();
        let account = GsaAccount::new(email, "N".into(), "1".into(), "t".into(), "".into());
        AccountStore::change(&file, |s| s.accounts_add_sync(account)).unwrap();
        assert!(AccountStore::accounts_saved(&file).is_some());
        let ended = |on| {
            AccountStore::change(&file, |s| s.set_sign_in_ended_sync("name@example.com", on))
                .unwrap()
        };
        ended(true);
        assert_eq!(
            AccountStore::accounts_saved(&file),
            None,
            "its sign-in ended"
        );
        ended(false);
        assert!(AccountStore::accounts_saved(&file).is_some());
        std::fs::write(&file, "{").unwrap();
        assert!(AccountStore::accounts_saved(&file).is_some());
        let _ = std::fs::remove_file(file);
    }

    /// Files as 1.4.2 and 1.4.3 left them, with no server beside each Apple ID: each keeps the one it signed in through,
    /// and with it its set-up, whatever a later sign-in goes through.
    #[test]
    fn an_update_keeps_everyone_signed_in() {
        let first = Routes::default().active();
        let on = |server: &str| Route {
            server: server.into(),
            ..first.clone()
        };
        let made = |email: &str| {
            GsaAccount::new(email.into(), "N".into(), "1".into(), "t".into(), "".into())
        };
        let (stik, side) = (
            on("https://ani.stikstore.app"),
            on("https://ani.sidestore.zip"),
        );
        for (active, asked) in [
            (None, true),
            (Some(first.clone()), true),
            (Some(side), false),
        ] {
            let dir = scratch("update");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("accounts.json");
            for email in ["a@example.com", "b@example.com"] {
                AccountStore::change(&file, |s| s.accounts_add_sync(made(email))).unwrap();
            }
            assert!(!std::fs::read_to_string(&file).unwrap().contains("route"));
            if let Some(route) = &active {
                let saved = serde_json::json!({
                    "active": route,
                    "servers": ["https://mac-ani.jkcoxson.com", "https://ani.sidestore.zip",
                        "https://ani.stikstore.app", "https://ani.npeg.us", "https://ani.iloader.app"],
                    "identities": [route.identity],
                });
                std::fs::write(dir.join("sign-in-routes.json"), saved.to_string()).unwrap();
            }
            let old = active.unwrap_or_else(|| first.clone());
            let store = || AccountStore::load_sync(&Some(file.clone())).unwrap();
            assert_eq!(store().route("a@example.com"), Some(&old));
            assert_eq!(store().asks_to_move("a@example.com"), asked);

            AccountStore::save_sign_in(&file, made("b@example.com"), &stik).unwrap();
            assert_eq!(store().route("b@example.com"), Some(&stik));
            assert!(!store().asks_to_move("b@example.com"));
            assert_eq!(store().route("a@example.com"), Some(&old));
            assert_eq!(
                store().get_account("a@example.com").unwrap().route,
                Some(old.clone())
            );
            assert_eq!(store().asks_to_move("a@example.com"), asked);
            let saved = AccountStore::accounts_saved(&file).unwrap();
            assert!(saved.routes.contains(&old) && saved.routes.contains(&stik));
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Apple ends a sign-in used with another's set-up, or its old token with the new one's: an account copied before a
    /// sign-in elsewhere is paired with neither.
    #[test]
    fn a_sign_in_and_its_route_go_together() {
        let dir = scratch("pair");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let made = |email: &str, token: &str| {
            GsaAccount::new(
                email.into(),
                "N".into(),
                "1".into(),
                token.into(),
                "".into(),
            )
        };
        let on = |server: &str| Route {
            server: server.into(),
            ..Routes::default().active()
        };
        let (side, stik) = (
            on("https://ani.sidestore.zip"),
            on("https://ani.stikstore.app"),
        );
        let (a, b) = ("a@example.com", "b@example.com");
        Routes::remember(&dir, &side).unwrap();
        AccountStore::change(&file, |s| s.accounts_add_sync(made(a, "old"))).unwrap();
        let store = || AccountStore::load_sync(&Some(file.clone())).unwrap();
        let copy = store().get_account(a).unwrap().clone();
        let now = |email| {
            let store = store();
            let (account, route) = store.sign_in(email).unwrap().unwrap();
            (account.xcode_gs_token().clone(), route.clone())
        };
        AccountStore::save_sign_in(&file, made(b, "b"), &stik).unwrap();
        assert_eq!(now(a), ("old".into(), side));
        AccountStore::save_sign_in(&file, made(a, "new"), &stik).unwrap();
        assert_eq!(now(a), ("new".into(), stik));
        // What the old one ran into says nothing of the new
        assert!(!AccountStore::note_sign_in(&file, &copy, true).unwrap());
        assert!(!store().sign_in_ended(a));
        let new = store().get_account(a).unwrap().clone();
        assert!(AccountStore::note_sign_in(&file, &new, true).unwrap());
        assert!(store().sign_in_ended(a) && store().sign_in("gone@example.com").unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Another program may save a sign-in between the two reads: the accounts' file then says which route is whose, so
    /// it's read last. A pipe in its place holds the reader there while the active route changes.
    #[cfg(unix)]
    #[test]
    fn the_active_route_is_read_before_the_accounts() {
        let dir = scratch("order");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let email = "a@example.com";
        let made = GsaAccount::new(email.into(), "N".into(), "1".into(), "t".into(), "".into());
        AccountStore::change(&file, |s| s.accounts_add_sync(made)).unwrap();
        let old = Routes::default().active();
        let whole = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let pipe = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(pipe.unwrap().success());
        let (accounts, new) = (file.clone(), dir.join("sign-in-routes.json"));
        let saving = std::thread::spawn(move || {
            // Opens once the accounts are being read
            let mut accounts = std::fs::OpenOptions::new()
                .write(true)
                .open(accounts)
                .unwrap();
            let server = "https://ani.stikstore.app".into();
            let mut routes = Routes::default();
            let active = routes.active();
            routes.active = Some(Route { server, ..active });
            // As another program would, past this one's lock
            std::fs::write(new, serde_json::to_vec(&routes).unwrap()).unwrap();
            std::io::Write::write_all(&mut accounts, &whole).unwrap();
        });
        let store = AccountStore::load_sync(&Some(file)).unwrap();
        saving.join().unwrap();
        assert_eq!(store.route(email), Some(&old));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A guess at the route in use would be written down as the older accounts' own.
    #[cfg(unix)]
    #[test]
    fn a_route_that_cant_be_read_isnt_guessed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("unread");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let made = |email: &str| {
            GsaAccount::new(email.into(), "N".into(), "1".into(), "t".into(), "".into())
        };
        AccountStore::change(&file, |s| s.accounts_add_sync(made("a@example.com"))).unwrap();
        let on = |server: &str| Route {
            server: server.into(),
            ..Routes::default().active()
        };
        Routes::remember(&dir, &on("https://ani.sidestore.zip")).unwrap();
        let before = std::fs::read(&file).unwrap();
        let routes = dir.join("sign-in-routes.json");
        let allow = |m| std::fs::set_permissions(&routes, PermissionsExt::from_mode(m)).unwrap();
        allow(0o200);
        let new = on("https://ani.stikstore.app");
        assert!(AccountStore::save_sign_in(&file, made("b@example.com"), &new).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
        // Nor used: only that sign-in waits, and every set-up counts as in use
        let own = on("https://ani.sidestore.zip");
        let in_use = || AccountStore::accounts_saved(&file).unwrap().routes;
        let store = || AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert_eq!(store().accounts().len(), 1);
        assert!(store().sign_in("a@example.com").is_err());
        assert!(in_use().contains(&own));
        allow(0o600);
        assert_eq!(in_use(), [own.clone()]);
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o200)).unwrap();
        assert!(in_use().contains(&own) && in_use().contains(&new));
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
        assert_eq!(store().sign_in("a@example.com").unwrap().unwrap().1, &own);
        AccountStore::save_sign_in(&file, made("b@example.com"), &new).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Asked once: Later is remembered, Settings goes on saying so, and a new sign-in or removal forgets it.
    #[test]
    fn later_is_remembered() {
        let file = scratch("later");
        let email = "name@example.com";
        let made = || GsaAccount::new(email.into(), "N".into(), "1".into(), "t".into(), "".into());
        let store = || AccountStore::load_sync(&Some(file.clone())).unwrap();
        AccountStore::change(&file, |s| s.accounts_add_sync(made())).unwrap();
        assert!(store().asks_to_move(email) && !store().move_put_off(email));
        AccountStore::change(&file, |s| s.put_off_move_sync(email)).unwrap();
        assert!(store().asks_to_move(email) && store().move_put_off(email));
        // Apple having ended it, that is what it says
        AccountStore::change(&file, |s| s.set_sign_in_ended_sync(email, true)).unwrap();
        assert!(!store().asks_to_move(email));
        AccountStore::change(&file, |s| s.accounts_add_sync(made())).unwrap();
        assert!(!store().move_put_off(email));
        // Through the first server again, nothing better having answered: there's no use asking at once
        let mut again = made();
        again.route = Some(Routes::default().active());
        AccountStore::change(&file, |s| s.accounts_add_sync(again)).unwrap();
        assert!(store().asks_to_move(email) && store().move_put_off(email));
        AccountStore::change(&file, |s| s.accounts_remove_sync(email)).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains(email));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn sign_with_saved_and_read() {
        let file = scratch("sign_with");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        store
            .set_sign_with_sync("UDID1", Some("certificate:ab"))
            .unwrap();
        let read = AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert_eq!(read.sign_with("UDID1"), Some("certificate:ab"));
        let mut read = read;
        read.set_sign_with_sync("UDID1", None).unwrap();
        assert_eq!(
            AccountStore::load_sync(&Some(file.clone()))
                .unwrap()
                .sign_with("UDID1"),
            None
        );
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn sign_with_absent_not_written() {
        let text = serde_json::to_string(&AccountStore::default()).unwrap();
        assert!(!text.contains("sign_with"));
    }

    #[test]
    fn old_file_has_no_sign_with() {
        let store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        assert_eq!(store.sign_with("U1"), None);
    }

    #[test]
    fn old_file_loads() {
        let store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        assert!(!store.remote_refresh());
        assert!(!store.phone_install());
        assert!(!store.remind_updates());
        assert!(store.remind_on_phone());
        assert!(!store.newer_pairing_files());
        assert!(store.show_icon());
        assert_eq!(store.window_place(), None);
        let device = store.get_refresh_device("U1").unwrap();
        assert_eq!(device.remote, RemoteLink::default());
        assert_eq!(device.apps.len(), 1);
    }

    #[test]
    fn window_place_saved_and_read() {
        let file = scratch("window_place");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        let place = WindowPlace {
            left: -1600,
            top: 40,
            right: -900,
            bottom: 640,
            maximised: true,
            pixels: Some([-3200, 80, -1800, 1280]),
        };
        store.set_window_place_sync(place).unwrap();
        let read = AccountStore::load_sync(&Some(file.clone())).unwrap();
        assert_eq!(read.window_place(), Some(place));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn icon_switched_off_saved_and_read() {
        let file = scratch("show_icon");
        let mut store = AccountStore::load_sync(&Some(file.clone())).unwrap();
        store.set_show_icon_sync(false).unwrap();
        assert!(
            !AccountStore::load_sync(&Some(file.clone()))
                .unwrap()
                .show_icon()
        );
        store.set_show_icon_sync(true).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("show_icon"));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn fresh_store_reminds_on_phone() {
        let store = AccountStore::load_sync(&Some(scratch("never_written"))).unwrap();
        assert!(store.remind_on_phone());
        assert!(!store.remote_refresh());
    }

    #[test]
    fn new_file_round_trips() {
        let path = scratch("round_trip");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        let link = RemoteLink {
            address: Some("100.64.0.9".parse().unwrap()),
            name: Some("ipad148-1".into()),
            port: Some(49170),
            last_reached: Some(Utc.with_ymd_and_hms(2026, 12, 5, 6, 0, 0).unwrap()),
            typed_name: Some("Home-iPad".into()),
            system: Some("26.2".into()),
        };
        store.set_remote_refresh_sync(true).unwrap();
        store.set_phone_install_sync(true).unwrap();
        store.set_remind_updates_sync(true).unwrap();
        store.set_remind_on_phone_sync(false).unwrap();
        store.set_newer_pairing_files_sync(true).unwrap();
        store.set_remote_link_sync("U1", link.clone()).unwrap();
        store.set_remote_link_sync("unknown", link.clone()).unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(loaded.remote_refresh());
        assert!(loaded.phone_install());
        assert!(loaded.remind_updates());
        assert!(!loaded.remind_on_phone());
        assert!(loaded.newer_pairing_files());
        assert_eq!(loaded.get_refresh_device("U1").unwrap().remote, link);
        assert!(loaded.get_refresh_device("unknown").is_none());
    }

    #[test]
    fn a_blocked_apple_id_is_kept_until_cleared_and_forgotten_with_its_account() {
        let path = scratch("signing_blocked");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        store.save_sync().unwrap();
        let untouched = std::fs::read_to_string(&path).unwrap();
        assert!(
            !untouched.contains("signing_blocked"),
            "written only when there are some"
        );
        assert!(
            !store
                .set_signing_blocked_sync("name@example.com", false)
                .unwrap()
        );

        assert!(
            store
                .set_signing_blocked_sync("name@example.com", true)
                .unwrap()
        );
        assert!(
            !store
                .set_signing_blocked_sync("name@example.com", true)
                .unwrap()
        );
        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        assert!(loaded.signing_blocked("name@example.com"));
        assert!(!loaded.signing_blocked("someone else"));

        let mut cleared = loaded.clone();
        assert!(
            cleared
                .set_signing_blocked_sync("name@example.com", false)
                .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), untouched);

        let mut removed = loaded;
        removed.accounts_remove_sync("name@example.com").unwrap();
        std::fs::remove_file(&path).ok();
        assert!(!removed.signing_blocked("name@example.com"));
    }

    #[test]
    fn an_ended_sign_in_is_kept_until_the_apple_id_signs_in_again() {
        let path = scratch("sign_in_ended");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        let email = "name@example.com".to_string();
        let account = GsaAccount::new(email.clone(), "N".into(), "1".into(), "t".into(), "".into());
        store.accounts_add_sync(account.clone()).unwrap();
        let untouched = std::fs::read_to_string(&path).unwrap();
        let ended =
            |store: &mut AccountStore, on| store.set_sign_in_ended_sync(&email, on).unwrap();

        assert!(!store.set_sign_in_ended_sync("not saved", true).unwrap());
        assert!(ended(&mut store, true) && !ended(&mut store, true));
        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        assert!(loaded.sign_in_ended(&email));
        assert_eq!(loaded.signed_out().collect::<Vec<_>>(), [&email]);

        let mut again = loaded.clone();
        let other = GsaAccount::new(
            "b@example.com".into(),
            "B".into(),
            "2".into(),
            "t".into(),
            "".into(),
        );
        again.accounts_add_sync(other).unwrap();
        again.accounts_add_sync(account).unwrap();
        assert!(!again.sign_in_ended(&email), "a new sign-in clears it");
        let chosen = again.selected_account().map(|a| a.email().as_str());
        assert_eq!(
            chosen,
            Some("b@example.com"),
            "signing in again keeps the one in use"
        );
        let mut removed = loaded;
        removed.accounts_remove_sync(&email).unwrap();
        assert!(!removed.sign_in_ended(&email));
        assert!(
            !untouched.contains("sign_in_ended"),
            "written only when some"
        );
        std::fs::remove_file(&path).ok();
    }

    /// An account signing for `team`.
    fn on_team(email: &str, team: &str) -> GsaAccount {
        GsaAccount::new(
            email.into(),
            "N".into(),
            "1".into(),
            "t".into(),
            team.into(),
        )
    }

    /// An app on `phone`'s list, installed with `account` and signed by `team`.
    fn listed(phone: &mut RefreshDevice, id: &str, account: Option<&str>, team: Option<&str>) {
        phone.apps.push(RefreshApp {
            bundle_id: Some(id.into()),
            account: account.map(Into::into),
            team: team.map(Into::into),
            ..Default::default()
        });
    }

    #[test]
    fn a_new_certificate_marks_every_app_of_its_team() {
        let path = scratch("resign_owed");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        assert!(!store.get_refresh_device("U1").unwrap().apps[0].resign_owed);
        let phone = store.refreshes.get_mut("U1").unwrap();
        listed(phone, "theirs", Some("b@example.com"), Some("TEAMB"));
        listed(phone, "same team", Some("b@example.com"), Some("TEAMA"));
        let mut other = store.get_refresh_device("U1").unwrap().clone();
        other.udid = "U2".into();
        other.account = "someone else".into();
        store.refreshes.insert("U2".into(), other);

        let marked = store.mark_resign_owed_sync("name@example.com", "TEAMA");
        marked.unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        let owed = |udid: &str| {
            let phone = loaded.get_refresh_device(udid).unwrap();
            phone.apps.iter().map(|a| a.resign_owed).collect::<Vec<_>>()
        };
        // An entry with no team goes by its device's Apple ID
        assert_eq!(owed("U1"), [true, false, true]);
        assert_eq!(owed("U2"), [false, false, true]);
    }

    /// An App ID is one team's, so nobody else can renew the app: neither the device's first Apple ID, nor another.
    #[test]
    fn an_app_is_renewed_by_the_apple_id_that_signed_it() {
        let mut store = AccountStore::default();
        for (email, team) in [("a@x", "TEAMA"), ("b@x", "TEAMB"), ("c@x", "TEAMB")] {
            store.accounts_add_sync(on_team(email, team)).unwrap();
        }
        let mut phone = RefreshDevice {
            account: "a@x".into(),
            ..serde_json::from_str::<AccountStore>(OLD_FILE)
                .unwrap()
                .refreshes["U1"]
                .clone()
        };
        phone.apps.clear();
        listed(&mut phone, "its own", Some("b@x"), Some("TEAMB"));
        listed(&mut phone, "older", None, Some("TEAMB"));
        listed(&mut phone, "older still", None, None);
        listed(&mut phone, "the device's", None, Some("TEAMA"));
        listed(&mut phone, "nobody's here", None, Some("GONE"));
        listed(&mut phone, "signed out", Some("d@x"), Some("TEAMB"));
        listed(&mut phone, "gone", Some("d@x"), None);
        let signers = |store: &AccountStore| -> Vec<String> {
            let signer = |app| store.signer_of(&phone, app).to_string();
            phone.apps.iter().map(signer).collect()
        };
        let all = signers(&store);
        assert_eq!(all, ["b@x", "b@x", "a@x", "a@x", "a@x", "b@x", "d@x"]);
        // One that must sign in again leaves its apps to another on the same team
        store.set_sign_in_ended_sync("b@x", true).unwrap();
        store.set_sign_in_ended_sync("a@x", true).unwrap();
        let all = signers(&store);
        assert_eq!(all, ["c@x", "c@x", "a@x", "a@x", "a@x", "c@x", "d@x"]);
    }

    /// A new data folder with one kept app, on the list at `listed`: the folder it's in, and what mends the list and gives
    /// the app's entry as saved.
    fn mending(name: &str, listed: &str) -> (PathBuf, impl Fn() -> RefreshApp) {
        let dir = std::env::temp_dir().join(format!("sidelight-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kept = dir.join("Sidelight/refresh_store/App-1.app");
        std::fs::create_dir_all(&kept).unwrap();
        let profile = sidelight_core::test_profile(&[]);
        std::fs::write(kept.join("embedded.mobileprovision"), profile).unwrap();
        let file = dir.join("Sidelight/accounts.json");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(file.clone());
        store.refreshes.get_mut("U1").unwrap().apps[0].path = dir.join(listed);
        store.save_sync().unwrap();
        let mend = move || {
            AccountStore::change(&file, AccountStore::mend_refreshes_sync).unwrap();
            let store = AccountStore::load_sync(&Some(file.clone())).unwrap();
            store.refreshes["U1"].apps[0].clone()
        };
        (dir, mend)
    }

    #[test]
    fn older_entries_get_the_team_of_their_kept_copy() {
        let (dir, mend) = mending("mend-team", "Sidelight/refresh_store/App-1.app");
        assert_eq!(mend().team.as_deref(), Some("ABCDE12345"));
        // Nothing to mend, nothing written
        let file = dir.join("Sidelight/accounts.json");
        let written = || std::fs::metadata(&file).unwrap().modified().unwrap();
        let before = written();
        mend();
        assert_eq!(written(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Impactor's list has the whole path of each copy, in the folder that became Sidelight's.
    #[test]
    fn apps_kept_by_impactor_are_found_where_they_are_now() {
        let (dir, mend) = mending("mend-path", "PlumeImpactor/refresh_store/App-1.app");
        let mended = mend();
        assert_eq!(mended.path, dir.join("Sidelight/refresh_store/App-1.app"));
        assert!(mended.team.is_some());
        std::fs::remove_dir_all(dir).unwrap();
        // Not there
        let (dir, mend) = mending("mend-gone", "PlumeImpactor/refresh_store/Gone.app");
        assert!(
            mend()
                .path
                .ends_with("PlumeImpactor/refresh_store/Gone.app")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Apple takes an email in any capitals: a second account beside the ended one left its apps waiting.
    #[test]
    fn signing_in_again_leaves_one_account_whatever_the_capitals() {
        let mut store = AccountStore::default();
        store.accounts_add_sync(on_team("Name@x", "FIRST")).unwrap();
        store.accounts_add_sync(on_team("b@x", "TEAMB")).unwrap();
        store.set_sign_in_ended_sync("Name@x", true).unwrap();
        store.accounts_add_sync(on_team("name@X", "FIRST")).unwrap();
        assert_eq!(store.accounts().len(), 2);
        assert!(!store.sign_in_ended("Name@x"));
        assert_eq!(store.get_account("Name@x").unwrap().email(), "Name@x");
        let in_use = store.selected_account().map(|a| a.email().as_str());
        assert_eq!(in_use, Some("b@x"));
    }

    #[test]
    fn changes_made_at_once_are_all_kept() {
        let path = scratch("at_once");
        std::fs::remove_file(&path).ok();
        let add = |n: usize| {
            let email = format!("{n}@example.com");
            let account = GsaAccount::new(email, "N".into(), "1".into(), "t".into(), "".into());
            AccountStore::change(&path, |store| store.accounts_add_sync(account)).unwrap();
        };
        std::thread::scope(|threads| {
            for part in 0..4 {
                threads.spawn(move || (0..5).for_each(|n| add(part * 5 + n)));
            }
        });
        let saved = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(saved.accounts().len(), 20);
    }

    /// A save cut short mustn't cost the accounts: a whole new file takes the old one's place, as private as it was.
    #[cfg(unix)]
    #[test]
    fn a_save_replaces_the_file_whole() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("sidelight-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.json"), dir.join("accounts.json"));
        std::fs::write(&real, "{\"selected_account\":null,\"accounts\":{}}").unwrap();
        let mode =
            |mode| std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o600);
        symlink(&real, &link).unwrap();
        // Held open, so the new file can't be given the same number
        let held = std::fs::File::open(&real).unwrap();
        let store = AccountStore::load_sync(&Some(link.clone())).unwrap();
        store.save_sync().unwrap();
        let after = std::fs::metadata(&real).unwrap();
        assert_ne!(after.ino(), held.metadata().unwrap().ino());
        assert_eq!(after.permissions().mode() & 0o777, 0o600);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        // One that mustn't be written stays as it is, and nothing is left behind
        mode(0o400);
        assert!(store.save_sync().is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Another program part way through a save looked like damage.
    #[test]
    fn settings_caught_halfway_are_waited_for() {
        let name = format!("sidelight-halfway-{}.json", std::process::id());
        let file = std::env::temp_dir().join(name);
        let load = || AccountStore::load_sync(&Some(file.clone()));
        load().unwrap().set_remote_refresh_sync(true).unwrap();
        let whole = std::fs::read_to_string(&file).unwrap();
        let saving = sidelight_core::caught_halfway(&file, &whole);
        assert!(load().unwrap().remote_refresh());
        saving.join().unwrap();
        std::fs::write(&file, &whole[..9]).unwrap();
        assert!(damaged(&load().unwrap_err()));
        std::fs::remove_file(file).unwrap();
    }

    /// Issue 87: an account that can't be saved says so, and either way the result log has a line, codes only.
    #[test]
    fn saving_a_sign_in_is_logged_and_its_failure_told() {
        let dir = std::env::temp_dir().join(format!("sidelight-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.json");
        let account = || {
            let text = |s: &str| s.to_string();
            GsaAccount::new(
                text("name@example.com"),
                text("Test"),
                text("made-up-id"),
                text("made-up-token"),
                String::new(),
            )
        };
        let route = Route {
            server: "https://ani.example.com".into(),
            ..Routes::default().active()
        };
        // A file that doesn't read is left as it is, and so is the route
        std::fs::write(&file, r#"{"selected_account":null,"accounts":[]}"#).unwrap();
        assert!(AccountStore::save_sign_in(&file, account(), &route).is_err());
        assert_ne!(Routes::load(&dir).active(), route);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains(r#""accounts":[]"#)
        );
        std::fs::remove_file(&file).unwrap();
        AccountStore::save_sign_in(&file, account(), &route).unwrap();
        assert_eq!(Routes::load(&dir).active(), route);
        let saved = AccountStore::load_sync(&Some(file)).unwrap();
        assert_eq!(
            saved.selected_account().unwrap().email(),
            "name@example.com"
        );
        // The route can't be kept: the account is saved all the same, and the log says so
        let routes = dir.join("sign-in-routes.json");
        std::fs::remove_file(&routes).unwrap();
        std::fs::create_dir(&routes).unwrap();
        AccountStore::save_sign_in(&dir.join("accounts.json"), account(), &route).unwrap();
        let log = std::fs::read_to_string(dir.join("results.log")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let lines: Vec<&str> = log.lines().collect();
        let line = |n: usize, step: &str, outcome: &str| {
            let step = format!(r#""step":"{step}""#);
            lines[n].contains(&step) && lines[n].contains(&format!(r#""outcome":"{outcome}"#))
        };
        assert!(lines.len() == 5 && line(0, "save account", "not readable"));
        assert!(line(1, "save account", "ok") && line(2, "keep route", "ok"));
        assert!(line(3, "save account", "ok") && line(4, "keep route", "file error"));
        assert!(!log.contains("name@") && !log.contains("made-up"));
    }

    #[test]
    fn short_arrays_read_as_before() {
        let empty: RemoteLink = serde_json::from_str("[]").unwrap();
        assert_eq!(empty, RemoteLink::default());
        let one: RemoteLink = serde_json::from_str(r#"["100.64.0.9"]"#).unwrap();
        assert_eq!(one.address, Some("100.64.0.9".parse().unwrap()));
        let store: AccountStore = serde_json::from_str("[null, {}, {}]").unwrap();
        assert!(store.locale().is_none() && store.remind_on_phone());
    }

    #[test]
    fn older_reader_reads_new_file() {
        // RefreshDevice and AccountStore's refresh list as 2.7.3 declares them.
        #[derive(Deserialize)]
        struct OldApp {
            #[allow(dead_code)]
            path: PathBuf,
            #[serde(default)]
            bundle_id: Option<String>,
            #[allow(dead_code)]
            scheduled_refresh: chrono::DateTime<Utc>,
        }
        #[derive(Deserialize)]
        struct OldDevice {
            udid: String,
            apps: Vec<OldApp>,
            #[allow(dead_code)]
            is_mac: bool,
        }
        #[derive(Deserialize)]
        struct OldStore {
            #[serde(default)]
            refreshes: HashMap<String, OldDevice>,
        }
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.remote_refresh = true;
        let mut device = store.get_refresh_device("U1").unwrap().clone();
        device.remote.address = Some("100.64.0.9".parse().unwrap());
        device.apps[0].resign_owed = true;
        store.refreshes.insert("U1".into(), device);
        let json = serde_json::to_string_pretty(&store).unwrap();

        let old: OldStore = serde_json::from_str(&json).unwrap();
        let old_device = &old.refreshes["U1"];
        assert_eq!(old_device.udid, "U1");
        assert_eq!(old_device.apps.len(), 1);
        assert_eq!(old_device.apps[0].bundle_id.as_deref(), Some("com.x"));
    }
}
