//! A phone reached through its tunnel, played at the tunnel's far end: its assertion agent, one connection at a time.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use idevice::rsd::{RsdHandshake, RsdService};
use idevice::tcp::packets::{Ipv4Packet, ProtocolNumber, TcpFlags, TcpPacket};
use plist::{Dictionary, Value};
use sidelight_core::DeviceName;
use tokio::io::{AsyncWriteExt, DuplexStream};

use crate::Device;
use crate::remote::TunnelLink;

const COMPUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
const PHONE: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 2);
const AGENT: u16 = 700;

/// Assertions asked for, those whose connection is still open, and how many more it closes as soon as they're given.
#[derive(Default)]
struct Heard {
    closes: AtomicUsize,
    asked: AtomicUsize,
    held: AtomicUsize,
}

fn framed(message: Dictionary) -> Vec<u8> {
    let mut body = Vec::new();
    Value::Dictionary(message).to_writer_xml(&mut body).unwrap();
    [(body.len() as u32).to_be_bytes().as_slice(), &body].concat()
}

/// What the agent says to `asked`: the tunnel's check-in first, as every service there wants, then an assertion.
fn answer(asked: &Dictionary, heard: &Heard) -> Vec<u8> {
    let says = |what: &str| framed(Dictionary::from_iter([("Request", what)]));
    if asked.get("Request") == Some(&"RSDCheckin".into()) {
        return [says("RSDCheckin"), says("StartService")].concat();
    }
    assert_eq!(asked["CommandKey"], "CommandCreateAssertion".into());
    heard.asked.fetch_add(1, SeqCst);
    heard.held.fetch_add(1, SeqCst);
    framed(Dictionary::new())
}

async fn far_end(mut link: DuplexStream, heard: Arc<Heard>) {
    // By the computer's port: what's said next, what's heard next, and what's heard but not yet whole.
    let mut open: HashMap<u16, (u32, u32, Vec<u8>)> = HashMap::new();
    while let Ok(packet) = Ipv4Packet::from_reader(&mut link, &None).await {
        let tcp = TcpPacket::parse(&packet.payload).unwrap();
        let (port, starts, ends) = (tcp.source_port, tcp.flags.syn, tcp.flags.fin);
        if starts {
            open.insert(port, (1, tcp.sequence_number + 1, Vec::new()));
        }
        let Some((say, hear, waiting)) = open.get_mut(&port) else {
            continue;
        };
        let (mut said, before) = (Vec::new(), heard.asked.load(SeqCst));
        if tcp.sequence_number == *hear && !starts {
            *hear += tcp.payload.len() as u32 + u32::from(ends);
            waiting.extend(&tcp.payload);
            while let Some((length, rest)) = waiting.split_first_chunk() {
                let Some(body) = rest.get(..u32::from_be_bytes(*length) as usize) else {
                    break;
                };
                said.extend(answer(&plist::from_bytes(body).unwrap(), &heard));
                waiting.drain(..4 + body.len());
            }
        }
        let fewer = |left: usize| left.checked_sub(1);
        let closes = heard.asked.load(SeqCst) > before
            && heard.closes.try_update(SeqCst, SeqCst, fewer).is_ok();
        if starts || ends || !tcp.payload.is_empty() {
            let flags = TcpFlags {
                syn: starts,
                fin: closes,
                ack: true,
                ..Default::default()
            };
            let (from, to) = (PHONE.into(), COMPUTER.into());
            let first = *say - u32::from(starts);
            let reply = TcpPacket::create(
                from,
                to,
                AGENT,
                port,
                first,
                *hear,
                flags,
                60_000,
                &[],
                &said,
            );
            *say += said.len() as u32;
            let reply = Ipv4Packet::create(PHONE, COMPUTER, ProtocolNumber::Tcp, 64, &reply);
            link.write_all(&reply).await.unwrap();
        }
        if ends || closes || tcp.flags.rst {
            open.remove(&port);
            heard.held.fetch_sub(1, SeqCst);
        }
    }
}

/// A phone paired by a code, reached, whose tunnel offers `agent` as its assertion agent: another phone each time.
fn reached(agent: &str) -> (Device, Arc<Heard>) {
    static PHONES: AtomicUsize = AtomicUsize::new(0);
    tunnel_to(&format!("U{}", PHONES.fetch_add(1, SeqCst)), agent)
}

