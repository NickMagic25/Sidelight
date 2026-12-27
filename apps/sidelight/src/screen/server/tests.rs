//! What the page does with the server's answers, and that it fits the smallest window. Nothing here leaves the
//! computer: a preview's page asks nothing, so each test gives the answers itself.
use iced::advanced::renderer::Headless;
use iced::{Size, advanced::layout::Limits, advanced::widget::Tree};

use super::*;
use crate::appearance::{self, Look};
use crate::server::{Refusal, stand_in};

fn page() -> Server {
    let mut page = Server::preview();
    page.preview_link(Mode::Oidc);
    page.shown = true;
    page
}

fn press(page: &mut Server, message: Message) {
    let _ = page.update(message);
}

/// A look's answer, as the server would give it now.
fn answer(page: &mut Server, fleet: Fleet) {
    let (turn, look) = (page.turn, page.look);
    press(page, Message::Fleet(turn, look, Ok(Box::new(fleet))));
}

fn order_of(page: &Server) -> &Order {
    &page.starting.as_ref().expect("something was sent").order
}

/// Opens the install box for `app` with that device chosen, and gives what its button sends.
fn chosen(page: &mut Server, app: &str, device: &str) -> Message {
    press(page, Message::Choose(app.into()));
    press(page, Message::On(device.into()));
    match &page.dialog {
        Some(Dialog::Install(chosen)) => {
            Message::Install(chosen.no, Action::Install, app.into(), device.into())
        }
        other => panic!("no box: {other:?}"),
    }
}

fn job(id: &str, order: &Order, bundle: &str, status: &str) -> Job {
    serde_json::from_value(serde_json::json!({"id": id, "action": order.action, "deviceId": order.device_id,
        "appId": order.app_id, "bundleId": bundle, "createdAt": chrono::Utc::now(), "status": status}))
    .unwrap()
}

fn question(page: &Server) -> &Question {
    match &page.dialog {
        Some(Dialog::Question(question)) => question,
        other => panic!("no question: {other:?}"),
    }
}

/// The worst a lost answer could do is install twice. It's never sent again, and it's looked for before a person is
/// told that it probably didn't start.
#[test]
fn an_order_without_an_answer_is_looked_for_and_never_sent_again() {
    let mut page = page();
    press(
        &mut page,
        Message::Go(Action::Refresh, "a1".into(), "phone".into()),
    );
    let order = order_of(&page).clone();
    let turn = page.turn;
    press(&mut page, Message::Ordered(turn, Err(Error::Unknown)));
    assert!(page.waits() && page.pause() == EAGER);
    // Pressing again meanwhile sends nothing.
    press(
        &mut page,
        Message::Go(Action::Refresh, "b1".into(), "phone".into()),
    );
    assert_eq!(order_of(&page), &order);

    // Found: it's the server's from here on.
    let mut listed = preview::fleet();
    let found = job("new", &order, "com.example.pixelarcade", "running");
    listed.work.operations.push(found);
    answer(&mut page, listed);
    assert!(page.starting.is_none() && page.waits());

    // Not found: after three looks it probably didn't start, and the next try asks first.
    let mut page = self::page();
    press(
        &mut page,
        Message::Go(Action::Refresh, "a1".into(), "phone".into()),
    );
    let turn = page.turn;
    press(&mut page, Message::Ordered(turn, Err(Error::Unknown)));
    for _ in 0..LOOKS {
        assert!(page.waits());
        answer(&mut page, preview::fleet());
    }
    assert_eq!(page.starting.as_ref().unwrap().phase, Phase::Quiet);
    assert!(!page.waits());
    press(
        &mut page,
        Message::Go(Action::Refresh, "a1".into(), "phone".into()),
    );
    assert_eq!(
        question(&page).title,
        t!("server_doubt_title", device = "iPhone 17")
    );
}

#[test]
fn a_refused_order_is_over_and_says_why() {
    let mut page = page();
    press(
        &mut page,
        Message::Go(Action::Refresh, "a1".into(), "phone".into()),
    );
    let refused = Error::Refused(Refusal {
        code: "device_unreachable".into(),
        message: String::new(),
    });
    let turn = page.turn;
    press(&mut page, Message::Ordered(turn, Err(refused)));
    assert!(page.starting.is_none() && !page.waits());
    let note = page.note.as_ref().unwrap();
    assert!(note.warns && note.words == t!("server_code_device_unreachable"));
}

