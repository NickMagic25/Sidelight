use super::*;
use crate::{private_dir, test_state};
use dispatch::Receipt;

fn job(device: &str, action: &str) -> Job {
    Job {
        id: crate::random_id(),
        device_id: device.into(),
        action: action.into(),
        app_id: "a".repeat(64),
        bundle_id: "org.example.test".into(),
        created_at: Utc::now(),
        status: "running".into(),
        code: None,
        options: json!({"name":"Demo"}),
        auto_refresh: true,
        automatic: false,
        signing_team: "ABCDE12345".into(),
        identity: format!("private-{device}"),
        confirm_replace: false,
        confirm_share_key: false,
        export_until: None,
    }
}

fn success(code: &str, now: DateTime<Utc>) -> Receipt {
    Receipt {
        status: "succeeded".into(),
        code: code.into(),
        expires_at: Some(now + TimeDelta::days(7)),
        installed_bundle_id: "org.example.test.ABCDE12345".into(),
    }
}

#[test]
fn a_new_certificate_has_the_teams_other_apps_signed_again() {
    let now = Utc::now();
    let mut l = Ledger::default();
    for (device, change) in [
        ("phone", json!({})),
        ("tablet", json!({})),
        ("other-team", json!({"signingTeam":"ZYXWV98765"})),
        ("own-certificate", json!({"options":{"certificateId":"c"}})),
        ("by-hand", json!({"autoRefresh":false})),
    ] {
        let mut asked = serde_json::to_value(job(device, "install")).unwrap();
        let change = change.as_object().unwrap().clone();
        asked.as_object_mut().unwrap().extend(change);
        l.queue(serde_json::from_value(asked).unwrap());
        l.finish(success("installed", now), now);
    }
    let usual = Some(now + TimeDelta::days(5));
    let due = |l: &Ledger| {
        l.installations
            .iter()
            .map(|i| i.next_refresh_at)
            .collect::<Vec<_>>()
    };
    assert_eq!(due(&l), [usual, usual, usual, usual, None]);
    l.queue(job("tv", "install"));
    l.finish(success("installed", now), now);
    l.sign_again(now);
    assert_eq!(due(&l), [Some(now), Some(now), usual, usual, None, usual]);
    // A failed job may have had it made too, and an export leaves the installed copy as it was.
    for (action, receipt) in [
        ("export", success("exported", now)),
        ("install", Receipt::failure("retry", "device_unreachable")),
    ] {
        l.queue(job("tv", action));
        l.finish(receipt, now);
        l.installations[5].next_refresh_at = usual;
        l.sign_again(now);
        assert_eq!(due(&l)[5], Some(now), "{action}");
    }
}

#[tokio::test]
async fn a_key_saved_during_a_job_is_a_new_certificate() {
    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path()).await;
    let mut asked = job("phone", "install");
    let made = |job: &Job| dispatch::made_certificate(&state, job);
    assert!(!made(&asked));
    let keys = state.state.join("config/Sidelight/keys/ABCDE12345");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("key.pem"), "made up").unwrap();
    asked.created_at = Utc::now() - TimeDelta::minutes(1);
    assert!(made(&asked));
    asked.created_at = Utc::now() + TimeDelta::minutes(1);
    assert!(!made(&asked));
}

#[test]
fn a_shared_archive_has_separate_installations_and_renewals() {
    let now = Utc::now();
    let mut l = Ledger::default();
    for device in ["phone", "tablet", "tv"] {
        l.queue(job(device, "install"));
        l.finish(success("installed", now), now);
    }
    assert_eq!(l.installations.len(), 3);
    assert_ne!(l.installations[0].generation, l.installations[1].generation);
    let at = now + TimeDelta::days(5);
    assert_eq!(l.installations[1].next_refresh_at, Some(at));
    l.queue(job("phone", "refresh"));
    l.finish(
        Receipt::failure("retry", "device_unreachable"),
        now + TimeDelta::days(8),
    );
    assert_eq!(
        l.installations[0].next_refresh_at,
        Some(now + TimeDelta::days(8) + TimeDelta::hours(6))
    );
    l.queue(job("tv", "refresh"));
    l.finish(Receipt::uncertain("profile_unconfirmed"), at);
    assert_eq!(l.installations[2].next_refresh_at, None);
    assert_eq!(l.installations[1].next_refresh_at, Some(at));
    l.queue(job("tablet", "refresh"));
    l.finish(success("refreshed", now), at);
    assert_eq!(
        l.installations[1].attention.as_deref(),
        Some("expiry_unchanged")
    );
    assert!(l.installations[1].next_refresh_at.unwrap() > at);
    // A later, confirmed manual refresh resumes scheduling on that target alone.
    l.queue(job("tv", "refresh"));
    l.finish(success("refreshed", at), at);
    assert_eq!(
        l.installations[2].next_refresh_at,
        Some(at + TimeDelta::days(5))
    );
    assert_eq!(
        l.installations[0].attention.as_deref(),
        Some("device_unreachable")
    );
}

