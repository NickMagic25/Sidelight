//! Linux without a file picker of the desktop's own (no desktop portal and no zenity: WSL, bare desktops), where rfd
//! shows nothing at all: GTK's picker instead, as Sidelight loads GTK for its tray anyway. Elsewhere, rfd's.

/// What a picker chooses.
#[derive(Clone, Copy)]
pub(crate) enum Choose {
    File,
    Files,
    Folders,
    SaveAs,
}

/// The Mac and Windows always have a picker for rfd: None.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn without_desktop(
    _: Choose,
    _: &str,
    _: Option<(&str, &[&str])>,
    _: Option<&str>,
) -> Option<Vec<std::path::PathBuf>> {
    None
}

#[cfg(target_os = "linux")]
pub(crate) use linux::{carried_schemas_where_missing, without_desktop};

#[cfg(target_os = "linux")]
mod linux {
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use gtk::prelude::*;
    use gtk::{FileChooserAction, FileChooserNative, FileFilter, ResponseType, gio, glib};

    use super::Choose;

    /// The GTK 3 settings description (GSettings schema) GTK's picker reads: without it, GLib stops the app.
    const FILE_CHOOSER: &str = "org.gtk.Settings.FileChooser";

    /// A system without GTK 3 has none of its settings descriptions, so GTK's picker would stop Sidelight. The AppImage
    /// carries them (the Makefile); they're added to GLib's search only where the system has none of its own, so the
    /// programs Sidelight starts keep the system's. Run before GTK starts.
    pub(crate) fn carried_schemas_where_missing() {
        let Some(appdir) = sidelight_utils::self_update::this_appimage()
            .and_then(|_| std::env::var_os("APPDIR"))
            .map(PathBuf::from)
        else {
            return;
        };
        let carried = appdir.join("usr/share/glib-2.0/schemas");
        if !carried.join("gschemas.compiled").is_file() {
            return;
        }
        let system = searched_by_glib(|name| std::env::var_os(name));
        if system
            .iter()
            .any(|dir| !dir.starts_with(&appdir) && knows_file_chooser(dir))
        {
            return;
        }
        let mut dirs = vec![carried];
        dirs.extend(
            std::env::var_os("GSETTINGS_SCHEMA_DIR")
                .map_or_else(Vec::new, |set| std::env::split_paths(&set).collect()),
        );
        if let Ok(dirs) = std::env::join_paths(dirs) {
            // Set before GTK, or anything else, reads GLib's settings.
            unsafe { std::env::set_var("GSETTINGS_SCHEMA_DIR", dirs) };
            log::info!(
                "No GTK 3 settings descriptions on this system: the AppImage's own are used"
            );
        }
    }

