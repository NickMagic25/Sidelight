//! A new machine identity Apple accepts, after -29004. One set up with the serial number nearly always is, one without
//! about 1 time in 20 (`docs/apple-changes.md`). So a couple are tried with it, then many without, several at once,
//! each in its own folder, with a made-up address.

use std::cell::Cell;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use futures::stream::{FuturesUnordered, StreamExt};

use super::login::REFUSED_IDENTITY;
use crate::auth::anisette_data::{AnisetteData, SET_UP};
use crate::auth::{Account, Said};
use crate::routes::{self, Route};
use crate::{AnisetteConfiguration, Error, replace_file, results};

/// The most new identities one sign-in tries, about a minute and a half's worth: all refused 1 time in 100 at 1 in 20
/// accepted, 7 in 100 at 3 in 100.
pub const MOST: u32 = 90;
const AT_ONCE: usize = 6;
/// After this many are refused, new ones are set up without the serial number: Apple has stopped taking it. Until then
/// no more than this go at once either, as the first is nearly always accepted.
const REFUSED_WITH_SERIAL: u32 = 2;
/// Under way on one anisette server, so no free server takes the whole load.
const PER_SERVER: usize = 2;
const TIME: Duration = Duration::from_secs(150);
/// While the serial number is sent, one more goes at once each time this passes: a server may be hanging.
const SLOW: Duration = Duration::from_secs(5);
/// Set-ups a server fails in a row before it's left out.
const SERVER_FAILS: u32 = 2;
/// Answers in a row that are neither yes nor no, before Apple is left alone.
const APPLE_FAULTS: u32 = 6;
/// How often a trial under way asks whether the sign-in is still wanted.
const LOOK: Duration = Duration::from_millis(250);
/// The folders the identities on trial are set up in, under `anisette/`.
const TRIALS: &str = ".trial-";

/// What became of one new identity.
pub(crate) enum Answer<T> {
    Accepted(T),
    /// -29004, in Apple's words
    Refused(String),
    /// Its anisette server didn't set it up
    NotSetUp(Error),
    /// Apple answered neither yes nor no
    Unsure(Error),
}

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// The most identities tried
    pub most: u32,
    pub at_once: usize,
    pub time: Duration,
    pub slow: Duration,
    /// The first are set up with the serial number
    pub serial: bool,
}

/// Runs `trial` (given a server's number, and whether to set up with the serial number) several at a time until one is
/// accepted, then drops the rest. `wanted` errs once the sign-in is no longer wanted; `refused` is told of each refusal.
pub(crate) async fn race<T, F: Future<Output = Answer<T>>>(
    servers: usize,
    limits: Limits,
    trial: impl Fn(usize, bool) -> F,
    wanted: impl Fn() -> Result<(), Error>,
    mut refused: impl FnMut(),
) -> Result<(usize, T), Error> {
    let began = Instant::now();
    // Per server: under way, started, and set-ups failed in a row
    let mut load = vec![(0, 0, 0); servers];
    let (mut started, mut unsure, mut refusals) = (0, 0, 0);
    let mut no = None;
    let mut why = Error::SignInRefused("no anisette server to set up with".into());
    let mut running = FuturesUnordered::new();
    loop {
        wanted()?;
        let late = began.elapsed() >= limits.time;
        let serial = limits.serial && refusals < REFUSED_WITH_SERIAL;
        let few = REFUSED_WITH_SERIAL + began.elapsed().div_duration_f32(limits.slow) as u32;
        let at_once = match serial {
            true => limits.at_once.min(few as usize),
            false => limits.at_once,
        };
        while !late && running.len() < at_once && started < limits.most {
            // The server with the fewest under way, then the fewest started
            let free = (0..servers)
                .filter(|&s| load[s].0 < PER_SERVER && load[s].2 < SERVER_FAILS)
                .min_by_key(|&s| (load[s].0, load[s].1));
            let Some(server) = free else { break };
            (load[server].0, load[server].1) = (load[server].0 + 1, load[server].1 + 1);
            started += 1;
            let answer = trial(server, serial);
            running.push(async move { (server, answer.await) });
        }
        if late || running.is_empty() {
            return Err(no.map_or(why, |words| Error::StillRefused(REFUSED_IDENTITY, words)));
        }
        let Ok(Some((server, answer))) = tokio::time::timeout(LOOK, running.next()).await else {
            continue;
        };
        load[server].0 -= 1;
        match answer {
            Answer::Accepted(made) => return Ok((server, made)),
            Answer::Refused(words) => {
                (load[server].2, unsure) = (0, 0);
                no = Some(words);
                refusals += 1;
                refused();
            }
            Answer::NotSetUp(e) => {
                load[server].2 += 1;
                why = e;
            }
            Answer::Unsure(e) => {
                load[server].2 = 0;
                unsure += 1;
                if unsure == APPLE_FAULTS {
                    return Err(e);
                }
                why = e;
            }
        }
    }
}

