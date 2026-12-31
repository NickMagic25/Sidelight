use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header::*},
    response::Response,
};
use object_store::{ObjectStore, memory::InMemory, path::Path as Key};
use std::{
    fs,
    io::{Cursor, Write},
};
use tower::ServiceExt;
use zip::{ZipWriter, write::SimpleFileOptions};

fn archive(version: &str, extra: &str, padding: usize) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("Payload/Example.app/Info.plist", opts)?;
    let info = serde_json::json!({
        "CFBundleDisplayName":"Example",
        "CFBundleIdentifier":"org.example.test",
        "CFBundleShortVersionString":version,
        "CFBundleVersion":"52",
        "CFBundleIcons":{"CFBundlePrimaryIcon":{"CFBundleIconFiles":["Icon"]}},
        "UIDeviceFamily":[1,2],
        "LSRequiresIPhoneOS":true
    });
    if version == "1" {
        plist::to_writer_xml(&mut zip, &info)?;
    } else {
        plist::to_writer_binary(&mut zip, &info)?;
    }
    for name in [
        "Payload/Example.app/PlugIns/Widget.appex/Info.plist",
        "Payload/Example.app/Watch/A.app/PlugIns/OwnedByWatch.appex/Info.plist",
        "Payload/Example.app/AppClips/B.app/Info.plist",
        extra,
    ] {
        zip.start_file(name, opts)?;
    }
    zip.write_all(&vec![1; padding])?;
    Ok(zip.finish()?.into_inner())
}

#[test]
fn ignore_unrelated_plist_values_with_bounded_nesting() -> Result<()> {
    let xml = |n| {
        format!(
            "<plist version=\"1.0\"><dict><key>CFBundleVersion</key><string>3</string><key>Unexpected</key>{}<true/>{}</dict></plist>",
            "<array>".repeat(n),
            "</array>".repeat(n)
        )
    };
    let normal: fields::Fields = plist::from_reader(Cursor::new(xml(3)))?;
    assert_eq!(normal.build.as_deref(), Some("3"));
    assert!(plist::from_reader::<_, fields::Fields>(Cursor::new(xml(40))).is_err());
    let repeated=b"<plist version=\"1.0\"><dict><key>CFBundleVersion</key><string>1</string><key>CFBundleVersion</key><string>2</string></dict></plist>";
    assert!(plist::from_reader::<_, fields::Fields>(Cursor::new(repeated)).is_err());
    Ok(())
}

fn ipa(version: &str) -> Vec<u8> {
    archive(version, "Payload/Example.app/Test", 0).unwrap()
}

fn key(path: &str) -> Key {
    Key::from(format!("owner/store/{path}"))
}

async fn remote(root: &Path, store: Arc<dyn ObjectStore>) -> Result<Catalog> {
    let dir = disk::prepare(root, true)?;
    let bucket = Bucket::new(&dir, store, "owner/store".into())?;
    Catalog::load(dir, Some(bucket)).await
}

