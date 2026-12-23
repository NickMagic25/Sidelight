//! Which phones an app from the page can go to, which one is calling, and how the app is signed for it (design,
//! "5. Installing"): the phone's own Apple ID and the app's installed ID for an update of an app on its list, so it
//! replaces that app and keeps its data; the Apple ID chosen in Settings for anything else.

use std::net::IpAddr;

use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshDevice, RemoteLink};

use crate::remote::{self, setup};

/// The phones the page can send an app to: those `away` gives, less any Apple TV, which can't open the page.
pub fn set_up(store: &AccountStore) -> Vec<RefreshDevice> {
    let mut phones = away(store);
    phones.retain(|d| !d.apple_tv);
    phones
}

/// The devices set up for refresh from anywhere (an app on Auto Refresh and a pairing file), by name.
pub fn away(store: &AccountStore) -> Vec<RefreshDevice> {
    let mut phones: Vec<RefreshDevice> = store
        .refreshes()
        .values()
        .filter(|d| d.through_tailscale() && setup::paired(&d.udid))
        .cloned()
        .collect();
    phones.sort_by(|a, b| a.name.cmp(&b.name).then(a.udid.cmp(&b.udid)));
    phones
}

#[derive(Debug, PartialEq)]
pub enum Match {
    /// The phone whose saved address is the caller's.
    Saved(String),
    /// None has it saved: these are tried in turn, each with its own pairing.
    Unmatched(Vec<String>),
    NoPhones,
}

/// Matches the caller by saved address only: never by the Tailscale name, which two phones of one model share.
pub fn match_caller(caller: IpAddr, phones: &[RefreshDevice]) -> Match {
    if phones.is_empty() {
        Match::NoPhones
    } else if let Some(phone) = phones.iter().find(|p| p.remote.address == Some(caller)) {
        Match::Saved(phone.udid.clone())
    } else {
        Match::Unmatched(phones.iter().map(|p| p.udid.clone()).collect())
    }
}

/// Only a recognised phone is offered anything, or may install.
pub fn may_install(caller: Option<IpAddr>, phones: &[RefreshDevice]) -> bool {
    caller.is_some_and(|c| matches!(match_caller(c, phones), Match::Saved(_)))
}

/// The calling phone: by its saved address, else the first whose pairing `answers` at the caller's address (with
/// where it was reached, to save). `None` when none answers.
pub async fn calling<F, Answer>(
    caller: IpAddr,
    phones: &[RefreshDevice],
    answers: F,
) -> Option<(String, Option<RemoteLink>)>
where
    F: Fn(RefreshDevice) -> Answer,
    Answer: Future<Output = Option<RemoteLink>>,
{
    match match_caller(caller, phones) {
        Match::Saved(udid) => Some((udid, None)),
        Match::NoPhones => None,
        Match::Unmatched(_) => {
            for phone in phones {
                if let Some(link) = answers(phone.clone()).await {
                    return Some((phone.udid.clone(), Some(link)));
                }
            }
            None
        }
    }
}

/// The page's words for a caller Sidelight doesn't recognise, which may be too old to be set up.
pub fn unknown(none_set_up: bool, agent: &str) -> String {
    match none_set_up {
        _ if system_of(agent).is_some_and(|system| remote::old_ios(&system)) => {
            t!("phone_page_too_old", version = remote::OLDEST_IOS)
        }
        true => t!("phone_page_no_phones"),
        false => t!("phone_page_not_recognised"),
    }
    .into()
}

/// The iOS a browser says it runs on ("iPhone OS 16_7_10"). An iPad's Safari says it's a Mac, but its own version is
/// its system's ("Version/16.6").
fn system_of(agent: &str) -> Option<String> {
    let after = |mark| {
        let mut said = agent.split(mark).skip(1);
        said.find(|said| said.starts_with(|c: char| c.is_ascii_digit()))
    };
    let said = after(" OS ").or_else(|| after("Version/"))?;
    let number = said.split(|c: char| !c.is_ascii_digit() && c != '_' && c != '.');
    Some(number.take(1).collect::<String>().replace('_', "."))
}

