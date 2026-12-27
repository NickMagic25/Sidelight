use super::*;

/// Two users and two admins with a device each, and one that nobody owns. Each
/// has an app, a finished operation and automatic updates from one source.
pub(super) struct House {
    pub r: Rig,
    pub people: HashMap<&'static str, As>,
    pub devices: HashMap<&'static str, String>,
    operations: HashMap<&'static str, String>,
    pub app: String,
    source: String,
}
const EVERYONE: [&str; 5] = ["ada", "bob", "boss", "chief", "token"];
const DEVICES: [&str; 5] = ["ada", "bob", "boss", "chief", "nobody"];

pub(super) async fn house() -> House {
    let r = rig().await;
    let mut people = HashMap::from([("token", As::Bearer(OWNER.into()))]);
    for (name, group) in [
        ("ada", "user"),
        ("bob", "user"),
        ("boss", "admin"),
        ("chief", "admin"),
    ] {
        people.insert(name, r.person(name, group).await);
    }
    let (mut devices, mut operations) = (HashMap::new(), HashMap::new());
    let (app, source) = (random_id(), random_id());
    let (mut slots, mut jobs, mut installs) = (Vec::new(), Vec::new(), Vec::new());
    let (mut bindings, mut updates) = (json!({}), json!({}));
    for name in DEVICES {
        let (id, operation) = (random_id(), random_id());
        let mut slot = json!({"id":id,"name":format!("TV of {name}"),"platform":"tvos"});
        if let Some(who) = people.get(name) {
            slot["owner"] = json!(r.id(who).await);
        }
        slots.push(slot);
        private_dir(&r.s.state.join("devices").join(&id)).unwrap();
        jobs.push(
            json!({"id":operation,"action":"install","deviceId":id,"appId":app,
                "bundleId":"org.example.app","status":"succeeded","createdAt":Utc::now(),
                "automatic":false,"autoRefresh":true}),
        );
        installs.push(
            json!({"deviceId":id,"appId":app,"bundleId":"org.example.app","autoRefresh":true,
                "installedBundleId":"org.example.app","generation":"fixture"}),
        );
        bindings[&id] = json!("fixture");
        updates[&id] = json!("update_waiting");
        devices.insert(name, id);
        operations.insert(name, operation);
    }
    write_json(&r.s.state.join("devices.json"), &slots).unwrap();
    write_json(
        &r.s.data.join("operations.json"),
        &json!({"operations":jobs,"installations":installs}),
    )
    .unwrap();
    write_json(
        &r.s.data.join("sources.json"),
        &json!([{"id":source,"url":"https://download.example/feed.json","kind":"feed",
            "key":random_id(),"name":"App","bundleId":"org.example.app","version":"1.0",
            "appId":app,"checkedAt":Utc::now(),"code":"imported","updates":updates,
            "selector":"org.example.app","autoUpdate":true,"bindings":bindings,
            "includePrereleases":false,"prerelease":false}]),
    )
    .unwrap();
    House {
        r,
        people,
        devices,
        operations,
        app,
        source,
    }
}
impl House {
    pub fn files(&self) -> [Value; 3] {
        let s = &self.r.s;
        [
            s.state.join("devices.json"),
            s.data.join("operations.json"),
            s.data.join("sources.json"),
        ]
        .map(|path| serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
    }
    async fn ids(&self, who: &str) -> Vec<String> {
        let rows = self.r.get(&self.people[who], "/devices").await.json();
        let rows = rows["devices"].as_array().unwrap().iter();
        rows.map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }
    async fn send(&self, who: &str, method: &str, path: &str, body: Value) -> Reply {
        self.r.send(&self.people[who], method, path, body).await
    }
}
/// The rule, written out again: admins get only what nobody owns on top.
fn sees(who: &str, device: &str) -> bool {
    who == device || device == "nobody" && matches!(who, "boss" | "chief" | "token")
}

/// Every operation in the published contract but the public ones.
pub(super) fn contract() -> Vec<(String, String)> {
    let schema: Value = serde_json::from_str(include_str!("../../../openapi.json")).unwrap();
    let mut all = Vec::new();
    for (path, item) in schema["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            if matches!(method.as_str(), "get" | "post" | "put" | "delete" | "patch")
                && !matches!(
                    path.as_str(),
                    "/healthz"
                        | "/openapi.json"
                        | "/auth/login"
                        | "/auth/callback"
                        | "/auth/link"
                        | "/auth/link/token"
                )
            {
                all.push((method.to_uppercase(), path.replace("{deviceId}", "{id}")));
            }
        }
    }
    assert!(all.len() > 30);
    all
}
/// Written out again on purpose: opening a route to users has to be decided twice.
const OPEN: &[&str] = &[
    "GET /session",
    "GET /me",
    "POST /auth/logout",
    "POST /auth/desktop-token",
    "POST /auth/link/approve",
    "POST /auth/manage/token",
    "DELETE /auth/manage",
    "GET /links",
    "DELETE /links/{id}",
    "GET /capabilities",
    "GET /apps",
    "GET /apps/{id}",
    "GET /apps/{id}/icon",
    "GET /devices",
    "POST /devices",
    "DELETE /devices/{id}",
    "POST /devices/{id}/tv-setup",
    "POST /devices/{id}/tv-pairing",
    "POST /setup",
    "POST /enrollment",
    "POST /accounts",
    "GET /operations",
    "POST /operations",
    "GET /operations/{id}",
    "PUT /installations/{id}",
    "DELETE /installations/{id}",
];
const DESKTOP_OPEN: &[&str] = &[
    "GET /me",
    "GET /capabilities",
    "GET /devices",
    "POST /devices/{id}/tv-pairing",
    "POST /setup",
    "POST /enrollment",
];

