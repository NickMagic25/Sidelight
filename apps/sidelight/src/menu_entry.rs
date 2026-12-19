//! Linux: the AppImage's own app menu entry, added the first time it runs, so the app menu, the taskbar and the window
//! show Sidelight's name and icon, as Windows' installer adds a Start menu shortcut. The freedesktop way: a desktop
//! entry in `$XDG_DATA_HOME/applications` named after the window's app ID (which desktops match windows by), its icons
//! in `hicolor`, and `TryExec` naming the AppImage, so the entry hides itself once the file is gone. Never a second
//! entry: nothing is added where an AppImage manager (Gear Lever, AppImageLauncher, appimaged) or a package already
//! gives Sidelight one; an entry not written here is never touched, and a menu editor's changes to ours are kept.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::defaults::APP_ID;

/// The line that marks an entry as Sidelight's own.
const OURS: &str = "X-Sidelight-AppImage=true";
/// In the data folder once the first start has decided, so an entry removed by hand stays removed.
const DECIDED_MARK: &str = "menu-entry-decided";
/// The packaged entry, given the AppImage as its program.
const PACKAGED: &str =
    include_str!("../../../package/linux/io.github.second-light.Sidelight.desktop");

/// Adds the entry on the first start, keeps it naming this AppImage once the one it names has moved or gone (an
/// update replaces the file in place, so it stays right), and takes it away when something else now gives Sidelight
/// an entry. Does nothing outside an AppImage.
pub(crate) fn keep() {
    let Some(appimage) = sidelight_utils::self_update::this_appimage() else {
        return;
    };
    let (Some(appdir), Some(data)) = (std::env::var_os("APPDIR"), dirs::data_dir()) else {
        return;
    };
    let appdir = PathBuf::from(appdir);
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let place = Place {
        system: system_dirs(&system, &appdir, &data),
        icons: appdir.join("usr/share/icons/hicolor"),
        data,
    };
    let mark = crate::defaults::get_data_path().join(DECIDED_MARK);
    // An AppImage manager starting Sidelight says so, and some keep a daemon that adds entries by itself.
    let managed = || std::env::var_os("DESKTOPINTEGRATION").is_some() || manager_running();
    if let Err(e) = place.keep(&appimage, &mark, managed) {
        log::warn!("Couldn't keep Sidelight's app menu entry: {e}");
    }
}

/// `$XDG_DATA_DIRS` without the AppImage's own folder or the home one (some list it), where Sidelight's own entry is.
fn system_dirs(dirs: &str, appdir: &Path, data: &Path) -> Vec<PathBuf> {
    let real = |dir: &Path| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    std::env::split_paths(dirs)
        .filter(|dir| dir.is_absolute() && !dir.starts_with(appdir) && real(dir) != real(data))
        .collect()
}

/// appimaged or AppImageLauncher's daemon, by its program's own name (a process's short name is cut to 15 letters,
/// and reads AppRun for one run from an AppImage).
fn manager_running() -> bool {
    let Ok(processes) = fs::read_dir("/proc") else {
        return false;
    };
    processes.flatten().any(|process| {
        fs::read_link(process.path().join("exe")).is_ok_and(|exe| {
            exe.file_name()
                .is_some_and(|name| name == "appimaged" || name == "appimagelauncherd")
        })
    })
}

struct Place {
    /// `$XDG_DATA_HOME`.
    data: PathBuf,
    /// `$XDG_DATA_DIRS`, the AppImage's own folder left out.
    system: Vec<PathBuf>,
    /// The AppImage's `hicolor` icons.
    icons: PathBuf,
}

