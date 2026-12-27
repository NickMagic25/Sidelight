use super::*;
use crate::control::fixture;
use axum::body::Body;
use serde_json::json;

// A single helper handles all prompts. Compare each line to catch accidental
// forwarding of a challenge ID, a password on the second request, or a device ID.
const FLOW: &str = r#"
IFS= read -r request
if [ "$request" = '{"action":"accounts"}' ]; then
    echo '{"status":"ok","accounts":[]}'
    exit
fi
[ "$request" = '{"action":"login","email":"test@example.invalid","password":"fake-password"}' ]
echo "$request" >&2
echo '{"status":"challenge","method":"device","phones":[{"id":"3","ending":"42"}]}'
IFS= read -r answer
[ "$answer" = '{"action":"sms","phoneId":"3"}' ]
echo '{"status":"challenge","method":"sms","phones":[]}'
IFS= read -r answer
[ "$answer" = '{"action":"code","code":"000000"}' ]
echo '{"status":"challenge","method":"sms","phones":[],"code":"code_refused"}'
IFS= read -r answer
[ "$answer" = '{"action":"code","code":"170042"}' ]
echo '{"status":"ok","accounts":[{"id":"test","email":"test@example.invalid","teamId":"ABCDE12345","selected":true,"expired":false}]}'
"#;

fn login() -> Value {
    json!({"action":"login","email":"test@example.invalid","password":"fake-password"})
}

async fn ask(c: &Accounts, worker: &Arc<Semaphore>, value: Value) -> Result<Value> {
    let ask: Ask = serde_json::from_value(value).unwrap();
    assert!(ask.valid());
    let reply = c.run(worker, ask, || true, |_| Ok(fixture(FLOW))).await?;
    assert!(!reply.to_string().contains("fake-password"));
    Ok(reply)
}

#[tokio::test]
async fn one_login_rotates_prompts_and_excludes_device_work() {
    let c = Accounts::default();
    let w = Arc::new(Semaphore::new(1));
    let send = |v| ask(&c, &w, v);
    let first = send(login()).await.unwrap();
    let id = &first["challengeId"];
    assert!(valid_ticket(id.as_str().unwrap()));
    assert_eq!(first["phones"][0]["ending"], "42");
    assert!(w.try_acquire().is_err());
    assert_eq!(
        send(json!({"action":"accounts"})).await.unwrap()["accounts"],
        json!([])
    );
    assert_eq!(
        send(json!({"action":"logout","accountId":"test"})).await,
        Err("busy")
    );
    let sms = send(json!({"action":"sms","phoneId":"3","challengeId":id}))
        .await
        .unwrap();
    assert_eq!(sms["method"], "sms");
    assert_ne!(sms["challengeId"], *id);
    assert_eq!(
        send(json!({"action":"cancel","challengeId":id})).await,
        Err("challenge_expired")
    );
    let retry = send(json!({"action":"code","code":"000000","challengeId":sms["challengeId"]}))
        .await
        .unwrap();
    assert_eq!(retry["code"], "code_refused");
    assert_ne!(retry["challengeId"], sms["challengeId"]);
    let code = json!({"action":"code","code":"170042","challengeId":retry["challengeId"]});
    assert_eq!(
        send(code.clone()).await.unwrap()["accounts"][0]["selected"],
        true
    );
    assert_eq!(send(code).await, Err("challenge_expired"));
    assert_eq!(w.available_permits(), 1);
}

#[tokio::test]
async fn replacement_cancel_expiry_and_shutdown_release_the_slot() {
    let c = Accounts::default();
    let w = Arc::new(Semaphore::new(1));
    let send = |v| ask(&c, &w, v);
    let old = send(login()).await.unwrap();
    let current = send(login()).await.unwrap();
    assert_ne!(old["challengeId"], current["challengeId"]);
    let cancel = json!({"action":"cancel","challengeId":current["challengeId"]});
    assert_eq!(send(cancel).await.unwrap()["accounts"], json!([]));
    assert_eq!(w.available_permits(), 1);
    let next = send(login()).await.unwrap();
    c.pending.lock().await.as_mut().unwrap().expires = Instant::now();
    assert_eq!(
        send(json!({"action":"code","code":"170042","challengeId":next["challengeId"]})).await,
        Err("challenge_expired")
    );
    assert_eq!(w.available_permits(), 1);
    send(login()).await.unwrap();
    c.shutdown().await;
    assert_eq!(w.available_permits(), 1);
}

#[tokio::test]
async fn unexpected_helper_data_and_failures_stay_private() {
    let c = Accounts::default();
    let w = Arc::new(Semaphore::new(1));
    for program in [
        r#"read -r line; echo "$line""#,
        r#"read -r line; echo '{"status":"ok","accounts":[],"code":"private"}'"#,
        r#"read -r line; echo '{"status":"error","code":"private"}'"#,
        r#"read -r line; echo '{"status":"challenge","method":"sms","phones":[],"challengeId":"self-issued"}'"#,
        r#"read -r line; echo '{"status":"challenge","method":"sms","phones":[{"id":"3","ending":"12","token":"private"}]}'"#,
        r#"read -r line; echo '{"status":"ok","accounts":[]}'; echo extra"#,
        r#"read -r line; echo '{"status":"ok","accounts":[]}'; exit 4"#,
    ] {
        let ask = serde_json::from_value(login()).unwrap();
        assert_eq!(
            c.run(&w, ask, || true, |_| Ok(fixture(program))).await,
            Err(INTERNAL)
        );
        assert_eq!(w.available_permits(), 1);
    }
}

