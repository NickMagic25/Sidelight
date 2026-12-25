//! What is on the enrolled device: its apps and provisioning profiles, only read. The answer is one line of JSON.
#![allow(clippy::result_large_err)] // the shared crates' own error type
use super::deliver::{Installed, LABEL};
use super::execute::{Code, lock, route};
use super::proof::Proofs;
use super::{Result, limited, probe, state, tailnet};
use plist::{Date, Dictionary, Value as Plist};
use serde_json::{Value, json};
use sidelight_core::MobileProvision;
use sidelight_utils::Device;
use sidelight_utils::contents::{self, Profile};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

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

fn inventory(
    dir: &Path,
    device: &str,
    found: HashMap<String, Plist>,
    held: Vec<Vec<u8>>,
    now: SystemTime,
) -> Value {
    // The desktop profile carries certificates for comparing replacements and
    // a display name for the team. Only the bare team ID belongs in the reply.
    let (profiles, teams): (Vec<_>, Vec<_>) = held
        .into_iter()
        .filter_map(|bytes| MobileProvision::load_with_bytes(bytes).ok())
        .map(|p| (Profile::from(&p), p.team().unwrap_or_default().to_owned()))
        .unzip();
    let mut apps: Vec<_> = found
        .into_iter()
        .filter_map(|(id, info)| {
            let info = info.as_dictionary().filter(|d| contents::sideloaded(d))?;
            let mut row = app(dir, device, &id, info);
            if let Some(expires) = contents::runs_out(&profiles, &id) {
                row["expiresAt"] = Date::from(expires).to_xml_format().into();
            }
            Some(row)
        })
        .collect();
    apps.sort_by_key(|app| app["bundleId"].to_string());
    let mut rows: Vec<_> = profiles
        .iter()
        .zip(teams)
        .map(|(p, team)| {
            json!({
                "name": p.name,
                "bundleId": p.app_id,
                "teamId": team,
                "expiresAt": Date::from(p.expires).to_xml_format(),
                "old": p.old(&profiles, now),
            })
        })
        .collect();
    rows.sort_by_key(|p| (p["bundleId"].to_string(), p["expiresAt"].to_string()));
    json!({"status": "ok", "apps": apps, "profiles": rows})
}

/// The handshake also carries device identifiers. Report only a known model
/// name, a numeric OS version for a recognized family and an explicit flag.
fn details(reply: &mut Value, properties: &HashMap<String, Plist>) {
    let (product, version, developer_mode) = contents::tunnel_facts(properties);
    if let Some(enabled) = developer_mode {
        reply["developerMode"] = enabled.into();
    }
    let system = match product {
        Some(p) if p.starts_with("iPhone") => "iOS",
        Some(p) if p.starts_with("iPad") => "iPadOS",
        Some(p) if p.starts_with("AppleTV") => "tvOS",
        _ => return,
    };
    if let Some(model) = product.and_then(contents::model_name) {
        reply["model"] = model.into();
    }
    if let Some(version) = version
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        reply["system"] = format!("{system} {version}").into();
    }
}

