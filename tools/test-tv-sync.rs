//! Exercise the desktop client against the local server image, including its real
//! enrollment helper. Use a local Docker engine with ghcr.io/second-light/sidelight-server:latest
//! already loaded (override with SIDELIGHT_SERVER_IMAGE). From the workspace root:
//! cargo test --locked --offline -p sidelight --bin sidelight tv_sync::integration::desktop_to_server -- --ignored --exact

use super::{Details, Error, Target, send, targets};
use idevice::remote_pairing::RpPairingFile;
use reqwest::Client;
use serde_json::{Value, json};
use sidelight_utils::apple_tv::{PairedTv, paired};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

struct Desktop(PathBuf);

impl Desktop {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("sidelight-tv-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let desktop = Self(dir);
        let mut list = Vec::new();
        for (n, name) in [(1, "Kitchen"), (2, "Studio")] {
            let mut pairing = RpPairingFile::generate("synthetic");
            pairing.alt_irk = Some(vec![n; 16]);
            let udid = format!("00008110-{n:016}");
            let file = desktop.0.join(format!("plume_{udid}.plist"));
            fs::write(file, pairing.to_bytes()).unwrap();
            list.push(PairedTv {
                udid,
                name: name.into(),
                model: "AppleTV14,1".into(),
            });
        }
        fs::write(
            desktop.0.join("apple-tvs.json"),
            serde_json::to_vec(&list).unwrap(),
        )
        .unwrap();
        assert!(paired(&desktop.0) == list);
        desktop
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let data = fs::read(&path).unwrap();
                (path, data)
            })
            .collect()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Keep stdout private even on failure. It can be the token or pairing.
fn docker(args: &[&str]) -> Vec<u8> {
    let output = Command::new("docker")
        .args(args)
        .output()
        .expect("Docker CLI");
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn text(args: &[&str]) -> String {
    std::str::from_utf8(&docker(args))
        .unwrap()
        .trim()
        .to_owned()
}

struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let result = Command::new("docker").args(["rm", "-f", &self.0]).output();
        if !result.is_ok_and(|out| out.status.success()) && !std::thread::panicking() {
            panic!("failed to remove test container {}", self.0);
        }
    }
}

struct Server {
    container: Container,
    port: u16,
    token: String,
    client: Client,
}

impl Server {
    async fn start(image: &str, enabled: bool) -> Self {
        let container = Container(text(&[
            "run",
            "--detach",
            "--rm",
            "--pull=never",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--tmpfs",
            "/data:mode=0700,uid=65532,gid=65532",
            "--tmpfs",
            "/state:mode=0700,uid=65532,gid=65532",
            "--publish",
            "127.0.0.1::8080",
            "--env",
            if enabled {
                "SIDELIGHT_ALLOW_WEB_SETUP=1"
            } else {
                "SIDELIGHT_ALLOW_WEB_SETUP=0"
            },
            "--",
            image,
        ]));
        let port = text(&["port", &container.0, "8080/tcp"])
            .strip_prefix("127.0.0.1:")
            .expect("loopback port")
            .parse()
            .unwrap();
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if client
                    .get(format!("http://127.0.0.1:{port}/healthz"))
                    .send()
                    .await
                    .is_ok_and(|response| response.status() == 200)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("test server did not become healthy");
        let token = text(&["exec", &container.0, "sidelight-server", "token"]);
        Self {
            container,
            port,
            token,
            client,
        }
    }

    fn details(&self) -> Details {
        Details::loopback(self.port, self.token.clone().into())
    }

    // Read the public API separately from the desktop client's interpretation.
    async fn post(&self, path: &str, body: Value) -> Value {
        self.client
            .post(format!("http://127.0.0.1:{}/api/v1/{path}", self.port))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn add(&self, name: &str, platform: &str) -> Target {
        let reply = self
            .post("devices", json!({"name":name, "platform":platform}))
            .await;
        Target {
            id: reply["id"].as_str().unwrap().into(),
            name: name.into(),
        }
    }

    async fn check(&self, target: &Target, enabled: bool, enrolled: bool) {
        let status = self
            .post("setup", json!({"action":"status", "deviceId":target.id}))
            .await;
        assert_eq!(status["status"], "ok");
        assert_eq!(status["enabled"], enabled);
        assert_eq!(status["enrolled"], enrolled);
        assert_eq!(status["linked"], false);
        assert_eq!(status["address"], "");
        assert_eq!(status["deviceWrites"], false);
    }

    fn record(&self, target: &Target) -> Vec<u8> {
        let path = format!("/state/devices/{}/ipad.plist", target.id);
        docker(&["exec", &self.container.0, "cat", &path])
    }
}

#[tokio::test]
#[ignore = "requires a local Docker engine and a loaded sidelight-server image"]
async fn desktop_to_server() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let desktop = Desktop::new();
    let before = desktop.snapshot();
    let tvs = paired(&desktop.0);
    let tv = &tvs[1];
    let copy =
        |details, target: &Target| send(details, desktop.0.clone(), tv.clone(), target.clone());
    let image = std::env::var("SIDELIGHT_SERVER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/second-light/sidelight-server:latest".into());
    {
        let off = Server::start(&image, false).await;
        let slot = off.add("TV", "tvos").await;
        assert_eq!(copy(off.details(), &slot).await, Err(Error::Disabled));
        off.check(&slot, false, false).await;
    }

    let server = Server::start(&image, true).await;
    let phone = server.add("Phone", "ios").await;
    let other = server.add("خانه\u{200c}ها", "tvos").await;
    let chosen = server
        .add("Family 👨\u{200d}👩\u{200d}👧\u{200e}", "tvos")
        .await;
    let listed = targets(server.details()).await.unwrap();
    assert!(listed.len() == 2 && listed.contains(&other) && listed.contains(&chosen));
    let wrong = Details::loopback(server.port, "0".repeat(64).into());
    assert_eq!(targets(wrong.clone()).await, Err(Error::Token));
    assert_eq!(copy(wrong, &chosen).await, Err(Error::Token));
    assert_eq!(copy(server.details(), &phone).await, Err(Error::Missing));
    let stale = Target {
        // Same displayed label, different raw name.
        name: chosen.name.trim_end_matches('\u{200e}').into(),
        ..chosen.clone()
    };
    assert_eq!(copy(server.details(), &stale).await, Err(Error::Missing));
    server.check(&chosen, true, false).await;
    assert!(desktop.snapshot() == before);

    copy(server.details(), &chosen).await.unwrap();
    server.check(&chosen, true, true).await;
    let saved = server.record(&chosen);
    let record: plist::Dictionary = plist::from_bytes(&saved).unwrap();
    assert!(record["platform"].as_string() == Some("tvos"));
    assert!(record["device"].as_string() == Some(tv.udid.as_str()));
    let source = desktop.0.join(format!("plume_{}.plist", tv.udid));
    assert!(record["pairing"].as_data() == Some(before[&source].as_slice()));

    // A different local identity proves that an occupied slot wasn't replaced.
    let second = send(
        server.details(),
        desktop.0.clone(),
        tvs[0].clone(),
        chosen.clone(),
    )
    .await;
    assert_eq!(second, Err(Error::Occupied));
    assert!(server.record(&chosen) == saved);
    server.check(&phone, true, false).await;
    server.check(&other, true, false).await;
    assert!(desktop.snapshot() == before);
}