#[tokio::test]
async fn strict_http_body_and_explicit_revoke_consent() {
    for (uri, content, body) in [
        ("/", "text/plain", login().to_string()),
        ("/?action=login", "application/json", login().to_string()),
        (
            "/",
            "application/json",
            r#"{"action":"accounts","password":"secret"}"#.into(),
        ),
        (
            "/",
            "application/json",
            r#"{"action":"accounts"} {}"#.into(),
        ),
        (
            "/",
            "application/json",
            r#"{"action":"accounts","action":"logout"}"#.into(),
        ),
        (
            "/",
            "application/json",
            format!(r#"{{"action":"accounts"}}{}"#, " ".repeat(16 << 10)),
        ),
    ] {
        let req = Request::builder()
            .uri(uri)
            .header("content-type", content)
            .body(Body::from(body))
            .unwrap();
        assert!(request::<Ask>(req).await.is_none());
    }
    let mut revoke = json!({"action":"revoke","accountId":"test","certificateId":"TEST123"});
    assert!(serde_json::from_value::<Ask>(revoke.clone()).is_err());
    revoke["confirm"] = json!(false);
    assert!(
        !serde_json::from_value::<Ask>(revoke.clone())
            .unwrap()
            .valid()
    );
    revoke["confirm"] = json!(true);
    let ask = serde_json::from_value::<Ask>(revoke.clone()).unwrap();
    assert!(ask.valid());
    assert_eq!(serde_json::to_value(&ask).unwrap(), revoke);
    assert!(valid_reply(&ask, &json!({"status":"ok"})));
    assert!(!valid_reply(
        &ask,
        &json!({"status":"ok","certificates":[]})
    ));
    for code in ["certificate_not_found", "revoke_unconfirmed"] {
        assert!(valid_reply(&ask, &json!({"status":"error","code":code})));
    }
    let worker = Arc::new(Semaphore::new(1));
    let lost = Accounts::default()
        .run(
            &worker,
            ask,
            || true,
            |_| Ok(fixture("read -r line; exit 2")),
        )
        .await;
    assert_eq!(lost, Err("revoke_unconfirmed"));
}

#[tokio::test]
async fn inventory_requires_an_unambiguous_device_and_uses_its_own_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let state = crate::test_state(tmp.path()).await;
    let ask = |id: &str| Ask::Inventory {
        device_id: id.into(),
    };
    let args = |cmd: &Command| {
        cmd.as_std()
            .get_args()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>()
    };
    let first = command(&state, &crate::auth::SYSTEM, &ask("")).unwrap();
    assert_eq!(
        args(&first),
        ["inventory".into(), state.state.join("enrollment")]
    );
    let tv = ticket();
    crate::write_json(
        &state.state.join("devices.json"),
        &json!([
            {"id":"default","platform":"ios","name":"Phone"},
            {"id":tv,"platform":"tvos","name":"Apple TV"}
        ]),
    )
    .unwrap();
    let device = devices::resolve(&state, &crate::auth::SYSTEM, &tv).unwrap();
    crate::private_dir(&device.dir).unwrap();
    devices::set_address(&device, "100.64.1.12").unwrap();
    assert!(matches!(
        command(&state, &crate::auth::SYSTEM, &ask("")),
        Err("device_not_found")
    ));
    assert!(matches!(
        command(&state, &crate::auth::SYSTEM, &ask("../default")),
        Err("device_not_found")
    ));
    let cmd = command(&state, &crate::auth::SYSTEM, &ask(&tv)).unwrap();
    assert_eq!(args(&cmd), ["inventory".into(), device.dir]);
    let get = |name: &str| {
        cmd.as_std()
            .get_envs()
            .find(|(key, _)| *key == name)
            .unwrap()
            .1
            .unwrap()
    };
    assert_eq!(get("SIDELIGHT_DEVICE_PLATFORM"), "tvos");
    assert_eq!(get("SIDELIGHT_DEVICE_ADDRESS"), "100.64.1.12");
    let inventory: Ask =
        serde_json::from_value(json!({"action":"inventory","deviceId":"tv"})).unwrap();
    assert_eq!(
        serde_json::to_value(&inventory).unwrap(),
        json!({"action":"inventory"})
    );
    assert!(valid_reply(
        &inventory,
        &json!({"status":"ok","model":"Fixture TV","system":"tvOS","developerMode":false,"apps":[],"profiles":[]})
    ));
}

#[tokio::test]
async fn an_open_sign_in_is_not_answered_or_dropped_after_the_session_ended() {
    let c = Accounts::default();
    let w = Arc::new(Semaphore::new(1));
    let id = ask(&c, &w, login()).await.unwrap()["challengeId"].clone();
    let sms = json!({"action":"sms","phoneId":"3","challengeId":id});
    for late in [
        sms.clone(),
        json!({"action":"cancel","challengeId":id}),
        login(),
    ] {
        let late = serde_json::from_value(late).unwrap();
        let reply = c.run(&w, late, || false, |_| Ok(fixture(FLOW))).await;
        assert_eq!(reply, Err(SIGNED_OUT));
    }
    // Still open, and its helper heard nothing.
    assert_eq!(ask(&c, &w, sms).await.unwrap()["method"], "sms");
}