#[tokio::test]
async fn interrupted_job_is_never_replayed_or_followed_by_a_scheduled_write() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let mut l = Ledger::default();
    let now = Utc::now();
    l.queue(job("default", "install"));
    l.finish(success("installed", now), now);
    let mut active = job("default", "update");
    active.confirm_share_key = true;
    active.options = json!({"shareKey":true});
    let record = public_record(&active);
    assert!(record.get("identity").is_none());
    assert!(record.get("confirmShareKey").is_none());
    l.queue(active);
    l.installations[0].pending_update = Some(Pending::new(&"b".repeat(64), now));
    l.save(&s).unwrap();
    init(&s.data, &s.state).unwrap();
    dispatch::step(&s).await.unwrap();
    let l = load(&s).unwrap();
    assert!(!l.active());
    assert_eq!(l.operations[0].status, "uncertain");
    assert!(!l.operations[0].confirm_share_key);
    assert!(l.installations[0].next_refresh_at.is_none());
    assert!(l.installations[0].pending_update.is_none());
    assert!(pinned(&s, &"a".repeat(64)));
    assert!(!pinned(&s, &"b".repeat(64)));
}
#[tokio::test]
async fn legacy_pairing_binds_before_an_upgrade_and_rejects_new_trust() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    private_dir(&state.join("enrollment")).unwrap();
    let path = state.join("enrollment/ipad.plist");
    fs::write(&path, b"synthetic pairing").unwrap();
    let s = test_state(tmp.path()).await;
    let d = devices::resolve(&s, "").unwrap();
    assert_ne!(d.id, "default");
    let mut l = Ledger::default();
    let mut legacy = job(&d.id, "install");
    legacy.identity.clear();
    l.queue(legacy);
    l.finish(success("installed", Utc::now()), Utc::now());
    let i = &l.installations[0];
    assert!(i.matches(&d));
    fs::write(&path, b"unrelated pairing").unwrap();
    assert!(!i.matches(&d));
    assert!(devices::resolve(&s, "../../state").is_err());
}

#[tokio::test]
async fn an_export_lost_with_its_scratch_disk_is_no_longer_offered() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let scratch = tmp.path().join("scratch");
    for child in ["tmp", "exports"] {
        private_dir(&scratch.join(child)).unwrap();
    }
    let mut l = Ledger::default();
    let now = Utc::now();
    for _ in 0..2 {
        l.queue(job("tv", "export"));
        l.finish(success("exported", now), now);
    }
    l.save(&s).unwrap();
    let kept = format!("{}.ipa", l.operations[0].id);
    fs::write(scratch.join("exports").join(&kept), b"signed").unwrap();
    init(&s.data, &scratch).unwrap();
    let l = load(&s).unwrap();
    assert!(l.operations[0].export_until.is_some());
    assert!(l.operations[1].export_until.is_none());
    assert_eq!(l.operations[1].status, "succeeded");
    assert!(scratch.join("exports").join(kept).exists());
}

