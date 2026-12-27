//! The anisette data: the headers that vouch for this computer to Apple, made by an anisette server (`omnisette`)
//! through one of the routes (`routes.rs`), and good for a minute.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use omnisette::{AnisetteConfiguration, AnisetteHeaders};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::sync::Mutex;

use crate::routes::{self, Identity, Route, Routes};
use crate::{Error, results};

/// For a server that gives no user agent of its own.
const DEFAULT_USER_AGENT: &str = "akd/1.0 CFNetwork/978.0.7 Darwin/18.7.0";
/// The client info's app part, as Apple's own sign-in daemon gives it.
const AKD: &str = "com.apple.AuthKit/1 (com.apple.akd/1.0)";
/// The app a sign-in is for: Xcode, whose token it ends with.
pub(crate) const APP_NAME: &str = "Xcode";
/// Added for GrandSlam's client data (`cpd`).
const CPD: [(&str, &str); 7] = [
    ("bootstrap", "true"),
    // Without an app's name Apple calls every Apple ID wrong, -20970 (docs/apple-changes.md)
    ("capp", APP_NAME),
    ("icscrec", "true"),
    ("loc", "en_GB"),
    ("pbe", "false"),
    ("prkgen", "true"),
    ("svct", "iCloud"),
];

/// One set-up at a time: a cancelled sign-in's would replace the next one's identity.
pub(crate) static SET_UP: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Clone)]
pub struct AnisetteData {
    pub base_headers: HashMap<String, String>,
    pub user_agent: String,
    pub generated_at: SystemTime,
    pub config: AnisetteConfiguration,
    pub route: Route,
}

impl AnisetteData {
    /// Through the active route (`routes.rs`), a failure added to the result log.
    pub async fn new(config: AnisetteConfiguration) -> Result<Self, Error> {
        let route = Routes::load(config.configuration_path()).active();
        Self::logged(&config, &route).await
    }

    pub async fn with_route(config: AnisetteConfiguration, route: Route) -> Result<Self, Error> {
        let applied = routes::apply(&config, &route);
        let state = applied.configuration_path().join("state.plist");
        let new = plist::from_file::<_, plist::Value>(state).is_err();
        let _one = if new { Some(SET_UP.lock().await) } else { None };
        Self::made(applied, config, route).await
    }

    /// The identity in `applied`'s folder, set up if there's none.
    pub(crate) async fn made(
        applied: AnisetteConfiguration,
        config: AnisetteConfiguration,
        route: Route,
    ) -> Result<Self, Error> {
        let mut server = AnisetteHeaders::get_anisette_headers_provider(applied)?;
        let mut base_headers = server.provider.get_authentication_headers().await?;
        let user_agent = base_headers
            .remove("User-Agent")
            .unwrap_or_else(|| DEFAULT_USER_AGENT.into());
        Ok(AnisetteData {
            base_headers,
            user_agent,
            generated_at: SystemTime::now(),
            config,
            route,
        })
    }

    /// For a sign-in: the first route after `after` (from the start if none) whose anisette server answers, none with the
    /// Mac `but`.
    pub async fn first_answering(
        config: &AnisetteConfiguration,
        after: Option<&Route>,
        but: Option<&Identity>,
    ) -> Result<Self, Error> {
        let candidates = Routes::load(config.configuration_path()).candidates();
        let start = after
            .and_then(|a| candidates.iter().position(|c| c == a))
            .map_or(0, |i| i + 1);
        let mut failed = Error::SignInRefused("no other route to try".into());
        let rest = candidates.into_iter().skip(start);
        for route in rest.filter(|route| but != Some(&route.identity)) {
            match Self::logged(config, &route).await {
                Ok(data) => return Ok(data),
                Err(e) => failed = e,
            }
        }
        Err(failed)
    }

    /// Fetched ahead of a sign-in, through the active route only; if it fails, the route a sign-in goes on from.
    pub async fn ahead(config: &AnisetteConfiguration) -> Result<Self, Route> {
        let route = Routes::load(config.configuration_path()).active();
        Self::logged(config, &route).await.map_err(|_| route)
    }