#[tokio::test]
async fn every_documented_route_is_closed_to_users_unless_listed() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let boss = r.person("Boss", "admin").await;
    let owner = As::Bearer(OWNER.into());
    let routes = contract();
    for open in OPEN {
        let (method, path) = open.split_once(' ').unwrap();
        assert!(routes.contains(&(method.into(), path.into())), "{open}");
    }
    // Closed because they are missing from that list, not from the contract.
    for closed in [
        "GET /users",
        "DELETE /users/{id}",
        "DELETE /users/{id}/sessions",
        "PUT /devices/{id}/owner",
        "GET /sources",
        "POST /sources",
        "GET /operations/{id}/ipa",
    ] {
        let (method, path) = closed.split_once(' ').unwrap();
        assert!(routes.contains(&(method.into(), path.into())), "{closed}");
        assert!(!OPEN.contains(&closed));
    }
    let denied = |res: &Reply| {
        res.status == 403
            && res.json()["error"]["message"] == "Only an admin of this server can do this."
    };
    for (method, pattern) in &routes {
        let name = format!("{method} {pattern}");
        let mut path = pattern.clone();
        while let Some((before, rest)) = path.split_once('{') {
            path = format!("{before}{}{}", random_id(), rest.split_once('}').unwrap().1);
        }
        let res = r.get(&As::Nobody, &path).await;
        assert_eq!(res.status, 401, "{name}");
        assert_eq!(res.headers["www-authenticate"], "Bearer");
        // Ending these sessions would end the test.
        if pattern == "/auth/logout" {
            continue;
        }
        for (who, open) in [
            (&ada, OPEN.contains(&name.as_str())),
            (&boss, true),
            (&owner, true),
        ] {
            let res = r.send(who, method, &path, Value::Null).await;
            assert_eq!(denied(&res), !open, "{name} {who:?} {}", res.status);
        }
        // Made here, as asking for one replaced the session's last.
        for who in [&r.desktop(&ada).await, &r.desktop(&boss).await] {
            let res = r.send(who, method, &path, Value::Null).await;
            let open = DESKTOP_OPEN.contains(&name.as_str());
            assert_eq!(denied(&res), !open, "desktop {name} {}", res.status);
        }
    }
    // Neither a route nobody documented nor a different spelling of one is open.
    let user = r.s.identity.as_ref().unwrap();
    let As::Cookie(value) = &ada else {
        unreachable!()
    };
    assert_eq!(user.browser(value).unwrap().role, Role::User);
    for (method, path) in [
        ("GET", "/new"),
        ("PATCH", "/devices"),
        ("GET", "/devices/"),
        ("GET", "/%64evices"),
        ("OPTIONS", "/users"),
        ("HEAD", "/users"),
    ] {
        let res = r.send(&ada, method, path, Value::Null).await;
        assert_eq!(res.status, 403, "{method} {path}");
    }
}

/// Every request that can name a device, with ID in its place.
fn asks(h: &House) -> Vec<(&'static str, String, Value)> {
    let (app, ticket) = (&h.app, random_id());
    let mut asks = Vec::new();
    for mut body in [
        json!({"action":"status"}),
        json!({"action":"status","setupId":ticket}),
        json!({"action":"cancel","setupId":ticket}),
        json!({"action":"receive","host":HOST}),
        json!({"action":"link"}),
        json!({"action":"probe","address":"100.64.0.9"}),
    ] {
        body["deviceId"] = json!("ID");
        asks.push(("POST", "/setup".into(), body));
    }
    for action in ["install", "refresh", "update", "export"] {
        let body = json!({"deviceId":"ID","action":action,"appId":app});
        asks.push(("POST", "/operations".into(), body));
    }
    for action in ["discover", "pair", "status", "cancel"] {
        let body = json!({"action":action});
        asks.push(("POST", "/devices/ID/tv-setup".into(), body));
    }
    for on in [true, false] {
        let body = json!({"autoRefresh":on});
        asks.push(("PUT", format!("/installations/{app}?deviceId=ID"), body));
        let body = json!({"action":"autoUpdate","id":h.source,"autoUpdate":on,"deviceId":"ID"});
        asks.push(("POST", "/sources".into(), body));
    }
    asks.extend([
        ("DELETE", "/devices/ID".into(), Value::Null),
        ("POST", "/devices/ID/tv-pairing".into(), json!({"x":1})),
        ("PUT", "/devices/ID/owner".into(), json!({"userId":"ME"})),
        ("PUT", "/devices/ID/owner".into(), json!({"userId":ticket})),
        (
            "POST",
            "/accounts".into(),
            json!({"action":"inventory","deviceId":"ID"}),
        ),
        (
            "DELETE",
            format!("/installations/{app}?deviceId=ID"),
            Value::Null,
        ),
    ]);
    asks
}

#[tokio::test]
async fn a_foreign_device_looks_exactly_like_a_missing_one() {
    let h = house().await;
    let before = h.files();
    let missing = random_id();
    for who in EVERYONE {
        let me = match who {
            "token" => random_id(),
            _ => h.r.id(&h.people[who]).await,
        };
        let send = async |method: &str, path: &str, body: &Value, id: &str| {
            let body = body.to_string().replace("ID", id).replace("ME", &me);
            let body = serde_json::from_str(&body).unwrap();
            let res = h.send(who, method, &path.replace("ID", id), body).await;
            (res.status, res.headers, res.body)
        };
        // Also while something else is running, when everyone hears that it's busy.
        for busy in [false, true] {
            let _held = busy.then(|| h.r.s.worker.try_acquire().unwrap());
            for (method, path, body) in asks(&h) {
                let absent = send(method, &path, &body, &missing).await;
                for name in DEVICES.into_iter().filter(|name| !sees(who, name)) {
                    let foreign = send(method, &path, &body, &h.devices[name]).await;
                    assert_eq!(foreign, absent, "{who} {name} {method} {path} {body}");
                }
            }
        }
        for path in ["/operations/ID", "/operations/ID/ipa"] {
            let absent = send("GET", path, &Value::Null, &missing).await;
            assert!(matches!(absent.0, 403 | 404));
            for name in DEVICES.into_iter().filter(|name| !sees(who, name)) {
                let foreign = send("GET", path, &Value::Null, &h.operations[name]).await;
                assert_eq!(foreign, absent, "{who} {name} {path}");
            }
        }
    }
    assert_eq!(h.files(), before);

    // The same requests do find a device the caller may see. The worker is
    // held, so that none of them can start or change anything.
    let _held = h.r.s.worker.try_acquire().unwrap();
    for (who, name) in [("ada", "ada"), ("chief", "chief"), ("boss", "nobody")] {
        for (method, path, body) in [
            ("POST", "/setup", json!({"action":"status","deviceId":"ID"})),
            ("DELETE", "/devices/ID", Value::Null),
        ] {
            let send = async |id: &str| {
                let body = serde_json::from_str(&body.to_string().replace("ID", id)).unwrap();
                let res = h.send(who, method, &path.replace("ID", id), body).await;
                (res.status, res.body)
            };
            let (found, absent) = (send(&h.devices[name]).await, send(&missing).await);
            assert_ne!(found, absent, "{who} {method} {path}");
        }
    }
}

