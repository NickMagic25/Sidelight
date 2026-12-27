//! Linked computers: what their two tokens reach, how each is made, and what
//! ends them.
use super::*;
use crate::identity::links::{LIFE, MAX_LINKS};

const LINK_OPEN: &[&str] = &[
    "GET /me",
    "GET /capabilities",
    "GET /apps",
    "POST /apps",
    "GET /apps/{id}",
    "GET /apps/{id}/icon",
    "GET /apps/{id}/ipa",
    "GET /devices",
    "POST /accounts",
    "GET /operations",
    "POST /operations",
    "GET /operations/{id}",
    "PUT /installations/{id}",
    "DELETE /installations/{id}",
    "GET /links",
    "DELETE /links/{id}",
    "POST /auth/manage/token",
    "DELETE /auth/manage",
];
/// Closed to a linked computer even while it manages.
const NEVER: &[&str] = &[
    "POST /auth/logout",
    "POST /auth/desktop-token",
    "POST /auth/link/approve",
    "POST /auth/link/owner",
    "POST /auth/manage/owner",
];

struct Pair {
    verifier: String,
    challenge: String,
}
fn pair() -> Pair {
    let verifier = random_id();
    let challenge = B64.encode(Sha256::digest(&verifier));
    Pair {
        verifier,
        challenge,
    }
}
fn code(res: &Reply) -> String {
    res.json()["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .into()
}
struct Linked {
    id: String,
    bearer: As,
}
impl Rig {
    async fn approve_as(&self, who: &As, body: Value) -> Reply {
        self.send(who, "POST", "/auth/link/approve", body).await
    }
    /// Approves with this pair and returns the code.
    async fn code_for(&self, who: &As, mut body: Value, pair: &Pair) -> String {
        body["challenge"] = json!(pair.challenge);
        let res = self.approve_as(who, body).await;
        assert_eq!(res.status, 200, "{}", res.json());
        res.json()["code"].as_str().unwrap().into()
    }
    async fn redeem(&self, who: &As, path: &str, code: &str, verifier: &str) -> Reply {
        let body = json!({"code":code,"verifier":verifier});
        self.send(who, "POST", path, body).await
    }
    async fn link(&self, who: &As) -> Linked {
        let pair = pair();
        let ask = json!({"purpose":"link","name":"Ada’s Mac"});
        let code = self.code_for(who, ask, &pair).await;
        let res = self
            .redeem(&As::Nobody, "/auth/link/token", &code, &pair.verifier)
            .await;
        assert_eq!(res.status, 200, "{}", res.json());
        let body = res.json();
        Linked {
            id: body["id"].as_str().unwrap().into(),
            bearer: As::Bearer(body["token"].as_str().unwrap().into()),
        }
    }
    async fn manage(&self, who: &As, link: &Linked) -> As {
        let pair = pair();
        let ask = json!({"purpose":"manage","linkId":link.id});
        let code = self.code_for(who, ask, &pair).await;
        let path = "/auth/manage/token";
        let res = self.redeem(&link.bearer, path, &code, &pair.verifier).await;
        assert_eq!(res.status, 200, "{}", res.json());
        As::Bearer(res.json()["token"].as_str().unwrap().into())
    }
    async fn works(&self, who: &As) -> bool {
        self.get(who, "/me").await.status == 200
    }
    fn who(&self, bearer: &As) -> Caller {
        let As::Bearer(value) = bearer else {
            unreachable!()
        };
        let s = &self.s;
        s.links.caller(s.identity.as_ref(), value).unwrap()
    }
}

#[tokio::test]
async fn every_route_needs_management_unless_a_link_is_listed_for_it() {
    let r = rig().await;
    let mut ada = r.person("Ada", "user").await;
    let boss = r.person("Boss", "admin").await;
    let (user, admin) = (r.link(&ada).await, r.link(&boss).await);
    let user_manages = r.manage(&ada, &user).await;
    let mut admin_manages = r.manage(&boss, &admin).await;
    for (method, pattern) in access::contract() {
        let name = format!("{method} {pattern}");
        let mut path = pattern.clone();
        while let Some((before, rest)) = path.split_once('{') {
            path = format!("{before}{}{}", random_id(), rest.split_once('}').unwrap().1);
        }
        let ask = async |who: &As| {
            let res = r.send(who, &method, &path, Value::Null).await;
            assert_ne!(res.status, 401, "{name}");
            let said = serde_json::from_slice::<Value>(&res.body).unwrap_or_default();
            let said = said["error"]["code"].as_str().unwrap_or_default();
            match said {
                "manage_required" | "forbidden" => {
                    assert_eq!(res.status, 403);
                    said.to_owned()
                }
                _ => String::new(),
            }
        };
        let admins = ask(&ada).await == "forbidden" && name != "POST /auth/manage/token";
        let never = NEVER.contains(&name.as_str());
        let listed = LINK_OPEN.contains(&name.as_str());
        let expected = |link: bool, admin: bool| match () {
            () if never || admins && !admin => "forbidden",
            () if !link && name == "POST /auth/manage/token" => "forbidden",
            () if link && !listed => "manage_required",
            () => "",
        };
        if pattern == "/auth/manage" {
            // Only by the link itself, and only its own.
            assert_eq!(ask(&admin_manages).await, "forbidden");
            assert_eq!(ask(&boss).await, "forbidden");
            let held = r.who(&admin_manages);
            assert_eq!(ask(&user.bearer).await, "");
            assert!(r.works(&admin_manages).await && !r.works(&user_manages).await);
            assert_eq!(ask(&admin.bearer).await, "");
            assert!(!r.works(&admin_manages).await && !held.current(&r.s));
            assert!(r.works(&admin.bearer).await);
            admin_manages = r.manage(&boss, &admin).await;
            continue;
        }
        if pattern == "/auth/logout" {
            // Ada's own has just ended, and with it what she had approved.
            ada = r.person("Ada", "user").await;
            assert_eq!(ask(&user.bearer).await, "forbidden");
            assert_eq!(ask(&admin_manages).await, "forbidden");
            assert!(!r.works(&user_manages).await);
            assert!(r.works(&ada).await);
            continue;
        }
        assert_eq!(
            ask(&user.bearer).await,
            expected(true, false),
            "user {name}"
        );
        assert_eq!(
            ask(&admin.bearer).await,
            expected(true, true),
            "admin {name}"
        );
        assert_eq!(ask(&admin_manages).await, expected(false, true), "{name}");
    }
    // Nor is one that nobody documented, or another spelling.
    for (method, path) in [
        ("GET", "/new"),
        ("PATCH", "/devices"),
        ("GET", "/%64evices"),
    ] {
        let res = r.send(&admin.bearer, method, path, Value::Null).await;
        assert_eq!(code(&res), "manage_required", "{method} {path}");
    }
}

#[tokio::test]
async fn an_admins_link_is_not_an_admin_inside_the_shared_routes() {
    let h = access::house().await;
    let r = &h.r;
    let (user, admin) = (
        r.link(&h.people["ada"]).await,
        r.link(&h.people["boss"]).await,
    );
    let manages = r.manage(&h.people["boss"], &admin).await;
    let before = h.files();
    let file = random_id();
    let mut asks = Vec::new();
    for extra in [
        json!({"action":"export"}),
        json!({"confirmShareKey":true}),
        json!({"options":{"certificateId":file}}),
        json!({"options":{"entitlementsId":file,"singleProfile":true}}),
        json!({"options":{"iconId":file}}),
        json!({"options":{"tweaks":[file]}}),
        json!({"options":{"shareKey":false}}),
    ] {
        let base = json!({"deviceId":h.devices["boss"],"action":"install","appId":h.app});
        asks.push(("/operations", overlay(base, &extra)));
    }
    for body in [
        json!({"action":"accounts"}),
        json!({"action":"login","email":"x","password":"y"}),
        json!({"action":"code","challengeId":file,"code":"1"}),
        json!({"action":"sms","challengeId":file,"phoneId":"1"}),
        json!({"action":"cancel","challengeId":file}),
        json!({"action":"select","accountId":"x"}),
        json!({"action":"logout","accountId":"x"}),
        json!({"action":"teams","accountId":"x"}),
        json!({"action":"team","accountId":"x","teamId":"ABCDE12345"}),
        json!({"action":"certificates","accountId":"x"}),
        json!({"action":"revoke","accountId":"x","certificateId":"x","confirm":true}),
        json!({"action":"appIds","accountId":"x"}),
    ] {
        asks.push(("/accounts", body));
    }
    let _held = r.s.worker.try_acquire().unwrap();
    for (path, body) in asks {
        let res = r.send(&user.bearer, "POST", path, body.clone()).await;
        assert_eq!((res.status, &*code(&res)), (403, "forbidden"), "{body}");
        let res = r.send(&admin.bearer, "POST", path, body.clone()).await;
        assert_eq!(
            (res.status, &*code(&res)),
            (403, "manage_required"),
            "{body}"
        );
        let res = r.send(&manages, "POST", path, body.clone()).await;
        assert_ne!(res.status, 403, "{body}");
    }
    // What a link is for gets past, on its owner's devices alone.
    let look = |device: &str| json!({"action":"inventory","deviceId":h.devices[device]});
    for (who, own, other) in [(&user, "ada", "boss"), (&admin, "boss", "chief")] {
        let res = r.send(&who.bearer, "POST", "/accounts", look(own)).await;
        assert_eq!(res.json()["code"], "busy");
        let res = r.send(&who.bearer, "POST", "/accounts", look(other)).await;
        assert_eq!(res.json()["code"], "device_not_found");
        for (device, status) in [(own, 409), (other, 404)] {
            let plain = json!({"deviceId":h.devices[device],"action":"install","appId":h.app});
            let res = r.send(&who.bearer, "POST", "/operations", plain).await;
            assert_eq!(res.status, status);
        }
        let rows = r.get(&who.bearer, "/devices").await.json();
        let rows = rows["devices"].to_string();
        assert!(rows.contains(&h.devices[own]) && !rows.contains(&h.devices[other]));
    }
    assert_eq!(h.files(), before);
}

#[tokio::test]
async fn a_code_works_once_for_the_app_that_asked_and_only_for_its_purpose() {
    let r = rig().await;
    let about = r.get(&As::Nobody, "/auth/link").await;
    assert_eq!(about.json(), json!({"version":1,"mode":"oidc"}));
    let ada = r.person("Ada", "user").await;
    let bob = r.person("Bob", "user").await;
    let first = r.link(&ada).await;
    let second = r.link(&ada).await;
    let link = json!({"purpose":"link","name":"Mac"});
    let manage = json!({"purpose":"manage","linkId":first.id});
    let (to_link, to_manage) = ("/auth/link/token", "/auth/manage/token");
    let refused = |res: &Reply| res.status == 400 && code(res) == "code_invalid";

    // A wrong verifier, or the wrong place, uses it up too.
    for (ask, who, path, wrong) in [
        (&link, &As::Nobody, to_link, true),
        (&link, &first.bearer, to_manage, false),
        (&manage, &first.bearer, to_manage, true),
        (&manage, &second.bearer, to_manage, false),
        (&manage, &As::Nobody, to_link, false),
    ] {
        let pair = pair();
        let code = r.code_for(&ada, ask.clone(), &pair).await;
        let verifier = if wrong {
            random_id()
        } else {
            pair.verifier.clone()
        };
        assert!(refused(&r.redeem(who, path, &code, &verifier).await));
        let (who, path) = match ask["purpose"].as_str() {
            Some("link") => (&As::Nobody, to_link),
            _ => (&first.bearer, to_manage),
        };
        assert!(refused(&r.redeem(who, path, &code, &pair.verifier).await));
    }
    let good = pair();
    let once = r.code_for(&ada, link.clone(), &good).await;
    let res = r
        .send(&As::Nobody, "POST", to_link, json!({"code":once}))
        .await;
    assert!(refused(&res), "it was named, if with nothing to prove it");
    assert!(refused(
        &r.redeem(&As::Nobody, to_link, &once, &good.verifier).await
    ));
    let once = r.code_for(&ada, link.clone(), &good).await;
    let used = r.redeem(&As::Nobody, to_link, &once, &good.verifier).await;
    assert_eq!(used.status, 200);
    assert!(refused(
        &r.redeem(&As::Nobody, to_link, &once, &good.verifier).await
    ));

    // It runs out, and ends with the session that approved it.
    let late = r.code_for(&ada, link.clone(), &good).await;
    r.s.links.lock().codes.last_mut().unwrap().expires_at = Utc::now();
    assert!(refused(
        &r.redeem(&As::Nobody, to_link, &late, &good.verifier).await
    ));
    let gone = r.code_for(&ada, link.clone(), &good).await;
    let managing = r.code_for(&ada, manage.clone(), &good).await;
    r.send(&ada, "POST", "/auth/logout", Value::Null).await;
    assert!(refused(
        &r.redeem(&As::Nobody, to_link, &gone, &good.verifier).await
    ));
    let res = r
        .redeem(&first.bearer, to_manage, &managing, &good.verifier)
        .await;
    assert!(refused(&res));

    // Someone else's link looks like none at all.
    let ada = r.person("Ada", "user").await;
    for id in [first.id.clone(), random_id()] {
        let ask = json!({"purpose":"manage","linkId":id,"challenge":good.challenge});
        assert_eq!(r.approve_as(&bob, ask).await.status, 404);
    }
    // Only the page approves, and only what it could show.
    let whole = json!({"purpose":"link","name":"Mac","challenge":good.challenge});
    for who in [&r.desktop(&ada).await, &As::Bearer(OWNER.into())] {
        assert_eq!(r.approve_as(who, whole.clone()).await.status, 403);
    }
    let long = "é".repeat(61);
    for name in [
        "",
        " Mac",
        "a\nb",
        "a\u{202e}b",
        "a\u{2066}b",
        "a\u{200f}b",
        &long,
    ] {
        let ask = overlay(whole.clone(), &json!({"name":name}));
        assert_eq!(r.approve_as(&ada, ask).await.status, 400, "{name:?}");
    }
    for challenge in ["", &"a".repeat(42), &"+".repeat(43)] {
        let ask = overlay(whole.clone(), &json!({"challenge":challenge}));
        assert_eq!(r.approve_as(&ada, ask).await.status, 400);
    }
    // Family emoji are joined by an invisible character that is fine.
    let fine = overlay(whole, &json!({"name":"👨\u{200d}👩\u{200d}👧 Mac"}));
    assert_eq!(r.approve_as(&ada, fine).await.status, 200);

    // A few wait at once. The oldest makes room, and nobody else's does.
    let theirs = r.code_for(&bob, link.clone(), &good).await;
    let oldest = r.code_for(&ada, link.clone(), &good).await;
    for _ in 0..5 {
        r.code_for(&ada, link.clone(), &good).await;
    }
    assert!(refused(
        &r.redeem(&As::Nobody, to_link, &oldest, &good.verifier)
            .await
    ));
    let res = r
        .redeem(&As::Nobody, to_link, &theirs, &good.verifier)
        .await;
    assert_eq!(res.status, 200);

    for wrong in [
        json!({"verifier":7}),
        json!({"verifier":good.verifier,"more":1}),
    ] {
        let code = r.code_for(&ada, link.clone(), &good).await;
        let mut body = wrong.clone();
        body["code"] = json!(code);
        let res = r.send(&As::Nobody, "POST", to_link, body).await;
        assert!(refused(&res), "{wrong}");
        let res = r.redeem(&As::Nobody, to_link, &code, &good.verifier).await;
        assert!(refused(&res), "{wrong}");
    }
    let huge = json!({"code":"a".repeat(4096),"verifier":""});
    assert_eq!(r.send(&As::Nobody, "POST", to_link, huge).await.status, 400);
    for path in ["/auth/link/owner", "/auth/manage/owner"] {
        let res = r
            .send(&As::Bearer(OWNER.into()), "POST", path, json!({}))
            .await;
        assert_eq!((res.status, &*code(&res)), (403, "use_browser"));
    }
}

#[tokio::test]
async fn links_are_stored_as_hashes_and_only_their_owner_sees_them() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let bob = r.person("Bob", "user").await;
    let (first, second) = (r.link(&ada).await, r.link(&ada).await);
    let theirs = r.link(&bob).await;
    let manages = r.manage(&ada, &first).await;
    let saved = fs::read_to_string(r.s.state.join("links.json")).unwrap();
    for token in [&first.bearer, &manages] {
        let As::Bearer(token) = token else {
            unreachable!()
        };
        assert!(!saved.contains(token));
        assert_eq!(saved.contains(&hash(token)), token != bearer(&manages));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let info = fs::metadata(r.s.state.join("links.json")).unwrap();
        assert_eq!(info.permissions().mode() & 0o777, 0o600);
    }

    let rows = async |who: &As| r.get(who, "/links").await.json()["links"].clone();
    for (who, current) in [(&ada, None), (&first.bearer, Some(0)), (&manages, Some(0))] {
        let rows = rows(who).await;
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (&rows[0]["id"], &rows[1]["id"]),
            (&json!(first.id), &json!(second.id))
        );
        assert_eq!(rows[0]["name"], "Ada’s Mac");
        for (n, row) in rows.iter().enumerate() {
            let expected = (current == Some(n)).then_some(true);
            assert_eq!(row.get("current").and_then(Value::as_bool), expected);
            assert_eq!(row.get("lastUsedAt").is_some(), n == 0, "used so far");
            let at = |key: &str| row[key].as_str().unwrap().parse::<DateTime<Utc>>().unwrap();
            assert_eq!(at("expiresAt") - at("createdAt"), LIFE);
        }
    }
    let remove = async |who: &As, id: &str| {
        let res = r
            .send(who, "DELETE", &format!("/links/{id}"), Value::Null)
            .await;
        (res.status, (res.status != 204).then(|| code(&res)))
    };
    for id in [theirs.id.clone(), random_id()] {
        for who in [&ada, &first.bearer, &manages, &As::Bearer(OWNER.into())] {
            assert_eq!(remove(who, &id).await, (404, Some("not_found".into())));
        }
    }
    // A stolen link must not end the others.
    let other = remove(&first.bearer, &second.id).await;
    assert_eq!(other, (403, Some("manage_required".into())));
    assert_eq!(remove(&manages, &second.id).await.0, 204);
    assert!(!r.works(&second.bearer).await && r.works(&first.bearer).await);
    assert_eq!(remove(&first.bearer, &first.id).await.0, 204);
    assert!(!r.works(&first.bearer).await && !r.works(&manages).await);
    assert!(r.works(&theirs.bearer).await);

    // Eleven would be one too many. None goes to make room.
    let ada_links = async || rows(&ada).await.as_array().unwrap().len();
    for _ in 1..MAX_LINKS {
        r.link(&ada).await;
    }
    let (one, two) = (pair(), pair());
    let ask = json!({"purpose":"link","name":"Mac"});
    let a = r.code_for(&ada, ask.clone(), &one).await;
    let b = r.code_for(&ada, ask, &two).await;
    let path = "/auth/link/token";
    let last = r.redeem(&As::Nobody, path, &a, &one.verifier).await;
    assert_eq!(last.status, 200);
    let over = r.redeem(&As::Nobody, path, &b, &two.verifier).await;
    assert_eq!((over.status, &*code(&over)), (409, "too_many_links"));
    let ask = json!({"purpose":"link","name":"Mac","challenge":one.challenge});
    assert_eq!(code(&r.approve_as(&ada, ask).await), "too_many_links");
    assert_eq!(ada_links().await, MAX_LINKS);
    r.link(&bob).await;
}
fn bearer(who: &As) -> &String {
    let As::Bearer(value) = who else {
        unreachable!()
    };
    value
}

