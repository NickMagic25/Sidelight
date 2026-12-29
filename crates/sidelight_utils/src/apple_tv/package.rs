//! The one file format that carries an Apple TV pairing to a server, and the
//! desktop's saved pairing put into it. Reading never changes what is saved.
use crate::by_code::{PairedTv, paired, pairing_path};
use crate::enrollment::{matches_product, valid_device};
use idevice::remote_pairing::RpPairingFile;
use serde::{Deserialize, Serialize};
use sidelight_core::developer::Platform;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;

type Result<T> = std::result::Result<T, &'static str>;

const MAGIC: &[u8] = b"SLTV\x01";
const LIMIT: u64 = 16_384;
const INVALID: &str = "invalid_request";
const STALE: &str = "this Apple TV's pairing has changed or was removed. Choose the TV again";
const MODEL: &str =
    "Sidelight didn't save this Apple TV's exact model. Pair the TV from the server instead";
const UNREADABLE: &str =
    "could not read this Apple TV's saved pairing. Pair the TV with Sidelight again";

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

/// The pairing Sidelight saved for `tv`, packaged for a server. It is the same
/// trust, not a new pairing: removing it on the TV ends access for both.
/// `tv` must still be exactly as listed. The file can't prove which TV it is
/// for, so the server checks the TV's own answer whenever it connects.
pub fn saved_package(dir: &Path, tv: &PairedTv) -> Result<Vec<u8>> {
    let list = paired(dir);
    let mut listed = list
        .iter()
        .filter(|saved| saved.udid.eq_ignore_ascii_case(&tv.udid));
    // The ID becomes part of a file name, so it must be only an ID.
    if !valid_device(&tv.udid) || listed.next() != Some(tv) || listed.next().is_some() {
        return Err(STALE);
    }
    if !matches_product(Platform::Tvos, &tv.model) {
        return Err(MODEL);
    }
    let file = open_saved(&pairing_path(dir, &tv.udid)).map_err(|_| UNREADABLE)?;
    let pairing = read_pairing(file).ok_or(UNREADABLE)?;
    Package::encode(&tv.udid, &tv.model, &pairing).map_err(|_| UNREADABLE)
}

/// Opens a regular file at `path` itself, never what a link there points to.
fn open_saved(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Nonblocking, so a pipe there can't hold up the app.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(std::io::ErrorKind::InvalidInput.into()),
    }
}

