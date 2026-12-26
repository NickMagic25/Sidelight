//! Test builds: a made-up server for the preview boards, and for the page's own tests. Nothing here asks one.
use chrono::{Duration, Utc};
use iced::Task;
use serde_json::json;

use super::{Fleet, Message, Mode, Server, Tab, Vault};
use crate::server::api::{Action, Capabilities};
use crate::server::{Linked, Origin, Record};

impl Server {
    /// With no keychain or folder behind it. `SIDELIGHT_PREVIEW_LINKED` links it on any board.
    pub fn preview() -> Self {
        let mut page = Self {
            fake: true,
            ..Self::new(Vault::nowhere())
        };
        if std::env::var_os("SIDELIGHT_PREVIEW_LINKED").is_some() {
            page.preview_link(Mode::Token);
        }
        page
    }

    /// Linked to a made-up server that has said all it has.
    pub(super) fn preview_link(&mut self, mode: Mode) {
        self.use_link(Linked::new(
            Record {
                origin: Origin::parse("https://sidelight.example.net").expect("an address"),
                id: "11".repeat(32),
                name: "Studio-Mac".into(),
                mode,
                expires: Utc::now() + Duration::days(29),
            },
            "0".repeat(64).into(),
        ));
        self.fleet = Some(fleet());
    }

    pub fn preview_board(&mut self, board: u8) {
        if board == 28 {
            return;
        }
        self.preview_link(Mode::Token);
        self.preview_unlock();
        self.tab = match board {
            25 | 29 => Tab::Library,
            26 => Tab::Activity,
            27 => Tab::Link,
            _ => Tab::Installed,
        };
    }

    /// What's pressed once the page is open.
    pub fn preview_said(&self, board: u8) -> Task<Message> {
        let said = std::env::var("SIDELIGHT_PREVIEW_SAID").unwrap_or_default();
        let (app, tv, phone) = ("a2".to_owned(), "tv".to_owned(), "phone".to_owned());
        let pressed = match (board, said.as_str()) {
            (29, "question") => vec![Message::Go(Action::Update, app, phone)],
            (29, "token") => vec![Message::Unlock],
            (29, _) => vec![Message::Choose(app), Message::On(tv)],
            (24, "menu") => vec![Message::Menu(Some(("a1".into(), phone)))],
            (28, _) => vec![Message::Address(
                "https://sidelight.example.net".to_owned().into(),
            )],
            (_, said) => Self::preview_area(said),
        };
        Task::batch(pressed.into_iter().map(Task::done))
    }
}

pub(super) fn fleet() -> Fleet {
    let at = |hours: i64| Utc::now() + Duration::hours(hours);
    let app = |id: &str, name: &str, bundle: &str, version: &str, mb: u64, hours: i64| {
        json!({"id": id, "name": name, "bundleId": bundle, "version": version, "build": "12",
            "sizeBytes": mb * 1_000_000, "uploadedAt": at(hours), "isDefault": false})
    };
    let apps = json!([
        app(
            "a1",
            "Pixel Arcade",
            "com.example.pixelarcade",
            "2.4.1",
            84,
            -900
        ),
        app(
            "a2",
            "Pixel Arcade",
            "com.example.pixelarcade",
            "2.5",
            86,
            -20
        ),
        app("b1", "Star Maps", "com.example.starmaps", "3.0.2", 41, -400),
        app("c1", "Tune Box", "com.example.tunebox", "1.8", 23, -300),
    ]);
    let devices = json!([
        {"id": "phone", "name": "iPhone 17", "ready": true, "reason": "", "platform": "ios"},
        {"id": "tv", "name": "Living Room", "ready": false, "platform": "tvos",
            "reason": "This device isn’t paired yet. Finish its setup."},
    ]);
    let job = |id: &str,
               action: &str,
               app: &str,
               bundle: &str,
               status: &str,
               code: &str,
               hours: i64| {
        json!({"id": id, "action": action, "deviceId": "phone", "appId": app, "bundleId": bundle,
            "createdAt": at(hours), "status": status, "code": code, "automatic": action == "refresh",
            "autoRefresh": true})
    };
    let work = json!({
        "operations": [
            job("1", "install", "a1", "com.example.pixelarcade", "succeeded", "", -70),
            job("2", "refresh", "b1", "com.example.starmaps", "needs_attention", "device_unreachable", -5),
            job("3", "install", "c1", "com.example.tunebox", "needs_attention",
                "replace_confirmation_required", -1),
        ],
        "installations": [
            {"appId": "a1", "deviceId": "phone", "bundleId": "com.example.pixelarcade",
                "expiresAt": at(120), "autoRefresh": true, "nextRefreshAt": at(72)},
            {"appId": "b1", "deviceId": "phone", "bundleId": "com.example.starmaps",
                "expiresAt": at(30), "autoRefresh": true, "nextRefreshAt": at(1),
                "attention": "device_unreachable"},
        ],
    });
    Fleet {
        me: serde_json::from_value(json!({"role": "admin", "user": null})).expect("a person"),
        capabilities: Capabilities {
            version: "1.4.2".into(),
            upload_limit_bytes: 2_000_000_000,
            install: true,
            refresh: true,
            update: true,
            ..Default::default()
        },
        devices: serde_json::from_value(devices).expect("devices"),
        work: serde_json::from_value(work).expect("work"),
        apps: Some(serde_json::from_value(apps).expect("apps")),
    }
}