#[tokio::test]
async fn links_and_management_end_when_they_should() {
    let r = rig().await;
    let chief = r.person("Chief", "admin").await;
    let boss = r.person("Boss", "admin").await;
    let id = r.id(&boss).await;
    let link = r.link(&boss).await;
    let manages = r.manage(&boss, &link).await;
    let until = r.who(&manages).until.unwrap() - Utc::now();
    assert!(until <= TimeDelta::hours(1) && until > TimeDelta::minutes(59));
    let again = r.manage(&boss, &link).await;
    assert!(!r.works(&manages).await && r.works(&again).await);

    // Signing out ends the management approved there, not the link.
    r.send(&boss, "POST", "/auth/logout", Value::Null).await;
    assert!(!r.works(&again).await && r.works(&link.bearer).await);
    let users = async || r.get(&chief, "/users").await.json()["users"].clone();
    assert_eq!(users().await[0]["name"], "Boss");
    assert_eq!(users().await[0]["signedIn"], true);

    // Never beyond the session, nor the link.
    let boss = r.person("Boss", "admin").await;
    let soon = Utc::now() + TimeDelta::minutes(5);
    let identity = r.s.identity.as_ref().unwrap();
    identity.lock().sessions.last_mut().unwrap().expires_at = soon;
    let manages = r.manage(&boss, &link).await;
    assert_eq!(r.who(&manages).until, Some(soon));
    let sooner = soon - TimeDelta::minutes(1);
    r.s.links.lock().book.links[0].expires_at = sooner;
    assert_eq!(r.who(&manages).until, Some(sooner));

    // The lower role counts, at once. A later promotion doesn't raise it.
    let held = r.who(&manages);
    let sensitive = async |who: &As| r.get(who, "/users").await.status == 200;
    assert!(sensitive(&manages).await);
    r.person("Boss", "user").await;
    assert_eq!(r.get(&link.bearer, "/me").await.json()["role"], "user");
    assert!(!sensitive(&manages).await && !held.current(&r.s));
    let low = r.person("Boss", "user").await;
    let modest = r.link(&low).await;
    let boss = r.person("Boss", "admin").await;
    assert_eq!(r.get(&link.bearer, "/me").await.json()["role"], "admin");
    assert_eq!(r.get(&modest.bearer, "/me").await.json()["role"], "user");
    let manages = r.manage(&boss, &modest).await;
    assert!(!sensitive(&manages).await && r.works(&manages).await);

    r.s.links.lock().book.links[0].expires_at = Utc::now();
    assert!(!r.works(&link.bearer).await);
    for one in &mut r.s.links.lock().managing {
        one.expires_at = Utc::now();
    }
    assert!(!r.works(&manages).await && r.works(&modest.bearer).await);

    // Signing them out everywhere, even if storage then fails.
    let everywhere = format!("/users/{id}/sessions");
    let manages = r.manage(&boss, &modest).await;
    let path = r.s.state.join("links.json");
    fs::rename(&path, r.s.state.join("kept.json")).unwrap();
    fs::create_dir(&path).unwrap();
    let res = r.send(&chief, "DELETE", &everywhere, Value::Null).await;
    assert_eq!(res.status, 503);
    assert!(!r.works(&modest.bearer).await && !r.works(&manages).await);
    // Nor is one granted that couldn't be stored.
    let boss = r.person("Boss", "admin").await;
    let pair = pair();
    let ask = json!({"purpose":"link","name":"Mac"});
    let code = r.code_for(&boss, ask, &pair).await;
    let to = "/auth/link/token";
    let res = r.redeem(&As::Nobody, to, &code, &pair.verifier).await;
    assert_eq!(res.status, 503);
    assert!(r.s.links.lock().book.links.is_empty());
    fs::remove_dir(&path).unwrap();

    // A removal that wasn't stored isn't called done until it is.
    let link = r.link(&boss).await;
    let mine = format!("/links/{}", link.id);
    let kept = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    for _ in 0..2 {
        let res = r.send(&boss, "DELETE", &mine, Value::Null).await;
        assert_eq!(res.status, 503);
    }
    fs::remove_dir(&path).unwrap();
    fs::write(&path, &kept).unwrap();
    let res = r.send(&boss, "DELETE", &mine, Value::Null).await;
    assert_eq!(res.status, 404);
    assert!(!fs::read_to_string(&path).unwrap().contains(&link.id));

    // Removing them.
    let link = r.link(&boss).await;
    let res = r
        .send(&chief, "DELETE", &format!("/users/{id}"), Value::Null)
        .await;
    assert_eq!(res.status, 204);
    assert!(!r.works(&link.bearer).await);
    r.person("Boss", "admin").await;
    assert!(
        !r.works(&link.bearer).await,
        "nor does it come back with them"
    );
}

