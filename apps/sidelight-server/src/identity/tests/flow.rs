use super::*;

#[tokio::test]
async fn a_sign_in_uses_pkce_and_gives_a_private_cookie_for_a_stored_hash() {
    let r = rig().await;
    let start = r.get(&As::Nobody, "/auth/login").await;
    let url = url::Url::parse(start.location()).unwrap();
    let ask: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(ask["code_challenge_method"], "S256");
    assert_eq!(ask["response_type"], "code");
    assert_eq!(ask["client_id"], "store");
    assert_eq!(ask["scope"], "openid profile email groups");
    assert_eq!(
        ask["redirect_uri"],
        format!("https://{HOST}/api/v1/auth/callback")
    );
    let (_, attributes) = start.cookie("__Host-sidelight-login").unwrap();
    assert_eq!(
        attributes,
        "Path=/; Max-Age=600; HttpOnly; SameSite=Lax; Secure"
    );

    let (pending, query) = r.approve().await;
    let cookies = format!("__Host-sidelight-login={pending}");
    let res = r.callback(&cookies, &query).await;
    assert_eq!(res.location(), "/");
    let (value, attributes) = res.cookie("__Host-sidelight").unwrap();
    assert!(valid_id(&value));
    assert_eq!(
        attributes,
        "Path=/; Max-Age=43200; HttpOnly; SameSite=Lax; Secure"
    );
    let me = r.get(&As::Cookie(value.clone()), "/me").await.json();
    let id = hash(&format!("{}\0ada", r.idp.issuer));
    assert_eq!(
        me,
        json!({"mode":"oidc","role":"user",
            "user":{"id":id,"name":"Ada","email":"ada@example.invalid"}})
    );
    let path = r.s.state.join("identity.json");
    let stored = fs::read_to_string(&path).unwrap();
    assert!(!stored.contains(&value) && stored.contains(&hash(&value)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    // The code works once, and each sign-in has its own session.
    assert_eq!(
        r.callback(&cookies, &query).await.location(),
        "/signin?error=failed"
    );
    let As::Cookie(next) = r.sign_in(json!({})).await.unwrap() else {
        unreachable!()
    };
    assert_ne!(next, value);
}

#[tokio::test]
async fn a_new_sign_in_replaces_the_session_this_browser_had() {
    let r = rig().await;
    let As::Cookie(old) = r.person("Ada", "user").await else {
        unreachable!()
    };
    let (pending, query) = r.approve().await;
    let cookies = format!("__Host-sidelight={old}; __Host-sidelight-login={pending}");
    let res = r.callback(&cookies, &query).await;
    let (new, _) = res.cookie("__Host-sidelight").unwrap();
    assert_eq!(r.get(&As::Cookie(old), "/me").await.status, 401);
    assert_eq!(r.get(&As::Cookie(new), "/me").await.status, 200);
}

#[tokio::test]
async fn callbacks_that_do_not_belong_to_this_browser_are_refused() {
    let r = rig().await;
    let (pending, query) = r.approve().await;
    let (state, rest) = pending.split_once('.').unwrap();
    let cookie = |value: &str| format!("__Host-sidelight-login={value}");
    let other = cookie(&format!("{}.{rest}", random_id()));
    let old = pending.rsplit_once('.').unwrap().0;
    let old = cookie(&format!("{old}.{}", Utc::now().timestamp() - 601));
    let twice = format!("{0}; {0}", cookie(&pending));
    let good = cookie(&pending);
    let code = query.split('&').next().unwrap();
    for (cookies, query, error) in [
        ("", query.clone(), "expired"),
        (&twice, query.clone(), "expired"),
        (&old, query.clone(), "expired"),
        (&other, query.clone(), "failed"),
        (&cookie("nonsense"), query.clone(), "failed"),
        (&good, code.to_owned(), "failed"),
        (&good, format!("{query}&state={state}"), "failed"),
        (&good, format!("state={state}"), "failed"),
        (&good, format!("code=made-up&state={state}"), "failed"),
        (&good, format!("{query}&iss=https://else.example"), "failed"),
        (
            &good,
            format!("error=access_denied&state={state}"),
            "denied",
        ),
        (&good, "error=access_denied&state=x".to_owned(), "failed"),
        (
            &good,
            format!("error=temporarily_unavailable&state={state}"),
            "unavailable",
        ),
        (&good, format!("error=%0Aprivate&state={state}"), "failed"),
    ] {
        let res = r.callback(cookies, &query).await;
        assert_eq!(res.location(), format!("/signin?error={error}"), "{query}");
        assert!(res.cookie("__Host-sidelight").is_none());
    }
    // None of those used up the real one. A verifier from elsewhere does.
    let stolen = r.approve().await;
    let mine = r.approve().await.0;
    let mut parts: Vec<_> = stolen.0.split('.').collect();
    parts[2] = mine.split('.').nth(2).unwrap();
    let res = r.callback(&cookie(&parts.join(".")), &stolen.1).await;
    assert_eq!(res.location(), "/signin?error=failed");
    let res = r.callback(&good, &query).await;
    assert_eq!(res.location(), "/");
}

#[tokio::test]
async fn only_a_current_token_for_this_client_and_sign_in_is_accepted() {
    let r = rig().await;
    let now = Utc::now().timestamp();
    for claims in [
        json!({"nonce":"another"}),
        json!({"nonce":null}),
        json!({"aud":"another"}),
        json!({"aud":["store","another"]}),
        json!({"aud":["store","another"],"azp":"another"}),
        json!({"aud":["another","third"],"azp":"store"}),
        json!({"aud":["store","another"],"azp":"store","nonce":"another"}),
        json!({"azp":"another"}),
        json!({"iss":"https://else.example"}),
        json!({"exp":now - 1}),
        json!({"at_hash":"another"}),
        json!({"sub":null}),
    ] {
        assert_eq!(r.sign_in(claims.clone()).await.unwrap_err(), "failed");
        assert!(r.s.identity.as_ref().unwrap().lock().users.is_empty());
    }
    // `none` and HMAC with the client secret, though the metadata offers both.
    for signing in [Signing::Nothing, Signing::Secret] {
        r.idp.desk.lock().unwrap().signing = signing;
        assert_eq!(r.sign_in(json!({})).await.unwrap_err(), "failed");
    }
    r.idp.desk.lock().unwrap().signing = Signing::Key;
    // As ZITADEL does, which adds its project.
    for aud in [json!(["store"]), json!(["project", "store", "other"])] {
        r.sign_in(json!({"aud":aud,"azp":"store"})).await.unwrap();
    }
}

#[tokio::test]
async fn a_rotated_key_is_fetched_but_an_unpublished_one_never_works() {
    let r = rig().await;
    r.sign_in(json!({})).await.unwrap();
    {
        let mut desk = r.idp.desk.lock().unwrap();
        assert_eq!(desk.discoveries, 1);
        desk.signer = key("second");
        desk.kid = "second";
    }
    assert_eq!(r.sign_in(json!({})).await.unwrap_err(), "failed");
    {
        let mut desk = r.idp.desk.lock().unwrap();
        assert_eq!(desk.discoveries, 2);
        desk.published = json!([desk.signer.as_verification_key()]);
    }
    r.sign_in(json!({})).await.unwrap();
    // Also when the new key took the old one's name.
    {
        let mut desk = r.idp.desk.lock().unwrap();
        desk.signer = key("second");
        desk.published = json!([desk.signer.as_verification_key()]);
    }
    r.sign_in(json!({})).await.unwrap();
    assert_eq!(r.idp.desk.lock().unwrap().discoveries, 4);
}

#[tokio::test]
async fn keys_are_not_fetched_again_within_the_limit() {
    let mut r = rig().await;
    r.app = Router::new();
    let state = Arc::get_mut(&mut r.s).unwrap();
    state.identity.as_mut().unwrap().oidc.refetch = Duration::from_secs(60);
    r.app = routes(r.s.clone(), OWNER.into());
    r.sign_in(json!({})).await.unwrap();
    r.idp.desk.lock().unwrap().signer = key("first");
    for _ in 0..3 {
        assert_eq!(r.sign_in(json!({})).await.unwrap_err(), "failed");
    }
    assert_eq!(r.idp.desk.lock().unwrap().discoveries, 1);
}

#[tokio::test]
async fn common_signature_algorithms_are_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = settings("https://idp.example", tmp.path(), &[])
        .unwrap()
        .unwrap();
    let oidc = Oidc::new(settings).unwrap();
    let fixture: Value = serde_json::from_str(include_str!("signatures.json")).unwrap();
    for (alg, token) in fixture["tokens"].as_object().unwrap() {
        let token = token.as_str().unwrap();
        assert_eq!(
            oidc.check(&fixture["jwks"], token, "fixture-nonce"),
            Ok("fixture".into()),
            "{alg}"
        );
        assert!(oidc.check(&fixture["jwks"], token, "another").is_err());
        // The same signature over other claims.
        let mut parts: Vec<_> = token.split('.').collect();
        let claims = String::from_utf8(B64.decode(parts[1]).unwrap()).unwrap();
        let forged = B64.encode(claims.replace("\"fixture\"", "\"someone\""));
        assert_ne!(forged, parts[1]);
        parts[1] = &forged;
        let forged = parts.join(".");
        assert!(
            oidc.check(&fixture["jwks"], &forged, "fixture-nonce")
                .is_err()
        );
    }
}

#[tokio::test]
async fn groups_decide_the_role_and_come_from_the_token_or_userinfo() {
    let r = rig().await;
    let role = async |claims: Value| match r.sign_in(claims).await {
        Ok(who) => r.get(&who, "/me").await.json()["role"]
            .as_str()
            .unwrap()
            .to_owned(),
        Err(code) => code,
    };
    for (groups, expected) in [
        (json!(["admin"]), "admin"),
        (json!(["user", "admin"]), "admin"),
        (json!(["/user"]), "user"),
        (json!("user"), "user"),
        (
            json!(["Admin", "users", "//admin", "x/admin"]),
            "not_allowed",
        ),
        (json!([]), "not_allowed"),
        (json!([{"name":"admin"}, 1, null]), "not_allowed"),
        (json!({"admin":true}), "not_allowed"),
    ] {
        assert_eq!(role(json!({"sub":"x","groups":groups})).await, expected);
    }
    // Nobody is on record for a refused sign-in alone.
    r.sign_in(json!({"sub":"y","groups":[]})).await.unwrap_err();
    assert_eq!(r.s.identity.as_ref().unwrap().lock().users.len(), 1);

    let info = |v: Value| r.idp.desk.lock().unwrap().userinfo = v;
    let bare = json!({"groups":null,"name":null,"email":null});
    info(json!({"sub":"ada","groups":["admin"],"name":"Ada\u{202e}\n L.","email":"a@b.invalid"}));
    let who = r.sign_in(bare.clone()).await.unwrap();
    let me = r.get(&who, "/me").await.json();
    assert_eq!(me["role"], "admin");
    assert_eq!(me["user"]["name"], "Ada L.");
    assert_eq!(me["user"]["email"], "a@b.invalid");
    // The ID token's list wins, even an empty one.
    assert_eq!(role(json!({"groups":[]})).await, "not_allowed");
    info(json!({"sub":"someone-else","groups":["admin"]}));
    assert_eq!(role(bare.clone()).await, "failed");
    info(json!({"sub":"ada"}));
    assert_eq!(role(bare).await, "not_allowed");
}

#[tokio::test]
async fn a_provider_that_is_down_is_not_asked_by_every_visitor() {
    let r = rig().await;
    r.idp.desk.lock().unwrap().down = true;
    for _ in 0..2 {
        let res = r.get(&As::Nobody, "/auth/login").await;
        assert_eq!(res.location(), "/signin?error=unavailable");
    }
    // Back, but within the pause.
    r.idp.desk.lock().unwrap().down = false;
    r.get(&As::Nobody, "/auth/login").await;
    assert_eq!(r.idp.desk.lock().unwrap().discoveries, 0);
    // The owner token doesn't need the provider.
    let owner = As::Bearer(OWNER.into());
    assert_eq!(r.get(&owner, "/devices").await.status, 200);
}

#[tokio::test]
async fn settings_are_complete_or_the_server_does_not_start() {
    let tmp = tempfile::tempdir().unwrap();
    let read = |more: &[(&str, &str)]| settings("https://idp.example/realm", tmp.path(), more);
    let fine = read(&[
        ("SIDELIGHT_OIDC_SCOPES", ""),
        ("SIDELIGHT_OIDC_CA_FILE", " "),
    ]);
    assert!(fine.unwrap().is_some());
    let absent = tmp.path().join("absent");
    let empty = tmp.path().join("empty");
    fs::write(&empty, "\n").unwrap();
    let (absent, empty) = (absent.to_str().unwrap(), empty.to_str().unwrap());
    for (key, bad) in [
        ("ISSUER", "http://idp.example"),
        ("ISSUER", "https://idp.example?x"),
        ("ISSUER", "https://a:b@idp.example"),
        ("ISSUER", "idp.example"),
        // The rest is still set.
        ("ISSUER", ""),
        ("CLIENT_ID", ""),
        ("CLIENT_SECRET_FILE", absent),
        ("CLIENT_SECRET_FILE", empty),
        ("ADMIN_GROUPS", ","),
        ("SESSION_HOURS", "0"),
        ("SESSION_HOURS", "169"),
        ("SESSION_HOURS", "a day"),
        ("CA_FILE", absent),
        ("CA_FILE", empty),
    ] {
        let key = format!("SIDELIGHT_OIDC_{key}");
        assert!(read(&[(&key, bad)]).is_err(), "{key}={bad}");
    }
    for bad in [
        "",
        "http://store.example",
        "https://store.example/app",
        "https://store.example/?x",
        "store.example",
    ] {
        assert!(read(&[("SIDELIGHT_PUBLIC_URL", bad)]).is_err(), "{bad}");
    }
    assert!(Settings::read(|_| Ok(None)).unwrap().is_none());
    assert!(Settings::read(|_| Ok(Some(" ".into()))).unwrap().is_none());

    // Without HTTPS the cookie can't have the prefix, so only this machine may.
    let local = read(&[("SIDELIGHT_PUBLIC_URL", "http://localhost:8787/")]);
    let state = tmp.path().join("state");
    private_dir(&state).unwrap();
    let local = Identity::open(&state, local.unwrap().unwrap()).unwrap();
    assert_eq!(local.cookie_name(), "sidelight");
    let cookie = local.set_cookie("sidelight", "x", PENDING);
    assert!(!cookie.to_str().unwrap().contains("Secure"));
}

#[tokio::test]
async fn sessions_survive_a_restart_but_not_expiry_or_other_settings() {
    let r = rig().await;
    let As::Cookie(value) = r.person("Ada", "admin").await else {
        unreachable!()
    };
    let path = r.s.state.join("identity.json");
    let before = fs::read(&path).unwrap();
    let signed_in = |more: &[(&str, &str)]| {
        fs::write(&path, &before).unwrap();
        r.reopen(more).browser(&value).is_some()
    };
    assert!(signed_in(&[]));
    for more in [
        ("SIDELIGHT_OIDC_CLIENT_ID", "another"),
        ("SIDELIGHT_OIDC_ISSUER", "https://another.example"),
        ("SIDELIGHT_OIDC_ADMIN_GROUPS", "owners"),
        ("SIDELIGHT_OIDC_USER_GROUPS", "people"),
        ("SIDELIGHT_OIDC_GROUPS_CLAIM", "roles"),
    ] {
        assert!(!signed_in(&[more]), "{more:?}");
        // The people stay on record, as they can own devices.
        assert_eq!(r.reopen(&[more]).lock().users.len(), 1);
    }
    // A shorter lifetime counts from when the session began.
    let mut book: Value = serde_json::from_slice(&before).unwrap();
    book["sessions"][0]["createdAt"] = json!(Utc::now() - TimeDelta::hours(2));
    fs::write(&path, book.to_string()).unwrap();
    let hours = |n| r.reopen(&[("SIDELIGHT_OIDC_SESSION_HOURS", n)]);
    assert!(hours("3").browser(&value).is_some());
    assert!(hours("1").browser(&value).is_none());
    assert!(!fs::read_to_string(&path).unwrap().contains(&hash(&value)));
    fs::write(&path, "broken").unwrap();
    let settings = settings(&r.idp.issuer, r.tmp.path(), &[]).unwrap().unwrap();
    assert!(Identity::open(&r.s.state, settings).is_err());
}

#[tokio::test]
async fn sessions_end_by_expiry_sign_out_and_by_an_admin() {
    let r = rig().await;
    let identity = r.s.identity.as_ref().unwrap();
    let (first, second) = (r.person("Ada", "user").await, r.person("Ada", "user").await);
    let boss = r.person("Boss", "admin").await;
    let token = r.desktop(&first).await;
    assert_eq!(r.get(&token, "/me").await.status, 200);
    let out = r.send(&first, "POST", "/auth/logout", Value::Null).await;
    assert_eq!(out.status, 204);
    assert_eq!(out.cookie("__Host-sidelight").unwrap().0, "");
    assert_eq!(r.get(&first, "/me").await.status, 401);
    assert_eq!(r.get(&token, "/me").await.status, 401);
    assert_eq!(r.get(&second, "/me").await.status, 200);

    let token = r.desktop(&second).await;
    let id = r.id(&second).await;
    let users = async || r.get(&boss, "/users").await.json()["users"].clone();
    let rows = users().await;
    assert_eq!(rows[0]["name"], "Ada");
    assert_eq!(rows[0]["role"], "user");
    assert_eq!(rows[0]["signedIn"], true);
    assert_eq!(rows[0]["deviceCount"], 0);
    assert!(rows[0]["lastSignInAt"].is_string());
    let path = format!("/users/{id}/sessions");
    assert_eq!(
        r.send(&second, "DELETE", &path, Value::Null).await.status,
        403
    );
    assert_eq!(
        r.send(&boss, "DELETE", &path, Value::Null).await.status,
        204
    );
    assert_eq!(r.get(&second, "/me").await.status, 401);
    assert_eq!(r.get(&token, "/me").await.status, 401);
    assert_eq!(r.get(&boss, "/me").await.status, 200);
    assert_eq!(users().await[0]["signedIn"], false);
    assert!(r.reopen(&[]).lock().sessions.len() == 1);
    let nobody = format!("/users/{}/sessions", random_id());
    assert_eq!(
        r.send(&boss, "DELETE", &nobody, Value::Null).await.status,
        404
    );

    // A write that fails must not leave them signed in meanwhile.
    let third = r.person("Ada", "user").await;
    let kept = r.s.state.join("kept.json");
    fs::rename(&identity.path, &kept).unwrap();
    fs::create_dir(&identity.path).unwrap();
    assert_eq!(
        r.send(&boss, "DELETE", &path, Value::Null).await.status,
        503
    );
    assert_eq!(r.get(&third, "/me").await.status, 401);
    // Nor grant a session that was never stored.
    assert_eq!(r.sign_in(json!({})).await.unwrap_err(), "unavailable");
    fs::remove_dir(&identity.path).unwrap();

    for session in &mut identity.lock().sessions {
        session.expires_at = Utc::now();
    }
    assert_eq!(r.get(&boss, "/me").await.status, 401);
}

#[tokio::test]
async fn old_sessions_of_one_person_make_room_and_nobody_elses_do() {
    let r = rig().await;
    let other = r.person("Bob", "user").await;
    let first = r.person("Ada", "user").await;
    for _ in 0..MAX_SESSIONS {
        r.person("Ada", "user").await;
    }
    assert_eq!(r.get(&first, "/me").await.status, 401);
    assert_eq!(r.get(&other, "/me").await.status, 200);
    let count = r.s.identity.as_ref().unwrap().lock().sessions.len();
    assert_eq!(count, MAX_SESSIONS + 1);
}

#[tokio::test]
async fn a_desktop_token_is_brief_and_the_newest_of_its_session() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let res = r
        .send(&ada, "POST", "/auth/desktop-token", Value::Null)
        .await
        .json();
    let first = As::Bearer(res["token"].as_str().unwrap().into());
    let expires: DateTime<Utc> = res["expiresAt"].as_str().unwrap().parse().unwrap();
    let left = expires - Utc::now();
    assert!(left <= TimeDelta::hours(1) && left > TimeDelta::minutes(59));
    let second = r.desktop(&ada).await;
    assert_eq!(r.get(&first, "/me").await.status, 401);
    assert_eq!(r.get(&second, "/me").await.json()["role"], "user");
    // Neither it nor the owner token has a session to end or extend.
    for who in [&second, &As::Bearer(OWNER.into())] {
        for path in ["/auth/logout", "/auth/desktop-token"] {
            assert_eq!(r.send(who, "POST", path, Value::Null).await.status, 403);
        }
    }
    let identity = r.s.identity.as_ref().unwrap();
    let As::Bearer(token) = &second else {
        unreachable!()
    };
    assert!(!fs::read_to_string(&identity.path).unwrap().contains(token));
    // Never beyond the session that made it.
    let soon = Utc::now() + TimeDelta::minutes(5);
    identity.lock().sessions[0].expires_at = soon;
    let res = r
        .send(&ada, "POST", "/auth/desktop-token", Value::Null)
        .await
        .json();
    assert_eq!(res["expiresAt"], json!(soon));
    let last = As::Bearer(res["token"].as_str().unwrap().into());
    if let Some(token) = &mut identity.lock().sessions[0].desktop {
        token.expires_at = Utc::now();
    }
    assert_eq!(r.get(&last, "/me").await.status, 401);
    assert_eq!(r.get(&ada, "/me").await.status, 200);
}

