use super::*;
use crate::control::fixture;
use axum::body::{Body, to_bytes};
use std::{fs, os::unix::fs::symlink};
use tower::ServiceExt;

// No live discovery, Apple services or credentials. The fixture rejects any
// extra argument, setupId, or initial discover line.
const FLOW: &str = r#"
[ "$0" = web-tv ] && [ "$#" -eq 1 ]
[ "$SIDELIGHT_DEVICE_PLATFORM" = tvos ]
[ "$SIDELIGHT_ALLOW_WEB_SETUP" = 1 ]
echo '{"status":"choose","devices":[{"id":"0","name":"Living Room"},{"id":"3","name":"Den"}]}'
IFS= read -r first
[ "$first" = '{"action":"select","id":"3"}' ]
echo '{"status":"code"}'
IFS= read -r second
[ "$second" = '{"action":"code","code":"001234"}' ]
echo "$second" >&2
umask 077
set -C
echo fixture > "$1/ipad.plist"
echo '{"status":"ok"}'
"#;

async fn state(tmp: &tempfile::TempDir) -> (Shared, Device, Device) {
    let s = crate::test_state(tmp.path()).await;
    let first = ticket();
    let second = ticket();
    crate::write_json(
        &s.state.join("devices.json"),
        &json!([
            {"id":"default","platform":"ios","name":"Phone"},
            {"id":first,"platform":"tvos","name":"Den"},
            {"id":second,"platform":"tvos","name":"Other"}
        ]),
    )
    .unwrap();
    let first = devices::resolve(&s, &crate::auth::SYSTEM, &first).unwrap();
    let second = devices::resolve(&s, &crate::auth::SYSTEM, &second).unwrap();
    for device in [&first, &second] {
        crate::private_dir(&device.dir).unwrap();
    }
    (s, first, second)
}

fn action(v: Value) -> Ask {
    let ask: Ask = serde_json::from_value(v).unwrap();
    assert!(ask.valid());
    ask
}

async fn send(s: &Shared, device: &Device, v: Value) -> Result<Value> {
    s.control
        .tv
        .run(
            s,
            &crate::auth::SYSTEM,
            device,
            action(v),
            || fixture(FLOW),
            Instant::now() + Duration::from_secs(2),
        )
        .await
}

#[tokio::test]
async fn pairing_is_bound_to_a_single_device_and_reserved_until_the_final_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, other) = state(&tmp).await;
    let discover = json!({"action":"discover"});
    let answer = send(&s, &tv, discover.clone()).await.unwrap();
    let id = &answer["setupId"];
    assert!(valid_ticket(id.as_str().unwrap()));
    assert_eq!(answer["status"], "choose");
    assert_eq!(answer["devices"][1]["name"], "Den");
    assert_eq!(s.worker.available_permits(), 0);
    assert_eq!(send(&s, &other, discover.clone()).await, Err("busy"));
    let select = json!({"action":"select","setupId":id,"id":"3"});
    assert_eq!(send(&s, &other, select.clone()).await, Err(EXPIRED));
    assert_eq!(
        send(&s, &tv, json!({"action":"cancel","setupId":ticket()})).await,
        Err(EXPIRED)
    );
    assert_eq!(
        send(&s, &tv, select).await.unwrap(),
        json!({"status":"code","setupId":id})
    );
    assert!(tv.identity().is_none());
    assert_eq!(s.worker.available_permits(), 0);
    let code = json!({"action":"code","setupId":id,"code":"001234"});
    assert_eq!(
        send(&s, &tv, code.clone()).await.unwrap(),
        json!({"status":"ok"})
    );
    assert!(saved(&tv));
    assert!(other.identity().is_none());
    assert_eq!(s.worker.available_permits(), 1);
    assert_eq!(send(&s, &tv, code).await, Err(EXPIRED));
    assert_eq!(send(&s, &tv, discover).await, Err(OCCUPIED));
    assert_eq!(fs::read(tv.dir.join("ipad.plist")).unwrap(), b"fixture\n");
}

#[test]
fn no_addresses_and_no_code_without_a_session() {
    let id = ticket();
    for bad in [
        json!({"action":"discover","host":"10.0.0.1"}),
        json!({"action":"select","setupId":id,"id":"0","port":22}),
        json!({"action":"select","setupId":id,"id":"32"}),
        json!({"action":"select","setupId":id,"id":"-1"}),
        json!({"action":"select","setupId":id,"id":"01"}),
        json!({"action":"select","setupId":id,"id":0}),
        json!({"action":"code","code":"123456"}),
        json!({"action":"code","setupId":id,"code":"12345"}),
        json!({"action":"code","setupId":id,"code":"1234567"}),
        json!({"action":"code","setupId":id,"code":"12345x"}),
        json!({"action":"code","setupId":id,"code":123456}),
        json!({"action":"cancel","setupId":"stale"}),
    ] {
        assert!(!serde_json::from_value::<Ask>(bad).is_ok_and(|q| q.valid()));
    }
    assert!(index("0") && index("31"));
    for name in [
        "",
        "https://example.test",
        "127.0.0.1:8888",
        "TV\u{202e}name",
        "TV\nroom",
    ] {
        assert!(
            !Choice {
                id: "0".into(),
                name: name.into()
            }
            .valid()
        );
    }
}

