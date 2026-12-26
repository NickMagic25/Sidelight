//! Installing from the phone: a page served on the computer's own tailnet, through the Tailscale helper, where the
//! phone uploads an app and taps Install.

pub(crate) mod files;
pub(crate) mod phones;
mod server;
mod upload;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Instant;

use chrono::Utc;
use rust_i18n::t;
use sidelight_store::AccountStore;
use sidelight_utils::{PlistInfoTrait, installs};

use crate::background::{Threads, run};
use crate::install::SignWith;
use crate::remote::{self, reach, setup};
use crate::screen::plain_error;
use crate::screen::progress::{CANCELLED, NOTE};
use server::{Progress, Shared};

/// Serves the page while Settings' switch is on (off the window's thread: telling the helper takes up to 10 s).
pub fn apply() {
    remote::set_page(|| {
        let store = AccountStore::load_sync(&Some(remote::store_path()));
        store.is_ok_and(|s| s.phone_install()).then(page).flatten()
    });
}

/// The page's server on 127.0.0.1, started the first time the switch is on and kept while Sidelight runs (it answers
/// only requests carrying its key, which only the helper has): its port and key.
fn page() -> Option<(u16, String)> {
    static PAGE: OnceLock<Option<(u16, String)>> = OnceLock::new();
    PAGE.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| log::warn!("Phone install: can't listen: {e}"))
            .ok()?;
        let port = listener.local_addr().ok()?.port();
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let shared = Arc::new(Shared {
            key: key.clone(),
            hosts: Mutex::new(Vec::new()),
            upload: Mutex::new(None),
            progress: Mutex::new(Progress::default()),
            questions: Default::default(),
            awake: server::awake(),
        });
        // Many threads: one request waiting (on the helper, a phone) doesn't hold up the others.
        let _ = run(Threads::Many, move || async move {
            match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => server::run(listener, shared).await,
                Err(e) => log::warn!("Phone install: can't listen: {e}"),
            }
        });
        log::info!("Phone install: the page is on");
        Some((port, key))
    })
    .clone()
}

/// The computer's own tailnet IPv4 address, the only `Host` taken; none while Tailscale isn't running.
async fn own_hosts() -> Vec<String> {
    let Some(h) = remote::ready_handle().await else {
        return Vec::new();
    };
    let Ok(status) = h.status().await else {
        return Vec::new();
    };
    let hosts = status.self_ips.iter().filter(|ip| ip.is_ipv4());
    hosts.map(|ip| ip.to_string()).collect()
}

/// Test builds (made with `SIDELIGHT_TEST_SWITCHES` set): the test pieces below and in `server.rs` are in them only.
const TEST_BUILD: bool = option_env!("SIDELIGHT_TEST_SWITCHES").is_some();

/// Test builds: the test apps in `SIDELIGHT_PHONE_TEST_FILES`, offered for download on the page.
fn test_files_dir() -> Option<PathBuf> {
    std::env::var_os("SIDELIGHT_PHONE_TEST_FILES")
        .filter(|_| TEST_BUILD)
        .map(PathBuf::from)
}

fn test_files() -> Vec<String> {
    let Some(dir) = test_files_dir() else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ipa"))
        .collect();
    names.sort();
    names
}

