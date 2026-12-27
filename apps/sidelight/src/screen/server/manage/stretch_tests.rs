//! What was typed, chosen or asked for while management was unlocked never acts for, or shows in, a later stretch of it,
//! another form or another link.
use std::time::Duration;

use futures::StreamExt;
use futures::channel::oneshot::{Receiver, channel};
use iced_winit::runtime::{Action, task::into_stream};
use serde_json::{Value, json};

use super::super::Message as Page;
use super::review_tests::{answer, demote};
use super::signing_tests::pick_tv_file;
use super::tests::{note, open, page, press, say, unlocked};
use super::*;
use crate::enrollment::Target;
use crate::server::manage::{Asset, Challenge, Found, Kind, SignIn, refusal};
use crate::server::stand_in::{self, Asked, Reply, serve};

/// The hour runs out, as its timer says.
fn run_out(page: &mut Server) {
    let timer = |_| std::future::pending();
    let timer = page.job(Access::Management, timer, |id, ()| Message::TimeUp(id));
    let hour = timer.unwrap().0;
    let id = hour.id;
    page.manage.hour = Some(hour);
    press(page, Message::TimeUp(id));
    assert!(!page.unlocked());
}

fn unlock_again(page: &mut Server) {
    page.preview_unlock();
    page.note = None;
    // Not with the area open: a preview then fills it with what it makes up, and nothing left there would be seen.
    let at = page.manage.at.take();
    let _ = page.management_began();
    page.manage.at = at;
}

/// Opens it unless it's still open: opening clears what's there.
fn back_to(page: &mut Server, area: Area) {
    if page.manage.at.as_ref() != Some(&area) {
        open(page, area);
    }
}

/// Another server is linked, which has the same devices.
fn link_another(page: &mut Server) {
    page.forget();
    page.preview_link(Mode::Oidc);
    page.fleet.as_mut().unwrap().capabilities.web_setup = true;
    unlock_again(page);
}

fn lock(page: &mut Server) {
    press(page, Page::Lock);
}

type Change = fn(&mut Server);

/// Management ended and began again, whichever way.
const STRETCHES: [Change; 3] = [
    |page| {
        run_out(page);
        unlock_again(page);
    },
    |page| {
        lock(page);
        unlock_again(page);
    },
    // Nobody noticed that the hour was over.
    unlock_again,
];

#[test]
fn a_late_preview_fills_no_later_form() {
    use sources::Act;
    let link = "https://github.com/example/game";
    let found =
        || -> Found { serde_json::from_value(json!({"kind": "github", "choices": []})).unwrap() };
    for again in STRETCHES {
        for late in [
            Ok(found()),
            Err(refusal("invalid_url")),
            Err(Error::Unknown),
        ] {
            let mut page = page(true);
            open(&mut page, Area::Sources);
            press(&mut page, Act::Address(link.into()));
            press(&mut page, Act::Preview);
            let id = page.manage.sources.previewed().0.expect("asked");
            again(&mut page);
            back_to(&mut page, Area::Sources);
            press(&mut page, Act::Address("https://example.com/new".into()));
            answer(&mut page, id, Act::Previewed(id, late));
            let sources = &page.manage.sources;
            assert_eq!(sources.previewed(), (None, None));
            assert_eq!(sources.typed(), ("https://example.com/new", None));
            assert_eq!(note(&page), "");
        }
    }

    // One that shows isn't there to import from either, and its link still is.
    let mut page = page(true);
    open(&mut page, Area::Sources);
    press(&mut page, Act::Address(link.into()));
    press(&mut page, Act::Preview);
    let id = page.manage.sources.previewed().0.unwrap();
    answer(&mut page, id, Act::Previewed(id, Ok(found())));
    assert!(page.manage.sources.previewed().1.is_some());
    run_out(&mut page);
    assert_eq!(page.manage.sources.previewed(), (None, None));
    assert_eq!(page.manage.sources.typed(), (link, None));
}

