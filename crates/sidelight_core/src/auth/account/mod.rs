//! The account's requests to GrandSlam: the password step (`login.rs`), the two-factor codes (`two_factor_auth.rs`)
//! and the app token (`token.rs`).

mod login;
pub mod new_identity;
mod token;
mod two_factor_auth;

use plist::{Dictionary, Value};
use reqwest::Response;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};

use crate::Error;
use crate::auth::{Account, anisette_data::AnisetteData};

const GSA: &str = "https://gsa.apple.com/grandslam/GsService2";

/// A GrandSlam reply's `Response`: anything but success, or a body that isn't a plist holding one, is an error.
pub async fn parse_response(res: Result<Response, reqwest::Error>) -> Result<Dictionary, Error> {
    let res = res?;
    let status = res.status();
    if !status.is_success() {
        return Err(Error::GeneralHttpError {
            url: res.url().to_string(),
            status: status.as_u16(),
        });
    }
    let mut reply: Dictionary = plist::from_bytes(res.text().await?.as_bytes())?;
    match reply.remove("Response") {
        Some(Value::Dictionary(response)) => Ok(response),
        _ => Err(Error::Parse),
    }
}

/// Apple's error code in a reply (in its `Status`, or at the top): any but 0 is an error, with Apple's words.
pub fn check_error(res: &Dictionary) -> Result<(), Error> {
    let status = res
        .get("Status")
        .and_then(Value::as_dictionary)
        .unwrap_or(res);
    match status
        .get("ec")
        .and_then(Value::as_signed_integer)
        .unwrap_or(0)
    {
        0 => Ok(()),
        ec => {
            let em = status
                .get("em")
                .and_then(Value::as_string)
                .unwrap_or("Apple gave no reason");
            Err(Error::AuthSrpWithMessage(ec, em.into()))
        }
    }
}

impl Account {
    async fn get_anisette(&self) -> Result<AnisetteData, Error> {
        AnisetteData::current(&self.anisette).await
    }

    /// The headers of a GrandSlam request, as Apple's own sign-in sends them.
    fn gsa_headers(anisette: &AnisetteData) -> Result<HeaderMap, Error> {
        let value = |v: &str| HeaderValue::from_str(v).map_err(|_| Error::Parse);
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/x-xml-plist"));
        headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
        headers.insert(USER_AGENT, value(&anisette.user_agent)?);
        headers.insert(
            "X-MMe-Client-Info",
            value(&anisette.get_header("x-mme-client-info")?)?,
        );
        Ok(headers)
    }

    /// `request` in a GrandSlam body: a plist, after a header with the protocol's version.
    fn gsa_body(request: Dictionary) -> Result<Vec<u8>, Error> {
        let header = Dictionary::from_iter([("Version".to_string(), Value::from("1.0.1"))]);
        let body = Dictionary::from_iter(
            [("Header", header), ("Request", request)]
                .map(|(k, v)| (k.to_string(), Value::from(v))),
        );
        let mut bytes = Vec::new();
        plist::to_writer_xml(&mut bytes, &body)?;
        Ok(bytes)
    }

    async fn send_gsa(&self, headers: HeaderMap, body: Vec<u8>) -> Result<Dictionary, Error> {
        parse_response(
            self.client
                .post(GSA)
                .headers(headers)
                .body(body)
                .send()
                .await,
        )
        .await
    }
}
