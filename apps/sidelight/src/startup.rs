//! Launch on Startup: the system's start-at-login entry, which starts Sidelight in the tray.
use std::path::{Path, PathBuf};

use auto_launcher::AutoLaunchBuilder;

/// Given by the start at login: Sidelight starts without its window.
pub(crate) const TRAY_ONLY_ARG: &str = "--tray";

pub(crate) fn starts_in_tray() -> bool {
    std::env::args().any(|arg| arg == TRAY_ONLY_ARG)
}

/// Whether the entry is there (no when it can't be read).
pub(crate) fn auto_start_enabled() -> bool {
    launcher()
        .and_then(|entry| entry.is_enabled().map_err(|e| e.to_string()))
        .unwrap_or(false)
}

pub(crate) fn set_auto_start_enabled(enabled: bool) -> Result<(), String> {
    if enabled && translocated() {
        return Err(rust_i18n::t!("startup_move_first").into());
    }
    let done = launcher().and_then(|entry| {
        let done = if enabled {
            #[cfg(target_os = "macos")]
            agents_folder(&home()?)?;
            entry.enable()
        } else {
            entry.disable()
        };
        done.map_err(|e| e.to_string())
    });
    done.map_err(|e| rust_i18n::t!("startup_failed", error = e).into())
}

/// Points the start-at-login entry at this copy when the copy it names is gone (moved or
/// deleted) or still has the program's old name, or, on a Mac, when this one is in an
/// Applications folder. Any other copy (a test build) leaves it alone, as does one macOS runs
/// from a temporary place.
/// A Mac's entry that can't be read is written again.
pub(crate) fn keep_auto_start_current() {
    let Ok(this) = this_program() else {
        return;
    };
    let claim = entry_target().map_or(cfg!(target_os = "macos"), |named| {
        named != this && (!named.exists() || in_applications(&this) || has_old_name(&named))
    });
    if claim && !translocated() && auto_start_enabled() {
        let result = launcher().and_then(|entry| entry.enable().map_err(|e| e.to_string()));
        if let Err(e) = result {
            log::warn!("Couldn't update the start-at-login entry: {e}");
        }
    }
}

/// On, once, at the first app kept for Auto Refresh or followed for updates.
pub(crate) fn switch_on_for_auto_refresh(data: &Path) {
    let mark = data.join(AUTO_REFRESH_MARK);
    // An entry there but not enabled was switched off in Windows' Task Manager: left so.
    let there = || entry_target().is_some() || auto_start_enabled();
    if let Err(e) = switch_on_once(&mark, there, || set_auto_start_enabled(true)) {
        log::warn!("Couldn't switch on Launch on Startup for Auto Refresh: {e}");
    }
}

/// What Windows' uninstaller (package/windows/installer.nsi) leaves in the data folder when it takes the entry away.
#[cfg_attr(not(windows), allow(dead_code))]
const TAKEN_AWAY: &str = "startup-taken-away";

/// The entry an uninstall took away, back for the copy started now: the apps on Auto Refresh stayed on its list. Only
/// what was taken is written, so one switched off in Task Manager stays off.
#[cfg(windows)]
pub(crate) fn put_back_after_uninstall(data: &Path) {
    let note = data.join(TAKEN_AWAY);
    if !note.exists() {
        return;
    }
    let put_back = || {
        if entry_target().is_none() {
            let this = this_program()?;
            let line = format!("{} {TRAY_ONLY_ARG}", quoted(&this.to_string_lossy(), false));
            let run = windows_registry::CURRENT_USER.create(RUN_KEY)?;
            run.set_string(crate::APP_NAME, line)?;
        }
        std::fs::remove_file(&note)
    };
    if let Err(e) = put_back() {
        log::warn!("Couldn't put Launch on Startup back: {e}");
    }
}

#[cfg(windows)]
const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";

pub(crate) const AUTO_REFRESH_MARK: &str = "startup-switched-on-for-auto-refresh";

fn switch_on_once(
    mark: &Path,
    there: impl FnOnce() -> bool,
    enable: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if mark.exists() {
        return Ok(());
    }
    if !there() {
        enable()?;
    }
    std::fs::write(mark, b"").map_err(|e| e.to_string())
}

