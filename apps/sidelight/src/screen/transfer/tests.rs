//! What the box offers and says, and that it fits. Nothing here asks a server.
use iced::advanced::renderer::Headless;
use iced::advanced::{layout::Limits, widget::Tree};
use iced::{Element, Size};
use serde_json::{Value, json};
use sidelight_store::{AppUpdates, AppVersion, FollowedApp, Signer};

use super::*;
use crate::appearance::{self, Look};
use crate::server::{Mode, Origin, stand_in};

fn subject(name: &str, edit: impl FnOnce(&mut FollowedApp)) -> Subject {
    let data = stand_in::folder(name);
    let mut app = FollowedApp {
        id: "a".into(),
        udid: "U1".into(),
        device_name: "My iPhone".into(),
        name: "Tiny".into(),
        page: "someone/tiny".into(),
        original_id: "com.example.tiny".into(),
        installed_id: "com.example.tiny.ABCDE12345".into(),
        team: "ABCDE12345".into(),
        signer: Signer::AppleId("someone@example.com".into()),
        options: json!({}),
        installed: AppVersion {
            short: "1.2".into(),
            build: "7".into(),
        },
        ..Default::default()
    };
    edit(&mut app);
    AppUpdates::change(&data.join("app_updates.json"), |l| l.apps = vec![app]).unwrap();
    let read = Subject::read(&data, "U1", "com.example.tiny.ABCDE12345").unwrap();
    std::fs::remove_dir_all(data).unwrap();
    read
}

fn found(subject: Subject) -> Box<Found> {
    let origin = Origin::parse("https://sidelight.example.net").unwrap();
    let device = |id: &str, name: &str, platform: &str| json!({"id": id, "name": name, "ready": true, "platform": platform});
    let devices = json!([
        device("tv", "My iPhone", "tvos"),
        device("one", "Other", "ios"),
        device("two", "My iPhone", "ios")
    ]);
    let apps = json!([{"id": "app1", "name": "Tiny", "bundleId": "com.example.tiny",
        "version": "1.2", "build": "7", "uploadedAt": chrono::Utc::now(), "addons": []}]);
    let read = |value: Value| serde_json::from_value(value).unwrap();
    Box::new(Found {
        subject,
        linked: stand_in::linked(origin, Mode::Token),
        admin: true,
        capabilities: Capabilities {
            install: true,
            take_over: true,
            upload_limit_bytes: 1_000_000,
            ..Default::default()
        },
        devices: read(devices),
        apps: serde_json::from_value(apps).unwrap(),
        work: Work::default(),
    })
}

fn no(found: Box<Found>) -> String {
    match offer(found) {
        Ok(_) => panic!("offered"),
        Err(said) => said,
    }
}

#[test]
fn the_box_offers_only_what_can_be_done() {
    rust_i18n::set_locale("en");
    let plain = || found(subject("offer", |_| {}));
    let choice = offer(plain()).ok().unwrap();
    // The device of the same name and kind, for a person to confirm.
    assert_eq!(choice.device.as_deref(), Some("two"));
    assert!(matches!(choice.original, Some(Original::Library(_))));
    assert!(choice.plan().is_some());

    let mut old = plain();
    old.capabilities.take_over = false;
    assert_eq!(no(old), t!("transfer_old_server"));
    let mut none = plain();
    none.devices.truncate(1); // an Apple TV
    assert_eq!(no(none), t!("transfer_no_device", device = "My iPhone"));

    // Not in the library: an admin's comes from its page, and a user has to ask.
    let mut absent = plain();
    absent.apps.clear();
    let choice = offer(absent.clone()).ok().unwrap();
    assert!(matches!(choice.original, Some(Original::Place)));
    absent.admin = false;
    assert_eq!(no(absent), t!("transfer_ask_admin"));
    // With no page to ask, it has to be picked first.
    let mut picked = found(subject("offer-pick", |app| app.page.clear()));
    picked.apps.clear();
    let choice = offer(picked).ok().unwrap();
    assert!(choice.original.is_none() && choice.why.is_some() && choice.plan().is_none());

    // Two devices of another name: neither is guessed.
    let mut others = plain();
    others.devices[2].name = "Another".into();
    let choice = offer(others).ok().unwrap();
    assert!(choice.device.is_none() && choice.plan().is_none());
    // One the server already looks after it on, and one that isn't ready.
    let mut managed = plain();
    managed.work.installations = serde_json::from_value(json!([{"appId": "app0",
        "deviceId": "two", "bundleId": "com.example.tiny"}]))
    .unwrap();
    let choice = offer(managed).ok().unwrap();
    assert!(choice.plan().is_none());
    assert_eq!(choice.trouble().unwrap(), t!("server_code_already_managed"));
    let mut asleep = plain();
    asleep.devices[2].ready = false;
    assert!(offer(asleep).ok().unwrap().plan().is_none());
}