    /// The folders GLib looks in for settings descriptions, as it finds them: `$GSETTINGS_SCHEMA_DIR`, then
    /// `glib-2.0/schemas` in the user's data folder and in each of the system's.
    fn searched_by_glib(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        let set = |name| var(name).filter(|value| !value.is_empty());
        let mut dirs: Vec<PathBuf> = set("GSETTINGS_SCHEMA_DIR")
            .map_or_else(Vec::new, |value| std::env::split_paths(&value).collect());
        let home = set("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| set("HOME").map(|home| Path::new(&home).join(".local/share")));
        let system = set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let data = home.into_iter().chain(std::env::split_paths(&system));
        dirs.extend(data.map(|dir| dir.join("glib-2.0/schemas")));
        dirs
    }

    /// Whether the compiled settings descriptions in `dir` include GTK's picker's.
    fn knows_file_chooser(dir: &Path) -> bool {
        gio::SettingsSchemaSource::from_directory(dir, None, false)
            .is_ok_and(|source| source.lookup(FILE_CHOOSER, false).is_some())
    }

    /// GTK's picker if this desktop has none for rfd, titled `title`, showing only `only`'s kind of file (its name and
    /// extensions) and offering `name` for a file saved: what was chosen. None if it has one, so rfd's is shown.
    pub(crate) async fn without_desktop(
        what: Choose,
        title: &str,
        only: Option<(&str, &[&str])>,
        name: Option<&str>,
    ) -> Option<Vec<PathBuf>> {
        if portal_answers() || on_path("zenity") {
            return None;
        }
        // Outside the AppImage, on a system without GTK 3, GLib would stop Sidelight.
        let known = gio::SettingsSchemaSource::default()
            .is_some_and(|source| source.lookup(FILE_CHOOSER, true).is_some());
        if !known {
            log::error!(
                "No file picker: no desktop portal, no zenity, and no GTK 3 for GTK's (install one of them)"
            );
            crate::remote::notice(&rust_i18n::t!("notice_no_file_chooser"));
            return None;
        }
        log::info!(
            "No file picker of the desktop's own (no desktop portal, no zenity): GTK's instead"
        );
        let title = title.to_owned();
        let only = only.map(|(kind, extensions)| {
            let patterns: Vec<_> = extensions.iter().map(|e| format!("*.{e}")).collect();
            (kind.to_owned(), patterns)
        });
        let name = name.map(str::to_owned);
        let (send, chosen) = futures::channel::oneshot::channel();
        // GTK is used only on the thread that started it, the main one, which runs this at its next turn there.
        glib::idle_add_once(move || {
            let action = match what {
                Choose::Folders => FileChooserAction::SelectFolder,
                Choose::SaveAs => FileChooserAction::Save,
                Choose::File | Choose::Files => FileChooserAction::Open,
            };
            let dialog =
                FileChooserNative::new(Some(&title), None::<&gtk::Window>, action, None, None);
            dialog.set_select_multiple(matches!(what, Choose::Files | Choose::Folders));
            if let Some((kind, patterns)) = only {
                let filter = FileFilter::new();
                filter.set_name(Some(&kind));
                for pattern in &patterns {
                    filter.add_pattern(pattern);
                }
                dialog.add_filter(filter);
            }
            if let Some(name) = name {
                dialog.set_current_name(&name);
                dialog.set_do_overwrite_confirmation(true);
            }
            // GTK lets go of a shown dialog, so it's held here until answered, with the way back.
            let waiting = RefCell::new(Some((send, dialog.clone())));
            dialog.connect_response(move |dialog, answer| {
                let chosen = match answer {
                    ResponseType::Accept => dialog.filenames(),
                    _ => Vec::new(),
                };
                if let Some((send, _)) = waiting.take() {
                    let _ = send.send(chosen);
                }
            });
            dialog.show();
        });
        Some(chosen.await.unwrap_or_default())
    }

    /// Whether the desktop portal's file picker answers, started first if it's installed (rfd's first choice).
    fn portal_answers() -> bool {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return false;
        };
        let asked = ("org.freedesktop.portal.FileChooser", "version").to_variant();
        bus.call_sync(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&asked),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
        )
        .is_ok()
    }

    /// Whether `program` is in a folder on PATH, where rfd looks for it (its second choice).
    fn on_path(program: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|folders| {
            std::env::split_paths(&folders).any(|folder| folder.join(program).is_file())
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn glib_is_followed_where_it_looks_for_settings() {
            let vars = |set: Vec<(&'static str, &'static str)>| {
                move |name: &str| set.iter().find(|(n, _)| *n == name).map(|(_, v)| v.into())
            };
            let usual = searched_by_glib(vars(vec![("HOME", "/home/a")]));
            let usual_dirs = [
                "/home/a/.local/share/glib-2.0/schemas",
                "/usr/local/share/glib-2.0/schemas",
                "/usr/share/glib-2.0/schemas",
            ];
            assert_eq!(usual, usual_dirs.map(PathBuf::from));
            let told = searched_by_glib(vars(vec![
                ("GSETTINGS_SCHEMA_DIR", "/s1:/s2"),
                ("XDG_DATA_HOME", "/d"),
                ("XDG_DATA_DIRS", "/x"),
                ("HOME", "/home/a"),
            ]));
            let told_dirs = ["/s1", "/s2", "/d/glib-2.0/schemas", "/x/glib-2.0/schemas"];
            assert_eq!(told, told_dirs.map(PathBuf::from));
        }

        /// Needs glib-compile-schemas (libglib2.0-dev-bin, with the build's libglib2.0-dev).
        #[test]
        fn the_pickers_settings_are_known_only_where_compiled_in() {
            let dir =
                std::env::temp_dir().join(format!("sidelight-schemas-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let compile = |id: &str| {
                let xml = format!(
                    r#"<schemalist><schema id="{id}" path="/{}/"><key name="on" type="b"><default>false</default></key></schema></schemalist>"#,
                    id.replace('.', "/")
                );
                std::fs::write(dir.join(format!("{id}.gschema.xml")), xml).unwrap();
                let compiled = std::process::Command::new("glib-compile-schemas")
                    .arg(&dir)
                    .status()
                    .unwrap();
                assert!(compiled.success());
            };
            assert!(!knows_file_chooser(&dir), "nothing compiled");
            compile("org.example.Other");
            assert!(!knows_file_chooser(&dir), "only another's");
            compile(FILE_CHOOSER);
            assert!(knows_file_chooser(&dir));
            assert!(!knows_file_chooser(&dir.join("missing")));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
