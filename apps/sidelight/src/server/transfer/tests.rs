//! A transfer against a stand-in server and stores of the test's own: what it sends, what it leaves alone, and that a
//! lost answer or a quit never turns anything off by itself.
use std::cell::RefCell;

use serde_json::{Value, json};
use sidelight_store::{AppVersion, RefreshDevice, Signer, Waiting};

use super::run::{End, Idle, Original, Plan, Step, begin, while_linked};
use super::subject::{Kind, Stop, Unfit, with_files};
use super::*;
use crate::phone_install::files::tests::zip_of;
use crate::server::api::App;
use crate::server::stand_in::{self, Asked, Reply, refusal, serve};
use crate::server::{Access, Error, Mode, Origin};

const TEAM: &str = "ABCDE12345"; // the test profile's
const TINY: &str = "com.example.tiny";
/// The transfer's own.
const ID: &str = "7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a";

fn installed(original: &str) -> String {
    format!("{original}.{TEAM}")
}

/// Holds an app as a transfer under way does, for the tests of what must leave it alone.
pub(crate) fn hold(data: &Path, udid: &str, installed_id: &str) {
    assert!(start(data, &record(udid, installed_id, Stage::Preparing)).unwrap());
}

fn record(udid: &str, installed_id: &str, stage: Stage) -> Pending {
    Pending {
        id: new_id(),
        udid: udid.into(),
        installed_id: installed_id.into(),
        name: "Tiny".into(),
        device: "Server iPhone".into(),
        origin: "https://sidelight.example.net".into(),
        device_id: "phone".into(),
        since: Utc::now(),
        held_until: Utc::now() + HOLD,
        expires: None,
        kept: None,
        followed: None,
        told: false,
        silent: false,
        files: false,
        assets: Vec::new(),
        resigned: false,
        gone: None,
        unfollowed: None,
        stage,
    }
}

/// The transfer of the app in `stores`, as the person confirmed it, that far.
fn left(data: &Path, udid: &str, stage: Stage) -> Pending {
    let subject = Subject::read(data, udid, &installed(TINY)).unwrap();
    let device = ("phone".into(), "Server iPhone".into());
    let origin = "https://sidelight.example.net".into();
    let mut left = Pending::new(ID.into(), &subject, origin, device);
    left.stage = stage;
    left
}

fn working() -> Stage {
    Stage::Working { job: "job1".into() }
}

/// A signed copy as Auto Refresh keeps one.
fn copy(data: &Path, name: &str, id: &str, more: Value) -> PathBuf {
    let folder = data.join("apps").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut info = json!({"CFBundleIdentifier": id, "CFBundleShortVersionString": "1.2",
        "CFBundleVersion": "7", "CFBundleName": "Tiny", "CFBundleDisplayName": "Tiny"});
    let info = info.as_object_mut().unwrap();
    info.extend(more.as_object().unwrap().clone());
    plist::to_file_xml(folder.join("Info.plist"), &info).unwrap();
    let profile = sidelight_core::test_profile(&[]);
    std::fs::write(folder.join("embedded.mobileprovision"), profile).unwrap();
    folder
}

fn kept(path: PathBuf, id: &str, original: Option<&str>) -> RefreshApp {
    RefreshApp {
        path,
        name: Some("Tiny".into()),
        bundle_id: Some(id.into()),
        scheduled_refresh: Utc::now(),
        resign_owed: false,
        original_bundle_id: original.map(Into::into),
    }
}

fn followed(id: &str, udid: &str) -> FollowedApp {
    FollowedApp {
        id: id.into(),
        udid: udid.into(),
        device_name: "iPhone".into(),
        name: "Tiny".into(),
        original_id: TINY.into(),
        installed_id: installed(TINY),
        team: TEAM.into(),
        signer: Signer::AppleId("someone@example.com".into()),
        options: json!({}),
        installed: AppVersion {
            short: "1.2".into(),
            build: "7".into(),
        },
        ..Default::default()
    }
}

/// Two devices with the same app on both, another app beside it, and both apps followed on both.
fn stores(name: &str) -> (PathBuf, String) {
    let data = stand_in::folder(name);
    let udid = format!("UDID-{name}");
    let other = format!("OTHER-{name}");
    let accounts = data.join("accounts.json");
    AccountStore::empty_at(&accounts).save_sync().unwrap();
    AccountStore::change(&accounts, |store| {
        for udid in [&udid, &other] {
            let tiny = copy(&data, &format!("{udid}-tiny"), &installed(TINY), json!({}));
            let more = copy(
                &data,
                &format!("{udid}-more"),
                "com.example.more",
                json!({}),
            );
            store.add_or_update_refresh_device_sync(RefreshDevice {
                udid: udid.clone(),
                name: "My iPhone".into(),
                account: "someone@example.com".into(),
                apps: vec![
                    kept(tiny, &installed(TINY), Some(TINY)),
                    kept(more, "com.example.more", Some("com.example.more")),
                ],
                is_mac: false,
                remote: Default::default(),
                apple_tv: false,
                tablet: false,
            })?;
        }
        Ok(())
    })
    .unwrap();
    AppUpdates::change(&data.join("app_updates.json"), |list| {
        list.apps = vec![
            followed("a", &udid),
            followed("b", &other),
            followed("c", &udid),
        ];
        list.apps[2].installed_id = "com.example.more".into();
        list.apps[2].original_id = "com.example.more".into();
    })
    .unwrap();
    (data, udid)
}

/// The two stores, as they are on disk.
fn saved(data: &Path) -> (Value, Value) {
    let read =
        |file: &str| serde_json::from_slice(&std::fs::read(data.join(file)).unwrap()).unwrap();
    (read("accounts.json"), read("app_updates.json"))
}

fn library(id: &str) -> Value {
    json!({"id": id, "name": "Tiny", "bundleId": TINY, "version": "1.2", "build": "7",
        "sizeBytes": 5, "uploadedAt": Utc::now(), "addons": []})
}

fn app(id: &str) -> App {
    serde_json::from_value(library(id)).unwrap()
}

fn job(status: &str, code: &str) -> Value {
    json!({"id": "job1", "action": "install", "deviceId": "phone", "appId": "app1",
        "bundleId": TINY, "createdAt": Utc::now(), "status": status, "code": code, "transferId": ID})
}

/// The server's list with `jobs`, and whether it looks after the app.
fn work(jobs: &[Value], managed: Option<bool>) -> Reply {
    let held = managed.map(|auto| {
        json!({"appId": "app1", "deviceId": "phone", "bundleId": TINY, "autoRefresh": auto,
            "installedBundleId": installed(TINY), "transferId": ID,
            "nextRefreshAt": auto.then(|| Utc::now() + Duration::days(5))})
    });
    works(jobs, held.into_iter().collect())
}

fn works(jobs: &[Value], held: Vec<Value>) -> Reply {
    let list = json!({"operations": jobs, "installations": held});
    Reply::Json(200, list.to_string())
}

fn accepted() -> Reply {
    Reply::Json(202, job("queued", "").to_string())
}

fn plan(data: &Path, udid: &str, original: Original) -> Plan {
    Plan {
        id: ID.into(),
        subject: Subject::read(data, udid, &installed(TINY)).unwrap(),
        device: ("phone".into(), "Server iPhone".into()),
        original,
        admin: true,
        upload_limit: 1_000_000,
    }
}

/// A whole transfer, with what the server was asked and each step told.
async fn transferred(data: &Path, plan: Plan, replies: Vec<Reply>) -> (End, Vec<Asked>, String) {
    let (origin, serving) = serve(replies).await;
    let steps = RefCell::new(Vec::new());
    let (_cancel, cancelled) = futures::channel::oneshot::channel();
    let linked = stand_in::linked(origin, Mode::Token);
    let tell = |step: Step| steps.borrow_mut().push(format!("{step:?}"));
    let end = begin(data, &linked, plan, cancelled, tell).await;
    closed(data, &end);
    (end, serving.await.unwrap(), steps.into_inner().join(" "))
}

/// What the window does once it has told the end, and removed the kept copy.
fn closed(data: &Path, end: &End) {
    told(data, ID, end);
    if matches!(end, End::Done(_)) {
        super::end(data, ID).unwrap();
    }
}

fn orders(asked: &[Asked]) -> Vec<&Asked> {
    let posted = |asked: &&Asked| asked.line == "POST /api/v1/operations";
    asked.iter().filter(posted).collect()
}

/// The app is off both lists on that device, and everything else in the two stores is as it was.
fn assert_only_this_app_left(data: &Path, udid: &str, before: (Value, Value)) {
    let (mut accounts, mut updates) = before;
    let phone = accounts.as_object_mut().unwrap();
    let apps = phone
        .values_mut()
        .find_map(|v| v.get_mut(udid)?.get_mut("apps"))
        .unwrap();
    apps.as_array_mut().unwrap().remove(0);
    updates["apps"].as_array_mut().unwrap().remove(0);
    assert_eq!(saved(data), (accounts, updates));
    assert!(pending(data).is_empty());
}