/// Another copy of the app is only replaced after the server stopped for it and the person said yes, with the same
/// options, and never by an ordinary install.
#[test]
fn replacing_needs_the_servers_stop_and_a_yes() {
    let mut page = page();
    let install = chosen(&mut page, "c1", "phone");
    press(&mut page, install);
    assert!(!order_of(&page).confirm_replace);

    let mut page = self::page();
    press(&mut page, Message::Replace("2".into())); // another kind of trouble
    assert!(page.dialog.is_none());
    press(&mut page, Message::Replace("3".into()));
    assert!(page.starting.is_none());
    assert_eq!(question(&page).yes, t!("server_replace_yes"));
    press(&mut page, Message::Yes);
    let order = order_of(&page);
    assert!(order.confirm_replace && order.action == Action::Install);
    assert_eq!(
        (order.app_id.as_str(), order.auto_refresh),
        ("c1", Some(true))
    );

    // Something newer was asked for since: that stop is no longer the last word.
    let mut page = self::page();
    let mut later = preview::fleet();
    let newer = job(
        "4",
        &Order::new(Action::Install, "phone", "c1"),
        "com.example.tunebox",
        "succeeded",
    );
    later.work.operations.push(newer);
    answer(&mut page, later);
    press(&mut page, Message::Replace("3".into()));
    assert!(page.dialog.is_none());
}

#[test]
fn an_update_asks_first_and_a_refresh_doesnt() {
    let mut page = page();
    press(
        &mut page,
        Message::Go(Action::Update, "a2".into(), "phone".into()),
    );
    assert!(page.starting.is_none());
    assert!(question(&page).title.contains("2.5"));
    press(&mut page, Message::CloseDialog);
    press(&mut page, Message::Yes); // the question has gone
    assert!(page.starting.is_none());
    press(
        &mut page,
        Message::Go(Action::Update, "a2".into(), "phone".into()),
    );
    press(&mut page, Message::Yes);
    let order = order_of(&page);
    // The server takes neither with an update.
    assert!(order.auto_refresh.is_none() && order.options == Default::default());
}

/// The signing key leaves the server only with a yes of its own, and only while management is unlocked.
#[test]
fn sharing_the_key_asks_and_needs_management() {
    let shared = || {
        let mut fleet = preview::fleet();
        fleet.work.installations[0].options = serde_json::json!({"shareKey": true}).into();
        fleet
    };
    let mut page = page();
    answer(&mut page, shared());
    press(
        &mut page,
        Message::Go(Action::Update, "a2".into(), "phone".into()),
    );
    assert_eq!(question(&page).yes, t!("server_both"));
    assert!(question(&page).body.contains(&*t!("server_share_body")));
    press(&mut page, Message::Yes);
    assert!(page.starting.is_none());
    assert_eq!(page.note.as_ref().unwrap().words, t!("server_needs_unlock"));

    page.linked
        .as_mut()
        .unwrap()
        .unlock(stand_in::management(5));
    press(
        &mut page,
        Message::Go(Action::Update, "a2".into(), "phone".into()),
    );
    press(&mut page, Message::Yes);
    assert!(order_of(&page).confirm_share_key);
}

#[test]
fn a_device_that_isnt_ready_is_asked_nothing() {
    let mut page = page();
    let install = chosen(&mut page, "c1", "tv");
    press(&mut page, install);
    assert!(page.starting.is_none() && page.dialog.is_none());
    assert!(page.why_not(Action::Install, "tv").is_some());
}

