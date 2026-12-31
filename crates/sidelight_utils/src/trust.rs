//! Whether a phone on the cable trusts this computer, and the watch that asks it to once it's plugged in. Windows raises
//! the "Trust This Computer?" box only through iTunes, so Sidelight raises it there; macOS and Linux's usbmuxd raise it
//! themselves, so there it only waits (never a second box over theirs).

use std::time::Duration;

use idevice::lockdown::LockdownClient;
use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdDevice};
use idevice::{IdeviceError, IdeviceService};

use crate::device::{INSTALLATION_LABEL, ThroughService, ask_service, service_devices};
use crate::{Device, Error, on_cable};

mod pairing;

/// What a phone on the cable makes of this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// It accepts this computer's pairing record.
    Trusted,
    /// This computer has no pairing record for it.
    Missing,
    /// It no longer accepts the record (its trust settings were reset).
    Forgotten,
}

/// What the watch tells the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    Trusted,
    /// Waiting for Trust to be tapped (the phone may be locked, or not asking).
    Waiting,
    /// Don't Trust was tapped: the phone asks again only once plugged in again.
    Refused,
}

/// This computer raises the Trust box itself.
pub const RAISES: bool = cfg!(windows);
/// How often the watch looks again.
const EVERY: Duration = Duration::from_secs(2);
/// Failed looks in a row before the watch slows down.
const FAILS: u32 = 30;
/// Then how often it looks.
const SLOW: Duration = Duration::from_secs(30);

impl Device {
    fn cable(&self) -> Result<&UsbmuxdDevice, Error> {
        self.usbmuxd_device
            .as_ref()
            .filter(|_| on_cable(self))
            .ok_or_else(|| Error::Other("Device is not connected via USB".into()))
    }

    /// Whether the phone trusts this computer (cable only: over Wi-Fi a phone is listed only once paired).
    pub async fn trust(&self) -> Result<Trust, Error> {
        let cable = self.cable()?;
        let addr = crate::usbmuxd();
        let kept = async { addr.connect(0).await?.get_pair_record(&self.udid).await };
        let record = match ask_service(kept).await {
            Err(IdeviceError::UnexpectedResponse(why)) if why.contains("PairRecordData") => {
                return Ok(Trust::Missing);
            }
            record => record?,
        };
        let way = ThroughService::new(addr, cable, INSTALLATION_LABEL);
        let mut lockdown = LockdownClient::connect(&way).await?;
        match lockdown.start_session(&record).await {
            Ok(()) => Ok(Trust::Trusted),
            Err(IdeviceError::InvalidHostID) => Ok(Trust::Forgotten),
            Err(e) => Err(e.into()),
        }
    }

    /// Raises the Trust box and keeps the pairing record the phone gives, once it's answered. Cable only: over Wi-Fi
    /// the phone refuses ("prohibited"). `made` holds the certificates from one try to the next.
    async fn pair(&self, made: &mut Option<pairing::Certificates>) -> Result<(), Error> {
        let cable = self.cable()?;
        let addr = crate::usbmuxd();
        let mut usbmuxd = ask_service(addr.connect(0)).await?;
        let way = ThroughService::new(addr, cable, INSTALLATION_LABEL);
        let mut lockdown = LockdownClient::connect(&way).await?;
        let host_id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let buid = ask_service(usbmuxd.get_buid()).await?;
        let mut record = pairing::pair(&mut lockdown, made, host_id, buid).await?;
        record.udid = Some(self.udid.clone());
        ask_service(usbmuxd.save_pair_record(&self.udid, record.serialize()?)).await?;
        Ok(())
    }
}

/// The phone is still on the device service under the same number. A service too slow to answer doesn't say it left.
async fn still_listed(service: &UsbmuxdAddr, device: &Device) -> bool {
    match service_devices(service).await {
        Ok(all) => among(&all, device),
        Err(IdeviceError::Socket(e)) => e.kind() == std::io::ErrorKind::TimedOut,
        Err(_) => false,
    }
}

/// A service that has started again may give its number to another phone.
fn among(all: &[UsbmuxdDevice], device: &Device) -> bool {
    all.iter()
        .any(|d| d.device_id == device.device_id && d.udid == device.udid)
}