/// How an app goes to one phone.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct InstallPlan {
    /// The Apple ID it's signed with.
    pub account: String,
    /// The ID it's installed with, when it replaces an app on the phone's list.
    pub custom_identifier: Option<String>,
    /// Auto Refresh's starting position: on for an app on the phone's list.
    pub refresh_start: bool,
    /// It's the phone's only app on the list: switching Auto Refresh off ends the phone's set-up.
    pub last_app: bool,
    /// It's on the list under an Apple ID that can't sign now, so it arrives as a second copy.
    pub second_copy: bool,
}

/// How an app with the bundle ID `original_id` goes to `phone`. Refused with words when no Apple ID is signed in.
pub fn plan(
    original_id: &str,
    phone: &RefreshDevice,
    store: &AccountStore,
) -> Result<InstallPlan, String> {
    let chosen = store
        .selected_account()
        .map(|a| a.email().clone())
        .ok_or_else(|| t!("error_sign_in_first").to_string())?;
    let listed = phone.listed(original_id);
    // The Apple ID that signed the app on the list, if it can sign for the same team now.
    let own = listed.and_then(|app| {
        let own = store.signer_of(phone, app);
        let team = store.get_account(own)?.team_id();
        let same_team = team.is_empty() || app.team.as_ref().is_none_or(|signed| signed == team);
        (same_team && !store.signing_blocked(own)).then_some(own)
    });
    let account = own.map_or(chosen, Into::into);
    // Apple has ended the sign-in it would use: signed in again at the computer first, never a second copy.
    if store.sign_in_ended(&account) {
        return Err(t!("progress_sign_in_ended").to_string());
    }
    let Some(listed) = listed else {
        return Ok(InstallPlan {
            account,
            custom_identifier: None,
            refresh_start: false,
            last_app: false,
            second_copy: false,
        });
    };
    Ok(InstallPlan {
        custom_identifier: own.and(listed.bundle_id.clone()),
        refresh_start: true,
        last_app: phone.on_list(original_id) == Some(true),
        second_copy: own.is_none(),
        account,
    })
}

