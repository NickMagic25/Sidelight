use super::super::api::{self, Action, Order};
use super::super::stand_in::{self, Reply, linked, management, refusal, serve, token};
use super::super::{Linked, Mode};
use super::*;

const PROXY: &str = "HTTP/1.1 401 No\r\nConnection: close\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nno";

async fn asked_once<T>(reply: Reply, run: impl AsyncFnOnce(Linked) -> Result<T>) -> Result<T> {
    let (origin, serving) = serve(vec![reply]).await;
    let result = run(linked(origin, Mode::Oidc)).await;
    // One request each: nothing is ever sent again by itself.
    assert_eq!(serving.await.unwrap().len(), 1);
    result
}

async fn install(linked: Linked) -> Result<api::Job> {
    api::order(
        &linked,
        &Order::new(Action::Install, "ipad", &"ab".repeat(32)),
    )
    .await
}

/// The one thing a person has to be told right: whether the change may have been made.
#[tokio::test]
async fn a_lost_answer_is_unknown_for_a_change_and_nothing_for_a_look() {
    let odd = || Reply::Json(200, "<html>".into());
    for reply in [
        Reply::Dies,
        odd(),
        refusal(502, "bad_gateway"),
        Reply::Raw(PROXY.into()),
    ] {
        assert_eq!(
            asked_once(reply, install).await.unwrap_err(),
            Error::Unknown
        );
    }
    for reply in [Reply::Dies, odd(), Reply::Raw(PROXY.into())] {
        let look = asked_once(reply, async |linked| api::apps(&linked).await);
        assert_eq!(look.await.unwrap_err(), Error::Unreachable);
    }
    // Nobody listening: it was never sent.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    let nobody = install(linked(Origin::loopback(port), Mode::Oidc)).await;
    assert_eq!(nobody.unwrap_err(), Error::Unreachable);
}

#[tokio::test]
async fn the_servers_refusals_are_final_and_only_its_own_401_ends_the_link() {
    let refused = asked_once(refusal(409, "busy"), install).await.unwrap_err();
    assert_eq!(refused.code(), Some("busy"));
    let unready = asked_once(refusal(501, "not_available"), install).await;
    assert_eq!(unready.unwrap_err().code(), Some("not_available"));
    let role = asked_once(refusal(403, "forbidden"), install).await;
    assert_eq!(role.unwrap_err().code(), Some("forbidden"));
    let locked = asked_once(refusal(403, "manage_required"), install).await;
    assert_eq!(locked.unwrap_err(), Error::ManageRequired);
    let ended = asked_once(refusal(401, "unauthorized"), install).await;
    assert_eq!(ended.unwrap_err(), Error::Ended(Access::Everyday));
}

/// Management ending must not be taken for the link ending, or an hour's end would unlink the computer.
#[tokio::test]
async fn each_credential_goes_only_where_it_belongs() {
    let (origin, serving) = serve(vec![
        refusal(401, "unauthorized"),
        refusal(401, "unauthorized"),
    ])
    .await;
    let mut held = linked(origin, Mode::Oidc);
    let mut order = Order::new(Action::Install, "ipad", "app");
    order.options = serde_json::json!({"certificateId": "x"}).into();
    let locked = api::order(&held, &order).await;
    assert_eq!(locked.unwrap_err(), Error::ManageRequired); // without a request
    held.unlock(management(5));
    let ended = api::order(&held, &order).await.unwrap_err();
    assert_eq!(ended, Error::Ended(Access::Management));
    let everyday = api::devices(&held).await.unwrap_err();
    assert_eq!(everyday, Error::Ended(Access::Everyday));
    let asked = serving.await.unwrap();
    assert_eq!(asked[0].bearer.as_deref(), Some(token('b').0.as_str()));
    assert_eq!(asked[1].bearer.as_deref(), Some(token('a').0.as_str()));
}

#[tokio::test]
async fn a_redirect_is_never_followed() {
    let elsewhere = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    let look = asked_once(Reply::Raw(elsewhere.into()), async |linked| {
        api::devices(&linked).await
    });
    assert_eq!(look.await.unwrap_err(), Error::Unreachable);
}