/// HTTPS in front of a provider, with a certificate that is its own CA.
struct Front {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}
impl Front {
    /// Returns the certificate for the CA file.
    async fn open(port: u16, to: std::net::SocketAddr) -> (Self, String) {
        use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = cert.serialize_der().unwrap().into();
        let key = PrivatePkcs8KeyDer::from(cert.serialize_private_key_der());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der], key.into())
            .unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            // Dropped with the task, which ends every connection too.
            let mut open = tokio::task::JoinSet::new();
            loop {
                let (outer, _) = listener.accept().await.unwrap();
                let tls = tls.clone();
                open.spawn(async move {
                    let mut inner = tokio::net::TcpStream::connect(to).await.unwrap();
                    if let Ok(mut outer) = tls.accept(outer).await {
                        let _ = tokio::io::copy_bidirectional(&mut outer, &mut inner).await;
                    }
                });
            }
        });
        (Self { port, task }, cert.serialize_pem().unwrap())
    }
    async fn close(self) -> u16 {
        self.task.abort();
        let _ = self.task.await;
        self.port
    }
}

#[tokio::test]
async fn a_replaced_ca_file_counts_from_the_next_sign_in() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let inner = listener.local_addr().unwrap();
    let (front, first) = Front::open(0, inner).await;
    let idp = provider_at(listener, format!("https://localhost:{}", front.port));
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let ca = tmp.path().join("ca.pem");
    fs::write(
        &ca,
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    let setting = [("SIDELIGHT_OIDC_CA_FILE", ca.to_str().unwrap())];
    assert!(settings(&idp.issuer, tmp.path(), &setting).is_err());
    fs::write(&ca, &first).unwrap();
    let r = rig_for(idp.clone(), tmp, &setting).await;
    let sign_in = async || r.sign_in(json!({})).await;
    assert!(sign_in().await.is_ok());

    // The provider's certificate now comes from another CA.
    let (front, second) = Front::open(front.close().await, inner).await;
    assert_eq!(sign_in().await.unwrap_err(), "unavailable");
    fs::write(&ca, &second).unwrap();
    let signed_in = sign_in().await.unwrap();
    // As while the file is being replaced. It ends no session.
    for broken in ["", "not a certificate"] {
        fs::write(&ca, broken).unwrap();
        let res = r.get(&As::Nobody, "/auth/login").await;
        assert_eq!(res.location(), "/signin?error=unavailable");
    }
    fs::remove_file(&ca).unwrap();
    let res = r.get(&As::Nobody, "/auth/login").await;
    assert_eq!(res.location(), "/signin?error=unavailable");
    assert_eq!(r.get(&signed_in, "/me").await.status, 200);
    fs::write(&ca, &second).unwrap();
    let (pending, query) = r.approve().await;
    fs::write(&ca, "").unwrap();
    let cookie = format!("__Host-sidelight-login={pending}");
    let res = r.callback(&cookie, &query).await;
    assert_eq!(res.location(), "/signin?error=unavailable");
    fs::write(&ca, &second).unwrap();
    assert!(sign_in().await.is_ok());
    front.close().await;
}

