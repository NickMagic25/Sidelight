use std::fs;
use std::path::{Path, PathBuf};

use apple_codesign::SigningSettings;
use apple_codesign::cryptography::{InMemoryPrivateKey, PrivateKey};
use rand::rngs::OsRng;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_RSA_SHA256};
use rsa::RsaPrivateKey;
use rsa::pkcs1::EncodeRsaPublicKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use sha1::{Digest, Sha1};
use x509_certificate::{CapturedX509Certificate, Sign, X509Certificate};

use super::saved_file::{Saved, read_or_set_aside_as};
use crate::developer::DeveloperSession;
use crate::developer::qh::certs::{Cert, Csr};
use crate::{Error, replace_file};

/// The machine name development certificates are requested under unless another is given (AltStore's, which
/// SideStore and AltStore look for).
const MACHINE_NAME: &str = "AltStore";

/// The certificate and private key apps are signed with: read from PEM files, or this computer's development
/// certificate for a team, made with Apple when it has none.
pub struct CertificateIdentity {
    pub cert: Option<CapturedX509Certificate>,
    pub key: Option<Box<dyn PrivateKey>>,
    machine_id: Option<String>,
    pub serial_number: Option<String>,
    /// The certificate and key as a PKCS#12 file, for apps such as SideStore that sign apps themselves.
    pub p12_data: Option<Vec<u8>>,
    /// Whether Apple made the certificate just now.
    pub new: bool,
}

/// What is asked before a certificate is revoked at Apple's limit (error 7460).
pub trait AtTheLimit {
    /// A new one is made: the team's apps must be signed again. No default, so nobody forgets them.
    fn made_new(&mut self, team_id: &str);

    /// Before one of Sidelight's own (the oldest first) goes: yes, unless asked otherwise.
    fn revoke_own(&mut self, _cert: &Cert) -> bool {
        true
    }

    /// Only other tools' certificates left (the oldest made first): the one to revoke, or none, which stops there.
    /// None unless asked otherwise: another tool's is never revoked without someone choosing it.
    fn revoke_other(&mut self, _certs: &[Cert]) -> Option<usize> {
        None
    }
}

impl Cert {
    /// When the certificate was made (the start of its validity), if Apple sent its content.
    pub fn made_on(&self) -> Option<std::time::SystemTime> {
        let content = self.cert_content.as_ref()?;
        let cert = X509Certificate::from_der(content).ok()?;
        Some(cert.validity_not_before().into())
    }
}

/// The developer services the identity uses, so tests can use a mock in Apple's place.
trait CertificateService {
    async fn list(&self, team_id: &String) -> Result<Vec<Cert>, Error>;
    async fn submit(&self, team_id: &String, csr: String, machine: &String) -> Result<Csr, Error>;
    async fn revoke(&self, team_id: &String, serial_number: &String) -> Result<(), Error>;
}

impl CertificateService for DeveloperSession {
    async fn list(&self, team_id: &String) -> Result<Vec<Cert>, Error> {
        Ok(self.qh_list_certs(team_id).await?.certificates)
    }

    async fn submit(&self, team_id: &String, csr: String, machine: &String) -> Result<Csr, Error> {
        Ok(self
            .qh_submit_cert_csr(team_id, csr, machine)
            .await?
            .cert_request)
    }

    async fn revoke(&self, team_id: &String, serial_number: &String) -> Result<(), Error> {
        self.qh_revoke_cert(team_id, serial_number).await.map(drop)
    }
}

impl CertificateIdentity {
    fn empty() -> Self {
        Self {
            cert: None,
            key: None,
            machine_id: None,
            serial_number: None,
            p12_data: None,
            new: false,
        }
    }

    /// Reads certificates and keys from PEM files; a later file's certificate or key replaces an earlier one's.
    pub async fn new_with_paths(paths: Option<Vec<PathBuf>>) -> Result<Self, Error> {
        let mut identity = Self::empty();
        for path in paths.unwrap_or_default() {
            for pem in pem::parse_many(fs::read(path)?)? {
                match pem.tag() {
                    "CERTIFICATE" => {
                        identity.cert = Some(CapturedX509Certificate::from_der(pem.contents())?)
                    }
                    "PRIVATE KEY" => {
                        identity.key = Some(Box::new(InMemoryPrivateKey::from_pkcs8_der(
                            pem.contents(),
                        )?))
                    }
                    "RSA PRIVATE KEY" => {
                        identity.key = Some(Box::new(InMemoryPrivateKey::from_pkcs1_der(
                            pem.contents(),
                        )?))
                    }
                    tag => log::debug!("(unhandled PEM tag {}; ignoring)", tag),
                }
            }
        }
        Ok(identity)
    }

    /// A certificate and its PKCS#8 key already in memory.
    pub fn from_der(cert_der: &[u8], key_pkcs8: &[u8]) -> Result<Self, Error> {
        let mut identity = Self::empty();
        identity.cert = Some(CapturedX509Certificate::from_der(cert_der)?);
        identity.key = Some(Box::new(InMemoryPrivateKey::from_pkcs8_der(key_pkcs8)?));
        Ok(identity)
    }

    /// This computer's development certificate for `team_id`. Only its key is kept, in
    /// `<config_path>/keys/<team_id>/key.pem`; the certificate is found again among the team's by that key. Without
    /// one, Apple makes a new certificate, first revoking an old one when the team has too many and `at_limit` agrees
    /// (`request_certificate`). `is_export` leaves the PKCS#12 file without a password.
    pub async fn new_with_session(
        session: &DeveloperSession,
        config_path: PathBuf,
        machine_name: Option<String>,
        team_id: &String,
        is_export: bool,
        at_limit: &mut dyn AtTheLimit,
    ) -> Result<Self, Error> {
        let machine_name = machine_name.unwrap_or_else(|| MACHINE_NAME.to_string());
        Self::from_service(
            session,
            &config_path,
            &machine_name,
            team_id,
            is_export,
            at_limit,
            || Ok(RsaPrivateKey::new(&mut OsRng, 2048)?),
        )
        .await
    }

