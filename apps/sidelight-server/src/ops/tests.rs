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
        take_over: None,
        transfer_id: None,
        transfer_request: None,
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
    l.installations[0].pending_update = Some(Pending {
        app_id: "b".repeat(64),
        after: now,
        skipped: false,
    });
    l.save(&s).unwrap();
    init(&s.data, &s.state).unwrap();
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
    let d = devices::resolve(&s, &crate::auth::SYSTEM, "").unwrap();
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
    assert!(devices::resolve(&s, &crate::auth::SYSTEM, "../../state").is_err());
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
    let read = || dispatch::download(State(s.clone()), auth::SYSTEM.clone(), Param(id.clone()));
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
                && matches!(
                    path.as_str(),
                    "/healthz" | "/api/v1/openapi.json" | "/api/v1/auth/link"
                );
            // Reachable without the token, but there is no provider to go to.
            let sign_in = match path.as_str() {
                "/api/v1/auth/login" | "/api/v1/auth/callback" => method == "GET",
                "/api/v1/auth/link/token" => method == "POST",
                _ => false,
            };
            let expected = match (public, sign_in) {
                (true, _) => 200,
                (_, true) => 404,
                _ => 401,
            };
            assert_eq!(res.status(), expected, "{method} {path}");
            assert_eq!(res.headers()["cache-control"], "no-store");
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
    let mut l = Ledger::default();
    l.queue(job("phone", "install"));
    l.finish(success("installed", now), now);
    let mut next = job("phone", "update");
    next.app_id = "b".repeat(64);
    l.installations[0].pending_update = Some(Pending {
        app_id: next.app_id.clone(),
        after: now,
        skipped: true,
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

#[tokio::test]
async fn schedules_run_for_an_owned_device_with_nobody_signed_in() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let id = "d".repeat(64);
    let dir = s.state.join("devices").join(&id);
    private_dir(&dir).unwrap();
    fs::write(dir.join("ipad.plist"), b"paired").unwrap();
    fs::write(dir.join("approved-server.json"), b"linked").unwrap();
    let slot = json!([{"id":id,"name":"Phone","platform":"ios","owner":"a".repeat(64)}]);
    write_json(&s.state.join("devices.json"), &slot).unwrap();
    let d = devices::resolve(&s, &auth::SYSTEM, &id).unwrap();
    devices::set_address(&d, "100.64.1.12").unwrap();
    let now = Utc::now();
    let mut l = Ledger::default();
    let mut op = job(&id, "install");
    op.identity = d.identity().unwrap();
    l.queue(op);
    l.finish(success("installed", now), now);
    l.installations[0].next_refresh_at = Some(now);
    l.save(&s).unwrap();
    schedule::schedule(&s).await.unwrap();
    let l = load(&s).unwrap();
    assert_eq!(l.installations[0].attention, None);
    assert_eq!(l.active(), enabled("SIDELIGHT_ALLOW_DEVICE_WRITES"));
    if l.active() {
        assert_eq!(l.operations[0].action, "refresh");
    }
}

#[tokio::test]
async fn a_take_over_reaches_the_worker_once_and_nobody_else() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let udid = "00008101-001A2B3C4D5E6F70";
    let app = TakeOver {
        installed_bundle_id: "org.example.test.ABCDE12345".into(),
        team_id: "ABCDE12345".into(),
        udid: udid.into(),
        transfer_id: None,
    };
    assert!(app.valid());
    for (id, fits) in [
        ("ab".repeat(32), true),
        ("AB".repeat(32), false),
        ("ab".into(), false),
    ] {
        let transfer_id = Some(id);
        let app = TakeOver {
            transfer_id,
            ..app.clone()
        };
        assert_eq!(app.valid(), fits);
    }
    for wrong in ["", "short", "00008101/001A2B3C4D5E6F70"] {
        let udid = wrong.into();
        assert!(
            !TakeOver {
                udid,
                ..app.clone()
            }
            .valid(),
            "{wrong}"
        );
    }
    let mut asked = job("default", "install");
    asked.take_over = Some(app);
    assert!(!public_record(&asked).to_string().contains(udid));

    let dir = tmp.path().join("job");
    private_dir(&dir).unwrap();
    let archive: catalog::App = serde_json::from_value(json!({"id":asked.app_id,"name":"Test",
        "bundleId":asked.bundle_id,"version":"1.0","build":"1","sizeBytes":1,
        "uploadedAt":"2026-01-01T00:00:00Z","isDefault":false}))
    .unwrap();
    dispatch::stage(&dir, &asked, &archive, None, &[]).unwrap();
    let sent: Value = serde_json::from_slice(&fs::read(dir.join("request.json")).unwrap()).unwrap();
    assert_eq!(
        sent["takeOver"],
        json!({"installedBundleId":"org.example.test.ABCDE12345","teamId":"ABCDE12345",
            "udid":udid})
    );

    // Kept for the run alone, whatever comes of it.
    let now = Utc::now();
    for end in [
        success("installed", now),
        Receipt::failure("needs_attention", "takeover_missing"),
        Receipt::uncertain("worker_interrupted"),
    ] {
        let mut l = Ledger::default();
        l.queue(asked.clone());
        l.save(&s).unwrap();
        let mut l = load(&s).unwrap();
        assert_eq!(l.operations[0].take_over.as_ref().unwrap().udid, udid);
        l.finish(end, now);
        assert!(!json!(l).to_string().contains(udid));
    }
    // The refusals are answers of the worker, and another app is no success.
    for code in ["device", "team", "identifier", "missing"] {
        let code = format!("takeover_{code}");
        let checked = Receipt::failure("needs_attention", &code).checked(&asked);
        assert_eq!(checked.code, code);
    }
    assert_eq!(success("installed", now).checked(&asked).code, "installed");
    let mut other = success("installed", now);
    other.installed_bundle_id = "org.example.other".into();
    assert_eq!(other.checked(&asked).code, "receipt_invalid");

    let mut l = Ledger::default();
    l.queue(job("default", "install"));
    l.finish(success("installed", now), now);
    assert!(l.has_id("default", "org.example.TEST.ABCDE12345"));
    assert!(!l.has_id("other", "org.example.test.ABCDE12345"));
}

