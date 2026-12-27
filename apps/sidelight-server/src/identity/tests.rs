//! The whole sign-in against a provider in this process, with real signatures,
//! then what each role can reach through the real router.
use super::*;
use crate::{AppState, auth::SYSTEM, private_dir, routes, test_state, test_state_with};
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::Method,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use openidconnect::{
    JsonWebKeyId, PrivateSigningKey,
    core::{CoreEdDsaPrivateSigningKey, CoreHmacKey, CoreJwsSigningAlgorithm as Alg},
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tower::ServiceExt;

mod access;
mod flow;
mod late;
mod linked;

const OWNER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HOST: &str = "store.example";
const SECRET: &str = "fixture-secret";

fn key(kid: &str) -> CoreEdDsaPrivateSigningKey {
    let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
    der.extend(hex::decode(random_id()).unwrap());
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let label = "PRIVATE KEY";
    let pem = format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n");
    CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, Some(JsonWebKeyId::new(kid.into()))).unwrap()
}

#[derive(Clone, Copy, PartialEq)]
enum Signing {
    Key,
    Nothing,
    Secret,
}
struct Desk {
    signer: CoreEdDsaPrivateSigningKey,
    kid: &'static str,
    signing: Signing,
    published: Value,
    /// Laid over the ordinary claims. Null leaves one out.
    claims: Value,
    userinfo: Value,
    codes: HashMap<String, (String, String)>,
    discoveries: usize,
    /// What the token endpoint says instead of checking the request.
    client_error: Option<&'static str>,
    down: bool,
}
/// A provider that checks the client, the redirect and PKCE as a real one does.
struct Provider {
    issuer: String,
    desk: Mutex<Desk>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}
type Desks = Arc<Provider>;

async fn provider() -> Desks {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    provider_at(listener, issuer)
}
fn provider_at(listener: tokio::net::TcpListener, issuer: String) -> Desks {
    let signer = key("first");
    let published = json!([signer.as_verification_key()]);
    Arc::new_cyclic(|weak: &std::sync::Weak<Provider>| {
        let weak = weak.clone();
        let app = Router::new().fallback(move |req: Request| {
            let idp = weak.upgrade().unwrap();
            async move { idp.answer(req).await }
        });
        Provider {
            issuer,
            desk: Mutex::new(Desk {
                signer,
                kid: "first",
                signing: Signing::Key,
                published,
                claims: json!({}),
                userinfo: Value::Null,
                codes: HashMap::new(),
                discoveries: 0,
                client_error: None,
                down: false,
            }),
            server: tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        }
    })
}
fn overlay(mut base: Value, over: &Value) -> Value {
    for (name, value) in over.as_object().unwrap() {
        if value.is_null() {
            base.as_object_mut().unwrap().remove(name);
        } else {
            base[name] = value.clone();
        }
    }
    base
}
impl Provider {
    fn set(&self, claims: Value) {
        self.desk.lock().unwrap().claims = claims;
    }
    async fn answer(&self, req: Request) -> Response {
        let path = req.uri().path().to_owned();
        let auth = req.headers().get("authorization").cloned();
        let body = to_bytes(req.into_body(), 1 << 16).await.unwrap();
        let mut desk = self.desk.lock().unwrap();
        if desk.down {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let base = &self.issuer;
        match path.as_str() {
            "/.well-known/openid-configuration" => {
                desk.discoveries += 1;
                Json(json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "userinfo_endpoint": format!("{base}/userinfo"),
                    "jwks_uri": format!("{base}/keys"),
                    "scopes_supported": ["openid", "groups"],
                    "response_types_supported": ["code"],
                    "subject_types_supported": ["public"],
                    // It also claims to offer what must never be accepted.
                    "id_token_signing_alg_values_supported": ["EdDSA", "none", "HS256"],
                }))
                .into_response()
            }
            "/keys" => Json(json!({"keys":desk.published})).into_response(),
            "/token" => {
                let form: HashMap<String, String> =
                    url::form_urlencoded::parse(&body).into_owned().collect();
                let basic =
                    base64::engine::general_purpose::STANDARD.encode(format!("store:{SECRET}"));
                if let Some(error) = desk.client_error {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"error":error})))
                        .into_response();
                }
                if auth.is_none_or(|v| v != format!("Basic {basic}").as_str()) {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error":"invalid_client"})),
                    )
                        .into_response();
                }
                // Single use.
                let known = desk.codes.remove(&form["code"]).filter(|(_, challenge)| {
                    *challenge == B64.encode(Sha256::digest(&form["code_verifier"]))
                        && form["redirect_uri"] == format!("https://{HOST}/api/v1/auth/callback")
                });
                let Some((nonce, _)) = known else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error":"invalid_grant"})),
                    )
                        .into_response();
                };
                let now = Utc::now().timestamp();
                let claims = overlay(
                    json!({"iss":base,"aud":"store","sub":"ada","iat":now,"exp":now+300,
                        "nonce":nonce,"name":"Ada","email":"ada@example.invalid","groups":["user"]}),
                    &desk.claims,
                );
                let alg = match desk.signing {
                    Signing::Key => "EdDSA",
                    Signing::Nothing => "none",
                    Signing::Secret => "HS256",
                };
                let part = |v: Value| B64.encode(v.to_string());
                let text = format!(
                    "{}.{}",
                    part(json!({"alg":alg,"typ":"JWT","kid":desk.kid})),
                    part(claims)
                );
                let signature = match desk.signing {
                    Signing::Key => desk.signer.sign(&Alg::EdDsa, text.as_bytes()).unwrap(),
                    Signing::Nothing => Vec::new(),
                    Signing::Secret => CoreHmacKey::new(SECRET)
                        .sign(&Alg::HmacSha256, text.as_bytes())
                        .unwrap(),
                };
                let id_token = format!("{text}.{}", B64.encode(signature));
                Json(json!({"access_token":"fixture-access","token_type":"Bearer","id_token":id_token}))
                    .into_response()
            }
            "/userinfo" if auth.is_some_and(|v| v == "Bearer fixture-access") => {
                Json(desk.userinfo.clone()).into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }
}

