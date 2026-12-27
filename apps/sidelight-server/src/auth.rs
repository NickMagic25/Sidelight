//! Authenticate even unknown paths, before route handlers parse user input.
//! What a signed-in user may call is decided here too: anything not listed is
//! for admins. A linked computer has a list of its own, and what is on neither
//! needs management. Whose device it is gets checked where it is looked up.
use crate::{
    AppState, Shared,
    identity::{Person, Role},
    problem, random_id,
};
use anyhow::{Result, ensure};
use axum::{
    extract::{FromRequestParts, MatchedPath, Request, State},
    http::{HeaderMap, Method, StatusCode, header::*, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use std::{env, fs, io::Write, path::Path, sync::Arc};
use subtle::ConstantTimeEq;

/// How a caller proved who they are, which limits them whatever their role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// Nobody asked: the server's own work.
    Server,
    /// The owner token, as a bearer token.
    OwnerToken,
    /// The web page, with its session or the owner token as Basic.
    Page,
    DesktopToken,
    /// A linked computer's everyday token.
    Link,
    /// The same computer, for the short time it may do more.
    Management,
}

/// Who a request, or the server itself, is acting for. Every way to a device
/// takes one, so no caller can forget to say whose devices it means.
#[derive(Clone, Debug)]
pub struct Caller {
    pub role: Role,
    /// Nobody in particular for the owner token and the server's own work.
    pub user: Option<Person>,
    /// The browser session it came with, by its stored hash.
    pub session: Option<String>,
    /// The session behind the request, also for a desktop token. None if it
    /// came with neither, which no sign-out can end.
    pub login: Option<String>,
    /// The desktop, link or management token it came with, by its stored hash.
    pub token: Option<String>,
    /// When the credential runs out by itself.
    pub until: Option<DateTime<Utc>>,
    /// The linked computer it came from, by its ID.
    pub link: Option<String>,
    pub via: Via,
    /// Whose a device is doesn't matter. Never so for a request in OIDC mode.
    everything: bool,
}
/// The scheduler, followed sources and startup, which serve every device
/// whether or not its owner is signed in. Also the one owner of a server
/// without an identity provider.
pub static SYSTEM: Caller = Caller {
    role: Role::Admin,
    user: None,
    session: None,
    login: None,
    token: None,
    until: None,
    link: None,
    via: Via::Server,
    everything: true,
};
/// The owner token beside an identity provider: an admin, but nobody whose
/// devices could be theirs.
static TOKEN: Caller = Caller {
    role: Role::Admin,
    user: None,
    session: None,
    login: None,
    token: None,
    until: None,
    link: None,
    via: Via::OwnerToken,
    everything: false,
};
impl Caller {
    pub fn browser(user: Person, role: Role, session: String, until: DateTime<Utc>) -> Self {
        Self {
            role,
            user: Some(user),
            session: Some(session.clone()),
            login: Some(session),
            token: None,
            until: Some(until),
            link: None,
            via: Via::Page,
            everything: false,
        }
    }
    pub fn desktop(
        user: Person,
        role: Role,
        login: String,
        token: String,
        until: DateTime<Utc>,
    ) -> Self {
        Self {
            role,
            user: Some(user),
            session: None,
            login: Some(login),
            token: Some(token),
            until: Some(until),
            link: None,
            via: Via::DesktopToken,
            everything: false,
        }
    }
    /// A linked computer, by its link or management token. Without a person
    /// it acts for the one owner.
    pub fn linked(
        via: Via,
        user: Option<Person>,
        role: Role,
        link: String,
        token: String,
        until: DateTime<Utc>,
    ) -> Self {
        Self {
            role,
            everything: user.is_none(),
            user,
            session: None,
            login: None,
            token: Some(token),
            until: Some(until),
            link: Some(link),
            via,
        }
    }
    pub fn admin(&self) -> bool {
        self.role == Role::Admin
    }
    pub fn id(&self) -> Option<&str> {
        self.user.as_ref().map(|user| user.id.as_str())
    }
    /// Whether the request would still be let in. A handler that waited, for a
    /// lock or an upload, asks again right before it changes anything.
    pub fn current(&self, s: &AppState) -> bool {
        if matches!(self.via, Via::Link | Via::Management) {
            return s.links.current(s.identity.as_ref(), self);
        }
        s.identity
            .as_ref()
            .is_none_or(|people| people.current(self))
    }
    /// `current`, for a change that is saved out of the handler's sight.
    pub fn still(&self, s: &Shared) -> impl Fn() -> bool + Send + Sync + 'static {
        let (who, s) = (self.clone(), s.clone());
        move || who.current(&s)
    }
    /// Waits until the credential ends, for what goes on after its request.
    pub async fn ended(&self, s: &AppState) {
        match &s.identity {
            identity if matches!(self.via, Via::Link | Via::Management) => {
                s.links.ended(identity.as_ref(), self).await;
            }
            Some(people) => people.ended(self).await,
            None => std::future::pending().await,
        }
    }
    /// Why the caller may not touch what belongs to the admins, if they may
    /// not. A handler asks this, never just for the role: a link to an admin
    /// must not reach it either.
    pub fn sensitive(&self) -> Option<Response> {
        if !self.admin() {
            return Some(forbidden());
        }
        (self.via == Via::Link).then(manage_required)
    }
    pub fn everything(&self) -> bool {
        self.everything
    }
    /// Whether a device with this owner exists, as far as the caller may know.
    /// Being an admin adds only those that nobody registered.
    pub fn sees(&self, owner: Option<&str>) -> bool {
        self.everything
            || match owner {
                None => self.admin(),
                Some(owner) => self.id() == Some(owner),
            }
    }
    /// Why this route is closed to the caller, if it is.
    fn refused(&self, method: &Method, route: Option<&str>) -> Option<Response> {
        let method = if method == Method::HEAD {
            "GET"
        } else {
            method.as_str()
        };
        let listed =
            |list: &[(&str, &str)]| route.is_some_and(|route| list.contains(&(method, route)));
        if !self.admin() && !listed(USER) {
            return Some(forbidden());
        }
        match self.via {
            Via::DesktopToken if !listed(DESKTOP) => Some(forbidden()),
            Via::Link | Via::Management if listed(CREDENTIALS) => Some(problem(
                403,
                "forbidden",
                "A linked computer can't do this.",
            )),
            Via::Management if listed(UNLOCK) => Some(problem(
                403,
                "forbidden",
                "Use the computer's own link for this.",
            )),
            Via::Link if !listed(LINK) && !listed(UNLOCK) => Some(manage_required()),
            _ => None,
        }
    }
}
// Only `protect` puts it there. A route it didn't cover must not run.
impl<S: Sync> FromRequestParts<S> for Caller {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> std::result::Result<Self, Response> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(signed_out)
    }
}

