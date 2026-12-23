//! The signing tools (options, bundles, packages and their icons, tweaks, the changes made before signing, and signing),
//! recorded as text in `fixtures/signing-tools/`, one file per test, from the code before its rewrite.
//! sidelight-cli's signing test covers the test app as it is; these reach what it can't: nested bundles, every option,
//! every kind of tweak, Apple's CgBI icons, and the errors. Folder order differs between file systems, so orders that
//! follow it are recorded on macOS only (`*-macos.txt`). `SIDELIGHT_RECORD_TOOLS=1` writes a record again, for a
//! deliberate change only.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

use plist::{Dictionary, Value};
use sha2::{Digest, Sha256};
use sidelight_core::{CertificateIdentity, MachO};
use sidelight_utils::{
    Bundle, BundleType, Package, PlistInfoTrait, Signer, SignerApp, SignerAppReal,
    SignerInstallMode, SignerMode, SignerOptions,
};

// ---- Helpers ----

fn signing_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/sidelight-cli/tests/fixtures/signing")
        .join(name)
}

/// An empty folder of its own; the folders of earlier runs go when the first is made.
fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    static CLEAR: Once = Once::new();
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("signing-tools");
    CLEAR.call_once(|| {
        let _ = std::fs::remove_dir_all(&base);
    });
    let dir = base.join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes)[..8])
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn info(path: &Path, pairs: &[(&str, Value)]) {
    let dict: Dictionary = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    std::fs::create_dir_all(path).unwrap();
    Value::Dictionary(dict)
        .to_file_xml(path.join("Info.plist"))
        .unwrap();
}

fn s(text: &str) -> Value {
    Value::String(text.into())
}

fn rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// Every file and folder under `root`, sorted: `path/` for a folder, `path size sha` for a file, `path -> target` for
/// a link.
fn tree(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let name = rel(&path, root);
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                out.push(format!("{name} -> {}", target.to_string_lossy()));
            } else if meta.is_dir() {
                out.push(format!("{name}/"));
                walk(&path, root, out);
            } else {
                let data = std::fs::read(&path).unwrap();
                out.push(format!("{name} {} {}", data.len(), sha(&data)));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn plist_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| format!("(unreadable: {e})"))
}

/// The libraries a program loads, slice by slice.
fn libraries(path: &Path) -> String {
    let data = std::fs::read(path).unwrap();
    match goblin::mach::Mach::parse(&data) {
        Ok(goblin::mach::Mach::Binary(m)) => m.libs[1..].join(", "),
        Ok(goblin::mach::Mach::Fat(fat)) => (0..fat.narches)
            .map(|i| match fat.get(i) {
                Ok(goblin::mach::SingleArch::MachO(m)) => m.libs[1..].join(", "),
                _ => "(not a program)".into(),
            })
            .collect::<Vec<_>>()
            .join(" | "),
        _ => "(not a program)".into(),
    }
}

