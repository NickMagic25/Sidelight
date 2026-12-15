//! Whether a phone is still on this Wi-Fi (docs/without-the-cable.md). Awake it answers a ping; asleep it answers
//! none, but its Wi-Fi still answers an ask for its hardware address (ARP), slowly, until it leaves. Gone 3 s after it
//! was last heard awake, 30 s asleep. An ask holds up traffic to the phone and cancels another program's, so it is
//! made only once nothing, Windows' own record included, has heard the phone for a second.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

/// How often a phone is pinged and Windows' record of it read: each ping on its own rather than after the last.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long a phone goes unheard before its hardware address is asked for too: traffic keeps Windows' record fresher
/// than this, so an install isn't held up. A phone last heard this long after its last answered ping counts as asleep.
const ASK_AFTER: Duration = Duration::from_secs(1);
/// How long one awake goes unheard before it counts as gone; one answering a ping after none for this long has woken.
const UNHEARD: Duration = Duration::from_secs(3);
/// How long one asleep goes unheard before it counts as gone: an asleep iPad's Wi-Fi went up to 12 s between answers
/// (over 15 s once, falling asleep); twice that, for room.
const UNHEARD_ASLEEP: Duration = Duration::from_secs(30);
/// How long after saying it's going to sleep a phone still answering pings counts as awake after all (picked up), and
/// its heartbeat is started again, once a wake: falling asleep, an iPhone answered pings up to 9.5 s after saying so.
const FALLING: Duration = Duration::from_secs(12);
/// How long a phone goes quiet before its being heard again is logged.
const NOTED: Duration = Duration::from_secs(2);

/// What a phone's heartbeat last told its watch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Said {
    /// Whether it has said it's going to sleep since its heartbeat was last answered.
    pub(crate) asleep: bool,
    /// When it was last heard there: a question, or its saying it's going to sleep.
    pub(crate) at: Instant,
}

/// The phone's address, if this computer can ask for its hardware address: IPv4, on the subnet of one of this
/// computer's own connections. Otherwise (through a router, or a stand-in on this computer) its heartbeat tells.
pub(crate) fn on_this_link(address: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V4(ip) = address else {
        return None;
    };
    let within = |own: &if_addrs::Ifv4Addr| {
        let mask = u32::from(own.netmask);
        own.prefixlen > 0 && u32::from(own.ip) & mask == u32::from(ip) & mask
    };
    let own = if_addrs::get_if_addrs().unwrap_or_default();
    let mut connections = own.iter().filter(|i| i.is_oper_up() && !i.is_loopback());
    connections
        .any(|i| matches!(&i.addr, if_addrs::IfAddr::V4(v4) if within(v4)))
        .then_some(ip)
}

/// Returns once phone `device_id`, at `ip`, has gone: unheard by pings, its heartbeat, asks and Windows' record (by
/// the hardware address heard first) for `UNHEARD`, or `UNHEARD_ASLEEP` while asleep (its heartbeat `said` so, or only
/// its Wi-Fi answers). Tells `woke` when it answers pings after none for `UNHEARD`, or still answers them `FALLING`
/// after saying it's going to sleep (once a wake).
pub(crate) async fn until_unheard(
    ip: Ipv4Addr,
    device_id: u32,
    said: watch::Receiver<Said>,
    woke: &Notify,
) {
    let (record, ping, ask) = (
        move || recorded(ip),
        move || echoed(ip),
        move || hardware_address(ip),
    );
    unheard((record, ping, ask), device_id, said, woke).await;
}

/// What came back to a phone's watch.
enum Heard {
    /// Whether a ping was answered.
    Pinged(bool),
    /// The hardware address that answered an ask, if any did.
    Asked(Option<[u8; 6]>),
}

