//! Where Sidelight keeps its data, and how its windows start.
use std::path::PathBuf;
use std::sync::Mutex;

use iced::window;
use iced::window::settings::PlatformSpecific;
use serde::{Serialize, de::DeserializeOwned};

use crate::appearance;

/// The app's ID: the Mac bundle ID, and the app ID on Linux.
#[cfg(not(target_os = "windows"))]
pub const APP_ID: &str = "io.github.second-light.Sidelight";

/// The data folder's name, in `data_base()` (Impactor's was `PlumeImpactor`: takeover.rs).
pub const DATA_FOLDER: &str = "Sidelight";

/// Where the data folder lives: `%APPDATA%` on Windows, else `$XDG_CONFIG_HOME` or `~/.config` (an empty or relative
/// `XDG_CONFIG_HOME` ignored, as the freedesktop spec says: it put the data wherever Sidelight was started from).
pub fn data_base() -> PathBuf {
    let variable = |name| std::env::var(name);
    if cfg!(windows) {
        return PathBuf::from(variable("APPDATA").expect("Windows sets APPDATA"));
    }
    match variable("XDG_CONFIG_HOME") {
        Ok(folder) if std::path::Path::new(&folder).is_absolute() => PathBuf::from(folder),
        _ => PathBuf::from(variable("HOME").expect("HOME is set") + "/.config"),
    }
}

/// The data folder, made if it isn't there yet.
pub fn get_data_path() -> PathBuf {
    let folder = data_base().join(DATA_FOLDER);
    let _ = std::fs::create_dir_all(&folder);
    folder
}

/// What's kept between starts in the data folder's `file`: empty if it's missing or damaged.
pub(crate) fn kept<T: DeserializeOwned + Default>(file: &str) -> T {
    let saved = sidelight_core::read_saved(&get_data_path().join(file));
    saved.ok().flatten().unwrap_or_default()
}

/// Changes what's kept in `file`, one change at a time.
pub(crate) fn change_kept<T: DeserializeOwned + Default + Serialize>(
    file: &str,
    how: impl FnOnce(&mut T),
) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut saved = kept(file);
    how(&mut saved);
    let written = serde_json::to_vec(&saved)
        .map_err(std::io::Error::other)
        .and_then(|bytes| sidelight_core::replace_file(&get_data_path().join(file), &bytes));
    if let Err(e) = written {
        log::warn!("Couldn't save {file}: {e}");
    }
}

/// Where installs and refreshes keep their records of each app sent to a device.
pub fn get_update_records_path() -> PathBuf {
    get_data_path().join("updates")
}

/// Every window's text: Inter at the page's size.
pub(crate) fn app_settings() -> iced::Settings {
    iced::Settings {
        default_font: appearance::INTER,
        default_text_size: appearance::TEXT.into(),
        fonts: appearance::load_fonts(),
        ..Default::default()
    }
}

/// The main window: `appearance::LEAST` to start with (asked in the page's bigger points), hidden until placed. Closing it leaves Sidelight in the tray; on the
/// Mac the page also runs under the see-through title bar.
pub(crate) fn main_window() -> window::Settings {
    let least = appearance::LEAST * (1.0 / appearance::SCALE);
    window::Settings {
        size: preview_size().map_or(least, |size| size * (1.0 / appearance::SCALE)),
        min_size: Some(appearance::smallest()), // the one size iced doesn't multiply by the zoom
        position: window::Position::Centered,
        exit_on_close_request: false,
        resizable: true,
        visible: false,
        icon: Some(window_icon()),
        platform_specific: platform(),
        ..Default::default()
    }
}

/// Test builds' pictures: `SIDELIGHT_PREVIEW_SIZE=<w>x<h>`.
fn preview_size() -> Option<iced::Size> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    let size = std::env::var("SIDELIGHT_PREVIEW_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    Some(iced::Size::new(
        width.parse().ok()?,
        height.parse::<f32>().ok()? + appearance::TITLE_BAR,
    ))
}

#[cfg(target_os = "macos")]
fn platform() -> PlatformSpecific {
    PlatformSpecific {
        titlebar_transparent: true,
        title_hidden: true,
        fullsize_content_view: true,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
fn platform() -> PlatformSpecific {
    PlatformSpecific {
        application_id: APP_ID.to_string(),
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
fn platform() -> PlatformSpecific {
    PlatformSpecific::default()
}

/// The icon a window shows in its title bar and the taskbar (Windows, Linux).
fn window_icon() -> window::Icon {
    let (pixels, width, height) = png_pixels(include_bytes!(
        "../../../package/linux/icons/hicolor/64x64/apps/io.github.second-light.Sidelight.png"
    ));
    window::icon::from_rgba(pixels, width, height).expect("the icon's pixels fill its size")
}

/// A PNG built into the program, as RGBA pixels with its width and height.
pub(crate) fn png_pixels(png: &[u8]) -> (Vec<u8>, u32, u32) {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("a PNG built into Sidelight")
        .into_rgba8();
    let (width, height) = picture.dimensions();
    (picture.into_raw(), width, height)
}
