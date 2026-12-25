//! Code-approved server pairing on the Apple TV's LAN. This path never opens
//! desktop settings, copies a saved pairing or logs a code or pairing record.
use super::{PairAs, SEARCH, Waiting, pair_fresh, waiting};
use crate::enrollment::{matches_product, valid_device};
use idevice::remote_pairing::RpPairingFile;
use serde::{Deserialize, Serialize};
use sidelight_core::developer::Platform;
use std::io::{IsTerminal, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

pub mod web;

/// The paired Bonjour record must identify the original LAN peer. Never
/// follow another address listed alongside it.
pub(super) fn paired_address(
    selected: IpAddr,
    advertised: SocketAddr,
) -> std::result::Result<SocketAddr, crate::Error> {
    if advertised.port() < 1024 {
        return Err(crate::Error::Other("invalid TV service port".into()));
    }
    Ok(SocketAddr::new(selected, advertised.port()))
}

type Result<T> = std::result::Result<T, &'static str>;

const MAGIC: &[u8] = b"SLTV\x01";
const LIMIT: u64 = 16_384;
const INVALID: &str = "invalid_request";
const SAVE: &str = "could not save the private file. Choose a new name in a writable folder";

/// Only the fields used by RemotePairing and the authenticated hardware identity.
/// Decode fixed-size keys here so an uploaded file never reaches a plist parser.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    device: String,
    product: String,
    identifier: String,
    public_key: [u8; 32],
    private_key: [u8; 32],
    alt_irk: [u8; 16],
}

impl Package {
    /// Package a new, verified TV pairing for transport to the selected server.
    pub fn encode(device: &str, product: &str, pairing: &RpPairingFile) -> Result<Vec<u8>> {
        let package = Self {
            device: device.into(),
            product: product.into(),
            identifier: pairing.identifier().into(),
            public_key: pairing.e_public_key.to_bytes(),
            private_key: pairing.e_private_key.to_bytes(),
            alt_irk: pairing
                .alt_irk()
                .ok_or(INVALID)?
                .try_into()
                .map_err(|_| INVALID)?,
        };
        let mut bytes = MAGIC.to_vec();
        serde_json::to_writer(&mut bytes, &package).map_err(|_| INVALID)?;
        // Do not hand the user a file the server cannot accept.
        Self::decode(bytes.as_slice())?;
        Ok(bytes)
    }

    /// Validate a bounded upload offline. The server still checks the device on every connection.
    pub fn decode(input: impl Read) -> Result<(String, RpPairingFile)> {
        let mut bytes = Vec::new();
        input
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 > LIMIT {
            return Err(INVALID);
        }
        let payload = bytes.strip_prefix(MAGIC).ok_or(INVALID)?;
        let package: Self = serde_json::from_slice(payload).map_err(|_| INVALID)?;
        if !valid_device(&package.device)
            || !matches_product(Platform::Tvos, &package.product)
            || !uuid::Uuid::try_parse(&package.identifier)
                .is_ok_and(|id| !id.is_nil() && id.to_string() == package.identifier)
            || package.alt_irk == [0; 16]
            || package.private_key == [0; 32]
        {
            return Err(INVALID);
        }
        let pairing = RpPairingFile {
            e_private_key: package.private_key.into(),
            e_public_key: package
                .public_key
                .as_slice()
                .try_into()
                .map_err(|_| INVALID)?,
            identifier: package.identifier,
            alt_irk: Some(package.alt_irk.to_vec()),
        };
        if pairing.e_private_key.verifying_key() != pairing.e_public_key {
            return Err(INVALID);
        }
        Ok((package.device, pairing))
    }
}

// Check for mistakes before the TV grants access. create_new is the actual
// no-overwrite guarantee, even for dangling symlinks and simultaneous writers.
fn available(path: &Path) -> Result<()> {
    if path.file_name().is_none()
        || path
            .parent()
            .is_some_and(|p| !p.as_os_str().is_empty() && !p.is_dir())
    {
        return Err(SAVE);
    }
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(SAVE),
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| SAVE)?;
    if file.metadata().map_err(|_| SAVE)?.permissions().mode() & 0o777 != 0o600 {
        return Err(SAVE);
    }
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| SAVE)
}

fn label(tv: &Waiting) -> String {
    // Bonjour names are untrusted terminal input.
    let name: String = tv
        .name
        .chars()
        .take(64)
        .flat_map(char::escape_debug)
        .collect();
    format!("{name} ({})", tv.address.ip())
}

/// Shared by both terminal tools. Their UI supplies selection and hidden input.
pub async fn pair(
    path: &Path,
    choose: impl FnOnce(&str, &[String]) -> Option<usize>,
    code: impl Fn(&str) -> Option<String>,
) -> Result<()> {
    available(path)?;
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err("live commands require a private terminal");
    }
    if crate::no_real_devices() {
        return Err("device discovery disabled in this build");
    }
    eprintln!("Looking for Apple TVs on this network. Keep Remote App and Devices open.");
    let tvs = waiting(SEARCH)
        .await
        .map_err(|_| "could not start Bonjour")?;
    if tvs.is_empty() {
        return Err(
            "no TV found. On the same network, open Settings > Remotes and Devices > Remote App and Devices on the TV",
        );
    }
    let choices: Vec<_> = tvs.iter().map(label).collect();
    let selected = choose(
        "Allow Sidelight Server to manage apps on which Apple TV?",
        &choices,
    )
    .and_then(|index| tvs.get(index))
    .ok_or("cancelled")?;
    let cancelled = tokio::sync::Notify::new();
    let prompt = || async {
        while let Some(pin) = code("Six-digit code shown on this TV") {
            if six_digits(&pin) {
                return pin;
            }
            eprintln!("Enter all six digits shown on the TV.");
        }
        // Drop the handshake without sending any code when the owner cancels.
        cancelled.notify_one();
        std::future::pending().await
    };
    let fresh = pair_fresh(selected, PairAs::ServerFile, prompt);
    let verified = tokio::select! {
        _ = cancelled.notified() => return Err("cancelled"),
        paired = tokio::time::timeout(Duration::from_secs(180), fresh) =>
            paired.map_err(|_| "pairing timed out")?
                .map_err(|_| "could not pair and verify the TV. Reopen its pairing page and try again")?,
    };
    let bytes = package(selected, verified).await?;
    write_file(path, &bytes)?;
    let shown: String = path
        .to_string_lossy()
        .chars()
        .flat_map(char::escape_debug)
        .collect();
    println!(
        "Pairing saved to {shown}. Upload it to this TV on your server over HTTPS, then delete this copy. Anyone with the file can access the TV."
    );
    Ok(())
}