/// Compares with the record, naming the first line that differs.
fn check(name: &str, text: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/signing-tools")
        .join(format!("{name}.txt"));
    if std::env::var("SIDELIGHT_RECORD_TOOLS").as_deref() == Ok("1")
        && std::fs::read_to_string(&path).ok().as_deref() != Some(text)
    {
        write(&path, text);
        panic!(
            "recorded {name}.txt: read its difference, then run again without SIDELIGHT_RECORD_TOOLS"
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

fn result<T>(r: Result<T, sidelight_utils::Error>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("error: {e}"),
    }
}

// ---- Options ----

const APPS: [SignerApp; 16] = [
    SignerApp::Default,
    SignerApp::Antrag,
    SignerApp::Feather,
    SignerApp::Protokolle,
    SignerApp::AltStore,
    SignerApp::SideStore,
    SignerApp::LiveContainer,
    SignerApp::LiveContainerAndSideStore,
    SignerApp::StikDebug,
    SignerApp::SparseBox,
    SignerApp::EnsWilde,
    SignerApp::ByeTunes,
    SignerApp::StikStore,
    SignerApp::Reynard,
    SignerApp::Ksign,
    SignerApp::AutoCapture,
];

#[test]
fn options() {
    let mut out = String::new();
    for app in APPS {
        let options = SignerOptions::new_for_app(app);
        writeln!(
            out,
            "{app:?} shown {:?}, pairing {} alt {}, file {:?}, single profile {}, mode {}",
            app.to_string(),
            app.supports_pairing_file(),
            app.supports_pairing_file_alt(),
            app.pairing_file_path(),
            options.embedding.single_profile,
            options.mode,
        )
        .unwrap();
    }
    let ids = [
        None,
        Some(""),
        Some("com.kdt.livecontainer"),
        Some("com.kdt.livecontainer.ABCDE12345"),
        Some("thewonderofyou.syslog"),
        Some("thewonderofyou.antrag2"),
        Some("thewonderofyou.Feather"),
        Some("thewonderofyou.feather"),
        Some("com.SideStore.SideStore"),
        Some("com.rileytestut.AltStore"),
        Some("x.com.stik.sj"),
        Some("com.kdt.SparseBox"),
        Some("com.yangjiii.EnsWilde"),
        Some("com.EduAlexxis.MusicManager"),
        Some("me.stik.store"),
        Some("app.stik.store"),
        Some("com.minh-ton.Reynard"),
        Some("nya.asami.ksign"),
        Some("com.halfeatentoast.devcapture"),
        Some("com.example.other"),
    ];
    for id in ids {
        writeln!(
            out,
            "id {id:?}: {:?}",
            SignerApp::from_bundle_identifier(id)
        )
        .unwrap();
        let real = SignerAppReal::from_bundle_identifier(id);
        writeln!(out, "  real {:?} {:?}", real.app, real.bundle_id).unwrap();
    }
    let names = [
        (None, None),
        (None, Some("Live Container")),
        (Some("com.example"), Some("Side-Store!")),
        (Some("com.example"), Some("ALTSTORE")),
        (Some("com.example"), Some("My Feather")),
        (Some("com.example"), Some("Antrag 2")),
        (Some("com.example"), Some("Protokolle")),
        (Some("com.example"), Some("Stik Debug")),
        (Some("com.example"), Some("SparseBox")),
        (Some("com.example"), Some("EnsWilde")),
        (Some("com.example"), Some("Bye Tunes")),
        (Some("com.example"), Some("StikStore")),
        (Some("com.example"), Some("Reynard")),
        (Some("com.example"), Some("KSign")),
        (Some("com.example"), Some("Dev Auto Capture")),
        (Some("com.example"), Some("devautocapture")),
        (Some("com.example"), Some("Something else")),
        (Some("com.stik.sj"), Some("AltStore")),
        (None, Some("")),
    ];
    for (id, name) in names {
        let real = SignerAppReal::from_bundle_identifier_and_name(id, name);
        writeln!(
            out,
            "id {id:?} name {name:?}: {:?} {:?}",
            real.app, real.bundle_id
        )
        .unwrap();
    }
    for mode in [SignerMode::Pem, SignerMode::Adhoc, SignerMode::None] {
        writeln!(out, "mode {mode:?} shown {mode}").unwrap();
    }
    for mode in [SignerInstallMode::Install, SignerInstallMode::Export] {
        writeln!(out, "install {mode:?} shown {mode}").unwrap();
    }
    let d = SignerOptions::default();
    writeln!(
        out,
        "default: name {:?} id {:?} version {:?} icon {:?} entitlements {:?} tweaks {:?} app {:?} refresh {} mode {:?} install {:?} single {}",
        d.custom_name,
        d.custom_identifier,
        d.custom_version,
        d.custom_icon,
        d.custom_entitlements,
        d.tweaks,
        d.app,
        d.refresh,
        d.mode,
        d.install_mode,
        d.embedding.single_profile,
    )
    .unwrap();
    let f = &d.features;
    writeln!(
        out,
        "default features: {} {} {} {}",
        f.support_minimum_os_version,
        f.support_file_sharing,
        f.support_game_mode,
        f.support_ellekit,
    )
    .unwrap();
    check("options", &out);
}

// ---- Bundles ----

const MACHO_64: [u8; 8] = [0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];

/// A fake app holding one of every kind of thing the bundle search meets.
fn made_up_app(root: &Path) -> PathBuf {
    let app = root.join("Main.app");
    let id = |v: &str| ("CFBundleIdentifier", s(v));
    info(
        &app,
        &[
            id("com.example.main"),
            ("CFBundleName", s("Main")),
            ("CFBundleExecutable", s("Main")),
            ("CFBundleShortVersionString", s("1.2")),
            ("CFBundleVersion", s("12")),
        ],
    );
    info(
        &app.join("Frameworks/A.framework"),
        &[id("com.example.main.a"), ("CFBundleExecutable", s("A"))],
    );
    info(
        &app.join("Frameworks/A.framework/Frameworks/Inner.framework"),
        &[id("com.example.inner")],
    );
    write(&app.join("Frameworks/libgood.dylib"), MACHO_64);
    write(
        &app.join("Frameworks/libfat.dylib"),
        [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 1],
    );
    write(&app.join("Frameworks/lib32.so"), [0xfe, 0xed, 0xfa, 0xce]);
    write(&app.join("Frameworks/libbad.dylib"), "not a program");
    write(&app.join("Frameworks/tiny.dylib"), [0xcf, 0xfa]);
    info(
        &app.join("PlugIns/Ext.appex"),
        &[
            id("com.example.main.ext"),
            ("CFBundleDisplayName", s("Extension")),
        ],
    );
    info(
        &app.join("PlugIns/Ext.appex/Frameworks/E.framework"),
        &[id("com.example.e")],
    );
    info(&app.join("Watch/W.app"), &[id("com.example.main.watch")]);
    info(
        &app.join("Watch/W.app/Frameworks/WF.framework"),
        &[id("com.example.wf")],
    );
    info(&app.join("Res.bundle"), &[("CFBundleName", s("Res"))]);
    info(
        &app.join("Res.bundle/Deep.framework"),
        &[id("com.example.deep")],
    );
    std::fs::create_dir_all(app.join("plain.d/X.framework")).unwrap();
    info(&app.join("plain.d/X.framework"), &[id("com.example.x")]);
    info(&app.join("nodot/Y.appex"), &[id("com.example.main.y")]);
    info(&app.join("lib.dylib"), &[id("com.example.libdir")]);
    std::fs::create_dir_all(app.join("Empty.framework")).unwrap();
    write(&app.join("readme.txt"), "text");
    #[cfg(unix)]
    std::os::unix::fs::symlink("libgood.dylib", app.join("Frameworks/link.dylib")).unwrap();
    app
}

fn describe_bundle(b: &Bundle, root: &Path) -> String {
    format!(
        "{} {:?} entitlements {} name {:?} executable {:?} id {:?} bundle name {:?} version {:?}",
        rel(b.bundle_dir(), root),
        b.bundle_type(),
        b.bundle_type().should_have_entitlements(),
        b.get_name(),
        b.get_executable(),
        b.get_bundle_identifier(),
        b.get_bundle_name(),
        b.get_version(),
    )
}

#[test]
fn bundles() {
    let root = scratch();
    let app = made_up_app(&root);
    let main = Bundle::new(&app).unwrap();
    let found = main.collect_bundles_sorted().unwrap();
    let mut lines: Vec<(usize, String)> = found
        .iter()
        .map(|b| {
            (
                b.bundle_dir().components().count(),
                describe_bundle(b, &root),
            )
        })
        .collect();
    let depths: Vec<usize> = lines.iter().map(|(d, _)| *d).collect();
    assert!(depths.windows(2).all(|w| w[0] >= w[1]), "deepest first");
    if cfg!(target_os = "macos") {
        let order: String = lines.iter().map(|(_, l)| format!("{l}\n")).collect();
        check("bundles-order-macos", &order);
    }
    lines.sort();
    let mut out: String = lines.iter().map(|(_, l)| format!("{l}\n")).collect();

    for (name, ext) in [
        ("app", "app"),
        ("appex", "appex"),
        ("framework", "framework"),
        ("dylib", "dylib"),
        ("other", "bundle"),
    ] {
        let dir = root.join(format!("kinds/{name}.{ext}"));
        info(&dir, &[]);
        writeln!(
            out,
            "kind .{ext}: {:?}",
            Bundle::new(&dir).unwrap().bundle_type()
        )
        .unwrap();
    }
    let no_ext = root.join("kinds/noext");
    info(&no_ext, &[]);
    writeln!(
        out,
        "kind none: {:?}",
        Bundle::new(&no_ext).unwrap().bundle_type()
    )
    .unwrap();
    for ext in ["app", "appex", "framework", "dylib", "bundle", ""] {
        writeln!(
            out,
            "from_extension {ext:?}: {:?}",
            BundleType::from_extension(ext)
        )
        .unwrap();
    }
    writeln!(
        out,
        "no Info.plist: {}",
        result(Bundle::new(root.join("Main.app/plain.d")))
    )
    .unwrap();
    writeln!(
        out,
        "not there: {}",
        result(Bundle::new(root.join("missing.app")))
    )
    .unwrap();
    check("bundles", &out);
}

#[test]
fn bundle_changes() {
    let root = scratch();
    let app = made_up_app(&root);
    let main = Bundle::new(&app).unwrap();
    let ext_dir = app.join("PlugIns/Ext.appex");
    info(
        &ext_dir,
        &[
            ("CFBundleIdentifier", s("com.example.main.ext")),
            ("WKCompanionAppBundleIdentifier", s("com.example.main")),
            (
                "NSExtension",
                Value::Dictionary(
                    [(
                        "NSExtensionAttributes".to_string(),
                        Value::Dictionary(
                            [(
                                "WKAppBundleIdentifier".to_string(),
                                s("com.example.main.watch"),
                            )]
                            .into_iter()
                            .collect(),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ),
            ),
        ],
    );
    let mut out = String::new();

    // A part that isn't an app or extension is not rewritten, and the rest follow the new ID.
    let untouched = app.join("Res.bundle/Info.plist");
    std::fs::write(&untouched, "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.example.main</string></dict></plist>").unwrap();
    let before = std::fs::read(&untouched).unwrap();
    writeln!(
        out,
        "matching: {}",
        result(main.rewrite_identifiers("new.id.TEAM"))
    )
    .unwrap();
    assert_eq!(before, std::fs::read(&untouched).unwrap());
    writeln!(out, "{}", plist_text(&ext_dir.join("Info.plist"))).unwrap();
    writeln!(out, "name: {}", result(main.set_name("New Name"))).unwrap();
    writeln!(out, "version: {}", result(main.set_version("2.0"))).unwrap();
    writeln!(
        out,
        "number: {}",
        result(main.set_info_plist_key("Number", 5))
    )
    .unwrap();
    writeln!(
        out,
        "flag: {}",
        result(main.set_info_plist_key("Flag", false))
    )
    .unwrap();
    writeln!(
        out,
        "list: {}",
        result(main.set_info_plist_key("List", Value::Array(vec![s("a"), s("b")])))
    )
    .unwrap();
    writeln!(out, "{}", plist_text(&app.join("Info.plist"))).unwrap();
    writeln!(
        out,
        "read back: name {:?} bundle name {:?} version {:?}",
        main.get_name(),
        main.get_bundle_name(),
        main.get_version()
    )
    .unwrap();

    // A binary Info.plist is written back as XML; one whose top isn't a dictionary is written back unchanged.
    let bin = root.join("Bin.app");
    std::fs::create_dir_all(&bin).unwrap();
    Value::Dictionary(
        [("CFBundleExecutable".to_string(), s("Bin"))]
            .into_iter()
            .collect(),
    )
    .to_file_binary(bin.join("Info.plist"))
    .unwrap();
    let bin = Bundle::new(&bin).unwrap();
    writeln!(out, "binary: name {:?}", bin.get_name()).unwrap();
    writeln!(
        out,
        "binary key: {}",
        result(bin.set_info_plist_key("Key", "value"))
    )
    .unwrap();
    writeln!(out, "{}", plist_text(&bin.bundle_dir().join("Info.plist"))).unwrap();
    let list = root.join("List.app");
    std::fs::create_dir_all(&list).unwrap();
    Value::Array(vec![s("x")])
        .to_file_xml(list.join("Info.plist"))
        .unwrap();
    let list = Bundle::new(&list).unwrap();
    writeln!(
        out,
        "array: {} {:?}",
        result(list.set_info_plist_key("Key", "value")),
        list.get_name()
    )
    .unwrap();
    writeln!(out, "{}", plist_text(&list.bundle_dir().join("Info.plist"))).unwrap();
    let broken = root.join("Broken.app");
    write(&broken.join("Info.plist"), "not a plist");
    let broken = Bundle::new(&broken).unwrap();
    writeln!(
        out,
        "broken: {} {:?}",
        result(broken.set_info_plist_key("Key", "value")),
        broken.get_name()
    )
    .unwrap();
    check("bundle-changes", &out);
}

// ---- Packages and their icons ----

fn zip_of(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        match data {
            Some(data) => {
                zip.start_file(*name, options).unwrap();
                zip.write_all(data).unwrap();
            }
            None => zip.add_directory(*name, options).unwrap(),
        }
    }
    zip.finish().unwrap().into_inner()
}

fn plist_xml(pairs: &[(&str, Value)]) -> Vec<u8> {
    let dict: Dictionary = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    let mut out = Vec::new();
    Value::Dictionary(dict).to_writer_xml(&mut out).unwrap();
    out
}

fn icons(key: &'static str, names: &[&str]) -> (&'static str, Value) {
    let files = Value::Array(names.iter().map(|n| s(n)).collect());
    if key == "CFBundleIconFiles" {
        return (key, files);
    }
    let primary: Dictionary = [("CFBundleIconFiles".to_string(), files)]
        .into_iter()
        .collect();
    (
        key,
        Value::Dictionary(
            [(
                "CFBundlePrimaryIcon".to_string(),
                Value::Dictionary(primary),
            )]
            .into_iter()
            .collect(),
        ),
    )
}

/// An icon's file name at a scale.
fn scaled(name: &str, scale: &str) -> String {
    format!("{name}@{scale}.png")
}

/// A small standard PNG.
fn png(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([
            (x as u8).wrapping_mul(40).wrapping_add(seed),
            (y as u8).wrapping_mul(30),
            seed,
            200,
        ])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn chunk(out: &mut Vec<u8>, name: &[u8], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(body);
    let mut crc = flate2::Crc::new();
    crc.update(name);
    crc.update(body);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

struct CgbiPng {
    width: u32,
    height: u32,
    depth: u8,
    colour: u8,
    rows: Vec<(u8, Vec<u8>)>,
    split_idat: bool,
    end: bool,
    short_ihdr: bool,
}

impl CgbiPng {
    fn new(width: u32, rows: Vec<(u8, Vec<u8>)>) -> Self {
        Self {
            width,
            height: rows.len() as u32,
            depth: 8,
            colour: 6,
            rows,
            split_idat: false,
            end: true,
            short_ihdr: false,
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut raw = Vec::new();
        for (filter, row) in &self.rows {
            raw.push(*filter);
            raw.extend_from_slice(row);
        }
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&raw).unwrap();
        let idat = enc.finish().unwrap();
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        chunk(&mut out, b"CgBI", &[0x50, 0x00, 0x20, 0x06]);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&self.width.to_be_bytes());
        ihdr.extend_from_slice(&self.height.to_be_bytes());
        ihdr.extend_from_slice(&[self.depth, self.colour, 0, 0, 0]);
        if self.short_ihdr {
            ihdr.truncate(12);
        }
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"sRGB", &[0]);
        if self.split_idat {
            let half = idat.len() / 2;
            chunk(&mut out, b"IDAT", &idat[..half]);
            chunk(&mut out, b"tEXt", b"Comment\0between");
            chunk(&mut out, b"IDAT", &idat[half..]);
        } else {
            chunk(&mut out, b"IDAT", &idat);
        }
        if self.end {
            chunk(&mut out, b"IEND", &[]);
        }
        out
    }
}

/// Bytes that look random, the same on every run.
fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect()
}

fn cgbi_cases() -> Vec<(&'static str, Vec<u8>)> {
    let w = 4;
    let stride = w as usize * 4;
    // Every filter, an unknown one, and pixels whose alpha is 0, 255, a half, and smaller than a colour.
    let mut special = vec![
        10, 20, 30, 0, 40, 50, 60, 255, 64, 32, 16, 128, 200, 100, 50, 100,
    ];
    special.truncate(stride);
    let rows: Vec<(u8, Vec<u8>)> = vec![
        (0, special.clone()),
        (1, noise(stride, 1)),
        (2, noise(stride, 2)),
        (3, noise(stride, 3)),
        (4, noise(stride, 4)),
        (9, noise(stride, 5)),
        (4, noise(stride, 6)),
        (3, special.clone()),
    ];
    let mut cases = vec![("cgbi", CgbiPng::new(w, rows.clone()).bytes())];
    let mut split = CgbiPng::new(w, rows.clone());
    split.split_idat = true;
    cases.push(("cgbi split", split.bytes()));
    let mut deep = CgbiPng::new(w, rows.clone());
    deep.depth = 16;
    cases.push(("cgbi 16-bit", deep.bytes()));
    let mut rgb = CgbiPng::new(w, rows.clone());
    rgb.colour = 2;
    cases.push(("cgbi rgb", rgb.bytes()));
    let mut tall = CgbiPng::new(w, rows.clone());
    tall.height += 3;
    cases.push(("cgbi too short", tall.bytes()));
    let mut endless = CgbiPng::new(w, rows.clone());
    endless.end = false;
    cases.push(("cgbi no end", endless.bytes()));
    let mut short = CgbiPng::new(w, rows.clone());
    short.short_ihdr = true;
    cases.push(("cgbi short header", short.bytes()));
    let mut cut = CgbiPng::new(w, rows.clone()).bytes();
    cut.truncate(cut.len() - 20);
    cases.push(("cgbi cut short", cut));
    let wide = (0..3).map(|i| (i as u8, noise(64 * 4, 10 + i))).collect();
    cases.push(("cgbi wide", CgbiPng::new(64, wide).bytes()));
    cases.push(("plain png", png(3, 2, 7)));
    cases.push(("not a png", b"just some words, long enough".to_vec()));
    cases.push(("tiny", vec![0x89, b'P', b'N', b'G']));
    cases
}

fn package_lines(pkg: &Package, out: &mut String) {
    writeln!(
        out,
        "name {:?} executable {:?} id {:?} bundle name {:?} version {:?}",
        pkg.get_name(),
        pkg.get_executable(),
        pkg.get_bundle_identifier(),
        pkg.get_bundle_name(),
        pkg.get_version(),
    )
    .unwrap();
    match &pkg.app_icon_data {
        Some(icon) => writeln!(out, "icon {} {}", icon.len(), sha(icon)).unwrap(),
        None => writeln!(out, "icon none").unwrap(),
    }
    let mut options = SignerOptions {
        custom_name: Some("dropped".into()),
        ..Default::default()
    };
    pkg.load_into_signer_options(&mut options);
    writeln!(
        out,
        "options: app {:?} single profile {} name {:?}",
        options.app, options.embedding.single_profile, options.custom_name
    )
    .unwrap();
}

#[test]
fn packages() {
    let dir = scratch();
    let mut out = String::new();
    let plain = png(2, 2, 1);
    let main_info = plist_xml(&[
        ("CFBundleIdentifier", s("com.example.pkg")),
        ("CFBundleDisplayName", s("Shown")),
        ("CFBundleName", s("Pkg")),
        ("CFBundleExecutable", s("Pkg")),
        ("CFBundleShortVersionString", s("3.1")),
        ("CFBundleVersion", s("31")),
        icons("CFBundleIcons", &["Icon60"]),
        icons("CFBundleIcons~ipad", &["Icon76", "Icon60"]),
        icons("CFBundleIconFiles", &["Old", "Icon76"]),
    ]);
    let icon_3x = scaled("Payload/Pkg.app/Icon60", "3x");
    let icon_2x = scaled("Payload/Pkg.app/Icon60", "2x");
    let old_1x = scaled("Payload/Pkg.app/Old", "1x");
    let (icon_76, old_76) = (
        scaled("Icon76", "2x"),
        scaled("Payload/Old.app/Icon76", "2x"),
    );
    let cases: Vec<(&str, Vec<(&str, Option<Vec<u8>>)>)> = vec![
        (
            "full",
            vec![
                ("Payload/", None),
                ("Payload/Pkg.app/", None),
                ("Payload/Pkg.app/Info.plist", Some(main_info.clone())),
                (&icon_3x, Some(Vec::new())),
                (&icon_2x, Some(plain.clone())),
                ("Payload/Pkg.app/Old.png", Some(png(3, 3, 2))),
                (
                    "Payload/Pkg.app/Frameworks/X.framework/Info.plist",
                    Some(plist_xml(&[("CFBundleIdentifier", s("deeper"))])),
                ),
                ("Payload/Pkg.app/Pkg", Some(MACHO_64.to_vec())),
            ],
        ),
        (
            "ipad and old icons",
            vec![
                (
                    "Payload/Pkg.app/Info.plist",
                    Some(plist_xml(&[
                        ("CFBundleIdentifier", s("com.example.pkg")),
                        ("CFBundleExecutable", s("Pkg")),
                        icons("CFBundleIcons~ipad", &["Icon76"]),
                        icons("CFBundleIconFiles", &["Old"]),
                    ])),
                ),
                (&old_1x, Some(png(3, 3, 3))),
                ("Payload/Pkg.app/Icon76.png", Some(Vec::new())),
            ],
        ),
        (
            "icon names with their ending",
            vec![
                (
                    "Payload/Old.app/Info.plist",
                    Some(plist_xml(&[
                        ("CFBundleIdentifier", s("com.example.old")),
                        icons("CFBundleIconFiles", &["Icon29.png", &icon_76]),
                    ])),
                ),
                ("Payload/Old.app/Icon29.png", Some(png(2, 2, 4))),
                (&old_76, Some(png(5, 5, 5))),
            ],
        ),
        (
            "side store inside",
            vec![
                (
                    "Payload/LC.app/Info.plist",
                    Some(plist_xml(&[(
                        "CFBundleIdentifier",
                        s("com.kdt.livecontainer"),
                    )])),
                ),
                (
                    "Payload/LC.app/Frameworks/SideStoreApp.framework/Info.plist",
                    Some(Vec::new()),
                ),
            ],
        ),
        (
            "binary plist",
            vec![(
                "Payload/Alt.app/Info.plist",
                Some({
                    let mut b = Vec::new();
                    Value::Dictionary(
                        [
                            (
                                "CFBundleIdentifier".to_string(),
                                s("com.rileytestut.AltStore.ABC"),
                            ),
                            ("CFBundleName".to_string(), s("AltStore")),
                        ]
                        .into_iter()
                        .collect(),
                    )
                    .to_writer_binary(&mut b)
                    .unwrap();
                    b
                }),
            )],
        ),
        (
            "too deep",
            vec![("Payload/Pkg.app/Sub/Info.plist", Some(main_info.clone()))],
        ),
        (
            "outside payload",
            vec![("Other/Pkg.app/Info.plist", Some(main_info.clone()))],
        ),
        (
            "broken plist",
            vec![("Payload/Pkg.app/Info.plist", Some(b"nope".to_vec()))],
        ),
    ];
    for (name, entries) in cases {
        let ipa = dir.join(format!("{name}.ipa"));
        let entries: Vec<(&str, Option<&[u8]>)> =
            entries.iter().map(|(n, d)| (*n, d.as_deref())).collect();
        std::fs::write(&ipa, zip_of(&entries)).unwrap();
        writeln!(out, "== {name}").unwrap();
        match Package::new(ipa.clone()) {
            Ok(pkg) => {
                package_lines(&pkg, &mut out);
                assert_eq!(
                    std::fs::read(pkg.package_file()).unwrap(),
                    std::fs::read(&ipa).unwrap()
                );
                writeln!(
                    out,
                    "copy named {:?}",
                    pkg.package_file().file_name().unwrap()
                )
                .unwrap();
                match pkg.get_package_bundle() {
                    Ok(b) => writeln!(
                        out,
                        "bundle {:?} {:?}",
                        b.bundle_dir().file_name().unwrap(),
                        b.bundle_type()
                    )
                    .unwrap(),
                    Err(e) => writeln!(out, "bundle error: {e}").unwrap(),
                }
            }
            Err(e) => writeln!(out, "error: {e}").unwrap(),
        }
    }
    std::fs::write(dir.join("not a zip.ipa"), "words").unwrap();
    writeln!(
        out,
        "== not a zip\n{}",
        result(Package::new(dir.join("not a zip.ipa")))
    )
    .unwrap();
    // Windows words "os error 2" its own way; the record keeps the Mac's.
    let missing = result(Package::new(dir.join("missing.ipa"))).replace(
        "The system cannot find the file specified.",
        "No such file or directory",
    );
    writeln!(out, "== missing\n{missing}").unwrap();
    check("packages", &out);
}

#[test]
fn repacked_package() {
    let dir = scratch();
    let ipa = dir.join("in.ipa");
    std::fs::copy(signing_fixture("UpdateTest.ipa"), &ipa).unwrap();
    let pkg = Package::new(ipa).unwrap();
    let bundle = pkg.get_package_bundle().unwrap();
    write(&bundle.bundle_dir().join("Sub/deeper/file.txt"), "deep");
    std::fs::create_dir_all(bundle.bundle_dir().join("EmptyDir")).unwrap();
    let same = pkg
        .get_archive_based_on_path(&pkg.package_file().clone())
        .unwrap();
    assert_eq!(&same, pkg.package_file());
    let out_path = pkg.get_archive_based_on_path(bundle.bundle_dir()).unwrap();
    assert_eq!(out_path.file_name().unwrap(), "resigned.ipa");
    assert_eq!(out_path.parent(), pkg.package_file().parent());
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&out_path).unwrap()).unwrap();
    let mut lines = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        lines.push(format!(
            "{} dir {} {:?} mode {:?} {} {}",
            f.name(),
            f.is_dir(),
            f.compression(),
            f.unix_mode(),
            data.len(),
            sha(&data)
        ));
    }
    if cfg!(target_os = "macos") {
        check("repacked-order-macos", &lines.join("\n"));
    }
    lines.sort();
    check("repacked", &lines.join("\n"));
    let stage = pkg.package_file().parent().unwrap().to_path_buf();
    drop(zip); // Windows can't remove a folder holding an open file.
    drop(bundle);
    drop(pkg);
    assert!(!stage.exists(), "the work folder goes with the package");
}

