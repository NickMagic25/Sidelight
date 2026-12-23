//! Sidelight updating itself: the newest release on GitHub, its download checked against the SHA-256 checksum GitHub
//! gives for it, and the new copy put in place of this one, which then opens again. Nothing is sent but the requests
//! themselves.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};

pub use crate::device_service_setup::Step;

mod summary;
pub use summary::{MOST_POINTS, Summary};

#[cfg(target_os = "linux")]
mod on_linux;
#[cfg(target_os = "macos")]
mod on_mac;
#[cfg(windows)]
mod on_windows;
#[cfg(windows)]
pub use on_windows::wait_for_exit;

/// Where releases are read and downloaded from.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    /// GitHub's answer about the newest release.
    pub latest: String,
    /// Every download's address starts with this.
    pub downloads: String,
}

impl Source {
    pub fn github() -> Self {
        Self {
            latest: "https://api.github.com/repos/second-light/Sidelight/releases/latest".into(),
            downloads: "https://github.com/second-light/Sidelight/releases/download/".into(),
        }
    }

    /// A made-up release served on this computer (test builds only): `<base>/latest`, downloads under
    /// `<base>/download/`.
    pub fn local(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            latest: format!("{base}/latest"),
            downloads: format!("{base}/download/"),
        }
    }

    /// Plain http only for a made-up release on this computer.
    fn on_this_computer(&self) -> bool {
        crate::app_sources::on_this_computer(&self.latest)
    }
}

/// What this copy of Sidelight is, which picks the release's file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Mac,
    /// Put in place by the Windows installer (its uninstaller sits beside it).
    WindowsInstalled,
    WindowsPortable,
    /// Run from an AppImage, its place the AppImage file.
    LinuxAppImage,
}

impl Kind {
    pub fn file_name(self) -> &'static str {
        match self {
            Kind::Mac => "Sidelight-macos-universal.dmg",
            Kind::WindowsInstalled => "Sidelight-windows-x86_64-setup.exe",
            Kind::WindowsPortable => "Sidelight-windows-x86_64-portable.zip",
            Kind::LinuxAppImage => match std::env::consts::ARCH {
                "aarch64" => "Sidelight-linux-aarch64.appimage",
                _ => "Sidelight-linux-x86_64.appimage",
            },
        }
    }
}

/// This copy: its kind, and its place (the .app on the Mac, the program's folder on Windows).
#[derive(Debug, Clone, PartialEq)]
pub struct ThisCopy {
    pub kind: Kind,
    pub place: PathBuf,
}

/// The running copy, when it can update itself: on the Mac only from inside its app, on Linux only from an AppImage.
pub fn this_copy() -> Option<ThisCopy> {
    let program = std::env::current_exe().ok()?;
    if cfg!(target_os = "macos") {
        mac_app(&program).map(|place| ThisCopy {
            kind: Kind::Mac,
            place,
        })
    } else if cfg!(windows) {
        let place = program.parent()?.to_path_buf();
        let kind = match place.join("Uninstall.exe").is_file() {
            true => Kind::WindowsInstalled,
            false => Kind::WindowsPortable,
        };
        Some(ThisCopy { kind, place })
    } else if cfg!(target_os = "linux") {
        let place = this_appimage()?;
        Some(ThisCopy {
            kind: Kind::LinuxAppImage,
            place,
        })
    } else {
        None
    }
}

/// The AppImage this runs from: `$APPIMAGE`, believed only inside `$APPDIR`, its mount (children inherit both).
pub fn this_appimage() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    appimage_of(
        &std::env::current_exe().ok()?,
        &var("APPDIR")?,
        &var("APPIMAGE")?,
    )
}

fn appimage_of(program: &Path, appdir: &Path, appimage: &Path) -> Option<PathBuf> {
    let appimage = appimage.canonicalize().ok()?;
    (program.starts_with(appdir.canonicalize().ok()?) && appimage.is_file()).then_some(appimage)
}

/// The app a Mac program is inside (`<name>.app/Contents/MacOS/<program>`).
fn mac_app(program: &Path) -> Option<PathBuf> {
    let macos = program.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let named = |path: &Path, name: &str| path.file_name().is_some_and(|n| n == name);
    let is_app = app.extension().is_some_and(|e| e == "app");
    (named(macos, "MacOS") && named(contents, "Contents") && is_app).then(|| app.to_path_buf())
}

/// A version as Sidelight's tags give it (`v1.2.3` or `1.2.3`); anything else, a test release included, is none.
pub fn version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
    let mut number = || parts.next()?.parse::<u64>().ok();
    let found = (number()?, number()?, number()?);
    parts.next().is_none().then_some(found)
}