#[tokio::test]
async fn nothing_anyone_can_read_names_a_foreign_device() {
    let h = house().await;
    let mut reads: Vec<_> = contract()
        .into_iter()
        .filter(|(method, path)| method == "GET" && !path.contains('{'))
        .map(|(_, path)| ("GET", path, Value::Null))
        .collect();
    assert!(reads.iter().any(|(_, path, _)| path == "/sources"));
    for on in [true, false] {
        // No device named: only the caller's own may be the one that is meant.
        let body = json!({"action":"autoUpdate","id":h.source,"autoUpdate":on});
        reads.push(("POST", "/sources".into(), body));
    }
    let check = json!({"action":"accounts"});
    reads.push(("POST", "/accounts".into(), check));
    reads.push(("POST", "/setup".into(), json!({"action":"status"})));
    for who in EVERYONE {
        for (method, path, body) in &reads {
            let res = h.send(who, method, path, body.clone()).await;
            let text = String::from_utf8(res.body).unwrap();
            for name in DEVICES {
                let shown = text.contains(&h.devices[name])
                    || text.contains(&h.operations[name])
                    || text.contains(&format!("TV of {name}"));
                assert!(!shown || sees(who, name), "{who} {name} {method} {path}");
            }
        }
        let expected: Vec<_> = DEVICES
            .into_iter()
            .filter(|name| sees(who, name))
            .map(|name| h.devices[name].clone())
            .collect();
        assert_eq!(h.ids(who).await, expected, "{who}");
        let ledger = h.send(who, "GET", "/operations", Value::Null).await.json();
        for part in ["operations", "installations"] {
            assert_eq!(ledger[part].as_array().unwrap().len(), expected.len());
        }
    }
}

#[tokio::test]
async fn sources_speak_only_of_the_callers_devices() {
    let h = house().await;
    let d = &h.devices;
    let list = async |who: &str| {
        let all = h.send(who, "GET", "/sources", Value::Null).await.json();
        let row = all["sources"][0].clone();
        let mut on: Vec<_> = row["autoUpdateDevices"].as_array().unwrap().clone();
        on.sort_by_key(|id| id.to_string());
        assert_eq!(row["autoUpdate"], !on.is_empty());
        (json!(on), row["code"].clone())
    };
    let both = |a: &str, b: &str| {
        let mut ids = [d[a].clone(), d[b].clone()];
        ids.sort();
        json!(ids)
    };
    let waiting = json!("update_waiting");
    assert_eq!(
        list("boss").await,
        (both("boss", "nobody"), waiting.clone())
    );
    assert_eq!(
        list("chief").await,
        (both("chief", "nobody"), waiting.clone())
    );
    assert_eq!(list("token").await, (json!([d["nobody"]]), waiting.clone()));

    let off = json!({"action":"autoUpdate","id":h.source,"autoUpdate":false});
    // Two of theirs take updates, so which one is still a question.
    let res = h.send("boss", "POST", "/sources", off.clone()).await;
    assert_eq!(res.status, 409);
    let mut hall = off.clone();
    hall["deviceId"] = json!(d["nobody"]);
    assert_eq!(h.send("boss", "POST", "/sources", hall).await.status, 200);
    // Now it can only be the one, whatever others have on.
    let res = h.send("boss", "POST", "/sources", off.clone()).await;
    assert_eq!(res.json()["source"]["autoUpdateDevices"], json!([]));
    // Nothing of theirs is left, and nothing says that others' are.
    assert_eq!(list("boss").await, (json!([]), json!("imported")));
    assert_eq!(list("token").await, (json!([]), json!("imported")));
    assert_eq!(h.send("boss", "POST", "/sources", off).await.status, 200);
    assert_eq!(list("chief").await, (json!([d["chief"]]), waiting));
    let left = h.files()[2][0]["bindings"].as_object().unwrap().len();
    assert_eq!(left, 3);

    // Which installation to update by itself, without a device named.
    let (s, app) = (&h.r.s, h.app.as_str());
    let As::Cookie(value) = &h.people["ada"] else {
        unreachable!()
    };
    let ada = s.identity.as_ref().unwrap().browser(value).unwrap();
    let only = crate::ops::source_device(s, &ada, "", app).await;
    assert_eq!(only, Ok(Some(d["ada"].clone())));
    let any = crate::ops::source_device(s, &SYSTEM, "", app).await;
    assert_eq!(any, Ok(None));

    // The library is shared: no longer following ends it for everyone.
    let stop = json!({"action":"remove","id":h.source});
    assert_eq!(h.send("boss", "POST", "/sources", stop).await.status, 204);
    assert_eq!(h.files()[2], json!([]));
}

