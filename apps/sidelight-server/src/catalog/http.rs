use super::{App, Catalog, Change, MAX_IPA, Rejected, TRANSFER_TIMEOUT, disk};
use crate::{
    Shared,
    auth::{Caller, signed_out},
    problem,
};
use anyhow::{Result, bail, ensure};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, Uri, header::*},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use futures::StreamExt;
use serde::Serialize;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::io::ReaderStream;

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/v1/apps", get(list).post(upload))
        .route("/api/v1/apps/{id}", get(details).delete(change))
        .route("/api/v1/apps/{id}/default", put(change).delete(change))
        .route("/api/v1/apps/{id}/ipa", get(download))
        .route("/api/v1/apps/{id}/icon", get(icon))
        .route("/api/v1/bundles/{bundleId}/ipa", get(distribution))
}

fn failure(error: anyhow::Error) -> Response {
    use Rejected::*;
    match error.downcast_ref::<Rejected>() {
        Some(Missing) => problem(
            404,
            "not_found",
            "This version is no longer in the library.",
        ),
        Some(Duplicate) => problem(409, "duplicate", "This IPA is already in the library."),
        Some(Invalid) => problem(
            422,
            "invalid_ipa",
            "Send an IPA with one app and a valid Info.plist.",
        ),
        Some(TooLarge) => problem(413, "too_large", "The IPA exceeds the upload limit."),
        Some(NotDefault) => problem(
            409,
            "not_default",
            "This version is no longer the default. Reload the library.",
        ),
        Some(InUse) => problem(
            409,
            "default_in_use",
            "Change or clear the default before removing this version.",
        ),
        Some(Pinned) => problem(
            409,
            "installation_in_use",
            "Stop managing this version or finish its device operation before deleting it.",
        ),
        Some(Unavailable) => problem(
            503,
            "storage_error",
            "Cannot confirm the library's distribution settings. Try again shortly.",
        ),
        Some(Interrupted) => problem(
            400,
            "interrupted_upload",
            "The upload was interrupted. Try sending the IPA again.",
        ),
        Some(SignedOut) => signed_out(),
        None => {
            eprintln!("Could not access the catalog. Check storage and permissions.");
            problem(
                500,
                "storage_error",
                "The server could not access its library.",
            )
        }
    }
}

#[derive(Serialize)]
struct Releases {
    apps: Vec<App>,
}

async fn list(State(s): State<Shared>, uri: Uri) -> Response {
    let settled = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .any(|(k, v)| k == "settled" && v == "1");
    if settled && s.catalog.0.pending.load(Ordering::Acquire) != 0 {
        return (
            [(RETRY_AFTER, "1")],
            problem(
                503,
                "busy",
                "A distribution change or deletion is still in progress.",
            ),
        )
            .into_response();
    }
    match s.catalog.list().await {
        Ok(apps) => Json(Releases { apps }).into_response(),
        Err(e) => failure(e),
    }
}

async fn details(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    match s.catalog.get(&id).await {
        Ok(app) => Json(app).into_response(),
        Err(e) => failure(e),
    }
}

async fn icon(State(s): State<Shared>, Path(id): Path<String>) -> Response {
    match s.catalog.icon(&id).await {
        Ok(Some(png)) => ([(CONTENT_TYPE, "image/png")], png).into_response(),
        Ok(None) => problem(404, "no_icon", "This app has no icon that can be shown."),
        Err(e) => failure(e),
    }
}

async fn upload(State(s): State<Shared>, who: Caller, headers: HeaderMap, body: Body) -> Response {
    if !headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/octet-stream"))
    {
        return problem(
            415,
            "unsupported_media_type",
            "Send the IPA as application/octet-stream.",
        );
    }
    let length = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|n| n > MAX_IPA) {
        return failure(Rejected::TooLarge.into());
    }
    let Ok(permit) = s.catalog.0.uploads.clone().try_acquire_owned() else {
        return problem(
            429,
            "busy",
            "Two uploads are in progress. Try again shortly.",
        );
    };
    let received = receive(&s, &who, body, length, permit);
    let Ok(result) = timeout(TRANSFER_TIMEOUT, received).await else {
        return problem(
            408,
            "interrupted_upload",
            "The upload timed out. Check the library before trying again.",
        );
    };
    match result {
        Ok(app) => (
            StatusCode::CREATED,
            [(LOCATION, format!("/api/v1/apps/{}", app.id))],
            Json(app),
        )
            .into_response(),
        Err(e) => failure(e),
    }
}

