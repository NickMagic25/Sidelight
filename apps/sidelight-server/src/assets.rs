//! Server-only signing assets. The browser can retrieve descriptions, never key material.
use crate::{
    AppState, Shared, helper, invalid, ops, problem, random_id, storage_error, unsaved, valid_id,
    write_json,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path as Param, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Stdio, time::Duration};
use tokio::io::AsyncWriteExt;

pub mod mounted;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Asset {
    id: String,
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    /// The deployment's own, which the page can't delete. Never in the saved list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mounted: bool,
}

fn load(root: &Path) -> anyhow::Result<Vec<Asset>> {
    let path = root.join("assets.json");
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let assets: Vec<Asset> = serde_json::from_slice(&fs::read(path)?)?;
    anyhow::ensure!(assets.iter().all(|a| valid_id(&a.id)), "invalid asset ID");
    Ok(assets)
}

pub fn init(root: &Path) -> anyhow::Result<()> {
    // The child may have been interrupted before removing a submitted password.
    for entry in fs::read_dir(root.join("assets"))? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry.file_name().to_string_lossy().starts_with(".upload-")
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    let listed = load(root)?;
    let mut unlisted = vec![];
    for entry in fs::read_dir(root.join("assets"))? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if valid_id(&id) && !listed.iter().any(|a| a.id == id) {
            unlisted.push(entry.path());
        }
    }
    if root.join("assets.json").exists() {
        // Stored, but the server stopped before listing it: a key nobody could see or remove.
        unlisted.iter().try_for_each(fs::remove_dir_all)?;
    } else if unlisted.is_empty() {
        write_json(&root.join("assets.json"), &listed)?;
    } else {
        eprintln!("The list of signing files is missing. Restore assets.json, or add them again.");
    }
    Ok(())
}

pub fn present(s: &AppState, options: &Value) -> bool {
    let Ok(items) = load(&s.state) else {
        return false;
    };
    let mounted = |id: &Value| id.as_str().is_some_and(|id| s.mounted.has(id));
    let matches = |kind: &str, id: &Value| {
        kind == "certificate" && mounted(id)
            || items.iter().any(|a| {
                a.kind == kind
                    && id.as_str() == Some(a.id.as_str())
                    && s.state.join("assets").join(&a.id).is_dir()
            })
    };
    [
        ("certificate", "certificateId"),
        ("entitlements", "entitlementsId"),
        ("icon", "iconId"),
    ]
    .iter()
    .all(|(kind, key)| options.get(key).is_none_or(|id| matches(kind, id)))
        && options["tweaks"]
            .as_array()
            .is_none_or(|ids| ids.iter().all(|id| matches("tweak", id)))
}

/// Whether its certificate may be a mounted one that isn't open yet, such as after a restart with a bad Secret.
/// Once all that are set up are open, a missing one is gone.
pub fn awaited(s: &AppState, options: &Value) -> bool {
    let uploaded = |id: &str| load(&s.state).is_ok_and(|items| items.iter().any(|a| a.id == id));
    let id = options["certificateId"].as_str();
    s.mounted.waiting() && id.is_some_and(|id| !s.mounted.has(id) && !uploaded(id))
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route(
            "/api/v1/assets",
            get(list).post(add).layer(DefaultBodyLimit::max(258 << 20)),
        )
        .route("/api/v1/assets/{id}", delete(remove))
}
async fn list(State(s): State<Shared>) -> Response {
    let Ok(mut items) = load(&s.state) else {
        return storage_error();
    };
    items.extend(s.mounted.list());
    Json(json!({"assets":items})).into_response()
}

async fn remove(State(s): State<Shared>, Param(id): Param<String>) -> Response {
    if !valid_id(&id) {
        return invalid();
    }
    if s.mounted.has(&id) {
        return problem(
            409,
            "asset_mounted",
            "This certificate comes from the server's own setup. Remove it there.",
        );
    }
    let _lock = s.gate.lock().await;
    let Ok(mut items) = load(&s.state) else {
        return storage_error();
    };
    let Some(index) = items.iter().position(|a| a.id == id) else {
        return problem(404, "asset_missing", "That file is no longer available.");
    };
    if ops::asset_pinned(&s, &id) {
        return problem(
            409,
            "asset_in_use",
            "An installation or active job still uses this file.",
        );
    }
    items.remove(index);
    if fs::remove_dir_all(s.state.join("assets").join(id))
        .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
    {
        return storage_error();
    }
    if let Err(e) = write_json(&s.state.join("assets.json"), &items) {
        return unsaved(e);
    }
    StatusCode::NO_CONTENT.into_response()
}