    async fn from_service(
        service: &impl CertificateService,
        config_path: &Path,
        machine_name: &String,
        team_id: &String,
        is_export: bool,
        at_limit: &mut dyn AtTheLimit,
        new_key: impl FnOnce() -> Result<RsaPrivateKey, Error>,
    ) -> Result<Self, Error> {
        let keys = config_path.join("keys").join(team_id);
        fs::create_dir_all(&keys)?;
        let key_path = keys.join("key.pem");

        let mut identity = Self::empty();
        let certs = service.list(team_id).await?;
        if key_path.exists() {
            make_private(&key_path)?;
        }
        let read = |pem: &[u8]| RsaPrivateKey::from_pkcs8_pem(&String::from_utf8_lossy(pem)).ok();
        let saved = match read_or_set_aside_as(&key_path, read)? {
            Saved::Good(key) => Some(key),
            Saved::Missing => None,
            Saved::Damaged(kept) => {
                kept?;
                log::warn!("The saved signing key is damaged: kept aside, a new one made");
                None
            }
        };
        let found = match &saved {
            Some(key) => identity.find_certificate(&certs, key, machine_name)?,
            None => None,
        };
        let (cert, key) = match (found, saved) {
            (Some(cert), Some(key)) => (cert, key),
            _ => {
                let key = new_key()?;
                let made = identity
                    .request_certificate(service, team_id, machine_name, &certs, &key, at_limit)
                    .await?;
                // Before anything else can fail: Apple has made it, and without its key it's no use to anyone.
                replace_file(&key_path, key.to_pkcs8_pem(Default::default())?.as_bytes())?;
                // Expected to be in the team's list straight away.
                let certs = service.list(team_id).await?;
                let cert = certs.into_iter().find(|c| c.certificate_id == made);
                (cert.ok_or(Error::CertificatePemMissing)?, key)
            }
        };

        let cert_der = cert.cert_content.ok_or(Error::CertificatePemMissing)?;
        let key_der = key.to_pkcs8_der()?;
        let password = match is_export {
            true => "",
            false => identity.machine_id.as_deref().unwrap_or(""),
        };
        identity.p12_data = pkcs12(cert_der.as_ref(), key_der.as_bytes(), password);
        identity.cert = Some(CapturedX509Certificate::from_der(cert_der.as_ref())?);
        identity.key = Some(Box::new(InMemoryPrivateKey::from_pkcs8_der(
            key_der.as_bytes(),
        )?));
        Ok(identity)
    }

    /// The team's certificate made under `machine_name` for this key, if there is one.
    fn find_certificate(
        &mut self,
        certs: &[Cert],
        key: &RsaPrivateKey,
        machine_name: &str,
    ) -> Result<Option<Cert>, Error> {
        let public_key = key.to_public_key().to_pkcs1_der()?;
        for cert in certs {
            let Some(content) = cert
                .cert_content
                .as_ref()
                .filter(|_| cert.machine_name.as_deref() == Some(machine_name))
            else {
                continue;
            };
            if X509Certificate::from_der(content)?
                .public_key_data()
                .as_ref()
                == public_key.as_bytes()
            {
                if let Some(id) = &cert.machine_id {
                    self.machine_id = Some(id.clone());
                }
                self.serial_number = Some(cert.serial_number.clone());
                return Ok(Some(cert.clone()));
            }
        }
        Ok(None)
    }

    /// Asks Apple for a certificate for `key`. Error 7460 means the team has as many as it may: one of Sidelight's own
    /// (under `machine_name`), the oldest first, is revoked to make room once `at_limit` agrees, and the request made
    /// again; with none of those left, the one of other tools' `at_limit` picks (none stops there). Each is tried once.
    /// Gives the new certificate's ID.
    async fn request_certificate(
        &mut self,
        service: &impl CertificateService,
        team_id: &String,
        machine_name: &String,
        certs: &[Cert],
        key: &RsaPrivateKey,
        at_limit: &mut dyn AtTheLimit,
    ) -> Result<String, Error> {
        let csr = signing_request(key)?;
        let (mut own, mut others): (Vec<&Cert>, Vec<&Cert>) = certs
            .iter()
            .partition(|c| c.machine_name.as_deref() == Some(machine_name.as_str()));
        own.sort_by_key(|c| std::time::SystemTime::from(c.expiration_date));
        others.sort_by_key(|c| c.made_on().unwrap_or(c.expiration_date.into()));
        let has_own = !own.is_empty();
        let mut own = own.into_iter();
        let mut revoked = 0;
        let request = loop {
            let error = match service.submit(team_id, csr.clone(), machine_name).await {
                Ok(request) => break request,
                Err(error) => error,
            };
            if !matches!(
                error,
                Error::DeveloperApi {
                    result_code: 7460,
                    ..
                }
            ) {
                return Err(error);
            }
            let mut room = false;
            for cert in own.by_ref() {
                if !at_limit.revoke_own(cert) {
                    return Err(Error::Certificate("Certificate reset cancelled".into()));
                }
                if service.revoke(team_id, &cert.serial_number).await.is_ok() {
                    log::warn!(
                        "Revoked certificate with serial number {}",
                        cert.serial_number
                    );
                    (room, revoked) = (true, revoked + 1);
                    break;
                }
            }
            if !room && !others.is_empty() {
                let offered: Vec<Cert> = others.iter().map(|&c| c.clone()).collect();
                let Some(chosen) = at_limit
                    .revoke_other(&offered)
                    .filter(|&i| i < others.len())
                else {
                    return Err(Error::Certificate(format!(
                        "Too many certificates, and the rest were made by other tools ({}), none of them chosen to \
                         revoke",
                        names(&others)
                    )));
                };
                let cert = others.remove(chosen);
                if let Err(error) = service.revoke(team_id, &cert.serial_number).await {
                    return Err(Error::Certificate(format!(
                        "Apple didn't revoke the certificate made by {}: {error}",
                        names(&[cert])
                    )));
                }
                log::warn!(
                    "Revoked another tool's certificate, serial number {}, as chosen",
                    cert.serial_number
                );
                (room, revoked) = (true, revoked + 1);
            }
            if !room {
                return Err(Error::Certificate(match (revoked, has_own) {
                    (0, true) => "Too many certificates and failed to revoke any".into(),
                    (0, false) => "Too many certificates, yet Apple listed none".into(),
                    _ => format!("Too many certificates, even after revoking {revoked}"),
                }));
            }
        };

        at_limit.made_new(team_id);
        if let Some(id) = &request.machine_id {
            self.machine_id = Some(id.clone());
        }
        self.serial_number = Some(request.serial_num.clone());
        self.new = true;
        Ok(request.certificate_id)
    }

