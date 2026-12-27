//! The device library writes whole pairings to its debug log. The logger runs in a process of its own here, as
//! `RUST_LOG` and the logger are set once for a whole process.
//!
//! The library's own lines reach the logger only in a build where something turns on tracing's `log` feature, as
//! sidelight-server does: `cargo test -p sidelight_utils -p sidelight-server --test pairing_log`. Lines under the
//! library's names stand in for them in any other build.

use std::path::Path;
use std::process::Command;

use idevice::remote_pairing::RpPairingFile;
use sidelight_utils::log_mask::{init_logging, keep_in};

const LOG: &str = "SIDELIGHT_TEST_PAIRING_LOG";

/// A saved pairing read as the desktop reads it, then the library's kind of lines, and one of someone else's.
fn use_a_pairing(kept: &Path) {
    init_logging("error");
    keep_in(kept);
    let mut pairing = RpPairingFile::generate("synthetic");
    pairing.alt_irk = Some(vec![7; 16]);
    let read = RpPairingFile::from_bytes(&pairing.to_bytes()).unwrap();
    assert!(read.to_bytes() == pairing.to_bytes());
    let module = "idevice::remote_pairing::rp_pairing_file";
    log::debug!(target: module, "a made-up secret");
    log::trace!(target: "idevice::remote_pairing", "a made-up secret");
    log::warn!(target: module, "a useful warning");
    log::debug!(target: "idevice::remote_pairing_other", "an unrelated line");
}

#[test]
fn no_log_level_writes_a_pairing() {
    if let Some(kept) = std::env::var_os(LOG) {
        return use_a_pairing(Path::new(&kept));
    }
    let dir = std::env::temp_dir().join(format!("sidelight-pairing-log-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    for (n, filter) in [
        "trace",
        "debug,idevice=trace",
        "idevice::remote_pairing=debug,idevice=debug",
        "idevice::remote_pairing::rp_pairing_file=trace,idevice=debug",
    ]
    .iter()
    .enumerate()
    {
        let kept = dir.join(format!("{n}.log"));
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "no_log_level_writes_a_pairing", "--nocapture"])
            .env(LOG, &kept)
            .env("RUST_LOG", filter)
            .output()
            .unwrap();
        assert!(out.status.success(), "{filter}");
        let shown = String::from_utf8(out.stderr).unwrap();
        for log in [shown, std::fs::read_to_string(&kept).unwrap()] {
            // Not printed on failure: the log would hold the (made-up) key.
            assert!(!log.contains("Read dictionary"), "{filter}");
            assert!(
                !log.contains("private_key") && !log.contains("alt_irk\""),
                "{filter}"
            );
            assert!(!log.contains("a made-up secret"), "{filter}");
            assert!(log.contains("a useful warning"), "{filter}");
            assert!(log.contains("an unrelated line"), "{filter}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
