//! Asking Apple's OCSP server whether a signing certificate has been revoked.

use std::time::Duration;

use bcder::decode::{Constructed, Content, DecodeError, Source};
use bcder::encode::{PrimitiveContent, Values, sequence};
use bcder::{Integer, Mode, OctetString, Oid, Tag};
use sha1::{Digest, Sha1};
use x509_certificate::X509Certificate;

use crate::Error;

const SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
const INFO_ACCESS: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 1, 1];
const OCSP: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1];
const BASIC_ANSWER: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revocation {
    Good,
    Revoked,
    /// No answer, or one that doesn't say.
    Unknown,
}

/// The OCSP server the certificate names (its Authority Information Access).
pub fn ocsp_url(cert_der: &[u8]) -> Option<String> {
    let cert = X509Certificate::from_der(cert_der).ok()?;
    let extensions = cert.as_ref().tbs_certificate.extensions.as_ref()?;
    let access = extensions.iter().find(|e| e.id.as_ref() == INFO_ACCESS)?;
    let found = Constructed::decode(access.value.to_bytes(), Mode::Der, |cons| {
        cons.take_sequence(|cons| {
            let mut found = None;
            while let Some((method, url)) = cons.take_opt_sequence(|cons| {
                let method = Oid::take_from(cons)?;
                let url = cons.take_value(|tag, content| {
                    let bytes = match content {
                        Content::Primitive(p) => p.take_all()?,
                        Content::Constructed(c) => c.skip_all().map(|_| Default::default())?,
                    };
                    Ok((tag == Tag::CTX_6).then_some(bytes))
                })?;
                Ok((method, url))
            })? {
                if method.as_ref() == OCSP && found.is_none() {
                    found = url.and_then(|b| String::from_utf8(b.to_vec()).ok());
                }
            }
            Ok(found)
        })
    });
    found.ok().flatten()
}

/// The Apple certificate (built into the signing library) that issued `cert_der`.
pub fn apple_issuer(cert_der: &[u8]) -> Option<Vec<u8>> {
    let cert = X509Certificate::from_der(cert_der).ok()?;
    let known = apple_codesign::KnownCertificate::all().iter();
    let issuer = known
        .into_iter()
        .find(|k| k.subject_name() == cert.issuer_name())?;
    Some(issuer.constructed_data().to_vec())
}

/// The question OCSP asks about one certificate: SHA-1 hashes of its issuer's name and key, and its serial number.
pub fn ocsp_request(cert_der: &[u8], issuer_der: &[u8]) -> Result<Vec<u8>, Error> {
    let cert = X509Certificate::from_der(cert_der)?;
    let issuer = X509Certificate::from_der(issuer_der)?;
    let name = issuer.subject_name().encode_ref().to_captured(Mode::Der);
    let name_hash = Sha1::digest(name.as_slice());
    let key_hash = Sha1::digest(issuer.public_key_data());
    let cert_id = sequence((
        sequence((Oid(SHA1).encode(), ().encode())),
        OctetString::encode_slice(name_hash.as_slice()),
        OctetString::encode_slice(key_hash.as_slice()),
        cert.serial_number_asn1().encode(),
    ));
    let request = sequence(sequence(sequence(sequence(cert_id))));
    Ok(request.to_captured(Mode::Der).as_slice().to_vec())
}

/// What an OCSP answer says about the certificate with serial number `serial` (its INTEGER's bytes).
pub fn read_ocsp_answer(answer: &[u8], serial: &[u8]) -> Result<Revocation, Error> {
    let unreadable = |e: DecodeError<_>| Error::Certificate(format!("OCSP answer: {e}"));
    let basic = Constructed::decode(answer, Mode::Der, |cons| {
        cons.take_sequence(|cons| {
            let status = cons.take_primitive_if(Tag::ENUMERATED, |p| p.to_u8())?;
            let basic = cons.take_opt_constructed_if(Tag::CTX_0, |cons| {
                cons.take_sequence(|cons| {
                    let kind = Oid::take_from(cons)?;
                    let bytes = OctetString::take_from(cons)?;
                    Ok((kind.as_ref() == BASIC_ANSWER).then(|| bytes.to_bytes()))
                })
            })?;
            Ok(basic.flatten().filter(|_| status == 0))
        })
    })
    .map_err(unreadable)?;
    let Some(basic) = basic else {
        return Ok(Revocation::Unknown);
    };
    Constructed::decode(basic.as_ref(), Mode::Der, |cons| {
        cons.take_sequence(|cons| {
            let found = cons.take_sequence(|cons| {
                cons.take_opt_constructed_if(Tag::CTX_0, |c| c.skip_all())?;
                cons.skip_one()?; // who answered
                cons.skip_one()?; // when
                let found = cons.take_sequence(|cons| {
                    let mut found = Revocation::Unknown;
                    while let Some(one) = cons.take_opt_sequence(|cons| single(cons, serial))? {
                        found = one.unwrap_or(found);
                    }
                    Ok(found)
                })?;
                cons.skip_all()?;
                Ok(found)
            })?;
            cons.skip_all()?;
            Ok(found)
        })
    })
    .map_err(unreadable)
}

/// One SingleResponse: its status when it is about `serial`.
fn single<S: Source>(
    cons: &mut Constructed<S>,
    serial: &[u8],
) -> Result<Option<Revocation>, DecodeError<S::Error>> {
    let ours = cons.take_sequence(|cons| {
        for _ in 0..3 {
            cons.skip_one()?;
        }
        Ok(Integer::take_from(cons)?.as_slice() == serial)
    })?;
    let status = cons.take_value(|tag, content| {
        match content {
            Content::Primitive(p) => p.skip_all()?,
            Content::Constructed(c) => c.skip_all()?,
        }
        Ok(match tag {
            Tag::CTX_0 => Revocation::Good,
            Tag::CTX_1 => Revocation::Revoked,
            _ => Revocation::Unknown,
        })
    })?;
    cons.skip_all()?;
    Ok(ours.then_some(status))
}