/// `POST /install` with `{"phone", "refresh"}`: the waiting app to the phone chosen on the page.
fn install(
    shared: Arc<Shared>,
    caller: Option<IpAddr>,
    udid: String,
    refresh: bool,
) -> hyper::Response<server::Body> {
    let busy = || reply(409, "An install is already running.");
    if shared.progress.lock().unwrap().running {
        return busy();
    }
    // The settings and certificates read before the lock, which the page's state waits on; then busy checked again.
    let store = AccountStore::load_sync(&Some(remote::store_path())).unwrap_or_default();
    let set_up = phones::set_up(&store);
    if !phones::may_install(caller, &set_up) {
        return reply(403, &t!("phone_page_not_recognised"));
    }
    if let Some(holder) = crate::busy::blocked(&udid, crate::busy::Holder::PhoneInstall) {
        return reply(409, &crate::busy::refused(holder));
    }
    let certificates =
        sidelight_utils::own_certificate::load_all(&crate::defaults::get_data_path());
    let (package, id) = {
        let mut progress = shared.progress.lock().unwrap();
        if progress.running {
            return busy();
        }
        let Some((package, id, app)) = shared
            .upload
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|u| Some((u.ready()?.clone(), u.id.clone(), u.facts())))
        else {
            return reply(400, "Upload an app first.");
        };
        let original_id = package.get_bundle_identifier();
        let phone = set_up.iter().find(|p| p.udid == udid);
        *progress = Progress {
            words: t!("progress_preparing").to_string(),
            percent: 5,
            running: true,
            id: Utc::now().timestamp_millis() as u64,
            app,
            phone: phone.map_or(serde_json::Value::Null, |p| {
                phone_entry(p, &store, &certificates, original_id.as_deref())
            }),
            refresh,
            icon: None,
            caller,
        };
        (package, id)
    };
    let _ = run(Threads::Many, move || async move {
        let started = Instant::now();
        let icon = package
            .app_icon_data
            .as_deref()
            .and_then(crate::screen::icon_png);
        shared.progress.lock().unwrap().icon = icon.map(bytes::Bytes::from);
        let store = AccountStore::load_sync(&Some(remote::store_path())).unwrap_or_default();
        let phone = store
            .get_refresh_device(&udid)
            .map(|p| p.shown_name().to_string())
            .unwrap_or_default();
        let app = package.get_name().unwrap_or_default();
        remote::notice(&t!("phone_install_started", app = app, phone = phone));
        let questions = &shared.questions;
        questions.list_met.store(false, Ordering::Relaxed);
        questions.said_no.store(false, Ordering::Relaxed);
        let window = mpsc::channel();
        let mut apple_id_signed = true;
        let work = install_to(
            &package,
            &udid,
            refresh,
            &shared,
            started,
            (window.0.clone(), window.1),
            &mut apple_id_signed,
        );
        let result = questions.around(work).await;
        let (words, percent) = last_step(&result, questions);
        log::info!(
            "Phone install: {} after {:.1} s",
            match percent {
                100 => "installed",
                CANCELLED => "cancelled",
                _ => "failed",
            },
            started.elapsed().as_secs_f64()
        );
        if result.is_ok() {
            let installed = upload::installed(&mut shared.upload.lock().unwrap(), &id);
            drop(installed); // its files removed here, the lock already let go
        }
        if result.is_err() {
            let _ = window.0.send((words.clone(), percent)); // a finished install already sent its 100
        }
        tell_window(Heard::Ended);
        // The window words its failure itself; the phone and the notice get the same plain words.
        let words = match words.strip_prefix("Error: ") {
            // The phone is reached over Tailscale, so its own advice, not the cable's.
            Some(raw) if plain_error::connection_lost(raw) => {
                t!("phone_page_connection_lost").into()
            }
            // Never an Apple TV: `phones::set_up` leaves them out.
            Some(raw) => plain_error::failure(raw, apple_id_signed, false).body,
            None => words,
        };
        match percent {
            100 => remote::notice(&t!("phone_install_done", app = app, phone = phone)),
            CANCELLED => {}
            _ => remote::notice(&t!(
                "phone_install_failed",
                app = app,
                phone = phone,
                error = words
            )),
        }
        let mut progress = shared.progress.lock().unwrap();
        (progress.words, progress.percent, progress.running) = (words, percent, false);
    });
    reply(202, "")
}

/// An install's last words and how far it got, for the page and the window.
fn last_step(
    result: &Result<(), String>,
    questions: &crate::certificate_reset::OnPage,
) -> (String, i32) {
    match result {
        Ok(()) => (t!("progress_complete").to_string(), 100),
        // A list to pick a certificate from isn't shown on the phone.
        Err(_) if questions.list_met.load(Ordering::Relaxed) => {
            (t!("phone_install_finish_at_computer").to_string(), -1)
        }
        Err(_) if questions.said_no.load(Ordering::Relaxed) => (String::new(), CANCELLED),
        Err(e) => (format!("Error: {e}"), -1),
    }
}

/// What the window hears of installs from the phone.
#[derive(Debug, Clone)]
pub(crate) enum Heard {
    /// One under way: its steps, to show as if Install had been pressed at the computer.
    Started {
        steps: crate::subscriptions::Progress,
        app: String,
        icon: Option<Vec<u8>>,
        device: sidelight_utils::Device,
        apple_id_signed: bool,
    },
    Ended,
}

type Line = (Mutex<mpsc::Sender<Heard>>, Mutex<mpsc::Receiver<Heard>>);

