//! Saved accounts (`accounts.json`), fake data in today's format (`fixtures/`): read and written back the same.
//! Accounts and devices are kept in hash maps, whose order changes from run to run, so a file with one of each comes
//! back byte for byte and a file with several comes back with the same contents. `SIDELIGHT_RECORD_ACCOUNTS=1` writes
//! only missing files: users already have these.

use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use sidelight_store::{AccountStore, GsaAccount, RefreshApp, RefreshDevice, RemoteLink};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("accounts");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    path
}

fn recording(name: &str) -> bool {
    std::env::var("SIDELIGHT_RECORD_ACCOUNTS").as_deref() == Ok("1") && !fixture(name).exists()
}

fn account(email: &str, team: &str) -> GsaAccount {
    GsaAccount::new(
        email.into(),
        "Test".into(),
        "000000-00-00000000-0000-4000-8000-000000000001".into(),
        "made-up-xcode-token".into(),
        team.into(),
    )
}

fn app(name: &str, day: u32, owed: bool) -> RefreshApp {
    RefreshApp {
        path: format!("/home/test/.config/Sidelight/refresh_store/{name}.app").into(),
        name: Some(name.into()),
        bundle_id: Some(format!("com.example.{}", name.to_lowercase())),
        scheduled_refresh: Utc.with_ymd_and_hms(2026, 12, day, 9, 0, 0).unwrap(),
        resign_owed: owed,
        ..Default::default()
    }
}

/// Builds the one-account file through the store's own calls, as the app does.
fn build_one(path: &Path) -> AccountStore {
    let mut store = AccountStore::load_sync(&Some(path.into())).unwrap();
    store
        .accounts_add_sync(account("name@example.com", ""))
        .unwrap();
    store
        .update_account_team_sync("name@example.com", "ABCDE12345".into())
        .unwrap();
    store
        .add_or_update_refresh_device_sync(RefreshDevice {
            udid: "00008000-0000000000000001".into(),
            name: "Test iPhone".into(),
            account: "name@example.com".into(),
            apps: vec![app("Game", 15, false), app("Reader", 16, true)],
            is_mac: false,
            remote: RemoteLink::default(),
            apple_tv: false,
            tablet: false,
        })
        .unwrap();
    store
        .set_remote_link_sync(
            "00008000-0000000000000001",
            RemoteLink {
                address: Some("100.64.0.9".parse().unwrap()),
                name: Some("test-iphone".into()),
                port: Some(49170),
                last_reached: Some(Utc.with_ymd_and_hms(2026, 12, 10, 6, 0, 0).unwrap()),
                typed_name: Some("Test-iPhone".into()),
                system: None,
            },
        )
        .unwrap();
    store.set_locale_sync(Some("de".into())).unwrap();
    store.set_remote_refresh_sync(true).unwrap();
    store.set_remind_on_phone_sync(false).unwrap();
    store.set_newer_pairing_files_sync(true).unwrap();
    store
}

/// The store's calls write exactly the recorded file.
#[test]
fn writes_one_account_as_recorded() {
    let path = scratch("one.json");
    build_one(&path);
    let written = std::fs::read(&path).unwrap();
    if recording("accounts-one.json") {
        std::fs::write(fixture("accounts-one.json"), &written).unwrap();
    }
    assert_eq!(
        String::from_utf8(written).unwrap(),
        std::fs::read_to_string(fixture("accounts-one.json")).unwrap()
    );
}

/// The recorded file reads into every value it holds and is written back byte for byte.
#[test]
fn reads_and_writes_back_one_account() {
    let path = scratch("one-back.json");
    std::fs::copy(fixture("accounts-one.json"), &path).unwrap();
    let store = AccountStore::load_sync(&Some(path.clone())).unwrap();

    let a = store.selected_account().expect("selected");
    assert_eq!(
        (&**a.email(), &**a.first_name(), &**a.team_id()),
        ("name@example.com", "Test", "ABCDE12345")
    );
    assert_eq!(
        (&**a.adsid(), &**a.xcode_gs_token()),
        (
            "000000-00-00000000-0000-4000-8000-000000000001",
            "made-up-xcode-token"
        )
    );
    assert_eq!(store.accounts().len(), 1);
    assert_eq!(store.locale(), Some("de"));
    assert!(store.remote_refresh() && !store.remind_on_phone() && store.newer_pairing_files());
    let d = store
        .get_refresh_device("00008000-0000000000000001")
        .expect("device");
    assert_eq!(
        (d.shown_name(), &*d.account, d.is_mac),
        ("Test iPhone", "name@example.com", false)
    );
    assert_eq!(d.remote.address, Some("100.64.0.9".parse().unwrap()));
    assert_eq!(
        (
            d.remote.name.as_deref(),
            d.remote.port,
            d.remote.typed_name.as_deref()
        ),
        (Some("test-iphone"), Some(49170), Some("Test-iPhone"))
    );
    assert_eq!(
        d.remote.last_reached,
        Some(Utc.with_ymd_and_hms(2026, 12, 10, 6, 0, 0).unwrap())
    );
    let apps: Vec<_> = d
        .apps
        .iter()
        .map(|a| {
            (
                a.name.as_deref(),
                a.bundle_id.as_deref(),
                a.scheduled_refresh.to_rfc3339(),
                a.resign_owed,
            )
        })
        .collect();
    assert_eq!(
        apps,
        [
            (
                Some("Game"),
                Some("com.example.game"),
                "2026-12-15T09:00:00+00:00".into(),
                false
            ),
            (
                Some("Reader"),
                Some("com.example.reader"),
                "2026-12-16T09:00:00+00:00".into(),
                true
            )
        ]
    );
    assert_eq!(
        d.apps[0].path,
        PathBuf::from("/home/test/.config/Sidelight/refresh_store/Game.app")
    );

    store.save_sync().unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(fixture("accounts-one.json")).unwrap()
    );
}