impl Place {
    fn keep(&self, appimage: &Path, mark: &Path, managed: impl FnOnce() -> bool) -> io::Result<()> {
        let entry = self.entry();
        let text = fs::read_to_string(&entry).ok();
        let ours = text.filter(|t| t.lines().any(|l| l == OURS));
        if let Some(ours) = ours {
            if self.given_elsewhere() {
                return self.remove();
            }
            // The entry itself changes only once the AppImage it names has moved (a menu editor may have added to its
            // Exec); an update renews the icons.
            return match named_program(&ours) {
                Some(named) if named == appimage => self.put_icons(),
                Some(named) if named.exists() => Ok(()),
                _ => self.write(appimage, Some(&ours)),
            };
        }
        if mark.exists() {
            return Ok(());
        }
        if entry.symlink_metadata().is_err() && !self.given_elsewhere() {
            // A manager about to add its own: decided on a later start, once its entry is there or it's gone.
            if managed() {
                return Ok(());
            }
            self.write(appimage, None)?;
        }
        fs::write(mark, b"")
    }

    fn entry(&self) -> PathBuf {
        self.data.join(format!("applications/{APP_ID}.desktop"))
    }

    /// A package's entry for Sidelight, or an AppImage manager's (they keep the packaged entry's window name); one
    /// whose program is gone doesn't count, as desktops hide it.
    fn given_elsewhere(&self) -> bool {
        let packaged = |dir: &PathBuf| dir.join(format!("applications/{APP_ID}.desktop")).exists();
        if self.system.iter().any(packaged) {
            return true;
        }
        let ours = self.entry();
        let Ok(entries) = fs::read_dir(self.data.join("applications")) else {
            return false;
        };
        let window = format!("StartupWMClass={APP_ID}");
        entries.flatten().map(|file| file.path()).any(|path| {
            path != ours
                && path.extension().is_some_and(|e| e == "desktop")
                && fs::read_to_string(&path).is_ok_and(|text| {
                    text.lines().any(|line| line == window)
                        && named_program(&text).is_none_or(|p| p.is_relative() || p.exists())
                })
        })
    }

    /// The icons, then the entry: a new one from the packaged entry, or ours as it is with this AppImage as its
    /// program. Each file only where it differs, written whole and renamed in, so a menu never reads half a file.
    fn write(&self, appimage: &Path, ours: Option<&str>) -> io::Result<()> {
        // KDE looks for the program before undoing %%, and GLib drops a single % with the letter after it.
        let Some(path) = appimage
            .to_str()
            .filter(|p| !p.chars().any(|c| c.is_control() || c == '%'))
        else {
            return Err(io::Error::other(
                "the AppImage's folder or name holds a % or a control character, which desktops can't start",
            ));
        };
        self.put_icons()?;
        let exec = crate::startup::quoted(path, true);
        let mut text = String::new();
        let mut main = false;
        for line in ours.unwrap_or(PACKAGED).lines() {
            if line.starts_with('[') {
                main = line == "[Desktop Entry]";
            }
            match line.split_once('=').map(|(key, _)| key.trim()) {
                Some("Exec") if main => {
                    text += &format!(
                        "Exec={exec}\nTryExec={}\n{OURS}\n",
                        path.replace('\\', r"\\")
                    );
                }
                Some("TryExec") if main => {}
                _ if line == OURS => {}
                _ => text += &format!("{line}\n"),
            }
        }
        if put(&self.entry(), text.as_bytes())? {
            log::info!("The app menu entry now opens {path}");
        }
        Ok(())
    }

    fn put_icons(&self) -> io::Result<()> {
        let mut renewed = false;
        for (size, icon) in self.packaged_icons() {
            renewed |= put(&self.icon(&size), &fs::read(icon)?)?;
        }
        if renewed {
            self.icons_changed().ok();
        }
        Ok(())
    }

    fn remove(&self) -> io::Result<()> {
        for (size, _) in self.packaged_icons() {
            fs::remove_file(self.icon(&size)).ok();
        }
        self.icons_changed().ok();
        log::info!("The app menu entry goes: another one opens Sidelight");
        fs::remove_file(self.entry())
    }

    /// GTK and GNOME Shell look at a theme's icons again only once the theme's own folder has changed.
    fn icons_changed(&self) -> io::Result<()> {
        let hicolor = fs::File::open(self.data.join("icons/hicolor"))?;
        hicolor.set_modified(std::time::SystemTime::now())
    }

