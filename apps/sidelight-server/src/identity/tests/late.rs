//! Requests that no longer count when they arrive or when their turn comes: the
//! page was loaded for someone else, or the credential ended while they waited.
use super::*;

#[tokio::test]
async fn a_page_loaded_for_someone_else_does_nothing() {
    let r = rig().await;
    let uma = r.person("Uma", "user").await;
    let vic = r.person("Vic", "admin").await;
    let (first, now) = (r.id(&uma).await, r.id(&vic).await);
    let As::Cookie(cookie) = &vic else {
        unreachable!()
    };
    // Uma's page, with the cookie that the browser's other tab replaced.
    let send = async |method: &str, path: &str, users: &[&str]| {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", HOST)
            .header("cookie", format!("__Host-sidelight={cookie}"))
            .header("origin", format!("https://{HOST}"))
            .header("x-sidelight-client", "web")
            .header("content-type", "application/json");
        for user in users {
            req = req.header("x-sidelight-user", *user);
        }
        let body = Body::from(json!({"name":"Phone","platform":"ios"}).to_string());
        r.raw(req.body(body).unwrap()).await
    };
    let changed =
        |res: &Reply| res.status == 409 && res.json()["error"]["code"] == "person_changed";
    let (wrong, twice, right) = ([first.as_str()], [now.as_str(); 2], [now.as_str()]);
    for (method, pattern) in access::contract() {
        let path = pattern.replace("{id}", &random_id());
        let read = method == "GET";
        let me = pattern == "/me";
        for (users, refused) in [
            (&wrong[..], !me),
            (&twice[..], !me),
            (&[""][..], !me),
            (&[][..], !read),
        ] {
            let res = send(&method, &path, users).await;
            assert_eq!(changed(&res), refused, "{method} {pattern} {users:?}");
            let text = String::from_utf8_lossy(&res.body).into_owned();
            assert!(!refused || !text.contains(&now), "{text}");
        }
        if pattern != "/auth/logout" {
            let res = send(&method, &path, &right).await;
            assert!(!changed(&res), "{method} {pattern}");
        }
    }
    // Only the right one of those added a device, and the session goes on.
    let devices = send("GET", "/devices", &right).await.json();
    let names = devices["devices"].as_array().unwrap().iter();
    assert_eq!(names.filter(|d| d["name"] == "Phone").count(), 1);
    let me = send("GET", "/me", &wrong).await;
    assert_eq!((me.status, &me.json()["user"]["id"]), (200, &json!(now)));

    // A bearer token is nobody's shared cookie.
    for token in [&r.desktop(&uma).await, &As::Bearer(OWNER.into())] {
        let As::Bearer(token) = token else {
            unreachable!()
        };
        let req = Request::get("/api/v1/devices")
            .header("authorization", format!("Bearer {token}"))
            .header("x-sidelight-user", &now)
            .body(Body::empty())
            .unwrap();
        assert_eq!(r.raw(req).await.status, 200);
    }
    assert_eq!(send("POST", "/auth/logout", &right).await.status, 204);
}

#[tokio::test]
async fn token_mode_ignores_whom_a_page_was_loaded_for() {
    let tmp = tempfile::tempdir().unwrap();
    let app = routes(test_state(tmp.path()).await, OWNER.into());
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("sidelight:{OWNER}"));
    for user in [None, Some("someone")] {
        let mut req = Request::post("/api/v1/devices")
            .header("host", HOST)
            .header("authorization", format!("Basic {basic}"))
            .header("origin", format!("https://{HOST}"))
            .header("x-sidelight-client", "web")
            .header("content-type", "application/json");
        if let Some(user) = user {
            req = req.header("x-sidelight-user", user);
        }
        let body = json!({"name":random_id()[..9],"platform":"ios"}).to_string();
        let res = app.clone().oneshot(req.body(Body::from(body)).unwrap());
        assert_eq!(res.await.unwrap().status(), 201);
    }
}

