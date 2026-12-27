//! The signing options, signed files and an Apple TV's pairing file: what may go together, what each role gets, and that
//! nothing is lost or sent twice.
use serde_json::{Value, json};

use super::super::Message as Page;
use super::super::asking::InstallBox;
use super::tests::{note, open, page, press, say, unlocked};
use super::*;
use crate::server::api::{Action, App, Options, Order, Platform, Status};
use crate::server::request::download::Got;
use crate::server::stand_in::{self, Reply, refusal, serve};

fn edit(page: &mut Server, app: &str, device: &str) {
    press(page, options::Act::Edit(app.into(), device.into()));
}

fn export(page: &mut Server, app: &str, device: &str) {
    press(page, options::Act::Export(app.into(), device.into()));
}

fn apply(page: &mut Server) {
    press(page, options::Act::Apply);
}

/// Presses Install in the app's own box, with that version and device chosen.
fn install(page: &mut Server, app: &str, device: &str) {
    press(page, Page::Choose(app.into()));
    press(page, Page::On(device.into()));
    press(page, Page::Version(app.into()));
    let Some(Dialog::Install(InstallBox { no, .. })) = page.dialog else {
        panic!("no box");
    };
    press(
        page,
        Page::Install(no, Action::Install, app.into(), device.into()),
    );
}

fn draft(page: &Server, app: &str, device: &str) -> Value {
    let draft = page.manage.options.draft(device, app).expect("a draft");
    serde_json::to_value(draft).unwrap()
}

fn sent(page: &Server) -> &Order {
    &page.starting.as_ref().expect("something was sent").order
}

fn app<'a>(page: &'a mut Server, id: &str) -> &'a mut App {
    let apps = page.fleet.as_mut().unwrap().apps.as_mut().unwrap();
    apps.iter_mut().find(|app| app.id == id).unwrap()
}

/// Nothing is there yet, so each install may have options.
fn empty(admin: bool) -> Server {
    let mut page = page(admin);
    let work = &mut page.fleet.as_mut().unwrap().work;
    (work.installations, work.operations) = (Vec::new(), Vec::new());
    page.fleet.as_mut().unwrap().devices[1].ready = true;
    page
}

/// The server refuses these together, so they're never sent together. What's turned off that way is kept, in case the
/// choice is taken back.
#[test]
fn only_what_goes_together_is_sent() {
    use options::{Act, How};
    let mut page = empty(true);
    edit(&mut page, "a2", "phone");
    press(&mut page, Act::Name("  Arcade ".into()));
    press(&mut page, Act::Entitlements("f6".into()));
    press(&mut page, Act::Addon("PlugIns/Scores.appex".into()));
    press(&mut page, Act::Tweak("f4".into()));
    press(&mut page, Act::Tweak("f2".into()));
    apply(&mut page);
    // Entitlements need the one profile.
    assert_eq!(
        draft(&page, "a2", "phone"),
        json!({"name": "Arcade", "removedAddons": ["PlugIns/Scores.appex"], "tweaks": ["f4", "f2"]})
    );
    assert!(matches!(&page.dialog, Some(Dialog::Install(chosen)) if chosen.app == "a2"));

    edit(&mut page, "a2", "phone");
    press(&mut page, Act::Flag("singleProfile", true));
    press(&mut page, Act::Entitlements("f6".into()));
    press(&mut page, Act::Flag("stripAddons", true));
    press(&mut page, Act::Flag("shareKey", true)); // not an app that signs others
    apply(&mut page);
    assert_eq!(
        draft(&page, "a2", "phone"),
        json!({"name": "Arcade", "tweaks": ["f4", "f2"], "singleProfile": true, "entitlementsId": "f6",
            "stripAddons": true})
    );

    // A kept signature goes with nothing else.
    edit(&mut page, "a2", "phone");
    press(&mut page, Act::How(How::Keep));
    apply(&mut page);
    assert_eq!(draft(&page, "a2", "phone"), json!({"signing": "keep"}));
    assert!(
        !page
            .options_for(page.app("a2").unwrap(), "phone")
            .renewable()
    );

    // The key only goes with the server's own Apple Account.
    app(&mut page, "c1").bundle_id = "com.SideStore.SideStore".into();
    edit(&mut page, "c1", "phone");
    press(&mut page, Act::Flag("shareKey", true));
    press(&mut page, Act::How(How::Certificate("f1".into())));
    apply(&mut page);
    assert_eq!(draft(&page, "c1", "phone"), json!({"certificateId": "f1"}));
    edit(&mut page, "c1", "phone");
    press(&mut page, Act::Flag("shareKey", true));
    press(&mut page, Act::How(How::Account));
    apply(&mut page);
    assert_eq!(draft(&page, "c1", "phone"), json!({"shareKey": true}));
}