#[tokio::test]
async fn reopen_previous_disk_format() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("input.ipa");
    fs::write(&path, ipa("1"))?;
    let app = inspect(&path)?;
    assert_eq!(
        app.addons,
        Some(vec![
            "AppClips/B.app".into(),
            "Watch/A.app".into(),
            "Widget.appex".into()
        ])
    );
    let id = &app.id;
    let dir = tmp.path().join("catalog/library");
    let item = dir.join("apps").join(id);
    fs::create_dir_all(&item)?;
    fs::copy(&path, item.join("app.ipa"))?;
    // Go archives pre-dating add-on selection have neither addons nor isDefault.
    let record = serde_json::json!({
        "app":{"id":id,"name":"Example","bundleId":"org.example.test","version":"1","build":"52",
            "sizeBytes":app.size_bytes,"uploadedAt":"2026-01-01T00:00:00Z"},
        "addedAt":"2026-01-01T00:00:00.123456789Z"
    });
    fs::write(item.join("app.json"), serde_json::to_vec(&record)?)?;
    fs::write(
        dir.join("defaults.json"),
        serde_json::to_vec(&serde_json::json!({"org.example.test":id}))?,
    )?;
    fs::create_dir_all(dir.join("incoming/leftover"))?;
    let store = Catalog::open_local(tmp.path()).await?;
    assert!(!dir.join("incoming/leftover").exists());
    let old = store.get(id).await?;
    assert!(old.is_default && old.addons.is_none());
    assert_eq!(store.add(&path).await?, old);
    assert_eq!(
        fs::read(store.file(id, &tmp.path().join("copy.ipa")).await?)?,
        fs::read(&path)?
    );
    assert!(store.remove(id, false).await.is_err());
    store.choose(id, true).await?;
    assert!(store.remove(id, true).await.is_err());
    store.remove(id, false).await?;
    store.close().await?;
    assert!(
        Catalog::open_local(tmp.path())
            .await?
            .list()
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn reject_invalid_archives_and_symlinks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Catalog::open_local(tmp.path()).await?;
    let path = tmp.path().join("bad.ipa");
    for invalid in [
        b"broken".to_vec(),
        archive("1", "Payload/../file", 0)?,
        archive("1", "Payload/Other.app/Info.plist", 0)?,
        archive("1", "Payload/./Example.app/Info.plist", 0)?,
        archive("1", "Payload\\Example.app\\Info.plist", 0)?,
        archive(&"x".repeat(256), "Payload/Example.app/file", 0)?,
    ] {
        fs::write(&path, invalid)?;
        let err = store.add(&path).await.unwrap_err();
        assert!(matches!(
            err.downcast_ref::<Rejected>(),
            Some(Rejected::Invalid)
        ));
    }
    assert!(store.list().await?.is_empty());
    fs::write(&path, ipa("1"))?;
    let app = store.add(&path).await?;
    let file = store.0.dir.join("apps").join(&app.id).join("app.ipa");
    fs::remove_file(&file)?;
    std::os::unix::fs::symlink(&path, &file)?;
    assert!(store.open_download(&app).await.is_err());
    assert!(
        store
            .file(&app.id, &tmp.path().join("copy.ipa"))
            .await
            .is_err()
    );
    store.close().await?;
    assert!(Catalog::open_local(tmp.path()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_damaged_app_is_left_out_until_it_is_added_again() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Catalog::open_local(tmp.path()).await?;
    let mut apps = Vec::new();
    for version in ["1", "2", "3"] {
        let path = tmp.path().join(format!("{version}.ipa"));
        fs::write(&path, ipa(version))?;
        apps.push((store.add(&path).await?.id, path));
    }
    store.choose(&apps[0].0, false).await?;
    let dir = store.0.dir.join("apps");
    store.close().await?;
    fs::remove_file(dir.join(&apps[0].0).join("app.json"))?;
    fs::remove_file(dir.join(&apps[1].0).join("app.ipa"))?;

    let store = Catalog::open_local(tmp.path()).await?;
    let there: Vec<_> = store.list().await?.into_iter().map(|a| a.id).collect();
    assert_eq!(there, [apps[2].0.as_str()]);
    for (id, path) in &apps[..2] {
        assert_eq!(store.add(path).await?.id, *id);
        assert!(!store.get(id).await?.is_default);
    }
    store.close().await?;
    assert_eq!(
        Catalog::open_local(tmp.path()).await?.list().await?.len(),
        3
    );
    Ok(())
}

#[tokio::test]
async fn s3_guard_and_commit_markers_survive_restart() -> Result<()> {
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    // Same state folder after a crash must recognize its original Go writer marker.
    let marker = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let dir = a.path().join("staging/s3-staging");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("writer-id"), marker)?;
    let writer = key(&format!("writers/{marker}"));
    objects.put(&writer, Vec::new().into()).await?;
    let store = remote(a.path(), objects.clone()).await?;
    let source = a.path().join("input.ipa");
    fs::write(&source, ipa("1"))?;
    let app = store.add(&source).await?;
    let id = &app.id;
    store.choose(id, false).await?;
    let record = key(&format!("apps/{id}/app.json"));
    assert!(objects.head(&record).await.is_ok());
    assert!(objects.head(&key("defaults.json")).await.is_ok());
    let done = key(&format!("incoming/{id}"));
    let partial_id = "a".repeat(64);
    let incomplete = key(&format!("incoming/{partial_id}"));
    let orphan = key(&format!("apps/{partial_id}/app.ipa"));
    for k in [&done, &incomplete, &orphan] {
        objects.put(k, Vec::new().into()).await?;
    }
    let err = remote(b.path(), objects.clone()).await.err().unwrap();
    assert!(err.to_string().contains("S3 prefix is in use"));
    assert!(objects.head(&writer).await.is_ok());
    // A rejected second writer cannot clean up this writer's active upload.
    assert!(objects.head(&orphan).await.is_ok());
    store.close().await?;
    assert!(objects.head(&writer).await.is_err());
    let new = remote(b.path(), objects.clone()).await?;
    for k in [&done, &incomplete, &orphan] {
        assert!(objects.head(k).await.is_err());
    }
    assert!(new.get(id).await?.is_default);
    let copy = b.path().join("job.ipa");
    assert_eq!(new.file(id, &copy).await?, copy);
    assert_eq!(fs::read(copy)?, fs::read(&source)?);
    let uploaded = key(&format!("apps/{id}/app.ipa"));
    objects
        .put(&uploaded, vec![0; app.size_bytes as usize].into())
        .await?;
    assert!(new.open_download(&app).await.is_err());
    new.choose(id, true).await?;
    new.remove(id, false).await?;
    assert!(objects.head(&record).await.is_err() && objects.head(&uploaded).await.is_err());
    new.close().await?;
    assert!(remote(a.path(), objects).await?.list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn unknown_defaults_recover() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let catalog = Catalog::open_local(folder.path()).await?;
    let defaults = catalog.0.dir.join("defaults.json");
    let path = folder.path().join("large.ipa");
    fs::write(&path, archive("1", "Payload/Example.app/Asset", 8 << 20)?)?;
    let app = catalog.add(&path).await?;
    let mut reader = catalog.open_download(&app).await?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    assert_eq!(bytes.len() as u64, app.size_bytes);
    assert!(bytes == fs::read(&path)?);
    fs::write(&defaults, "unreadable")?;
    catalog.0.index.write().await.defaults = None;
    assert!(!catalog.ready().await);
    assert!(catalog.list().await.is_err());
    // Memory still knows, without asking the storage.
    assert_eq!(catalog.platform(&app.id).await, Some(Platform::Ios));
    assert!(catalog.remove(&app.id, false).await.is_err());
    let chosen = serde_json::json!({"org.example.test":app.id});
    fs::write(&defaults, serde_json::to_vec(&chosen)?)?;
    assert!(catalog.ready().await);
    assert!(catalog.get(&app.id).await?.is_default);
    Ok(())
}

#[tokio::test]
async fn multipart_upload_and_unknown_defaults_recover() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let catalog = remote(folder.path(), objects.clone()).await?;
    let path = folder.path().join("large.ipa");
    fs::write(&path, archive("1", "Payload/Example.app/Asset", 8 << 20)?)?;
    let app = catalog.add(&path).await?;
    let mut reader = catalog.open_download(&app).await?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    assert_eq!(bytes.len() as u64, app.size_bytes);
    assert!(bytes == fs::read(&path)?);
    objects
        .put(&key("defaults.json"), b"unreadable".to_vec().into())
        .await?;
    catalog.0.index.write().await.defaults = None;
    assert!(!catalog.ready().await);
    assert!(catalog.list().await.is_err());
    // Memory still knows, without asking the storage.
    assert_eq!(catalog.platform(&app.id).await, Some(Platform::Ios));
    assert!(catalog.remove(&app.id, false).await.is_err());
    let defaults = serde_json::json!({"org.example.test":app.id});
    objects
        .put(&key("defaults.json"), serde_json::to_vec(&defaults)?.into())
        .await?;
    assert!(catalog.ready().await);
    assert!(catalog.get(&app.id).await?.is_default);
    Ok(())
}

async fn call(
    router: &Router,
    method: &str,
    path: &str,
    status: u16,
    body: Vec<u8>,
    headers: &[(&str, &str)],
) -> Response {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"));
    for &(name, value) in headers {
        request = request.header(name, value);
    }
    let reply = router
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    assert_eq!(reply.status().as_u16(), status, "{method} {path}");
    reply
}

async fn data(resp: Response) -> Vec<u8> {
    to_bytes(resp.into_body(), 2 << 20).await.unwrap().to_vec()
}

#[tokio::test]
async fn http_rollback_ranges_and_late_confirmations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = crate::test_state(root.path()).await;
    let router = routes().with_state(state.clone());
    let typ = &[("Content-Type", "application/octet-stream")];
    let read = async |path: &str, status| call(&router, "GET", path, status, vec![], &[]).await;
    let stable = "bundles/org.example.test/ipa";
    let one = ipa("1");
    let two = ipa("2");
    call(&router, "POST", "apps", 415, one.clone(), &[]).await;
    call(&router, "POST", "apps", 422, vec![0], typ).await;
    let slots = state.catalog.0.uploads.try_acquire_many(2)?;
    call(&router, "POST", "apps", 429, one.clone(), typ).await;
    drop(slots);
    call(
        &router,
        "POST",
        "apps",
        413,
        vec![],
        &[typ[0], ("Content-Length", "1073741825")],
    )
    .await;
    call(
        &router,
        "POST",
        "apps",
        400,
        one.clone(),
        &[typ[0], ("Content-Length", "2")],
    )
    .await;
    let first = call(&router, "POST", "apps", 201, one.clone(), typ).await;
    let first: App = serde_json::from_slice(&data(first).await)?;
    let second = call(&router, "POST", "apps", 201, two.clone(), typ).await;
    let second: App = serde_json::from_slice(&data(second).await)?;
    call(&router, "POST", "apps", 409, two.clone(), typ).await;
    let list: serde_json::Value = serde_json::from_slice(&data(read("apps", 200).await).await)?;
    assert_eq!(list, serde_json::json!({"apps":[second,first]}));
    let a = format!("apps/{}", first.id);
    let b = format!("apps/{}", second.id);
    let release = |id: &str| format!("{id}/default");
    read(stable, 404).await;
    call(&router, "PUT", &release(&b), 204, vec![], &[]).await;
    assert_eq!(data(read(stable, 200).await).await, two);
    call(&router, "PUT", &release(&a), 204, vec![], &[]).await;
    call(&router, "DELETE", &release(&b), 409, vec![], &[]).await;
    call(&router, "DELETE", &a, 409, vec![], &[]).await;
    let old = format!("\"{}\"", second.id);
    let current = format!("\"{}\"", first.id);
    let all = call(
        &router,
        "GET",
        stable,
        200,
        vec![],
        &[("Range", "bytes=0-20"), ("If-Range", &old)],
    )
    .await;
    assert_eq!(all.headers()[ETAG], current);
    assert_eq!(data(all).await, one);
    let head = call(&router, "HEAD", stable, 200, vec![], &[]).await;
    assert_eq!(head.headers()[CONTENT_LENGTH], one.len().to_string());
    assert!(data(head).await.is_empty());
    call(
        &router,
        "GET",
        stable,
        304,
        vec![],
        &[("If-None-Match", &current)],
    )
    .await;
    for (spec, expected) in [
        ("bytes=2-12", &one[2..13]),
        ("bytes=-3", &one[one.len() - 3..]),
        ("bytes=4-", &one[4..]),
    ] {
        let partial = call(
            &router,
            "GET",
            stable,
            206,
            vec![],
            &[("Range", spec), ("If-Range", &current)],
        )
        .await;
        assert_eq!(data(partial).await, expected);
    }
    for bad in ["bytes=999999999-", "bytes=-0", "bytes=9-7", "bytes=0-2,4-6"] {
        call(&router, "GET", stable, 416, vec![], &[("Range", bad)]).await;
    }
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(read(stable, 200).await);
    }
    read(stable, 429).await;
    drop(held);
    // Wait for the cancelled body tasks to observe the disconnect.
    drop(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state.catalog.0.downloads.acquire_many(4),
        )
        .await??,
    );
    read(stable, 200).await;
    let pending = Change::new(&state.catalog);
    read("apps?settled=1", 503).await;
    drop(pending);
    read("apps?settled=1", 200).await;
    call(&router, "DELETE", &release(&a), 204, vec![], &[]).await;
    call(&router, "DELETE", &a, 204, vec![], &[]).await;
    read(&a, 404).await;
    read(stable, 404).await;
    Ok(())
}

