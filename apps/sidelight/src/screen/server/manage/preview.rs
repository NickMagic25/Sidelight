//! Test builds: what the made-up server of the preview boards says on the management screens, and in the tests.
use chrono::Duration;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;
use crate::enrollment::Target;
use crate::server::Management;
use crate::server::manage::{About, Kind, SetupStep};

fn made<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("as the server would say it")
}

fn at(days: i64) -> String {
    (Utc::now() + Duration::days(days)).to_rfc3339()
}

impl Server {
    pub(in super::super) fn preview_unlock(&mut self) {
        if let Some(linked) = &mut self.linked {
            linked.unlock(Management::made_up(Utc::now() + Duration::minutes(52)));
        }
    }

    /// What to press for one of the screens: its name, as `SIDELIGHT_PREVIEW_SAID` gives it.
    pub(in super::super) fn preview_area(said: &str) -> Vec<super::super::Message> {
        let device = |id: &str| Area::Device(id.into());
        let area = match said {
            "accounts" | "certificates" => Area::Accounts,
            "sign_in" => {
                return vec![
                    Message::Open(Area::Accounts).into(),
                    accounts::Act::Form(String::new()).into(),
                ];
            }
            "people" => Area::People,
            "files" => Area::Files,
            "add_file" => {
                return vec![
                    Message::Open(Area::Files).into(),
                    files::Act::Add(Kind::Certificate).into(),
                ];
            }
            "sources" | "offer" => Area::Sources,
            "links" => Area::Links,
            "add_device" => Area::AddDevice,
            "versions" => Area::App("com.example.pixelarcade".into()),
            "options" => {
                let edit = options::Act::Edit("a2".into(), "phone".into());
                return vec![edit.into()];
            }
            "export" => {
                let export = options::Act::Export("a2".into(), "phone".into());
                return vec![export.into()];
            }
            "phone" | "usb" | "tailscale" => device("phone"),
            "tv" | "tv_choose" | "tv_code" | "tv_file" => device("tv"),
            "remove_device" => {
                let sure = Message::Ask(Sure::RemoveDevice("phone".into()));
                return vec![Message::Open(device("phone")).into(), sure.into()];
            }
            _ => return Vec::new(),
        };
        vec![Message::Open(area).into()]
    }