#[tokio::test]
async fn a_transfer_takes_this_app_off_this_device_alone() {
    let (data, udid) = stores("success");
    let before = saved(&data);
    let replies = vec![
        work(&[], None),
        accepted(),
        work(&[job("queued", "")], None),
        work(&[job("running", "")], None),
        work(&[job("succeeded", "")], Some(true)),
    ];
    let plan = plan(&data, &udid, Original::Library(app("app1")));
    let (end, asked, _) = transferred(&data, plan, replies).await;
    let End::Done(settled) = end else {
        panic!("{end:?}")
    };
    assert_eq!(
        (settled.phone.as_str(), settled.kept.len()),
        ("My iPhone", 1)
    );
    let sent = orders(&asked);
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].json(),
        json!({"deviceId": "phone", "action": "install", "appId": "app1", "autoRefresh": true,
            "takeOver": {"installedBundleId": installed(TINY), "teamId": TEAM, "udid": udid,
                "transferId": ID}})
    );
    assert_eq!(sent[0].bearer.as_deref(), Some(&*"a".repeat(64)));
    assert_only_this_app_left(&data, &udid, before);
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn nothing_changes_here_when_the_server_doesnt_do_it() {
    let (data, udid) = stores("refusals");
    let before = saved(&data);
    let go = async |replies| {
        let plan = plan(&data, &udid, Original::Library(app("app1")));
        let (end, asked, _) = transferred(&data, plan, replies).await;
        assert_eq!(saved(&data), before, "{end:?}");
        assert!(pending(&data).is_empty(), "{end:?}: still held");
        assert!(orders(&asked).len() <= 1);
        end
    };
    // Refused once it ran.
    for code in [
        "takeover_device",
        "takeover_team",
        "takeover_identifier",
        "takeover_missing",
        "device_unreachable",
    ] {
        let failed = work(&[job("needs_attention", code)], None);
        let end = go(vec![work(&[], None), accepted(), failed]).await;
        assert!(matches!(end, End::Failed(Some(why)) if why == code));
    }
    // It may have worked: a person has to look.
    let unsure = work(&[job("uncertain", "install_unconfirmed")], Some(true));
    let end = go(vec![work(&[], None), accepted(), unsure]).await;
    assert!(matches!(end, End::Uncertain(Some(_))));
    // Installed, but nobody would refresh it.
    for managed in [None, Some(false)] {
        let done = work(&[job("succeeded", "")], managed);
        let end = go(vec![work(&[], None), accepted(), done]).await;
        assert!(matches!(end, End::NotRefreshed(_)));
    }
    // Refused when asked.
    for (status, code) in [
        (409, "busy"),
        (409, "device_unavailable"),
        (409, "app_conflict"),
        (400, "invalid_option"),
        (404, "device_not_found"),
    ] {
        let end = go(vec![work(&[], None), refusal(status, code)]).await;
        assert!(
            matches!(&end, End::Refused(e) if e.code() == Some(code)),
            "{end:?}"
        );
    }
    let end = go(vec![work(&[], None), refusal(409, "already_managed")]).await;
    assert!(matches!(end, End::AlreadyThere));
    assert!(matches!(
        go(vec![work(&[], Some(true))]).await,
        End::AlreadyThere
    ));
    let end = go(vec![work(&[], None), refusal(401, "unauthorized")]).await;
    assert!(matches!(end, End::LinkEnded { sent: false, .. }));
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn a_lost_answer_is_looked_for_and_never_sent_again() {
    let (data, udid) = stores("lost");
    let before = saved(&data);
    let old = json!({"id": "old", "action": "install", "deviceId": "phone", "appId": "app1",
        "bundleId": TINY, "createdAt": Utc::now(), "status": "succeeded"});
    let old = || [old.clone()];
    let ready = || plan(&data, &udid, Original::Library(app("app1")));
    // Never seen: the earlier operation isn't taken for it.
    let mut replies = vec![work(&old(), None), Reply::Dies];
    replies.extend((0..8).map(|_| work(&old(), None)));
    let (end, asked, steps) = transferred(&data, ready(), replies).await;
    assert!(matches!(end, End::Unconfirmed), "{end:?}");
    assert!(orders(&asked)[0].json()["takeOver"]["transferId"] == ID);
    assert_eq!(orders(&asked).len(), 1);
    assert!(steps.contains("Unsure") && steps.contains("Quiet"));
    assert_eq!(saved(&data), before);
    assert!(pending(&data).is_empty());
    // Seen in the list, with a look or two that gets no answer.
    let [old] = old();
    let replies = vec![
        work(&[old.clone()], None),
        Reply::Dies,
        work(&[old.clone()], None),
        Reply::Dies,
        work(&[old.clone(), job("running", "")], None),
        work(&[old, job("succeeded", "")], Some(true)),
    ];
    let (end, asked, _) = transferred(&data, ready(), replies).await;
    assert!(matches!(end, End::Done(_)), "{end:?}");
    assert_eq!(orders(&asked).len(), 1);
    assert_only_this_app_left(&data, &udid, before);
    std::fs::remove_dir_all(data).unwrap();
}

/// Takes up `left` and does as the window does with its end.
async fn resume(
    data: &Path,
    linked: Option<&crate::server::Linked>,
    left: Pending,
    tell: impl Fn(Step),
) -> Option<End> {
    let end = super::run::resume(data, linked, left, tell).await;
    if let Some(end) = &end {
        closed(data, end);
    }
    end
}

/// What an earlier run left, taken up again with the answers in `replies`.
async fn resumed(data: &Path, left: &Pending, replies: Vec<Reply>) -> (Option<End>, Vec<Asked>) {
    let (origin, serving) = serve(replies).await;
    let mut left = left.clone();
    left.origin = origin.text();
    change(data, |all| all.push(left.clone())).unwrap();
    let linked = stand_in::linked(origin, Mode::Token);
    let end = resume(data, Some(&linked), left, |_| {}).await;
    let asked = all_asked(serving, &end).await;
    (end, asked)
}

/// What the stand-in server was asked, once it has given all its answers.
async fn all_asked(
    serving: tokio::task::JoinHandle<Vec<Asked>>,
    end: &impl std::fmt::Debug,
) -> Vec<Asked> {
    let wait = tokio::time::timeout(std::time::Duration::from_secs(5), serving);
    let asked = wait.await;
    asked
        .unwrap_or_else(|_| panic!("ended without asking the server: {end:?}"))
        .unwrap()
}

#[tokio::test]
async fn a_quit_part_way_is_settled_at_the_next_start() {
    let done = || work(&[job("succeeded", "")], Some(true));
    let gone = || work(&[], Some(true)); // so long ago that the list has dropped it
    for (stage, replies) in [
        (working(), vec![done()]),
        (working(), vec![gone()]),
        (Stage::Sent, vec![done()]),
        (Stage::Sent, vec![gone()]),
        (Stage::Done, vec![gone()]),
    ] {
        let (data, udid) = stores("quit");
        let before = saved(&data);
        let left = left(&data, &udid, stage.clone());
        let (end, asked) = resumed(&data, &left, replies).await;
        assert!(matches!(end, Some(End::Done(_))), "{stage:?}: {end:?}");
        assert!(orders(&asked).is_empty());
        assert_only_this_app_left(&data, &udid, before);
        std::fs::remove_dir_all(data).unwrap();
    }
    // Before the order, nothing had happened. The server isn't even asked.
    let (data, udid) = stores("quit-early");
    let before = saved(&data);
    let left = self::left(&data, &udid, Stage::Preparing);
    assert!(resumed(&data, &left, vec![]).await.0.is_none());
    assert!(pending(&data).is_empty());
    // It failed while Sidelight was closed.
    let left = self::left(&data, &udid, working());
    let failed = work(&[job("needs_attention", "takeover_team")], None);
    let (end, _) = resumed(&data, &left, vec![failed]).await;
    assert!(matches!(end, Some(End::Failed(Some(_)))));
    assert!(pending(&data).is_empty());
    // Linked to nothing, or to another server: it waits for the right one.
    let mut left = self::left(&data, &udid, working());
    change(&data, |all| all.push(left.clone())).unwrap();
    let elsewhere = Origin::parse("https://elsewhere.example.net").unwrap();
    let elsewhere = stand_in::linked(elsewhere, Mode::Token);
    // That's said once.
    for (linked, before) in [(None, false), (Some(&elsewhere), true)] {
        let end = resume(&data, linked, left.clone(), |_| {}).await;
        assert!(matches!(end, Some(End::NoLink { told }) if told == before));
        (left.told, left.silent) = (true, true);
        assert_eq!(pending(&data), std::slice::from_ref(&left));
    }
    assert_eq!(saved(&data), before);
    std::fs::remove_dir_all(data).unwrap();
}

/// The server has the app but a list here can't be written: it stays held, and is taken off once that works, in this run
/// or the next. What was already taken off is still known then, for its copy and reminder.
#[tokio::test]
async fn a_list_that_cant_be_saved_is_tried_again() {
    let (data, udid) = stores("unsaved");
    let before = saved(&data);
    let list = data.join("app_updates.json");
    let good = std::fs::read(&list).unwrap();
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap(); // there, and not readable as a file
    let mut left = record(&udid, &installed(TINY), working());
    left.id = ID.into();
    left.kept = Some(data.join("apps").join(format!("{udid}-tiny")));
    left.followed = Some(mark(&followed("a", &udid)));
    let tries = std::cell::Cell::new(0);
    let tell = |step: Step| {
        let Step::Unsaved(_) = step else { return };
        assert_eq!(pending(&data)[0].stage, Stage::Done);
        assert!(holds_followed(&data, &followed("a", &udid)));
        tries.set(tries.get() + 1);
        if tries.get() == 3 {
            std::fs::remove_dir(&list).unwrap();
            std::fs::write(&list, &good).unwrap();
        }
    };
    // Asked again before each try.
    let done = || work(&[job("succeeded", "")], Some(true));
    let (origin, serving) = serve((0..4).map(|_| done()).collect()).await;
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let linked = stand_in::linked(origin, Mode::Token);
    let end = super::run::resume(&data, Some(&linked), left, tell).await;
    serving.await.unwrap();
    let Some(End::Done(first)) = end else {
        panic!("{end:?}")
    };
    assert_eq!((tries.get(), first.kept.len()), (3, 1));
    // A quit before the window removed the copy: the next run gives the same again.
    let [again] = &pending(&data)[..] else {
        panic!("the record is gone")
    };
    assert!(again.stage == Stage::Saved && !again.holds(Utc::now()));
    let end = resume(&data, None, again.clone(), |_| {}).await;
    assert!(
        matches!(&end, Some(End::Done(settled)) if *settled == first),
        "{end:?}"
    );
    assert_only_this_app_left(&data, &udid, before);
    std::fs::remove_dir_all(data).unwrap();
}

/// Only what this transfer asked for ends it, and only the copy that's on the device counts.
#[tokio::test]
async fn another_install_of_the_same_app_isnt_this_transfer() {
    let (data, udid) = stores("other-job");
    let before = saved(&data);
    let mut ordinary = job("succeeded", "");
    ordinary["id"] = json!("job9");
    ordinary["transferId"] = Value::Null;
    let held = |id: &str, transfer: Value| {
        json!({"appId": "app1", "deviceId": "phone", "bundleId": TINY, "autoRefresh": true,
            "installedBundleId": id, "transferId": transfer})
    };
    let others = [
        held("com.example.tiny.other", Value::Null),
        held(&installed(TINY), Value::Null),
        held(&installed(TINY), json!("cc".repeat(32))),
    ];
    for stage in [Stage::Sent, working()] {
        for other in &others {
            let left = left(&data, &udid, stage.clone());
            let list = || works(&[ordinary.clone()], vec![other.clone()]);
            let (end, _) = resumed(&data, &left, (0..8).map(|_| list()).collect()).await;
            assert!(matches!(end, Some(End::Unconfirmed)), "{end:?}");
            assert!(saved(&data) == before && pending(&data).is_empty());
        }
    }
    // Its own operation, but the server's copy has another identifier.
    let left = left(&data, &udid, Stage::Sent);
    let list = works(&[job("succeeded", "")], vec![others[0].clone()]);
    let (end, _) = resumed(&data, &left, vec![list]).await;
    assert!(matches!(end, Some(End::NotRefreshed(Idle::Replaced))));
    assert_eq!(saved(&data), before);
    std::fs::remove_dir_all(data).unwrap();
}

/// The operation worked, but what counts is what the server has now: this transfer's copy, which it's going to refresh.
#[tokio::test]
async fn only_a_copy_the_server_will_refresh_ends_it_here() {
    let next = json!(Utc::now() + Duration::days(5));
    let held = |transfer: &str, auto: bool, attention: Value, next: &Value| {
        json!({"appId": "app1", "deviceId": "phone", "bundleId": TINY, "autoRefresh": auto,
            "installedBundleId": installed(TINY), "transferId": transfer, "attention": attention,
            "nextRefreshAt": next})
    };
    let paused = |code: Option<&str>| Some(Idle::Paused(code.map(Into::into)));
    let other = "cc".repeat(32);
    let mut unnamed = held(ID, true, Value::Null, &next);
    unnamed.as_object_mut().unwrap().remove("transferId");
    let none = Value::Null;
    for (installation, idle) in [
        (
            held(&other, true, none.clone(), &next),
            Some(Idle::Replaced),
        ),
        (unnamed, Some(Idle::Replaced)),
        (held(ID, false, none.clone(), &none), Some(Idle::Off)),
        (held(ID, true, none.clone(), &none), paused(None)),
        (
            held(ID, true, json!("app_conflict"), &none),
            paused(Some("app_conflict")),
        ),
        (
            held(ID, true, json!("target_changed"), &none),
            paused(Some("target_changed")),
        ),
        // Its next time stays planned, though nothing runs then.
        (
            held(ID, true, json!("target_changed"), &next),
            paused(Some("target_changed")),
        ),
        // Tried again by itself.
        (held(ID, true, json!("worker_unavailable"), &next), None),
        (held(ID, true, none.clone(), &next), None),
    ] {
        // With its operation in the list, and with only the installation left of it.
        for jobs in [vec![job("succeeded", "")], vec![]] {
            if jobs.is_empty() && idle == Some(Idle::Replaced) {
                continue; // nothing there is this transfer's: looked for until it's given up
            }
            let (data, udid) = stores("now-there");
            let before = saved(&data);
            let left = left(&data, &udid, working());
            let list = works(&jobs, vec![installation.clone()]);
            let (end, _) = resumed(&data, &left, vec![list]).await;
            match (&idle, end) {
                (None, Some(End::Done(_))) => assert_only_this_app_left(&data, &udid, before),
                (Some(idle), Some(End::NotRefreshed(why))) if why == *idle => {
                    assert_eq!(saved(&data), before);
                }
                (_, end) => panic!("{installation}: {end:?}"),
            }
            std::fs::remove_dir_all(data).unwrap();
        }
    }
}

/// Followed again from another place: the entry keeps its ID, and the file may say the same version.
#[tokio::test]
async fn an_app_followed_anew_meanwhile_stays() {
    let end_of = async |generation: &str, edit: fn(&mut FollowedApp)| {
        let (data, udid) = stores("followed-anew");
        let list = data.join("app_updates.json");
        let change = |edit: &dyn Fn(&mut FollowedApp)| {
            AppUpdates::change(&list, |list| edit(&mut list.apps[0])).unwrap();
        };
        change(&|app| {
            app.generation = generation.into();
            app.page = "publisher/original".into();
        });
        AccountStore::change(&data.join("accounts.json"), |store| {
            let ours = |app: &RefreshApp| is_kept(app, &installed(TINY));
            crate::refresh::take_off(store, &udid, ours).map(|_| ())
        })
        .unwrap();
        let left = left(&data, &udid, working());
        let subject = Subject::read(&data, &udid, &installed(TINY)).unwrap();
        change(&edit);
        let before = saved(&data);
        let now = Subject::read(&data, &udid, &installed(TINY)).unwrap();
        let done = work(&[job("succeeded", "")], Some(true));
        let (end, _) = resumed(&data, &left, vec![done]).await;
        let unchanged = saved(&data) == before;
        std::fs::remove_dir_all(data).unwrap();
        match end {
            // An order not sent yet isn't sent for it either.
            Some(End::BothHave) => assert!(unchanged && !now.same(&subject)),
            Some(End::Done(_)) => assert!(!unchanged && now.same(&subject)),
            end => panic!("{end:?}"),
        }
        unchanged
    };
    assert!(end_of("", |app| app.page = "publisher/replacement".into()).await);
    assert!(end_of("one", |app| app.generation = "two".into()).await);
    // The page moved, or a look noted something: still the same copy.
    let looked: fn(&mut FollowedApp) = |app| {
        app.page = "publisher/renamed".into();
        app.checked_at = Some(Utc::now());
    };
    assert!(!end_of("one", looked).await);
}

/// The link is given up here while the server is at work, and the server never hears of it: nothing more is asked with the
/// old token, and the outcome waits for a new link.
#[tokio::test]
async fn unlinking_here_stops_the_asking_and_keeps_the_record() {
    let (data, udid) = stores("unlinked");
    let before = saved(&data);
    let (origin, serving) = serve(vec![
        work(&[job("running", "")], None),
        work(&[job("succeeded", "")], Some(true)),
    ])
    .await;
    let mut left = left(&data, &udid, working());
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let mut linked = stand_in::linked(origin, Mode::Token);
    let (unlink, unlinked) = futures::channel::oneshot::channel();
    let unlink = std::cell::Cell::new(Some(unlink));
    let asked = RefCell::new(Vec::new());
    let tell = |step: Step| {
        asked.borrow_mut().push(format!("{step:?}"));
        if let Some(unlink) = unlink.take() {
            unlink.send(()).unwrap();
        }
    };
    let work = super::run::resume(&data, Some(&linked), left.clone(), tell);
    let end = while_linked(&data, &linked.record, ID, unlinked, work, |_| {}).await;
    assert_eq!(asked.take(), ["Working"]);
    told(&data, ID, end.as_ref().unwrap());
    assert!(
        matches!(end, Some(End::LinkEnded { sent: true, .. })),
        "{end:?}"
    );
    let [waits] = &pending(&data)[..] else {
        panic!("the record is gone")
    };
    assert!(waits.told && waits.stage == working() && saved(&data) == before);
    assert!(!serving.is_finished(), "asked again after the unlink");

    // A new link finds out. Nobody gives that one up: the page's end of it just goes.
    linked.record.id = "22".repeat(32);
    let (unlink, unlinked) = futures::channel::oneshot::channel();
    drop(unlink);
    let work = resume(&data, Some(&linked), waits.clone(), |_| {});
    let end = while_linked(&data, &linked.record, ID, unlinked, work, |_| {}).await;
    assert!(matches!(end, Some(End::Done(_))), "{end:?}");
    serving.await.unwrap();
    assert_only_this_app_left(&data, &udid, before);

    // Before the order there's nothing to find out, and once both lists are saved no link is needed.
    for (stage, sent) in [
        (Stage::Preparing, Some(false)),
        (Stage::Done, Some(true)),
        (Stage::Saved, None),
    ] {
        let (data, udid) = stores("unlinked-otherwise");
        let left = self::left(&data, &udid, stage);
        change(&data, |all| all.push(left)).unwrap();
        let (unlink, unlinked) = futures::channel::oneshot::channel();
        unlink.send(()).unwrap();
        let never = std::future::pending();
        let end = while_linked(&data, &linked.record, ID, unlinked, never, |_| {}).await;
        match (end, sent) {
            (Some(End::LinkEnded { sent, .. }), Some(expected)) => {
                assert!(sent == expected && pending(&data).is_empty() != sent);
            }
            (Some(End::Done(_)), None) => {}
            (end, _) => panic!("{end:?}"),
        }
        std::fs::remove_dir_all(data).unwrap();
    }
    std::fs::remove_dir_all(data).unwrap();
}

/// What couldn't be removed stays noted, for the next start. It holds nothing, and is given up after a week.
#[test]
fn what_cant_be_removed_is_kept_for_later() {
    let data = stand_in::folder("untidy");
    let mut done = record("U1", &installed(TINY), Stage::Done);
    change(&data, |all| all.push(done.clone())).unwrap();
    let app = kept(data.join("apps").join("tiny"), &installed(TINY), None);
    let more = kept(data.join("apps").join("more"), "com.example.more", None);
    let gone = Settled {
        phone: "My iPhone".into(),
        kept: vec![app.clone(), more],
    };
    told(&data, &done.id, &End::Done(gone.clone()));
    assert!(untidy(&data) == [(done.id.clone(), gone)]);
    assert!(!holds_kept(&data, "U1", &app) && !holds_install(&data, "U1", &installed(TINY)));

    tidied(&data, &done.id, vec![app.clone()]);
    let [(_, left)] = &untidy(&data)[..] else {
        panic!("forgotten")
    };
    assert!(left.phone == "My iPhone" && left.kept == [app.clone()]);
    tidied(&data, &done.id, vec![]);
    assert!(pending(&data).is_empty());

    done.stage = Stage::Tidying;
    done.since = Utc::now() - Duration::days(8);
    change(&data, |all| all.push(done.clone())).unwrap();
    tidied(&data, &done.id, vec![app]);
    assert!(pending(&data).is_empty());
    std::fs::remove_dir_all(data).unwrap();
}

/// Installed again here before the answer came: that's another copy than the one the person let go of.
#[tokio::test]
async fn an_app_replaced_here_meanwhile_stays() {
    type Edit = fn(&Path, &str);
    let another_copy: Edit = |data, udid| {
        AccountStore::change(&data.join("accounts.json"), |store| {
            let mut phone = store.get_refresh_device(udid).unwrap().clone();
            phone.apps[0].path = data.join("apps").join("new");
            store.add_or_update_refresh_device_sync(phone)
        })
        .unwrap();
    };
    let another_version: Edit = |data, _| {
        AppUpdates::change(&data.join("app_updates.json"), |list| {
            list.apps[0].installed.short = "2.0".into();
        })
        .unwrap();
    };
    let another_entry: Edit = |data, _| {
        AppUpdates::change(&data.join("app_updates.json"), |list| {
            list.apps[0].id = "new".into();
        })
        .unwrap();
    };
    for edit in [another_copy, another_version, another_entry] {
        let (data, udid) = stores("replaced");
        let left = left(&data, &udid, working());
        edit(&data, &udid);
        let before = saved(&data);
        let done = work(&[job("succeeded", "")], Some(true));
        let (end, _) = resumed(&data, &left, vec![done]).await;
        assert!(matches!(end, Some(End::BothHave)), "{end:?}");
        assert!(saved(&data) == before && pending(&data).is_empty());
        std::fs::remove_dir_all(data).unwrap();
    }
    // What a look at its page or a refresh notes isn't a new install, and one gone already is fine.
    let (data, udid) = stores("noted");
    let left = left(&data, &udid, working());
    AppUpdates::change(&data.join("app_updates.json"), |list| {
        list.apps[0].checked_at = Some(Utc::now());
        list.apps[0].last_tag = "v9".into();
    })
    .unwrap();
    AccountStore::change(&data.join("accounts.json"), |store| {
        let gone = |app: &RefreshApp| is_kept(app, &installed(TINY));
        crate::refresh::take_off(store, &udid, gone).map(|_| ())
    })
    .unwrap();
    let done = work(&[job("succeeded", "")], Some(true));
    let (end, _) = resumed(&data, &left, vec![done]).await;
    assert!(matches!(end, Some(End::Done(_))), "{end:?}");
    assert_eq!(
        AppUpdates::load(&data.join("app_updates.json")).apps.len(),
        2
    );
    std::fs::remove_dir_all(data).unwrap();
}

/// However old, the server is asked before a transfer is given up, and one it has is finished.
#[tokio::test]
async fn an_old_transfer_is_asked_about_before_its_given_up() {
    let old = |data: &Path, udid: &str, stage| {
        let mut left = left(data, udid, stage);
        left.since = Utc::now() - Duration::days(8);
        left.held_until = left.since + HOLD;
        left
    };
    let done = || work(&[job("succeeded", "")], Some(true));
    for (stage, replies) in [
        (Stage::Done, vec![done()]),
        (Stage::Sent, vec![done()]),
        (working(), vec![Reply::Dies, done()]),
    ] {
        let (data, udid) = stores("old");
        let before = saved(&data);
        let (end, _) = resumed(&data, &old(&data, &udid, stage.clone()), replies).await;
        assert!(matches!(end, Some(End::Done(_))), "{stage:?}: {end:?}");
        assert_only_this_app_left(&data, &udid, before);
        std::fs::remove_dir_all(data).unwrap();
    }
    // No answer, or no link to ask through: the person is told.
    let (data, udid) = stores("old-silent");
    let before = saved(&data);
    let left = old(&data, &udid, working());
    let silent = (0..8).map(|_| Reply::Dies).collect();
    let (end, asked) = resumed(&data, &left, silent).await;
    assert!(matches!(end, Some(End::Unconfirmed)) && asked.len() == 8);
    let end = resume(&data, None, left, |_| {}).await;
    assert!(matches!(end, Some(End::Unconfirmed)));
    assert!(pending(&data).is_empty() && saved(&data) == before);
    std::fs::remove_dir_all(data).unwrap();
}

/// The link ends after the order: nobody knows how it went, until there's a link to that server again.
#[tokio::test]
async fn a_new_link_to_the_same_server_finds_out() {
    let (data, udid) = stores("link-ended");
    let before = saved(&data);
    let ready = plan(&data, &udid, Original::Library(app("app1")));
    let (origin, serving) = serve(vec![
        work(&[], None),
        accepted(),
        refusal(401, "unauthorized"),
        work(&[job("succeeded", "")], Some(true)),
    ])
    .await;
    let mut linked = stand_in::linked(origin, Mode::Token);
    let (_cancel, cancelled) = futures::channel::oneshot::channel();
    let end = begin(&data, &linked, ready, cancelled, |_| {}).await;
    closed(&data, &end);
    let End::LinkEnded { record, sent: true } = end else {
        panic!("{end:?}")
    };
    assert_eq!(*record, linked.record);
    let [left] = &pending(&data)[..] else {
        panic!("the record is gone")
    };
    assert!(left.told && left.stage == working() && saved(&data) == before);
    linked.record.id = "22".repeat(32);
    let end = resume(&data, Some(&linked), left.clone(), |_| {}).await;
    assert!(matches!(end, Some(End::Done(_))), "{end:?}");
    serving.await.unwrap();
    assert_only_this_app_left(&data, &udid, before);
    std::fs::remove_dir_all(data).unwrap();
}

/// A second transfer doesn't make an earlier one, whose outcome isn't known, disappear.
#[test]
fn an_unsettled_transfer_outlives_a_new_one() {
    let data = stand_in::folder("unsettled");
    let mut first = record("U1", &installed(TINY), working());
    change(&data, |all| all.push(first.clone())).unwrap();
    let second = record("U1", &installed(TINY), Stage::Preparing);
    assert!(!start(&data, &second).unwrap());
    first.held_until = Utc::now() - Duration::minutes(1);
    save(&data, &first).unwrap();
    assert!(start(&data, &second).unwrap());
    assert_eq!(pending(&data), [first, second]);
    std::fs::remove_dir_all(data).unwrap();
}

#[test]
fn a_hold_is_for_one_app_on_one_device_and_ends() {
    let data = stand_in::folder("hold");
    hold(&data, "U1", &installed(TINY));
    let app = kept(PathBuf::new(), &installed(TINY), None);
    assert!(holds_kept(&data, "U1", &app));
    assert!(holds_followed(&data, &followed("a", "U1")));
    assert!(!holds_kept(&data, "U2", &app));
    assert!(!holds_followed(&data, &followed("a", "U2")));
    let other = kept(PathBuf::new(), "com.example.more", None);
    assert!(!holds_kept(&data, "U1", &other));
    // An entry of an old version names no ID: its copy does.
    let mut old = kept(copy(&data, "old", &installed(TINY), json!({})), "", None);
    old.bundle_id = None;
    assert!(holds_kept(&data, "U1", &old));
    // A second transfer of the same app waits for the first.
    let again = record("U1", &installed(TINY), Stage::Preparing);
    assert!(!start(&data, &again).unwrap());

    // Nor is anything installed here under its identifier meanwhile, whatever app that is. The same app beside it may be.
    let id = installed(TINY);
    assert!(holds_install(&data, "U1", &id) && holds_install(&data, "U1", &id.to_uppercase()));
    assert!(!holds_install(&data, "U1", TINY) && !holds_install(&data, "U2", &id));

    let mut held = record("U1", &installed(TINY), working());
    let now = Utc::now();
    assert!(held.holds(now - Duration::seconds(5)), "a clock corrected");
    assert!(held.holds(now) && held.holds(now + Duration::minutes(119)));
    assert!(!held.holds(now + Duration::minutes(121)));
    assert!(!held.holds(now - Duration::hours(1)), "a clock set back");
    // Not for ever either once the server has it: it may never answer again. Off the lists, there's nothing to hold.
    let done = record("U1", &installed(TINY), Stage::Done);
    assert!(done.holds(now) && !done.holds(now + Duration::minutes(121)));
    assert!(!record("U1", &installed(TINY), Stage::Saved).holds(now));
    // About to stop working, and the server can't be asked: it gets an hour from the order on, then Auto Refresh goes
    // first. An update still waits.
    end(&data, &pending(&data)[0].id).unwrap();
    held.expires = Some(now + Duration::hours(2));
    (held.silent, held.since) = (true, now - Duration::minutes(61));
    held.held_until = held.since + HOLD;
    let holds = |held: &Pending| {
        save(&data, held).unwrap();
        assert!(holds_followed(&data, &followed("a", "U1")));
        holds_kept(&data, "U1", &app)
    };
    assert!(!holds(&held));
    let but = |edit: fn(&mut Pending)| {
        let mut held = held.clone();
        edit(&mut held);
        holds(&held)
    };
    assert!(but(|p| p.silent = false), "the server answers");
    assert!(but(|p| p.stage = Stage::Preparing), "no order yet");
    assert!(but(|p| p.since += Duration::minutes(5)));
    assert!(but(|p| p.expires = Some(Utc::now() + Duration::hours(4))));
    // At work when last heard, which may still go on.
    assert!(but(
        |p| p.held_until = Utc::now() + HOLD - Duration::minutes(40)
    ));
    assert!(!but(
        |p| p.held_until = Utc::now() + HOLD - Duration::minutes(46)
    ));
    // Damaged: nothing is held for ever by a file nobody can read.
    std::fs::write(data.join(FILE), "{").unwrap();
    assert!(!holds_kept(&data, "U1", &app));
    // The next one writes over it, so a copy is kept.
    hold(&data, "U1", &installed(TINY));
    assert_eq!(pending(&data).len(), 1);
    assert_eq!(std::fs::read(data.join(DAMAGED)).unwrap(), b"{");
    std::fs::remove_dir_all(data).unwrap();
}

/// The hold runs out only while the server says nothing. Once it says that it's at work, the app is held again.
#[tokio::test]
async fn the_app_stays_held_while_the_server_is_at_work() {
    let (data, udid) = stores("late");
    let before = saved(&data);
    let (origin, serving) = serve(vec![
        Reply::Dies,
        work(&[job("running", "")], None),
        work(&[job("succeeded", "")], Some(true)),
    ])
    .await;
    let mut left = left(&data, &udid, working());
    left.held_until = Utc::now() - Duration::minutes(1);
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let linked = stand_in::linked(origin, Mode::Token);
    let seen = RefCell::new(Vec::new());
    let tell = |step: Step| {
        let held = holds_followed(&data, &followed("a", &udid));
        seen.borrow_mut().push(format!("{step:?} {held}"));
    };
    let end = resume(&data, Some(&linked), left, tell).await;
    serving.await.unwrap();
    assert!(matches!(end, Some(End::Done(_))), "{end:?}");
    assert_eq!(seen.into_inner(), ["Lapsed false", "Working true"]);
    assert_only_this_app_left(&data, &udid, before);
    std::fs::remove_dir_all(data).unwrap();
}

/// The app is about to stop working. As long as the server says it's at work, nothing here signs over it.
#[tokio::test]
async fn a_server_at_work_goes_before_the_expiry() {
    let (data, udid) = stores("near");
    let (origin, serving) = serve(vec![
        Reply::Dies,
        work(&[job("running", "")], None),
        Reply::Dies,
        work(&[job("queued", "")], None),
        work(&[job("succeeded", "")], Some(true)),
    ])
    .await;
    let mut left = left(&data, &udid, working());
    left.since = Utc::now() - Duration::minutes(90);
    left.held_until = left.since + HOLD;
    left.expires = Some(Utc::now() + Duration::hours(1));
    left.silent = true; // from an earlier run, and out of date
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let linked = stand_in::linked(origin, Mode::Token);
    let app = kept(PathBuf::new(), &installed(TINY), None);
    let seen = RefCell::new(Vec::new());
    let tell = |step: Step| {
        let held = holds_kept(&data, &udid, &app);
        seen.borrow_mut().push(format!("{step:?} {held}"));
    };
    let end = resume(&data, Some(&linked), left, tell).await;
    serving.await.unwrap();
    assert!(matches!(end, Some(End::Done(_))), "{end:?}");
    assert_eq!(
        seen.into_inner(),
        ["Silent false", "Working true", "Silent true", "Queued true"]
    );
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn a_refresh_already_running_is_waited_for() {
    let (data, udid) = stores("turn");
    let running = busy::hold(&udid, Holder::Pass).unwrap();
    let ready = plan(&data, &udid, Original::Library(app("app1")));
    let (end, asked, _) = transferred(&data, ready.clone(), vec![]).await;
    assert!(matches!(end, End::Busy) && asked.is_empty(), "{end:?}");
    assert!(pending(&data).is_empty());
    // It ends while the transfer waits.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(running);
    });
    let replies = vec![work(&[], None), refusal(409, "busy")];
    let (end, ..) = transferred(&data, ready, replies).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");
    assert_eq!(busy::holder(&udid), None, "quitting isn't held up");
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn an_app_changed_meanwhile_isnt_sent() {
    let (data, udid) = stores("changed");
    let ready = plan(&data, &udid, Original::Library(app("app1")));
    AppUpdates::change(&data.join("app_updates.json"), |list| {
        list.apps[0].installed.short = "1.3".into();
    })
    .unwrap();
    let (end, asked, _) = transferred(&data, ready, vec![work(&[], None)]).await;
    assert!(matches!(end, End::Changed) && orders(&asked).is_empty());
    // What App Updates notes at every look isn't a change.
    let ready = plan(&data, &udid, Original::Library(app("app1")));
    AppUpdates::change(&data.join("app_updates.json"), |list| {
        list.apps[0].checked_at = Some(Utc::now());
        list.apps[0].waiting = Some(Waiting::default());
    })
    .unwrap();
    let replies = vec![work(&[], None), refusal(409, "busy")];
    let (end, ..) = transferred(&data, ready, replies).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn cancelled_before_the_order_nothing_is_left() {
    let (data, udid) = stores("cancel");
    let before = saved(&data);
    let _running = busy::hold(&udid, Holder::Pass).unwrap();
    let (cancel, cancelled) = futures::channel::oneshot::channel();
    cancel.send(()).unwrap();
    let nowhere = Origin::parse("https://sidelight.example.net").unwrap();
    let linked = stand_in::linked(nowhere, Mode::Token);
    let ready = plan(&data, &udid, Original::Library(app("app1")));
    let end = begin(&data, &linked, ready, cancelled, |_| {}).await;
    assert!(matches!(end, End::Cancelled), "{end:?}");
    assert!(pending(&data).is_empty() && saved(&data) == before);
    std::fs::remove_dir_all(data).unwrap();
}

/// An app file with these entries beside its Info.plist.
fn ipa(at: &Path, id: &str, version: &str, more: &[&str]) -> String {
    let mut info = Vec::new();
    let keys = json!({"CFBundleIdentifier": id, "CFBundleShortVersionString": version,
        "CFBundleVersion": "7", "CFBundleName": "Tiny", "CFBundleExecutable": "Tiny"});
    plist::to_writer_xml(&mut info, &keys).unwrap();
    let names: Vec<String> = more
        .iter()
        .map(|m| format!("Payload/Tiny.app/{m}"))
        .collect();
    let mut entries: Vec<(&str, &[u8])> = vec![("Payload/Tiny.app/Info.plist", &info)];
    entries.extend(names.iter().map(|name| (name.as_str(), &b"x"[..])));
    let bytes = zip_of(&entries);
    std::fs::write(at, &bytes).unwrap();
    hex::encode(sidelight_utils::self_update::checksum(&mut bytes.as_slice()).unwrap())
}

fn apps(all: &[Value]) -> Reply {
    Reply::Json(200, json!({"apps": all}).to_string())
}

#[tokio::test]
async fn a_picked_original_goes_to_the_library_once_and_only_from_an_admin() {
    let (data, udid) = stores("picked");
    let file = data.join("Tiny.ipa");
    let sum = ipa(&file, TINY, "1.2", &[]);
    let ready = |admin| Plan {
        admin,
        ..plan(&data, &udid, Original::File(file.clone()))
    };
    let refused = || refusal(409, "busy");
    let there = || apps(&[library(&sum)]);
    // Added, and already there under the same checksum, for a user too.
    let added = Reply::Json(201, library(&sum).to_string());
    let duplicate = refusal(409, "duplicate");
    for (admin, replies, uploads) in [
        (true, vec![apps(&[]), added, work(&[], None), refused()], 1),
        (true, vec![there(), work(&[], None), refused()], 0),
        (false, vec![there(), work(&[], None), refused()], 0),
        (
            true,
            vec![apps(&[]), duplicate, there(), work(&[], None), refused()],
            1,
        ),
        (
            true,
            vec![apps(&[]), Reply::Dies, there(), work(&[], None), refused()],
            1,
        ),
    ] {
        let (end, asked, _) = transferred(&data, ready(admin), replies).await;
        assert!(matches!(end, End::Refused(_)), "{end:?}");
        let sent = asked
            .iter()
            .filter(|a| a.line.starts_with("POST /api/v1/apps"));
        assert_eq!(sent.count(), uploads);
        assert_eq!(orders(&asked)[0].json()["appId"], json!(sum));
    }
    let (end, asked, _) = transferred(&data, ready(false), vec![apps(&[])]).await;
    assert!(matches!(end, End::AskAdmin) && asked.len() == 1);
    // The library's limit is known before anything is sent.
    let small = Plan {
        upload_limit: 10,
        ..ready(true)
    };
    let (end, asked, _) = transferred(&data, small, vec![apps(&[])]).await;
    assert!(matches!(end, End::TooLarge(10)) && asked.len() == 1);

    let subject = ready(true).subject;
    let check = |id: &str, version: &str| {
        let other = data.join("Other.ipa");
        ipa(&other, id, version, &[]);
        subject.check(&other).unwrap_err()
    };
    assert_eq!(check("com.example.more", "1.2"), Unfit::OtherApp);
    assert_eq!(
        check(&installed(TINY), "1.2"),
        Unfit::OtherApp,
        "a signed copy"
    );
    assert_eq!(check(TINY, "1.3"), Unfit::OtherVersion("1.3".into()));
    std::fs::write(data.join("Other.ipa"), "no").unwrap();
    let unfit = subject.check(&data.join("Other.ipa")).unwrap_err();
    assert_eq!(unfit, Unfit::NotAnApp);

    // The installed file's checksum is known: the same version of another file won't do.
    let known = |app: &mut FollowedApp| {
        (app.checksummed, app.last_sha256) = (true, sum.clone());
        app.last_version = Some(app.installed.clone());
    };
    let subject = with_options(&data, &udid, known).unwrap();
    ipa(&data.join("Other.ipa"), TINY, "1.2", &["more"]);
    let unfit = subject.check(&data.join("Other.ipa")).unwrap_err();
    assert_eq!(unfit, Unfit::OtherFile);
    assert_eq!(subject.check(&file), Ok(sum));
    std::fs::remove_dir_all(data).unwrap();
}

/// The followed source has the installed version beside a newer one: that very file is fetched and checked.
#[tokio::test]
async fn the_original_comes_from_its_source_with_its_checksum() {
    // Only test builds read a source from this computer.
    if option_env!("SIDELIGHT_TEST_SWITCHES").is_none() {
        return;
    }
    let (data, udid) = stores("source");
    let file = data.join("Tiny.ipa");
    let sum = ipa(&file, TINY, "1.2", &[]);
    let bytes = std::fs::read(&file).unwrap();
    let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", web.local_addr().unwrap());
    let version = |version: &str, sum: &str| {
        json!({"version": version, "buildVersion": "7", "date": "2026-12-01", "size": bytes.len(),
            "downloadURL": format!("{at}/Tiny.ipa"), "sha256": sum})
    };
    let source = json!({"name": "Source", "apps": [{"name": "Tiny", "bundleIdentifier": TINY,
        "versions": [version("1.3", &"cc".repeat(32)), version("1.2", &sum)]}]});
    let (source, app_file) = (source.to_string().into_bytes(), bytes.clone());
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        loop {
            let (stream, _) = web.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
            }
            let body = match head.contains("/Tiny.ipa") {
                true => &app_file,
                false => &source,
            };
            let length = body.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n");
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        }
    });
    let list = data.join("app_updates.json");
    AppUpdates::change(&list, |list| {
        let app = &mut list.apps[0];
        app.source = format!("{at}/source.json");
        (app.checksummed, app.last_sha256) = (true, sum.clone());
        app.last_version = Some(app.installed.clone());
    })
    .unwrap();
    let ready = plan(&data, &udid, Original::Place);
    assert_eq!(ready.subject.sha256.as_ref(), Some(&sum));
    let replies = vec![
        apps(&[library(&sum)]),
        work(&[], None),
        refusal(409, "busy"),
    ];
    let (end, asked, _) = transferred(&data, ready, replies).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");
    assert_eq!(orders(&asked)[0].json()["appId"], json!(sum));
    let left = std::fs::read_dir(downloads(&data)).unwrap().count();
    assert_eq!(left, 0, "the download goes once it's in the library");
    // The recorded checksum isn't offered any more: a person has to pick the file.
    AppUpdates::change(&list, |list| list.apps[0].last_sha256 = "dd".repeat(32)).unwrap();
    let ready = plan(&data, &udid, Original::Place);
    let (end, asked, _) = transferred(&data, ready, vec![]).await;
    assert!(matches!(end, End::NeedsFile(None)) && asked.is_empty());
    std::fs::remove_dir_all(data).unwrap();
}

