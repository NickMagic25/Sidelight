//! The anisette servers and Mac identities a sign-in can go through (docs/apple-changes.md).
//! `sign-in-routes.json` beside the data keeps the active route and the order of the rest: a sign-in whose first step
//! Apple refuses moves on and keeps the route that got through, and a maintainer can reorder the rest once proved.

use std::path::{Path, PathBuf};
use std::{fs, io, time::SystemTime};

use omnisette::remote_anisette_v3::AnisetteState;
use omnisette::{CURRENT_MAC_CLIENT_INFO, CURRENT_MAC_USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::{AnisetteConfiguration, read_or_set_aside, read_saved, replace_file, results};

const FILE: &str = "sign-in-routes.json";
/// The first is the original route's, even once gone: its set-ups work on no other server, so sign-ins try it last. The rest,
/// quickest first, answer for each other's.
const SERVERS: &[&str] = &[
    "https://mac-ani.jkcoxson.com",
    "https://ani.stikstore.app",
    "https://ani.iloader.app",
    "https://ani.sidestore.zip",
    "https://ani.npeg.us",
];
/// The orders built in before, as files saved then hold them: add the one above when it changes.
const SERVERS_BEFORE: &[[&str; 5]] = &[[
    "https://mac-ani.jkcoxson.com",
    "https://ani.sidestore.zip",
    "https://ani.stikstore.app",
    "https://ani.npeg.us",
    "https://ani.iloader.app",
]];
/// Every Mac built in so far, the present one too: add a new one, take none out. The first server's set-up is the data
/// folder's whichever it was made with.
const BUILT_IN_MACS: &[(&str, &str)] = &[(
    "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
    "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0",
)];
/// The most routes one sign-in tries, so an outage at Apple isn't met with a burst of attempts.
const MOST: usize = 6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub client_info: String,
    pub user_agent: String,
}