/// The routes open to the user role.
const USER: &[(&str, &str)] = &[
    ("GET", "/api/v1/session"),
    ("GET", "/api/v1/me"),
    ("POST", "/api/v1/auth/logout"),
    ("POST", "/api/v1/auth/desktop-token"),
    ("POST", "/api/v1/auth/link/approve"),
    ("POST", "/api/v1/auth/manage/token"),
    ("DELETE", "/api/v1/auth/manage"),
    ("GET", "/api/v1/links"),
    ("DELETE", "/api/v1/links/{id}"),
    ("GET", "/api/v1/capabilities"),
    ("GET", "/api/v1/apps"),
    ("GET", "/api/v1/apps/{id}"),
    ("GET", "/api/v1/apps/{id}/icon"),
    ("GET", "/api/v1/devices"),
    ("POST", "/api/v1/devices"),
    ("DELETE", "/api/v1/devices/{id}"),
    ("POST", "/api/v1/devices/{id}/tv-setup"),
    ("POST", "/api/v1/devices/{id}/tv-pairing"),
    ("POST", "/api/v1/setup"),
    ("POST", "/api/v1/enrollment"),
    // The handler allows only `inventory`.
    ("POST", "/api/v1/accounts"),
    // The handler refuses exports and signing files.
    ("GET", "/api/v1/operations"),
    ("POST", "/api/v1/operations"),
    ("GET", "/api/v1/operations/{id}"),
    ("PUT", "/api/v1/installations/{id}"),
    ("DELETE", "/api/v1/installations/{id}"),
];
/// All a desktop token is for, whatever its owner's role.
const DESKTOP: &[(&str, &str)] = &[
    ("GET", "/api/v1/devices"),
    ("GET", "/api/v1/capabilities"),
    ("GET", "/api/v1/me"),
    ("POST", "/api/v1/setup"),
    ("POST", "/api/v1/enrollment"),
    ("POST", "/api/v1/devices/{id}/tv-pairing"),
];
/// All a link token is for, as far as its owner's role allows it. Anything
/// else needs management, so a new route is closed to it until listed here.
const LINK: &[(&str, &str)] = &[
    ("GET", "/api/v1/me"),
    ("GET", "/api/v1/capabilities"),
    ("GET", "/api/v1/apps"),
    ("POST", "/api/v1/apps"),
    ("GET", "/api/v1/apps/{id}"),
    ("GET", "/api/v1/apps/{id}/icon"),
    ("GET", "/api/v1/apps/{id}/ipa"),
    ("GET", "/api/v1/devices"),
    // The handler allows only `inventory`.
    ("POST", "/api/v1/accounts"),
    // The handler refuses exports and signing files.
    ("GET", "/api/v1/operations"),
    ("POST", "/api/v1/operations"),
    ("GET", "/api/v1/operations/{id}"),
    ("PUT", "/api/v1/installations/{id}"),
    ("DELETE", "/api/v1/installations/{id}"),
    ("GET", "/api/v1/links"),
    // The handler allows only its own.
    ("DELETE", "/api/v1/links/{id}"),
];
/// Where a link turns an approval into management, and ends it. Management
/// itself can't.
const UNLOCK: &[(&str, &str)] = &[
    ("POST", "/api/v1/auth/manage/token"),
    ("DELETE", "/api/v1/auth/manage"),
];
/// What makes or approves a credential, or ends the browser's. No linked
/// computer may, however it was unlocked.
const CREDENTIALS: &[(&str, &str)] = &[
    ("POST", "/api/v1/auth/logout"),
    ("POST", "/api/v1/auth/desktop-token"),
    ("POST", "/api/v1/auth/link/approve"),
    ("POST", "/api/v1/auth/link/owner"),
    ("POST", "/api/v1/auth/manage/owner"),
];