/// A newer release: its version and this copy's file in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub file: Download,
    /// What it brings, in short, from its notes.
    pub summary: Summary,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub url: String,
    /// 0 when not known; as its owner wrote it when it's a source's.
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
    /// Its version, when the list it's in gives one (a source): one address may serve each new version in turn.
    pub version: String,
}

impl Download {
    /// Its checksum, or else its address, size and version hashed.
    pub fn key(&self) -> [u8; 32] {
        self.sha256.unwrap_or_else(|| {
            Sha256::digest(format!("{} {} {}", self.url, self.size, self.version)).into()
        })
    }
}

/// The most an unsized download may be when the room here can't be read.
const LARGEST_UNSIZED: u64 = 20_000_000_000;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("GitHub's answer couldn't be read: {0}")]
    Unreadable(String),
    #[error("the download failed: {0}")]
    Download(String),
    #[error("the download was {got} bytes, not {expected}")]
    WrongSize { expected: u64, got: u64 },
    #[error("the download's checksum isn't the release's")]
    WrongChecksum,
    #[error("the download couldn't be saved: {0}")]
    Saving(String),
    /// No room for it on this computer: the bytes it needs free.
    #[error("no room for the download: {0} bytes are needed")]
    NoRoom(u64),
    #[error("stopped")]
    Cancelled,
    #[error("the new copy failed a check: {0}")]
    NotSidelight(String),
    #[error("the change wasn't allowed")]
    NotAllowed,
    #[error("this copy couldn't be replaced: {0}")]
    Replacing(String),
    /// On the Mac, run from its disk image or a folder macOS keeps apart (App Translocation).
    #[error("Sidelight isn't in a folder of its own")]
    MoveFirst,
}

/// A believable size for any of the release's files.
const SIZES: std::ops::RangeInclusive<u64> = 1_000_000..=500_000_000;
/// GitHub's answer is a few kilobytes; far more is not its answer.
const LARGEST_ANSWER: usize = 1_000_000;

/// The release in GitHub's answer, if it is newer than `have` and has this copy's file, with its checksum, at the
/// source's download address.
pub fn newer(
    answer: &[u8],
    have: &str,
    kind: Kind,
    source: &Source,
) -> Result<Option<Release>, UpdateError> {
    let unreadable = |why: &str| UpdateError::Unreadable(why.into());
    let answer: serde_json::Value =
        serde_json::from_slice(answer).map_err(|e| UpdateError::Unreadable(e.to_string()))?;
    let tag = answer["tag_name"].as_str().ok_or(unreadable("no tag"))?;
    let unfinished =
        answer["draft"].as_bool() == Some(true) || answer["prerelease"].as_bool() == Some(true);
    let (Some(offered), Some(running)) = (version(tag), version(have)) else {
        return Err(unreadable("not a version"));
    };
    if unfinished || offered <= running {
        return Ok(None);
    }
    let assets = answer["assets"].as_array().ok_or(unreadable("no files"))?;
    let Some(asset) = assets
        .iter()
        .find(|a| a["name"].as_str() == Some(kind.file_name()))
    else {
        log::warn!("Release {tag} has no {}", kind.file_name());
        return Ok(None);
    };
    let url = asset["browser_download_url"].as_str().unwrap_or_default();
    let size = asset["size"].as_u64().unwrap_or_default();
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .and_then(|hex| <[u8; 32]>::try_from(hex::decode(hex).ok()?).ok());
    let at_source = url
        .get(..source.downloads.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(&source.downloads))
        && !url.contains("..");
    match sha256 {
        Some(sha256) if at_source && SIZES.contains(&size) => Ok(Some(Release {
            version: format!("{}.{}.{}", offered.0, offered.1, offered.2),
            file: Download {
                url: url.into(),
                size,
                sha256: Some(sha256),
                version: String::new(),
            },
            summary: Summary::read(answer["body"].as_str().unwrap_or_default()),
        })),
        _ => Err(unreadable("the file's address, size or checksum")),
    }
}

/// The web client: https only (but for a made-up release on this computer), and named, as GitHub asks.
pub fn web_client(source: &Source) -> reqwest::Result<reqwest::Client> {
    use std::time::Duration;
    reqwest::Client::builder()
        .https_only(!source.on_this_computer())
        .user_agent("Sidelight")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
}

fn failed(error: reqwest::Error) -> UpdateError {
    UpdateError::Download(error.without_url().to_string())
}

