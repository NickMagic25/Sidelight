use super::*;

pub(super) fn prior() -> Subscription {
    let row = json!({
        "id":"a".repeat(64), "url":"https://download.example/feed.json", "kind":"feed",
        "key":"b".repeat(64),"name":"Demo", "bundleId":"org.example.demo", "version":"1.0",
        "appId":"c".repeat(64),"checkedAt":"2026-01-01T03:30:45.123456789Z","code":"current",
        "selector":"org.example.demo","generation":"old-slot","autoUpdate":true
    });
    parse(&serde_json::to_vec(&[row]).unwrap())
        .unwrap()
        .pop()
        .unwrap()
}

fn candidate() -> App {
    App {
        id: "e".repeat(64),
        name: "Demo".into(),
        bundle_id: "org.example.demo".into(),
        version: "2.0".into(),
        build: "42".into(),
        size_bytes: 1234,
        uploaded_at: "2026-01-02T00:00:00Z".into(),
        is_default: false,
        has_icon: false,
        platform: None,
        addons: None,
    }
}

#[test]
fn legacy_authorizations_never_select_devices_on_their_own() {
    let row = prior();
    assert_eq!(row.generation, "old-slot");
    assert!(!row.permits("unrelated", "old-slot"));
    assert_eq!(row.public()["autoUpdateDevices"], json!([]));
    assert!(!row.info.include_prereleases);
    assert!(!row.info.prerelease);
    let raw = serde_json::to_vec(&[&row, &row]).unwrap();
    assert!(matches!(parse(&raw), Err(Error::Storage)));
    let mut damaged = row;
    damaged.generation.clear();
    assert!(matches!(
        parse(&serde_json::to_vec(&[damaged]).unwrap()),
        Err(Error::Storage)
    ));
}

#[test]
fn independent_consents_survive_restart_without_exposing_generations() {
    let mut row = prior();
    row.generation.clear();
    row.bindings.insert("phone".into(), "private-a".into());
    row.bindings.insert("tablet".into(), "private-b".into());
    let data = serde_json::to_vec(&[row]).unwrap();
    let mut loaded = parse(&data).unwrap().pop().unwrap();
    let view = loaded.public();
    assert_eq!(view["autoUpdateDevices"], json!(["phone", "tablet"]));
    assert_eq!(view["autoUpdate"], true);
    assert!(!view.to_string().contains("private"));
    assert!(loaded.permits("phone", "private-a"));
    assert!(loaded.permits("tablet", "private-b"));
    assert!(!loaded.permits("phone", "private-b"));
    assert!(!loaded.permits("phone", "new-installation"));
    loaded.bindings.remove("phone");
    assert!(!loaded.permits("phone", "private-a"));
    assert!(loaded.permits("tablet", "private-b"));
    loaded.disable();
    assert!(!loaded.permits("tablet", "private-b"));
    assert_eq!(loaded.public()["autoUpdate"], false);
}

#[test]
fn exact_source_archive_and_upgrade_rules() {
    let old = prior();
    let app = candidate();
    let mut choice = Choice {
        bundle_id: app.bundle_id.clone(),
        digest: app.id.clone(),
        version: app.version.clone(),
        ..Choice::default()
    };
    assert_eq!(validate(&choice, &app, Some(&old.info)), Ok(()));
    assert_eq!(
        automatic_block(&choice, &app, std::slice::from_ref(&app)),
        None
    );
    let mut collision = app.clone();
    collision.id = "f".repeat(64);
    collision.version = "2.0.00".into();
    assert_eq!(
        automatic_block(&choice, &app, std::slice::from_ref(&collision)),
        Some("version_conflict")
    );
    // The other platform's copy, with the same bundle ID, is no older version of this one.
    let mut ours = app.clone();
    ours.platform = Some(Platform::Ios);
    collision.platform = Some(Platform::Tvos);
    let apps = std::slice::from_ref(&collision);
    assert_eq!(automatic_block(&choice, &ours, apps), None);
    choice.digest = "d".repeat(64);
    assert_eq!(validate(&choice, &app, None), Err(Error::DigestMismatch));
    choice.digest.clear();
    assert_eq!(
        automatic_block(&choice, &app, &[]),
        Some("unverified_release")
    );
    choice.digest = app.id.clone();
    choice.bundle_id = "another.app".into();
    assert_eq!(validate(&choice, &app, None), Err(Error::BundleMismatch));
    choice.bundle_id = app.bundle_id.clone();
    choice.version = "2.1".into();
    assert_eq!(validate(&choice, &app, None), Err(Error::VersionMismatch));
    choice.bundle_id.clear();
    choice.version = "v2.0-beta1".into();
    assert_eq!(
        automatic_block(&choice, &app, &[]),
        Some("version_mismatch")
    );
    let mut stale = app;
    stale.version = "1.0.0".into();
    assert_eq!(
        validate(&choice, &stale, Some(&old.info)),
        Err(Error::VersionConflict)
    );
    stale.version = "0.9".into();
    assert_eq!(
        validate(&choice, &stale, Some(&old.info)),
        Err(Error::VersionConflict)
    );
    stale.version = "2.0".into();
    stale.bundle_id = "different".into();
    assert_eq!(
        validate(&choice, &stale, Some(&old.info)),
        Err(Error::BundleMismatch)
    );
}