fn with_options(
    data: &Path,
    udid: &str,
    edit: impl FnOnce(&mut FollowedApp),
) -> Result<Subject, Stop> {
    let list = data.join("app_updates.json");
    AppUpdates::change(&list, |list| {
        list.apps[0] = followed("a", udid);
        edit(&mut list.apps[0]);
    })
    .unwrap();
    Subject::read(data, udid, &list_id(&list, udid))
}

fn list_id(list: &Path, udid: &str) -> String {
    let list = AppUpdates::load(list);
    let app = list.apps.iter().find(|a| a.udid == udid).unwrap();
    app.installed_id.clone()
}

#[test]
fn recorded_options_are_carried_over_or_named() {
    let (data, udid) = stores("options");
    let icon = data.join("icon.png");
    let tweak = data.join("Tweak.dylib");
    std::fs::write(&icon, "").unwrap();
    std::fs::write(&tweak, "").unwrap();
    let photo = data.join("icon.jpg"); // the server takes only PNG
    std::fs::write(&photo, "").unwrap();
    let features = json!({"support_minimum_os_version": true, "support_file_sharing": true,
        "support_ipad_fullscreen": true, "support_game_mode": true, "support_pro_motion": true,
        "support_liquid_glass": true, "support_ellekit": true, "remove_url_schemes": true});
    let subject = with_options(&data, &udid, |app| {
        app.typed_version = Some("9.9".into());
        app.options = json!({"custom_name": "Games", "features": features,
            "embedding": {"single_profile": true}, "custom_icon": icon, "tweaks": [tweak],
            "removed_addons": ["Z.appex", "Gone.appex", "A.appex"]});
    })
    .unwrap();
    let mut library = app("app1");
    library.addons = Some(["B.appex", "A.appex", "Z.appex"].map(str::to_owned).into());
    let files: Vec<Kind> = subject.files.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(files, [Kind::Icon, Kind::Tweak]);
    let ids = [(Kind::Icon, "i1".into()), (Kind::Tweak, "t1".into())];
    let options = with_files(subject.options(&library).unwrap(), &ids);
    assert_eq!(
        serde_json::to_value(&options).unwrap(),
        json!({"name": "Games", "version": "9.9", "olderVersions": true, "fileSharing": true,
            "ipadFullScreen": true, "gameMode": true, "proMotion": true, "liquidGlass": true,
            "ellekit": true, "singleProfile": true, "removedAddons": ["A.appex", "Z.appex"],
            "iconId": "i1", "tweaks": ["t1"]})
    );
    // The library doesn't know the file's add-ons.
    library.addons = None;
    assert_eq!(subject.options(&library), Err(Stop::Addons));

    let stop = |edit: &dyn Fn(&mut FollowedApp)| with_options(&data, &udid, edit).unwrap_err();
    let own = |app: &mut FollowedApp| app.signer = Signer::Certificate("1".into());
    assert_eq!(stop(&own), Stop::Certificate);
    for (options, why) in [
        (json!({"mode": "Adhoc"}), Stop::NotSigned),
        (json!({"mode": "None"}), Stop::NotSigned),
        (json!({"app": "SideStore"}), Stop::Key),
        (json!({"app": "LiveContainer"}), Stop::Profiles),
        (json!({"custom_name": "x".repeat(61)}), Stop::Name),
        (json!({"custom_name": " Games"}), Stop::Name),
        (
            json!({"custom_icon": "/nowhere/own.png"}),
            Stop::FileGone("own.png".into()),
        ),
        (
            json!({"custom_icon": photo}),
            Stop::FileGone("icon.jpg".into()),
        ),
    ] {
        assert_eq!(stop(&|app| app.options = options.clone()), why, "{options}");
    }
    let one = json!({"app": "LiveContainer", "embedding": {"single_profile": true}});
    assert!(with_options(&data, &udid, |app| app.options = one).is_ok());
    // A recorded name goes along even if the library's is the same: it changes more than the name shown.
    let named = json!({"custom_name": "Tiny"});
    let subject = with_options(&data, &udid, |app| app.options = named).unwrap();
    let options = subject.options(&self::app("app1")).unwrap();
    assert_eq!(options["name"], "Tiny");
    let typed = |app: &mut FollowedApp| app.typed_version = Some("1 2".into());
    assert_eq!(stop(&typed), Stop::Version);
    std::fs::remove_dir_all(data).unwrap();
}

