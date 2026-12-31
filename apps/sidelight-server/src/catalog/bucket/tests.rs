//! Several servers on one library, and the S3 client itself against a small
//! endpoint. Nothing leaves this process.
use super::super::{Catalog, Full, Limits, Usage, disk};
use super::*;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use object_store::memory::InMemory;
use object_store::throttle::{ThrottleConfig, ThrottledStore};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tempfile::TempDir;

const BUNDLE: &str = "org.example.a";

struct Server {
    root: TempDir,
    catalog: Catalog,
}
impl Server {
    async fn new(objects: &Arc<impl ObjectStore>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let catalog = open(root.path(), objects.clone()).await.unwrap();
        Self { root, catalog }
    }
    fn bucket(&self) -> &Bucket {
        self.catalog.0.bucket.as_ref().unwrap()
    }
    async fn add(&self, bundle: &str, version: &str) -> App {
        let path = ipa(self.root.path(), bundle, version, 0);
        self.catalog.add(&path).await.unwrap()
    }
    async fn look(&self) {
        let _guard = self.catalog.0.changes.lock().await;
        self.catalog.fresh().await.unwrap();
    }
    async fn ids(&self) -> Vec<String> {
        let apps = self.catalog.list().await.unwrap();
        apps.into_iter().map(|app| app.id).collect()
    }
    /// What the signing helper is given.
    async fn job_file(&self, id: &str) -> Result<PathBuf> {
        let dest = self.root.path().join(crate::random_id());
        self.catalog.file(id, &dest).await
    }
}

async fn open(root: &Path, store: Arc<dyn ObjectStore>) -> Result<Catalog> {
    let dirs = disk::prepare(root, true, None)?;
    let bucket = Bucket::new(&dirs.0, store, "team/library".into())?;
    Catalog::load(dirs, Some(bucket)).await
}

fn ipa(dir: &Path, bundle: &str, version: &str, padding: usize) -> PathBuf {
    let path = dir.join(format!("{bundle}-{version}.ipa"));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    // A fixed time, so that the same app is always the same file.
    let plain = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .compression_method(zip::CompressionMethod::Stored);
    zip.start_file("Payload/Demo.app/Info.plist", plain)
        .unwrap();
    let info = serde_json::json!({
        "CFBundleDisplayName":"Demo","CFBundleIdentifier":bundle,
        "CFBundleShortVersionString":version,"CFBundleVersion":"1","DTPlatformName":"iphoneos"
    });
    plist::to_writer_xml(&mut zip, &info).unwrap();
    zip.start_file("Payload/Demo.app/Asset", plain).unwrap();
    zip.write_all(&vec![7; padding]).unwrap();
    zip.finish().unwrap();
    path
}

fn at(path: &str) -> Key {
    Key::from(format!("team/library/{path}"))
}
async fn there(objects: &impl ObjectStore, path: &str) -> bool {
    objects.head(&at(path)).await.is_ok()
}
async fn stored(objects: &impl ObjectStore, id: &str) -> bool {
    there(objects, &format!("apps/{id}/app.json")).await
        && there(objects, &format!("apps/{id}/app.ipa")).await
}
fn why(error: anyhow::Error) -> String {
    error.to_string()
}

#[tokio::test]
async fn servers_see_each_others_changes() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let app = a.add(BUNDLE, "1").await;
    a.catalog.choose(&app.id, false).await.unwrap();
    assert!(b.ids().await.is_empty());
    b.look().await;
    assert!(b.catalog.get(&app.id).await.unwrap().is_default);
    let copy = b.job_file(&app.id).await.unwrap();
    let original = a.root.path().join(format!("{BUNDLE}-1.ipa"));
    assert_eq!(
        std::fs::read(copy).unwrap(),
        std::fs::read(original).unwrap()
    );
    b.catalog.choose(&app.id, true).await.unwrap();
    a.look().await;
    assert!(!a.catalog.get(&app.id).await.unwrap().is_default);
}

