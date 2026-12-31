//! Takes personal details out of log lines: emails, the home folder, signing-certificate names and phone names.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};

use regex::Regex;

/// A Tailscale address: 100.64.0.0/10, or fd7a:115c:a1e0::/48. The IPv4 form with what's either side, so a longer
/// number (a version, another address) isn't taken for one.
static TAILNET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^\d.])(100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3})(\.\d)?|fd7a:115c:a1e0:[0-9a-f:]*[0-9a-f]")
        .unwrap()
});
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+").unwrap());
static CERTIFICATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)((?:Apple|iPhone|iOS|Mac) (?:Development|Developer|Distribution)): [^("\n]+?( \(|"|$)"#).unwrap()
});
static HOME: LazyLock<Option<String>> = LazyLock::new(|| {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok()
        .filter(|home| home.len() > 1)
});
/// A Windows home folder in another form, such as its short name (`JOBLOG~1`).
static WINDOWS_HOME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b[a-z]:(?:\\+|/)Users(?:\\+|/)[^\\/:*?"<>|\r\n]+"#).unwrap()
});
/// An iPhone's, iPad's or Apple TV's own number.
static UDID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:[0-9a-f]{8}-[0-9a-f]{16}|[0-9a-f]{40})\b").unwrap());
/// What follows a web address's "?": a private source's may hold a key.
static QUERY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(https?://[^\s?"']+\?)[^\s"']+"#).unwrap());
/// The log kept in a file too, for someone to send.
static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
/// At this size the file becomes `<name>.old`, in place of the last one.
const KEPT_MOST: u64 = 1_000_000;

/// Longest first, so a name inside a longer one doesn't leave part of the longer one showing.
static HIDDEN: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// The library's pairing code, whose debug lines hold whole pairings with their private keys. They're left out whatever
/// `RUST_LOG` asks for, as a filter here would give way to a closer one there. Its warnings and errors stay.
fn holds_a_pairing(level: log::Level, target: &str) -> bool {
    let within = target.strip_prefix("idevice::remote_pairing");
    level > log::Level::Info && within.is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Starts the log, every line masked; `default` is the level when `RUST_LOG` isn't set.
pub fn init_logging(default: &str) {
    hide_computer_name();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default))
        .format(|buf, record| {
            if holds_a_pairing(record.level(), record.target()) {
                return Ok(());
            }
            let time = buf.timestamp();
            let line = mask(&record.args().to_string());
            let line = format!("[{time} {:<5} {}] {line}", record.level(), record.target());
            if let Some(kept) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                kept.write(&line);
            }
            writeln!(buf, "{line}")
        })
        .init();
}

/// Keeps the log in the file at `path` as well, added to from one start to the next.
pub fn keep_in(path: &Path) {
    *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Kept::open(path);
}

struct Kept {
    path: PathBuf,
    file: File,
    size: u64,
}

impl Kept {
    /// The file at `path`, added to; one already full makes way first.
    fn open(path: &Path) -> Option<Self> {
        let size = || std::fs::metadata(path).map_or(0, |m| m.len());
        if size() > KEPT_MOST && std::fs::rename(path, path.with_extension("log.old")).is_err() {
            let _ = std::fs::remove_file(path);
        }
        let file = File::options().create(true).append(true).open(path);
        Some(Self {
            path: path.into(),
            size: size(),
            file: file.ok()?,
        })
    }

    fn write(&mut self, line: &str) {
        if writeln!(self.file, "{line}").is_ok() {
            self.size += line.len() as u64 + 1;
        }
        if self.size > KEPT_MOST
            && let Some(fresh) = Self::open(&self.path)
        {
            *self = fresh;
        }
    }
}

/// The computer's name often holds a person's name ("Jo's MacBook"); macOS keeps that form apart from the host name.
fn hide_computer_name() {
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    host_forms(host.split('.').next().unwrap_or_default())
        .iter()
        .for_each(|name| hide(name));
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
    {
        hide(&String::from_utf8_lossy(&out.stdout));
    }
}

/// The computer's name, in small letters as networks give it, and in Windows' other form: capitals, whole or cut to
/// 15 letters.
fn host_forms(host: &str) -> [String; 4] {
    let capitals = host.to_uppercase();
    let cut = capitals.chars().take(15).collect();
    [host.into(), host.to_lowercase(), cut, capitals]
}

/// Adds a phone's name to those shown as `<device>`.
pub fn hide(name: &str) {
    let name = name.trim();
    if name.chars().count() < 3 {
        return;
    }
    let mut hidden = HIDDEN.write().unwrap_or_else(|e| e.into_inner());
    if !hidden.iter().any(|h| h == name) {
        hidden.push(name.to_string());
        hidden.sort_by_key(|h| std::cmp::Reverse(h.len()));
    }
}