/// Turns every record into one from before platforms and icons were kept.
fn age(record: &[u8]) -> Vec<u8> {
    let mut old: serde_json::Value = serde_json::from_slice(record).unwrap();
    let row = old.as_object_mut().unwrap();
    assert!(row.remove("details").is_some());
    row.remove("icon");
    let app = row["app"].as_object_mut().unwrap();
    app.remove("platform");
    app.remove("hasIcon");
    serde_json::to_vec(&old).unwrap()
}

#[tokio::test]
async fn older_libraries_get_platforms_and_icons_once() -> Result<()> {
    use manifest::icon_tests::{ipa, png};
    let picture = png(60, [1, 2, 3, 255]);
    let with_icon = ipa(
        serde_json::json!({"CFBundleIconFiles":["Icon"],"CFBundleVersion":"1"}),
        &[("Icon.png", picture.clone())],
    );
    let for_tv = ipa(serde_json::json!({"DTPlatformName":"appletvos"}), &[]);
    for objects in [None, Some(Arc::new(InMemory::new()))] {
        let tmp = tempfile::tempdir()?;
        let open = async || match &objects {
            Some(objects) => remote(tmp.path(), objects.clone()).await,
            None => Catalog::open_local(tmp.path()).await,
        };
        let store = open().await?;
        let mut apps = Vec::new();
        for bytes in [&with_icon, &for_tv] {
            let path = tmp.path().join("input.ipa");
            fs::write(&path, bytes)?;
            apps.push(store.add(&path).await?);
        }
        let [phone, tv] = &apps[..] else { panic!() };
        store.choose(&phone.id, false).await?;
        store.close().await?;
        let mut before = Vec::new();
        let read = async |id: &str, file: &str| -> Result<Vec<u8>> {
            Ok(match &objects {
                Some(objects) => objects
                    .get(&key(&format!("apps/{id}/{file}")))
                    .await?
                    .bytes()
                    .await?
                    .to_vec(),
                None => fs::read(tmp.path().join("catalog/library/apps").join(id).join(file))?,
            })
        };
        let write = async |id: &str, file: &str, bytes: Vec<u8>| -> Result<()> {
            match &objects {
                Some(objects) => {
                    let name = key(&format!("apps/{id}/{file}"));
                    objects.put(&name, bytes.into()).await?;
                }
                None => {
                    let dir = tmp.path().join("catalog/library/apps").join(id);
                    fs::write(dir.join(file), bytes)?;
                }
            }
            Ok(())
        };
        for app in [phone, tv] {
            before.push(read(&app.id, "app.json").await?);
            write(&app.id, "app.json", age(before.last().unwrap())).await?;
        }
        // Damaged since: left alone, and no reason not to start.
        let broken = vec![0; tv.size_bytes as usize];
        write(&tv.id, "app.ipa", broken).await?;
        let store = open().await?;
        let old = store.get(&phone.id).await?;
        assert!(old.is_default && old.platform.is_none() && !old.has_icon);
        store.fill_in(Duration::from_secs(60)).await;
        let app = store.get(&phone.id).await?;
        assert!(app.is_default && app.has_icon);
        assert_eq!(app.platform, Some(Platform::Ios));
        assert_eq!(store.icon(&phone.id).await?.unwrap(), picture);
        assert!(store.get(&tv.id).await?.platform.is_none());
        store.close().await?;
        // It is saved, exactly as a new import would be, and the archive is as it was.
        assert_eq!(read(&phone.id, "app.json").await?, before[0]);
        assert_eq!(read(&phone.id, "app.ipa").await?, with_icon);
        assert_eq!(read(&tv.id, "app.json").await?, age(&before[1]));

        write(&tv.id, "app.ipa", for_tv.clone()).await?;
        let store = open().await?;
        assert_eq!(store.icon(&phone.id).await?.unwrap(), picture);
        store.fill_in(Duration::from_secs(60)).await;
        assert_eq!(read(&tv.id, "app.json").await?, before[1]);
        assert!(store.icon(&tv.id).await?.is_none());
        // A damaged icon goes missing. The library opens all the same.
        let text = String::from_utf8(before[0].clone())?;
        let text = text.replace("\"icon\":\"", "\"icon\":\"?");
        store.close().await?;
        write(&phone.id, "app.json", text.into_bytes()).await?;
        assert!(!open().await?.get(&phone.id).await?.has_icon);
    }
    Ok(())
}