/// Only an identifier the server wouldn't choose itself is sent, so the app isn't installed beside itself.
#[test]
fn a_typed_identifier_is_kept() {
    let (data, udid) = stores("identifier");
    AccountStore::change(&data.join("accounts.json"), |store| {
        store.remove_refresh_device_sync(&udid)
    })
    .unwrap();
    for (id, sent) in [
        (installed(TINY), Value::Null),
        ("com.mine.tiny".to_owned(), json!("com.mine.tiny")),
        (TINY.to_owned(), json!(TINY)),
    ] {
        let subject = with_options(&data, &udid, |app| app.installed_id = id.clone()).unwrap();
        let options = subject.options(&app("app1")).unwrap();
        assert_eq!(options.get("identifier").unwrap_or(&Value::Null), &sent);
        assert!(subject.kept.is_none());
    }
    std::fs::remove_dir_all(data).unwrap();
}

#[test]
fn an_app_without_a_record_is_read_from_its_signed_copy() {
    let (data, udid) = stores("copy");
    std::fs::remove_file(data.join("app_updates.json")).unwrap();
    let read = |more: Value, extra: &[&str]| {
        let folder = data.join("apps").join(format!("{udid}-tiny"));
        std::fs::remove_dir_all(&folder).unwrap();
        copy(&data, &format!("{udid}-tiny"), &installed(TINY), more);
        for file in extra {
            let file = folder.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, sidelight_core::test_profile(&[])).unwrap();
        }
        Subject::read(&data, &udid, &installed(TINY))
    };
    let mut library = app("app1");
    library.addons = Some(vec!["A.appex".into(), "B.appex".into()]);
    let subject = read(
        json!({"CFBundleName": "Games", "CFBundleDisplayName": "Games", "MinimumOSVersion": "7.0",
            "UIFileSharingEnabled": true, "UISupportsDocumentBrowser": true}),
        &["PlugIns/A.appex/embedded.mobileprovision"], // the app's own profile
    )
    .unwrap();
    assert!(!subject.recorded && subject.kept.is_some() && subject.expires.is_some());
    assert_eq!(
        (subject.team.as_str(), subject.original_id.as_str()),
        (TEAM, TINY)
    );
    assert_eq!(
        Value::Object(subject.options(&library).unwrap()),
        json!({"name": "Games", "olderVersions": true, "fileSharing": true,
            "singleProfile": true, "removedAddons": ["B.appex"]})
    );
    assert!(subject.in_library(&[library.clone()]).is_some());
    let plain = read(json!({}), &[]).unwrap();
    library.addons = Some(Vec::new());
    assert!(plain.options(&library).unwrap().is_empty());

    assert_eq!(
        read(json!({}), &["ALTCertificate.p12"]).unwrap_err(),
        Stop::Key
    );
    assert_eq!(
        read(json!({}), &["FRIcon60x60@2x.png"]).unwrap_err(),
        Stop::Icon
    );
    // Tweaks: whose they are shows only in the original file.
    let hook = "Frameworks/CydiaSubstrate.framework/CydiaSubstrate";
    let tweaked = read(json!({}), &[hook]).unwrap();
    assert!(tweaked.tweaked && tweaked.in_library(&[library]).is_none());
    let file = data.join("Tiny.ipa");
    ipa(&file, TINY, "1.2", &[]);
    assert_eq!(tweaked.check(&file), Err(Unfit::Tweaks));
    let sum = ipa(&file, TINY, "1.2", &[hook]);
    assert_eq!(tweaked.check(&file), Ok(sum));
    std::fs::remove_dir_all(data).unwrap();
}

