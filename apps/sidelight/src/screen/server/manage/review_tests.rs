//! What must hold when an answer comes late, a choice changes under way, or the person stops being an admin.
use std::time::Duration;

use futures::FutureExt;
use serde_json::json;

use super::super::{Message as Page, Tab};
use super::tests::{note, open, page, press, say, unlocked};
use super::*;
use crate::server::api::{Action, Order};
use crate::server::manage::{Asset, Found, Kind, NewAsset};
use crate::server::stand_in::{self, Reply, serve};

/// An answer as it really arrives: with the ID of the wait it belongs to.
fn answer(page: &mut Server, id: u64, act: impl Into<Page>) {
    press(page, Message::Answered(id, Box::new(act.into())));
}

fn end_sessions(page: &mut Server) -> u64 {
    press(page, Message::Ask(Sure::EndSessions("p2".into())));
    press(page, Page::Yes);
    page.manage.people.waits().expect("sent")
}

#[test]
fn a_late_answer_leaves_a_new_unlock_alone() {
    let mut page = page(true);
    open(&mut page, Area::People);
    let ended = || Err(Error::Ended(Access::Management));
    let sent = end_sessions(&mut page);
    page.lock_here();
    page.preview_unlock();
    answer(&mut page, sent, people::Act::Changed(sent, false, ended()));
    assert!(page.unlocked());
    assert_eq!(note(&page), t!("manage_ran_out_before"));

    // The one sent since does count.
    let sent = end_sessions(&mut page);
    answer(&mut page, sent, people::Act::Changed(sent, false, ended()));
    assert!(!page.unlocked());
    assert_eq!(note(&page), t!("manage_ran_out"));

    // An unlock without a lock before it, as when the hour was over: the same.
    page.preview_unlock();
    let sent = end_sessions(&mut page);
    let _ = page.management_began();
    answer(&mut page, sent, people::Act::Changed(sent, false, ended()));
    assert!(page.unlocked());
}

#[test]
fn a_late_answer_to_an_order_leaves_a_new_unlock_alone() {
    for again in [true, false] {
        let mut page = page(true);
        page.fleet.as_mut().unwrap().work.operations.clear();
        let order = Order::new(Action::Refresh, "phone", "a1");
        let _ = page.send(order);
        assert!(page.starting.is_some());
        if again {
            page.lock_here();
            page.preview_unlock();
        }
        let turn = page.turn;
        press(
            &mut page,
            Page::Ordered(turn, Err(Error::Ended(Access::Management))),
        );
        assert_eq!(page.unlocked(), again);
    }
}

/// Locking ends every token of the link on the server, so a new one is asked for only once that's over.
#[tokio::test]
async fn an_unlock_waits_for_the_lock_before_it() {
    let (origin, serving) = serve(vec![Reply::Nothing]).await;
    let mut page = page(true);
    page.fake = false;
    page.shown = false;
    page.linked = Some(unlocked(origin));
    let _ = page.lock();
    let over = tokio::time::timeout(Duration::from_secs(20), page.locked_there());
    over.await.expect("the lock is over");
    assert_eq!(serving.await.unwrap()[0].line, "DELETE /api/v1/auth/manage");

    let (origin, serving) = serve(vec![stand_in::refusal(403, "forbidden")]).await;
    page.linked = Some(unlocked(origin));
    let (over, locking) = oneshot::channel::<()>();
    page.manage.locking = Some(locking.shared());
    page.dialog = Some(Dialog::Unlock(stand_in::token('c'), None));
    let _ = page.unlock();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!serving.is_finished(), "it asked before the lock was over");
    drop(over);
    let asked = tokio::time::timeout(Duration::from_secs(20), serving).await;
    let asked = asked.expect("it asks once the lock is over").unwrap();
    assert_eq!(asked[0].line, "POST /api/v1/auth/manage/owner");
}

#[test]
fn a_preview_keeps_the_choice_it_was_asked_with() {
    use sources::Act;
    let found =
        || -> Found { serde_json::from_value(json!({"kind": "github", "choices": []})).unwrap() };
    let link = "https://github.com/example/game";
    let changes = [Act::Prereleases(true), Act::Address(format!("{link}s"))];
    for change in changes {
        let mut page = page(true);
        open(&mut page, Area::Sources);
        press(&mut page, Act::Address(link.into()));
        press(&mut page, Act::Preview);
        let id = page.manage.sources.previewed().0.unwrap();
        press(&mut page, change);
        answer(&mut page, id, Act::Previewed(id, Ok(found())));
        assert_eq!(page.manage.sources.previewed(), (None, None));

        press(&mut page, Act::Address(link.into()));
        press(&mut page, Act::Prereleases(true));
        press(&mut page, Act::Preview);
        let id = page.manage.sources.previewed().0.unwrap();
        answer(&mut page, id, Act::Previewed(id, Ok(found())));
        assert_eq!(page.manage.sources.previewed().1, Some((link, true)));
    }
}