pub fn mask(line: &str) -> String {
    mask_with(line, HOME.as_deref())
}

fn mask_with(line: &str, home: Option<&str>) -> String {
    let mut out = line.to_string();
    if let Some(home) = home {
        // `{:?}` doubles Windows' backslashes.
        let printed = format!("{home:?}");
        out = out
            .replace(printed.trim_matches('"'), "~")
            .replace(home, "~");
    }
    out = WINDOWS_HOME.replace_all(&out, "~").into_owned();
    out = CERTIFICATE.replace_all(&out, "$1: <name>$2").into_owned();
    out = TAILNET
        .replace_all(&out, |found: &regex::Captures| {
            match (found.get(2), found.get(3)) {
                (Some(_), None) => format!("{}<tailnet address>", &found[1]),
                (Some(_), Some(_)) => found[0].to_string(),
                _ => "<tailnet address>".into(),
            }
        })
        .into_owned();
    out = QUERY.replace_all(&out, "$1<hidden>").into_owned();
    out = UDID.replace_all(&out, "<device number>").into_owned();
    out = EMAIL.replace_all(&out, "<email>").into_owned();
    // Last: a computer called "Mac" would spoil the patterns above.
    for name in HIDDEN.read().unwrap_or_else(|e| e.into_inner()).iter() {
        out = without_name(&out, name);
    }
    out
}

