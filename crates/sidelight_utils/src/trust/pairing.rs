//! The pairing Sidelight makes where it raises the Trust box itself: its certificates made as Apple's own are, so
//! a phone that grows stricter about them has nothing to refuse, and the phone asked to accept them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use idevice::lockdown::LockdownClient;
use idevice::pairing_file::PairingFile;
use idevice::{Idevice, IdeviceError};
use plist::{Dictionary, Value};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use rsa::sha2::Sha256;
use rsa::{RsaPrivateKey, RsaPublicKey};
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::der::{EncodePem, asn1::GeneralizedTime};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use x509_cert::time::{Time, Validity};

use crate::Error;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the certificates last, as Apple's do.
const LASTS: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);
/// More than any answer to a pairing.
const LARGEST_ANSWER: usize = 1 << 20;

/// A root made for this pairing alone, and the computer's and the phone's certificates, both issued by it (PEM).
pub(super) struct Certificates {
    root: Vec<u8>,
    host: Vec<u8>,
    device: Vec<u8>,
    root_key: Vec<u8>,
    host_key: Vec<u8>,
}

impl Certificates {
    /// `device_key` is the phone's public key (PKCS#1 PEM); `now` is since 1970.
    fn new(device_key: &[u8], now: Duration) -> Result<Self, Box<dyn std::error::Error>> {
        let device_key = RsaPublicKey::from_pkcs1_pem(std::str::from_utf8(device_key)?)?;
        let mut random = rsa::rand_core::OsRng;
        let root_key = RsaPrivateKey::new(&mut random, 2048)?;
        let host_key = RsaPrivateKey::new(&mut random, 2048)?;
        let signer = SigningKey::<Sha256>::new(root_key.clone());
        let time = |at| GeneralizedTime::from_unix_duration(at).map(Time::GeneralTime);
        let issued = |number: u8, profile, key: &RsaPublicKey| {
            let validity = Validity {
                not_before: time(now.saturating_sub(DAY))?, // good for a phone whose clock is behind too
                not_after: time(now + LASTS)?,
            };
            let certificate = CertificateBuilder::new(
                profile,
                SerialNumber::new(&[number])?,
                validity,
                Name::default(),
                SubjectPublicKeyInfoOwned::from_key(key.clone())?,
                &signer,
            )?;
            let pem = certificate
                .build::<rsa::pkcs1v15::Signature>()?
                .to_pem(LineEnding::LF)?;
            Ok::<_, Box<dyn std::error::Error>>(pem.into_bytes())
        };
        let leaf = || Profile::Leaf {
            issuer: Name::default(),
            enable_key_agreement: false,
            enable_key_encipherment: true,
        };
        let pem = |key: &RsaPrivateKey| {
            key.to_pkcs8_pem(LineEnding::LF)
                .map(|p| p.as_bytes().to_vec())
        };
        Ok(Self {
            root: issued(1, Profile::Root, &root_key.to_public_key())?,
            host: issued(2, leaf(), &host_key.to_public_key())?,
            device: issued(3, leaf(), &device_key)?,
            root_key: pem(&root_key)?,
            host_key: pem(&host_key)?,
        })
    }
}