/// A switch without its words would show its key.
#[test]
fn every_switch_has_words() {
    for flag in &options::FLAGS {
        let said = [Some(flag.name()), flag.help()];
        let shown = |said: &String| !said.is_empty() && !said.contains("manage_");
        assert!(said.iter().flatten().all(shown), "{said:?}");
        let used: Options = json!({flag.key: true}).into();
        assert_eq!(page(true).summary(&used), flag.name());
    }
}

#[test]
fn a_tv_is_sent_nothing_made_for_an_iphone() {
    let mut page = empty(true);
    edit(&mut page, "a3", "tv");
    for key in ["gameMode", "proMotion", "ipadFullScreen", "liquidGlass"] {
        press(&mut page, options::Act::Flag(key, true));
    }
    apply(&mut page);
    assert_eq!(draft(&page, "a3", "tv"), json!({"liquidGlass": true}));
}

#[test]
fn what_the_server_would_refuse_is_said_here() {
    use options::Act;
    let wrong = [
        Act::Name("x".repeat(61)),
        Act::Name("a\u{7}b".into()),
        Act::Identifier("com.example.böse".into()),
        Act::Identifier("a b".into()),
        Act::Version("1 2".into()),
        Act::Version("9".repeat(65)),
    ];
    for typed in wrong {
        let mut page = empty(true);
        edit(&mut page, "a2", "phone");
        press(&mut page, typed.clone());
        apply(&mut page);
        assert!(page.manage.options.problem().is_some(), "{typed:?}");
        assert!(page.manage.options.draft("phone", "a2").is_none());
    }
    let mut page = empty(true);
    edit(&mut page, "a2", "phone");
    for n in 0..33 {
        press(&mut page, Act::Tweak(n.to_string()));
    }
    apply(&mut page);
    let said = t!("manage_options_tweaks_many", count = 32);
    assert_eq!(page.manage.options.problem(), Some(&*said));
}

/// A user role gets the plain options, and none of the server's files or its key.
#[test]
fn a_user_never_sends_what_is_an_admins() {
    use options::{Act, How};
    let mut page = empty(false);
    app(&mut page, "c1").name = "AltStore".into();
    edit(&mut page, "c1", "phone");
    // Not on their screen; not sent even so.
    press(&mut page, Act::How(How::Keep));
    press(&mut page, Act::Flag("shareKey", true));
    press(&mut page, Act::Icon("f5".into()));
    press(&mut page, Act::Tweak("f2".into()));
    press(&mut page, Act::Flag("fileSharing", true));
    apply(&mut page);
    assert_eq!(draft(&page, "c1", "phone"), json!({"fileSharing": true}));
    install(&mut page, "c1", "phone");
    assert_eq!(sent(&page).access(), Access::Everyday);
    let used: Options = json!({"iconId": "f5"}).into();
    assert!(!page.summary(&used).contains("Night Icon"));
}