async fn receive(
    s: &Shared,
    who: &Caller,
    body: Body,
    length: Option<u64>,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<App> {
    let store = &s.catalog;
    let stage = store.stage()?;
    let mut file = disk::create(&stage.path().join("app.ipa")).await?;
    let mut stream = body.into_data_stream();
    let mut count = 0;
    // One that stalls would otherwise keep its place after the sign-in ended.
    let mut ended = std::pin::pin!(who.ended(s));
    loop {
        let chunk = tokio::select! {
            () = &mut ended => bail!(Rejected::SignedOut),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else {
            break;
        };
        let bytes = chunk.map_err(|_| Rejected::Interrupted)?;
        count += bytes.len() as u64;
        ensure!(count <= MAX_IPA, Rejected::TooLarge);
        file.write_all(&bytes).await?;
    }
    ensure!(length.is_none_or(|n| n == count), Rejected::Interrupted);
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    store.publish(stage, false, permit, who.still(s)).await
}

async fn change(
    State(s): State<Shared>,
    who: Caller,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
) -> Response {
    // Once a mutation starts, finish it even if the requester disconnects.
    let pending = Change::new(&s.catalog);
    let result = tokio::spawn(async move {
        let _pending = pending;
        let still = who.still(&s);
        if uri.path().ends_with("/default") {
            s.catalog.choose(&id, method == Method::DELETE, still).await
        } else {
            let _guard = s.gate.lock().await;
            let pinned = crate::ops::pinned(&s, &id);
            s.catalog.remove(&id, pinned, still).await
        }
    })
    .await;
    match result {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => failure(e),
        Err(e) => failure(e.into()),
    }
}

async fn distribution(
    State(s): State<Shared>,
    Path(bundle): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if !s.catalog.ready().await {
        return failure(Rejected::Unavailable.into());
    }
    let id = {
        let idx = s.catalog.0.index.read().await;
        let Some(defaults) = &idx.defaults else {
            return failure(Rejected::Unavailable.into());
        };
        let Some(id) = defaults.get(&bundle) else {
            return problem(404, "no_default", "This app has no default download.");
        };
        id.clone()
    };
    download(State(s), Path(id), method, headers).await
}

async fn download(
    State(s): State<Shared>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    serve(&s.catalog, &id, method, headers)
        .await
        .unwrap_or_else(failure)
}

fn matches_tag(value: &HeaderValue, tag: &str, weak: bool) -> bool {
    value.to_str().is_ok_and(|s| {
        s.split(',')
            .map(str::trim)
            .any(|t| t == "*" || t == tag || weak && t.strip_prefix("W/") == Some(tag))
    })
}

async fn serve(store: &Catalog, id: &str, method: Method, headers: HeaderMap) -> Result<Response> {
    let app = store.get(id).await?;
    let size = app.size_bytes;
    let etag = format!("\"{id}\"");
    let mut reply = Response::builder()
        .header(ETAG, &etag)
        .header(ACCEPT_RANGES, "bytes");
    if headers
        .get(IF_MATCH)
        .is_some_and(|v| !matches_tag(v, &etag, false))
    {
        return Ok(reply
            .status(StatusCode::PRECONDITION_FAILED)
            .body(Body::empty())?);
    }
    if headers
        .get(IF_NONE_MATCH)
        .is_some_and(|v| matches_tag(v, &etag, true))
    {
        return Ok(reply.status(StatusCode::NOT_MODIFIED).body(Body::empty())?);
    }
    let range = headers.get(RANGE).filter(|_| {
        method == Method::GET && headers.get(IF_RANGE).is_none_or(|tag| tag == etag.as_str())
    });
    let (offset, len) = if let Some(range) = range {
        let Some((start, end)) = range.to_str().ok().and_then(|v| byte_range(v, size)) else {
            return Ok(reply
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())?);
        };
        reply = reply
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
        (start, end - start + 1)
    } else {
        (0, size)
    };
    reply = reply
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(CONTENT_LENGTH, len)
        .header(
            CONTENT_DISPOSITION,
            format!("attachment; filename=\"{id}.ipa\""),
        );
    if method == Method::HEAD {
        return Ok(reply.body(Body::empty())?);
    }
    let Ok(permit) = store.0.downloads.clone().try_acquire_owned() else {
        return Ok(problem(
            429,
            "busy",
            "Four downloads are in progress. Try again shortly.",
        ));
    };
    let deadline = Instant::now() + TRANSFER_TIMEOUT;
    let mut file = timeout_at(deadline, store.open_download(&app)).await??;
    if offset != 0 {
        file.seek(SeekFrom::Start(offset)).await?;
    }
    Ok(reply.body(timed_body(file.take(len), permit, deadline))?)
}

fn timed_body(
    file: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    permit: tokio::sync::OwnedSemaphorePermit,
    deadline: Instant,
) -> Body {
    // A client can stop reading entirely. A deadline checked only when Hyper
    // polls the body would leave the staged file and the slot held indefinitely.
    let (send, recv) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let _permit = permit;
        let mut stream = ReaderStream::with_capacity(file, 128 * 1024);
        let _ = timeout_at(deadline, async {
            while let Ok(slot) = send.reserve().await {
                let Some(chunk) = stream.next().await else {
                    break;
                };
                slot.send(chunk);
            }
        })
        .await;
    });
    Body::from_stream(futures::stream::unfold(recv, |mut recv| async move {
        recv.recv().await.map(|chunk| (chunk, recv))
    }))
}

#[tokio::test]
async fn unread_download_times_out_without_a_body_poll() {
    use std::{sync::Arc, time::Duration};
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let permit = slots.clone().try_acquire_owned().unwrap();
    let held = timed_body(
        tokio::io::repeat(0),
        permit,
        Instant::now() + Duration::from_millis(10),
    );
    let _available = timeout(Duration::from_secs(2), slots.acquire())
        .await
        .unwrap()
        .unwrap();
    drop(held);
}

/// A single range with inclusive endpoints, including suffix and open ranges.
fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, spec) = value.split_once('=')?;
    if size == 0 || !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = spec.trim().split_once('-')?;
    let num = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    if start.is_empty() {
        let n = num(end)?;
        return (n > 0).then_some((size.saturating_sub(n), size - 1));
    }
    let start = num(start)?;
    let end = if end.is_empty() {
        size - 1
    } else {
        num(end)?.min(size - 1)
    };
    (start <= end).then_some((start, end))
}