#[test]
fn signing_files_need_an_admin_with_management_unlocked() {
    rust_i18n::set_locale("en");
    let icon = stand_in::folder("offer-icon").join("icon.png");
    std::fs::write(&icon, "").unwrap();
    let options = json!({"custom_icon": icon});
    let mut found = found(subject("offer-files", |app| app.options = options));
    let what = t!("transfer_file_icon");
    assert_eq!(no(found.clone()), t!("transfer_files_unlock", what = what));
    let mut user = found.clone();
    user.admin = false;
    assert_eq!(no(user), t!("transfer_files_admin", what = what));
    found.linked.unlock(stand_in::management(30));
    assert!(offer(found).ok().unwrap().plan().is_some());
}

/// Each refusal says what happened and what to do, in words of its own, and that the app is still looked after here.
#[test]
fn every_refusal_has_words_of_its_own() {
    rust_i18n::set_locale("en");
    let mut said = std::collections::HashSet::new();
    for code in [
        "takeover_device",
        "takeover_team",
        "takeover_identifier",
        "takeover_missing",
        "device_unavailable",
        "busy",
        "app_conflict",
        "team_unavailable",
        "asset_missing",
    ] {
        let (words, warns) =
            outcome(&End::Failed(Some(code.into())), "Tiny", "iPhone", true).unwrap();
        assert!(warns && !words.contains("server_code"), "{words}");
        assert!(
            words.ends_with(&*t!("transfer_stays", app = "Tiny")),
            "{words}"
        );
        assert!(said.insert(words), "{code}: another's words");
    }
    let team = outcome(
        &End::Failed(Some("takeover_team".into())),
        "Tiny",
        "x",
        true,
    );
    let team = team.unwrap().0;
    assert!(
        team.contains("another Apple team") && team.contains("sign in"),
        "{team}"
    );
    let words = outcome(&End::AlreadyThere, "Tiny", "iPhone", true)
        .unwrap()
        .0;
    assert!(said.insert(words));
    // Nothing says it's done, or that nothing happened, where that isn't known.
    let ended = |sent| {
        let origin = Origin::parse("https://sidelight.example.net").unwrap();
        let record = Box::new(stand_in::linked(origin, Mode::Token).record);
        End::LinkEnded { record, sent }
    };
    for end in [
        End::Uncertain(None),
        End::Unconfirmed,
        End::NotRefreshed(Idle::Off),
        End::NotRefreshed(Idle::Paused(None)),
        End::NotRefreshed(Idle::Paused(Some("target_changed".into()))),
        End::NotRefreshed(Idle::Replaced),
        End::NoLink { told: false },
        ended(true),
    ] {
        let (words, warns) = outcome(&end, "Tiny", "iPhone", true).unwrap();
        assert!(
            warns && words.contains("Nothing was turned off here"),
            "{words}"
        );
        assert!(!words.contains(&*t!("transfer_stays", app = "Tiny")));
    }
    // Before the order, it certainly is looked after here.
    let words = outcome(&ended(false), "Tiny", "iPhone", true).unwrap().0;
    assert!(words.ends_with(&*t!("transfer_stays", app = "Tiny")));
    let both = outcome(&End::BothHave, "Tiny", "iPhone", true).unwrap();
    assert!(both.1 && both.0.contains("Let only one of them"));
    assert!(outcome(&End::NoLink { told: true }, "Tiny", "iPhone", true).is_none());
    let ended = End::Refused(Error::Ended(crate::server::Access::Management));
    let words = outcome(&ended, "Tiny", "iPhone", true).unwrap().0;
    assert!(words.starts_with("Management is locked"), "{words}");
}

