//! Requests to the developer services: the account's ID and Xcode's token go with every one, and each outcome is
//! added to the result log.

use std::sync::Arc;

use omnisette::AnisetteConfiguration;
use plist::{Dictionary, Value};
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT,
};
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::qh::QHResponseMeta;
use super::v1::V1ErrorResponse;
use crate::auth::{Account, anisette_data::AnisetteData};
use crate::routes::Route;
use crate::{Error, asked_again, results};

pub struct DeveloperSession {
    anisette: Arc<Mutex<AnisetteData>>,
    client: reqwest::Client,
    /// The account's ID (`adsid` in the sign-in's data)
    adsid: String,
    /// The sign-in's app token for Xcode
    xcode_gs_token: String,
}

/// How a JSON request goes: a read (a POST marked as a GET, its query in the body) or a change.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Method {
    Get,
    Patch,
}

impl DeveloperSession {
    /// For a new sign-in: the account's ID, and the app token for Xcode, asked for now.
    pub async fn using_account(account: Account) -> Result<Self, Error> {
        let token = asked_again(async || {
            let token = account.get_app_token("com.apple.gs.xcode.auth").await;
            let outcome = token
                .as_ref()
                .map_or_else(results::outcome, |_| "ok".into());
            let anisette = account.anisette.lock().await;
            let dir = anisette.config.configuration_path();
            results::record(dir, "app token", Some(&anisette.route), &outcome);
            token
        });
        let xcode_gs_token = token.await?;
        let adsid = account
            .spd
            .as_ref()
            .and_then(|spd| spd.get("adsid")?.as_string())
            .ok_or(Error::Parse)?
            .to_string();
        Ok(DeveloperSession {
            anisette: account.anisette,
            client: account.client,
            adsid,
            xcode_gs_token,
        })
    }

    /// For a saved sign-in, through the route it was made through (`AccountStore::sign_in` gives both), and checked by
    /// listing the account's teams.
    pub async fn new(
        adsid: String,
        xcode_gs_token: String,
        config: AnisetteConfiguration,
        route: Route,
    ) -> Result<Self, Error> {
        let anisette = Arc::new(Mutex::new(AnisetteData::new(config, route).await?));
        let session = DeveloperSession {
            anisette,
            client: crate::client()?,
            adsid,
            xcode_gs_token,
        };
        session.qh_list_teams().await?;
        Ok(session)
    }

    /// The route it goes through, kept (`Routes::keep`) once a new sign-in's account is saved.
    pub async fn route(&self) -> Route {
        self.anisette.lock().await.route.clone()
    }

    pub fn adsid(&self) -> &String {
        &self.adsid
    }

    pub fn xcode_gs_token(&self) -> &String {
        &self.xcode_gs_token
    }

    /// A plist request, `body` with a request ID added. A reply whose result code isn't 0 is Apple's error.
    pub(super) async fn qh_send_request<T: DeserializeOwned>(
        &self,
        url: &str,
        mut body: Dictionary,
    ) -> Result<T, Error> {
        let result = async {
            let plist = HeaderValue::from_static("text/x-xml-plist");
            let mut headers =
                HeaderMap::from_iter([(CONTENT_TYPE, plist.clone()), (ACCEPT, plist)]);
            self.add_identity(&mut headers)?;
            self.add_anisette(&mut headers).await?;

            body.insert(
                "requestId".into(),
                Uuid::new_v4().to_string().to_uppercase().into(),
            );
            let mut bytes = Vec::new();
            plist::to_writer_xml(&mut bytes, &body)?;
            log::debug!("QH Request to {url}: {body:?}");
            let reply = self
                .client
                .post(url)
                .headers(headers)
                .body(bytes)
                .send()
                .await?;
            let reply: Dictionary = plist::from_bytes(&reply.bytes().await?)?;
            log::debug!("QH Response from {url}: {reply:?}");

            let reply = Value::Dictionary(reply);
            let meta: QHResponseMeta = plist::from_value(&reply)?;
            match meta.result_code.as_signed().unwrap_or(0) {
                0 => Ok(plist::from_value(&reply)?),
                _ => Err(meta.to_error(url.into())),
            }
        }
        .await;
        self.record(url, &result).await;
        result
    }

    /// A JSON request. A reply listing errors is Apple's error (the first of them).
    pub(super) async fn v1_send_request<T: DeserializeOwned>(
        &self,
        url: &str,
        body: serde_json::Value,
        method: Method,
    ) -> Result<T, Error> {
        let result = async {
            let mut headers = HeaderMap::from_iter([
                (
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/vnd.api+json"),
                ),
                (
                    ACCEPT,
                    HeaderValue::from_static("application/json, text/plain, */*"),
                ),
                (
                    HeaderName::from_static("x-requested-with"),
                    HeaderValue::from_static("XMLHttpRequest"),
                ),
            ]);
            self.add_identity(&mut headers)?;
            if method == Method::Get {
                headers.insert("X-HTTP-Method-Override", HeaderValue::from_static("GET"));
            }
            self.add_anisette(&mut headers).await?;

            let request = match method {
                Method::Get => self.client.post(url),
                Method::Patch => self.client.patch(url),
            };
            log::debug!("V1 Request to {url}: {body:?}");
            let reply = request
                .headers(headers)
                .json(&body)
                .send()
                .await?
                .text()
                .await?;
            log::debug!("V1 Response from {url}: {reply}");

            let reply: serde_json::Value = serde_json::from_str(&reply)?;
            let errors = serde_json::from_value::<V1ErrorResponse>(reply.clone())
                .map(|answer| answer.errors);
            match errors.as_deref() {
                Ok([first, ..]) => Err(first.to_error(url.into())),
                _ => Ok(serde_json::from_value(reply)?),
            }
        }
        .await;
        self.record(url, &result).await;
        result
    }

    fn add_identity(&self, headers: &mut HeaderMap) -> Result<(), Error> {
        let value = |v: &str| HeaderValue::from_str(v).map_err(|_| Error::Parse);
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-us"));
        headers.insert(USER_AGENT, HeaderValue::from_static("Xcode"));
        headers.insert("X-Apple-I-Identity-Id", value(&self.adsid)?);
        headers.insert("X-Apple-GS-Token", value(&self.xcode_gs_token)?);
        Ok(())
    }

    /// The anisette data's headers, its locale again as `X-Apple-Locale`.
    async fn add_anisette(&self, headers: &mut HeaderMap) -> Result<(), Error> {
        let anisette = AnisetteData::current(&self.anisette).await?;
        headers.extend(anisette.header_map()?);
        if let Ok(locale) = anisette.get_header("x-apple-locale") {
            headers.insert(
                "X-Apple-Locale",
                HeaderValue::from_str(&locale).map_err(|_| Error::Parse)?,
            );
        }
        Ok(())
    }

    /// Adds the outcome to the result log, by service.
    async fn record<T>(&self, url: &str, result: &Result<T, Error>) {
        let outcome = result
            .as_ref()
            .map_or_else(results::outcome, |_| "ok".into());
        let dir = self
            .anisette
            .lock()
            .await
            .config
            .configuration_path()
            .clone();
        results::record(&dir, &results::endpoint(url), None, &outcome);
    }
}