#[tokio::test]
async fn links_survive_a_restart_but_no_other_way_of_signing_in() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let link = r.link(&ada).await;
    let manages = r.manage(&ada, &link).await;
    let path = r.s.state.join("links.json");
    let before = fs::read(&path).unwrap();
    let people = fs::read(r.s.state.join("identity.json")).unwrap();
    let opened = |more: &[(&str, &str)], who: &As| {
        fs::write(&path, &before).unwrap();
        fs::write(r.s.state.join("identity.json"), &people).unwrap();
        let identity = r.reopen(more);
        let links = Links::open(&r.s.state, Some(&identity), OWNER).unwrap();
        links.caller(Some(&identity), bearer(who)).is_some()
    };
    assert!(opened(&[], &link.bearer));
    assert!(!opened(&[], &manages), "never written down");
    for more in [
        ("SIDELIGHT_OIDC_CLIENT_ID", "another"),
        ("SIDELIGHT_OIDC_ADMIN_GROUPS", "owners"),
        ("SIDELIGHT_OIDC_USER_GROUPS", "people"),
    ] {
        assert!(!opened(&[more], &link.bearer), "{more:?}");
    }
    fs::write(&path, &before).unwrap();
    let links = Links::open(&r.s.state, None, OWNER).unwrap();
    assert!(links.caller(None, bearer(&link.bearer)).is_none());
    // Someone who is gone from the record leaves none behind.
    fs::write(&path, &before).unwrap();
    let identity = r.reopen(&[]);
    identity.lock().users.clear();
    let links = Links::open(&r.s.state, Some(&identity), OWNER).unwrap();
    assert!(links.lock().book.links.is_empty());
    fs::write(&path, "broken").unwrap();
    assert!(Links::open(&r.s.state, Some(&identity), OWNER).is_err());
}

