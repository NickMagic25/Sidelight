use super::*;
use crate::server::Mode;
use crate::server::stand_in::{self, Reply, refusal as refused, serve, token};

const OK: &str = r#"{"status":"ok"}"#;

fn json(body: &str) -> Reply {
    Reply::Json(200, body.to_owned())
}

/// Unlocked, at a server that gives these answers.
async fn unlocked(replies: Vec<Reply>) -> (Linked, tokio::task::JoinHandle<Vec<stand_in::Asked>>) {
    let (origin, serving) = serve(replies).await;
    let mut linked = stand_in::linked(origin, Mode::Token);
    linked.unlock(stand_in::management(5));
    (linked, serving)
}

#[tokio::test]
async fn a_sign_in_goes_out_once_with_management_and_shows_nothing() {
    let challenge = r#"{"status":"challenge","challengeId":"c1","method":"sms","code":"code_refused",
        "phones":[{"id":"1","ending":"42"},{"id":"2","ending":"<b>"}]}"#;
    let accounts = r#"{"status":"ok","accounts":[{"id":"a","email":"me@example.com","teamId":"T","selected":true,"expired":false}]}"#;
    let (linked, serving) = unlocked(vec![
        json(challenge),
        json(accounts),
        json(r#"{"status":"error","code":"account_unknown"}"#),
        Reply::Dies,
    ])
    .await;
    let (email, password) = (
        "me@example.com".to_owned().into(),
        "sesame".to_owned().into(),
    );
    let SignIn::Code(asked) = sign_in(&linked, &email, &password).await.unwrap() else {
        panic!("no challenge");
    };
    assert!(asked.by_text && asked.code.as_deref() == Some("code_refused"));
    assert_eq!(
        (
            asked.phones[0].ending.as_str(),
            asked.phones[1].ending.as_str()
        ),
        ("42", "")
    );
    let code: Private = "123456".to_owned().into();
    let done = send_code(&linked, &asked.id, &code).await.unwrap();
    assert!(matches!(&done, SignIn::Done(accounts) if accounts[0].selected));
    assert!(!format!("{asked:?} {done:?}").contains("example.com"));
    let unknown = sign_in(&linked, &email, &password).await.unwrap_err();
    assert_eq!(unknown.code(), Some("account_unknown"));
    // Whether it signed in isn't known, so nobody is told that it didn't.
    assert_eq!(
        sign_in(&linked, &email, &password).await,
        Err(Error::Unknown)
    );

    let asked = serving.await.unwrap();
    assert_eq!(asked.len(), 4);
    assert!(
        asked
            .iter()
            .all(|one| one.bearer.as_deref() == Some(token(stand_in::MANAGE).0.as_str()))
    );
    assert_eq!(
        asked[0].json(),
        json!({"action": "login", "email": "me@example.com", "password": "sesame"})
    );
    assert_eq!(
        asked[1].json(),
        json!({"action": "code", "challengeId": "c1", "code": "123456"})
    );
}

/// Only a plain no may be told as one: Apple can't undo a revocation.
#[tokio::test]
async fn a_revocation_nobody_confirmed_is_unknown() {
    let error = |code: &str| json(&format!(r#"{{"status":"error","code":"{code}"}}"#));
    for (reply, expected) in [
        (json(OK), Ok(())),
        (error("revoke_unconfirmed"), Err(Error::Unknown)),
        (error("internal_error"), Err(Error::Unknown)),
        (error("something_new"), Err(Error::Unknown)),
        (json(r#"{"status":"challenge"}"#), Err(Error::Unknown)),
        (Reply::Dies, Err(Error::Unknown)),
        (refused(502, "bad"), Err(Error::Unknown)),
        (
            error("certificate_not_found"),
            Err(refusal("certificate_not_found")),
        ),
    ] {
        let (linked, serving) = unlocked(vec![reply]).await;
        assert_eq!(revoke(&linked, "a", "c").await, expected);
        let asked = serving.await.unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].json()["confirm"], true);
    }
}

#[tokio::test]
async fn a_certificate_goes_with_its_password_and_profiles() {
    let folder = stand_in::folder("assets");
    let file = |name: &str| {
        let path = folder.join(name);
        std::fs::write(&path, name).unwrap();
        path
    };
    let new = NewAsset {
        kind: Kind::Certificate,
        file: file("mine.p12"),
        password: "sesame".to_owned().into(),
        profiles: vec![file("a.mobileprovision"), file("b.mobileprovision")],
    };
    let added = r#"{"id":"x","name":"mine","kind":"certificate"}"#;
    let list = r#"{"assets":[{"id":"x","name":"mine","kind":"certificate","expiresAt":"2030-01-01T00:00:00Z"},
        {"id":"y","name":"odd","kind":"spell"}]}"#;
    let (linked, serving) = unlocked(vec![Reply::Json(201, added.into()), json(list)]).await;
    assert_eq!(add_asset(&linked, &new).await.unwrap().id, "x");
    let listed = assets(&linked).await.unwrap();
    assert!(listed.len() == 1 && listed[0].expires_at.is_some());
    let asked = serving.await.unwrap();
    let body = String::from_utf8_lossy(&asked[0].body).into_owned();
    let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text}"));
    assert!(at("name=\"kind\"") < at("name=\"password\"") && at("sesame") < at("name=\"file\""));
    assert_eq!(body.matches("name=\"profile\"").count(), 2);
    assert!(!format!("{new:?}").contains("mine"));
    std::fs::remove_dir_all(folder).unwrap();

    for (name, takes) in [
        ("a.appex.zip", true),
        ("a.ZIP", false),
        (".deb", false),
        ("a.DEB", true),
    ] {
        assert_eq!(Kind::Tweak.takes(Path::new(name)), takes, "{name}");
    }
}

