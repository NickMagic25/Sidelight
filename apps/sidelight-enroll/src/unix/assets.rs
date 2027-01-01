//! The files a person uploads to sign with: their own certificate and its profiles, tweaks, entitlements and icons,
//! each in a private folder of its own. Checked once when uploaded, and read again from private copies for each
//! signing. A certificate is kept as the desktop keeps one, so its .p12 and password don't stay.
use super::execute::Code;
use super::{Result, scratch, state};
use plist::{Dictionary, Value};
use serde::Serialize;
use serde_json::json;
use sidelight_core::MachO;
use sidelight_utils::own_certificate::{self, ImportRefusal, OwnCertificate};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

type Run<T> = std::result::Result<T, Code>;

const P12: &str = "certificate.p12";
const PASSWORD: &str = "password";
const KEPT: &str = "certificates";
const ENTITLEMENTS: &str = "entitlements.plist";
const ICON: &str = "icon.png";
const NAME: &str = "name";
const TWEAKS: [&str; 5] = [
    "tweak.deb",
    "tweak.dylib",
    "tweak.appex.zip",
    "tweak.framework.zip",
    "tweak.bundle.zip",
];
const PROFILES: usize = 64;
const SMALL: u64 = 1 << 20;
const PICTURE: u64 = 32 << 20;
const TWEAK: u64 = 256 << 20;
/// What a zipped tweak may unpack to.
const UNPACKED: u64 = 1 << 30;
const FILES: usize = 20_000;

fn written(error: &std::io::Error) -> Code {
    match error.kind() {
        std::io::ErrorKind::StorageFull => Code::NoSpace,
        _ => Code::InternalError,
    }
}

/// Where the server keeps them, each folder named by its ID.
pub struct Assets {
    pub uploaded: PathBuf,
    /// Certificates the deployment mounts, opened where no backup takes them.
    pub mounted: Option<PathBuf>,
}

impl From<PathBuf> for Assets {
    fn from(uploaded: PathBuf) -> Self {
        Self {
            uploaded,
            mounted: None,
        }
    }
}

impl Assets {
    fn folder(&self, id: &str) -> Run<PathBuf> {
        Self::within(&self.uploaded, id)
    }

    fn within(root: &Path, id: &str) -> Run<PathBuf> {
        let folder = root.join(id);
        match folder.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Code::AssetMissing),
            _ => state::directory(&folder).map_err(|_| Code::AssetInvalid)?,
        }
        Ok(folder)
    }

    pub fn certificate(&self, id: &str) -> Run<OwnCertificate> {
        let folder = match (self.folder(id), &self.mounted) {
            (Err(Code::AssetMissing), Some(mounted)) => Self::within(mounted, id),
            (found, _) => found,
        }?;
        certificate(&folder).ok_or(Code::AssetInvalid)
    }

    /// A private copy in the empty folder `into`, under the name it has in an app.
    pub fn tweak(&self, id: &str, into: &Path) -> Run<PathBuf> {
        tweak(&self.folder(id)?, into)
    }

    pub fn entitlements(&self, id: &str, into: &Path) -> Run<(PathBuf, Dictionary)> {
        entitlements(&self.folder(id)?, into)
    }

    pub fn icon(&self, id: &str, into: &Path) -> Run<PathBuf> {
        icon(&self.folder(id)?, into)
    }
}

/// The one certificate kept in `folder`.
fn certificate(folder: &Path) -> Option<OwnCertificate> {
    let mut kept = own_certificate::load_all(folder);
    let one = kept.pop()?;
    (kept.is_empty() && one.summary.team.is_some() && !one.profiles.is_empty()).then_some(one)
}

fn tweak(folder: &Path, into: &Path) -> Run<PathBuf> {
    const BAD: Code = Code::TweakInvalid;
    let mut there = TWEAKS.iter().filter(|name| has(folder, name));
    let (Some(file), None) = (there.next(), there.next()) else {
        return Err(Code::AssetInvalid);
    };
    let bytes = state::read_private(folder, file, TWEAK).map_err(|_| Code::AssetInvalid)?;
    if let Some(kind) = file
        .strip_prefix("tweak")
        .and_then(|rest| rest.strip_suffix(".zip"))
    {
        return unpack(&bytes, kind, into);
    }
    let named = match *file {
        "tweak.dylib" => library_name(folder)?,
        _ => (*file).to_owned(),
    };
    let copy = into.join(named);
    fs::write(&copy, &bytes).map_err(|e| written(&e))?;
    let right = match *file {
        "tweak.dylib" => MachO::new(&copy).is_ok(),
        _ => bytes.starts_with(b"!<arch>\n"),
    };
    right.then_some(copy).ok_or(BAD)
}

