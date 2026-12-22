//! Whether an app is in use on an iPhone or iPad: App Updates never installs over one (installing closes it).
//!
//! iOS 27 no longer lists running programs (`os_trace_relay`'s PidList closes the connection), so the device's log is
//! read for a few seconds instead: an app in use writes to it all the time, a closed or paused one doesn't. An app
//! open but doing nothing at all may not write either.

use std::time::Duration;

use idevice::Idevice;
use plist::{Dictionary, Value};
use tokio::time::{Instant, timeout, timeout_at};

use crate::device::INSTALLATION_LABEL;
use crate::{Device, Error};

/// How long the log is read. An app in use usually shows in under a second.
const LISTEN: Duration = Duration::from_secs(8);
/// The whole check, connecting included: a device that stops answering can't hold the updater.
const LIMIT: Duration = Duration::from_secs(20);
/// A log entry's program path follows a fixed header (pymobiledevice3's `_SyslogRecordHeader`, idevice's reader).
const PATH_AT: usize = 129;
const LARGEST_ENTRY: usize = 1 << 20;

/// The end of the app's own program path, `/<Name>.app/<program>`: its extensions (`.appex`, widgets) don't count.
fn program_end(info: &Dictionary) -> Option<String> {
    let folder = std::path::Path::new(info.get("Path")?.as_string()?).file_name()?;
    let program = info.get("CFBundleExecutable")?.as_string()?;
    Some(format!("/{}/{program}", folder.to_string_lossy()))
}

/// The program path of one log entry, if it holds one.
fn path_of(entry: &[u8]) -> Option<&[u8]> {
    let rest = entry.get(PATH_AT..)?;
    Some(&rest[..rest.iter().position(|b| *b == 0)?])
}

fn unreadable(what: &str) -> Error {
    Error::Other(format!("the device's log {what}"))
}

/// One entry of the stream: `0x02`, its length (little-endian), the entry.
async fn next_entry(log: &mut Idevice) -> Result<Vec<u8>, Error> {
    let head = log.read_raw(5).await?;
    let size = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if head[0] != 2 || size > LARGEST_ENTRY {
        return Err(unreadable("sent something unexpected"));
    }
    Ok(log.read_raw(size).await?)
}

impl Device {
    /// Whether `bundle_id`'s app wrote to the device's log within a few seconds; `None` for an Apple TV or this Mac,
    /// or when it isn't installed. An error if the log can't be read, or said nothing (another program reading it).
    pub async fn app_in_use(&self, bundle_id: &str) -> Result<Option<bool>, Error> {
        if self.is_mac || self.apple_tv {
            return Ok(None);
        }
        let Some(info) = self.installed_info(bundle_id).await? else {
            return Ok(None);
        };
        let end = program_end(&info).ok_or_else(|| unreadable("has no program for the app"))?;
        let read = timeout(LIMIT, self.listen_for(end.as_bytes())).await;
        read.map_err(|_| unreadable("stopped answering"))?.map(Some)
    }

    /// Reads the log for `LISTEN`: true as soon as an entry comes from a program ending in `end`.
    async fn listen_for(&self, end: &[u8]) -> Result<bool, Error> {
        let mut relay = self.link(INSTALLATION_LABEL)?.os_trace().await?;
        let log = &mut relay.idevice;
        let ask = Dictionary::from_iter([
            ("Request".to_string(), Value::from("StartActivity")),
            ("Pid".to_string(), Value::from(-1)),
            ("MessageFilter".to_string(), Value::from(65_535)),
            ("StreamFlags".to_string(), Value::from(60)),
        ]);
        let mut sent = Vec::new();
        Value::Dictionary(ask)
            .to_writer_binary(&mut sent)
            .map_err(|e| Error::Other(e.to_string()))?;
        log.send_raw(&(sent.len() as u32).to_be_bytes()).await?;
        log.send_raw(&sent).await?;
        // One byte, then the answer as a plist with its length (big-endian) in front.
        let head = log.read_raw(5).await?;
        let size = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if size > LARGEST_ENTRY {
            return Err(unreadable("sent something unexpected"));
        }
        let answer: Dictionary = plist::from_bytes(&log.read_raw(size).await?)
            .map_err(|_| unreadable("sent something unexpected"))?;
        if answer.get("Status").and_then(Value::as_string) != Some("RequestSuccessful") {
            return Err(unreadable("wasn't opened"));
        }
        let until = Instant::now() + LISTEN;
        let mut entries = 0;
        while let Ok(entry) = timeout_at(until, next_entry(log)).await {
            if path_of(&entry?).is_some_and(|path| path.ends_with(end)) {
                return Ok(true);
            }
            entries += 1;
        }
        match entries {
            0 => Err(unreadable("said nothing")),
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_app_s_own_program_counts() {
        let info = Dictionary::from_iter([
            (
                "Path".to_string(),
                Value::from("/private/var/containers/Bundle/Application/AB12/Tiny.app"),
            ),
            ("CFBundleExecutable".to_string(), Value::from("Tiny")),
        ]);
        let end = program_end(&info).unwrap();
        assert!("/var/containers/Bundle/Application/AB12/Tiny.app/Tiny".ends_with(&end));
        let widget = "/var/containers/Bundle/Application/AB12/Tiny.app/PlugIns/W.appex/Tiny";
        assert!(!widget.ends_with(&end));
        assert!(!"/usr/libexec/Tiny".ends_with(&end));
        assert_eq!(program_end(&Dictionary::new()), None);
    }

    /// The path is read with every length checked: a short or odd entry gives none, never a crash.
    #[test]
    fn a_log_entry_s_path() {
        let mut entry = vec![7u8; PATH_AT];
        entry.extend_from_slice(b"/usr/libexec/backboardd\0libsystem\0");
        assert_eq!(path_of(&entry), Some(&b"/usr/libexec/backboardd"[..]));
        assert_eq!(path_of(&entry[..PATH_AT + 4]), None, "no end to the path");
        assert_eq!(path_of(&entry[..10]), None);
        assert_eq!(path_of(&[]), None);
    }

    /// Run by hand: `SIDELIGHT_PROBE=<device name or UDID> SIDELIGHT_PROBE_APP=<bundle id> ... --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn in_use_on_a_real_device() {
        let (only, id) = (
            std::env::var("SIDELIGHT_PROBE").unwrap(),
            std::env::var("SIDELIGHT_PROBE_APP").unwrap(),
        );
        let usbmuxd = crate::device::usbmuxd().connect(0).await;
        let mut device = None;
        for found in usbmuxd.unwrap().get_devices().await.unwrap() {
            let found = Device::new(found).await;
            if found.shown_name() == only || found.udid == only {
                device = Some(found);
            }
        }
        // On Windows Apple's service doesn't list a phone on Wi-Fi: reach it by UDID the app's own way
        #[cfg(any(windows, target_os = "linux"))]
        let device = match device {
            Some(device) => Some(device),
            None => crate::wifi::on_wifi_named(&only).await,
        };
        let device = device.expect("no device by that name or UDID");
        let started = std::time::Instant::now();
        let used = device.app_in_use(&id).await;
        println!("{id}: {used:?} in {:?}", started.elapsed());
    }
}
