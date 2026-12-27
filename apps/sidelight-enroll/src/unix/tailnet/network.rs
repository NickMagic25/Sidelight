//! The operator's choice of network, from the environment. The server includes this file too, so the two can't read
//! the settings differently: it uses nothing but std, serde and serde_json.
use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, SocketAddr},
};

const NETWORK: &str = "SIDELIGHT_NETWORK";
const SOCKS5: &str = "SIDELIGHT_TAILSCALE_SOCKS5";
const SERVICES: &str = "SIDELIGHT_TAILSCALE_SERVICES";

/// A setting is missing, invalid or in conflict with another. It holds no value, so it can be logged.
#[derive(Debug, PartialEq)]
pub struct Invalid;

/// What the operator chose to carry the device's traffic.
#[derive(Debug, PartialEq)]
pub enum Network {
    Socks5(SocketAddr),
    Services(HashMap<IpAddr, String>),
}

impl Network {
    /// None: Sidelight's own node. A setting that makes no sense is an error, so that node never starts by surprise.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, Invalid> {
        let external = match get(NETWORK).as_deref() {
            None | Some("embedded") => false,
            Some("external") => true,
            Some(_) => return Err(Invalid),
        };
        match (external, get(SOCKS5), get(SERVICES)) {
            (false, None, None) => Ok(None),
            (true, Some(proxy), None) => {
                let proxy: SocketAddr = proxy.parse().map_err(|_| Invalid)?;
                if !proxy.ip().is_loopback() || proxy.port() == 0 {
                    return Err(Invalid);
                }
                Ok(Some(Self::Socks5(proxy)))
            }
            (true, None, Some(services)) => {
                let Once(services) = serde_json::from_str(&services).map_err(|_| Invalid)?;
                if services.is_empty()
                    || !services
                        .iter()
                        .all(|(a, s)| device_address(*a) && service(s))
                {
                    return Err(Invalid);
                }
                Ok(Some(Self::Services(services)))
            }
            _ => Err(Invalid),
        }
    }

    /// As this process was started. Text that isn't UTF-8 is no valid setting, and must not pass for an absent one.
    pub fn current() -> Result<Option<Self>, Invalid> {
        Self::read(|name| Some(std::env::var_os(name)?.to_string_lossy().into_owned()))
    }
}

/// The Services by address, each address and each Service once. A plain map would keep the last and say nothing.
struct Once(HashMap<IpAddr, String>);

impl<'de> Deserialize<'de> for Once {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Pairs;
        impl<'de> Visitor<'de> for Pairs {
            type Value = Once;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("Services by address")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut pairs: A) -> Result<Once, A::Error> {
                let mut found = HashMap::new();
                while let Some((address, name)) = pairs.next_entry::<IpAddr, String>()? {
                    if found.values().any(|n| *n == name) || found.insert(address, name).is_some() {
                        return Err(A::Error::custom("named twice"));
                    }
                }
                Ok(Once(found))
            }
        }
        from.deserialize_map(Pairs)
    }
}

/// An address Tailscale gives to devices, so not its DNS service's.
pub fn device_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            matches!(ip.octets(), [100, 64..=127, _, _]) && ip.octets() != [100, 100, 100, 100]
        }
        IpAddr::V6(ip) => {
            matches!(ip.segments(), [0xfd7a, 0x115c, 0xa1e0, ..])
                && ip.segments() != [0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53]
        }
    }
}