fn settings(issuer: &str, dir: &Path, more: &[(&str, &str)]) -> Result<Option<Settings>> {
    let secret = dir.join("client-secret");
    fs::write(&secret, format!("{SECRET}\n")).unwrap();
    let mut all = HashMap::from([
        ("SIDELIGHT_OIDC_ISSUER", issuer.to_owned()),
        ("SIDELIGHT_OIDC_CLIENT_ID", "store".to_owned()),
        (
            "SIDELIGHT_OIDC_CLIENT_SECRET_FILE",
            secret.to_str().unwrap().to_owned(),
        ),
        ("SIDELIGHT_PUBLIC_URL", format!("https://{HOST}")),
    ]);
    for (key, value) in more {
        all.insert(key, (*value).to_owned());
    }
    Settings::read(|key| Ok(all.get(key).cloned()))
}

/// For the tests of other modules: a server with one person signed in.
pub(crate) async fn signed_in(root: &Path, role: Role) -> (Shared, Caller) {
    let settings = settings("https://id.example", root, &[]).unwrap();
    let s = test_state_with(root, settings).await;
    let identity = s.identity.as_ref().unwrap();
    let person = Person {
        id: "a".repeat(64),
        name: String::new(),
        email: String::new(),
    };
    let value = identity.sign_in(person, role, None).unwrap();
    let who = identity.browser(&value).unwrap();
    (s, who)
}
/// Signs everyone out once `work` waits for `held`, then lets go of that.
pub(crate) async fn ended_while<T>(
    s: &Shared,
    work: impl Future<Output = T>,
    held: impl Sized,
) -> T {
    let end = async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        s.identity.as_ref().unwrap().revoke(|_| true).unwrap();
        drop(held);
    };
    tokio::join!(work, end).0
}

struct Rig {
    s: Shared,
    app: Router,
    idp: Desks,
    tmp: tempfile::TempDir,
}
async fn rig() -> Rig {
    // Short enough for a socket's path on macOS.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    rig_for(provider().await, tmp, &[]).await
}
async fn rig_for(idp: Desks, tmp: tempfile::TempDir, more: &[(&str, &str)]) -> Rig {
    let settings = settings(&idp.issuer, tmp.path(), more).unwrap();
    let mut s = test_state_with(tmp.path(), settings).await;
    let state: &mut AppState = Arc::get_mut(&mut s).unwrap();
    state.identity.as_mut().unwrap().oidc.refetch = Duration::ZERO;
    let app = routes(s.clone(), OWNER.into());
    Rig { s, app, idp, tmp }
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}
impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn location(&self) -> &str {
        self.headers["location"].to_str().unwrap()
    }
    /// The value a Set-Cookie line gives this cookie, and its attributes.
    fn cookie(&self, name: &str) -> Option<(String, String)> {
        self.headers.get_all("set-cookie").iter().find_map(|v| {
            let (key, rest) = v.to_str().unwrap().split_once('=')?;
            let (value, attributes) = rest.split_once("; ")?;
            (key == name).then(|| (value.to_owned(), attributes.to_owned()))
        })
    }
}

