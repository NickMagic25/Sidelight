//! One Apple sign-in as it goes from the desktop app to the owner's server: the account, and the machine identity it was
//! made with. Apple ends a sign-in used with another identity, so neither goes without the other.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sidelight_core::auth::tidied;
use sidelight_core::routes::{self, Identity, Route};

use crate::{AccountStore, GsaAccount};

const TEXT: usize = 320;
const TOKEN: usize = 4096;
const IDENTITY: usize = 8 * 1024;

/// Never a password: Sidelight doesn't keep it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignInCopy {
    pub email: String,
    first_name: String,
    adsid: String,
    token: String,
    /// The team apps are signed for there, empty for none.
    pub team_id: String,
    server: String,
    client_info: String,
    user_agent: String,
    /// The machine identity, as `routes::whole_identity` writes it.
    anisette: String,
}

// It gives the use of the Apple ID, so none of it goes in a log.
impl fmt::Debug for SignInCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignInCopy([private])")
    }
}

/// Why this computer has no copy to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotCopied {
    /// Not signed in any more, or only half of it is there: signing in again puts that right.
    SignInAgain,
    /// Made through a server or Mac that isn't built in, which the other side wouldn't take.
    Unsupported,
    /// Its files can't be read just now.
    Unread,
}

/// Why a copy can't be put in a folder.
#[derive(Debug)]
pub enum NotPlaced {
    /// Another account there uses a different identity for the same route: this one would end its sign-in.
    IdentityInUse,
    Io(std::io::Error),
}

impl From<std::io::Error> for NotPlaced {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl SignInCopy {
    /// The sign-in saved for `email` in the data folder `dir`, which is only read.
    pub fn of(dir: &Path, email: &str) -> Result<Self, NotCopied> {
        let (account, route) = saved(dir, email)?;
        if !route.built_in() {
            return Err(NotCopied::Unsupported);
        }
        let identity = routes::read_identity(dir, &route).map_err(|_| NotCopied::Unread)?;
        let identity = identity.ok_or(NotCopied::SignInAgain)?;
        // Signed in again meanwhile: the account and the identity could be of two different sign-ins.
        let (again, same_route) = saved(dir, email)?;
        if again.xcode_gs_token() != account.xcode_gs_token() || same_route != route {
            return Err(NotCopied::Unread);
        }
        Ok(Self {
            email: account.email().clone(),
            first_name: account.first_name().clone(),
            adsid: account.adsid().clone(),
            token: account.xcode_gs_token().clone(),
            team_id: account.team_id().clone(),
            server: route.server,
            client_info: route.identity.client_info,
            user_agent: route.identity.user_agent,
            anisette: identity,
        })
    }

    /// Whether every field is one a saved sign-in could have. It came from another computer.
    pub fn valid(&self) -> bool {
        let plain = |text: &str, limit: usize| {
            !text.is_empty() && text.len() <= limit && text.bytes().all(|b| b.is_ascii_graphic())
        };
        let name = &self.first_name;
        !self.email.is_empty()
            && self.email.len() <= TEXT
            && tidied(&self.email) == self.email
            && !self.email.chars().any(char::is_control)
            && name.len() <= TEXT
            && !name.chars().any(char::is_control)
            && plain(&self.adsid, TEXT)
            && plain(&self.token, TOKEN)
            && (self.team_id.is_empty() || plain(&self.team_id, 32))
            && self.anisette.len() <= IDENTITY
            && self.identity().is_some()
    }

    /// The machine identity as this version writes it: the other computer's may write it otherwise.
    fn identity(&self) -> Option<String> {
        routes::whole_identity(self.anisette.as_bytes())
    }

    /// Whether this version knows the server and the Mac it was made through. No other address is ever contacted.
    pub fn supported(&self) -> bool {
        self.route().built_in()
    }

    pub fn route(&self) -> Route {
        Route {
            server: self.server.clone(),
            identity: Identity {
                client_info: self.client_info.clone(),
                user_agent: self.user_agent.clone(),
            },
        }
    }

    /// The account to save, signing for `team`.
    pub fn account(&self, team: String) -> GsaAccount {
        GsaAccount::new(
            self.email.clone(),
            self.first_name.clone(),
            self.adsid.clone(),
            self.token.clone(),
            team,
        )
    }

    /// Whether putting it beside `store`'s accounts, whose folder is `dir`, leaves the others' sign-ins working.
    pub fn fits(&self, dir: &Path, store: &AccountStore) -> Result<(), NotPlaced> {
        let route = self.route();
        let identity = self.identity();
        let others = store.accounts().keys();
        for email in others.filter(|email| !email.eq_ignore_ascii_case(&self.email)) {
            let theirs = store.route(email).ok_or(NotPlaced::IdentityInUse)?;
            if routes::share_identity(theirs, &route)
                && routes::read_identity(dir, theirs)?.is_some_and(|kept| Some(kept) != identity)
            {
                return Err(NotPlaced::IdentityInUse);
            }
        }
        Ok(())
    }