/// Asks the certificate's OCSP server about it, waiting at most `wait`; anything but a clear answer is `Unknown`.
pub async fn check(cert_der: &[u8], wait: Duration) -> Revocation {
    let unknown = |why: &str| {
        log::info!("Revocation check: {why}");
        Revocation::Unknown
    };
    let (Some(url), Some(issuer)) = (ocsp_url(cert_der), apple_issuer(cert_der)) else {
        return unknown("no OCSP address, or an issuer not among Apple's");
    };
    let (Ok(request), Ok(cert)) = (
        ocsp_request(cert_der, &issuer),
        X509Certificate::from_der(cert_der),
    ) else {
        return unknown("the request couldn't be made");
    };
    check_at(&url, request, cert.serial_number_asn1().as_slice(), wait).await
}

async fn check_at(url: &str, request: Vec<u8>, serial: &[u8], wait: Duration) -> Revocation {
    let ask = async {
        let client = reqwest::Client::new().post(url);
        let client = client.header(reqwest::header::CONTENT_TYPE, "application/ocsp-request");
        client
            .body(request)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await
    };
    let found = match tokio::time::timeout(wait, ask).await {
        Ok(Ok(answer)) => match read_ocsp_answer(&answer, serial) {
            Ok(Revocation::Unknown) => Err("the answer gave no status for this certificate".into()),
            found => found.map_err(|e| e.to_string()),
        },
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("no answer within {wait:?}")),
    };
    found.unwrap_or_else(|why| {
        log::info!("Revocation check: {why}");
        Revocation::Unknown
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const CA: &[u8] = include_bytes!("../../tests/fixtures/ocsp/ca.der");
    const LEAF: &[u8] = include_bytes!("../../tests/fixtures/ocsp/leaf.der");
    const REQUEST: &[u8] = include_bytes!("../../tests/fixtures/ocsp/request.der");
    const GOOD: &[u8] = include_bytes!("../../tests/fixtures/ocsp/good.der");
    const REVOKED: &[u8] = include_bytes!("../../tests/fixtures/ocsp/revoked.der");
    const SERIAL: &[u8] = &[0x1a, 0x2b];

    #[test]
    fn request_matches_openssl() {
        assert_eq!(ocsp_request(LEAF, CA).unwrap(), REQUEST);
    }

    #[test]
    fn url_read_from_certificate() {
        assert_eq!(
            ocsp_url(LEAF).as_deref(),
            Some("http://ocsp.example.com/ocsp")
        );
        assert_eq!(ocsp_url(CA), None);
    }

    #[test]
    fn good_answer_reads_good() {
        assert_eq!(read_ocsp_answer(GOOD, SERIAL).unwrap(), Revocation::Good);
    }

    #[test]
    fn revoked_answer_reads_revoked() {
        assert_eq!(
            read_ocsp_answer(REVOKED, SERIAL).unwrap(),
            Revocation::Revoked
        );
    }

    #[test]
    fn other_serial_is_unknown() {
        assert_eq!(
            read_ocsp_answer(GOOD, &[1, 2, 3]).unwrap(),
            Revocation::Unknown
        );
    }

    #[test]
    fn refused_answer_is_unknown() {
        // OCSPResponse { responseStatus unauthorized (6) }
        assert_eq!(
            read_ocsp_answer(&[0x30, 0x03, 0x0a, 0x01, 0x06], SERIAL).unwrap(),
            Revocation::Unknown
        );
        assert!(read_ocsp_answer(b"nonsense", SERIAL).is_err());
    }

    #[test]
    fn apple_issuer_found() {
        let wwdr = apple_codesign::KnownCertificate::WwdrG3;
        let name = wwdr.subject_name().clone();
        let mut params = rcgen::CertificateParams::new(Vec::new());
        params.distinguished_name.push(
            rcgen::DnType::CommonName,
            "Apple Development: Test Person (FGHIJ67890)",
        );
        let leaf = rcgen::Certificate::from_params(params)
            .unwrap()
            .serialize_der()
            .unwrap();
        // rcgen signs it itself, so its issuer is replaced with the WWDR G3 name.
        let mut cert: x509_certificate::rfc5280::Certificate =
            x509_certificate::X509Certificate::from_der(&leaf)
                .unwrap()
                .into();
        cert.tbs_certificate.issuer = name;
        let leaf = x509_certificate::X509Certificate::from(cert)
            .encode_der()
            .unwrap();
        assert_eq!(
            apple_issuer(&leaf).as_deref(),
            Some(wwdr.constructed_data())
        );
        assert_eq!(apple_issuer(LEAF), None);
    }

    #[test]
    fn silent_server_gives_up_in_time() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let held = std::thread::spawn(move || {
            server.accept().map(|(stream, _)| {
                std::thread::sleep(Duration::from_secs(2));
                drop(stream);
            })
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = Instant::now();
        let answer = runtime.block_on(check_at(
            &url,
            REQUEST.to_vec(),
            SERIAL,
            Duration::from_millis(200),
        ));
        assert_eq!(answer, Revocation::Unknown);
        assert!(started.elapsed() < Duration::from_secs(1));
        held.join().unwrap().unwrap();
    }
}
