//! `accounts.json` as a whole. Every change is written straight back to the file it came from. The async calls are
//! for code on a tokio runtime, the `_sync` ones for everywhere else.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sidelight_core::Error;
use sidelight_core::auth::Account;

use crate::{GsaAccount, RefreshDevice, RemoteLink};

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
            remind_on_phone: switched_on(),
            newer_pairing_files: false,
            check_updates: switched_on(),
            show_icon: switched_on(),
            signing_blocked: BTreeSet::new(),
            sign_in_ended: BTreeSet::new(),
            sign_with: BTreeMap::new(),
            window: None,
            path: None,
        }
    }
}

impl AccountStore {
    /// Reads the file at `path`. One not written yet gives an empty store that saves there; no path at all, an
    /// empty store that never saves.
    pub async fn load(path: &Option<PathBuf>) -> Result<Self, Error> {
        let text = match path {
            Some(file) if file.exists() => Some(tokio::fs::read_to_string(file).await?),
            _ => None,
        };
        Self::read(path, text)
    }

    /// `load` for code off the tokio runtime.
    pub fn load_sync(path: &Option<PathBuf>) -> Result<Self, Error> {
        let text = match path {
            Some(file) if file.exists() => Some(std::fs::read_to_string(file)?),
            _ => None,
        };
        Self::read(path, text)
    }

    fn read(path: &Option<PathBuf>, text: Option<String>) -> Result<Self, Error> {
        let mut store = match text {
            Some(text) => serde_json::from_str(&text)?,
            None => Self::default(),
        };
        store.path = path.clone();
        Ok(store)
    }

    /// Writes the file (pretty JSON, no line break at the end), making its folder first if need be.
    async fn save(&self) -> Result<(), Error> {
        if let Some(file) = &self.path {
            if let Some(folder) = file.parent() {
                tokio::fs::create_dir_all(folder).await?;
            }
            tokio::fs::write(file, serde_json::to_string_pretty(self)?).await?;
        }
        Ok(())
    }

    /// `save` for code off the tokio runtime.
    pub fn save_sync(&self) -> Result<(), Error> {
        if let Some(file) = &self.path {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(file, serde_json::to_string_pretty(self)?)?;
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

    /// Makes a fresh sign-in a saved account (`account_from_session`) and puts it in use.
    pub async fn accounts_add_from_session(
        &mut self,
        email: String,
        account: Account,
    ) -> Result<(), Error> {
        let account = crate::account_from_session(email, account).await?;
        self.put_in_use(account);
        self.save().await
    }

    /// A new Apple ID becomes the one in use; one signed in again leaves the choice as it was.
    fn put_in_use(&mut self, account: GsaAccount) {
        self.sign_in_ended.remove(&account.email);
        if !self.accounts.contains_key(&account.email) || self.selected_account.is_none() {
            self.selected_account = Some(account.email.clone());
        }
        self.accounts.insert(account.email.clone(), account);
    }

    /// Forgets an account; if it was in use, none is.
    pub async fn accounts_remove(&mut self, email: &str) -> Result<(), Error> {
        self.forget(email);
        self.save().await
    }

    /// `accounts_remove` for code off the tokio runtime.
    pub fn accounts_remove_sync(&mut self, email: &str) -> Result<(), Error> {
        self.forget(email);
        self.save_sync()
    }

    fn forget(&mut self, email: &str) {
        self.accounts.remove(email);
        self.signing_blocked.remove(email);
        self.sign_in_ended.remove(email);
        if self.selected_account.as_deref() == Some(email) {
            self.selected_account = None;
        }
    }

    /// Puts a saved account in use; one not saved is refused (`Error::Parse`) and nothing is written.
    pub async fn account_select(&mut self, email: &str) -> Result<(), Error> {
        self.choose(email)?;
        self.save().await
    }

    /// `account_select` for code off the tokio runtime.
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

    /// After a new certificate: every app of the account must be signed and installed again.
    pub fn mark_resign_owed_sync(&mut self, account: &str) -> Result<(), Error> {
        for device in self.refreshes.values_mut().filter(|d| d.account == account) {
            for app in &mut device.apps {
                app.resign_owed = true;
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
        };
        store.set_remote_refresh_sync(true).unwrap();
        store.set_phone_install_sync(true).unwrap();
        store.set_remind_on_phone_sync(false).unwrap();
        store.set_newer_pairing_files_sync(true).unwrap();
        store.set_remote_link_sync("U1", link.clone()).unwrap();
        store.set_remote_link_sync("unknown", link.clone()).unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(loaded.remote_refresh());
        assert!(loaded.phone_install());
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

    #[test]
    fn a_new_certificate_marks_every_app_of_its_account() {
        let path = scratch("resign_owed");
        let mut store: AccountStore = serde_json::from_str(OLD_FILE).unwrap();
        store.path = Some(path.clone());
        assert!(!store.get_refresh_device("U1").unwrap().apps[0].resign_owed);
        let mut other = store.get_refresh_device("U1").unwrap().clone();
        other.udid = "U2".into();
        other.account = "someone else".into();
        store.refreshes.insert("U2".into(), other);

        store.mark_resign_owed_sync("name@example.com").unwrap();

        let loaded = AccountStore::load_sync(&Some(path.clone())).unwrap();
        std::fs::remove_file(&path).ok();
        assert!(loaded.get_refresh_device("U1").unwrap().apps[0].resign_owed);
        assert!(!loaded.get_refresh_device("U2").unwrap().apps[0].resign_owed);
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
