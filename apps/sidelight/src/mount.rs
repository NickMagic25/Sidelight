//! The AppImage's mount goes once Sidelight has ended, however it ends.
//!
//! The AppImage's runtime leaves a helper running that serves the mount. It hears a pipe close once Sidelight, and all
//! that holds what it held, has ended, and then takes the mount down. systemd stops a unit by sending a SIGTERM to
//! everything in it: at a log-out, and before version 250 (Ubuntu 22.04) as soon as the unit's main program ends. In
//! Sidelight's unit that one could reach the helper halfway and end it, leaving a dead mount ("Transport endpoint is not
//! connected") until the computer restarted. So the helper gets a unit of its own, which never ends it.
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sidelight_utils::self_update::this_appimage;
use zbus::zvariant::Value;

/// How long each step with systemd may take.
const ANSWER: Duration = Duration::from_secs(2);

/// The signal that wakes a stopped process, and does nothing to any other.
const SIGCONT: i32 = 18;

/// Moves the helper to its own unit: first of all, as a second start ends within moments. Nothing outside an AppImage's
/// mount; an error where there's no systemd to end it either.
pub(crate) fn keep_helper_apart() -> zbus::Result<()> {
    match this_appimage().and_then(|appimage| helper(&appimage)) {
        Some(helper) => move_apart(helper),
        None => Ok(()),
    }
}

/// The process running `appimage` itself that holds the other end of a pipe this one got from the runtime.
fn helper(appimage: &Path) -> Option<u32> {
    // Not the standard three: a pipeline in a terminal shares those.
    let pipes = |process: &str| -> HashSet<PathBuf> {
        let open = fs::read_dir(format!("/proc/{process}/fd"));
        open.into_iter()
            .flatten()
            .flatten()
            .filter(|fd| !matches!(fd.file_name().to_str(), Some("0" | "1" | "2")))
            .filter_map(|fd| fs::read_link(fd.path()).ok())
            .filter(|to| to.to_string_lossy().starts_with("pipe:"))
            .collect()
    };
    let ours = pipes("self");
    let processes = fs::read_dir("/proc").ok()?.flatten();
    processes
        .filter_map(|process| process.file_name().to_str()?.parse().ok())
        .find(|pid: &u32| {
            fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == appimage)
                && !pipes(&pid.to_string()).is_disjoint(&ours)
        })
}