#[tokio::test]
async fn people_manage_their_own_devices_and_admins_unowned_ones_too() {
    let h = house().await;
    let d = &h.devices;
    let rows = h.send("boss", "GET", "/devices", Value::Null).await.json();
    assert!(rows["devices"][0].get("unowned").is_none());
    assert_eq!(rows["devices"][1]["unowned"], true);
    assert!(rows["devices"][1].get("owner").is_none());
    let mine = h.send("ada", "GET", "/devices", Value::Null).await.json();
    assert!(mine["devices"][0].get("unowned").is_none());
    let own = format!("/operations/{}", h.operations["ada"]);
    assert_eq!(h.send("ada", "GET", &own, Value::Null).await.status, 200);

    // No device named: the only one of the caller's, not of the server's.
    let status = json!({"action":"status"});
    let setup = async |who: &str| h.send(who, "POST", "/setup", status.clone()).await.json();
    assert_eq!(setup("ada").await["status"], "ok");
    assert_eq!(setup("token").await["status"], "ok");
    assert_eq!(setup("boss").await["code"], "device_not_found");
    let new = |name: &str| json!({"name":name,"platform":"ios"});
    let res = h.send("ada", "POST", "/devices", new("Phone")).await;
    assert_eq!(res.status, 201);
    let phone = res.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(setup("ada").await["code"], "device_not_found");
    assert_eq!(h.ids("ada").await, [d["ada"].clone(), phone.clone()]);

    // The same name is taken only for the same person.
    let res = h.send("ada", "POST", "/devices", new("phone")).await;
    assert_eq!(res.json()["error"]["code"], "name_in_use");
    for who in ["bob", "boss", "token"] {
        let res = h.send(who, "POST", "/devices", new("Phone")).await;
        assert_eq!(res.status, 201);
    }
    // The owner token is nobody in particular, so what it adds is nobody's.
    let counts = ["ada", "bob", "boss", "chief", "token"].map(async |who| h.ids(who).await.len());
    let counts = futures::future::join_all(counts).await;
    assert_eq!(counts, [2, 2, 4, 3, 2]);

    let path = |name: &str| format!("/installations/{}?deviceId={}", h.app, d[name]);
    for (who, name) in [("ada", "ada"), ("boss", "nobody")] {
        let off = json!({"autoRefresh":false});
        assert_eq!(h.send(who, "PUT", &path(name), off).await.status, 200);
        let res = h.send(who, "DELETE", &path(name), Value::Null).await;
        assert_eq!(res.status, 204);
        let own = format!("/devices/{}", d[name]);
        assert_eq!(h.send(who, "DELETE", &own, Value::Null).await.status, 204);
    }
    assert_eq!(h.ids("ada").await, [phone]);
    assert_eq!(h.ids("chief").await.len(), 2);
    assert_eq!(h.ids("bob").await.len(), 2);
}

#[tokio::test]
async fn users_cannot_export_use_signing_files_or_touch_apple_accounts() {
    let h = house().await;
    let before = h.files();
    let ask = |extra: Value| {
        let base = json!({"deviceId":h.devices["ada"],"action":"install","appId":h.app});
        overlay(base, &extra)
    };
    let refused = |res: &Reply| res.status == 403 && res.json()["error"]["code"] == "forbidden";
    let file = random_id();
    for body in [
        ask(json!({"action":"export"})),
        ask(json!({"confirmShareKey":true})),
        ask(json!({"options":{"certificateId":file}})),
        ask(json!({"options":{"entitlementsId":file,"singleProfile":true}})),
        ask(json!({"options":{"iconId":file}})),
        ask(json!({"options":{"tweaks":[file]}})),
        ask(json!({"options":{"shareKey":true}})),
        ask(json!({"options":{"shareKey":false}})),
    ] {
        let res =
            h.r.send(&h.people["ada"], "POST", "/operations", body.clone())
                .await;
        assert!(refused(&res), "{body}");
        let res =
            h.r.send(&h.people["boss"], "POST", "/operations", body)
                .await;
        assert!(!refused(&res));
    }
    // What is left gets past the check. The app isn't in this library.
    let plain = ask(json!({"options":{"name":"Mine","stripAddons":true}}));
    let res =
        h.r.send(&h.people["ada"], "POST", "/operations", plain)
            .await;
    assert!(matches!(res.status, 404 | 409));

    let _held = h.r.s.worker.try_acquire().unwrap();
    for body in [
        json!({"action":"accounts"}),
        json!({"action":"login","email":"x","password":"y"}),
        json!({"action":"cancel","challengeId":file}),
        json!({"action":"select","accountId":"x"}),
        json!({"action":"logout","accountId":"x"}),
        json!({"action":"teams","accountId":"x"}),
        json!({"action":"team","accountId":"x","teamId":"ABCDE12345"}),
        json!({"action":"certificates","accountId":"x"}),
        json!({"action":"revoke","accountId":"x","certificateId":"x","confirm":true}),
        json!({"action":"appIds","accountId":"x"}),
    ] {
        let res =
            h.r.send(&h.people["ada"], "POST", "/accounts", body.clone())
                .await;
        assert!(refused(&res), "{body}");
        let res = h.r.send(&h.people["boss"], "POST", "/accounts", body).await;
        assert_eq!(res.status, 200);
    }
    let own = json!({"action":"inventory","deviceId":h.devices["ada"]});
    let res = h.r.send(&h.people["ada"], "POST", "/accounts", own).await;
    assert_eq!(res.json(), json!({"status":"error","code":"busy"}));
    assert_eq!(h.files(), before);
}