/// A known checksum decides, not a version that says the same.
#[test]
fn the_library_is_searched_by_checksum_where_its_known() {
    let (data, udid) = stores("library");
    let version = library("other-file");
    let same_version: App = serde_json::from_value(version).unwrap();
    let plain = with_options(&data, &udid, |_| {}).unwrap();
    assert!(plain.in_library(&[same_version.clone()]).is_some());
    let mut older = same_version.clone();
    older.version = "1.1".into();
    assert!(plain.in_library(&[older]).is_none());
    let sum = "ab".repeat(32);
    let known = |app: &mut FollowedApp| {
        (app.checksummed, app.last_sha256) = (true, sum.clone());
        app.last_version = Some(app.installed.clone());
    };
    let subject = with_options(&data, &udid, known).unwrap();
    assert!(subject.in_library(&[same_version.clone()]).is_none());
    assert!(subject.in_library(&[same_version, app(&sum)]).is_some());
    // The newest file seen isn't the installed one's.
    let newer = |app: &mut FollowedApp| {
        known(app);
        app.last_version = Some(AppVersion::default());
    };
    assert_eq!(with_options(&data, &udid, newer).unwrap().sha256, None);
    std::fs::remove_dir_all(data).unwrap();
}

/// The server has the iPhone's and the Apple TV's file of one version, and may not say which is which.
#[test]
fn the_library_is_searched_for_the_right_kind_of_device() {
    let (data, udid) = stores("kinds");
    let file = |id: &str, platform: Option<&str>| {
        let mut app = library(id);
        app["platform"] = json!(platform);
        serde_json::from_value::<App>(app).unwrap()
    };
    let (tv, phone, unknown) = (
        file("tv", Some("tvos")),
        file("phone", Some("ios")),
        file("unknown", None),
    );
    let on_phone = with_options(&data, &udid, |_| {}).unwrap();
    let on_tv = with_options(&data, &udid, |app| app.apple_tv = true).unwrap();
    let found = |subject: &Subject, apps: &[&App]| {
        let apps: Vec<App> = apps.iter().map(|app| (*app).clone()).collect();
        subject.in_library(&apps).map(|app| app.id.clone())
    };
    let is = |id: &str| Some(id.to_owned());
    assert_eq!(found(&on_phone, &[&tv, &phone]), is("phone"));
    assert_eq!(found(&on_tv, &[&phone, &tv]), is("tv"));
    assert_eq!(found(&on_phone, &[&tv]), None);
    assert_eq!(found(&on_phone, &[&unknown, &phone]), is("phone"));
    assert_eq!(found(&on_phone, &[&unknown]), is("unknown"));
    assert_eq!(found(&on_phone, &[&tv, &unknown]), is("unknown"));
    let second = file("second", None);
    assert_eq!(found(&on_phone, &[&unknown, &second]), None);
    std::fs::remove_dir_all(data).unwrap();
}

