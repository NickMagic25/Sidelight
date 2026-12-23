//! The anisette servers and Mac identities a sign-in can go through (docs/apple-changes.md).
//! `sign-in-routes.json` beside the data keeps the active route and the order of the rest: a sign-in whose first step
//! Apple refuses moves on and keeps the route that got through, and a maintainer can reorder the rest once proved.

use std::{fs, io, path::Path, time::SystemTime};

use omnisette::{CURRENT_MAC_CLIENT_INFO, CURRENT_MAC_USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::{AnisetteConfiguration, read_or_set_aside, read_saved, replace_file, results};

const FILE: &str = "sign-in-routes.json";
/// Tried in this order; the first is the original route.
const SERVERS: &[&str] = &[
    "https://mac-ani.jkcoxson.com",
    "https://ani.sidestore.zip",
    "https://ani.stikstore.app",
    "https://ani.npeg.us",
    "https://ani.iloader.app",
];
/// The most routes one sign-in tries, so an outage at Apple isn't met with a burst of attempts.
const MOST: usize = 6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub client_info: String,
    pub user_agent: String,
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
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Routes {
    pub active: Option<Route>,
    pub servers: Vec<String>,
    pub identities: Vec<Identity>,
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
        }
    }
}

impl Routes {
    /// The file beside the data, or the built-in lists if it's missing or unreadable.
    pub fn load(dir: &Path) -> Routes {
        let saved = read_saved::<Routes>(&dir.join(FILE)).ok().flatten();
        saved.unwrap_or_default().filled()
    }

    /// `load`, to be changed and saved: a file that can't be read just now is left as it is.
    fn to_change(dir: &Path) -> io::Result<Routes> {
        let saved = read_or_set_aside::<Routes>(&dir.join(FILE))?;
        saved.or_new().map(Routes::filled)
    }

    fn filled(self) -> Routes {
        match self.servers.is_empty() || self.identities.is_empty() {
            true => Routes::default(),
            false => self,
        }
    }

    pub fn active(&self) -> Route {
        self.active.clone().unwrap_or_else(|| Route {
            server: self.servers[0].clone(),
            identity: self.identities[0].clone(),
        })
    }

    /// The active route, then every server with every identity, in order: at most `MOST`.
    pub fn candidates(&self) -> Vec<Route> {
        let mut all = vec![self.active()];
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
        all
    }

    /// Makes `route` the one later sign-ins and the developer service start with.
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

    /// The route a sign-in went through becomes everyone's, once its account is saved.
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

/// Settings' Reset Anisette Data: every route's machine identity goes, and sign-ins start again from the original route
/// (written in as the active one, as a maintainer may have moved its server down the list).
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

/// Whether the accounts last saved at `saved` sign in with this route's machine identity: the active route's, unless it
/// was made since.
pub fn in_use(config: &AnisetteConfiguration, route: &Route, saved: SystemTime) -> bool {
    let state = |route: &Route| {
        apply(config, route)
            .configuration_path()
            .join("state.plist")
    };
    let active = Routes::load(config.configuration_path()).active();
    let made = fs::metadata(state(route)).and_then(|m| m.modified());
    state(route) == state(&active) && made.map_or(true, |made| made <= saved)
}

/// `config` set up for `route`. Only the original route (the first server, the built-in Mac) keeps its
/// anisette state in the data folder; any other keeps its own in `anisette/<host>/<Mac>/`, so trying one never replaces
/// the machine identity the saved sign-in belongs to.
pub fn apply(config: &AnisetteConfiguration, route: &Route) -> AnisetteConfiguration {
    let dir = config.configuration_path();
    let id = &route.identity;
    let original = route.server == SERVERS[0]
        && id.client_info == CURRENT_MAC_CLIENT_INFO
        && id.user_agent == CURRENT_MAC_USER_AGENT;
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
            (SERVERS[1], "ani.sidestore.zip", "ani.sidestore.zip"),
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
        let server = Route {
            server: SERVERS[1].into(),
            ..original.clone()
        };
        let state = dir.join("anisette/ani.sidestore.zip/MacBookPro17-1-Mac-OS-X-27-2-1-26B131");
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
        assert!(in_use(&config, &original, made + minute));
        // Made since: after a reset, no account can have signed in with it
        assert!(!in_use(&config, &original, made - minute));
        assert!(!in_use(&config, &on(SERVERS[1]), made + minute));
        // Two spellings of the active server keep one identity between them
        Routes::remember(&dir, &on(SERVERS[1])).unwrap();
        let slash = on(&format!("{}/", SERVERS[1]));
        assert!(in_use(&config, &slash, SystemTime::now()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn candidates_start_with_the_active_route() {
        let mut routes = Routes::default();
        routes.active = Some(Route {
            server: SERVERS[3].into(),
            ..routes.active()
        });
        let all = routes.candidates();
        assert_eq!(all[0].server, SERVERS[3]);
        assert_eq!(all.len(), SERVERS.len().min(MOST));
        assert_eq!(all.iter().filter(|r| r.server == SERVERS[3]).count(), 1);
    }
}
