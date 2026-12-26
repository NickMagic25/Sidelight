//! Server-only signing assets. The browser can retrieve descriptions, never key material.
use crate::{
    AppState, Shared,
    auth::{Caller, signed_out},
    helper, invalid, ops, problem, random_id, storage_error, valid_id, write_json,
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Asset {
    id: String,
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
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
    load(root)?;
    Ok(())
}

pub fn present(s: &AppState, options: &Value) -> bool {
    let Ok(items) = load(&s.state) else {
        return false;
    };
    let matches = |kind: &str, id: &Value| {
        items.iter().any(|a| {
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

pub fn routes() -> Router<Shared> {
    Router::new()
        .route(
            "/api/v1/assets",
            get(list).post(add).layer(DefaultBodyLimit::max(258 << 20)),
        )
        .route("/api/v1/assets/{id}", delete(remove))
}
async fn list(State(s): State<Shared>) -> Response {
    let Ok(items) = load(&s.state) else {
        return storage_error();
    };
    Json(json!({"assets":items})).into_response()
}

async fn remove(State(s): State<Shared>, who: Caller, Param(id): Param<String>) -> Response {
    if !valid_id(&id) {
        return invalid();
    }
    let _lock = s.gate.lock().await;
    if !who.current(&s) {
        return signed_out();
    }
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
        || write_json(&s.state.join("assets.json"), &items).is_err()
    {
        return storage_error();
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
                    let mut f = create(&folder.join("name"))
                        .await
                        .map_err(|_| storage_error())?;
                    f.write_all(name.as_bytes())
                        .await
                        .map_err(|_| storage_error())?;
                    f.sync_all().await.map_err(|_| storage_error())?;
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
        let mut f = create(&folder.join(target))
            .await
            .map_err(|_| storage_error())?;
        let mut total = 0;
        while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
            total += chunk.len() as u64;
            if total > max {
                return Err(problem(413, "too_large", "The signing file is too large.").into());
            }
            f.write_all(&chunk).await.map_err(|_| storage_error())?;
        }
        f.sync_all().await.map_err(|_| storage_error())?;
    }
    if name.is_empty()
        || kind.as_deref() != Some(format)
        || (format == "certificate") != (count > 0)
        || (format != "certificate" && password)
    {
        return Err(invalid().into());
    }
    if format == "certificate" && !password {
        create(&folder.join("password"))
            .await
            .map_err(|_| storage_error())?;
    }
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
    .ok_or_else(storage_error)?;
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| storage_error())?;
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
        return Err(problem(422, code, "The server could not import this signing file.").into());
    }
    if format == "certificate"
        && (folder.join("password").exists()
            || folder.join("certificate.p12").exists()
            || !folder.join("certificates").is_dir())
    {
        return Err(storage_error().into());
    }
    Ok(Asset {
        id: random_id(),
        kind: format.to_owned(),
        name: v["name"].as_str().unwrap_or(&name).to_owned(),
        team_id: v["teamId"].as_str().map(str::to_owned),
        expires_at: v["expiresAt"].as_str().map(str::to_owned),
    })
}
async fn add(State(s): State<Shared>, who: Caller, form: Multipart) -> Response {
    let folder = s.state.join("assets");
    let Ok(dir) = tempfile::Builder::new()
        .prefix(".upload-")
        .tempdir_in(&folder)
    else {
        return storage_error();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).is_err() {
            return storage_error();
        }
    }
    let asset = match stage(form, dir.path()).await {
        Ok(asset) => asset,
        Err(r) => return *r,
    };
    keep(&s, &who, dir, asset).await
}
/// Dropping the staged folder deletes it, so a refusal leaves nothing behind.
async fn keep(s: &AppState, who: &Caller, dir: tempfile::TempDir, asset: Asset) -> Response {
    let _lock = s.gate.lock().await;
    if !who.current(s) {
        return signed_out();
    }
    let Ok(mut assets) = load(&s.state) else {
        return storage_error();
    };
    let dest = s.state.join("assets").join(&asset.id);
    if fs::rename(dir.path(), &dest).is_err() {
        return storage_error();
    }
    let response = (StatusCode::CREATED, Json(&asset)).into_response();
    assets.push(asset);
    if write_json(&s.state.join("assets.json"), &assets).is_err() {
        let _ = fs::remove_dir_all(dest);
        return storage_error();
    }
    response
}

#[cfg(test)]
#[tokio::test]
async fn signing_files_do_not_change_after_the_session_ended() {
    use crate::identity::{
        Role,
        tests::{ended_while, signed_in},
    };
    let tmp = tempfile::tempdir().unwrap();
    let staged = |s: &AppState| {
        let mut dir = tempfile::Builder::new();
        dir.prefix(".upload-").tempdir_in(s.state.join("assets"))
    };
    let asset = || Asset {
        id: random_id(),
        name: "icon.png".into(),
        kind: "icon".into(),
        team_id: None,
        expires_at: None,
    };
    let (s, who) = signed_in(tmp.path(), Role::Admin).await;
    let kept = asset();
    let id = kept.id.clone();
    let res = keep(&s, &who, staged(&s).unwrap(), kept).await;
    assert_eq!(res.status(), 201);

    let gate = s.gate.lock().await;
    let late = keep(&s, &who, staged(&s).unwrap(), asset());
    let gone = remove(State(s.clone()), who.clone(), Param(id.clone()));
    let both = futures::future::join(late, gone);
    let (late, gone) = ended_while(&s, both, gate).await;
    assert_eq!(
        (late.status(), gone.status()),
        (401.try_into().unwrap(), 401.try_into().unwrap())
    );
    let left: Vec<_> = load(&s.state).unwrap().into_iter().map(|a| a.id).collect();
    assert_eq!(left, std::slice::from_ref(&id));
    let files: Vec<_> = fs::read_dir(s.state.join("assets")).unwrap().collect();
    assert_eq!(files.len(), 1);
    assert!(s.state.join("assets").join(id).is_dir());
}