#[test]
fn request_fields_are_scoped_to_the_requested_action() {
    let action: Action = serde_json::from_value(json!({"action":"autoUpdate","id":"a".repeat(64),
        "deviceId":"tablet","autoUpdate":true}))
    .unwrap();
    assert!(
        matches!(action,Action::AutoUpdate{device_id:Some(id),auto_update:true,..} if id=="tablet")
    );
    for bad in [
        json!({"action":"check","id":"a".repeat(64),"includePrereleases":true}),
        json!({"action":"autoUpdate","id":"a".repeat(64),"deviceId":"tablet"}),
        json!({"action":"preview","url":"https://valid.example/","password":"x"}),
    ] {
        assert!(serde_json::from_value::<Action>(bad).is_err());
    }
}

#[tokio::test]
async fn direct_preview_is_bound_to_the_link_without_fetching() {
    let (kind, choices) = feed::preview("https://demo.example/archive.tipa", false)
        .await
        .unwrap();
    assert_eq!(kind, "ipa");
    let c = &choices[0];
    assert_eq!(c.name, "archive.tipa");
    assert!(id(&c.key));
    assert!(!serde_json::to_string(c).unwrap().contains("demo.example"));
    assert!(matches!(
        feed::preview("https://demo.example/archive.ipa?token=x", false).await,
        Err(Error::InvalidLink)
    ));
}

async fn call(s: &Shared, action: Option<Value>, signed: bool, status: u16) -> Value {
    use axum::body::Body;
    use tower::ServiceExt;
    let method = if action.is_some() { "POST" } else { "GET" };
    let route = routes()
        .with_state(s.clone())
        .layer(axum::middleware::from_fn_with_state(
            std::sync::Arc::<str>::from("mock-token"),
            crate::auth::protect,
        ));
    let mut req = Request::builder()
        .uri("/api/v1/sources")
        .method(method)
        .header("content-type", "application/json");
    if signed {
        req = req.header("authorization", "Bearer mock-token")
    }
    let bytes = action.map(|v| v.to_string()).unwrap_or_default();
    let res = route
        .oneshot(req.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), status);
    assert_eq!(res.headers()["cache-control"], "no-store");
    if status == 204 {
        return Value::Null;
    }
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn authenticated_changes_only_disable_the_selected_device() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let mut row = prior();
    row.generation.clear();
    row.bindings.insert("phone".into(), "first".into());
    row.bindings.insert("tablet".into(), "second".into());
    let app = row.info.app_id.clone();
    let id = row.info.id.clone();
    save(&s, &[row]).unwrap();

    call(&s, None, false, 401).await;
    let disable = json!({"action":"autoUpdate","autoUpdate":false,"deviceId":"phone","id":id});
    call(&s, Some(disable.clone()), false, 401).await;
    call(
        &s,
        Some(json!({"action":"autoUpdate","autoUpdate":false,"id":id})),
        true,
        409,
    )
    .await;
    assert_eq!(authorized(&s, "phone", "first", &app).await, Ok(true));
    let listed = call(&s, None, true, 200).await;
    assert_eq!(
        listed["sources"][0]["autoUpdateDevices"],
        json!(["phone", "tablet"])
    );
    assert!(!listed.to_string().contains("first"));
    assert!(!listed.to_string().contains("second"));
    // A source check has exclusive custody of this subscription.
    s.sources.checking.lock().unwrap().insert(id.clone());
    let claim = Claim(&s.sources, &id);
    call(&s, Some(disable.clone()), true, 429).await;
    drop(claim);
    let response = call(&s, Some(disable), true, 200).await;
    assert_eq!(response["source"]["autoUpdateDevices"], json!(["tablet"]));
    assert_eq!(response["source"]["autoUpdate"], true);
    assert_eq!(authorized(&s, "phone", "first", &app).await, Ok(false));
    assert_eq!(authorized(&s, "tablet", "second", &app).await, Ok(true));
    call(&s, Some(json!({"action":"remove","id":id})), true, 204).await;
    assert_eq!(call(&s, None, true, 200).await, json!({"sources":[]}));
    assert_eq!(authorized(&s, "tablet", "second", &app).await, Ok(false));

    // Corrupt storage never falls back to previous consents.
    std::fs::write(s.data.join("sources.json"), "broken").unwrap();
    assert_eq!(authorized(&s, "tablet", "second", &app).await, Err(()));
    call(&s, None, true, 500).await;
}