#[tokio::test]
async fn admins_assign_only_devices_they_see_and_then_lose_them() {
    let h = house().await;
    let mut id = HashMap::new();
    for name in ["ada", "bob", "boss", "chief"] {
        id.insert(name, h.r.id(&h.people[name]).await);
    }
    let path = |name: &str| format!("/devices/{}/owner", h.devices[name]);
    let put = async |who: &str, path: &str, body: Value| h.send(who, "PUT", path, body).await;
    let to = |id: &str| json!({"userId":id});
    let hall = path("nobody");
    assert_eq!(put("ada", &path("ada"), to(&id["bob"])).await.status, 403);
    let res = put("boss", &hall, to(&random_id())).await;
    assert_eq!(res.json()["error"]["code"], "user_not_found");
    // Taking someone's device is no more possible than giving it away.
    for person in ["boss", "bob"] {
        let res = put("boss", &path("ada"), to(&id[person])).await;
        assert_eq!(res.json()["error"]["code"], "device_not_found");
    }
    for body in [json!({}), json!({"userId":null})] {
        assert_eq!(put("boss", &hall, body).await.status, 422);
    }

    // Not while a step could still be working for the old owner.
    let held = h.r.s.worker.try_acquire().unwrap();
    assert_eq!(put("boss", &hall, to(&id["ada"])).await.status, 409);
    drop(held);
    let ledger = h.r.s.data.join("operations.json");
    let idle = fs::read(&ledger).unwrap();
    let mut active: Value = serde_json::from_slice(&idle).unwrap();
    active["operations"][0]["status"] = json!("queued");
    write_json(&ledger, &active).unwrap();
    assert_eq!(put("boss", &hall, to(&id["ada"])).await.status, 409);
    fs::write(&ledger, idle).unwrap();

    // Made theirs, it is gone for the other admin and the owner token.
    for _ in 0..2 {
        assert_eq!(put("boss", &hall, to(&id["boss"])).await.status, 204);
    }
    assert_eq!(h.ids("boss").await.len(), 2);
    assert_eq!(h.ids("chief").await, [h.devices["chief"].clone()]);
    assert!(h.ids("token").await.is_empty());
    assert_eq!(put("chief", &hall, to(&id["chief"])).await.status, 404);

    // A name that the new owner already uses is changed, not talked about.
    for (who, name) in [("ada", "tv OF boss"), ("ada", "TV of boss (2)")] {
        let new = json!({"name":name,"platform":"ios"});
        assert_eq!(h.send(who, "POST", "/devices", new).await.status, 201);
    }
    let res = put("boss", &path("boss"), to(&id["ada"])).await;
    assert_eq!((res.status, res.body.len()), (204, 0));
    assert_eq!(h.ids("boss").await, [h.devices["nobody"].clone()]);
    assert_eq!(
        put("boss", &path("boss"), to(&id["boss"])).await.status,
        404
    );
    let rows = h.send("ada", "GET", "/devices", Value::Null).await.json();
    let rows = rows["devices"].as_array().unwrap();
    let given = rows.iter().find(|row| row["id"] == h.devices["boss"]);
    assert_eq!(given.unwrap()["name"], "TV of boss (3)");
    let operation = format!("/operations/{}", h.operations["boss"]);
    let read = async |who: &str| h.send(who, "GET", &operation, Value::Null).await.status;
    assert_eq!((read("ada").await, read("boss").await), (200, 404));
    let users = h.send("boss", "GET", "/users", Value::Null).await.json();
    assert_eq!(users["users"][0]["deviceCount"], 4);
}

#[tokio::test]
async fn removing_a_person_takes_their_devices_and_can_be_repeated() {
    let h = house().await;
    let (ada, boss) = (
        h.r.id(&h.people["ada"]).await,
        h.r.id(&h.people["boss"]).await,
    );
    let path = format!("/users/{ada}");
    let remove = async |path: &str| h.send("boss", "DELETE", path, Value::Null).await;
    let more = json!({"name":"Phone","platform":"ios"});
    assert_eq!(h.send("ada", "POST", "/devices", more).await.status, 201);
    let desk = h.r.desktop(&h.people["ada"]).await;
    let before = h.files();

    let res = h.send("ada", "DELETE", &path, Value::Null).await;
    assert_eq!(res.status, 403);
    let own = remove(&format!("/users/{boss}")).await;
    assert_eq!(own.status, 409);
    assert_eq!(own.json()["error"]["code"], "own_account");
    assert_eq!(remove(&format!("/users/{}", random_id())).await.status, 404);
    assert_eq!(h.send("boss", "GET", "/me", Value::Null).await.status, 200);

    // Busy: out at once, but nothing of theirs is gone yet.
    let held = h.r.s.worker.try_acquire().unwrap();
    let res = remove(&path).await;
    assert_eq!(res.json()["error"]["code"], "busy");
    drop(held);
    for who in [&h.people["ada"], &desk] {
        assert_eq!(h.r.get(who, "/me").await.status, 401);
    }
    assert_eq!(h.files(), before);

    // A crash halfway through one of them left its mark.
    let registry = h.r.s.state.join("devices.json");
    let mut slots = before[0].clone();
    slots[5]["removing"] = json!(true);
    write_json(&registry, &slots).unwrap();
    let res = remove(&path).await;
    assert_eq!((res.status, res.body.len()), (204, 0));
    let after = h.files();
    let text = json!(after).to_string();
    assert!(!text.contains(&h.devices["ada"]) && !text.contains(&ada));
    assert_eq!(after[0].as_array().unwrap().len(), 4);
    assert_eq!(after[1]["operations"].as_array().unwrap().len(), 4);
    assert_eq!(after[2][0]["bindings"].as_object().unwrap().len(), 4);
    assert!(!h.r.s.state.join("devices").join(&h.devices["ada"]).exists());
    assert_eq!(remove(&path).await.status, 404);
    let users = h.send("boss", "GET", "/users", Value::Null).await.json();
    assert_eq!(users["users"].as_array().unwrap().len(), 3);
    assert!(h.r.reopen(&[]).name(&ada).is_none());

    // Someone with no devices goes even while a job runs.
    let eve = h.r.person("eve", "user").await;
    let id = h.r.id(&eve).await;
    let _held = h.r.s.worker.try_acquire().unwrap();
    assert_eq!(remove(&format!("/users/{id}")).await.status, 204);
    // The provider decides who may come back, as a new person without devices.
    let again = h.r.person("ada", "user").await;
    assert_eq!(
        h.r.get(&again, "/devices").await.json()["devices"],
        json!([])
    );
}