pub fn signed_out() -> Response {
    problem(401, "unauthorized", "Sign in to continue.")
}
pub fn forbidden() -> Response {
    problem(
        403,
        "forbidden",
        "Only an admin of this server can do this.",
    )
}
/// Tells the app that approving it in the browser would help.
pub fn manage_required() -> Response {
    problem(
        403,
        "manage_required",
        "Unlock management for this computer first.",
    )
}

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
/// The one cookie with this name. Two are as ambiguous as two Authorization headers.
pub fn cookie<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut found = h
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(key, _)| *key == name);
    let (_, value) = found.next()?;
    found.next().is_none().then_some(value)
}
/// Whom the request is from, and whether a browser attached the proof by itself.
fn identify(h: &HeaderMap, token: &str, s: &AppState) -> Option<(Caller, bool)> {
    let Some(identity) = &s.identity else {
        if let Some(basic) = credentials(h, token) {
            let via = if basic { Via::Page } else { Via::OwnerToken };
            let owner = Caller {
                via,
                ..SYSTEM.clone()
            };
            return Some((owner, basic));
        }
        let (scheme, value) = single(h, AUTHORIZATION)?.split_once(' ')?;
        return scheme
            .eq_ignore_ascii_case("bearer")
            .then(|| s.links.caller(None, value))
            .flatten()
            .map(|caller| (caller, false));
    };
    if h.contains_key(AUTHORIZATION) {
        let (scheme, value) = single(h, AUTHORIZATION)?.split_once(' ')?;
        // Basic proves nothing here. A browser may still send the one it kept
        // from before OIDC was on, so look past it to the session.
        if !scheme.eq_ignore_ascii_case("basic") {
            if credentials(h, token) == Some(false) {
                return Some((TOKEN.clone(), false));
            }
            return scheme
                .eq_ignore_ascii_case("bearer")
                .then(|| {
                    let linked = s.links.caller(Some(identity), value);
                    linked.or_else(|| identity.desktop(value))
                })
                .flatten()
                .map(|caller| (caller, false));
        }
    }
    let caller = identity.browser(cookie(h, identity.cookie_name())?)?;
    Some((caller, true))
}
pub fn loopback(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}
// `browser`: the credential is one that browsers send on their own.
fn trusted(h: &HeaderMap, browser: bool) -> bool {
    let site = HeaderName::from_static("sec-fetch-site");
    if h.contains_key(&site) && single(h, site) != Some("same-origin") {
        return false;
    }
    if browser && single(h, HeaderName::from_static("x-sidelight-client")) != Some("web") {
        return false;
    }
    if !h.contains_key(ORIGIN) {
        return !browser;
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
    scheme == "https" || scheme == "http" && loopback(addr.host())
}
/// Whether the page that sent this was loaded for the person now signed in.
/// Another tab may have signed in someone else since, and the cookie is
/// shared. Only a read may leave the header out, as opening a page does.
fn addressed(h: &HeaderMap, who: &Caller, read: bool) -> bool {
    let name = HeaderName::from_static("x-sidelight-user");
    if !h.contains_key(&name) {
        return read;
    }
    single(h, name).is_some_and(|id| who.id() == Some(id))
}

fn unauthenticated(req: &Request, oidc: bool) -> Response {
    let session = req.uri().path() == "/api/v1/session";
    if !oidc {
        let mut res = problem(401, "unauthorized", "Enter a valid server token.");
        let challenge = if session || req.uri().path().ends_with("/ipa") {
            "Basic realm=\"Sidelight\""
        } else {
            "Bearer"
        };
        res.headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static(challenge));
        return res;
    }
    // The web proxy asks this route about every page, script and image. Only
    // someone opening a page can use the sign-in page.
    let h = req.headers();
    let opening = single(h, HeaderName::from_static("sec-fetch-mode")) == Some("navigate")
        || h.get_all(ACCEPT)
            .iter()
            .any(|v| v.to_str().is_ok_and(|v| v.contains("text/html")));
    if session && matches!(*req.method(), Method::GET | Method::HEAD) && opening {
        return (StatusCode::FOUND, [(LOCATION, "/signin")]).into_response();
    }
    let mut res = signed_out();
    res.headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    res
}