/// Has the user's systemd move the process `helper` to a unit of its own, and returns once it's there.
fn move_apart(helper: u32) -> zbus::Result<()> {
    let unit = || fs::read(format!("/proc/{helper}/cgroup")).ok();
    let before = unit();
    let session = zbus::connection::Builder::session().map(|b| b.method_timeout(ANSWER));
    let bus = crate::notices::linux::within(ANSWER, session)?;
    // A log-out stops this unit too, with a signal that does nothing: the helper ends by itself after Sidelight.
    let properties = vec![
        ("Description", Value::from("Sidelight's AppImage mount")),
        ("PIDs", Value::from(vec![helper])),
        ("KillSignal", Value::from(SIGCONT)),
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    let others: Vec<(&str, Vec<(&str, Value)>)> = Vec::new();
    bus.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "StartTransientUnit",
        &(
            format!("sidelight-mount-{helper}.scope"),
            "fail",
            properties,
            others,
        ),
    )?;
    let asked = Instant::now();
    while unit() == before {
        if asked.elapsed() > ANSWER {
            return Err(std::io::Error::from(ErrorKind::TimedOut).into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

/// Takes down dead mounts this user's Sidelight left: versions up to 1.4.0 could at a quit. Never one that answers,
/// another user's or another program's.
pub(crate) fn clear_dead() {
    let Some(appimage) = this_appimage() else {
        return;
    };
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let name = appimage.file_name().unwrap_or_default().to_string_lossy();
    let Ok(user) = fs::metadata("/proc/self").map(|me| me.uid()) else {
        return;
    };
    for mount in mounts_of(&mounts, &name, user) {
        // Listed, not only looked at: the kernel remembers a folder's own details for a dead mount too.
        if !fs::read_dir(&mount).is_err_and(|e| e.kind() == ErrorKind::NotConnected) {
            continue;
        }
        let down = ["fusermount3", "fusermount"].iter().any(|program| {
            let mut let_go = Command::new(program);
            let_go.args(["-u", "-z", "-q", "--"]).arg(&mount);
            let_go.status().is_ok_and(|ended| ended.success())
        });
        if down {
            fs::remove_dir(&mount).ok(); // only ever an empty folder
        }
        log::warn!("A dead mount of an earlier Sidelight's, taken down: {down}");
    }
}

/// Where, in `mounts` (`/proc/self/mounts`), the AppImage runtime has mounted a file called `name` for the user `uid`.
fn mounts_of(mounts: &str, name: &str, uid: u32) -> Vec<PathBuf> {
    let user = format!("user_id={uid}");
    let plain = |field: &str| field.replace(r"\040", " ");
    let ours = |line: &str| {
        let mut fields = line.split(' ');
        let (source, at) = (plain(fields.next()?), PathBuf::from(plain(fields.next()?)));
        let (kind, options) = (fields.next()?, fields.next()?);
        let ours = source == name
            && kind.starts_with("fuse.")
            && options.split(',').any(|option| option == user)
            && at.file_name()?.to_str()?.starts_with(".mount_");
        ours.then_some(at)
    };
    mounts.lines().filter_map(ours).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Stdio};

    #[test]
    fn only_this_users_sidelights_are_looked_at() {
        let options = "ro,nosuid,nodev,relatime,user_id=1000,group_id=1000 0 0";
        let line = |file: &str, at: &str| format!("{file} {at} fuse.{file} {options}\n");
        let ours = line("Sidelight.AppImage", "/tmp/.mount_SideliaB3xYz");
        let mounts = [
            "tmpfs /tmp tmpfs rw,nosuid,nodev 0 0\n",
            &ours,
            &ours.replace("user_id=1000", "user_id=10001"),
            &line("Sideline.AppImage", "/tmp/.mount_SideliQqQqQq"),
            &line("Sidelight.AppImage", "/home/me/Sidelight"),
            &ours.replace("fuse.", "ext4."),
            "cut short\n",
        ];
        let found = mounts_of(&mounts.concat(), "Sidelight.AppImage", 1000);
        assert_eq!(found, [PathBuf::from("/tmp/.mount_SideliaB3xYz")]);
        let spaced = line(
            r"Side\040light.AppImage",
            r"/my\040tmp/.mount_Side\040lXyZxYz",
        );
        let found = mounts_of(&spaced, "Side light.AppImage", 1000);
        assert_eq!(found, [PathBuf::from("/my tmp/.mount_Side lXyZxYz")]);
    }

    /// A program that only runs, from a file of its own; ended with the test.
    struct Running(Child, PathBuf);

    impl Running {
        /// Holding `held` as a file of its own, past the standard three.
        fn holding(held: impl Into<Stdio>) -> Running {
            let file = std::env::temp_dir().join(format!("sidelight-{}", uuid::Uuid::new_v4()));
            fs::copy("/bin/sleep", &file).unwrap();
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", r#"exec 9<&0 "$0" 60"#]).arg(&file);
            let mut started = Running(shell.stdin(held).spawn().unwrap(), file);
            let program = format!("/proc/{}/exe", started.0.id());
            while !fs::read_link(&program).is_ok_and(|exe| exe == started.1) {
                assert!(!started.ended(), "it didn't start");
                std::thread::sleep(Duration::from_millis(5));
            }
            started
        }

        fn ended(&mut self) -> bool {
            !matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = fs::remove_file(&self.1);
        }
    }

    /// Known by its file and by a pipe it shares with Sidelight, as the runtime makes one; any other copy's isn't it.
    #[test]
    fn the_helper_is_the_appimage_itself_holding_our_pipe() {
        let stranger = Running::holding(Stdio::null());
        assert_eq!(helper(&stranger.1), None);
        let (_ours, theirs) = std::io::pipe().unwrap();
        let ours = Running::holding(theirs);
        assert_eq!(helper(&ours.1), Some(ours.0.id()));
        assert_eq!(helper(Path::new("/nonexistent")), None);
    }

    /// Its unit being stopped, as at a log-out, doesn't end the helper; its own end does away with the unit.
    #[test]
    fn a_helper_in_its_own_unit_is_never_ended_by_it() {
        let systemctl = |args: &[&str]| {
            let mut asked = Command::new("systemctl");
            let said = asked.arg("--user").args(args).output();
            said.map(|said| String::from_utf8_lossy(&said.stdout).trim().to_owned())
        };
        if !systemctl(&["is-system-running"]).is_ok_and(|s| s == "running" || s == "degraded") {
            eprintln!("no user systemd here: skipped");
            return;
        }
        let mut helper = Running::holding(Stdio::null());
        let id = helper.0.id();
        move_apart(id).unwrap();
        let unit = format!("sidelight-mount-{id}.scope");
        let its = fs::read_to_string(format!("/proc/{id}/cgroup")).unwrap();
        assert!(its.trim_end().ends_with(&unit), "{its}");
        systemctl(&["stop", "--no-block", &unit]).unwrap();
        let asked = Instant::now();
        while systemctl(&["is-active", &unit]).unwrap() != "deactivating" {
            assert!(asked.elapsed() < Duration::from_secs(10), "never stopped");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(!helper.ended(), "its unit ended it");
        drop(helper);
        let asked = Instant::now();
        while systemctl(&["is-active", &unit]).unwrap() != "inactive" {
            assert!(asked.elapsed() < Duration::from_secs(10), "the unit stays");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
