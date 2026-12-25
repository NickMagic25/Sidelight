//! One install, update or refresh for the server's worker, with nobody at a terminal. Everything it uses belongs to
//! the server: its enrollment, its tailnet node, its Apple sign-in and its signing key. Its answer is a file holding
//! a status and a code from a closed list, never an identifier or another program's words.
use super::deliver::{self, App, Installed, Ipad, Progress, Step, Version};
use super::proof::{Copy, Proof, Proofs, hex};
use super::{Result, account, name_ok, probe, state, tailnet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sidelight_core::developer::qh::certs::Cert;
use sidelight_core::developer::{DeveloperSession, Platform};
use sidelight_core::{AtTheLimit, CertificateIdentity};
use sidelight_store::AccountStore;
use sidelight_utils::{
    Bundle, Device, Error, Package, PlistInfoTrait, SignerOptions, folder_bytes,
};
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "options.rs"]
mod options;

type Run<T> = std::result::Result<T, Code>;

const TIME_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Room for the two longest lists of add-ons, where JSON may take six bytes for one.
const REQUEST_LIMIT: u64 = 128 * 1024;
const DIRECT_LIMIT: u64 = 1_000_000_000;
const RELAYED_LIMIT: u64 = 100_000_000;
/// The name on the server's certificate. Not the desktop app's: at Apple's limit that app makes room by revoking the
/// certificates with its own name, and asks before any other goes.
const MACHINE_NAME: &str = "Sidelight Server";

#[derive(Clone, Copy, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Install,
    Update,
    Refresh,
}

#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    Succeeded,
    NeedsAttention,
    Retry,
    Uncertain,
}

/// Every answer there is.
#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Installed,
    Updated,
    Refreshed,

    InvalidRequest,
    NotConfigured,
    WritesNotAllowed,
    EnrollmentInvalid,
    DeviceIdentityMismatch,
    PairingRefused,
    SignInRequired,
    TeamUnavailable,
    CertificateConsentRequired,
    CertificateLimit,
    SigningBlocked,
    AppleRefused,
    IpaInvalid,
    IpaMismatch,
    AppConflict,
    AppMissing,
    VersionMismatch,
    TooLargeForRoute,
    InstallRefused,

    Busy,
    AppInUse,
    UseUnconfirmed,
    DeviceUnreachable,
    RouteUnconfirmed,
    AppleUnavailable,
    NoSpace,
    ProfileRefused,
    TimeLimit,
    Interrupted,
    InternalError,

    CertificateUnconfirmed,
    InstallUnconfirmed,
    ProfileUnconfirmed,
    VerificationFailed,
}