#[tokio::test]
async fn validates_actions_before_download() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let key = "a".repeat(64);
    for request in [
        json!({"action":"preview","url":"http://bad.example/"}),
        json!({"action":"preview","url":"https://bad.example/","includePrereleases":true}),
        json!({"action":"import","url":"https://bad.example/demo.ipa","autoUpdate":true,"key":key}),
        json!({"action":"preview","url":"https://bad.example/demo.ipa?data=token"}),
    ] {
        call(&s, Some(request), true, 400).await;
    }
    let request = json!({"action":"preview","url":"https://demo.example/app.ipa"});
    let result = call(&s, Some(request.clone()), true, 200).await;
    assert_eq!(result["kind"], "ipa");
    assert_eq!(result["choices"][0]["name"], "app.ipa");
    let _permits = s.sources.transfers.acquire_many(2).await.unwrap();
    call(&s, Some(request), true, 429).await;
}

#[tokio::test]
async fn legacy_consent_maps_one_installation_and_verified_updates_wait_per_device() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let ids = ["default".to_owned(), "d".repeat(64)];
    crate::write_json(
        &s.state.join("devices.json"),
        &json!([
            {"id":ids[0],"platform":"ios","name":"First"},
            {"id":ids[1],"platform":"ios","name":"Second"}
        ]),
    )
    .unwrap();
    let old = prior();
    let mut installs = Vec::new();
    for (index, target) in ids.iter().enumerate() {
        let d = crate::devices::resolve(&s, target).unwrap();
        std::fs::create_dir_all(&d.dir).unwrap();
        // These are inert fixture bytes. Neither slot has a wireless route,
        // and this test starts no signer, worker or scheduler.
        std::fs::write(d.dir.join("ipad.plist"), target.as_bytes()).unwrap();
        installs.push(json!({
            "deviceId":target,"appId":old.info.app_id,"bundleId":old.info.bundle_id,
            "installedBundleId":"org.example.demo.ABCDE12345",
            "identity":d.identity().unwrap(),"autoRefresh":false,
            "generation":if index==0{"old-slot"}else{"other-slot"},
            "pendingUpdate":(index==1).then(||json!({"appId":"refused","after":"2026-01-01T00:00:00Z","skipped":true}))
        }));
    }
    let ledger = s.data.join("operations.json");
    crate::write_json(&ledger, &json!({"operations":[],"installations":installs})).unwrap();
    save(&s, &[old]).unwrap();
    let mut migrated = load(&s).await.unwrap().pop().unwrap();
    assert_eq!(migrated.public()["autoUpdateDevices"], json!([ids[0]]));
    migrated
        .bindings
        .insert(ids[1].clone(), "other-slot".into());
    save(&s, std::slice::from_ref(&migrated)).unwrap();

    let archive = dir.path().join("demo.ipa");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
    zip.start_file(
        "Payload/Demo.app/Info.plist",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    plist::to_writer_xml(
        &mut zip,
        &json!({
            "CFBundleDisplayName":"Demo","CFBundleIdentifier":"org.example.demo",
            "CFBundleShortVersionString":"2.0","CFBundleVersion":"2"
        }),
    )
    .unwrap();
    zip.finish().unwrap();
    let app = s.catalog.add(&archive).await.unwrap();
    let choice = Choice {
        key: "f".repeat(64),
        digest: app.id.clone(),
        bundle_id: app.bundle_id.clone(),
        version: app.version.clone(),
        ..Choice::default()
    };
    validate(&choice, &app, Some(&migrated.info)).unwrap();
    let view = finish(&s, &migrated, Ok(Latest::Imported(choice, app.clone())))
        .await
        .unwrap();
    assert_eq!(view["code"], "update_waiting");
    assert_eq!(view["autoUpdate"], true);
    let updated: Value = serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    assert_eq!(
        updated["installations"][1]["pendingUpdate"]["refused"],
        "refused"
    );
    for (i, target) in ids.iter().enumerate() {
        assert_eq!(
            updated["installations"][i]["pendingUpdate"]["appId"],
            app.id
        );
        let generation = if i == 0 { "old-slot" } else { "other-slot" };
        assert_eq!(authorized(&s, target, generation, &app.id).await, Ok(true));
        assert_eq!(
            authorized(&s, target, generation, &migrated.info.app_id).await,
            Ok(false)
        );
    }
    let removed = change(&s, &migrated.info.id, Some((Some(&ids[1]), false)))
        .await
        .unwrap();
    assert_eq!(removed["autoUpdateDevices"], json!([ids[0]]));
    assert_eq!(
        authorized(&s, &ids[1], "other-slot", &app.id).await,
        Ok(false)
    );
    assert_eq!(authorized(&s, &ids[0], "old-slot", &app.id).await, Ok(true));
    assert_eq!(
        finish(&s, &migrated, Err(Error::Unavailable)).await,
        Err(Error::Busy)
    );
}

