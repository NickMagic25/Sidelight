//! The app token: the account's token for one of Apple's services (the developer services, as Xcode asks for it),
//! sealed with the key from the password step (`sk`).

use aes_gcm::aes::{Aes256, cipher::consts::U16};
use aes_gcm::{AeadInOut, AesGcm, Key, KeyInit, Nonce};
use hmac::{Hmac, Mac};
use plist::{Dictionary, Value};
use sha2::Sha256;

use super::check_error;
use crate::Error;
use crate::auth::Account;

type Cipher = AesGcm<Aes256, U16>;

/// A sealed token's first bytes, which the cipher also takes as extra data.
const SEALED: &[u8] = b"XYZ";

impl Account {
    /// The token for `app` (as "com.apple.gs.xcode.auth").
    pub async fn get_app_token(&self, app: &str) -> Result<String, Error> {
        let spd = self.spd.as_ref().ok_or(Error::Parse)?;
        let text = |key| spd.get(key).and_then(Value::as_string).ok_or(Error::Parse);
        let data = |key| spd.get(key).and_then(Value::as_data).ok_or(Error::Parse);
        let (dsid, idms_token) = (text("adsid")?, text("GsIdmsToken")?);
        let anisette = self.get_anisette().await?;
        let (sk, c) = (data("sk")?, data("c")?);

        let mac = <Hmac<Sha256> as KeyInit>::new_from_slice(sk).unwrap();
        let checksum = mac
            .chain_update("apptokens")
            .chain_update(dsid)
            .chain_update(app)
            .finalize()
            .into_bytes();
        let headers = Self::gsa_headers(&anisette)?;
        let request = Dictionary::from_iter([
            ("app".to_string(), Value::Array(vec![app.into()])),
            ("c".into(), Value::Data(c.to_vec())),
            ("cpd".into(), anisette.to_plist(true, false, false).into()),
            ("o".into(), "apptokens".into()),
            ("t".into(), idms_token.into()),
            ("u".into(), dsid.into()),
            ("checksum".into(), Value::Data(checksum.to_vec())),
        ]);
        let reply = self.send_gsa(headers, Self::gsa_body(request)?).await?;
        check_error(&reply)?;

        let sealed = reply
            .get("et")
            .and_then(Value::as_data)
            .ok_or(Error::Parse)?;
        if sealed.len() < SEALED.len() + 16 + 16 {
            return Err(Error::Parse);
        }
        let (header, rest) = sealed.split_at(SEALED.len());
        if header != SEALED {
            return Err(Error::Parse);
        }
        if sk.len() != 32 {
            return Err(Error::Parse);
        }
        let (iv, sealed) = rest.split_at(16);
        let mut token = sealed.to_vec();
        Cipher::new(&Key::<Cipher>::try_from(sk)?).decrypt_in_place(
            &Nonce::<U16>::try_from(iv)?,
            header,
            &mut token,
        )?;

        let tokens: Dictionary = plist::from_bytes(&token).map_err(|_| Error::Parse)?;
        let token = tokens
            .get("t")
            .and_then(Value::as_dictionary)
            .and_then(|t| t.get(app)?.as_dictionary());
        token
            .and_then(|t| t.get("token")?.as_string())
            .map(str::to_string)
            .ok_or(Error::Parse)
    }
}