async fn read(dir: &Path, device: &Device) -> std::result::Result<Value, sidelight_utils::Error> {
    let link = device.link(LABEL)?;
    let found = link
        .installation_proxy()
        .await?
        .get_apps(Some("User"), None)
        .await?;
    let held = link.misagent().await?.copy_all().await?;
    let mut reply = inventory(dir, &device.udid, found, held, SystemTime::now());
    if let Some(tunnel) = &device.tunnel {
        details(&mut reply, &tunnel.0.lock().await.1.properties);
    }
    Ok(reply)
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
        let device = probe::device(&udid, tunnel)
            .await
            .map_err(|_| Code::DeviceIdentityMismatch)?;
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

    fn user_app(signer: &str) -> Plist {
        Plist::Dictionary(Dictionary::from_iter([
            ("SignerIdentity".to_owned(), Plist::from(signer)),
            ("CFBundleName".to_owned(), "Example".into()),
            ("CFBundleShortVersionString".to_owned(), "1.2".into()),
            ("CFBundleVersion".to_owned(), "3".into()),
            ("Path".to_owned(), "/private/app".into()),
        ]))
    }

    #[test]
    fn only_sideloaded_apps_are_listed_and_unknown_expiry_is_omitted() {
        let dir = scratch().unwrap();
        let found = HashMap::from([
            (
                "store".into(),
                user_app("Apple iPhone OS Application Signing"),
            ),
            (
                "beta".into(),
                user_app("Apple iPhone OS Beta Application Signing"),
            ),
            ("dev".into(), user_app("Apple Development: Private Name")),
            ("unknown".into(), Plist::Dictionary(Dictionary::new())),
            ("malformed".into(), Plist::from("not an app")),
        ]);
        let answer = inventory(
            dir.path(),
            "private-device",
            found,
            vec![],
            SystemTime::now(),
        );
        assert_eq!(
            answer,
            json!({
                "status": "ok", "profiles": [],
                "apps": [
                    {"bundleId": "dev", "name": "Example", "version": "1.2", "build": "3", "teamId": "", "server": false},
                    {"bundleId": "unknown", "name": "unknown", "version": "", "build": "", "teamId": "", "server": false}
                ]
            })
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// Synthetic provisioning data with private fields that must stay local.
    fn profile(id: &str, uuid: &str, end: &str, certificate: u8) -> Vec<u8> {
        let entitlements = Dictionary::from_iter([(
            "application-identifier".to_owned(),
            Plist::from(format!("ABCDE12345.{id}")),
        )]);
        let fields = Dictionary::from_iter([
            ("Name".to_owned(), Plist::from("Example")),
            ("UUID".to_owned(), uuid.into()),
            ("TeamName".to_owned(), "private-team-name".into()),
            (
                "TeamIdentifier".to_owned(),
                Plist::Array(vec!["ABCDE12345".into()]),
            ),
            (
                "ProvisionedDevices".to_owned(),
                Plist::Array(vec!["private-udid".into()]),
            ),
            (
                "DeveloperCertificates".to_owned(),
                Plist::Array(vec![Plist::Data(vec![certificate])]),
            ),
            (
                "ExpirationDate".to_owned(),
                Plist::Date(Date::from_xml_format(end).unwrap()),
            ),
            ("Entitlements".to_owned(), Plist::Dictionary(entitlements)),
        ]);
        let mut data = Vec::new();
        Plist::Dictionary(fields).to_writer_xml(&mut data).unwrap();
        data
    }

    #[test]
    fn expiry_and_replacement_match_desktop_without_sending_profile_secrets() {
        let dir = scratch().unwrap();
        let found = HashMap::from([
            ("org.example.app".into(), user_app("Development")),
            ("org.example.other".into(), user_app("Development")),
        ]);
        let end = |year| format!("{year}-01-01T00:00:00Z");
        let held = vec![
            profile("org.example.app", "new", &end(2030), 1),
            profile("org.example.*", "wildcard", &end(2032), 1),
            profile("org.example.app", "other-certificate", &end(2027), 2),
            profile("org.example.app", "replaced", &end(2028), 1),
            profile("expired", "gone", &end(2025), 2),
            b"not a profile".to_vec(),
        ];
        let now = Date::from_xml_format(&end(2026)).unwrap().into();
        let answer = inventory(dir.path(), "private-device", found, held, now);
        assert_eq!(answer["apps"][0]["expiresAt"], end(2030));
        assert_eq!(answer["apps"][1]["expiresAt"], end(2032));
        let row = |id: &str, year, old: bool| {
            json!({
                "name": "Example", "teamId": "ABCDE12345", "bundleId": id,
                "expiresAt": end(year), "old": old,
            })
        };
        assert_eq!(
            answer["profiles"],
            json!([
                row("expired", 2025, true),
                row("org.example.*", 2032, false),
                row("org.example.app", 2027, false),
                row("org.example.app", 2028, true),
                row("org.example.app", 2030, false),
            ])
        );
    }

    #[test]
    fn only_known_device_details_leave_the_handshake() {
        let mut properties = HashMap::from([
            ("UniqueDeviceID".into(), Plist::from("private-identifier")),
            ("SerialNumber".into(), "private-serial".into()),
            ("ProductType".into(), "iPhone18,3".into()),
            ("OSVersion".into(), "26.2".into()),
            ("DeveloperModeStatus".into(), false.into()),
        ]);
        let report = |properties: &HashMap<String, Plist>| {
            let mut answer = json!({});
            details(&mut answer, properties);
            answer
        };
        assert_eq!(
            report(&properties),
            json!({
                "model": "iPhone 17", "system": "iOS 26.2", "developerMode": false
            })
        );
        properties.insert("ProductType".into(), "iPad14,8".into());
        properties.insert("DeveloperModeStatus".into(), true.into());
        assert_eq!(
            report(&properties),
            json!({
                "model": "iPad Air 11-inch (M2)", "system": "iPadOS 26.2", "developerMode": true
            })
        );
        properties.insert("ProductType".into(), "AppleTV14,1".into());
        assert_eq!(
            report(&properties),
            json!({
                "model": "Apple TV 4K (3rd generation)", "system": "tvOS 26.2", "developerMode": true
            })
        );
        properties.insert("ProductType".into(), "iPad99,1".into());
        properties.remove("DeveloperModeStatus");
        assert_eq!(report(&properties), json!({"system": "iPadOS 26.2"}));
        properties.insert("DeveloperModeStatus".into(), "unavailable".into());
        properties.insert("OSVersion".into(), "private-error".into());
        assert_eq!(report(&properties), json!({}));
        assert_eq!(report(&HashMap::new()), json!({}));
    }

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