/// Watches a phone just plugged in until it trusts this computer, refuses, or is unplugged; `report` hears each change.
pub async fn watch(device: &Device, mut report: impl FnMut(Seen)) {
    let mut last = None;
    let mut tell = |seen| {
        if last.replace(seen) != Some(seen) {
            report(seen);
        }
    };
    let (mut fails, mut made) = (0, None);
    let service = crate::usbmuxd();
    while still_listed(&service, device).await {
        let seen = match device.trust().await {
            Ok(Trust::Trusted) => Ok(Seen::Trusted),
            Ok(_) if RAISES => {
                tell(Seen::Waiting);
                answered(device.pair(&mut made).await)
            }
            Ok(_) => Ok(Seen::Waiting),
            Err(e) => Err(e),
        };
        match seen {
            Ok(Seen::Waiting) => {
                fails = 0;
                tell(Seen::Waiting);
            }
            Ok(seen) => return tell(seen),
            Err(e) => {
                log::debug!("Trust of {}: {e}", device.shown_name());
                fails += 1;
                if fails >= FAILS {
                    log::warn!(
                        "Trust of {}: no answer, looking every 30 seconds",
                        device.shown_name()
                    );
                    break;
                }
            }
        }
        tokio::time::sleep(EVERY).await;
    }
    while still_listed(&service, device).await {
        if let Ok(Trust::Trusted) = device.trust().await {
            return tell(Seen::Trusted);
        }
        tokio::time::sleep(SLOW).await;
    }
}

/// What the phone's answer to the Trust box means.
fn answered(answer: Result<(), Error>) -> Result<Seen, Error> {
    match answer {
        Ok(()) => Ok(Seen::Trusted),
        Err(Error::Idevice(IdeviceError::UserDeniedPairing)) => Ok(Seen::Refused),
        // Locked: the box shows once it's unlocked.
        Err(Error::Idevice(IdeviceError::PasswordProtected)) => Ok(Seen::Waiting),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use idevice::{provider::IdeviceProvider, usbmuxd::Connection};

    fn device(connection: Connection) -> Device {
        Device {
            name: "iPhone".into(),
            udid: "00008150-001A2B3C4D5E6F70".into(),
            device_id: 1,
            usbmuxd_device: Some(UsbmuxdDevice {
                connection_type: connection,
                udid: "00008150-001A2B3C4D5E6F70".into(),
                device_id: 1,
            }),
            tunnel: None,
            is_mac: false,
            tablet: false,
            apple_tv: false,
            system: None,
            wifi_pairing: None,
            coded: false,
        }
    }

    #[test]
    fn answers_mean_trusted_refused_or_waiting() {
        assert_eq!(answered(Ok(())).ok(), Some(Seen::Trusted));
        let said = |e| answered(Err(Error::Idevice(e))).ok();
        assert_eq!(said(IdeviceError::UserDeniedPairing), Some(Seen::Refused));
        assert_eq!(said(IdeviceError::PasswordProtected), Some(Seen::Waiting));
        assert_eq!(said(IdeviceError::GetProhibited), None);
    }

    /// A service that takes the connection and never answers: every question to it ends, and the phone hasn't left. One
    /// that has gone took its phones with it.
    #[tokio::test(start_paused = true)]
    async fn a_silent_service_is_given_up_on_but_keeps_its_phones() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let service = UsbmuxdAddr::TcpSocket(silent.local_addr().unwrap());
        let phone = device(Connection::Usb);
        let way = ThroughService::new(service.clone(), phone.cable().unwrap(), "test");
        let late =
            |e| matches!(e, IdeviceError::Socket(e) if e.kind() == std::io::ErrorKind::TimedOut);
        assert!(way.connect(1).await.is_err_and(late));
        assert!(way.get_pairing_file().await.is_err_and(late));
        assert!(still_listed(&service, &phone).await);
        // Hangs up at once: some systems never say that nobody is at an address.
        let closing = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stopped = UsbmuxdAddr::TcpSocket(closing.local_addr().unwrap());
        tokio::spawn(async move { while closing.accept().await.is_ok() {} });
        tokio::time::resume();
        assert!(!still_listed(&stopped, &phone).await);
    }

    #[test]
    fn another_phone_under_the_same_number_isnt_the_one_watched() {
        let phone = device(Connection::Usb);
        let mut listed = phone.usbmuxd_device.clone().unwrap();
        assert!(among(std::slice::from_ref(&listed), &phone));
        listed.udid = "00008150-0000000000000001".into();
        assert!(!among(&[listed], &phone));
    }

    #[test]
    fn pairs_only_over_the_cable() {
        let wifi = device(Connection::Network("192.168.1.20".parse().unwrap()));
        assert!(wifi.cable().is_err());
        assert!(device(Connection::Usb).cable().is_ok());
    }

    #[test]
    fn only_windows_raises_the_box() {
        assert_eq!(RAISES, cfg!(windows));
    }
}