fn to_window() -> &'static Line {
    static LINE: OnceLock<Line> = OnceLock::new();
    LINE.get_or_init(|| {
        let (said, heard) = mpsc::channel();
        (Mutex::new(said), Mutex::new(heard))
    })
}

fn tell_window(heard: Heard) {
    let _ = to_window().0.lock().unwrap().send(heard);
}

/// The next thing the window hears, waiting until there is one.
pub(crate) fn next_heard() -> Option<Heard> {
    to_window().1.lock().ok()?.recv().ok()
}

fn reply(code: u16, error: &str) -> hyper::Response<server::Body> {
    let code = hyper::StatusCode::from_u16(code).unwrap_or_default();
    server::json(code, serde_json::json!({ "error": error }))
}

/// Whether the caller is a phone Sidelight recognises, by its saved address.
pub(super) fn recognised(caller: Option<IpAddr>) -> bool {
    let store = AccountStore::load_sync(&Some(remote::store_path())).unwrap_or_default();
    phones::may_install(caller, &phones::set_up(&store))
}

/// The phones for the page (`GET /phones`): those an app can go to, which is calling (by its saved address, else
/// confirmed by trying each pairing at the caller's address, which is then saved), and how the app waiting, if any,
/// would go to each.
pub(super) async fn phones_for(
    caller: Option<IpAddr>,
    original_id: Option<String>,
) -> serde_json::Value {
    let store_path = remote::store_path();
    let store = AccountStore::load_sync(&Some(store_path.clone())).unwrap_or_default();
    let set_up = phones::set_up(&store);
    let handle = remote::ready_handle().await;
    let calling = match (caller, &handle) {
        (Some(caller), Some(handle)) => {
            let answers = |phone: sidelight_store::RefreshDevice| async move {
                let _reaching = remote::begin_reach(&phone.udid)?;
                setup::is_at(&phone, caller, handle).await
            };
            phones::calling(caller, &set_up, answers).await
        }
        _ => None,
    };
    if let Some((udid, Some(link))) = &calling {
        log::info!("Phone install: the calling phone recognised by its pairing");
        let _ = reach::save_link(&store_path, udid, link.clone());
    }
    let calling = calling.map(|(udid, _)| udid);
    let certificates =
        sidelight_utils::own_certificate::load_all(&crate::defaults::get_data_path());
    let problem = if set_up.is_empty() {
        Some(t!("phone_page_no_phones").to_string())
    } else if calling.is_none() {
        Some(t!("phone_page_not_recognised").to_string())
    } else {
        None
    };
    let phones: Vec<serde_json::Value> = set_up
        .iter()
        .filter(|_| calling.is_some()) // nothing offered to a caller not recognised
        .map(|phone| {
            let mut entry = phone_entry(phone, &store, &certificates, original_id.as_deref());
            entry["calling"] = (calling.as_deref() == Some(phone.udid.as_str())).into();
            entry
        })
        .collect();
    serde_json::json!({ "phones": phones, "problem": problem })
}

/// One phone as the page shows it, with how the app waiting (`original_id`), if any, would go to it.
fn phone_entry(
    phone: &sidelight_store::RefreshDevice,
    store: &AccountStore,
    certificates: &[sidelight_utils::own_certificate::OwnCertificate],
    original_id: Option<&str>,
) -> serde_json::Value {
    let certificate = phones::signs_with_certificate(store, certificates, phone);
    let plan = original_id
        .filter(|_| !certificate)
        .map(|id| phones::plan(id, phone, store));
    serde_json::json!({
        "udid": phone.udid,
        "name": phone.shown_name(),
        "certificate": certificate,
        "plan": plan.as_ref().and_then(|p| p.as_ref().ok()),
        "refused": plan.and_then(Result::err),
    })
}

/// How the phone is reached.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Route {
    /// By cable or on the computer's own network.
    Local,
    Direct,
    Relayed,
}