/// Two accounts, devices and a Mac: the same contents after a read and a write.
#[test]
fn reads_and_writes_back_several() {
    let path = scratch("many.json");
    if recording("accounts-many.json") {
        let mut store = build_one(&path);
        let other = "name@example.com".replace("name@", "name.two@");
        store
            .accounts_add_sync(account(&other, "KLMNO24680"))
            .unwrap();
        store.account_select_sync("name@example.com").unwrap();
        for (udid, name, account, is_mac) in [
            (
                "00008000-0000000000000002",
                "Test iPad",
                other.as_str(),
                false,
            ),
            (
                "00008000-0000000000000003",
                "My Mac",
                "name@example.com",
                true,
            ),
        ] {
            store
                .add_or_update_refresh_device_sync(RefreshDevice {
                    udid: udid.into(),
                    name: name.into(),
                    account: account.into(),
                    apps: vec![app("Tool", 20, false)],
                    is_mac,
                    apple_tv: false,
                    tablet: false,
                    remote: RemoteLink::default(),
                })
                .unwrap();
        }
        std::fs::copy(&path, fixture("accounts-many.json")).unwrap();
    }
    std::fs::copy(fixture("accounts-many.json"), &path).unwrap();
    let store = AccountStore::load_sync(&Some(path.clone())).unwrap();
    assert_eq!(store.accounts().len(), 2);
    assert_eq!(
        store.selected_account().map(|a| &**a.team_id()),
        Some("ABCDE12345")
    );
    assert_eq!(store.refreshes().len(), 3);
    assert!(
        store
            .get_refresh_device("00008000-0000000000000003")
            .unwrap()
            .is_mac
    );
    store.save_sync().unwrap();
    let read = |p: &Path| {
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    assert_eq!(read(&path), read(&fixture("accounts-many.json")));
}

/// A file as Impactor 2.7.3 wrote it (no Sidelight settings) reads with their defaults and is written in today's form.
#[test]
fn reads_an_impactor_file() {
    let path = scratch("impactor.json");
    std::fs::copy(fixture("accounts-impactor.json"), &path).unwrap();
    let store = AccountStore::load_sync(&Some(path.clone())).unwrap();
    assert_eq!(
        store.selected_account().map(|a| &**a.email()),
        Some("name@example.com")
    );
    assert!(!store.remote_refresh() && store.remind_on_phone() && !store.newer_pairing_files());
    let d = store
        .get_refresh_device("00008000-0000000000000001")
        .unwrap();
    assert_eq!(d.remote, RemoteLink::default());
    assert!(!d.apps[0].resign_owed);
    store.save_sync().unwrap();
    let written = std::fs::read(&path).unwrap();
    if recording("accounts-impactor-saved.json") {
        std::fs::write(fixture("accounts-impactor-saved.json"), &written).unwrap();
    }
    assert_eq!(
        String::from_utf8(written).unwrap(),
        std::fs::read_to_string(fixture("accounts-impactor-saved.json")).unwrap()
    );
}

/// No file yet: the defaults, and nothing written until something changes.
#[test]
fn no_file_yet() {
    let path = scratch("none.json");
    let store = AccountStore::load_sync(&Some(path.clone())).unwrap();
    assert!(
        store.accounts().is_empty()
            && store.selected_account().is_none()
            && store.locale().is_none()
    );
    assert!(!path.exists());
    store.save_sync().unwrap();
    if recording("accounts-empty.json") {
        std::fs::copy(&path, fixture("accounts-empty.json")).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        std::fs::read_to_string(fixture("accounts-empty.json")).unwrap()
    );
}