#[tokio::test]
async fn removing_a_device_ends_only_its_consents() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let path = s.data.join("sources.json");
    remove_device(&s, "phone").unwrap();
    assert!(!path.exists());

    let row = |n: u8, devices: &[&str]| {
        let mut row = prior();
        row.info.id = format!("{n:064x}");
        row.info.bundle_id = format!("org.example.demo{n}");
        row.generation.clear();
        for device in devices {
            row.bindings
                .insert((*device).into(), format!("on-{device}"));
        }
        row.auto_update = !devices.is_empty();
        row
    };
    let rows = [
        row(1, &["phone", "tv"]),
        row(2, &["tv"]),
        row(3, &["phone"]),
        row(4, &[]),
    ];
    save(&s, &rows).unwrap();
    let held = lock_for_removal(&s).await;
    remove_device(&s, "tv").unwrap();
    drop(held);
    let mut expected = rows.clone();
    expected[0] = row(1, &["phone"]);
    expected[1] = row(2, &[]);
    assert_eq!(load(&s).await.unwrap(), expected);
    // A check that began before the removal can't bring the consent back.
    assert_eq!(
        finish(&s, &rows[1], Err(Error::Unavailable)).await,
        Err(Error::Busy)
    );
    let after = std::fs::read(&path).unwrap();
    for id in ["tv", "unknown", ""] {
        remove_device(&s, id).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), after);
    }

    std::fs::write(&path, "broken").unwrap();
    assert!(remove_device(&s, "phone").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"broken");
}

#[tokio::test]
async fn a_legacy_consent_ends_with_its_own_device_and_never_moves() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let path = s.data.join("sources.json");
    let old = prior();
    let install = |device: &str, generation: &str| {
        json!({"deviceId":device,"appId":old.info.app_id,"bundleId":old.info.bundle_id,
            "installedBundleId":"org.example.demo.ABCDE12345","identity":"fixture",
            "autoRefresh":false,"generation":generation})
    };
    let ledger = |installs: Value| {
        let all = json!({"operations":[],"installations":installs});
        crate::write_json(&s.data.join("operations.json"), &all).unwrap();
    };
    ledger(json!([
        install("phone", "old-slot"),
        install("tv", "other-slot")
    ]));
    save(&s, std::slice::from_ref(&old)).unwrap();
    let before = std::fs::read(&path).unwrap();
    remove_device(&s, "tv").unwrap();
    ops::remove_device(&s, "tv").unwrap();
    // Still the legacy record, which resolves to the device it always meant.
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let phone = load(&s).await.unwrap().pop().unwrap();
    assert_eq!(phone.public()["autoUpdateDevices"], json!(["phone"]));

    // Two records of one generation select no device, and must not once one is gone.
    ledger(json!([
        install("phone", "old-slot"),
        install("tv", "old-slot")
    ]));
    for _ in 0..2 {
        remove_device(&s, "phone").unwrap();
        ops::remove_device(&s, "phone").unwrap();
        let ended = load(&s).await.unwrap().pop().unwrap();
        assert_eq!(ended.public()["autoUpdateDevices"], json!([]));
        assert_eq!(ended.info.code, "update_paused");
        assert_eq!(ended.info.app_id, old.info.app_id);
    }
}