/// The server takes exactly these fields and refuses any other.
#[tokio::test]
async fn an_order_says_only_what_was_asked() {
    let job = r#"{"id":"1","action":"install","deviceId":"ipad","appId":"a","bundleId":"b",
        "createdAt":"2026-12-26T10:00:00Z","status":"on_the_moon","automatic":false,"autoRefresh":true}"#;
    let (origin, serving) = serve(vec![
        Reply::Json(202, job.into()),
        Reply::Json(202, job.into()),
        Reply::Json(
            200,
            r#"{"appId":"a","deviceId":"ipad","bundleId":"b","autoRefresh":true}"#.into(),
        ),
        Reply::Nothing,
    ])
    .await;
    let held = linked(origin, Mode::Token);
    let mut order = Order::new(Action::Install, "ipad", "a");
    order.auto_refresh = Some(true);
    order.confirm_replace = true;
    order.options = serde_json::json!({"name": "Mine"}).into();
    let made = api::order(&held, &order).await.unwrap();
    assert_eq!(made.status, api::Status::Uncertain); // one this app doesn't know
    api::order(&held, &Order::new(Action::Refresh, "ipad", "a"))
        .await
        .unwrap();
    api::auto_refresh(&held, "a", "i pad&x", true)
        .await
        .unwrap();
    api::stop_managing(&held, "a", "ipad").await.unwrap();
    let asked = serving.await.unwrap();
    assert_eq!(
        asked[0].json(),
        serde_json::json!({"deviceId": "ipad", "action": "install", "appId": "a", "autoRefresh": true,
            "options": {"name": "Mine"}, "confirmReplace": true})
    );
    assert_eq!(
        asked[1].json(),
        serde_json::json!({"deviceId": "ipad", "action": "refresh", "appId": "a"})
    );
    assert_eq!(
        asked[2].line,
        "PUT /api/v1/installations/a?deviceId=i+pad%26x"
    );
    assert_eq!(
        asked[3].line,
        "DELETE /api/v1/installations/a?deviceId=ipad"
    );
}

#[tokio::test]
async fn an_id_cant_become_another_address() {
    let held = linked(Origin::parse("https://server.example").unwrap(), Mode::Oidc);
    for id in ["..", "a/b", "a?b", "a#b", "%2e", ""] {
        let call = Call::change(Method::DELETE, &["links", id]);
        let session = held.session(Access::Everyday).unwrap();
        assert_eq!(session.done(call).await.unwrap_err(), Error::Unreachable);
    }
}

#[tokio::test]
async fn an_upload_sends_the_file_as_it_is_and_knows_when_it_all_left() {
    let folder = stand_in::folder("upload");
    let path = folder.join("App.ipa");
    let bytes: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let (origin, serving) = serve(vec![refusal(409, "duplicate"), Reply::Dies]).await;
    let held = linked(origin, Mode::Oidc);

    let file = Outgoing::file(&path).await.unwrap();
    let sent = file.sent();
    let refused = api::import(&held, file).await.unwrap_err();
    assert_eq!(refused.code(), Some("duplicate"));
    assert_eq!(sent.part(), 1.0);
    // All of it left, so the server may have kept it.
    let file = Outgoing::file(&path).await.unwrap();
    assert_eq!(api::import(&held, file).await.unwrap_err(), Error::Unknown);
    let asked = serving.await.unwrap();
    assert!(asked[0].body == bytes);
    assert!(
        asked[0]
            .head
            .contains("content-type: application/octet-stream\r\n")
    );

    // Far more than the connection holds by itself, cut off at the start: the server can't have kept it.
    std::fs::write(&path, vec![7; 40_000_000]).unwrap();
    let (origin, serving) = serve(vec![Reply::DiesEarly]).await;
    let file = Outgoing::file(&path).await.unwrap();
    let cut = api::import(&linked(origin, Mode::Oidc), file).await;
    assert_eq!(cut.unwrap_err(), Error::Unreachable);
    serving.await.unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn a_form_carries_fields_and_files_whatever_their_names() {
    let folder = stand_in::folder("form");
    let path = folder.join("My \"cert\".p12");
    std::fs::write(&path, b"\x00key\r\n--").unwrap();
    let form = Form::new()
        .field("password", &"pass".to_owned().into())
        .file("file", &path)
        .await
        .unwrap();
    let boundary = form.boundary.clone();
    let (origin, serving) = serve(vec![Reply::Nothing]).await;
    let session = linked(origin, Mode::Oidc)
        .session(Access::Everyday)
        .unwrap();
    session
        .done(Call::change(Method::POST, &["assets"]).form(form))
        .await
        .unwrap();
    let asked = serving.await.unwrap();
    let expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"password\"\r\n\r\npass\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"My %22cert%22.p12\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n\0key\r\n--\r\n--{boundary}--\r\n"
    );
    assert_eq!(String::from_utf8_lossy(&asked[0].body), expected);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn nothing_private_reaches_a_diagnostic() {
    let held = linked(
        Origin::parse("https://private.example").unwrap(),
        Mode::Oidc,
    );
    let text = format!(
        "{held:?} {:?} {:?}",
        held.session(Access::Everyday),
        management(5)
    );
    assert!(!text.contains("private.example") && !text.contains("aaaa") && !text.contains("bbbb"));
    assert!(!text.contains("Desk"));
}
