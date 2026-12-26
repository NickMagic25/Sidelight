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
    os::unix::fs::PermissionsExt,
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
async fn reopen_previous_disk_format_and_verify_private_job_copies() -> Result<()> {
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
    assert_eq!(store.add(&path, || true).await?, old);
    let dest = tmp.path().join("job.ipa");
    store.copy_to(id, &dest).await?;
    assert_eq!(fs::metadata(&dest)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&dest)?, fs::read(&path)?);
    assert!(store.copy_to(id, &dest).await.is_err());
    let edited = tmp.path().join("changed.ipa");
    fs::write(item.join("app.ipa"), vec![0; app.size_bytes as usize])?;
    assert!(store.copy_to(id, &edited).await.is_err());
    assert!(!edited.exists());
    assert!(store.remove(id, false, || true).await.is_err());
    store.choose(id, true, || true).await?;
    assert!(store.remove(id, true, || true).await.is_err());
    store.remove(id, false, || true).await?;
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
        let err = store.add(&path, || true).await.unwrap_err();
        assert!(matches!(
            err.downcast_ref::<Rejected>(),
            Some(Rejected::Invalid)
        ));
    }
    assert!(store.list().await?.is_empty());
    fs::write(&path, ipa("1"))?;
    let app = store.add(&path, || true).await?;
    let file = store.0.dir.join("apps").join(&app.id).join("app.ipa");
    fs::remove_file(&file)?;
    std::os::unix::fs::symlink(&path, &file)?;
    assert!(store.open_download(&app).await.is_err());
    store.close().await?;
    assert!(Catalog::open_local(tmp.path()).await.is_err());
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
    let app = store.add(&source, || true).await?;
    let id = &app.id;
    store.choose(id, false, || true).await?;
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
    new.copy_to(id, &copy).await?;
    assert_eq!(fs::read(copy)?, fs::read(&source)?);
    let uploaded = key(&format!("apps/{id}/app.ipa"));
    objects
        .put(&uploaded, vec![0; app.size_bytes as usize].into())
        .await?;
    assert!(new.open_download(&app).await.is_err());
    new.choose(id, true, || true).await?;
    new.remove(id, false, || true).await?;
    assert!(objects.head(&record).await.is_err() && objects.head(&uploaded).await.is_err());
    new.close().await?;
    assert!(remote(a.path(), objects).await?.list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn multipart_upload_and_unknown_defaults_recover() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let catalog = remote(folder.path(), objects.clone()).await?;
    let path = folder.path().join("large.ipa");
    fs::write(&path, archive("1", "Payload/Example.app/Asset", 8 << 20)?)?;
    let app = catalog.add(&path, || true).await?;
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
    assert!(catalog.remove(&app.id, false, || true).await.is_err());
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
        .extension(crate::auth::SYSTEM.clone())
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

#[tokio::test]
async fn an_s3_upload_is_not_committed_for_someone_signed_out_meanwhile() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let folder = tempfile::tempdir()?;
    let objects = Arc::new(InMemory::new());
    let catalog = remote(folder.path(), objects.clone()).await?;
    let path = folder.path().join("input.ipa");
    fs::write(&path, ipa("1"))?;
    // Asked before the transfer starts, then again before the commit marker.
    let asked = AtomicBool::new(false);
    let still = move || !asked.swap(true, Ordering::Relaxed);
    let error = catalog.add(&path, still).await.unwrap_err();
    assert!(signed_out(&error), "{error}");
    assert!(catalog.list().await?.is_empty());
    let app = inspect(&path)?;
    for name in ["app.ipa", "app.json"] {
        let object = key(&format!("apps/{}/{name}", app.id));
        assert!(objects.head(&object).await.is_err());
    }
    catalog.add(&path, || true).await?;
    Ok(())
}