impl Code {
    fn status(self) -> Status {
        use Code::*;
        match self {
            Installed | Updated | Refreshed => Status::Succeeded,
            InvalidRequest
            | NotConfigured
            | WritesNotAllowed
            | EnrollmentInvalid
            | DeviceIdentityMismatch
            | PairingRefused
            | SignInRequired
            | TeamUnavailable
            | CertificateConsentRequired
            | CertificateLimit
            | SigningBlocked
            | AppleRefused
            | IpaInvalid
            | IpaMismatch
            | AppConflict
            | AppMissing
            | VersionMismatch
            | TooLargeForRoute
            | InstallRefused => Status::NeedsAttention,
            Busy | AppInUse | UseUnconfirmed | DeviceUnreachable | RouteUnconfirmed
            | AppleUnavailable | NoSpace | ProfileRefused | TimeLimit | Interrupted
            | InternalError => Status::Retry,
            CertificateUnconfirmed
            | InstallUnconfirmed
            | ProfileUnconfirmed
            | VerificationFailed => Status::Uncertain,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    status: Status,
    code: Code,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_bundle_id: Option<String>,
}

/// What the device was seen to have after a success.
#[derive(Debug)]
struct Done {
    code: Code,
    expires: String,
    id: String,
}

impl From<Run<Done>> for Reply {
    fn from(outcome: Run<Done>) -> Self {
        let (code, done) = match outcome {
            Ok(done) => (done.code, Some((done.expires, done.id))),
            Err(code) => (code, None),
        };
        let (expires_at, installed_bundle_id) = done.unzip();
        Self {
            status: code.status(),
            code,
            expires_at,
            installed_bundle_id,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    id: String,
    action: Action,
    app_id: String,
    bundle_id: String,
    version: String,
    build: String,
    installed_bundle_id: Option<String>,
    #[serde(default)]
    options: options::Options,
    /// Every add-on the library found in the file, sent when some are to be left out. Not part of the choice, so
    /// not of its proof either.
    expected_addons: Option<Vec<String>>,
    /// Asked for by the schedule, not a person.
    #[serde(default)]
    automatic: bool,
}

fn bundle_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
}

impl Request {
    fn parse(bytes: &[u8]) -> Run<Self> {
        let request: Self = serde_json::from_slice(bytes).map_err(|_| Code::InvalidRequest)?;
        let hash = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        let prior = request.installed_bundle_id.as_deref();
        let valid = name_ok(&request.id)
            && request.app_id.len() == 64
            && request.app_id.bytes().all(hash)
            && bundle_id_ok(&request.bundle_id)
            && !request.version.is_empty()
            && prior.is_some() == (request.action != Action::Install)
            && prior.is_none_or(bundle_id_ok)
            && request.options.valid()
            && request.options.fits(
                request.expected_addons.as_deref(),
                request.action == Action::Install,
            )
            && (!request.automatic || request.action != Action::Install);
        valid.then_some(request).ok_or(Code::InvalidRequest)
    }

    fn version(&self) -> Version {
        Version::new(self.version.clone(), self.build.clone())
    }

    /// The bundle ID the app is signed with: its own with the team after it, once, as the signer names it. An update
    /// or a refresh must already know the app by it.
    fn signed_id(&self, team: &str) -> Run<String> {
        let id = match self.bundle_id.ends_with(&format!(".{team}")) {
            true => self.bundle_id.clone(),
            false => format!("{}.{team}", self.bundle_id),
        };
        match &self.installed_bundle_id {
            Some(prior) if *prior != id => Err(Code::AppConflict),
            _ => Ok(id),
        }
    }
}

struct Config {
    address: IpAddr,
    team: String,
    new_certificate: bool,
    /// Sidelight's folder, where `sidelight-cli account login` keeps the sign-in.
    data: PathBuf,
}

impl Config {
    fn read(get: impl Fn(&str) -> Option<String>) -> Run<Self> {
        let on = |name| get(name).as_deref() == Some("1");
        if !on("SIDELIGHT_ALLOW_DEVICE_WRITES") {
            return Err(Code::WritesNotAllowed);
        }
        let config = || {
            let team = get("SIDELIGHT_TEAM_ID").filter(|team| {
                let plain = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit();
                team.len() == 10 && team.bytes().all(plain)
            })?;
            Some(Self {
                address: get("SIDELIGHT_DEVICE_ADDRESS")?.parse().ok()?,
                team,
                new_certificate: on("SIDELIGHT_ALLOW_NEW_CERTIFICATE"),
                data: account::folder(&get)?,
            })
        };
        config().ok_or(Code::NotConfigured)
    }
}

/// Never revokes: at Apple's limit the owner decides, elsewhere.
struct NeverRevoke;

impl AtTheLimit for NeverRevoke {
    fn revoke_own(&mut self, _: &Cert) -> bool {
        false
    }
}

/// Apple's answer, or none.
fn apple(error: &sidelight_core::Error) -> Code {
    use sidelight_core::Error::*;
    if sidelight_core::sign_in_ended(&error.to_string()) || error.account_locked() {
        return Code::SignInRequired;
    }
    match error {
        DeveloperApi {
            http_code: Some(500..),
            ..
        } => Code::AppleUnavailable,
        DeveloperApi { .. } => Code::AppleRefused,
        GeneralHttpError { .. }
        | DeveloperSessionRequestFailed
        | Reqwest(_)
        | Anisette(_)
        | SignInRefused(_)
        | Plist(_)
        | SerdeJson(_) => Code::AppleUnavailable,
        Io(e) if e.kind() == std::io::ErrorKind::StorageFull => Code::NoSpace,
        _ => Code::InternalError,
    }
}

/// Opening, changing or signing the app.
fn package(error: &Error) -> Code {
    match error {
        Error::NoRoom(_) => Code::NoSpace,
        Error::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => Code::NoSpace,
        Error::Zip(_)
        | Error::Plist(_)
        | Error::PackageInfoPlistMissing
        | Error::PackageNotAsDescribed
        | Error::BundleInfoPlistMissing => Code::IpaInvalid,
        Error::Core(e) => apple(e),
        _ => Code::InternalError,
    }
}

pub fn route(reason: &'static str) -> Code {
    match reason {
        probe::REFUSED => Code::PairingRefused,
        tailnet::OWNER | tailnet::CHANGED | tailnet::UNLINKED | tailnet::SIGN_IN => {
            Code::EnrollmentInvalid
        }
        tailnet::HELPER => Code::InternalError,
        _ => Code::DeviceUnreachable,
    }
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(file)?;
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex(hash.finalize()))
}

/// The library's file, opened as a private copy and checked to be the one asked for.
fn open(ipa: &Path, request: &Request) -> Run<(Package, Bundle)> {
    let opened = Package::new(ipa.into()).map_err(|e| package(&e))?;
    let hash = sha256(opened.package_file()).map_err(|_| Code::InternalError)?;
    let text = |key| opened.info_string(key).unwrap_or_default();
    let version = Version::new(text("CFBundleShortVersionString"), text("CFBundleVersion"));
    if hash != request.app_id
        || opened.get_bundle_identifier().as_ref() != Some(&request.bundle_id)
        || version != request.version()
    {
        return Err(Code::IpaMismatch);
    }
    if opened.for_apple_tv() {
        return Err(Code::IpaInvalid);
    }
    let bundle = opened.get_package_bundle().map_err(|e| package(&e))?;
    options::check_addons(&bundle, request.expected_addons.as_deref())?;
    Ok((opened, bundle))
}

/// The saved sign-in, never a password or a code: when Apple has ended it, the owner signs in again.
async fn signed_in(config: &Config) -> Run<DeveloperSession> {
    let accounts = AccountStore::load(&Some(account::file(&config.data))).await;
    let accounts = accounts.map_err(|_| Code::SignInRequired)?;
    let account = account::for_team(&accounts, &config.team).ok_or(Code::SignInRequired)?;
    let session = account::session(&config.data, account).await;
    let session = session.map_err(|e| apple(&e))?;
    let teams = session.qh_list_teams().await.map_err(|e| apple(&e))?.teams;
    match teams.iter().any(|team| team.team_id == config.team) {
        true => Ok(session),
        false => Err(Code::TeamUnavailable),
    }
}

/// Made by a server, as against the desktop app or another tool.
pub fn servers(cert: &Cert) -> bool {
    cert.machine_name.as_deref() == Some(MACHINE_NAME)
}

/// Whether Apple still lists the certificate made for the key this server keeps, found as the signing identity
/// finds it.
async fn certificate_kept(session: &DeveloperSession, config: &Config) -> Run<bool> {
    let key = config.data.join("keys").join(&config.team).join("key.pem");
    if !key.try_exists().map_err(|_| Code::InternalError)? {
        return Ok(false);
    }
    let kept = CertificateIdentity::new_with_paths(Some(vec![key])).await;
    let key = kept.ok().and_then(|kept| kept.key);
    let key = key.ok_or(Code::InternalError)?;
    let public = key.as_key_info_signer().public_key_data();
    let listed = session.qh_list_certs(&config.team).await;
    let listed = listed.map_err(|e| apple(&e))?.certificates;
    Ok(listed
        .iter()
        .filter(|cert| servers(cert))
        .filter_map(|cert| cert.cert_content.as_ref())
        .filter_map(|der| x509_certificate::X509Certificate::from_der(der).ok())
        .any(|cert| cert.public_key_data() == public))
}

/// The server's signing identity. A new one only with the owner's consent, and none is revoked to make room.
async fn identity(
    session: &DeveloperSession,
    config: &Config,
    progress: &Progress,
) -> Run<CertificateIdentity> {
    let kept = certificate_kept(session, config).await?;
    if !kept {
        if !config.new_certificate {
            return Err(Code::CertificateConsentRequired);
        }
        progress.set(Step::Certificate);
    }
    let identity = CertificateIdentity::new_with_session(
        session,
        config.data.clone(),
        Some(MACHINE_NAME.into()),
        &config.team,
        false,
        &mut NeverRevoke,
    )
    .await
    .map_err(|e| match e {
        sidelight_core::Error::Certificate(_) => Code::CertificateLimit,
        e if kept => apple(&e),
        _ => Code::CertificateUnconfirmed, // Apple may have made it
    })?;
    progress.set(Step::Safe);
    Ok(identity)
}

/// What is on the device under `id`, and the server's proof that it put it there, if it did.
async fn look(
    ipad: &impl Ipad,
    proofs: &Proofs,
    id: &str,
    device: &str,
    team: &str,
) -> Run<(Option<Installed>, Option<Proof>)> {
    const LOST: Code = Code::DeviceUnreachable;
    let Some(app) = ipad.installed(id).await.map_err(|_| LOST)? else {
        return Ok((None, None));
    };
    let held = match *proofs == Proofs::default() {
        true => Vec::new(),
        false => ipad.profiles().await.map_err(|_| LOST)?,
    };
    let proof = proofs.current(&app, &held, device, team);
    Ok((Some(app), proof))
}

/// An install asked for again when its answer was lost: the app that is there, if the server can prove that it put
/// this very file there. Nothing is written to the device.
fn recovered(request: &Request, id: &str, proof: Option<&Proof>) -> Run<Done> {
    let exact = |p: &&Proof| {
        p.ipa == request.app_id
            && p.options_digest == request.options.digest()
            && p.version == request.version()
            && !p.expired()
    };
    let proof = proof.filter(exact).ok_or(Code::AppConflict)?;
    Ok(Done {
        code: Code::Installed,
        expires: proof.expires.clone(),
        id: id.into(),
    })
}

/// The proof that lets a refresh or an update replace `app`. A copy put there since, even of the same version, may be
/// a desktop's: only a person may have it replaced, never the schedule.
fn ours(
    request: &Request,
    app: &Installed,
    proofs: &Proofs,
    proof: Option<&Proof>,
    device: &str,
    team: &str,
) -> Option<Proof> {
    // Two missing copy identifiers cannot prove the desktop left this
    // install alone. Require an explicit refresh in that case.
    if request.automatic && app.copy.is_none() {
        return None;
    }
    let owned = if let Some(proof) = proof {
        proof.clone()
    } else {
        let owned = proofs.owned(app, device, team)?;
        if request.automatic && owned.copy != Copy::Is(app.copy.clone()) {
            return None;
        }
        owned
    };
    // A missing or changed option must never silently modify a managed app.
    (owned.options_digest == request.options.digest()).then_some(owned)
}

/// Signs and delivers over an open route to a device already known to be the enrolled one.
async fn deliver(
    dir: &Path,
    request: &Request,
    config: &Config,
    (opened, bundle): (Package, Bundle),
    (route, device): (&tailnet::Route, &Device),
    progress: &Progress,
) -> Run<Done> {
    let (team, version, udid) = (&config.team, request.version(), &device.udid);
    let id = request.signed_id(team)?;
    options::check_device(&bundle, device)?;
    let keep = |proofs: &Proofs| proofs.save(dir, &id).map_err(|_| Code::InternalError);
    let mut proofs = Proofs::load(dir, &id);
    let (found, proof) = look(device, &proofs, &id, udid, team).await?;
    if request.action == Action::Install && found.is_some() {
        let done = recovered(request, &id, proof.as_ref())?;
        (proofs.confirmed, proofs.pending) = (proof, None);
        let _ = keep(&proofs); // the one that matched is still there
        return Ok(done);
    }
    let owned = found
        .as_ref()
        .and_then(|app| ours(request, app, &proofs, proof.as_ref(), udid, team));
    deliver::allowed(
        request.action,
        request.automatic,
        found.as_ref(),
        owned.is_some(),
        team,
        &version,
    )?;

    // While the copy there is proved to be this file, signed with the server's certificate, new profiles renew it, and
    // it stays open. Anything else closes it. The certificate isn't known yet, so the first look goes by the rest.
    let renews = |signed_with: &dyn Fn(&str) -> bool| {
        let same = |p: &Proof| {
            p.ipa == request.app_id && p.certificate.as_deref().is_some_and(signed_with)
        };
        request.action == Action::Refresh && proof.as_ref().is_some_and(same)
    };
    let waits = deliver::waits(request.action, request.automatic, owned.as_ref());
    let looked = waits && !renews(&|_| true);
    if looked {
        deliver::not_in_use(device, &id).await?;
    }

    let session = signed_in(config).await?;
    let identity = identity(&session, config, progress).await?;
    let certificate = identity.serial_number.clone().ok_or(Code::InternalError)?;
    let profiles_only = renews(&|signed_with| signed_with == certificate);
    if waits && !profiles_only && !looked {
        deliver::not_in_use(device, &id).await?;
    }
    session
        .qh_ensure_device(team, device.shown_name(), udid, Platform::Ios)
        .await
        .map_err(|e| apple(&e))?;

    let mut options = SignerOptions::default();
    opened.load_into_signer_options(&mut options);
    request.options.apply(&bundle, &mut options);
    let mut signer = options::server_signer(identity, options);
    let modified = signer.modify_bundle(&bundle, &Some(team.clone())).await;
    modified.map_err(|e| package(&e))?;
    request.options.check_removed(&bundle)?;
    if bundle.get_bundle_identifier().as_ref() != Some(&id) {
        return Err(Code::InternalError);
    }
    let kept = signer.keep_installed_keychain(&bundle, device, team).await;
    if kept.map_err(|_| Code::DeviceUnreachable)?.is_some() {
        return Err(Code::AppConflict);
    }
    // Always as a first signing: the library's file still has the app's own group names.
    let registered = signer.register_bundle(&bundle, &session, team, false).await;
    registered.map_err(|e| package(&e))?;

    if !profiles_only {
        signer.sign_bundle(&bundle).await.map_err(|e| package(&e))?;
    }
    let app = App::new(
        bundle.bundle_dir().clone(),
        id.clone(),
        team.clone(),
        version,
        signer.provisioning_files.clone(),
        udid,
    )?;
    let transport = route.check().await.map_err(|_| Code::RouteUnconfirmed)?;
    let limit = match transport {
        "direct" => DIRECT_LIMIT,
        _ => RELAYED_LIMIT,
    };
    if !profiles_only && folder_bytes(&app.folder) > limit {
        return Err(Code::TooLargeForRoute);
    }
    // Signing takes a while, and the app may have been opened since.
    if waits && !profiles_only {
        deliver::not_in_use(device, &id).await?;
    }
    // An app something else changed meanwhile is looked at afresh by the next run.
    let now = device.installed(&id).await;
    if now.map_err(|_| Code::DeviceUnreachable)? != found {
        return Err(Code::Interrupted);
    }

    // The proof is on the disk before the device is asked for anything.
    let before = found.and_then(|app| app.copy);
    let (sent, copy) = match profiles_only {
        true => (&app.profiles[..], Copy::Is(before)),
        false => (&app.profiles[..1], Copy::After(before)),
    };
    proofs.confirmed = owned;
    proofs.pending = Some(app.proof(
        &request.app_id,
        request.options.digest(),
        udid,
        &certificate,
        sent,
        copy,
    ));
    keep(&proofs)?;
    if profiles_only {
        let result = deliver::send_profiles(device, &app, progress).await;
        if result == Err(Code::ProfileRefused) {
            // The next run signs and installs it again.
            let both = [&mut proofs.confirmed, &mut proofs.pending];
            both.into_iter()
                .flatten()
                .for_each(|p| p.certificate = None);
            keep(&proofs)?;
        }
        result?;
    } else {
        let result = deliver::install(device, &app, progress).await;
        if result.is_err_and(|code| code.status() != Status::Uncertain) {
            // Not installed, so it proves nothing about what may be put there later.
            proofs.pending = None;
            keep(&proofs)?;
        }
        result?;
    }
    progress.set(Step::Verify);
    let there = deliver::verify(device, &app, sent).await?;
    proofs.confirmed = proofs.pending.take().map(|sent| Proof {
        copy: Copy::Is(there.copy),
        ..sent
    });
    let _ = keep(&proofs); // the pending one proves it too
    Ok(Done {
        code: match request.action {
            Action::Install => Code::Installed,
            Action::Update => Code::Updated,
            Action::Refresh => Code::Refreshed,
        },
        expires: app.expires(),
        id: app.id,
    })
}

pub fn lock(dir: &Path) -> Run<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("execute.lock"))
        .map_err(|_| Code::InternalError)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Code::Busy),
        Err(_) => Err(Code::InternalError),
    }
}