pub async fn protect(
    State((token, s)): State<(Arc<str>, Shared)>,
    mut req: Request,
    next: Next,
) -> Response {
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    let public = match req.uri().path() {
        "/healthz" | "/api/v1/openapi.json" | "/api/v1/auth/link" => read,
        // Its body holds the proof.
        "/api/v1/auth/link/token" => *req.method() == Method::POST,
        "/api/v1/auth/login" | "/api/v1/auth/callback" => *req.method() == Method::GET,
        _ => false,
    };
    let mut res = if public {
        next.run(req).await
    } else if let Some((caller, browser)) = identify(req.headers(), &token, &s) {
        // The pattern the router chose, never the path as it was sent.
        let route = req.extensions().get::<MatchedPath>();
        let route = route.map(MatchedPath::as_str);
        // The page asks this one who is signed in now.
        let me = read && route == Some("/api/v1/me");
        if !read && !trusted(req.headers(), browser) {
            problem(
                403,
                "forbidden",
                "Use the same-origin HTTPS web client or a bearer token.",
            )
        } else if browser && s.identity.is_some() && !me && !addressed(req.headers(), &caller, read)
        {
            problem(
                409,
                "person_changed",
                "The sign-in has changed since this page was loaded. Reload it.",
            )
        } else if let Some(refused) = caller.refused(req.method(), route) {
            refused
        } else {
            req.extensions_mut().insert(caller);
            next.run(req).await
        }
    } else {
        unauthenticated(&req, s.identity.is_some())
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
