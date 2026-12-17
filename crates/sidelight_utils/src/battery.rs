//! Whether an iPhone or iPad is on charge: GitHub updates install only then.

use idevice::IdeviceService;
use idevice::lockdown::LockdownClient;
use plist::Value;

use crate::device::{INSTALLATION_LABEL, NOT_CONNECTED};
use crate::{Device, Error};

const DOMAIN: &str = "com.apple.mobile.battery";
/// A full battery on its charger says `BatteryIsCharging` false: on power counts.
const KEYS: [&str; 2] = ["ExternalConnected", "BatteryIsCharging"];

fn charging_value(answer: Option<Value>) -> Option<bool> {
    let domain = answer?.into_dictionary()?;
    let said: Vec<bool> = KEYS
        .iter()
        .filter_map(|key| domain.get(key)?.as_boolean())
        .collect();
    (!said.is_empty()).then(|| said.contains(&true))
}

impl Device {
    /// `None` for an Apple TV or this Mac; an error if it can't be read.
    pub async fn charging(&self) -> Result<Option<bool>, Error> {
        if self.is_mac || self.apple_tv {
            return Ok(None);
        }
        let provider = self.lockdown(INSTALLATION_LABEL, NOT_CONNECTED)?;
        let record = self.pair_record().await?;
        let mut lockdown = LockdownClient::connect(&*provider).await?;
        lockdown.start_session(&record).await?;
        let answer = lockdown.get_value(None, Some(DOMAIN)).await.ok();
        charging_value(answer)
            .map(Some)
            .ok_or_else(|| Error::Other("the device didn't say whether it's charging".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(pairs: &[(&str, bool)]) -> Option<Value> {
        let mut d = plist::Dictionary::new();
        for (key, on) in pairs {
            d.insert((*key).into(), Value::Boolean(*on));
        }
        Some(Value::Dictionary(d))
    }

    #[test]
    fn on_power_read() {
        let full = domain(&[("BatteryIsCharging", false), ("ExternalConnected", true)]);
        assert_eq!(charging_value(full), Some(true));
        let charging = domain(&[("BatteryIsCharging", true), ("ExternalConnected", true)]);
        assert_eq!(charging_value(charging), Some(true));
        let unplugged = domain(&[("BatteryIsCharging", false), ("ExternalConnected", false)]);
        assert_eq!(charging_value(unplugged), Some(false));
        assert_eq!(charging_value(domain(&[])), None);
        assert_eq!(charging_value(None), None);
        assert_eq!(charging_value(Some(Value::String("yes".into()))), None);
    }

    /// Run by hand: `--ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn charging_on_real_devices() {
        let devices = crate::device::usbmuxd()
            .connect(0)
            .await
            .unwrap()
            .get_devices()
            .await
            .unwrap();
        for found in devices.into_iter().filter(|d| !crate::left_out(d)) {
            let way = format!("{:?}", found.connection_type);
            let device = Device::new(found).await;
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(20), device.charging()).await;
            println!("{} ({way}): {read:?}", device.name);
        }
    }
}