#[tokio::test]
async fn export_never_manages_an_app_and_is_unavailable_at_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let mut l = Ledger::default();
    let mut op = job("tv", "export");
    op.confirm_share_key = true;
    let id = op.id.clone();
    let path = s.state.join("exports").join(format!("{id}.ipa"));
    fs::write(&path, b"synthetic export").unwrap();
    l.queue(op);
    let now = Utc::now();
    l.finish(success("exported", now), now);
    assert_eq!(
        l.operations[0].export_until,
        Some(now + TimeDelta::minutes(15))
    );
    assert!(l.installations.is_empty());
    assert!(!l.operations[0].confirm_share_key);
    l.save(&s).unwrap();
    let read = || dispatch::download(State(s.clone()), Param(id.clone()));
    assert_eq!(read().await.status(), 200);
    l.operations[0].export_until = Some(now);
    l.save(&s).unwrap();
    assert_eq!(read().await.status(), 404);
    dispatch::clean(&s.state, &l, false).unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn only_read_probes_and_the_schema_bypass_authentication() {
    use axum::{body::Body, extract::Request};
    use tower::ServiceExt;
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let app = crate::routes(s, "fixture".into());
    let schema: Value = serde_json::from_str(include_str!("../../openapi.json")).unwrap();
    for name in schema["paths"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .chain(["/unknown", "/%68ealthz", "/healthz/", "/openapi.json/"])
    {
        let path = if name == "/healthz" || name.starts_with("/%") || name.starts_with("/healthz/")
        {
            name.to_owned()
        } else {
            format!("/api/v1{name}")
        };
        for method in ["GET", "HEAD", "POST", "DELETE", "PUT", "OPTIONS"] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(&path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let public = matches!(method, "GET" | "HEAD")
                && matches!(path.as_str(), "/healthz" | "/api/v1/openapi.json");
            assert_eq!(
                res.status(),
                if public { 200 } else { 401 },
                "{method} {path}"
            );
            assert_eq!(res.headers()["cache-control"], "no-store");
        }
    }
}

/// What `openapi.json` lists is what the server answers: nothing missing, nothing left over.
#[tokio::test]
async fn the_schema_lists_every_route_and_method() {
    use axum::{body::Body, extract::Request};
    use tower::ServiceExt;
    let tmp = tempfile::tempdir().unwrap();
    let app = crate::routes(test_state(tmp.path()).await, "fixture".into());
    let schema: Value = serde_json::from_str(include_str!("../../openapi.json")).unwrap();
    let paths = schema["paths"].as_object().unwrap();
    let ask = async |method: &str, path: &str| {
        let ask = Request::builder().method(method).uri(path);
        let ask = ask.header("authorization", "Bearer fixture");
        let answer = app.clone().oneshot(ask.body(Body::empty()).unwrap());
        answer.await.unwrap().status()
    };
    for (name, methods) in paths {
        let path = match name.as_str() {
            "/healthz" => name.clone(),
            _ => format!("/api/v1{}", name.replace(['{', '}'], "")),
        };
        for method in ["GET", "POST", "PUT", "DELETE"] {
            let listed = methods.get(method.to_lowercase()).is_some();
            assert_eq!(ask(method, &path).await != 405, listed, "{method} {name}");
        }
    }
    let shape = |path: &str| {
        let parts = path.split('/');
        let parts = parts.map(|p| if p.starts_with('{') { "{}" } else { p });
        parts.collect::<Vec<_>>().join("/")
    };
    let listed: Vec<_> = paths.keys().map(|path| shape(path)).collect();
    for source in [
        include_str!("../main.rs"),
        include_str!("../assets.rs"),
        include_str!("../catalog/http.rs"),
        include_str!("../control.rs"),
        include_str!("../devices.rs"),
        include_str!("../ops.rs"),
        include_str!("../sources.rs"),
    ] {
        for route in source.split(".route(").skip(1) {
            let path = route.split('"').nth(1).unwrap();
            let path = path.strip_prefix("/api/v1").unwrap_or(path);
            assert!(listed.contains(&shape(path)), "{path}");
        }
    }
}

#[test]
fn another_managed_identifier_is_reserved_only_on_its_device() {
    let mut l = Ledger::default();
    l.queue(job("tablet", "install"));
    l.finish(success("installed", Utc::now()), Utc::now());
    let id = "org.example.test.ABCDE12345";
    let options = json!({"identifier":"org.example.TEST.abcde12345"});
    assert!(l.collides("tablet", "org.example.other", &options, "ABCDE12345"));
    assert!(!l.collides("tv", "org.example.other", &options, "ABCDE12345"));
    l.installations[0].bundle_id = "org.example.other".into();
    assert!(l.collides("tablet", "org.example.test", &Value::Null, "ABCDE12345"));
    assert!(l.collides("tablet", id, &Value::Null, "ABCDE12345"));
    assert!(!l.collides("tablet", "org.example.test", &Value::Null, "SECONDTEAM"));
    assert!(l.reserved_ids("tv").is_empty());
    assert_eq!(l.reserved_ids("tablet"), [id]);
    // If an incompatible helper still reports the collision, pause the old schedule too.
    let mut attempt = job("tablet", "install");
    attempt.confirm_replace = true;
    l.queue(attempt);
    l.finish(success("installed", Utc::now()), Utc::now());
    assert_eq!(l.operations[0].status, "uncertain");
    assert_eq!(l.installations.len(), 1);
    assert!(l.installations[0].next_refresh_at.is_none());
    assert_eq!(
        l.installations[0].attention.as_deref(),
        Some("app_conflict")
    );
}

#[tokio::test]
async fn due_legacy_mismatch_is_visible_without_sending_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let dir = s.state.join("enrollment");
    fs::write(dir.join("ipad.plist"), b"changed").unwrap();
    let now = Utc::now();
    let mut l = Ledger::default();
    l.queue(job("default", "install"));
    l.finish(success("installed", now), now);
    l.installations[0].identity.clear();
    l.installations[0].next_refresh_at = Some(now);
    l.save(&s).unwrap();
    schedule::schedule(&s).await.unwrap();
    let l = load(&s).unwrap();
    assert!(!l.active());
    assert_eq!(
        l.installations[0].attention.as_deref(),
        Some("target_changed")
    );
}