#[tokio::test]
async fn the_owner_token_links_and_unlocks_without_a_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let app = routes(s.clone(), OWNER.into());
    let send = async |auth: &str, method: &str, path: &str, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", HOST)
            .header("content-type", "application/json");
        if auth.starts_with("Basic") {
            req = req
                .header("origin", format!("https://{HOST}"))
                .header("x-sidelight-client", "web");
        }
        if !auth.is_empty() {
            req = req.header("authorization", auth);
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = to_bytes(res.into_body(), 1 << 16).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    };
    let owner = format!("Bearer {OWNER}");
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("sidelight:{OWNER}"));
    let basic = format!("Basic {basic}");
    let about = send("", "GET", "/auth/link", Value::Null).await;
    assert_eq!(about, (200, json!({"version":1,"mode":"token"})));
    for path in [
        "/auth/link/approve",
        "/auth/link/token",
        "/auth/manage/token",
    ] {
        assert_eq!(send(&owner, "POST", path, json!({})).await.0, 404, "{path}");
    }
    let name = json!({"name":"Mac"});
    assert_eq!(
        send("", "POST", "/auth/link/owner", name.clone()).await.0,
        401
    );
    // Only the token itself, not what a browser remembers of it.
    assert_eq!(
        send(&basic, "POST", "/auth/link/owner", name.clone())
            .await
            .0,
        403
    );
    let wrong = send(&owner, "POST", "/auth/link/owner", json!({"name":"a\nb"})).await;
    assert_eq!(wrong.0, 400);
    let (status, made) = send(&owner, "POST", "/auth/link/owner", name.clone()).await;
    assert_eq!(status, 200);
    let link = format!("Bearer {}", made["token"].as_str().unwrap());
    let me = send(&link, "GET", "/me", Value::Null).await.1;
    assert_eq!(me, json!({"mode":"token","role":"admin","user":null}));
    // The browser's own way in takes the owner token alone.
    let as_basic = base64::engine::general_purpose::STANDARD
        .encode(format!("sidelight:{}", made["token"].as_str().unwrap()));
    let as_basic = format!("Basic {as_basic}");
    assert_eq!(send(&as_basic, "GET", "/me", Value::Null).await.0, 401);

    for (method, path) in [
        ("GET", "/assets"),
        ("GET", "/sources"),
        ("GET", "/users"),
        ("POST", "/devices"),
        ("POST", "/setup"),
        ("POST", "/enrollment"),
    ] {
        let (status, said) = send(&link, method, path, json!({})).await;
        assert_eq!(
            (status, &said["error"]["code"]),
            (403, &json!("manage_required"))
        );
    }
    let unlock = json!({"linkId":made["id"]});
    let path = "/auth/manage/owner";
    assert_eq!(send(&link, "POST", path, unlock.clone()).await.0, 403);
    let nobody = json!({"linkId":random_id()});
    assert_eq!(send(&owner, "POST", path, nobody).await.0, 404);
    let (status, unlocked) = send(&owner, "POST", path, unlock.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(unlocked.as_object().unwrap().len(), 2);
    let manages = format!("Bearer {}", unlocked["token"].as_str().unwrap());
    assert_eq!(send(&manages, "GET", "/users", Value::Null).await.0, 200);
    // It can't prolong itself or make another.
    assert_eq!(send(&manages, "POST", path, unlock).await.0, 403);
    assert_eq!(
        send(&manages, "POST", "/auth/link/owner", name).await.0,
        403
    );

    let list = send(&basic, "GET", "/links", Value::Null).await.1;
    assert_eq!(list["links"][0]["name"], "Mac");
    let who = s.links.caller(None, &manages["Bearer ".len()..]).unwrap();
    assert!(who.current(&s));
    let gone = format!("/links/{}", made["id"].as_str().unwrap());
    let ended = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        send(&basic, "DELETE", &gone, Value::Null).await.0
    };
    let wait = tokio::time::timeout(Duration::from_secs(3), who.ended(&s));
    let (waited, removed) = tokio::join!(wait, ended);
    assert!(waited.is_ok() && removed == 204 && !who.current(&s));
    assert_eq!(send(&link, "GET", "/me", Value::Null).await.0, 401);
    assert_eq!(send(&manages, "GET", "/me", Value::Null).await.0, 401);

    // Another owner token ends them all.
    let links = Links::open(&s.state, None, OWNER).unwrap();
    links.lock().book.links.clear();
    let made = links.add_for_owner("Mac");
    assert!(
        Links::open(&s.state, None, OWNER)
            .unwrap()
            .caller(None, &made)
            .is_some()
    );
    let other = Links::open(&s.state, None, &random_id()).unwrap();
    assert!(other.caller(None, &made).is_none());
}

