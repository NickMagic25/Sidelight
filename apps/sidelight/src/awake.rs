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
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        true
    }
}

impl KeepAwake {
    /// `why` names the hold where the system lists it (`pmset -g assertions` on a Mac).
    pub fn hold(why: &str) -> Option<KeepAwake> {
        log::info!("Keeping the computer awake: {why}");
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
        #[cfg(not(any(target_os = "macos", windows)))]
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

    /// The real assertion: `cargo test -p sidelight awake -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn holds_and_lets_go() {
        let listed = || {
            let out = std::process::Command::new("pmset")
                .args(["-g", "assertions"])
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
}