fn demo(dir: &std::path::Path, version: &str) -> Candidate {
    let (file, path) = tempfile::NamedTempFile::new_in(dir).unwrap().into_parts();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file(
        "Payload/Demo.app/Info.plist",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    plist::to_writer_xml(
        &mut zip,
        &json!({
            "CFBundleDisplayName":"Demo","CFBundleIdentifier":"org.example.demo",
            "CFBundleShortVersionString":version,"CFBundleVersion":"1"
        }),
    )
    .unwrap();
    zip.finish().unwrap();
    let app = catalog::inspect(&path).unwrap();
    Candidate { file: path, app }
}

fn offer(app: &App, digest: bool) -> Choice {
    Choice {
        key: app.id.clone(),
        digest: if digest {
            app.id.clone()
        } else {
            String::new()
        },
        bundle_id: app.bundle_id.clone(),
        version: app.version.clone(),
        ..Choice::default()
    }
}

fn followed() -> Subscription {
    let mut row = prior();
    row.generation.clear();
    row.bindings.insert("phone".into(), "slot".into());
    row
}

async fn limited(dir: &std::path::Path, releases: u64, bytes: u64) -> Shared {
    let mut s = crate::test_state(dir).await;
    let app = catalog::Usage { releases, bytes };
    let total = catalog::Usage {
        releases: 9,
        bytes: 1 << 40,
    };
    std::sync::Arc::get_mut(&mut s).unwrap().sources.limits = Some(Limits { app, total });
    s
}

async fn change_default(s: &Shared, app: &str, method: &str) {
    use tower::ServiceExt;
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/apps/{app}/default"))
        .body(axum::body::Body::empty())
        .unwrap();
    let router = catalog::routes().with_state(s.clone());
    assert_eq!(router.oneshot(request).await.unwrap().status(), 204);
}

#[tokio::test]
async fn limits_are_checked_before_any_download() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 1, 5_000).await;
    let mut row = followed();
    let two = demo(dir.path(), "2.0");
    let three = demo(dir.path(), "3.0");
    // The room left also bounds the download itself.
    assert_eq!(
        plan(&s, &row, &offer(&two.app, true)).await,
        Ok(Plan::Download(5_000))
    );
    assert_eq!(refused(&s, &row, 5_000).await, None);
    assert_eq!(refused(&s, &row, 5_001).await, Some(Error::AppFull));

    // A release known not to fit waits for that much room. Another doesn't.
    row.held = Some(Held {
        key: two.app.id.clone(),
        bytes: 5_001,
    });
    assert_eq!(
        plan(&s, &row, &offer(&two.app, true)).await,
        Ok(Plan::Full(Error::AppFull, 5_001))
    );
    assert_eq!(
        plan(&s, &row, &offer(&three.app, true)).await,
        Ok(Plan::Download(5_000))
    );
    row.held = None;

    let kept = retain(&s, &two).await.unwrap();
    assert_eq!(
        plan(&s, &row, &offer(&three.app, true)).await,
        Ok(Plan::Download(5_000))
    );
    // A stored release needs no room and no download, but still has to match.
    let mut stored = offer(&two.app, true);
    assert_eq!(plan(&s, &row, &stored).await, Ok(Plan::Stored(kept)));
    stored.version = "2.1".into();
    assert_eq!(plan(&s, &row, &stored).await, Err(Error::VersionMismatch));
    // The old file still exists until a newer release is verified.
    assert!(s.catalog.get(&two.app.id).await.is_ok());
    assert_eq!(
        plan(&s, &row, &offer(&two.app, false)).await,
        Ok(Plan::Download(5_000))
    );
}

#[tokio::test]
async fn unreadable_limits_pause_imports_and_keep_consents() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = crate::test_state(dir.path()).await;
    std::sync::Arc::get_mut(&mut s).unwrap().sources.limits = None;
    let row = followed();
    save(&s, std::slice::from_ref(&row)).unwrap();
    let new = demo(dir.path(), "2.0");
    let error = plan(&s, &row, &offer(&new.app, true)).await.unwrap_err();
    assert_eq!(error, Error::RetentionInvalid);
    assert_eq!(retain(&s, &new).await, Err(Error::RetentionInvalid));
    let shown = finish(&s, &row, Err(error)).await.unwrap();
    assert_eq!(shown["code"], "import_limit_invalid");
    assert_eq!(shown["autoUpdateDevices"], json!(["phone"]));
    assert_eq!(shown["retention"]["app"]["maxBytes"], Value::Null);
}

#[tokio::test]
async fn a_protected_release_pauses_imports_across_restarts_until_unpinned() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 1, 1 << 40).await;
    let old = followed();
    save(&s, std::slice::from_ref(&old)).unwrap();
    let two = demo(dir.path(), "2.0");
    let three = demo(dir.path(), "3.0");
    let kept = retain(&s, &two).await.unwrap();

    // The owner chose the previous version as default during download.
    change_default(&s, &kept.id, "PUT").await;
    let reason = retain(&s, &three).await.unwrap_err();
    assert_eq!(reason, Error::AppFull);
    let held = Held {
        key: three.app.id.clone(),
        bytes: three.app.size_bytes,
    };
    let paused = finish(&s, &old, Ok(Latest::Full(reason, held.clone())))
        .await
        .unwrap();
    assert_eq!(paused["code"], "app_import_limit");
    // The offer stays unseen and the device's consent stays as it was.
    assert_eq!(paused["key"], json!(old.info.key));
    assert_eq!(paused["appId"], json!(old.info.app_id));
    assert_eq!(paused["autoUpdateDevices"], json!(["phone"]));
    assert!(paused.get("held").is_none());
    assert_eq!(
        paused["retention"]["app"],
        json!({"releases":1,"bytes":kept.size_bytes,"maxReleases":1,"maxBytes":1_u64 << 40})
    );
    assert_eq!(paused["retention"]["total"]["maxReleases"], 9);
    let listed = call(&s, None, true, 200).await;
    assert_eq!(listed, json!({"sources":[paused]}));

    s.catalog.close().await.unwrap();
    drop(s);
    let s = limited(dir.path(), 1, 1 << 40).await;
    assert_eq!(call(&s, None, true, 200).await, listed);
    let row = load(&s).await.unwrap().pop().unwrap();
    assert_eq!(row.held, Some(held));
    let choice = offer(&three.app, true);
    assert_eq!(
        plan(&s, &row, &choice).await,
        Ok(Plan::Full(Error::AppFull, three.app.size_bytes))
    );

    change_default(&s, &kept.id, "DELETE").await;
    assert_eq!(plan(&s, &row, &choice).await, Ok(Plan::Download(MAX_IPA)));
    let app = retain(&s, &three).await.unwrap();
    finish(&s, &row, Ok(Latest::Imported(choice, app.clone())))
        .await
        .unwrap();
    let row = load(&s).await.unwrap().pop().unwrap();
    assert_eq!((row.info.app_id, row.held), (app.id, None));
    assert!(s.catalog.get(&kept.id).await.is_err());
}

