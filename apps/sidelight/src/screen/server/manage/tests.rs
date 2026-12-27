//! What the management screens do with the server's answers. A preview's page asks no server, so each test gives the
//! answers itself; the parts that settle a lost answer talk to a stand-in on this computer.
use iced::advanced::renderer::Headless;
use iced::{Size, advanced::layout::Limits, advanced::widget::Tree};
use serde_json::json;

use super::super::Message as Page;
use super::*;
use crate::enrollment::{self, Target};
use crate::server::manage::{Challenge, Kind, Setup, SetupStep, SignIn, refusal};
use crate::server::stand_in::{self, Reply, serve};

pub(super) fn page(admin: bool) -> Server {
    let mut page = Server::preview();
    page.preview_link(Mode::Oidc);
    page.preview_unlock();
    page.shown = true;
    let fleet = page.fleet.as_mut().unwrap();
    fleet.capabilities.web_setup = true;
    fleet.me.user =
        Some(serde_json::from_value(json!({"id": "p1", "name": "Alex Example"})).unwrap());
    if !admin {
        fleet.me.role = Role::User;
    }
    page.tab = Tab::Link;
    page
}

pub(super) fn press(page: &mut Server, message: impl Into<Page>) {
    let _ = page.update(message.into());
}

pub(super) fn open(page: &mut Server, area: Area) {
    press(page, Message::Open(area));
}

fn say_yes(page: &mut Server, sure: Sure) {
    press(page, Message::Ask(sure));
    assert!(
        matches!(&page.dialog, Some(Dialog::Question(_))),
        "nothing was asked"
    );
    press(page, Page::Yes);
}

pub(super) fn note(page: &Server) -> &str {
    page.note.as_ref().map_or("", |note| &note.words)
}

fn setup(value: serde_json::Value) -> Setup {
    serde_json::from_value(value).unwrap()
}

fn type_sign_in(page: &mut Server) {
    open(page, Area::Accounts);
    press(page, accounts::Act::Form(String::new()));
    press(
        page,
        accounts::Act::Email("me@example.com".to_owned().into()),
    );
    press(page, accounts::Act::Password("sesame".to_owned().into()));
}

/// Secrets go once they're sent, when management locks and when the screen is left. What else was typed stays while
/// it's only locked.
#[test]
fn secrets_never_outstay_their_use() {
    let mut page = page(true);
    type_sign_in(&mut page);
    assert_eq!(
        page.manage.accounts.typed(),
        ("me@example.com", "sesame", "")
    );
    press(&mut page, accounts::Act::SignIn);
    assert_eq!(page.manage.accounts.typed(), ("me@example.com", "", ""));

    // Management runs out while the code is typed.
    let step = page.manage.accounts.waits().unwrap();
    let challenge = Challenge {
        id: "c1".into(),
        by_text: false,
        phones: Vec::new(),
        code: None,
    };
    press(
        &mut page,
        accounts::Act::Stepped(step, Ok(SignIn::Code(challenge))),
    );
    press(&mut page, accounts::Act::Code("123456".to_owned().into()));
    assert_eq!(page.manage.accounts.typed().2, "123456");
    let hour = page.manage.hour.take().map_or(0, |wait| wait.id);
    press(&mut page, Message::TimeUp(hour + 1)); // another hour's end
    assert!(page.unlocked());
    page.lock_here();
    assert_eq!(page.manage.accounts.typed(), ("me@example.com", "", ""));
    assert!(!page.unlocked() && page.manage.at == Some(Area::Accounts));

    let mut page = self::page(true);
    type_sign_in(&mut page);
    press(&mut page, Message::Back);
    assert_eq!(page.manage.accounts.typed(), ("", "", ""));

    let mut page = self::page(true);
    open(&mut page, Area::Files);
    press(&mut page, files::Act::Add(Kind::Certificate));
    press(&mut page, files::Act::Password("sesame".to_owned().into()));
    let (form, _) = page.manage.files.form().unwrap();
    press(
        &mut page,
        files::Act::Picked(form, false, vec!["/tmp/mine.p12".into()]),
    );
    page.lock_here();
    assert_eq!(page.manage.files.typed(), Some(("", true)));

    // Closing the page, or going to another one, is leaving it too.
    let mut page = self::page(true);
    type_sign_in(&mut page);
    page.close();
    assert_eq!(page.manage.accounts.typed(), ("", "", ""));
}

