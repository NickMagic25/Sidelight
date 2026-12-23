//! One guard for the whole app: one install or refresh at a time on each device, and one install at a time in all.
//! Held by Auto Refresh's passes, Refresh Now, installs from the computer and the phone, apps updating from GitHub, and
//! uninstalls.

use rust_i18n::t;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What holds a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    Pass,
    RefreshNow,
    ComputerInstall,
    PhoneInstall,
    /// An app updated from its GitHub page.
    AppUpdate,
    /// An app being uninstalled.
    Uninstall,
}

impl Holder {
    fn installs(self) -> bool {
        matches!(
            self,
            Holder::ComputerInstall | Holder::PhoneInstall | Holder::AppUpdate
        )
    }
}

static HELD: Mutex<Vec<(String, Holder)>> = Mutex::new(Vec::new());
/// Reasons to quit (changed with HELD locked): while any, nothing new takes a device.
static CLOSING: AtomicUsize = AtomicUsize::new(0);
static SENDING: AtomicUsize = AtomicUsize::new(0);

fn held() -> std::sync::MutexGuard<'static, Vec<(String, Holder)>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A device held, let go when dropped (a panic included).
#[derive(Debug)]
pub(crate) struct Held {
    udid: String,
}

fn open() -> std::sync::MutexGuard<'static, Vec<(String, Holder)>> {
    let mut held = held();
    while CLOSING.load(Ordering::SeqCst) > 0 {
        drop(held);
        std::thread::sleep(Duration::from_millis(200));
        held = self::held();
    }
    held
}

/// Holds `udid` for `who` once open; `Err` names what has the device, or for an install, any other install.
pub(crate) fn hold(udid: &str, who: Holder) -> Result<Held, Holder> {
    let mut held = open();
    if let Some(h) = in_the_way(&held, udid, who) {
        return Err(h);
    }
    held.push((udid.to_string(), who));
    Ok(Held {
        udid: udid.to_string(),
    })
}

/// What would refuse `hold`, without holding.
pub(crate) fn blocked(udid: &str, who: Holder) -> Option<Holder> {
    in_the_way(&held(), udid, who)
}

fn in_the_way(held: &[(String, Holder)], udid: &str, who: Holder) -> Option<Holder> {
    held.iter()
        .find(|(u, h)| u == udid || (who.installs() && h.installs()))
        .map(|(_, h)| *h)
}

/// What holds `udid` now, if anything.
pub(crate) fn holder(udid: &str) -> Option<Holder> {
    held().iter().find(|(u, _)| u == udid).map(|(_, h)| *h)
}

/// Whether a device is held, a pairing file being sent or a file being saved.
pub(crate) fn any() -> bool {
    !held().is_empty() || SENDING.load(Ordering::SeqCst) > 0
}

