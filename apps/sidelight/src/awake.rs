//! Keeping the computer awake while a renewal is due and not yet done (docs/refresh-from-anywhere.md), on mains power
//! only, and while an app sent from a phone arrives and installs (docs/install-from-your-phone.md).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Hold the computer awake only while all three are true.
pub fn should_hold(remote_on: bool, due_unrenewed: bool, on_mains: bool) -> bool {
    remote_on && due_unrenewed && on_mains
}

/// Keeps the computer from idle sleep until dropped.
pub struct KeepAwake {
    #[cfg(target_os = "macos")]
    id: u32,
    #[cfg(windows)]
    stop: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(target_os = "linux")]
    held: linux::Held,
}

#[cfg(target_os = "macos")]
mod mac {
    use core_foundation::base::{CFRelease, CFTypeRef, TCFType};
    use core_foundation::string::{CFString, CFStringRef};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        pub fn IOPMAssertionCreateWithName(
            kind: CFStringRef,
            level: u32,
            name: CFStringRef,
            id: *mut u32,
        ) -> i32;
        pub fn IOPMAssertionRelease(id: u32) -> i32;
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
    }

    pub fn on_mains() -> bool {
        unsafe {
            let snapshot = IOPSCopyPowerSourcesInfo();
            if snapshot.is_null() {
                return true; // no power-source information: a desktop Mac
            }
            let kind = IOPSGetProvidingPowerSourceType(snapshot);
            let mains =
                !kind.is_null() && CFString::wrap_under_get_rule(kind).to_string() == "AC Power";
            CFRelease(snapshot);
            mains
        }
    }

    pub fn hold(why: &str) -> Option<u32> {
        let kind = CFString::new("PreventUserIdleSystemSleep");
        let name = CFString::new(why);
        let mut id = 0u32;
        let r = unsafe {
            IOPMAssertionCreateWithName(
                kind.as_concrete_TypeRef(),
                255,
                name.as_concrete_TypeRef(),
                &mut id,
            )
        };
        (r == 0).then_some(id)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    /// On mains unless one of the computer's own batteries is running down; no battery at all is a desktop.
    pub fn on_mains() -> bool {
        !own_battery_draining(Path::new("/sys/class/power_supply"))
    }

    /// Linux lists each power supply as a folder of one-line files. A battery whose scope is Device is a wireless
    /// mouse's, keyboard's or controller's, so it doesn't count.
    pub(super) fn own_battery_draining(supplies: &Path) -> bool {
        let Ok(listing) = std::fs::read_dir(supplies) else {
            return false;
        };
        listing.flatten().any(|supply| {
            let says = |field: &str, value: &str| {
                std::fs::read_to_string(supply.path().join(field))
                    .is_ok_and(|text| text.trim() == value)
            };
            says("type", "Battery") && !says("scope", "Device") && says("status", "Discharging")
        })
    }

    /// Kept from sleeping by itself while a person can still sleep it and the screen may still turn off: on GNOME and
    /// KDE by their portal's suspend hold. logind's sleep lock makes a person's own Suspend ask for an administrator's
    /// password (GNOME) and keeps KDE's screen on, so it's for other desktops, and while the portal doesn't answer.
    pub struct Held {
        why: String,
        portal: Option<zbus::blocking::Connection>,
        lock: Option<Child>,
    }

    impl Held {
        pub fn new(why: &str) -> Option<Held> {
            let mut held = Held {
                why: why.to_owned(),
                portal: None,
                lock: None,
            };
            if honours_portal() {
                match portal(why) {
                    Ok(portal) => {
                        log::info!("Held off: the desktop's automatic suspend, by its portal");
                        held.portal = Some(portal);
                        return Some(held);
                    }
                    Err(e) => log::warn!("The desktop's portal didn't hold off its suspend: {e}"),
                }
            }
            held.lock = Some(lock(why)?);
            log::info!(
                "Held off: sleep, by logind's lock (Suspend by hand can ask for a password meanwhile)"
            );
            Some(held)
        }

        /// On GNOME and KDE, a hold that had to be logind's lock (the portal still starting at log-in, say) moves to
        /// the portal once it answers. The lock goes on the next call, once the desktop has surely taken the portal's
        /// hold (KDE takes about 5 s), so automatic suspend is never free in between.
        pub fn upgrade(&mut self) {
            if self.portal.is_some() {
                if let Some(lock) = self.lock.take() {
                    end(lock);
                    log::info!("logind's lock let go: the desktop's portal holds now");
                }
            } else if honours_portal() {
                match portal(&self.why) {
                    Ok(portal) => {
                        log::info!(
                            "Held off: the desktop's automatic suspend, by its portal, now it answers"
                        );
                        self.portal = Some(portal);
                    }
                    Err(e) => log::debug!("The desktop's portal still doesn't answer: {e}"),
                }
            }
        }

        #[cfg(test)]
        pub fn by_portal(&self) -> bool {
            self.portal.is_some()
        }

        #[cfg(test)]
        pub fn by_lock(&self) -> bool {
            self.lock.is_some()
        }

        /// As when the portal didn't answer.
        #[cfg(test)]
        pub fn locked(why: &str) -> Option<Held> {
            Some(Held {
                why: why.to_owned(),
                portal: None,
                lock: Some(lock(why)?),
            })
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            if let Some(lock) = self.lock.take() {
                end(lock);
            }
            if let Some(portal) = self.portal.take() {
                let _ = portal.close(); // the portal lets go when the connection ends
            }
        }
    }

    fn end(mut lock: Child) {
        let _ = lock.kill();
        let _ = lock.wait();
    }

    /// GNOME and KDE turn off their automatic suspend for the portal's hold. Another desktop's portal may answer
    /// without holding anything, so it keeps logind's sleep lock.
    pub(super) fn honours_portal() -> bool {
        std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|desktop| desktop.split(':').any(|d| d == "GNOME" || d == "KDE"))
    }

    /// The portal holds until this connection ends, so it ends with Sidelight however that ends. Blocking: never on
    /// the window's thread (callers: their own thread, or a multi-thread runtime's worker).
    fn portal(why: &str) -> zbus::Result<zbus::blocking::Connection> {
        let connection = zbus::blocking::connection::Builder::session()?
            .method_timeout(std::time::Duration::from_secs(5))
            .build()?;
        let options =
            std::collections::HashMap::from([("reason", zbus::zvariant::Value::from(why))]);
        let suspend = 4u32;
        connection.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Inhibit"),
            "Inhibit",
            &("", suspend, options),
        )?;
        Ok(connection)
    }

    /// logind's lock, held by `systemd-inhibit` while the `cat` it runs reads a pipe from Sidelight. However Sidelight
    /// ends (a crash or `process::exit` too), the pipe closes, `cat` ends and the lock goes.
    fn lock(why: &str) -> Option<Child> {
        let mut inhibit = Command::new("systemd-inhibit");
        inhibit
            .arg("--what=idle:sleep")
            .arg("--who=Sidelight")
            .arg(format!("--why={why}"))
            .arg("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut holder = inhibit.spawn().ok()?;
        // Held only if it's still running a moment later: without logind, or refused, it ends at once.
        std::thread::sleep(std::time::Duration::from_millis(100));
        if matches!(holder.try_wait(), Ok(None)) {
            return Some(holder);
        }
        end(holder);
        None
    }
}