impl Identity {
    fn built_in(&self) -> bool {
        BUILT_IN_MACS.contains(&(self.client_info.as_str(), self.user_agent.as_str()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub server: String,
    pub identity: Identity,
}

impl Route {
    /// The Mac in a few words, as `MacBookPro17,1 Mac OS X;27.2.1;26B131`.
    pub fn mac(&self) -> String {
        let parts = self.identity.client_info.split('>').take(2);
        parts
            .map(|p| p.trim().trim_start_matches('<'))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Through the first server, which no other can stand in for.
    pub fn on_first_server(&self) -> bool {
        host(&self.server) == host(SERVERS[0])
    }

    /// One of this version's own servers and Macs: a route from another computer is used only then.
    pub fn built_in(&self) -> bool {
        SERVERS.contains(&self.server.as_str()) && self.identity.built_in()
    }
}

/// The accounts still signed in: when their file was written, and their routes.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedAccounts {
    pub at: SystemTime,
    pub routes: Vec<Route>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Routes {
    pub active: Option<Route>,
    pub servers: Vec<String>,
    pub identities: Vec<Identity>,
    /// The servers that answer for each other's set-ups (written only when changed).
    #[serde(default = "shared", skip_serializing_if = "is_built_in")]
    pub shared: Vec<String>,
}

fn shared() -> Vec<String> {
    SERVERS[1..].iter().map(|s| s.to_string()).collect()
}

fn is_built_in(list: &Vec<String>) -> bool {
    *list == shared()
}

impl Default for Routes {
    fn default() -> Self {
        Routes {
            active: None,
            servers: SERVERS.iter().map(|s| s.to_string()).collect(),
            identities: vec![Identity {
                client_info: CURRENT_MAC_CLIENT_INFO.into(),
                user_agent: CURRENT_MAC_USER_AGENT.into(),
            }],
            shared: shared(),
        }
    }
}

impl Routes {
    /// The file beside the data, or the built-in lists if it's missing or unreadable.
    pub fn load(dir: &Path) -> Routes {
        Routes::read(dir).unwrap_or_default()
    }

    /// `load`, or why the file can't be read just now.
    pub fn read(dir: &Path) -> io::Result<Routes> {
        let saved = read_saved::<Routes>(&dir.join(FILE))?;
        Ok(saved.unwrap_or_default().filled())
    }

    /// `load`, to be changed and saved: a file that can't be read just now is left as it is.
    fn to_change(dir: &Path) -> io::Result<Routes> {
        let saved = read_or_set_aside::<Routes>(&dir.join(FILE))?;
        saved.or_new().map(Routes::filled)
    }

    /// This version's lists in place of those empty or once built in, which no one chose.
    fn filled(mut self) -> Routes {
        let present = Routes::default();
        if self.servers.is_empty() || SERVERS_BEFORE.iter().any(|before| self.servers == *before) {
            self.servers = present.servers;
        }
        if self.identities.iter().all(Identity::built_in) {
            self.identities = present.identities;
        }
        self
    }

    pub fn active(&self) -> Route {
        self.active.clone().unwrap_or_else(|| Route {
            server: self.servers[0].clone(),
            identity: self.identities[0].clone(),
        })
    }

    /// The active route, then every server with every identity, in order, the first server last: at most `MOST`.
    pub fn candidates(&self) -> Vec<Route> {
        let mut active = self.active();
        // The present Mac for a former one
        if active.identity.built_in() {
            active.identity = Routes::default().identities.remove(0);
        }
        let mut all = vec![active];
        for server in &self.servers {
            for identity in &self.identities {
                let route = Route {
                    server: server.clone(),
                    identity: identity.clone(),
                };
                if !all.contains(&route) {
                    all.push(route);
                }
            }
        }
        all.truncate(MOST);
        all.sort_by_key(Route::on_first_server);
        all
    }

    /// Where a new identity may be set up once `tried`'s is refused: none that is `kept`, and the first server only if
    /// the sign-in had come down to it.
    pub fn to_search(&self, tried: &Route, kept: impl Fn(&Route) -> bool) -> Vec<Route> {
        let mut open = self.candidates();
        open.retain(|route| !kept(route));
        if !tried.on_first_server() && open.iter().any(|route| !route.on_first_server()) {
            open.retain(|route| !route.on_first_server());
        }
        open
    }

    /// `route`, then the same set-up through each other server that can answer for it.
    pub fn answering(&self, route: &Route) -> Vec<Route> {
        let mut all = vec![route.clone()];
        let (own, others): (Vec<_>, Vec<_>) = self
            .shared
            .iter()
            .partition(|server| host(server) == host(&route.server));
        if !own.is_empty() {
            all.extend(others.into_iter().map(|server| Route {
                server: server.clone(),
                identity: route.identity.clone(),
            }));
        }
        all
    }

    /// Makes `route` the one later sign-ins start with.
    pub fn remember(dir: &Path, route: &Route) -> io::Result<()> {
        Routes::to_change(dir)?.save(dir, route)
    }

    fn save(mut self, dir: &Path, route: &Route) -> io::Result<()> {
        if dir.as_os_str().is_empty() {
            return Ok(());
        }
        self.active = Some(route.clone());
        replace_file(&dir.join(FILE), &serde_json::to_vec_pretty(&self)?)
    }

    /// The route a sign-in went through is where the next starts, once its account is saved.
    pub fn keep(dir: &Path, route: &Route) {
        let kept = match Routes::to_change(dir) {
            Ok(routes) if routes.active() == *route => return,
            Ok(routes) => routes.save(dir, route),
            Err(e) => Err(e),
        };
        let kept = kept.map_err(crate::Error::from);
        let outcome = kept.as_ref().map_or_else(results::outcome, |_| "ok".into());
        results::record(dir, "keep route", Some(route), &outcome);
    }
}

/// Settings' Reset Anisette Data: every route's machine identity goes, and the original route is active again.
pub fn reset(dir: &Path) -> io::Result<()> {
    let gone = |removed: io::Result<()>| match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    };
    let steps = [
        gone(fs::remove_file(dir.join("state.plist"))),
        gone(fs::remove_dir_all(dir.join("anisette"))),
        match dir.join(FILE).exists() {
            true => Routes::remember(dir, &Routes::default().active()),
            false => Ok(()),
        },
    ];
    // Each is tried, whatever came of the others
    let done: io::Result<()> = steps.into_iter().collect();
    let outcome = match &done {
        Ok(()) => "in Settings".into(),
        Err(e) => format!("in Settings, file error, {}", e.kind()),
    };
    results::record(dir, "anisette reset", None, &outcome);
    done
}

/// One route's machine identity goes, so the next sign-in through it makes a new one: done by the sign-in itself when
/// Apple's answers show the old one has gone bad (`login.rs`, `STALE_ANISETTE`).
pub fn forget(config: &AnisetteConfiguration, route: &Route) {
    let state = apply(config, route).configuration_path().clone();
    if state.as_os_str().is_empty() {
        return;
    }
    let state = state.join("state.plist");
    match fs::remove_file(&state) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            // Held open by another program (Windows): empty, it reads as no identity
            let _ = fs::write(&state, "");
        }
        _ => {}
    }
}

/// Whether a saved account signs in with this route's machine identity (one made since is none's).
pub fn in_use(config: &AnisetteConfiguration, route: &Route, saved: &SavedAccounts) -> bool {
    let state = |route: &Route| {
        apply(config, route)
            .configuration_path()
            .join("state.plist")
    };
    let made = fs::metadata(state(route)).and_then(|m| m.modified());
    let theirs = saved.routes.iter().any(|r| state(r) == state(route));
    theirs && made.map_or(true, |made| made <= saved.at)
}

/// Where `route`'s machine identity is kept under the data folder `dir`.
fn identity_file(dir: &Path, route: &Route) -> PathBuf {
    let config = AnisetteConfiguration::default().set_configuration_path(dir.into());
    apply(&config, route)
        .configuration_path()
        .join("state.plist")
}

/// A whole machine identity, written out the one way, so two can be compared; none if it isn't one Apple has set up.
pub fn whole_identity(data: &[u8]) -> Option<String> {
    let state: AnisetteState = plist::from_bytes(data).ok()?;
    let mut text = Vec::new();
    plist::to_writer_xml(&mut text, &state).ok()?;
    state
        .is_provisioned()
        .then(|| String::from_utf8(text).ok())?
}

/// `route`'s machine identity under `dir`, if there's a whole one.
pub fn read_identity(dir: &Path, route: &Route) -> io::Result<Option<String>> {
    match fs::read(identity_file(dir, route)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        read => Ok(whole_identity(&read?)),
    }
}

/// Whether both routes use the same machine identity.
pub fn share_identity(a: &Route, b: &Route) -> bool {
    let dir = Path::new("data");
    identity_file(dir, a) == identity_file(dir, b)
}

/// Puts a machine identity made on another computer where `route`'s is kept. Any there before is gone, and with it the
/// sign-ins made through it. The same one is left as it is: its age says whether the saved accounts use it (`in_use`).
pub fn place_identity(dir: &Path, route: &Route, identity: &str) -> io::Result<()> {
    if read_identity(dir, route)?.as_deref() == Some(identity) {
        return Ok(());
    }
    let file = identity_file(dir, route);
    fs::create_dir_all(file.parent().unwrap_or(dir))?;
    replace_file(&file, identity.as_bytes())
}

/// `config` set up for `route`. Only the original route (the first server, a built-in Mac) keeps its
/// anisette state in the data folder; any other keeps its own in `anisette/<host>/<Mac>/`, so trying one never replaces
/// the machine identity the saved sign-in belongs to.
pub fn apply(config: &AnisetteConfiguration, route: &Route) -> AnisetteConfiguration {
    let dir = config.configuration_path();
    let id = &route.identity;
    let original = route.server == SERVERS[0] && id.built_in();
    let state = match original || dir.as_os_str().is_empty() {
        true => dir.clone(),
        false => {
            let mac = route
                .mac()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
            dir.join("anisette")
                .join(folder_name(&route.server, cfg!(windows)))
                .join(mac)
        }
    };
    config
        .clone()
        .set_anisette_url_v3(route.server.clone())
        .set_configuration_path(state)
        .set_client_identity(Some((id.client_info.clone(), id.user_agent.clone())))
}

/// `host` as a folder's name: Windows has none with a ":" (a port's).
fn folder_name(server: &str, windows: bool) -> String {
    match windows {
        true => host(server).replace(':', "-"),
        false => host(server).into(),
    }
}

pub fn host(server: &str) -> &str {
    server.trim_start_matches("https://").trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Off Windows the name stays: a new one would lose the identity kept there.
    #[test]
    fn a_server_with_a_port_has_a_folder_on_windows_too() {
        for (server, elsewhere, windows) in [
            (SERVERS[1], "ani.stikstore.app", "ani.stikstore.app"),
            ("https://127.0.0.1:9/", "127.0.0.1:9", "127.0.0.1-9"),
        ] {
            assert_eq!(folder_name(server, false), elsewhere);
            assert_eq!(folder_name(server, true), windows);
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-routes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_the_original_route_uses_the_data_folder() {
        let dir = folder("apply");
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        let original = Routes::default().active();
        assert_eq!(apply(&config, &original).configuration_path(), &dir);
        for (client_info, user_agent) in BUILT_IN_MACS {
            let identity = Identity {
                client_info: client_info.to_string(),
                user_agent: user_agent.to_string(),
            };
            let before = Route {
                identity,
                ..original.clone()
            };
            assert_eq!(apply(&config, &before).configuration_path(), &dir);
        }
        let server = Route {
            server: SERVERS[1].into(),
            ..original.clone()
        };
        let state = dir.join("anisette/ani.stikstore.app/MacBookPro17-1-Mac-OS-X-27-2-1-26B131");
        assert_eq!(apply(&config, &server).configuration_path(), &state);
        let client_info =
            "<Mac17,5> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>".into();
        let mac = Route {
            identity: Identity {
                client_info,
                ..original.identity.clone()
            },
            ..original.clone()
        };
        assert_ne!(apply(&config, &mac).configuration_path(), &dir);
        let empty = AnisetteConfiguration::default();
        assert!(
            apply(&empty, &server)
                .configuration_path()
                .as_os_str()
                .is_empty()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reset_starts_again_from_the_original_route() {
        let dir = folder("reset");
        let other = Route {
            server: SERVERS[2].into(),
            ..Routes::default().active()
        };
        Routes::remember(&dir, &other).unwrap();
        // A maintainer moved the original server down the list
        let mut routes = Routes::load(&dir);
        routes.servers.rotate_left(1);
        fs::write(dir.join(FILE), serde_json::to_vec(&routes).unwrap()).unwrap();
        fs::write(dir.join("state.plist"), "x").unwrap();
        fs::create_dir_all(dir.join("anisette/ani.stikstore.app")).unwrap();
        reset(&dir).unwrap();
        // Nothing left to reset is no failure; what can't be removed is
        reset(&dir).unwrap();
        fs::create_dir_all(dir.join("state.plist")).unwrap();
        fs::create_dir_all(dir.join("anisette/host")).unwrap();
        assert!(reset(&dir).is_err());
        assert!(
            !dir.join("anisette").exists(),
            "one failure stopped the rest"
        );
        fs::remove_dir(dir.join("state.plist")).unwrap();
        let log = fs::read_to_string(dir.join("results.log")).unwrap();
        assert_eq!(log.matches(r#""in Settings""#).count(), 2);
        assert_eq!(log.matches(r#""in Settings, file error, "#).count(), 1);
        assert!(!dir.join("state.plist").exists() && !dir.join("anisette").exists());
        assert_eq!(Routes::load(&dir).active(), Routes::default().active());
        let _ = fs::remove_dir_all(dir);
    }

    /// The route in use and the order of the rest were written over with the built-in ones.
    #[test]
    fn a_list_that_cant_be_read_is_left_as_it_is() {
        let dir = folder("unread");
        let file = dir.join(FILE);
        let on = |server: &str| Route {
            server: server.into(),
            ..Routes::default().active()
        };
        Routes::remember(&dir, &on(SERVERS[2])).unwrap();
        let whole = fs::read_to_string(&file).unwrap();
        let saving = crate::utils::caught_halfway(&file, &whole);
        assert_eq!(Routes::load(&dir).active(), on(SERVERS[2]));
        saving.join().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let allow = |m| fs::set_permissions(&file, fs::Permissions::from_mode(m)).unwrap();
            allow(0o200);
            Routes::keep(&dir, &on(SERVERS[3]));
            assert!(Routes::remember(&dir, &on(SERVERS[3])).is_err());
            allow(0o600);
            assert_eq!(fs::read_to_string(&file).unwrap(), whole);
            let log = fs::read_to_string(dir.join("results.log")).unwrap();
            assert!(log.contains(r#""outcome":"file error, "#), "{log}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn forget_takes_only_that_routes_identity() {
        let dir = folder("forget");
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        let original = Routes::default().active();
        let other = Route {
            server: SERVERS[1].into(),
            ..original.clone()
        };
        let other_state = apply(&config, &other)
            .configuration_path()
            .join("state.plist");
        fs::create_dir_all(other_state.parent().unwrap()).unwrap();
        fs::write(&other_state, "x").unwrap();
        fs::write(dir.join("state.plist"), "x").unwrap();
        forget(&config, &other);
        assert!(!other_state.exists() && dir.join("state.plist").exists());
        forget(&config, &original);
        assert!(!dir.join("state.plist").exists());
        // One that can't be removed (as Windows refuses for an open file) is no failure
        fs::create_dir_all(dir.join("state.plist")).unwrap();
        forget(&config, &original);
        fs::remove_dir(dir.join("state.plist")).unwrap();
        // No data folder: nothing is touched (never `state.plist` in the working folder).
        forget(&AnisetteConfiguration::default(), &original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn only_an_identity_older_than_the_accounts_is_in_use() {
        let dir = folder("in-use");
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        let original = Routes::default().active();
        let on = |server: &str| Route {
            server: server.into(),
            ..original.clone()
        };
        fs::write(dir.join("state.plist"), "x").unwrap();
        let made = fs::metadata(dir.join("state.plist")).unwrap();
        let made = made.modified().unwrap();
        let minute = std::time::Duration::from_secs(60);
        let saved = |at, server| SavedAccounts {
            at,
            routes: vec![on(SERVERS[3]), on(server)],
        };
        assert!(in_use(
            &config,
            &original,
            &saved(made + minute, SERVERS[0])
        ));
        // Made since, after a reset
        assert!(!in_use(
            &config,
            &original,
            &saved(made - minute, SERVERS[0])
        ));
        assert!(!in_use(
            &config,
            &on(SERVERS[1]),
            &saved(made + minute, SERVERS[0])
        ));
        // Two spellings of a server keep one identity between them
        let slash = on(&format!("{}/", SERVERS[1]));
        assert!(in_use(
            &config,
            &slash,
            &saved(SystemTime::now(), SERVERS[1])
        ));
        let _ = fs::remove_dir_all(dir);
    }

    /// Even while saved sign-ins use the first; any other active route comes first.
    #[test]
    fn new_sign_ins_try_the_first_server_last() {
        let servers = |routes: &Routes| -> Vec<String> {
            routes.candidates().into_iter().map(|r| r.server).collect()
        };
        let mut routes = Routes::default();
        let last = [&SERVERS[1..], &SERVERS[..1]].concat();
        assert_eq!(servers(&routes), last);
        routes.active = Some(routes.active());
        assert_eq!(servers(&routes), last);
        routes.active = Some(Route {
            server: SERVERS[3].into(),
            ..routes.active()
        });
        assert_eq!(servers(&routes)[0], SERVERS[3]);
        assert_eq!(servers(&routes).len(), SERVERS.len());
        // Last, but never left out, when it's the one in use and the list is long
        let nine = (1..=9).map(|n| format!("https://{n}.example"));
        routes = Routes {
            servers: nine.collect(),
            ..Routes::default()
        };
        routes.active = Some(Routes::default().active());
        assert_eq!(servers(&routes).len(), MOST);
        assert_eq!(servers(&routes)[MOST - 1], SERVERS[0]);
        routes.servers = vec![SERVERS[0].into()];
        routes.active = None;
        assert_eq!(servers(&routes), [SERVERS[0]]);
    }

    /// An identity made on the first server would have its owner asked to move at once.
    #[test]
    fn a_search_leaves_the_first_server_until_its_the_one_left() {
        let mut routes = Routes::default();
        let on = |server: &str| Route {
            server: server.into(),
            ..Routes::default().active()
        };
        let servers = |routes: &Routes, tried: &str, kept: &str| -> Vec<String> {
            let open = routes.to_search(&on(tried), |r| r.server == kept);
            open.into_iter().map(|r| r.server).collect()
        };
        assert_eq!(servers(&routes, SERVERS[1], ""), SERVERS[1..]);
        assert_eq!(servers(&routes, SERVERS[1], SERVERS[1]), SERVERS[2..]);
        assert_eq!(servers(&routes, SERVERS[0], "").len(), SERVERS.len());
        assert_eq!(servers(&routes, SERVERS[0], SERVERS[0]), SERVERS[1..]);
        routes.servers.truncate(2);
        assert_eq!(servers(&routes, SERVERS[1], SERVERS[1]), [SERVERS[0]]);
    }

    #[test]
    fn all_but_the_first_server_answer_for_each_other() {
        let routes = Routes::default();
        let asked = |server: &str| -> Vec<String> {
            let route = Route {
                server: server.into(),
                ..routes.active()
            };
            let all = routes.answering(&route).into_iter();
            all.map(|r| r.server).collect()
        };
        assert_eq!(asked(SERVERS[0]), [SERVERS[0]]);
        assert_eq!(asked("https://my.server"), ["https://my.server"]);
        assert_eq!(
            asked(SERVERS[2]),
            [SERVERS[2], SERVERS[1], SERVERS[3], SERVERS[4]]
        );
        assert_eq!(asked(&format!("{}/", SERVERS[2])).len(), 4);
    }

    /// As 1.4.3 saved it: no one chose its lists, so this version's take their place, and the route in use stays.
    #[test]
    fn a_list_once_built_in_follows_the_version() {
        let dir = folder("built-in");
        let identity = serde_json::json!({
            "client_info": "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
            "user_agent": "akd/1.0 CFNetwork/3896.200.61 Darwin/27.2.0",
        });
        let own = serde_json::json!({ "client_info": "<Mac17,5>", "user_agent": "akd" });
        let older = [
            "https://mac-ani.jkcoxson.com",
            "https://ani.sidestore.zip",
            "https://ani.stikstore.app",
            "https://ani.npeg.us",
            "https://ani.iloader.app",
        ];
        let saved = |servers: &[&str], identities: &[&serde_json::Value]| {
            let active = serde_json::json!({ "server": older[1], "identity": identity });
            let file = serde_json::json!({ "active": active, "servers": servers, "identities": identities });
            fs::write(dir.join(FILE), file.to_string()).unwrap();
            let routes = Routes::load(&dir);
            assert_eq!(routes.active().server, older[1]);
            routes
        };
        let now = [older[0], older[2], older[4], older[1], older[3]];
        assert_eq!(
            SERVERS[0], older[0],
            "it stays first, even once gone: its set-ups are in the data folder, the others' in their own"
        );
        for built_in in [older, now] {
            let read = saved(&built_in, &[&identity]);
            assert_eq!(read.servers, SERVERS, "SERVERS_BEFORE lacks {built_in:?}");
            assert_eq!(read.identities, Routes::default().identities);
        }
        for (client_info, user_agent) in BUILT_IN_MACS {
            let mut routes = saved(&older, &[&identity]);
            let active = routes.active.as_mut().unwrap();
            active.identity = Identity {
                client_info: client_info.to_string(),
                user_agent: user_agent.to_string(),
            };
            let first = routes.candidates().remove(0);
            assert_eq!(first.server, older[1]);
            assert_eq!(first.identity, Routes::default().identities[0]);
        }
        // Someone's own stays; an empty one is no list
        assert_eq!(saved(&older[..2], &[&identity]).servers, older[..2]);
        assert_eq!(
            saved(&older, &[&own]).identities[0].client_info,
            "<Mac17,5>"
        );
        let empty = saved(&[], &[]);
        assert_eq!(empty.servers, SERVERS);
        assert_eq!(empty.identities, Routes::default().identities);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_shared_list_is_only_saved_when_changed() {
        let dir = folder("shared");
        let file = dir.join(FILE);
        let route = Routes::default().active();
        Routes::remember(&dir, &route).unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains("shared"));
        let mut own = Routes::load(&dir);
        own.shared = vec!["https://my.server".into()];
        fs::write(&file, serde_json::to_vec(&own).unwrap()).unwrap();
        Routes::remember(&dir, &route).unwrap();
        assert_eq!(Routes::load(&dir).shared, ["https://my.server"]);
        let _ = fs::remove_dir_all(dir);
    }
}
