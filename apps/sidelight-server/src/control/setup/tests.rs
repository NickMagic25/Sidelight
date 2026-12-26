use super::*;
use crate::control::fixture;
use std::fs;

fn ask(v: Value) -> Ask {
    serde_json::from_value(v).unwrap()
}

#[test]
fn only_tailnet_targets_and_expected_fields_reach_the_helper() {
    for address in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::5"] {
        let q = ask(json!({"action":"probe","address":address,"deviceId":"abc"}));
        assert!(q.valid());
        assert_eq!(
            serde_json::to_value(q).unwrap(),
            json!({"action":"probe","address":address})
        );
    }
    for address in [
        "100.63.0.1",
        "100.128.0.1",
        "100.100.100.100",
        "fd7a:115c:a1e0::53",
        "::ffff:100.64.0.1",
        "fd7a:115c:a1e0::1%en0",
        "127.0.0.1",
        "host",
    ] {
        assert!(!tailnet_address(address));
    }
    for host in ["https://example.invalid", "host:8080", "-flag", ""] {
        assert!(!ask(json!({"action":"receive","host":host})).valid());
    }
    assert!(!ask(json!({"action":"cancel"})).valid());
    assert!(!ask(json!({"action":"link","setupId":ticket()})).valid());
    assert!(safe_link("https://login.tailscale.com/a/fixture"));
    assert!(!safe_link(
        "https://login.tailscale.com@wrong.invalid/a/fixture"
    ));
    assert!(!safe_link(
        "https://login.tailscale.com.wrong.invalid/a/fixture"
    ));
    assert!(!safe_link("http://login.tailscale.com/a/fixture"));
}

#[tokio::test]
async fn external_proxies_skip_linking_but_still_require_a_pairing_and_a_routable_device() {
    use crate::network::Network;
    let tmp = tempfile::tempdir().unwrap();
    let mut s = crate::test_state(tmp.path()).await;
    let id = add_tv(&s);
    let tv = || devices::resolve(&s, &crate::auth::SYSTEM, &id).unwrap();
    fs::remove_file(tv().dir.join("approved-server.json")).unwrap();
    devices::set_address(&tv(), "100.90.0.11").unwrap();
    assert_eq!(status(&tv())["network"], "embedded");
    assert_eq!(status(&tv())["linked"], false);
    assert!(tv().reason().contains("Link"));

    let map = [("100.90.0.10".parse().unwrap(), "sidelight-tv".to_owned())].into();
    Arc::get_mut(&mut s).unwrap().network = Some(Network::Services(map));
    let tv = || devices::resolve(&s, &crate::auth::SYSTEM, &id).unwrap();
    let reply = status(&tv());
    assert_eq!(reply["network"], "external");
    assert_eq!(reply["linked"], true);
    assert!(tv().reason().contains("route"));
    let mut sessions = Sessions::default();
    assert_eq!(
        sessions.start(
            tv(),
            ask(json!({"action":"link","deviceId":id})),
            fixture("exit 1"),
            s.worker.clone().try_acquire_owned().unwrap(),
            || true,
        ),
        Err("not_configured")
    );
    assert!(sessions.task.is_none());
    assert_eq!(s.worker.available_permits(), 1);
    devices::set_address(&tv(), "100.90.0.10").unwrap();
    assert!(tv().reason().is_empty() || tv().reason().contains("Enable device changes"));
    fs::remove_file(tv().dir.join("ipad.plist")).unwrap();
    assert!(tv().reason().contains("Pair"));

    let proxy = "127.0.0.1:1055".parse().unwrap();
    Arc::get_mut(&mut s).unwrap().network = Some(Network::Socks5(proxy));
    assert!(s.routes_device("100.90.0.11"));
    assert!(!s.routes_device("100.100.100.100"));
    assert!(!s.routes_device("127.0.0.1"));
}

fn add_tv(s: &Shared) -> String {
    let tv = ticket();
    crate::write_json(
        &s.state.join("devices.json"),
        &json!([
            {"id":"default","platform":"ios","name":"Phone"},
            {"id":tv,"platform":"tvos","name":"TV"}
        ]),
    )
    .unwrap();
    let dir = s.state.join("devices").join(&tv);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("ipad.plist"), b"offline").unwrap();
    fs::write(dir.join("approved-server.json"), b"offline").unwrap();
    tv
}

