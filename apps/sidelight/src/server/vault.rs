//! Where the link is kept: its token in the Mac's keychain, and what isn't secret in a small file in the data folder.
//! Elsewhere the token has a file of its own, only its owner's to read, as the Apple sign-ins have.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sidelight_core::replace_file;
use zeroize::Zeroizing;

use super::{Mode, Origin, Record, safe_id};
use crate::enrollment::{Private, valid_token};

/// Saving a link and forgetting one never cross.
static CHANGING: Mutex<()> = Mutex::new(());

/// One link at a time.
const RECORD: &str = "server-link.json";

#[derive(Clone)]
pub struct Vault {
    folder: PathBuf,
    secrets: Secrets,
}

#[derive(Clone)]
enum Secrets {
    #[cfg(target_os = "macos")]
    Keychain,
    #[cfg(any(test, not(target_os = "macos")))]
    File,
    /// Keeps nothing: a preview must never reach the keychain.
    None,
    /// A place that refuses, as a locked keychain does.
    #[cfg(test)]
    Refusing,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    origin: String,
    id: String,
    name: String,
    mode: Mode,
    expires_at: DateTime<Utc>,
}

impl Vault {
    /// The app's own.
    pub fn of_app() -> Self {
        Self {
            folder: crate::defaults::get_data_path(),
            #[cfg(target_os = "macos")]
            secrets: Secrets::Keychain,
            #[cfg(not(target_os = "macos"))]
            secrets: Secrets::File,
        }
    }

    /// No record and no secrets, for previews.
    pub fn nowhere() -> Self {
        Self {
            folder: PathBuf::new(),
            secrets: Secrets::None,
        }
    }

    #[cfg(test)]
    pub(crate) fn fake(folder: &Path, refuses: bool) -> Self {
        Self {
            folder: folder.into(),
            secrets: match refuses {
                true => Secrets::Refusing,
                false => Secrets::File,
            },
        }
    }

    /// What's saved about the link, without opening the keychain. A damaged file counts as none.
    pub fn record(&self) -> Option<Record> {
        if matches!(self.secrets, Secrets::None) {
            return None;
        }
        let text = std::fs::read(self.folder.join(RECORD)).ok()?;
        let saved: Saved = serde_json::from_slice(&text).ok()?;
        if !safe_id(&saved.id) {
            return None;
        }
        Some(Record {
            origin: Origin::parse(&saved.origin)?,
            id: saved.id,
            name: super::plain(&saved.name, 60),
            mode: saved.mode,
            expires: saved.expires_at,
        })
    }

    /// The token of the link at `origin`: `None` if there is none, an error if this computer won't give it now.
    pub fn token(&self, origin: &Origin) -> io::Result<Option<Private>> {
        Ok(self.secrets.read(&self.folder, origin)?.filter(valid_token))
    }

    #[cfg(test)]
    pub fn save(&self, record: &Record, token: &Private) -> io::Result<()> {
        self.save_if(record, token, || true).map(|_| ())
    }

    /// Saves the link if it's still `wanted`, which is asked with every other change kept out. The token goes first, so a
    /// record never names a link without one.
    pub fn save_if(
        &self,
        record: &Record,
        token: &Private,
        wanted: impl FnOnce() -> bool,
    ) -> io::Result<bool> {
        let _held = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        if !wanted() {
            return Ok(false);
        }
        let before = self.record();
        self.secrets.save(&self.folder, &record.origin, token)?;
        let saved = Saved {
            origin: record.origin.text(),
            id: record.id.clone(),
            name: record.name.clone(),
            mode: record.mode,
            expires_at: record.expires,
        };
        let text = serde_json::to_vec_pretty(&saved)?;
        if let Err(error) = replace_file(&self.folder.join(RECORD), &text) {
            let _ = self.secrets.forget(&self.folder, &record.origin);
            return Err(error);
        }
        // Only one server at a time.
        if let Some(before) = before.filter(|before| before.origin != record.origin) {
            let _ = self.secrets.forget(&self.folder, &before.origin);
        }
        Ok(true)
    }

