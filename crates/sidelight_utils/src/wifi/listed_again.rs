//! Mac: a phone still on the Wi-Fi that Apple's device service has let go of is listed by it again.
//!
//! The service lists a phone once Bonjour tells it of the phone's offer (`ask`), and files it under the offer's name
//! alone. On the cable a phone makes the same offer over the cable too, and when that one ends the service drops the
//! phone's Wi-Fi entry with it. Bonjour still holds the Wi-Fi's offer, so it has nothing new to say, and the phone
//! stays off the list for an hour or more. So Bonjour on this Mac is told that the offer has ended, as the phone itself
//! tells it on leaving, and then the answer the phone has just given (`ask::tell_here`): that is news to the service.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::time::Duration;

use idevice::usbmuxd::UsbmuxdAddr;
use plist::{Dictionary, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, timeout};

use super::ask::{Answer, Offer, ask, offered_to, tell_here};
use super::rested;
use crate::Error;

/// How often the list is looked at.
const LOOK: Duration = Duration::from_secs(5);
/// How long the answers to a question, a connection to a phone and an answer of the service's are waited for.
const ANSWERS: Duration = Duration::from_secs(1);
/// How long Bonjour is given to let go of an offer that has ended (it takes a second).
const FORGOTTEN: Duration = Duration::from_secs(2);
/// How long the service may take to list a phone again (about 2 s on an iPhone).
const LISTING: Duration = Duration::from_secs(5);
/// The phone's lockdown, which takes a connection only while the phone is awake: one asleep would be dropped again.
const LOCKDOWN: u16 = 62078;

/// The phones the service lists over Wi-Fi: each one's UDID and its offer's name.
type Listed = Vec<(String, String)>;
/// Each phone brought back so far: how many times, and when it may be again if it's missing (`rested`).
type Tried = HashMap<Answer, (u32, Instant)>;

/// Has Apple's device service list again each phone it let go of while on this Wi-Fi, for as long as it's polled.
/// The network is asked only while a phone is missing: one listed over Wi-Fi before, among those `expected` gives, or
/// off the cable and among those `ready` gives (their Wi-Fi setting is on).
pub async fn keep_listed(
    service: UsbmuxdAddr,
    expected: impl Fn() -> BTreeSet<String>,
    ready: impl Fn() -> BTreeSet<String>,
) {
    let (mut missing, mut tried) = (Missing::default(), Tried::new());
    loop {
        if let Ok((name, listed, cabled)) = on_the_list(&service).await
            && missing.any(&listed, expected(), &ready() - &cabled)
        {
            tell_afresh(&name, &listed, &mut tried).await;
        }
        sleep(LOOK).await;
    }
}

/// The same once, for sidelight-cli: whether a phone the service had let go of is listed again.
pub async fn listed_again(service: UsbmuxdAddr) -> bool {
    let Ok((name, listed, _)) = on_the_list(&service).await else {
        return false;
    };
    if tell_afresh(&name, &listed, &mut Tried::new()).await == 0 {
        return false;
    }
    let until = Instant::now() + LISTING;
    while Instant::now() < until {
        sleep(Duration::from_millis(250)).await;
        if on_the_list(&service)
            .await
            .is_ok_and(|(_, now, _)| now.iter().any(|d| !listed.contains(d)))
        {
            return true;
        }
    }
    false
}

/// The phones listed over Wi-Fi since Sidelight opened.
#[derive(Default)]
struct Missing(BTreeSet<String>);

impl Missing {
    /// `unplugged`: those whose Wi-Fi setting is on, and that aren't on the cable.
    fn any(
        &mut self,
        listed: &Listed,
        expected: BTreeSet<String>,
        unplugged: BTreeSet<String>,
    ) -> bool {
        self.0.extend(listed.iter().map(|(udid, _)| udid.clone()));
        let here = |udid: &String| listed.iter().any(|(u, _)| u == udid);
        !self.0.iter().chain(&expected).chain(&unplugged).all(here)
    }
}

/// Has Bonjour hear afresh of each phone awake on this Wi-Fi but not `listed`; how many it told of.
async fn tell_afresh(name: &str, listed: &Listed, tried: &mut Tried) -> usize {
    let known: Vec<_> = listed
        .iter()
        .map(|(_, offer)| Answer::new(name, offer))
        .collect();
    let offers = ask(&[name.to_owned()], &[], &known, ANSWERS).await;
    let mut told = Vec::new();
    for offer in let_go(offers, &known, tried) {
        let lockdown = TcpStream::connect(SocketAddr::new(offer.address, LOCKDOWN));
        if !matches!(timeout(ANSWERS, lockdown).await, Ok(Ok(_))) {
            continue;
        }
        log::info!("A phone on this Wi-Fi isn't on Apple's list, so Bonjour is told of it afresh");
        let rest = rested(tried.get(&offer.answer), LOOK);
        tried.insert(offer.answer.clone(), rest);
        told.push(offer.answer);
    }
    if let Err(e) = afresh(&told).await {
        log::warn!("Bonjour couldn't be told of a phone afresh: {e}");
    }
    told.len()
}