/// The button locks here at once, whatever the server says about it.
#[test]
fn locking_never_waits_for_the_server() {
    let mut page = page(true);
    open(&mut page, Area::People);
    press(&mut page, Page::Lock);
    assert!(!page.unlocked() && page.manage.at.is_none());
    let turn = page.turn;
    press(&mut page, Message::Locked(turn, Ok(())));
    assert_eq!(note(&page), "");
    press(&mut page, Message::Locked(turn, Err(Error::Unknown)));
    assert_eq!(note(&page), t!("manage_lock_untold"));
    page.note = None;
    press(&mut page, Message::Locked(turn + 1, Err(Error::Unknown))); // another link's
    assert_eq!(note(&page), "");
}

/// One yes sends one request. A second one, an answer to something else and a lost answer change nothing by themselves.
#[test]
fn what_cant_be_undone_goes_out_once_for_each_yes() {
    let mut page = page(true);
    open(&mut page, Area::People);
    press(&mut page, Message::Ask(Sure::RemovePerson("p1".into()))); // oneself
    assert!(page.dialog.is_none());
    say_yes(&mut page, Sure::RemovePerson("p2".into()));
    let sent = page.manage.people.waits().unwrap();
    say_yes(&mut page, Sure::EndSessions("p1".into()));
    assert_eq!(page.manage.people.waits(), Some(sent));
    press(&mut page, people::Act::Changed(sent + 1000, true, Ok(())));
    assert_eq!(page.manage.people.waits(), Some(sent));
    press(
        &mut page,
        people::Act::Changed(sent, true, Err(Error::Unknown)),
    );
    assert_eq!(page.manage.people.waits(), None);
    assert_eq!(
        note(&page),
        t!("manage_people_unsure", name = "Sam Example")
    );

    // Locked between the question and the yes: nothing goes out.
    let mut page = self::page(true);
    open(&mut page, Area::Device("phone".into()));
    press(&mut page, Message::Ask(Sure::RemoveDevice("phone".into())));
    page.lock_here();
    press(&mut page, Page::Yes);
    assert_eq!(page.manage.devices.waits(), None);
    assert_eq!(note(&page), t!("manage_ran_out"));

    page.preview_unlock();
    say_yes(&mut page, Sure::RemoveDevice("phone".into()));
    let sent = page.manage.devices.waits().unwrap();
    press(&mut page, devices::Act::Removed(sent, Err(Error::Unknown)));
    assert_eq!(note(&page), t!("manage_device_remove_unsure"));
    assert!(page.device("phone").is_some());
    say_yes(&mut page, Sure::RemoveDevice("phone".into()));
    let sent = page.manage.devices.waits().unwrap();
    press(&mut page, devices::Act::Removed(sent, Ok(())));
    assert!(page.device("phone").is_none() && page.manage.at.is_none());
    assert!(
        page.installations()
            .iter()
            .all(|held| held.device_id != "phone")
    );
}

/// 401 to the management token only locks; the same to the link's own token forgets the link.
#[test]
fn an_hour_that_ran_out_locks_and_keeps_the_screen() {
    let mut page = page(true);
    open(&mut page, Area::People);
    say_yes(&mut page, Sure::EndSessions("p2".into()));
    let sent = page.manage.people.waits().unwrap();
    press(
        &mut page,
        people::Act::Changed(sent, false, Err(Error::Ended(Access::Management))),
    );
    assert!(page.has_link() && !page.unlocked() && page.manage.at == Some(Area::People));
    assert_eq!(note(&page), t!("manage_ran_out"));

    page.preview_unlock();
    say_yes(&mut page, Sure::EndSessions("p2".into()));
    let sent = page.manage.people.waits().unwrap();
    press(
        &mut page,
        people::Act::Changed(sent, false, Err(Error::Ended(Access::Everyday))),
    );
    assert!(!page.has_link() && page.manage.at.is_none());
}