/// `line` with `name` as `<device>`, but not where it is part of a longer word ("Mac" in "Machine").
fn without_name(line: &str, name: &str) -> String {
    let joined = |a: Option<char>, b: Option<char>| {
        [a, b]
            .iter()
            .all(|c| c.is_some_and(|c| c.is_ascii_alphanumeric()))
    };
    let mut out = String::with_capacity(line.len());
    let mut from = 0;
    for (at, found) in line.match_indices(name) {
        let end = at + found.len();
        let inside = joined(line[..at].chars().next_back(), name.chars().next())
            || joined(name.chars().next_back(), line[end..].chars().next());
        if !inside {
            out.push_str(&line[from..at]);
            out.push_str("<device>");
            from = end;
        }
    }
    out + &line[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pairing_codes_debug_lines_are_left_out() {
        use log::Level::{Debug, Error, Info, Trace, Warn};
        let pairing = [
            "idevice::remote_pairing",
            "idevice::remote_pairing::rp_pairing_file",
        ];
        for target in pairing {
            assert!([Debug, Trace].iter().all(|l| holds_a_pairing(*l, target)));
            assert!(
                ![Error, Warn, Info]
                    .iter()
                    .any(|l| holds_a_pairing(*l, target))
            );
        }
        for target in [
            "idevice",
            "idevice::remote_pairing_other",
            "sidelight_utils::apple_tv",
        ] {
            assert!(!holds_a_pairing(Trace, target));
        }
    }

    /// Known here as `pairing_host`, it still logs under its own name.
    #[test]
    fn the_newer_librarys_keys_stay_out_too() {
        let its_own = std::any::type_name::<pairing_host::remote_pairing::PairableHostInfo>();
        assert!(holds_a_pairing(log::Level::Debug, its_own), "{its_own}");
        let answering = "idevice::remote_pairing::responder";
        assert!(holds_a_pairing(log::Level::Debug, answering));
    }

    /// Tailscale's addresses (100.64.0.0/10 and fd7a:115c:a1e0::/48) never reach the log; others are left alone.
    #[test]
    fn mask_hides_tailnet_addresses() {
        assert_eq!(
            mask(
                "100.101.102.103 isn't iPad (connect to 100.64.0.1:49152 failed), fd7a:115c:a1e0::9a01:b2c"
            ),
            "<tailnet address> isn't iPad (connect to <tailnet address>:49152 failed), <tailnet address>"
        );
        let kept = "192.168.1.20, 100.63.255.1, 100.128.0.1, 1100.64.0.10, version 100.64.0.1.5";
        assert_eq!(mask(kept), kept);
    }

    #[test]
    fn mask_hides_device_numbers() {
        let old = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            mask(&format!("Refresh Now: 00008150-001A2B3C4D5E6F70 and {old}")),
            "Refresh Now: <device number> and <device number>"
        );
        let checksum = "ab".repeat(32);
        assert_eq!(mask(&checksum), checksum);
    }

    /// A private source's address may carry a key.
    #[test]
    fn mask_hides_what_follows_a_web_address() {
        assert_eq!(
            mask("Couldn't read https://example.com/apps.json?token=abc&u=1#x: offline"),
            "Couldn't read https://example.com/apps.json?<hidden> offline"
        );
        let plain = "Couldn't read https://example.com/apps.json: offline";
        assert_eq!(mask(plain), plain);
    }

    /// The kept log turns over as it's written, not only at the next start.
    #[test]
    fn the_kept_log_stays_small() {
        let dir = std::env::temp_dir().join(format!("sidelight-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sidelight.log");
        let mut kept = Kept::open(&path).unwrap();
        let line = "x".repeat(99_999);
        for _ in 0..25 {
            kept.write(&line);
        }
        let size = |name: &str| std::fs::metadata(dir.join(name)).unwrap().len();
        assert!(size("sidelight.log") <= KEPT_MOST + 100_000);
        assert!(size("sidelight.log.old") <= KEPT_MOST + 100_000);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mask_hides_email() {
        assert_eq!(
            mask("Restoring session for name@example.com (team 1)"),
            "Restoring session for <email> (team 1)"
        );
    }

    #[test]
    fn mask_hides_home_folder() {
        let line = r"Signing bundle: C:\Users\Jo\AppData\Local\Temp\plume_stage_1\Payload";
        assert_eq!(
            mask_with(line, Some(r"C:\Users\Jo")),
            r"Signing bundle: ~\AppData\Local\Temp\plume_stage_1\Payload"
        );
        assert_eq!(
            mask_with("at /Users/jo/Library/x", Some("/Users/jo")),
            "at ~/Library/x"
        );
        for home in [r"C:\Users\Jo", r"D:\Homes\Jo"] {
            let path = Path::new(home).join("x");
            let line = mask_with(&format!("Refreshed {path:?}"), Some(home));
            assert!(!line.contains("Jo"), "{line}");
        }
        assert_eq!(
            mask_with(
                r#"at C:\Users\JOBLOG~1\AppData, "c:\\users\\joblog~1\\x""#,
                Some(r"C:\Users\Jo Bloggs")
            ),
            r#"at ~\AppData, "~\\x""#
        );
    }

    #[test]
    fn mask_hides_certificate_name() {
        assert_eq!(
            mask(
                "creating cryptographic signature with certificate iPhone Developer: Jo Bloggs (AB12CD34EF)"
            ),
            "creating cryptographic signature with certificate iPhone Developer: <name> (AB12CD34EF)"
        );
        assert_eq!(
            mask("Apple Development: Jo Bloggs (AB12CD34EF)"),
            "Apple Development: <name> (AB12CD34EF)"
        );
        assert_eq!(
            mask("        name: \"iOS Development: Jo Bloggs\","),
            "        name: \"iOS Development: <name>\","
        );
        assert_eq!(
            mask("Apple Distribution: Jo Bloggs\nnext"),
            "Apple Distribution: <name>\nnext"
        );
    }

    #[test]
    fn mask_hides_device_names() {
        hide("Jo\u{2019}s Test Phone");
        hide("Jo\u{2019}s Test Phone Mini");
        assert_eq!(
            mask("Registering device: Jo\u{2019}s Test Phone Mini (00008150-001A)"),
            "Registering device: <device> (00008150-001A)"
        );
        assert_eq!(
            mask("Installing to device: Jo\u{2019}s Test Phone"),
            "Installing to device: <device>"
        );
    }

    /// A computer called "Mac": the certificate's name still goes, and words with "Mac" in them stay whole.
    #[test]
    fn a_short_computer_name_spoils_nothing() {
        hide("Mac");
        assert_eq!(
            mask("Mac Development: Jo Bloggs (AB12CD34EF) made on Mac, not Mac's"),
            "<device> Development: <name> (AB12CD34EF) made on <device>, not <device>'s"
        );
        let plain = "Machine: iMac, MacBookPro17,1";
        assert_eq!(mask(plain), plain);
        assert_eq!(mask("Mac\u{306b}"), "<device>\u{306b}");
        assert_eq!(mask("mac@example.com, Mac@example.com"), "<email>, <email>");
    }

    #[test]
    fn mask_hides_the_computer_name_in_capitals_and_small_letters() {
        host_forms("Fern-Bloggs-Workbench")
            .iter()
            .for_each(|name| hide(name));
        for name in [
            "Fern-Bloggs-Workbench",
            "FERN-BLOGGS-WORKBENCH",
            "FERN-BLOGGS-WOR",
            "fern-bloggs-workbench",
        ] {
            assert_eq!(mask(&format!("at {name}.")), "at <device>.");
        }
    }

    #[test]
    fn mask_keeps_plain_lines() {
        hide("");
        for line in [
            "Installation progress: 57%",
            "Sending 6 of 6 files, 1155194 of 1155194 bytes",
            "sealing regular file note.txt",
        ] {
            assert_eq!(mask(line), line);
        }
    }
}
