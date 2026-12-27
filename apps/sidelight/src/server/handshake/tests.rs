use std::sync::{Arc, Mutex};

use super::super::stand_in::{self, Reply, linked, management, refusal, serve, token};
use super::*;

type NoBrowser = fn(&str) -> bool;

/// A link nobody cancels.
async fn link(
    origin: Origin,
    name: &str,
    proof: Proof<impl FnOnce(&str) -> bool>,
    vault: &Vault,
) -> Result<Linked> {
    let (_cancel, cancelled) = oneshot::channel();
    super::link(origin, name, proof, vault, cancelled).await
}

fn granted(id: &str) -> Reply {
    let expires = Utc::now() + chrono::Duration::days(30);
    Reply::Json(
        200,
        json!({"id": id, "token": token('c').0.as_str(), "expiresAt": expires}).to_string(),
    )
}

/// The parts of the page's address after the `#`.
fn asked_for(page: &str) -> (String, std::collections::HashMap<String, String>) {
    let (_, fragment) = page.split_once("/#").unwrap();
    let (kind, rest) = fragment.split_once('?').unwrap();
    let pairs = reqwest::Url::parse(&format!("http://x/?{rest}")).unwrap();
    (kind.into(), pairs.query_pairs().into_owned().collect())
}

async fn visit(port: &str, target: &str, host: Option<&str>) -> String {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .unwrap();
    let host = host.map_or(format!("127.0.0.1:{port}"), str::to_owned);
    stream
        .write_all(format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer).await;
    answer
}

/// A browser that does `visits` with what the page's address said, one after another.
fn browser<F: Future<Output = ()> + Send + 'static>(
    seen: &Arc<Mutex<String>>,
    visits: impl FnOnce(String, String) -> F + Send + 'static,
) -> Box<dyn FnOnce(&str) -> bool> {
    let seen = seen.clone();
    Box::new(move |page: &str| {
        *seen.lock().unwrap() = page.to_owned();
        let (_, pairs) = asked_for(page);
        tokio::spawn(visits(pairs["port"].clone(), pairs["state"].clone()));
        true
    })
}