    /// Forgets this link here, and leaves one made since alone. The token goes first: if it can't, the record still says
    /// there is one.
    pub fn forget(&self, link: &Record) -> io::Result<()> {
        let _held = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        if self.record().is_some_and(|saved| !saved.is(link)) {
            return Ok(());
        }
        self.secrets.forget(&self.folder, &link.origin)?;
        gone(std::fs::remove_file(self.folder.join(RECORD)))
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

impl Secrets {
    fn read(&self, folder: &Path, origin: &Origin) -> io::Result<Option<Private>> {
        match self {
            Secrets::None => Ok(None),
            #[cfg(target_os = "macos")]
            Secrets::Keychain => {
                let _ = folder;
                keychain::read(&origin.text())
            }
            #[cfg(any(test, not(target_os = "macos")))]
            Secrets::File => file::read(folder, &origin.text()),
            #[cfg(test)]
            Secrets::Refusing => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    fn save(&self, folder: &Path, origin: &Origin, token: &Private) -> io::Result<()> {
        match self {
            Secrets::None => Ok(()),
            #[cfg(target_os = "macos")]
            Secrets::Keychain => {
                let _ = folder;
                keychain::save(&origin.text(), token)
            }
            #[cfg(any(test, not(target_os = "macos")))]
            Secrets::File => file::save(folder, &origin.text(), token),
            #[cfg(test)]
            Secrets::Refusing => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    fn forget(&self, folder: &Path, origin: &Origin) -> io::Result<()> {
        match self {
            Secrets::None => Ok(()),
            #[cfg(target_os = "macos")]
            Secrets::Keychain => {
                let _ = folder;
                keychain::forget(&origin.text())
            }
            #[cfg(any(test, not(target_os = "macos")))]
            Secrets::File => {
                let _ = origin;
                file::forget(folder)
            }
            #[cfg(test)]
            Secrets::Refusing => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }
}

/// The app's own item in the login keychain, named by the server's address.
#[cfg(target_os = "macos")]
mod keychain {
    use super::*;
    use security_framework::base::Error;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    fn service() -> String {
        format!("{} server link", crate::defaults::APP_ID)
    }

    fn told(error: Error) -> io::Error {
        io::Error::other(format!("keychain error {}", error.code()))
    }

    pub(super) fn read(account: &str) -> io::Result<Option<Private>> {
        match get_generic_password(&service(), account) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                Ok(std::str::from_utf8(&bytes)
                    .ok()
                    .map(|text| text.to_owned().into()))
            }
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(told(error)),
        }
    }

    pub(super) fn save(account: &str, token: &Private) -> io::Result<()> {
        set_generic_password(&service(), account, token.0.as_bytes()).map_err(told)
    }

    pub(super) fn forget(account: &str) -> io::Result<()> {
        match delete_generic_password(&service(), account) {
            Err(error) if error.code() != NOT_FOUND => Err(told(error)),
            _ => Ok(()),
        }
    }
}

/// `server-link.token`: the address it's for, then the token.
#[cfg(any(test, not(target_os = "macos")))]
mod file {
    use super::*;

    const TOKEN: &str = "server-link.token";

    pub(super) fn read(folder: &Path, origin: &str) -> io::Result<Option<Private>> {
        let text = match std::fs::read(folder.join(TOKEN)) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // Never another server's token.
        Ok(std::str::from_utf8(&text)
            .ok()
            .and_then(|text| text.split_once('\n'))
            .filter(|(kept, _)| *kept == origin)
            .map(|(_, token)| token.to_owned().into()))
    }

    pub(super) fn save(folder: &Path, origin: &str, token: &Private) -> io::Result<()> {
        let text = Zeroizing::new(format!("{origin}\n{}", token.0.as_str()));
        replace_file(&folder.join(TOKEN), text.as_bytes())
    }

    pub(super) fn forget(folder: &Path) -> io::Result<()> {
        gone(std::fs::remove_file(folder.join(TOKEN)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(origin: &str) -> Record {
        Record {
            origin: Origin::parse(origin).unwrap(),
            id: "ab".repeat(32),
            name: "Desk".into(),
            mode: Mode::Oidc,
            expires: Utc::now(),
        }
    }

    fn token(digit: &str) -> Private {
        digit.repeat(64).into()
    }

    /// The file a person may copy or send along holds no token, and another server's token is never handed over.
    #[test]
    fn one_link_is_kept_and_its_token_stays_out_of_the_record() {
        let folder = tempfolder("kept");
        let vault = Vault::fake(&folder, false);
        assert!(vault.record().is_none());
        let first = record("https://one.example");
        vault.save(&first, &token("a")).unwrap();
        assert_eq!(vault.record(), Some(first.clone()));
        assert!(
            !std::fs::read_to_string(folder.join(RECORD))
                .unwrap()
                .contains(token("a").0.as_str())
        );
        let other = Origin::parse("https://two.example").unwrap();
        assert!(vault.token(&other).unwrap().is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(folder.join("server-link.token"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // An earlier link to the same server ended: this one stays.
        let mut earlier = first.clone();
        earlier.id = "cd".repeat(32);
        vault.forget(&earlier).unwrap();
        assert_eq!(vault.record(), Some(first.clone()));
        assert!(vault.token(&first.origin).unwrap().is_some());

        vault.forget(&first).unwrap();
        assert!(vault.record().is_none() && vault.token(&first.origin).unwrap().is_none());
        vault.forget(&first).unwrap(); // already gone is fine
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_computer_that_wont_keep_the_token_keeps_no_record_of_a_link() {
        let folder = tempfolder("refused");
        let vault = Vault::fake(&folder, true);
        assert!(
            vault
                .save(&record("https://one.example"), &token("a"))
                .is_err()
        );
        assert!(vault.record().is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn tempfolder(name: &str) -> PathBuf {
        super::super::stand_in::folder(name)
    }
}