/// A Service's name alone. It starts with a letter: resolvers read `123` and `0x7f000001` as addresses.
fn service(name: &str) -> bool {
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.bytes().all(|c| plain(c) || c == b'-')
        && !name.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const TV: &str = "100.90.0.10";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn read(set: &[(&str, &str)]) -> Result<Option<Network>, Invalid> {
        Network::read(|name| {
            let (_, value) = set.iter().find(|(n, _)| *n == name)?;
            Some((*value).to_owned())
        })
    }

    #[test]
    fn one_transport_is_chosen_and_nothing_is_guessed() {
        let socks = (SOCKS5, "127.0.0.1:1055");
        let services = (SERVICES, r#"{"100.90.0.10":"sidelight-tv"}"#);
        let external = (NETWORK, "external");
        assert_eq!(read(&[]), Ok(None));
        assert_eq!(read(&[(NETWORK, "embedded")]), Ok(None));
        let proxy = Network::Socks5("127.0.0.1:1055".parse().unwrap());
        assert_eq!(read(&[external, socks]), Ok(Some(proxy)));
        let map = Network::Services([(ip(TV), "sidelight-tv".into())].into());
        assert_eq!(read(&[external, services]), Ok(Some(map)));
        for bad in [
            &[external][..],
            &[external, socks, services],
            &[external, socks, (SERVICES, "")],
            &[socks],
            &[services],
            &[(NETWORK, "embedded"), socks],
            &[(NETWORK, ""), socks],
            &[(NETWORK, "")],
            &[(NETWORK, "External"), socks],
            &[(NETWORK, "\u{fffd}")],
        ] {
            assert_eq!(read(bad), Err(Invalid), "{bad:?}");
        }
    }

    #[test]
    fn only_a_loopback_proxy_and_plain_service_names_are_taken() {
        let external = (NETWORK, "external");
        assert!(read(&[external, (SOCKS5, "[::1]:1055")]).is_ok());
        for proxy in [
            "",
            "127.0.0.1",
            "127.0.0.1:0",
            "0.0.0.0:1055",
            "192.0.2.1:1055",
            "100.90.0.10:1055",
            "localhost:1055",
            "socks5://127.0.0.1:1055",
            "user:password@127.0.0.1:1055",
        ] {
            let set = [external, (SOCKS5, proxy)];
            assert_eq!(read(&set), Err(Invalid), "{proxy}");
        }
        let long = "a".repeat(64);
        for name in [
            "",
            "Sidelight-tv",
            "sidelight_tv",
            "sidelight-tv-",
            "-tv",
            "tv.other-namespace",
            "tv.",
            "tv:80",
            "123",
            "0x7f000001",
            "100.90.0.10",
            &long,
        ] {
            let map = serde_json::json!({ TV: name }).to_string();
            let set = [external, (SERVICES, map.as_str())];
            assert_eq!(read(&set), Err(Invalid), "{name}");
        }
        for map in [
            "",
            "{}",
            "[]",
            r#"{"192.0.2.1":"tv"}"#,
            r#"{"100.100.100.100":"tv"}"#,
            r#"{"tv":"tv"}"#,
            r#"{"100.90.0.10":7}"#,
            r#"{"100.90.0.10":"tv","192.0.2.1":"other"}"#,
            r#"{"100.90.0.10":"tv","100.90.0.10":"other"}"#,
            r#"{"fd7a:115c:a1e0::1":"tv","fd7a:115c:a1e0:0::1":"other"}"#,
            r#"{"100.90.0.10":"tv","100.90.0.11":"tv"}"#,
        ] {
            let set = [external, (SERVICES, map)];
            assert_eq!(read(&set), Err(Invalid), "{map}");
        }
    }

    #[test]
    fn only_addresses_of_devices_are_taken() {
        for good in [
            "100.64.0.1",
            TV,
            "100.127.255.254",
            "fd7a:115c:a1e0::10",
            "fd7a:115c:a1e0:1::53",
        ] {
            assert!(device_address(ip(good)), "{good}");
        }
        for bad in [
            "100.100.100.100",
            "fd7a:115c:a1e0::53",
            "100.63.255.255",
            "100.128.0.1",
            "127.0.0.1",
            "192.0.2.1",
            "::1",
            "::ffff:100.90.0.10",
            "fd7a:115c:a1e1::1",
        ] {
            assert!(!device_address(ip(bad)), "{bad}");
        }
    }
}
