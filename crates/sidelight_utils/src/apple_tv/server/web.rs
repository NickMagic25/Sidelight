//! Discovery and fresh server pairing without any terminal or desktop data.
//! The caller receives opaque choices, never a way to supply a destination.
use super::{PairAs, Result, SEARCH, Waiting, matches_product, package, pair_fresh};
use crate::apple_tv::{PAIRING_PAGE, text, visit};
use sidelight_core::developer::Platform;
use std::cell::Cell;
use std::net::{IpAddr, SocketAddr};

pub const MAX_CHOICES: usize = 32;

pub struct Choice(Waiting);

impl Choice {
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// The pin future is first polled when the TV actually requests its code.
    pub async fn pair(&self, pin: impl Future<Output = String>) -> Result<Vec<u8>> {
        if !local(self.0.address.ip(), &networks()?) {
            return Err("the selected Apple TV has left this network");
        }
        let pin = Cell::new(Some(pin));
        let code = || async {
            match pin.take() {
                Some(answer) => answer.await,
                None => std::future::pending().await,
            }
        };
        let verified = pair_fresh(&self.0, PairAs::Web, code)
            .await
            .map_err(|_| "could not verify the selected TV")?;
        package(&self.0, verified).await
    }
}

type Network = (IpAddr, IpAddr);

#[cfg(target_os = "linux")]
fn networks() -> Result<Vec<Network>> {
    use if_addrs::IfAddr;
    let interfaces = if_addrs::get_if_addrs().map_err(|_| "cannot identify local networks")?;
    Ok(interfaces
        .into_iter()
        .filter(|i| !i.is_loopback() && !i.is_p2p())
        .map(|i| match i.addr {
            IfAddr::V4(a) => (a.ip.into(), a.netmask.into()),
            IfAddr::V6(a) => (a.ip.into(), a.netmask.into()),
        })
        .collect())
}

#[cfg(not(target_os = "linux"))]
fn networks() -> Result<Vec<Network>> {
    Err("web pairing requires the Linux server")
}

fn local(ip: IpAddr, networks: &[Network]) -> bool {
    if networks.iter().any(|(own, _)| *own == ip) {
        return false;
    }
    networks.iter().any(|&(own, mask)| match (ip, own, mask) {
        (IpAddr::V4(ip), IpAddr::V4(own), IpAddr::V4(mask)) => {
            ip.is_private()
                && !mask.is_unspecified()
                && ip & mask == own & mask
                && !(ip & !mask).is_unspecified()
                && ip | mask != std::net::Ipv4Addr::BROADCAST
        }
        (IpAddr::V6(ip), IpAddr::V6(own), IpAddr::V6(mask)) => {
            ip.is_unique_local()
                && ip.segments()[..3] != [0xfd7a, 0x115c, 0xa1e0]
                && !mask.is_unspecified()
                && ip & mask == own & mask
                && !(ip & !mask).is_unspecified()
        }
        _ => false,
    })
}

fn name(raw: &str) -> String {
    // TXT records are untrusted. Never fall back to a service ID or hostname.
    let cleaned: String = raw.chars().filter(|c| {
        !c.is_control() && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    }).take(128).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.contains('@')
        || trimmed.parse::<IpAddr>().is_ok()
        || trimmed.parse::<SocketAddr>().is_ok()
    {
        "Apple TV".into()
    } else {
        trimmed.into()
    }
}

fn offer(
    choices: &mut Vec<Choice>,
    networks: &[Network],
    model: &str,
    label: &str,
    addresses: impl Iterator<Item = IpAddr>,
    port: u16,
) {
    if choices.len() == MAX_CHOICES
        || port < 1024
        || !(matches_product(Platform::Tvos, model) || matches!(model, "AppleTV" | "Apple TV"))
    {
        return;
    }
    let Some(ip) = addresses.filter(|&ip| local(ip, networks)).min() else {
        return;
    };
    if !choices.iter().any(|t| t.0.address.ip() == ip) {
        choices.push(Choice(Waiting {
            name: name(label),
            model: model.into(),
            address: SocketAddr::new(ip, port),
        }));
    }
}