/// Running out keeps what the same person was typing, but for secrets. Lock, or another link, keeps nothing.
#[test]
fn only_an_hour_that_ran_out_keeps_what_was_typed() {
    type Filled = fn(&mut Server) -> bool;
    let typed: [(Area, Change, Filled); 5] = [
        (
            Area::Accounts,
            |page| {
                press(page, accounts::Act::Form(String::new()));
                press(
                    page,
                    accounts::Act::Email("me@example.com".to_owned().into()),
                );
            },
            |page| page.manage.accounts.typed().0 == "me@example.com",
        ),
        (
            Area::Files,
            |page| press(page, files::Act::Add(Kind::Tweak)),
            |page| page.manage.files.form().is_some(),
        ),
        (
            Area::Sources,
            |page| press(page, sources::Act::Address("https://example.com/a".into())),
            |page| !page.manage.sources.typed().0.is_empty(),
        ),
        (
            Area::AddDevice,
            |page| press(page, devices::Act::Name("Hall".into())),
            |page| page.manage.devices.adding().0 == "Hall",
        ),
        (
            Area::Device("phone".into()),
            |page| {
                let typed = setup::Act::Address("100.64.0.9".into());
                press(page, devices::Act::Setup("phone".into(), typed));
            },
            |page| page.manage.devices.page("phone").setup.typed() == Some("100.64.0.9"),
        ),
    ];
    for (area, fill, there) in typed {
        let ends: [(Change, bool); 4] = [
            (run_out, true),
            (lock, false),
            (link_another, false),
            // Lock pressed when the hour was already over.
            (
                |page| {
                    run_out(page);
                    let _ = page.lock();
                },
                false,
            ),
        ];
        for (end, stays) in ends {
            let mut page = page(true);
            open(&mut page, area.clone());
            fill(&mut page);
            assert!(there(&mut page), "{area:?}");
            end(&mut page);
            assert_eq!(there(&mut page), stays, "{area:?}");
        }
    }
}

/// Options that need management are gone whole after a Lock, not just the part that does.
#[test]
fn a_lock_clears_the_options_that_needed_it() {
    use options::Act;
    let all = |page: &Server| page.manage.options.draft("phone", "a2").is_some();
    for (needs, end, stays) in [
        (true, lock as Change, false),
        (false, lock, true),
        (true, run_out, true),
    ] {
        let mut page = page(true);
        press(&mut page, Act::Edit("a2".into(), "phone".into()));
        press(&mut page, Act::Name("Arcade".into()));
        if needs {
            press(&mut page, Act::Icon("f5".into()));
        }
        press(&mut page, Act::Apply);
        assert!(all(&page));
        page.dialog = None;
        end(&mut page);
        assert_eq!(all(&page), stays);
        let said = needs && !stays;
        assert_eq!(note(&page) == t!("manage_options_over"), said);
    }
}

/// A question asked before the end is gone with it: its yes would act for the next one.
#[test]
fn no_question_outlasts_its_hour() {
    let mut page = page(true);
    open(&mut page, Area::People);
    press(&mut page, Message::Ask(Sure::RemovePerson("p2".into())));
    run_out(&mut page);
    assert!(page.dialog.is_none());
    assert_eq!(note(&page), t!("manage_ran_out"));
    unlock_again(&mut page);
    press(&mut page, Page::Yes);
    assert_eq!(page.manage.people.waits(), None);
}

/// What came of a change is said, but not in a form that's open by now.
#[test]
fn a_late_change_is_said_apart_from_the_form() {
    for again in STRETCHES {
        // A file.
        for (done, said) in [
            (Err(refusal("invalid_file")), None),
            (
                Err(Error::Unknown),
                Some(t!("manage_files_unsure", name = "Old.deb")),
            ),
            (
                Ok(asset("n1", "Old.deb")),
                Some(t!("manage_files_added", name = "Old.deb")),
            ),
        ] {
            let mut page = page(true);
            open(&mut page, Area::Files);
            let id = send_file(&mut page, "/tmp/Old.deb");
            again(&mut page);
            back_to(&mut page, Area::Files);
            press(&mut page, files::Act::Add(Kind::Icon));
            let form = page.manage.files.form();
            answer(&mut page, id, files::Act::Sent(id, done));
            assert!(form.is_some() && page.manage.files.form() == form);
            assert_eq!(page.manage.files.trouble(), None);
            match said {
                Some(said) => assert_eq!(note(&page), said),
                None => assert!(!note(&page).is_empty()),
            }
        }

        // A device.
        let mut page = page(true);
        open(&mut page, Area::AddDevice);
        press(&mut page, devices::Act::Name("Old".into()));
        press(&mut page, devices::Act::Add);
        let id = page.manage.devices.adding().1.expect("sent");
        again(&mut page);
        back_to(&mut page, Area::AddDevice);
        press(&mut page, devices::Act::Name("New".into()));
        answer(&mut page, id, devices::Act::Added(id, Err(Error::Unknown)));
        assert_eq!(page.manage.devices.adding(), ("New", None));
        assert!(note(&page).starts_with("Old: "), "{}", note(&page));

        // A sign-in that now wants a code, which nobody can type any more.
        let mut page = self::page(true);
        open(&mut page, Area::Accounts);
        let form = |page: &mut Server, email: &str| {
            press(page, accounts::Act::Form(String::new()));
            press(page, accounts::Act::Email(email.to_owned().into()));
            press(page, accounts::Act::Password("sesame".to_owned().into()));
        };
        form(&mut page, "old@example.com");
        press(&mut page, accounts::Act::SignIn);
        let id = page.manage.accounts.waits().expect("sent");
        again(&mut page);
        back_to(&mut page, Area::Accounts);
        form(&mut page, "new@example.com");
        let challenge = Challenge {
            id: "c1".into(),
            by_text: false,
            phones: Vec::new(),
            code: None,
        };
        let code = Ok(SignIn::Code(challenge));
        answer(&mut page, id, accounts::Act::Stepped(id, code));
        assert_eq!(
            page.manage.accounts.typed(),
            ("new@example.com", "sesame", "")
        );
        assert_eq!(page.manage.accounts.challenge(), None);
        assert_eq!(note(&page), t!("manage_apple_over"));
    }
}