/// Finds the phone: connected here if it is, else through Tailscale (the link saved, as a refresh does), holding it
/// meanwhile against a refresh reaching it too. The error is the words to show.
pub(crate) async fn find(
    phone: &sidelight_store::RefreshDevice,
) -> Result<(sidelight_utils::Device, Route, Option<remote::Reaching>), String> {
    // Test builds: `SIDELIGHT_PHONE_ROUTE=tailscale` goes through Tailscale even when the phone is here.
    let forced =
        TEST_BUILD && std::env::var("SIDELIGHT_PHONE_ROUTE").is_ok_and(|v| v == "tailscale");
    let local = (!forced)
        .then(|| crate::screen::connected_devices())
        .flatten()
        .and_then(|c| c.lock().ok()?.get(&phone.udid).cloned());
    if let Some(device) = local {
        return Ok((device, Route::Local, None));
    }
    let reaching = remote::begin_reach(&phone.udid)
        .ok_or_else(|| crate::busy::refused(crate::busy::Holder::Pass))?;
    let (device, link, direct) = reach::reach(phone).await.map_err(|state| match state {
        // Sidelight can't tell mobile data alone from out of reach: one line says what's needed.
        remote::PhoneState::NotReachable => t!("phone_page_needs_wifi").to_string(),
        state => state.line(Utc::now()),
    })?;
    let _ = reach::save_link(&remote::store_path(), &phone.udid, link);
    let route = if direct {
        Route::Direct
    } else {
        Route::Relayed
    };
    Ok((device, route, Some(reaching)))
}

/// Roughly how a relay sends an app, in bytes a second: a 1.2 GB app went at 1.24 MB/s on slow home Wi-Fi.
const RELAYED_SPEED: u64 = 1_200_000;

/// The page's check before Install (`POST /reach`): whether the phone can be reached now and how, and, for a large app
/// through a relay, roughly how long sending it will take.
pub(super) async fn reach_check(udid: &str, size: u64) -> serde_json::Value {
    let store = AccountStore::load_sync(&Some(remote::store_path())).unwrap_or_default();
    let Some(phone) = phones::set_up(&store).into_iter().find(|p| p.udid == udid) else {
        return serde_json::json!({ "problem": t!("phone_page_not_set_up") });
    };
    match find(&phone).await {
        Ok((_, route, _)) => {
            let minutes = (size / RELAYED_SPEED).div_ceil(60);
            let slow = route == Route::Relayed && size > 100_000_000;
            let note = slow.then(|| t!("phone_page_relayed_time", minutes = minutes).to_string());
            serde_json::json!({ "route": route, "note": note })
        }
        Err(problem) => serde_json::json!({ "problem": problem }),
    }
}

/// The ID this app was last installed with on `device`, while that copy is still there and `sign_with` can update it: the
/// phone's page has no ID to type, so an app given one at the computer would else get a second copy.
async fn earlier_id(
    package: &sidelight_utils::Package,
    device: &sidelight_utils::Device,
    sign_with: &SignWith,
) -> Result<Option<String>, String> {
    let own_id = package.get_bundle_identifier().unwrap_or_default();
    let kept = installs::on_device(&crate::defaults::get_data_path(), &device.udid);
    let ours = |k: &&installs::Kept| installs::same_id(&k.original_id, &own_id);
    let Some(last) = kept.iter().rev().find(ours) else {
        return Ok(None);
    };
    let _awake = device.kept_awake().await.map_err(|e| e.to_string())?;
    let copies = device.installed_copies(vec![last.copy.id.clone()]).await;
    let copies = copies.map_err(|e| e.to_string())?;
    let there = copies.iter().find(|copy| {
        installs::kept_of(&kept, copy).is_some()
            && match sign_with {
                SignWith::Certificate(cert) => {
                    cert.profiles.iter().any(|p| p.allows(&copy.signed_as))
                }
                SignWith::AppleId(account) => {
                    copy.signed_as.split('.').next() == Some(account.team_id().as_str())
                }
            }
    });
    Ok(there.map(|copy| copy.id.clone()))
}