/// An S3 library with one app in a record from before platforms and icons were kept. Returns that record's name too.
async fn aged(root: &Path, objects: &Arc<InMemory>) -> Result<(Key, App)> {
    let store = remote(root, objects.clone()).await?;
    let path = root.join("input.ipa");
    fs::write(&path, ipa("1"))?;
    let app = store.add(&path).await?;
    store.close().await?;
    let record = key(&format!("apps/{}/app.json", app.id));
    let bytes = objects.get(&record).await?.bytes().await?;
    objects.put(&record, age(&bytes).into()).await?;
    Ok((record, app))
}

#[tokio::test]
async fn stopping_waits_for_a_record_being_written() -> Result<()> {
    use object_store::throttle::{ThrottleConfig, ThrottledStore};
    let tmp = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let (record, _) = aged(tmp.path(), &objects).await?;
    let inner: Arc<dyn ObjectStore> = objects.clone();
    let slow = ThrottleConfig {
        wait_put_per_call: Duration::from_millis(300),
        ..Default::default()
    };
    let store = remote(tmp.path(), Arc::new(ThrottledStore::new(inner, slow))).await?;
    let library = store.clone();
    let task = tokio::spawn(async move { library.fill_in(Duration::from_secs(60)).await });
    // The change lock is held for the write.
    while store.0.changes.try_lock().is_ok() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    store.close().await?;
    let written = async || Ok::<_, anyhow::Error>(objects.get(&record).await?.bytes().await?);
    let saved = written().await?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved)?["details"],
        DETAILS
    );
    // And nothing comes after the server gave up the library.
    objects.delete(&record).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(written().await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_record_that_lands_after_its_archive_is_gone_does_not_stop_the_library() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let (record, app) = aged(tmp.path(), &objects).await?;
    let late = objects.get(&record).await?.bytes().await?;
    let store = remote(tmp.path(), objects.clone()).await?;
    store.remove(&app.id, false).await?;
    objects.put(&record, late.into()).await?;
    store.close().await?;
    let store = remote(tmp.path(), objects.clone()).await?;
    assert!(store.list().await?.is_empty());
    store.add(&tmp.path().join("input.ipa")).await?;
    store.close().await?;
    assert_eq!(remote(tmp.path(), objects).await?.list().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_record_that_cannot_be_saved_holds_nothing_up() -> Result<()> {
    use object_store::throttle::{ThrottleConfig, ThrottledStore};
    let tmp = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let (_, app) = aged(tmp.path(), &objects).await?;
    let inner: Arc<dyn ObjectStore> = objects.clone();
    let slow = Arc::new(ThrottledStore::new(inner, ThrottleConfig::default()));
    let store = remote(tmp.path(), slow.clone()).await?;
    slow.config_mut(|config| config.wait_put_per_call = Duration::from_secs(600));
    // Nor is it read again from the storage, as nothing about it is in doubt.
    slow.config_mut(|config| config.wait_list_per_call = Duration::from_secs(600));
    let library = store.clone();
    let task = tokio::spawn(async move { library.fill_in(Duration::from_millis(300)).await });
    while store.0.changes.try_lock().is_ok() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let free = tokio::time::timeout(Duration::from_secs(5), store.0.changes.lock()).await?;
    assert!(!store.0.index.read().await.uncertain);
    drop(free);
    assert!(store.get(&app.id).await?.platform.is_none());
    slow.config_mut(|config| config.wait_put_per_call = Duration::ZERO);
    tokio::time::timeout(Duration::from_secs(5), task).await??;
    assert_eq!(store.platform(&app.id).await, app.platform);
    Ok(())
}

#[tokio::test]
async fn a_stored_archive_that_is_refused_now_is_not_marked_as_read() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Catalog::open_local(tmp.path()).await?;
    let path = tmp.path().join("input.ipa");
    fs::write(&path, ipa("1"))?;
    let app = store.add(&path).await?;
    // As an older version could have stored it.
    let bytes = archive("1", "Payload/../file", 0)?;
    fs::write(&path, &bytes)?;
    let mut file = fs::File::open(&path)?;
    let (id, size_bytes) = manifest::digest(&mut file)?;
    fs::create_dir(store.0.dir.join("apps").join(&id))?;
    fs::copy(&path, store.0.dir.join("apps").join(&id).join("app.ipa"))?;
    let mut rec = store.0.index.read().await.records[&app.id].clone();
    rec.app = App {
        id: id.clone(),
        size_bytes,
        platform: None,
        ..app
    };
    rec.details = 0;
    store.0.index.write().await.records.insert(id.clone(), rec);
    store.fill_in(Duration::from_secs(60)).await;
    let idx = store.0.index.read().await;
    assert_eq!(
        (idx.records[&id].details, idx.records[&id].app.platform),
        (0, None)
    );
    Ok(())
}

#[tokio::test]
async fn an_archive_out_of_reach_is_read_later() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let (_, app) = aged(tmp.path(), &objects).await?;
    let store = remote(tmp.path(), objects.clone()).await?;
    let name = key(&format!("apps/{}/app.ipa", app.id));
    let bytes = objects.get(&name).await?.bytes().await?;
    objects.delete(&name).await?;
    let library = store.clone();
    let task = tokio::spawn(async move { library.fill_in(Duration::from_millis(50)).await });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!task.is_finished());
    assert!(store.platform(&app.id).await.is_none());
    objects.put(&name, bytes.into()).await?;
    tokio::time::timeout(Duration::from_secs(5), task).await??;
    assert_eq!(store.platform(&app.id).await, app.platform);
    Ok(())
}

