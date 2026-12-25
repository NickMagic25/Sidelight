//! Use only a server-owned pairing and the helper's tailnet route.
use super::{Result, state, tailnet::Route};
use idevice::remote_pairing::RpPairingFile;
use sidelight_utils::{Error, link::DeviceLink, remote};
use std::{net::IpAddr, path::Path, time::Duration};

const TEST_BUNDLE: &str = "org.sidelight.enrollment-check";
pub(super) const REFUSED: &str = "Device refused the server pairing";
pub(super) const NO_IDENTITY: &str = "missing independent device identity";
pub(super) const ANOTHER: &str = "the remote device does not match the enrolled device";
pub(super) const UNCONFIRMED: &str = "transport unconfirmed, result inconclusive";
const SERVICE_TIME: Duration = Duration::from_secs(10);

pub(super) fn identity(expected: &str, reported: Option<&str>) -> Result<()> {
    let id = reported
        .filter(|s| state::valid_device(s))
        .ok_or(NO_IDENTITY)?;
    if !state::valid_device(expected)
        || !id
            .replace('-', "")
            .eq_ignore_ascii_case(&expected.replace('-', ""))
    {
        return Err(ANOTHER);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Service {
    Install,
    Files,
    Profiles,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::Install => "installation proxy",
            Self::Files => "file service",
            Self::Profiles => "profile service",
        }
    }

    async fn open(self, link: &DeviceLink) -> Result<()> {
        const UNAVAILABLE: &str = "service did not open";
        match self {
            Self::Install => {
                let mut client = link.installation_proxy().await.map_err(|_| UNAVAILABLE)?;
                // An absent test app is fine. No browse or unfiltered request.
                let reply = client
                    .get_apps(Some("User"), Some(vec![TEST_BUNDLE.into()]))
                    .await
                    .map_err(|_| "test bundle lookup failed")?;
                if reply.keys().any(|id| id != TEST_BUNDLE) {
                    return Err("unexpected bundle response");
                }
            }
            Self::Files => {
                link.afc().await.map_err(|_| UNAVAILABLE)?;
            }
            Self::Profiles => {
                link.misagent().await.map_err(|_| UNAVAILABLE)?;
            }
        }
        Ok(())
    }
}

const SERVICES: [Service; 3] = [Service::Install, Service::Files, Service::Profiles];

fn skipped(from: usize) {
    for service in &SERVICES[from..] {
        eprintln!("{}: not attempted", service.name());
    }
}

async fn services(
    expected: &str,
    reported: Option<&str>,
    mut route: impl AsyncFnMut() -> Result<&'static str>,
    mut open: impl AsyncFnMut(Service) -> Result<()>,
) -> Result<()> {
    identity(expected, reported).inspect_err(|_| skipped(0))?;
    println!("Device identity matched the USB enrollment.");
    for (index, service) in SERVICES.into_iter().enumerate() {
        let name = service.name();
        let transport = route().await.inspect_err(|_| {
            eprintln!("Route check failed before {name}.");
            skipped(index);
        })?;
        println!("Route before {name}: {transport}");
        match tokio::time::timeout(SERVICE_TIME, open(service)).await {
            Ok(Ok(())) => println!("{name}: open"),
            Ok(Err(reason)) => {
                eprintln!("{name}: failed");
                skipped(index + 1);
                return Err(reason);
            }
            Err(_) => {
                eprintln!("{name}: timed out");
                skipped(index + 1);
                return Err("service unavailable");
            }
        }
    }
    Ok(())
}

fn tunnel_failure(stage: remote::TunnelStage, error: &Error) -> &'static str {
    use remote::TunnelStage::*;
    match (stage, error) {
        (Connect, _) => "Device connection failed after discovery",
        (Authenticate, Error::PairingRefused) => REFUSED,
        (Authenticate, _) => "could not verify the server pairing",
        (Tunnel, _) => "authenticated but could not open the tunnel",
        (Discovery, _) => "tunnel opened but remote service discovery failed",
    }
}

