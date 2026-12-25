//! The same opaque bytes a CLI hands to the web page, sent to a real helper
//! process with a synthetic pairing and no Apple account, device or tailnet.
#![cfg(unix)]

use idevice::remote_pairing::RpPairingFile;
use sidelight_utils::apple_tv::server::Package;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Stdio};

fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn import(dir: &Path, platform: &str, data: &[u8]) -> serde_json::Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sidelight-enroll"))
        .env_clear()
        .env("SIDELIGHT_DEVICE_PLATFORM", platform)
        .env("RUST_LOG", "trace")
        .current_dir(dir)
        .args(["import-tv", "."])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(data).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(out.stdout.iter().filter(|&&c| c == b'\n').count(), 1);
    serde_json::from_slice(&out.stdout).unwrap()
}

fn file(device: &str) -> Vec<u8> {
    let mut pairing = RpPairingFile::generate("synthetic");
    pairing.alt_irk = Some(vec![42; 16]);
    Package::encode(device, "AppleTV14,1", &pairing).unwrap()
}

#[test]
fn import_is_private_per_device_and_never_overwrites() {
    use serde_json::json;
    let first = directory();
    let second = directory();
    let saved = first.path().join("ipad.plist");
    let one = file("00008110-0000000000000001");
    let two = file("00008110-0000000000000002");
    let success = json!({"status":"ok"});
    let occupied = json!({"status":"error","code":"enrollment_invalid"});
    assert_eq!(import(first.path(), "tvos", &one), success);
    assert_eq!(
        saved.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let before = fs::read(&saved).unwrap();
    assert_eq!(import(first.path(), "tvos", &two), occupied);
    assert!(fs::read(&saved).unwrap() == before);
    let other = second.path().join("ipad.plist");
    symlink(&saved, &other).unwrap();
    assert_eq!(import(second.path(), "tvos", &two), occupied);
    assert!(fs::read(&saved).unwrap() == before);
    fs::remove_file(&other).unwrap();
    assert_eq!(import(second.path(), "tvos", &two), success);
    assert!(fs::read(&other).unwrap() != before);
}

#[test]
fn invalid_input_and_wrong_platform_never_start_an_enrollment() {
    let dir = directory();
    let file = file("00008110-0000000000000001");
    let invalid = serde_json::json!({"status":"error","code":"invalid_request"});
    for platform in ["ios", "tvOS", ""] {
        assert_eq!(import(dir.path(), platform, &file), invalid);
    }
    for data in [
        b"".as_slice(),
        b"raw pairing",
        &file[..file.len() - 1],
        &[1; 16385],
    ] {
        assert_eq!(import(dir.path(), "tvos", data), invalid);
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn web_tv_helper_checks_the_slot_and_speaks_first_on_real_pipes() {
    let dir = directory();
    let run = |platform: &str, enabled: &str, expected: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sidelight-enroll"))
            .env_clear()
            .env("SIDELIGHT_DEVICE_PLATFORM", platform)
            .env("SIDELIGHT_ALLOW_WEB_SETUP", enabled)
            .env("RUST_LOG", "trace")
            .current_dir(dir.path())
            .args(["web-tv", "."])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _open = child.stdin.take().unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
            serde_json::json!({"status":"error","code":expected})
        );
    };
    run("ios", "1", "invalid_request");
    run("tvos", "0", "invalid_request");
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    if sidelight_utils::no_real_devices() {
        run("tvos", "1", "no_devices");
    }
    let lock = fs::File::create(dir.path().join("execute.lock")).unwrap();
    lock.try_lock().unwrap();
    run("tvos", "1", "busy");
    drop(lock);
    let saved = dir.path().join("ipad.plist");
    fs::write(&saved, b"unchanged").unwrap();
    run("tvos", "1", "enrollment_invalid");
    assert_eq!(fs::read(saved).unwrap(), b"unchanged");
}