    /// Hands the certificate and key to the signer, with Apple's chain and the team ID the certificate names.
    pub fn load_into_signing_settings<'settings, 'slf: 'settings>(
        &'slf self,
        settings: &'settings mut SigningSettings<'slf>,
    ) -> Result<(), Error> {
        let cert = self.cert.clone().ok_or(Error::CertificatePemMissing)?;
        let key = self.key.as_ref().ok_or(Error::CertificatePemMissing)?;
        settings.set_signing_key(key.as_key_info_signer(), cert);
        settings.chain_apple_certificates();
        settings.set_team_id_from_signing_certificate();
        Ok(())
    }

    /// A PKCS#12 file of a PEM certificate (`pems[0]`) and PEM key (`pems[1]`), locked with this identity's machine
    /// ID unless `is_export`; none if either can't be read.
    pub fn create_pkcs12(&self, pems: &[Vec<u8>; 2], is_export: bool) -> Option<Vec<u8>> {
        let cert = pem::parse(&pems[0]).ok()?;
        let key = pem::parse(&pems[1]).ok()?;
        let password = match is_export {
            true => "",
            false => self.machine_id.as_deref().unwrap_or(""),
        };
        pkcs12(cert.contents(), key.contents(), password)
    }
}

/// Who made each certificate, each name once ("no name" for one Apple keeps none for).
fn names(certs: &[&Cert]) -> String {
    let names: std::collections::BTreeSet<_> = certs
        .iter()
        .map(|c| c.machine_name.as_deref().unwrap_or("no name"))
        .collect();
    names.into_iter().collect::<Vec<_>>().join(", ")
}

/// A certificate signing request for `key`. Apple sets the certificate's own names, so these are placeholders.
fn signing_request(key: &RsaPrivateKey) -> Result<String, Error> {
    let mut params = CertificateParams::new(Vec::new());
    params.alg = &PKCS_RSA_SHA256;
    params.key_pair = Some(KeyPair::from_der(key.to_pkcs8_der()?.as_bytes())?);
    for (kind, value) in [
        (DnType::CountryName, "US"),
        (DnType::StateOrProvinceName, "STATE"),
        (DnType::LocalityName, "LOCAL"),
        (DnType::OrganizationName, "ORGNIZATION"),
        (DnType::CommonName, "CN"),
    ] {
        params.distinguished_name.push(kind, value);
    }
    Ok(rcgen::Certificate::from_params(params)?.serialize_request_pem()?)
}

/// A signing certificate and its key, as read from someone's own .p12 file.
pub struct P12 {
    pub cert_der: Vec<u8>,
    pub key_pkcs8: Vec<u8>,
}

/// How Apple's certificates for signing apps start their common name.
const SIGNING_NAMES: [&str; 4] = [
    "Apple Development: ",
    "Apple Distribution: ",
    "iPhone Developer: ",
    "iPhone Distribution: ",
];