fn asset(id: &str, name: &str) -> Asset {
    serde_json::from_value(json!({"id": id, "kind": "tweak", "name": name})).unwrap()
}

fn send_file(page: &mut Server, file: &str) -> u64 {
    press(page, files::Act::Add(Kind::Tweak));
    let (form, _) = page.manage.files.form().unwrap();
    press(page, files::Act::Picked(form, false, vec![file.into()]));
    press(page, files::Act::Send);
    page.manage.files.sends().expect("sent")
}

/// The box for choosing an Apple TV's pairing can outlast its form. What's chosen in it holds that TV's keys, so it must
/// not go to another server.
#[test]
fn a_late_pairing_file_fills_no_later_form() {
    use tv_file::Act;
    let act = |act| devices::Act::Pair("tv".into(), tv::Act::File(act));
    let tv = || Area::Device("tv".into());
    let ends: [Change; 6] = [
        link_another,
        STRETCHES[0],
        STRETCHES[1],
        STRETCHES[2],
        |page| {
            press(page, Message::Back);
        },
        // Closed and opened again.
        |page| {
            let show = devices::Act::Pair("tv".into(), tv::Act::File(Act::Show));
            press(page, show);
        },
    ];
    for (at, end) in ends.into_iter().enumerate() {
        for picked_before in [false, true] {
            let mut page = page(true);
            open(&mut page, tv());
            press(&mut page, act(Act::Show));
            if picked_before {
                pick_tv_file(&mut page);
                assert!(page.manage.devices.page("tv").tv.file.chosen().1);
            }
            press(&mut page, act(Act::Pick));
            let (no, _) = page.manage.devices.page("tv").tv.file.chosen();
            end(&mut page);
            back_to(&mut page, tv());
            press(&mut page, act(Act::Show));
            let late = Act::Picked(no.expect("asked"), vec!["/tmp/A.sltv".into()]);
            press(&mut page, act(late));
            press(&mut page, act(Act::Send));
            let file = &page.manage.devices.page("tv").tv.file;
            assert!(!file.chosen().1 && file.waits().is_none(), "{at}");
        }
    }
}

/// The same for where a signed file goes, and for a signing file.
#[test]
fn a_late_choice_belongs_to_its_own_stretch() {
    let no_admin_for_a_while: Change = |page| {
        demote(page);
        page.fleet.as_mut().unwrap().me.role = Role::Admin;
    };
    let [first, second, third] = STRETCHES;
    let ends = [link_another, first, second, third, no_admin_for_a_while];
    for (at, end) in ends.into_iter().enumerate() {
        let mut page = page(true);
        press(&mut page, exports::Act::Save("e1".into()));
        let no = page.manage.exports.asks().expect("asked");
        end(&mut page);
        page.note = None;
        let place = Some("/tmp/Mine.ipa".into());
        press(&mut page, exports::Act::Place(no, "e1".into(), place));
        assert_eq!(page.manage.exports.waits(), None, "{at}");
        if (1..4).contains(&at) {
            assert_eq!(note(&page), t!("manage_ran_out_before"));
        }
    }

    let mut page = page(true);
    open(&mut page, Area::Files);
    press(&mut page, files::Act::Add(Kind::Tweak));
    let (form, _) = page.manage.files.form().unwrap();
    run_out(&mut page);
    unlock_again(&mut page);
    let late = files::Act::Picked(form, false, vec!["/tmp/Mine.deb".into()]);
    press(&mut page, late);
    assert_eq!(page.manage.files.typed(), Some(("", false)));
}