async fn work(
    dir: &Path,
    request: &Path,
    ipa: &Path,
    get: impl Fn(&str) -> Option<String>,
    progress: &Progress,
) -> Run<Done> {
    let bytes = private_parent(request)
        .and_then(|(dir, name)| state::read_private(dir, name, REQUEST_LIMIT));
    let request = Request::parse(&bytes.map_err(|_| Code::InvalidRequest)?)?;
    let config = Config::read(get)?;
    request.signed_id(&config.team)?;
    let (udid, mut pairing) = state::load(dir).map_err(|_| Code::EnrollmentInvalid)?;
    let _held = lock(dir)?;
    sidelight_utils::remove_left_stages(); // a killed run's copies of an app
    let opened = open(ipa, &request)?;

    let way = tailnet::Route::open(dir, config.address)
        .await
        .map_err(route)?;
    let done = async {
        let tunnel = probe::handshake(&way, &mut pairing).await.map_err(route)?;
        let reported = probe::reported(&tunnel).await;
        probe::identity(&udid, reported.as_deref()).map_err(|_| Code::DeviceIdentityMismatch)?;
        let device = Device::away("".into(), &udid, tunnel).await;
        deliver(dir, &request, &config, opened, (&way, &device), progress).await
    }
    .await;
    let _ = way.stop().await;
    done
}