#[tokio::test]
async fn a_request_under_way_leaves_no_device_behind_for_a_removed_person() {
    let h = house().await;
    let ada = h.r.id(&h.people["ada"]).await;
    let gate = h.r.s.gate.lock().await;
    let path = format!("/users/{ada}");
    let remove = h.send("boss", "DELETE", &path, Value::Null);
    let late = async {
        // Let in while still signed in, then queued behind the removal.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let new = json!({"name":"Late","platform":"ios"});
        let user = h.r.s.identity.as_ref().unwrap();
        assert!(user.name(&ada).is_some());
        let who = crate::auth::Caller::browser(
            Person {
                id: ada.clone(),
                name: String::new(),
                email: String::new(),
            },
            Role::User,
            random_id(),
            Utc::now(),
        );
        let req = Request::post("/api/v1/devices")
            .header("content-type", "application/json")
            .extension(who)
            .body(Body::from(new.to_string()))
            .unwrap();
        let app = devices::routes().with_state(h.r.s.clone());
        app.oneshot(req).await.unwrap().status().as_u16()
    };
    let open = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(gate);
    };
    let (removed, late, ()) = tokio::join!(remove, late, open);
    assert_eq!((removed.status, late), (204, 401));
    assert_eq!(h.files()[0].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn a_cookie_writes_only_from_the_page_itself() {
    let r = rig().await;
    let ada = r.person("Ada", "user").await;
    let id = r.id(&ada).await;
    let As::Cookie(value) = ada else {
        unreachable!()
    };
    let send = async |method: Method, headers: &[(&str, &str)]| {
        let mut req = Request::builder()
            .method(method.clone())
            .uri("/api/v1/devices")
            .header("host", HOST)
            .header("cookie", format!("__Host-sidelight={value}"))
            .header("x-sidelight-user", &id)
            .header("content-type", "application/json");
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let body = if method == Method::GET {
            Body::empty()
        } else {
            Body::from(json!({"name":random_id()[..9],"platform":"ios"}).to_string())
        };
        r.raw(req.body(body).unwrap()).await.status
    };
    let page = ("origin", "https://store.example");
    let mark = ("x-sidelight-client", "web");
    for headers in [
        &[][..],
        &[page],
        &[mark],
        &[mark, ("origin", "https://else.example")],
        &[mark, ("origin", "http://store.example")],
        &[mark, ("origin", "null")],
        &[mark, page, ("sec-fetch-site", "cross-site")],
        &[mark, page, ("sec-fetch-site", "same-site")],
        &[mark, page, page],
        // A guess at a header must not switch these rules off.
        &[("authorization", "Basic c2lkZWxpZ2h0Ong=")],
    ] {
        assert_eq!(send(Method::POST, headers).await, 403, "{headers:?}");
    }
    assert_eq!(send(Method::POST, &[mark, page]).await, 201);
    assert_eq!(send(Method::GET, &[]).await, 200);
    // A Basic sign-in kept by the browser is ignored. A wrong bearer token isn't.
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("sidelight:{OWNER}"));
    let basic = format!("Basic {basic}");
    assert_eq!(send(Method::GET, &[("authorization", &basic)]).await, 200);
    let wrong = format!("Bearer {}", random_id());
    assert_eq!(send(Method::GET, &[("authorization", &wrong)]).await, 401);
    let alone = Request::get("/api/v1/devices")
        .header("authorization", &basic)
        .body(Body::empty())
        .unwrap();
    assert_eq!(r.raw(alone).await.status, 401);
    let twice = Request::get("/api/v1/devices")
        .header("cookie", format!("__Host-sidelight={value}"))
        .header("cookie", format!("__Host-sidelight={value}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(r.raw(twice).await.status, 401);
}

#[tokio::test]
async fn only_opening_a_page_leads_to_the_sign_in_page() {
    let r = rig().await;
    let ask = async |name: &str, value: &str, path: &str| {
        let req = Request::get(path).header(name, value);
        r.raw(req.body(Body::empty()).unwrap()).await
    };
    let session = "/api/v1/session";
    for (name, value) in [
        ("sec-fetch-mode", "navigate"),
        ("accept", "text/html,application/xhtml+xml"),
    ] {
        let res = ask(name, value, session).await;
        assert_eq!((res.status, res.location()), (302, "/signin"));
        assert_eq!(ask(name, value, "/api/v1/devices").await.status, 401);
    }
    for (name, value) in [("sec-fetch-mode", "no-cors"), ("accept", "*/*")] {
        let res = ask(name, value, session).await;
        assert_eq!(res.status, 401);
        assert_eq!(res.headers["www-authenticate"], "Bearer");
    }
    let ada = r.person("Ada", "user").await;
    assert_eq!(r.get(&ada, "/session").await.status, 204);
}

#[tokio::test]
async fn token_mode_keeps_basic_and_shows_nothing_new() {
    let tmp = tempfile::tempdir().unwrap();
    let s = test_state(tmp.path()).await;
    let registry = s.state.join("devices.json");
    // As a server from before owners wrote it.
    let before = json!([{"id":"default","name":"Phone","platform":"ios"}]);
    write_json(&registry, &before).unwrap();
    let app = routes(s.clone(), OWNER.into());
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("sidelight:{OWNER}"));
    let send = async |method: &str, path: &str, signed: bool, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", HOST)
            .header("origin", format!("https://{HOST}"))
            .header("x-sidelight-client", "web")
            .header("sec-fetch-mode", "navigate")
            .header("content-type", "application/json");
        if signed {
            req = req.header("authorization", format!("Basic {basic}"));
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status().as_u16(), res.headers().clone());
        let bytes = to_bytes(res.into_body(), 1 << 16).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, body)
    };
    let (status, headers, _) = send("GET", "/session", false, Value::Null).await;
    assert_eq!(status, 401);
    assert_eq!(headers["www-authenticate"], "Basic realm=\"Sidelight\"");
    assert_eq!(send("GET", "/session", true, Value::Null).await.0, 204);
    let me = send("GET", "/me", true, Value::Null).await.2;
    assert_eq!(me, json!({"mode":"token","role":"admin","user":null}));
    let users = send("GET", "/users", true, Value::Null).await.2;
    assert_eq!(users, json!({"users":[]}));
    for path in ["/auth/logout", "/auth/desktop-token"] {
        assert_eq!(send("POST", path, true, Value::Null).await.0, 404);
    }
    let rows = send("GET", "/devices", true, Value::Null).await.2;
    assert!(rows["devices"][0].get("unowned").is_none());
    let new = |name: &str| json!({"name":name,"platform":"tvos"});
    assert_eq!(send("POST", "/devices", true, new("phone")).await.0, 409);
    assert_eq!(send("POST", "/devices", true, new("TV")).await.0, 201);
    let saved: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    assert_eq!(saved[0], before[0]);
    assert_eq!(saved[1].as_object().unwrap().len(), 3);
    assert!(!s.state.join("identity.json").exists());
}

#[tokio::test]
async fn an_owned_device_is_removed_after_a_restart_without_its_owner() {
    let h = house().await;
    let s = &h.r.s;
    let path = s.state.join("devices.json");
    let mut all = h.files()[0].clone();
    all[0]["removing"] = json!(true);
    write_json(&path, &all).unwrap();
    // Still theirs to see and retry, but not to use.
    assert_eq!(h.ids("ada").await.len(), 1);
    assert_eq!(h.ids("bob").await, [h.devices["bob"].clone()]);
    assert!(devices::resolve(s, &SYSTEM, &h.devices["ada"]).is_err());
    devices::recover(s).unwrap();
    assert!(h.ids("ada").await.is_empty());
    assert_eq!(h.files()[0].as_array().unwrap().len(), 4);
    all[0]["owner"] = json!("not an ID");
    write_json(&path, &all).unwrap();
    assert!(!devices::available(s));
}