/// Hears what a job says, as the window would: only its first answer.
async fn hear(page: &mut Server, task: Tasks) {
    let mut said = into_stream(task).expect("something under way");
    while let Some(action) = said.next().await {
        if let Action::Output(message) = action {
            let _ = page.update(message);
            return;
        }
    }
    panic!("it said nothing");
}

/// Its answer was lost, and the server's list has a file of that name: someone else's, for all that anyone can tell.
#[tokio::test]
async fn a_file_whose_answer_was_lost_is_never_said_to_be_there() {
    let folder = stand_in::folder("lost-file");
    let file = folder.join("Mine.deb");
    std::fs::write(&file, b"tweak").unwrap();
    let list = json!({"assets": [{"id": "theirs", "kind": "tweak", "name": "Mine.deb"}]});
    let (origin, serving) = serve(vec![Reply::Dies, say(list)]).await;
    let mut page = page(true);
    open(&mut page, Area::Files);
    press(&mut page, files::Act::Add(Kind::Tweak));
    let (form, _) = page.manage.files.form().unwrap();
    press(&mut page, files::Act::Picked(form, false, vec![file]));
    (page.fake, page.shown) = (false, false);
    page.linked = Some(unlocked(origin));
    let sent = page.update(files::Act::Send.into());
    hear(&mut page, sent).await;
    assert_eq!(note(&page), t!("manage_files_unsure", name = "Mine.deb"));
    assert_eq!(page.manage.files.form(), None);
    // The list is asked for again, for the person to look at.
    let asked = within(serving).await.unwrap();
    assert_eq!(asked[1].line, "GET /api/v1/assets");
    std::fs::remove_dir_all(folder).unwrap();
}

async fn within<T>(work: impl Future<Output = T>) -> T {
    let done = tokio::time::timeout(Duration::from_secs(20), work).await;
    done.expect("in time")
}

/// One on the cable.
fn phone() -> Target {
    Target {
        id: "00000000-1111111111111111".to_owned().into(),
        class: "iPhone",
    }
}

/// A device's screen that asks a stand-in with these replies.
async fn asking(
    device: &str,
    replies: Vec<Reply>,
) -> (Server, tokio::task::JoinHandle<Vec<Asked>>) {
    let (origin, serving) = serve(replies).await;
    let mut page = page(true);
    open(&mut page, Area::Device(device.into()));
    (page.fake, page.shown) = (false, false);
    page.linked = Some(unlocked(origin));
    (page, serving)
}

/// A start that's answered when told to, and when it has been read.
fn started(answer: Value) -> (Reply, Receiver<()>, futures::channel::oneshot::Sender<()>) {
    let ((read, was_read), (go, going)) = (channel(), channel());
    (Reply::Waits(read, going, answer.to_string()), was_read, go)
}

/// The server has one place for this work, and holds it for minutes unless it's told that it's over.
#[tokio::test]
async fn a_lock_ends_a_step_on_the_server_too() {
    let usb: Change = |page| {
        page.manage.devices.page("phone").usb.made_up(phone());
        let _ = page.sure(Sure::PairUsb("phone".into()));
    };
    let link: Change = |page| press(page, devices::Act::Setup("phone".into(), setup::Act::Link));
    let find: Change = |page| press(page, devices::Act::Pair("tv".into(), tv::Act::Find));
    let step = json!({"status": "ok", "enabled": true, "step": "receive", "setupId": "s1", "outcome": "working"});
    let seen = json!({"setupId": "s1", "devices": [{"id": "t1", "name": "Den"}]});
    let cancel = json!({"action": "cancel", "setupId": "s1", "deviceId": "phone"});
    let cancel_tv = json!({"action": "cancel", "setupId": "s1"});
    let cases = [
        // The start is answered before the lock, or only after it.
        ("phone", usb, &step, &cancel, true),
        ("phone", usb, &step, &cancel, false),
        ("phone", link, &step, &cancel, true),
        ("phone", link, &step, &cancel, false),
        ("tv", find, &seen, &cancel_tv, true),
    ];
    let runs = cases.map(|(device, begin, start, cancel, answered)| async move {
        let (start, read, go) = started(start.clone());
        let replies = vec![start, say(json!({"status": "ok"})), Reply::Nothing];
        let (mut page, serving) = asking(device, replies).await;
        begin(&mut page);
        within(read).await.unwrap();
        if answered {
            go.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = page.lock();
        } else {
            let _ = page.lock();
            tokio::time::sleep(Duration::from_millis(200)).await;
            go.send(()).unwrap();
        }
        assert!(!page.unlocked());
        let asked = within(serving).await.unwrap();
        assert_eq!(&asked[1].json(), cancel);
        assert_eq!(
            asked[1].bearer.as_deref(),
            Some(stand_in::token(stand_in::MANAGE).0.as_str())
        );
        assert_eq!(asked[2].line, "DELETE /api/v1/auth/manage");
    });
    futures::future::join_all(runs).await;
}