#[tokio::test]
async fn both_can_add_the_same_app() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let one = a.add(BUNDLE, "1").await;
    assert_eq!(b.add(BUNDLE, "1").await.id, one.id);
    let (x, y) = tokio::join!(a.add(BUNDLE, "2"), b.add(BUNDLE, "2"));
    assert_eq!(x.id, y.id);
    for server in [&a, &b] {
        server.look().await;
        assert_eq!(server.ids().await.len(), 2);
    }
    // An upload by a person says so, though this server hadn't seen it yet.
    let three = a.add(BUNDLE, "3").await;
    let stage = b.catalog.stage().unwrap();
    let path = ipa(b.root.path(), BUNDLE, "3", 0);
    std::fs::copy(path, stage.path().join("app.ipa")).unwrap();
    let permit = b.catalog.0.uploads.clone().acquire_owned().await.unwrap();
    let error = b.catalog.publish(stage, false, permit).await.unwrap_err();
    assert_eq!(why(error), "catalog: Duplicate");
    assert!(b.catalog.get(&three.id).await.is_ok());
}

#[tokio::test]
async fn choices_for_different_apps_never_undo_each_other() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let one = a.add("org.example.one", "1").await;
    let two = a.add("org.example.two", "1").await;
    b.look().await;
    let (x, y) = tokio::join!(
        a.catalog.choose(&one.id, false),
        b.catalog.choose(&two.id, false)
    );
    x.and(y).unwrap();
    for server in [&a, &b] {
        server.look().await;
        for app in [&one, &two] {
            assert!(server.catalog.get(&app.id).await.unwrap().is_default);
        }
    }
}

#[tokio::test]
async fn a_default_chosen_elsewhere_is_never_deleted() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let app = a.add(BUNDLE, "1").await;
    b.look().await;
    b.catalog.choose(&app.id, false).await.unwrap();
    assert!(!a.catalog.get(&app.id).await.unwrap().is_default);
    let error = a.catalog.remove(&app.id, false).await.unwrap_err();
    assert_eq!(why(error), "catalog: InUse");
    assert!(stored(&*objects, &app.id).await);
}

#[tokio::test]
async fn an_app_another_servers_device_needs_is_kept() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let app = a.add(BUNDLE, "1").await;
    b.look().await;
    b.job_file(&app.id).await.unwrap();
    let error = a.catalog.remove(&app.id, false).await.unwrap_err();
    assert_eq!(why(error), "catalog: Pinned");
    assert!(stored(&*objects, &app.id).await);
    // The refusal leaves nothing behind that would hold up the next job.
    assert!(a.bucket().list("removing").await.unwrap().is_empty());
    // Its own use stops only the server that has it from deleting the app.
    b.catalog.remove(&app.id, false).await.unwrap();
    assert!(!stored(&*objects, &app.id).await);
    assert!(a.bucket().list("uses").await.unwrap().is_empty());
    assert_eq!(
        why(a.job_file(&app.id).await.unwrap_err()),
        "catalog: Missing"
    );
    assert!(a.bucket().list("uses").await.unwrap().is_empty());
}

#[tokio::test]
async fn making_room_passes_over_what_another_server_needs() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let state = crate::test_state(&a.root.path().join("own")).await;
    let cap = |releases| {
        let bytes = u64::MAX;
        let one = Usage { releases, bytes };
        Limits {
            app: one,
            total: one,
        }
    };
    let add = async |version: &str, releases| {
        let path = ipa(a.root.path(), BUNDLE, version, 0);
        a.catalog.add_automatic(&path, cap(releases), &state).await
    };
    let one = add("1", 2).await.unwrap();
    let two = add("2", 2).await.unwrap();
    b.look().await;
    b.job_file(&one.id).await.unwrap();
    let three = add("3", 2).await.unwrap();
    let mut left = a.ids().await;
    left.sort();
    let mut expected = vec![one.id.clone(), three.id.clone()];
    expected.sort();
    assert_eq!(left, expected);
    assert!(!stored(&*objects, &two.id).await);
    b.look().await;
    b.job_file(&three.id).await.unwrap();
    let error = add("4", 2).await.unwrap_err();
    assert_eq!(error.downcast_ref::<Full>(), Some(&Full::App));
}