fn file_spec(filename: &str) -> Option<(&'static str, &'static str, u64)> {
    if filename.is_empty()
        || filename.len() > 255
        || filename.contains(['/', '\\'])
        || filename.chars().any(char::is_control)
    {
        return None;
    }
    let lower = filename.to_ascii_lowercase();
    [
        (".p12", "certificate", "certificate.p12", 1),
        (".png", "icon", "icon.png", 32),
        (".plist", "entitlements", "entitlements.plist", 1),
        (".entitlements", "entitlements", "entitlements.plist", 1),
        (".dylib", "tweak", "tweak.dylib", 256),
        (".deb", "tweak", "tweak.deb", 256),
        (".appex.zip", "tweak", "tweak.appex.zip", 256),
        (".bundle.zip", "tweak", "tweak.bundle.zip", 256),
        (".framework.zip", "tweak", "tweak.framework.zip", 256),
    ]
    .into_iter()
    .find(|(ext, ..)| lower.ends_with(ext))
    .map(|(_, kind, name, mb)| (kind, name, mb << 20))
}
async fn create(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut o = tokio::fs::OpenOptions::new();
    #[cfg(unix)]
    o.mode(0o600);
    o.write(true).create_new(true).open(path).await
}

async fn stage(mut form: Multipart, folder: &Path) -> Result<Asset, Box<Response>> {
    let (mut kind, mut name, mut format, mut count, mut password) =
        (None, String::new(), "", 0, false);
    while let Some(mut field) = form.next_field().await.map_err(|_| invalid())? {
        let (target, max) = match field.name() {
            Some("kind") if kind.is_none() => {
                let mut buf = Vec::new();
                while let Some(bytes) = field.chunk().await.map_err(|_| invalid())? {
                    if buf.len() + bytes.len() > 32 {
                        return Err(invalid().into());
                    }
                    buf.extend_from_slice(&bytes);
                }
                kind = Some(String::from_utf8(buf).map_err(|_| invalid())?);
                continue;
            }
            Some("file") if name.is_empty() => {
                name = field.file_name().ok_or_else(invalid)?.to_owned();
                let (k, target, max) = file_spec(&name).ok_or_else(invalid)?;
                format = k;
                if target == "tweak.dylib" {
                    let mut f = create(&folder.join("name")).await.map_err(unsaved)?;
                    f.write_all(name.as_bytes()).await.map_err(unsaved)?;
                    f.sync_all().await.map_err(unsaved)?;
                }
                (target.to_owned(), max)
            }
            Some("profile") if count < 64 => {
                let path = format!("{count}.mobileprovision");
                count += 1;
                (path, 1 << 20)
            }
            Some("password") if !password => {
                password = true;
                ("password".to_string(), 4096)
            }
            _ => return Err(invalid().into()),
        };
        let mut f = create(&folder.join(target)).await.map_err(unsaved)?;
        let mut total = 0;
        while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
            total += chunk.len() as u64;
            if total > max {
                return Err(problem(413, "too_large", "The signing file is too large.").into());
            }
            f.write_all(&chunk).await.map_err(unsaved)?;
        }
        f.sync_all().await.map_err(unsaved)?;
    }
    if name.is_empty()
        || kind.as_deref() != Some(format)
        || (format == "certificate") != (count > 0)
        || (format != "certificate" && password)
    {
        return Err(invalid().into());
    }
    if format == "certificate" && !password {
        create(&folder.join("password")).await.map_err(unsaved)?;
    }
    inspect(folder, format, &name).await.map_err(|code| {
        Box::new(match code.as_str() {
            "storage_unavailable" => storage_error(),
            code => problem(422, code, "The server could not import this signing file."),
        })
    })
}