#[test]
fn icons_in_apple_format() {
    let dir = scratch();
    let mut out = String::new();
    for (name, icon) in cgbi_cases() {
        let ipa = dir.join(format!("{name}.ipa"));
        let info = plist_xml(&[
            ("CFBundleIdentifier", s("com.example.icon")),
            icons("CFBundleIcons", &["AppIcon"]),
        ]);
        std::fs::write(
            &ipa,
            zip_of(&[
                ("Payload/I.app/Info.plist", Some(&info)),
                (&scaled("Payload/I.app/AppIcon", "2x"), Some(&icon)),
            ]),
        )
        .unwrap();
        let got = Package::new(ipa).unwrap().app_icon_data.unwrap();
        let decoded = match image::load_from_memory(&got) {
            Ok(img) => {
                let img = img.to_rgba8();
                let pixels: Vec<String> =
                    img.pixels().take(4).map(|p| format!("{:?}", p.0)).collect();
                format!("{}x{} {}", img.width(), img.height(), pixels.join(" "))
            }
            Err(_) => "doesn't decode".into(),
        };
        writeln!(
            out,
            "{name}: in {} {} out {} {} {} {decoded}",
            icon.len(),
            sha(&icon),
            got.len(),
            sha(&got),
            if got == icon { "unchanged" } else { "changed" },
        )
        .unwrap();
    }
    check("icons", &out);
}

