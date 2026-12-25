//! The way to the device where the deployment runs Tailscale itself: a sidecar's SOCKS5 proxy or the Kubernetes
//! operator's egress Services. Nothing here knows a Tailscale user or node. The network's rules say what the server
//! may reach, and the pairing and the device's own identity prove what answered, on every connection.
use super::{
    ABSENT, Result,
    network::{Network, device_address},
};
use idevice::ReadWrite;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{net::TcpStream, time::timeout};

pub const MISCONFIGURED: &str = "the server's network settings are missing, invalid or in conflict";
pub const MANAGED: &str = "the deployment manages Tailscale, so there is nothing to link";
pub const UNAVAILABLE: &str = "the deployment's Tailscale proxy or Service is not available";

const START: Duration = Duration::from_secs(10);

/// Whether a Service's name may lead there: not to this machine or its link, where no egress proxy is.
fn elsewhere(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    let link_local = match ip {
        IpAddr::V4(ip) => ip.is_link_local() || ip.is_broadcast(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    };
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || link_local)
}

/// The one device this run may reach, and only through what the operator chose.
pub enum Route {
    Socks5 { proxy: SocketAddr, address: IpAddr },
    Service(Vec<IpAddr>),
}

impl Route {
    pub async fn open(network: Network, address: IpAddr) -> Result<Self> {
        if !device_address(address) {
            return Err(ABSENT);
        }
        match network {
            Network::Socks5(proxy) => {
                // Looking for the device's port hides why a connection failed. Find out now if there is no proxy.
                let there = timeout(START, TcpStream::connect(proxy)).await;
                there.map_err(|_| UNAVAILABLE)?.map_err(|_| UNAVAILABLE)?;
                Ok(Self::Socks5 { proxy, address })
            }
            Network::Services(services) => {
                let name = services.get(&address).ok_or(ABSENT)?;
                let found = timeout(START, tokio::net::lookup_host((name.as_str(), 0))).await;
                let found = found.map_err(|_| UNAVAILABLE)?.map_err(|_| UNAVAILABLE)?;
                let found: Vec<_> = found.map(|at| at.ip()).collect();
                if found.is_empty() || !found.iter().all(|ip| elsewhere(*ip)) {
                    return Err(UNAVAILABLE);
                }
                Ok(Self::Service(found))
            }
        }
    }

    pub async fn connect(&self, port: u16) -> Result<Box<dyn ReadWrite>> {
        const FAILED: &str = "tailnet connection failed";
        Ok(match self {
            Self::Socks5 { proxy, address } => {
                let target = SocketAddr::new(*address, port);
                let stream = tokio_socks::tcp::Socks5Stream::connect(*proxy, target).await;
                Box::new(stream.map_err(|_| FAILED)?.into_inner())
            }
            Self::Service(found) => {
                let found: Vec<_> = found.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
                let stream = TcpStream::connect(&found[..]).await;
                Box::new(stream.map_err(|_| FAILED)?)
            }
        })
    }
}

#[cfg(test)]
pub(in super::super) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const TV: &str = "100.90.0.10";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_service_never_leads_back_to_this_machine() {
        for bad in [
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "::",
            "169.254.169.254",
            "::ffff:127.0.0.1",
            "fe80::1",
            "224.0.0.1",
        ] {
            assert!(!elsewhere(ip(bad)), "{bad}");
        }
        assert!(elsewhere(ip("10.42.0.7")) && elsewhere(ip("fd00::7")));
    }

    /// A SOCKS5 proxy that notes each target it is asked for. It answers `reply`, and echoes after a 0.
    pub async fn proxy(
        listener: TcpListener,
        reply: u8,
        asked: &std::cell::RefCell<Vec<SocketAddr>>,
    ) {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut hello = [0; 3];
            // The look for a proxy connects and says nothing.
            if socket.read_exact(&mut hello).await.is_err() {
                continue;
            }
            assert_eq!(hello, [5, 1, 0]); // no password
            socket.write_all(&[5, 0]).await.unwrap();
            let mut request = [0; 10];
            socket.read_exact(&mut request).await.unwrap();
            assert_eq!(request[..4], [5, 1, 0, 1]); // connect, to an IPv4 address and never a name
            let to: [u8; 4] = request[4..8].try_into().unwrap();
            let port = u16::from_be_bytes([request[8], request[9]]);
            asked.borrow_mut().push((to, port).into());
            let answer = [5, reply, 0, 1, 0, 0, 0, 0, 0, 0];
            socket.write_all(&answer).await.unwrap();
            if reply == 0 {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                socket.write_all(&byte).await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn the_proxy_is_asked_for_the_device_alone() {
        for reply in [0, 1, 5] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let network = Network::Socks5(listener.local_addr().unwrap());
            let asked = std::cell::RefCell::new(Vec::new());
            let work = async {
                let route = Route::open(network, ip(TV)).await.unwrap();
                let stream = route.connect(49152).await;
                assert_eq!(stream.is_ok(), reply == 0);
                if let Ok(mut stream) = stream {
                    stream.write_all(b"x").await.unwrap();
                    assert_eq!(stream.read_u8().await.unwrap(), b'x');
                }
            };
            tokio::select! {
                () = work => (),
                () = proxy(listener, reply, &asked) => (),
            }
            assert_eq!(*asked.borrow(), [SocketAddr::new(ip(TV), 49152)]);
        }
    }

    #[tokio::test]
    async fn nothing_is_tried_without_the_proxy_the_service_or_a_device_address() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let open = async |network, address| Route::open(network, ip(address)).await.err();
        for address in ["100.100.100.100", "192.0.2.1", "127.0.0.1"] {
            assert_eq!(open(Network::Socks5(at), address).await, Some(ABSENT));
        }
        drop(listener);
        assert_eq!(open(Network::Socks5(at), TV).await, Some(UNAVAILABLE));

        let map = |name: &str| Network::Services([(ip(TV), name.to_owned())].into());
        assert_eq!(open(map("sidelight-tv"), "100.90.0.11").await, Some(ABSENT));
        // A name every machine knows without asking a server, and it leads to the machine itself.
        assert_eq!(open(map("localhost"), TV).await, Some(UNAVAILABLE));
    }

    #[tokio::test]
    async fn a_service_is_reached_at_the_addresses_it_resolved_to() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let route = Route::Service(vec![ip("127.0.0.1")]);
        assert!(route.connect(port).await.is_ok());
        listener.accept().await.unwrap();
        drop(listener);
        assert!(route.connect(port).await.is_err());
    }
}