/// Someone else may add a file at the same moment.
#[test]
fn a_file_whose_answer_was_lost_is_known_by_its_name() {
    let asset = |id: &str, kind: &str, name: &str| -> Asset {
        serde_json::from_value(json!({"id": id, "kind": kind, "name": name})).unwrap()
    };
    let sent = |kind, file: &str| NewAsset {
        kind,
        file: file.into(),
        password: Default::default(),
        profiles: Vec::new(),
    };
    let before = ["old".to_owned()];
    let found = |sent: &NewAsset, list| files::ours(sent, &before, list).map(|asset| asset.id);
    let tweak = sent(Kind::Tweak, "/tmp/Mine.deb");
    let old = || asset("old", "tweak", "Mine.deb");
    let theirs = || asset("theirs", "tweak", "Theirs.deb");
    let mine = || asset("mine", "tweak", "Mine.deb");
    assert_eq!(found(&tweak, vec![old(), theirs()]), None);
    assert_eq!(
        found(&tweak, vec![old(), theirs(), mine()]).as_deref(),
        Some("mine")
    );
    // Two of that name, or a certificate, which the server names itself: nobody knows.
    let twin = asset("twin", "tweak", "Mine.deb");
    assert_eq!(found(&tweak, vec![mine(), twin]), None);
    let certificate = sent(Kind::Certificate, "/tmp/Mine.p12");
    let new = asset("new", "certificate", "Mine.p12");
    assert_eq!(found(&certificate, vec![new]), None);
}

/// The same from the sending on: the list is asked for, and only the file that was sent counts.
#[tokio::test]
async fn a_lost_answer_to_a_file_is_not_settled_by_someone_elses() {
    let folder = stand_in::folder("lost-file");
    let file = folder.join("Mine.deb");
    std::fs::write(&file, b"tweak").unwrap();
    let new = NewAsset {
        kind: Kind::Tweak,
        file,
        password: Default::default(),
        profiles: Vec::new(),
    };
    let list = json!({"assets": [{"id": "theirs", "kind": "tweak", "name": "Theirs.deb"}]});
    let (origin, serving) = serve(vec![Reply::Dies, say(list)]).await;
    let done = files::add(&unlocked(origin), &new, Some(Vec::new())).await;
    assert!(done == Err(Error::Unknown));
    assert_eq!(serving.await.unwrap().len(), 2);
    std::fs::remove_dir_all(folder).unwrap();
}

/// The server says at the next look that the person is a user now.
fn demote(page: &mut Server) {
    let mut fleet = page.fleet.clone().unwrap();
    fleet.me.role = Role::User;
    let _ = page.looked(Ok(Box::new(fleet)));
}

#[test]
fn an_admins_screens_close_when_the_role_goes() {
    let app = || Area::App("com.example.pixelarcade".into());
    for area in [
        Area::Accounts,
        Area::People,
        Area::Files,
        Area::Sources,
        app(),
    ] {
        let mut page = page(true);
        open(&mut page, area.clone());
        demote(&mut page);
        assert_eq!(page.manage.at, None, "{area:?}");
        assert_eq!(note(&page), t!("manage_no_admin"));
        press(&mut page, Message::Open(area)); // a click that was on its way
        assert_eq!(page.manage.at, None);
    }

    // With a question open, and a change on its way.
    let mut page = page(true);
    open(&mut page, Area::People);
    let sent = end_sessions(&mut page);
    press(&mut page, Message::Ask(Sure::RemovePerson("p2".into())));
    assert!(page.dialog.is_some());
    demote(&mut page);
    assert!(page.dialog.is_none() && page.manage.people.waits().is_none());
    answer(&mut page, sent, people::Act::Changed(sent, false, Ok(())));
    assert_eq!(note(&page), t!("manage_no_admin"));

    // A signed file is an admin's.
    let mut page = self::page(true);
    press(&mut page, options::Act::Export("a2".into(), "phone".into()));
    assert_eq!(page.manage.at, Some(Area::Options));
    demote(&mut page);
    assert_eq!(page.manage.at, None);
}