pub(super) fn ipa(version: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("Payload/Demo.app/Info.plist", options)
        .unwrap();
    let info = json!({"CFBundleDisplayName":"Demo","CFBundleIdentifier":"org.example.demo",
        "CFBundleShortVersionString":version,"CFBundleVersion":"1"});
    plist::to_writer_xml(&mut zip, &info).unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn a_slow_upload_does_not_land_after_the_session_ended() {
    let r = rig().await;
    let boss = r.person("Boss", "admin").await;
    let id = r.id(&boss).await;
    let As::Cookie(cookie) = &boss else {
        unreachable!()
    };
    let (send, rest) = tokio::sync::oneshot::channel::<()>();
    let mut start = ipa("1.0");
    let end = start.split_off(100);
    let parts = futures::stream::iter([Ok::<_, std::io::Error>(start)]).chain(
        futures::stream::once(async move {
            rest.await.unwrap();
            Ok(end)
        }),
    );
    use futures::StreamExt;
    let req = Request::post("/api/v1/apps")
        .header("host", HOST)
        .header("cookie", format!("__Host-sidelight={cookie}"))
        .header("origin", format!("https://{HOST}"))
        .header("x-sidelight-client", "web")
        .header("x-sidelight-user", id)
        .header("content-type", "application/octet-stream")
        .body(Body::from_stream(parts))
        .unwrap();
    let res = ended_while(&r.s, r.raw(req), Sends(Some(send))).await;
    assert_eq!(res.status, 401);
    assert!(r.s.catalog.list().await.unwrap().is_empty());
    let incoming = fs::read_dir(r.s.catalog.incoming()).unwrap();
    assert_eq!(incoming.count(), 0);
}
/// Lets the rest of a body through when it is dropped.
struct Sends(Option<tokio::sync::oneshot::Sender<()>>);
impl Drop for Sends {
    fn drop(&mut self) {
        let _ = self.0.take().unwrap().send(());
    }
}

#[tokio::test]
async fn library_changes_and_jobs_do_not_outlive_the_session() {
    let r = rig().await;
    let path = r.tmp.path().join("demo.ipa");
    let mut apps = Vec::new();
    for version in ["1.0", "2.0"] {
        fs::write(&path, ipa(version)).unwrap();
        apps.push(r.s.catalog.add(&path, || true).await.unwrap().id);
    }
    let boss = r.person("Boss", "admin").await;
    let new = json!({"name":"Phone","platform":"ios"});
    let device = r.send(&boss, "POST", "/devices", new).await.json()["id"].clone();
    let default = format!("/apps/{}/default", apps[0]);
    let res = r.send(&boss, "PUT", &default, Value::Null).await;
    assert_eq!(res.status, 204);
    let list = async || {
        let all = r.s.catalog.list().await.unwrap().into_iter();
        all.map(|app| (app.id, app.is_default)).collect::<Vec<_>>()
    };
    let before = (list().await, r.s.data.join("operations.json"));
    let ledger = fs::read(&before.1).unwrap();
    let mut asks = vec![
        ("PUT", format!("/apps/{}/default", apps[1]), Value::Null),
        ("DELETE", default, Value::Null),
        ("DELETE", format!("/apps/{}", apps[1]), Value::Null),
    ];
    if crate::enabled("SIDELIGHT_ALLOW_DEVICE_WRITES") {
        asks.push((
            "POST",
            "/operations".into(),
            json!({"deviceId":device,"action":"export","appId":apps[0],
                "options":{"signing":"adhoc"}}),
        ));
    }
    for (method, path, body) in asks {
        let boss = r.person("Boss", "admin").await;
        let held = r.s.catalog.hold().await;
        let ask = r.send(&boss, method, &path, body);
        let res = ended_while(&r.s, ask, held).await;
        assert_eq!(res.status, 401, "{method} {path}");
        assert_eq!(list().await, before.0, "{method} {path}");
        assert_eq!(fs::read(&before.1).unwrap(), ledger);
    }
}