    /// Each size the AppImage carries (`64x64`), with its picture.
    fn packaged_icons(&self) -> Vec<(String, PathBuf)> {
        let Ok(sizes) = fs::read_dir(&self.icons) else {
            return Vec::new();
        };
        sizes
            .flatten()
            .map(|size| (size.file_name().to_string_lossy().into_owned(), size.path()))
            .map(|(size, dir)| (size, dir.join(format!("apps/{APP_ID}.png"))))
            .filter(|(_, icon)| icon.is_file())
            .collect()
    }

    fn icon(&self, size: &str) -> PathBuf {
        self.data
            .join(format!("icons/hicolor/{size}/apps/{APP_ID}.png"))
    }
}

/// The program an entry of ours names (its `TryExec`).
fn named_program(text: &str) -> Option<PathBuf> {
    let line = text.lines().find_map(|l| l.strip_prefix("TryExec="))?;
    Some(PathBuf::from(unescaped(line)))
}

/// A desktop entry's string with its backslash escapes undone.
fn unescaped(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('s') => ' ',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => break,
            },
            (c, false) => c,
        });
    }
    out
}

/// `bytes` at `path` unless already there, through a file beside it renamed in; whether it changed.
fn put(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|now| now == bytes) {
        return Ok(false);
    }
    let folder = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    fs::create_dir_all(folder)?;
    let new = folder.join(format!(".{APP_ID}.{}.new", std::process::id()));
    fs::write(&new, bytes)
        .and_then(|()| fs::rename(&new, path))
        .inspect_err(|_| {
            fs::remove_file(&new).ok();
        })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up home, system folder and AppImage, each test its own.
    struct Test {
        root: PathBuf,
        place: Place,
        appimage: PathBuf,
        mark: PathBuf,
    }

    impl Test {
        fn new(name: &str) -> Test {
            let root =
                std::env::temp_dir().join(format!("sidelight-menu-{name}-{}", std::process::id()));
            fs::remove_dir_all(&root).ok();
            let icons = root.join("appdir/usr/share/icons/hicolor");
            for size in ["64x64", "256x256"] {
                put(
                    &icons.join(format!("{size}/apps/{APP_ID}.png")),
                    size.as_bytes(),
                )
                .unwrap();
            }
            put(&icons.join("32x32/apps/other.png"), b"x").unwrap();
            let appimage = root.join(r"Down loads/Side$light \ x.AppImage");
            put(&appimage, b"appimage").unwrap();
            let appimage = appimage.canonicalize().unwrap();
            Test {
                place: Place {
                    data: root.join("data"),
                    system: vec![root.join("system")],
                    icons,
                },
                mark: root.join("config/menu-entry-decided"),
                appimage,
                root,
            }
        }

        fn keep(&self, managed: bool) {
            self.keep_as(&self.appimage, managed);
        }

        fn keep_as(&self, appimage: &Path, managed: bool) {
            fs::create_dir_all(self.mark.parent().unwrap()).unwrap();
            self.place.keep(appimage, &self.mark, || managed).unwrap();
        }

        fn entry(&self) -> Option<String> {
            fs::read_to_string(self.place.entry()).ok()
        }

        fn icons(&self) -> usize {
            ["64x64", "256x256", "32x32"]
                .iter()
                .filter(|size| self.place.icon(size).exists())
                .count()
        }

        fn other(&self, name: &str, text: &str) -> PathBuf {
            let path = self.place.data.join(format!("applications/{name}"));
            put(&path, text.as_bytes()).unwrap();
            path
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).ok();
        }
    }

    #[test]
    fn first_start_adds_the_entry_and_icons() {
        let t = Test::new("first");
        t.keep(false);
        let entry = t.entry().expect("an entry");
        let exec = crate::startup::quoted(&t.appimage.to_string_lossy(), true);
        let try_exec = t.appimage.to_string_lossy().replace('\\', r"\\");
        let program = format!("\nExec={exec}\nTryExec={try_exec}\n{OURS}\n");
        assert!(entry.contains(&program), "{entry}");
        assert!(entry.contains(r"Side\\$light"), "{entry}");
        assert!(entry.contains(&format!("\nIcon={APP_ID}\n")));
        assert!(entry.contains(&format!("\nStartupWMClass={APP_ID}\n")));
        assert_eq!(named_program(&entry), Some(t.appimage.clone()));
        assert_eq!(t.icons(), 2, "both of the AppImage's sizes, nothing else");
        assert_eq!(fs::read(t.place.icon("256x256")).unwrap(), b"256x256");
        assert!(t.mark.exists());
        let left = fs::read_dir(t.place.data.join("applications"))
            .unwrap()
            .count();
        assert_eq!(left, 1, "no half-written file left beside it");
    }

    #[test]
    fn no_entry_for_a_path_desktops_cant_start() {
        let t = Test::new("percent");
        let appimage = t.root.join("100% sure/Sidelight.AppImage");
        put(&appimage, b"appimage").unwrap();
        fs::create_dir_all(t.mark.parent().unwrap()).unwrap();
        let refused = t.place.keep(&appimage, &t.mark, || false);
        assert!(refused.is_err() && t.entry().is_none() && t.icons() == 0 && !t.mark.exists());
    }

    #[test]
    fn an_entry_removed_by_hand_stays_removed() {
        let t = Test::new("removed");
        t.keep(false);
        fs::remove_file(t.place.entry()).unwrap();
        t.keep(false);
        assert!(t.entry().is_none());
    }

    #[test]
    fn a_menu_editors_changes_are_kept() {
        // KDE's menu editor hides an entry with NoDisplay, alacarte deletes one with Hidden, both in this file.
        let t = Test::new("edited");
        t.keep(false);
        let action = "[Desktop Action new]\nExec=other --new\n";
        let entry = t.entry().unwrap();
        let exec = entry.lines().find(|l| l.starts_with("Exec=")).unwrap();
        let entry = entry.replace(exec, &exec.replace("Exec=", "Exec=env GDK_SCALE=2 "));
        let hidden = format!("{entry}NoDisplay=true\n{action}");
        put(&t.place.entry(), hidden.as_bytes()).unwrap();
        t.keep(false);
        assert_eq!(t.entry().unwrap(), hidden);
        // Moved: only its program changes.
        let moved = t.root.join("Moved/Sidelight.AppImage");
        put(&moved, b"appimage").unwrap();
        fs::remove_file(&t.appimage).unwrap();
        t.keep_as(&moved.canonicalize().unwrap(), false);
        let entry = t.entry().unwrap();
        let kept = format!("NoDisplay=true\n{action}");
        assert!(
            entry.ends_with(&kept) && entry.contains("Moved/Sidelight"),
            "{entry}"
        );
    }

    #[test]
    fn a_moved_appimage_is_followed_but_another_copy_is_left() {
        let t = Test::new("moved");
        t.keep(false);
        let other = t.root.join("Other/Sidelight.AppImage");
        put(&other, b"older copy").unwrap();
        let other = other.canonicalize().unwrap();
        // Started from the other copy while this one is still there: the entry stays here.
        t.keep_as(&other, false);
        assert_eq!(named_program(&t.entry().unwrap()), Some(t.appimage.clone()));
        // This one moved away: the entry follows the copy that runs.
        fs::remove_file(&t.appimage).unwrap();
        t.keep_as(&other, false);
        assert_eq!(named_program(&t.entry().unwrap()), Some(other));
    }

    #[test]
    fn an_update_renews_the_icons() {
        let t = Test::new("update");
        t.keep(false);
        let hicolor = fs::File::open(t.place.data.join("icons/hicolor")).unwrap();
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        hicolor.set_modified(long_ago).unwrap();
        put(
            &t.place.icons.join(format!("64x64/apps/{APP_ID}.png")),
            b"new",
        )
        .unwrap();
        t.keep(false);
        assert_eq!(fs::read(t.place.icon("64x64")).unwrap(), b"new");
        let touched = hicolor.metadata().unwrap().modified().unwrap();
        assert!(touched > long_ago, "GTK is told the icons changed");
    }

    #[test]
    fn nothing_added_where_something_else_gives_an_entry() {
        // Managers keep the packaged entry's window name: libappimage's with TryExec, Gear Lever's a quoted path.
        let window = format!("StartupWMClass={APP_ID}");
        let t = Test::new("manager");
        let path = t.appimage.to_string_lossy().replace('\\', r"\\");
        let libappimage = format!("[Desktop Entry]\nExec={path} %U\nTryExec={path}\n{window}\n");
        t.other("appimagekit_0123-Sidelight.desktop", &libappimage);
        t.keep(false);
        assert!(t.entry().is_none() && t.icons() == 0 && t.mark.exists());

        let t = Test::new("gearlever");
        let gear_lever =
            format!("[Desktop Entry]\nExec=env DESKTOPINTEGRATION=1 '/a b/S.AppImage'\n{window}\n");
        t.other("sidelight.desktop", &gear_lever);
        t.keep(false);
        assert!(t.entry().is_none() && t.mark.exists());

        let t = Test::new("package");
        put(
            &t.root.join(format!("system/applications/{APP_ID}.desktop")),
            b"",
        )
        .unwrap();
        t.keep(false);
        assert!(t.entry().is_none() && t.mark.exists());

        // A manager's entry for a copy since deleted is hidden by desktops, and another app's is no matter.
        let t = Test::new("others");
        t.other(
            "old.desktop",
            &format!("[Desktop Entry]\nTryExec=/gone/S.AppImage\n{window}\n"),
        );
        t.other(
            "firefox.desktop",
            "[Desktop Entry]\nExec=firefox %u\nTryExec=firefox\n",
        );
        t.keep(false);
        assert!(t.entry().is_some());
    }

    #[test]
    fn a_manager_starting_up_is_waited_for() {
        let t = Test::new("daemon");
        t.keep(true);
        assert!(t.entry().is_none() && !t.mark.exists());
        t.keep(false);
        assert!(t.entry().is_some());
    }

    #[test]
    fn ours_goes_when_something_else_takes_over() {
        let t = Test::new("takeover");
        t.keep(false);
        assert_eq!(t.icons(), 2);
        let gear_lever = format!(
            "[Desktop Entry]\nExec=env DESKTOPINTEGRATION=1 x %U\nStartupWMClass={APP_ID}\n"
        );
        t.other("gearlever.desktop", &gear_lever);
        t.keep(false);
        assert!(t.entry().is_none() && t.icons() == 0);

        let t = Test::new("packaged-later");
        t.keep(false);
        put(
            &t.root.join(format!("system/applications/{APP_ID}.desktop")),
            b"",
        )
        .unwrap();
        t.keep(false);
        assert!(t.entry().is_none());
    }

    #[test]
    fn an_entry_not_ours_is_never_touched() {
        let t = Test::new("foreign");
        let text = "[Desktop Entry]\nName=Mine\nExec=/opt/elsewhere\nTryExec=/gone\n";
        let path = t.other(&format!("{APP_ID}.desktop"), text);
        t.keep(false);
        t.keep(false);
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        assert_eq!(t.icons(), 0);

        // Nor one that can't be read: here a link to nowhere.
        let t = Test::new("link");
        fs::create_dir_all(t.place.data.join("applications")).unwrap();
        std::os::unix::fs::symlink("/nowhere", t.place.entry()).unwrap();
        t.keep(false);
        let kept = t.place.entry().symlink_metadata().unwrap();
        assert!(kept.file_type().is_symlink() && t.icons() == 0);
    }

    #[test]
    fn the_home_folder_is_never_a_system_one() {
        let root = std::env::temp_dir().join(format!("sidelight-menu-dirs-{}", std::process::id()));
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        let dirs = format!(
            "{}/:/usr/share:{}/app/usr/share:relative",
            data.display(),
            root.display()
        );
        let found = system_dirs(&dirs, &root.join("app"), &data);
        fs::remove_dir_all(&root).ok();
        assert_eq!(found, [PathBuf::from("/usr/share")]);
    }

    #[test]
    fn escapes_undone() {
        assert_eq!(unescaped(r"/a\\b\sc\n"), "/a\\b c\n");
        assert_eq!(unescaped(r"/end\"), "/end");
    }
}