/// The library's own name, which other tweaks may load it by.
fn library_name(folder: &Path) -> Run<String> {
    let name = state::read_private(folder, NAME, 255).map_err(|_| Code::AssetInvalid)?;
    let name = String::from_utf8(name).map_err(|_| Code::AssetInvalid)?;
    let stem = name.strip_suffix(".dylib").unwrap_or_default();
    let plain = !stem.is_empty()
        && !stem.starts_with('.')
        && !stem.contains(['/', '\\'])
        && !stem.chars().any(char::is_control);
    plain.then_some(name).ok_or(Code::AssetInvalid)
}

/// The one folder of this `kind` (such as `.appex`) that a zip holds. No link and nothing outside it is taken.
fn unpack(bytes: &[u8], kind: &str, into: &Path) -> Run<PathBuf> {
    const BAD: Code = Code::TweakInvalid;
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| BAD)?;
    let (mut top, mut left) = (None::<PathBuf>, UNPACKED); // `into` is empty
    if zip.len() > FILES {
        return Err(BAD);
    }
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|_| BAD)?;
        let path = entry.enclosed_name().ok_or(BAD)?;
        let mut parts = path.components();
        let Some(Component::Normal(first)) = parts.next() else {
            return Err(BAD);
        };
        if first == "__MACOSX" {
            continue; // the Finder's own notes
        }
        let first_name = first.to_str().ok_or(BAD)?;
        let stem = first_name.strip_suffix(kind).unwrap_or_default();
        if stem.is_empty()
            || entry.is_symlink()
            || !parts.all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(BAD);
        }
        let folder = into.join(first);
        if top.get_or_insert_with(|| folder.clone()) != &folder {
            return Err(BAD);
        }
        let to = into.join(&path);
        if entry.is_dir() {
            fs::create_dir_all(&to).map_err(|e| written(&e))?;
            continue;
        }
        if to == folder {
            return Err(BAD);
        }
        let parent = to.parent().ok_or(BAD)?;
        fs::create_dir_all(parent).map_err(|e| written(&e))?;
        let mut out = fs::File::create_new(&to).map_err(|e| match e.kind() {
            std::io::ErrorKind::StorageFull => Code::NoSpace,
            _ => BAD, // the same file twice
        })?;
        let copied = std::io::copy(&mut entry.by_ref().take(left + 1), &mut out);
        let copied = copied.map_err(|e| match e.kind() {
            std::io::ErrorKind::StorageFull => Code::NoSpace,
            _ => BAD,
        })?;
        left = left.checked_sub(copied).ok_or(BAD)?;
    }
    let top = top.filter(|top| top.is_dir()).ok_or(BAD)?;
    match kind == ".appex" && !top.join("Info.plist").is_file() {
        true => Err(BAD),
        false => Ok(top),
    }
}

/// Written again as XML, the only form the signer takes.
fn entitlements(folder: &Path, into: &Path) -> Run<(PathBuf, Dictionary)> {
    let bytes = state::read_private(folder, ENTITLEMENTS, SMALL).map_err(|_| Code::AssetInvalid)?;
    let read = Value::from_reader(Cursor::new(bytes)).map_err(|_| Code::EntitlementsInvalid)?;
    let read = read.into_dictionary().ok_or(Code::EntitlementsInvalid)?;
    let copy = into.join(ENTITLEMENTS);
    let saved = Value::Dictionary(read.clone()).to_file_xml(&copy);
    saved.map_err(|_| Code::InternalError)?;
    Ok((copy, read))
}