    /// Saves it in `dir` for `team`. A new account becomes the one in use, as after any sign-in. The identity goes first: on its own it's no use to anyone,
    /// while an account saved without it would be ended by Apple.
    pub fn place(&self, dir: &Path, team: String) -> Result<(), sidelight_core::Error> {
        let route = self.route();
        let identity = self.identity().ok_or(sidelight_core::Error::Parse)?;
        routes::place_identity(dir, &route, &identity)?;
        AccountStore::save_sign_in(&dir.join("accounts.json"), self.account(team), &route)
    }
}

fn saved(dir: &Path, email: &str) -> Result<(GsaAccount, Route), NotCopied> {
    let store = AccountStore::load_sync(&Some(dir.join("accounts.json")));
    let store = store.map_err(|_| NotCopied::Unread)?;
    if store.sign_in_ended(email) {
        return Err(NotCopied::SignInAgain);
    }
    let found = store.sign_in(email).map_err(|_| NotCopied::Unread)?;
    let (account, route) = found.ok_or(NotCopied::SignInAgain)?;
    Ok((account.clone(), route.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const A: &str = "a@example.com";
    const B: &str = "b@example.com";

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let id = format!("sidelight_sign_in_copy_{}_{name}", std::process::id());
            let dir = std::env::temp_dir().join(id);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn store(&self) -> AccountStore {
            AccountStore::load_sync(&Some(self.0.join("accounts.json"))).unwrap()
        }

        /// Every file's place and content.
        fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
            fn walk(dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    match path.is_dir() {
                        true => walk(&path, found),
                        false => found.push((path.clone(), std::fs::read(&path).unwrap())),
                    }
                }
            }
            let mut found = Vec::new();
            walk(&self.0, &mut found);
            found.sort();
            found
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A made-up machine identity, different for each `mark`.
    fn identity(mark: char) -> String {
        let key = mark.to_string().repeat(16);
        let data = |text: &str| plist_data(text.as_bytes());
        let text = format!(
            "<plist version=\"1.0\"><dict><key>keychain_identifier</key>{}<key>adi_pb</key>{}</dict></plist>",
            data(&key),
            data("made up"),
        );
        routes::whole_identity(text.as_bytes()).unwrap()
    }

    fn plist_data(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for three in bytes.chunks(3) {
            let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
            let bits = at(0) << 16 | at(1) << 8 | at(2);
            for i in 0..4 {
                let digit = DIGITS[(bits >> (18 - 6 * i) & 63) as usize];
                out.push(if i > three.len() { '=' } else { digit.into() });
            }
        }
        format!("<data>{out}</data>")
    }

    fn route(server: &str) -> Route {
        let known = routes::Routes::default();
        Route {
            server: server.into(),
            identity: known.identities[0].clone(),
        }
    }

    const SHARED: &str = "https://ani.stikstore.app";

    fn account(email: &str) -> GsaAccount {
        let text = String::from;
        GsaAccount::new(
            email.into(),
            text("Name"),
            text("id"),
            text("token"),
            text("TEAM000001"),
        )
    }

    /// A folder signed in with `email` through `server`.
    fn signed_in(name: &str, email: &str, server: &str, mark: char) -> Folder {
        let folder = Folder::new(name);
        let route = route(server);
        routes::place_identity(&folder.0, &route, &identity(mark)).unwrap();
        AccountStore::save_sign_in(&folder.0.join("accounts.json"), account(email), &route)
            .unwrap();
        folder
    }

    #[test]
    fn a_sign_in_arrives_whole_and_the_first_computer_is_only_read() {
        for server in [SHARED, "https://mac-ani.jkcoxson.com"] {
            let from = signed_in("from", A, server, 'a');
            let before = from.files();
            let copy = SignInCopy::of(&from.0, A).unwrap();
            assert_eq!(from.files(), before);
            assert!(copy.valid() && copy.supported());

            let sent = serde_json::to_string(&copy).unwrap();
            let got: SignInCopy = serde_json::from_str(&sent).unwrap();
            let to = Folder::new("to");
            got.fits(&to.0, &AccountStore::default()).unwrap();
            got.place(&to.0, "TEAM000002".into()).unwrap();

            let store = to.store();
            let (account, used) = store.sign_in(A).unwrap().unwrap();
            assert_eq!(
                (account.adsid().as_str(), account.xcode_gs_token().as_str()),
                ("id", "token")
            );
            assert_eq!(account.team_id(), "TEAM000002");
            assert_eq!(*used, route(server));
            assert_eq!(store.selected_account().unwrap().email(), A);
            let kept = routes::read_identity(&to.0, used).unwrap();
            assert_eq!(kept, Some(identity('a')));
            // And it can be given on, the same but for its team.
            let mut again = SignInCopy::of(&to.0, A).unwrap();
            again.team_id = copy.team_id.clone();
            assert!(again == copy);
        }
    }

    #[test]
    fn nothing_half_there_is_copied() {
        let from = signed_in("half", A, SHARED, 'a');
        assert_eq!(SignInCopy::of(&from.0, B), Err(NotCopied::SignInAgain));
        from.store().set_sign_in_ended_sync(A, true).unwrap();
        assert_eq!(SignInCopy::of(&from.0, A), Err(NotCopied::SignInAgain));
        from.store().set_sign_in_ended_sync(A, false).unwrap();
        assert!(SignInCopy::of(&from.0, A).is_ok());
        std::fs::remove_dir_all(from.0.join("anisette")).unwrap();
        assert_eq!(SignInCopy::of(&from.0, A), Err(NotCopied::SignInAgain));
        std::fs::write(from.0.join("accounts.json"), "torn").unwrap();
        assert_eq!(SignInCopy::of(&from.0, A), Err(NotCopied::Unread));
        let elsewhere = signed_in("elsewhere", A, "https://ani.example.com", 'a');
        assert_eq!(SignInCopy::of(&elsewhere.0, A), Err(NotCopied::Unsupported));
    }

    #[test]
    fn another_accounts_identity_is_never_replaced() {
        let copy = SignInCopy::of(&signed_in("mine", A, SHARED, 'a').0, A).unwrap();
        let fits = |folder: &Folder| copy.fits(&folder.0, &folder.store());
        let other = signed_in("other", B, SHARED, 'b');
        assert!(matches!(fits(&other), Err(NotPlaced::IdentityInUse)));
        // The same identity, another route's, or one only this account used.
        assert!(fits(&signed_in("same", B, SHARED, 'a')).is_ok());
        assert!(fits(&signed_in("apart", B, "https://ani.sidestore.zip", 'b')).is_ok());
        assert!(fits(&signed_in("own", "A@Example.com", SHARED, 'b')).is_ok());

        // Beside another account, which keeps its own route and identity.
        let beside = signed_in("beside", B, "https://ani.sidestore.zip", 'b');
        copy.place(&beside.0, String::new()).unwrap();
        let store = beside.store();
        assert_eq!(store.selected_account().unwrap().email(), A);
        assert_eq!(*store.route(B).unwrap(), route("https://ani.sidestore.zip"));
        let theirs = routes::read_identity(&beside.0, store.route(B).unwrap()).unwrap();
        assert_eq!(theirs, Some(identity('b')));
    }

    #[test]
    fn a_copy_from_elsewhere_is_checked_and_stays_out_of_logs() {
        let good = SignInCopy::of(&signed_in("checked", A, SHARED, 'a').0, A).unwrap();
        let wrong = |change: fn(&mut SignInCopy)| {
            let mut copy = good.clone();
            change(&mut copy);
            copy
        };
        for bad in [
            wrong(|c| c.email = String::new()),
            wrong(|c| c.email = " a@example.com".into()),
            wrong(|c| c.email = "a@example.com\u{200b}".into()),
            wrong(|c| c.email = "a".repeat(TEXT + 1)),
            wrong(|c| c.first_name = "a\nb".into()),
            wrong(|c| c.adsid = String::new()),
            wrong(|c| c.token = "two\r\nlines".into()),
            wrong(|c| c.token = "é".into()),
            wrong(|c| c.team_id = "a b".into()),
            wrong(|c| c.anisette = "torn".into()),
            wrong(|c| c.anisette = c.anisette.replace("<key>adi_pb</key>", "<key>other</key>")),
        ] {
            assert!(!bad.valid());
        }
        assert!(wrong(|c| c.anisette = c.anisette.replace('\t', "")).valid());
        for other in [
            wrong(|c| c.server = "https://127.0.0.1".into()),
            wrong(|c| c.server = "https://ani.stikstore.app/../x".into()),
            wrong(|c| c.server = "http://ani.stikstore.app".into()),
            wrong(|c| c.client_info = "<Mac> <../..>".into()),
        ] {
            assert!(other.valid() && !other.supported());
        }
        let more = serde_json::to_string(&good)
            .unwrap()
            .replacen('{', "{\"more\":1,", 1);
        assert!(serde_json::from_str::<SignInCopy>(&more).is_err());
        assert_eq!(format!("{good:?}"), "SignInCopy([private])");
    }
}