#[tokio::test]
async fn work_under_way_stops_with_its_link_or_management() {
    let r = rig().await;
    let boss = r.person("Boss", "admin").await;
    let chief = r.person("Chief", "admin").await;
    let id = r.id(&boss).await;
    for how in ["remove", "everywhere", "logout", "demoted", "expiry"] {
        let boss = r.person("Boss", "admin").await;
        let link = r.link(&boss).await;
        let manages = r.manage(&boss, &link).await;
        if how == "expiry" {
            let soon = Utc::now() + TimeDelta::milliseconds(300);
            r.s.links.lock().managing.last_mut().unwrap().expires_at = soon;
        }
        let (everyday, sensitive) = (r.who(&link.bearer), r.who(&manages));
        let still = sensitive.still(&r.s);
        assert!(still() && everyday.current(&r.s));
        let end = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let (who, method, path) = match how {
                "remove" => (&boss, "DELETE", format!("/links/{}", link.id)),
                "everywhere" => (&chief, "DELETE", format!("/users/{id}/sessions")),
                "logout" => (&boss, "POST", "/auth/logout".into()),
                "demoted" => return drop(r.person("Boss", "user").await),
                _ => return,
            };
            assert_eq!(r.send(who, method, &path, Value::Null).await.status, 204);
        };
        let wait = tokio::time::timeout(Duration::from_secs(3), sensitive.ended(&r.s));
        let (ended, ()) = tokio::join!(wait, end);
        assert!(ended.is_ok() && !still(), "{how}");
        let survives = matches!(how, "logout" | "expiry");
        assert_eq!(everyday.current(&r.s), survives, "{how}");
    }

    // An upload over a link that is removed while it waits for more.
    let boss = r.person("Boss", "admin").await;
    let link = r.link(&boss).await;
    let mut start = late::ipa("1.0");
    start.truncate(100);
    use futures::StreamExt;
    let parts =
        futures::stream::iter([Ok::<_, std::io::Error>(start)]).chain(futures::stream::pending());
    let req = Request::post("/api/v1/apps")
        .header("host", HOST)
        .header("authorization", format!("Bearer {}", bearer(&link.bearer)))
        .header("content-type", "application/octet-stream")
        .body(Body::from_stream(parts))
        .unwrap();
    let end = async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let path = format!("/links/{}", link.id);
        r.send(&boss, "DELETE", &path, Value::Null).await;
    };
    let sent = tokio::time::timeout(Duration::from_secs(3), r.raw(req));
    let (res, ()) = tokio::join!(sent, end);
    let res = res.expect("a stalled upload ends with its link");
    assert_eq!(res.status, 401);
    assert!(r.s.catalog.list().await.unwrap().is_empty());
}