async fn package(
    selected: &Waiting,
    (tv, pairing, tunnel): (super::PairedTv, RpPairingFile, super::TunnelLink),
) -> Result<Vec<u8>> {
    let open = tunnel.0.lock().await;
    let product = open
        .1
        .properties
        .get("ProductType")
        .and_then(plist::Value::as_string)
        .ok_or("the Apple TV did not report its hardware model")?;
    if [selected.model.as_str(), tv.model.as_str()]
        .iter()
        .any(|model| model.contains(',') && *model != product)
    {
        return Err("the device does not match the selected Apple TV");
    }
    Package::encode(&tv.udid, product, &pairing)
        .map_err(|_| "could not confirm the Apple TV pairing")
}

fn six_digits(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "00008110-0000000000000001";
    const PRODUCT: &str = "AppleTV14,1";

    fn fixture() -> RpPairingFile {
        let mut pairing = RpPairingFile::generate("test-server");
        pairing.alt_irk = Some(vec![7; 16]);
        pairing
    }

    #[test]
    fn private_file_round_trip_never_replaces_an_existing_path() {
        use std::{fs, os::unix::fs::symlink};
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("TV.sltv");
        assert!(available(&dir.join("missing/TV.sltv")).is_err());
        let pairing = fixture();
        let bytes = Package::encode(DEVICE, PRODUCT, &pairing).unwrap();
        available(&path).unwrap();
        write_file(&path, &bytes).unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(available(&path).is_err());
        assert!(write_file(&path, b"replacement").is_err());
        let (id, restored) = Package::decode(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(id, DEVICE);
        assert_eq!(restored.identifier(), pairing.identifier());
        assert_eq!(restored.public_key_bytes(), pairing.public_key_bytes());
        assert!(restored.alt_irk() == pairing.alt_irk());
        let link = dir.join("link");
        symlink(dir.join("missing"), &link).unwrap();
        assert!(available(&link).is_err());
        assert!(write_file(&link, &bytes).is_err());
        assert!(!dir.join("missing").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reject_wrong_family_unfinished_pairing_and_inconsistent_keys() {
        let mut pairing = RpPairingFile::generate("unfinished");
        let check = |pairing: &RpPairingFile| Package::encode(DEVICE, PRODUCT, pairing);
        assert!(check(&pairing).is_err());
        pairing.alt_irk = Some(vec![1; 15]);
        assert!(check(&pairing).is_err());
        pairing = fixture();
        assert!(Package::encode("not-an-id", PRODUCT, &pairing).is_err());
        for wrong in [
            "iPhone18,3",
            "iPad14,8",
            "AppleTV",
            "AppleTV14,1x",
            "AppleTV,",
        ] {
            assert!(Package::encode(DEVICE, wrong, &pairing).is_err());
        }
        pairing.e_public_key = fixture().e_public_key;
        assert!(check(&pairing).is_err());
        pairing = fixture();
        pairing.identifier = "untrusted".to_owned();
        assert!(check(&pairing).is_err());
    }

    #[test]
    fn only_a_bounded_versioned_package_is_accepted() {
        let pairing = fixture();
        let bytes = Package::encode(DEVICE, PRODUCT, &pairing).unwrap();
        for invalid in [
            &[][..],
            pairing.to_bytes().as_slice(),
            &bytes[1..],
            &bytes[..bytes.len() - 1],
        ] {
            assert!(Package::decode(invalid).is_err());
        }
        let mut bad = bytes.clone();
        bad[MAGIC.len() - 1] = 2;
        assert!(Package::decode(bad.as_slice()).is_err());
        let mut data: serde_json::Value = serde_json::from_slice(&bytes[MAGIC.len()..]).unwrap();
        data["address"] = "192.0.2.1".into();
        let mut extra = MAGIC.to_vec();
        serde_json::to_writer(&mut extra, &data).unwrap();
        assert!(Package::decode(extra.as_slice()).is_err());
        let mut input = std::io::Cursor::new(vec![b' '; LIMIT as usize + 100]);
        input.get_mut()[..bytes.len()].copy_from_slice(&bytes);
        assert!(Package::decode(&mut input).is_err());
        assert_eq!(input.position(), LIMIT + 1);
    }

    #[test]
    fn only_six_digits_and_single_line_device_choices() {
        assert!(six_digits("001234"));
        for code in ["", "12345", "1234567", "12 345", "1234ab", "12345678"] {
            assert!(!six_digits(code));
        }
        let tv = Waiting {
            name: "Lounge\n\u{1b}[2J\u{202e}".into(),
            model: PRODUCT.into(),
            address: "192.0.2.1:49152".parse().unwrap(),
        };
        assert!(!label(&tv).chars().any(char::is_control));
        assert!(!label(&tv).contains('\u{202e}'));
        assert!(label(&tv).ends_with("(192.0.2.1)"));
    }
}