#[tokio::test]
async fn giving_a_device_away_ends_the_updates_its_admin_chose() {
    let h = house().await;
    let (ada, boss) = (
        h.r.id(&h.people["ada"]).await,
        h.r.id(&h.people["boss"]).await,
    );
    let hall = h.devices["nobody"].clone();
    let path = format!("/devices/{hall}/owner");
    let put = async |id: &str| {
        let res = h.send("boss", "PUT", &path, json!({"userId":id})).await;
        res.status
    };
    let ledger = h.r.s.data.join("operations.json");
    let sources = h.r.s.data.join("sources.json");
    let mut all = h.files()[1].clone();
    for item in all["installations"].as_array_mut().unwrap() {
        item["pendingUpdate"] = json!({"appId":random_id(),"after":Utc::now()});
    }
    write_json(&ledger, &all).unwrap();
    let bound = || {
        let [_, ledger, sources] = h.files();
        let items = ledger["installations"].as_array().unwrap().clone();
        let mut pending = items.iter().filter(|i| i.get("pendingUpdate").is_some());
        let row = &sources[0];
        assert_eq!(
            row["bindings"].get(&hall).is_some(),
            row["updates"].get(&hall).is_some()
        );
        (
            row["bindings"].get(&hall).is_some(),
            pending.any(|i| i["deviceId"] == hall),
        )
    };
    // Still the same admin's choice.
    assert_eq!(put(&boss).await, 204);
    assert_eq!(bound(), (true, true));

    // No new owner before the consent is gone.
    let good = fs::read(&sources).unwrap();
    fs::write(&sources, "broken").unwrap();
    assert_eq!(put(&ada).await, 503);
    assert_eq!(h.ids("ada").await.len(), 1);
    fs::write(&sources, &good).unwrap();
    // Failing after that leaves it with the admin, without the updates.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let lock = |mode| {
            fs::set_permissions(&h.r.s.state, fs::Permissions::from_mode(mode)).unwrap();
        };
        lock(0o500);
        let status = put(&ada).await;
        lock(0o700);
        assert_eq!(status, 503);
        assert_eq!(h.ids("ada").await.len(), 1);
        assert_eq!(bound(), (false, false));
        write_json(&ledger, &all).unwrap();
        fs::write(&sources, &good).unwrap();
    }
    assert_eq!(put(&ada).await, 204);
    assert_eq!(h.ids("ada").await.len(), 2);
    assert_eq!(bound(), (false, false));
    let [_, after, row] = h.files();
    assert_eq!(row[0]["bindings"].as_object().unwrap().len(), 4);
    let items = after["installations"].as_array().unwrap();
    let pending = items.iter().filter(|i| i.get("pendingUpdate").is_some());
    assert_eq!(pending.count(), 4);
    // Only updates end. Its app is still managed and refreshed.
    let item = items.iter().find(|i| i["deviceId"] == hall).unwrap();
    assert_eq!(item["autoRefresh"], true);

    // One from before devices were named in it.
    let own = format!("/devices/{}/owner", h.devices["boss"]);
    let mut old = after.clone();
    for item in old["installations"].as_array_mut().unwrap() {
        if item["deviceId"] == h.devices["boss"] {
            item["generation"] = json!("old-slot");
        }
    }
    write_json(&ledger, &old).unwrap();
    let mut row = row.clone();
    let legacy = row[0].as_object_mut().unwrap();
    legacy.remove("bindings");
    legacy.remove("updates");
    legacy.insert("generation".into(), json!("old-slot"));
    write_json(&sources, &row).unwrap();
    let res = h.send("boss", "PUT", &own, json!({"userId":ada})).await;
    assert_eq!(res.status, 204);
    let row = h.files()[2][0].clone();
    assert_eq!(row["autoUpdate"], false);
    assert!(row.get("generation").is_none());
}

#[tokio::test]
async fn an_unfinished_removal_does_not_stand_in_anyone_elses_way() {
    let h = house().await;
    let mut slots = h.files()[0].clone();
    slots[0]["removing"] = json!(true);
    write_json(&h.r.s.state.join("devices.json"), &slots).unwrap();
    let own = format!("/devices/{}", h.devices["boss"]);
    let res = h.send("boss", "DELETE", &own, Value::Null).await;
    assert_eq!((res.status, res.body.len()), (204, 0));
    let left = json!(h.files()).to_string();
    for name in DEVICES {
        let gone = matches!(name, "ada" | "boss");
        assert_eq!(!left.contains(&h.devices[name]), gone, "{name}");
    }
    // The same when a person is removed.
    let mut slots = h.files()[0].clone();
    slots[1]["removing"] = json!(true);
    write_json(&h.r.s.state.join("devices.json"), &slots).unwrap();
    let path = format!("/users/{}", h.r.id(&h.people["bob"]).await);
    let res = h.send("boss", "DELETE", &path, Value::Null).await;
    assert_eq!((res.status, res.body.len()), (204, 0));
    let slots = h.files()[0].clone();
    assert_eq!(slots.as_array().unwrap().len(), 1);
    assert_eq!(slots[0]["id"], h.devices["nobody"]);
}