fn running(step: Step) -> Transfer {
    let mut transfer = Transfer::new(None);
    transfer.runs.push(Run {
        no: 1,
        id: "one".into(),
        udid: "U1".into(),
        installed_id: "com.example.tiny.ABCDE12345".into(),
        name: "Tiny".into(),
        device: "My iPhone".into(),
        step,
        cancel: Some(oneshot::channel().0),
        link: None,
        files_left: false,
        choice: offer(found(subject("running", |app| app.page.clear())))
            .ok()
            .map(Box::new),
    });
    transfer.shown = Some(Shown::Running(1));
    transfer
}

#[test]
fn a_run_can_be_stopped_until_the_order_and_ends_in_its_box() {
    rust_i18n::set_locale("en");
    let mut transfer = running(Step::Checking);
    assert_eq!(transfer.moving("U1").len(), 1);
    let _ = transfer.update(Message::Stepped(1, Step::Ordering));
    assert!(transfer.runs[0].cancel.is_none());
    let (_, after) = transfer.update(Message::Ended(1, End::Done(Settled::default())));
    assert!(matches!(after, After::Settled(..)) && transfer.moving("U1").is_empty());
    assert!(matches!(
        &transfer.shown,
        Some(Shown::Said { warns: false, .. })
    ));

    // The wrong file: the box asks again, with why.
    let mut transfer = running(Step::Checking);
    let wrong = End::NeedsFile(Some(Unfit::OtherVersion("1.3".into())));
    let _ = transfer.update(Message::Ended(1, wrong));
    let Some(Shown::Choosing(_, choice)) = &transfer.shown else {
        panic!("no choice")
    };
    assert!(choice.original.is_none() && choice.why.as_ref().unwrap().contains("1.3"));

    let mut transfer = running(Step::Working);
    let origin = Origin::parse("https://sidelight.example.net").unwrap();
    let record = Box::new(stand_in::linked(origin, Mode::Token).record);
    let ended = End::LinkEnded {
        record: record.clone(),
        sent: true,
    };
    assert_eq!(transfer.under_way().as_deref(), Some("Tiny"));
    let (_, after) = transfer.update(Message::Ended(1, ended));
    assert!(matches!(after, After::LinkEnded(of) if of == record));
}

/// Every box has its buttons in the smallest window.
#[test]
fn the_boxes_fit_the_smallest_window() {
    rust_i18n::set_locale("en");
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        appearance::INTER,
        16.0.into(),
        Some("tiny-skia"),
    ))
    .unwrap();
    let least = appearance::LEAST;
    let room = Limits::new(Size::ZERO, Size::new(least.width, 10_000.0));
    let mut fullest = found(subject("fits", |app| app.page.clear()));
    fullest.apps.clear();
    fullest.devices[2].ready = false;
    let shown = |shown| {
        let mut transfer = Transfer::new(None);
        transfer.shown = Some(shown);
        transfer
    };
    let words = outcome(
        &End::Failed(Some("takeover_team".into())),
        "Tiny",
        "iPhone",
        true,
    );
    let words = words.unwrap().0;
    for transfer in [
        shown(Shown::Choosing(1, Box::new(offer(fullest).ok().unwrap()))),
        shown(Shown::Asking(1, "Tiny".into())),
        shown(Shown::Said { words, warns: true }),
        running(Step::Quiet),
        running(Step::Unsaved("the settings file is damaged".into())),
        running(Step::Downloading(0.5)),
    ] {
        for look in [Look::DARK, Look::LIGHT] {
            let mut dialog: Element<'_, Message> = transfer.view(look).expect("a box");
            let mut tree = Tree::new(&dialog);
            let node = dialog.as_widget_mut().layout(&mut tree, &renderer, &room);
            let tall = node.children()[0].bounds().height;
            assert!(tall > 80.0 && tall < least.height, "{tall}");
        }
    }
}

