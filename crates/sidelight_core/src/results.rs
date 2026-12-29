//! What Apple answered Sidelight's sign-ins and developer-service calls: one JSON line each in `results.log` beside
//! the data, for spotting Apple's changes (docs/apple-changes.md). Codes only, never an email, password, token or ID.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::routes::{Route, host};
use crate::{AnisetteError, Error};

const FILE: &str = "results.log";
const KEEP: usize = 2_000;

/// Adds a line: the step, the route where it matters, and the outcome.
pub fn record(dir: &Path, step: &str, route: Option<&Route>, outcome: &str) {
    if dir.as_os_str().is_empty() {
        return;
    }
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut line = serde_json::json!({ "t": t, "step": step, "outcome": outcome });
    // A health check marks its own calls, so it doesn't count them as Sidelight's
    if let Ok(by) = std::env::var("SIDELIGHT_RESULTS_BY") {
        line["by"] = by.into();
    }
    if let Some(route) = route {
        line["server"] = host(&route.server).into();
        line["mac"] = route.mac().into();
    }
    let path = dir.join(FILE);
    let file = OpenOptions::new().create(true).append(true).open(&path);
    let _ = file.and_then(|mut f| writeln!(f, "{line}"));
    trim(&path);
}

/// Past about 400 KB (some 3,000 lines), keeps the last 2,000.
fn trim(path: &Path) {
    if fs::metadata(path).map_or(true, |m| m.len() < 400_000) {
        return;
    }
    if let Ok(text) = fs::read_to_string(path) {
        let lines: Vec<&str> = text.lines().collect();
        let _ = fs::write(
            path,
            lines[lines.len().saturating_sub(KEEP)..].join("\n") + "\n",
        );
    }
}

/// An error in a few words: Apple's code where it gave one.
pub fn outcome(e: &Error) -> String {
    match e {
        Error::AuthSrpWithMessage(0, _) => "stopped in Sidelight".into(),
        Error::AuthSrpWithMessage(code, _) | Error::StillRefused(code, _) => {
            format!("apple {code}")
        }
        Error::DeveloperApi {
            result_code,
            http_code,
            ..
        } => {
            format!("apple {result_code} (http {})", http_code.unwrap_or(0))
        }
        Error::GeneralHttpError { status, .. } => format!("http {status}"),
        Error::SignInRefused(why) | Error::RefusedAfterCode(why) | Error::NotReset(why) => {
            format!("refused, {why}")
        }
        Error::SignInExpired => "sign-in expired".into(),
        Error::TwoFactor(_) => "code refused".into(),
        Error::Anisette(AnisetteError::AnisetteNotProvisioned) => "not set up".into(),
        // Apple's fault, in the words the same answers get elsewhere here
        Error::Anisette(AnisetteError::AppleFailed(why)) => why.to_ascii_lowercase(),
        Error::Anisette(AnisetteError::AppleRefused(code, _)) => format!("set-up, apple {code}"),
        Error::Anisette(_) => "anisette server failed".into(),
        Error::Reqwest(_) => "no connection".into(),
        Error::Parse | Error::Plist(_) | Error::SerdeJson(_) | Error::AesGcm(_) => {
            "not readable".into()
        }
        Error::Io(e) => format!("file error, {}", e.kind()),
        _ => "error".into(),
    }
}

/// A developer-service address as its endpoint's words (`ios/listDevices`, `profiles`), leaving out IDs and the query.
pub fn endpoint(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let path = path.split("/services/").nth(1).unwrap_or(path);
    let words = path.trim_end_matches(".action").split('/');
    let words = words.filter(|w| w.starts_with(|c: char| c.is_ascii_lowercase()) && *w != "v1");
    words.collect::<Vec<_>>().join("/")
}