fn icon(folder: &Path, into: &Path) -> Run<PathBuf> {
    let bytes = state::read_private(folder, ICON, PICTURE).map_err(|_| Code::AssetInvalid)?;
    // Its size, from the header a PNG starts with: a small file can hold an enormous picture.
    let side = |at: usize| {
        let side = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(side)).filter(|side| (1..=4096).contains(side))
    };
    let png = bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR");
    if !png || side(16).is_none() || side(20).is_none() {
        return Err(Code::AssetInvalid);
    }
    let copy = into.join(ICON);
    fs::write(&copy, bytes).map_err(|e| written(&e))?;
    Ok(copy)
}

/// Every answer about an upload that can't be used.
#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Why {
    PasswordWrong,
    NoSigningKey,
    KeyMismatch,
    CertificateExpired,
    ProfileInvalid,
    ProfileExpired,
    ProfileOtherCertificate,
    ProfileAppStore,
    TeamMissing,
    TweakInvalid,
    EntitlementsInvalid,
    IconInvalid,
    AssetInvalid,
    NoSpace,
    InternalError,
}

impl From<ImportRefusal> for Why {
    fn from(refusal: ImportRefusal) -> Self {
        match refusal {
            ImportRefusal::WrongPassword => Self::PasswordWrong,
            ImportRefusal::NoSigningKey => Self::NoSigningKey,
            ImportRefusal::KeyMismatch => Self::KeyMismatch,
            ImportRefusal::RanOut(_) => Self::CertificateExpired,
            ImportRefusal::NotAProfile(_) => Self::ProfileInvalid,
            ImportRefusal::ProfileRanOut(..) => Self::ProfileExpired,
            ImportRefusal::OtherCertificate(_) => Self::ProfileOtherCertificate,
            ImportRefusal::AppStore(_) => Self::ProfileAppStore,
            ImportRefusal::Unwritable(_) => Self::InternalError,
        }
    }
}

fn has(folder: &Path, name: &str) -> bool {
    folder.join(name).symlink_metadata().is_ok()
}

fn profile(number: usize) -> String {
    format!("{number}.mobileprovision")
}

/// Keeps the uploaded certificate as the desktop does, then removes what was uploaded, the password last.
fn import(folder: &Path) -> std::result::Result<OwnCertificate, Why> {
    if has(folder, P12) {
        const BAD: Why = Why::AssetInvalid;
        let p12 = state::read_private(folder, P12, SMALL).map_err(|_| BAD)?;
        let empty = folder.join(PASSWORD).symlink_metadata();
        let password = match empty.is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
            true => Vec::new(),
            false => state::read_private(folder, PASSWORD, 4096).map_err(|_| BAD)?,
        };
        let password = String::from_utf8(password).map_err(|_| BAD)?;
        let count = (0..=PROFILES).take_while(|n| has(folder, &profile(*n)));
        let count = count.count();
        if !(1..=PROFILES).contains(&count) {
            return Err(Why::ProfileInvalid);
        }
        let mut profiles = Vec::new();
        for name in (0..count).map(profile) {
            state::read_private(folder, &name, SMALL).map_err(|_| Why::ProfileInvalid)?;
            profiles.push(folder.join(name));
        }
        let now = SystemTime::now();
        let read = own_certificate::open(&p12, &password, &profiles, now)?;
        if read.cert.summary.team.is_none() {
            return Err(Why::TeamMissing);
        }
        own_certificate::import(folder, &p12, &password, &profiles, now)?;
    }
    let kept = certificate(folder).ok_or(Why::AssetInvalid)?;
    let uploaded = [P12.to_owned()].into_iter();
    let uploaded = uploaded.chain((0..PROFILES).map(profile));
    for name in uploaded.chain([PASSWORD.to_owned()]) {
        if has(folder, &name) {
            fs::remove_file(folder.join(name)).map_err(|_| Why::InternalError)?;
        }
    }
    state::sync(folder).map_err(|_| Why::InternalError)?;
    Ok(kept)
}