/// 401 to the link forgets it all, with its management, and offers a new link to the same server. An hour of
/// management running out only locks it.
#[test]
fn only_the_links_own_end_forgets_it() {
    let mut page = page();
    page.linked
        .as_mut()
        .unwrap()
        .unlock(stand_in::management(5));
    press(
        &mut page,
        Message::Go(Action::Refresh, "a1".into(), "phone".into()),
    );
    let over = Err(Error::Ended(Access::Management));
    let turn = page.turn;
    press(&mut page, Message::Ordered(turn, over));
    assert!(page.has_link() && page.linked.as_ref().unwrap().management().is_none());

    let (turn, look) = (page.turn, page.look);
    press(
        &mut page,
        Message::Fleet(turn, look, Err(Error::Ended(Access::Everyday))),
    );
    assert!(!page.has_link() && page.linked.is_none() && page.fleet.is_none());
    assert_eq!(
        page.form.address.0.as_str(),
        "https://sidelight.example.net"
    );
    // An answer to the ended link brings nothing back.
    press(
        &mut page,
        Message::Fleet(turn, look, Ok(Box::new(preview::fleet()))),
    );
    assert!(page.fleet.is_none());
}

#[test]
fn unlinking_forgets_here_and_says_what_is_left_there() {
    for (there, warns) in [(Ok(()), false), (Err(Error::Unreachable), true)] {
        let mut page = page();
        press(&mut page, Message::Unlink);
        press(&mut page, Message::Yes);
        let attempt = page.attempt;
        press(&mut page, Message::Unlinked(attempt, there, true));
        assert!(!page.has_link() && page.linked.is_none());
        assert_eq!(page.note.as_ref().unwrap().warns, warns);
    }
    // The keychain wouldn't: the link is still here, so it isn't said to be gone.
    let mut page = page();
    let attempt = page.attempt;
    press(&mut page, Message::Unlinked(attempt, Ok(()), false));
    assert!(page.has_link());
}

/// A page out of sight, and answers nobody waits for any more.
#[test]
fn nothing_is_looked_at_unless_it_shows() {
    let mut page = page();
    page.close();
    let look = page.look;
    press(&mut page, Message::Tick(look));
    assert_eq!(page.look, look);
    page.shown = true;
    press(&mut page, Message::Tick(look));
    assert_eq!(page.look, look + 1);
    press(&mut page, Message::Tick(look)); // an earlier plan
    assert_eq!(page.look, look + 1);

    // Failures wait longer each time, up to a minute.
    let waits: Vec<_> = (0..6)
        .map(|_| {
            let (turn, look) = (page.turn, page.look);
            press(
                &mut page,
                Message::Fleet(turn, look, Err(Error::Unreachable)),
            );
            page.pause().as_secs()
        })
        .collect();
    assert_eq!(waits, [4, 8, 16, 32, 60, 60]);
    assert!(page.fleet.is_some() && page.problem.is_some()); // what it said last still shows
}

/// Cancel while the browser waits: a "no" that comes later changes nothing.
#[test]
fn a_cancelled_wait_ignores_its_answer() {
    let mut page = page();
    page.busy = Some(Busy::Unlocking);
    let attempt = page.new_attempt();
    press(&mut page, Message::Cancel);
    press(
        &mut page,
        Message::Unlocked(attempt, Ok(stand_in::management(5))),
    );
    assert!(page.busy.is_none() && page.linked.as_ref().unwrap().management().is_none());
}

/// A link that comes after its Cancel isn't taken, whether or not another try is under way.
#[test]
fn a_cancelled_link_isnt_taken() {
    let mut page = page();
    let late = page.linked.clone().unwrap();
    page.forget();
    let attempt = page.new_attempt();
    press(&mut page, Message::Cancel);
    press(&mut page, Message::Linked(attempt, Ok(late.clone())));
    assert!(!page.has_link());
    page.busy = Some(Busy::Linking);
    let second = page.new_attempt();
    press(&mut page, Message::Linked(attempt, Ok(late.clone())));
    assert!(!page.has_link() && matches!(page.busy, Some(Busy::Linking)));
    let _ = page.update(Message::Linked(second, Ok(late)));
    assert!(page.has_link());
}

