//! The networks this computer is on: which other addresses are at home on them, and which connections a phone there can
//! reach.

use std::net::IpAddr;

use if_addrs::{IfAddr, IfOperStatus, Interface};

/// This computer's address on a network, and the network's mask.
pub(crate) type Network = (IpAddr, IpAddr);

pub(crate) fn network(link: &Interface) -> Network {
    match &link.addr {
        IfAddr::V4(a) => (a.ip.into(), a.netmask.into()),
        IfAddr::V6(a) => (a.ip.into(), a.netmask.into()),
    }
}

/// Whether `ip` is another machine's own address on one of `networks`.
pub(crate) fn local(ip: IpAddr, networks: &[Network]) -> bool {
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

/// Networks made for a virtual machine or a container, by how their names start. A bridge may also be the real one.
const MADE_UP: [&str; 9] = [
    "vEthernet",
    "VirtualBox",
    "VMware",
    "vmnet",
    "bridge",
    "docker",
    "br-",
    "virbr",
    "veth",
];

/// Of this computer's connections, those a phone at home could be on: private IPv4, so not Tailscale's or a VPN's, and
/// a virtual machine's only when there's no other.
pub(crate) fn home(mut links: Vec<Interface>) -> Vec<Interface> {
    links.retain(|link| {
        let private = matches!(&link.addr, IfAddr::V4(a) if a.ip.is_private());
        private && link.oper_status == IfOperStatus::Up && !link.is_p2p
    });
    let real = |link: &Interface| !MADE_UP.iter().any(|name| link.name.starts_with(name));
    if links.iter().any(real) {
        links.retain(real);
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    fn link(name: &str, address: &str) -> Interface {
        Interface {
            name: name.into(),
            addr: IfAddr::V4(if_addrs::Ifv4Addr {
                ip: address.parse().unwrap(),
                netmask: "255.255.255.0".parse().unwrap(),
                prefixlen: 24,
                broadcast: None,
            }),
            index: None,
            oper_status: IfOperStatus::Up,
            is_p2p: false,
            #[cfg(windows)]
            adapter_name: String::new(),
        }
    }

    fn kept(links: Vec<Interface>) -> Vec<String> {
        home(links).into_iter().map(|link| link.name).collect()
    }

    #[test]
    fn tailscale_and_loopback_are_left_out() {
        let mut vpn = link("utun7", "10.8.0.2");
        vpn.is_p2p = true;
        let mut unplugged = link("en5", "192.168.1.6");
        unplugged.oper_status = IfOperStatus::Down;
        let links = vec![
            link("lo0", "127.0.0.1"),
            link("Tailscale", "100.101.102.103"),
            link("en0", "192.168.1.5"),
            link("en7", "169.254.12.9"),
            link("ppp0", "203.0.113.9"),
            vpn,
            unplugged,
        ];
        assert_eq!(kept(links), ["en0"]);
        let ours = if_addrs::get_if_addrs().unwrap();
        assert!(home(ours).iter().all(|link| link.ip().is_ipv4()));
    }

    #[test]
    fn a_virtual_machines_network_gives_way_to_the_real_one() {
        let links = vec![
            link("vEthernet (Default Switch)", "172.28.0.1"),
            link("Wi-Fi", "192.168.1.5"),
            link("docker0", "172.17.0.1"),
        ];
        assert_eq!(kept(links), ["Wi-Fi"]);
    }

    #[test]
    fn a_bridge_that_is_the_only_network_is_kept() {
        assert_eq!(kept(vec![link("br-lan", "192.168.1.5")]), ["br-lan"]);
    }

    #[test]
    fn ethernet_and_wifi_are_both_announced() {
        let links = vec![link("en0", "192.168.1.5"), link("en8", "192.168.1.7")];
        assert_eq!(kept(links), ["en0", "en8"]);
    }
}