#[tokio::test]
async fn a_missing_device_does_not_show_that_the_server_is_busy() {
    let h = house().await;
    let ask = async |who: &str, method: &str, path: &str, body: Value| {
        let body = h.send(who, method, path, body).await.json();
        let code = body.get("code").unwrap_or(&body["error"]["code"]);
        code.as_str().unwrap().to_owned()
    };
    let missing = random_id();
    let held = h.r.s.worker.try_acquire().unwrap();
    for (id, code) in [(&missing, "device_not_found"), (&h.devices["ada"], "busy")] {
        let body = json!({"deviceId":id,"action":"install","appId":h.app});
        assert_eq!(ask("ada", "POST", "/operations", body).await, code);
        let body = json!({"deviceId":id,"action":"inventory"});
        assert_eq!(ask("ada", "POST", "/accounts", body).await, code);
        if crate::enabled("SIDELIGHT_ALLOW_WEB_SETUP") {
            let body = json!({"deviceId":id,"action":"link"});
            assert_eq!(ask("ada", "POST", "/setup", body).await, code);
        }
    }
    drop(held);
    let mut ledger = h.files()[1].clone();
    ledger["operations"][0]["status"] = json!("queued");
    write_json(&h.r.s.data.join("operations.json"), &ledger).unwrap();
    for (id, code) in [(&missing, "not_found"), (&h.devices["bob"], "busy")] {
        let path = format!("/installations/{}?deviceId={id}", h.app);
        assert_eq!(ask("bob", "DELETE", &path, Value::Null).await, code);
    }
    let on =
        |id: &str| json!({"action":"autoUpdate","id":h.source,"autoUpdate":true,"deviceId":id});
    let code = ask("boss", "POST", "/sources", on(&missing)).await;
    assert_eq!(code, "not_managed");
    let code = ask("boss", "POST", "/sources", on(&h.devices["boss"])).await;
    assert_eq!(code, "busy");
}

#[tokio::test]
async fn a_credential_that_ended_while_a_request_waited_changes_nothing() {
    let h = house().await;
    let identity = h.r.s.identity.as_ref().unwrap();
    // A desktop token counts until the next one, or the end of its session.
    let ada = &h.people["ada"];
    let As::Bearer(first) = h.r.desktop(ada).await else {
        unreachable!()
    };
    let who = identity.desktop(&first).unwrap();
    assert!(who.current(&h.r.s));
    let As::Bearer(second) = h.r.desktop(ada).await else {
        unreachable!()
    };
    assert!(!who.current(&h.r.s));
    let who = identity.desktop(&second).unwrap();

    // The upload is let in, and its last part arrives after the sign-out.
    let (send, rest) = tokio::sync::oneshot::channel::<()>();
    let body = Body::from_stream(futures::stream::once(async move {
        rest.await.unwrap();
        Ok::<_, std::io::Error>("SLTV")
    }));
    let req = Request::post("/").body(body).unwrap();
    let tv = h.devices["ada"].clone();
    let upload = devices::import_tv(h.r.s.clone(), who.clone(), tv, req);
    let end = async {
        tokio::task::yield_now().await;
        let res = h.send("ada", "POST", "/auth/logout", Value::Null).await;
        assert_eq!(res.status, 204);
        send.send(()).unwrap();
    };
    let (res, ()) = tokio::join!(upload, end);
    assert_eq!(res.status(), 401);

    // Queued behind another change, and signed out by the time it is their turn.
    let before = h.files();
    let boss = h.r.id(&h.people["boss"]).await;
    let (bob, hall) = (h.r.id(&h.people["bob"]).await, &h.devices["nobody"]);
    let waiting = [
        (
            "POST",
            "/devices".to_owned(),
            json!({"name":"New","platform":"ios"}),
        ),
        (
            "PUT",
            format!("/devices/{hall}/owner"),
            json!({"userId":bob}),
        ),
        ("DELETE", format!("/devices/{hall}"), Value::Null),
        ("DELETE", format!("/users/{bob}"), Value::Null),
        (
            "DELETE",
            format!("/installations/{}?deviceId={hall}", h.app),
            Value::Null,
        ),
        (
            "POST",
            "/operations".to_owned(),
            json!({"deviceId":hall,"action":"install","appId":h.app}),
        ),
        (
            "POST",
            "/sources".to_owned(),
            json!({"action":"autoUpdate","id":h.source,"autoUpdate":false,"deviceId":hall}),
        ),
    ];
    let sources = crate::sources::lock_for_removal(&h.r.s).await;
    let gate = h.r.s.gate.lock().await;
    let all = waiting.iter().map(async |(method, path, body)| {
        let res = h.send("boss", method, path, body.clone()).await;
        assert_eq!(res.status, 401, "{method} {path}");
    });
    let end = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        identity.revoke(|s| s.user_id == boss).unwrap();
        drop((gate, sources));
    };
    tokio::join!(futures::future::join_all(all), end);
    assert_eq!(h.files(), before);
}

#[tokio::test]
async fn capabilities_say_whether_devices_can_be_paired_here() {
    let h = house().await;
    for who in EVERYONE {
        let res = h.send(who, "GET", "/capabilities", Value::Null).await;
        let on = crate::enabled("SIDELIGHT_ALLOW_WEB_SETUP");
        assert_eq!(res.json()["webSetup"], on);
    }
}

#[tokio::test]
async fn control_steps_do_not_start_for_a_session_that_ended() {
    let h = house().await;
    let As::Cookie(value) = &h.people["boss"] else {
        unreachable!()
    };
    // As the request was when it was let in.
    let identity = h.r.s.identity.as_ref().unwrap();
    let who = identity.browser(value).unwrap();
    identity.revoke(|s| s.user_id == who.id().unwrap()).unwrap();
    let app = crate::control::routes().with_state(h.r.s.clone());
    let own = &h.devices["boss"];
    let mut asks = vec![
        (
            "/accounts".to_owned(),
            json!({"action":"inventory","deviceId":own}),
        ),
        ("/enrollment".to_owned(), Value::Null),
    ];
    if crate::enabled("SIDELIGHT_ALLOW_WEB_SETUP") {
        asks.push(("/setup".to_owned(), json!({"action":"link","deviceId":own})));
        asks.push((
            format!("/devices/{own}/tv-setup"),
            json!({"action":"discover"}),
        ));
    }
    for (path, body) in asks {
        let mut req = Request::post(format!("/api/v1{path}")).extension(who.clone());
        let body = if body.is_null() {
            req = req
                .header("authorization", "Bearer fixture")
                .header("connection", "Upgrade")
                .header("upgrade", "sidelight-enrollment-v1");
            Body::empty()
        } else {
            req = req.header("content-type", "application/json");
            Body::from(body.to_string())
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        assert_eq!(res.status(), 401, "{path}");
        assert_eq!(h.r.s.worker.available_permits(), 1);
    }
}
