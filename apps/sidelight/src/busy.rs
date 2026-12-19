//! One guard for the whole app: one install or refresh at a time on each device, and one install at a time in all.
//! Held by Auto Refresh's passes, Refresh Now, installs from the computer and the phone, and apps updating from GitHub.

use rust_i18n::t;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// What holds a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    Pass,
    RefreshNow,
    ComputerInstall,
    PhoneInstall,
    /// An app updated from its GitHub page.
    AppUpdate,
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
/// Set (with HELD locked) while Sidelight is about to quit: nothing new takes a device.
static CLOSING: AtomicBool = AtomicBool::new(false);

fn held() -> std::sync::MutexGuard<'static, Vec<(String, Holder)>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A device held, let go when dropped (a panic included).
#[derive(Debug)]
pub(crate) struct Held {
    udid: String,
}

/// Holds `udid` for `who`; `Err` names what has the device, or for an install, any other install.
/// Waits while Sidelight is closing.
pub(crate) fn hold(udid: &str, who: Holder) -> Result<Held, Holder> {
    let mut held = held();
    while CLOSING.load(Ordering::SeqCst) {
        drop(held);
        std::thread::sleep(Duration::from_millis(200));
        held = self::held();
    }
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

/// Whether anything holds any device.
pub(crate) fn any() -> bool {
    !held().is_empty()
}

/// Before Sidelight quits (its own update, or the installer asking): nothing new takes a device from now on, and
/// this returns once what holds one has finished. `reopen` undoes it if Sidelight stays after all.
pub(crate) fn close() {
    {
        let _held = held();
        CLOSING.store(true, Ordering::SeqCst);
    }
    while any() {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Lets installs and refreshes start again after `close`.
pub(crate) fn reopen() {
    let _held = held();
    CLOSING.store(false, Ordering::SeqCst);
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
    }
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
        let closing = std::thread::spawn(close);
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
        closing.join().unwrap();
        assert!(heard.try_recv().is_err(), "a refresh started once closed");
        reopen();
        heard.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(later.join().unwrap());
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