// ---- Copying folders, private files ----

#[tokio::test]
async fn copying_and_private_files() {
    let dir = scratch();
    let from = dir.join("from");
    write(&from.join("a.txt"), "a");
    write(&from.join("sub/b.bin"), [1, 2, 3]);
    std::fs::create_dir_all(from.join("empty")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.txt", from.join("link")).unwrap();
    sidelight_utils::copy_dir_recursively(&from, &dir.join("to/nested"))
        .await
        .unwrap();
    let mut lines = tree(&dir.join("to"));
    lines.retain(|l| !l.starts_with("nested/link"));
    #[cfg(unix)]
    {
        let link = dir.join("to/nested/link");
        assert!(!link.is_symlink());
        assert_eq!(std::fs::read(link).unwrap(), b"a");
    }
    check("copying", &lines.join("\n"));
    let err = sidelight_utils::copy_dir_recursively(&dir.join("nothing"), &dir.join("to2")).await;
    assert!(err.is_err());

    let key = dir.join("key.pem");
    sidelight_utils::write_private(&key, b"first").unwrap();
    sidelight_utils::write_private(&key, b"2").unwrap();
    assert_eq!(std::fs::read(&key).unwrap(), b"2");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let open = dir.join("open.pem");
        std::fs::write(&open, "x").unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
        sidelight_utils::write_private(&open, b"y").unwrap();
        assert_eq!(
            std::fs::metadata(&open).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

// ---- Tweaks and the changes made before signing ----

/// The test app, unpacked into a folder of its own, with an extension whose IDs follow the app's.
fn test_app(dir: &Path) -> PathBuf {
    let mut zip =
        zip::ZipArchive::new(std::fs::File::open(signing_fixture("UpdateTest.ipa")).unwrap())
            .unwrap();
    zip.extract(dir).unwrap();
    let app = dir.join("Payload/UpdateTest.app");
    info(
        &app.join("PlugIns/Ext.appex"),
        &[
            (
                "CFBundleIdentifier",
                s("io.github.second-light.UpdateTest.ext"),
            ),
            (
                "WKCompanionAppBundleIdentifier",
                s("io.github.second-light.UpdateTest"),
            ),
        ],
    );
    app
}

/// Tweak.dylib with the load path a jailbreak's tweak has, which Sidelight rewrites.
fn substrate_tweak(path: &Path) {
    std::fs::copy(signing_fixture("Tweak.dylib"), path).unwrap();
    MachO::new(path)
        .unwrap()
        .add_dylib("/Library/Frameworks/CydiaSubstrate.framework/CydiaSubstrate")
        .unwrap();
}

/// A `.deb` (an `ar` archive) holding `debian-binary`, a control file and `data_name` made from `data`.
fn deb(data_name: &str, data: &[u8]) -> Vec<u8> {
    let control = gz(&tar_of(&[("control", Some(b"Package: t\n".as_slice()))]));
    let mut out = b"!<arch>\n".to_vec();
    for (name, body) in [
        ("debian-binary", b"2.0\n".as_slice()),
        ("control.tar.gz", &control),
        (data_name, data),
    ] {
        write!(
            out,
            "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            0,
            0,
            0,
            100644,
            body.len()
        )
        .unwrap();
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

fn gz(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn tar_of(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    tar_with(entries, 0o644)
}

fn tar_with(entries: &[(&str, Option<&[u8]>)], mode: u32) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(0);
        match data {
            Some(data) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(mode);
                header.set_size(data.len() as u64);
                tar.append_data(&mut header, name, *data).unwrap();
            }
            None => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                header.set_size(0);
                tar.append_data(&mut header, name, std::io::empty())
                    .unwrap();
            }
        }
    }
    tar.into_inner().unwrap()
}

/// Each place a `.deb` keeps what it adds holds one thing to inject at most, so the order is the same everywhere.
fn tweak_deb(dir: &Path, compress: bool) -> PathBuf {
    substrate_tweak(&dir.join("deb.dylib"));
    let dylib = std::fs::read(dir.join("deb.dylib")).unwrap();
    let plain = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let fw_info = plist_xml(&[
        ("CFBundleExecutable", s("DebFW")),
        ("CFBundleIdentifier", s("deb.fw")),
    ]);
    let data = tar_of(&[
        ("./", None),
        ("./Library/", None),
        ("./Library/MobileSubstrate/", None),
        ("./Library/MobileSubstrate/DynamicLibraries/", None),
        (
            "./Library/MobileSubstrate/DynamicLibraries/DebTweak.dylib",
            Some(&dylib),
        ),
        (
            "./Library/MobileSubstrate/DynamicLibraries/DebTweak.plist",
            Some(b"{ Filter = {}; }".as_slice()),
        ),
        ("./var/jb/usr/lib/", None),
        ("./var/jb/usr/lib/DebFW.framework/", None),
        (
            "./var/jb/usr/lib/DebFW.framework/Info.plist",
            Some(&fw_info),
        ),
        ("./var/jb/usr/lib/DebFW.framework/DebFW", Some(&plain)),
        ("./Library/Application Support/", None),
        ("./Library/Application Support/Deb.bundle/", None),
        (
            "./Library/Application Support/Deb.bundle/res.txt",
            Some(b"resource".as_slice()),
        ),
        ("./Library/Frameworks/", None),
        ("./Library/Frameworks/more/", None),
        ("./Library/Frameworks/more/DebExt.appex/", None),
        (
            "./Library/Frameworks/more/DebExt.appex/Info.plist",
            Some(&plist_xml(&[("CFBundleIdentifier", s("deb.ext"))])),
        ),
        (
            "./Library/Frameworks/more/notes.txt",
            Some(b"skipped".as_slice()),
        ),
        ("./usr/bin/", None),
        ("./usr/bin/tool.dylib", Some(&plain)),
    ]);
    let (name, data) = if compress {
        ("data.tar.gz", gz(&data))
    } else {
        ("data.tar", data)
    };
    let path = dir.join(if compress { "tweak.deb" } else { "plain.deb" });
    std::fs::write(&path, deb(name, &data)).unwrap();
    path
}

fn tweak_framework(dir: &Path) -> PathBuf {
    let fw = dir.join("Loose.framework");
    info(
        &fw,
        &[
            ("CFBundleExecutable", s("Loose")),
            ("CFBundleIdentifier", s("loose.fw")),
        ],
    );
    substrate_tweak(&fw.join("Loose"));
    fw
}

/// What a change left: the app's files, both Info.plists and the program's libraries.
fn app_state(app: &Path) -> String {
    let mut out = tree(app).join("\n");
    writeln!(
        out,
        "\n-- Info.plist\n{}",
        plist_text(&app.join("Info.plist"))
    )
    .unwrap();
    writeln!(
        out,
        "-- Ext.appex\n{}",
        plist_text(&app.join("PlugIns/Ext.appex/Info.plist"))
    )
    .unwrap();
    writeln!(out, "-- libraries {}", libraries(&app.join("UpdateTest"))).unwrap();
    out
}

#[tokio::test]
async fn changes_before_signing() {
    let dir = scratch();
    let icon = dir.join("icon.png");
    std::fs::write(&icon, png(30, 20, 9)).unwrap();
    let team = Some("TEAM123456".to_string());

    // Every option the app offers, signing with a certificate.
    let app = test_app(&dir.join("all"));
    let mut options = SignerOptions {
        custom_name: Some("Renamed".into()),
        custom_version: Some("9.9".into()),
        custom_icon: Some(icon.clone()),
        ..Default::default()
    };
    let f = &mut options.features;
    f.support_minimum_os_version = true;
    f.support_file_sharing = true;
    f.support_game_mode = true;
    let mut signer = Signer::new(None, options);
    let r = signer
        .modify_bundle(&Bundle::new(&app).unwrap(), &team)
        .await;
    let mut out = format!(
        "== every option: {} id now {:?}\n",
        result(r),
        signer.options.custom_identifier
    );
    out += &app_state(&app);

    // Nothing changes when the app isn't to be changed.
    let app = test_app(&dir.join("none"));
    let before = tree(&app);
    let mut options = SignerOptions {
        custom_name: Some("Renamed".into()),
        mode: SignerMode::None,
        tweaks: Some(vec![signing_fixture("Tweak.dylib")]),
        ..Default::default()
    };
    options.features.support_file_sharing = true;
    let mut signer = Signer::new(None, options);
    let r = signer
        .modify_bundle(&Bundle::new(&app).unwrap(), &team)
        .await;
    assert_eq!(before, tree(&app));
    writeln!(out, "== no change: {}", result(r)).unwrap();

    // Ad hoc: no team in the ID; a chosen ID still applies.
    let app = test_app(&dir.join("adhoc"));
    let mut signer = Signer::new(
        None,
        SignerOptions {
            mode: SignerMode::Adhoc,
            ..Default::default()
        },
    );
    let r = signer
        .modify_bundle(&Bundle::new(&app).unwrap(), &team)
        .await;
    writeln!(
        out,
        "== ad hoc: {} id {:?}",
        result(r),
        signer.options.custom_identifier
    )
    .unwrap();
    let mut signer = Signer::new(
        None,
        SignerOptions {
            mode: SignerMode::Adhoc,
            custom_identifier: Some("chosen.id".into()),
            ..Default::default()
        },
    );
    let r = signer
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await;
    writeln!(out, "== ad hoc chosen: {}", result(r)).unwrap();
    writeln!(
        out,
        "{}",
        plist_text(&app.join("PlugIns/Ext.appex/Info.plist"))
    )
    .unwrap();

    // A certificate without a team: the ID is left alone.
    let app = test_app(&dir.join("noteam"));
    let mut signer = Signer::new(None, SignerOptions::default());
    let r = signer
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await;
    writeln!(
        out,
        "== no team: {} id {:?}",
        result(r),
        signer.options.custom_identifier
    )
    .unwrap();

    // A broken icon file.
    let app = test_app(&dir.join("badicon"));
    std::fs::write(dir.join("bad.png"), "not a picture").unwrap();
    let options = SignerOptions {
        custom_icon: Some(dir.join("bad.png")),
        ..Default::default()
    };
    let r = Signer::new(None, options)
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await;
    writeln!(out, "== bad icon: {}", result(r)).unwrap();
    check("changes", &out);
}

#[tokio::test]
async fn certificates_for_apps_that_sign() {
    let dir = scratch();
    let mut out = String::new();
    let cert = || async {
        let mut cert =
            CertificateIdentity::new_with_paths(Some(vec![signing_fixture("identity.pem")]))
                .await
                .unwrap();
        cert.p12_data = Some(b"made-up p12".to_vec());
        cert.serial_number = Some("SERIAL1".into());
        cert
    };
    for app_kind in [
        SignerApp::SideStore,
        SignerApp::AltStore,
        SignerApp::LiveContainerAndSideStore,
        SignerApp::StikStore,
        SignerApp::Feather,
    ] {
        for with_framework in [false, true] {
            let app = test_app(&dir.join(format!("{app_kind:?}-{with_framework}")));
            if with_framework {
                info(
                    &app.join("Frameworks/SideStoreApp.framework"),
                    &[(
                        "CFBundleIdentifier",
                        s("io.github.second-light.UpdateTest.ss"),
                    )],
                );
            }
            let options = SignerOptions {
                app: app_kind,
                ..Default::default()
            };
            let mut signer = Signer::new(Some(cert().await), options);
            let r = signer
                .modify_bundle(&Bundle::new(&app).unwrap(), &None)
                .await;
            writeln!(
                out,
                "== {app_kind:?}, framework {with_framework}: {}",
                result(r)
            )
            .unwrap();
            out += &tree(&app).join("\n");
            writeln!(out, "\n{}", plist_text(&app.join("Info.plist"))).unwrap();
            if with_framework {
                writeln!(
                    out,
                    "{}",
                    plist_text(&app.join("Frameworks/SideStoreApp.framework/Info.plist"))
                )
                .unwrap();
            }
        }
    }
    // Without the PKCS#12 nothing is added.
    let app = test_app(&dir.join("nop12"));
    let mut bare = cert().await;
    bare.p12_data = None;
    let r = Signer::new(
        Some(bare),
        SignerOptions {
            app: SignerApp::SideStore,
            ..Default::default()
        },
    )
    .modify_bundle(&Bundle::new(&app).unwrap(), &None)
    .await;
    writeln!(
        out,
        "== no p12: {} {}",
        result(r),
        app.join("ALTCertificate.p12").exists()
    )
    .unwrap();
    check("certificates-for-apps", &out);
}

#[tokio::test]
async fn tweaks() {
    let dir = scratch();
    let mut out = String::new();
    let dylib = dir.join("Sub.dylib");
    substrate_tweak(&dylib);
    let bundle = dir.join("Extra.bundle");
    write(&bundle.join("data.txt"), "extra");
    let appex = dir.join("Added.appex");
    info(&appex, &[("CFBundleIdentifier", s("added.ext"))]);
    let cases: Vec<(&str, Vec<PathBuf>, bool)> = vec![
        ("ElleKit only", vec![], true),
        ("dylib", vec![dylib.clone()], false),
        ("framework", vec![tweak_framework(&dir)], false),
        ("bundle", vec![bundle.clone()], false),
        ("appex", vec![appex.clone()], false),
        ("deb", vec![tweak_deb(&dir, true)], false),
        ("plain deb", vec![tweak_deb(&dir, false)], false),
        (
            "several",
            vec![dylib.clone(), bundle.clone(), tweak_framework(&dir)],
            false,
        ),
    ];
    for (name, list, ellekit) in cases {
        let app = test_app(&dir.join(format!("app-{name}")));
        let mut options = SignerOptions {
            tweaks: Some(list),
            ..Default::default()
        };
        options.features.support_ellekit = ellekit;
        let r = Signer::new(None, options)
            .modify_bundle(&Bundle::new(&app).unwrap(), &None)
            .await;
        writeln!(out, "== {name}: {}", result(r)).unwrap();
        out += &app_state(&app);
        for lib in [
            "Frameworks/Sub.dylib",
            "Frameworks/Loose.framework/Loose",
            "Frameworks/DebTweak.dylib",
        ] {
            if app.join(lib).exists() {
                writeln!(out, "-- {lib} loads {}", libraries(&app.join(lib))).unwrap();
            }
        }
    }

    let errors: Vec<(&str, PathBuf)> = vec![
        ("missing", dir.join("nothing.dylib")),
        ("text file", {
            std::fs::write(dir.join("notes.txt"), "x").unwrap();
            dir.join("notes.txt")
        }),
        ("bad deb", {
            std::fs::write(dir.join("bad.deb"), "not an archive").unwrap();
            dir.join("bad.deb")
        }),
        ("deb without data", {
            std::fs::write(dir.join("empty.deb"), deb("other.tar", b"")).unwrap();
            dir.join("empty.deb")
        }),
        ("deb with broken data", {
            std::fs::write(dir.join("broken.deb"), deb("data.tar.gz", b"not gzip")).unwrap();
            dir.join("broken.deb")
        }),
    ];
    for (name, path) in errors {
        let app = test_app(&dir.join(format!("err-{name}")));
        let options = SignerOptions {
            tweaks: Some(vec![path]),
            ..Default::default()
        };
        let r = Signer::new(None, options)
            .modify_bundle(&Bundle::new(&app).unwrap(), &None)
            .await;
        writeln!(out, "== {name}: {}", result(r)).unwrap();
        writeln!(out, "-- libraries {}", libraries(&app.join("UpdateTest"))).unwrap();
    }
    check("tweaks", &out);
}

#[cfg(unix)]
#[tokio::test]
async fn tweak_links_are_skipped() {
    let dir = scratch();
    let plain = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let mut tar = tar::Builder::new(Vec::new());
    let mut add = |name: &str, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_mtime(0);
        h.set_mode(0o644);
        h.set_size(data.len() as u64);
        h.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut h, name, data).unwrap();
    };
    add("./usr/lib/Real.dylib", &plain);
    let mut h = tar::Header::new_gnu();
    h.set_mtime(0);
    h.set_entry_type(tar::EntryType::Symlink);
    h.set_size(0);
    tar.append_link(&mut h, "./usr/lib/Linked.dylib", "Real.dylib")
        .unwrap();
    let data = tar.into_inner().unwrap();
    std::fs::write(dir.join("links.deb"), deb("data.tar", &data)).unwrap();
    let app = test_app(&dir.join("app"));
    let options = SignerOptions {
        tweaks: Some(vec![dir.join("links.deb")]),
        ..Default::default()
    };
    let r = Signer::new(None, options)
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await;
    check(
        "tweak-links",
        &format!("{}\n{}", result(r), app_state(&app)),
    );
}

