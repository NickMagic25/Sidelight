//! Sidelight was called Impactor before version 1.0. On its first launch it takes over what
//! Impactor kept: the data folder (sign-ins, apps kept for refreshing, paired phones, the Tailscale
//! node) and the start-at-login entry, so nothing has to be set up again.

use std::path::Path;

/// Impactor's data folder, and the name of its start-at-login entry.
const OLD_FOLDER: &str = "PlumeImpactor";
const OLD_NAME: &str = "Impactor";

/// Moves Impactor's data folder to Sidelight's, once: only while Sidelight has none of its own.
/// True when it moved. Refuses while Impactor is running, as it would go on writing to the folder.
pub(crate) fn take_over_from_impactor() -> Result<bool, String> {
    let base = crate::defaults::data_base();
    if !needs_move(&base) {
        return Ok(false);
    }
    if impactor_running(&base.join(OLD_FOLDER)) {
        return Err(rust_i18n::t!("takeover_impactor_running").into());
    }
    move_folder(&base).map_err(|e| rust_i18n::t!("takeover_failed", error = e).to_string())?;
    log::info!("Brought over Impactor's settings");
    if remove_old_start_at_login() {
        if let Err(e) = crate::startup::set_auto_start_enabled(true) {
            log::warn!("Couldn't turn on Launch on Startup in place of Impactor's: {e}");
        }
    }
    Ok(true)
}

fn needs_move(base: &Path) -> bool {
    base.join(OLD_FOLDER).is_dir() && !base.join(crate::defaults::DATA_FOLDER).exists()
}

fn move_folder(base: &Path) -> std::io::Result<()> {
    std::fs::rename(
        base.join(OLD_FOLDER),
        base.join(crate::defaults::DATA_FOLDER),
    )
}

/// Whether Impactor holds its single-instance lock (in its data folder on macOS, by name elsewhere).
fn impactor_running(old: &Path) -> bool {
    let key = if cfg!(target_os = "macos") {
        old.join("single-instance.lock")
            .to_string_lossy()
            .into_owned()
    } else {
        OLD_NAME.to_string()
    };
    crate::relaunch::only_copy(&key).is_ok_and(|lock| lock.is_none())
}

/// Removes Impactor's start-at-login entry; true if there was one.
fn remove_old_start_at_login() -> bool {
    #[cfg(target_os = "windows")]
    {
        let Ok(run) =
            windows_registry::CURRENT_USER.create(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run")
        else {
            return false;
        };
        run.get_string(OLD_NAME).is_ok() && run.remove_value(OLD_NAME).is_ok()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let Some(entry) = old_entry_file() else {
            return false;
        };
        entry.exists() && std::fs::remove_file(&entry).is_ok()
    }
}

#[cfg(not(target_os = "windows"))]
fn old_entry_file() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    Some(if cfg!(target_os = "macos") {
        home.join(format!("Library/LaunchAgents/{OLD_NAME}.plist"))
    } else {
        // Impactor's auto-launcher wrote it here, whatever XDG_CONFIG_HOME said.
        home.join(format!(".config/autostart/{OLD_NAME}.desktop"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn base(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-takeover-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn moves_impactors_folder_once() {
        let dir = base("move");
        std::fs::create_dir_all(dir.join(OLD_FOLDER).join("tailscale")).unwrap();
        std::fs::write(dir.join(OLD_FOLDER).join("accounts.json"), "{}").unwrap();
        assert!(needs_move(&dir));
        move_folder(&dir).unwrap();
        let new = dir.join(crate::defaults::DATA_FOLDER);
        assert_eq!(
            std::fs::read_to_string(new.join("accounts.json")).unwrap(),
            "{}"
        );
        assert!(new.join("tailscale").is_dir());
        assert!(!dir.join(OLD_FOLDER).exists());
        assert!(!needs_move(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn leaves_both_alone_when_sidelight_has_its_own() {
        let dir = base("both");
        std::fs::create_dir_all(dir.join(OLD_FOLDER)).unwrap();
        std::fs::create_dir_all(dir.join(crate::defaults::DATA_FOLDER)).unwrap();
        assert!(!needs_move(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn nothing_to_move_without_impactor() {
        let dir = base("none");
        assert!(!needs_move(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }
}