/// The signing certificate in a .p12 file whose key is in the file too; other certificates and keys are passed over.
pub fn read_p12(data: &[u8], password: &str) -> Result<P12, Error> {
    let store =
        p12_keystore::KeyStore::from_pkcs12(data, password).map_err(|_| Error::P12Password)?;
    let mut mismatch = false;
    for (_, entry) in store.entries() {
        let p12_keystore::KeyStoreEntry::PrivateKeyChain(chain) = entry else {
            continue;
        };
        let Some(leaf) = chain.chain().first() else {
            continue;
        };
        let Ok(cert) = X509Certificate::from_der(leaf.as_der()) else {
            continue;
        };
        let name = cert.subject_common_name().unwrap_or_default();
        if !SIGNING_NAMES.iter().any(|start| name.starts_with(start)) {
            continue;
        }
        let key = InMemoryPrivateKey::from_pkcs8_der(chain.key());
        if key.is_ok_and(|key| key.public_key_data() == cert.public_key_data()) {
            return Ok(P12 {
                cert_der: leaf.as_der().to_vec(),
                key_pkcs8: chain.key().to_vec(),
            });
        }
        mismatch = true;
    }
    Err(if mismatch {
        Error::P12KeyMismatch
    } else {
        Error::P12NoSigningKey
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertKind {
    Development,
    Distribution,
}

/// What a signing certificate says about itself.
#[derive(Clone, Debug)]
pub struct CertSummary {
    /// The SHA-1 of the certificate, in lower-case hex.
    pub fingerprint: String,
    /// Its holder: "Example Studio" for "Apple Distribution: Example Studio (ABCDE12345)".
    pub name: String,
    pub kind: CertKind,
    pub team: Option<String>,
    pub not_after: std::time::SystemTime,
    pub serial: Vec<u8>,
}

pub fn summary(cert_der: &[u8]) -> Result<CertSummary, Error> {
    let cert = X509Certificate::from_der(cert_der)?;
    let full = cert.subject_common_name().unwrap_or_default();
    let start = SIGNING_NAMES.iter().find(|start| full.starts_with(*start));
    let name = start.map_or(full.as_str(), |start| &full[start.len()..]);
    let name = match name.rsplit_once(" (") {
        Some((holder, rest)) if rest.ends_with(')') => holder,
        _ => name,
    };
    let team = cert.subject_name().iter_organizational_unit().next();
    Ok(CertSummary {
        fingerprint: hex::encode(Sha1::digest(cert_der)),
        name: name.to_owned(),
        kind: match start.is_some_and(|s| s.contains("Distribution")) {
            true => CertKind::Distribution,
            false => CertKind::Development,
        },
        team: team.and_then(|ou| ou.to_string().ok()),
        not_after: cert.validity_not_after().into(),
        serial: cert.serial_number_asn1().as_slice().to_vec(),
    })
}

/// Writes a file only its owner can read, tightening one already there (on Windows, as any file in the user's
/// own folders), and on the disk before this returns, whatever the power does.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if path.exists() {
        make_private(path)?;
    }
    let mut file = options.open(path)?;
    std::io::Write::write_all(&mut file, data)?;
    file.sync_all()
}

/// Makes an existing file readable by its owner only.
fn make_private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The key and certificate in one PKCS#12 file under the name "plume", the key identified by its SHA-1's first 8
/// bytes.
fn pkcs12(cert_der: &[u8], key_der: &[u8], password: &str) -> Option<Vec<u8>> {
    let cert = p12_keystore::Certificate::from_der(cert_der).ok()?;
    let key_id = Sha1::digest(key_der)[..8].to_vec();
    let chain = p12_keystore::PrivateKeyChain::new(key_der.to_vec(), key_id, vec![cert]);
    let mut store = p12_keystore::KeyStore::new();
    store.add_entry("plume", p12_keystore::KeyStoreEntry::PrivateKeyChain(chain));
    store.writer(password).write().ok()
}

/// The made-up test identity (team ABCDE12345, signing tests' `identity.pem`) as a .p12 locked with `password`, and
/// its certificate.
#[cfg(any(test, feature = "test-helpers"))]
pub fn test_p12(password: &str) -> (Vec<u8>, Vec<u8>) {
    let file = include_str!("../../../../apps/sidelight-cli/tests/fixtures/signing/identity.pem");
    let parts = pem::parse_many(file).unwrap();
    let find = |tag| {
        parts
            .iter()
            .find(|p| p.tag() == tag)
            .unwrap()
            .contents()
            .to_vec()
    };
    let (cert, key) = (find("CERTIFICATE"), find("PRIVATE KEY"));
    (pkcs12(&cert, &key, password).unwrap(), cert)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;
    use crate::developer::qh::certs::{CertsResponse, CsrResponse};

    const IDENTITY: &str =
        include_str!("../../../../apps/sidelight-cli/tests/fixtures/signing/identity.pem");

    /// Apple, scripted: each list and submit takes the next reply; only `revokable` serial numbers can be revoked.
    #[derive(Default)]
    struct Apple {
        lists: RefCell<VecDeque<Vec<Cert>>>,
        submits: RefCell<VecDeque<Result<Csr, Error>>>,
        revokable: Vec<&'static str>,
        calls: RefCell<Vec<String>>,
    }

    impl CertificateService for Apple {
        async fn list(&self, _: &String) -> Result<Vec<Cert>, Error> {
            self.calls.borrow_mut().push("list".into());
            Ok(self.lists.borrow_mut().pop_front().unwrap())
        }

        async fn submit(&self, _: &String, csr: String, machine: &String) -> Result<Csr, Error> {
            assert!(csr.starts_with("-----BEGIN CERTIFICATE REQUEST-----"));
            self.calls.borrow_mut().push(format!("submit {machine}"));
            self.submits.borrow_mut().pop_front().unwrap()
        }

        async fn revoke(&self, _: &String, serial: &String) -> Result<(), Error> {
            let ok = self.revokable.contains(&serial.as_str());
            self.calls
                .borrow_mut()
                .push(format!("revoke {serial} {ok}"));
            if ok { Ok(()) } else { Err(Error::Parse) }
        }
    }

    fn key() -> RsaPrivateKey {
        let pem = &IDENTITY[IDENTITY.find("-----BEGIN PRIVATE KEY").unwrap()..];
        RsaPrivateKey::from_pkcs8_pem(pem).unwrap()
    }

    fn cert(serial: &str, id: &str, machine: Option<&str>, with_content: bool) -> Cert {
        let list: CertsResponse = plist::from_bytes(include_bytes!(
            "../../tests/fixtures/apple/qh-listAllDevelopmentCerts.plist"
        ))
        .unwrap();
        let mut cert = list.certificates[0].clone();
        cert.serial_number = serial.into();
        cert.certificate_id = id.into();
        cert.machine_name = machine.map(Into::into);
        cert.machine_id = Some(format!("machine-of-{serial}"));
        if !with_content {
            cert.cert_content = None;
        }
        cert
    }

    fn csr(id: &str, serial: &str) -> Result<Csr, Error> {
        let reply: CsrResponse = plist::from_bytes(include_bytes!(
            "../../tests/fixtures/apple/qh-submitDevelopmentCSR.plist"
        ))
        .unwrap();
        let mut csr = reply.cert_request;
        csr.certificate_id = id.into();
        csr.serial_num = serial.into();
        csr.machine_id = Some("new-machine".into());
        Ok(csr)
    }

    fn too_many() -> Result<Csr, Error> {
        Err(Error::DeveloperApi {
            url: String::new(),
            result_code: 7460,
            http_code: None,
            message: "too many".into(),
        })
    }

    struct Run {
        identity: Result<CertificateIdentity, Error>,
        key_file: Option<String>,
        /// A damaged key's file, kept under another name.
        kept_aside: Option<String>,
        /// The teams `made_new` named.
        told: Vec<String>,
        /// Sidelight's own, by serial number, as each was asked about.
        asked: Vec<String>,
        /// Other tools', by serial number, as each list was offered.
        offered: Vec<Vec<String>>,
        new_keys: usize,
    }

    /// Nobody to ask.
    impl AtTheLimit for () {
        fn made_new(&mut self, _: &str) {}
    }

    /// Answers as scripted: `own` for each of Sidelight's own (none: not asked, as with `()`), `picks` in turn for
    /// other tools'.
    struct Answers {
        own: Option<bool>,
        picks: VecDeque<Option<usize>>,
        asked: Vec<String>,
        offered: Vec<Vec<String>>,
        told: Vec<String>,
    }

    impl AtTheLimit for Answers {
        fn made_new(&mut self, team_id: &str) {
            self.told.push(team_id.into());
        }

        fn revoke_own(&mut self, cert: &Cert) -> bool {
            let Some(answer) = self.own else {
                return true;
            };
            self.asked.push(cert.serial_number.clone());
            answer
        }

        fn revoke_other(&mut self, certs: &[Cert]) -> Option<usize> {
            let serials = certs.iter().map(|c| c.serial_number.clone()).collect();
            self.offered.push(serials);
            self.picks.pop_front().flatten()
        }
    }

    /// Runs the identity against `apple`, with a key file holding `saved` and a reset question answered `answer`.
    fn run(apple: &Apple, saved: Option<&str>, answer: Option<bool>, export: bool) -> Run {
        run_picking(apple, saved, answer, &[], export)
    }

    /// As `run`, other tools' certificates picked as `picks` says, in turn.
    fn run_picking(
        apple: &Apple,
        saved: Option<&str>,
        answer: Option<bool>,
        picks: &[Option<usize>],
        export: bool,
    ) -> Run {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sidelight-certificate-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let key_path = dir.join("keys/TEAM/key.pem");
        if let Some(text) = saved {
            fs::create_dir_all(key_path.parent().unwrap()).unwrap();
            fs::write(&key_path, text).unwrap();
            fs::hard_link(&key_path, dir.join("old")).unwrap();
        }
        let mut new_keys = 0;
        let mut answers = Answers {
            own: answer,
            picks: picks.iter().copied().collect(),
            asked: Vec::new(),
            offered: Vec::new(),
            told: Vec::new(),
        };
        let identity =
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(CertificateIdentity::from_service(
                    apple,
                    &dir,
                    &"AltStore".to_string(),
                    &"TEAM".to_string(),
                    export,
                    &mut answers,
                    || {
                        new_keys += 1;
                        Ok(key())
                    },
                ));
        let key_file = fs::read_to_string(&key_path).ok();
        let kept_aside = fs::read_to_string(key_path.with_extension("unreadable.pem")).ok();
        // A new key replaces the old file, never writes over it: half a key would stop every later signing.
        let old = fs::read_to_string(dir.join("old")).ok();
        assert_eq!(old.as_deref(), saved);
        fs::remove_dir_all(&dir).unwrap();
        Run {
            identity,
            key_file,
            kept_aside,
            told: answers.told,
            asked: answers.asked,
            offered: answers.offered,
            new_keys,
        }
    }

    fn calls(apple: &Apple) -> Vec<String> {
        apple.calls.borrow().clone()
    }

    fn saved_key() -> String {
        key()
            .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
            .unwrap()
            .to_string()
    }

    fn opens_with(identity: &CertificateIdentity, password: &str) -> bool {
        let p12 = identity.p12_data.as_ref().unwrap();
        p12_keystore::KeyStore::from_pkcs12(p12, password).is_ok_and(|s| {
            s.private_key_chain()
                .is_some_and(|(alias, _)| alias == "plume")
        })
    }

    #[test]
    fn saved_key_finds_its_certificate() {
        // A saved key is used as it is: with other line endings, a rewrite would show.
        let crlf = saved_key().replace('\n', "\r\n");
        for (export, saved) in [(false, saved_key()), (true, saved_key()), (false, crlf)] {
            let apple = Apple {
                lists: RefCell::new(
                    [vec![
                        cert("S0", "C0", Some("Elsewhere"), true),
                        cert("S9", "C9", Some("AltStore"), false),
                        cert("S1", "C1", Some("AltStore"), true),
                    ]]
                    .into(),
                ),
                ..Default::default()
            };
            let run = run(&apple, Some(&saved), Some(true), export);
            let id = run.identity.unwrap();
            assert_eq!(calls(&apple), ["list"]);
            assert_eq!(run.key_file, Some(saved));
            assert_eq!(run.new_keys, 0);
            assert!(!id.new && id.cert.is_some() && id.key.is_some());
            assert_eq!(id.serial_number.as_deref(), Some("S1"));
            assert_eq!(id.machine_id.as_deref(), Some("machine-of-S1"));
            let password = if export { "" } else { "machine-of-S1" };
            assert!(opens_with(&id, password) && !opens_with(&id, "wrong"));
            assert!(run.asked.is_empty() && run.told.is_empty());
        }
    }

    #[test]
    fn no_saved_certificate_asks_for_one() {
        // The new key is the saved one, written in the system's line endings; saved in the others, a rewrite shows.
        let written = key().to_pkcs8_pem(Default::default()).unwrap().to_string();
        let crlf = saved_key().replace('\n', "\r\n");
        for saved in [None, Some(saved_key()), Some(crlf)] {
            let apple = Apple {
                lists: RefCell::new(
                    [
                        vec![cert("S1", "C1", Some("Elsewhere"), true)],
                        vec![cert("S1", "C1", None, true), cert("S2", "C2", None, true)],
                    ]
                    .into(),
                ),
                submits: RefCell::new([csr("C2", "S2")].into()),
                ..Default::default()
            };
            let run = run(&apple, saved.as_deref(), None, false);
            let id = run.identity.unwrap();
            assert_eq!(calls(&apple), ["list", "submit AltStore", "list"]);
            assert!(id.new && id.cert.is_some() && id.key.is_some());
            assert_eq!(id.serial_number.as_deref(), Some("S2"));
            assert_eq!(id.machine_id.as_deref(), Some("new-machine"));
            assert_eq!(run.key_file.as_ref(), Some(&written));
            assert_eq!(run.new_keys, 1);
            assert!(opens_with(&id, "new-machine"));
            assert_eq!((run.told, run.kept_aside), (vec!["TEAM".into()], None));
        }
    }

    /// Apple has made it by then: with its key lost, the next try asks for another, and a free team may have one.
    #[test]
    fn a_new_certificate_is_kept_though_the_team_list_fails() {
        let apple = Apple {
            lists: RefCell::new([vec![], vec![]].into()),
            submits: RefCell::new([csr("C9", "S9")].into()),
            ..Default::default()
        };
        let run = run(&apple, None, None, false);
        assert!(matches!(run.identity, Err(Error::CertificatePemMissing)));
        assert_eq!(calls(&apple), ["list", "submit AltStore", "list"]);
        let made = key().to_pkcs8_pem(Default::default()).unwrap().to_string();
        assert_eq!(run.key_file, Some(made));
        assert_eq!(run.told, ["TEAM"]);
    }

    /// Every install and refresh of the team stopped on it for good. Its certificate can't be used either, so at Apple's
    /// limit the usual question comes first.
    #[test]
    fn a_damaged_key_is_kept_aside_for_a_new_one() {
        let made = key().to_pkcs8_pem(Default::default()).unwrap().to_string();
        for damaged in ["not a key", "", &saved_key()[..200]] {
            let apple = scripted(vec![too_many(), csr("C3", "S3")], vec!["S2"]);
            let ran = run(&apple, Some(damaged), Some(true), false);
            assert!(ran.identity.unwrap().new, "{damaged}");
            assert_eq!(ran.asked, ["S2"]);
            assert_eq!(ran.kept_aside.as_deref(), Some(damaged));
            assert_eq!(ran.key_file.as_ref(), Some(&made));

            let apple = scripted(vec![too_many()], vec!["S2"]);
            let ran = run(&apple, Some(damaged), Some(false), false);
            assert!(ran.identity.is_err() && calls(&apple).len() == 2);
            assert_eq!(ran.kept_aside.as_deref(), Some(damaged));
        }
    }

    /// One of Sidelight's own certificates (under `machine`), ending `day` days after 1970.
    fn ending(serial: &str, machine: Option<&str>, day: u64) -> Cert {
        let mut cert = cert(serial, &format!("C-{serial}"), machine, true);
        let end = std::time::UNIX_EPOCH + std::time::Duration::from_secs(day * 86_400);
        cert.expiration_date = end.into();
        cert
    }

    /// Sidelight's own (S1, S2, S4: S2 the oldest, so only the date order gives S2, S4, S1), Xcode's (the oldest of
    /// all) and one with no name.
    fn crowded() -> Vec<Cert> {
        vec![
            ending("X", Some("A Mac"), 10),
            ending("S1", Some("AltStore"), 30),
            ending("S2", Some("AltStore"), 20),
            ending("N", None, 5),
            ending("S4", Some("AltStore"), 25),
        ]
    }

    fn scripted(submits: Vec<Result<Csr, Error>>, revokable: Vec<&'static str>) -> Apple {
        Apple {
            lists: RefCell::new([crowded(), vec![cert("S3", "C3", None, true)]].into()),
            submits: RefCell::new(submits.into()),
            revokable,
            ..Default::default()
        }
    }

    #[test]
    fn too_many_certificates_revokes_sidelights_oldest_first() {
        // Asked about each before it goes; another tool's is never touched, however old.
        let apple = scripted(
            vec![too_many(), too_many(), csr("C3", "S3")],
            vec!["X", "N", "S1", "S2", "S4"],
        );
        let ran = run(&apple, None, Some(true), false);
        assert!(ran.identity.unwrap().new);
        assert_eq!(ran.asked, ["S2", "S4"]);
        assert_eq!(ran.new_keys, 1);
        let want = [
            "list",
            "submit AltStore",
            "revoke S2 true",
            "submit AltStore",
            "revoke S4 true",
        ];
        assert_eq!(
            calls(&apple),
            [&want[..], &["submit AltStore", "list"]].concat()
        );

        // One Apple won't revoke is passed over for the next.
        let apple = scripted(vec![too_many(), csr("C3", "S3")], vec!["S1"]);
        let ran = run(&apple, None, Some(true), false);
        assert!(ran.identity.is_ok());
        assert_eq!(ran.asked, ["S2", "S4", "S1"]);
        let want = [
            "list",
            "submit AltStore",
            "revoke S2 false",
            "revoke S4 false",
            "revoke S1 true",
            "submit AltStore",
            "list",
        ];
        assert_eq!(calls(&apple), want);
    }

    /// Another tool's certificate (`machine`), made on `day` of `month` in 2026, its content a real certificate
    /// starting then.
    fn made(serial: &str, machine: Option<&str>, month: u8, day: u8) -> Cert {
        let mut params = CertificateParams::new(Vec::new());
        params.not_before = rcgen::date_time_ymd(2026, month, day);
        let der = rcgen::Certificate::from_params(params)
            .unwrap()
            .serialize_der()
            .unwrap();
        let mut cert = cert(serial, &format!("C-{serial}"), machine, true);
        cert.cert_content = Some(der.into());
        cert
    }

    /// Only other tools' certificates (AltStore's phone app names its own "AltStore - <phone>"), placed so that list
    /// order, its reverse and name order each differ from the order they were made in: N, P, X, X2.
    fn others_only(submits: Vec<Result<Csr, Error>>, revokable: Vec<&'static str>) -> Apple {
        Apple {
            lists: RefCell::new(
                [
                    vec![
                        made("X", Some("A Mac"), 3, 1),
                        made("N", None, 1, 1),
                        made("P", Some("AltStore - Phone"), 2, 1),
                        made("X2", Some("A Mac"), 4, 1),
                    ],
                    vec![cert("S3", "C3", None, true)],
                ]
                .into(),
            ),
            submits: RefCell::new(submits.into()),
            revokable,
            ..Default::default()
        }
    }

    #[test]
    fn other_tools_certificates_go_only_when_chosen() {
        let made_in_order = ["N", "P", "X", "X2"];

        // The one picked goes, and the install carries on.
        let apple = others_only(vec![too_many(), csr("C3", "S3")], vec!["X", "N", "P", "X2"]);
        let ran = run_picking(&apple, None, Some(true), &[Some(1)], false);
        assert!(ran.identity.unwrap().new);
        assert_eq!(ran.offered, [made_in_order]);
        assert!(ran.asked.is_empty());
        let want = [
            "list",
            "submit AltStore",
            "revoke P true",
            "submit AltStore",
            "list",
        ];
        assert_eq!(calls(&apple), want);

        // Still too many: asked again, without the one revoked.
        let apple = others_only(
            vec![too_many(), too_many(), csr("C3", "S3")],
            vec!["X", "N", "P", "X2"],
        );
        let ran = run_picking(&apple, None, None, &[Some(0), Some(0)], false);
        assert!(ran.identity.is_ok());
        assert_eq!(ran.offered, [&made_in_order[..], &["P", "X", "X2"]]);
        let want = [
            "list",
            "submit AltStore",
            "revoke N true",
            "submit AltStore",
            "revoke P true",
            "submit AltStore",
            "list",
        ];
        assert_eq!(calls(&apple), want);

        // Cancelled, or a row that isn't there: nothing revoked, and the message names each tool once.
        for pick in [None, Some(4)] {
            let apple = others_only(vec![too_many()], vec!["X", "N", "P", "X2"]);
            let ran = run_picking(&apple, None, Some(true), &[pick], false);
            assert_eq!(
                ran.identity.err().map(|e| e.to_string()).as_deref(),
                Some(
                    "Certificate error: Too many certificates, and the rest were made by other tools (A Mac, \
                     AltStore - Phone, no name), none of them chosen to revoke"
                )
            );
            assert_eq!(calls(&apple), ["list", "submit AltStore"]);
            assert_eq!(ran.key_file, None);
        }

        // Apple refusing the one picked stops there, saying which.
        let apple = others_only(vec![too_many()], vec![]);
        let ran = run_picking(&apple, None, None, &[Some(2)], false);
        assert_eq!(
            ran.identity.err().map(|e| e.to_string()).as_deref(),
            Some(
                "Certificate error: Apple didn't revoke the certificate made by A Mac: Failed to parse"
            )
        );
        assert_eq!(calls(&apple), ["list", "submit AltStore", "revoke X false"]);

        // Nobody to ask: Sidelight's own would go, other tools' never.
        assert!(().revoke_own(&made("X", Some("A Mac"), 3, 1)));
        assert_eq!(().revoke_other(&[made("X", Some("A Mac"), 3, 1)]), None);
    }

    #[test]
    fn sidelights_own_go_before_another_tool_is_asked_about() {
        let apple = Apple {
            lists: RefCell::new(
                [
                    vec![
                        made("X", Some("A Mac"), 3, 1),
                        ending("S1", Some("AltStore"), 30),
                    ],
                    vec![cert("S3", "C3", None, true)],
                ]
                .into(),
            ),
            submits: RefCell::new([too_many(), too_many(), csr("C3", "S3")].into()),
            revokable: vec!["S1", "X"],
            ..Default::default()
        };
        let ran = run_picking(&apple, None, Some(true), &[Some(0)], false);
        assert!(ran.identity.is_ok());
        assert_eq!(ran.asked, ["S1"]);
        assert_eq!(ran.offered, [["X"]]);
        let want = [
            "list",
            "submit AltStore",
            "revoke S1 true",
            "submit AltStore",
            "revoke X true",
            "submit AltStore",
            "list",
        ];
        assert_eq!(calls(&apple), want);
    }

    #[test]
    fn made_on_reads_the_certificates_own_start() {
        let when = made("X", None, 10, 14).made_on().unwrap();
        let days = when
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            / 86_400;
        assert_eq!(days, 20_740); // the day it was made with, counted in days from 1970
        assert_eq!(cert("X", "C", None, false).made_on(), None);
    }

    #[test]
    fn refusals() {
        let cases: [(
            Vec<Result<Csr, Error>>,
            Option<bool>,
            Vec<&'static str>,
            &str,
            &[&str],
        ); 5] = [
            (
                vec![too_many()],
                Some(false),
                vec!["S2"],
                "Certificate error: Certificate reset cancelled",
                &["list", "submit AltStore"],
            ),
            (
                // None of Sidelight's would go, so other tools' are offered (none picked here)
                vec![too_many()],
                None,
                vec![],
                "Certificate error: Too many certificates, and the rest were made by other tools (A Mac, no name), \
                 none of them chosen to revoke",
                &[
                    "list",
                    "submit AltStore",
                    "revoke S2 false",
                    "revoke S4 false",
                    "revoke S1 false",
                ],
            ),
            (
                // Each of Sidelight's is tried once, however often Apple says there are too many
                vec![too_many(), too_many(), too_many(), too_many()],
                None,
                vec!["S1", "S2", "S4"],
                "Certificate error: Too many certificates, and the rest were made by other tools (A Mac, no name), \
                 none of them chosen to revoke",
                &[
                    "list",
                    "submit AltStore",
                    "revoke S2 true",
                    "submit AltStore",
                    "revoke S4 true",
                    "submit AltStore",
                    "revoke S1 true",
                    "submit AltStore",
                ],
            ),
            (
                vec![Err(Error::DeveloperApi {
                    url: "u".into(),
                    result_code: 7000,
                    http_code: Some(200),
                    message: "no".into(),
                })],
                Some(true),
                vec!["S2"],
                "Developer API error 7000 (HTTP Some(200)): no [URL: u]",
                &["list", "submit AltStore"],
            ),
            (
                vec![Err(Error::Parse)],
                None,
                vec![],
                "Failed to parse",
                &["list", "submit AltStore"],
            ),
        ];
        for (submits, answer, revokable, error, want) in cases {
            let apple = scripted(submits, revokable);
            let ran = run(&apple, None, answer, false);
            assert_eq!(
                ran.identity.err().map(|e| e.to_string()).as_deref(),
                Some(error)
            );
            assert_eq!(calls(&apple), want);
            assert_eq!(ran.key_file, None, "{error}");
        }

        // Only Sidelight's own, none of which Apple will revoke; and every certificate revoked, still too many
        let own_only = || {
            vec![
                ending("S1", Some("AltStore"), 30),
                ending("S2", Some("AltStore"), 20),
            ]
        };
        let apple = Apple {
            lists: RefCell::new([own_only()].into()),
            submits: RefCell::new([too_many()].into()),
            ..Default::default()
        };
        let ran = run(&apple, None, None, false);
        assert_eq!(
            ran.identity.err().map(|e| e.to_string()).as_deref(),
            Some("Certificate error: Too many certificates and failed to revoke any")
        );
        assert_eq!(
            calls(&apple),
            [
                "list",
                "submit AltStore",
                "revoke S2 false",
                "revoke S1 false"
            ]
        );
        let apple = Apple {
            lists: RefCell::new([own_only()].into()),
            submits: RefCell::new([too_many(), too_many(), too_many()].into()),
            revokable: vec!["S1", "S2"],
            ..Default::default()
        };
        let ran = run(&apple, None, None, false);
        assert_eq!(
            ran.identity.err().map(|e| e.to_string()).as_deref(),
            Some("Certificate error: Too many certificates, even after revoking 2")
        );

        // No certificates at all, yet Apple says there are too many
        let apple = Apple {
            lists: RefCell::new([vec![]].into()),
            submits: RefCell::new([too_many()].into()),
            ..Default::default()
        };
        let ran = run(&apple, None, Some(true), false);
        assert_eq!(
            ran.identity.err().map(|e| e.to_string()).as_deref(),
            Some("Certificate error: Too many certificates, yet Apple listed none")
        );
    }
}

#[cfg(test)]
mod p12_tests {
    use p12_keystore::{EncryptionAlgorithm, KeyStore, KeyStoreEntry, PrivateKeyChain};
    use rcgen::{PKCS_ECDSA_P256_SHA256, SignatureAlgorithm};

    use super::*;

    const SIGNING: &str = "Apple Distribution: Example Studio (ABCDE12345)";

    fn rsa_key() -> Vec<u8> {
        let pem =
            include_str!("../../../../apps/sidelight-cli/tests/fixtures/signing/identity.pem");
        let pem = &pem[pem.find("-----BEGIN PRIVATE KEY").unwrap()..];
        let key = RsaPrivateKey::from_pkcs8_pem(pem).unwrap();
        key.to_pkcs8_der().unwrap().as_bytes().to_vec()
    }

    fn ec_key() -> Vec<u8> {
        KeyPair::generate(&PKCS_ECDSA_P256_SHA256)
            .unwrap()
            .serialize_der()
    }

    /// A certificate named `name` for the key `key_der`, of team ABCDE12345, signed by itself.
    fn made(name: &str, key_der: &[u8]) -> Vec<u8> {
        let alg: &'static SignatureAlgorithm = match KeyPair::from_der(key_der)
            .unwrap()
            .is_compatible(&PKCS_RSA_SHA256)
        {
            true => &PKCS_RSA_SHA256,
            false => &PKCS_ECDSA_P256_SHA256,
        };
        let mut params = CertificateParams::new(Vec::new());
        params.alg = alg;
        params.key_pair = Some(KeyPair::from_der(key_der).unwrap());
        params.not_after = rcgen::date_time_ymd(2027, 3, 10);
        params.distinguished_name.push(DnType::CommonName, name);
        params
            .distinguished_name
            .push(DnType::OrganizationalUnitName, "ABCDE12345");
        rcgen::Certificate::from_params(params)
            .unwrap()
            .serialize_der()
            .unwrap()
    }

    /// A .p12 holding each key with its chain, locked with `password` in `lock`.
    fn file(
        entries: &[(&[u8], Vec<Vec<u8>>)],
        password: &str,
        lock: EncryptionAlgorithm,
    ) -> Vec<u8> {
        let mut store = KeyStore::new();
        for (n, (key, chain)) in entries.iter().enumerate() {
            let chain = chain
                .iter()
                .map(|c| p12_keystore::Certificate::from_der(c).unwrap());
            let entry =
                PrivateKeyChain::new(key.to_vec(), vec![n as u8 + 1], chain.collect::<Vec<_>>());
            store.add_entry(&format!("entry {n}"), KeyStoreEntry::PrivateKeyChain(entry));
        }
        store
            .writer(password)
            .encryption_algorithm(lock)
            .write()
            .unwrap()
    }

    fn one(password: &str, lock: EncryptionAlgorithm) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let key = rsa_key();
        let cert = made(SIGNING, &key);
        (
            file(&[(&key, vec![cert.clone()])], password, lock),
            cert,
            key,
        )
    }

    #[test]
    fn p12_opens_with_its_password() {
        let (p12, cert, key) = one("pw", EncryptionAlgorithm::PbeWithHmacSha256AndAes256);
        let read = read_p12(&p12, "pw").unwrap();
        assert_eq!(read.cert_der, cert);
        assert_eq!(read.key_pkcs8, key);
    }

    #[test]
    fn p12_3des_opens() {
        let (p12, cert, _) = one("pw", EncryptionAlgorithm::PbeWithShaAnd3KeyTripleDesCbc);
        assert_eq!(read_p12(&p12, "pw").unwrap().cert_der, cert);
    }

    /// As OpenSSL and Keychain Access wrote them for years: RC2, and an empty password written as two zero bytes.
    #[test]
    fn p12_in_the_old_style_opens() {
        let (_, cert) = test_p12("");
        let signing =
            |name: &str| format!("../../apps/sidelight-cli/tests/fixtures/signing/{name}");
        for (file, password) in [("old-style.p12", "pw"), ("old-style-no-password.p12", "")] {
            let p12 = std::fs::read(signing(file)).unwrap();
            assert_eq!(read_p12(&p12, password).unwrap().cert_der, cert, "{file}");
        }
    }

    #[test]
    fn p12_without_password_opens() {
        let key = rsa_key();
        let cert = made(SIGNING, &key);
        let p12 = pkcs12(&cert, &key, "").unwrap();
        assert_eq!(read_p12(&p12, "").unwrap().cert_der, cert);
    }

    #[test]
    fn p12_wrong_password_refused() {
        let (p12, _, _) = one("pw", EncryptionAlgorithm::PbeWithHmacSha256AndAes256);
        assert!(matches!(read_p12(&p12, "nope"), Err(Error::P12Password)));
        assert!(matches!(
            read_p12(b"not a p12 at all", "pw"),
            Err(Error::P12Password)
        ));
    }

    #[test]
    fn p12_with_chain_takes_signing_one() {
        let (key, other) = (rsa_key(), ec_key());
        let leaf = made(SIGNING, &key);
        let ca = made("Example Authority", &ec_key());
        let server = made("Example Server", &other);
        let p12 = file(
            &[(&other, vec![server]), (&key, vec![leaf.clone(), ca])],
            "pw",
            EncryptionAlgorithm::PbeWithHmacSha256AndAes256,
        );
        assert_eq!(read_p12(&p12, "pw").unwrap().cert_der, leaf);
    }

    #[test]
    fn p12_key_of_another_refused() {
        let leaf = made(SIGNING, &rsa_key());
        let p12 = file(
            &[(&ec_key(), vec![leaf])],
            "pw",
            EncryptionAlgorithm::PbeWithHmacSha256AndAes256,
        );
        assert!(matches!(read_p12(&p12, "pw"), Err(Error::P12KeyMismatch)));
    }

    #[test]
    fn p12_without_signing_certificate_refused() {
        let key = ec_key();
        let p12 = file(
            &[(&key, vec![made("Example Server", &key)])],
            "pw",
            EncryptionAlgorithm::PbeWithHmacSha256AndAes256,
        );
        assert!(matches!(read_p12(&p12, "pw"), Err(Error::P12NoSigningKey)));
    }

    #[test]
    fn summary_names_it() {
        let cert = made(SIGNING, &rsa_key());
        let s = summary(&cert).unwrap();
        assert_eq!(s.name, "Example Studio");
        assert_eq!(s.kind, CertKind::Distribution);
        assert_eq!(s.team.as_deref(), Some("ABCDE12345"));
        assert_eq!(s.fingerprint, hex::encode(Sha1::digest(&cert)));
        let development = summary(&made(
            "Apple Development: Test Person (FGHIJ67890)",
            &ec_key(),
        ))
        .unwrap();
        assert_eq!(
            (development.name.as_str(), development.kind),
            ("Test Person", CertKind::Development)
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sidelight-private-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("key.pem");
        write_private(&path, b"secret").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&path).unwrap(), b"secret");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"again").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