/// A file's private folder and its name there.
fn private_parent(file: &Path) -> Result<(&Path, &str)> {
    const NAMED: &str = "name files inside a private directory";
    let dir = file.parent().filter(|dir| !dir.as_os_str().is_empty());
    let name = file.file_name().and_then(|name| name.to_str());
    let (dir, name) = dir.zip(name).ok_or(NAMED)?;
    state::directory(dir)?;
    Ok((dir, name))
}

/// Runs the request and writes its answer to `result`, which mustn't exist yet. An error here means no answer was
/// written.
pub async fn run(dir: &Path, request: &Path, ipa: &Path, result: &Path) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let (folder, name) = private_parent(result)?;
    if result.symlink_metadata().is_ok() {
        return Err("the result file already exists");
    }
    let mut terminate = signal(SignalKind::terminate()).map_err(|_| "cannot handle termination")?;
    let mut hangup = signal(SignalKind::hangup()).map_err(|_| "cannot handle hangup")?;
    let progress = Progress::default();
    let get = |name: &str| std::env::var(name).ok();
    let outcome = tokio::select! {
        biased;
        _ = terminate.recv() => Err(progress.stopped(Code::Interrupted)),
        _ = hangup.recv() => Err(progress.stopped(Code::Interrupted)),
        _ = tokio::signal::ctrl_c() => Err(progress.stopped(Code::Interrupted)),
        done = tokio::time::timeout(TIME_LIMIT, work(dir, request, ipa, get, &progress)) =>
            done.unwrap_or_else(|_| Err(progress.stopped(Code::TimeLimit))),
    };
    let reply =
        serde_json::to_vec(&Reply::from(outcome)).map_err(|_| "could not write a result")?;
    state::write_once(folder, name, &reply)
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;

    const TEAM: &str = "ABCDE12345";

    fn request(action: &str, prior: Option<&str>) -> Value {
        let mut request = json!({
            "id": "job-1", "action": action, "appId": "a".repeat(64),
            "bundleId": "org.example.app", "version": "1.0", "build": "7",
        });
        if let Some(prior) = prior {
            request["installedBundleId"] = prior.into();
        }
        request
    }

    fn parse(value: &Value) -> Run<Request> {
        Request::parse(value.to_string().as_bytes())
    }

    #[test]
    fn requests_are_complete_and_exact() {
        let signed = "org.example.app.ABCDE12345";
        assert!(parse(&request("install", None)).is_ok());
        assert!(parse(&request("update", Some(signed))).is_ok());
        assert!(parse(&request("refresh", Some(signed))).is_ok());
        for (key, value) in [
            ("id", json!("../job")),
            ("action", json!("uninstall")),
            ("appId", json!("A".repeat(64))),
            ("appId", json!("a".repeat(63))),
            ("bundleId", json!("org/example")),
            ("bundleId", json!("")),
            ("version", json!("")),
            ("build", json!(7)),
            ("extra", json!("x")),
            ("installedBundleId", json!(signed)),
        ] {
            let mut wrong = request("install", None);
            wrong[key] = value;
            assert_eq!(parse(&wrong).err(), Some(Code::InvalidRequest), "{key}");
        }
        for action in ["update", "refresh"] {
            let missing = parse(&request(action, None));
            assert_eq!(missing.err(), Some(Code::InvalidRequest));
        }
    }

    #[test]
    fn only_named_safe_install_options_are_accepted() {
        let mut input = request("install", None);
        for options in [
            json!({"name": ""}),
            json!({"name": " My App"}),
            json!({"name": "a\nb"}),
            json!({"name": "x".repeat(61)}),
            json!({"name": 0}),
            json!({"stripAddons": "yes"}),
            json!({"removedAddons": ["../A.appex"]}),
            json!({"stripAddons": true, "removedAddons": ["A.appex"]}),
            json!({"fileSharing": 1}),
            json!({"tweaks": ["/etc/passwd"]}),
            json!({"customIdentifier": "example.other"}),
            json!({"mode": "None"}),
        ] {
            input["options"] = options;
            assert_eq!(parse(&input).err(), Some(Code::InvalidRequest));
        }
        input["options"] = json!({"name": "🍎".repeat(60)});
        assert!(parse(&input).is_ok());
        input["options"] = json!({"stripAddons": false});
        assert!(parse(&input).unwrap().options.digest().is_none());
    }

    #[test]
    fn an_app_is_followed_only_under_the_id_this_team_gives_it() {
        let signed = "org.example.app.ABCDE12345";
        let id = |value: &Value| parse(value).unwrap().signed_id(TEAM);
        assert_eq!(id(&request("install", None)).unwrap(), signed);
        assert_eq!(id(&request("refresh", Some(signed))).unwrap(), signed);
        let mut already = request("install", None);
        already["bundleId"] = signed.into();
        assert_eq!(id(&already).unwrap(), signed);
        for prior in ["org.example.app", "org.example.app.OTHER12345"] {
            assert_eq!(id(&request("update", Some(prior))), Err(Code::AppConflict));
        }
    }

    /// A library file that isn't an app anyone could run.
    fn ipa(file: &Path, platform: &str) -> String {
        ipa_with(file, platform, &[])
    }

    /// The same with these add-ons.
    fn ipa_with(file: &Path, platform: &str, addons: &[&str]) -> String {
        use std::io::Write;
        let info = plist::Dictionary::from_iter(
            [
                ("CFBundleIdentifier", "org.example.app"),
                ("CFBundleShortVersionString", "1.0"),
                ("CFBundleVersion", "7"),
                ("CFBundleExecutable", "App"),
                ("DTPlatformName", platform),
            ]
            .map(|(key, value)| (key.to_owned(), plist::Value::from(value))),
        );
        let mut xml = Vec::new();
        plist::Value::Dictionary(info)
            .to_writer_xml(&mut xml)
            .unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(file).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [("Info.plist", &xml[..]), ("App", b"not a program")] {
            zip.start_file(format!("Payload/App.app/{name}"), options)
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        for addon in addons {
            zip.start_file(format!("Payload/App.app/{addon}/Info.plist"), options)
                .unwrap();
            zip.write_all(&xml).unwrap();
        }
        zip.finish().unwrap();
        sha256(file).unwrap()
    }

    #[test]
    fn only_the_exact_library_file_is_opened() {
        let dir = scratch().unwrap();
        let file = dir.path().join("app.ipa");
        let mut wanted = request("install", None);
        wanted["appId"] = ipa(&file, "iphoneos").into();
        // The unpacked app is there only as long as its package.
        let open = |value: &Value| {
            let opened = super::open(&file, &parse(value).unwrap());
            opened.map(|(_package, bundle)| bundle.get_bundle_identifier())
        };
        assert_eq!(open(&wanted), Ok(Some("org.example.app".into())));
        for (key, value) in [
            ("appId", "a".repeat(64)),
            ("bundleId", "org.example.other".into()),
            ("version", "1.1".into()),
            ("build", "8".into()),
        ] {
            let mut other = wanted.clone();
            other[key] = value.into();
            assert_eq!(open(&other).err(), Some(Code::IpaMismatch), "{key}");
        }
        wanted["appId"] = ipa(&file, "appletvos").into();
        assert_eq!(open(&wanted).err(), Some(Code::IpaInvalid));
        std::fs::write(&file, "not an archive").unwrap();
        assert_eq!(open(&wanted).err(), Some(Code::IpaInvalid));
    }

    #[test]
    fn leaving_out_addons_needs_the_list_of_all() {
        let ask = |action: &str, options: Value, expected: Option<Value>| {
            let prior = (action != "install").then_some("org.example.app.ABCDE12345");
            let mut asked = request(action, prior);
            asked["options"] = options;
            if let Some(expected) = expected {
                asked["expectedAddons"] = expected;
            }
            parse(&asked).map(|request| request.options.digest())
        };
        let chosen = || json!({"removedAddons": ["A.appex"]});
        let refused = Err(Code::InvalidRequest);
        for action in ["install", "update", "refresh"] {
            assert_eq!(ask(action, chosen(), None), refused);
            assert_eq!(ask(action, chosen(), Some(Value::Null)), refused);
            for bad in [json!(["B.appex", "A.appex"]), json!(["../A.appex"])] {
                assert_eq!(ask(action, chosen(), Some(bad)), refused);
            }
            let both = ask(action, chosen(), Some(json!(["A.appex", "B.appex"])));
            let one = ask(action, chosen(), Some(json!(["A.appex"])));
            assert!(one.is_ok());
            assert_eq!(one, both, "the list is no part of the choice");
            assert_eq!(ask(action, json!({}), None), Ok(None));
            // An add-on that isn't there: only a later version may have dropped it.
            for without in [json!([]), json!(["B.appex"])] {
                let asked = ask(action, chosen(), Some(without));
                assert_eq!(
                    asked,
                    if action == "install" {
                        refused.clone()
                    } else {
                        one.clone()
                    }
                );
            }
        }
    }

    #[test]
    fn a_file_whose_addons_read_differently_is_refused() {
        let dir = scratch().unwrap();
        let file = dir.path().join("app.ipa");
        let mut asked = request("update", Some("org.example.app.ABCDE12345"));
        asked["options"] = json!({"removedAddons": ["Café.appex"]});
        let open = |asked: &Value| {
            super::open(&file, &parse(asked).unwrap())
                .map(|(_package, bundle)| sidelight_utils::addons::folders(bundle.bundle_dir()))
        };
        let there = ["PlugIns/B.appex", "PlugIns/Café.appex", "Watch/C.app"];
        asked["appId"] = ipa_with(&file, "iphoneos", &there).into();
        let all = ["B.appex", "Café.appex", "Watch/C.app"];
        asked["expectedAddons"] = json!(all);
        assert_eq!(open(&asked), Ok(all.map(str::to_owned).to_vec()));
        for other in [
            json!([]),
            json!(["B.appex", "Café.appex"]),
            json!(["B.appex", "Café.appex", "D.appex", "Watch/C.app"]),
            json!(["B.appex", "Cafe\u{301}.appex", "Watch/C.app"]),
        ] {
            asked["expectedAddons"] = other;
            assert_eq!(open(&asked), Err(Code::IpaMismatch));
        }

        // Without the mark that its names are UTF-8, the zip's "é" is read as two other letters.
        let mut bytes = std::fs::read(&file).unwrap();
        for (header, flags) in [(b"PK\x03\x04", 7), (b"PK\x01\x02", 9)] {
            for at in 0..bytes.len() - 46 {
                if bytes[at..].starts_with(header) {
                    bytes[at + flags] &= !0x08;
                }
            }
        }
        std::fs::write(&file, bytes).unwrap();
        asked["appId"] = sha256(&file).unwrap().into();
        asked["expectedAddons"] = json!(all);
        assert_eq!(open(&asked), Err(Code::IpaMismatch));
        let mut unchosen = asked.clone();
        unchosen["options"] = json!({});
        unchosen.as_object_mut().unwrap().remove("expectedAddons");
        let read = open(&unchosen).unwrap();
        assert!(read.contains(&"Caf├⌐.appex".to_owned()), "{read:?}");

        // A later version that dropped it still goes on.
        asked["appId"] = ipa_with(&file, "iphoneos", &["PlugIns/B.appex"]).into();
        asked["expectedAddons"] = json!(["B.appex"]);
        assert_eq!(open(&asked), Ok(vec!["B.appex".to_owned()]));
        asked["appId"] = ipa(&file, "iphoneos").into();
        asked["expectedAddons"] = json!([]);
        assert_eq!(open(&asked), Ok(vec![]));
    }

    #[test]
    fn settings_have_no_defaults() {
        let all = [
            ("SIDELIGHT_ALLOW_DEVICE_WRITES", "1"),
            ("SIDELIGHT_DEVICE_ADDRESS", "100.70.0.2"),
            ("SIDELIGHT_TEAM_ID", TEAM),
            ("XDG_CONFIG_HOME", "/state/config"),
        ];
        let read = |change: Option<(&str, Option<&str>)>| {
            Config::read(|name| {
                if let Some((changed, value)) = change
                    && changed == name
                {
                    return value.map(str::to_owned);
                }
                let found = all.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| value.to_string())
            })
        };
        let config = read(None).unwrap();
        assert_eq!(config.data, Path::new("/state/config/Sidelight"));
        assert!(!config.new_certificate);
        let consent = read(Some(("SIDELIGHT_ALLOW_NEW_CERTIFICATE", Some("1"))));
        assert!(consent.unwrap().new_certificate);
        for value in [None, Some("true"), Some("0")] {
            let refused = read(Some(("SIDELIGHT_ALLOW_DEVICE_WRITES", value)));
            assert_eq!(refused.err(), Some(Code::WritesNotAllowed));
        }
        for (name, value) in [
            ("SIDELIGHT_DEVICE_ADDRESS", None),
            ("SIDELIGHT_DEVICE_ADDRESS", Some("ipad.example")),
            ("SIDELIGHT_TEAM_ID", None),
            ("SIDELIGHT_TEAM_ID", Some("../../keys")),
            ("XDG_CONFIG_HOME", None),
            ("XDG_CONFIG_HOME", Some("config")),
        ] {
            assert_eq!(read(Some((name, value))).err(), Some(Code::NotConfigured));
        }
    }

    #[test]
    fn answers_hold_a_status_a_code_and_details_only_on_success() {
        let done = Done {
            code: Code::Refreshed,
            expires: "2027-01-01T00:00:00Z".into(),
            id: "org.example.app.ABCDE12345".into(),
        };
        assert_eq!(
            serde_json::to_value(Reply::from(Ok(done))).unwrap(),
            json!({"status": "succeeded", "code": "refreshed",
                "expiresAt": "2027-01-01T00:00:00Z",
                "installedBundleId": "org.example.app.ABCDE12345"})
        );
        for (code, status, name) in [
            (Code::AppConflict, "needs_attention", "app_conflict"),
            (Code::DeviceUnreachable, "retry", "device_unreachable"),
            (Code::AppInUse, "retry", "app_in_use"),
            (Code::UseUnconfirmed, "retry", "use_unconfirmed"),
            (Code::InstallUnconfirmed, "uncertain", "install_unconfirmed"),
        ] {
            assert_eq!(
                serde_json::to_value(Reply::from(Err(code))).unwrap(),
                json!({"status": status, "code": name})
            );
        }
    }

    #[test]
    fn apples_answers_are_told_from_no_answer() {
        let answer = |result_code, http_code| sidelight_core::Error::DeveloperApi {
            url: "https://example.com".into(),
            result_code,
            http_code,
            message: "private words".into(),
        };
        assert_eq!(apple(&answer(1100, Some(200))), Code::SignInRequired);
        assert_eq!(apple(&answer(9120, Some(200))), Code::AppleRefused);
        assert_eq!(apple(&answer(1, Some(503))), Code::AppleUnavailable);
        let dropped = sidelight_core::Error::DeveloperSessionRequestFailed;
        assert_eq!(apple(&dropped), Code::AppleUnavailable);
        assert_eq!(route(probe::REFUSED), Code::PairingRefused);
        assert_eq!(route(tailnet::CHANGED), Code::EnrollmentInvalid);
        assert_eq!(route("device is offline"), Code::DeviceUnreachable);
    }

    /// The other half, that the desktop app revokes only certificates with its own name (`AltStore`), is tested in
    /// `sidelight_core`'s certificate tests.
    #[test]
    fn the_server_and_the_desktop_app_leave_each_others_certificates_alone() {
        let named = |machine: Option<&str>| Cert {
            name: "Apple Development".into(),
            certificate_id: "C1".into(),
            serial_number: "S1".into(),
            status: "Issued".into(),
            status_code: 1.into(),
            expiration_date: plist::Date::from_xml_format("2999-01-01T00:00:00Z").unwrap(),
            certificate_platform: None,
            cert_type: None,
            cert_content: None,
            machine_id: None,
            machine_name: machine.map(str::to_owned),
        };
        assert!(servers(&named(Some("Sidelight Server"))));
        for other in [Some("AltStore"), Some("A Mac"), None] {
            assert!(!servers(&named(other)));
        }
        // At Apple's limit nothing goes, not even the server's own.
        assert!(!NeverRevoke.revoke_own(&named(Some(MACHINE_NAME))));
        assert_eq!(NeverRevoke.revoke_other(&[named(Some("AltStore"))]), None);
    }

    fn proof(request: &Request) -> Proof {
        Proof {
            ipa: request.app_id.clone(),
            options_digest: request.options.digest(),
            team: TEAM.into(),
            device: "ipad".into(),
            signed_as: "ABCDE12345.org.example.app.ABCDE12345".into(),
            version: request.version(),
            certificate: Some("01".into()),
            profiles: vec![hex(Sha256::digest(b"profile"))],
            expires: "2999-01-01T00:00:00Z".into(),
            copy: Copy::After(None),
        }
    }

    #[test]
    fn a_lost_install_is_answered_only_for_the_very_same_file() {
        let request = parse(&request("install", None)).unwrap();
        let id = request.signed_id(TEAM).unwrap();
        let ask = |proof: Option<&Proof>| recovered(&request, &id, proof);
        let good = proof(&request);
        let done = ask(Some(&good)).unwrap();
        assert_eq!(
            (done.code, done.id.as_str()),
            (Code::Installed, id.as_str())
        );
        assert_eq!(done.expires, "2999-01-01T00:00:00Z");
        assert_eq!(ask(None).err(), Some(Code::AppConflict));
        for change in [
            |p: &mut Proof| p.ipa = "b".repeat(64),
            |p: &mut Proof| p.version.build = "8".into(),
            |p: &mut Proof| p.expires = "2020-01-01T00:00:00Z".into(),
        ] {
            let mut wrong = good.clone();
            change(&mut wrong);
            assert_eq!(ask(Some(&wrong)).err(), Some(Code::AppConflict));
        }
    }

    #[test]
    fn recovery_and_renewals_require_the_same_install_options() {
        let mut install = request("install", None);
        install["options"] = json!({"stripAddons": true, "name": "My App"});
        let first = parse(&install).unwrap();
        let id = first.signed_id(TEAM).unwrap();
        let mut kept = proof(&first);
        kept.copy = Copy::Is(Some("1 /a".into()));
        assert_eq!(kept.options_digest.as_ref().unwrap().len(), 64);
        for added in [
            json!({"name": "My App", "removedAddons": ["A.appex"]}),
            json!({"name": "My App", "stripAddons": true, "singleProfile": true}),
        ] {
            let mut other = install.clone();
            other["options"] = added;
            other["expectedAddons"] = json!(["A.appex"]);
            let other = parse(&other).unwrap();
            let answer = recovered(&other, &id, Some(&kept));
            assert_eq!(answer.err(), Some(Code::AppConflict));
        }
        assert!(recovered(&first, &id, Some(&kept)).is_ok());
        install["options"] = json!({"stripAddons": true, "name": "Other"});
        assert_eq!(
            recovered(&parse(&install).unwrap(), &id, Some(&kept)).err(),
            Some(Code::AppConflict)
        );
        let app = Installed {
            team: Some(TEAM.into()),
            signed_as: kept.signed_as.clone(),
            version: kept.version.clone(),
            copy: Some("1 /a".into()),
        };
        let proofs = Proofs {
            confirmed: Some(kept.clone()),
            pending: None,
        };
        for action in ["refresh", "update"] {
            let mut next = request(action, Some(&id));
            next["automatic"] = true.into();
            let ours_now = |req: &Value, current: Option<&Proof>| {
                ours(&parse(req).unwrap(), &app, &proofs, current, "ipad", TEAM)
            };
            for held in [None, Some(&kept)] {
                next["options"] = json!({});
                assert!(ours_now(&next, held).is_none());
                next["options"] = json!({"name": "My App", "stripAddons": true});
                assert_eq!(ours_now(&next, held).as_ref(), Some(&kept));
            }
        }
    }

    #[test]
    fn only_a_refresh_or_an_update_can_be_automatic() {
        let prior = Some("org.example.app.ABCDE12345");
        assert!(!parse(&request("refresh", prior)).unwrap().automatic);
        for (action, prior, valid) in [
            ("refresh", prior, true),
            ("update", prior, true),
            ("install", None, false),
        ] {
            let mut request = request(action, prior);
            request["automatic"] = false.into();
            assert!(parse(&request).is_ok());
            request["automatic"] = true.into();
            assert_eq!(parse(&request).is_ok(), valid, "{action}");
        }
        let mut words = request("refresh", prior);
        words["automatic"] = "yes".into();
        assert!(parse(&words).is_err());
    }

    /// A desktop with the same team may have put the same version there again.
    #[test]
    fn the_schedule_never_replaces_a_changed_copy() {
        let mut asked = request("refresh", Some("org.example.app.ABCDE12345"));
        let by_hand = parse(&asked).unwrap();
        asked["automatic"] = true.into();
        let scheduled = parse(&asked).unwrap();
        let first = Some("1 /a".to_owned());
        let mut kept = proof(&by_hand);
        kept.copy = Copy::Is(first.clone());
        kept.expires = "2020-01-01T00:00:00Z".into(); // ended, and no longer held
        let mut proofs = Proofs {
            confirmed: Some(kept.clone()),
            pending: None,
        };
        let there = |copy: Option<&str>| Installed {
            team: Some(TEAM.into()),
            signed_as: kept.signed_as.clone(),
            version: kept.version.clone(),
            copy: copy.map(str::to_owned),
        };
        let answer = |request: &Request, proofs: &Proofs, app: Installed, proof: Option<&Proof>| {
            let ours = ours(request, &app, proofs, proof, "ipad", TEAM);
            deliver::allowed(
                request.action,
                request.automatic,
                Some(&app),
                ours.is_some(),
                TEAM,
                &request.version(),
            )
        };
        assert_eq!(
            answer(&scheduled, &proofs, there(Some("1 /a")), None),
            Ok(())
        );
        for changed in [Some("2 /b"), None] {
            let app = there(changed);
            let refused = answer(&scheduled, &proofs, app.clone(), None);
            assert_eq!(refused, Err(Code::AppConflict));
            assert_eq!(answer(&by_hand, &proofs, app, None), Ok(()));
        }
        let unknown = Proofs {
            confirmed: Some(Proof {
                copy: Copy::Is(None),
                ..kept.clone()
            }),
            pending: None,
        };
        for evidence in [None, Some(&kept)] {
            let refused = answer(&scheduled, &unknown, there(None), evidence);
            assert_eq!(refused, Err(Code::AppConflict));
            assert_eq!(answer(&by_hand, &unknown, there(None), evidence), Ok(()));
        }
        // The server's own lost reinstall: automatic only while its profile proves it.
        proofs.pending = Some(Proof {
            copy: Copy::After(first),
            ..kept.clone()
        });
        let app = there(Some("2 /b"));
        assert_eq!(
            answer(&scheduled, &proofs, app.clone(), Some(&kept)),
            Ok(())
        );
        let unproved = answer(&scheduled, &proofs, app, None);
        assert_eq!(unproved, Err(Code::AppConflict));
    }

    /// A device that can only be read.
    struct ReadOnly {
        app: Option<Installed>,
        lost: bool,
    }

    impl Ipad for ReadOnly {
        async fn installed(&self, _: &str) -> std::result::Result<Option<Installed>, Error> {
            Ok(self.app.clone())
        }
        async fn profiles(&self) -> std::result::Result<Vec<Vec<u8>>, Error> {
            match self.lost {
                true => Err(Error::Other("lost".into())),
                false => Ok(vec![b"profile".to_vec()]),
            }
        }
        async fn send_profile(
            &self,
            _: &sidelight_core::MobileProvision,
        ) -> std::result::Result<(), Error> {
            panic!("wrote a profile")
        }
        async fn in_use(&self, _: &str) -> std::result::Result<Option<bool>, Error> {
            panic!("asked whether an app is in use")
        }
        async fn install(
            &self,
            _: &Path,
            _: impl Fn() + Clone + Send + 'static,
        ) -> std::result::Result<(), Error> {
            panic!("installed an app")
        }
    }

    #[tokio::test]
    async fn looking_finds_the_servers_own_app_and_never_guesses() {
        let request = parse(&request("install", None)).unwrap();
        let sent = proof(&request);
        let proofs = Proofs {
            confirmed: None,
            pending: Some(sent.clone()),
        };
        let mut ipad = ReadOnly {
            app: Some(Installed {
                team: Some(TEAM.into()),
                signed_as: sent.signed_as.clone(),
                version: sent.version.clone(),
                copy: Some("1 /a".into()),
            }),
            lost: false,
        };
        let (app, found) = look(&ipad, &proofs, "id", "ipad", TEAM).await.unwrap();
        assert_eq!(app, ipad.app);
        assert!(recovered(&request, "id", found.as_ref()).is_ok());
        // A desktop's copy, with nothing kept about it here.
        let none = look(&ipad, &Proofs::default(), "id", "ipad", TEAM).await;
        assert_eq!(none.unwrap(), (ipad.app.clone(), None));
        ipad.lost = true;
        let lost = look(&ipad, &proofs, "id", "ipad", TEAM).await;
        assert_eq!(lost, Err(Code::DeviceUnreachable));
        ipad.app = None;
        let gone = look(&ipad, &proofs, "id", "ipad", TEAM).await;
        assert_eq!(gone, Ok((None, None)));
    }

    #[test]
    fn one_run_at_a_time() {
        let dir = scratch().unwrap();
        let held = lock(dir.path()).unwrap();
        assert_eq!(lock(dir.path()).err(), Some(Code::Busy));
        drop(held);
        assert!(lock(dir.path()).is_ok());
    }

    #[tokio::test]
    async fn a_run_that_cannot_start_still_answers_once() {
        let dir = scratch().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("request"), request("install", None).to_string()).unwrap();
        let private = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path("request"), private).unwrap();
        let state = path("missing");
        // Device writes aren't allowed in the test's environment.
        let run = async || run(&state, &path("request"), &path("ipa"), &path("result")).await;
        run().await.unwrap();
        let written: Value =
            serde_json::from_slice(&std::fs::read(path("result")).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"status": "needs_attention", "code": "writes_not_allowed"})
        );
        assert!(run().await.is_err(), "an earlier answer is never replaced");
    }
}