#[tokio::test]
async fn uses_follow_the_servers_own_jobs() {
    let objects = Arc::new(InMemory::new());
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let state = crate::test_state(&b.root.path().join("own")).await;
    let app = a.add(BUNDLE, "1").await;
    let ledger = |status: &str| {
        let job = serde_json::json!({"id":"0".repeat(64),"action":"install","deviceId":"tv",
            "appId":app.id,"bundleId":BUNDLE,"status":status,"createdAt":Utc::now(),
            "automatic":false,"autoRefresh":false});
        let all = serde_json::json!({"operations":[job],"installations":[]});
        crate::write_json(&state.data.join("operations.json"), &all).unwrap();
    };
    ledger("queued");
    b.catalog.catch_up(&state).await.unwrap();
    assert!(a.catalog.remove(&app.id, false).await.is_err());
    // It lasts while the job does, and through a restart.
    b.catalog.catch_up(&state).await.unwrap();
    assert!(a.catalog.remove(&app.id, false).await.is_err());
    b.catalog.close().await.unwrap();
    let again = open(b.root.path(), objects.clone()).await.unwrap();
    ledger("failed");
    again.catch_up(&state).await.unwrap();
    a.catalog.remove(&app.id, false).await.unwrap();
}

#[tokio::test]
async fn a_deletion_and_a_new_use_never_both_win() {
    let slow = ThrottleConfig {
        wait_put_per_call: Duration::from_millis(3),
        wait_get_per_call: Duration::from_millis(2),
        wait_list_per_call: Duration::from_millis(3),
        wait_delete_per_call: Duration::from_millis(3),
        ..Default::default()
    };
    let objects = Arc::new(ThrottledStore::new(InMemory::new(), slow));
    let (a, b) = (Server::new(&objects).await, Server::new(&objects).await);
    let (mut kept, mut gone) = (0, 0);
    for round in 0..30u64 {
        let app = a.add(BUNDLE, &format!("{}", round + 1)).await;
        b.look().await;
        let choose = round % 2 == 0;
        let (removed, needed) = tokio::join!(a.catalog.remove(&app.id, false), async {
            tokio::time::sleep(Duration::from_millis(round)).await;
            if choose {
                b.catalog.choose(&app.id, false).await
            } else {
                b.job_file(&app.id).await.map(drop)
            }
        });
        let there = stored(&*objects, &app.id).await;
        assert!(!(removed.is_ok() && needed.is_ok()), "round {round}");
        assert_eq!(there, removed.is_err(), "round {round}");
        assert!(needed.is_err() || there, "round {round}");
        if there { kept += 1 } else { gone += 1 }
    }
    // Both orders have to have happened for this to mean anything.
    assert!(kept > 0 && gone > 0, "{kept} kept, {gone} gone");
}

#[tokio::test]
async fn a_server_that_starts_leaves_the_others_work_alone() {
    let objects = Arc::new(InMemory::new());
    let a = Server::new(&objects).await;
    let id = "b".repeat(64);
    // Another server has sent the archive, and its record comes next.
    let archive = format!("apps/{id}/app.ipa");
    let other = format!("removing/{id}/{}", "c".repeat(64));
    let own = format!("removing/{id}/{}", a.bucket().server);
    for name in [&archive, &other, &own] {
        objects.put(&at(name), Vec::new().into()).await.unwrap();
    }
    let again = open(a.root.path(), objects.clone()).await.unwrap();
    assert!(again.list().await.unwrap().is_empty());
    assert!(there(&*objects, &archive).await && there(&*objects, &other).await);
    assert!(!there(&*objects, &own).await);
    let bucket = again.0.bucket.as_ref().unwrap();
    bucket.sweep(ORPHAN_AFTER).await.unwrap();
    assert!(there(&*objects, &archive).await && there(&*objects, &other).await);
}