/// `until_unheard`, reading the record with `recorded`, pinging with `ping` and asking with `ask`.
async fn unheard<R, P, A>(
    (recorded, ping, ask): (R, P, A),
    device_id: u32,
    mut said: watch::Receiver<Said>,
    woke: &Notify,
) where
    R: Fn() -> Option<([u8; 6], Duration)>,
    P: Fn() -> bool + Clone + Send + 'static,
    A: Fn() -> Option<[u8; 6]> + Clone + Send + 'static,
{
    let (tell, mut told) = mpsc::unbounded_channel();
    let mut every = tokio::time::interval(LOOK_EVERY);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let hear = |heard: &mut Instant, at: Instant, how: &str| {
        let quiet = at.saturating_duration_since(*heard).as_secs_f32();
        if quiet >= NOTED.as_secs_f32() {
            log::debug!(
                "Device {device_id} on this Wi-Fi: heard again after {quiet:.1} s, by {how}"
            );
        }
        *heard = (*heard).max(at);
    };
    let mut first = None;
    // When it last woke, and whether it has been told awake after all since: once a wake, as the heartbeat that follows
    // is itself a wake to the phone (told so at every saying, a locked iPhone hardly slept).
    let (mut woke_at, mut told_after_all) = (None::<Instant>, false);
    // Just reached, so awake.
    let (mut heard, mut awake) = (Instant::now(), Instant::now());
    loop {
        let limit = allowed(heard, awake, said.borrow().asleep);
        tokio::select! {
            _ = every.tick() => {
                if let Some((address, since)) = recorded() {
                    if *first.get_or_insert(address) == address {
                        if let Some(at) = Instant::now().checked_sub(since) {
                            hear(&mut heard, at, "Windows' record");
                        }
                    }
                }
                // Windows waits seconds for an answer that doesn't come, so each ping and ask has a thread of its own.
                let (ping, pinged) = (ping.clone(), tell.clone());
                tokio::task::spawn_blocking(move || {
                    let _ = pinged.send(Heard::Pinged(ping()));
                });
                if heard.elapsed() >= ASK_AFTER {
                    let (ask, asked) = (ask.clone(), tell.clone());
                    tokio::task::spawn_blocking(move || {
                        let _ = asked.send(Heard::Asked(ask()));
                    });
                }
            }
            Some(news) = told.recv() => match news {
                Heard::Pinged(true) => {
                    let at = Instant::now();
                    let woke_now = at.saturating_duration_since(awake) >= UNHEARD;
                    if woke_now {
                        (woke_at, told_after_all) = (Some(at), false);
                    }
                    let Said { asleep, at: saying } = *said.borrow();
                    let awake_after_all = asleep
                        && !told_after_all
                        && woke_at.is_none_or(|woke| saying > woke)
                        && at.saturating_duration_since(saying) >= FALLING;
                    if awake_after_all {
                        told_after_all = true;
                        log::debug!(
                            "Device {device_id} on this Wi-Fi: answering pings {} s after saying it's going to sleep",
                            FALLING.as_secs()
                        );
                    }
                    if awake_after_all || woke_now {
                        woke.notify_waiters();
                    }
                    hear(&mut heard, at, "a ping");
                    awake = at;
                }
                Heard::Asked(Some(address)) if *first.get_or_insert(address) == address => {
                    hear(&mut heard, Instant::now(), "its Wi-Fi");
                }
                Heard::Pinged(false) | Heard::Asked(_) => {}
            },
            // Heard by its heartbeat, which changes at once how long it may go unheard.
            Ok(()) = said.changed() => {
                let at = said.borrow().at;
                hear(&mut heard, at, "its heartbeat");
            }
            () = tokio::time::sleep_until(heard + limit) => {
                log::debug!("Device {device_id} on this Wi-Fi: not heard for {} s", limit.as_secs());
                return;
            }
        }
    }
}

/// How long a phone last heard at `heard` may go unheard: `UNHEARD` if awake then (not `asleep`, and its last ping
/// answered at `awake`), else `UNHEARD_ASLEEP`.
fn allowed(heard: Instant, awake: Instant, asleep: bool) -> Duration {
    match !asleep && heard.saturating_duration_since(awake) < ASK_AFTER {
        true => UNHEARD,
        false => UNHEARD_ASLEEP,
    }
}

