//! Asking the network which phones offer Wi-Fi sync, as a program without Bonjour may: one question sent to the mDNS
//! group from an ordinary port, which every phone answers straight back to that port (RFC 6762's "legacy unicast",
//! about 0.1 s on an iPhone and an iPad). Windows' firewall lets those answers in on any network, with no rule, as
//! replies to Sidelight's own question; listening on mDNS's own port, as Bonjour does, needs a rule.
//!
//! Linux's firewalls (ufw, firewalld) drop direct answers to a question sent to the group, so there it goes from mDNS's
//! own port, shared with Avahi, and the phones answer to the group, which those firewalls let in.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use futures::StreamExt;
use tokio::net::UdpSocket;

/// The mDNS group and port.
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
/// What a phone with the setting on offers.
const WIFI_SYNC: [&str; 3] = ["_apple-mobdev2", "_tcp", "local"];
const PTR: u16 = 12;
const SRV: u16 = 33;
const A: u16 = 1;
/// How long an offer lasts, as a phone gives it: one quoted back for at least half that is taken as known.
const OFFER_LIFE: u32 = 4500;

/// A phone offering Wi-Fi sync: its Wi-Fi address (as its pairing holds it), where it is, and the answer it gave.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub mac: String,
    pub address: IpAddr,
    pub answer: Answer,
}

/// The answer a phone gave: its offer's name, under the name asked for. A question quoting it back as already known
/// isn't answered by that phone (RFC 6762's known answers; an iPhone and an iPad stayed quiet so),
/// so the phones already listed needn't answer each question asked for one that's missing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Answer {
    asked: Vec<String>,
    offer: Vec<String>,
}

impl Answer {
    /// The answer offering `offer` under `asked`, each a name in full.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn new(asked: &str, offer: &str) -> Self {
        let labels = |name: &str| {
            let labels = name.split('.').filter(|l| !l.is_empty());
            labels.map(str::to_owned).collect()
        };
        Self {
            asked: labels(asked),
            offer: labels(offer),
        }
    }

    /// Whether both are the same phone's offer, spelt in capitals or not.
    #[cfg(target_os = "macos")]
    pub(crate) fn same_offer(&self, other: &Self) -> bool {
        key(&self.offer) == key(&other.offer)
    }

    /// Whether this answers the question for `name` (as `offered_to` makes it).
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn to(&self, name: &str) -> bool {
        self.asked.join(".").eq_ignore_ascii_case(name)
    }
}

/// The name the phones paired with this computer offer Wi-Fi sync under (`buid`: the computer's, in each pairing), as
/// Apple's device service asks for it: other computers' phones don't answer.
pub(crate) fn offered_to(buid: &str) -> String {
    let tag = adler_from_zero(buid.as_bytes());
    format!("{tag:08x}._sub._apple-mobdev2._tcp.local")
}

/// Adler-32 started from 0 rather than 1, as Apple's service counts it for the name above.
fn adler_from_zero(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (0u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Asks for `names` on every network this computer is on, quoting the `known` answers, and gathers the offers
/// answered within `wait`, or until each Wi-Fi address in `wanted` (if any) has answered.
pub(crate) async fn ask(
    names: &[String],
    wanted: &[&str],
    known: &[Answer],
    wait: Duration,
) -> Vec<Offer> {
    let id = u16::from_be_bytes([uuid::Uuid::new_v4().as_bytes()[0], 0x5d]);
    let question = question(id, names, known);
    let mut askers = Vec::new();
    for own in own_addresses() {
        match asker(own).await {
            Ok(socket) if socket.send_to(&question, GROUP).await.is_ok() => askers.push(socket),
            Ok(_) => {}
            Err(e) => log::debug!("Wi-Fi phones not asked for on one network: {e}"),
        }
    }
    let answers = askers.into_iter().map(|socket| Box::pin(answers(socket)));
    let mut answers = futures::stream::select_all(answers);
    let until = tokio::time::Instant::now() + wait;
    let mut offers: Vec<Offer> = Vec::new();
    while let Ok(Some((reply, from))) = tokio::time::timeout_at(until, answers.next()).await {
        for offer in offers_in(&reply, id, from) {
            if offers.iter().all(|o| o.mac != offer.mac) {
                offers.push(offer);
            }
        }
        if !wanted.is_empty()
            && wanted
                .iter()
                .all(|mac| offers.iter().any(|o| o.mac == *mac))
        {
            break;
        }
    }
    offers
}

/// This computer's IPv4 addresses on the networks it's on (not loopback, nor self-assigned).
pub(crate) fn own_addresses() -> Vec<Ipv4Addr> {
    let mut own: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.is_oper_up() && !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if !ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect();
    own.sort();
    own.dedup();
    own
}

/// A socket on an ordinary port at `own`, sending to the mDNS group on that network.
/// On Linux, mDNS's own port, where it can be shared.
async fn asker(own: Ipv4Addr) -> io::Result<UdpSocket> {
    #[cfg(target_os = "linux")]
    match shared_port(own) {
        Ok(socket) => return Ok(socket),
        Err(e) => log::debug!("Wi-Fi phones asked for from an ordinary port on one network: {e}"),
    }
    let socket = UdpSocket::bind((own, 0)).await?;
    socket2::SockRef::from(&socket).set_multicast_if_v4(&own)?;
    Ok(socket)
}

/// mDNS's own port, shared, hearing the group on `own`'s network only, and not its own questions.
#[cfg(target_os = "linux")]
fn shared_port(own: Ipv4Addr) -> io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_reuse_port(true)?;
    socket.bind(&std::net::SocketAddrV4::new(GROUP.0, GROUP.1).into())?;
    socket.join_multicast_v4(&GROUP.0, &own)?;
    socket.set_multicast_all_v4(false)?;
    socket.set_multicast_if_v4(&own)?;
    socket.set_multicast_loop_v4(false)?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into())
}