/// A person who isn't an admin sees only what they may do.
#[test]
fn a_user_is_shown_no_admins_screens() {
    let look = Look::LIGHT;
    let rows = |admin: bool, unlocked: bool| page(admin).management_rows(look, unlocked).len();
    assert_eq!((rows(true, true), rows(true, false)), (5, 1));
    assert_eq!((rows(false, true), rows(false, false)), (1, 1));
    let mut token = page(true);
    token.record.as_mut().unwrap().mode = Mode::Token;
    assert_eq!(token.management_rows(look, true).len(), 4); // nobody signs in there
}

/// The setup's own record decides how a step went.
#[test]
fn a_setup_step_is_followed_until_the_server_says_how_it_ended() {
    let id = || "tv".to_owned();
    let act = |act| devices::Act::Setup("tv".into(), act);
    let now = |more: serde_json::Value| {
        let mut now =
            json!({"enabled": true, "enrolled": true, "network": "tailscale", "step": "idle"});
        now.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        setup(now)
    };
    let mut page = page(true);
    open(&mut page, Area::Device(id()));
    page.manage
        .devices
        .page("tv")
        .setup
        .made_up(now(json!({})), None);
    let state = |page: &mut Server| page.manage.devices.page("tv").setup.waits();

    press(&mut page, act(setup::Act::Address("192.168.1.2".into())));
    press(&mut page, act(setup::Act::Probe));
    assert_eq!(state(&mut page)[1], None);

    press(&mut page, act(setup::Act::Link));
    let started = state(&mut page)[1].unwrap();
    press(&mut page, act(setup::Act::Link)); // pressed twice
    assert_eq!(state(&mut page)[1], Some(started));
    let running = now(json!({"step": "link", "setupId": "s1", "outcome": "working"}));
    press(
        &mut page,
        act(setup::Act::Started(started, SetupStep::Link, Ok(running))),
    );
    let timer = state(&mut page)[2].expect("another look is planned");
    press(&mut page, act(setup::Act::Due(timer)));
    let look = state(&mut page)[0].unwrap();
    // Unreachable for a moment: still followed.
    press(
        &mut page,
        act(setup::Act::Followed(look, Err(Error::Unreachable))),
    );
    let timer = state(&mut page)[2].unwrap();
    press(&mut page, act(setup::Act::Due(timer)));
    let look = state(&mut page)[0].unwrap();
    let ended =
        now(json!({"linked": true, "setupId": "s1", "outcome": "failed", "code": "time_limit"}));
    press(&mut page, act(setup::Act::Followed(look, Ok(ended))));
    let shown = &page.manage.devices.page("tv").setup;
    // It said "failed" and is connected all the same.
    assert_eq!(
        shown.notice.as_deref(),
        Some(&*t!("manage_setup_done_link"))
    );
    assert!(!shown.goes_on());

    // No answer to a start: it may run, so it's looked for and not sent again.
    press(&mut page, act(setup::Act::Address("100.64.0.9".into())));
    press(&mut page, act(setup::Act::Probe));
    let started = state(&mut page)[1].unwrap();
    press(
        &mut page,
        act(setup::Act::Started(
            started,
            SetupStep::Probe,
            Err(Error::Unknown),
        )),
    );
    assert!(state(&mut page)[0].is_some() && state(&mut page)[1].is_none());
    let problem = page.manage.devices.page("tv").setup.problem.clone();
    assert_eq!(problem.as_deref(), Some(&*t!("manage_setup_start_unsure")));

    // Out of sight, nothing is looked at.
    let look = state(&mut page)[0].unwrap();
    page.shown = false;
    press(
        &mut page,
        act(setup::Act::Looked(look, Ok(now(json!({"step": "probe"}))))),
    );
    assert_eq!(state(&mut page), [None; 3]);
}