/// Issue #113: an app's iPhone and Apple TV versions are two apps to follow.
#[test]
fn both_versions_of_an_app_can_be_followed() {
    let row = |n: usize, platform| {
        let mut row = followed();
        row.info.id = format!("{n:064x}");
        row.info.platform = platform;
        row
    };
    let (ios, tvos) = (Some(Platform::Ios), Some(Platform::Tvos));
    let read = |rows: &[Subscription]| parse(&serde_json::to_vec(rows).unwrap());
    let both = [row(1, ios), row(2, tvos)];
    assert_eq!(read(&both).unwrap(), both);
    // A list saved before platforms were, and one twice over.
    assert!(read(&[row(1, None)]).is_ok());
    assert!(read(&[row(1, ios), row(2, ios)]).is_err());
    let follow = |saved, platform| {
        let app = App {
            platform,
            ..candidate()
        };
        can_follow(u64::MAX, &[row(1, saved)], &app)
    };
    assert_eq!(follow(ios, tvos), Ok(()));
    // The same again, or one that could be.
    for (saved, new) in [(tvos, tvos), (None, tvos)] {
        assert_eq!(follow(saved, new), Err(Error::AlreadyFollowed));
    }
}

/// A list saved before platforms were gets each app's from the library, so its other version can be followed too.
#[tokio::test]
async fn an_older_list_learns_its_apps_platforms() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 5, 1 << 20).await;
    let stored = s
        .catalog
        .add(&demo(&s.catalog.incoming(), "1.0").file)
        .await
        .unwrap();
    let mut row = followed();
    row.info.app_id = stored.id.clone();
    let mut saved = json!([row]);
    saved[0].as_object_mut().unwrap().remove("platform");
    std::fs::write(s.data.join("sources.json"), saved.to_string()).unwrap();
    let rows = load(&s).await.unwrap();
    assert!(stored.platform.is_some());
    assert_eq!(rows[0].info.platform, stored.platform);
    let mut other = stored.clone();
    other.platform = Some(match stored.platform {
        Some(Platform::Tvos) => Platform::Ios,
        _ => Platform::Tvos,
    });
    assert_eq!(can_follow(5, &rows, &other), Ok(()));
    assert_eq!(can_follow(5, &rows, &stored), Err(Error::AlreadyFollowed));
}

/// 1.5.0 took an app for iPhone, iPad and Apple TV for a TV's, and saved that. The library knows better.
#[tokio::test]
async fn a_wrongly_saved_platform_is_put_right() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 5, 1 << 20).await;
    let file = demo(&s.catalog.incoming(), "1.0").file;
    let stored = s.catalog.add(&file).await.unwrap();
    let known = stored.platform;
    let wrong = Some(match known {
        Some(Platform::Tvos) => Platform::Ios,
        _ => Platform::Tvos,
    });
    let mut row = followed();
    (row.info.app_id, row.info.platform) = (stored.id.clone(), wrong);
    save(&s, std::slice::from_ref(&row)).unwrap();
    assert_eq!(load(&s).await.unwrap()[0].info.platform, known);
    // Never into a list that wouldn't load again.
    let mut other = row.clone();
    (other.info.id, other.info.platform) = ("9".repeat(64), known);
    save(&s, &[row, other]).unwrap();
    let rows = load(&s).await.unwrap();
    assert_eq!(rows[0].info.platform, wrong);
    save(&s, &rows).unwrap();
    assert!(load(&s).await.is_ok());
}