/// Has the helper check what is in `folder`, and open a certificate. Otherwise the code that says why not.
async fn inspect(folder: &Path, format: &str, name: &str) -> Result<Asset, String> {
    let storage = || "storage_unavailable".to_owned();
    let out = tokio::time::timeout(
        Duration::from_secs(90),
        helper()
            .arg("asset")
            .arg(folder)
            .stdout(Stdio::piped())
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .filter(|o| o.status.success())
    .ok_or_else(storage)?;
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| storage())?;
    if v["status"] != "ok" || v["kind"] != format {
        let code = v["code"]
            .as_str()
            .filter(|c| {
                matches!(
                    *c,
                    "password_wrong"
                        | "no_signing_key"
                        | "key_mismatch"
                        | "certificate_expired"
                        | "profile_invalid"
                        | "profile_expired"
                        | "profile_other_certificate"
                        | "profile_app_store"
                        | "team_missing"
                        | "tweak_invalid"
                        | "entitlements_invalid"
                        | "icon_invalid"
                        | "no_space"
                        | "internal_error"
                )
            })
            .unwrap_or("asset_invalid");
        return Err(code.to_owned());
    }
    if format == "certificate"
        && (folder.join("password").exists()
            || folder.join("certificate.p12").exists()
            || !folder.join("certificates").is_dir())
    {
        return Err(storage());
    }
    Ok(Asset {
        id: random_id(),
        kind: format.to_owned(),
        name: v["name"].as_str().unwrap_or(name).to_owned(),
        team_id: v["teamId"].as_str().map(str::to_owned),
        expires_at: v["expiresAt"].as_str().map(str::to_owned),
        mounted: false,
    })
}

/// A private folder for one upload, removed unless it is kept under another name.
fn private_upload(within: &Path) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(".upload-")
        .tempdir_in(within)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

async fn add(State(s): State<Shared>, form: Multipart) -> Response {
    let folder = s.state.join("assets");
    let dir = match private_upload(&folder) {
        Ok(dir) => dir,
        Err(e) => return unsaved(e),
    };
    let asset = match stage(form, dir.path()).await {
        Ok(asset) => asset,
        Err(r) => return *r,
    };
    let _lock = s.gate.lock().await;
    let Ok(mut assets) = load(&s.state) else {
        return storage_error();
    };
    let dest = folder.join(&asset.id);
    if let Err(e) = fs::rename(dir.path(), &dest) {
        return unsaved(e);
    }
    let response = (StatusCode::CREATED, Json(&asset)).into_response();
    assets.push(asset);
    if let Err(e) = write_json(&s.state.join("assets.json"), &assets) {
        let _ = fs::remove_dir_all(dest);
        return unsaved(e);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_mounted_certificate_is_waited_for() {
        let root = tempfile::tempdir().unwrap();
        let s = crate::test_state(root.path()).await;
        let options = json!({"certificateId": "a".repeat(64)});
        assert!(!present(&s, &options) && !awaited(&s, &options));
        let mut s = std::sync::Arc::into_inner(s).unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        s.mounted = mounted::Mounted::prepare(Some(source.clone()), None, root.path()).unwrap();
        assert!(!awaited(&s, &options), "none is set up");
        fs::create_dir(source.join("work")).unwrap();
        assert!(!present(&s, &options) && awaited(&s, &options));
        assert!(!awaited(&s, &json!({"iconId": "a".repeat(64)})));
        let list = json!([{"id": "a".repeat(64), "name": "Demo", "kind": "certificate"}]);
        write_json(&s.state.join("assets.json"), &list).unwrap();
        assert!(
            !awaited(&s, &options),
            "an uploaded one that is gone stays gone"
        );
    }

    #[test]
    fn a_stored_file_nobody_can_see_goes_at_the_next_start() {
        let root = tempfile::tempdir().unwrap();
        let folder = |id: &str| root.path().join("assets").join(id);
        let (listed, stranded) = ("a".repeat(64), "b".repeat(64));
        fs::create_dir_all(folder(".upload-1")).unwrap();
        init(root.path()).unwrap();
        assert!(!folder(".upload-1").exists());

        fs::create_dir(folder(&listed)).unwrap();
        fs::create_dir(folder(&stranded)).unwrap();
        let list = json!([{"id":listed,"name":"Demo","kind":"icon"}]);
        write_json(&root.path().join("assets.json"), &list).unwrap();
        init(root.path()).unwrap();
        assert!(folder(&listed).exists() && !folder(&stranded).exists());

        // Without its list, nothing says what is wanted.
        fs::remove_file(root.path().join("assets.json")).unwrap();
        init(root.path()).unwrap();
        assert!(folder(&listed).exists());
    }
}
