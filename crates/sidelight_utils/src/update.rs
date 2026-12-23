// Updates: send only the files that changed since this computer last installed
// the app on the device, as a sparse package that installd applies to the installed app
// (Apple's own delta format, as devicectl sends it). Anything that doesn't match falls back to
// the normal full install.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::link::DeviceLink;
use idevice::afc::AfcClient;
use idevice::afc::opcode::AfcFopenMode;
use plist::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::Error;

type Files = BTreeMap<String, (u64, String)>; // path in the bundle -> (size, sha256)

/// The progress report every install step takes: called with a percentage and awaited. The install
/// it is handed on to needs it cloneable and able to move between threads.
pub(crate) trait Progress<S>: FnMut(i32) -> S + Send + Clone + 'static {}
impl<F: FnMut(i32) -> S + Send + Clone + 'static, S> Progress<S> for F {}

/// What was last installed: the device's record of it, and every file of it.
struct Record {
    installed: String,
    files: Files,
}

impl Record {
    fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut lines = text.lines();
        let installed = lines.next()?.to_string();
        let mut files = Files::new();
        for line in lines {
            let mut parts = line.splitn(3, ' ');
            let (hash, size, name) = (parts.next()?, parts.next()?, parts.next()?);
            files.insert(name.to_string(), (size.parse().ok()?, hash.to_string()));
        }
        Some(Self { installed, files })
    }

    fn save(&self, path: &Path) -> Result<(), Error> {
        let mut text = format!("{}\n", self.installed);
        for (name, (size, hash)) in &self.files {
            text.push_str(&format!("{hash} {size} {name}\n"));
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, text)?;
        Ok(())
    }
}

/// Every file in `app` with its size and digest, and every folder (for a full install, which makes empty ones
/// too). Like the normal install, links are left out. Reading them moves the bar through `SCANNED` of sending's
/// share first: a big app takes a while.
async fn scan<F: FnMut(i32) -> S, S: Future<Output = ()>>(
    app: &Path,
    progress: &mut F,
) -> Result<(Files, Vec<String>), Error> {
    let name_of = |path: &Path| {
        let parts: Vec<_> = path
            .strip_prefix(app)
            .unwrap()
            .iter()
            .map(|p| p.to_string_lossy())
            .collect();
        parts.join("/")
    };
    let (mut found, mut folders, mut dirs) = (Vec::new(), Vec::new(), vec![app.to_path_buf()]);
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(name_of(&entry.path()));
                dirs.push(entry.path());
            } else if kind.is_file() {
                found.push((entry.path(), entry.metadata()?.len()));
            }
        }
    }
    let total = found.iter().map(|(_, size)| size).sum::<u64>().max(1);
    let (mut files, mut buf, mut done, mut shown) = (Files::new(), vec![0u8; 1 << 20], 0u64, 0);
    for (path, _) in found {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            size += n as u64;
            done += n as u64;
            let now = (done.min(total) * SCANNED / total) as i32;
            if now != shown {
                shown = now;
                progress(now).await;
            }
        }
        files.insert(name_of(&path), (size, hex::encode(hasher.finalize())));
    }
    folders.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    Ok((files, folders))
}

/// Each folder above `name`, outermost first.
fn parents(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('/').map(|(i, _)| &name[..i])
}

/// Orders paths as a walk through the folders, each folder's names sorted.
fn sort_key(name: &str) -> Vec<&str> {
    name.split('/').collect()
}

/// The installed app's install sequence number and path (both change with every install), and
/// its `version`.
async fn installed(link: &DeviceLink, bundle_id: &str) -> Result<(String, String), Error> {
    let mut ic = link.installation_proxy().await?;
    let apps = ic
        .get_apps(Some("User"), Some(vec![bundle_id.to_string()]))
        .await?;
    let info = apps.get(bundle_id).and_then(Value::as_dictionary);
    let seq = info
        .and_then(|d| d.get("SequenceNumber"))
        .and_then(Value::as_unsigned_integer);
    let path = info.and_then(|d| d.get("Path")).and_then(Value::as_string);
    match (seq, path, info) {
        (Some(seq), Some(path), Some(info)) => Ok((format!("{seq} {path}"), version(info))),
        _ => Err(Error::Other(format!("{bundle_id} is not installed"))),
    }
}

/// The build and version of the app in folder `app`, as `version` gives it.
pub fn app_version(app: &Path) -> Result<String, Error> {
    let info = Value::from_file(app.join("Info.plist"))?;
    let info = info.as_dictionary().ok_or(Error::BundleInfoPlistMissing)?;
    Ok(version(info))
}

