//! The JSON services (`/services/v1`), used for what the plist services lack: an App ID's capabilities.

pub mod app_ids;
pub mod capabilities;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::session::Method;
use super::{DeveloperSession, SERVICES};
use crate::Error;

impl DeveloperSession {
    /// `path` (such as "bundleIds") with `body`; the reply read as `T`.
    async fn v1<T: DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
        method: Method,
    ) -> Result<T, Error> {
        self.v1_send_request(&format!("{SERVICES}/v1/{path}"), body, method)
            .await
    }
}

/// A reply that is an error: it lists them.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct V1ErrorResponse {
    pub errors: Vec<V1ErrorDetail>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct V1ErrorDetail {
    pub code: String,
    pub detail: Option<String>,
    pub id: String,
    pub result_code: i64,
    pub status: String,
    pub title: Option<String>,
}

impl V1ErrorDetail {
    /// Apple's error from a reply to `url`, in Apple's words where it gave them.
    pub fn to_error(&self, url: String) -> Error {
        Error::DeveloperApi {
            url,
            result_code: self.result_code,
            http_code: self.status.parse().ok(),
            message: self
                .detail
                .clone()
                .or_else(|| self.title.clone())
                .unwrap_or_else(|| "Unknown API error".into()),
        }
    }
}
