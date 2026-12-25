//! What is on the enrolled device: its apps and provisioning profiles, only read. The answer is one line of JSON.
#![allow(clippy::result_large_err)] // the shared crates' own error type
use super::deliver::{Installed, LABEL};
use super::execute::{Code, lock, route};
use super::proof::Proofs;
use super::{Result, limited, probe, state, tailnet};
use plist::{Dictionary, Value as Plist};
use serde_json::{Value, json};
use sidelight_core::MobileProvision;
use sidelight_utils::Device;
use std::io::Write;
use std::path::Path;

const SECONDS: u64 = 150;

/// An app, with whether this server put that version of it there.
fn app(dir: &Path, device: &str, id: &str, info: &Dictionary) -> Value {
    let text = |key| info.get(key).and_then(Plist::as_string);
    let name = [text("CFBundleDisplayName"), text("CFBundleName")];
    let name = name.into_iter().flatten().find(|name| !name.is_empty());
    let app = Installed::of(info);
    let team = app.team.clone().unwrap_or_default();
    let server = Proofs::load(dir, id).owned(&app, device, &team).is_some();
    json!({
        "bundleId": id,
        "name": name.unwrap_or(id),
        "version": app.version.short,
        "build": app.version.build,
        "teamId": team,
        "server": server,
    })
}

fn profile(profile: &MobileProvision) -> Value {
    let id = profile.entitlements().get("application-identifier");
    let id = id.and_then(Plist::as_string).unwrap_or_default();
    json!({
        "name": profile.name(),
        // Without its prefix
        "bundleId": id.split_once('.').map_or(id, |(_, id)| id),
        "teamId": profile.team().unwrap_or_default(),
        "expiresAt": profile.expiration_date().to_xml_format(),
    })
}

async fn read(dir: &Path, device: &Device) -> std::result::Result<Value, sidelight_utils::Error> {
    let mut service = device.link(LABEL)?.installation_proxy().await?;
    let found = service.get_apps(Some("User"), None).await?;
    let mut apps: Vec<_> = found
        .iter()
        .filter_map(|(id, info)| Some(app(dir, &device.udid, id, info.as_dictionary()?)))
        .collect();
    apps.sort_by_key(|app| app["bundleId"].to_string());
    let held = device.link(LABEL)?.misagent().await?.copy_all().await?;
    let read = held
        .into_iter()
        .filter_map(|bytes| MobileProvision::load_with_bytes(bytes).ok());
    let mut profiles: Vec<_> = read.map(|p| profile(&p)).collect();
    profiles.sort_by_key(|p| (p["bundleId"].to_string(), p["expiresAt"].to_string()));
    Ok(json!({"status": "ok", "apps": apps, "profiles": profiles}))
}

async fn work(
    dir: &Path,
    get: impl Fn(&str) -> Option<String>,
) -> std::result::Result<Value, Code> {
    let address = get("SIDELIGHT_DEVICE_ADDRESS").and_then(|a| a.parse().ok());
    let address = address.ok_or(Code::NotConfigured)?;
    let (udid, mut pairing) = state::load(dir).map_err(|_| Code::EnrollmentInvalid)?;
    let _held = lock(dir)?;
    let way = tailnet::Route::open(dir, address).await.map_err(route)?;
    let done = async {
        let tunnel = probe::handshake(&way, &mut pairing).await.map_err(route)?;
        let reported = probe::reported(&tunnel).await;
        probe::identity(&udid, reported.as_deref()).map_err(|_| Code::DeviceIdentityMismatch)?;
        let device = Device::away("".into(), &udid, tunnel).await;
        let found = read(dir, &device).await;
        found.map_err(|_| Code::DeviceUnreachable)
    }
    .await;
    let _ = way.stop().await;
    done
}

/// An error here means no answer was given.
pub async fn run(dir: &Path, mut output: impl Write) -> Result<()> {
    let get = |name: &str| std::env::var(name).ok();
    let found = limited(SECONDS, async { Ok(work(dir, get).await) }).await;
    let found = found.unwrap_or_else(|why| match why {
        "time limit expired" => Err(Code::TimeLimit),
        _ => Err(Code::Interrupted),
    });
    let answer = found.unwrap_or_else(|code| json!({"status": "error", "code": code}));
    let said = writeln!(output, "{answer}").and_then(|()| output.flush());
    said.map_err(|_| "nobody took the answer")
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;

    #[test]
    fn an_app_is_the_servers_only_with_its_proof() {
        let dir = scratch().unwrap();
        let team = "ABCDE12345";
        let id = "org.example.app.ABCDE12345";
        let entitlements = Dictionary::from_iter([
            (
                "application-identifier".to_owned(),
                Plist::from(format!("{team}.{id}")),
            ),
            (
                "com.apple.developer.team-identifier".to_owned(),
                team.into(),
            ),
        ]);
        let mut info = Dictionary::from_iter([
            ("CFBundleShortVersionString".to_owned(), Plist::from("1.0")),
            ("CFBundleVersion".to_owned(), "7".into()),
            ("CFBundleName".to_owned(), "Example".into()),
            ("Entitlements".to_owned(), Plist::Dictionary(entitlements)),
        ]);
        let expected = |name: &str, server: bool| {
            json!({
                "bundleId": id, "name": name, "version": "1.0", "build": "7",
                "teamId": team, "server": server,
            })
        };
        let shown = |info: &Dictionary| app(dir.path(), "device", id, info);
        assert_eq!(shown(&info), expected("Example", false));
        let installed = Installed::of(&info);
        let proofs = json!({"confirmed": {
            "ipa": "a".repeat(64), "team": team, "device": "device",
            "signed_as": installed.signed_as, "version": installed.version,
            "profiles": [], "expires": "2999-01-01T00:00:00Z", "copy": {"is": null},
        }});
        let proofs: Proofs = serde_json::from_value(proofs).unwrap();
        proofs.save(dir.path(), id).unwrap();
        info.insert("CFBundleDisplayName".into(), "Shown".into());
        assert_eq!(shown(&info), expected("Shown", true));
        let another = app(dir.path(), "another", id, &info);
        assert_eq!(another["server"], false);
        let bare = app(dir.path(), "device", "org.example.bare", &Dictionary::new());
        assert_eq!(
            (&bare["name"], &bare["teamId"]),
            (&json!("org.example.bare"), &json!(""))
        );
    }

    #[tokio::test]
    async fn nothing_is_tried_without_an_address_and_an_enrollment() {
        let dir = scratch().unwrap();
        for address in [None, Some("nonsense")] {
            let asked = work(dir.path(), |_| address.map(str::to_owned)).await;
            assert_eq!(asked, Err(Code::NotConfigured));
        }
        let asked = work(dir.path(), |_| Some("192.0.2.1".into())).await;
        assert_eq!(asked, Err(Code::EnrollmentInvalid));
    }
}