/// Each answer that comes to `socket`, with where it came from.
fn answers(socket: UdpSocket) -> impl futures::Stream<Item = (Vec<u8>, IpAddr)> {
    futures::stream::unfold(socket, |socket| async move {
        let mut reply = vec![0; 9000];
        loop {
            match socket.recv_from(&mut reply).await {
                Ok((length, from)) => {
                    reply.truncate(length);
                    return Some(((reply, from.ip()), socket));
                }
                // Windows reports an earlier send's "port unreachable" on the next receive.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(_) => return None,
            }
        }
    })
}

/// The question for the PTR records of `names`, numbered `id`, with the `known` answers quoted.
fn question(id: u16, names: &[String], known: &[Answer]) -> Vec<u8> {
    let asked: Vec<Vec<u8>> = names
        .iter()
        .filter_map(|name| wire_name(name.split('.').filter(|l| !l.is_empty())))
        .collect();
    let quoted: Vec<Vec<u8>> = known.iter().filter_map(|a| record(a, OFFER_LIFE)).collect();
    let mut message = Vec::new();
    for part in [id, 0, asked.len() as u16, quoted.len() as u16, 0, 0] {
        message.extend(part.to_be_bytes());
    }
    for name in asked {
        message.extend(name);
        message.extend(PTR.to_be_bytes());
        message.extend(1u16.to_be_bytes());
    }
    message.extend(quoted.concat());
    message
}

/// `answer` as the PTR record a phone gives, good for `life` seconds; None if it can't be written as names.
fn record(answer: &Answer, life: u32) -> Option<Vec<u8>> {
    let mut record = wire_name(answer.asked.iter().map(String::as_str))?;
    let offer = wire_name(answer.offer.iter().map(String::as_str))?;
    record.extend(PTR.to_be_bytes());
    record.extend(1u16.to_be_bytes());
    record.extend(life.to_be_bytes());
    record.extend((offer.len() as u16).to_be_bytes());
    record.extend(offer);
    Some(record)
}

/// What a phone tells the group of its offer (RFC 6762), good for `life` seconds: 0 is its goodbye as it leaves.
#[cfg(any(target_os = "macos", test))]
fn told(answer: &Answer, life: u32) -> Option<Vec<u8>> {
    let mut message = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    message.extend(record(answer, life)?);
    Some(message)
}

/// Tells Bonjour on this Mac, and nothing else (no hop is allowed, so it never leaves the computer), that a phone gave
/// this `answer`, or that its offer has `ended`, on each network this Mac is on. Bonjour hears only what comes from
/// mDNS's own port.
#[cfg(target_os = "macos")]
pub(crate) async fn tell_here(answer: &Answer, ended: bool) -> io::Result<()> {
    use socket2::{Domain, Socket, Type};
    let life = if ended { 0 } else { OFFER_LIFE };
    let told = told(answer, life).ok_or(io::ErrorKind::InvalidInput)?;
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    socket.set_reuse_address(true)?;
    socket.set_reuse_port(true)?;
    socket.bind(&std::net::SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, GROUP.1).into())?;
    socket.set_multicast_ttl_v4(0)?;
    socket.set_nonblocking(true)?;
    let socket = UdpSocket::from_std(socket.into())?;
    for own in own_addresses() {
        socket2::SockRef::from(&socket).set_multicast_if_v4(&own)?;
        socket.send_to(&told, GROUP).await?;
    }
    Ok(())
}