/// The files go with management, and off the server again if the order is refused.
#[tokio::test]
async fn signing_files_need_management_and_are_cleared_up() {
    let (data, udid) = stores("files");
    let icon = data.join("icon.png");
    std::fs::write(&icon, "picture").unwrap();
    with_options(&data, &udid, |app| {
        app.options = json!({"custom_icon": icon})
    })
    .unwrap();
    let ready = || plan(&data, &udid, Original::Library(app("app1")));
    let (end, asked, _) = transferred(&data, ready(), vec![]).await;
    assert!(matches!(end, End::Refused(Error::ManageRequired)) && asked.is_empty());

    let (origin, serving) = serve(vec![
        assets(&[]),
        Reply::Json(
            201,
            r#"{"id": "icon1", "name": "icon.png", "kind": "icon"}"#.into(),
        ),
        work(&[], None),
        refusal(409, "busy"),
        Reply::Nothing,
    ])
    .await;
    let mut linked = stand_in::linked(origin, Mode::Token);
    linked.unlock(stand_in::management(30));
    let (_cancel, cancelled) = futures::channel::oneshot::channel();
    let end = begin(&data, &linked, ready(), cancelled, |_| {}).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");
    let asked = serving.await.unwrap();
    let lines: Vec<&str> = asked.iter().map(|a| a.line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /api/v1/assets",
            "POST /api/v1/assets",
            "GET /api/v1/operations",
            "POST /api/v1/operations",
            "DELETE /api/v1/assets/icon1"
        ]
    );
    assert_eq!(asked[3].json()["options"], json!({"iconId": "icon1"}));
    let manage = Some("b".repeat(64));
    assert!([0, 1, 3, 4].iter().all(|at| asked[*at].bearer == manage));
    assert!(linked.session(Access::Management).is_ok());

    // Management ends before the order: a clear refusal, and nothing is asked of the device.
    let icon1 = || Reply::Json(201, r#"{"id": "icon1"}"#.into());
    let ended = || refusal(401, "unauthorized");
    for replies in [
        vec![ended()],
        vec![assets(&[]), ended()],
        vec![assets(&[]), icon1(), work(&[], None), ended(), ended()],
    ] {
        let (origin, serving) = serve(replies).await;
        let mut linked = stand_in::linked(origin, Mode::Token);
        linked.unlock(stand_in::management(30));
        let (_cancel, cancelled) = futures::channel::oneshot::channel();
        let end = begin(&data, &linked, ready(), cancelled, |_| {}).await;
        assert!(
            matches!(end, End::Refused(Error::Ended(Access::Management))),
            "{end:?}"
        );
        assert!(pending(&data).is_empty());
        serving.await.unwrap();
    }
    // After it, the link alone is enough.
    let (origin, serving) = serve(vec![
        assets(&[]),
        icon1(),
        work(&[], None),
        accepted(),
        work(&[job("running", "")], None),
        work(&[job("succeeded", "")], Some(true)),
    ])
    .await;
    let mut linked = stand_in::linked(origin, Mode::Token);
    linked.unlock(stand_in::management(30));
    let (_cancel, cancelled) = futures::channel::oneshot::channel();
    let end = begin(&data, &linked, ready(), cancelled, |_| {}).await;
    assert!(matches!(end, End::Done(_)), "{end:?}");
    let asked = serving.await.unwrap();
    let everyday = Some("a".repeat(64));
    assert!(asked[4..].iter().all(|asked| asked.bearer == everyday));
    std::fs::remove_dir_all(data).unwrap();
}

