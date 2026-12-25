//! What a run writes to the iPad, and how it is checked afterwards. One write per run: once a request may have
//! reached the iPad, a lost answer is reported as uncertain and never sent again.
use super::execute::{Action, Code};
use super::proof::{Copy, Proof, hex};
use idevice::{IdeviceError, services::installation_proxy::InstallationProxyError};
use plist::{Dictionary, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sidelight_core::MobileProvision;
use sidelight_utils::{Device, Error, signing_blocked};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

type Run<T> = Result<T, Code>;

const LABEL: &str = "sidelight-enroll";

/// The step a run is in, so one that is stopped knows whether something may have been written.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Step {
    /// Nothing asked for that can't safely be asked for again.
    Safe,
    Certificate,
    Install,
    Profile,
    Verify,
}

#[derive(Clone, Default)]
pub struct Progress(Arc<AtomicU8>);

impl Progress {
    pub fn set(&self, step: Step) {
        self.0.store(step as u8, Ordering::SeqCst);
    }

    pub fn step(&self) -> Step {
        use Step::*;
        let all = [Safe, Certificate, Install, Profile, Verify];
        all[self.0.load(Ordering::SeqCst) as usize]
    }

    /// What a run that stops now has to say: `safe` when nothing may have been written.
    pub fn stopped(&self, safe: Code) -> Code {
        match self.step() {
            Step::Safe => safe,
            Step::Certificate => Code::CertificateUnconfirmed,
            Step::Install => Code::InstallUnconfirmed,
            Step::Profile => Code::ProfileUnconfirmed,
            Step::Verify => Code::VerificationFailed,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Version {
    pub short: String,
    pub build: String,
}

impl Version {
    /// As the library names it: an app without a short version goes by its build.
    pub fn new(short: String, build: String) -> Self {
        let short = if short.is_empty() {
            build.clone()
        } else {
            short
        };
        Self { short, build }
    }
}

/// The iPad's own account of an app on it.
#[derive(Clone, PartialEq, Debug)]
pub struct Installed {
    pub team: Option<String>,
    /// Its App ID, with the prefix.
    pub signed_as: String,
    pub version: Version,
    /// Its install number and folder, which change with every install.
    pub copy: Option<String>,
}

impl Installed {
    fn of(info: &Dictionary) -> Self {
        let text = |info: &Dictionary, key| Some(info.get(key)?.as_string()?.to_owned());
        let entitlements = info.get("Entitlements").and_then(Value::as_dictionary);
        let entitled = |key| entitlements.and_then(|e| text(e, key));
        let number = info
            .get("SequenceNumber")
            .and_then(Value::as_unsigned_integer);
        let own = |key| text(info, key).unwrap_or_default();
        Self {
            team: entitled("com.apple.developer.team-identifier"),
            signed_as: entitled("application-identifier").unwrap_or_default(),
            version: Version::new(own("CFBundleShortVersionString"), own("CFBundleVersion")),
            copy: number
                .zip(text(info, "Path"))
                .map(|(number, path)| format!("{number} {path}")),
        }
    }
}

/// The iPad as a run uses it, so the tests can stand in for one.
pub trait Ipad {
    async fn installed(&self, id: &str) -> Result<Option<Installed>, Error>;
    async fn profiles(&self) -> Result<Vec<Vec<u8>>, Error>;
    async fn send_profile(&self, profile: &MobileProvision) -> Result<(), Error>;
    /// Sends the whole app and installs it, `sent` called before the iPad is asked to install.
    async fn install(
        &self,
        app: &Path,
        sent: impl Fn() + Clone + Send + 'static,
    ) -> Result<(), Error>;
}

impl Ipad for Device {
    async fn installed(&self, id: &str) -> Result<Option<Installed>, Error> {
        let mut service = self.link(LABEL)?.installation_proxy().await?;
        let mut found = service
            .get_apps(Some("User"), Some(vec![id.into()]))
            .await?;
        let app = found.remove(id);
        Ok(app
            .as_ref()
            .and_then(Value::as_dictionary)
            .map(Installed::of))
    }

    async fn profiles(&self) -> Result<Vec<Vec<u8>>, Error> {
        let mut service = self.link(LABEL)?.misagent().await?;
        Ok(service.copy_all().await?)
    }

    async fn send_profile(&self, profile: &MobileProvision) -> Result<(), Error> {
        self.install_profile(profile).await
    }

    async fn install(
        &self,
        app: &Path,
        sent: impl Fn() + Clone + Send + 'static,
    ) -> Result<(), Error> {
        // Sending takes the first 50 percent; the request to install follows it.
        self.install_app(&app.to_owned(), move |percent| {
            if percent >= 50 {
                sent();
            }
            async {}
        })
        .await
    }
}

/// A signed app ready to go.
pub struct App {
    pub folder: PathBuf,
    /// Its bundle ID as signed.
    pub id: String,
    pub team: String,
    pub version: Version,
    /// Its own profile first, then its extensions'.
    pub profiles: Vec<MobileProvision>,
}

impl App {
    /// The app's own profile put first, every one checked to be this team's and to allow the iPad.
    pub fn new(
        folder: PathBuf,
        id: String,
        team: String,
        version: Version,
        mut profiles: Vec<MobileProvision>,
        udid: &str,
    ) -> Run<Self> {
        let own = profiles
            .iter()
            .position(|p| p.fits(&id))
            .ok_or(Code::AppleRefused)?;
        profiles.swap(0, own);
        let now = std::time::SystemTime::now();
        let usable = |p: &MobileProvision| {
            p.team() == Some(team.as_str()) && p.lists(udid) && p.expires() > now
        };
        if !profiles.iter().all(usable) {
            return Err(Code::AppleRefused);
        }
        Ok(Self {
            folder,
            id,
            team,
            version,
            profiles,
        })
    }

    /// The proof of a write about to be made: the iPad then holds `sent`, for the copy that `copy` tells.
    pub fn proof(
        &self,
        ipa: &str,
        device: &str,
        certificate: &str,
        sent: &[MobileProvision],
        copy: Copy,
    ) -> Proof {
        let profiles = sent.iter().map(|p| hex(Sha256::digest(&p.data)));
        Proof {
            ipa: ipa.into(),
            team: self.team.clone(),
            device: device.into(),
            signed_as: self.signed_as(),
            version: self.version.clone(),
            certificate: Some(certificate.into()),
            profiles: profiles.collect(),
            expires: self.expires(),
            copy,
        }
    }

    fn signed_as(&self) -> String {
        self.profiles[0].signed_as(&self.id).unwrap_or_default()
    }

    /// When the first of its profiles ends, as RFC 3339 in UTC.
    pub fn expires(&self) -> String {
        let first = self.profiles.iter().min_by_key(|p| p.expires());
        first.map_or_else(String::new, |p| p.expiration_date().to_xml_format())
    }
}

/// Whether `action` may go ahead with what is on the iPad now. Nothing is ever put over another team's app, nor
/// over one that isn't `ours`: put there by this server.
pub fn allowed(
    action: Action,
    found: Option<&Installed>,
    ours: bool,
    team: &str,
    version: &Version,
) -> Run<()> {
    match (action, found) {
        (Action::Install, None) => Ok(()),
        (Action::Install, Some(_)) => Err(Code::AppConflict),
        (_, None) => Err(Code::AppMissing),
        (_, Some(app)) if app.team.as_deref() != Some(team) => Err(Code::AppConflict),
        (Action::Refresh, Some(app)) if app.version != *version => Err(Code::VersionMismatch),
        _ if !ours => Err(Code::AppConflict),
        _ => Ok(()),
    }
}

/// The iPad answered that it didn't install the app, as against no answer.
fn refused(error: &Error) -> bool {
    matches!(
        error,
        Error::Idevice(
            IdeviceError::InstallationProxy(InstallationProxyError::OperationFailed(_))
                | IdeviceError::ApplicationVerificationFailed(_)
                | IdeviceError::UnknownErrorType(_)
        )
    )
}

pub async fn install(ipad: &impl Ipad, app: &App, progress: &Progress) -> Run<()> {
    let asked = progress.clone();
    let result = ipad
        .install(&app.folder, move || asked.set(Step::Install))
        .await;
    result.map_err(|e| {
        if signing_blocked(&e.to_string()) {
            Code::SigningBlocked
        } else if refused(&e) {
            Code::InstallRefused
        } else {
            progress.stopped(Code::DeviceUnreachable)
        }
    })
}

/// New profiles for the copy already there.
pub async fn send_profiles(ipad: &impl Ipad, app: &App, progress: &Progress) -> Run<()> {
    // A service that can't be reached is found here, where trying again is still safe.
    ipad.profiles().await.map_err(|_| Code::DeviceUnreachable)?;
    progress.set(Step::Profile);
    for profile in &app.profiles {
        ipad.send_profile(profile).await.map_err(|e| {
            let words = e.to_string();
            if signing_blocked(&words) {
                Code::SigningBlocked
            } else if words.contains("the device refused the new profile") {
                Code::ProfileRefused
            } else {
                Code::ProfileUnconfirmed
            }
        })?;
    }
    Ok(())
}

/// Reads back from the iPad that `app` is there as signed, with `profiles`. Only reads, so asked again if it fails.
pub async fn verify(ipad: &impl Ipad, app: &App, profiles: &[MobileProvision]) -> Run<Installed> {
    let expected = app.signed_as();
    for wait in [0, 2, 5] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let Ok(Some(found)) = ipad.installed(&app.id).await else {
            continue;
        };
        if found.team.as_deref() != Some(&app.team)
            || found.signed_as != expected
            || found.version != app.version
        {
            continue;
        }
        let Ok(there) = ipad.profiles().await else {
            continue;
        };
        if profiles.iter().all(|p| there.contains(&p.data)) {
            return Ok(found);
        }
    }
    Err(Code::VerificationFailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const ID: &str = "org.example.app.ABCDE12345";
    const TEAM: &str = "ABCDE12345";
    const UDID: &str = "00000000-1111111111111111";

    /// An unsigned stand-in for a profile.
    fn profile(id: &str, uuid: &str, ends: &str) -> MobileProvision {
        profile_of(id, uuid, ends, TEAM, UDID)
    }

    fn profile_of(id: &str, uuid: &str, ends: &str, team: &str, udid: &str) -> MobileProvision {
        let entitlements = Dictionary::from_iter([
            (
                "application-identifier".to_owned(),
                Value::from(format!("{TEAM}.{id}")),
            ),
            (
                "com.apple.developer.team-identifier".to_owned(),
                Value::from(team),
            ),
        ]);
        let plist = Dictionary::from_iter([
            ("UUID".to_owned(), Value::from(uuid)),
            ("TeamIdentifier".to_owned(), Value::Array(vec![team.into()])),
            (
                "ProvisionedDevices".to_owned(),
                Value::Array(vec![udid.into()]),
            ),
            (
                "ExpirationDate".to_owned(),
                Value::Date(plist::Date::from_xml_format(ends).unwrap()),
            ),
            ("Entitlements".to_owned(), Value::Dictionary(entitlements)),
        ]);
        let mut data = Vec::new();
        Value::Dictionary(plist).to_writer_xml(&mut data).unwrap();
        MobileProvision::load_with_bytes(data).unwrap()
    }

    fn version(build: &str) -> Version {
        Version::new("1.0".into(), build.into())
    }

    fn app() -> App {
        let profiles = vec![
            profile(&format!("{ID}.widget"), "widget", "2999-01-02T00:00:00Z"),
            profile(ID, "main", "2999-01-03T00:00:00Z"),
        ];
        App::new(
            "App.app".into(),
            ID.into(),
            TEAM.into(),
            version("7"),
            profiles,
            UDID,
        )
        .unwrap()
    }

    fn there(team: &str, build: &str) -> Installed {
        Installed {
            team: Some(team.into()),
            signed_as: format!("{TEAM}.{ID}"),
            version: version(build),
            copy: Some("1 /a".into()),
        }
    }

    fn lost() -> Error {
        Error::Io(std::io::ErrorKind::ConnectionReset.into())
    }

    /// An iPad that answers as told, counting what it is asked to write.
    #[derive(Default)]
    struct Fake {
        app: RefCell<Option<Installed>>,
        held: RefCell<Vec<Vec<u8>>>,
        reads_fail: Cell<bool>,
        asked: Cell<bool>,
        error: RefCell<Option<Error>>,
        writes: Cell<usize>,
    }

    impl Ipad for Fake {
        async fn installed(&self, id: &str) -> Result<Option<Installed>, Error> {
            assert_eq!(id, ID);
            match self.reads_fail.get() {
                true => Err(lost()),
                false => Ok(self.app.borrow().clone()),
            }
        }
        async fn profiles(&self) -> Result<Vec<Vec<u8>>, Error> {
            match self.reads_fail.get() {
                true => Err(lost()),
                false => Ok(self.held.borrow().clone()),
            }
        }
        async fn send_profile(&self, profile: &MobileProvision) -> Result<(), Error> {
            self.writes.set(self.writes.get() + 1);
            if let Some(e) = self.error.take() {
                return Err(e);
            }
            self.held.borrow_mut().push(profile.data.clone());
            Ok(())
        }
        async fn install(
            &self,
            _: &Path,
            sent: impl Fn() + Clone + Send + 'static,
        ) -> Result<(), Error> {
            self.writes.set(self.writes.get() + 1);
            if self.asked.get() {
                sent();
            }
            self.error.take().map_or(Ok(()), Err)
        }
    }

    #[test]
    fn only_this_teams_own_copy_is_replaced() {
        use Action::*;
        let ask = |action, found: Option<Installed>| {
            allowed(action, found.as_ref(), true, TEAM, &version("7"))
        };
        assert_eq!(ask(Install, None), Ok(()));
        assert_eq!(ask(Update, None), Err(Code::AppMissing));
        assert_eq!(ask(Refresh, None), Err(Code::AppMissing));
        let same = || Some(there(TEAM, "7"));
        assert_eq!(ask(Install, same()), Err(Code::AppConflict));
        assert_eq!(ask(Update, same()), Ok(()));
        assert_eq!(ask(Refresh, same()), Ok(()));
        let older = || Some(there(TEAM, "6"));
        assert_eq!(ask(Update, older()), Ok(()));
        assert_eq!(ask(Refresh, older()), Err(Code::VersionMismatch));
        for action in [Update, Refresh] {
            let theirs = allowed(action, same().as_ref(), false, TEAM, &version("7"));
            assert_eq!(theirs, Err(Code::AppConflict));
        }
        let mut unknown = there(TEAM, "7");
        unknown.team = None;
        for foreign in [there("OTHER12345", "7"), unknown] {
            for action in [Install, Update, Refresh] {
                assert_eq!(ask(action, Some(foreign.clone())), Err(Code::AppConflict));
            }
        }
    }

    #[test]
    fn an_app_is_read_as_the_ipad_tells_of_it() {
        let entitlements = Dictionary::from_iter(
            [
                ("application-identifier", format!("{TEAM}.{ID}")),
                ("com.apple.developer.team-identifier", TEAM.into()),
            ]
            .map(|(key, value)| (key.to_owned(), Value::from(value))),
        );
        let info = Dictionary::from_iter(
            [
                ("CFBundleShortVersionString", "1.0".into()),
                ("CFBundleVersion", "7".into()),
                ("SequenceNumber", Value::Integer(1.into())),
                ("Path", "/a".into()),
                ("Entitlements", Value::Dictionary(entitlements)),
            ]
            .map(|(key, value)| (key.to_owned(), value)),
        );
        assert_eq!(Installed::of(&info), there(TEAM, "7"));
        let bare = Installed::of(&Dictionary::new());
        assert_eq!((bare.team, bare.copy), (None, None));
    }

    #[tokio::test]
    async fn an_install_is_sent_once_and_a_lost_answer_is_uncertain() {
        let failed = |text: &str| {
            Error::Idevice(InstallationProxyError::OperationFailed(text.into()).into())
        };
        for (asked, error, code) in [
            (false, lost(), Code::DeviceUnreachable),
            (true, lost(), Code::InstallUnconfirmed),
            (true, failed("no"), Code::InstallRefused),
            (true, failed("0xe8008024"), Code::SigningBlocked),
        ] {
            let ipad = Fake::default();
            ipad.asked.set(asked);
            *ipad.error.borrow_mut() = Some(error);
            let result = install(&ipad, &app(), &Progress::default()).await;
            assert_eq!(result, Err(code));
            assert_eq!(ipad.writes.get(), 1);
        }
    }

    #[tokio::test]
    async fn profiles_stop_at_the_first_failure() {
        let refusal = |code| {
            Error::Other(format!(
                "the device refused the new profile (misagent {code}, 0x0)"
            ))
        };
        for (error, code) in [
            (lost(), Code::ProfileUnconfirmed),
            (refusal("-1"), Code::ProfileRefused),
            (refusal("-402620380"), Code::SigningBlocked),
        ] {
            let ipad = Fake::default();
            *ipad.error.borrow_mut() = Some(error);
            let result = send_profiles(&ipad, &app(), &Progress::default()).await;
            assert_eq!(result, Err(code));
            assert_eq!(ipad.writes.get(), 1);
        }
        let ipad = Fake::default();
        ipad.reads_fail.set(true);
        let progress = Progress::default();
        let result = send_profiles(&ipad, &app(), &progress).await;
        assert_eq!(result, Err(Code::DeviceUnreachable));
        assert_eq!((ipad.writes.get(), progress.step()), (0, Step::Safe));
    }

    #[tokio::test(start_paused = true)]
    async fn success_needs_the_identity_the_version_and_the_profile() {
        let app = app();
        let own = &app.profiles[..1];
        let ipad = Fake::default();
        let no = Err(Code::VerificationFailed);
        assert_eq!(verify(&ipad, &app, own).await, no);
        *ipad.app.borrow_mut() = Some(there(TEAM, "7"));
        assert_eq!(verify(&ipad, &app, own).await, no);
        ipad.held.borrow_mut().push(own[0].data.clone());
        assert_eq!(verify(&ipad, &app, own).await, Ok(there(TEAM, "7")));
        assert_eq!(verify(&ipad, &app, &app.profiles).await, no);

        let mut other_id = there(TEAM, "7");
        other_id.signed_as = format!("{TEAM}.org.example.other");
        for wrong in [there(TEAM, "6"), there("OTHER12345", "7"), other_id] {
            *ipad.app.borrow_mut() = Some(wrong);
            assert_eq!(verify(&ipad, &app, own).await, no);
        }
        ipad.reads_fail.set(true);
        assert_eq!(verify(&ipad, &app, own).await, no);
        assert_eq!(ipad.writes.get(), 0);
    }

    #[test]
    fn profiles_must_be_for_this_app_team_and_ipad_and_not_over() {
        let app = app();
        assert_eq!(app.profiles[0].uuid(), "main");
        assert_eq!(app.expires(), "2999-01-02T00:00:00Z");
        let ends = "2999-01-03T00:00:00Z";
        for wrong in [
            profile("org.example.other", "x", ends),
            profile(ID, "x", "2020-01-01T00:00:00Z"),
            profile_of(ID, "x", ends, "OTHER12345", UDID),
            profile_of(ID, "x", ends, TEAM, "00000000-2222222222222222"),
        ] {
            let made = App::new(
                "App.app".into(),
                ID.into(),
                TEAM.into(),
                version("7"),
                vec![wrong],
                UDID,
            );
            assert_eq!(made.err(), Some(Code::AppleRefused));
        }
    }

    #[test]
    fn a_stopped_run_says_what_may_have_happened() {
        let progress = Progress::default();
        for (step, code) in [
            (Step::Safe, Code::Interrupted),
            (Step::Certificate, Code::CertificateUnconfirmed),
            (Step::Install, Code::InstallUnconfirmed),
            (Step::Profile, Code::ProfileUnconfirmed),
            (Step::Verify, Code::VerificationFailed),
        ] {
            progress.set(step);
            assert_eq!(progress.stopped(Code::Interrupted), code);
        }
    }
}