#[test]
fn manual_failure_retains_the_skipped_release_for_the_next_check() {
    let now = Utc::now();
    let mut l = installed_on_phone(now);
    let mut next = job("phone", "update");
    next.app_id = "b".repeat(64);
    l.installations[0].pending_update = Some(Pending {
        skipped: true,
        ..Pending::new(&next.app_id, now)
    });
    l.queue(next);
    l.finish(Receipt::failure("needs_attention", "ipa_invalid"), now);
    let p = l.installations[0].pending_update.as_ref().unwrap();
    assert!(p.skipped);
    assert_eq!(p.app_id, "b".repeat(64));
}
#[tokio::test]
async fn rejected_json_returns_only_a_public_error() {
    use axum::{
        body::{Body, to_bytes},
        extract::Request,
    };
    use tower::ServiceExt;
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let app = crate::routes(s, "fixture".into());
    for (path, typ, body, code) in [
        ("devices", "text/plain", "private", 415),
        ("operations", "application/json", "{\"private\":true}", 422),
        ("devices", "application/json", "{", 400),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/{path}"))
                    .header("Authorization", "Bearer fixture")
                    .header("content-type", typ)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), code);
        let bytes = to_bytes(r.into_body(), 1024).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["error"]["code"], "invalid_request");
        assert!(!v.to_string().contains("private"));
    }
}

#[tokio::test]
async fn removing_a_device_forgets_its_records_and_exports_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let now = Utc::now();
    let mut l = Ledger::default();
    let mut exports = Vec::new();
    for device in ["phone", "tv"] {
        l.queue(job(device, "install"));
        l.finish(success("installed", now), now);
        l.installations.last_mut().unwrap().pending_update = Some(Pending {
            app_id: if device == "tv" { "b" } else { "c" }.repeat(64),
            after: now,
            skipped: false,
            refused: None,
        });
        let op = job(device, "export");
        let path = s.state.join("exports").join(format!("{}.ipa", op.id));
        fs::write(&path, b"synthetic export").unwrap();
        exports.push(path);
        l.queue(op);
        l.finish(success("exported", now), now);
    }
    l.save(&s).unwrap();
    let ledger = s.data.join("operations.json");
    let kept = json!({"operations":[l.operations[2], l.operations[3]],
        "installations":[l.installations[0]]});
    assert!(pinned(&s, &"b".repeat(64)));

    assert!(check_removal(&s).unwrap());
    remove_device(&s, "tv").unwrap();
    let after = fs::read(&ledger).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&after).unwrap(), kept);
    assert!(exports[0].exists() && !exports[1].exists());
    assert!(!pinned(&s, &"b".repeat(64)) && pinned(&s, &"c".repeat(64)));

    // As after a crash: again, for a device nothing is known of, and for the last one.
    for id in ["tv", "unknown", ""] {
        remove_device(&s, id).unwrap();
        assert_eq!(fs::read(&ledger).unwrap(), after);
    }
    remove_device(&s, "phone").unwrap();
    let l = load(&s).unwrap();
    assert!(l.operations.is_empty() && l.installations.is_empty());
    assert!(!exports[1].exists() && check_removal(&s).unwrap() && healthy(&s));
}