#[tokio::test]
async fn the_log_says_which_setting_a_failed_sign_in_is_about() {
    let r = rig().await;
    let other = "the ID token is for another client";
    let many = "the ID token is also for others, and has no azp claim that names this client";
    for (claims, reason) in [
        (json!({"aud":"another"}), other),
        (json!({"azp":"another"}), other),
        (json!({"aud":["store","another"],"azp":"another"}), other),
        (json!({"aud":["store","another"]}), many),
    ] {
        r.idp.set(claims);
        let (pending, query) = r.approve().await;
        assert_eq!(r.reason(&pending, &query).await, reason);
    }
    r.idp.set(json!({}));
    for (error, reason) in [
        (
            "invalid_client",
            "the identity provider refused the client ID or secret",
        ),
        (
            "unauthorized_client",
            "the identity provider refused the client ID or secret",
        ),
        ("invalid_grant", "the identity provider refused the code"),
    ] {
        r.idp.desk.lock().unwrap().client_error = Some(error);
        let (pending, query) = r.approve().await;
        assert_eq!(r.reason(&pending, &query).await, reason, "{error}");
    }
    let (pending, _) = r.approve().await;
    let state = pending.split('.').next().unwrap();
    let query = format!("error=invalid_scope&state={state}");
    assert_eq!(
        r.reason(&pending, &query).await,
        "the identity provider refused a scope. Check SIDELIGHT_OIDC_SCOPES and the scopes this client may ask for"
    );
}

