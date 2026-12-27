//! The server's saved Apple sign-ins: the file `sidelight-cli account` keeps, in the server's own folder.
#![allow(clippy::result_large_err)] // the shared crates' own error type
use sidelight_core::developer::DeveloperSession;
use sidelight_core::{AnisetteConfiguration, Error};
use sidelight_store::{AccountStore, GsaAccount};
use std::path::{Path, PathBuf};

/// Sidelight's folder under `$XDG_CONFIG_HOME`, which must be named in full: the server guesses no other.
pub fn folder(get: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = PathBuf::from(get("XDG_CONFIG_HOME")?);
    base.is_absolute().then(|| base.join("Sidelight"))
}

pub fn file(folder: &Path) -> PathBuf {
    folder.join("accounts.json")
}

pub fn anisette(folder: &Path) -> AnisetteConfiguration {
    AnisetteConfiguration::default().set_configuration_path(folder.into())
}

/// The account to sign for `team` with: one saved with that team, whichever is selected, so apps of several accounts
/// can all be refreshed. Without one, the selected account, which may have the team too.
pub fn for_team<'a>(store: &'a AccountStore, team: &str) -> Option<&'a GsaAccount> {
    let selected = store.selected_account();
    let chosen = |account: &GsaAccount| selected.is_some_and(|s| s.email() == account.email());
    let of_team = store.accounts().values().filter(|a| a.team_id() == team);
    let best = of_team.min_by_key(|a| (store.sign_in_ended(a.email()), !chosen(a), a.email()));
    best.or(selected)
}

/// Apple's developer services through the sign-in saved for `email`, read now with its route. Whether Apple has ended it
/// is noted for the account list.
pub async fn session(folder: &Path, email: &str) -> Result<DeveloperSession, Error> {
    let store = AccountStore::load_sync(&Some(file(folder)))?;
    let (account, route) = store.sign_in(email)?.ok_or(Error::Parse)?;
    let (adsid, token) = (account.adsid().clone(), account.xcode_gs_token().clone());
    let session = DeveloperSession::new(adsid, token, anisette(folder), route.clone()).await;
    let ended = matches!(&session, Err(e) if sidelight_core::sign_in_ended(&e.to_string()));
    if ended || session.is_ok() {
        let _ = AccountStore::note_sign_in(&file(folder), account, ended);
    }
    session
}

#[cfg(test)]
pub mod tests {
    use super::super::scratch;
    use super::*;

    pub fn saved(email: &str, team: &str) -> GsaAccount {
        let text = |s: &str| s.to_owned();
        GsaAccount::new(
            email.into(),
            text("Name"),
            text("made-up-id"),
            text("made-up-token"),
            team.into(),
        )
    }

    #[test]
    fn only_a_folder_named_in_full_is_used() {
        let of = |value: &'static str| folder(move |_| Some(value.into()));
        assert_eq!(of("/state/config"), Some("/state/config/Sidelight".into()));
        assert_eq!((of(""), of("config"), folder(|_| None)), (None, None, None));
    }

    #[tokio::test]
    async fn an_account_isnt_used_when_its_route_cant_be_read() {
        let dir = scratch().unwrap();
        let mut store = AccountStore::empty_at(&file(dir.path()));
        store.accounts_add_sync(saved("a@example.com", "")).unwrap();
        std::fs::create_dir(dir.path().join("sign-in-routes.json")).unwrap();
        let said = async |email| session(dir.path(), email).await.err().unwrap();
        assert!(matches!(said("a@example.com").await, Error::Io(_)));
        assert!(matches!(said("b@example.com").await, Error::Parse));
    }

    #[test]
    fn a_team_is_signed_for_by_its_own_account() {
        let dir = scratch().unwrap();
        let mut store = AccountStore::empty_at(&file(dir.path()));
        assert!(for_team(&store, "TEAM000001").is_none());
        for (email, team) in [
            ("a@example.com", "TEAM000001"),
            ("b@example.com", "TEAM000002"),
            ("c@example.com", "TEAM000002"),
        ] {
            store.accounts_add_sync(saved(email, team)).unwrap();
        }
        store.account_select_sync("a@example.com").unwrap();
        let email = |store: &AccountStore, team| for_team(store, team).unwrap().email().clone();
        assert_eq!(email(&store, "TEAM000001"), "a@example.com");
        assert_eq!(email(&store, "TEAM000002"), "b@example.com");
        assert_eq!(email(&store, "TEAM000003"), "a@example.com");
        store.set_sign_in_ended_sync("b@example.com", true).unwrap();
        assert_eq!(email(&store, "TEAM000002"), "c@example.com");
        store.set_sign_in_ended_sync("c@example.com", true).unwrap();
        store.account_select_sync("c@example.com").unwrap();
        assert_eq!(email(&store, "TEAM000002"), "c@example.com");
    }
}