/// `labels` as a name in a DNS message; None if one is empty or longer than a label may be.
fn wire_name<'a>(labels: impl IntoIterator<Item = &'a str>) -> Option<Vec<u8>> {
    let mut name = Vec::new();
    for label in labels {
        name.push(
            u8::try_from(label.len())
                .ok()
                .filter(|l| (1..=63).contains(l))?,
        );
        name.extend(label.as_bytes());
    }
    name.push(0);
    Some(name)
}

/// The phones' offers in `reply`, an answer to question `id` that came from `from`. The address is the one the phone
/// gives for itself, else `from` (a Bonjour Sleep Proxy answers for a phone asleep, from its own address).
/// A group answer, numbered 0, counts too.
fn offers_in(reply: &[u8], id: u16, from: IpAddr) -> Vec<Offer> {
    let answer = reply
        .get(0..4)
        .is_some_and(|h| (h[0..2] == id.to_be_bytes() || h[0..2] == [0, 0]) && h[2] & 0x80 != 0);
    let Some(records) = answer.then(|| records(reply)).flatten() else {
        return Vec::new();
    };
    let (mut offered, mut hosts, mut addresses) = (Vec::new(), HashMap::new(), HashMap::new());
    for (owner, kind, data) in records {
        match kind {
            PTR => offered.extend(read_name(reply, data).map(|(name, _)| (owner, name))),
            SRV => {
                if let Some((host, _)) = read_name(reply, data + 6) {
                    hosts.insert(key(&owner), key(&host));
                }
            }
            A => {
                if let Some(ip) = reply.get(data..data + 4) {
                    let ip = IpAddr::from([ip[0], ip[1], ip[2], ip[3]]);
                    addresses
                        .entry(key(&owner))
                        .or_insert_with(Vec::new)
                        .push(ip);
                }
            }
            _ => {}
        }
    }
    offered
        .into_iter()
        .filter(|(_, name)| {
            name.len() == 4
                && name[1..]
                    .iter()
                    .zip(WIFI_SYNC)
                    .all(|(l, w)| l.eq_ignore_ascii_case(w))
        })
        .filter_map(|(asked, name)| {
            let (mac, _) = name[0].split_once('@')?;
            let given = hosts.get(&key(&name)).and_then(|host| addresses.get(host));
            let address = match given {
                Some(given) if !given.contains(&from) => given[0],
                _ => from,
            };
            Some(Offer {
                mac: mac.to_ascii_lowercase(),
                address,
                answer: Answer { asked, offer: name },
            })
        })
        .collect()
}

/// A name to look records up by: its labels, joined, in lower case.
fn key(name: &[String]) -> String {
    name.join(".").to_ascii_lowercase()
}

/// Each record in a DNS message (answers, then authority, then additional): its owner, type, and where its data
/// starts. None if the message is cut short.
fn records(message: &[u8]) -> Option<Vec<(Vec<String>, u16, usize)>> {
    let count = |at: usize| {
        Some(u16::from_be_bytes(
            message.get(at..at + 2)?.try_into().ok()?,
        ))
    };
    // Added as usize: three counts of up to 65,535 each can't overflow it.
    let answers = usize::from(count(6)?) + usize::from(count(8)?) + usize::from(count(10)?);
    let questions = count(4)?;
    let mut at = 12;
    for _ in 0..questions {
        at = read_name(message, at)?.1 + 4;
    }
    let mut records = Vec::new();
    for _ in 0..answers {
        let (owner, next) = read_name(message, at)?;
        let kind = count(next)?;
        let length = usize::from(count(next + 8)?);
        records.push((owner, kind, next + 10));
        at = next + 10 + length;
        message.get(..at)?;
    }
    Some(records)
}