/// Tells Bonjour on this Mac that these offers have ended, then of each again: without that it needn't ask for an hour.
async fn afresh(offers: &[Answer]) -> std::io::Result<()> {
    for ended in [true, false] {
        for offer in offers {
            tell_here(offer, ended).await?;
        }
        if ended && !offers.is_empty() {
            sleep(FORGOTTEN).await;
        }
    }
    Ok(())
}

/// Those of `offers` to bring back: not among the phones listed (`known`: one may answer though its answer was quoted),
/// nor left longer since it was last `tried`.
fn let_go(mut offers: Vec<Offer>, known: &[Answer], tried: &Tried) -> Vec<Offer> {
    offers.retain(|offer| {
        let listed = known.iter().any(|k| k.same_offer(&offer.answer));
        let resting = tried.get(&offer.answer);
        !listed && resting.is_none_or(|(_, at)| *at <= Instant::now())
    });
    offers
}

/// The name this Mac's phones offer Wi-Fi sync under, those the service lists over Wi-Fi, and the UDIDs on the cable.
async fn on_the_list(service: &UsbmuxdAddr) -> Result<(String, Listed, BTreeSet<String>), Error> {
    let asked = async {
        let buid = service.connect(0).await?.get_buid().await?;
        let list = device_list(service).await?;
        Ok((offered_to(&buid), listed_in(&list), cabled_in(&list)))
    };
    timeout(ANSWERS, asked)
        .await
        .map_err(|_| Error::Other("no answer".into()))?
}

/// The service's list as it gives it: idevice's own leaves out the offers' names.
async fn device_list(service: &UsbmuxdAddr) -> Result<Dictionary, Error> {
    let mut body = Vec::new();
    let ask = Dictionary::from_iter([
        ("MessageType", "ListDevices"),
        ("ClientVersionString", "sidelight"),
    ]);
    plist::to_writer_xml(&mut body, &Value::Dictionary(ask))?;
    let mut packet = Vec::new();
    for field in [16 + body.len() as u32, 1, 8, 0] {
        packet.extend(field.to_le_bytes());
    }
    packet.extend(body);
    let mut socket = service.to_socket().await?;
    socket.write_all(&packet).await?;
    let length = socket.read_u32_le().await?;
    let mut answer = Vec::new();
    socket
        .take(u64::from(length).saturating_sub(4))
        .read_to_end(&mut answer)
        .await?;
    Ok(plist::from_bytes(answer.get(12..).unwrap_or_default())?)
}

fn listed_in(list: &Dictionary) -> Listed {
    let one = |about: &Dictionary| {
        let text = |key| about.get(key).and_then(Value::as_string);
        let (udid, offer) = (text("SerialNumber")?, text("EscapedFullServiceName")?);
        // An Apple TV on its pairing page is listed under its address.
        let phone = text("ConnectionType")? == "Network" && !udid.contains(':');
        phone.then(|| (udid.to_owned(), offer.to_owned()))
    };
    entries(list).filter_map(one).collect()
}

fn cabled_in(list: &Dictionary) -> BTreeSet<String> {
    let text = |about: &Dictionary, key| about.get(key)?.as_string().map(str::to_owned);
    entries(list)
        .filter(|about| text(about, "ConnectionType").as_deref() == Some("USB"))
        .filter_map(|about| text(about, "SerialNumber"))
        .collect()
}