/// Only Apple TVs showing Remote App and Devices on this server's local network.
pub async fn discover() -> Result<Vec<Choice>> {
    if crate::no_real_devices() {
        return Ok(Vec::new());
    }
    let networks = networks()?;
    let mut choices = Vec::new();
    let completed = visit(PAIRING_PAGE, SEARCH, |service| {
        offer(
            &mut choices,
            &networks,
            &text(&service, "model").unwrap_or_default(),
            &text(&service, "name").unwrap_or_default(),
            service.get_addresses().iter().map(|a| a.to_ip_addr()),
            service.get_port(),
        );
        choices.len() == MAX_CHOICES
    })
    .await
    .map_err(|_| "could not discover TVs")?;
    if completed {
        Ok(choices)
    } else {
        Err("discovery was interrupted")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple_tv::server::paired_address;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn lans() -> [Network; 2] {
        [
            (ip("192.168.10.1"), ip("255.255.255.0")),
            (ip("fd00:1234::1"), ip("ffff:ffff:ffff:ffff::")),
        ]
    }

    #[test]
    fn choose_only_other_lan_unicast_hosts() {
        for ok in ["192.168.10.2", "fd00:1234::2"] {
            assert!(local(ip(ok), &lans()));
        }
        for refused in [
            "192.168.10.0",
            "192.168.10.1",
            "192.168.10.255",
            "192.168.11.2",
            "127.0.0.1",
            "0.0.0.0",
            "169.254.169.254",
            "100.64.1.2",
            "224.0.0.251",
            "192.0.2.1",
            "::",
            "::1",
            "ff02::fb",
            "fd00:1234::",
            "fd00:1234::1",
            "fd00:4321::2",
            "fe80::2",
            "fd7a:115c:a1e0::1",
            "::ffff:192.168.10.2",
        ] {
            assert!(!local(ip(refused), &lans()), "{refused}");
        }
        let selected = ip("192.168.10.2");
        let other_interface = "192.0.2.1:49152".parse().unwrap();
        let paired = paired_address(selected, other_interface).unwrap();
        assert_eq!(paired, SocketAddr::new(selected, 49152));
        assert!(paired_address(selected, "192.168.10.2:22".parse().unwrap()).is_err());
    }

    #[test]
    fn only_distinct_advertised_tv_choices_are_retained() {
        let mut choices = Vec::new();
        let addr = ip("192.168.10.3");
        let add = |choices: &mut Vec<Choice>, model, port| {
            offer(choices, &lans(), model, "Room", std::iter::once(addr), port);
        };
        for model in ["", "iPad14,8", "iPhone18,3", "AppleTV14,1extra", "Mac14,1"] {
            add(&mut choices, model, 49152);
        }
        add(&mut choices, "AppleTV14,1", 0);
        add(&mut choices, "AppleTV14,1", 443);
        assert!(choices.is_empty());
        offer(
            &mut choices,
            &lans(),
            "AppleTV14,1",
            "Den",
            [ip("192.0.2.1"), addr].into_iter(),
            49152,
        );
        add(&mut choices, "AppleTV14,1", 49153);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].name(), "Den");
        assert_eq!(choices[0].0.address, SocketAddr::new(addr, 49152));
        for host in 4..100 {
            let addr = [192, 168, 10, host].into();
            offer(
                &mut choices,
                &lans(),
                "AppleTV",
                "Spare",
                std::iter::once(addr),
                50000,
            );
        }
        assert_eq!(choices.len(), 32);
    }

    #[test]
    fn names_are_single_line_bounded_labels_only() {
        assert_eq!(name("  Room\n\u{1b}\u{202e} A 🔎   "), "Room A 🔎");
        assert_eq!(name(&"猫".repeat(130)).chars().count(), 128);
        for bad in [
            "",
            "   ",
            "\u{0}",
            "https://invalid.test/secret",
            "192.168.10.5:8888",
            "owner@example.org",
        ] {
            assert_eq!(name(bad), "Apple TV");
        }
    }
}