/// True on mains power (or when the computer has no battery).
pub fn on_mains() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::on_mains()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        unsafe { GetSystemPowerStatus(&mut status) == 0 || status.ACLineStatus != 0 }
    }
    #[cfg(target_os = "linux")]
    {
        linux::on_mains()
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        true
    }
}

impl KeepAwake {
    /// `why` names the hold where the system lists it (`pmset -g assertions` on a Mac; on Linux the desktop's own
    /// list, or `systemd-inhibit --list` for logind's lock).
    pub fn hold(why: &str) -> Option<KeepAwake> {
        let held = Self::take(why);
        match &held {
            Some(_) => log::info!("Keeping the computer awake: {why}"),
            None => log::warn!("Couldn't keep the computer awake: {why}"),
        }
        held
    }

    /// Puts right a hold that's less than it should be: on Linux, logind's lock taken while the desktop's portal
    /// didn't answer moves to the portal once it does. For a hold kept a long time (refresh's, which can last days).
    pub fn renew(&mut self) {
        #[cfg(target_os = "linux")]
        self.held.upgrade();
    }

    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        allow(unused_variables)
    )]
    fn take(why: &str) -> Option<KeepAwake> {
        #[cfg(target_os = "macos")]
        {
            let id = mac::hold(why)?;
            Some(KeepAwake { id })
        }
        #[cfg(windows)]
        {
            // SetThreadExecutionState holds only while its thread lives: a thread of its own.
            use windows_sys::Win32::System::Power::{
                ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            };
            let (stop, wait) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                let _ = wait.recv();
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            });
            Some(KeepAwake { stop: Some(stop) })
        }
        #[cfg(target_os = "linux")]
        {
            let held = linux::Held::new(why)?;
            Some(KeepAwake { held })
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        {
            None
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mac::IOPMAssertionRelease(self.id);
        }
        #[cfg(windows)]
        drop(self.stop.take());
        log::info!("The computer may sleep again");
    }
}