/// How a request proves who sent it.
#[derive(Clone, Debug)]
enum As {
    Nobody,
    Cookie(String),
    Bearer(String),
}
impl Rig {
    async fn raw(&self, req: Request) -> Reply {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        assert_eq!(parts.headers["cache-control"], "no-store");
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: to_bytes(body, 1 << 20).await.unwrap().into(),
        }
    }
    async fn send(&self, who: &As, method: &str, path: &str, body: Value) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", HOST);
        match who {
            As::Nobody => (),
            // As the web page's own requests are.
            As::Cookie(value) => {
                req = req
                    .header("cookie", format!("other=1; __Host-sidelight={value}"))
                    .header("origin", format!("https://{HOST}"))
                    .header("sec-fetch-site", "same-origin")
                    .header("x-sidelight-client", "web");
                let identity = self.s.identity.as_ref().unwrap();
                if let Some(id) = identity.browser(value).and_then(|who| who.user) {
                    req = req.header("x-sidelight-user", id.id);
                }
            }
            As::Bearer(value) => req = req.header("authorization", format!("Bearer {value}")),
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            req = req.header("content-type", "application/json");
            Body::from(body.to_string())
        };
        self.raw(req.body(body).unwrap()).await
    }
    async fn get(&self, who: &As, path: &str) -> Reply {
        self.send(who, "GET", path, Value::Null).await
    }
    /// Starts a sign-in and has the provider approve it. Returns the pending
    /// cookie and the query it sends the browser back with.
    async fn approve(&self) -> (String, String) {
        let res = self.get(&As::Nobody, "/auth/login").await;
        assert_eq!(res.status, 302);
        let (pending, _) = res.cookie("__Host-sidelight-login").unwrap();
        let url = url::Url::parse(res.location()).unwrap();
        let ask: HashMap<_, _> = url.query_pairs().into_owned().collect();
        let code = random_id();
        self.idp.desk.lock().unwrap().codes.insert(
            code.clone(),
            (ask["nonce"].clone(), ask["code_challenge"].clone()),
        );
        (pending, format!("code={code}&state={}", ask["state"]))
    }
    async fn callback(&self, cookies: &str, query: &str) -> Reply {
        let res = self
            .raw(
                Request::get(format!("/api/v1/auth/callback?{query}"))
                    .header("cookie", cookies)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, 302);
        // Gone, whatever happened.
        let (value, attributes) = res.cookie("__Host-sidelight-login").unwrap();
        assert!(value.is_empty() && attributes.contains("Max-Age=0"));
        res
    }
    /// The whole flow with these claims. Err holds the page's error code.
    async fn sign_in(&self, claims: Value) -> std::result::Result<As, String> {
        self.idp.set(claims);
        let (pending, query) = self.approve().await;
        let res = self
            .callback(&format!("__Host-sidelight-login={pending}"), &query)
            .await;
        match res.cookie("__Host-sidelight") {
            Some((value, _)) => {
                assert_eq!(res.location(), "/");
                Ok(As::Cookie(value))
            }
            None => Err(res
                .location()
                .strip_prefix("/signin?error=")
                .unwrap()
                .to_owned()),
        }
    }
    /// What the log says about a sign-in that fails, for the operator.
    async fn reason(&self, pending: &str, query: &str) -> &'static str {
        let mut headers = HeaderMap::new();
        let cookie = format!("__Host-sidelight-login={pending}");
        headers.insert("cookie", cookie.parse().unwrap());
        let identity = self.s.identity.as_ref().unwrap();
        finish(identity, &headers, query).await.unwrap_err().reason
    }
    async fn person(&self, name: &str, group: &str) -> As {
        self.sign_in(json!({"sub":name,"name":name,"groups":[group]}))
            .await
            .unwrap()
    }
    async fn id(&self, who: &As) -> String {
        let me = self.get(who, "/me").await.json();
        me["user"]["id"].as_str().unwrap().to_owned()
    }
    async fn desktop(&self, who: &As) -> As {
        let res = self
            .send(who, "POST", "/auth/desktop-token", Value::Null)
            .await;
        assert_eq!(res.status, 200);
        As::Bearer(res.json()["token"].as_str().unwrap().to_owned())
    }
    /// What the server does when it stops and starts again.
    fn reopen(&self, more: &[(&str, &str)]) -> Identity {
        let settings = settings(&self.idp.issuer, self.tmp.path(), more)
            .unwrap()
            .unwrap();
        Identity::open(&self.s.state, settings).unwrap()
    }
}