#[test]
fn an_import_the_server_may_have_isnt_called_failed() {
    let import = |imported: Imported| {
        let mut page = page();
        page.import = Some(Sending {
            name: "App.ipa".into(),
            sent: None,
            cancel: None,
        });
        let turn = page.turn;
        press(&mut page, Message::Imported(turn, imported));
        assert!(page.import.is_none());
        page.note.map(|note| note.words)
    };
    let unsure = Some(t!("server_import_unsure", name = "App.ipa").into_owned());
    assert_eq!(import(Imported::Done(Err(Error::Unknown))), unsure);
    assert_eq!(import(Imported::Stopped { all_sent: true }), unsure);
    assert_eq!(import(Imported::Stopped { all_sent: false }), None);
    let there = Error::Refused(Refusal {
        code: "duplicate".into(),
        message: String::new(),
    });
    let said = t!("server_import_duplicate", name = "App.ipa").into_owned();
    assert_eq!(import(Imported::Done(Err(there))), Some(said));
}

/// Every box has its buttons in the smallest window, in both looks.
#[test]
fn the_boxes_fit_the_smallest_window() {
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        appearance::INTER,
        16.0.into(),
        Some("tiny-skia"),
    ))
    .unwrap();
    let least = appearance::LEAST;
    let room = Limits::new(Size::ZERO, Size::new(least.width, 10_000.0));
    let steps: [&[Message]; 4] = [
        &[Message::Choose("a2".into())],
        &[Message::Go(Action::Update, "a2".into(), "phone".into())],
        &[Message::Replace("3".into())],
        &[Message::Unlink],
    ];
    for messages in steps {
        for look in [Look::DARK, Look::LIGHT] {
            let mut page = page();
            for message in messages {
                press(&mut page, message.clone());
            }
            let mut dialog = page.view_dialog(look).expect("a box");
            let mut tree = Tree::new(&dialog);
            let node = dialog.as_widget_mut().layout(&mut tree, &renderer, &room);
            // The box itself, in the middle of the whole window.
            let tall = node.children()[0].bounds().height;
            assert!(tall > 100.0 && tall < least.height, "{messages:?}: {tall}");
        }
    }
}

/// A click on Install counts only for the box it was in, as that box was.
#[test]
fn a_late_click_of_a_closed_install_box_sends_nothing() {
    let mut page = page();
    let click = chosen(&mut page, "c1", "phone");
    press(&mut page, Message::Auto(false));
    press(&mut page, Message::CloseDialog);
    press(&mut page, click.clone());
    assert!(page.starting.is_none());
    // Nor for a box opened since, or once another device is chosen there.
    let again = chosen(&mut page, "c1", "phone");
    press(&mut page, click);
    assert!(page.starting.is_none() && page.dialog.is_some());
    press(&mut page, Message::On("tv".into()));
    press(&mut page, again.clone());
    assert!(page.starting.is_none());
    press(
        &mut page,
        Message::Go(Action::Install, "c1".into(), "phone".into()),
    );
    assert!(page.starting.is_none());
    let click = chosen(&mut page, "c1", "phone");
    press(&mut page, Message::Auto(false));
    press(&mut page, click);
    assert_eq!(order_of(&page).auto_refresh, Some(false));
}

/// A transfer begun with an earlier link hears that it ended: the link made since stays.
#[test]
fn the_end_of_an_earlier_link_leaves_this_one() {
    let mut page = page();
    let now = page.record.clone().unwrap();
    let mut earlier = now.clone();
    earlier.id = "ee".repeat(32);
    assert!(page.link_ended(&earlier).is_none());
    let mut elsewhere = now.clone();
    elsewhere.origin = Origin::parse("https://elsewhere.example.net").unwrap();
    assert!(page.link_ended(&elsewhere).is_none());
    assert!(page.has_link() && page.linked.is_some());
    assert!(page.link_ended(&now).is_some());
    assert!(!page.has_link() && page.linked.is_none());
}

#[test]
fn unlinking_mentions_a_transfer_under_way() {
    rust_i18n::set_locale("en");
    let mut page = page();
    press(&mut page, Message::Unlink);
    assert_eq!(question(&page).body, t!("server_unlink_body"));
    page.transferring = Some("Tiny".into());
    press(&mut page, Message::Unlink);
    assert!(
        question(&page)
            .body
            .starts_with("Tiny is being transferred")
    );
}