/// Keeps the computer awake until `linger` after the last `touch`: for work that arrives in pieces, such as an upload's
/// slices, with gaps between them.
pub struct Lingering {
    until: Mutex<Option<Instant>>,
    linger: Duration,
    why: &'static str,
}

impl Lingering {
    pub fn new(why: &'static str, linger: Duration) -> Arc<Lingering> {
        Arc::new(Lingering {
            until: Mutex::new(None),
            linger,
            why,
        })
    }

    pub fn touch(self: &Arc<Self>) {
        let mut until = self.until.lock().unwrap();
        let fresh = until.is_none();
        *until = Some(Instant::now() + self.linger);
        if fresh {
            let me = self.clone();
            std::thread::spawn(move || {
                let _hold = KeepAwake::hold(me.why);
                loop {
                    let left = {
                        let mut until = me.until.lock().unwrap();
                        let left = until.map_or(Duration::ZERO, |at| {
                            at.saturating_duration_since(Instant::now())
                        });
                        if left.is_zero() {
                            *until = None; // decided under the lock, so a touch now starts a new hold
                        }
                        left
                    };
                    if left.is_zero() {
                        break;
                    }
                    std::thread::sleep(left);
                }
            });
        }
    }

    #[cfg(test)]
    pub fn held(&self) -> bool {
        self.until.lock().unwrap().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_only_when_on_due_and_on_mains() {
        for remote_on in [false, true] {
            for due in [false, true] {
                for mains in [false, true] {
                    assert_eq!(
                        should_hold(remote_on, due, mains),
                        remote_on && due && mains,
                        "{remote_on} {due} {mains}"
                    );
                }
            }
        }
    }

    #[test]
    fn lingers_after_the_last_touch_then_lets_go() {
        let busy = Lingering::new("Sidelight test", Duration::from_millis(500));
        assert!(!busy.held());
        busy.touch();
        std::thread::sleep(Duration::from_millis(300));
        busy.touch(); // held until 800 ms
        std::thread::sleep(Duration::from_millis(300));
        assert!(busy.held(), "let go before its time");
        std::thread::sleep(Duration::from_millis(700));
        assert!(!busy.held(), "still held after the linger");
        busy.touch();
        assert!(busy.held(), "a touch after letting go holds again");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_computer_s_own_battery_running_down_is_off_mains() {
        let supplies =
            std::env::temp_dir().join(format!("sidelight-supplies-{}", uuid::Uuid::new_v4()));
        let supply = |name: &str, fields: &[(&str, &str)]| {
            let folder = supplies.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            for (field, value) in fields {
                std::fs::write(folder.join(field), format!("{value}\n")).unwrap();
            }
        };
        supply("AC", &[("type", "Mains"), ("online", "0")]);
        supply("BAT0", &[("type", "Battery"), ("status", "Charging")]);
        supply(
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
            ],
        );
        assert!(
            !linux::own_battery_draining(&supplies),
            "a laptop charging and a mouse running down"
        );
        supply("BAT0", &[("status", "Discharging")]);
        assert!(
            linux::own_battery_draining(&supplies),
            "the laptop running down"
        );
        std::fs::remove_dir_all(&supplies).unwrap();
        assert!(!linux::own_battery_draining(&supplies), "nothing listed");
    }

    /// The real assertion or inhibitor lock: `cargo test -p sidelight awake -- --ignored --nocapture`. On GNOME and
    /// KDE run it as a program of the desktop (`systemd-run --user ...` from SSH), so the portal knows whose it is.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    #[ignore]
    fn holds_and_lets_go() {
        #[cfg(target_os = "linux")]
        if linux::honours_portal() {
            let locks = logind_locks();
            let hold = KeepAwake::hold("Sidelight is renewing apps").expect("held");
            assert!(hold.held.by_portal(), "GNOME and KDE: held by the portal");
            assert!(
                !hold.held.by_lock(),
                "GNOME and KDE: no logind lock of Sidelight's"
            );
            assert!(
                desktop::settles(desktop::Hold::Suspend, true),
                "the desktop holds off suspend"
            );
            assert!(
                !desktop::holds(desktop::Hold::Screen),
                "the screen may still turn off"
            );
            assert_eq!(
                logind_locks(),
                locks,
                "no full logind lock, the desktop's own included"
            );
            drop(hold);
            assert!(desktop::settles(desktop::Hold::Suspend, false), "let go");
            return;
        }
        // The system's own list of holds: macOS's assertions, or logind's locks.
        let listed = || {
            let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
                ("pmset", &["-g", "assertions"])
            } else {
                ("systemd-inhibit", &["--list"])
            };
            let out = std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains("Sidelight is renewing apps")
        };
        println!("on mains: {}", on_mains());
        let hold = KeepAwake::hold("Sidelight is renewing apps").expect("held");
        assert!(listed());
        drop(hold);
        assert!(!listed());
    }