#[test]
fn only_public_links_reach_the_server() {
    for link in [
        "https://example.com/a.ipa",
        "https://github.com/me/app/releases/latest",
    ] {
        assert!(public_link(link), "{link}");
    }
    for link in [
        "http://example.com/a.ipa",
        "https://me:pw@example.com/",
        "https://example.com:8443/",
        "https://example.com/?token=1",
        "https://example.com/#a",
        "https://192.168.1.1/",
        "https://0x7f.1/",
        "https://[::1]/",
        "https://exa mple.com/",
    ] {
        assert!(!public_link(link), "{link}");
    }
    for (link, is) in [
        ("https://github.com/me/app", true),
        ("https://github.com/me/app/releases/", true),
        ("https://github.com/me", false),
        ("https://github.com/me/app.ipa", false),
        ("https://github.com/me/app/issues", false),
        ("https://example.com/me/app", false),
    ] {
        assert_eq!(is_repository(link), is, "{link}");
    }
}

#[tokio::test]
async fn a_change_to_a_source_is_done_only_when_the_server_shows_it() {
    let source = |devices: &str| {
        format!(
            r#"{{"source":{{"id":"s","url":"https://example.com","bundleId":"b","appId":"a","autoUpdateDevices":[{devices}],"checkedAt":""}}}}"#
        )
    };
    let (linked, serving) = unlocked(vec![
        json(&source("\"tv\"")),
        json(&source("")),
        Reply::Nothing,
        refused(404, "not_found"),
        json(r#"{"kind":"github","choices":[{"key":"k","prerelease":true}]}"#),
    ])
    .await;
    let on = Some(("tv", true));
    assert!(change_source(&linked, "s", on).await.is_ok());
    assert_eq!(
        change_source(&linked, "s", on).await.unwrap_err(),
        Error::Unknown
    );
    stop_following(&linked, "s").await.unwrap();
    stop_following(&linked, "s").await.unwrap(); // already gone
    // Pre-releases nobody asked for aren't offered.
    assert!(
        preview(&linked, "https://github.com/a/b", false)
            .await
            .is_err()
    );
    serving.await.unwrap();
}

/// "Busy" started nothing, so it's asked again. A lost answer may have, so it isn't.
#[tokio::test]
async fn a_setup_step_is_asked_again_only_while_busy() {
    let started = r#"{"status":"ok","enabled":true,"network":"embedded","step":"receive","setupId":"s1",
        "outcome":"working","pairingCode":"00123456"}"#;
    let busy = r#"{"status":"error","code":"busy"}"#;
    let (linked, serving) = unlocked(vec![json(busy), json(started), Reply::Dies]).await;
    let ask = AskSetup::Receive("server.example".into());
    let got = setup(&linked, "phone", &ask).await.unwrap();
    assert_eq!(got.pairing_code().unwrap().0.as_str(), "00123456");
    assert!(got.step() == Some(SetupStep::Receive) && !got.connected());
    assert!(!format!("{got:?}").contains("00123456"));
    assert_eq!(
        setup(&linked, "phone", &ask).await.unwrap_err(),
        Error::Unknown
    );
    let asked = serving.await.unwrap();
    assert_eq!(
        asked[1].json(),
        json!({"action": "receive", "host": "server.example", "deviceId": "phone"})
    );
}

#[test]
fn only_tailscales_own_page_is_ever_opened() {
    let page = |link: &str| {
        let setup: Setup = serde_json::from_value(json!({"loginUrl": link})).unwrap();
        setup.sign_in_page().map(|page| page.is_some())
    };
    assert_eq!(page("https://login.tailscale.com/a/123"), Ok(true));
    assert_eq!(page(""), Ok(false));
    for link in [
        "https://login.tailscale.com.example.net/a",
        "https://login.tailscale.com:444/a",
        "https://me@login.tailscale.com/a",
        "http://login.tailscale.com/a",
        "file:///Applications",
    ] {
        assert_eq!(page(link), Err(()), "{link}");
    }
}

/// The lock goes out with the link's own token. So do the two lists an everyday link may read.
#[tokio::test]
async fn locking_and_looking_need_only_the_link() {
    let (origin, serving) = serve(vec![
        Reply::Nothing,
        json(r#"{"links":[{"id":"ab","name":"Desk","lastUsedAt":null},{"id":"../x","name":"odd"}]}"#),
        json(r#"{"status":"ok","apps":[{"bundleId":"b","server":true}],"profiles":[],"developerMode":true}"#),
    ])
    .await;
    let linked = stand_in::linked(origin, Mode::Oidc);
    lock(&linked).await.unwrap();
    assert_eq!(links(&linked).await.unwrap().len(), 1);
    assert!(inventory(&linked, "phone").await.unwrap().apps[0].server);
    // Anything else is refused here, before the server is asked.
    assert_eq!(remove_link(&linked, "ab").await, Err(Error::ManageRequired));
    assert_eq!(accounts(&linked).await.unwrap_err(), Error::ManageRequired);
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].line, "DELETE /api/v1/auth/manage");
    assert!(
        asked
            .iter()
            .all(|one| one.bearer.as_deref() == Some(token(stand_in::LINK).0.as_str()))
    );
}
