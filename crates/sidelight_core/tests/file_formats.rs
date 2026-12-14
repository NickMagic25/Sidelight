//! The file formats (`sidelight_core`'s Mach-O programs, signing identities and provisioning profiles), recorded as text in
//! `fixtures/file-formats/`, one file per test. The Mach-O programs are made up here, byte by byte, to reach every case the
//! signing test can't: fat files, Intel and 32-bit slices, little room for a new library, every kind of load command.
//! `SIDELIGHT_RECORD_FORMATS=1` writes the record again, for a deliberate change only.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

use apple_codesign::{MachOSigner, SettingsScope, SigningSettings, UniversalBinaryBuilder};
use sha2::{Digest, Sha256};
use sidelight_core::{CertificateIdentity, MachO, MachOExt, MobileProvision};

fn signing_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/sidelight-cli/tests/fixtures/signing")
        .join(name)
}

/// A file in its own folder; earlier runs' folders are binned on first use.
fn scratch(name: &str, bytes: &[u8]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    static TIDY: Once = Once::new();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("file-formats");
    let run = format!("{}-", std::process::id());
    TIDY.call_once(|| {
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            if !entry.file_name().to_string_lossy().starts_with(&run) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
    let dir = root.join(format!("{run}{}", N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes)[..8])
}

/// Compares with the record, naming the first line that differs.
fn check(name: &str, text: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/file-formats")
        .join(format!("{name}.txt"));
    if std::env::var("SIDELIGHT_RECORD_FORMATS").as_deref() == Ok("1")
        && std::fs::read_to_string(&path).ok().as_deref() != Some(text)
    {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        panic!(
            "recorded {name}.txt: read its difference, then run again without SIDELIGHT_RECORD_FORMATS"
        );
    }
    let want = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    if let Some((i, (w, g))) = want
        .lines()
        .zip(text.lines())
        .enumerate()
        .find(|(_, (w, g))| w != g)
    {
        panic!(
            "{name} differs, line {}:\n  recorded {w}\n  now      {g}",
            i + 1
        );
    }
    assert_eq!(
        want.lines().count(),
        text.lines().count(),
        "{name}: a different number of lines"
    );
}

// ---- Fake Mach-O programs ----

const ARM64: u32 = 0x0100_000c;
const X86_64: u32 = 0x0100_0007;
const ARM: u32 = 12;

fn padded(mut cmd: Vec<u8>, align: usize) -> Vec<u8> {
    while cmd.len() % align != 0 {
        cmd.push(0);
    }
    let size = cmd.len() as u32;
    cmd[4..8].copy_from_slice(&size.to_le_bytes());
    cmd
}

fn words(cmd: u32, rest: &[u32]) -> Vec<u8> {
    let mut out = cmd.to_le_bytes().to_vec();
    out.extend(0u32.to_le_bytes());
    rest.iter().for_each(|w| out.extend(w.to_le_bytes()));
    out
}

/// A load command naming a path at the given offset (dylibs 24, rpaths and dyld 12).
fn named(cmd: u32, name: &str, align: usize) -> Vec<u8> {
    let mut out = match cmd {
        0x8000_001c | 0xe => words(cmd, &[12]),
        _ => words(cmd, &[24, 2, 0x0001_0000, 0x0001_0000]),
    };
    out.extend(name.as_bytes());
    out.push(0);
    padded(out, align)
}

fn name16(name: &str) -> Vec<u8> {
    let mut out = name.as_bytes().to_vec();
    out.resize(16, 0);
    out
}

/// A segment with at most one section, spanning `size` bytes of the file from `fileoff`.
fn segment(
    is_64: bool,
    name: &str,
    fileoff: u64,
    size: u64,
    section: Option<(&str, u64)>,
) -> Vec<u8> {
    let field = |out: &mut Vec<u8>, v: u64| {
        if is_64 {
            out.extend(v.to_le_bytes())
        } else {
            out.extend((v as u32).to_le_bytes())
        }
    };
    let mut out = words(if is_64 { 0x19 } else { 1 }, &[]);
    out.extend(name16(name));
    field(&mut out, 0x1_0000 + fileoff);
    field(&mut out, size);
    field(&mut out, fileoff);
    field(&mut out, size);
    out.extend(5u32.to_le_bytes());
    out.extend(5u32.to_le_bytes());
    out.extend((section.is_some() as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    if let Some((sect, offset)) = section {
        out.extend(name16(sect));
        out.extend(name16(name));
        field(&mut out, 0x1_0000 + offset);
        field(&mut out, fileoff + size - offset);
        for w in [offset as u32, 2, 0, 0, 0x8000_0400, 0, 0] {
            out.extend(w.to_le_bytes());
        }
        if is_64 {
            out.extend(0u32.to_le_bytes());
        }
    }
    padded(out, if is_64 { 8 } else { 4 })
}

/// A program of `cputype` (an executable, or a dylib when `id` is given) whose code starts `room` bytes after its load
/// commands; its code is 0xAA bytes, so writing over it shows.
fn program(cputype: u32, id: Option<&str>, room: usize) -> Vec<u8> {
    let is_64 = cputype & 0x0100_0000 != 0;
    let align = if is_64 { 8 } else { 4 };
    let header = if is_64 { 32 } else { 28 };
    let mut others = vec![
        named(0xc, "/usr/lib/libSystem.B.dylib", align),
        named(0x8000_0018, "@rpath/Weak.dylib", align),
        named(0x8000_001f, "@rpath/Reexported.dylib", align),
        named(0x20, "@rpath/Lazy.dylib", align),
        named(0x8000_0023, "/usr/lib/libUpward.dylib", align),
        named(0x8000_001c, "@executable_path/Frameworks", align),
        padded(words(0x32, &[2, 15 << 16, 17 << 16, 0]), align),
    ];
    match id {
        Some(id) => others.insert(0, named(0xd, id, align)),
        None => {
            others.insert(0, named(0xe, "/usr/lib/dyld", align));
            others.push(padded(words(0x8000_0028, &[0x300, 0, 0, 0]), align));
        }
    }
    let mut cmds = vec![
        segment(is_64, "__TEXT", 0, 0x800, Some(("__text", 0))),
        segment(is_64, "__DATA", 0x800, 0x100, Some(("__data", 0x800))),
        segment(is_64, "__LINKEDIT", 0x900, 0x100, None),
    ];
    cmds.extend(others);
    // Where the code starts doesn't change the commands' size.
    let code = header + cmds.iter().map(Vec::len).sum::<usize>() + room;
    cmds[0] = segment(is_64, "__TEXT", 0, 0x800, Some(("__text", code as u64)));

    let mut out = Vec::new();
    out.extend((if is_64 { 0xfeed_facf_u32 } else { 0xfeed_face }).to_le_bytes());
    out.extend(cputype.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend((if id.is_some() { 6u32 } else { 2 }).to_le_bytes());
    out.extend((cmds.len() as u32).to_le_bytes());
    out.extend((cmds.iter().map(Vec::len).sum::<usize>() as u32).to_le_bytes());
    out.extend(0x0020_0085u32.to_le_bytes());
    if is_64 {
        out.extend(0u32.to_le_bytes());
    }
    cmds.iter().for_each(|c| out.extend(c));
    assert!(out.len() <= code, "the load commands run into the code");
    out.resize(code, 0);
    out.resize(0x800, 0xaa);
    out.resize(0x900, 0xbb);
    out.resize(0xa00, 0);
    out
}

/// An arm64 program whose `__data` section starts 64 bytes after the load commands: with contents in the file, or zero-fill.
fn data_early(zero_fill: bool) -> Vec<u8> {
    let mut out = program(ARM64, None, 256);
    let at = |out: &[u8], name: &[u8]| out.windows(16).position(|w| w.starts_with(name)).unwrap();
    let text = at(&out, b"__text\0");
    let code = u32::from_le_bytes(out[text + 48..text + 52].try_into().unwrap());
    let data = at(&out, b"__data\0");
    out[data + 48..data + 52].copy_from_slice(&(code - 192).to_le_bytes());
    if zero_fill {
        out[data + 64..data + 68].copy_from_slice(&1u32.to_le_bytes());
    }
    out
}

fn fat(slices: &[Vec<u8>]) -> Vec<u8> {
    let mut builder = UniversalBinaryBuilder::default();
    for slice in slices {
        builder.add_binary(slice).unwrap();
    }
    let mut out = Vec::new();
    builder.write(&mut out).unwrap();
    out
}

/// What a program file holds now: its size, hash, and each slice's libraries (or why it no longer reads).
fn describe(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap();
    let mut out = format!("{} bytes {}", bytes.len(), sha(&bytes));
    match MachO::new(path) {
        Ok(macho) => {
            for slice in macho.macho_file().iter_macho() {
                let paths = slice.dylib_load_paths().unwrap();
                let _ = write!(out, " | {}", paths.join(", "));
            }
            let _ = write!(
                out,
                " | entitlements {} | groups {:?}",
                macho.entitlements().is_some(),
                macho.app_groups_for_entitlements()
            );
        }
        Err(e) => {
            let _ = write!(out, " | unreadable: {e}");
        }
    }
    out
}

fn run(
    out: &mut String,
    name: &str,
    input: &[u8],
    what: &str,
    op: impl FnOnce(&mut MachO) -> Result<(), sidelight_core::Error>,
) {
    let path = scratch("program", input);
    let result = MachO::new(&path).and_then(|mut m| op(&mut m));
    let after = match result {
        Ok(()) => describe(&path),
        Err(e) => format!("error: {e}; file {}", sha(&std::fs::read(&path).unwrap())),
    };
    let _ = writeln!(out, "{name} {what}: {after}");
}

#[test]
fn mach_o() {
    let long = format!("@rpath/{}.dylib", "L".repeat(200));
    let tweak = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let inputs: Vec<(&str, Vec<u8>)> = vec![
        ("arm64", program(ARM64, None, 256)),
        ("arm64-tight", program(ARM64, None, 16)),
        ("arm64-dylib", program(ARM64, Some("@rpath/Lib.dylib"), 256)),
        ("x86_64", program(X86_64, None, 256)),
        ("arm32", program(ARM, None, 256)),
        ("arm32-tight", program(ARM, None, 12)),
        ("arm64-data-early", data_early(false)),
        ("arm64-zerofill", data_early(true)),
        (
            "fat",
            fat(&[program(ARM64, None, 256), program(X86_64, None, 64)]),
        ),
        ("tweak", tweak),
    ];
    let mut out = String::new();
    for (name, input) in &inputs {
        let path = scratch("program", input);
        let _ = writeln!(out, "{name} as made: {}", describe(&path));
        for added in [
            "@rpath/New.dylib",
            "/usr/lib/libSystem.B.dylib",
            "@rpath/Lazy.dylib",
            "@rpath/Lib.dylib",
            "@executable_path/Frameworks",
            "/usr/lib/dyld",
            long.as_str(),
        ] {
            run(&mut out, name, input, &format!("add {:.40}", added), |m| {
                m.add_dylib(added)
            });
        }
        for (old, new) in [
            ("/usr/lib/libSystem.B.dylib", "/usr/lib/libS.dylib"),
            ("@rpath/Weak.dylib", "@rpath/Weaker.dylib"),
            ("@rpath/Weak.dylib", "@rpath/MuchLongerThanTheOldName.dylib"),
            ("@rpath/Reexported.dylib", "@rpath/R.dylib"),
            ("@rpath/Lib.dylib", "@rpath/Other.dylib"),
            ("@executable_path/Frameworks", "@rpath/X"),
            ("@rpath/Missing.dylib", "@rpath/X.dylib"),
            ("/usr/lib/libSystem.B.dylib", long.as_str()),
        ] {
            run(
                &mut out,
                name,
                input,
                &format!("replace {old} with {:.40}", new),
                |m| m.replace_dylib(old, new),
            );
        }
        for version in [
            "26.0.0",
            "18.4.1",
            "1.2",
            "a.b.c",
            "1.2.3.4",
            "300.400.500",
            "+1.0.0",
            "",
        ] {
            run(&mut out, name, input, &format!("sdk {version:?}"), |m| {
                m.replace_sdk_version(version)
            });
        }
    }
    let not_mach_o = scratch("not", b"not a program");
    let _ = writeln!(
        out,
        "not a program: {:?}",
        MachO::new(&not_mach_o).err().map(|e| e.to_string())
    );
    let missing = not_mach_o.with_file_name("missing");
    let _ = writeln!(out, "missing: {}", MachO::new(&missing).is_err());
    check("mach-o", &out);
}

// ---- Entitlements and profiles ----

/// The tweak signed ad hoc with these entitlements (or none).
fn signed(entitlements: Option<&str>) -> PathBuf {
    let data = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let mut settings = SigningSettings::default();
    settings.set_binary_identifier(SettingsScope::Main, "tweak");
    if let Some(xml) = entitlements {
        settings
            .set_entitlements_xml(SettingsScope::Main, plist_xml(xml))
            .unwrap();
    }
    let mut out = Vec::new();
    MachOSigner::new(&data)
        .unwrap()
        .write_signed_binary(&settings, &mut out)
        .unwrap();
    scratch("signed", &out)
}

fn plist_xml(dict_body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>{dict_body}</dict></plist>"
    )
}

/// A profile as Apple wraps it: the plist inside other bytes.
fn profile(dict_body: &str) -> Vec<u8> {
    let mut out = b"\x30\x80signed data before\x00".to_vec();
    out.extend(plist_xml(dict_body).as_bytes());
    out.extend(b"\x00signature after");
    out
}

fn entitlements_text(prov: &MobileProvision) -> String {
    String::from_utf8(prov.entitlements_as_bytes().unwrap()).unwrap()
}

const EXPIRY: &str = "<key>ExpirationDate</key><date>2027-03-01T12:00:00Z</date>";

#[test]
fn signed_entitlements() {
    let mut out = String::new();
    for (name, ents) in [
        ("none", None),
        ("empty", Some("")),
        (
            "groups",
            Some(
                "<key>com.apple.security.application-groups</key><array><string>group.a</string><integer>3</integer>\
                 <string>group.b</string></array>",
            ),
        ),
        (
            "groups-not-a-list",
            Some("<key>com.apple.security.application-groups</key><string>group.a</string>"),
        ),
    ] {
        let path = signed(ents);
        let macho = MachO::new(&path).unwrap();
        let _ = writeln!(
            out,
            "{name}: {:?} | groups {:?}",
            macho
                .entitlements()
                .as_ref()
                .map(|d| d.keys().cloned().collect::<Vec<_>>()),
            macho.app_groups_for_entitlements()
        );
    }
    check("entitlements", &out);
}

#[test]
fn profiles() {
    let mut out = String::new();
    let real = std::fs::read(signing_fixture("profile.mobileprovision")).unwrap();
    let prov = MobileProvision::load_with_path(signing_fixture("profile.mobileprovision")).unwrap();
    let _ = writeln!(
        out,
        "fixture: data same {} | bundle {:?} | expires {}\n{}",
        prov.data == real,
        prov.bundle_id(),
        prov.expiration_date().to_xml_format(),
        entitlements_text(&prov)
    );
    let ents = |body: &str| format!("{EXPIRY}<key>Entitlements</key><dict>{body}</dict>");
    for (name, bytes) in [
        ("no plist", b"nothing here".to_vec()),
        ("no end", b"<plist version=\"1.0\"><dict>".to_vec()),
        (
            "end before start",
            b"</plist> <plist version=\"1.0\"><dict>".to_vec(),
        ),
        (
            "broken",
            b"<plist version=\"1.0\"><dict><key>a</key></plist>".to_vec(),
        ),
        ("no expiry", profile("<key>Entitlements</key><dict/>")),
        ("no entitlements", profile(EXPIRY)),
        (
            "entitlements not a dict",
            profile(&format!("{EXPIRY}<key>Entitlements</key><array/>")),
        ),
        (
            "expiry not a date",
            profile("<key>ExpirationDate</key><string>x</string><key>Entitlements</key><dict/>"),
        ),
        (
            "not a dict",
            b"<plist version=\"1.0\"><array/></plist>".to_vec(),
        ),
        ("no app id", profile(&ents(""))),
        (
            "app id number",
            profile(&ents(
                "<key>application-identifier</key><integer>1</integer>",
            )),
        ),
        (
            "team prefix",
            profile(&ents(
                "<key>application-identifier</key><string>ABCDE12345.com.example.app</string>",
            )),
        ),
        (
            "lower-case prefix",
            profile(&ents(
                "<key>application-identifier</key><string>abcde12345.com.example</string>",
            )),
        ),
        (
            "no prefix",
            profile(&ents(
                "<key>application-identifier</key><string>com.example.app</string>",
            )),
        ),
        (
            "short prefix",
            profile(&ents(
                "<key>application-identifier</key><string>ABCDE1234.x</string>",
            )),
        ),
        ("two plists", {
            let mut b = profile(&ents(
                "<key>application-identifier</key><string>ABCDE12345.first</string>",
            ));
            b.extend(profile(&ents(
                "<key>application-identifier</key><string>ABCDE12345.second</string>",
            )));
            b
        }),
    ] {
        let result = MobileProvision::load_with_bytes(bytes.clone());
        let _ = match result {
            Ok(p) => writeln!(
                out,
                "{name}: data same {} | bundle {:?} | expires {}",
                p.data == bytes,
                p.bundle_id(),
                p.expiration_date().to_xml_format()
            ),
            Err(e) => writeln!(out, "{name}: error: {e}"),
        };
    }
    check("profiles", &out);
}

/// A profile's entitlements, with the team's identifier when `team` is given.
fn team_profile(team: Option<&str>, body: &str) -> MobileProvision {
    let team = team
        .map(|t| format!("<key>com.apple.developer.team-identifier</key><string>{t}</string>"))
        .unwrap_or_default();
    MobileProvision::load_with_bytes(profile(&format!(
        "{EXPIRY}<key>Entitlements</key><dict>{team}{body}</dict>"
    )))
    .unwrap()
}

#[test]
fn merged_entitlements() {
    let profile_body = "<key>application-identifier</key><string>TEAMID1234.*</string>\
        <key>keychain-access-groups</key><array><string>TEAMID1234.*</string><string>com.apple.token</string></array>\
        <key>nested</key><dict><key>list</key><array><string>a*b*</string><integer>7</integer>\
        <dict><key>deep</key><string>*</string></dict></array></dict>\
        <key>get-task-allow</key><true/>";
    let binaries = [
        ("no entitlements", None),
        ("no groups", Some("<key>get-task-allow</key><false/>")),
        (
            "groups",
            Some(
                "<key>keychain-access-groups</key><array><string>OTHERTEAM1.com.example.shared</string>\
                 <string>com.apple.token</string><string>OTHERTEAM1.*</string><string>short.x</string>\
                 <string>OTHERTEAM1.</string><integer>4</integer></array>",
            ),
        ),
        (
            "groups not a list",
            Some("<key>keychain-access-groups</key><string>OTHERTEAM1.x</string>"),
        ),
    ];
    let mut out = String::new();
    for team in [Some("TEAMID1234"), None, Some("NEWTEAM999")] {
        for (name, ents) in &binaries {
            let binary = signed(*ents);
            let mut prov = team_profile(team, profile_body);
            let result = prov.merge_entitlements(binary, "com.example.app");
            let _ = writeln!(
                out,
                "team {team:?}, binary {name}: {:?}\n{}",
                result.err().map(|e| e.to_string()),
                entitlements_text(&prov)
            );
        }
    }
    check("merged-entitlements", &out);
}

#[test]
fn wildcards_filled_for_a_program_without_entitlements() {
    let body = "<key>application-identifier</key><string>TEAMID1234.*</string>\
        <key>keychain-access-groups</key><array><string>TEAMID1234.*</string><string>com.apple.token</string></array>";
    let mut prov = team_profile(Some("TEAMID1234"), body);
    prov.merge_entitlements(signed(None), "com.example.app")
        .unwrap();
    let ents = prov.entitlements();
    assert_eq!(
        ents.get("application-identifier")
            .and_then(|v| v.as_string()),
        Some("TEAMID1234.com.example.app")
    );
    let groups: Vec<_> = ents
        .get("keychain-access-groups")
        .and_then(|v| v.as_array())
        .unwrap()
        .iter()
        .filter_map(|v| v.as_string())
        .collect();
    assert_eq!(groups, ["TEAMID1234.com.example.app"]);

    let mut unreadable = team_profile(Some("TEAMID1234"), body);
    let _ = unreadable.merge_entitlements("/no/such/program".into(), "com.example.app");
    assert_eq!(
        unreadable
            .entitlements()
            .get("application-identifier")
            .and_then(|v| v.as_string()),
        Some("TEAMID1234.com.example.app")
    );
}

#[test]
fn kept_keychain_groups() {
    let mut out = String::new();
    let cases: [(Option<&str>, &str, &[&str]); 7] = [
        (
            None,
            "<key>keychain-access-groups</key><array><string>T.a</string></array>",
            &["T.x"],
        ),
        (
            Some("TEAMID1234"),
            "<key>keychain-access-groups</key><array><string>TEAMID1234.a</string></array>",
            &[],
        ),
        (
            Some("TEAMID1234"),
            "<key>keychain-access-groups</key><array><string>TEAMID1234.a</string></array>",
            &["OTHER.x"],
        ),
        (
            Some("TEAMID1234"),
            "<key>keychain-access-groups</key><array><string>TEAMID1234.a</string><string>TEAMID1234.b</string></array>",
            &["TEAMID1234.b", "OTHER.x", "TEAMID1234.c", "TEAMID1234.c"],
        ),
        (Some("TEAMID1234"), "", &["TEAMID1234.c"]),
        (
            Some("TEAMID1234"),
            "<key>keychain-access-groups</key><string>TEAMID1234.a</string>",
            &["TEAMID1234.c"],
        ),
        (
            Some("TEAMID1234"),
            "<key>keychain-access-groups</key><array/>",
            &["TEAMID12345.c", "TEAMID1234c"],
        ),
    ];
    for (team, body, groups) in cases {
        let mut prov = team_profile(team, body);
        let groups: Vec<String> = groups.iter().map(|g| g.to_string()).collect();
        prov.keep_keychain_groups(&groups);
        let _ = writeln!(
            out,
            "team {team:?}, groups {groups:?}\n{}",
            entitlements_text(&prov)
        );
    }
    check("keychain-groups", &out);
}

// ---- Signing identities ----

#[test]
fn identities() {
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(identities_recorded());
}

async fn identities_recorded() {
    let pem = std::fs::read_to_string(signing_fixture("identity.pem")).unwrap();
    let cert_pem = &pem[..pem.find("-----BEGIN PRIVATE KEY").unwrap()];
    let key_pem = &pem[cert_pem.len()..];
    let key_der = ::pem::parse(key_pem).unwrap().into_contents();
    let rsa_key =
        <rsa::RsaPrivateKey as rsa::pkcs8::DecodePrivateKey>::from_pkcs8_der(&key_der).unwrap();
    let pkcs1 = rsa::pkcs1::EncodeRsaPrivateKey::to_pkcs1_pem(&rsa_key, Default::default())
        .unwrap()
        .to_string();
    let files = [
        ("both", pem.clone()),
        ("certificate", cert_pem.to_string()),
        ("key", key_pem.to_string()),
        ("rsa key", pkcs1.clone()),
        (
            "unknown tag",
            "-----BEGIN THING-----\nAAAA\n-----END THING-----\n".to_string(),
        ),
        ("text", "no pem at all".to_string()),
        (
            "broken",
            "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n".to_string(),
        ),
        (
            "bad certificate",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".to_string(),
        ),
        (
            "bad key",
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n".to_string(),
        ),
    ];
    let mut out = String::new();
    let describe = |id: &CertificateIdentity| {
        format!(
            "cert {} key {} serial {:?} p12 {} new {}",
            id.cert
                .as_ref()
                .map(|c| sha(c.constructed_data()))
                .unwrap_or_default(),
            id.key.is_some(),
            id.serial_number,
            id.p12_data.is_some(),
            id.new
        )
    };
    for (name, text) in &files {
        let path = scratch("identity.pem", text.as_bytes());
        let _ = match CertificateIdentity::new_with_paths(Some(vec![path])).await {
            Ok(id) => writeln!(out, "{name}: {}", describe(&id)),
            Err(e) => writeln!(out, "{name}: error: {e}"),
        };
    }
    let none = CertificateIdentity::new_with_paths(None).await.unwrap();
    let _ = writeln!(out, "no files: {}", describe(&none));
    let two = [
        scratch("cert.pem", cert_pem.as_bytes()),
        scratch("key.pem", pkcs1.as_bytes()),
    ];
    let id = CertificateIdentity::new_with_paths(Some(two.to_vec()))
        .await
        .unwrap();
    let _ = writeln!(out, "two files: {}", describe(&id));
    let missing = two[0].with_file_name("missing.pem");
    let _ = writeln!(
        out,
        "missing file: {}",
        CertificateIdentity::new_with_paths(Some(vec![missing]))
            .await
            .is_err()
    );

    // Into the signing settings: both parts needed.
    for (name, text) in [
        ("both", &pem),
        ("certificate", &cert_pem.to_string()),
        ("key", &key_pem.to_string()),
    ] {
        let id = CertificateIdentity::new_with_paths(Some(vec![scratch("i.pem", text.as_bytes())]))
            .await
            .unwrap();
        let mut settings = SigningSettings::default();
        let result = id.load_into_signing_settings(&mut settings);
        let _ = writeln!(
            out,
            "settings from {name}: {:?} | signer {} | chain {} | team {:?}",
            result.err().map(|e| e.to_string()),
            settings.signing_key().is_some(),
            settings.certificate_chain().len(),
            settings.team_id()
        );
    }

    // The PKCS#12 file SideStore and AltStore read (no machine ID without a developer account, so no password).
    let full = CertificateIdentity::new_with_paths(None).await.unwrap();
    for (name, pair) in [
        (
            "pkcs8",
            [cert_pem.as_bytes().to_vec(), key_pem.as_bytes().to_vec()],
        ),
        (
            "pkcs1",
            [cert_pem.as_bytes().to_vec(), pkcs1.as_bytes().to_vec()],
        ),
        ("not pem", [b"x".to_vec(), key_pem.as_bytes().to_vec()]),
        (
            "not a certificate",
            [key_pem.as_bytes().to_vec(), key_pem.as_bytes().to_vec()],
        ),
    ] {
        for export in [false, true] {
            let Some(p12) = full.create_pkcs12(&pair, export) else {
                let _ = writeln!(out, "p12 {name} export {export}: none");
                continue;
            };
            let store = p12_keystore::KeyStore::from_pkcs12(&p12, "").unwrap();
            let (alias, chain) = store.private_key_chain().unwrap();
            let key = ::pem::parse(&pair[1]).unwrap().into_contents();
            let _ = writeln!(
                out,
                "p12 {name} export {export}: entries {} | alias {alias} | key same {} | key id {} | chain {}",
                store.entries_count(),
                chain.key() == key.as_slice(),
                hex::encode(chain.local_key_id()),
                chain
                    .chain()
                    .iter()
                    .map(|c| sha(c.as_der()))
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
    }
    check("identities", &out);
}