    /// GNOME and KDE: logind's lock, taken while the portal didn't answer, moves to the portal, the lock going one
    /// call later. Run as `holds_and_lets_go`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn moves_from_logind_to_the_portal() {
        assert!(linux::honours_portal(), "run on GNOME or KDE");
        let mut held = linux::Held::locked("Sidelight is renewing apps").expect("logind's lock");
        assert!(held.by_lock() && !held.by_portal());
        held.upgrade();
        assert!(held.by_portal(), "the portal holds once it answers");
        assert!(
            held.by_lock(),
            "the lock stays until the desktop has taken the portal's hold"
        );
        assert!(desktop::settles(desktop::Hold::Suspend, true));
        held.upgrade();
        assert!(held.by_portal() && !held.by_lock(), "then the lock goes");
        assert!(
            desktop::holds(desktop::Hold::Suspend),
            "still held with the lock gone"
        );
        drop(held);
        assert!(desktop::settles(desktop::Hold::Suspend, false), "let go");
    }

    /// Full sleep locks in logind's list, Sidelight's or anyone's: those a person's own Suspend must ask past. GNOME
    /// passes a hold on to logind as a weak one (`block-weak`), which it doesn't.
    #[cfg(target_os = "linux")]
    fn logind_locks() -> usize {
        let out = std::process::Command::new("systemd-inhibit")
            .args(["--list", "--no-legend", "--what=sleep"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.split_whitespace().last() == Some("block"))
            .count()
    }

    /// What GNOME and KDE's power service say they hold off.
    #[cfg(target_os = "linux")]
    mod desktop {
        #[derive(Clone, Copy, Debug)]
        pub enum Hold {
            Suspend,
            Screen,
        }

        pub fn holds(what: Hold) -> bool {
            let bus = zbus::blocking::Connection::session().unwrap();
            let gnome = std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap()
                .contains("GNOME");
            // GNOME: suspend 4, idle (the screen) 8. KDE: InterruptSession 1, ChangeScreenSettings 4.
            let (name, path, interface, method, flag) = if gnome {
                let flag = match what {
                    Hold::Suspend => 4u32,
                    Hold::Screen => 8,
                };
                (
                    "org.gnome.SessionManager",
                    "/org/gnome/SessionManager",
                    "org.gnome.SessionManager",
                    "IsInhibited",
                    flag,
                )
            } else {
                let flag = match what {
                    Hold::Suspend => 1u32,
                    Hold::Screen => 4,
                };
                (
                    "org.kde.Solid.PowerManagement",
                    "/org/kde/Solid/PowerManagement/PolicyAgent",
                    "org.kde.Solid.PowerManagement.PolicyAgent",
                    "HasInhibition",
                    flag,
                )
            };
            let reply = bus
                .call_method(Some(name), path, Some(interface), method, &flag)
                .unwrap();
            reply.body().deserialize::<bool>().unwrap()
        }

        /// Waits up to 10 s for the desktop to say `held` (KDE takes about 5 s either way).
        pub fn settles(what: Hold, held: bool) -> bool {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < until {
                if holds(what) == held {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            false
        }
    }
}
