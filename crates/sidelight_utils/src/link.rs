//! One way to a phone's services: lockdown (through usbmuxd, by cable or Wi-Fi sync, or straight to a phone Sidelight
//! found on the same Wi-Fi) or the RemotePairing tunnel.

use idevice::{
    IdeviceService, RsdService, afc::AfcClient, house_arrest::HouseArrestClient,
    installation_proxy::InstallationProxyClient, lockdown::LockdownClient,
    misagent::MisagentClient, os_trace_relay::OsTraceRelayClient, provider::IdeviceProvider,
    springboardservices::SpringBoardServicesClient,
};

use crate::Error;
use crate::remote::TunnelLink;

pub enum DeviceLink {
    Lockdown(Box<dyn IdeviceProvider>),
    Tunnel(TunnelLink),
}

macro_rules! service {
    ($name:ident, $client:ty) => {
        pub async fn $name(&self) -> Result<$client, Error> {
            Ok(match self {
                DeviceLink::Lockdown(provider) => <$client>::connect(provider.as_ref()).await?,
                DeviceLink::Tunnel(tunnel) => {
                    let mut open = tunnel.0.lock().await;
                    let (handle, services) = &mut *open;
                    <$client>::connect_rsd(handle, services).await?
                }
            })
        }
    };
}

impl DeviceLink {
    service!(misagent, MisagentClient);
    service!(installation_proxy, InstallationProxyClient);
    service!(afc, AfcClient);
    service!(house_arrest, HouseArrestClient);
    service!(springboard, SpringBoardServicesClient);
    service!(os_trace, OsTraceRelayClient);
    service!(lockdown, LockdownClient);
    service!(assertion_agent, crate::wifi::awake::Agent);
}