/// Sets up new identities through `routes` until Apple accepts one, which takes that route's place; at most `most`.
/// The other arguments are `race`'s.
pub async fn find(
    config: &AnisetteConfiguration,
    routes: &[Route],
    most: u32,
    wanted: impl Fn() -> Result<(), Error>,
    mut refused: impl FnMut(),
) -> Result<AnisetteData, Error> {
    let dir = config.configuration_path();
    if dir.as_os_str().is_empty() {
        return Err(Error::SignInRefused("no data folder to set up in".into()));
    }
    // A test build's mock sets the identities up, so it has to know the folder's name
    let name = at_once_told().map(|_| "test".into());
    let name = name.unwrap_or_else(|| format!("{:016x}", rand::random::<u64>()));
    let scratch = Scratch::new(&dir.join("anisette"), &name);
    let limits = Limits {
        most,
        at_once: at_once_told().unwrap_or(AT_ONCE),
        time: TIME,
        slow: SLOW,
        serial: config.sends_set_up_serial(),
    };
    let (count, mut no) = (Cell::new(0), 0);
    let found = race(
        routes.len(),
        limits,
        |server, serial| {
            count.set(count.get() + 1);
            let folder = scratch.0.join(count.get().to_string());
            let config = match serial {
                true => config.clone(),
                false => config.clone().without_set_up_serial(),
            };
            try_one(config, &routes[server], folder)
        },
        wanted,
        || {
            no += 1;
            refused();
        },
    )
    .await;
    let done = match found {
        Ok((server, (data, folder))) => {
            let installed = install(config, &routes[server], &folder).await;
            installed.map(|()| data)
        }
        Err(e) => Err(e),
    };
    log::info!(
        "Sign-in: {} new identities set up, {no} refused",
        count.get()
    );
    let outcome = done.as_ref().map_or_else(results::outcome, |_| "ok".into());
    let route = done.as_ref().ok().map(|data| &data.route);
    results::record(dir, "identity search", route, &outcome);
    done
}

/// A test build's other `AT_ONCE`, as the mock Apple answers in a set order.
fn at_once_told() -> Option<usize> {
    let told = option_env!("SIDELIGHT_TEST_SWITCHES")
        .and_then(|_| std::env::var("SIDELIGHT_TEST_AT_ONCE").ok());
    told.and_then(|n| n.parse().ok())
}

/// A set-up that failed: the server's fault, unless it was Apple that did.
fn not_set_up<T>(e: Error) -> Answer<T> {
    match Said::of(&e) {
        Said::ServiceFailed(_) | Said::Unreachable => Answer::Unsure(e),
        _ => Answer::NotSetUp(e),
    }
}