#[tokio::test]
async fn a_removal_waits_for_every_operation_and_a_readable_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let ledger = s.data.join("operations.json");
    for status in ["queued", "running"] {
        let mut op = job("phone", "install");
        op.status = status.into();
        let mut l = Ledger::default();
        l.queue(op);
        l.save(&s).unwrap();
        let before = fs::read(&ledger).unwrap();
        assert!(!check_removal(&s).unwrap());
        assert!(remove_device(&s, "phone").is_err());
        assert_eq!(fs::read(&ledger).unwrap(), before);
    }
    // An export that can't be deleted keeps its record, so a retry still finds it.
    let mut op = job("phone", "export");
    op.status = "succeeded".into();
    let stuck = s.state.join("exports").join(format!("{}.ipa", op.id));
    fs::create_dir(&stuck).unwrap();
    let mut l = Ledger::default();
    l.queue(op);
    l.save(&s).unwrap();
    assert!(remove_device(&s, "phone").is_err());
    assert_eq!(load(&s).unwrap().operations.len(), 1);
    fs::remove_dir(&stuck).unwrap();
    remove_device(&s, "phone").unwrap();
    assert!(load(&s).unwrap().operations.is_empty());

    fs::write(&ledger, "broken").unwrap();
    assert!(check_removal(&s).is_err());
    assert!(remove_device(&s, "phone").is_err());
    assert_eq!(fs::read(&ledger).unwrap(), b"broken");
}

fn installed_on_phone(now: DateTime<Utc>) -> Ledger {
    let mut l = Ledger::default();
    l.queue(job("phone", "install"));
    l.finish(success("installed", now), now);
    l
}

#[tokio::test]
async fn a_restart_keeps_a_waiting_job_and_what_an_interrupted_one_did() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let now = Utc::now();
    let mut l = installed_on_phone(now);
    let mut waiting = job("tablet", "install");
    waiting.status = "queued".into();
    l.queue(waiting);
    l.save(&s).unwrap();
    init(&s.data, &s.state).unwrap();
    assert_eq!(load(&s).unwrap().operations[0].status, "queued");

    // Apple had made a new certificate when the server stopped.
    let mut l = load(&s).unwrap();
    l.operations[0].status = "running".into();
    l.save(&s).unwrap();
    let keys = s.state.join("config/Sidelight/keys/ABCDE12345");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("key.pem"), "made up").unwrap();
    init(&s.data, &s.state).unwrap();
    dispatch::step(&s).await.unwrap();
    let l = load(&s).unwrap();
    assert_eq!(l.operations[0].status, "uncertain");
    assert!(l.installations[0].next_refresh_at.unwrap() <= Utc::now());
}

#[tokio::test]
async fn looking_for_a_job_never_makes_the_server_busy() {
    use futures::FutureExt;
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let first = s.gate.lock().await;
    let mut step = std::pin::pin!(dispatch::step(&s));
    let mut second = std::pin::pin!(s.gate.lock());
    // Both wait for the gate, the step first; then the step comes back for it behind the other.
    assert!((&mut step).now_or_never().is_none());
    assert!((&mut second).now_or_never().is_none());
    drop(first);
    assert!((&mut step).now_or_never().is_none());
    let held = second.await;
    assert_eq!(s.worker.available_permits(), 1);
    drop(held);
    step.await.unwrap();
}