/// Issue #114: the file inside is for the device the offer and the followed app are for.
#[test]
fn the_other_kind_of_device_s_file_is_refused() {
    let mut app = candidate();
    let mut choice = offer(&app, true);
    let mut old = prior().info;
    let (ios, tvos) = (Some(Platform::Ios), Some(Platform::Tvos));
    for (file, offered, saved, fits) in [
        (tvos, ios, None, false),
        (ios, tvos, None, false),
        (tvos, None, ios, false),
        (ios, None, tvos, false),
        (tvos, tvos, tvos, true),
        (ios, None, None, true),
        (tvos, None, tvos, true),
    ] {
        (app.platform, choice.platform, old.platform) = (file, offered, saved);
        let found = validate(&choice, &app, Some(&old));
        assert_eq!(found.is_ok(), fits, "{file:?} {offered:?} {saved:?}");
    }
    assert!(Error::PlatformMismatch.doubts_release());
}

#[test]
fn lowering_the_follow_limit_never_invalidates_existing_subscriptions() {
    let rows: Vec<_> = (1..=65)
        .map(|n| {
            let mut row = followed();
            row.info.id = format!("{n:064x}");
            row.info.bundle_id = format!("org.example.item{n}");
            row
        })
        .collect();
    let loaded = parse(&serde_json::to_vec(&rows).unwrap()).unwrap();
    assert_eq!(loaded, rows);
    let app = |id: &str| App {
        bundle_id: id.into(),
        ..candidate()
    };
    assert_eq!(
        can_follow(64, &loaded, &app("org.example.new")),
        Err(Error::Limit)
    );
    let new = app("org.example.new");
    assert_eq!(can_follow(0, &[], &new), Err(Error::Limit));
    assert_eq!(can_follow(u64::MAX, &loaded, &new), Ok(()));
    assert_eq!(
        can_follow(u64::MAX, &loaded, &app("org.example.item1")),
        Err(Error::AlreadyFollowed)
    );
}

#[tokio::test]
async fn installed_pending_and_active_releases_cannot_be_rotated() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 3, 1 << 40).await;
    let [one, two, three, four] = ["1", "2", "3", "4"].map(|v| demo(dir.path(), v));
    for candidate in [&one, &two, &three] {
        retain(&s, candidate).await.unwrap();
    }
    let path = s.data.join("operations.json");
    let mut ledger = json!({
        "installations":[{"deviceId":"phone","appId":one.app.id,"bundleId":one.app.bundle_id,
            "installedBundleId":"org.example.demo.TEST","autoRefresh":true,
            "pendingUpdate":{"appId":two.app.id,"after":"2026-01-01T00:00:00Z"}}],
        "operations":[{"id":"job","deviceId":"phone","action":"export","status":"running",
            "appId":three.app.id,"bundleId":three.app.bundle_id,"createdAt":"2026-01-01T00:00:00Z",
            "automatic":false,"autoRefresh":false}]
    });
    crate::write_json(&path, &ledger).unwrap();
    assert_eq!(
        plan(&s, &followed(), &offer(&four.app, true)).await,
        Ok(Plan::Full(Error::AppFull, 1))
    );
    assert_eq!(retain(&s, &four).await, Err(Error::AppFull));
    ledger["operations"] = json!([]);
    crate::write_json(&path, &ledger).unwrap();
    retain(&s, &four).await.unwrap();
    for candidate in [&one, &two, &four] {
        assert!(s.catalog.get(&candidate.app.id).await.is_ok());
    }
    assert!(s.catalog.get(&three.app.id).await.is_err());
}

#[tokio::test]
async fn only_doubts_about_the_release_stop_device_updates() {
    use Error::*;
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let row = followed();
    for (error, stops) in [
        (NoApps, false),
        (InvalidSource, false),
        (InvalidLink, false),
        (SourceTooLarge, false),
        (InvalidIpa, false),
        (TooLarge, false),
        (AssetChanged, true),
        (BundleMismatch, true),
        (VersionMismatch, true),
        (DigestMismatch, true),
        (VersionConflict, true),
    ] {
        for outcome in [Err(error), Ok(Latest::Refused(error, "d".repeat(64)))] {
            save(&s, std::slice::from_ref(&row)).unwrap();
            let shown = finish(&s, &row, outcome).await.unwrap();
            assert_eq!(shown["autoUpdate"], !stops, "{error:?}");
            assert_eq!(shown["code"], error.details().1);
        }
    }
}