/// What the list says of each device.
fn entries(list: &Dictionary) -> impl Iterator<Item = &Dictionary> {
    let entries = list.get("DeviceList").and_then(Value::as_array);
    let entries = entries.into_iter().flatten();
    entries.filter_map(|entry| entry.as_dictionary()?.get("Properties")?.as_dictionary())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    const OFFER: &str =
        "02:00:00:00:a6:4c@fe80::ff:fe00:a64c-supportsRP-26._apple-mobdev2._tcp.local.";

    fn phone(udid: &str) -> (String, String) {
        (udid.into(), OFFER.into())
    }

    fn expected(udids: &[&str]) -> BTreeSet<String> {
        udids.iter().map(|u| u.to_string()).collect()
    }

    fn offer() -> Offer {
        Offer {
            mac: "02:00:00:00:a6:4c".into(),
            address: IpAddr::from([192, 168, 1, 20]),
            answer: Answer::new("tag._sub._apple-mobdev2._tcp.local", OFFER),
        }
    }

    #[test]
    fn the_network_is_asked_only_while_a_phone_is_missing() {
        let mut missing = Missing::default();
        let none = || expected(&[]);
        assert!(!missing.any(&vec![], none(), none()), "no phone known");
        assert!(
            missing.any(&vec![], expected(&["A"]), none()),
            "on Auto Refresh"
        );
        assert!(!missing.any(&vec![phone("A")], expected(&["A"]), none()));
        assert!(!missing.any(&vec![phone("A"), phone("B")], none(), none()));
        assert!(missing.any(&vec![phone("A")], none(), none()), "B was here");
    }

    /// It has had no Wi-Fi entry since Sidelight opened, and no app on Auto Refresh.
    #[test]
    fn a_phone_seen_only_on_the_cable_is_looked_for_once_unplugged() {
        let mut missing = Missing::default();
        let ready = expected(&["A"]);
        let (on, off) = (expected(&["A"]), expected(&[]));
        let mut any = |listed: &Listed, cabled: &BTreeSet<String>| {
            missing.any(listed, expected(&[]), &ready - cabled)
        };
        assert!(!any(&vec![], &on), "nothing is asked while it's plugged in");
        assert!(any(&vec![], &off), "unplugged");
        assert!(!any(&vec![phone("A")], &off), "listed again");
    }

    /// Each for its own reason: one back leaves the other still looked for.
    #[test]
    fn two_phones_missing_for_different_reasons_are_both_looked_for() {
        let mut missing = Missing::default();
        let refreshed = || expected(&["A"]);
        let unplugged = || expected(&["B"]);
        assert!(missing.any(&vec![phone("A")], refreshed(), unplugged()));
        assert!(!missing.any(&vec![phone("A"), phone("B")], refreshed(), unplugged()));
        let mut missing = Missing::default();
        assert!(missing.any(&vec![phone("B")], refreshed(), unplugged()));
    }

    #[test]
    fn only_a_phone_that_isnt_listed_is_brought_back() {
        let known = [Answer::new("x", &OFFER.to_uppercase())];
        assert!(let_go(vec![offer()], &known, &Tried::new()).is_empty());
        assert_eq!(let_go(vec![offer()], &[], &Tried::new()), [offer()]);
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_stays_off_the_list_is_left_longer_each_time() {
        let (mut tried, began, mut at) = (Tried::new(), Instant::now(), Vec::new());
        while began.elapsed() < Duration::from_secs(150) {
            if !let_go(vec![offer()], &[], &tried).is_empty() {
                at.push(began.elapsed().as_secs());
                let rest = rested(tried.get(&offer().answer), LOOK);
                tried.insert(offer().answer, rest);
            }
            sleep(LOOK).await;
        }
        assert_eq!(at, [0, 5, 10, 15, 25, 45, 85, 145]);
    }

    /// As Apple's service gave it on macOS 27.2: a phone on the cable has no offer.
    #[test]
    fn the_phones_listed_over_wifi_are_read_with_their_offers() {
        let entry = |how: &str, udid: &str, offer: Option<&str>| {
            let mut about = Dictionary::new();
            about.insert("ConnectionType".into(), how.into());
            about.insert("SerialNumber".into(), udid.into());
            offer.map(|offer| about.insert("EscapedFullServiceName".into(), offer.into()));
            Value::from(Dictionary::from_iter([("Properties", Value::from(about))]))
        };
        let list = vec![
            entry("USB", "A", None),
            entry("Network", "A", Some(OFFER)),
            entry("Network", "02:00:00:00:00:01", Some("tv")),
        ];
        let list = Dictionary::from_iter([("DeviceList", Value::from(list))]);
        assert_eq!(listed_in(&list), [phone("A")]);
        assert_eq!(cabled_in(&list), expected(&["A"]));
        assert!(listed_in(&Dictionary::new()).is_empty());
    }

    /// Run by hand on a Mac whose list lacks a phone that is on the Wi-Fi: `... --ignored --nocapture brought_back`.
    #[tokio::test]
    #[ignore]
    async fn brought_back_on_this_mac() {
        let service = crate::device::usbmuxd();
        println!(
            "listed over Wi-Fi: {:?}",
            on_the_list(&service).await.unwrap().1
        );
        let began = Instant::now();
        let back = listed_again(service.clone()).await;
        println!("one brought back: {back}, {:?}", began.elapsed());
        println!(
            "listed over Wi-Fi: {:?}",
            on_the_list(&service).await.unwrap().1
        );
    }
}