/// An app's build and version, as the commands file names it: "build version", or "0" if it has
/// neither.
pub(crate) fn version(info: &plist::Dictionary) -> String {
    let version: Vec<_> = ["CFBundleVersion", "CFBundleShortVersionString"]
        .into_iter()
        .filter_map(|key| info.get(key).and_then(Value::as_string))
        .collect();
    if version.is_empty() {
        "0".to_string()
    } else {
        version.join(" ")
    }
}

/// Copies `local` to `remote` on the device, telling `sent` the bytes of each piece as it goes.
async fn upload(
    afc: &mut AfcClient,
    local: &Path,
    remote: &str,
    sent: &mut impl AsyncFnMut(u64),
) -> Result<(), Error> {
    let mut file = tokio::fs::File::open(local).await?;
    let mut fd = afc.open(remote, AfcFopenMode::WrOnly).await?;
    let mut buf = vec![0u8; 8 << 20];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        fd.write_entire(&buf[..n]).await?;
        sent(n as u64).await;
    }
    Ok(fd.close().await?)
}

/// Sends the whole of `app` and installs it, keeping no record (an install that isn't an update).
pub(crate) async fn install_whole<F: Progress<S>, S: Future<Output = ()> + Send>(
    link: &DeviceLink,
    app: &PathBuf,
    progress: F,
) -> Result<(), Error> {
    let (files, folders) = scan(app, &mut progress.clone()).await?;
    send_all(link, app, &files, &folders, progress).await
}

/// Installs `app`, sending only what changed (if `try_changes`) when the device still has the
/// install its record (`updates/<udid>/<bundle id>.txt`) describes; otherwise sends it all. Either
/// way the record is written, so the next update can send only what changed. Nothing is sent when
/// it would be more than `max_send` bytes (`NeedsFullInstall`).
pub(crate) async fn install<F: Progress<S>, S: Future<Output = ()> + Send>(
    link: &DeviceLink,
    udid: &str,
    app: &PathBuf,
    records: &Path,
    try_changes: bool,
    max_send: Option<u64>,
    progress: F,
) -> Result<(), Error> {
    let bundle_id = Value::from_file(app.join("Info.plist"))?
        .as_dictionary()
        .and_then(|d| d.get("CFBundleIdentifier"))
        .and_then(Value::as_string)
        .map(str::to_string)
        .ok_or(Error::BundleInfoPlistMissing)?;
    let record = records.join(udid).join(format!("{bundle_id}.txt"));
    let (files, folders) = scan(app, &mut progress.clone()).await?;

    let mut sent = false;
    if let Some(old) = Record::load(&record).filter(|_| try_changes) {
        match send_changes(
            link,
            app,
            &bundle_id,
            &files,
            &old,
            max_send,
            progress.clone(),
        )
        .await
        {
            Ok(()) => sent = true,
            Err(e @ Error::NeedsFullInstall(_)) => return Err(e), // the whole app is bigger still
            // Apple's block refuses the whole app too: one refusal is enough
            Err(e) if crate::signing_blocked(&e.to_string()) => return Err(e),
            Err(e) => log::warn!("Update not possible ({e}); installing the whole app"),
        }
    }
    if !sent {
        let size: u64 = files.values().map(|(size, _)| size).sum();
        if max_send.is_some_and(|max| size > max) {
            return Err(Error::NeedsFullInstall(size));
        }
        std::fs::remove_file(&record).ok();
        send_all(link, app, &files, &folders, progress).await?;
    }

    // The app is installed by now: a record that can't be kept only means the next update
    // sends everything.
    let kept = match installed(link, &bundle_id).await {
        Ok((installed, _)) => Record { installed, files }.save(&record),
        Err(e) => Err(e),
    };
    if let Err(e) = kept {
        log::warn!("No update record kept for {bundle_id} ({e})");
    }
    Ok(())
}