#[test]
fn a_tvs_code_is_sent_once_and_only_whole() {
    let act = |act| devices::Act::Pair("tv".into(), act);
    let mut page = page(false);
    open(&mut page, Area::Device("tv".into()));
    let seen =
        serde_json::from_value(json!({"setupId": "1", "devices": [{"id": "t1", "name": "Den"}]}))
            .unwrap();
    page.manage.devices.page("tv").tv.made_up(seen, true);
    press(&mut page, act(tv::Act::Code("12 345".to_owned().into())));
    press(&mut page, act(tv::Act::Pair));
    assert_eq!(page.manage.devices.page("tv").tv.waits(), None);
    press(&mut page, act(tv::Act::Code("123 456".to_owned().into())));
    press(&mut page, act(tv::Act::Pair));
    let tv = &page.manage.devices.page("tv").tv;
    let sent = tv.waits().expect("sent");
    assert_eq!(tv.typed(), "");
    press(&mut page, act(tv::Act::Pair));
    assert_eq!(page.manage.devices.page("tv").tv.waits(), Some(sent));
    // Leaving sees a sent code through, and says at the top what came of it.
    press(&mut page, Message::Back);
    press(&mut page, act(tv::Act::Paired(sent, Ok(()))));
    assert_eq!(
        note(&page),
        format!("Living Room: {}", t!("manage_tv_paired_with", tv = "Den"))
    );
}

pub(super) fn unlocked(origin: crate::server::Origin) -> Linked {
    let mut linked = stand_in::linked(origin, Mode::Token);
    linked.unlock(stand_in::management(5));
    linked
}

pub(super) fn say(value: serde_json::Value) -> Reply {
    Reply::Json(200, value.to_string())
}

/// A TV may have been paired though the answer to its code got lost: the server's record says so, and the code is not
/// sent again.
#[tokio::test]
async fn a_lost_answer_to_a_tvs_code_is_settled_by_the_servers_record() {
    let replies = vec![
        Reply::Dies,
        say(json!({"status": "ok", "enabled": true, "enrolled": true})),
    ];
    let (origin, serving) = serve(replies).await;
    let done = tv::pair(
        unlocked(origin),
        "tv".into(),
        "s1".into(),
        "123456".to_owned().into(),
    )
    .await;
    assert_eq!(done, Ok(()));
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].json()["code"], "123456");
    assert_eq!(asked[1].json()["action"], "status");
}

/// A pairing that ends before it reached the device lets go of the server's one place for it.
#[tokio::test]
async fn a_usb_pairing_that_fails_ends_on_the_server_too() {
    let target = || Target {
        id: "00000000-1111111111111111".to_owned().into(),
        class: "iPhone",
    };
    let working = json!({"status": "ok", "enabled": true, "step": "receive", "setupId": "s1", "outcome": "working"});
    let cancelled =
        json!({"status": "ok", "enabled": true, "setupId": "s1", "outcome": "cancelled"});
    // Stopped by the person before the server had its code.
    let (origin, serving) = serve(vec![
        say(working.clone()),
        say(working.clone()),
        say(cancelled),
    ])
    .await;
    let host = origin.host().to_owned();
    let (stop, stopped) = oneshot::channel();
    drop(stop);
    let done = usb::pair(
        unlocked(origin),
        "phone".into(),
        target(),
        stopped,
        oneshot::channel().0,
    )
    .await;
    assert_eq!(done, Err(usb::Trouble::Here(enrollment::Error::Cancelled)));
    let asked = serving.await.unwrap();
    assert!(
        asked
            .iter()
            .all(|one| one.bearer.as_deref() == Some(stand_in::token(stand_in::MANAGE).0.as_str()))
    );
    assert_eq!(asked[0].json()["host"], host);
    assert_eq!(
        asked[2].json(),
        json!({"action": "cancel", "setupId": "s1", "deviceId": "phone"})
    );

    // The server says why.
    let failed = json!({"status": "ok", "enabled": true, "setupId": "s1", "outcome": "failed", "code": "trust_refused"});
    let (origin, serving) = serve(vec![say(failed)]).await;
    let (_stop, stopped) = oneshot::channel();
    let done = usb::pair(
        unlocked(origin),
        "phone".into(),
        target(),
        stopped,
        oneshot::channel().0,
    )
    .await;
    assert_eq!(done, Err(usb::Trouble::Server(refusal("trust_refused"))));
    serving.await.unwrap();
}

#[test]
fn only_tailscales_addresses_are_checked() {
    for good in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
        assert!(setup::is_tailscale(good), "{good}");
    }
    for bad in [
        "",
        "100.63.0.1",
        "100.128.0.1",
        "192.168.1.2",
        "fd7a:115c:a1e1::1",
        "100.64.0.1:80",
        "example.com",
    ] {
        assert!(!setup::is_tailscale(bad), "{bad}");
    }
}