#[tokio::test]
async fn one_device_and_tab_own_the_step_and_can_cancel_it() {
    let tmp = tempfile::tempdir().unwrap();
    let s = crate::test_state(tmp.path()).await;
    let status = ask(json!({"action":"status"}));
    let initial = begin(&s, &crate::auth::SYSTEM, status).await.unwrap();
    assert_eq!(initial["enrolled"], false);
    assert_eq!(initial["enabled"], enabled("SIDELIGHT_ALLOW_WEB_SETUP"));
    let tv = add_tv(&s);
    assert_eq!(
        begin(&s, &crate::auth::SYSTEM, ask(json!({"action":"status"}))).await,
        Err("device_not_found")
    );
    let request = ask(json!({"action":"receive","host":"test.example","deviceId":"default"}));
    let helper = fixture(
        r#"
        [ "$0" = setup ]
        [ "$SIDELIGHT_DEVICE_PLATFORM" = ios ]
        IFS= read -r input
        [ "$input" = '{"action":"receive","host":"test.example"}' ]
        echo '{"pairingCode":"12345678"}'
        exec /bin/sleep 10
    "#,
    );
    let mut sessions = s.control.setup.sessions.lock().await;
    let device = devices::resolve(&s, &crate::auth::SYSTEM, "default").unwrap();
    let permit = s.worker.clone().try_acquire_owned().unwrap();
    let result = sessions
        .start(device, request, helper, permit, || true)
        .unwrap();
    let id = result["setupId"].as_str().unwrap().to_owned();
    let step = sessions.attempts[&s.state.join("enrollment")].clone();
    drop(sessions);
    timeout(Duration::from_secs(3), async {
        while step.lock().await.pairing_code.is_none() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    assert_eq!(s.worker.available_permits(), 0);
    let status = |device: &str, id: &str| {
        begin(
            &s,
            &crate::auth::SYSTEM,
            ask(json!({"action":"status","deviceId":device,"setupId":id})),
        )
    };
    let other = status("default", "").await.unwrap();
    assert_eq!(other["step"], "receive");
    for field in ["setupId", "pairingCode", "outcome", "loginUrl"] {
        assert!(other.get(field).is_none());
    }
    let tv_status = status(&tv, "").await.unwrap();
    assert_eq!(tv_status["step"], "idle");
    assert_eq!(tv_status["enrolled"], true);
    assert_eq!(tv_status["linked"], true);
    assert_eq!(status(&tv, &id).await, Err("setup_expired"));
    assert_eq!(
        begin(
            &s,
            &crate::auth::SYSTEM,
            ask(json!({"action":"cancel","deviceId":"default","setupId":ticket()}))
        )
        .await,
        Err("setup_expired")
    );
    assert_eq!(
        status("default", &id).await.unwrap()["pairingCode"],
        "12345678"
    );
    begin(
        &s,
        &crate::auth::SYSTEM,
        ask(json!({"action":"cancel","deviceId":"default","setupId":id})),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(3), s.control.shutdown())
        .await
        .unwrap();
    let done = status("default", &id).await.unwrap();
    assert_eq!(done["outcome"], "cancelled");
    assert_eq!(done["step"], "idle");
    assert!(done.get("pairingCode").is_none());
    assert_eq!(s.worker.available_permits(), 1);
}

#[tokio::test]
async fn save_only_confirmed_addresses_in_the_selected_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let s = crate::test_state(tmp.path()).await;
    let tv = add_tv(&s);
    let mut sessions = s.control.setup.sessions.lock().await;
    let permit = || s.worker.clone().try_acquire_owned().unwrap();
    let probe = |address: &str| ask(json!({"action":"probe","deviceId":tv,"address":address}));
    let current = || devices::resolve(&s, &crate::auth::SYSTEM, &tv).unwrap();
    for (address, script) in [
        (
            "100.64.0.1",
            r#"read -r input; [ "$SIDELIGHT_DEVICE_PLATFORM" = tvos ]; echo '{"outcome":"succeeded"}'"#,
        ),
        (
            "100.64.0.2",
            r#"read -r input; echo '{"outcome":"failed","code":"device_identity_mismatch"}'"#,
        ),
        (
            "100.64.0.3",
            r#"read -r input; echo '{"outcome":"succeeded"}'; exit 1"#,
        ),
    ] {
        sessions
            .start(current(), probe(address), fixture(script), permit(), || {
                true
            })
            .unwrap();
        sessions.task.take().unwrap().await.unwrap();
        assert_eq!(current().address, "100.64.0.1");
        assert!(!s.state.join("device-address.json").exists());
    }
    // Confirmed only after the session that asked had ended.
    let found = fixture(r#"read -r input; echo '{"outcome":"succeeded"}'"#);
    sessions
        .start(current(), probe("100.64.0.5"), found, permit(), || false)
        .unwrap();
    sessions.task.take().unwrap().await.unwrap();
    assert_eq!(current().address, "100.64.0.1");
    let mut pinned = current();
    pinned.address_pinned = true;
    assert_eq!(
        sessions.start(
            pinned,
            probe("100.64.0.4"),
            fixture("exit 1"),
            permit(),
            || true
        ),
        Err("address_pinned")
    );
}

#[tokio::test]
async fn validate_events_and_the_terminal_exit_before_success() {
    for (program, result) in [
        (
            r#"read -r line; echo '{"loginUrl":"https://login.tailscale.com/a/abc"}'; echo '{"outcome":"succeeded"}'"#,
            Ok(None),
        ),
        (
            r#"read -r line; echo '{"outcome":"failed","code":"owner_mismatch"}'"#,
            Ok(Some("owner_mismatch".into())),
        ),
        (
            r#"read -r line; echo '{"loginUrl":"https://wrong.invalid/a/abc"}'"#,
            Err(INTERNAL),
        ),
        (
            r#"read -r line; echo '{"pairingCode":"11112222"}'"#,
            Err(INTERNAL),
        ),
        (
            r#"read -r line; echo '{"outcome":"succeeded","secret":"private"}'"#,
            Err(INTERNAL),
        ),
        (
            r#"read -r line; echo '{"outcome":"succeeded"}'; echo extra"#,
            Err(INTERNAL),
        ),
        (
            r#"read -r line; echo '{"outcome":"succeeded"}'; exit 1"#,
            Err(INTERNAL),
        ),
        (
            r#"read -r line; echo '{"outcome":"failed","code":"private"}'"#,
            Err(INTERNAL),
        ),
    ] {
        let mut helper = Helper::start(fixture(program)).unwrap();
        let step = Mutex::new(Attempt::new("link").0);
        assert_eq!(
            events(&mut helper, &ask(json!({"action":"link"})), &step).await,
            result
        );
    }
}

#[tokio::test]
async fn the_shared_receiver_is_only_for_whose_device_it_waits() {
    use crate::{
        auth::{Caller, SYSTEM},
        control::enrollment,
        identity::{Person, Role},
    };
    use axum::body::Body;
    use tokio::net::UnixListener;
    // Short enough for a socket's path on macOS.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let s = crate::test_state(tmp.path()).await;
    let person = |id: &str, role| {
        let id = id.repeat(64);
        let (name, email) = (id.clone(), String::new());
        Caller::browser(
            Person { id, name, email },
            role,
            String::new(),
            chrono::Utc::now(),
        )
    };
    let (ada, bob) = (person("a", Role::User), person("b", Role::User));
    let (boss, chief) = (person("c", Role::Admin), person("d", Role::Admin));
    crate::write_json(
        &s.state.join("devices.json"),
        &json!([
            {"id":"default","platform":"ios","name":"Hall"},
            {"id":"1".repeat(64),"platform":"ios","name":"Phone","owner":ada.id()},
            {"id":"2".repeat(64),"platform":"ios","name":"Phone","owner":bob.id()},
            {"id":"3".repeat(64),"platform":"ios","name":"Phone","owner":boss.id()}
        ]),
    )
    .unwrap();
    let listener = UnixListener::bind(s.state.join("enroll.sock")).unwrap();
    let connect = async |who: &Caller| {
        let req = Request::post("/api/v1/enrollment")
            .header("authorization", "Bearer fixture")
            .header("connection", "Upgrade")
            .header("upgrade", "sidelight-enrollment-v1")
            .body(Body::empty())
            .unwrap();
        let res = enrollment::handle(State(s.clone()), who.clone(), req).await;
        let accepted = timeout(Duration::from_millis(50), listener.accept()).await;
        // A refusal must not have used up the receiver's one attempt.
        assert_eq!(accepted.is_ok(), res.status() == 101);
        res.status().as_u16()
    };
    // Started in a terminal, as far as the server can tell.
    assert_eq!(connect(&ada).await, 409);
    assert_eq!(connect(&boss).await, 101);
    assert_eq!(connect(&SYSTEM).await, 101);

    let id = "1".repeat(64);
    let device = devices::resolve(&s, &ada, &id).unwrap();
    crate::private_dir(&device.dir).unwrap();
    let dir = device.dir.clone();
    let request = ask(json!({"action":"receive","host":"test.example","deviceId":id}));
    // It says nothing until told: before a code, nothing shows who listens.
    let helper = fixture(
        r#"
        read -r input
        while [ ! -e "$1/go" ]; do /bin/sleep 0.02; done
        echo '{"pairingCode":"12345678"}'
        exec /bin/sleep 10
    "#,
    );
    let permit = s.worker.clone().try_acquire_owned().unwrap();
    let mut sessions = s.control.setup.sessions.lock().await;
    sessions
        .start(device, request, helper, permit, || true)
        .unwrap();
    let step = sessions.attempts[&dir].clone();
    drop(sessions);
    assert_eq!(connect(&ada).await, 409);
    assert_eq!(connect(&boss).await, 409);
    fs::write(dir.join("go"), b"").unwrap();
    timeout(Duration::from_secs(3), async {
        while step.lock().await.pairing_code.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await
        }
    })
    .await
    .unwrap();
    for other in [&bob, &boss, &chief] {
        assert_eq!(connect(other).await, 409);
    }
    assert_eq!(connect(&ada).await, 101);
    s.control.setup.shutdown().await;
    assert_eq!(connect(&ada).await, 409);
}

#[tokio::test]
async fn a_step_is_not_cancelled_after_the_session_ended() {
    use crate::identity::{
        Role,
        tests::{ended_while, signed_in},
    };
    let tmp = tempfile::tempdir().unwrap();
    let (s, who) = signed_in(tmp.path(), Role::Admin).await;
    let device = devices::resolve(&s, &who, "default").unwrap();
    let dir = device.dir.clone();
    let mut sessions = s.control.setup.sessions.lock().await;
    let request = ask(json!({"action":"receive","host":"test.example","deviceId":"default"}));
    let permit = s.worker.clone().try_acquire_owned().unwrap();
    let helper = fixture("exec /bin/sleep 10");
    let started = sessions
        .start(device, request, helper, permit, || true)
        .unwrap();
    let step = sessions.attempts[&dir].clone();
    drop(sessions);
    let cancel =
        || ask(json!({"action":"cancel","deviceId":"default","setupId":started["setupId"]}));
    let held = step.lock().await;
    let late = ended_while(&s, begin(&s, &who, cancel()), held).await;
    assert_eq!(late, Err(SIGNED_OUT));
    assert!(step.lock().await.cancel.is_some());
    begin(&s, &crate::auth::SYSTEM, cancel()).await.unwrap();
    s.control.shutdown().await;
}

// Here, because what a removal waits for between two devices is private.
#[tokio::test]
async fn a_removal_stops_where_it_was_when_the_session_ended() {
    use crate::{
        devices::{Removal, remove_all_of},
        identity::{
            Role,
            tests::{ended_while, signed_in},
        },
    };
    // The last device goes, but not what only comes after all of them.
    for (count, left) in [(2, 1), (1, 0)] {
        let tmp = tempfile::tempdir().unwrap();
        let (s, who) = signed_in(tmp.path(), Role::Admin).await;
        let bob = "b".repeat(64);
        let ids: Vec<_> = (0..count).map(|_| ticket()).collect();
        let slots: Vec<_> = ids
            .iter()
            .map(|id| json!({"id":id,"platform":"ios","name":id[..9],"owner":bob}))
            .collect();
        for id in &ids {
            crate::private_dir(&s.state.join("devices").join(id)).unwrap();
        }
        let path = s.state.join("devices.json");
        crate::write_json(&path, &slots).unwrap();
        let mut last = false;
        let held = s.control.setup.sessions.lock().await;
        let remove = remove_all_of(&s, &who, &bob, || {
            last = true;
            Ok(())
        });
        let result = ended_while(&s, remove, held).await.unwrap();
        assert!(matches!(result, Removal::SignedOut));
        assert!(!last);
        let rows: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(rows.len(), left);
        assert!(rows.iter().all(|row| row["removing"] != true));
    }
}
