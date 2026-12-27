//! What a run writes to the device, and how it is checked afterwards. One write per run: once a request may have
//! reached the device, a lost answer is reported as uncertain and never sent again.
use super::execute::{Action, Code};
use super::proof::{Copy, Proof, hex};
use idevice::{IdeviceError, services::installation_proxy::InstallationProxyError};
use plist::{Dictionary, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sidelight_core::MobileProvision;
use sidelight_utils::{Device, Error, signing_blocked};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

type Run<T> = Result<T, Code>;

pub const LABEL: &str = "sidelight-enroll";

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
pub struct Progress(Arc<AtomicU8>, Arc<Mutex<&'static str>>);

impl Progress {
    pub fn set(&self, step: Step) {
        self.0.store(step as u8, Ordering::SeqCst);
    }

    pub fn step(&self) -> Step {
        use Step::*;
        let all = [Safe, Certificate, Install, Profile, Verify];
        all[self.0.load(Ordering::SeqCst) as usize]
    }

    /// What is being done, in fixed words for the server's log.
    pub fn doing(&self, what: &'static str) {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner) = what;
    }

    pub fn was_doing(&self) -> &'static str {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// As the library names it: trimmed, and an app without a short version goes by its build.
    pub fn new(short: String, build: String) -> Self {
        let [short, build] = [short, build].map(|text| text.trim().to_owned());
        let short = if short.is_empty() {
            build.clone()
        } else {
            short
        };
        Self { short, build }
    }

    /// Automatic source updates require a higher dotted decimal version on the
    /// device itself. Leave build-only changes and ambiguous versions to the owner.
    fn newer_than(&self, installed: &Self) -> bool {
        fn parts(version: &str) -> Option<Vec<&str>> {
            let mut parts = Vec::new();
            for part in version.split('.') {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                parts.push(part.trim_start_matches('0'));
            }
            while parts.last() == Some(&"") {
                parts.pop();
            }
            Some(parts)
        }
        let (Some(new), Some(old)) = (parts(&self.short), parts(&installed.short)) else {
            return false;
        };
        // Compare by length first to avoid overflowing on a long run of digits.
        fn key(s: &str) -> (usize, &str) {
            (s.len(), s)
        }
        new.into_iter()
            .map(key)
            .cmp(old.into_iter().map(key))
            .is_gt()
    }
}

/// The device's own account of an app on it.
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
    pub fn of(info: &Dictionary) -> Self {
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

/// The device as a run uses it, so the tests can stand in for one.
pub trait Ipad {
    async fn installed(&self, id: &str) -> Result<Option<Installed>, Error>;
    async fn profiles(&self) -> Result<Vec<Vec<u8>>, Error>;
    async fn send_profile(&self, profile: &MobileProvision) -> Result<(), Error>;
    /// Whether the app is open; None when it isn't there. An error when the device doesn't say.
    async fn in_use(&self, id: &str) -> Result<Option<bool>, Error>;
    /// Sends the whole app and installs it, `sent` told how far that is: at 50, before the device is asked to install.
    async fn install(
        &self,
        app: &Path,
        sent: impl Fn(i32) + Clone + Send + 'static,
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

    async fn in_use(&self, id: &str) -> Result<Option<bool>, Error> {
        self.app_in_use(id).await
    }

    async fn install(
        &self,
        app: &Path,
        sent: impl Fn(i32) + Clone + Send + 'static,
    ) -> Result<(), Error> {
        self.install_app(&app.to_owned(), move |percent| {
            sent(percent);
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
    /// The App ID the device will show for it, with the prefix.
    pub signed_as: String,
    /// When the person's own certificate ends, if one signed it.
    pub until: Option<SystemTime>,
}

impl App {
    /// The app's own profile put first, every one checked to be this team's and to allow the device.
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
        let now = SystemTime::now();
        let usable = |p: &MobileProvision| {
            p.team() == Some(team.as_str()) && p.lists(udid) && p.expires() > now
        };
        if !profiles.iter().all(usable) {
            return Err(Code::AppleRefused);
        }
        Ok(Self {
            folder,
            signed_as: profiles[0].signed_as(&id).unwrap_or_default(),
            id,
            team,
            version,
            profiles,
            until: None,
        })
    }

    /// The proof of a write about to be made: the device then holds `sent`, for the copy that `copy` tells.
    pub fn proof(
        &self,
        ipa: &str,
        options_digest: Option<String>,
        device: &str,
        certificate: Option<&str>,
        sent: &[MobileProvision],
        copy: Copy,
    ) -> Proof {
        let profiles = sent.iter().map(|p| hex(Sha256::digest(&p.data)));
        Proof {
            ipa: ipa.into(),
            options_digest,
            team: self.team.clone(),
            device: device.into(),
            signed_as: self.signed_as.clone(),
            version: self.version.clone(),
            source_version: None,
            certificate: certificate.map(Into::into),
            profiles: profiles.collect(),
            expires: self.expires(),
            copy,
        }
    }

    /// When the first of its profiles ends, or its certificate if sooner, as RFC 3339 in UTC.
    pub fn expires(&self) -> String {
        let ends = self.profiles.iter().map(MobileProvision::expires);
        let first = ends.chain(self.until).min();
        first.map_or_else(String::new, |at| plist::Date::from(at).to_xml_format())
    }
}

/// Whether `action` may go ahead with what is on the device now. Nothing is ever put over another team's app, nor
/// over one that isn't `ours`: put there by this server.
pub fn allowed(
    action: Action,
    automatic: bool,
    found: Option<&Installed>,
    ours: bool,
    team: &str,
    version: &Version,
) -> Run<()> {
    match (action, found) {
        (Action::Install, _) if automatic => Err(Code::InvalidRequest),
        (Action::Install, None) => Ok(()),
        (Action::Install, Some(_)) => Err(Code::AppConflict),
        (_, None) => Err(Code::AppMissing),
        (_, Some(app)) if app.team.as_deref() != Some(team) => Err(Code::AppConflict),
        (Action::Refresh, Some(app)) if app.version != *version => Err(Code::VersionMismatch),
        _ if !ours => Err(Code::AppConflict),
        (Action::Update, Some(app)) if automatic && !version.newer_than(&app.version) => {
            Err(Code::VersionMismatch)
        }
        _ => Ok(()),
    }
}

/// The longest the device may take to say whether an app is in use.
const ANSWER: Duration = Duration::from_secs(60);
/// With less than this left, an app is renewed even while in use: one that ran out doesn't open at all.
const LAST_DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether this run leaves an app in use for later. A person decides that for themselves. A scheduled update always
/// waits, and a scheduled refresh of `owned` until its last day.
pub fn waits(action: Action, automatic: bool, owned: Option<&Proof>) -> bool {
    let ends = owned.and_then(|proof| plist::Date::from_xml_format(&proof.expires).ok());
    let latest = std::time::SystemTime::now() + LAST_DAY;
    let lasts = ends.is_some_and(|ends| std::time::SystemTime::from(ends) > latest);
    automatic && (action == Action::Update || lasts)
}

/// Installing closes the app, so not while it is in use, nor when the device doesn't say.
pub async fn not_in_use(ipad: &impl Ipad, id: &str) -> Run<()> {
    match tokio::time::timeout(ANSWER, ipad.in_use(id)).await {
        Ok(Ok(Some(true))) => Err(Code::AppInUse),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(Code::UseUnconfirmed),
    }
}

/// The device answered that it didn't install the app, as against no answer.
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

/// The longest a `paced` app may take to send. A direct connection manages 1 GB, a relay about 100 MB.
const SEND_WITHIN: Duration = Duration::from_secs(15 * 60);

/// `paced`: given up, with nothing installed, once it is going too slowly to be sent in time.
pub async fn install(ipad: &impl Ipad, app: &App, paced: bool, progress: &Progress) -> Run<()> {
    let (asked, reached) = (progress.clone(), Arc::new(AtomicI32::new(10)));
    let now = reached.clone();
    let sending = ipad.install(&app.folder, move |percent| {
        now.store(percent, Ordering::SeqCst);
        if percent >= 50 {
            asked.set(Step::Install);
        }
    });
    let too_slow = async {
        let start = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            // Sending goes from 10 percent to 50, and the next one is on its way.
            let share = (reached.load(Ordering::SeqCst) - 10 + 1) as u32;
            if progress.step() == Step::Safe && start.elapsed() * 40 > SEND_WITHIN * share {
                break;
            }
        }
    };
    let result = tokio::select! {
        result = sending => result,
        () = too_slow, if paced => return Err(Code::TimeLimit),
    };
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

/// Reads back from the device that `app` is there as signed, with `profiles`. Only reads, so asked again if it fails.
pub async fn verify(ipad: &impl Ipad, app: &App, profiles: &[MobileProvision]) -> Run<Installed> {
    for wait in [0, 2, 5] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let Ok(Some(found)) = ipad.installed(&app.id).await else {
            continue;
        };
        if found.team.as_deref() != Some(&app.team)
            || found.signed_as != app.signed_as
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

    /// A device that answers as told, counting what it is asked to write.
    #[derive(Default)]
    struct Fake {
        app: RefCell<Option<Installed>>,
        held: RefCell<Vec<Vec<u8>>>,
        reads_fail: Cell<bool>,
        asked: Cell<bool>,
        error: RefCell<Option<Error>>,
        writes: Cell<usize>,
        /// None: it never answers. An error: it doesn't say.
        in_use: Option<Result<Option<bool>, ()>>,
        /// What each percent takes to send.
        pace: Duration,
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
        async fn in_use(&self, id: &str) -> Result<Option<bool>, Error> {
            assert_eq!(id, ID);
            match self.in_use {
                Some(answer) => answer.map_err(|()| lost()),
                None => std::future::pending().await,
            }
        }
        async fn install(
            &self,
            _: &Path,
            sent: impl Fn(i32) + Clone + Send + 'static,
        ) -> Result<(), Error> {
            self.writes.set(self.writes.get() + 1);
            if self.asked.get() {
                for percent in 11..=50 {
                    tokio::time::sleep(self.pace).await;
                    sent(percent);
                }
                tokio::time::sleep(self.pace * 40).await; // installing
            }
            self.error.take().map_or(Ok(()), Err)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_in_use_is_left_open() {
        let answers = [
            (Some(Ok(Some(true))), Err(Code::AppInUse)),
            (Some(Ok(Some(false))), Ok(())),
            (Some(Ok(None)), Ok(())),
            (Some(Err(())), Err(Code::UseUnconfirmed)),
            (None, Err(Code::UseUnconfirmed)),
        ];
        for (in_use, expected) in answers {
            let ipad = Fake {
                in_use,
                ..Default::default()
            };
            assert_eq!(not_in_use(&ipad, ID).await, expected);
            assert_eq!(ipad.writes.get(), 0);
        }
    }

    #[test]
    fn only_the_schedule_waits_and_a_refresh_not_until_the_app_runs_out() {
        let ends = |hours: i64| {
            let at = std::time::SystemTime::now();
            let by = Duration::from_secs(hours.unsigned_abs() * 3600);
            let at = if hours < 0 { at - by } else { at + by };
            Proof {
                ipa: "a".repeat(64),
                options_digest: None,
                team: TEAM.into(),
                device: UDID.into(),
                signed_as: format!("{TEAM}.{ID}"),
                version: version("7"),
                source_version: None,
                certificate: None,
                profiles: Vec::new(),
                expires: plist::Date::from(at).to_xml_format(),
                copy: Copy::Is(None),
            }
        };
        let unreadable = Proof {
            expires: "soon".into(),
            ..ends(48)
        };
        for (owned, refresh) in [
            (Some(ends(48)), true),
            (Some(ends(25)), true),
            (Some(ends(23)), false),
            (Some(ends(-1)), false),
            (Some(unreadable), false),
            (None, false),
        ] {
            let owned = owned.as_ref();
            assert_eq!(waits(Action::Refresh, true, owned), refresh);
            assert!(waits(Action::Update, true, owned));
            for action in [Action::Install, Action::Update, Action::Refresh] {
                assert!(!waits(action, false, owned));
            }
        }
    }

    #[test]
    fn only_an_unambiguous_upgrade_of_an_owned_copy_is_automatic() {
        let mut installed = there(TEAM, "7");
        installed.version.short = "1.02".into();
        let check = |offered: &str, ours: bool| {
            let version = Version::new(offered.into(), "8".into());
            allowed(Action::Update, true, Some(&installed), ours, TEAM, &version)
        };
        for offered in ["1.2", "1.2.0", "1.1", "2.0rc1", "2.", "2..1", "+2"] {
            assert_eq!(
                check(offered, true),
                Err(Code::VersionMismatch),
                "{offered}"
            );
        }
        for offered in ["1.2.1", "1.10", "1.999999999999999999999999", "2"] {
            assert_eq!(check(offered, true), Ok(()), "{offered}");
            assert_eq!(check(offered, false), Err(Code::AppConflict), "{offered}");
        }
        // A deliberate rollback is still possible.
        assert_eq!(
            allowed(
                Action::Update,
                false,
                Some(&installed),
                true,
                TEAM,
                &version("1")
            ),
            Ok(())
        );
    }

    #[test]
    fn only_this_teams_own_copy_is_replaced() {
        use Action::*;
        let ask = |action, found: Option<Installed>| {
            allowed(action, false, found.as_ref(), true, TEAM, &version("7"))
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
            let theirs = allowed(action, false, same().as_ref(), false, TEAM, &version("7"));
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
        let mut spaced = info.clone();
        spaced.insert("CFBundleShortVersionString".into(), " 1.0 ".into());
        assert_eq!(Installed::of(&spaced), there(TEAM, "7"));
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
            let result = install(&ipad, &app(), true, &Progress::default()).await;
            assert_eq!(result, Err(code));
            assert_eq!(ipad.writes.get(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_big_app_stops_only_when_it_is_sent_too_slowly() {
        for (seconds, paced, end, step) in [
            (20, true, Ok(()), Step::Install),
            (60, true, Err(Code::TimeLimit), Step::Safe),
            (60, false, Ok(()), Step::Install),
        ] {
            let ipad = Fake {
                pace: Duration::from_secs(seconds),
                ..Fake::default()
            };
            ipad.asked.set(true);
            let progress = Progress::default();
            assert_eq!(install(&ipad, &app(), paced, &progress).await, end);
            assert_eq!(progress.step(), step);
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