/// The whole route, for which the server has to allow device changes. Run with
/// `SIDELIGHT_ALLOW_DEVICE_WRITES=1` for more than the first answer.
#[tokio::test]
async fn a_linked_computer_hands_over_an_app_the_server_does_not_manage_yet() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let link = r.link(&ada).await;
    let path = r.tmp.path().join("demo.ipa");
    fs::write(&path, late::ipa("1.0")).unwrap();
    let app = r.s.catalog.add(&path, || true).await.unwrap().id;
    let new = json!({"name":"Phone","platform":"ios"});
    let id = r.send(&ada, "POST", "/devices", new).await.json()["id"].clone();
    let dir = r.s.state.join("devices").join(id.as_str().unwrap());
    fs::write(dir.join("ipad.plist"), b"paired").unwrap();
    fs::write(dir.join("approved-server.json"), b"linked").unwrap();
    write_json(&dir.join("device-address.json"), &"100.64.1.12").unwrap();
    private_dir(&r.s.state.join("config/Sidelight")).unwrap();
    let accounts = json!({"selected_account":"a","accounts":{"a":{"team_id":"ABCDE12345"}}});
    write_json(&r.s.state.join("config/Sidelight/accounts.json"), &accounts).unwrap();
    let udid = "00008101-001A2B3C4D5E6F70";
    let ask = async |installed: &str| {
        let body = json!({"deviceId":id,"appId":app,"action":"install",
            "takeOver":{"installedBundleId":installed,"teamId":"ABCDE12345","udid":udid}});
        r.send(&link.bearer, "POST", "/operations", body).await
    };
    if !crate::enabled("SIDELIGHT_ALLOW_DEVICE_WRITES") {
        assert_eq!(code(&ask("org.example.demo").await), "device_unavailable");
        return;
    }
    let ledger = r.s.data.join("operations.json");
    // Managed as another app, under the identifier the desktop used.
    let managed = |bundle: &str, installed: &str| {
        let row = json!({"deviceId":id,"appId":random_id(),"bundleId":bundle,"autoRefresh":true,
            "installedBundleId":installed,"generation":"fixture"});
        write_json(&ledger, &json!({"operations":[],"installations":[row]})).unwrap();
    };
    for (bundle, installed) in [
        ("org.example.other", "org.example.Demo.ABCDE12345"),
        ("org.example.demo", "org.example.elsewhere"),
    ] {
        managed(bundle, installed);
        let res = ask("org.example.demo.ABCDE12345").await;
        assert_eq!(
            (res.status, &*code(&res)),
            (409, "already_managed"),
            "{bundle}"
        );
    }
    managed("org.example.other", "org.example.other");
    let res = ask("org.example.demo.ABCDE12345").await;
    assert_eq!(res.status, 202, "{}", res.json());
    assert!(
        fs::read_to_string(&ledger).unwrap().contains(udid),
        "for the worker"
    );
    let list = r.get(&link.bearer, "/operations").await;
    for reply in [res, list] {
        assert!(!String::from_utf8_lossy(&reply.body).contains(udid));
    }

    // The same handover again, as after a lost answer: the operation there is, and never a second one.
    managed("org.example.other", "org.example.other");
    let transfer = "ab".repeat(32);
    let again = async |id: &Value, app: &str, transfer: &str| {
        let body = json!({"deviceId":id,"appId":app,"action":"install","takeOver":{"transferId":transfer,
            "installedBundleId":"org.example.demo.ABCDE12345","teamId":"ABCDE12345","udid":udid}});
        r.send(&link.bearer, "POST", "/operations", body).await
    };
    let first = again(&id, &app, &transfer).await;
    assert_eq!(first.status, 202, "{}", first.json());
    assert_eq!(first.json()["transferId"], json!(transfer));
    let second = again(&id, &app, &transfer).await;
    assert_eq!(second.status, 202, "not busy with itself");
    assert_eq!(first.json()["id"], second.json()["id"]);
    let list = r.get(&link.bearer, "/operations").await.json();
    assert_eq!(list["operations"].as_array().unwrap().len(), 1);
    // Under the same ID, but for something else: that answer would be about another request.
    let given = json!({"transferId":transfer,"installedBundleId":"org.example.demo.ABCDE12345",
        "teamId":"ABCDE12345","udid":udid});
    let differs = async |field: &str, value: Value| {
        let mut body = json!({"deviceId":id,"appId":app,"action":"install","takeOver":given});
        match body.pointer_mut(field) {
            Some(place) => *place = value,
            None => body[&field[1..]] = value,
        }
        r.send(&link.bearer, "POST", "/operations", body).await
    };
    for (field, value) in [
        ("/appId", json!(random_id())),
        ("/options", json!({"gameMode":true})),
        ("/autoRefresh", json!(false)),
        (
            "/takeOver/installedBundleId",
            json!("org.example.more.ABCDE12345"),
        ),
        ("/takeOver/teamId", json!("ABCDE54321")),
        ("/takeOver/udid", json!("00008110-000000000000000F")),
    ] {
        let refused = differs(field, value).await;
        assert_eq!(refused.status, 409, "{field}");
        assert_eq!(code(&refused), "transfer_conflict", "{field}");
    }
    assert_eq!(differs("/options", json!({})).await.status, 202);
    // A new one, while that runs.
    let other = again(&id, &app, &"cd".repeat(32)).await;
    assert_eq!(code(&other), "busy");
    assert_eq!(again(&id, &app, "short").await.status, 400);

    // Once it's over the device's ID isn't kept, and the answers are the same: with the app there, removed from the server
    // since, refused, or with the operation out of an older server's history.
    let read = || -> Value { serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap() };
    let mut done = read();
    let op = &mut done["operations"][0];
    op.as_object_mut().unwrap().remove("takeOver");
    (op["status"], op["code"]) = (json!("succeeded"), json!("installed"));
    let put = json!({"deviceId":id,"appId":app,"bundleId":"org.example.demo","autoRefresh":true,"generation":"fixture",
        "installedBundleId":"org.example.demo.ABCDE12345","transferId":transfer,
        "transferRequest":op["transferRequest"]});
    let mut refused = done.clone();
    refused["operations"][0]["status"] = json!("needs_attention");
    let removed = done.clone();
    done["installations"] = json!([put]);
    let mut pruned = done.clone();
    pruned["operations"] = json!([]);
    for (what, state) in [
        ("done", done),
        ("removed", removed),
        ("refused", refused),
        ("pruned", pruned),
    ] {
        write_json(&ledger, &state).unwrap();
        assert!(!fs::read_to_string(&ledger).unwrap().contains(udid));
        for (field, value) in [
            ("/appId", json!(random_id())),
            ("/options", json!({"gameMode":true})),
            ("/autoRefresh", json!(false)),
            (
                "/takeOver/installedBundleId",
                json!("org.example.more.ABCDE12345"),
            ),
            ("/takeOver/teamId", json!("ABCDE54321")),
            ("/takeOver/udid", json!("00008110-000000000000000F")),
        ] {
            let other = differs(field, value).await;
            assert_eq!(code(&other), "transfer_conflict", "{what}: {field}");
        }
        let same = again(&id, &app, &transfer).await;
        match what {
            "pruned" => assert_eq!(code(&same), "already_managed"),
            _ => assert_eq!(same.json()["id"], first.json()["id"], "{what}"),
        }
        assert_eq!(read(), state, "{what}: nothing was asked of the device");
    }
}