/// Management running out takes no choice away, and the order waits for it.
#[test]
fn a_lock_loses_no_choice() {
    use options::Act;
    let mut page = empty(true);
    edit(&mut page, "a2", "phone");
    press(&mut page, Act::Name("Arcade".into()));
    press(&mut page, Act::Icon("f5".into()));
    page.lock_here();
    press(&mut page, Act::Version("9.9".into()));
    apply(&mut page);
    let all = json!({"name": "Arcade", "iconId": "f5", "version": "9.9"});
    assert_eq!(draft(&page, "a2", "phone"), all);
    install(&mut page, "a2", "phone");
    assert!(page.starting.is_none());
    assert_eq!(note(&page), t!("server_needs_unlock"));
    assert_eq!(draft(&page, "a2", "phone"), all);
    page.preview_unlock();
    install(&mut page, "a2", "phone");
    assert_eq!(serde_json::to_value(&sent(&page).options).unwrap(), all);
}

/// An install that may have worked can only be settled by the same request. One that failed may be changed, also back to
/// no options at all.
#[test]
fn a_retry_keeps_what_was_sent() {
    let tried = |status: &str| {
        let mut page = empty(true);
        let job = json!({"id": "9", "action": "install", "deviceId": "phone", "appId": "a2",
            "bundleId": "com.example.pixelarcade", "createdAt": Utc::now(), "status": status,
            "options": {"name": "Before"}});
        let work = &mut page.fleet.as_mut().unwrap().work;
        work.operations = vec![serde_json::from_value(job).unwrap()];
        page
    };
    let options = |page: &Server| page.options_for(page.app("a2").unwrap(), "phone");
    let mut page = tried("uncertain");
    edit(&mut page, "a2", "phone");
    assert!(page.manage.at.is_none());
    assert_eq!(options(&page).text("name"), "Before");

    let mut page = tried("needs_attention");
    edit(&mut page, "a2", "phone");
    press(&mut page, options::Act::Name(String::new()));
    apply(&mut page);
    assert!(options(&page).is_empty());
    // Sent, and this time nobody knows: what was chosen before that no longer counts.
    page.fleet.as_mut().unwrap().work.operations[0].status = Status::Uncertain;
    assert_eq!(options(&page).text("name"), "Before");
}

#[test]
fn the_box_offers_the_copy_that_fits() {
    let chosen = |page: &Server| match &page.dialog {
        Some(Dialog::Install(InstallBox { app, device, .. })) => (app.clone(), device.clone()),
        other => panic!("no box: {other:?}"),
    };
    let mut page = empty(true);
    press(&mut page, Page::Choose("a2".into()));
    assert_eq!(chosen(&page), ("a2".into(), Some("phone".into())));
    press(&mut page, Page::On("tv".into()));
    assert_eq!(chosen(&page), ("a3".into(), Some("tv".into())));
    press(&mut page, Page::On("phone".into()));
    assert_eq!(chosen(&page).0, "a2");
    // Chosen all the same, it isn't sent.
    press(&mut page, Page::Version("a3".into()));
    let app = page.app("a3").unwrap();
    assert!(page.misfit(app, "phone").is_some());
    install(&mut page, "a3", "phone");
    assert!(page.starting.is_none());
    // An older server doesn't say, so nothing is held back.
    self::app(&mut page, "a3").platform = None;
    assert!(page.misfit(page.app("a3").unwrap(), "phone").is_none());
    assert!(page.device("tv").unwrap().platform == Platform::Tv);
}

/// Each signed file with the key in it takes a yes of its own, and management.
#[test]
fn an_export_goes_out_once_and_asks_for_the_key_each_time() {
    let mut page = page(true);
    app(&mut page, "a2").name = "SideStore".into();
    for _ in 0..2 {
        page.starting = None;
        page.dialog = None;
        export(&mut page, "a2", "phone");
        // It starts from what the last one had, which included the key.
        apply(&mut page);
        assert!(page.starting.is_none());
        let asked = matches!(&page.dialog, Some(Dialog::Question(asked)) if asked.yes == t!("server_share_yes"));
        assert!(asked);
        press(&mut page, Page::Yes);
        let order = sent(&page);
        assert!(order.action == Action::Export && order.confirm_share_key);
        assert!(order.auto_refresh.is_none() && order.access() == Access::Management);
        assert!(matches!(&page.manage.at, Some(Area::App(_))));
    }
    // Locked meanwhile: nothing goes out, and the form stays.
    page.starting = None;
    export(&mut page, "a2", "phone");
    page.lock_here();
    apply(&mut page);
    assert!(page.starting.is_none() && page.dialog.is_none());
    assert_eq!(page.manage.at, Some(Area::Options));

    // The device needn't be ready, but the copy has to be made for it, and the server has to allow it.
    page.preview_unlock();
    let why = |page: &Server, app: &str| page.why_no_export(page.app(app).unwrap(), "tv");
    assert!(why(&page, "a3").is_none() && why(&page, "a2").is_some());
    page.fleet.as_mut().unwrap().capabilities.export = false;
    assert!(why(&page, "a3").is_some());
}