/// A code in a list without its words would show its key.
#[test]
fn every_code_has_words() {
    let lists: [(&str, &[&str]); 7] = [
        ("manage_apple_", accounts::CODES),
        ("manage_source_", sources::CODES),
        ("manage_tv_", tv::CODES),
        ("manage_setup_", setup::CODES),
        ("manage_setup_net_", setup::EXTERNAL),
        ("manage_setup_user_", setup::FOR_USERS),
        ("manage_setup_usernet_", setup::FOR_USERS_EXTERNAL),
    ];
    for (prefix, codes) in lists {
        for code in codes {
            let said = coded(prefix, codes, code).unwrap();
            assert!(
                !said.is_empty() && !said.contains("manage_"),
                "{prefix}{code}: {said}"
            );
        }
    }
    for kind in Kind::ALL {
        assert!(
            files::kind_words(kind)
                .iter()
                .all(|said| !said.contains("manage_files"))
        );
    }
}

/// Every screen can be laid out in the smallest window, with nothing wider than it, and every question's buttons fit.
#[test]
fn the_screens_fit_the_smallest_window() {
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        appearance::INTER,
        16.0.into(),
        Some("tiny-skia"),
    ))
    .unwrap();
    let least = appearance::LEAST;
    let room = Limits::new(Size::ZERO, Size::new(least.width, 10_000.0));
    let phone = || Area::Device("phone".into());
    let screens = [
        (Area::Accounts, "certificates"),
        (Area::People, ""),
        (Area::Files, ""),
        (Area::Sources, ""),
        (Area::Sources, "offer"),
        (Area::Links, ""),
        (Area::AddDevice, ""),
        (phone(), "phone"),
        (phone(), "tailscale"),
        (phone(), "usb"),
        (Area::Device("tv".into()), "tv_choose"),
        (Area::Device("tv".into()), "tv_code"),
        (Area::Device("tv".into()), "tv_file"),
        (Area::App("com.example.pixelarcade".into()), ""),
        (Area::Options, "options"),
        (Area::Options, "export"),
    ];
    for (area, said) in screens {
        let mut page = page(true);
        if matches!(area, Area::App(_)) {
            page.tab = Tab::Library;
        }
        page.manage.at = Some(area.clone());
        if area == Area::Options {
            for message in Server::preview_area(said) {
                press(&mut page, message);
            }
        }
        page.pretend(said);
        let mut shown = page.area(Look::LIGHT).expect("the screen");
        let mut tree = Tree::new(&shown);
        let node = shown.as_widget_mut().layout(&mut tree, &renderer, &room);
        let size = node.bounds().size();
        assert!(
            size.width <= least.width && size.height > 60.0,
            "{area:?} {said}: {size:?}"
        );
    }

    let questions = [
        (
            Area::Accounts,
            "certificates",
            Sure::Revoke("one".into(), "c1".into()),
        ),
        (Area::Accounts, "", Sure::SignOut("one".into())),
        (Area::People, "", Sure::RemovePerson("p2".into())),
        (Area::People, "", Sure::EndSessions("p1".into())),
        (Area::Files, "", Sure::DeleteFile("f1".into())),
        (
            Area::Sources,
            "",
            Sure::UpdateDevice("s1".into(), "tv".into()),
        ),
        (Area::Sources, "", Sure::StopFollowing("s1".into())),
        (Area::Links, "", Sure::RemoveLink("22".into())),
        (phone(), "phone", Sure::RemoveDevice("phone".into())),
        (phone(), "usb", Sure::PairUsb("phone".into())),
    ];
    for (area, said, sure) in questions {
        let mut page = page(true);
        page.manage.at = Some(area);
        page.pretend(said);
        press(&mut page, Message::Ask(sure.clone()));
        let mut dialog = page
            .view_dialog(Look::DARK)
            .unwrap_or_else(|| panic!("no box: {sure:?}"));
        let mut tree = Tree::new(&dialog);
        let node = dialog.as_widget_mut().layout(&mut tree, &renderer, &room);
        let tall = node.children()[0].bounds().height;
        assert!(tall > 100.0 && tall < least.height, "{sure:?}: {tall}");
    }
}