/// Applies the .deb `named`, holding `data` as `data_name`, to a new app: how it went, and the app.
async fn with_deb(dir: &Path, named: &str, data_name: &str, data: &[u8]) -> (String, PathBuf) {
    let path = dir.join(named);
    std::fs::write(&path, deb(data_name, data)).unwrap();
    let app = test_app(&dir.join(format!("app-{named}")));
    let options = SignerOptions {
        tweaks: Some(vec![path]),
        ..Default::default()
    };
    let put = Signer::new(None, options)
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await;
    (result(put), app)
}

/// The newer way of packing one (zstd) goes in; one packed a way Sidelight can't read is refused, never said to be
/// installed. One with nothing for an app (a package its tweak asks for) goes by.
#[tokio::test]
async fn a_deb_goes_in_or_says_why() {
    let dir = scratch();
    let library = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let holding = |name: &str| tar_of(&[(name, Some(library.as_slice()))]);
    let tweak = holding("./Library/MobileSubstrate/DynamicLibraries/T.dylib");
    let (_, plain) = with_deb(&dir, "plain.deb", "data.tar", &tweak).await;
    let zst = zstd::encode_all(tweak.as_slice(), 0).unwrap();
    let (put, app) = with_deb(&dir, "zst.deb", "data.tar.zst", &zst).await;
    assert_eq!(put, "ok");
    let [plain, zst] = [plain, app].map(|app| std::fs::read(app.join("Frameworks/T.dylib")));
    assert!(plain.unwrap() == zst.unwrap());
    let (put, _) = with_deb(&dir, "lz4.deb", "data.tar.lz4", &tweak).await;
    assert!(put.starts_with("error: "), "{put}");
    let other = holding("./usr/bin/tool.dylib");
    let (put, _) = with_deb(&dir, "nothing.deb", "data.tar", &other).await;
    assert_eq!(put, "ok");
}