/// One new identity, set up in `folder` and tried with an address nobody has.
async fn try_one(
    config: AnisetteConfiguration,
    route: &Route,
    folder: PathBuf,
) -> Answer<(AnisetteData, PathBuf)> {
    let applied = routes::apply(&config, route).set_configuration_path(folder.clone());
    let data = match AnisetteData::made(applied, config, route.clone()).await {
        Ok(data) => data,
        Err(e) => return not_set_up(e),
    };
    let mut account = match Account::new_with_anisette(data.clone()) {
        Ok(account) => account,
        Err(e) => return Answer::Unsure(e),
    };
    // Any password does: the address belongs to nobody. Apple's answer about the account (unknown, or locked) means
    // this identity got through
    let hex = || format!("{:016x}", rand::random::<u64>());
    let email = format!("sidelight-check-{}@gmail.com", hex());
    match account.password_step(&email, &hex()).await {
        Err(Error::AuthSrpWithMessage(crate::ENTERED_WRONG | crate::ACCOUNT_LOCKED, _)) => {
            Answer::Accepted((data, folder))
        }
        Err(Error::AuthSrpWithMessage(REFUSED_IDENTITY, words)) => Answer::Refused(words),
        Err(e @ Error::Anisette(_)) => Answer::NotSetUp(e),
        Err(e) => Answer::Unsure(e),
        Ok(_) => Answer::Unsure(Error::Parse),
    }
}

/// The identity accepted, set up in `folder`, takes its place in the route's own.
async fn install(
    config: &AnisetteConfiguration,
    route: &Route,
    folder: &Path,
) -> Result<(), Error> {
    let _one = SET_UP.lock().await;
    let to = routes::apply(config, route);
    let to = to.configuration_path();
    fs::create_dir_all(to)?;
    let made = fs::read(folder.join("state.plist"))?;
    Ok(replace_file(&to.join("state.plist"), &made)?)
}