#[tokio::test]
async fn switching_accounts_asks_the_provider_to_sign_in_again() {
    let r = rig().await;
    let prompt = |res: &Reply| {
        let url = url::Url::parse(res.location()).unwrap();
        let mut all = url.query_pairs();
        all.find(|(key, _)| key == "prompt")
            .map(|(_, value)| value.into_owned())
    };
    let res = r.get(&As::Nobody, "/auth/login").await;
    assert_eq!(prompt(&res), None);
    let res = r.get(&As::Nobody, "/auth/login?switch=1").await;
    assert_eq!(prompt(&res).as_deref(), Some("login"));
    assert!(res.cookie("__Host-sidelight-login").is_some());
    for query in ["", "switch", "switch=0", "switch=1&x=1", "prompt=none"] {
        let res = r.get(&As::Nobody, &format!("/auth/login?{query}")).await;
        assert_eq!(res.status, 400, "{query}");
        assert!(res.cookie("__Host-sidelight-login").is_none());
    }
}

/// One stream of a pairing, through the real upgrade.
async fn relay(
    addr: std::net::SocketAddr,
    receiver: &tokio::net::UnixListener,
    who: &As,
) -> (tokio::net::TcpStream, tokio::net::UnixStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let As::Bearer(token) = who else {
        unreachable!()
    };
    let mut desktop = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "POST /api/v1/enrollment HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Bearer {token}\r\n\
         Connection: Upgrade\r\nUpgrade: sidelight-enrollment-v1\r\n\r\nhello"
    );
    desktop.write_all(request.as_bytes()).await.unwrap();
    let (mut socket, _) = receiver.accept().await.unwrap();
    let mut bytes = [0; 5];
    socket.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"hello");
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(desktop.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101 "));
    (desktop, socket)
}