#[tokio::test]
async fn a_result_waits_for_room_to_be_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let asked = job("phone", "install");
    let mut l = Ledger::default();
    l.queue(asked.clone());
    l.save(&s).unwrap();
    let ledger = s.data.join("operations.json");
    let aside = tmp.path().join("aside.json");
    std::fs::rename(&ledger, &aside).unwrap();
    std::fs::create_dir(&ledger).unwrap(); // nothing can be saved there
    let result = success("installed", Utc::now());
    let saved = dispatch::record(&s, &asked, result.clone(), false).await;
    assert!(saved.is_err());
    std::fs::remove_dir(&ledger).unwrap();
    std::fs::rename(&aside, &ledger).unwrap();
    // The second time, it finds what the first one saved.
    for _ in 0..2 {
        let saved = dispatch::record(&s, &asked, result.clone(), false).await;
        saved.unwrap();
        assert_eq!(load(&s).unwrap().operations[0].status, "succeeded");
    }
}

#[tokio::test]
async fn an_update_queued_by_a_check_that_wasnt_saved_goes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let now = Utc::now();
    let mut l = installed_on_phone(now);
    let installed = l.installations[0].app_id.clone();
    let [agreed, unsaved] = ["b", "c"].map(|c| c.repeat(64));
    // Its consent stands for a release it was waiting for, then for one it had refused, then for the one it has.
    for (named, refused, after) in [
        (&agreed, None, Some((&agreed, false))),
        (&agreed, Some(agreed.clone()), Some((&agreed, true))),
        (&installed, None, None),
    ] {
        let i = &mut l.installations[0];
        i.pending_update = Some(Pending {
            refused,
            ..Pending::new(&unsaved, now)
        });
        crate::sources::follow_for_test(&s, &i.device_id, &i.generation, named);
        l.save(&s).unwrap();
        schedule::schedule(&s).await.unwrap();
        let l = load(&s).unwrap();
        assert!(!l.active());
        let pending = l.installations[0].pending_update.as_ref();
        assert_eq!(pending.map(|p| (&p.app_id, p.skipped)), after);
    }
}

#[tokio::test]
async fn an_update_that_cant_go_yet_isnt_looked_at_every_tick() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let now = Utc::now();
    for (skipped, attention) in [(true, None), (false, Some("app_conflict".to_owned()))] {
        let mut l = installed_on_phone(now);
        let app_id = "b".repeat(64);
        l.installations[0].attention = attention;
        l.installations[0].pending_update = Some(Pending {
            skipped,
            ..Pending::new(&app_id, now)
        });
        let i = &l.installations[0];
        crate::sources::follow_for_test(&s, &i.device_id, &i.generation, &app_id);
        l.save(&s).unwrap();
        schedule::schedule(&s).await.unwrap();
        let l = load(&s).unwrap();
        assert!(!l.active());
        let pending = l.installations[0].pending_update.as_ref().unwrap();
        assert!(pending.after > now + TimeDelta::minutes(4));
    }
}

#[test]
fn a_fault_is_said_once() {
    let mut worked = true;
    told(&mut worked, false, "once");
    assert!(!worked);
    told(&mut worked, true, "never");
    assert!(worked);
}

#[tokio::test]
async fn a_job_that_cant_be_saved_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let mut l = Ledger::default();
    l.queue(job("phone", "install"));
    l.save(&s).unwrap();
    for (unsaved, code) in [(false, ""), (true, "storage_error")] {
        s.unsaved.store(unsaved, Ordering::Relaxed);
        let id = load(&s).unwrap().operations[0].id.clone();
        for (one, path) in [
            (history(State(s.clone())).await, "/operations/0"),
            (
                super::job(State(s.clone()), axum::extract::Path(id)).await,
                "",
            ),
        ] {
            let shown = axum::body::to_bytes(one.into_body(), 1 << 20)
                .await
                .unwrap();
            let shown: Value = serde_json::from_slice(&shown).unwrap();
            let shown = shown.pointer(path).unwrap();
            assert_eq!(shown["code"].as_str().unwrap_or(""), code);
        }
    }
}