/// Installs the app on the phone. `apple_id_signed` is left saying whether an Apple ID signed it, as the failure's
/// words depend on it.
async fn install_to(
    package: &sidelight_utils::Package,
    udid: &str,
    refresh: bool,
    shared: &Arc<Shared>,
    started: Instant,
    (window, window_steps): (mpsc::Sender<(String, i32)>, mpsc::Receiver<(String, i32)>),
    apple_id_signed: &mut bool,
) -> Result<(), String> {
    let _awake = crate::awake::KeepAwake::hold(server::AWAKE);
    let store_path = remote::store_path();
    let store = AccountStore::load_sync(&Some(store_path.clone())).map_err(|e| e.to_string())?;
    let phone = phones::set_up(&store)
        .into_iter()
        .find(|p| p.udid == udid)
        .ok_or_else(|| t!("phone_page_not_set_up").to_string())?;
    let _held = crate::busy::hold(&phone.udid, crate::busy::Holder::PhoneInstall)
        .map_err(crate::busy::refused)?;
    let original = package.get_bundle_identifier().unwrap_or_default();
    let data = crate::defaults::get_data_path();
    if crate::server::transfer::holds_install(&data, &phone.udid, &original) {
        return Err(t!("transfer_holds_install").into());
    }

    let (device, route, _reaching) = find(&phone).await?;
    log::info!(
        "Phone install: the phone found ({route:?}) at {:.1} s",
        started.elapsed().as_secs_f64()
    );
    // The phone's own "Sign with", as at the computer: your own certificate, else the Apple ID the plan picks.
    let certificates =
        sidelight_utils::own_certificate::load_all(&crate::defaults::get_data_path());
    let (sign_with, custom_identifier, second_copy) =
        match crate::sign_with::sign_with(&store, &certificates, Some(&device)) {
            Some(SignWith::Certificate(cert)) => (SignWith::Certificate(cert), None, false),
            _ => {
                let original_id = package.get_bundle_identifier().unwrap_or_default();
                let plan = phones::plan(&original_id, &phone, &store)?;
                let account = store
                    .get_account(&plan.account)
                    .cloned()
                    .ok_or_else(|| t!("error_sign_in_first").to_string())?;
                log::info!(
                    "Phone install: to {} ({}, Auto Refresh {})",
                    phone.shown_name(),
                    if plan.custom_identifier.is_some() {
                        "replacing the app on its list"
                    } else if plan.second_copy {
                        "a second copy: the phone's Apple ID can't sign"
                    } else {
                        "with Sidelight's own ID"
                    },
                    if refresh { "on" } else { "off" }
                );
                (
                    SignWith::AppleId(account),
                    plan.custom_identifier,
                    plan.second_copy,
                )
            }
        };
    *apple_id_signed = matches!(sign_with, SignWith::AppleId(_));
    if !*apple_id_signed {
        log::info!(
            "Phone install: to {} with your own certificate",
            phone.shown_name()
        );
    }

    let mut options = crate::install::start_options(&package);
    options.custom_identifier = match custom_identifier {
        None if !second_copy => earlier_id(package, &device, &sign_with).await?,
        id => id,
    };
    options.refresh = refresh;
    tell_window(Heard::Started {
        steps: Arc::new(Mutex::new(window_steps)),
        app: package.get_name().unwrap_or_default(),
        icon: package.app_icon_data.clone(),
        device: device.clone(),
        apple_id_signed: *apple_id_signed,
    });
    let (steps, said) = mpsc::channel::<(String, i32)>();
    let shown = shared.clone();
    let forward = std::thread::spawn(move || {
        for (words, percent) in said {
            if percent == NOTE {
                let _ = window.send((words, percent)); // a note for the window's finished page, not a step
                continue;
            }
            log::info!(
                "Phone install: step {percent} at {:.1} s",
                started.elapsed().as_secs_f64()
            );
            let _ = window.send((words.clone(), percent));
            let mut p = shown.progress.lock().unwrap();
            p.words = words;
            p.percent = percent;
        }
    });
    let mut store = Some(store);
    let installed = crate::install::run_installation(
        package,
        Some(&device),
        &options,
        Some(&sign_with),
        store.as_mut(),
        &steps,
    )
    .await;
    drop(steps);
    let _ = forward.join(); // every step shown before the last word
    if let SignWith::AppleId(account) = &sign_with {
        crate::refresh::note_signing(&store_path, account.email(), installed.as_ref().map(|_| ()));
    }
    installed.map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering::Relaxed;

    use super::*;

    /// A no pressed on the phone goes back there; a question left unanswered, or a list the phone isn't shown, still
    /// says how the install ended.
    #[test]
    fn a_no_on_the_phone_is_not_a_failure() {
        let questions = crate::certificate_reset::OnPage::default();
        let ended = || last_step(&Err(t!("error_install_cancelled").into()), &questions).1;
        assert_eq!(ended(), -1, "nobody answered");
        questions.said_no.store(true, Relaxed);
        assert_eq!(ended(), CANCELLED);
        assert!(include_str!("page.html").contains(&format!("const CANCELLED = {CANCELLED};")));
        assert_eq!(last_step(&Ok(()), &questions).1, 100);
        questions.said_no.store(false, Relaxed);
        questions.list_met.store(true, Relaxed);
        assert_eq!(ended(), -1, "a list");
    }
}