/// A search that has no answer yet has no ID to cancel: hanging up is what ends it on the server.
#[tokio::test]
async fn a_lock_hangs_up_on_a_search_for_tvs() {
    let ((read, was_read), (over, hung_up)) = (channel(), channel());
    let (mut page, serving) = asking("tv", vec![Reply::Hangs(read, over), Reply::Nothing]).await;
    press(&mut page, devices::Act::Pair("tv".into(), tv::Act::Find));
    within(was_read).await.unwrap();
    let _ = page.lock();
    within(hung_up).await.unwrap();
    let asked = within(serving).await.unwrap();
    assert_eq!(asked[1].line, "DELETE /api/v1/auth/manage");
}

/// When the hour runs out, the server is asked the same. It refuses once its own hour is over.
#[tokio::test]
async fn an_hour_that_ran_out_lets_go_of_a_usb_pairing() {
    let step = json!({"status": "ok", "enabled": true, "step": "receive", "setupId": "s1", "outcome": "working"});
    let (start, read, go) = started(step);
    let (mut page, serving) = asking("phone", vec![start, say(json!({"status": "ok"}))]).await;
    page.manage.devices.page("phone").usb.made_up(phone());
    let _ = page.sure(Sure::PairUsb("phone".into()));
    within(read).await.unwrap();
    page.lock_here();
    go.send(()).unwrap();
    let asked = within(serving).await.unwrap();
    assert_eq!(asked[1].json()["action"], "cancel");

    // The token goes along though its hour is over by this computer's clock, for the server to judge.
    let mut linked = unlocked(crate::server::Origin::loopback(1));
    linked.unlock(stand_in::management(-1));
    assert!(linked.management().is_none());
    assert!(linked.apart().session(Access::Management).is_ok());
}

/// A signed file may hold the server's signing key, and a program's end runs no clean-up.
#[tokio::test]
async fn quitting_leaves_nothing_of_a_signed_file() {
    let _alone = super::signing_tests::SAVING.lock().await;
    let folders = || -> Vec<_> {
        let all = std::fs::read_dir(sidelight_utils::work_dir()).unwrap();
        let names = all.flatten().map(|entry| entry.file_name());
        let ours = |name: &std::ffi::OsString| name.to_string_lossy().starts_with("plume_signed_");
        names.filter(ours).collect()
    };
    let before = folders();
    let left = || {
        folders()
            .iter()
            .filter(|name| !before.contains(name))
            .count()
    };
    let (read, was_read) = channel();
    let (origin, _serving) = serve(vec![Reply::Stalls(read)]).await;
    let mut page = page(true);
    press(&mut page, exports::Act::Save("e1".into()));
    let no = page.manage.exports.asks().unwrap();
    (page.fake, page.shown) = (false, false);
    page.linked = Some(unlocked(origin));
    let place = Some("/tmp/never-saved.ipa".into());
    let _going = page.update(exports::Act::Place(no, "e1".into(), place).into());
    within(was_read).await.unwrap();
    assert_eq!(left(), 1);
    let gone = page.quit().expect("a download");
    let told = gone.recv_timeout(Duration::from_secs(20));
    assert_eq!(told, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    assert_eq!(left(), 0);
    assert!(page.quit().is_none());
}

/// A refusal that a USB pairing got with the old token says nothing about the new one.
#[tokio::test]
async fn a_late_answer_to_a_usb_pairing_leaves_a_new_unlock_alone() {
    let (mut page, serving) = asking("phone", vec![stand_in::refusal(401, "unauthorized")]).await;
    page.manage.devices.page("phone").usb.made_up(phone());
    let pairing = page.sure(Sure::PairUsb("phone".into()));
    within(serving).await.unwrap();
    page.lock_here();
    let linked = page.linked.as_mut().unwrap();
    linked.unlock(stand_in::management(5));
    hear(&mut page, pairing).await;
    assert!(page.unlocked());
    assert!(note(&page).contains(&*t!("manage_ran_out_before")));
}