/// The hardware address in Windows' own record of `ip`, and how long ago traffic or any program's ask last confirmed
/// it. Reading it disturbs nothing.
fn recorded(ip: Ipv4Addr) -> Option<([u8; 6], Duration)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIpNetTable2, MIB_IPNET_TABLE2,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, NlnsProbe, NlnsReachable};
    let mut table: *mut MIB_IPNET_TABLE2 = std::ptr::null_mut();
    // SAFETY: Windows fills in the table; it is read only before being freed below.
    if unsafe { GetIpNetTable2(AF_INET, &mut table) } != 0 || table.is_null() {
        return None;
    }
    // SAFETY: the table holds `NumEntries` rows.
    let rows = unsafe {
        std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize)
    };
    let wanted = u32::from_ne_bytes(ip.octets());
    let found = rows
        .iter()
        // From probing to reachable, the record's time counts from the last confirmation.
        .filter(|row| (NlnsProbe..=NlnsReachable).contains(&row.State))
        .filter(|row| row.PhysicalAddressLength == 6)
        // SAFETY: every row of an IPv4 table holds an IPv4 address.
        .filter(|row| unsafe { row.Address.Ipv4.sin_addr.S_un.S_addr } == wanted)
        .map(|row| {
            let mut address = [0; 6];
            address.copy_from_slice(&row.PhysicalAddress[..6]);
            // SAFETY: in these states the time is the one since the last confirmation.
            let since = unsafe { row.ReachabilityTime.LastReachable };
            (address, Duration::from_millis(since.into()))
        })
        .min_by_key(|(_, since)| *since);
    // SAFETY: the table came from GetIpNetTable2 and nothing read from it is kept.
    unsafe { FreeMibTable(table.cast()) };
    found
}

/// Whether `ip` answers a ping within `UNHEARD` (an answer any later couldn't keep the phone).
fn echoed(ip: Ipv4Addr) -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
    };
    // SAFETY: a handle of its own, closed below.
    let handle = unsafe { IcmpCreateFile() };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    let (address, data) = (u32::from_ne_bytes(ip.octets()), *b"sidelight");
    // Room for an answer, its data and an error message, as Windows asks; whole u64s keep the answer aligned.
    let mut reply = [0u64; 16];
    // SAFETY: the address is in network order, and each buffer is as long as said.
    let answers = unsafe {
        IcmpSendEcho(
            handle,
            address,
            data.as_ptr().cast(),
            data.len() as u16,
            std::ptr::null(),
            reply.as_mut_ptr().cast(),
            std::mem::size_of_val(&reply) as u32,
            UNHEARD.as_millis() as u32,
        )
    };
    // SAFETY: the handle is open, and not used again.
    unsafe { IcmpCloseHandle(handle) };
    // SAFETY: the buffer is aligned for, and as long as, an answer, and Windows has written one there if any came.
    let answer = unsafe { &*reply.as_ptr().cast::<ICMP_ECHO_REPLY>() };
    answers > 0 && answer.Status == 0 && answer.Address == address
}