/// The record of a transfer that worked goes only after its kept copy has.
#[test]
fn the_record_goes_last() {
    let data = stand_in::folder("record-last");
    transfer::tests::hold(&data, "U1", "com.example.tiny.ABCDE12345");
    let mut transfer = running(Step::Working);
    transfer.data = Some(data.clone());
    transfer.runs[0].id = transfer::pending(&data)[0].id.clone();
    let (_, after) = transfer.update(Message::Ended(1, End::Done(Settled::default())));
    let After::Settled(Tidy { then, .. }) = after else {
        panic!("not settled")
    };
    assert_eq!(transfer::pending(&data).len(), 1);
    // It isn't taken up again meanwhile.
    let vault = Vault::nowhere();
    let _ = transfer.resume(Link {
        linked: None,
        vault,
    });
    assert!(transfer.runs.is_empty());
    // Not all of it could be removed. The next run tries again, and says nothing of it.
    let app = RefreshApp {
        path: "tiny".into(),
        name: Some("Tiny".into()),
        bundle_id: None,
        scheduled_refresh: chrono::Utc::now(),
        resign_owed: false,
        original_bundle_id: None,
    };
    then(vec![app]);
    let mut next = Transfer::new(Some(data.clone()));
    let _ = next.resume(Link {
        linked: None,
        vault: Vault::nowhere(),
    });
    assert!(next.runs.is_empty());
    let [left] = &mut next.untidy()[..] else {
        panic!("forgotten")
    };
    assert_eq!(left.gone.kept.len(), 1);
    std::mem::replace(&mut left.then, Box::new(|_| {}))(Vec::new());
    assert!(transfer::pending(&data).is_empty());
    std::fs::remove_dir_all(data).unwrap();
}

/// A signing file that may still be on the server is mentioned however it ends, also after a Cancel.
#[test]
fn a_file_left_on_the_server_is_mentioned() {
    rust_i18n::set_locale("en");
    for end in [End::Cancelled, End::Refused(Error::Unknown)] {
        let mut transfer = running(Step::Files);
        let _ = transfer.update(Message::Stepped(1, Step::FilesLeft));
        assert!(matches!(transfer.runs[0].step, Step::Files));
        let _ = transfer.update(Message::Ended(1, end));
        let Some(Shown::Said { words, warns: true }) = &transfer.shown else {
            panic!("nothing said")
        };
        assert!(words.ends_with(&*t!("transfer_files_left", app = "Tiny")));
    }
}

/// Unlinking stops what goes through that link, and nothing else.
#[test]
fn unlinking_stops_the_runs_of_that_link() {
    rust_i18n::set_locale("en");
    let origin = Origin::parse("https://sidelight.example.net").unwrap();
    let link = stand_in::linked(origin, Mode::Token).record;
    let mut other = link.clone();
    other.id = "22".repeat(32);
    let mut transfer = running(Step::Working);
    let (stop, mut stopped) = oneshot::channel();
    transfer.runs[0].link = Some((link.clone(), stop));
    transfer.unlinked(&other);
    assert_eq!(stopped.try_recv(), Ok(None));
    transfer.unlinked(&link);
    assert_eq!(stopped.try_recv(), Ok(Some(())));

    // Nor does a box that has the old link start one with it.
    let choice = offer(found(subject("unlinked", |_| {}))).ok().unwrap();
    transfer.shown = Some(Shown::Choosing(2, Box::new(choice)));
    transfer.unlinked(&other);
    assert!(matches!(transfer.shown, Some(Shown::Choosing(..))));
    transfer.unlinked(&link);
    assert!(matches!(transfer.shown, Some(Shown::Said { .. })));
}