async fn send_changes<F: Progress<S>, S: Future<Output = ()> + Send>(
    link: &DeviceLink,
    app: &Path,
    bundle_id: &str,
    files: &Files,
    old: &Record,
    max_send: Option<u64>,
    mut progress: F,
) -> Result<(), Error> {
    let size = changes_size(files, &old.files);
    if max_send.is_some_and(|max| size > max) {
        return Err(Error::NeedsFullInstall(size));
    }
    let (now, version) = installed(link, bundle_id).await?;
    if now != old.installed {
        return Err(Error::Other("the installed app has changed since".into()));
    }

    // Named as the installed app's folder, which a refresh's stored copy (`Name-<uuid>.app`) isn't.
    let local_name = app.file_name().unwrap().to_string_lossy();
    let app_name = now
        .rsplit('/')
        .next()
        .filter(|n| n.ends_with(".app"))
        .unwrap_or(&local_name);
    let package = format!("PublicStaging/{app_name}_sparse.ipa");
    let payload = format!("{package}/Payload/{app_name}");

    // The installed app's version heads the list. installd walks that app in sorted order and
    // reads the lines in step: changed
    // files with +, removed ones with - (a folder gone as a whole by its own name); new files
    // are only sent. Info.plist always goes, as installd identifies the package by it.
    let kept_dirs: BTreeSet<&str> = files.keys().flat_map(|name| parents(name)).collect();
    let mut lines = BTreeMap::new();
    let mut changed = Vec::new();
    for (name, entry) in files {
        match old.files.get(name) {
            Some(was) if was == entry && name != "Info.plist" => {}
            Some(_) => {
                lines.insert(sort_key(name), format!("+{name}"));
                changed.push(name);
            }
            None => changed.push(name),
        }
    }
    for name in old.files.keys().filter(|name| !files.contains_key(*name)) {
        let gone = parents(name)
            .find(|dir| !kept_dirs.contains(dir))
            .unwrap_or(name);
        lines.insert(sort_key(gone), format!("-{gone}"));
    }
    let mut commands = format!("ipaD\n1\n{version}\n");
    for line in lines.values() {
        commands.push_str(line);
        commands.push('\n');
    }
    commands.push_str("xEOF\n");
    log::debug!("{commands}");

    let mut afc = link.afc().await?;
    afc.mk_dir("PublicStaging").await.ok();
    afc.remove_all(&package).await.ok();
    afc.mk_dir(&package).await?;
    afc.mk_dir(format!("{package}/Payload")).await?;
    send_files(&mut afc, app, &payload, files, &[], &changed, &mut progress).await?;
    let commands_file = format!("{package}/com.apple.deltainstallcommands.{bundle_id}");
    let mut fd = afc.open(commands_file, AfcFopenMode::WrOnly).await?;
    fd.write_entire(commands.as_bytes()).await?;
    fd.close().await?;

    let options = [
        ("CFBundleIdentifier", Value::from(bundle_id)),
        (
            "InstallDeltaTypeKey",
            Value::from("InstallDeltaTypeSparseIPAFiles"),
        ),
    ];
    let result = run_install(link, &package, &options, progress).await;
    if result.is_err() {
        afc.remove_all(&package).await.ok();
    }
    result
}

/// The bytes an update sends: every new or changed file, and Info.plist always (as in `send_changes`).
fn changes_size(files: &Files, old: &Files) -> u64 {
    files
        .iter()
        .filter(|(name, entry)| *name == "Info.plist" || old.get(*name) != Some(entry))
        .map(|(_, (size, _))| size)
        .sum()
}

/// The normal full install, read from disk in pieces rather than whole files at once.
async fn send_all<F: Progress<S>, S: Future<Output = ()> + Send>(
    link: &DeviceLink,
    app: &Path,
    files: &Files,
    folders: &[String],
    mut progress: F,
) -> Result<(), Error> {
    let remote = format!(
        "PublicStaging/{}",
        app.file_name().unwrap().to_string_lossy()
    );
    let mut afc = link.afc().await?;
    afc.mk_dir("PublicStaging").await.ok();
    afc.remove_all(&remote).await.ok();
    let all: Vec<_> = files.keys().collect();
    send_files(&mut afc, app, &remote, files, folders, &all, &mut progress).await?;
    run_install(link, &remote, &[], progress).await
}