/// Raises the Trust box on the phone and waits for its answer: the pairing, once Trust is tapped. The certificates go
/// in `made` for the next try: a locked phone is asked every 2 seconds, and a key can take a third of a second.
pub(super) async fn pair(
    lockdown: &mut LockdownClient,
    made: &mut Option<Certificates>,
    host_id: String,
    system_buid: String,
) -> Result<PairingFile, Error> {
    let device_key = lockdown.get_value(Some("DevicePublicKey"), None).await?;
    let device_key = device_key
        .as_data()
        .ok_or_else(|| unexpected("no public key"))?
        .to_vec();
    let wifi = lockdown.get_value(Some("WiFiAddress"), None).await?;
    let wifi = wifi
        .as_string()
        .ok_or_else(|| unexpected("no Wi-Fi address"))?
        .to_string();

    let made = match made {
        Some(made) => made,
        None => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let now = now.map_err(|e| Error::Other(e.to_string()))?;
            let key = device_key.clone();
            let new = tokio::task::spawn_blocking(move || {
                Certificates::new(&key, now).map_err(|e| Error::Other(e.to_string()))
            });
            made.insert(new.await.map_err(|e| Error::Other(e.to_string()))??)
        }
    };

    let data = |bytes: &[u8]| Value::Data(bytes.to_vec());
    // What the phone keeps; the private keys stay here.
    let mut record = Dictionary::from_iter([
        ("DevicePublicKey".to_string(), data(&device_key)),
        ("DeviceCertificate".to_string(), data(&made.device)),
        ("HostCertificate".to_string(), data(&made.host)),
        ("RootCertificate".to_string(), data(&made.root)),
        ("HostID".to_string(), host_id.into()),
        ("SystemBUID".to_string(), system_buid.into()),
    ]);
    let options = Dictionary::from_iter([("ExtendedPairingErrors".to_string(), Value::from(true))]);
    let request = Value::Dictionary(Dictionary::from_iter([
        (
            "Label".to_string(),
            crate::device::INSTALLATION_LABEL.into(),
        ),
        ("Request".to_string(), "Pair".into()),
        ("PairRecord".to_string(), Value::Dictionary(record.clone())),
        ("ProtocolVersion".to_string(), "2".into()),
        ("PairingOptions".to_string(), Value::Dictionary(options)),
    ]));
    let answer = loop {
        let answer = ask(&mut lockdown.idevice, &request).await?;
        match answer.get("Error").and_then(Value::as_string) {
            None => break answer,
            Some("PairingDialogResponsePending") => {
                tokio::time::sleep(Duration::from_secs(1)).await
            }
            Some("UserDeniedPairing") => return Err(IdeviceError::UserDeniedPairing.into()),
            Some("PasswordProtected") => return Err(IdeviceError::PasswordProtected.into()),
            Some(other) => return Err(Error::Other(format!("The phone refused to pair: {other}"))),
        }
    };
    record.insert("RootPrivateKey".into(), data(&made.root_key));
    record.insert("HostPrivateKey".into(), data(&made.host_key));
    record.insert("WiFiMACAddress".into(), wifi.into());
    if let Some(bag) = answer.get("EscrowBag").and_then(Value::as_data) {
        record.insert("EscrowBag".into(), data(bag));
    }
    Ok(PairingFile::from_value(&Value::Dictionary(record))?)
}

/// Sends `request` and reads the answer, each a plist with its length (big-endian) in front.
async fn ask(phone: &mut Idevice, request: &Value) -> Result<Dictionary, Error> {
    let mut sent = Vec::new();
    request
        .to_writer_xml(&mut sent)
        .map_err(|e| Error::Other(e.to_string()))?;
    phone.send_raw(&(sent.len() as u32).to_be_bytes()).await?;
    phone.send_raw(&sent).await?;
    let size = phone.read_raw(4).await?;
    let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
    if size > LARGEST_ANSWER {
        return Err(unexpected("an answer too long"));
    }
    plist::from_bytes(&phone.read_raw(size).await?).map_err(|_| unexpected("not a plist"))
}