/// `RpPairingFile::from_bytes` logs the private key at debug level, and
/// `RUST_LOG` can put that in Sidelight's log, so the fields are read here.
fn read_pairing(input: impl Read) -> Option<RpPairingFile> {
    let mut bytes = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let mut saved: plist::Dictionary = plist::from_bytes(&bytes).ok()?;
    let mut data = |key| saved.remove(key)?.into_data();
    let public_key: [u8; 32] = data("public_key")?.try_into().ok()?;
    let private_key: [u8; 32] = data("private_key")?.try_into().ok()?;
    let alt_irk = data("alt_irk")?;
    Some(RpPairingFile {
        e_private_key: private_key.into(),
        e_public_key: public_key.as_slice().try_into().ok()?,
        identifier: saved.remove("identifier")?.into_string()?,
        alt_irk: Some(alt_irk),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::by_code::{LIST, save_paired};
    use sidelight_core::replace_file;
    use std::path::PathBuf;

    pub(crate) const DEVICE: &str = "00008110-0000000000000001";
    pub(crate) const PRODUCT: &str = "AppleTV14,1";

    pub(crate) fn fixture() -> RpPairingFile {
        let mut pairing = RpPairingFile::generate("test-server");
        pairing.alt_irk = Some(vec![7; 16]);
        pairing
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

    /// A data folder as the desktop leaves it: its own list and pairing file.
    fn desktop(name: &str) -> (PathBuf, PairedTv, RpPairingFile) {
        let dir = std::env::temp_dir().join(format!("sidelight-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let tv = PairedTv {
            udid: DEVICE.into(),
            name: "Living Room".into(),
            model: PRODUCT.into(),
        };
        let pairing = fixture();
        replace_file(&pairing_path(&dir, DEVICE), &pairing.to_bytes()).unwrap();
        save_paired(&dir, std::slice::from_ref(&tv)).unwrap();
        (dir, tv, pairing)
    }

    #[test]
    fn a_saved_pairing_reaches_the_server_format_whole_and_is_left_alone() {
        let (dir, tv, pairing) = desktop("copy");
        let snapshot = || {
            let mut files: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .map(|path| (path.clone(), std::fs::read(path).unwrap()))
                .collect();
            files.sort();
            files
        };
        let before = snapshot();
        let bytes = saved_package(&dir, &tv).unwrap();
        assert!(snapshot() == before);
        let (id, restored) = Package::decode(bytes.as_slice()).unwrap();
        assert_eq!(id, DEVICE);
        assert!(restored.to_bytes() == pairing.to_bytes());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_tv_exactly_as_listed_is_packaged() {
        let (dir, tv, _) = desktop("stale");
        for stale in [
            PairedTv {
                name: "Den".into(),
                ..tv.clone()
            },
            PairedTv {
                model: "AppleTV11,1".into(),
                ..tv.clone()
            },
            PairedTv {
                udid: "00008110-0000000000000002".into(),
                ..tv.clone()
            },
        ] {
            assert_eq!(saved_package(&dir, &stale), Err(STALE));
        }
        save_paired(&dir, &[tv.clone(), tv.clone()]).unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(STALE));
        save_paired(&dir, &[]).unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(STALE));
        std::fs::write(dir.join(LIST), b"damaged").unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(STALE));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_listed_tv_needs_a_real_id_and_an_exact_model() {
        let (dir, tv, pairing) = desktop("identity");
        // Readable through the path the ID would make, so only the ID check stops it.
        std::fs::create_dir(dir.join("plume_x")).unwrap();
        std::fs::write(dir.join("other.plist"), pairing.to_bytes()).unwrap();
        let outside = PairedTv {
            udid: "x/../other".into(),
            ..tv.clone()
        };
        assert!(pairing_path(&dir, &outside.udid).exists());
        save_paired(&dir, std::slice::from_ref(&outside)).unwrap();
        assert_eq!(saved_package(&dir, &outside), Err(STALE));
        for model in ["", "J255AP", "iPhone18,3", "AppleTV"] {
            let listed = PairedTv {
                model: model.into(),
                ..tv.clone()
            };
            save_paired(&dir, std::slice::from_ref(&listed)).unwrap();
            assert_eq!(saved_package(&dir, &listed), Err(MODEL));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_damaged_or_oversized_saved_pairing_is_refused() {
        let (dir, tv, pairing) = desktop("damaged");
        let path = pairing_path(&dir, DEVICE);
        let good = pairing.to_bytes();
        let mut unfinished = pairing.clone();
        unfinished.alt_irk = None;
        let mut mixed = pairing.clone();
        mixed.e_public_key = fixture().e_public_key;
        let mut oversized = good.clone();
        oversized.resize(LIMIT as usize + 1, b'\n');
        for bad in [
            Vec::new(),
            good[..good.len() / 2].to_vec(),
            b"<plist><dict><key>HostID</key><string>x</string></dict></plist>".to_vec(),
            unfinished.to_bytes(),
            mixed.to_bytes(),
            oversized,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(saved_package(&dir, &tv), Err(UNREADABLE));
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(UNREADABLE));
        std::fs::create_dir(&path).unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(UNREADABLE));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_saved_pairing_is_not_followed() {
        let (dir, tv, _) = desktop("link");
        let path = pairing_path(&dir, DEVICE);
        let elsewhere = dir.join("elsewhere.plist");
        std::fs::rename(&path, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        assert_eq!(saved_package(&dir, &tv), Err(UNREADABLE));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