/// The server on a port of its own, with the socket its pairing streams end at.
#[cfg(unix)]
async fn serving(
    r: &Rig,
) -> (
    tokio::net::UnixListener,
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
) {
    let receiver = tokio::net::UnixListener::bind(r.s.state.join("enroll.sock")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = r.app.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (receiver, addr, server)
}

#[cfg(unix)]
#[tokio::test]
async fn ending_a_session_closes_its_pairing_streams() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        time::timeout,
    };
    let r = rig().await;
    let (receiver, addr, server) = serving(&r).await;
    let chief = r.person("Chief", "admin").await;
    let mut kept = relay(addr, &receiver, &As::Bearer(OWNER.into())).await;
    for how in ["logout", "everywhere", "remove"] {
        let boss = r.person("Boss", "admin").await;
        let id = r.id(&boss).await;
        let desk = r.desktop(&boss).await;
        let (_desktop, mut socket) = relay(addr, &receiver, &desk).await;
        // A newer token takes over for new requests, not for this one.
        r.desktop(&boss).await;
        let open = timeout(Duration::from_millis(50), socket.read_u8()).await;
        assert!(open.is_err());
        let (who, method, path) = match how {
            "logout" => (&boss, "POST", "/auth/logout".to_owned()),
            "everywhere" => (&chief, "DELETE", format!("/users/{id}/sessions")),
            _ => (&chief, "DELETE", format!("/users/{id}")),
        };
        assert_eq!(r.send(who, method, &path, Value::Null).await.status, 204);
        let closed = timeout(Duration::from_secs(3), socket.read(&mut [0; 1])).await;
        assert_eq!(closed.expect(how).unwrap(), 0);
    }
    // Everyone else's goes on.
    kept.0.write_all(b"x").await.unwrap();
    assert_eq!(kept.1.read_u8().await.unwrap(), b'x');
    server.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn a_pairing_stream_closes_when_its_credential_runs_out() {
    use tokio::{io::AsyncReadExt, time::timeout};
    let r = rig().await;
    let (receiver, addr, server) = serving(&r).await;
    let mut kept = relay(addr, &receiver, &As::Bearer(OWNER.into())).await;
    for what in ["session", "token"] {
        let boss = r.person("Boss", "admin").await;
        let desk = r.desktop(&boss).await;
        {
            let mut book = r.s.identity.as_ref().unwrap().lock();
            let session = book.sessions.last_mut().unwrap();
            let soon = Utc::now() + TimeDelta::milliseconds(800);
            if what == "session" {
                session.expires_at = soon;
            } else {
                session.desktop.as_mut().unwrap().expires_at = soon;
            }
        }
        let (_desktop, mut socket) = relay(addr, &receiver, &desk).await;
        if what == "token" {
            // The newer one lasts longer, but that isn't what this came with.
            r.desktop(&boss).await;
        }
        let open = timeout(Duration::from_millis(50), socket.read_u8()).await;
        assert!(open.is_err(), "{what}");
        let closed = timeout(Duration::from_secs(3), socket.read(&mut [0; 1])).await;
        assert_eq!(closed.expect(what).unwrap(), 0);
    }
    let open = timeout(Duration::from_millis(50), kept.1.read_u8()).await;
    assert!(open.is_err());
    server.abort();
}