/// The hardware address answering for `ip` on this computer's network, asked once.
fn hardware_address(ip: Ipv4Addr) -> Option<[u8; 6]> {
    use windows_sys::Win32::NetworkManagement::IpHelper::SendARP;
    let mut found = [0u32; 2];
    let mut length = 8;
    // SAFETY: the address is in network order, as the octets are, and the buffer holds the length given.
    let error = unsafe {
        SendARP(
            u32::from_ne_bytes(ip.octets()),
            0,
            found.as_mut_ptr().cast(),
            &mut length,
        )
    };
    // This computer's loopback "answers" with no address at all.
    if error != 0 || length != 6 {
        return None;
    }
    let bytes: Vec<u8> = found.iter().flat_map(|part| part.to_ne_bytes()).collect();
    bytes[..6].try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};

    /// One of this computer's own addresses on a network, if it has one.
    fn own_address() -> Option<Ipv4Addr> {
        let own = if_addrs::get_if_addrs().unwrap_or_default();
        own.into_iter()
            .filter(|i| i.is_oper_up() && !i.is_loopback())
            .find_map(|i| match i.ip() {
                IpAddr::V4(ip) if !ip.is_link_local() => Some(ip),
                _ => None,
            })
    }

    /// This computer's gateway, if it has one: the address its traffic to the internet goes through.
    fn gateway() -> Option<Ipv4Addr> {
        let route = std::process::Command::new("route")
            .args(["print", "-4", "0.0.0.0"])
            .output()
            .ok()?;
        let route = String::from_utf8_lossy(&route.stdout).into_owned();
        let mut words = route.lines().flat_map(|line| line.split_whitespace());
        words.find(|w| *w == "0.0.0.0")?;
        words.nth(1)?.parse().ok()
    }

    #[test]
    fn only_an_address_on_this_computers_own_networks_is_asked() {
        assert_eq!(on_this_link("127.0.0.12".parse().unwrap()), None);
        assert_eq!(on_this_link("fe80::1".parse().unwrap()), None);
        // Set aside for examples, so on no network.
        assert_eq!(on_this_link("203.0.113.7".parse().unwrap()), None);
        if let Some(own) = own_address() {
            assert_eq!(on_this_link(own.into()), Some(own));
        }
    }

    #[test]
    fn this_computers_own_address_answers_and_its_loopback_doesnt() {
        assert_eq!(hardware_address(Ipv4Addr::LOCALHOST), None);
        if let Some(own) = own_address() {
            assert!(hardware_address(own).is_some());
        }
    }

    #[test]
    fn this_computer_answers_a_ping() {
        assert!(echoed(Ipv4Addr::LOCALHOST));
        if let Some(own) = own_address() {
            assert!(echoed(own));
        }
    }

    /// Windows' record holds what an ask for the gateway found, as just confirmed, and nothing for an address no
    /// device has.
    #[test]
    fn windows_record_holds_what_an_ask_found() {
        assert_eq!(recorded("203.0.113.7".parse().unwrap()), None);
        let Some(gateway) = gateway() else {
            return;
        };
        let asked = hardware_address(gateway).expect("the gateway answers");
        let (address, since) = recorded(gateway).expect("in the record");
        assert_eq!(address, asked);
        assert!(since < Duration::from_secs(2), "{since:?}");
    }

    /// Stand-in pings, each answered after `slow` while `answers`.
    fn pinging(
        answers: Arc<AtomicBool>,
        slow: Duration,
    ) -> impl Fn() -> bool + Clone + Send + 'static {
        move || {
            std::thread::sleep(slow);
            answers.load(SeqCst)
        }
    }

    /// No ping answered (asleep, or where pings don't get through).
    fn unpinged() -> bool {
        false
    }

    /// Stand-in answers to asks, each after `slow`: none while `who` is 0, else the hardware address ending in `who`.
    fn answering(
        who: Arc<AtomicU8>,
        slow: Duration,
    ) -> impl Fn() -> Option<[u8; 6]> + Clone + Send + 'static {
        move || {
            std::thread::sleep(slow);
            match who.load(SeqCst) {
                0 => None,
                n => Some([2, 0, 0, 0, 0, n]),
            }
        }
    }

    /// Stand-in asks, counted in `asks`, never answered.
    fn counted(asks: Arc<AtomicUsize>) -> impl Fn() -> Option<[u8; 6]> + Clone + Send + 'static {
        move || {
            asks.fetch_add(1, SeqCst);
            None
        }
    }

    /// A record that holds nothing.
    fn unrecorded() -> Option<([u8; 6], Duration)> {
        None
    }

    /// Watches a stand-in phone with these `looks` (record, ping, ask) while its heartbeat has `said` what it has; and
    /// how many times it was told awake again.
    fn watching<R, P, A>(
        looks: (R, P, A),
        said: watch::Receiver<Said>,
    ) -> (tokio::task::JoinHandle<()>, Arc<AtomicUsize>)
    where
        R: Fn() -> Option<([u8; 6], Duration)> + Send + 'static,
        P: Fn() -> bool + Clone + Send + 'static,
        A: Fn() -> Option<[u8; 6]> + Clone + Send + 'static,
    {
        let (woke, wakes) = (Arc::new(Notify::new()), Arc::new(AtomicUsize::new(0)));
        let counting = (woke.clone(), wakes.clone());
        tokio::spawn(async move {
            loop {
                counting.0.notified().await;
                counting.1.fetch_add(1, SeqCst);
            }
        });
        let watched = tokio::spawn(async move { unheard(looks, 1, said, &woke).await });
        (watched, wakes)
    }

    /// What its heartbeat says, starting with its being awake, now.
    fn telling() -> watch::Sender<Said> {
        watch::Sender::new(Said {
            asleep: false,
            at: Instant::now(),
        })
    }

    /// Its heartbeat saying nothing more.
    fn awake() -> watch::Receiver<Said> {
        telling().subscribe()
    }

    /// Its heartbeat saying it's going to sleep (`true`) or answered again, unheard (no new question from the phone).
    fn say_asleep(says: &watch::Sender<Said>, asleep: bool) {
        says.send_modify(|said| said.asleep = asleep);
    }

    /// A phone answering pings that has just said it's going to sleep: its answering, heartbeat, watch and wakes.
    fn dozing() -> (
        Arc<AtomicBool>,
        watch::Sender<Said>,
        tokio::task::JoinHandle<()>,
        Arc<AtomicUsize>,
    ) {
        let answers = Arc::new(AtomicBool::new(true));
        let pings = pinging(answers.clone(), Duration::from_millis(50));
        let none = answering(Arc::new(AtomicU8::new(1)), Duration::ZERO);
        let says = telling();
        say_asleep(&says, true);
        let (watch, wakes) = watching((unrecorded, pings, none), says.subscribe());
        (answers, says, watch, wakes)
    }

    /// Whether `watch` ends between `soonest` and `latest` from now.
    async fn ends_between(
        watch: tokio::task::JoinHandle<()>,
        soonest: Duration,
        latest: Duration,
    ) -> Result<(), String> {
        let from = std::time::Instant::now();
        match tokio::time::timeout(latest, watch).await {
            Ok(_) if from.elapsed() >= soonest => Ok(()),
            Ok(_) => Err(format!("gone too soon, after {:?}", from.elapsed())),
            Err(_) => Err(format!("not gone within {latest:?}")),
        }
    }

    /// A phone answering pings is kept, not asked for its hardware address, and not told awake again.
    #[tokio::test]
    async fn a_phone_answering_pings_is_kept_and_not_asked_for() {
        let pings = pinging(Arc::new(AtomicBool::new(true)), Duration::from_millis(100));
        let asks = Arc::new(AtomicUsize::new(0));
        let (watch, wakes) = watching((unrecorded, pings, counted(asks.clone())), awake());
        tokio::time::sleep(UNHEARD * 3).await;
        assert!(!watch.is_finished(), "kept while answering");
        assert_eq!(asks.load(SeqCst), 0, "not asked for");
        assert_eq!(wakes.load(SeqCst), 0, "not told awake again");
        watch.abort();
    }

    /// Gone within `UNHEARD` of its last answer to a ping, and not sooner.
    #[tokio::test]
    async fn a_phone_is_gone_once_it_stops_answering_pings() {
        let answers = Arc::new(AtomicBool::new(true));
        let pings = pinging(answers.clone(), Duration::from_millis(100));
        let none = answering(Arc::new(AtomicU8::new(0)), Duration::ZERO);
        let (watch, _) = watching((unrecorded, pings, none), awake());
        tokio::time::sleep(UNHEARD * 2).await;
        assert!(!watch.is_finished(), "kept while answering");
        answers.store(false, SeqCst);
        // At most a look's wait since the last answer.
        let soonest = UNHEARD - LOOK_EVERY - Duration::from_millis(200);
        ends_between(watch, soonest, UNHEARD + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// A phone answering no pings is kept while its Wi-Fi answers asks, however slowly, and is gone `UNHEARD_ASLEEP`
    /// after it stops.
    #[tokio::test]
    async fn a_phone_only_its_wifi_answers_for_is_kept_until_that_stops_a_while() {
        let who = Arc::new(AtomicU8::new(1));
        let answers = answering(who.clone(), Duration::from_millis(1200));
        let (watch, _) = watching((unrecorded, unpinged, answers), awake());
        tokio::time::sleep(UNHEARD * 3).await;
        assert!(!watch.is_finished(), "kept while answering");
        who.store(0, SeqCst);
        // Its last answer came up to 2.2 s before.
        let soonest = UNHEARD_ASLEEP - Duration::from_secs(3);
        ends_between(watch, soonest, UNHEARD_ASLEEP + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// A phone saying it's going to sleep, as its pings stop and its Wi-Fi goes 5 s between answers (as an iPad's did),
    /// is kept; once its heartbeat is answered again, it's gone `UNHEARD` after its last answer.
    #[tokio::test]
    async fn a_phone_going_to_sleep_is_kept_while_its_wifi_is_slow_to_answer() {
        let (answers, who) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicU8::new(1)));
        let pings = pinging(answers.clone(), Duration::from_millis(50));
        let wifi = answering(who.clone(), Duration::from_secs(4));
        let says = telling();
        let (watch, wakes) = watching((unrecorded, pings, wifi), says.subscribe());
        tokio::time::sleep(UNHEARD).await;
        say_asleep(&says, true);
        answers.store(false, SeqCst);
        tokio::time::sleep(UNHEARD * 4).await;
        assert!(!watch.is_finished(), "kept while its Wi-Fi answers");
        // Awake again: it answers pings, and its heartbeat.
        answers.store(true, SeqCst);
        tokio::time::sleep(UNHEARD).await;
        assert_eq!(wakes.load(SeqCst), 1, "told awake again, once");
        say_asleep(&says, false);
        tokio::time::sleep(UNHEARD).await;
        assert!(!watch.is_finished(), "kept while answering");
        (answers.store(false, SeqCst), who.store(0, SeqCst));
        let soonest = UNHEARD - LOOK_EVERY - Duration::from_millis(200);
        ends_between(watch, soonest, UNHEARD + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// A phone still answering pings `FALLING` after saying it's going to sleep (picked up as it dozed off) is told
    /// awake again, so its heartbeat is asked; one whose pings stop sooner, as falling asleep, isn't.
    #[tokio::test]
    async fn a_phone_still_answering_after_saying_its_going_to_sleep_is_told_awake() {
        let (answers, says, watch, wakes) = dozing();
        tokio::time::sleep(FALLING - Duration::from_secs(1)).await;
        assert_eq!(wakes.load(SeqCst), 0, "not while it may be falling asleep");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(wakes.load(SeqCst), 1, "told awake after all");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(wakes.load(SeqCst), 1, "once");
        says.send_modify(|said| said.at = Instant::now());
        answers.store(false, SeqCst);
        tokio::time::sleep(FALLING + Duration::from_secs(1)).await;
        assert_eq!(wakes.load(SeqCst), 1, "not once its pings stop");
        watch.abort();
    }

    /// Told awake after all at most once a wake (that heartbeat is itself a wake, so it would never sleep); once it has
    /// slept and woken, it may be again.
    #[tokio::test]
    async fn a_phone_is_told_awake_after_all_once_a_wake() {
        let (answers, says, watch, wakes) = dozing();
        tokio::time::sleep(FALLING + Duration::from_secs(1)).await;
        assert_eq!(wakes.load(SeqCst), 1, "told awake after all");
        says.send_modify(|said| said.at = Instant::now());
        tokio::time::sleep(FALLING + Duration::from_secs(1)).await;
        assert_eq!(wakes.load(SeqCst), 1, "not again before it has slept");
        answers.store(false, SeqCst);
        tokio::time::sleep(UNHEARD + Duration::from_secs(1)).await;
        answers.store(true, SeqCst);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(
            wakes.load(SeqCst),
            2,
            "woke, and not told so again for its saying before"
        );
        says.send_modify(|said| said.at = Instant::now());
        tokio::time::sleep(FALLING + Duration::from_secs(1)).await;
        assert_eq!(
            wakes.load(SeqCst),
            3,
            "told awake after all again, for a saying since it woke"
        );
        watch.abort();
    }

    /// An awake phone answering pings long after its heartbeat last asked anything isn't told awake again.
    #[tokio::test]
    async fn an_awake_phone_unheard_by_its_heartbeat_a_while_is_not_told_awake() {
        let pings = pinging(Arc::new(AtomicBool::new(true)), Duration::from_millis(50));
        let none = answering(Arc::new(AtomicU8::new(0)), Duration::ZERO);
        let (watch, wakes) = watching((unrecorded, pings, none), awake());
        tokio::time::sleep(FALLING + Duration::from_secs(2)).await;
        assert_eq!(wakes.load(SeqCst), 0);
        watch.abort();
    }

    /// A phone its heartbeat says is asleep is gone only `UNHEARD_ASLEEP` after it was last heard, though it was
    /// answering pings until then.
    #[tokio::test]
    async fn a_phone_said_to_be_asleep_is_given_longer() {
        let answers = Arc::new(AtomicBool::new(true));
        let pings = pinging(answers.clone(), Duration::from_millis(50));
        let none = answering(Arc::new(AtomicU8::new(0)), Duration::ZERO);
        let says = telling();
        say_asleep(&says, true);
        let (watch, _) = watching((unrecorded, pings, none), says.subscribe());
        tokio::time::sleep(UNHEARD).await;
        answers.store(false, SeqCst);
        let soonest = UNHEARD_ASLEEP - LOOK_EVERY - Duration::from_millis(200);
        ends_between(watch, soonest, UNHEARD_ASLEEP + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// A phone whose heartbeat says it's going to sleep between the watch's last look and its time being up is kept:
    /// how long it may go unheard changes at once, not at the next look.
    #[tokio::test]
    async fn a_phone_said_to_be_asleep_just_before_its_time_is_up_is_kept() {
        let (answers, last) = (Arc::new(AtomicBool::new(true)), Arc::new(Mutex::new(None)));
        // Each answer 0.4 s into a look, so the last look before its time is up comes 0.4 s before; unanswered at once.
        let pings = {
            let (answers, last) = (answers.clone(), last.clone());
            move || {
                if !answers.load(SeqCst) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(400));
                *last.lock().unwrap() = Some(Instant::now());
                true
            }
        };
        let none = answering(Arc::new(AtomicU8::new(0)), Duration::ZERO);
        let says = telling();
        let (watch, _) = watching((unrecorded, pings, none), says.subscribe());
        tokio::time::sleep(UNHEARD).await;
        answers.store(false, SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let last = last.lock().unwrap().expect("answered");
        tokio::time::sleep_until(last + UNHEARD - Duration::from_millis(200)).await;
        say_asleep(&says, true);
        tokio::time::sleep_until(last + UNHEARD + Duration::from_secs(1)).await;
        assert!(!watch.is_finished(), "kept");
        watch.abort();
    }

    /// A phone heard only by its heartbeat (every 2 s here) is kept, and gone `UNHEARD_ASLEEP` after the last: heard
    /// after its pings stopped, it counts as asleep.
    #[tokio::test]
    async fn a_phone_heard_only_by_its_heartbeat_is_kept() {
        let says = telling();
        let none = answering(Arc::new(AtomicU8::new(0)), Duration::ZERO);
        let (watch, _) = watching((unrecorded, unpinged, none), says.subscribe());
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            says.send_modify(|said| said.at = Instant::now());
        }
        assert!(!watch.is_finished(), "kept while its heartbeat is heard");
        let soonest = UNHEARD_ASLEEP - Duration::from_secs(1);
        ends_between(watch, soonest, UNHEARD_ASLEEP + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// Another device answering at the phone's address (given it once the phone left) doesn't keep the phone.
    #[tokio::test]
    async fn another_device_at_the_address_doesnt_keep_a_phone() {
        let who = Arc::new(AtomicU8::new(1));
        let answers = answering(who.clone(), Duration::ZERO);
        let (watch, _) = watching((unrecorded, unpinged, answers), awake());
        tokio::time::sleep(UNHEARD).await;
        who.store(2, SeqCst);
        // Its last answer came up to 1.5 s before.
        let soonest = UNHEARD_ASLEEP - Duration::from_secs(2);
        ends_between(watch, soonest, UNHEARD_ASLEEP + Duration::from_secs(1))
            .await
            .unwrap();
    }

    /// While Windows' record says the phone was just heard (traffic, or another program's ask), it isn't asked for;
    /// once only another device is in the record, it's gone.
    #[tokio::test]
    async fn a_phone_windows_has_just_heard_isnt_asked_for() {
        let in_record = Arc::new(AtomicU8::new(1));
        let record = {
            let in_record = in_record.clone();
            move || Some(([2, 0, 0, 0, 0, in_record.load(SeqCst)], Duration::ZERO))
        };
        let asks = Arc::new(AtomicUsize::new(0));
        let (watch, _) = watching((record, unpinged, counted(asks.clone())), awake());
        tokio::time::sleep(UNHEARD * 2).await;
        assert!(!watch.is_finished(), "kept");
        assert_eq!(asks.load(SeqCst), 0, "not asked for");
        in_record.store(2, SeqCst);
        // Its record was last confirmed up to half a second before.
        let soonest = UNHEARD_ASLEEP - Duration::from_secs(1);
        ends_between(watch, soonest, UNHEARD_ASLEEP + Duration::from_secs(1))
            .await
            .unwrap();
        assert!(asks.load(SeqCst) > 0, "asked for once quiet");
    }
}