/// What an upload is. Only one kind to a folder.
fn check(folder: &Path) -> std::result::Result<serde_json::Value, Why> {
    state::directory(folder).map_err(|_| Why::AssetInvalid)?;
    let kinds = [
        has(folder, P12) || has(folder, KEPT),
        TWEAKS.iter().any(|name| has(folder, name)),
        has(folder, ENTITLEMENTS),
        has(folder, ICON),
    ];
    if kinds.iter().filter(|there| **there).count() != 1 {
        return Err(Why::AssetInvalid);
    }
    let into = scratch().map_err(|_| Why::InternalError)?;
    let into = into.path();
    let refused = |invalid: Why| {
        move |code: Code| match code {
            Code::NoSpace => Why::NoSpace,
            Code::InternalError => Why::InternalError,
            _ => invalid,
        }
    };
    if kinds[0] {
        let cert = import(folder)?;
        let last = cert.profiles.iter().map(|p| p.expires()).max();
        let ends = last.map_or(cert.summary.not_after, |last| {
            last.min(cert.summary.not_after)
        });
        return Ok(json!({
            "status": "ok", "kind": "certificate", "name": cert.summary.name,
            "teamId": cert.summary.team, "expiresAt": plist::Date::from(ends).to_xml_format(),
        }));
    }
    if kinds[1] {
        let ready = tweak(folder, into).map_err(refused(Why::TweakInvalid))?;
        let name = ready.file_name().map(|name| name.to_string_lossy());
        return Ok(json!({"status": "ok", "kind": "tweak", "name": name}));
    }
    if kinds[2] {
        entitlements(folder, into).map_err(refused(Why::EntitlementsInvalid))?;
        return Ok(json!({"status": "ok", "kind": "entitlements"}));
    }
    icon(folder, into).map_err(refused(Why::IconInvalid))?;
    Ok(json!({"status": "ok", "kind": "icon"}))
}