fn unexpected(what: &str) -> Error {
    IdeviceError::UnexpectedResponse(format!("{what} while pairing")).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs1::EncodeRsaPublicKey;
    use rsa::pkcs1v15::{Signature, VerifyingKey};
    use rsa::signature::Verifier;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use x509_cert::Certificate;
    use x509_cert::der::{DecodePem, Encode, referenced::OwnedToRef};
    use x509_cert::ext::pkix::{BasicConstraints, KeyUsage};

    /// A phone's public key, as it gives it.
    fn phone_key() -> Vec<u8> {
        let key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let pem = key.to_public_key().to_pkcs1_pem(LineEnding::LF).unwrap();
        pem.into_bytes()
    }

    fn read(pem: &[u8]) -> Certificate {
        Certificate::from_pem(pem).unwrap()
    }

    /// As Apple's are: ten years, an ordinary certificate each for the computer and the phone, both issued by the root.
    #[test]
    fn the_certificates_are_made_as_apple_s_are() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = Duration::from_secs(now.as_secs());
        let made = Certificates::new(&phone_key(), now).unwrap();
        let root = read(&made.root);
        let root_key = root.tbs_certificate.subject_public_key_info.clone();
        let root_key = RsaPublicKey::try_from(root_key.owned_to_ref()).unwrap();
        let mut numbers = Vec::new();
        for (pem, authority) in [
            (&made.root, true),
            (&made.host, false),
            (&made.device, false),
        ] {
            let certificate = read(pem);
            let tbs = &certificate.tbs_certificate;
            numbers.push(tbs.serial_number.clone());
            let signature = Signature::try_from(certificate.signature.raw_bytes()).unwrap();
            VerifyingKey::<Sha256>::new(root_key.clone())
                .verify(&tbs.to_der().unwrap(), &signature)
                .unwrap();
            assert_eq!(tbs.issuer, root.tbs_certificate.subject);
            let (_, basic) = tbs.get::<BasicConstraints>().unwrap().unwrap();
            assert_eq!(basic.ca, authority);
            let (_, usage) = tbs.get::<KeyUsage>().unwrap().unwrap();
            let signs_and_unlocks = usage.digital_signature() && usage.key_encipherment();
            assert_eq!(
                (usage.key_cert_sign(), signs_and_unlocks),
                (authority, !authority)
            );
            let from = tbs.validity.not_before.to_unix_duration();
            assert!(from < now && tbs.validity.not_after.to_unix_duration() - now == LASTS);
            assert!(matches!(tbs.validity.not_after, Time::UtcTime(_)));
        }
        numbers.dedup();
        assert_eq!(numbers.len(), 3);
    }

    /// A computer whose clock was reset still pairs.
    #[test]
    fn a_clock_at_1970_makes_certificates_too() {
        let made = Certificates::new(&phone_key(), Duration::from_secs(60)).unwrap();
        let from = read(&made.host).tbs_certificate.validity.not_before;
        assert_eq!(from.to_unix_duration(), Duration::ZERO);
    }

    async fn asked(phone: &mut DuplexStream) -> Dictionary {
        let mut sent = vec![0; phone.read_u32().await.unwrap() as usize];
        phone.read_exact(&mut sent).await.unwrap();
        plist::from_bytes(&sent).unwrap()
    }

    async fn answer(phone: &mut DuplexStream, key: &str, value: Value) {
        let mut sent = Vec::new();
        let answer = Dictionary::from_iter([(key.to_string(), value)]);
        Value::Dictionary(answer).to_writer_xml(&mut sent).unwrap();
        phone.write_u32(sent.len() as u32).await.unwrap();
        phone.write_all(&sent).await.unwrap();
    }

    /// A stand-in phone: locked at first; asked again with the same certificates, Trust is tapped after a while; and
    /// later, asked anew, Don't Trust is.
    #[tokio::test]
    async fn the_phone_is_asked_until_it_answers_and_never_given_a_private_key() {
        let (here, mut phone) = tokio::io::duplex(1 << 20);
        let mut lockdown = LockdownClient::new(Idevice::new(Box::new(here), "test"));
        let key = phone_key();
        let phone = tokio::spawn(async move {
            let mut requests = Vec::new();
            for last in ["PasswordProtected", "", "UserDeniedPairing"] {
                for value in [Value::Data(key.clone()), "02:00:00:00:00:01".into()] {
                    asked(&mut phone).await;
                    answer(&mut phone, "Value", value).await;
                }
                requests.push(asked(&mut phone).await);
                answer(&mut phone, "Error", "PairingDialogResponsePending".into()).await;
                requests.push(asked(&mut phone).await);
                match last {
                    "" => answer(&mut phone, "EscrowBag", Value::Data(vec![7])).await,
                    refused => answer(&mut phone, "Error", refused.into()).await,
                }
            }
            requests
        });
        let mut made = None;
        let mut ask = async || pair(&mut lockdown, &mut made, "HOST".into(), "BUID".into()).await;
        let locked = ask().await;
        assert!(matches!(
            locked,
            Err(Error::Idevice(IdeviceError::PasswordProtected))
        ));
        let kept = ask().await.unwrap();
        let refused = ask().await;
        assert!(matches!(
            refused,
            Err(Error::Idevice(IdeviceError::UserDeniedPairing))
        ));
        let requests = phone.await.unwrap();
        let given = requests[0]
            .get("PairRecord")
            .unwrap()
            .as_dictionary()
            .unwrap();
        assert!(requests[1..].iter().all(|r| *r == requests[0])); // the same pairing, asked again
        assert!(
            given.keys().all(|name| !name.contains("PrivateKey")),
            "{given:?}"
        );
        assert_eq!(
            (kept.host_id.as_str(), kept.escrow_bag),
            ("HOST", Some(vec![7]))
        );
        assert_eq!(kept.wifi_mac_address, "02:00:00:00:00:01");
        assert!(kept.host_certificate != kept.root_certificate);
    }
}