#[tokio::test]
async fn sweeping_takes_only_archives_without_a_record() {
    let objects = Arc::new(InMemory::new());
    let a = Server::new(&objects).await;
    let app = a.add(BUNDLE, "1").await;
    a.job_file(&app.id).await.unwrap();
    let orphan = format!("apps/{}/app.ipa", "b".repeat(64));
    objects.put(&at(&orphan), Vec::new().into()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let now = chrono::Duration::zero();
    a.bucket().sweep(now).await.unwrap();
    assert!(!there(&*objects, &orphan).await);
    assert!(stored(&*objects, &app.id).await);
    assert_eq!(a.bucket().list("uses").await.unwrap().len(), 1);
    assert!(a.bucket().list("removing").await.unwrap().is_empty());
}

#[tokio::test]
async fn an_unfinished_deletion_elsewhere_holds_up_one_app_only() {
    let objects = Arc::new(InMemory::new());
    let a = Server::new(&objects).await;
    let (one, two) = (a.add(BUNDLE, "1").await, a.add(BUNDLE, "2").await);
    let marker = at(&format!("removing/{}/{}", one.id, "c".repeat(64)));
    objects.put(&marker, Vec::new().into()).await.unwrap();
    assert_eq!(
        why(a.job_file(&one.id).await.unwrap_err()),
        "catalog: Unavailable"
    );
    a.job_file(&two.id).await.unwrap();
    // The one waiting goes on as soon as the deletion is called off.
    let (waited, ()) = tokio::join!(a.job_file(&one.id), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        objects.delete(&marker).await.unwrap();
    });
    waited.unwrap();
}

#[tokio::test]
async fn a_lost_data_folder_keeps_the_library_and_only_that() {
    let objects = Arc::new(InMemory::new());
    let a = Server::new(&objects).await;
    let app = a.add(BUNDLE, "1").await;
    a.catalog.choose(&app.id, false).await.unwrap();
    let id = a.bucket().server.clone();
    let again = open(a.root.path(), objects.clone()).await.unwrap();
    assert_eq!(again.0.bucket.as_ref().unwrap().server, id);
    // Stopped without closing, and its folder is gone. Nothing has to be cleared by hand.
    let new = Server::new(&objects).await;
    assert_ne!(new.bucket().server, id);
    assert!(new.catalog.get(&app.id).await.unwrap().is_default);
}

#[tokio::test]
async fn one_damaged_record_is_left_out_and_a_damaged_default_stops_changes() {
    let objects = Arc::new(InMemory::new());
    let a = Server::new(&objects).await;
    let (one, two) = (a.add(BUNDLE, "1").await, a.add(BUNDLE, "2").await);
    let record = at(&format!("apps/{}/app.json", one.id));
    objects.put(&record, b"{".to_vec().into()).await.unwrap();
    a.look().await;
    assert_eq!(a.ids().await, std::slice::from_ref(&two.id));
    assert_eq!(a.add(BUNDLE, "1").await.id, one.id);
    assert_eq!(a.ids().await.len(), 2);

    let default = at(&default_name(BUNDLE));
    objects.put(&default, b"{".to_vec().into()).await.unwrap();
    let error = a.catalog.remove(&two.id, false).await.unwrap_err();
    assert_eq!(why(error), "catalog: Unavailable");
    assert!(stored(&*objects, &two.id).await);
    objects.delete(&default).await.unwrap();
    a.catalog.remove(&two.id, false).await.unwrap();
}