#[test]
fn what_a_user_may_do_stays_open_when_the_role_goes() {
    let mut page = page(true);
    open(&mut page, Area::Device("phone".into()));
    press(&mut page, Message::Ask(Sure::RemoveDevice("phone".into())));
    demote(&mut page);
    assert_eq!(page.manage.at, Some(Area::Device("phone".into())));
    assert!(page.dialog.is_some());

    // The options of an install stay, without what only an admin may choose.
    let mut page = self::page(true);
    press(&mut page, options::Act::Edit("a2".into(), "tv".into()));
    press(&mut page, options::Act::Name("Mine".into()));
    press(&mut page, options::Act::Icon("f4".into()));
    press(&mut page, options::Act::Apply);
    let has_icon = |page: &Server| {
        let draft = page.manage.options.draft("tv", "a2").expect("a draft");
        assert_eq!(draft.text("name"), "Mine");
        !draft.text("iconId").is_empty()
    };
    assert!(has_icon(&page));
    demote(&mut page);
    assert!(!has_icon(&page));
}

#[test]
fn a_question_about_a_source_names_the_app_and_the_link() {
    let mut page = page(true);
    page.tab = Tab::Link;
    page.manage.at = Some(Area::Sources);
    page.pretend("");
    for sure in [
        Sure::StopFollowing("s1".into()),
        Sure::UpdateDevice("s1".into(), "tv".into()),
    ] {
        let (_, body, _) = page.question(&sure).unwrap();
        assert!(body.contains("https://github.com/example/star-maps"));
        assert!(body.contains("com.example.starmaps"), "{body}");
    }
}

/// A box for choosing files can stay open longer than the form it was opened from.
#[test]
fn a_late_choice_of_files_stays_with_its_own_form() {
    use files::Act;
    let mut page = page(true);
    open(&mut page, Area::Files);
    press(&mut page, Act::Add(Kind::Certificate));
    let (certificate, _) = page.manage.files.form().unwrap();
    let profiles = |form| Act::Picked(form, true, vec!["/tmp/Mine.mobileprovision".into()]);
    press(&mut page, Act::Cancel);
    press(&mut page, Act::Add(Kind::Tweak));
    press(&mut page, profiles(certificate));
    assert_eq!(page.manage.files.form().unwrap().1, 0);
    press(&mut page, Act::Cancel);

    // Another form of the same kind is another form too.
    press(&mut page, Act::Add(Kind::Certificate));
    press(&mut page, profiles(certificate));
    let (again, held) = page.manage.files.form().unwrap();
    assert_eq!(held, 0);
    press(&mut page, profiles(again));
    assert_eq!(page.manage.files.form(), Some((again, 1)));
}

/// The same box for the library: a file goes only to the server it was chosen for, from someone who's still an admin.
#[test]
fn a_late_library_file_goes_to_no_other_server() {
    let folder = stand_in::folder("late-file");
    let file = folder.join("App.ipa");
    std::fs::write(&file, b"app").unwrap();
    let begins = |change: fn(&mut Server)| {
        let mut page = page(true);
        let _ = page.linked.insert(stand_in::linked(
            crate::server::Origin::loopback(1),
            Mode::Oidc,
        ));
        let turn = page.turn;
        change(&mut page);
        press(&mut page, Page::Picked(turn, Some(file.clone())));
        page.import.is_some()
    };
    assert!(begins(|_| ()));
    assert!(!begins(|page| page.preview_link(Mode::Oidc)));
    assert!(!begins(demote));
    std::fs::remove_dir_all(folder).unwrap();
}

/// Timers stop while the computer sleeps, and the clock doesn't.
#[tokio::test]
async fn the_hour_ends_by_the_clock() {
    let step = Duration::from_millis(20);
    let soon = Duration::from_secs(10);
    let start = Utc::now();
    let end = start + chrono::Duration::hours(1);
    let looks = std::cell::Cell::new(0);
    // Asleep after the first few looks, until the hour is over.
    let clock = || {
        looks.set(looks.get() + 1);
        if looks.get() > 4 { end } else { start }
    };
    let ended = tokio::time::timeout(soon, until(end, clock, step)).await;
    assert!(ended.is_ok() && looks.get() == 5, "{}", looks.get());

    // A clock that stands still or goes back doesn't make it longer.
    let end = start + chrono::Duration::milliseconds(60);
    let ended = tokio::time::timeout(soon, until(end, || start, step)).await;
    assert!(ended.is_ok());
}