/// Asks GitHub for the newest release: `newer`'s answer.
pub async fn latest(
    client: &reqwest::Client,
    source: &Source,
    have: &str,
    kind: Kind,
) -> Result<Option<Release>, UpdateError> {
    let mut response = client
        .get(&source.latest)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let mut answer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if answer.len() + chunk.len() > LARGEST_ANSWER {
            return Err(UpdateError::Unreadable("far too long".into()));
        }
        answer.extend_from_slice(&chunk);
    }
    newer(&answer, have, kind, source)
}

/// Downloads `file` to `to`, telling `going` the bytes so far (false stops it). A download of the wrong size or
/// checksum is refused, and one that doesn't finish leaves no file behind.
pub async fn download(
    client: &reqwest::Client,
    file: &Download,
    to: &Path,
    mut going: impl FnMut(u64) -> bool,
) -> Result<(), UpdateError> {
    // The file is closed when `download_to` returns, so Windows lets it be removed.
    let result = download_to(client, file, to, &mut going).await;
    if result.is_err() {
        let _ = fs::remove_file(to);
    }
    result
}

async fn download_to(
    client: &reqwest::Client,
    file: &Download,
    to: &Path,
    going: &mut impl FnMut(u64) -> bool,
) -> Result<(), UpdateError> {
    // Unsized: no more than half the room left, so an endless answer can't fill the disk.
    let room = to.parent().and_then(crate::free_space_at);
    let half = room.map_or(LARGEST_UNSIZED, |r| r / 2);
    let listed = if file.size == 0 { half } else { file.size };
    if room.is_some_and(|free| free < listed) {
        return Err(UpdateError::NoRoom(file.size));
    }
    let mut response = client
        .get(&file.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let length = response.content_length();
    // A source's owner writes the size by hand, so it may be a little out where its checksum, or the server's own
    // length, says the file is whole. A length far short is a page in the file's place.
    let whole = file.sha256.is_some() || length.is_some_and(|got| got >= file.size / 2);
    let (expected, most) = match !file.version.is_empty() && whole {
        true => (0, listed.max(half)),
        false => (file.size, listed),
    };
    let wrong = |got| UpdateError::WrongSize { expected, got };
    let too_long = |got: u64| match expected == 0 && room.is_some() {
        true => UpdateError::NoRoom(got.saturating_mul(2)),
        false => wrong(got),
    };
    if let Some(got) = length
        && (got > most || expected > 0 && got != expected)
    {
        return Err(too_long(got));
    }
    let saving = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::StorageFull => UpdateError::NoRoom(most),
        _ => UpdateError::Saving(error.to_string()),
    };
    let mut saved = fs::File::create_new(to).map_err(saving)?;
    let mut sum = Sha256::new();
    let mut done = 0;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        done += chunk.len() as u64;
        if done > most {
            return Err(too_long(done));
        }
        std::io::Write::write_all(&mut saved, &chunk).map_err(saving)?;
        sum.update(&chunk);
        if !going(done) {
            return Err(UpdateError::Cancelled);
        }
    }
    if expected > 0 && done != expected {
        return Err(wrong(done));
    }
    saved.sync_all().map_err(saving)?;
    match file.sha256.is_none_or(|sha| sum.finalize()[..] == sha) {
        true => Ok(()),
        false => Err(UpdateError::WrongChecksum),
    }
}

/// The SHA-256 checksum of what `file` holds, read from its start.
pub fn checksum(file: &mut impl Read) -> std::io::Result<[u8; 32]> {
    let (mut sum, mut buffer) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(sum.finalize().into()),
            n => sum.update(&buffer[..n]),
        }
    }
}

