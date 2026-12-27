//! Three desktop connections (control and two data streams) per single-use
//! receiver. Upgrade after the local socket accepts, never before.
use crate::{Shared, problem};
use axum::extract::{Request, State};
use axum::http::{StatusCode, Version, header};
use axum::response::{IntoResponse, Response};

const PROTOCOL: &str = "sidelight-enrollment-v1";

fn reject(req: &Request) -> Option<Response> {
    let headers = req.headers();
    let one = |name| {
        let mut values = headers.get_all(name).iter();
        let first = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(first)
    };
    // Authentication already ran on the parent router. An ordinary signed-in
    // browser must not be able to claim one of the pairing connections.
    if headers.contains_key(header::ORIGIN)
        || !one(header::AUTHORIZATION)
            .and_then(|auth| auth.split_once(' '))
            .is_some_and(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()
            })
    {
        return Some(problem(
            403,
            "desktop_required",
            "Use the desktop client with a bearer token.",
        ));
    }
    if req.version() != Version::HTTP_11
        || req.uri().query().is_some()
        || headers.contains_key(header::TRANSFER_ENCODING)
        || (headers.contains_key(header::CONTENT_LENGTH)
            && one(header::CONTENT_LENGTH) != Some("0"))
        || !one(header::CONNECTION).is_some_and(|v| v.eq_ignore_ascii_case("upgrade"))
        || one(header::UPGRADE) != Some(PROTOCOL)
    {
        return Some(problem(
            400,
            "upgrade_required",
            "Use the desktop app with an HTTP/1.1 upgrade.",
        ));
    }
    None
}

#[cfg(unix)]
async fn relay(
    desktop: impl tokio::io::AsyncRead + tokio::io::AsyncWrite,
    receiver: impl tokio::io::AsyncRead + tokio::io::AsyncWrite,
) {
    let (mut from_desktop, mut to_desktop) = tokio::io::split(desktop);
    let (mut from_receiver, mut to_receiver) = tokio::io::split(receiver);
    // Closing either end terminates the entire connection, including
    // incomplete data streams left over from a cancelled setup.
    tokio::select! {
        _ = tokio::io::copy(&mut from_desktop, &mut to_receiver) => {},
        _ = tokio::io::copy(&mut from_receiver, &mut to_desktop) => {},
    }
}

pub(super) async fn handle(State(s): State<Shared>, req: Request) -> Response {
    if let Some(response) = reject(&req) {
        return response;
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        problem(
            501,
            "receiver_unavailable",
            "Enrollment requires a Linux server.",
        )
    }
    #[cfg(unix)]
    {
        use hyper_util::rt::TokioIo;
        use std::time::Duration;
        use tokio::net::UnixStream;
        use tokio::time::timeout;

        let unavailable = || {
            problem(
                409,
                "receiver_unavailable",
                "Start a new enrollment on the server.",
            )
        };
        let Ok(permit) = s.control.relays.clone().try_acquire_owned() else {
            return unavailable();
        };
        let socket = s.state.join("enroll.sock");
        let Ok(Ok(receiver)) = timeout(Duration::from_secs(2), UnixStream::connect(socket)).await
        else {
            return unavailable();
        };
        let upgrade = hyper::upgrade::on(req);
        tokio::spawn(async move {
            let _permit = permit;
            let _ = timeout(Duration::from_secs(180), async move {
                if let Ok(connection) = upgrade.await {
                    // Hyper retains any protocol bytes it buffered along with the HTTP headers.
                    relay(TokioIo::new(connection), receiver).await;
                }
            })
            .await;
        });
        (
            StatusCode::SWITCHING_PROTOCOLS,
            [
                (header::CONNECTION, "Upgrade"),
                (header::UPGRADE, PROTOCOL),
                (header::CACHE_CONTROL, "no-store"),
            ],
        )
            .into_response()
    }
}

#[cfg(all(test, unix))]
mod tests;