pub(super) async fn handshake(
    route: &Route,
    pairing: &mut RpPairingFile,
) -> Result<remote::TunnelLink> {
    let connect = |port| async move {
        route
            .connect(port)
            .await
            .map_err(|e| Error::Other(e.into()))
    };
    let door = remote::find_door(connect, None).await;
    println!("Route after endpoint search: {}", route.check().await?);
    let door = door.ok_or("Device pairing endpoint unreachable over Tailscale")?;
    println!("Remote pairing endpoint reachable.");
    let mut stage = remote::TunnelStage::Connect;
    let tunnel = remote::open_tunnel_with_progress(connect, door, pairing, |next| {
        stage = next;
        match next {
            remote::TunnelStage::Tunnel => println!("Server pairing accepted."),
            remote::TunnelStage::Discovery => println!("Remote tunnel opened."),
            _ => (),
        }
    })
    .await;
    if let Some(reason) = route.failure() {
        return Err(reason);
    }
    let tunnel = tunnel.map_err(|error| tunnel_failure(stage, &error))?;
    println!("Remote service discovery succeeded.");
    Ok(tunnel)
}

/// The device's own identity. `Device::away` would take our own id as input. Only the handshake is independent.
pub(super) async fn reported(tunnel: &remote::TunnelLink) -> Option<String> {
    let open = tunnel.0.lock().await;
    let id = open.1.properties.get("UniqueDeviceID")?.as_string()?;
    Some(id.to_owned())
}

async fn probe(route: &Route, expected: &str, mut pairing: RpPairingFile) -> Result<()> {
    let tunnel = handshake(route, &mut pairing)
        .await
        .inspect_err(|_| skipped(0))?;
    let reported = reported(&tunnel).await;
    let link = DeviceLink::Tunnel(tunnel);
    services(
        expected,
        reported.as_deref(),
        async || route.check().await,
        async |service| service.open(&link).await,
    )
    .await?;
    let transport = route.check().await?;
    println!("Tailscale route reported after checks: {transport}");
    if transport == "unknown" {
        return Err(UNCONFIRMED);
    }
    Ok(())
}

pub(super) async fn check(
    dir: &Path,
    address: IpAddr,
    expected: &str,
    pairing: RpPairingFile,
) -> Result<()> {
    let route = Route::open(dir, address)
        .await
        .inspect_err(|_| skipped(0))?;
    println!("Approved server and distinct same-owner untagged peer verified.");
    let result = probe(&route, expected, pairing).await;
    let stopped = route.stop().await;
    result.and(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00000000-1111111111111111";

    #[test]
    fn only_the_optional_separator_and_hex_case_may_differ() {
        assert!(identity(ID, Some("000000001111111111111111")).is_ok());
        assert!(identity(ID, Some("0000000-01111111111111111")).is_err());
        assert!(
            identity(
                "00000000-111111111111111a",
                Some("00000000111111111111111A")
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn never_touch_a_service_until_identity_matches() {
        for id in [None, Some(""), Some("00000000-2222222222222222")] {
            assert!(
                services(
                    ID,
                    id,
                    async || Ok("direct"),
                    async |_| panic!("opened a service")
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn services_stop_at_the_first_failure() {
        let all = [Service::Install, Service::Files, Service::Profiles];
        for fail in 0..=3 {
            let mut calls = Vec::new();
            let result = services(
                ID,
                Some(ID),
                async || Ok("direct"),
                async |service| {
                    calls.push(service);
                    if calls.len() == fail + 1 {
                        Err("failed")
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
            assert_eq!(calls, all[..(fail + 1).min(3)]);
            assert_eq!(result.is_ok(), fail == 3);
        }
    }

    #[test]
    fn discovery_failure_after_authentication_has_its_own_stage() {
        let error = Error::Other("sensitive details".into());
        assert_eq!(
            tunnel_failure(remote::TunnelStage::Discovery, &error),
            "tunnel opened but remote service discovery failed"
        );
        assert_eq!(
            tunnel_failure(remote::TunnelStage::Authenticate, &Error::PairingRefused),
            "Device refused the server pairing"
        );
    }

    #[tokio::test]
    async fn lost_route_after_lookup_never_attempts_files_or_profiles() {
        let mut checks = [Ok("direct"), Err("peer disappeared")].into_iter();
        let mut calls = Vec::new();
        let result = services(
            ID,
            Some(ID),
            async || checks.next().unwrap(),
            async |service| {
                calls.push(service);
                Ok(())
            },
        )
        .await;
        assert_eq!(result, Err("peer disappeared"));
        assert_eq!(calls, [Service::Install]);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_service_times_out() {
        let result = services(
            ID,
            Some(ID),
            async || Ok("direct"),
            async |service| {
                assert_eq!(service, Service::Install);
                std::future::pending().await
            },
        )
        .await;
        assert!(result.is_err());
    }
}