/// Whether the phone is set to sign with your own certificate (its "Sign with", as at the computer): then no Apple ID
/// plan applies, and Auto Refresh doesn't.
pub fn signs_with_certificate(
    store: &AccountStore,
    certificates: &[sidelight_utils::own_certificate::OwnCertificate],
    phone: &RefreshDevice,
) -> bool {
    let device = sidelight_utils::Device::saved(
        phone.shown_name(),
        &phone.udid,
        phone.is_mac,
        phone.apple_tv,
    );
    let chosen = crate::sign_with::resolve(store, certificates, Some(&device));
    matches!(chosen, crate::sign_with::Chosen::Certificate(_))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sidelight_store::{GsaAccount, RefreshApp};

    fn phone(udid: &str, name: &str, address: Option<&str>, apps: &[&str]) -> RefreshDevice {
        RefreshDevice {
            udid: udid.into(),
            name: name.into(),
            account: "own@example.com".into(),
            apps: apps
                .iter()
                .map(|id| RefreshApp {
                    path: std::path::PathBuf::new(),
                    name: None,
                    bundle_id: Some(format!("{id}.TEAMOWN123")),
                    scheduled_refresh: chrono::Utc::now(),
                    resign_owed: false,
                    ..Default::default()
                })
                .collect(),
            is_mac: false,
            remote: RemoteLink {
                address: address.map(|a| a.parse().unwrap()),
                name: Some("ipad148".into()),
                ..Default::default()
            },
            apple_tv: false,
            tablet: false,
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// One on iOS 16 was told to set itself up at the computer, which it never could.
    #[test]
    fn a_caller_too_old_for_the_page_is_told_so() {
        let safari = |system: &str, version: &str| {
            format!(
                "Mozilla/5.0 ({system}) AppleWebKit/605.1.15 (KHTML, like Gecko) {version} Safari/604.1"
            )
        };
        let mac = "Macintosh; Intel Mac OS X 10_15_7"; // what an iPad's Safari says
        let iphone = |system: &str| format!("iPhone; CPU iPhone OS {system} like Mac OS X");
        for old in [
            safari(&iphone("16_7_10"), "Version/16.6.2 Mobile/15E148"),
            safari(&iphone("17_3_1"), "Mobile/15E148"), // from the Home Screen
            safari(
                "iPad; CPU OS 16_6 like Mac OS X",
                "Version/16.6 Mobile/15E148",
            ),
            safari(mac, "Version/16.6.1"),
        ] {
            for none_set_up in [true, false] {
                let said = unknown(none_set_up, &old);
                assert!(
                    said.contains("too old") && said.contains("17.4"),
                    "{old}: {said}"
                );
            }
        }
        for other in [
            safari(&iphone("17_4"), "Version/17.4 Mobile/15E148"),
            safari(&iphone("18_7"), "Version/26.2 Mobile/15E148"),
            safari(mac, "Version/26.2"),
            safari(mac, ""),
            String::new(),
        ] {
            assert_eq!(unknown(true, &other), t!("phone_page_no_phones"), "{other}");
            assert_eq!(
                unknown(false, &other),
                t!("phone_page_not_recognised"),
                "{other}"
            );
        }
    }

    #[test]
    fn the_caller_is_matched_by_saved_address_never_by_name() {
        let a = phone("A", "iPad", Some("100.64.0.5"), &["x"]);
        let b = phone("B", "iPad", None, &["x"]); // the same model and node name, ipad148-1
        let phones = [a, b];
        assert_eq!(
            match_caller(ip("100.64.0.5"), &phones),
            Match::Saved("A".into())
        );
        assert_eq!(
            match_caller(ip("100.64.0.9"), &phones),
            Match::Unmatched(vec!["A".into(), "B".into()])
        );
        assert_eq!(match_caller(ip("100.64.0.5"), &[]), Match::NoPhones);
    }

    #[test]
    fn an_unsaved_caller_is_confirmed_by_whichever_pairing_answers() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let phones = [
                phone("A", "iPad", None, &["x"]),
                phone("B", "iPad", None, &["x"]),
            ];
            let caller = ip("100.64.0.9");
            let tried = std::sync::Mutex::new(Vec::new());
            // Only B's pairing opens a tunnel at the caller's address.
            let answers = |p: RefreshDevice| {
                tried.lock().unwrap().push(p.udid.clone());
                std::future::ready((p.udid == "B").then(|| RemoteLink {
                    address: Some(caller),
                    ..Default::default()
                }))
            };
            let (udid, link) = calling(caller, &phones, answers).await.unwrap();
            assert_eq!(udid, "B");
            assert_eq!(link.unwrap().address, Some(caller));
            assert_eq!(*tried.lock().unwrap(), ["A", "B"]);
            let none = |_| std::future::ready(None);
            assert_eq!(calling(caller, &phones, none).await, None);
            let saved = [phone("A", "iPad", Some("100.64.0.9"), &["x"])];
            let never = |_| -> std::future::Ready<Option<RemoteLink>> { panic!("no need to try") };
            assert_eq!(
                calling(caller, &saved, never).await,
                Some(("A".into(), None))
            );
        });
    }

    pub(crate) fn store(
        accounts: &[&str],
        selected: Option<&str>,
        blocked: &[&str],
    ) -> (AccountStore, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("phones-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = AccountStore::load_sync(&Some(dir.join("accounts.json"))).unwrap();
        for email in accounts {
            let account = GsaAccount::new(
                (*email).into(),
                "Test".into(),
                "000000-00-00000000-0000-4000-8000-000000000001".into(),
                "made-up-xcode-token".into(),
                String::new(),
            );
            store.accounts_add_sync(account).unwrap();
        }
        if let Some(email) = selected {
            store.account_select_sync(email).unwrap();
        }
        for email in blocked {
            store.set_signing_blocked_sync(email, true).unwrap();
        }
        (store, dir)
    }

    /// Only a phone Sidelight recognises (its address saved) is offered anything, or may install.
    #[test]
    fn only_a_recognised_phone_may_install() {
        let phones = [
            phone("A", "iPad", Some("100.64.0.9"), &["x"]),
            phone("B", "iPad", None, &["x"]),
        ];
        assert!(may_install(Some(ip("100.64.0.9")), &phones));
        assert!(!may_install(Some(ip("100.64.0.7")), &phones));
        assert!(!may_install(None, &phones));
    }

    #[test]
    fn an_update_replaces_the_app_with_the_phones_own_apple_id() {
        let p = phone("A", "iPad", None, &["com.game.one", "com.game.two"]);
        let (s, dir) = store(
            &["own@example.com", "chosen@example.com"],
            Some("chosen@example.com"),
            &[],
        );
        assert_eq!(
            plan("com.game.one", &p, &s).unwrap(),
            InstallPlan {
                account: "own@example.com".into(),
                custom_identifier: Some("com.game.one.TEAMOWN123".into()),
                refresh_start: true,
                last_app: false,
                second_copy: false,
            }
        );
        // A new app: the chosen Apple ID, Sidelight's own ID, Auto Refresh off.
        assert_eq!(
            plan("com.new.app", &p, &s).unwrap(),
            InstallPlan {
                account: "chosen@example.com".into(),
                custom_identifier: None,
                refresh_start: false,
                last_app: false,
                second_copy: false,
            }
        );
        let only = phone("A", "iPad", None, &["com.game.one"]);
        assert!(plan("com.game.one", &only, &s).unwrap().last_app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A phone's apps may be from several Apple IDs, and an Apple ID may have several teams.
    #[test]
    fn an_update_goes_by_who_signed_the_app_not_the_phones_first_apple_id() {
        let mut p = phone("A", "iPad", None, &["com.game.one"]);
        let chosen = "chosen@example.com";
        let (mut s, dir) = store(
            &["own@example.com", chosen, "third@example.com"],
            Some(chosen),
            &[],
        );
        p.apps[0].account = Some("third@example.com".into());
        p.apps[0].team = Some("TEAMOWN123".into());
        let update = plan("com.game.one", &p, &s).unwrap();
        assert_eq!(update.account, "third@example.com");
        assert_eq!(update.custom_identifier, p.apps[0].bundle_id);
        // Another team chosen for it since: that one can't sign the app on the phone
        s.update_account_team_sync("third@example.com", "TEAMTWO123".into())
            .unwrap();
        let update = plan("com.game.one", &p, &s).unwrap();
        assert!(update.second_copy && update.custom_identifier.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_phone_whose_apple_id_cant_sign_gets_a_second_copy_warning() {
        let p = phone("A", "iPad", None, &["com.game.one"]);
        for (accounts, blocked) in [
            (&["chosen@example.com"][..], &[][..]), // its Apple ID signed out here
            (
                &["own@example.com", "chosen@example.com"][..],
                &["own@example.com"][..],
            ), // blocked by Apple
        ] {
            let (s, dir) = store(accounts, Some("chosen@example.com"), blocked);
            let plan = plan("com.game.one", &p, &s).unwrap();
            assert_eq!(plan.account, "chosen@example.com");
            assert_eq!(plan.custom_identifier, None);
            assert!(plan.second_copy && plan.refresh_start);
            std::fs::remove_dir_all(dir).unwrap();
        }
        let (s, dir) = store(&[], None, &[]);
        assert!(plan("com.game.one", &p, &s).is_err()); // signed out altogether
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An Apple ID whose sign-in Apple ended is signed in again first, never swapped for a second copy.
    #[test]
    fn an_ended_sign_in_waits_for_signing_in_again() {
        let p = phone("A", "iPad", None, &["com.game.one"]);
        let accounts = ["own@example.com", "chosen@example.com"];
        for (ended, app, refused) in [
            ("own@example.com", "com.game.one", true),
            ("own@example.com", "com.new.app", false), // not its Apple ID's app
            ("chosen@example.com", "com.new.app", true),
            ("chosen@example.com", "com.game.one", false), // signed with its own Apple ID
        ] {
            let (mut s, dir) = store(&accounts, Some("chosen@example.com"), &[]);
            s.set_sign_in_ended_sync(ended, true).unwrap();
            assert_eq!(plan(app, &p, &s).is_err(), refused, "{ended} {app}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