#[tokio::test]
async fn icons_are_served_as_pictures() -> Result<()> {
    use manifest::icon_tests::{ipa, png};
    let root = tempfile::tempdir()?;
    let state = crate::test_state(root.path()).await;
    let router = routes().with_state(state.clone());
    let picture = png(60, [1, 2, 3, 255]);
    let mut ids = Vec::new();
    for files in [vec![("Icon.png", picture.clone())], vec![]] {
        let path = root.path().join("input.ipa");
        fs::write(
            &path,
            ipa(serde_json::json!({"CFBundleIconFiles":["Icon"]}), &files),
        )?;
        ids.push(state.catalog.add(&path).await?.id);
    }
    let get = async |id: &str, status| {
        let path = format!("apps/{id}/icon");
        call(&router, "GET", &path, status, vec![], &[]).await
    };
    let reply = get(&ids[0], 200).await;
    assert_eq!(reply.headers()[CONTENT_TYPE], "image/png");
    assert_eq!(data(reply).await, picture);
    let reply: serde_json::Value = serde_json::from_slice(&data(get(&ids[1], 404).await).await)?;
    assert_eq!(reply["error"]["code"], "no_icon");
    let reply: serde_json::Value =
        serde_json::from_slice(&data(get(&"a".repeat(64), 404).await).await)?;
    assert_eq!(reply["error"]["code"], "not_found");
    let list = call(&router, "GET", "apps", 200, vec![], &[]).await;
    let list: serde_json::Value = serde_json::from_slice(&data(list).await)?;
    assert_eq!(list["apps"][1]["hasIcon"], true);
    assert_eq!(list["apps"][0]["hasIcon"], false);
    assert_eq!(list["apps"][0]["platform"], "ios");
    Ok(())
}