/// The launch agent's folder, made when missing with every folder above it (the library makes
/// only the last one, so a home without `Library`, such as a test's, failed).
#[cfg(target_os = "macos")]
fn agents_folder(home: &Path) -> Result<(), String> {
    let folder = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))
}

#[cfg(target_os = "macos")]
fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

/// The program the start-at-login entry runs, if there is one.
fn entry_target() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let entry = home.join(format!("Library/LaunchAgents/{}.plist", crate::APP_NAME));
        let entry = plist::Value::from_file(entry).ok()?;
        let program = entry
            .as_dictionary()?
            .get("ProgramArguments")?
            .as_array()?
            .first()?;
        Some(PathBuf::from(program.as_string()?))
    }
    #[cfg(target_os = "windows")]
    {
        let run = windows_registry::CURRENT_USER.open(RUN_KEY).ok()?;
        unquoted(&run.get_string(crate::APP_NAME).ok()?, false)
    }
    #[cfg(target_os = "linux")]
    {
        // Where auto-launcher writes it (3rdparty's patch 0001) and the desktop reads it.
        let entry = dirs::config_dir()?.join(format!("autostart/{}.desktop", crate::APP_NAME));
        let entry = std::fs::read_to_string(entry).ok()?;
        unquoted(entry.lines().find_map(|l| l.strip_prefix("Exec="))?, true)
    }
}

/// Impactor's program is `plumeimpactor` (its Linux install, its bare Mac download), so an entry
/// naming it is Impactor's, which Sidelight takes over.
fn has_old_name(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
    name.is_some_and(|n| n.starts_with("plumeimpactor"))
}

fn in_applications(path: &Path) -> bool {
    cfg!(target_os = "macos") && path.ancestors().any(|p| p.ends_with("Applications"))
}

/// macOS runs a downloaded app from a temporary copy until it's moved (App Translocation), and
/// an entry pointing there would break.
fn translocated() -> bool {
    this_program().is_ok_and(|p| p.to_string_lossy().contains("/AppTranslocation/"))
}

/// The entry for this copy of Sidelight, started in the tray: a launch agent on the Mac, the current user's Run key
/// on Windows, an autostart desktop file on Linux.
fn launcher() -> Result<auto_launcher::AutoLaunch, String> {
    let this = this_program().map_err(|e| format!("Failed to resolve app path: {e}"))?;
    let program = this.to_string_lossy().into_owned();
    #[cfg(not(target_os = "macos"))] // the Mac's entry lists the program on its own
    let program = quoted(&program, cfg!(target_os = "linux"));

    let mut entry = AutoLaunchBuilder::new();
    entry
        .set_app_name(crate::APP_NAME)
        .set_app_path(&program)
        .set_args(&[TRAY_ONLY_ARG]);
    #[cfg(target_os = "macos")]
    entry.set_macos_launch_mode(auto_launcher::MacOSLaunchMode::LaunchAgent);
    #[cfg(target_os = "windows")]
    entry.set_windows_enable_mode(auto_launcher::WindowsEnableMode::CurrentUser);
    #[cfg(target_os = "linux")]
    entry.set_linux_launch_mode(auto_launcher::LinuxLaunchMode::XdgAutostart);
    entry.build().map_err(|e| e.to_string())
}

/// The program the entry starts: the AppImage, when run from one (the program inside is in a mount that goes with it).
fn this_program() -> std::io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let appimage = sidelight_utils::self_update::this_appimage();
    #[cfg(not(target_os = "linux"))]
    let appimage = None;
    appimage.map_or_else(std::env::current_exe, Ok)
}

/// Windows and Linux keep the entry as one command line, so the path goes in quotes: unquoted,
/// Windows tries each part before a space (`C:\Program.exe` first) and Linux splits it. A Linux
/// desktop entry also escapes \ " ` $, its backslashes doubled twice.
/// A % stays single: systemd's autostart reader, which GNOME and KDE use, takes the path as it is.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn quoted(path: &str, desktop_entry: bool) -> String {
    if !desktop_entry {
        return format!("\"{path}\"");
    }
    let path = path.replace('\\', r"\\\\").replace('"', r#"\\""#);
    format!("\"{}\"", path.replace('`', r"\\`").replace('$', r"\\$"))
}