/// Checks the upload in `folder` and answers in one line. An error here means no answer was given.
pub async fn run(folder: &Path, mut output: impl Write) -> Result<()> {
    let answer = check(folder).unwrap_or_else(|code| json!({"status": "error", "code": code}));
    writeln!(output, "{answer}")
        .and_then(|()| output.flush())
        .map_err(|_| "nobody took the answer")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

    pub const DEVICE: &str = "00000000-1111111111111111";
    pub const TEAM: &str = "ABCDE12345";

    pub fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sidelight-cli/tests/fixtures/signing")
            .join(name)
    }

    /// An uploaded folder with these files.
    pub fn upload(root: &Path, id: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let folder = root.join(id);
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(&folder).unwrap();
        for (name, bytes) in files {
            fs::write(folder.join(name), bytes).unwrap();
            let private = fs::Permissions::from_mode(0o600);
            fs::set_permissions(folder.join(name), private).unwrap();
        }
        folder
    }

    /// A made-up profile for the test identity.
    pub fn profile(fields: &[(&str, Value)]) -> Vec<u8> {
        let cert = Value::Data(sidelight_core::test_p12("").1);
        let mut all = vec![
            ("DeveloperCertificates", Value::Array(vec![cert])),
            ("ProvisionedDevices", Value::Array(vec![DEVICE.into()])),
        ];
        all.extend(fields.iter().cloned());
        sidelight_core::test_profile(&all)
    }

    /// The test identity uploaded and kept.
    pub fn own(root: &Path, id: &str, profiles: &[Vec<u8>]) {
        let p12 = sidelight_core::test_p12("pw").0;
        let names: Vec<_> = (0..profiles.len()).map(super::profile).collect();
        let mut files: Vec<(&str, &[u8])> = vec![(P12, &p12), (PASSWORD, b"pw")];
        files.extend(
            names
                .iter()
                .map(String::as_str)
                .zip(profiles.iter().map(Vec::as_slice)),
        );
        let folder = upload(root, id, &files);
        assert_eq!(answer(&folder)["status"], "ok");
    }

    fn answer(folder: &Path) -> serde_json::Value {
        check(folder).unwrap_or_else(|code| json!({"status": "error", "code": code}))
    }

    fn refused(folder: &Path) -> String {
        let answer = answer(folder);
        assert_eq!(answer["status"], "error", "{answer}");
        answer["code"].as_str().unwrap().into()
    }

    fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_kept_certificate_leaves_no_password_behind() {
        let dir = scratch().unwrap();
        let password = "Example-Passw0rd-71";
        let p12 = sidelight_core::test_p12(password).0;
        let (one, two) = (
            profile(&[]),
            profile(&[("UUID", "2222".into()), ("Name", "B".into())]),
        );
        let folder = upload(
            dir.path(),
            "a",
            &[
                (P12, &p12),
                (PASSWORD, password.as_bytes()),
                ("0.mobileprovision", &one),
                ("1.mobileprovision", &two),
            ],
        );
        let said = answer(&folder);
        assert_eq!(
            (&said["status"], &said["kind"]),
            (&json!("ok"), &json!("certificate"))
        );
        assert_eq!(said["teamId"], TEAM);
        assert!(!said.to_string().contains(password));
        let left: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        assert_eq!(left, [KEPT]);
        let kept = Assets::from(dir.path().to_owned());
        let kept = kept.certificate("a").unwrap();
        assert_eq!(kept.profiles.len(), 2);
        // Mounted ones are looked for after the uploaded, and only certificates.
        let mounted = Assets {
            uploaded: dir.path().join("none"),
            mounted: Some(dir.path().into()),
        };
        assert!(mounted.certificate("a").is_ok());
        assert_eq!(mounted.certificate("b").err(), Some(Code::AssetMissing));
        assert_eq!(
            mounted.icon("a", dir.path()).err(),
            Some(Code::AssetMissing)
        );
        assert_eq!(answer(&folder), said, "checked again");
        // A run stopped between keeping it and removing the upload is finished by the next.
        fs::write(folder.join(PASSWORD), password).unwrap();
        assert_eq!(answer(&folder), said);
        assert!(!has(&folder, PASSWORD));
    }

    #[test]
    fn a_certificate_that_cant_sign_is_refused_with_its_reason() {
        let dir = scratch().unwrap();
        let p12 = sidelight_core::test_p12("pw").0;
        let good = profile(&[]);
        let old = profile(&[(
            "ExpirationDate",
            Value::Date(plist::Date::from_xml_format("2020-01-01T00:00:00Z").unwrap()),
        )]);
        let other = profile(&[("DeveloperCertificates", Value::Array(vec![]))]);
        let store = profile(&[("ProvisionedDevices", Value::Array(vec![]))]);
        for (id, (password, profile, code)) in [
            ("no", &good, "password_wrong"),
            ("pw", &old, "profile_expired"),
            ("pw", &other, "profile_other_certificate"),
            ("pw", &store, "profile_app_store"),
            ("pw", &b"text".to_vec(), "profile_invalid"),
        ]
        .into_iter()
        .enumerate()
        {
            let files: [(&str, &[u8]); 3] = [
                (P12, &p12),
                (PASSWORD, password.as_bytes()),
                ("0.mobileprovision", profile),
            ];
            let folder = upload(dir.path(), &id.to_string(), &files);
            assert_eq!(refused(&folder), code);
            assert!(!has(&folder, KEPT));
        }
        let alone = upload(dir.path(), "alone", &[(P12, &p12), (PASSWORD, b"pw")]);
        assert_eq!(refused(&alone), "profile_invalid");
        // Without a password.
        let p12 = sidelight_core::test_p12("").0;
        let files: [(&str, &[u8]); 3] =
            [(P12, &p12), (PASSWORD, b""), ("0.mobileprovision", &good)];
        assert_eq!(answer(&upload(dir.path(), "open", &files))["status"], "ok");
    }

    #[test]
    fn a_tweak_is_one_file_or_folder_of_its_kind() {
        let dir = scratch().unwrap();
        let library = fs::read(fixture("Tweak.dylib")).unwrap();
        let mut n = 0;
        let mut check = |files: &[(&str, &[u8])]| {
            n += 1;
            answer(&upload(dir.path(), &n.to_string(), files))
        };
        let named = check(&[("tweak.dylib", &library), (NAME, b"My Tweak.dylib")]);
        assert_eq!(
            named,
            json!({"status": "ok", "kind": "tweak", "name": "My Tweak.dylib"})
        );
        assert_eq!(check(&[("tweak.deb", b"!<arch>\nrest")])["status"], "ok");
        let good = zipped(&[("A.appex/Info.plist", b"x"), ("__MACOSX/._A.appex", b"x")]);
        assert_eq!(check(&[("tweak.appex.zip", &good)])["name"], "A.appex");
        let framework = zipped(&[("A.framework/A", b"x")]);
        assert_eq!(
            check(&[("tweak.framework.zip", &framework)])["name"],
            "A.framework"
        );

        for name in [
            "",
            "../A.dylib",
            "a/b.dylib",
            ".dylib",
            ".a.dylib",
            "A.deb",
            "A\n.dylib",
        ] {
            let answer = check(&[("tweak.dylib", &library), (NAME, name.as_bytes())]);
            assert_eq!(answer["code"], "tweak_invalid", "{name:?}");
        }
        let twice = zipped(&[("A.appex/Info.plist", b"x"), ("B.appex/Info.plist", b"x")]);
        for (file, bytes) in [
            ("tweak.deb", &b"text"[..]),
            ("tweak.appex.zip", b"text"),
            ("tweak.appex.zip", &framework),
            ("tweak.appex.zip", &twice),
            ("tweak.appex.zip", &zipped(&[("A.appex/x", b"x")])),
            (
                "tweak.appex.zip",
                &zipped(&[("../A.appex/Info.plist", b"x")]),
            ),
            ("tweak.appex.zip", &zipped(&[("A.appex", b"x")])),
            ("tweak.bundle.zip", &zipped(&[("loose", b"x")])),
        ] {
            assert_eq!(check(&[(file, bytes)])["code"], "tweak_invalid", "{file}");
        }
        assert_eq!(check(&[])["code"], "asset_invalid");
        let two = check(&[("tweak.deb", b"!<arch>\n"), (ICON, b"x")]);
        assert_eq!(two["code"], "asset_invalid");
    }

    #[test]
    fn a_zipped_tweak_brings_no_links() {
        let dir = scratch().unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("A.bundle/x", options).unwrap();
        zip.add_symlink("A.bundle/key", "/state/config", options)
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let folder = upload(dir.path(), "a", &[("tweak.bundle.zip", &bytes)]);
        assert_eq!(refused(&folder), "tweak_invalid");
    }

    #[test]
    fn entitlements_and_icons_are_read_before_they_are_kept() {
        let dir = scratch().unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x40".to_vec();
        let mut plist = Vec::new();
        Value::Dictionary(Dictionary::new())
            .to_writer_binary(&mut plist)
            .unwrap();
        let good = upload(dir.path(), "e", &[(ENTITLEMENTS, &plist)]);
        assert_eq!(
            answer(&good),
            json!({"status": "ok", "kind": "entitlements"})
        );
        let into = scratch().unwrap();
        let (copy, _) = entitlements(&good, into.path()).unwrap();
        assert!(fs::read(copy).unwrap().starts_with(b"<?xml"));
        let bad = upload(dir.path(), "f", &[(ENTITLEMENTS, b"text")]);
        assert_eq!(refused(&bad), "entitlements_invalid");
        let good = upload(dir.path(), "i", &[(ICON, &png)]);
        assert_eq!(answer(&good), json!({"status": "ok", "kind": "icon"}));
        png[16] = 1; // millions wide
        assert_eq!(
            refused(&upload(dir.path(), "j", &[(ICON, &png)])),
            "icon_invalid"
        );
    }

    #[test]
    fn only_private_files_of_the_servers_own_are_used() {
        let dir = scratch().unwrap();
        let assets = Assets::from(dir.path().to_owned());
        let into = scratch().unwrap();
        let tweak = |id: &str| assets.tweak(id, into.path()).err();
        assert_eq!(tweak("gone"), Some(Code::AssetMissing));
        assert_eq!(assets.certificate("gone").err(), Some(Code::AssetMissing));
        let shared = upload(dir.path(), "shared", &[("tweak.deb", b"!<arch>\n")]);
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(tweak("shared"), Some(Code::AssetInvalid));
        let linked = upload(dir.path(), "linked", &[]);
        symlink(fixture("Tweak.dylib"), linked.join("tweak.deb")).unwrap();
        assert_eq!(tweak("linked"), Some(Code::AssetInvalid));
        symlink(&linked, dir.path().join("link")).unwrap();
        assert_eq!(tweak("link"), Some(Code::AssetInvalid));
    }
}