#[test]
fn full_storage_is_said_however_deep_it_lies() {
    use std::io::{Error, ErrorKind};
    let deep = |kind| anyhow::Error::from(Error::from(kind)).context("could not store it");
    assert_eq!(crate::unsaved(deep(ErrorKind::StorageFull)).status(), 507);
    assert_eq!(crate::unsaved(deep(ErrorKind::QuotaExceeded)).status(), 507);
    assert_eq!(crate::unsaved(deep(ErrorKind::NotFound)).status(), 503);
}

/// The answer to an upload of the wrong type that says it is `size` long and sends `sent` of it.
async fn refused(size: u64, sent: usize, more: &str, stop: bool) -> Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let tmp = tempfile::tempdir()?;
    let state = crate::test_state(tmp.path()).await;
    let stopping = state.stop.clone();
    let app = crate::routes(state, "token".into());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut client = tokio::net::TcpStream::connect(listener.local_addr()?).await?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    let head = format!(
        "POST /api/v1/apps HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer token\r\nContent-Type: text/plain\r\nContent-Length: {size}\r\n{more}Connection: close\r\n\r\n"
    );
    client.write_all(head.as_bytes()).await?;
    client.write_all(&vec![0; sent]).await?;
    let mut answer = String::new();
    if stop {
        let wait = std::time::Duration::from_millis(200);
        let early = tokio::time::timeout(wait, client.read_to_string(&mut answer)).await;
        ensure!(early.is_err(), "answered before the rest arrived");
        stopping.send_replace(true);
    }
    let wait = std::time::Duration::from_secs(10);
    tokio::time::timeout(wait, client.read_to_string(&mut answer)).await??;
    Ok(answer)
}

