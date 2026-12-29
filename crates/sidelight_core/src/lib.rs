//! Sidelight's core: signing in to Apple (`auth`), Apple's developer services (`developer`), the file formats
//! signing needs, and the record of Apple's answers (`results`, `routes`).

pub mod auth;
pub mod developer;
mod device_name;
pub mod results;
pub mod routes;
mod utils;
pub use device_name::DeviceName;
pub use utils::revocation;

use std::time::Duration;

pub use apple_codesign::cryptography::count_digested_bytes;
pub use apple_codesign::{
    AppleCodesignError, MachFile, SettingsScope, SigningSettings, UnifiedSigner,
};
pub use omnisette::{AnisetteConfiguration, AnisetteError, CURRENT_MAC_CLIENT_INFO};
pub use utils::{
    AtTheLimit, CertKind, CertSummary, CertificateIdentity, MachO, MachOExt, MobileProvision, P12,
    Saved, read_or_set_aside, read_p12, read_saved, read_whole, replace_file, summary,
    write_private,
};
#[cfg(any(test, feature = "test-helpers"))]
pub use utils::{caught_halfway, test_p12, test_profile};

/// Everything that can go wrong in this crate. The words are what the app and sidelight-cli show.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    // Apple's sign-in
    /// Apple's sign-in refused a step, with its code and words (code 0: stopped by Sidelight itself).
    #[error("Apple error {0}: {1}")]
    AuthSrpWithMessage(i64, String),
    /// A step the sign-in can't take for the user, named in Apple's words.
    #[error("Authentication extra step required: {0}")]
    ExtraStep(String),
    /// A code step Apple refused, in its own words where it gave them.
    #[error("{0}")]
    TwoFactor(auth::Said),
    #[error("The sign-in has expired. Sign in again for a new code.")]
    SignInExpired,
    /// Apple turned this computer away at the first sign-in step, on every route tried.
    #[error(
        "Apple refused the sign-in at its first step ({0}), through every Anisette server and Mac identity tried. Try again later, or update Sidelight."
    )]
    SignInRefused(String),
    /// The same after an accepted code.
    #[error("Apple accepted the code, then refused the sign-in ({0}). Try again in a few minutes.")]
    RefusedAfterCode(String),
    /// Apple refused the password step again after Sidelight had reset the Anisette data: its code and words.
    #[error("{} Sidelight has already reset this computer's Anisette data; try again later.", auth::Said::of_code(*.0, .1))]
    StillRefused(i64, String),
    /// Apple refused the Anisette data, for this reason, and no other server is left to move to.
    #[error(
        "Apple didn't accept this computer's Anisette data ({0}). Sidelight didn't reset it, as saved sign-ins use it. Try \
         again later, or use Reset Anisette Data in Sidelight's Settings, which ends every saved sign-in."
    )]
    NotReset(String),
    #[error("Anisette error: {0}")]
    Anisette(#[from] omnisette::AnisetteError),

    // Apple's developer services
    #[error("Developer API error {result_code} (HTTP {http_code:?}): {message} [URL: {url}]")]
    DeveloperApi {
        url: String,
        result_code: i64,
        http_code: Option<u16>,
        message: String,
    },
    /// The reply itself is left out: too long to show.
    #[error("HTTP request error {status} attempting to connect to {url}")]
    GeneralHttpError { url: String, status: u16 },
    #[error("Request to developer session failed")]
    DeveloperSessionRequestFailed,
    #[error("Reqwest error: {0}")]
    Reqwest(#[from] reqwest::Error),

    // Certificates, profiles and signing
    #[error("Entitlements not found")]
    ProvisioningEntitlementsUnknown,
    #[error("Missing certificate PEM data")]
    CertificatePemMissing,
    #[error("Certificate error: {0}")]
    Certificate(String),
    #[error("PKCS#12 not opened")]
    P12Password,
    #[error("PKCS#12 has no code-signing identity")]
    P12NoSigningKey,
    #[error("PKCS#12 key not the certificate's")]
    P12KeyMismatch,
    #[error("Codesign error: {0}")]
    Codesign(#[from] apple_codesign::AppleCodesignError),
    #[error("CodeSignBuilder error: {0}")]
    CodeSignBuilder(#[from] apple_codesign::UniversalMachOError),
    #[error("Certificate PEM error: {0}")]
    Pem(#[from] pem::PemError),
    #[error("X509 certificate error: {0}")]
    X509(#[from] x509_certificate::X509CertificateError),
    #[error("RSA error: {0}")]
    Rsa(#[from] rsa::Error),
    #[error("PKCS1 RSA error: {0}")]
    PKCS1(#[from] rsa::pkcs1::Error),
    #[error("PKCS8 RSA error: {0}")]
    PKCS8(#[from] rsa::pkcs8::Error),
    #[error("RCGen error: {0}")]
    RcGen(#[from] rcgen::Error),
    #[error("AES-GCM error: {0}")]
    AesGcm(#[from] aes_gcm::Error),
    #[error("AES-GCM slice error: {0}")]
    Slice(#[from] std::array::TryFromSliceError),
    #[error("Invalid key length for AES-GCM: {0}")]
    SHA2(#[from] sha2::digest::InvalidLength),

    // Reading and writing
    /// Something that should have been there wasn't, or didn't read.
    #[error("Failed to parse")]
    Parse,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Plist error: {0}")]
    Plist(#[from] plist::Error),
    #[error("Serde JSON error: {0}")]
    SerdeJson(#[from] serde_json::Error),
}

/// Apple's answer for an Apple ID locked after too many sign-in attempts; only iforgot.apple.com unlocks it.
pub const ACCOUNT_LOCKED: i64 = -20209;

/// An address nobody has, or any at all when Apple turns the Mac or request away.
const ENTERED_WRONG: i64 = -20970;
/// That, or a password that isn't the address's (the other two).
const WRONG_DETAILS: [i64; 3] = [ENTERED_WRONG, -22406, -20101];

/// The developer services' answer to a saved sign-in Apple no longer accepts: only signing in again ends it.
pub const SIGN_IN_ENDED: i64 = 1100;

impl Error {
    /// Apple has locked the Apple ID: more attempts only keep it locked.
    pub fn account_locked(&self) -> bool {
        matches!(self, Error::AuthSrpWithMessage(ACCOUNT_LOCKED, _))
    }

    /// The email or password.
    pub fn entered_wrong(&self) -> bool {
        matches!(self, Error::AuthSrpWithMessage(ENTERED_WRONG, _))
    }

    /// The Mac or the request, not the Apple ID.
    pub fn turned_away(&self) -> bool {
        matches!(self, Error::SignInRefused(why) if *why == ENTERED_WRONG.to_string())
    }

    /// A fault that may soon be over (a 5xx, a web page, a dropped connection), not Apple's decision.
    fn passing(&self) -> bool {
        match self {
            Error::GeneralHttpError { status, .. } => *status >= 500,
            Error::SignInRefused(why) => why.starts_with("HTTP 5") || why == "a web page",
            Error::Plist(_) => true,
            Error::Reqwest(e) => !e.is_timeout(),
            _ => false,
        }
    }
}

/// Asks up to three times while the fault is a passing one: giving up would lose the code just typed.
pub async fn asked_again<T>(mut step: impl AsyncFnMut() -> Result<T, Error>) -> Result<T, Error> {
    for wait in [1, 3] {
        match step().await {
            Err(e) if e.passing() => tokio::time::sleep(Duration::from_secs(wait)).await,
            result => return result,
        }
    }
    step().await
}

/// Whether an error, as words, is Apple ending the saved sign-in (`SIGN_IN_ENDED`), or no anisette server knowing the
/// computer it was made on, which comes to the same.
pub fn sign_in_ended(error: &str) -> bool {
    if error.contains(&omnisette::AnisetteError::AnisetteNotProvisioned.to_string()) {
        return true;
    }
    let code = format!("Developer API error {SIGN_IN_ENDED}");
    error
        .match_indices(&code)
        .any(|(at, _)| !error[at + code.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether an error, as words, is no anisette server answering: the sign-in is still good.
pub fn server_down(error: &str) -> bool {
    let said = "Anisette error: ";
    error.contains(said) && !error.contains(&format!("{said}IO error")) && !sign_in_ended(error)
}

/// The web client for Apple's services: Apple's own root certificate added to those trusted, header names in the
/// capitals Apple's servers expect, each connection logged, and no request left waiting forever (Apple's answers
/// take seconds).
pub fn client() -> Result<reqwest::Client, Error> {
    let builder = reqwest::Client::builder()
        .http1_title_case_headers()
        .connection_verbose(true)
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(120));
    let builder = match mock_apple()? {
        Some((address, root)) => builder
            .tls_backend_rustls()
            .tls_certs_only([root])
            .no_proxy()
            .resolve("gsa.apple.com", address)
            .resolve("developerservices2.apple.com", address),
        None => {
            let apple_root = reqwest::Certificate::from_der(include_bytes!("apple_root.der"))?;
            builder.add_root_certificate(apple_root)
        }
    };
    Ok(builder.build()?)
}

/// Test builds only: `SIDELIGHT_TEST_APPLE=<address> <certificate file>` sends Apple's traffic to a mock server at that
/// address and trusts nothing but its certificate, so no other server can be reached (`tests/apple_requests.rs`).
fn mock_apple() -> Result<Option<(std::net::SocketAddr, reqwest::Certificate)>, Error> {
    let switches = option_env!("SIDELIGHT_TEST_SWITCHES");
    let Some(to) = switches.and_then(|_| std::env::var("SIDELIGHT_TEST_APPLE").ok()) else {
        return Ok(None);
    };
    let (address, file) = to.split_once(' ').ok_or(Error::Parse)?;
    let address = address.parse().map_err(|_| Error::Parse)?;
    let root = reqwest::Certificate::from_der(&std::fs::read(file)?)?;
    Ok(Some((address, root)))
}

#[cfg(test)]
mod tests {
    use super::{Error, sign_in_ended};

    #[test]
    fn an_ended_sign_in_is_recognised_in_every_way_it_is_written() {
        let error = |code: i64| Error::DeveloperApi {
            url: "https://developerservices2.apple.com/services/QH65B2/listTeams.action".into(),
            result_code: code,
            http_code: Some(200),
            message: "Your session has expired. Please log in.".into(),
        };
        assert!(sign_in_ended(&error(1100).to_string()));
        assert!(sign_in_ended(&format!(
            "Failed to create session: {}",
            error(1100)
        )));
        assert!(sign_in_ended(
            "Error: Developer API error 1100: Your session has expired. Please log in."
        ));
        for other in [
            error(11001).to_string(),
            error(7460).to_string(),
            "The sign-in has expired. Sign in again for a new code.".into(),
            "Apple error -20209: This Apple Account has been locked.".into(),
            String::new(),
        ] {
            assert!(!sign_in_ended(&other), "{other}");
        }
    }
}
