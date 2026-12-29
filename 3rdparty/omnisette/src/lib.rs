//! A library to generate "anisette" data. Docs are coming soon.
//!
//! If you want an async API, enable the `async` feature.
//!
//! If you want remote anisette, make sure the `remote-anisette` feature is enabled. (it's currently on by default)

#![allow(clippy::result_large_err)] // the websocket library's error

use crate::anisette_headers_provider::AnisetteHeadersProvider;
use std::io;
use std::path::PathBuf;
use thiserror::Error;

pub mod anisette_headers_provider;

#[cfg(feature = "remote-anisette-v3")]
pub mod remote_anisette_v3;

#[allow(dead_code)]
pub struct AnisetteHeaders;

#[allow(dead_code)]
#[derive(Debug, Error)]
pub enum AnisetteError {
    #[error("Anisette not provisioned!")]
    AnisetteNotProvisioned,
    #[error("Plist serialization error {0}")]
    PlistError(#[from] plist::Error),
    #[error("Request Error {0}")]
    ReqwestError(#[from] reqwest::Error),
    #[cfg(feature = "remote-anisette-v3")]
    #[error("Provisioning socket error {0}")]
    WsError(#[from] tokio_tungstenite::tungstenite::error::Error),
    #[cfg(feature = "remote-anisette-v3")]
    #[error("JSON error {0}")]
    SerdeError(#[from] serde_json::Error),
    #[error("IO error {0}")]
    IOError(#[from] io::Error),
    /// Apple, not the anisette server, gave a set-up no readable answer: its HTTP status, or "not readable".
    #[error("Apple's sign-in service failed ({0}). Try again in a few minutes.")]
    AppleFailed(String),
    #[error("the anisette server didn't answer in time")]
    NoAnswer,
    /// The anisette server was reached, but failed.
    #[error("{0}")]
    ServerFailed(String),
    /// Apple's refusal of a set-up: its code (0 if it gave none) and words.
    #[error("Apple refused to set this computer up ({0}) {1}")]
    AppleRefused(i64, String),
}

pub const DEFAULT_ANISETTE_URL: &str = "https://ani.f1sh.me/";

pub const DEFAULT_ANISETTE_URL_V3: &str = "https://mac-ani.jkcoxson.com";

/// Presented instead of a refused Mac from a remote anisette server (iloader's identity).
/// Keep the OS written "Mac OS X": Apple's SRP login answers 503 to "macOS".
pub const CURRENT_MAC_CLIENT_INFO: &str =
    "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>";
pub const CURRENT_MAC_USER_AGENT: &str = "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0";

#[derive(Clone, Debug)]
pub struct AnisetteConfiguration {
    anisette_url: String,
    anisette_url_v3: String,
    configuration_path: PathBuf,
    macos_serial: String,
    client_identity: Option<(String, String)>,
    set_up_serial: bool,
}

impl Default for AnisetteConfiguration {
    fn default() -> Self {
        AnisetteConfiguration::new()
    }
}

impl AnisetteConfiguration {
    pub fn new() -> AnisetteConfiguration {
        AnisetteConfiguration {
            anisette_url: DEFAULT_ANISETTE_URL.to_string(),
            anisette_url_v3: DEFAULT_ANISETTE_URL_V3.to_string(),
            configuration_path: PathBuf::new(),
            macos_serial: "0".to_string(),
            client_identity: None,
            set_up_serial: true,
        }
    }

    pub fn anisette_url(&self) -> &String {
        &self.anisette_url
    }

    pub fn configuration_path(&self) -> &PathBuf {
        &self.configuration_path
    }

    pub fn set_anisette_url(mut self, anisette_url: String) -> AnisetteConfiguration {
        self.anisette_url = anisette_url;
        self
    }

    pub fn set_anisette_url_v3(mut self, anisette_url_v3: String) -> AnisetteConfiguration {
        self.anisette_url_v3 = anisette_url_v3;
        self
    }

    /// The Mac to present (`X-MMe-Client-Info`, user agent) instead of the one the v3 server reports.
    pub fn set_client_identity(mut self, identity: Option<(String, String)>) -> AnisetteConfiguration {
        self.client_identity = identity;
        self
    }

    pub fn set_macos_serial(mut self, macos_serial: String) -> AnisetteConfiguration {
        self.macos_serial = macos_serial;
        self
    }

    /// New identities are set up without the serial number, once Apple has refused some made with it.
    pub fn without_set_up_serial(mut self) -> AnisetteConfiguration {
        self.set_up_serial = false;
        self
    }

    pub fn sends_set_up_serial(&self) -> bool {
        self.set_up_serial
    }

    pub fn set_configuration_path(mut self, configuration_path: PathBuf) -> AnisetteConfiguration {
        self.configuration_path = configuration_path;
        self
    }
}

pub struct AnisetteHeadersProviderRes {
    pub provider: Box<dyn AnisetteHeadersProvider>,
}

impl AnisetteHeaders {
    pub fn get_anisette_headers_provider(
        configuration: AnisetteConfiguration,
    ) -> Result<AnisetteHeadersProviderRes, AnisetteError> {
        #[cfg(feature = "remote-anisette-v3")]
        return Ok(AnisetteHeadersProviderRes {
            provider: Box::new(remote_v3(configuration)),
        });
    }
}

#[cfg(feature = "remote-anisette-v3")]
fn remote_v3(
    configuration: AnisetteConfiguration,
) -> remote_anisette_v3::RemoteAnisetteProviderV3 {
    let mut provider = remote_anisette_v3::RemoteAnisetteProviderV3::new(
        configuration.anisette_url_v3,
        configuration.configuration_path,
        configuration.macos_serial,
        configuration.client_identity,
    );
    provider.set_up_serial = configuration.set_up_serial;
    provider
}

#[cfg(all(test, feature = "remote-anisette-v3"))]
#[test]
fn the_provider_is_told_whether_to_send_the_set_up_serial() {
    let sends = AnisetteConfiguration::new();
    assert!(remote_v3(sends.clone()).set_up_serial);
    assert!(!remote_v3(sends.without_set_up_serial()).set_up_serial);
}

#[cfg(test)]
mod tests {
    use log::LevelFilter;
    use simplelog::{ColorChoice, ConfigBuilder, TermLogger, TerminalMode};

    pub fn init_logger() {
        if TermLogger::init(
            LevelFilter::Trace,
            ConfigBuilder::new()
                .set_target_level(LevelFilter::Error)
                .add_filter_allow_str("omnisette")
                .build(),
            TerminalMode::Mixed,
            ColorChoice::Auto,
        )
        .is_ok()
        {}
    }

    #[cfg(not(feature = "async"))]
    #[test]
    fn fetch_anisette_auto() -> Result<()> {
        use crate::{AnisetteConfiguration, AnisetteHeaders};
        use log::info;
        use std::path::PathBuf;

        crate::tests::init_logger();

        let mut provider = AnisetteHeaders::get_anisette_headers_provider(
            AnisetteConfiguration::new()
                .set_configuration_path(PathBuf::new().join("anisette_test")),
        )?;
        info!(
            "Headers: {:?}",
            provider.provider.get_authentication_headers()?
        );
        Ok(())
    }
}