/// A library's other names in a .deb: a link never puts an empty file over the library, and a hard link is the library.
#[tokio::test]
async fn a_debs_links_never_empty_a_library() {
    let dir = scratch();
    let plain = std::fs::read(signing_fixture("Tweak.dylib")).unwrap();
    let mut tar = tar::Builder::new(Vec::new());
    let header = |kind, size| {
        let mut h = tar::Header::new_gnu();
        h.set_mtime(0);
        h.set_mode(0o644);
        h.set_size(size);
        h.set_entry_type(kind);
        h
    };
    let real = "./Library/MobileSubstrate/DynamicLibraries/T.dylib";
    let mut h = header(tar::EntryType::Regular, plain.len() as u64);
    tar.append_data(&mut h, real, plain.as_slice()).unwrap();
    let mut h = header(tar::EntryType::Symlink, 0);
    tar.append_link(&mut h, "./usr/lib/T.dylib", format!("../..{}", &real[1..]))
        .unwrap();
    let mut h = header(tar::EntryType::Link, 0);
    tar.append_link(&mut h, "./usr/lib/Same.dylib", real)
        .unwrap();
    let (put, app) = with_deb(&dir, "links.deb", "data.tar", &tar.into_inner().unwrap()).await;
    assert_eq!(put, "ok");
    let [real, same] = ["T.dylib", "Same.dylib"].map(|name| {
        let library = std::fs::read(app.join("Frameworks").join(name)).unwrap();
        assert!(
            library.len() >= plain.len(),
            "{name}: {} bytes",
            library.len()
        );
        library
    });
    assert!(real == same);
}