/// The name at `at` (following compression pointers) and where what follows it starts. None if the name is cut short
/// or points round in a loop.
fn read_name(message: &[u8], mut at: usize) -> Option<(Vec<String>, usize)> {
    let (mut labels, mut end) = (Vec::new(), None);
    for _ in 0..128 {
        let length = *message.get(at)?;
        match length {
            0 => return Some((labels, end.unwrap_or(at + 1))),
            1..=63 => {
                let label = message.get(at + 1..at + 1 + usize::from(length))?;
                labels.push(String::from_utf8_lossy(label).into_owned());
                at += 1 + usize::from(length);
            }
            0xC0..=0xFF => {
                end.get_or_insert(at + 2);
                at = usize::from(u16::from_be_bytes([length & 0x3F, *message.get(at + 1)?]));
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "02:00:00:00:a6:4c";
    const INSTANCE: &str =
        "02:00:00:00:A6:4C@fe80::ff:fe00:a64c-supportsRP-24._apple-mobdev2._tcp.local";

    #[test]
    fn the_name_asked_for_is_apples_count_of_this_computers_id() {
        // zlib's adler32(b"abc", 0): the same count started from 0.
        assert_eq!(adler_from_zero(b"abc"), 0x024a_0126);
        assert_eq!(offered_to("abc"), "024a0126._sub._apple-mobdev2._tcp.local");
    }

    fn name(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for label in text.split('.') {
            out.push(label.len() as u8);
            out.extend(label.as_bytes());
        }
        out.push(0);
        out
    }

    fn a_record(owner: &[u8], kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = owner.to_vec();
        out.extend(kind.to_be_bytes());
        out.extend([0, 1, 0, 0, 0, 10]);
        out.extend((data.len() as u16).to_be_bytes());
        out.extend(data);
        out
    }

    /// An answer shaped as the iPhone's and iPad's were: the question again, the PTR (its owner a
    /// pointer back to the question's name) and, as additional records, SRV, TXT and the phone's A record.
    fn answer(id: u16, asked: &str, address: [u8; 4]) -> Vec<u8> {
        answer_for(id, asked, INSTANCE, address)
    }

    fn answer_for(id: u16, asked: &str, instance: &str, address: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in [id, 0x8400, 1, 1, 0, 3] {
            out.extend(part.to_be_bytes());
        }
        out.extend(name(asked));
        out.extend([0, 12, 0, 1]);
        out.extend(a_record(&[0xC0, 12], PTR, &name(instance)));
        let mut srv = vec![0, 0, 0, 0, 0xF0, 0x0A];
        srv.extend(name("Phone.local"));
        out.extend(a_record(&name(instance), SRV, &srv));
        out.extend(a_record(&name(instance), 16, b"\x0bsupportsRP=1"));
        out.extend(a_record(&name("phone.local"), A, &address));
        out
    }

    #[test]
    fn an_answer_gives_the_phones_wifi_address_and_where_it_is() {
        let asked = offered_to("BUID");
        let from = IpAddr::from([192, 168, 1, 20]);
        let offers = offers_in(&answer(7, &asked, [192, 168, 1, 20]), 7, from);
        assert_eq!(offers.len(), 1);
        assert_eq!((offers[0].mac.as_str(), offers[0].address), (MAC, from));
        assert_eq!(offers[0].answer, Answer::new(&asked, INSTANCE));
    }

    /// A group answer: numbered 0, with no question in it.
    fn group_answer(asked: &str, address: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in [0u16, 0x8400, 0, 1, 0, 1] {
            out.extend(part.to_be_bytes());
        }
        out.extend(a_record(&name(asked), PTR, &name(INSTANCE)));
        out.extend(a_record(&name("phone.local"), A, &address));
        out
    }

    #[test]
    fn an_answer_to_the_group_is_read_as_well() {
        let asked = offered_to("BUID");
        let from = IpAddr::from([192, 168, 1, 20]);
        let offers = offers_in(&group_answer(&asked, [192, 168, 1, 20]), 0x125d, from);
        assert_eq!(offers.len(), 1);
        assert_eq!((offers[0].mac.as_str(), offers[0].address), (MAC, from));
        assert_eq!(offers[0].answer, Answer::new(&asked, INSTANCE));
    }

    /// Linux: mDNS's port is shared with Avahi holding it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn mdns_port_is_shared_with_bonjour_on_linux() {
        let Some(own) = own_addresses().first().copied() else {
            return; // no network
        };
        let avahi =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
        avahi.set_reuse_address(true).unwrap();
        avahi
            .bind(&std::net::SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 5353).into())
            .expect("held as Avahi holds it");
        let socket = shared_port(own).expect("shared with it");
        assert_eq!(socket.local_addr().unwrap().port(), 5353);
    }

    #[test]
    fn a_sleep_proxy_answering_for_a_phone_gives_the_phones_own_address() {
        let proxy = IpAddr::from([192, 168, 1, 2]);
        let offers = offers_in(&answer(7, &offered_to("BUID"), [192, 168, 1, 20]), 7, proxy);
        assert_eq!(offers[0].address, IpAddr::from([192, 168, 1, 20]));
    }

    #[test]
    fn without_the_phones_own_address_its_where_the_answer_came_from() {
        let mut reply = answer(7, &offered_to("BUID"), [192, 168, 1, 20]);
        reply[11] = 2; // only the SRV and TXT records: the A record left out
        let a = name("phone.local");
        reply.truncate(reply.len() - (a.len() + 10 + 4));
        let from = IpAddr::from([10, 0, 0, 5]);
        assert_eq!(offers_in(&reply, 7, from)[0].address, from);
    }

    #[test]
    fn another_question_answer_or_service_isnt_an_offer() {
        let from = IpAddr::from([192, 168, 1, 20]);
        let reply = answer(7, &offered_to("BUID"), [192, 168, 1, 20]);
        assert!(offers_in(&reply, 8, from).is_empty(), "another question's");
        let mut asked = reply.clone();
        asked[2] = 0; // a question, not an answer
        assert!(offers_in(&asked, 7, from).is_empty());
        let airplay = format!("{MAC}@Phone._airplay._tcp.local");
        let other = answer_for(7, "_airplay._tcp.local", &airplay, [192, 168, 1, 20]);
        assert!(offers_in(&other, 7, from).is_empty(), "another service");
        let no_mac = "Phone._apple-mobdev2._tcp.local";
        let other = answer_for(7, &offered_to("BUID"), no_mac, [192, 168, 1, 20]);
        assert!(offers_in(&other, 7, from).is_empty(), "no Wi-Fi address");
    }

    #[test]
    fn an_answer_cut_short_or_pointing_round_gives_nothing_and_never_panics() {
        let reply = answer(7, &offered_to("BUID"), [192, 168, 1, 20]);
        let from = IpAddr::from([192, 168, 1, 20]);
        for length in 0..reply.len() {
            let offers = offers_in(&reply[..length], 7, from);
            assert!(offers.is_empty(), "cut at {length}");
        }
        let mut looping = reply.clone();
        looping[12] = 0xC0;
        looping[13] = 12; // the question's name points at itself
        assert!(offers_in(&looping, 7, from).is_empty());
        // Record counts as high as they go, which added as u16 would overflow.
        let mut counted = reply.clone();
        counted[6..12].fill(0xFF);
        assert!(offers_in(&counted, 7, from).is_empty());
    }

    #[test]
    fn the_question_asks_for_each_name() {
        let names = [offered_to("BUID"), offered_to("OTHER")];
        let asked = question(9, &names, &[]);
        assert_eq!(&asked[..6], &[0, 9, 0, 0, 0, 2]);
        let (first, next) = read_name(&asked, 12).unwrap();
        assert_eq!(first.join("."), names[0]);
        assert_eq!(&asked[next..next + 4], &[0, 12, 0, 1]);
        let (second, _) = read_name(&asked, next + 4).unwrap();
        assert_eq!(second.join("."), names[1]);
    }

    /// A phone's answer, quoted back as known, goes in the question as that PTR record, lasting as long as the phone's
    /// own (it stays quiet only for at least half); one that can't be written as a name is left out.
    #[test]
    fn known_answers_are_quoted_in_the_question() {
        let names = [offered_to("BUID")];
        let from = IpAddr::from([192, 168, 1, 20]);
        let known = offers_in(&answer(7, &names[0], [192, 168, 1, 20]), 7, from)[0]
            .answer
            .clone();
        let too_long = Answer::new(
            &names[0],
            &format!("{}._apple-mobdev2._tcp.local", "x".repeat(64)),
        );
        let asked = question(9, &names, &[known, too_long]);
        assert_eq!(&asked[..8], &[0, 9, 0, 0, 0, 1, 0, 1]);
        let records = records(&asked).unwrap();
        assert_eq!(records.len(), 1);
        let (owner, kind, data) = &records[0];
        assert_eq!((owner.join("."), *kind), (names[0].clone(), PTR));
        assert_eq!(&asked[data - 6..data - 2], &OFFER_LIFE.to_be_bytes());
        assert_eq!(read_name(&asked, *data).unwrap().0.join("."), INSTANCE);
    }

    #[test]
    fn bonjour_is_told_a_phones_own_answer_or_its_goodbye() {
        let answer = Answer::new(&offered_to("BUID"), INSTANCE);
        for life in [OFFER_LIFE, 0] {
            let told = told(&answer, life).unwrap();
            let offers = offers_in(&told, 0, IpAddr::from([192, 168, 1, 20]));
            assert_eq!(offers[0].answer, answer);
            let data = records(&told).unwrap()[0].2;
            assert_eq!(told[data - 6..data - 2], life.to_be_bytes());
        }
    }
}