/// The desktop tells its own handover by its ID, in the history and, once that has moved on, on the app.
#[tokio::test]
async fn a_handover_keeps_its_id_and_later_work_has_none() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let (id, now) = ("ab".repeat(32), Utc::now());
    let mut l = Ledger::default();
    let mut asked = job("default", "install");
    asked.transfer_id = Some(id.clone());
    asked.transfer_request = Some("private".into());
    l.queue(asked);
    l.finish(success("installed", now), now);
    l.queue(job("default", "refresh"));
    let later = now + TimeDelta::days(1);
    l.finish(success("refreshed", later), later);
    l.save(&s).unwrap();
    let l = load(&s).unwrap();
    assert_eq!(public_record(&l.installations[0])["transferId"], json!(id));
    assert_eq!(public_record(&l.operations[1])["transferId"], json!(id));
    // What it asked for goes along, and only with it.
    let asked = [
        &l.operations[1].transfer_request,
        &l.installations[0].transfer_request,
    ];
    assert_eq!(asked, [&Some("private".to_string()); 2]);
    assert!(l.operations[0].transfer_request.is_none());
    for record in [
        public_record(&l.operations[1]),
        public_record(&l.installations[0]),
    ] {
        assert!(!record.to_string().contains("private\""), "{record}");
    }
    assert!(public_record(&l.operations[0]).get("transferId").is_none());
    let mut d = devices::resolve(&s, &crate::auth::SYSTEM, "").unwrap();
    d.id = "default".into();
    assert!(
        l.installations[0]
            .automatic_job(&d, None, now)
            .transfer_id
            .is_none()
    );

    // One that didn't work puts it on nothing.
    let mut l = Ledger::default();
    let mut asked = job("default", "install");
    asked.transfer_id = Some(id.clone());
    l.queue(asked);
    l.finish(Receipt::uncertain("worker_interrupted"), now);
    assert!(l.installations.is_empty());
    assert_eq!(l.operations[0].transfer_id, Some(id));
}

/// The history keeps 100, and the handovers of the apps that are still here: their answer may be asked for again.
#[test]
fn a_handover_stays_in_the_history_as_long_as_its_app() {
    let now = Utc::now();
    let mut l = Ledger::default();
    let mut asked = job("default", "install");
    asked.transfer_id = Some("ab".repeat(32));
    let id = asked.id.clone();
    l.queue(asked);
    l.finish(success("installed", now), now);
    let more = |l: &mut Ledger| (0..120).for_each(|_| l.queue(job("other", "install")));
    more(&mut l);
    assert_eq!(l.operations.len(), 101);
    assert_eq!(l.operations[100].id, id);
    l.installations.clear();
    l.queue(job("other", "install"));
    assert_eq!(l.operations.len(), 100);
    assert!(l.operations.iter().all(|op| op.id != id));
}

/// A file of a version that had no fingerprints yet, or no handovers.
#[test]
fn an_older_ledger_still_loads() {
    let old = json!({
        "operations": [{"id": "one", "action": "install", "deviceId": "phone", "appId": "a", "bundleId": "org.example.test",
            "status": "succeeded", "createdAt": Utc::now(), "automatic": false, "autoRefresh": true,
            "transferId": "ab".repeat(32)}],
        "installations": [{"deviceId": "phone", "appId": "a", "bundleId": "org.example.test",
            "installedBundleId": "org.example.test", "autoRefresh": true, "transferId": "ab".repeat(32)},
            {"deviceId": "phone", "appId": "b", "bundleId": "org.example.more",
            "installedBundleId": "org.example.more", "autoRefresh": true}]
    });
    let l: Ledger = serde_json::from_value(old).unwrap();
    assert!(l.operations[0].transfer_request.is_none());
    assert!(l.installations.iter().all(|i| i.transfer_request.is_none()));
}