fn tunnel_to(udid: &str, agent: &str) -> (Device, Arc<Heard>) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let heard = Arc::new(Heard::default());
    tokio::spawn(far_end(theirs, heard.clone()));
    let adapter =
        idevice::tcp::adapter::Adapter::new(Box::new(ours), COMPUTER.into(), PHONE.into());
    let service = RsdService {
        entitlement: String::new(),
        port: AGENT,
        uses_remote_xpc: false,
        features: None,
        service_version: None,
    };
    let services = RsdHandshake {
        services: [(agent.to_owned(), service)].into(),
        protocol_version: 1,
        properties: Default::default(),
        uuid: String::new(),
    };
    let tunnel = TunnelLink::new(adapter.to_async_handle(), services);
    let name = DeviceName::from("Phone".to_owned());
    let phone = Device::coded(name, udid.into(), (false, false), Some(tunnel));
    (phone, heard)
}

async fn comes_to(count: &AtomicUsize, wanted: usize) -> bool {
    let is = async {
        while count.load(SeqCst) != wanted {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), is)
        .await
        .is_ok()
}

#[tokio::test]
async fn a_phone_by_a_code_is_asked_to_stay_awake_through_its_tunnel() {
    let (phone, heard) = reached("com.apple.mobile.assertion_agent.shim.remote");
    let asking = phone.kept_awake_task();
    assert!(comes_to(&heard.held, 1).await, "nothing asked");
    asking.abort();
    assert!(comes_to(&heard.held, 0).await, "still held once let go");
}

/// Whatever it says of staying awake, the work goes ahead.
#[tokio::test]
async fn a_phone_that_cannot_be_kept_awake_is_worked_on_all_the_same() {
    let (phone, heard) = reached("another.service");
    let kept = tokio::time::timeout(Duration::from_secs(12), phone.kept_awake()).await;
    assert!(kept.expect("given up soon").is_ok());
    assert_eq!(heard.asked.load(SeqCst), 0);
}

/// As one that has only just woken does.
#[tokio::test]
async fn a_phone_that_drops_the_first_is_asked_again() {
    let (phone, heard) = reached("com.apple.mobile.assertion_agent.shim.remote");
    heard.closes.store(1, SeqCst);
    let way = crate::link::DeviceLink::Tunnel(phone.tunnel.clone().unwrap());
    let quick = super::Pace {
        second: Duration::from_millis(300),
        settled: Duration::from_millis(600),
        ..super::PACE
    };
    let kept = super::Keeper::default();
    let kept = kept.hold(1, way, quick, Duration::from_millis(100)).await;
    assert!(kept.is_ok(), "given up after {:?}", heard.asked);
    assert!(comes_to(&heard.held, 1).await);
}

/// Everything working on it at once shares one: held by the second asker once the first lets go.
#[tokio::test]
async fn one_phone_is_asked_once_for_everything_working_on_it() {
    let (phone, heard) = reached("com.apple.mobile.assertion_agent.shim.remote");
    let again = phone.clone();
    let (one, two) = tokio::join!(phone.kept_awake(), again.kept_awake());
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_eq!(heard.asked.load(SeqCst), 2, "the first and its replacement");
    drop(one);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(heard.held.load(SeqCst), 1);
    drop(two);
    assert!(comes_to(&heard.held, 0).await);
}

/// Each job on it has a tunnel of its own: one that starts late is ready as soon as the first, and isn't let go with it.
#[tokio::test]
async fn a_later_tunnel_starts_from_what_another_has_waited() {
    const AGENT: &str = "com.apple.mobile.assertion_agent.shim.remote";
    let (page, _) = tunnel_to("TWICE", AGENT);
    let (install, heard) = tunnel_to("TWICE", AGENT);
    let started = tokio::time::Instant::now();
    let page = page.kept_awake_task();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let _kept = install.kept_awake().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(15), "waited afresh");
    drop(page.await);
    // Its own first, and the one that takes its place.
    let own = async {
        while (heard.asked.load(SeqCst), heard.held.load(SeqCst)) != (2, 1) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(12), own)
        .await
        .expect("never kept awake by its own");
}
