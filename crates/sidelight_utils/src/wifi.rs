//! The phone's own "find me over Wi-Fi" setting: Finder's "Show this iPhone when on Wi-Fi", iTunes' Wi-Fi sync. While
//! it's on, every computer the phone trusts finds it on the same Wi-Fi (the device menu's Wi-Fi entry).
//!
//! On Windows and Linux Sidelight finds phones on Wi-Fi itself (`follow`): Apple's service on Windows loses them, and
//! Linux's lists none (without-the-cable.md).

use std::sync::Arc;
use std::time::Duration;
use std::{fmt, io};

use idevice::lockdown::LockdownClient;
use idevice::pairing_file::PairingFile;
use idevice::{IdeviceError, IdeviceService};
use plist::Value;
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::device::{INSTALLATION_LABEL, NOT_CONNECTED};
use crate::{Device, Error};

#[cfg(any(windows, target_os = "linux"))]
mod arp;
mod ask;
pub(crate) mod awake;
#[cfg(any(windows, target_os = "linux"))]
mod follow;
#[cfg(target_os = "macos")]
mod listed_again;
#[cfg(any(windows, target_os = "linux"))]
mod reach;

#[cfg(any(windows, target_os = "linux"))]
pub use follow::{WifiEvent, app_lock_name, follow_wifi_phones, on_wifi_named, on_wifi_now};
#[cfg(target_os = "macos")]
pub use listed_again::{keep_listed, listed_again};
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use reach::OnWifi;

/// Tries before a phone is left longer: one just back can answer a second or two before it's in reach.
const AT_ONCE: u32 = 3;
const LONGEST: Duration = Duration::from_secs(60);

/// The tries after one more, and when to try again: after a `look`, then twice as long each time.
fn rested(tried: Option<&(u32, Instant)>, look: Duration) -> (u32, Instant) {
    let tries = tried.map_or(0, |(tries, _)| *tries);
    let rest = look
        .saturating_mul(1 << tries.saturating_sub(AT_ONCE - 1).min(6))
        .min(LONGEST);
    (tries + 1, Instant::now() + rest)
}

const DOMAIN: &str = "com.apple.mobile.wireless_lockdown";
const KEY: &str = "EnableWifiConnections";

/// This computer's pairing with a phone Sidelight found on Wi-Fi itself. Never printed: it holds the private key.
#[derive(Clone)]
pub struct KeptPairing {
    pub pairing: Arc<PairingFile>,
    /// The phone's heartbeat, answered while any copy is kept.
    #[cfg(any(windows, target_os = "linux"))]
    _beating: Option<Arc<reach::Beating>>,
    /// What keeps it awake while Sidelight works on it.
    #[cfg(any(windows, target_os = "linux"))]
    keeper: Arc<awake::Keeper>,
}

/// Keeps a phone awake until dropped (`Device::kept_awake`).
#[must_use = "the phone is kept awake only while this is kept"]
#[derive(Default)]
pub struct KeptAwake {
    _awake: Option<Arc<awake::Awake>>,
}

impl fmt::Debug for KeptPairing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("KeptPairing")
    }
}

impl Device {
    /// `kept_awake`, asked on the runtime that keeps phones awake, so aborting the handle lets go at once whatever
    /// runtime the caller is on.
    pub fn kept_awake_task(&self) -> tokio::task::JoinHandle<Result<KeptAwake, Error>> {
        let device = self.clone();
        awake::spawn(async move { device.kept_awake().await })
    }

