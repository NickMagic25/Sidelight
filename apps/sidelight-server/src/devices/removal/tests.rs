use super::*;
use crate::{
    auth::SYSTEM,
    devices::{self, resolve},
    random_id, routes, test_state,
};
use axum::body::Body;
use axum::http::Request;
use serde_json::json;
use tower::ServiceExt;

async fn delete(s: &Shared, id: &str) -> StatusCode {
    let request = Request::delete(format!("/api/v1/devices/{id}"))
        .header("authorization", "Bearer fixture")
        .body(Body::empty())
        .unwrap();
    routes(s.clone(), "fixture".to_owned())
        .oneshot(request)
        .await
        .unwrap()
        .status()
}

async fn list(s: &Shared) -> Vec<serde_json::Value> {
    let res = routes(s.clone(), "fixture".to_owned())
        .oneshot(
            Request::get("/api/v1/devices")
                .header("authorization", "Bearer fixture")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let bytes = axum::body::to_bytes(res.into_body(), 8192).await.unwrap();
    let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    result["devices"].as_array().unwrap().clone()
}

#[tokio::test]
async fn deleting_original_never_promotes_or_retargets_another_device() {
    for first in ["default", "0123456789abcdef0123456789abcdef"] {
        let root = tempfile::tempdir().unwrap();
        let s = test_state(root.path()).await;
        let tv = random_id();
        let list = s.state.join("devices.json");
        write_json(
            &list,
            &json!([
                {"id":first,"name":"Old phone","platform":"ios"},
                {"id":tv,"name":"Den","platform":"tvos"}
            ]),
        )
        .unwrap();
        let original = resolve(&s, &SYSTEM, first).unwrap();
        let second = resolve(&s, &SYSTEM, &tv).unwrap();
        private_dir(&second.dir).unwrap();
        fs::write(original.dir.join("ipad.plist"), b"old").unwrap();
        fs::write(second.dir.join("ipad.plist"), b"other").unwrap();
        write_json(&original.address_path, &"100.64.0.1").unwrap();
        write_json(&second.address_path, &"100.64.0.2").unwrap();
        assert_eq!(delete(&s, first).await, 204);
        assert!(!original.address_path.exists());
        assert!(!original.dir.join("ipad.plist").exists());
        assert!(original.dir.join(".removed").exists());
        devices::init(&s.state).unwrap();
        let remaining = resolve(&s, &SYSTEM, &tv).unwrap();
        assert_eq!(remaining.dir, second.dir);
        assert_eq!(remaining.address, "100.64.0.2");
        assert!(!remaining.address_pinned);
        assert_eq!(
            fs::read(remaining.dir.join("ipad.plist")).unwrap(),
            b"other"
        );
        assert_eq!(delete(&s, first).await, 404);
        assert_eq!(delete(&s, &tv).await, 204);
        assert!(!remaining.dir.exists());
        devices::init(&s.state).unwrap();
        assert!(devices::available(&s));
        assert!(registry(&s.state).unwrap().is_empty());
        assert!(resolve(&s, &SYSTEM, "").is_err());
    }
}

#[tokio::test]
async fn refuses_active_worker_or_terminal_without_marking_the_slot() {
    let root = tempfile::tempdir().unwrap();
    let s = test_state(root.path()).await;
    let slot = registry(&s.state).unwrap().remove(0);
    let held = s.worker.try_acquire().unwrap();
    assert_eq!(delete(&s, &slot.id).await, 409);
    drop(held);
    let file = lock(&s, &slot).unwrap();
    assert_eq!(delete(&s, &slot.id).await, 409);
    assert!(resolve(&s, &SYSTEM, &slot.id).is_ok());
    drop(file);
    assert_eq!(delete(&s, &slot.id).await, 204);
}

#[tokio::test]
async fn removal_resumes_after_storage_failure_or_a_missing_directory() {
    let root = tempfile::tempdir().unwrap();
    let s = test_state(root.path()).await;
    let tv = random_id();
    let path = s.state.join("devices.json");
    write_json(
        &path,
        &json!([
            {"id":"default","name":"Phone","platform":"ios"},
            {"id":tv,"name":"TV","platform":"tvos"}
        ]),
    )
    .unwrap();
    let dir = resolve(&s, &SYSTEM, &tv).unwrap().dir;
    private_dir(&dir).unwrap();
    fs::write(dir.join("ipad.plist"), b"paired").unwrap();
    let source = s.data.join("sources.json");
    fs::write(&source, b"invalid").unwrap();
    assert_eq!(delete(&s, &tv).await, 503);
    // A pre-existing problem is caught before the durable intent is written.
    assert!(resolve(&s, &SYSTEM, &tv).is_ok());
    assert_eq!(fs::read(dir.join("ipad.plist")).unwrap(), b"paired");
    assert_eq!(list(&s).await.len(), 2);
    assert!(devices::available(&s));
    recover(&s).unwrap();

    // A later failure cannot remove the button needed to retry, nor permit
    // new work on the partially deleted device.
    let mut all = registry(&s.state).unwrap();
    all[1].removing = true;
    write_json(&path, &all).unwrap();
    assert!(recover(&s).is_err());
    assert!(resolve(&s, &SYSTEM, &tv).is_err());
    assert!(resolve(&s, &SYSTEM, "default").is_ok());
    assert!(devices::available(&s));
    let shown = list(&s).await;
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1]["id"], tv);
    assert_eq!(shown[1]["ready"], false);
    assert!(
        shown[1]["reason"]
            .as_str()
            .unwrap()
            .contains("Remove device")
    );
    assert_eq!(delete(&s, "default").await, 503);
    fs::write(source, b"[]").unwrap();
    // Simulate a crash after deleting files but before committing the list.
    fs::remove_dir_all(&dir).unwrap();
    devices::init(&s.state).unwrap();
    recover(&s).unwrap();
    recover(&s).unwrap();
    assert!(devices::available(&s));
    assert!(!dir.exists());
    assert_eq!(resolve(&s, &SYSTEM, "").unwrap().id, "default");
}

#[tokio::test]
async fn a_retry_can_finish_cleanup_after_a_late_storage_error() {
    let root = tempfile::tempdir().unwrap();
    let s = test_state(root.path()).await;
    let address = s.state.join("device-address.json");
    fs::create_dir(&address).unwrap();
    assert_eq!(delete(&s, "default").await, 503);
    assert!(recover(&s).is_err());
    assert!(devices::available(&s));
    assert_eq!(list(&s).await.len(), 1);
    assert!(resolve(&s, &SYSTEM, "default").is_err());
    fs::remove_dir(&address).unwrap();
    assert_eq!(delete(&s, "default").await, 204);
    assert!(list(&s).await.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_cannot_redirect_private_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let s = test_state(root.path()).await;
    let tv = random_id();
    write_json(
        &s.state.join("devices.json"),
        &json!([
            {"id":tv,"name":"TV","platform":"tvos"}
        ]),
    )
    .unwrap();
    let other = s.state.join("assets");
    fs::write(other.join("keep"), b"safe").unwrap();
    std::os::unix::fs::symlink(&other, resolve(&s, &SYSTEM, &tv).unwrap().dir).unwrap();
    assert_eq!(delete(&s, &tv).await, 503);
    assert!(resolve(&s, &SYSTEM, &tv).is_ok());
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"safe");
}