/// Uploads `names` from `app` into the folder `remote`, after making `folders` there, and the
/// files' own folders on the way.
async fn send_files<F: FnMut(i32) -> S, S: Future<Output = ()>>(
    afc: &mut AfcClient,
    app: &Path,
    remote: &str,
    files: &Files,
    folders: &[String],
    names: &[&String],
    progress: &mut F,
) -> Result<(), Error> {
    let total: u64 = names.iter().map(|name| files[*name].0).sum();
    log::info!(
        "Sending {} of {} files, {} of {} bytes",
        names.len(),
        files.len(),
        total,
        files.values().map(|(size, _)| size).sum::<u64>()
    );
    afc.mk_dir(remote).await?;
    let mut made: BTreeSet<&str> = folders.iter().map(String::as_str).collect();
    for folder in folders {
        afc.mk_dir(format!("{remote}/{folder}")).await.ok();
    }
    // The bar moves as each piece goes, not only after each whole file: a big app is mostly one file.
    let (mut done, mut shown, mut said) = (0u64, 0, Instant::now());
    let mut sent = async |bytes: u64| {
        done += bytes;
        let now = sent_share(done, total);
        if worth_saying(now, shown, said.elapsed()) {
            (shown, said) = (now, Instant::now());
            progress(now).await;
        }
    };
    for name in names {
        for dir in parents(name) {
            if made.insert(dir) {
                afc.mk_dir(format!("{remote}/{dir}")).await.ok();
            }
        }
        upload(afc, &app.join(name), &format!("{remote}/{name}"), &mut sent).await?;
    }
    Ok(())
}

/// The share of the step's 100 that reading the app before sending takes.
const SCANNED: u64 = 10;

/// How far sending has got, from `SCANNED` to the 50 it reaches before the device installs.
fn sent_share(done: u64, total: u64) -> i32 {
    (SCANNED + done.min(total) * (50 - SCANNED) / total.max(1)) as i32
}

/// A step as the share goes up, and once a minute while it stays: a fortieth of a big game can take longer over slow
/// Wi-Fi than an install may go without a word before it's given up as stuck.
fn worth_saying(now: i32, shown: i32, since: Duration) -> bool {
    now != shown || since >= Duration::from_secs(60)
}

async fn run_install<F: Progress<S>, S: Future<Output = ()> + Send>(
    link: &DeviceLink,
    package: &str,
    options: &[(&str, Value)],
    progress: F,
) -> Result<(), Error> {
    let mut dict = plist::Dictionary::new();
    dict.insert("PackageType".into(), Value::from("Developer"));
    for (key, value) in options {
        dict.insert(key.to_string(), value.clone());
    }
    let mut ic = link.installation_proxy().await?;
    ic.install_with_callback(
        package.to_string(),
        Some(Value::Dictionary(dict)),
        move |(percent, _): (u64, ())| {
            let mut progress = progress.clone();
            async move { progress(50 + percent as i32 / 2).await }
        },
        (),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sending climbs with the bytes sent, never past its share, whatever the file sizes.
    #[test]
    fn sending_climbs_with_every_piece() {
        let piece = 8 << 20;
        let total = 1_200_000_000u64;
        let shares: Vec<i32> = (1..=total.div_ceil(piece))
            .map(|n| sent_share(n * piece, total))
            .collect();
        assert!(shares.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*shares.last().unwrap(), 50);
        assert!(
            shares.iter().filter(|&&s| s < 50).count() > 100,
            "many steps on the way, not one at the end"
        );
        assert_eq!(sent_share(0, 0), SCANNED as i32);
    }

    /// 20 GB at 0.4 MB/s, a piece every 20 seconds: 21 minutes between two shares, but never over a minute unsaid.
    #[test]
    fn a_slow_send_still_says_it_goes_on() {
        let (piece, total, each) = (8u64 << 20, 20_000_000_000u64, Duration::from_secs(20));
        let (mut shown, mut quiet, mut longest) = (0, Duration::ZERO, Duration::ZERO);
        for n in 1..=total.div_ceil(piece) {
            quiet += each;
            longest = longest.max(quiet);
            let now = sent_share(n * piece, total);
            if worth_saying(now, shown, quiet) {
                (shown, quiet) = (now, Duration::ZERO);
            }
        }
        assert_eq!(longest, Duration::from_secs(60));
    }

    fn files(list: &[(&str, u64, &str)]) -> Files {
        list.iter()
            .map(|(name, size, hash)| (name.to_string(), (*size, hash.to_string())))
            .collect()
    }

    #[test]
    fn only_what_changed_counts_towards_the_limit() {
        let old = files(&[
            ("Info.plist", 1_000, "a"),
            ("App", 50_000_000, "b"),
            ("big.pak", 900_000_000, "c"),
            ("gone", 5, "d"),
        ]);
        let new = files(&[
            ("Info.plist", 1_000, "a"),
            ("App", 52_000_000, "B"),
            ("big.pak", 900_000_000, "c"),
            ("new.png", 10, "e"),
        ]);
        // Info.plist always goes; the unchanged 900 MB doesn't.
        assert_eq!(changes_size(&new, &old), 1_000 + 52_000_000 + 10);
    }
}