#[tokio::test]
async fn protects_the_route_before_parsing() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, _) = state(&tmp).await;
    let app = crate::routes(s.clone(), "fixture".into());
    let _permit = s.worker.try_acquire().unwrap();
    let enabled = enabled("SIDELIGHT_ALLOW_WEB_SETUP");
    for (authorized, origin, expected) in [
        (false, None, 401),
        (true, Some("https://elsewhere.example"), 403),
        (true, Some("http://store.example"), 403),
        (
            true,
            Some("https://store.example"),
            if enabled { 400 } else { 403 },
        ),
    ] {
        let mut req = Request::builder()
            .uri(format!("/api/v1/devices/{}/tv-setup", tv.id))
            .method("POST")
            .header("host", "store.example")
            .header("content-type", "application/json");
        if authorized {
            req = req.header("authorization", "Bearer fixture");
        }
        if let Some(origin) = origin {
            req = req.header("origin", origin);
        }
        let response = app
            .clone()
            .oneshot(
                req.body(Body::from(r#"{"action":"code","code":"123456"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = to_bytes(response.into_body(), 2048).await.unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("123456"));
    }
}

#[tokio::test]
async fn only_the_observed_choices_are_accepted_and_records_cannot_be_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, other) = state(&tmp).await;
    for wrong in ["select", "code"] {
        let result = send(&s, &tv, json!({"action":"discover"})).await.unwrap();
        let id = &result["setupId"];
        let body = if wrong == "select" {
            json!({"action":"select","setupId":id,"id":"2"})
        } else {
            json!({"action":"code","setupId":id,"code":"123456"})
        };
        assert_eq!(send(&s, &tv, body).await, Err(INVALID));
        assert_eq!(s.worker.available_permits(), 1);
    }
    let found = send(&s, &tv, json!({"action":"discover"})).await.unwrap();
    let record = tv.dir.join("ipad.plist");
    fs::write(&record, b"existing").unwrap();
    assert_eq!(
        send(
            &s,
            &tv,
            json!({"action":"select","setupId":found["setupId"],"id":"3"})
        )
        .await,
        Err(OCCUPIED)
    );
    assert_eq!(fs::read(&record).unwrap(), b"existing");
    symlink(&record, other.dir.join("ipad.plist")).unwrap();
    assert!(!saved(&other));
    assert_eq!(
        send(&s, &other, json!({"action":"discover"})).await,
        Err(OCCUPIED)
    );
    assert_eq!(s.worker.available_permits(), 1);
}

async fn discover(s: &Shared, tv: &Device, script: &'static str) -> Result<Value> {
    s.control
        .tv
        .run(
            s,
            &crate::auth::SYSTEM,
            tv,
            Ask::Discover {},
            || fixture(script),
            Instant::now() + Duration::from_secs(2),
        )
        .await
}