/// The folder the identities on trial are set up in, gone when the search ends, however it ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(dir: &Path, name: &str) -> Scratch {
        // One left behind by a program closed mid-search
        for old in fs::read_dir(dir).into_iter().flatten().flatten() {
            let made = old.metadata().and_then(|m| m.modified());
            let stale = made.is_ok_and(|made| {
                SystemTime::now()
                    .duration_since(made)
                    .is_ok_and(|age| age > Duration::from_secs(3600))
            });
            if stale && old.file_name().to_string_lossy().starts_with(TRIALS) {
                let _ = fs::remove_dir_all(old.path());
            }
        }
        Scratch(dir.join(format!("{TRIALS}{name}")))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const LIMITS: Limits = Limits {
        most: 60,
        at_once: 6,
        time: Duration::from_secs(20),
        slow: Duration::from_secs(20),
        serial: false,
    };

    fn run<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(work)
    }

    #[test]
    fn a_server_isnt_blamed_for_apple_failing_at_a_set_up() {
        use omnisette::AnisetteError::{AppleFailed, ServerFailed};
        let busy = not_set_up::<()>(AppleFailed("HTTP 503".into()).into());
        assert!(matches!(busy, Answer::Unsure(_)));
        let down = not_set_up::<()>(ServerFailed("answered 502".into()).into());
        assert!(matches!(down, Answer::NotSetUp(_)));
    }

    fn refused() -> Answer<u32> {
        Answer::Refused("mismatch".into())
    }

    fn words(failed: Result<(usize, u32), Error>) -> String {
        failed.map(|_| ()).unwrap_err().to_string()
    }

    /// Counts the trials under way, and the most there were at once, per server and in all.
    #[derive(Default)]
    struct Seen {
        started: Cell<u32>,
        now: RefCell<[u32; 5]>,
        most: Cell<u32>,
        most_on_one: Cell<u32>,
        dropped: Cell<u32>,
    }

    impl Seen {
        /// A trial on `server` that answers after `wait`.
        async fn trial(&self, server: usize, wait: u64, answer: Answer<u32>) -> Answer<u32> {
            struct Under<'a>(&'a Seen, usize, bool);
            impl Drop for Under<'_> {
                fn drop(&mut self) {
                    self.0.now.borrow_mut()[self.1] -= 1;
                    if !self.2 {
                        self.0.dropped.set(self.0.dropped.get() + 1);
                    }
                }
            }
            self.started.set(self.started.get() + 1);
            self.now.borrow_mut()[server] += 1;
            let mut under = Under(self, server, false);
            let now = *self.now.borrow();
            self.most.set(self.most.get().max(now.iter().sum()));
            self.most_on_one
                .set(self.most_on_one.get().max(now[server]));
            tokio::time::sleep(Duration::from_millis(wait)).await;
            under.2 = true;
            answer
        }
    }

    /// The search's folder goes with it, and so does one an earlier run left; one just made may be another program's.
    #[cfg(not(windows))] // a folder's age can't be set there this way
    #[test]
    fn no_trial_folder_is_left() {
        let dir = std::env::temp_dir().join(format!("sidelight-trials-{}", std::process::id()));
        let there = |name: &str| dir.join(format!("{TRIALS}{name}")).exists();
        for name in ["old", "new"] {
            fs::create_dir_all(dir.join(format!("{TRIALS}{name}/1"))).unwrap();
        }
        let old = fs::File::open(dir.join(format!("{TRIALS}old"))).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        let scratch = Scratch::new(&dir, "this");
        fs::create_dir_all(scratch.0.join("1")).unwrap();
        assert_eq!(
            (there("old"), there("new"), there("this")),
            (false, true, true)
        );
        drop(scratch);
        assert!(!there("this"));
        fs::remove_dir_all(dir).unwrap();
    }

    /// Also over a refused one another program has open, which Windows won't replace or remove.
    #[test]
    fn the_accepted_one_takes_its_routes_place() {
        let dir = std::env::temp_dir().join(format!("sidelight-accepted-{}", std::process::id()));
        let folder = dir.join("anisette/.trial-this/1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("state.plist"), "accepted").unwrap();
        fs::write(dir.join("state.plist"), "refused").unwrap();
        let mut held = fs::File::options();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut held, 1 | 2); // read and write, not delete
        let held = held.read(true).open(dir.join("state.plist")).unwrap();
        let config = AnisetteConfiguration::default().set_configuration_path(dir.clone());
        run(install(
            &config,
            &routes::Routes::default().active(),
            &folder,
        ))
        .unwrap();
        assert_eq!(fs::read(dir.join("state.plist")).unwrap(), b"accepted");
        drop(held);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_first_accepted_ends_it_and_the_rest_are_dropped() {
        let seen = Seen::default();
        let n = Cell::new(0);
        let found = run(race(
            5,
            LIMITS,
            |server, _| {
                n.set(n.get() + 1);
                let (wait, answer) = match n.get() {
                    3 => (10, Answer::Accepted(7)),
                    _ => (5000, refused()),
                };
                seen.trial(server, wait, answer)
            },
            || Ok(()),
            || {},
        ));
        assert!(
            matches!(found, Ok((2, 7))),
            "the third, on the third server"
        );
        assert_eq!(seen.started.get(), 6);
        assert_eq!(seen.dropped.get(), 5, "the others stop at once");
    }

    #[test]
    fn six_at_once_and_two_on_one_server_up_to_the_most() {
        let seen = Seen::default();
        let told = Cell::new(0);
        let failed = run(race(
            5,
            Limits { most: 20, ..LIMITS },
            |server, _| seen.trial(server, 5, refused()),
            || Ok(()),
            || told.set(told.get() + 1),
        ));
        assert!(words(failed).contains("mismatch"));
        assert_eq!((seen.started.get(), told.get()), (20, 20));
        assert_eq!((seen.most.get(), seen.most_on_one.get()), (6, 2));

        let seen = Seen::default();
        let _ = run(race(
            1,
            Limits { most: 9, ..LIMITS },
            |server, _| seen.trial(server, 5, refused()),
            || Ok(()),
            || {},
        ));
        assert_eq!((seen.started.get(), seen.most.get()), (9, 2), "one server");
    }

    /// Two at a time with the serial number, until two are refused; then the rest, six at once, without it.
    #[test]
    fn the_serial_is_dropped_once_two_are_refused() {
        let seen = Seen::default();
        let sent = RefCell::new(vec![]);
        let limits = Limits {
            most: 20,
            serial: true,
            ..LIMITS
        };
        let _ = run(race(
            5,
            limits,
            |server, serial| {
                sent.borrow_mut()
                    .push((serial, seen.now.borrow().iter().sum::<u32>()));
                seen.trial(server, 5, refused())
            },
            || Ok(()),
            || {},
        ));
        let sent = sent.into_inner();
        let with = sent.iter().take_while(|(serial, _)| *serial).count();
        assert!((2..=3).contains(&with), "{sent:?}");
        assert!(sent[with..].iter().all(|(serial, _)| !serial), "{sent:?}");
        assert!(
            sent[..with].iter().all(|(_, others)| *others < 2),
            "{sent:?}"
        );
        assert_eq!((sent.len(), seen.most.get()), (20, 6));
    }

    /// The serial number isn't to blame for a server that hangs or fails, and others aren't kept waiting by it.
    #[test]
    fn slow_servers_are_joined_by_others_still_with_the_serial() {
        let sent = RefCell::new(vec![]);
        let seen = Seen::default();
        let limits = Limits {
            slow: Duration::from_millis(100),
            serial: true,
            ..LIMITS
        };
        let began = std::time::Instant::now();
        let found = run(race(
            5,
            limits,
            |server, serial| {
                sent.borrow_mut().push(serial);
                let (wait, answer) = match server {
                    0 | 1 => (60_000, refused()),
                    2 => (5, Answer::NotSetUp(Error::Parse)),
                    _ => (5, Answer::Accepted(7)),
                };
                seen.trial(server, wait, answer)
            },
            || Ok(()),
            || {},
        ));
        assert!(matches!(found, Ok((3 | 4, 7))));
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(sent.borrow().iter().all(|serial| *serial));
    }

    #[test]
    fn a_server_that_cant_set_one_up_twice_is_left_out() {
        let seen = Seen::default();
        let dead = Cell::new(0);
        let failed = run(race(
            2,
            Limits { most: 20, ..LIMITS },
            |server, _| {
                if server == 0 {
                    dead.set(dead.get() + 1);
                }
                let answer = match server {
                    0 => Answer::NotSetUp(Error::Parse),
                    _ => refused(),
                };
                seen.trial(server, 5, answer)
            },
            || Ok(()),
            || {},
        ));
        // Two are under way there when the first failure comes back, so one more may start
        assert!(dead.get() <= 3, "{}", dead.get());
        assert_eq!(seen.started.get(), 20, "the other server takes the rest");
        assert!(words(failed).contains("mismatch"));

        let seen = Seen::default();
        let failed = run(race(
            2,
            LIMITS,
            |server, _| seen.trial(server, 5, Answer::NotSetUp(Error::Parse)),
            || Ok(()),
            || {},
        ));
        assert!(seen.started.get() <= 6, "{}", seen.started.get());
        assert_eq!(words(failed), Error::Parse.to_string(), "why, not -29004");
    }

    #[test]
    fn apple_answering_neither_way_ends_it() {
        let seen = Seen::default();
        let failed = run(race(
            5,
            LIMITS,
            |server, _| seen.trial(server, 5, Answer::Unsure(Error::Parse)),
            || Ok(()),
            || {},
        ));
        assert!(seen.started.get() <= 11, "{}", seen.started.get());
        assert_eq!(words(failed), Error::Parse.to_string());
    }

    #[test]
    fn a_sign_in_no_longer_wanted_stops_the_trials() {
        let seen = Seen::default();
        let began = std::time::Instant::now();
        let asked = Cell::new(0);
        let failed = run(race(
            5,
            LIMITS,
            |server, _| seen.trial(server, 60_000, refused()),
            || {
                asked.set(asked.get() + 1);
                match asked.get() {
                    1 | 2 => Ok(()),
                    _ => Err(Error::Certificate("cancelled".into())),
                }
            },
            || {},
        ));
        assert!(words(failed).contains("cancelled"));
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(seen.dropped.get(), seen.started.get());
    }

    #[test]
    fn it_gives_up_when_the_time_is_up() {
        let seen = Seen::default();
        let failed = run(race(
            5,
            Limits {
                time: Duration::from_millis(300),
                ..LIMITS
            },
            |server, _| seen.trial(server, 100, refused()),
            || Ok(()),
            || {},
        ));
        assert!(words(failed).contains("mismatch"));
        assert!(seen.started.get() < 30, "{}", seen.started.get());
    }
}