    /// Keeps the phone awake while Sidelight works on it, if Sidelight found it on Wi-Fi itself (locked, it dozes and
    /// drops every connection), waiting up to 10 minutes for it to wake. One paired by a code is asked through its
    /// tunnel, and worked on whatever it answers.
    pub async fn kept_awake(&self) -> Result<KeptAwake, Error> {
        if let (true, Some(tunnel)) = (self.phone_by_code(), &self.tunnel) {
            let way = crate::link::DeviceLink::Tunnel(tunnel.clone());
            let awake = tunnel
                .1
                .hold(self.device_id, way, awake::PACE, awake::TUNNEL_WAIT);
            let awake = awake.await;
            if awake.is_err() {
                log::info!("The device wasn't kept awake: locked, it may close a long install");
            }
            return Ok(KeptAwake { _awake: awake.ok() });
        }
        #[cfg(any(windows, target_os = "linux"))]
        if let (Some(kept), Some(device)) = (&self.wifi_pairing, &self.usbmuxd_device)
            && let idevice::usbmuxd::Connection::Network(_) = device.connection_type
        {
            let way = self.link(INSTALLATION_LABEL)?;
            let awake = kept
                .keeper
                .hold(self.device_id, way, awake::PACE, awake::WAKE_WAIT);
            return Ok(KeptAwake {
                _awake: Some(awake.await?),
            });
        }
        Ok(KeptAwake::default())
    }

    /// Switches the setting on if it's off, with this computer's pairing; true if it had to.
    pub async fn show_on_wifi(&self) -> Result<bool, Error> {
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_CONNECTED)?;
        let record = self.pair_record().await?;
        let mut lockdown = LockdownClient::connect(&*provider).await?;
        lockdown.start_session(&record).await?;
        if is_on(lockdown.get_value(Some(KEY), Some(DOMAIN)).await)? {
            return Ok(false);
        }
        lockdown.set_value(KEY, true.into(), Some(DOMAIN)).await?;
        match is_on(lockdown.get_value(Some(KEY), Some(DOMAIN)).await)? {
            true => Ok(true),
            false => Err(Error::Other(
                "the device kept its Wi-Fi connections off".into(),
            )),
        }
    }
}

/// Lets go of a device that stops answering, or it's waited on for good: after 20 s of quiet and four unanswered probes,
/// or in under 3 s for a heartbeat, which tells when the phone leaves.
pub(crate) fn notice_when_gone(stream: &TcpStream, tells_leaving: bool) -> io::Result<()> {
    let (quiet, apart, probes) = match tells_leaving {
        true => (1_000, 500, 2),
        false => (20_000, 5_000, 4),
    };
    let socket = socket2::SockRef::from(stream);
    // Linux retries data not taken for minutes, and counts the gap in whole seconds
    #[cfg(target_os = "linux")]
    socket.set_tcp_user_timeout(Some(Duration::from_millis(quiet + apart * probes as u64)))?;
    #[cfg(target_os = "linux")]
    let apart = apart.max(1_000);
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_millis(quiet))
        .with_interval(Duration::from_millis(apart))
        .with_retries(probes);
    socket.set_tcp_keepalive(&keepalive)
}

/// A phone that never had the setting answers with no value: that's off.
fn is_on(answer: Result<Value, IdeviceError>) -> Result<bool, Error> {
    match answer {
        Ok(value) => Ok(value.as_boolean() == Some(true)),
        Err(IdeviceError::UnexpectedResponse(why)) if why.contains("missing Value") => Ok(false),
        Err(IdeviceError::UnknownErrorType(why)) if why.contains("MissingValue") => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_true_is_on() {
        assert!(is_on(Ok(Value::Boolean(true))).unwrap());
        assert!(!is_on(Ok(Value::Boolean(false))).unwrap());
        assert!(!is_on(Ok(Value::String("true".into()))).unwrap());
    }

    #[test]
    fn no_value_is_off_but_a_locked_phone_is_an_error() {
        let missing = IdeviceError::UnexpectedResponse("missing Value in GetValue response".into());
        assert!(!is_on(Err(missing)).unwrap());
        assert!(!is_on(Err(IdeviceError::UnknownErrorType("MissingValue".into()))).unwrap());
        assert!(is_on(Err(IdeviceError::DeviceLocked)).is_err());
    }
}