/// Before a quit that waits for nothing else: lets an uninstall end, up to `limit`, so what it took off the device
/// comes off Auto Refresh too.
pub(crate) fn let_uninstalls_end(limit: Duration) {
    let since = Instant::now();
    while held().iter().any(|(_, h)| *h == Holder::Uninstall) && since.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A pairing file being sent, or a file being saved, until dropped: `close` waits for it; it waits for nothing (`close` may be waiting for
/// the install sending it).
#[must_use]
pub(crate) struct Sending(());

pub(crate) fn sending() -> Sending {
    SENDING.fetch_add(1, Ordering::SeqCst);
    Sending(())
}

/// For one someone asks for: once open.
pub(crate) fn sending_when_open() -> Sending {
    let _held = open();
    sending()
}

impl Drop for Sending {
    fn drop(&mut self) {
        SENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One reason to quit, standing until `reopen` takes back this one alone (not a quit asked for meanwhile).
#[must_use]
pub(crate) struct Closed(());

impl Closed {
    pub(crate) fn reopen(self) {
        let _held = held();
        CLOSING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Before Sidelight quits (its own update, or the installer asking): nothing new takes a device from now on, and
/// this returns once nothing holds one or is being sent.
pub(crate) fn close() -> Closed {
    {
        let _held = held();
        CLOSING.fetch_add(1, Ordering::SeqCst);
    }
    while any() {
        std::thread::sleep(Duration::from_secs(1));
    }
    Closed(())
}

impl Drop for Held {
    fn drop(&mut self) {
        held().retain(|(u, _)| u != &self.udid);
        log::debug!("{} is free for the next install or refresh", self.udid);
    }
}

/// Words for an install refused because `holder` has the device or is installing.
pub(crate) fn refused(holder: Holder) -> String {
    match holder {
        Holder::Pass | Holder::RefreshNow => t!("busy_refreshing").to_string(),
        Holder::ComputerInstall => t!("busy_computer_installing").to_string(),
        Holder::PhoneInstall => t!("busy_phone_installing").to_string(),
        Holder::AppUpdate => t!("busy_updating_app").to_string(),
        Holder::Uninstall => t!("busy_uninstalling").to_string(),
    }
}

/// Pairing files being sent now (tests that send one take turns with `installs_in_turn`).
#[cfg(test)]
pub(crate) fn sends() -> usize {
    SENDING.load(Ordering::SeqCst)
}

/// Tests that hold an install, and all of this file's, take turns with this: one install refuses another.
#[cfg(test)]
pub(crate) fn installs_in_turn() -> std::sync::MutexGuard<'static, ()> {
    static ONE_INSTALL_AT_A_TIME: Mutex<()> = Mutex::new(());
    ONE_INSTALL_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The guard is the whole app's: each test uses its own made-up devices, and takes turns for installs.

    /// Reopens when dropped, a failed test's too.
    struct Closing(Option<Closed>);

    impl Drop for Closing {
        fn drop(&mut self) {
            if let Some(closed) = self.0.take() {
                closed.reopen();
            }
        }
    }

    fn closing() -> Closing {
        Closing(Some(close()))
    }

    #[test]
    fn refresh_now_during_a_pass_waits() {
        let _turn = installs_in_turn();
        let pass = hold("t1-phone", Holder::Pass).unwrap();
        assert_eq!(
            hold("t1-phone", Holder::RefreshNow).unwrap_err(),
            Holder::Pass
        );
        assert_eq!(holder("t1-phone"), Some(Holder::Pass));
        drop(pass);
        assert!(hold("t1-phone", Holder::RefreshNow).is_ok());
    }

    #[test]
    fn computer_install_during_phone_install_is_refused() {
        let _turn = installs_in_turn();
        let _phone = hold("t2-ipad", Holder::PhoneInstall).unwrap();
        // The same device, and another one: one install at a time in all.
        assert_eq!(
            hold("t2-ipad", Holder::ComputerInstall).unwrap_err(),
            Holder::PhoneInstall
        );
        assert_eq!(
            hold("t2-other", Holder::ComputerInstall).unwrap_err(),
            Holder::PhoneInstall
        );
        // A refresh on another device still goes ahead.
        assert!(hold("t2-other", Holder::Pass).is_ok());
    }

    #[test]
    fn blocked_says_what_holds_without_holding() {
        let _turn = installs_in_turn();
        let _pass = hold("t6-phone", Holder::Pass).unwrap();
        assert_eq!(blocked("t6-phone", Holder::RefreshNow), Some(Holder::Pass));
        assert_eq!(blocked("t6-ipad", Holder::RefreshNow), None);
        assert_eq!(holder("t6-ipad"), None);
    }

    #[test]
    fn held_is_freed_on_drop() {
        let _turn = installs_in_turn();
        drop(hold("t3-phone", Holder::Pass).unwrap());
        assert_eq!(holder("t3-phone"), None);
    }

    #[test]
    fn held_is_freed_on_panic() {
        let _turn = installs_in_turn();
        let _ = std::panic::catch_unwind(|| {
            let _held = hold("t4-phone", Holder::Pass).unwrap();
            panic!("a refresh that goes wrong");
        });
        assert_eq!(holder("t4-phone"), None);
        assert!(hold("t4-phone", Holder::Pass).is_ok());
    }

    #[test]
    fn closing_lets_an_install_finish_and_starts_nothing_new() {
        use std::sync::mpsc::channel;
        let _turn = installs_in_turn();
        let wait = Duration::from_millis(600);
        let install = hold("t7-phone", Holder::PhoneInstall).unwrap();
        let closing = std::thread::spawn(self::closing);
        std::thread::sleep(wait);
        assert!(!closing.is_finished(), "closed with an install under way");
        let (started, heard) = channel();
        let later = std::thread::spawn(move || {
            let held = hold("t7-ipad", Holder::Pass);
            started.send(()).unwrap();
            held.is_ok()
        });
        std::thread::sleep(wait);
        assert!(heard.try_recv().is_err(), "a refresh started while closing");
        drop(install);
        let closed = closing.join().unwrap();
        assert!(heard.try_recv().is_err(), "a refresh started once closed");
        drop(closed);
        heard.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(later.join().unwrap());
    }

    #[test]
    fn closing_waits_for_a_pairing_file_and_never_holds_one_up() {
        let _turn = installs_in_turn();
        let wait = Duration::from_millis(600);
        let install = hold("t8-phone", Holder::ComputerInstall).unwrap();
        let closing = std::thread::spawn(self::closing);
        std::thread::sleep(wait);
        // The install's own pairing file, sent at its end, goes while closing waits.
        let sent = sending();
        drop(install);
        std::thread::sleep(wait);
        assert!(
            !closing.is_finished(),
            "closed with a pairing file going in"
        );
        drop(sent);
        let closed = closing.join().unwrap();
        let asked = std::thread::spawn(|| drop(sending_when_open()));
        std::thread::sleep(wait);
        assert!(!asked.is_finished(), "a pairing file started while closed");
        drop(closed);
        asked.join().unwrap();
    }

    #[test]
    fn a_failed_update_doesnt_undo_a_quit_asked_for_meanwhile() {
        let _turn = installs_in_turn();
        let update = closing();
        let quit = closing();
        drop(update);
        let (started, heard) = std::sync::mpsc::channel();
        let later = std::thread::spawn(move || {
            let held = hold("t9-phone", Holder::Pass);
            started.send(()).unwrap();
            held.is_ok()
        });
        let still_closed = heard.recv_timeout(Duration::from_millis(600)).is_err();
        drop(quit);
        heard.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(later.join().unwrap());
        assert!(still_closed, "a refresh started while the quit stood");
    }

    #[test]
    fn an_uninstall_has_its_device_to_itself_and_no_other() {
        let _turn = installs_in_turn();
        let install = hold("t10-phone", Holder::ComputerInstall).unwrap();
        assert!(hold("t10-phone", Holder::Uninstall).is_err());
        let _uninstall = hold("t10-pad", Holder::Uninstall).unwrap();
        assert_eq!(blocked("t10-pad", Holder::Pass), Some(Holder::Uninstall));
        drop(install);
        assert!(hold("t10-phone", Holder::ComputerInstall).is_ok());
        assert_eq!(refused(Holder::Uninstall), t!("busy_uninstalling"));
    }

    #[test]
    fn a_quit_lets_an_uninstall_end_but_not_for_ever() {
        let _turn = installs_in_turn();
        let long = Duration::from_secs(20);
        let _pass = hold("t11-pad", Holder::Pass).unwrap();
        let from = Instant::now();
        let_uninstalls_end(long);
        assert!(from.elapsed() < Duration::from_secs(5), "waited for a pass");
        let uninstall = hold("t11-phone", Holder::Uninstall).unwrap();
        let_uninstalls_end(Duration::from_millis(300));
        assert!(from.elapsed() >= Duration::from_millis(300));
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            drop(uninstall);
        });
        let_uninstalls_end(long);
        assert_eq!(holder("t11-phone"), None);
        ending.join().unwrap();
    }

    #[test]
    fn app_update_waits_for_a_computer_install() {
        let _turn = installs_in_turn();
        let computer = hold("t5-phone", Holder::ComputerInstall).unwrap();
        // Another device, but one install at a time in all.
        assert!(hold("t5-pad", Holder::AppUpdate).unwrap_err().installs());
        drop(computer);
        let _update = hold("t5-pad", Holder::AppUpdate).unwrap();
        assert_eq!(blocked("t5-pad", Holder::Pass), Some(Holder::AppUpdate));
        assert_eq!(refused(Holder::AppUpdate), t!("busy_updating_app"));
    }
}