/// A lost answer to an export says nothing about the app on the device.
#[test]
fn an_unsure_export_never_holds_up_an_install() {
    let mut page = empty(true);
    export(&mut page, "a2", "phone");
    apply(&mut page);
    let turn = page.turn;
    press(&mut page, Page::Ordered(turn, Err(Error::Unknown)));
    page.starting.as_mut().unwrap().phase = super::super::Phase::Quiet;
    install(&mut page, "a2", "phone");
    assert!(page.dialog.is_none() && sent(&page).action == Action::Install);
}

#[test]
fn a_signed_files_name_is_one_any_disk_takes() {
    let mut page = page(true);
    let app = app(&mut page, "a2");
    app.name = "../Pixel: \"Arcade\"\u{202e}\n".into();
    let name = exports::file_name(app);
    assert!(name.ends_with("-2.5-12-signed.ipa"), "{name}");
    assert!(!name.starts_with('.') && !name.contains(['/', ':', '"', '\u{202e}', '\n']));
    app.name = "é".repeat(500);
    assert!(exports::file_name(app).chars().count() <= 131);
    (app.name, app.version, app.build) = ("/".into(), String::new(), String::new());
    assert_eq!(exports::file_name(app), "app-signed.ipa");
}

/// Held by a test that makes, or counts, the folders for signed files.
pub(super) static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The file is put where it was wanted only when all of it is here. One that was there stays until then.
#[tokio::test]
async fn half_a_signed_file_is_never_saved() {
    let _alone = SAVING.lock().await;
    let folder = stand_in::folder("export");
    let place = folder.join("Mine.ipa");
    std::fs::write(&place, b"before").unwrap();
    let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n";
    let short = Reply::Raw(format!("{head}Content-Length: 50\r\n\r\nhalf"));
    for reply in [short, refusal(404, "not_found")] {
        let (origin, serving) = serve(vec![reply]).await;
        let saved = exports::save(
            unlocked(origin),
            "e1".into(),
            place.clone(),
            Got::default(),
            std::sync::mpsc::channel().0,
        );
        assert!(saved.await.is_err());
        serving.await.unwrap();
        assert_eq!(std::fs::read(&place).unwrap(), b"before");
    }
    let whole = Reply::File("application/octet-stream", b"signed".to_vec());
    let (origin, serving) = serve(vec![whole]).await;
    exports::save(
        unlocked(origin),
        "e1".into(),
        place.clone(),
        Got::default(),
        std::sync::mpsc::channel().0,
    )
    .await
    .unwrap();
    serving.await.unwrap();
    assert_eq!(std::fs::read(&place).unwrap(), b"signed");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_download_has_one_end() {
    use exports::{Act, Failure};
    let mut page = page(true);
    let place = |page: &mut Server, name: &str| {
        press(page, Act::Save("e1".into()));
        let no = page.manage.exports.asks().unwrap_or_default();
        let place = Some(format!("/tmp/{name}").into());
        press(page, Act::Place(no, "e1".into(), place));
    };
    place(&mut page, "One.ipa");
    let first = page.manage.exports.waits().unwrap();
    place(&mut page, "Two.ipa");
    assert_eq!(page.manage.exports.waits(), Some(first)); // one at a time
    page.leave_area(); // it goes on
    press(&mut page, Act::Cancel);
    assert_eq!(page.manage.exports.waits(), None);
    press(&mut page, Act::Saved(first, Ok(())));
    assert_eq!(note(&page), "");

    place(&mut page, "One.ipa");
    let id = page.manage.exports.waits().unwrap();
    let gone = Failure::Server(ask::refusal("not_found"));
    press(&mut page, Act::Saved(id, Err(gone)));
    assert!(note(&page).contains(&*t!("manage_export_gone")));
}

#[tokio::test]
async fn a_pairing_file_is_sent_once_and_the_record_settles_it() {
    let folder = stand_in::folder("sltv");
    let path = folder.join("TV.sltv");
    let send = |replies| async {
        let (origin, serving) = serve(replies).await;
        let done = tv_file::send(unlocked(origin), "tv".into(), path.clone()).await;
        (done, serving.await.unwrap())
    };
    // Neither of these can be one, so nothing leaves.
    for size in [0, tv_file::LIMIT + 1] {
        std::fs::write(&path, vec![1; size]).unwrap();
        let (done, asked) = send(vec![]).await;
        assert_eq!(done.unwrap_err().code(), Some("invalid_request"));
        assert!(asked.is_empty());
    }
    let bytes = vec![7; tv_file::LIMIT];
    std::fs::write(&path, &bytes).unwrap();
    let (done, asked) = send(vec![say(json!({"status": "ok"}))]).await;
    assert_eq!(done, Ok(()));
    assert_eq!(asked[0].line, "POST /api/v1/devices/tv/tv-pairing");
    assert_eq!(asked[0].body, bytes);
    // Its answer was lost, and the server has it.
    let enrolled = json!({"status": "ok", "enabled": true, "enrolled": true});
    let (done, asked) = send(vec![Reply::Dies, say(enrolled)]).await;
    assert_eq!(done, Ok(()));
    assert_eq!(asked.len(), 2);
    let (done, _) = send(vec![refusal(400, "invalid_request")]).await;
    assert_eq!(done.unwrap_err().code(), Some("invalid_request"));
    std::fs::remove_dir_all(folder).unwrap();
}

/// Asks for a pairing file, and chooses one.
pub(super) fn pick_tv_file(page: &mut Server) {
    use tv_file::Act;
    let act = |act| devices::Act::Pair("tv".into(), tv::Act::File(act));
    press(page, act(Act::Pick));
    let (no, _) = page.manage.devices.page("tv").tv.file.chosen();
    press(
        page,
        act(Act::Picked(no.unwrap(), vec!["/tmp/TV.sltv".into()])),
    );
}

#[test]
fn a_pairing_file_says_how_it_went() {
    use tv_file::Act;
    let act = |act| devices::Act::Pair("tv".into(), tv::Act::File(act));
    let mut page = page(true);
    open(&mut page, Area::Device("tv".into()));
    press(&mut page, act(Act::Send));
    let waits = |page: &mut Server| page.manage.devices.page("tv").tv.file.waits();
    assert_eq!(waits(&mut page), None); // none chosen
    pick_tv_file(&mut page);
    press(&mut page, act(Act::Send));
    let id = waits(&mut page).expect("sent");
    press(&mut page, act(Act::Send));
    assert_eq!(waits(&mut page), Some(id));
    let bad = Err(ask::refusal("invalid_request"));
    press(&mut page, act(Act::Sent(id, bad)));
    let problem = page.manage.devices.page("tv").setup.problem.clone();
    assert_eq!(problem.as_deref(), Some(&*t!("manage_tv_file_bad")));

    // Sent, and the screen left: it's said at the top.
    pick_tv_file(&mut page);
    press(&mut page, act(Act::Send));
    let id = waits(&mut page).unwrap();
    press(&mut page, Message::Back);
    press(&mut page, act(Act::Sent(id, Ok(()))));
    assert!(note(&page).contains(&*t!("manage_tv_file_saved")));
}
