//! Code-approved server pairing on the Apple TV's LAN. This path never opens
//! desktop settings, copies a saved pairing or logs a code or pairing record.
use super::{PairAs, Waiting, pair_fresh, waiting};
use crate::by_code::{PairedTv, SEARCH};
use crate::enrollment::matches_product;
use idevice::remote_pairing::RpPairingFile;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

pub use super::package::Package;

pub mod web;

type Result<T> = std::result::Result<T, &'static str>;

const SAVE: &str = "could not save the private file. Choose a new name in a writable folder";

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
    let private = file
        .metadata()
        .is_ok_and(|meta| meta.permissions().mode() & 0o777 == 0o600);
    if !private || file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        // Part of a pairing is no use, and would stand in the next try's way.
        let _ = std::fs::remove_file(path);
        return Err(SAVE);
    }
    Ok(())
}

fn label(tv: &Waiting) -> String {
    // Bonjour names are untrusted terminal input.
    let name: String = tv
        .name
        .chars()
        .take(64)
        .flat_map(char::escape_debug)
        .collect();
    let at = tv.addresses.first().map(|address| address.ip().to_string());
    format!("{name} ({})", at.unwrap_or_default())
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
        while let Some(pin) = code("Six-digit code shown on this TV (within 3 minutes)") {
            if six_digits(&pin) {
                return pin;
            }
            eprintln!("Enter all six digits shown on the TV.");
        }
        // Drop the handshake without sending any code when it is cancelled.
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
    (tv, pairing, tunnel): (PairedTv, RpPairingFile, super::TunnelLink),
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
    use super::super::package::tests::{DEVICE, PRODUCT, fixture};
    use super::*;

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
    fn only_six_digits_and_single_line_device_choices() {
        assert!(six_digits("001234"));
        for code in ["", "12345", "1234567", "12 345", "1234ab", "12345678"] {
            assert!(!six_digits(code));
        }
        let tv = Waiting {
            name: "Lounge\n\u{1b}[2J\u{202e}".into(),
            model: PRODUCT.into(),
            addresses: vec!["192.0.2.1:49152".parse().unwrap()],
        };
        assert!(!label(&tv).chars().any(char::is_control));
        assert!(!label(&tv).contains('\u{202e}'));
        assert!(label(&tv).ends_with("(192.0.2.1)"));
    }
}