/// The program an entry's command line runs; an earlier version wrote it without quotes.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn unquoted(command: &str, desktop_entry: bool) -> Option<PathBuf> {
    let path = command.strip_suffix(&format!(" {TRAY_ONLY_ARG}"))?;
    let Some(path) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else {
        return Some(PathBuf::from(path));
    };
    if !desktop_entry {
        return Some(PathBuf::from(path));
    }
    let path = path
        .replace(r"\\$", "$")
        .replace(r"\\`", "`")
        .replace(r#"\\""#, "\"");
    Some(PathBuf::from(path.replace(r"\\\\", "\\")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_refresh_switches_startup_on_only_once() {
        let dir = std::env::temp_dir().join(format!("sidelight-startup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join(AUTO_REFRESH_MARK);
        std::fs::remove_file(&mark).ok();

        // Refused (an app not yet moved out of Downloads): no mark, so the next app tries again.
        let refused = switch_on_once(&mark, || false, || Err("move it first".into()));
        assert!(refused.is_err() && !mark.exists());

        let mut switched = false;
        switch_on_once(
            &mark,
            || false,
            || {
                switched = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(switched && mark.exists());

        // Switched off by hand later: the next app leaves it off.
        switch_on_once(&mark, || false, || panic!("switched on twice")).unwrap();

        std::fs::remove_file(&mark).unwrap();
        switch_on_once(&mark, || true, || panic!("already on")).unwrap();
        assert!(mark.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_uninstaller_leaves_the_note_the_next_start_looks_for() {
        let uninstaller = include_str!("../../../package/windows/installer.nsi");
        let note = format!(r"$APPDATA\${{NAME}}\{TAKEN_AWAY}");
        assert!(uninstaller.contains(&note), "{note}");
    }

    #[test]
    fn entry_paths_survive_quoting() {
        let paths = [
            r"C:\Program Files (x86)\Sidelight 1.0.0 (x64)\Sidelight.exe",
            r#"/home/a b/odd \"name\" `$x` \$ \\ 100% end/Sidelight.AppImage"#,
        ];
        for path in paths {
            for desktop_entry in [false, true] {
                if !desktop_entry && path.contains('"') {
                    continue; // Windows paths can't hold quotes
                }
                let line = format!("{} {TRAY_ONLY_ARG}", quoted(path, desktop_entry));
                assert_eq!(
                    unquoted(&line, desktop_entry),
                    Some(PathBuf::from(path)),
                    "{line}"
                );
            }
        }
        let old = r"C:\old place\Sidelight.exe --tray";
        assert_eq!(
            unquoted(old, false),
            Some(PathBuf::from(r"C:\old place\Sidelight.exe"))
        );
        assert_eq!(unquoted(r"C:\Sidelight.exe", false), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn agents_folder_is_made_when_missing() {
        let home = std::env::temp_dir().join(format!("sidelight-agents-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(&home).unwrap();
        agents_folder(&home).unwrap();
        assert!(home.join("Library/LaunchAgents").is_dir());
        agents_folder(&home).unwrap(); // already there
        std::fs::remove_dir_all(&home).ok();
    }

    /// The whole switch in a registry of its own, for this whole program, so run it alone:
    /// `cargo test -p sidelight startup_after_an_uninstall -- --ignored --test-threads=1`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn startup_after_an_uninstall() {
        use windows_registry::{CURRENT_USER, Type};
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegOverridePredefKey};
        let test_key = format!("Software\\Sidelight test {}", std::process::id());
        let made_up = CURRENT_USER.create(&test_key).unwrap();
        // SAFETY: both keys stay open for the whole call; a null one puts the real one back.
        let redirect = |to| unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, to) };
        assert_eq!(redirect(made_up.as_raw()), 0);
        let data = std::env::temp_dir().join(format!("sidelight-put-back-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        let note = data.join(TAKEN_AWAY);

        put_back_after_uninstall(&data);
        assert_eq!(entry_target(), None, "nothing was taken away");
        std::fs::write(&note, "").unwrap();
        put_back_after_uninstall(&data);
        assert_eq!(entry_target(), Some(this_program().unwrap()));
        assert!(auto_start_enabled() && !note.exists());

        // Switched off in Task Manager before the uninstall, which leaves Windows' note of that.
        let approved = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let off = [3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        let approved = CURRENT_USER.create(approved).unwrap();
        approved
            .set_bytes(crate::APP_NAME, Type::Bytes, &off)
            .unwrap();
        let run = CURRENT_USER.create(RUN_KEY).unwrap();
        run.remove_value(crate::APP_NAME).unwrap();
        std::fs::write(&note, "").unwrap();
        put_back_after_uninstall(&data);
        assert!(entry_target().is_some() && !auto_start_enabled());

        assert_eq!(redirect(std::ptr::null_mut()), 0);
        CURRENT_USER.remove_tree(&test_key).unwrap();
        std::fs::remove_dir_all(&data).ok();
    }

    /// The whole switch in a new, empty home. Sets `HOME`, so run it alone:
    /// `cargo test -p sidelight startup_in_a_new_home -- --ignored --test-threads=1`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    #[ignore]
    fn startup_in_a_new_home() {
        let home = std::env::temp_dir().join(format!("sidelight-home-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(&home).unwrap();
        unsafe { std::env::set_var("HOME", &home) };
        #[cfg(target_os = "linux")]
        unsafe {
            std::env::remove_var("XDG_CONFIG_HOME")
        };
        #[cfg(target_os = "macos")]
        let agent = home.join(format!("Library/LaunchAgents/{}.plist", crate::APP_NAME));
        #[cfg(target_os = "linux")]
        let agent = home.join(format!(".config/autostart/{}.desktop", crate::APP_NAME));
        set_auto_start_enabled(true).unwrap();
        assert!(agent.is_file() && auto_start_enabled());
        assert_eq!(entry_target(), Some(this_program().unwrap()));
        // One nothing can read, for a folder with an "&"
        #[cfg(target_os = "macos")]
        {
            std::fs::write(&agent, "<plist><string>/A & B</string></plist>").unwrap();
            keep_auto_start_current();
            assert_eq!(entry_target(), Some(this_program().unwrap()));
        }
        set_auto_start_enabled(false).unwrap();
        assert!(!agent.exists() && !auto_start_enabled());
        // Linux: under $XDG_CONFIG_HOME when set, where the desktop reads autostart entries.
        #[cfg(target_os = "linux")]
        {
            let config = home.join("elsewhere");
            unsafe { std::env::set_var("XDG_CONFIG_HOME", &config) };
            let entry = config.join(format!("autostart/{}.desktop", crate::APP_NAME));
            set_auto_start_enabled(true).unwrap();
            assert!(entry.is_file() && !agent.exists() && auto_start_enabled());
            assert_eq!(entry_target(), Some(this_program().unwrap()));
            set_auto_start_enabled(false).unwrap();
            assert!(!entry.exists() && !auto_start_enabled());
            unsafe { std::env::remove_var("XDG_CONFIG_HOME") };
        }
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn old_program_names_are_known() {
        for old in [
            "/usr/bin/plumeimpactor",
            "/Users/a/Downloads/plumeimpactor-macos-arm64",
            "/home/a/bin/PlumeImpactor",
        ] {
            assert!(has_old_name(Path::new(old)), "{old}");
        }
        for new in [
            "/usr/bin/sidelight",
            "/Applications/Sidelight.app/Contents/MacOS/Sidelight",
            "/opt/plumeimpactor/sidelight",
        ] {
            assert!(!has_old_name(Path::new(new)), "{new}");
        }
    }

    #[test]
    fn desktop_entry_escapes() {
        assert_eq!(quoted(r#"/a b/$"`\"#, true), r#""/a b/\\$\\"\\`\\\\""#);
        assert_eq!(quoted("/a/100%", true), r#""/a/100%""#);
    }
}