    /// Through `route`, a failure added to the result log.
    async fn logged(config: &AnisetteConfiguration, route: &Route) -> Result<Self, Error> {
        let fetched = Self::with_route(config.clone(), route.clone()).await;
        if let Err(e) = &fetched {
            let outcome = results::outcome(e);
            results::record(
                config.configuration_path(),
                "anisette",
                Some(route),
                &outcome,
            );
        }
        fetched
    }

    /// How old it is. A clock set back since by more than `CLOCK_STEP` gives `None`; a smaller step back counts as no
    /// time passed, as the system's own time corrections step the clock back by under a second now and then.
    pub fn age(&self) -> Option<Duration> {
        const CLOCK_STEP: Duration = Duration::from_secs(5);
        match self.generated_at.elapsed() {
            Ok(age) => Some(age),
            Err(back) => (back.duration() <= CLOCK_STEP).then_some(Duration::ZERO),
        }
    }

    /// Over a minute old (or the clock has been set back since).
    pub fn needs_refresh(&self) -> bool {
        self.age().is_none_or(|age| age.as_secs() > 60)
    }

    /// Made again through the same route, a failure added to the result log.
    pub async fn refresh(&self) -> Result<Self, Error> {
        Self::logged(&self.config, &self.route).await
    }

    /// The data in `shared`, made again first if it needs it.
    pub async fn current(shared: &Mutex<AnisetteData>) -> Result<Self, Error> {
        let mut data = shared.lock().await;
        if data.needs_refresh() {
            *data = data.refresh().await?;
        }
        Ok(data.clone())
    }

    /// The server's headers, with the Mac's client info as Apple's sign-in daemon gives it (`client_info`: without it,
    /// nothing else is added either), Xcode's (`app_info`) and GrandSlam's client data (`cpd`).
    pub fn generate_headers(
        &self,
        cpd: bool,
        client_info: bool,
        app_info: bool,
    ) -> HashMap<String, String> {
        let mut headers = self.base_headers.clone();
        let mac = headers.remove("X-Mme-Client-Info");
        if client_info {
            let Some(mac) = mac else { return headers };
            headers.insert("X-Mme-Client-Info".into(), as_akd(mac));
        }
        let mut add = |pairs: &[(&str, &str)]| {
            headers.extend(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())))
        };
        if app_info {
            add(&[
                ("X-Apple-App-Info", "com.apple.gs.xcode.auth"),
                ("X-Xcode-Version", "11.2 (11B41)"),
            ]);
        }
        if cpd {
            add(&CPD);
        }
        headers
    }

    pub fn to_plist(&self, cpd: bool, client_info: bool, app_info: bool) -> plist::Dictionary {
        let headers = self.generate_headers(cpd, client_info, app_info);
        headers
            .into_iter()
            .map(|(name, value)| (name, plist::Value::String(value)))
            .collect()
    }

    /// One of all the headers, by name in any case.
    pub fn get_header(&self, header: &str) -> Result<String, Error> {
        let mut headers = self.generate_headers(true, true, true).into_iter();
        headers
            .find(|(name, _)| name.eq_ignore_ascii_case(header))
            .map(|(_, value)| value)
            .ok_or(Error::DeveloperSessionRequestFailed)
    }

    /// The headers a request to Apple's services carries: the server's, the Mac's client info and Xcode's.
    pub fn header_map(&self) -> Result<HeaderMap, Error> {
        let mut map = HeaderMap::new();
        for (name, value) in self.generate_headers(false, true, true) {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Error::Parse)?;
            map.insert(
                name,
                HeaderValue::from_str(&value).map_err(|_| Error::Parse)?,
            );
        }
        Ok(map)
    }
}

/// The client info with its app part (the third `<…>`) given as Apple's sign-in daemon, wherever it appears.
fn as_akd(mac: String) -> String {
    let app = mac
        .split('<')
        .nth(3)
        .and_then(|app| app.split('>').next())
        .filter(|app| !app.is_empty());
    match app {
        Some(app) => mac.replace(app, AKD),
        None => mac,
    }
}