#[tokio::test]
async fn a_refused_upload_is_read_to_the_end_so_the_answer_arrives() -> Result<()> {
    let size = 32 << 20;
    let answer = refused(size, size as usize, "", false).await?;
    assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    Ok(())
}

#[tokio::test]
async fn a_refused_upload_is_not_waited_for_when_that_helps_nobody() -> Result<()> {
    let expect = "Expect: 100-continue\r\n";
    let long = crate::catalog::MAX_IPA + 1;
    for (size, more, stop) in [(9, "", true), (9, expect, false), (long, "", false)] {
        let answer = refused(size, 0, more, stop).await?;
        assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    }
    Ok(())
}

#[test]
fn a_small_file_is_saved_by_giving_up_the_spare_room() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let spare = tmp.path().join(crate::SPARE);
    let file = tmp.path().join("catalog/library/defaults.json");
    // Storage with no room but the spare's
    let save = || match spare.exists() {
        true => Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into()),
        false => Ok(()),
    };
    assert!(crate::saving(&file, save).is_ok());
    crate::keep_spare(tmp.path())?;
    assert_eq!(fs::metadata(&spare)?.len(), crate::SPARE_BYTES as u64);
    assert!(crate::saving(&file, save).is_ok());
    assert!(!spare.exists());
    // Another fault costs nothing.
    crate::keep_spare(tmp.path())?;
    let other = || -> Result<()> { Err(std::io::Error::from(std::io::ErrorKind::NotFound).into()) };
    assert!(crate::saving(&file, other).is_err() && spare.exists());
    Ok(())
}