    /// Fills the open area with what a server could have answered.
    pub(super) fn pretend(&mut self, said: &str) {
        let manage = &mut self.manage;
        match manage.at.clone() {
            Some(Area::Accounts) => {
                let list = made(json!([
                    {"id": "one", "email": "name@example.com", "teamId": "TEAM123456", "selected": true, "expired": false},
                    {"id": "two", "email": "other@example.com", "teamId": "TEAM654321", "selected": false, "expired": true},
                ]));
                let about = About {
                    teams: made(json!([
                        {"id": "TEAM123456", "name": "Example Person", "selected": true},
                        {"id": "TEAM777777", "name": "Example Studio", "selected": false},
                    ])),
                    certificates: made(json!([
                        {"id": "c1", "name": "Apple Development", "machine": "Sidelight server", "expiresAt": at(300), "server": true},
                        {"id": "c2", "name": "Apple Development", "machine": "Studio-Mac", "expiresAt": at(40), "server": false},
                    ])),
                    app_ids: made(
                        json!([{"name": "Pixel Arcade", "bundleId": "com.example.pixelarcade.TEAM123456"}]),
                    ),
                    error: None,
                };
                manage.accounts.made_up(
                    list,
                    (said == "certificates").then(|| ("one".into(), about)),
                );
            }
            Some(Area::People) => manage.people.list = Some(people()),
            Some(Area::Files) => {
                let list = made(json!([
                    {"id": "f1", "name": "Example Person", "kind": "certificate", "teamId": "TEAM123456", "expiresAt": at(200)},
                    {"id": "f2", "name": "Better Maps.deb", "kind": "tweak"},
                ]));
                manage.files.made_up(list, None);
            }
            Some(Area::Sources) => {
                let list = made(json!([{
                    "id": "s1", "url": "https://github.com/example/star-maps", "kind": "github", "name": "Star Maps",
                    "bundleId": "com.example.starmaps", "version": "3.0.2", "appId": "b1", "checkedAt": at(0),
                    "code": "current", "includePrereleases": false, "autoUpdateDevices": ["phone"],
                    "retention": {
                        "app": {"releases": 2, "bytes": 82_000_000, "maxReleases": 5, "maxBytes": -1},
                        "total": {"releases": 2, "bytes": 82_000_000, "maxReleases": 50, "maxBytes": 5_000_000_000_i64},
                    },
                }]));
                let found = made(json!({"kind": "feed", "choices": [
                    {"key": "1", "name": "Pixel Arcade", "bundleId": "com.example.pixelarcade", "version": "2.5"},
                    {"key": "2", "name": "Tune Box", "bundleId": "com.example.tunebox", "version": "1.9"},
                ]}));
                let offer =
                    (said == "offer").then(|| ("https://apps.example.net/apps.json".into(), found));
                manage.sources.made_up(list, offer);
            }
            Some(Area::Links) => {
                let id = self.record.as_ref().map(|record| record.id.clone());
                manage.links.made_up(made(json!([
                    {"id": id, "name": "Studio-Mac", "createdAt": at(-1), "expiresAt": at(29), "lastUsedAt": at(0)},
                    {"id": "22", "name": "Old laptop", "createdAt": at(-20), "expiresAt": at(10)},
                ])));
            }
            Some(Area::Device(id)) => {
                let phone = id == "phone";
                let now = made(json!({
                    "enabled": true, "enrolled": phone && said != "usb", "linked": phone && said == "phone",
                    "network": "tailscale", "address": if said == "phone" { "100.64.0.7" } else { "" },
                    "deviceWrites": true, "newCertificate": true,
                    "step": if said == "tailscale" { "link" } else { "idle" },
                    "loginUrl": "https://login.tailscale.com/a/0123456789",
                }));
                let page = manage.devices.page(&id);
                page.setup
                    .made_up(now, (said == "tailscale").then_some(SetupStep::Link));
                if said == "usb" {
                    page.usb.made_up(Target {
                        id: "00000000-1111111111111A2B".to_owned().into(),
                        class: "iPhone",
                    });
                }
                if said == "tv_file" {
                    page.tv.file.made_up();
                } else if said.starts_with("tv_") {
                    let seen = made(json!({"setupId": "1", "devices": [
                        {"id": "t1", "name": "Living Room"}, {"id": "t2", "name": "Bedroom"},
                    ]}));
                    page.tv.made_up(seen, said == "tv_code");
                }
                if said == "phone" {
                    manage.devices.made_up(&id, made(json!({
                        "model": "iPhone 17", "system": "iOS 26.2", "developerMode": true,
                        "apps": [
                            {"name": "Tune Box", "bundleId": "com.example.tunebox", "version": "1.8", "build": "12", "teamId": "TEAM654321", "expiresAt": at(-1)},
                            {"name": "Pixel Arcade", "bundleId": "com.example.pixelarcade", "version": "2.4.1", "build": "9", "teamId": "TEAM123456", "server": true, "expiresAt": at(5)},
                        ],
                        "profiles": [{"name": "Pixel Arcade", "bundleId": "com.example.pixelarcade", "expiresAt": at(5), "old": false}],
                    })));
                }
            }
            Some(Area::Options | Area::App(_)) => {
                let list = made(json!([
                    {"id": "f1", "name": "Example Person", "kind": "certificate", "expiresAt": at(200)},
                    {"id": "f3", "name": "Old Studio", "kind": "certificate", "expiresAt": at(-20)},
                    {"id": "f2", "name": "Better Maps.deb", "kind": "tweak"},
                    {"id": "f4", "name": "Quiet Mode.dylib", "kind": "tweak"},
                    {"id": "f5", "name": "Night Icon.png", "kind": "icon"},
                    {"id": "f6", "name": "Shared Keychain.plist", "kind": "entitlements"},
                ]));
                manage.options.made_up(list);
            }
            Some(Area::AddDevice) | None => {}
        }
    }
}

pub(super) fn people() -> Vec<ask::Person> {
    made(json!([
        {"id": "p1", "name": "Alex Example", "email": "alex@example.com", "role": "admin", "deviceCount": 2, "signedIn": true, "lastSignInAt": at(0)},
        {"id": "p2", "name": "Sam Example", "email": "sam@example.com", "role": "user", "deviceCount": 1, "signedIn": false, "lastSignInAt": at(-9)},
    ]))
}