/// The whole of it, past everything that isn't the browser's one true answer: a silent spare connection, another
/// state, another name for this computer, a doubled answer, and a flood.
#[tokio::test]
async fn a_link_is_made_only_from_the_answer_with_our_state() {
    let (origin, serving) = serve(vec![granted(&"22".repeat(32))]).await;
    let folder = stand_in::folder("link");
    let vault = Vault::fake(&folder, false);
    let page = Arc::new(Mutex::new(String::new()));
    let code = token('d');
    let sent = code.0.to_string();
    let open = browser(&page, move |port, state| async move {
        let silent = TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .unwrap();
        let good = format!("/callback?code={sent}&state={state}");
        let wrong = "0".repeat(64);
        for (target, host) in [
            (format!("/callback?code={sent}&state={wrong}"), None),
            (format!("/callback?error=denied&state={wrong}"), None),
            (format!("/callback?code={sent}"), None),
            (format!("/callback?code=short&state={state}"), None),
            (format!("{good}&code={sent}"), None),
            (format!("{good}&error=denied"), None),
            (format!("/favicon.ico?{good}"), None),
            (good.clone(), Some("evil.example")),
        ] {
            let answer = visit(&port, &target, host).await;
            assert!(answer.starts_with("HTTP/1.1 404 "), "{target}: {answer}");
        }
        let flood = visit(&port, &format!("/{}", "x".repeat(2 * VISIT_LIMIT)), None).await;
        assert!(flood.is_empty());
        let answer = visit(&port, &good, None).await;
        assert!(answer.starts_with("HTTP/1.1 200 ") && !answer.contains(&sent));
        drop(silent);
    });
    // The origin is this computer, so the browser's address can't be told from a real server's here.
    let made = link(
        origin.clone(),
        "My \u{202e}Mac & co\n",
        Proof::Browser(open),
        &vault,
    )
    .await
    .unwrap();

    let page = page.lock().unwrap().clone();
    let (kind, pairs) = asked_for(&page);
    assert!(page.starts_with(&format!("{}/#", origin.text())));
    assert_eq!(
        (kind.as_str(), pairs["name"].as_str()),
        ("link", "My Mac & co")
    );
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].line, "POST /api/v1/auth/link/token");
    assert_eq!(asked[0].bearer, None);
    let body = asked[0].json();
    assert_eq!(body["code"], code.0.as_str());
    let verifier = body["verifier"].as_str().unwrap();
    assert_eq!(
        pairs["challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
    );
    assert!(!page.contains(verifier)); // it leaves only with the code, over HTTPS

    assert_eq!(made.record.id, "22".repeat(32));
    assert_eq!(made.record.mode, Mode::Oidc);
    assert_eq!(
        vault.token(&origin).unwrap().unwrap().0.as_str(),
        token('c').0.as_str()
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn a_no_in_the_browser_or_no_browser_asks_the_server_nothing() {
    let (origin, serving) = serve(vec![]).await;
    let folder = stand_in::folder("denied");
    let vault = Vault::fake(&folder, false);
    let page = Arc::default();
    let open = browser(&page, |port, state| async move {
        visit(
            &port,
            &format!("/callback?error=denied&state={state}"),
            None,
        )
        .await;
    });
    let denied = link(origin.clone(), "Desk", Proof::Browser(open), &vault).await;
    assert_eq!(denied.unwrap_err(), Error::Denied);
    let shut = link(origin, "Desk", Proof::Browser(|_: &str| false), &vault).await;
    assert_eq!(shut.unwrap_err(), Error::Browser);
    assert!(vault.record().is_none() && serving.await.unwrap().is_empty());
    std::fs::remove_dir_all(folder).unwrap();
}

/// Cancelled while the code is exchanged: the server may have made the link, so it's fetched and ended there.
#[tokio::test]
async fn a_link_cancelled_at_the_last_moment_is_ended_on_the_server() {
    let (origin, serving) = serve(vec![granted(&"22".repeat(32)), Reply::Nothing]).await;
    let folder = stand_in::folder("cancelled");
    let vault = Vault::fake(&folder, false);
    let (cancel, cancelled) = oneshot::channel();
    // The owner token goes straight to the exchange.
    let proof = Proof::<NoBrowser>::OwnerToken(token('e'));
    drop(cancel);
    let made = super::link(origin.clone(), "Desk", proof, &vault, cancelled).await;
    assert_eq!(made.unwrap_err(), Error::Denied);
    let asked = serving.await.unwrap();
    assert_eq!(
        asked[1].line,
        format!("DELETE /api/v1/links/{}", "22".repeat(32))
    );
    assert_eq!(asked[1].bearer.as_deref(), Some(token('c').0.as_str()));
    assert!(vault.record().is_none());

    // While the browser waits, nothing has been asked of the server yet.
    let (cancel, cancelled) = oneshot::channel();
    let open = Proof::Browser(move |_: &str| cancel.send(()).is_ok());
    let made = super::link(origin, "Desk", open, &vault, cancelled).await;
    assert_eq!(made.unwrap_err(), Error::Denied);
    std::fs::remove_dir_all(folder).unwrap();
}

/// Locking takes the token from what already runs with a copy of the link. Only what tells the server so keeps its own.
#[test]
fn locking_reaches_every_copy() {
    let origin = Origin::parse("https://server.example").unwrap();
    let mut held = stand_in::linked(origin, Mode::Token);
    held.unlock(stand_in::management(30));
    let (copy, apart) = (held.clone(), held.apart());
    assert!(copy.session(Access::Management).is_ok());
    held.lock();
    for locked in [&held, &copy] {
        let refused = locked.session(Access::Management).err();
        assert_eq!(refused, Some(Error::ManageRequired));
        assert!(locked.management().is_none() && locked.management_token().is_none());
        assert!(locked.session(Access::Everyday).is_ok());
    }
    assert!(apart.session(Access::Management).is_ok());
    held.unlock(stand_in::management(30));
    assert!(held.management().is_some() && copy.management().is_none());
}

/// Cancelled as it was being saved: it ends here and there.
#[tokio::test]
async fn a_link_nobody_wants_ends_again() {
    let (origin, serving) = serve(vec![Reply::Nothing]).await;
    let folder = stand_in::folder("disowned");
    let vault = Vault::fake(&folder, false);
    let late = stand_in::linked(origin.clone(), Mode::Token);
    vault.save(&late.record, &token('a')).unwrap();
    disown(&late, &vault).await;
    assert!(vault.token(&origin).unwrap().is_none());
    let ended = format!("DELETE /api/v1/links/{}", late.record.id);
    assert_eq!(serving.await.unwrap()[0].line, ended);

    // Cancelled before that, it never replaces the link of a later try.
    let origin = Origin::parse("https://server.example").unwrap();
    let mut later = stand_in::linked(origin.clone(), Mode::Token).record;
    let earlier = later.clone();
    later.id = "22".repeat(32);
    vault.save(&later, &token('c')).unwrap();
    let saved = vault.save_if(&earlier, &token('a'), || false);
    assert!(!saved.unwrap());
    assert!(vault.record().unwrap().is(&later));
    let kept = vault.token(&origin).unwrap().unwrap();
    assert_eq!(kept.0.as_str(), token('c').0.as_str());
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn nobody_answering_ends_the_wait() {
    let origin = Origin::parse("https://server.example").unwrap();
    let purpose = Purpose::Link { name: "Desk" };
    let late = ask(&origin, purpose, |_| true, Duration::from_millis(50)).await;
    assert_eq!(late.unwrap_err(), Error::TimedOut);
}

/// A refused code links nothing. A lost answer may have: the server may list a link nobody holds.
#[tokio::test]
async fn a_refused_code_and_a_lost_answer_are_told_apart() {
    for (reply, expected) in [
        (refusal(400, "code_invalid"), Some("code_invalid")),
        (refusal(409, "too_many_links"), Some("too_many_links")),
        (Reply::Dies, None),
        (
            Reply::Json(
                200,
                r#"{"id":"x","token":"short","expiresAt":"2030-01-01T00:00:00Z"}"#.into(),
            ),
            None,
        ),
    ] {
        let (origin, serving) = serve(vec![reply]).await;
        let folder = stand_in::folder("refused");
        let vault = Vault::fake(&folder, false);
        let open = browser(&Arc::default(), |port, state| async move {
            let code = "d".repeat(64);
            visit(&port, &format!("/callback?code={code}&state={state}"), None).await;
        });
        let error = link(origin, "Desk", Proof::Browser(open), &vault)
            .await
            .unwrap_err();
        match expected {
            Some(code) => assert_eq!(error.code(), Some(code)),
            None => assert_eq!(error, Error::Unknown),
        }
        assert!(vault.record().is_none());
        assert_eq!(serving.await.unwrap().len(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[tokio::test]
async fn an_owner_token_links_once_and_is_kept_nowhere() {
    let (origin, serving) = serve(vec![granted(&"22".repeat(32))]).await;
    let folder = stand_in::folder("owner");
    let vault = Vault::fake(&folder, false);
    let proof = Proof::<NoBrowser>::OwnerToken(token('e'));
    let made = link(origin, "Desk", proof, &vault).await.unwrap();
    assert_eq!(made.record.mode, Mode::Token);
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].line, "POST /api/v1/auth/link/owner");
    assert_eq!(asked[0].bearer.as_deref(), Some(token('e').0.as_str()));
    assert_eq!(asked[0].json(), json!({"name": "Desk"}));
    for file in std::fs::read_dir(&folder).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!text.contains(token('e').0.as_str()));
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn a_wrong_owner_token_says_so() {
    let (origin, serving) = serve(vec![refusal(401, "unauthorized")]).await;
    let folder = stand_in::folder("wrong");
    let vault = Vault::fake(&folder, false);
    let wrong = async |typed: Private| {
        link(
            origin.clone(),
            "Desk",
            Proof::<NoBrowser>::OwnerToken(typed),
            &vault,
        )
        .await
        .unwrap_err()
    };
    assert_eq!(wrong("too short".to_owned().into()).await, Error::Token);
    assert_eq!(wrong(token('e')).await, Error::Token);
    assert_eq!(serving.await.unwrap().len(), 1); // the short one was never sent
    std::fs::remove_dir_all(folder).unwrap();
}

/// A link this computer can't save would sit in the server's list with nobody to use it.
#[tokio::test]
async fn a_link_that_cant_be_saved_is_ended_again() {
    let (origin, serving) = serve(vec![granted(&"22".repeat(32)), Reply::Nothing]).await;
    let folder = stand_in::folder("unsaved");
    let proof = Proof::<NoBrowser>::OwnerToken(token('e'));
    let error = link(origin, "Desk", proof, &Vault::fake(&folder, true))
        .await
        .unwrap_err();
    assert_eq!(error, Error::Vault);
    let asked = serving.await.unwrap();
    assert_eq!(
        asked[1].line,
        format!("DELETE /api/v1/links/{}", "22".repeat(32))
    );
    assert_eq!(asked[1].bearer.as_deref(), Some(token('c').0.as_str()));
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn management_is_asked_for_this_link_and_ends_by_itself() {
    let (origin, serving) = serve(vec![granted(""), granted("")]).await;
    let mut held = linked(origin, Mode::Oidc);
    let page = Arc::new(Mutex::new(String::new()));
    let open = browser(&page, |port, state| async move {
        let code = "d".repeat(64);
        visit(&port, &format!("/callback?code={code}&state={state}"), None).await;
    });
    assert_eq!(
        held.session(Access::Management).unwrap_err(),
        Error::ManageRequired
    );
    let got = manage(&held, Proof::Browser(open)).await.unwrap();
    held.unlock(got);
    assert!(held.session(Access::Management).is_ok());
    let (kind, pairs) = asked_for(&page.lock().unwrap());
    assert_eq!((kind.as_str(), &pairs["link"]), ("manage", &held.record.id));

    manage(&held, Proof::<NoBrowser>::OwnerToken(token('e')))
        .await
        .unwrap();
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].line, "POST /api/v1/auth/manage/token");
    assert_eq!(asked[0].bearer.as_deref(), Some(token('a').0.as_str()));
    assert_eq!(asked[1].line, "POST /api/v1/auth/manage/owner");
    assert_eq!(asked[1].bearer.as_deref(), Some(token('e').0.as_str()));
    assert_eq!(asked[1].json(), json!({"linkId": held.record.id}));

    held.unlock(management(-1));
    assert!(held.session(Access::Management).is_err());
    held.unlock(management(5));
    held.lock();
    assert!(held.session(Access::Management).is_err());
}

#[tokio::test]
async fn an_older_server_is_told_from_one_that_cant_be_reached() {
    for (reply, expected) in [
        (
            Reply::Json(200, r#"{"version":1,"mode":"token"}"#.into()),
            Ok(Mode::Token),
        ),
        (
            Reply::Json(200, r#"{"version":1,"mode":"oidc"}"#.into()),
            Ok(Mode::Oidc),
        ),
        (
            Reply::Json(200, r#"{"version":2,"mode":"oidc"}"#.into()),
            Err(Error::TooOld),
        ),
        (refusal(401, "unauthorized"), Err(Error::TooOld)),
        (refusal(404, "not_found"), Err(Error::TooOld)),
        (Reply::Dies, Err(Error::Unreachable)),
    ] {
        let (origin, serving) = serve(vec![reply]).await;
        assert_eq!(look(&origin).await, expected);
        assert_eq!(serving.await.unwrap()[0].bearer, None);
    }
}

/// Against a real server on this computer that uses an owner token (`SIDELIGHT_TEST_SERVER_PORT` and
/// `SIDELIGHT_TEST_SERVER_TOKEN`), with nothing in its library: what a stand-in can't tell is whether both agree.
#[tokio::test]
#[ignore = "needs a sidelight-server running here"]
async fn a_real_server_agrees() {
    use super::super::{api, request::Outgoing};
    let port = std::env::var("SIDELIGHT_TEST_SERVER_PORT").unwrap();
    let owner: Private = std::env::var("SIDELIGHT_TEST_SERVER_TOKEN").unwrap().into();
    let origin = Origin::loopback(port.parse().unwrap());
    let folder = stand_in::folder("real");
    let vault = Vault::fake(&folder, false);
    assert_eq!(look(&origin).await, Ok(Mode::Token));
    let by_owner = || Proof::<NoBrowser>::OwnerToken(owner.clone());
    let mut held = link(origin.clone(), "Test desk", by_owner(), &vault)
        .await
        .unwrap();
    let (me, _) = api::about(&held).await.unwrap();
    assert!(me.role == api::Role::Admin && me.user.is_none());
    api::devices(&held).await.unwrap();
    api::work(&held).await.unwrap();
    assert!(api::apps(&held).await.unwrap().is_empty());

    let path = folder.join("not-an-app.ipa");
    std::fs::write(&path, b"nothing").unwrap();
    let file = Outgoing::file(&path).await.unwrap();
    let refused = api::import(&held, file).await.unwrap_err();
    assert_eq!(refused.code(), Some("invalid_ipa"));
    let gone = api::stop_managing(&held, &"a".repeat(64), "ipad").await;
    assert!(gone.unwrap_err().code().is_some());
    let mut order = api::Order::new(api::Action::Install, "ipad", &"a".repeat(64));
    let refused = api::order(&held, &order).await.unwrap_err();
    assert!(refused.code().is_some(), "{refused:?}");

    // What needs management is refused to the link itself, and heard once unlocked.
    let accounts = || Call::ask(Method::GET, &["assets"]);
    let everyday = held.session(Access::Everyday).unwrap();
    let locked = everyday.send::<serde_json::Value>(accounts()).await;
    assert_eq!(locked.unwrap_err(), Error::ManageRequired);
    let unlocked = manage(&held, by_owner()).await.unwrap();
    held.unlock(unlocked);
    let session = held.session(Access::Management).unwrap();
    session.send::<serde_json::Value>(accounts()).await.unwrap();
    order.confirm_share_key = true;
    assert!(
        api::order(&held, &order)
            .await
            .unwrap_err()
            .code()
            .is_some()
    );

    // An app nobody has: no icon, and nothing to sign.
    let icon = api::icon(&held, &"a".repeat(64)).await.unwrap_err();
    assert!(icon.code().is_some(), "{icon:?}");
    let export = api::Order::new(api::Action::Export, "ipad", &"a".repeat(64));
    let refused = api::order(&held, &export).await.unwrap_err();
    assert!(refused.code().is_some(), "{refused:?}");
    let file = tokio::fs::File::create(folder.join("signed.ipa")).await;
    let got = Default::default();
    let gone = api::exported(&held, &"a".repeat(32), &mut file.unwrap(), &got).await;
    use super::super::request::download::Cut;
    assert!(matches!(gone, Err(Cut::Server(error)) if error.code() == Some("not_found")));

    // The management screens' own requests, as far as they go without Apple, GitHub or a device.
    use super::super::manage::{self as server, AskSetup, Kind, NewAsset};
    // Accounts are listed by the server's worker program, which a plain build doesn't have beside it.
    match server::accounts(&held).await {
        Ok(accounts) => assert!(accounts.is_empty()),
        Err(error) => assert_eq!(error.code(), Some("worker_unavailable")),
    }
    assert!(server::sources(&held).await.unwrap().is_empty());
    // No worker, so nothing says whether it was revoked: never told as a plain no.
    let unsure = server::revoke(&held, "nobody", "c1").await.unwrap_err();
    assert_eq!(unsure, Error::Unknown);

    let path = folder.join("mine.entitlements");
    let plist =
        r#"<?xml version="1.0"?><plist version="1.0"><dict><key>a</key><true/></dict></plist>"#;
    std::fs::write(&path, plist).unwrap();
    let new = NewAsset {
        kind: Kind::Entitlements,
        file: path,
        password: Private::default(),
        profiles: Vec::new(),
    };
    // The server's helper reads the file. Without one the answer is unknown; a form it can't read is refused by code.
    match server::add_asset(&held, &new).await {
        Ok(added) => {
            let listed = server::assets(&held).await.unwrap();
            assert!(listed.len() == 1 && listed[0].id == added.id);
            assert!(listed[0].kind == Kind::Entitlements);
            server::remove_asset(&held, &added.id).await.unwrap();
        }
        Err(error) => assert_eq!(error, Error::Unknown),
    }
    let wrong = NewAsset {
        kind: Kind::Icon,
        ..new
    };
    let refused = server::add_asset(&held, &wrong).await.err().unwrap();
    assert!(refused.code().is_some(), "{refused:?}");
    assert!(server::assets(&held).await.unwrap().is_empty());

    let device = server::add_device(&held, "Test TV", api::Platform::Tv)
        .await
        .unwrap();
    let listed = api::devices(&held).await.unwrap();
    assert!(listed.iter().any(|one| one.id == device.id));
    let state = server::setup(&held, &device.id, &AskSetup::Look)
        .await
        .unwrap();
    assert!(!state.enrolled && state.step().is_none());
    // Not a pairing. Without its helper the server can't say so.
    let bytes = zeroize::Zeroizing::new(b"nothing".to_vec());
    let refused = server::send_tv_file(&held, &device.id, bytes).await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(
        server::inventory(&held, &device.id)
            .await
            .unwrap_err()
            .code()
            .is_some()
    );
    server::remove_device(&held, &device.id).await.unwrap();
    let listed = api::devices(&held).await.unwrap();
    assert!(listed.iter().all(|one| one.id != device.id));

    // Another computer's link is seen and ended from here, and only that one.
    std::fs::create_dir(folder.join("other")).unwrap();
    let other = Vault::fake(&folder.join("other"), false);
    let other = link(origin.clone(), "Other desk", by_owner(), &other)
        .await
        .unwrap();
    let listed = server::links(&held).await.unwrap();
    let theirs = listed.iter().find(|one| one.name == "Other desk").unwrap();
    server::remove_link(&held, &theirs.id).await.unwrap();
    let ended = api::devices(&other).await.unwrap_err();
    assert_eq!(ended, Error::Ended(Access::Everyday));
    assert_eq!(server::links(&held).await.unwrap().len(), listed.len() - 1);

    // Lock ends management on the server, and leaves the link.
    server::lock(&held).await.unwrap();
    let locked = server::assets(&held).await.err();
    assert_eq!(locked, Some(Error::Ended(Access::Management)));
    api::devices(&held).await.unwrap();

    api::unlink(&held).await.unwrap();
    let ended = api::devices(&held).await.unwrap_err();
    assert_eq!(ended, Error::Ended(Access::Everyday));
    api::unlink(&held).await.unwrap(); // already gone counts as done
    std::fs::remove_dir_all(folder).unwrap();
}