#[tokio::test]
async fn reject_private_fields_unrecognized_errors_and_success_without_a_record() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, _) = state(&tmp).await;
    for (script, expected) in [
        (
            r#"echo '{"status":"error","code":"discovery_failed"}'"#,
            "discovery_failed",
        ),
        (r#"echo '{"status":"error","code":"private"}'"#, INTERNAL),
        (
            r#"echo '{"status":"error","code":"busy","private":"text"}'"#,
            INTERNAL,
        ),
        (r#"echo '{"status":"choose","devices":[]}'"#, "no_devices"),
        (
            r#"echo '{"status":"choose","devices":[{"id":"0","name":"TV","host":"10.0.0.1"}]}'"#,
            INTERNAL,
        ),
        (
            r#"echo '{"status":"choose","devices":[{"id":"0","name":"TV"},{"id":"0","name":"TV"}]}'"#,
            INTERNAL,
        ),
        (
            r#"echo '{"status":"choose","devices":[{"id":"0","name":"Bad\nname"}]}'"#,
            INTERNAL,
        ),
        (
            r#"echo '{"status":"choose","devices":[{"id":"0","name":"TV"}],"setupId":"private"}'"#,
            INTERNAL,
        ),
        (r#"echo '{"status":"ok"}'"#, INTERNAL),
    ] {
        assert_eq!(discover(&s, &tv, script).await, Err(expected));
        assert_eq!(s.worker.available_permits(), 1);
    }
    let answer = discover(
        &s,
        &tv,
        r#"
        echo '{"status":"choose","devices":[{"id":"0","name":"TV"}]}'
        read -r line; echo '{"status":"code"}'
        read -r line; echo '{"status":"ok"}'
    "#,
    )
    .await
    .unwrap();
    let id = &answer["setupId"];
    send(&s, &tv, json!({"action":"select","setupId":id,"id":"0"}))
        .await
        .unwrap();
    assert_eq!(
        send(
            &s,
            &tv,
            json!({"action":"code","setupId":id,"code":"123456"})
        )
        .await,
        Err(OCCUPIED)
    );
    assert_eq!(s.worker.available_permits(), 1);
}

#[tokio::test]
async fn cancellation_interrupts_a_blocked_step_and_a_new_discovery_can_start() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, _) = state(&tmp).await;
    let answer = discover(
        &s,
        &tv,
        r#"
        echo '{"status":"choose","devices":[{"id":"0","name":"TV"}]}'
        read -r line
        exec /bin/sleep 10
    "#,
    )
    .await
    .unwrap();
    let id = &answer["setupId"];
    let select = json!({"action":"select","setupId":id,"id":"0"});
    let cancel = json!({"action":"cancel","setupId":id});
    let waiter = {
        let s = s.clone();
        let tv = tv.clone();
        tokio::spawn(async move { send(&s, &tv, select).await })
    };
    timeout(Duration::from_secs(1), async {
        let current = s.control.tv.active.lock().await.upgrade().unwrap();
        while current.live.try_lock().is_ok() {
            tokio::task::yield_now().await
        }
        assert_eq!(send(&s, &tv, cancel).await, Ok(json!({"status":"ok"})));
        assert_eq!(waiter.await.unwrap(), Err(EXPIRED));
    })
    .await
    .unwrap();
    assert_eq!(s.worker.available_permits(), 1);
    let next = send(&s, &tv, json!({"action":"discover"})).await.unwrap();
    assert_ne!(next["setupId"], *id);
    s.control.shutdown().await;
    assert_eq!(s.worker.available_permits(), 1);
}

#[tokio::test]
async fn no_input_and_no_reply_have_separate_deadlines_and_both_release_the_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, tv, _) = state(&tmp).await;
    let result = s
        .control
        .tv
        .run(
            &s,
            &crate::auth::SYSTEM,
            &tv,
            Ask::Discover {},
            || fixture("exec /bin/sleep 10"),
            Instant::now() + Duration::from_millis(20),
        )
        .await;
    assert_eq!(result, Err("time_limit"));
    assert_eq!(s.worker.available_permits(), 1);
    let idle = Session::start(
        &s,
        &crate::auth::SYSTEM,
        &tv,
        fixture(FLOW),
        Instant::now() + Duration::from_millis(400),
    )
    .unwrap();
    idle.turn(&tv, Ask::Discover {}, Instant::now() + STEP)
        .await
        .unwrap();
    assert_eq!(s.worker.available_permits(), 0);
    let _permit = timeout(Duration::from_secs(2), s.worker.acquire())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        idle.turn(&tv, Ask::Discover {}, Instant::now() + STEP)
            .await,
        Err(EXPIRED)
    );
}

#[tokio::test]
async fn an_open_pairing_is_not_answered_or_stopped_after_the_session_ended() {
    use crate::identity::{
        Role,
        tests::{ended_while, signed_in},
    };
    for (then, body) in [
        ("select", json!({"action":"select","id":"3"})),
        ("code", json!({"action":"code","code":"001234"})),
        ("cancel", json!({"action":"cancel"})),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (s, who) = signed_in(tmp.path(), Role::User).await;
        let id = ticket();
        crate::write_json(
            &s.state.join("devices.json"),
            &json!([{"id":id,"platform":"tvos","name":"Den","owner":who.id()}]),
        )
        .unwrap();
        let tv = devices::resolve(&s, &who, &id).unwrap();
        crate::private_dir(&tv.dir).unwrap();
        let found = send(&s, &tv, json!({"action":"discover"})).await.unwrap();
        let with = |mut body: Value| {
            body["setupId"] = found["setupId"].clone();
            body
        };
        if then == "code" {
            let select = with(json!({"action":"select","id":"3"}));
            send(&s, &tv, select).await.unwrap();
        }
        let until = Instant::now() + Duration::from_secs(2);
        let command = || fixture(FLOW);
        let held = s.control.tv.active.lock().await;
        let ask = action(with(body.clone()));
        let late = s.control.tv.run(&s, &who, &tv, ask, command, until);
        assert_eq!(ended_while(&s, late, held).await, Err(SIGNED_OUT), "{then}");
        // The helper heard nothing: whoever may still answer can go on.
        assert_eq!(s.worker.available_permits(), 0, "{then}");
        assert!(!saved(&tv));
        assert!(send(&s, &tv, with(body)).await.is_ok(), "{then}");
    }
}