/// Everything Update does, blocking (run it on a thread of its own): downloads this copy's file into a work folder,
/// checks it, calls `before` (the last moment to wait or note anything), then puts the new copy in place and
/// arranges for it to open. Ok means quit now: the new copy opens once this one has gone. `asking` is the words
/// for the Mac's password box, if its folder needs one.
pub fn update(
    source: &Source,
    release: &Release,
    copy: &ThisCopy,
    mut step: impl FnMut(Step),
    cancel: &AtomicBool,
    before: impl FnOnce(),
    asking: &str,
) -> Result<(), UpdateError> {
    // Sidelight's own file always has its checksum: without one nothing is downloaded.
    if release.file.sha256.is_none() {
        return Err(UpdateError::WrongChecksum);
    }
    let saving = |error: std::io::Error| UpdateError::Saving(error.to_string());
    let work = crate::stage::Stage::new("self_update")
        .map_err(|error| UpdateError::Saving(error.to_string()))?;
    let file = work.path().join(copy.kind.file_name());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(saving)?;
    let total = release.file.size;
    step(Step::Downloading { done: 0, total });
    {
        let mut told = crate::device_service_setup::by_megabyte(total, &mut step);
        runtime.block_on(async {
            let client = web_client(source).map_err(failed)?;
            download(&client, &release.file, &file, |done| {
                told(done);
                !cancel.load(Ordering::Relaxed)
            })
            .await
        })?;
    }
    step(Step::Installing);
    #[cfg(not(target_os = "macos"))]
    let _ = asking; // only the Mac asks for a password
    match copy.kind {
        #[cfg(target_os = "macos")]
        Kind::Mac => {
            let new = on_mac::checked_copy(&file, work.path(), &copy.place, &release.version)?;
            before();
            on_mac::put_in_place(&new, &copy.place, asking)?;
            on_mac::open_once_gone(std::process::id(), &copy.place).map_err(saving)
        }
        #[cfg(windows)]
        Kind::WindowsInstalled => {
            // Held open from the check until the installer has started, so nothing can change it in between.
            let held = on_windows::hold(&file).map_err(saving)?;
            if Some(checksum(&mut &held).map_err(saving)?) != release.file.sha256 {
                return Err(UpdateError::WrongChecksum);
            }
            before();
            step(Step::Allow);
            on_windows::run_installer(&file, &copy.place)
        }
        #[cfg(windows)]
        Kind::WindowsPortable => {
            let new = work.path().join("new");
            unzip_portable(&file, &new)?;
            before();
            put_portable_in_place(&new, &copy.place)?;
            on_windows::start_after_this(&copy.place.join("Sidelight.exe")).map_err(saving)
        }
        #[cfg(target_os = "linux")]
        Kind::LinuxAppImage => {
            on_linux::check(&file)?;
            before();
            on_linux::put_in_place(&file, &copy.place)?;
            on_linux::open_once_gone(std::process::id(), &copy.place).map_err(saving)
        }
        #[allow(unreachable_patterns)]
        _ => {
            drop(before);
            Err(UpdateError::Replacing("not on this system".into()))
        }
    }
}

/// Refuses unless `folder`'s disk has `bytes` free, before the new copy is unpacked or put there.
fn fits(folder: &Path, bytes: u64) -> Result<(), UpdateError> {
    crate::ensure_room(&[(folder, bytes)]).map_err(|_| UpdateError::NoRoom(bytes))
}

/// The portable zip's files (`Sidelight-windows-<arch>-portable/<file>`, no folders in it) put in `to`.
#[cfg(any(windows, test))]
fn unzip_portable(zip: &Path, to: &Path) -> Result<(), UpdateError> {
    let bad = |why: String| UpdateError::NotSidelight(why);
    let mut archive = zip::ZipArchive::new(fs::File::open(zip).map_err(|e| bad(e.to_string()))?)
        .map_err(|e| bad(e.to_string()))?;
    fs::create_dir_all(to).map_err(|e| UpdateError::Saving(e.to_string()))?;
    fits(to, crate::package::unpacked_bytes(&mut archive))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| bad(e.to_string()))?;
        let name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }
        let file = match name.split('/').collect::<Vec<_>>()[..] {
            [folder, file]
                if folder.starts_with("Sidelight-windows-")
                    && folder.ends_with("-portable")
                    && !file.is_empty()
                    && !file.contains(['\\', ':'])
                    && file != ".."
                    && file != "." =>
            {
                file.to_string()
            }
            _ => return Err(bad(format!("unexpected file {name}"))),
        };
        let mut out = fs::File::create_new(to.join(&file)).map_err(|e| bad(e.to_string()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| UpdateError::Saving(e.to_string()))?;
    }
    match to.join("Sidelight.exe").is_file() {
        true => Ok(()),
        false => Err(bad("no Sidelight.exe".into())),
    }
}