/// A picture is read by what it holds: many saved from the web are a JPEG named .png.
#[tokio::test]
async fn a_jpeg_named_png_is_an_icon() {
    let dir = scratch();
    let icon = dir.join("icon.png");
    image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 30]))
        .save_with_format(&icon, image::ImageFormat::Jpeg)
        .unwrap();
    let app = test_app(&dir.join("app"));
    let options = SignerOptions {
        custom_icon: Some(icon),
        ..Default::default()
    };
    Signer::new(None, options)
        .modify_bundle(&Bundle::new(&app).unwrap(), &None)
        .await
        .unwrap();
    assert!(app.join(["FRIcon60x60", "@2x.png"].concat()).exists());
}

/// Tweaks whose files are read-only go in just as others do: their load paths are still rewritten.
#[cfg(unix)]
#[tokio::test]
async fn read_only_tweaks_go_in_like_any_other() {
    use std::os::unix::fs::PermissionsExt;
    let mut states = Vec::new();
    for mode in [0o644, 0o444] {
        let dir = scratch();
        let marked = |path: &Path| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        substrate_tweak(&dir.join("Loose.dylib"));
        marked(&dir.join("Loose.dylib"));
        let fw = dir.join("Hook.framework");
        info(&fw, &[("CFBundleExecutable", s("Hook"))]);
        substrate_tweak(&fw.join("Hook"));
        marked(&fw.join("Hook"));
        let packed = std::fs::read(dir.join("Loose.dylib")).unwrap();
        let name = "./Library/MobileSubstrate/DynamicLibraries/Packed.dylib";
        let data = tar_with(&[(name, Some(&packed))], mode);
        std::fs::write(dir.join("t.deb"), deb("data.tar", &data)).unwrap();
        let app = test_app(&dir.join("app"));
        let options = SignerOptions {
            tweaks: Some(
                ["Loose.dylib", "Hook.framework", "t.deb"]
                    .map(|t| dir.join(t))
                    .into(),
            ),
            ..Default::default()
        };
        let r = Signer::new(None, options)
            .modify_bundle(&Bundle::new(&app).unwrap(), &None)
            .await;
        states.push(format!("{}\n{}", result(r), app_state(&app)));
    }
    assert!(states[0].starts_with("ok") && states[0].contains("Packed.dylib"));
    assert_eq!(states[0], states[1]);
}

