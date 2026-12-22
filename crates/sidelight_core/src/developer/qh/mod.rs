//! The plist services (protocol QH65B2): a dictionary each way, every reply carrying the fields of `QHResponseMeta`.

pub mod account;
pub mod app_groups;
pub mod app_ids;
pub mod certs;
pub mod devices;
pub mod profile;
pub mod teams;

use plist::{Dictionary, Integer, Value};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{DeveloperSession, SERVICES};
use crate::Error;

impl DeveloperSession {
    /// `action` (such as "ios/listDevices") with `fields`, in this order; the reply read as `T`.
    async fn qh<T: DeserializeOwned>(
        &self,
        action: &str,
        fields: &[(&str, Value)],
    ) -> Result<T, Error> {
        let body = fields
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect::<Dictionary>();
        self.qh_send_request(&format!("{SERVICES}/QH65B2/{action}.action"), body)
            .await
    }
}

/// The kind of device a registration or profile is for: Apple TVs must say so, as Xcode does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Platform {
    #[default]
    Ios,
    Tvos,
}

impl Platform {
    fn fields(self) -> Vec<(&'static str, Value)> {
        match self {
            Platform::Ios => Vec::new(),
            Platform::Tvos => vec![
                ("DTDK_Platform", "tvos".into()),
                ("subPlatform", "tvOS".into()),
            ],
        }
    }
}

/// The fields every reply has.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct QHResponseMeta {
    pub creation_timestamp: String,
    pub user_string: Option<String>,
    pub result_string: Option<String>,
    pub result_code: Integer,
    pub http_code: Option<Integer>,
    pub user_locale: String,
    pub protocol_version: String,
    pub request_id: Option<String>,
    pub result_url: Option<String>,
    pub response_id: String,
    pub page_number: Option<Integer>,
    pub page_size: Option<Integer>,
    pub total_records: Option<Integer>,
}

impl QHResponseMeta {
    /// Apple's error from a reply to `url`, in Apple's words where it gave them.
    pub fn to_error(self, url: String) -> Error {
        Error::DeveloperApi {
            url,
            result_code: self.result_code.as_signed().unwrap_or(0),
            http_code: self
                .http_code
                .and_then(|code| code.as_signed())
                .map(|code| code as u16),
            message: self
                .user_string
                .or(self.result_string)
                .unwrap_or_else(|| "Unknown API error".into()),
        }
    }
}