#[tokio::test]
async fn a_refused_release_is_read_once_until_the_owner_asks() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 2, 1 << 40).await;
    let old = followed();
    save(&s, std::slice::from_ref(&old)).unwrap();
    let mut same = offer(&demo(dir.path(), "1.0").app, true);
    same.link = "https://127.0.0.1/app.ipa".into(); // never answers: only a download needs it
    let key = same.key.clone();
    let shown = finish(&s, &old, Ok(Latest::Refused(Error::VersionConflict, key)));
    assert_eq!(shown.await.unwrap()["code"], "version_conflict");

    let row = load(&s).await.unwrap().pop().unwrap();
    let again = take(&s, &row, same.clone(), true).await;
    assert!(matches!(again, Ok(Latest::StillRefused)));
    let tried = |outcome| matches!(outcome, Ok(Latest::Refused(..)));
    assert!(tried(take(&s, &row, same.clone(), false).await));
    let next = Choice {
        key: "d".repeat(64),
        ..same.clone()
    };
    assert!(tried(take(&s, &row, next, true).await));

    // One bad answer from the host isn't held against the release for good.
    let now = Utc::now();
    let mut later = row.clone();
    for (error, hours) in [(Error::InvalidIpa, 24), (Error::Storage, 6)] {
        for (ago, still) in [(hours - 1, true), (hours, false)] {
            let at = now - chrono::Duration::hours(ago);
            later.refused = Some(Refused::new(same.key.clone(), error, at));
            let again = take(&s, &later, same.clone(), true).await;
            assert_eq!(
                matches!(again, Ok(Latest::StillRefused)),
                still,
                "{error:?}"
            );
        }
    }

    // The reason is still there after a check that got no answer.
    finish(&s, &row, Err(Error::Unavailable)).await.unwrap();
    let row = load(&s).await.unwrap().pop().unwrap();
    let shown = finish(&s, &row, Ok(Latest::StillRefused)).await.unwrap();
    assert_eq!(shown["code"], "version_conflict");
}

#[tokio::test]
async fn why_updates_stopped_stays_until_they_are_on_again() {
    let dir = tempfile::tempdir().unwrap();
    let s = crate::test_state(dir.path()).await;
    let old = followed();
    save(&s, std::slice::from_ref(&old)).unwrap();
    let new = demo(dir.path(), "2.0");
    let choice = offer(&new.app, false);
    let shown = finish(&s, &old, Ok(Latest::Imported(choice.clone(), new.app)));
    assert_eq!(shown.await.unwrap()["code"], "unverified_release");
    for _ in 0..2 {
        let row = load(&s).await.unwrap().pop().unwrap();
        let shown = finish(&s, &row, Ok(Latest::Current(choice.clone())));
        assert_eq!(shown.await.unwrap()["code"], "unverified_release");
    }
}

#[tokio::test]
async fn a_check_without_an_answer_is_due_again_in_minutes() {
    let mut row = followed();
    let ago = |minutes| Utc::now() - chrono::Duration::minutes(minutes);
    for (code, tries, minutes, due) in [
        ("current", None, 359, false),
        ("current", None, 361, true),
        ("source_unavailable", None, 4, false),
        ("source_unavailable", Some(1), 6, true),
        ("busy", Some(3), 19, false),
        ("busy", Some(3), 21, true),
        ("source_unavailable", Some(99), 359, false),
        ("source_unavailable", Some(99), 361, true),
    ] {
        row.info.code = code.into();
        row.info.checked_at = ago(minutes);
        let pause = tries.map(|tries| Pause::after(tries, ago(minutes)));
        assert_eq!(row.due(pause.as_ref()), due, "{code} {tries:?}");
    }
    // A failed download, unlike an unread source, waits its turn.
    let now = ago(6);
    row.info.checked_at = now;
    row.refused = Some(Refused::new("d".repeat(64), Error::Unavailable, now));
    assert!(!row.due(None));

    // Another download never holds up a check, which gives way at once.
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 2, 1 << 40).await;
    let _reservation = s.sources.automatic.lock().await;
    let choice = offer(&demo(dir.path(), "2.0").app, true);
    let gave_way = take(&s, &followed(), choice, false).await;
    assert!(matches!(gave_way, Err(Error::Busy)));
}

#[tokio::test]
async fn full_storage_never_ends_the_owners_consent() {
    let dir = tempfile::tempdir().unwrap();
    let s = limited(dir.path(), 2, 1 << 40).await;
    let old = followed();
    save(&s, std::slice::from_ref(&old)).unwrap();
    let new = demo(dir.path(), "2.0");
    let app = retain(&s, &new).await.unwrap();
    let choice = offer(&app, true);
    let ledger = s.data.join("operations.json");
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(&ledger).unwrap(); // no job can be saved there
    let shown = finish(&s, &old, Ok(Latest::Imported(choice, app))).await;
    assert_eq!(shown.unwrap()["code"], "storage_error");
    let row = load(&s).await.unwrap().pop().unwrap();
    assert_eq!((row.bindings, row.stopped), (old.bindings, None));
    assert_eq!(row.info.key, old.info.key); // so it is offered again
}