#[test]
fn incoming_files_use_the_scratch_disk_only_with_a_bucket() {
    let (root, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dir, incoming) = disk::prepare(root.path(), true, Some(scratch.path())).unwrap();
    assert!(dir.starts_with(root.path()));
    assert_eq!(incoming, scratch.path().join("incoming"));
    std::fs::write(incoming.join("left"), b"").unwrap();
    disk::prepare(root.path(), true, Some(scratch.path())).unwrap();
    assert!(!incoming.join("left").exists());
    // A folder library renames them into place, so they stay on its disk.
    let (dir, incoming) = disk::prepare(root.path(), false, Some(scratch.path())).unwrap();
    assert_eq!(incoming, dir.join("incoming"));
}

/// Just enough of S3 for the client. Like some real endpoints, it takes a
/// conditional write and ignores the condition.
#[derive(Default)]
struct Fake {
    objects: Mutex<BTreeMap<String, (Bytes, DateTime<Utc>)>>,
    parts: Mutex<Vec<Bytes>>,
    down: AtomicBool,
    conditions: AtomicUsize,
}

async fn fake(State(s): State<Arc<Fake>>, req: Request) -> Response {
    if s.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let auth = req.headers()["authorization"].to_str().unwrap();
    assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=key-id/"));
    assert!(auth.contains("/garage/s3/aws4_request"));
    for name in ["if-match", "if-none-match"] {
        if req.headers().contains_key(name) {
            s.conditions.fetch_add(1, Ordering::SeqCst);
        }
    }
    let query: BTreeMap<String, String> = req
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    let path = req.uri().path().strip_prefix("/apps-bucket").unwrap();
    let key = path.trim_start_matches('/').to_owned();
    let method = req.method().clone();
    let body = axum::body::to_bytes(req.into_body(), 64 << 20)
        .await
        .unwrap();
    let mut objects = s.objects.lock().unwrap();
    let tag = |bytes: &Bytes| format!("\"{}\"", bytes.len());
    match method {
        Method::GET if key.is_empty() => {
            let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
            for (name, (bytes, at)) in objects.iter() {
                if name.starts_with(&query["prefix"]) {
                    xml += &format!(
                        "<Contents><Key>{name}</Key><Size>{}</Size><LastModified>{}</LastModified><ETag>{}</ETag></Contents>",
                        bytes.len(), at.to_rfc3339(), tag(bytes));
                }
            }
            (xml + "</ListBucketResult>").into_response()
        }
        Method::POST if query.contains_key("uploads") => {
            "<InitiateMultipartUploadResult><UploadId>one</UploadId></InitiateMultipartUploadResult>"
                .into_response()
        }
        Method::POST => {
            let whole: Vec<u8> = s.parts.lock().unwrap().drain(..).flatten().collect();
            objects.insert(key, (whole.into(), Utc::now()));
            "<CompleteMultipartUploadResult><ETag>x</ETag></CompleteMultipartUploadResult>"
                .into_response()
        }
        Method::PUT => {
            if query.contains_key("partNumber") {
                s.parts.lock().unwrap().push(body);
            } else {
                objects.insert(key, (body, Utc::now()));
            }
            ([("etag", "\"x\"")], "").into_response()
        }
        Method::DELETE => {
            objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => match objects.get(&key) {
            Some((bytes, at)) => {
                let at = at.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
                let head = [("etag", tag(bytes)), ("last-modified", at)];
                (head, Body::from(bytes.clone())).into_response()
            }
            None => StatusCode::NOT_FOUND.into_response(),
        },
    }
}

/// Settings as the environment gives them, with the credentials in files.
fn settings(dir: &Path, endpoint: &str) -> BTreeMap<&'static str, String> {
    let file = |name: &str, value: &str| {
        let path = dir.join(name);
        std::fs::write(&path, value).unwrap();
        path.to_str().unwrap().to_owned()
    };
    BTreeMap::from([
        ("ENDPOINT", endpoint.into()),
        ("REGION", "garage".into()),
        ("BUCKET", "apps-bucket".into()),
        ("PREFIX", "team/library".into()),
        ("ACCESS_KEY_FILE", file("id", "key-id\n")),
        ("SECRET_KEY_FILE", file("secret", "made-up\n")),
    ])
}
fn configure(dir: &Path, values: &BTreeMap<&'static str, String>) -> Result<Bucket> {
    Bucket::open(dir, |name| values.get(name).cloned().unwrap_or_default())
}

