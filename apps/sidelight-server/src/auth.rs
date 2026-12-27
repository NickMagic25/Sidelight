//! Authenticate even unknown paths, before route handlers parse user input.
use crate::{problem, random_id};
use anyhow::{Result, ensure};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, header::*},
    middleware::Next,
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{env, fs, io::Write, path::Path, sync::Arc};
use subtle::ConstantTimeEq;

pub fn token(root: &Path, create: bool) -> Result<String> {
    let managed = env::var_os("SIDELIGHT_TOKEN_FILE").filter(|v| !v.is_empty());
    let file = if let Some(path) = managed {
        path.into()
    } else {
        let path = root.join("api-token");
        if create && !path.try_exists()? {
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            writeln!(tmp, "{}", random_id())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&path)?;
            #[cfg(unix)]
            fs::File::open(root)?.sync_all()?;
        }
        let info = fs::symlink_metadata(&path)?;
        ensure!(info.is_file(), "expected regular api-token file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                info.permissions().mode() & 0o077 == 0,
                "expected private api-token file"
            );
        }
        path
    };
    let value = fs::read_to_string(file)?;
    let trimmed = value.trim();
    ensure!(
        trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()),
        "token must contain 64 hexadecimal characters"
    );
    Ok(trimmed.to_owned())
}
fn single(h: &HeaderMap, key: HeaderName) -> Option<&str> {
    let mut all = h.get_all(key).iter();
    let value = all.next()?.to_str().ok()?;
    all.next().is_none().then_some(value)
}
fn credentials(h: &HeaderMap, token: &str) -> Option<bool> {
    let (scheme, value) = single(h, AUTHORIZATION)?.split_once(' ')?;
    let basic = scheme.eq_ignore_ascii_case("basic");
    let decoded;
    let key = if basic {
        decoded = STANDARD.decode(value).ok()?;
        decoded.strip_prefix(b"sidelight:")?
    } else if scheme.eq_ignore_ascii_case("bearer") {
        value.as_bytes()
    } else {
        return None;
    };
    (!token.is_empty() && bool::from(key.ct_eq(token.as_bytes()))).then_some(basic)
}
fn trusted(h: &HeaderMap, basic: bool) -> bool {
    let site = HeaderName::from_static("sec-fetch-site");
    if h.contains_key(&site) && single(h, site) != Some("same-origin") {
        return false;
    }
    if basic && single(h, HeaderName::from_static("x-sidelight-client")) != Some("web") {
        return false;
    }
    if !h.contains_key(ORIGIN) {
        return !basic;
    }
    let (Some(origin), Some(host)) = (single(h, ORIGIN), single(h, HOST)) else {
        return false;
    };
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    if !authority.eq_ignore_ascii_case(host) || authority.contains(['/', '\\', '@', '?', '#']) {
        return false;
    }
    let Ok(addr) = authority.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let name = addr.host().trim_matches(['[', ']']);
    scheme == "https"
        || scheme == "http"
            && (name.eq_ignore_ascii_case("localhost")
                || name
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback()))
}

pub async fn protect(State(token): State<Arc<str>>, req: Request, next: Next) -> Response {
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    let path = req.uri().path();
    let mut res = if read && matches!(path, "/healthz" | "/api/v1/openapi.json") {
        next.run(req).await
    } else if let Some(basic) = credentials(req.headers(), &token) {
        if !read && !trusted(req.headers(), basic) {
            problem(
                403,
                "forbidden",
                "Use the same-origin HTTPS web client or a bearer token.",
            )
        } else {
            next.run(req).await
        }
    } else {
        let mut res = problem(401, "unauthorized", "Enter a valid server token.");
        let challenge = if path == "/api/v1/session" || path.ends_with("/ipa") {
            "Basic realm=\"Sidelight\""
        } else {
            "Bearer"
        };
        res.headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static(challenge));
        res
    };
    // Avoid echoing rejected field names or raw values in framework diagnostics.
    if matches!(res.status().as_u16(), 400 | 413 | 415 | 422)
        && res
            .headers()
            .get(CONTENT_TYPE)
            .is_none_or(|v| !v.as_bytes().starts_with(b"application/json"))
    {
        res = problem(
            res.status().as_u16(),
            "invalid_request",
            "Check the request size, content type and fields.",
        );
    }
    let h = res.headers_mut();
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_ambiguous_credentials_and_untrusted_origins() {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert_eq!(credentials(&h, "secret"), Some(false));
        h.append(AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert_eq!(credentials(&h, "secret"), None);
        h.insert(HOST, "server.example:8787".parse().unwrap());
        h.insert("x-sidelight-client", "web".parse().unwrap());
        assert!(!trusted(&h, true));
        for origin in [
            "null",
            "http://server.example:8787",
            "https://server.example",
            "https://user@server.example:8787",
        ] {
            h.insert(ORIGIN, origin.parse().unwrap());
            assert!(!trusted(&h, true));
        }
        h.insert(ORIGIN, "https://server.example:8787".parse().unwrap());
        assert!(trusted(&h, true));
        h.append(ORIGIN, "https://server.example:8787".parse().unwrap());
        assert!(!trusted(&h, false));
    }
    #[test]
    fn token_survives_restart() {
        if env::var_os("SIDELIGHT_TOKEN_FILE").is_some() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        assert!(token(tmp.path(), false).is_err());
        let first = token(tmp.path(), true).unwrap();
        assert!(crate::valid_id(&first));
        assert!(first == token(tmp.path(), true).unwrap());
        assert!(first == token(tmp.path(), false).unwrap());
    }
}