/// A .deb whose files are named to land outside its work folder: none may be written there.
#[tokio::test]
async fn tweak_files_stay_in_their_folder() {
    let dir = scratch();
    // The work folder is <temp>/plume_tweak_<id>/deb_contents, so "../../" climbs to the temporary folder.
    let climbed =
        std::env::temp_dir().join(format!("sidelight-climbed-{}.txt", std::process::id()));
    let absolute =
        std::env::temp_dir().join(format!("sidelight-absolute-{}.txt", std::process::id()));
    let mut tar = tar::Builder::new(Vec::new());
    for name in [
        "../../".to_owned() + climbed.file_name().unwrap().to_str().unwrap(),
        absolute.display().to_string(),
    ] {
        let mut h = tar::Header::new_gnu();
        h.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        h.set_mtime(0);
        h.set_mode(0o644);
        h.set_size(4);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_cksum();
        tar.append(&h, b"oops".as_slice()).unwrap();
    }
    std::fs::write(
        dir.join("climb.deb"),
        deb("data.tar", &tar.into_inner().unwrap()),
    )
    .unwrap();
    let app = Bundle::new(test_app(&dir.join("app"))).unwrap();
    let r = sidelight_utils::Tweak::new(dir.join("climb.deb"), &app)
        .await
        .unwrap()
        .apply()
        .await;
    let escaped = (climbed.exists(), absolute.exists());
    let _ = std::fs::remove_file(&climbed);
    let _ = std::fs::remove_file(&absolute);
    assert_eq!(result(r), "ok");
    assert_eq!(
        escaped,
        (false, false),
        "written outside the work folder (climbed, absolute)"
    );
}

// ---- Signing ----

/// Each program's entitlements and identity, and every file but the signatures (which hold the time).
fn signed_state(app: &Path) -> String {
    let mut out = String::new();
    for line in tree(app) {
        let name = line.split(' ').next().unwrap();
        let path = app.join(name);
        let data = if path.is_file() {
            std::fs::read(&path).unwrap()
        } else {
            Vec::new()
        };
        if data.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
            || data.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
        {
            let ents = MachO::new(&path).unwrap().entitlements().clone();
            let mut text = Vec::new();
            if let Some(ents) = ents {
                Value::Dictionary(ents).to_writer_xml(&mut text).unwrap();
            }
            writeln!(
                out,
                "{name} program, entitlements {}",
                String::from_utf8_lossy(&text).replace('\n', " ")
            )
            .unwrap();
        } else if name.ends_with("CodeResources") {
            writeln!(out, "{name} seal").unwrap();
        } else {
            writeln!(out, "{line}").unwrap();
        }
    }
    out
}

#[tokio::test]
async fn signing() {
    let dir = scratch();
    let mut out = String::new();
    let profile =
        sidelight_core::MobileProvision::load_with_path(signing_fixture("profile.mobileprovision"))
            .unwrap();
    writeln!(out, "profile for {:?}", profile.bundle_id()).unwrap();
    let ents = dir.join("chosen.plist");
    std::fs::write(
        &ents,
        plist_xml(&[
            ("application-identifier", s("CHOSEN.id")),
            ("get-task-allow", Value::Boolean(true)),
        ]),
    )
    .unwrap();

    for (name, mode, single, custom) in [
        ("ad hoc", SignerMode::Adhoc, false, false),
        ("certificate", SignerMode::Pem, false, false),
        (
            "certificate, one profile, chosen entitlements",
            SignerMode::Pem,
            true,
            true,
        ),
        (
            "certificate, chosen entitlements ignored",
            SignerMode::Pem,
            false,
            true,
        ),
        ("no change", SignerMode::None, false, false),
    ] {
        let app = test_app(&dir.join(name));
        let ext = app.join("PlugIns/Ext.appex");
        info(
            &ext,
            &[
                (
                    "CFBundleIdentifier",
                    s("io.github.second-light.UpdateTest.ext"),
                ),
                ("CFBundleExecutable", s("Ext")),
            ],
        );
        std::fs::copy(signing_fixture("Tweak.dylib"), ext.join("Ext")).unwrap();
        info(
            &app.join("Frameworks/F.framework"),
            &[
                ("CFBundleIdentifier", s("f.fw")),
                ("CFBundleExecutable", s("F")),
            ],
        );
        std::fs::copy(
            signing_fixture("Tweak.dylib"),
            app.join("Frameworks/F.framework/F"),
        )
        .unwrap();
        std::fs::copy(
            signing_fixture("Tweak.dylib"),
            app.join("Frameworks/lib.dylib"),
        )
        .unwrap();
        info(&app.join("Res.bundle"), &[("CFBundleName", s("Res"))]);
        write(&app.join("Res.bundle/r.txt"), "r");

        let cert = match mode {
            SignerMode::Pem => Some(
                CertificateIdentity::new_with_paths(Some(vec![signing_fixture("identity.pem")]))
                    .await
                    .unwrap(),
            ),
            _ => None,
        };
        let mut options = SignerOptions {
            mode,
            ..Default::default()
        };
        options.embedding.single_profile = single;
        if custom {
            options.custom_entitlements = Some(ents.clone());
        }
        let mut signer = Signer::new(cert, options);
        if mode == SignerMode::Pem {
            signer.provisioning_files.push(profile.clone());
        }
        let r = signer.sign_bundle(&Bundle::new(&app).unwrap()).await;
        writeln!(out, "== {name}: {}", result(r)).unwrap();
        out += &signed_state(&app);
        if mode == SignerMode::Adhoc {
            // Ad hoc signatures hold no time: every byte is recorded.
            writeln!(out, "-- every byte\n{}", tree(&app).join("\n")).unwrap();
        }
    }

    // A profile for another app is used when none matches; one that matches is used for its own app.
    let app = test_app(&dir.join("other profile"));
    let mut signer = Signer::new(
        Some(
            CertificateIdentity::new_with_paths(Some(vec![signing_fixture("identity.pem")]))
                .await
                .unwrap(),
        ),
        SignerOptions::default(),
    );
    signer.provisioning_files.push(profile.clone());
    signer.provisioning_files.push(profile.clone());
    let r = signer.sign_bundle(&Bundle::new(&app).unwrap()).await;
    writeln!(out, "== two profiles: {}", result(r)).unwrap();
    out += &signed_state(&app);
    check("signing", &out);
}