/// A shell that waits up to a minute for the process `pid` (this one) to go, then runs the arguments added to it.
#[cfg(unix)]
fn once_gone(pid: u32) -> std::process::Command {
    // `kill -0` sends nothing: it only asks whether the process is there.
    let wait = r#"n=600; while [ "$n" -gt 0 ] && kill -0 "$1" 2>/dev/null; do n=$((n - 1)); sleep 0.1; done; shift; exec "$@""#;
    let mut shell = std::process::Command::new("/bin/sh");
    shell
        .args(["-c", wait, "sh", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // A group of its own: started from the Mac's login entry, macOS ends this process's group when it quits.
    std::os::unix::process::CommandExt::process_group(&mut shell, 0);
    // The new copy takes nothing of this one's, such as the old AppImage's mount.
    #[cfg(target_os = "linux")]
    crate::hand_down_nothing(&mut shell);
    shell
}

/// The ending of a file being swapped in, and of one swapped out (removed once the old copy has gone).
#[cfg(any(windows, target_os = "linux", test))]
const NEW: &str = "new";
#[cfg(any(windows, target_os = "linux", test))]
pub const OLD: &str = "old";

/// Puts every file in `new` in place in `place`, beside the running copy: each copied in under a name of its own
/// first, then the old file renamed out of the way (Windows lets a running program be renamed) and the new one
/// renamed in. If anything fails, every old file is put back and nothing new is left.
#[cfg(any(windows, test))]
fn put_portable_in_place(new: &Path, place: &Path) -> Result<(), UpdateError> {
    let replacing = |e: std::io::Error| UpdateError::Replacing(e.to_string());
    fits(place, crate::folder_bytes(new))?;
    let mut names: Vec<_> = fs::read_dir(new)
        .map_err(replacing)?
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    names.sort();
    let with = |name: &std::ffi::OsStr, ending: &str| {
        let mut name = name.to_os_string();
        name.push(".");
        name.push(ending);
        place.join(name)
    };
    let copied: std::io::Result<()> = names
        .iter()
        .try_for_each(|name| fs::copy(new.join(name), with(name, NEW)).map(|_| ()));
    let mut swapped = Vec::new();
    let result = copied.and_then(|()| {
        for name in &names {
            let (current, old) = (place.join(name), with(name, OLD));
            let _ = fs::remove_file(&old);
            let had = current.exists();
            if had {
                fs::rename(&current, &old)?;
            }
            swapped.push((name, had));
            fs::rename(with(name, NEW), &current)?;
        }
        Ok(())
    });
    if result.is_err() {
        for (name, had) in swapped.into_iter().rev() {
            let current = place.join(name);
            if had {
                if fs::metadata(&current).is_ok() && fs::metadata(with(name, OLD)).is_ok() {
                    let _ = fs::remove_file(&current);
                }
                let _ = fs::rename(with(name, OLD), &current);
            } else {
                let _ = fs::remove_file(&current);
            }
        }
        for name in &names {
            let _ = fs::remove_file(with(name, NEW));
        }
    }
    result.map_err(replacing)
}

/// Held across the Mac's two renames: a quit between them would leave no app in place.
static SWAPPING: Mutex<()> = Mutex::new(());

fn swapping() -> MutexGuard<'static, ()> {
    SWAPPING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// For Quit, held until exit: a swap by renames under way finishes and none starts; then what an update left goes.
pub fn quitting(copy: Option<&ThisCopy>) -> MutexGuard<'static, ()> {
    let held = swapping();
    #[cfg(target_os = "macos")]
    if let Some(copy) = copy.filter(|c| c.kind == Kind::Mac)
        && !on_mac::ADMIN_SWAP.load(Ordering::SeqCst)
    {
        on_mac::tidy_beside(&copy.place);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = copy;
    held
}

/// Removes what an update left: on Windows `<file>.old` beside `<file>` (never someone's own files), on the Mac an
/// app from a swap cut short, on Linux the AppImage's own `.new` or `.old`.
pub fn tidy(copy: &ThisCopy) {
    let folder = match copy.kind {
        Kind::Mac | Kind::LinuxAppImage => match copy.place.parent() {
            Some(folder) => folder,
            None => return,
        },
        _ => &copy.place,
    };
    let left = |name: &str, is_file: bool| match copy.kind {
        Kind::Mac => name.starts_with(".Sidelight-") && name.ends_with(".app"),
        Kind::LinuxAppImage => {
            let own = copy.place.file_name().and_then(|own| own.to_str());
            let ending = own.and_then(|own| name.strip_prefix(own));
            is_file && matches!(ending, Some(".old" | ".new"))
        }
        _ => {
            let stem = name.strip_suffix(".old").or(name.strip_suffix(".new"));
            is_file && stem.is_some_and(|stem| folder.join(stem).is_file())
        }
    };
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if !name.to_str().is_some_and(|name| left(name, is_file)) {
            continue;
        }
        let path = entry.path();
        if path == copy.place {
            continue; // a copy run from a hidden name
        }
        let removed = match entry.file_type() {
            Ok(t) if t.is_dir() => fs::remove_dir_all(&path),
            _ => fs::remove_file(&path),
        };
        if let Err(e) = removed {
            log::warn!("Couldn't remove {} after an update: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests;