#[test]
fn only_a_safe_endpoint_and_complete_settings_are_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let good = settings(dir.path(), "https://s3.example.org");
    configure(dir.path(), &good).unwrap();
    std::fs::write(dir.path().join("empty"), "\n").unwrap();
    std::fs::write(dir.path().join("two"), "a\nb\n").unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    for (name, bad) in [
        ("ENDPOINT", String::new()),
        ("ENDPOINT", "http://s3.example.org".into()),
        ("ENDPOINT", "https://s3.example.org/apps".into()),
        ("ENDPOINT", "https://me:pass@s3.example.org".into()),
        ("ENDPOINT", "https://s3.example.org?x=1".into()),
        ("BUCKET", "No_Capitals".into()),
        ("REGION", String::new()),
        ("PREFIX", "../other".into()),
        ("PREFIX", "a//b".into()),
        ("ACCESS_KEY_FILE", path("missing")),
        ("SECRET_KEY_FILE", path("empty")),
        ("SECRET_KEY_FILE", path("two")),
    ] {
        let mut values = good.clone();
        values.insert(name, bad.clone());
        let error = configure(dir.path(), &values).err();
        let error = error.unwrap_or_else(|| panic!("{name}={bad}")).to_string();
        assert!(!error.contains("pass"), "{error}");
    }
    let mut values = settings(dir.path(), "http://garage:3900");
    values.insert("ALLOW_HTTP", "true".into());
    configure(dir.path(), &values).unwrap();
}

#[tokio::test]
async fn the_real_client_shares_a_library_and_outlasts_an_outage() {
    let s3 = Arc::new(Fake::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(fake).with_state(s3.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let start = async || {
        let root = tempfile::tempdir().unwrap();
        let mut values = settings(root.path(), &endpoint);
        values.insert("ALLOW_HTTP", "true".into());
        let dirs = disk::prepare(root.path(), true, None).unwrap();
        let bucket = configure(&dirs.0, &values).unwrap();
        let catalog = Catalog::load(dirs, Some(bucket)).await.unwrap();
        Server { root, catalog }
    };
    let (a, b) = (start().await, start().await);
    // Large enough to go up in several parts.
    let path = ipa(a.root.path(), BUNDLE, "1", 20 << 20);
    let big = a.catalog.add(&path).await.unwrap();
    let small = a.add(BUNDLE, "2").await;
    b.look().await;
    assert_eq!(b.ids().await.len(), 2);
    let copy = b.job_file(&big.id).await.unwrap();
    assert!(std::fs::read(copy).unwrap() == std::fs::read(&path).unwrap());
    let error = a.catalog.remove(&big.id, false).await.unwrap_err();
    assert_eq!(why(error), "catalog: Pinned");
    b.catalog.choose(&small.id, false).await.unwrap();
    let names: Vec<_> = s3.objects.lock().unwrap().keys().cloned().collect();
    assert!(names.iter().all(|name| name.starts_with("team/library/")));

    // Out of reach: the library can still be looked at, and nothing changes.
    s3.down.store(true, Ordering::SeqCst);
    assert!(b.catalog.remove(&big.id, false).await.is_err());
    assert!(b.catalog.choose(&big.id, false).await.is_err());
    assert!(b.job_file(&small.id).await.is_err());
    assert_eq!(b.ids().await.len(), 2);
    s3.down.store(false, Ordering::SeqCst);
    b.look().await;
    assert!(b.catalog.get(&small.id).await.unwrap().is_default);
    b.catalog.remove(&big.id, false).await.unwrap();
    a.look().await;
    assert_eq!(a.ids().await, [small.id]);
    assert_eq!(s3.conditions.load(Ordering::SeqCst), 0);
}