/// The server's signing files, all icons.
fn assets(ids: &[&str]) -> Reply {
    let list = ids
        .iter()
        .map(|id| json!({"id": id, "name": "icon.png", "kind": "icon"}));
    let list = json!({"assets": list.collect::<Vec<_>>()});
    Reply::Json(200, list.to_string())
}

/// Wherever the uploads stop, a file that may be left on the server is said, and only then.
#[tokio::test]
async fn a_signing_file_that_may_stay_is_said() {
    let (data, udid) = stores("files-left");
    let (icon, tweak) = (data.join("icon.png"), data.join("tweak.deb"));
    for file in [&icon, &tweak] {
        std::fs::write(file, "x").unwrap();
    }
    with_options(&data, &udid, |app| {
        app.options = json!({"custom_icon": icon, "tweaks": [tweak]})
    })
    .unwrap();
    let go = async |replies: Vec<Reply>, cancelled, lock_at_once: bool| {
        let (origin, serving) = serve(replies).await;
        let mut linked = stand_in::linked(origin, Mode::Token);
        linked.unlock(stand_in::management(30));
        let ready = plan(&data, &udid, Original::Library(app("app1")));
        let (through, page) = (linked.clone(), RefCell::new(linked));
        let left = std::cell::Cell::new(false);
        let tell = |step: Step| match step {
            Step::FilesLeft => left.set(true),
            Step::Files if lock_at_once => page.borrow_mut().lock(),
            _ => {}
        };
        let end = begin(&data, &through, ready, cancelled, tell).await;
        assert!(pending(&data).is_empty());
        (end, left.get(), serving.await.unwrap().len())
    };
    let nobody = || futures::channel::oneshot::channel::<()>();
    let icon1 = || Reply::Json(201, r#"{"id": "icon1"}"#.into());
    let ended = || refusal(401, "unauthorized");

    // Its answer is lost: the list says whether it arrived.
    for (after, expected) in [
        (assets(&["old", "new"]), true),
        (assets(&["old"]), false),
        (Reply::Dies, true),
    ] {
        let (_cancel, cancelled) = nobody();
        let (end, left, _) = go(vec![assets(&["old"]), Reply::Dies, after], cancelled, false).await;
        assert!(matches!(end, End::Refused(Error::Unknown)), "{end:?}");
        assert_eq!(left, expected);
    }
    // Management ends between two: the first can't be removed. And refused with management on, it can.
    for (second, removed, expected) in [
        (ended(), ended(), true),
        (refusal(400, "invalid_file"), Reply::Nothing, false),
    ] {
        let (_cancel, cancelled) = nobody();
        let (end, left, _) = go(
            vec![assets(&[]), icon1(), second, removed],
            cancelled,
            false,
        )
        .await;
        assert!(matches!(end, End::Refused(_)), "{end:?}");
        assert_eq!(left, expected);
    }
    // Cancelled while one is on its way.
    let (cancel, cancelled) = nobody();
    let replies = vec![assets(&[]), Reply::Stalls(cancel), assets(&["new"])];
    let (end, left, _) = go(replies, cancelled, false).await;
    assert!(matches!(end, End::Cancelled) && left, "{end:?}");
    // Locked on the page: the transfer has no token of its own to go on with.
    let (_cancel, cancelled) = nobody();
    let (end, left, asked) = go(vec![], cancelled, true).await;
    assert!(
        matches!(end, End::Refused(Error::ManageRequired)),
        "{end:?}"
    );
    assert!(!left && asked == 0);

    // A quit in the middle: said by the next run, which has nothing else to do about it.
    let mut quit = left_with_files(&data, &udid);
    change(&data, |all| all.push(quit.clone())).unwrap();
    let said = std::cell::Cell::new(false);
    let tell = |step: Step| said.set(matches!(step, Step::FilesLeft));
    let end = resume(&data, None, quit.clone(), tell).await;
    assert!(matches!(end, Some(End::Cancelled)) && said.get());
    told(&data, ID, &End::Cancelled);
    assert!(pending(&data).is_empty());
    quit.files = false;
    assert!(resume(&data, None, quit, |_| {}).await.is_none());
    std::fs::remove_dir_all(data).unwrap();
}

fn left_with_files(data: &Path, udid: &str) -> Pending {
    let mut left = left(data, udid, Stage::Preparing);
    left.files = true;
    left
}

/// The server's install can't be heard of, so Auto Refresh went ahead and signed the app again: the server refuses that
/// copy, so letting go of it here would leave it to nobody.
#[tokio::test]
async fn an_app_signed_again_here_meanwhile_stays() {
    for resigned in [true, false] {
        let (data, udid) = stores("resigned");
        let before = saved(&data);
        let (origin, serving) = serve(vec![
            Reply::Dies,
            work(&[job("running", "")], None),
            work(&[job("succeeded", "")], Some(true)),
        ])
        .await;
        let mut left = left(&data, &udid, working());
        left.held_until = Utc::now() - Duration::minutes(1);
        left.origin = origin.text();
        change(&data, |all| all.push(left.clone())).unwrap();
        let linked = stand_in::linked(origin, Mode::Token);
        let tell = |step: Step| {
            if matches!(step, Step::Lapsed) {
                // As a refresh does before it installs; for another app too.
                let id = match resigned {
                    true => installed(TINY),
                    false => "com.example.more".into(),
                };
                installing(&data, &udid, &id).unwrap();
            }
        };
        let end = resume(&data, Some(&linked), left, tell).await;
        serving.await.unwrap();
        match (resigned, end) {
            (true, Some(End::BothHave)) => assert_eq!(saved(&data), before),
            (false, Some(End::Done(_))) => assert_only_this_app_left(&data, &udid, before),
            (_, end) => panic!("{end:?}"),
        }
        std::fs::remove_dir_all(data).unwrap();
    }
    // Before the order, the server's copy goes over whatever is there.
    let data = stand_in::folder("resigned-early");
    hold(&data, "U1", &installed(TINY));
    installing(&data, "U1", &installed(TINY)).unwrap();
    assert!(!pending(&data)[0].resigned);
    std::fs::remove_dir_all(data).unwrap();
}

/// The server's success arrives while a refresh that began before has the device. It signs in place, so the lists don't
/// show it, and its copy goes over the server's.
#[tokio::test]
async fn a_refresh_that_still_runs_when_the_server_is_done_counts() {
    for signs in [true, false] {
        let (data, udid) = stores("late-refresh");
        let before = saved(&data);
        let running = busy::hold(&udid, Holder::Pass).unwrap();
        let refresh = std::thread::spawn({
            let (data, udid) = (data.clone(), udid.clone());
            move || {
                let begun = std::time::Instant::now();
                while pending(&data).iter().all(|p| p.stage != Stage::Done) {
                    assert!(begun.elapsed().as_secs() < 20, "never done");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                if signs {
                    installing(&data, &udid, &installed(TINY)).unwrap();
                }
                // Let go of at once, the device might be free before the transfer tries it, and it needn't wait.
                std::thread::sleep(std::time::Duration::from_millis(100));
                drop(running);
            }
        });
        // What it said before the wait doesn't count: it's asked again.
        let done = || work(&[job("succeeded", "")], Some(true));
        let left = left(&data, &udid, working());
        let (end, asked) = resumed(&data, &left, vec![done(), done()]).await;
        refresh.join().unwrap();
        assert_eq!(asked.len(), 2);
        match (signs, end) {
            (true, Some(End::BothHave)) => {
                assert_eq!(saved(&data), before);
                assert!(pending(&data).is_empty());
            }
            (false, Some(End::Done(_))) => assert_only_this_app_left(&data, &udid, before),
            (_, end) => panic!("{end:?}"),
        }
        assert_eq!(busy::holder(&udid), None);
        std::fs::remove_dir_all(data).unwrap();
    }
}

/// Sidelight stopped after it noted that the server has the app, and before the lists here changed. What the server says
/// now counts.
#[tokio::test]
async fn a_restart_asks_the_server_again_before_anything_goes() {
    let ordinary = || work(&[job("succeeded", "")], Some(false));
    for (replies, why) in [
        (vec![ordinary()], Idle::Off),
        (vec![work(&[job("succeeded", "")], None)], Idle::Replaced),
        (vec![work(&[], None)], Idle::Replaced),
    ] {
        let (data, udid) = stores("again");
        let before = saved(&data);
        let left = left(&data, &udid, Stage::Done);
        let (end, _) = resumed(&data, &left, replies).await;
        assert!(
            matches!(&end, Some(End::NotRefreshed(idle)) if *idle == why),
            "{end:?}"
        );
        assert!(saved(&data) == before && pending(&data).is_empty());
        std::fs::remove_dir_all(data).unwrap();
    }
    // Without a link, both stay, and the record waits for one.
    let (data, udid) = stores("again-unlinked");
    let before = saved(&data);
    let mut left = left(&data, &udid, Stage::Done);
    change(&data, |all| all.push(left.clone())).unwrap();
    let end = resume(&data, None, left.clone(), |_| {}).await;
    assert!(matches!(end, Some(End::NoLink { told: false })), "{end:?}");
    assert!(saved(&data) == before && pending(&data)[0].told);
    end_all(&data);
    // Without an answer too. Nothing is held for longer than for any other silence.
    left.held_until = Utc::now() - Duration::minutes(1);
    let steps = RefCell::new(Vec::new());
    let (origin, serving) = serve(vec![Reply::Dies, ordinary()]).await;
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let tell = |step: Step| {
        assert_eq!(saved(&data), before);
        let held = holds_followed(&data, &followed("a", &udid));
        steps.borrow_mut().push(format!("{step:?} {held}"));
    };
    let linked = stand_in::linked(origin, Mode::Token);
    let end = resume(&data, Some(&linked), left, tell).await;
    serving.await.unwrap();
    assert!(matches!(end, Some(End::NotRefreshed(Idle::Off))), "{end:?}");
    assert_eq!(steps.into_inner(), ["Lapsed false"]);
    assert_eq!(saved(&data), before);
    std::fs::remove_dir_all(data).unwrap();
}

fn end_all(data: &Path) {
    change(data, Vec::clear).unwrap();
}

/// The list can't be saved, and by the next try the server doesn't refresh the app any more.
#[tokio::test]
async fn each_try_to_save_asks_the_server_again() {
    let (data, udid) = stores("unsaved-off");
    let before = saved(&data);
    let list = data.join("app_updates.json");
    let good = std::fs::read(&list).unwrap();
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    let mut left = record(&udid, &installed(TINY), working());
    left.id = ID.into();
    left.kept = Some(data.join("apps").join(format!("{udid}-tiny")));
    left.followed = Some(mark(&followed("a", &udid)));
    let (origin, serving) = serve(vec![
        work(&[job("succeeded", "")], Some(true)),
        work(&[job("succeeded", "")], Some(false)),
    ])
    .await;
    left.origin = origin.text();
    change(&data, |all| all.push(left.clone())).unwrap();
    let linked = stand_in::linked(origin, Mode::Token);
    let tell = |step: Step| {
        if matches!(step, Step::Unsaved(_)) {
            std::fs::remove_dir(&list).unwrap();
            std::fs::write(&list, &good).unwrap();
        }
    };
    let end = resume(&data, Some(&linked), left, tell).await;
    assert!(matches!(end, Some(End::NotRefreshed(Idle::Off))), "{end:?}");
    serving.await.unwrap();
    assert_eq!(saved(&data), before);
    std::fs::remove_dir_all(data).unwrap();
}

/// Stopped between the two lists, or right after both: the first is made whole again unless the server still has the app,
/// and the second needs no server.
#[tokio::test]
async fn a_stop_between_the_two_lists_is_made_good() {
    for (both, now) in [(false, Some(true)), (false, Some(false)), (true, None)] {
        let (data, udid) = stores("half");
        let before = saved(&data);
        let mut left = left(&data, &udid, Stage::Done);
        let list = data.join("app_updates.json");
        AppUpdates::change(&list, |list| {
            left.unfollowed = Some(list.apps.remove(0));
        })
        .unwrap();
        let path = left.kept.clone().unwrap();
        left.gone = Some(Settled {
            phone: "My iPhone".into(),
            kept: vec![kept(path, &installed(TINY), Some(TINY))],
        });
        if both {
            AccountStore::change(&data.join("accounts.json"), |store| {
                let ours = |app: &RefreshApp| is_kept(app, &installed(TINY));
                crate::refresh::take_off(store, &udid, ours)
            })
            .unwrap();
        }
        let Some(auto) = now else {
            change(&data, |all| all.push(left.clone())).unwrap();
            let end = resume(&data, None, left, |_| {}).await;
            assert!(
                matches!(&end, Some(End::Done(gone)) if gone.kept.len() == 1),
                "{end:?}"
            );
            assert_only_this_app_left(&data, &udid, before);
            std::fs::remove_dir_all(data).unwrap();
            continue;
        };
        let reply = work(&[job("succeeded", "")], Some(auto));
        let (end, _) = resumed(&data, &left, vec![reply]).await;
        if auto {
            assert!(matches!(end, Some(End::Done(_))), "{end:?}");
            assert_only_this_app_left(&data, &udid, before);
        } else {
            assert!(matches!(end, Some(End::NotRefreshed(_))), "{end:?}");
            let (accounts, mut updates) = saved(&data);
            // Put back at the end of the list.
            updates["apps"].as_array_mut().unwrap().rotate_right(1);
            assert_eq!((accounts, updates), before);
        }
        std::fs::remove_dir_all(data).unwrap();
    }
}

/// A file of an earlier build loads, whatever stage it was in. Its `done` is asked about, and never holds for ever.
#[test]
fn records_of_an_earlier_build_load() {
    let data = stand_in::folder("earlier");
    for stage in ["preparing", "sent", "done", "tidying"] {
        let old = json!([{"id": ID, "udid": "U1", "installedId": installed(TINY), "name": "Tiny",
            "device": "Server iPhone", "origin": "https://sidelight.example.net", "deviceId": "phone",
            "since": Utc::now() - Duration::hours(3), "heldUntil": Utc::now() - Duration::hours(1),
            "expires": null, "kept": null, "followed": null, "told": false, "gone": null, "stage": stage}]);
        std::fs::write(data.join(FILE), old.to_string()).unwrap();
        let mut all = pending(&data);
        let [old] = &mut all[..] else {
            panic!("{stage}")
        };
        assert!(!old.holds(Utc::now()), "{stage}");
        assert!(settled_before(&data, old).is_none(), "{stage}");
        assert_eq!(untidy(&data).len(), usize::from(stage == "tidying"));
    }
    std::fs::remove_dir_all(data).unwrap();
}

/// The server took the order and then refused it: the signing files sent for it are used by nothing.
#[tokio::test]
async fn signing_files_of_a_refused_order_go_or_are_said() {
    let (data, udid) = stores("refused-files");
    let icon = data.join("icon.png");
    std::fs::write(&icon, "picture").unwrap();
    with_options(&data, &udid, |app| {
        app.options = json!({"custom_icon": icon})
    })
    .unwrap();
    let ended = |status: &str, managed| work(&[job(status, "takeover_team")], managed);
    let removals = |asked: &[Asked]| {
        let line = "DELETE /api/v1/assets/icon1";
        asked.iter().filter(|asked| asked.line == line).count()
    };
    let failed = "needs_attention";
    for (status, managed, removed, tries, said) in [
        (failed, None, Some(Reply::Nothing), 1, false),
        (failed, None, Some(refusal(409, "asset_in_use")), 1, false),
        (failed, None, Some(refusal(404, "asset_missing")), 1, false),
        (failed, None, Some(refusal(401, "unauthorized")), 1, true),
        // Something may still use it.
        ("uncertain", None, None, 0, true),
        ("succeeded", Some(false), None, 0, true),
        // Nothing to say: the server's copy uses it.
        ("succeeded", Some(true), None, 0, false),
    ] {
        let end = ended(status, managed);
        let mut replies = vec![
            assets(&[]),
            Reply::Json(201, r#"{"id": "icon1"}"#.into()),
            work(&[], None),
            accepted(),
            end,
        ];
        replies.extend(removed);
        let (origin, serving) = serve(replies).await;
        let mut linked = stand_in::linked(origin, Mode::Token);
        linked.unlock(stand_in::management(30));
        let ready = plan(&data, &udid, Original::Library(app("app1")));
        let (_cancel, cancelled) = futures::channel::oneshot::channel();
        let left = std::cell::Cell::new(false);
        let noted = RefCell::new(Vec::new());
        let tell = |step: Step| match step {
            Step::FilesLeft => left.set(true),
            Step::Ordering => *noted.borrow_mut() = pending(&data)[0].assets.clone(),
            _ => {}
        };
        let end = begin(&data, &linked, ready, cancelled, tell).await;
        closed(&data, &end);
        let asked = all_asked(serving, &end).await;
        assert_eq!(noted.into_inner(), ["icon1"]);
        assert_eq!((removals(&asked), left.get()), (tries, said), "{end:?}");
        assert!(pending(&data).is_empty());
        if managed == Some(true) {
            break; // the app is off the lists now
        }
    }
    std::fs::remove_dir_all(data).unwrap();

    // After a restart management is locked, so it's only said, and nothing is asked. An older record names no file.
    for (status, ids) in [
        (failed, vec!["icon1".to_owned()]),
        (failed, vec![]),
        ("uncertain", vec!["icon1".to_owned()]),
    ] {
        let (data, udid) = stores("refused-files-later");
        let mut left = left(&data, &udid, working());
        (left.files, left.assets) = (true, ids);
        let (origin, serving) = serve(vec![ended(status, None)]).await;
        left.origin = origin.text();
        change(&data, |all| all.push(left.clone())).unwrap();
        let linked = stand_in::linked(origin, Mode::Token);
        let said = std::cell::Cell::new(false);
        let tell = |step: Step| said.set(said.get() || matches!(step, Step::FilesLeft));
        let end = resume(&data, Some(&linked), left, tell).await;
        assert!(
            matches!(end, Some(End::Failed(_) | End::Uncertain(_))) && said.get(),
            "{end:?}"
        );
        assert_eq!(serving.await.unwrap().len(), 1);
        std::fs::remove_dir_all(data).unwrap();
    }
}

/// The device's UDID is in the record, as in the lists beside it, and in the order, and is never logged.
#[test]
fn a_record_keeps_its_device_out_of_the_log() {
    let said = format!("{:?}", record("SECRET-UDID", "com.example", Stage::Done));
    assert!(!said.contains("SECRET-UDID") && !said.contains("example"));
}
