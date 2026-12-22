//! Following the phones paired with this computer on the Wi-Fi: each one listed as soon as it answers on the network,
//! and taken off the moment it has gone (`reach`). The network is asked every second while a paired phone
//! isn't listed, and not at all while every one is; each question quotes the answers of the phones already listed, so
//! they stay quiet rather than answer it.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use idevice::pairing_file::PairingFile;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::ask::{Answer, Offer, ask, offered_to, own_addresses};
use super::awake::WAKE_WAIT;
use super::reach::wifi_number;
use crate::Device;
use crate::device::usbmuxd;

/// How often the network is asked while a paired phone isn't listed: one small question, answered in about 0.1 s.
const LOOK: Duration = Duration::from_secs(1);
/// How long the answers to one question are waited for (the phones answered in about 0.1 s).
const ANSWERS: Duration = Duration::from_secs(1);
/// How many times in a row a phone that answers but can't be reached is tried again at once (one just back on the Wi-Fi
/// can answer a second or two before it takes connections), before it's left longer each time.
const AT_ONCE: u32 = 3;
/// The longest a phone that answers but can't be reached is left before it's tried again.
const LONGEST: Duration = Duration::from_secs(60);
/// How many questions in a row with no answer at all before the log says so.
const QUIET_FOR: u32 = 30;
/// How many times `on_wifi_now` asks for the phones that haven't answered (and `on_wifi_named` before it waits): a phone
/// may let one question go by, as it can when the app has just asked.
const TRIES: usize = 3;

/// A phone paired with this computer found on this Wi-Fi, or the number of one that has gone from it.
#[derive(Debug)]
pub enum WifiEvent {
    Found(Device),
    Gone(u32),
}

/// What the watch on one phone tells the follower.
enum Told {
    Found(Device),
    Unreached(String),
    Gone(String, u32),
}

/// Reports each phone paired with this computer as it's found on this Wi-Fi, and as it goes, until `report` returns
/// false.
pub async fn follow_wifi_phones<F, Fut>(report: F)
where
    F: FnMut(WifiEvent) -> Fut,
    Fut: Future<Output = bool>,
{
    follow(&lockdown_folder(), asked, report).await;
}

/// The phones paired with this computer that answer on this Wi-Fi now, each reached, with its heartbeat answered while
/// it's kept, unless the Sidelight app runs and answers it (`Device::on_wifi_beside_app`).
pub async fn on_wifi_now() -> Vec<Device> {
    let phones = Paired::default().phones(&lockdown_folder()).await;
    let offers = answers_of(&phones, &phones, asked, Duration::ZERO).await;
    reached(phones.clone(), &phones, &offers).await
}

/// The phone paired with this computer with the UDID or device number `named`, reached on this Wi-Fi. Locked there, a
/// phone dozes and answers nothing, so it's asked for every second until it wakes, for up to 10 minutes. One answering
/// with an address no pairing holds is tried, and asked for again if it isn't this one.
pub async fn on_wifi_named(named: &str) -> Option<Device> {
    let all = Paired::default().phones(&lockdown_folder()).await;
    let mut phones = all.clone();
    phones.retain(|(udid, _)| is_named(udid, named));
    let until = Instant::now() + WAKE_WAIT;
    while !phones.is_empty() {
        let wait = until.saturating_duration_since(Instant::now());
        let offers = answers_of(&phones, &all, asked, wait).await;
        let answered = phones.iter().any(|(_, p)| offered(&offers, p).is_some());
        let device = reached(phones.clone(), &all, &offers).await.pop();
        if device.is_some() || answered || Instant::now() >= until {
            return device;
        }
    }
    None
}

/// Whether the phone `udid` is the one `named`, by its UDID or the number it's listed under on Wi-Fi.
fn is_named(udid: &str, named: &str) -> bool {
    udid == named || wifi_number(udid).to_string() == named
}

/// The answers of `phones` (of `all` the phones paired) to `look`, asked at most once a second: `TRIES` times, then
/// while any hasn't answered, until `wait` has passed or a phone answers with an address no pairing holds.
async fn answers_of<L, LF>(
    phones: &[(String, Arc<PairingFile>)],
    all: &[(String, Arc<PairingFile>)],
    mut look: L,
    wait: Duration,
) -> Vec<Offer>
where
    L: FnMut(Vec<String>, Vec<String>, Vec<Answer>) -> LF,
    LF: Future<Output = Vec<Offer>>,
{
    let until = Instant::now() + wait;
    let mut offers = Vec::new();
    let mut last = None;
    for tries in 1.. {
        let unanswered: Vec<_> = phones
            .iter()
            .filter(|(_, pairing)| offered(&offers, pairing).is_none())
            .cloned()
            .collect();
        let waited = Instant::now() >= until || !unknown(&offers, all).is_empty();
        if unanswered.is_empty() || tries > TRIES && waited {
            break;
        }
        if tries == TRIES + 1 {
            log::info!(
                "Not answering on this Wi-Fi yet: a locked phone dozes, so it's waited for, up to {} minutes \
                 (unlocking it is quicker)",
                wait.as_secs() / 60
            );
        }
        if let Some(last) = last {
            tokio::time::sleep_until(last + LOOK).await;
        }
        last = Some(Instant::now());
        let (names, wanted) = question(&unanswered);
        offers.extend(look(names, wanted, Vec::new()).await);
        let answered = phones
            .iter()
            .filter(|(_, p)| offered(&offers, p).is_some())
            .count();
        log::debug!(
            "{answered} of the {} phones paired with this computer have answered on this Wi-Fi",
            phones.len()
        );
    }
    offers
}

/// Each of `phones` that gave one of `offers`, reached, with its heartbeat answered while it's kept, unless the
/// Sidelight app runs and answers it (`Device::on_wifi_beside_app`). Each phone answering with an address no pairing
/// of `all` holds is tried with those left, one at a time, until one is its own.
async fn reached(
    phones: Vec<(String, Arc<PairingFile>)>,
    all: &[(String, Arc<PairingFile>)],
    offers: &[Offer],
) -> Vec<Device> {
    let beside_app = app_running();
    if beside_app {
        log::info!("Sidelight is running, so the phones' heartbeats are left to it");
    }
    let reach = |udid: String, address: IpAddr, pairing: Arc<PairingFile>| async move {
        match beside_app {
            true => Device::on_wifi_beside_app(&udid, address, pairing).await,
            false => Device::on_wifi(&udid, address, pairing)
                .await
                .map(|(device, _)| device),
        }
    };
    let (mut reaching, mut left) = (Vec::new(), Vec::new());
    for (udid, pairing) in phones {
        match offered(offers, &pairing) {
            Some(offer) => reaching.push(reach(udid, offer.address, pairing)),
            None => left.push((udid, pairing)),
        }
    }
    let mut found: Vec<Device> = futures::future::join_all(reaching)
        .await
        .into_iter()
        .flatten()
        .collect();
    for stray in unknown(offers, all) {
        let mut i = 0;
        while i < left.len() {
            let (udid, pairing) = left[i].clone();
            if stray.answer.to(&offered_to(&pairing.system_buid))
                && let Some(device) = reach(udid, stray.address, pairing).await
            {
                found.push(device);
                left.remove(i);
                break;
            }
            i += 1;
        }
    }
    found
}

/// Whether the Sidelight app runs in this sign-in.
fn app_running() -> bool {
    lock_held(&app_lock_name())
}

/// The app's single-instance lock: a mutex, kept to the sign-in that made it.
#[cfg(windows)]
pub fn app_lock_name() -> String {
    "Sidelight".to_string()
}

/// Linux: abstract sockets are shared by every user, so the name holds the user's number.
#[cfg(target_os = "linux")]
pub fn app_lock_name() -> String {
    // SAFETY: getuid only reads this program's user, and can't fail.
    format!("Sidelight-{}", unsafe { libc::getuid() })
}

/// Whether a program holds the mutex `name` in this sign-in.
#[cfg(windows)]
fn lock_held(name: &str) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name ends in a zero, and a handle opened is closed at once.
    unsafe {
        let lock = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        !lock.is_null() && CloseHandle(lock) != 0
    }
}

/// Whether a program holds `name` in Linux's abstract socket namespace: the kernel lists it with an `@` before it.
#[cfg(target_os = "linux")]
fn lock_held(name: &str) -> bool {
    let held = format!(" @{name}");
    let sockets = std::fs::read_to_string("/proc/net/unix").unwrap_or_default();
    sockets.lines().any(|socket| socket.ends_with(&held))
}

/// The pairings to look for on Wi-Fi: none for a test build that keeps to itself.
fn lockdown_folder() -> PathBuf {
    if crate::no_real_devices() {
        return PathBuf::new();
    }
    apples_folder()
}

/// Where Apple's device service keeps its pairings: a file for each phone, named by its UDID.
#[cfg(windows)]
fn apples_folder() -> PathBuf {
    let shared =
        std::env::var_os("ProgramData").map_or(PathBuf::from(r"C:\ProgramData"), PathBuf::from);
    shared.join("Apple").join("Lockdown")
}

/// Linux's device service's pairings, readable by all.
#[cfg(target_os = "linux")]
fn apples_folder() -> PathBuf {
    PathBuf::from("/var/lib/lockdown")
}

async fn asked(names: Vec<String>, wanted: Vec<String>, known: Vec<Answer>) -> Vec<Offer> {
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    ask(&names, &wanted, &known, ANSWERS).await
}

/// What to ask the network for `phones`: the names their offers are under, and their Wi-Fi addresses.
fn question(phones: &[(String, Arc<PairingFile>)]) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = phones
        .iter()
        .map(|(_, p)| offered_to(&p.system_buid))
        .collect();
    names.sort();
    names.dedup();
    let wanted = phones
        .iter()
        .map(|(_, p)| p.wifi_mac_address.to_ascii_lowercase())
        .collect();
    (names, wanted)
}

/// The offer of the phone with this pairing, if it answered with the Wi-Fi address the pairing holds.
fn offered<'a>(offers: &'a [Offer], pairing: &PairingFile) -> Option<&'a Offer> {
    let mac = pairing.wifi_mac_address.to_ascii_lowercase();
    offers.iter().find(|o| o.mac == mac)
}

/// Each offer, once, under the name of one of `all` the phones paired with this computer, with a Wi-Fi address none of
/// their pairings holds: a phone with Private Wi-Fi Address on answers with a made-up one. Only phones paired with this
/// computer answer that name; which one it is shows when it's reached, as its UDID is checked (`Device::on_wifi`).
fn unknown<'a>(offers: &'a [Offer], all: &[(String, Arc<PairingFile>)]) -> Vec<&'a Offer> {
    let mut unknown: Vec<&Offer> = Vec::new();
    for offer in offers {
        let ours = all
            .iter()
            .any(|(_, p)| offer.answer.to(&offered_to(&p.system_buid)));
        let held = all
            .iter()
            .any(|(_, p)| p.wifi_mac_address.eq_ignore_ascii_case(&offer.mac));
        if ours && !held && unknown.iter().all(|u| u.answer != offer.answer) {
            unknown.push(offer);
        }
    }
    unknown
}

/// `follow_wifi_phones` with the pairings in `folder`, asking the network with `look` (the names to ask for, the Wi-Fi
/// addresses wanted, the answers already known).
async fn follow<L, LF, F, Fut>(folder: &Path, mut look: L, mut report: F)
where
    L: FnMut(Vec<String>, Vec<String>, Vec<Answer>) -> LF,
    LF: Future<Output = Vec<Offer>>,
    F: FnMut(WifiEvent) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut paired = Paired::default();
    // Phones being reached or listed (`Busy`); and those that answered but couldn't be reached: tries, and when to try
    // next.
    let mut busy: HashMap<String, Busy> = HashMap::new();
    let mut resting: HashMap<String, (u32, Instant)> = HashMap::new();
    // Likewise for a pairing tried on a phone answering with an address no pairing holds, which wasn't its own.
    let mut guessed: HashMap<(String, Answer), (u32, Instant)> = HashMap::new();
    // How many phones are looked for, and how many questions in a row had no answer, for the log.
    let (mut looked_for, mut unanswered) = (usize::MAX, 0);
    let (tell, mut told) = mpsc::unbounded_channel();
    let mut next = Instant::now();
    loop {
        let event = match tokio::time::timeout_at(next, told.recv()).await {
            Ok(Some(Told::Found(device))) => {
                resting.remove(&device.udid);
                guessed.retain(|(udid, _), _| *udid != device.udid);
                WifiEvent::Found(device)
            }
            Ok(Some(Told::Unreached(udid))) => {
                match busy.remove(&udid) {
                    Some(Busy {
                        guess: true,
                        answer,
                        ..
                    }) => {
                        let tried = (udid, answer);
                        guessed.insert(tried.clone(), rested(guessed.get(&tried)));
                    }
                    _ => {
                        resting.insert(udid.clone(), rested(resting.get(&udid)));
                    }
                }
                continue;
            }
            Ok(Some(Told::Gone(udid, number))) => {
                busy.remove(&udid);
                // It may be back at once, at another address.
                next = Instant::now();
                WifiEvent::Gone(number)
            }
            Ok(None) => return,
            Err(_) => {
                next = Instant::now() + LOOK;
                let now = Instant::now();
                let all = paired.phones(folder).await;
                if all.len() != looked_for {
                    looked_for = all.len();
                    log::debug!(
                        "Looking on this Wi-Fi for {looked_for} phones paired with this computer"
                    );
                }
                let_go_unpaired(&mut busy, &all);
                let mut missing = all.clone();
                missing.retain(|(udid, _)| {
                    !busy.contains_key(udid) && resting.get(udid).is_none_or(|(_, at)| *at <= now)
                });
                if missing.is_empty() {
                    continue;
                }
                let (names, wanted) = question(&missing);
                let known = busy.values().map(|b| b.answer.clone()).collect();
                let offers = look(names, wanted, known).await;
                let unquiet = offers
                    .iter()
                    .filter(|o| busy.values().any(|b| b.answer == o.answer));
                if unquiet.count() > 0 {
                    log::debug!("A phone already listed answered, though its answer was quoted");
                }
                if offers.is_empty() {
                    unanswered += 1;
                    if unanswered == QUIET_FOR {
                        log::debug!(
                            "No phone still missing has answered on this Wi-Fi in {QUIET_FOR} questions (asked on {} networks)",
                            own_addresses().len()
                        );
                    }
                } else {
                    unanswered = 0;
                }
                let mut left = Vec::new();
                for (udid, pairing) in missing {
                    match offered(&offers, &pairing) {
                        Some(offer) => start(&mut busy, &tell, udid, pairing, offer, false),
                        None => left.push((udid, pairing)),
                    }
                }
                // Each phone answering with an address no pairing holds is tried with one pairing left, of those it
                // hasn't turned down lately the one tried on it least.
                guessed.retain(|_, (_, at)| now.saturating_duration_since(*at) < LONGEST);
                for stray in unknown(&offers, &all) {
                    if busy.values().any(|b| b.answer == stray.answer) {
                        continue;
                    }
                    let tried = |udid: &String| guessed.get(&(udid.clone(), stray.answer.clone()));
                    let pick = (0..left.len())
                        .filter(|&i| {
                            let (udid, p) = &left[i];
                            stray.answer.to(&offered_to(&p.system_buid))
                                && tried(udid).is_none_or(|(_, at)| *at <= now)
                        })
                        .min_by_key(|&i| tried(&left[i].0).map_or(0, |(tries, _)| *tries));
                    if let Some(i) = pick {
                        let (udid, pairing) = left.remove(i);
                        log::debug!(
                            "A phone answered with a Wi-Fi address no pairing holds (a private one, say), so a \
                             pairing with no answer is tried on it"
                        );
                        start(&mut busy, &tell, udid, pairing, stray, true);
                    }
                }
                continue;
            }
        };
        if !report(event).await {
            return;
        }
    }
}

/// A phone being reached or listed: the answer it gave, the pairing it was reached with, whether that was a guess (its
/// answer gave an address no pairing holds), and what tells its watch to let it go (as dropping it does).
struct Busy {
    answer: Answer,
    pairing: Arc<PairingFile>,
    guess: bool,
    let_go: Option<oneshot::Sender<()>>,
}

/// Reaches the phone that gave `offer` with the pairing of `udid` (`guess`: its address isn't the pairing's), busy till
/// it's unreached or gone.
fn start(
    busy: &mut HashMap<String, Busy>,
    tell: &mpsc::UnboundedSender<Told>,
    udid: String,
    pairing: Arc<PairingFile>,
    offer: &Offer,
    guess: bool,
) {
    let (let_go, told_to) = oneshot::channel();
    let phone = Busy {
        answer: offer.answer.clone(),
        pairing: pairing.clone(),
        guess,
        let_go: Some(let_go),
    };
    busy.insert(udid.clone(), phone);
    tokio::spawn(watch(
        udid,
        offer.address,
        pairing,
        guess,
        told_to,
        tell.clone(),
    ));
}

/// The tries after one more that didn't reach a phone, and when to try again: at once `AT_ONCE` times, then twice as
/// long each time, up to `LONGEST`.
fn rested(tried: Option<&(u32, Instant)>) -> (u32, Instant) {
    let tries = tried.map_or(0, |(tries, _)| *tries);
    let rest = LOOK
        .saturating_mul(1 << tries.saturating_sub(AT_ONCE - 1).min(6))
        .min(LONGEST);
    (tries + 1, Instant::now() + rest)
}

/// Lets go of each phone in `busy` whose pairing isn't among `paired` any more (trusted again, with new keys, or not at
/// all): kept, it would stay listed with a pairing the phone refuses. Once gone it's reached afresh.
fn let_go_unpaired(busy: &mut HashMap<String, Busy>, paired: &[(String, Arc<PairingFile>)]) {
    for (udid, phone) in busy.iter_mut() {
        let now = paired.iter().find(|(u, _)| u == udid).map(|(_, p)| p);
        if !now.is_some_and(|p| same_pairing(p, &phone.pairing))
            && let Some(let_go) = phone.let_go.take()
        {
            log::info!("A phone's pairing with this computer changed, so it's reached again");
            let _ = let_go.send(());
        }
    }
}

/// Whether two pairings are the same one: trusting again makes new keys.
fn same_pairing(a: &PairingFile, b: &PairingFile) -> bool {
    a.host_id == b.host_id
        && a.host_certificate.as_ref() == b.host_certificate.as_ref()
        && a.device_certificate.as_ref() == b.device_certificate.as_ref()
}

/// Reaches the phone `udid` at `address` and keeps it listed until it has gone, or the follower lets it go (`let_go`),
/// telling the follower each.
async fn watch(
    udid: String,
    address: IpAddr,
    pairing: Arc<PairingFile>,
    guess: bool,
    let_go: oneshot::Receiver<()>,
    tell: mpsc::UnboundedSender<Told>,
) {
    let reaching = Instant::now();
    let Some((device, gone)) = Device::on_wifi(&udid, address, pairing).await else {
        match guess {
            true => {
                log::debug!("A phone with an address no pairing holds didn't take this pairing")
            }
            false => log::debug!(
                "A phone paired with this computer answered on this Wi-Fi but couldn't be reached"
            ),
        }
        let _ = tell.send(Told::Unreached(udid));
        return;
    };
    let (number, kind) = (
        device.device_id,
        if device.tablet { "iPad" } else { "Phone" },
    );
    let took = reaching.elapsed().as_secs_f32();
    log::info!("{kind} {number} is on this Wi-Fi (reached in {took:.1} s)");
    // Held while listed, so its heartbeat is answered even if the window lets go of it.
    let held = device.clone();
    if tell.send(Told::Found(device)).is_err() {
        return;
    }
    tokio::select! {
        _ = gone => {}
        _ = let_go => {}
    }
    drop(held);
    log::info!("{kind} {number} has left this Wi-Fi");
    let _ = tell.send(Told::Gone(udid, number));
}

/// The phones paired with this computer: the pairing of each, read again only when its file changes.
#[derive(Default)]
struct Paired(HashMap<String, (SystemTime, Arc<PairingFile>)>);

impl Paired {
    /// Each phone with a pairing in `folder` that holds its Wi-Fi address, with that pairing.
    async fn phones(&mut self, folder: &Path) -> Vec<(String, Arc<PairingFile>)> {
        let mut now = HashMap::new();
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(udid) = name.to_str().and_then(|n| n.strip_suffix(".plist")) else {
                continue;
            };
            let Ok(changed) = entry.metadata().and_then(|m| m.modified()) else {
                continue;
            };
            if !is_udid(udid) {
                continue;
            }
            let (when, pairing) = match self.0.remove(udid) {
                Some((when, pairing)) if when == changed => (when, pairing),
                kept => match read_pairing(udid, &entry.path()).await {
                    Some(pairing) => (changed, Arc::new(pairing)),
                    // Being written, say: the one read before stands, and the file is read again next time.
                    None => match kept {
                        Some(kept) => kept,
                        None => continue,
                    },
                },
            };
            now.insert(udid.to_owned(), (when, pairing));
        }
        self.0 = now;
        let phones = self
            .0
            .iter()
            .filter(|(_, (_, p))| !p.wifi_mac_address.is_empty());
        phones
            .map(|(udid, (_, p))| (udid.clone(), p.clone()))
            .collect()
    }
}

/// A phone's UDID: 25 characters (`00008110-001234567890ABCD`) or, before the iPhone XS, 40.
fn is_udid(name: &str) -> bool {
    (name.len() == 25 || name.len() == 40)
        && name.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The pairing in `file`, or Apple's service's copy if the file can't be read.
async fn read_pairing(udid: &str, file: &Path) -> Option<PairingFile> {
    if let Ok(pairing) = PairingFile::read_from_file(file) {
        return Some(pairing);
    }
    let from_service = async { usbmuxd().connect(0).await?.get_pair_record(udid).await };
    tokio::time::timeout(Duration::from_secs(5), from_service)
        .await
        .ok()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::reach::tests::{MAC, UDID, fake_phone, keys, pairing, within};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    /// Another phone paired with this computer, and a made-up Wi-Fi address a phone may answer with.
    const OTHER: &str = "00008110-00000000000000AB";
    const PRIVATE: &str = "0a:11:22:33:44:55";

    /// The app's single-instance lock is seen while held, and not once let go, so sidelight-cli leaves the phones'
    /// heartbeats to a running app and answers them itself otherwise.
    #[cfg(windows)]
    #[test]
    fn a_held_lock_is_seen() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name = format!("Sidelight test lock {}", std::process::id());
        assert!(!lock_held(&name));
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends in a zero, and the handle is closed below.
        let lock = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        assert!(!lock.is_null());
        assert!(lock_held(&name));
        unsafe { CloseHandle(lock) };
        assert!(!lock_held(&name));
    }
    /// Linux: with an abstract socket, as the app's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_held_lock_is_seen() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let name = format!("Sidelight test lock {}", std::process::id());
        assert!(!lock_held(&name));
        let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let lock = UnixListener::bind_addr(&address).unwrap();
        assert!(lock_held(&name));
        assert!(!lock_held(&name[..name.len() - 1]), "only that name");
        drop(lock);
        assert!(!lock_held(&name));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_app_lock_is_each_users_own() {
        use std::os::unix::fs::MetadataExt;
        let user = std::fs::metadata("/proc/self").unwrap().uid();
        assert_eq!(app_lock_name(), format!("Sidelight-{user}"));
    }

    #[test]
    fn a_pairing_is_a_phones_by_its_name() {
        assert!(is_udid("00008110-001234567890ABCD"));
        assert!(is_udid("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_udid("SystemConfiguration"));
        assert!(!is_udid("00008110-00123456789"));
    }

    /// A phone is named by its UDID or the number it's listed under on Wi-Fi, and no other's.
    #[test]
    fn a_phone_is_named_by_its_udid_or_number() {
        assert!(is_named(UDID, UDID));
        assert!(is_named(UDID, &wifi_number(UDID).to_string()));
        assert!(!is_named(UDID, "00008110-000000000000000B"));
        assert!(!is_named(
            UDID,
            &wifi_number("00008110-000000000000000B").to_string()
        ));
    }

    /// A phone that doesn't answer is asked for once a second: `TRIES` times with no wait; with one, until it answers
    /// (a dozing phone waking), or until the wait is over.
    #[tokio::test(start_paused = true)]
    async fn a_dozing_phone_is_asked_for_until_it_wakes_or_the_wait_ends() {
        let keys = keys();
        let phones = vec![(UDID.to_owned(), pairing(&keys, "HOST-ID"))];
        let address: IpAddr = "127.0.0.41".parse().unwrap();
        let asks = Arc::new(Mutex::new(Vec::new()));
        let answering_after = |after: usize| {
            let asks = asks.clone();
            move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| {
                let mut asks = asks.lock().unwrap();
                asks.push(Instant::now());
                let here = asks.len() > after;
                async move {
                    match here {
                        true => vec![offer(address)],
                        false => Vec::new(),
                    }
                }
            }
        };
        let wait = Duration::from_secs(600);

        let offers = answers_of(&phones, &phones, answering_after(0), Duration::ZERO).await;
        assert_eq!((offers.len(), asks.lock().unwrap().len()), (1, 1));

        asks.lock().unwrap().clear();
        assert!(
            answers_of(
                &phones,
                &phones,
                answering_after(usize::MAX),
                Duration::ZERO
            )
            .await
            .is_empty()
        );
        assert_eq!(asks.lock().unwrap().len(), TRIES);

        asks.lock().unwrap().clear();
        let offers = answers_of(&phones, &phones, answering_after(30), wait).await;
        assert_eq!((offers.len(), asks.lock().unwrap().len()), (1, 31));

        asks.lock().unwrap().clear();
        let started = Instant::now();
        assert!(
            answers_of(&phones, &phones, answering_after(usize::MAX), wait)
                .await
                .is_empty()
        );
        let asks = asks.lock().unwrap();
        assert!(started.elapsed() >= wait && started.elapsed() < wait + LOOK * 2);
        assert!(asks.windows(2).all(|pair| pair[1] - pair[0] >= LOOK));
        assert_eq!(asks.len(), 601);
    }

    /// The answer the stand-in phone at `address` gives.
    fn offer(address: IpAddr) -> Offer {
        offer_from(MAC, address)
    }

    /// The answer a stand-in phone at `address` gives with the Wi-Fi address `mac`.
    fn offer_from(mac: &str, address: IpAddr) -> Offer {
        let offer = format!("{mac}@fe80::1._apple-mobdev2._tcp.local");
        Offer {
            mac: mac.into(),
            address,
            answer: Answer::of(&offered_to("BUID"), &offer),
        }
    }

    /// Writes into `dir` the pairings of two phones, `UDID` and `OTHER`, each with its own Wi-Fi address.
    fn both_paired(dir: &Path, keys: &crate::wifi::reach::tests::Keys) {
        for (udid, mac) in [(UDID, MAC), (OTHER, "02:00:00:00:00:01")] {
            let pairing = paired_as(keys, mac).as_ref().clone().serialize().unwrap();
            std::fs::write(dir.join(format!("{udid}.plist")), pairing).unwrap();
        }
    }

    /// A pairing with this computer of the same keys, for a phone with the Wi-Fi address `mac`.
    fn paired_as(keys: &crate::wifi::reach::tests::Keys, mac: &str) -> Arc<PairingFile> {
        let mut pairing = pairing(keys, "HOST-ID").as_ref().clone();
        pairing.wifi_mac_address = mac.into();
        Arc::new(pairing)
    }

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sidelight-wifi-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn only_phones_with_a_pairing_and_a_wifi_address_are_looked_for() {
        let dir = folder("paired");
        let keys = keys();
        let bytes = pairing(&keys, "HOST-ID")
            .as_ref()
            .clone()
            .serialize()
            .unwrap();
        std::fs::write(dir.join(format!("{UDID}.plist")), &bytes).unwrap();
        std::fs::write(dir.join("SystemConfiguration.plist"), b"not a pairing").unwrap();
        std::fs::write(
            dir.join("00008110-00000000000000FF.plist"),
            b"not a pairing",
        )
        .unwrap();
        let mut paired = Paired::default();
        let phones = paired.phones(&dir).await;
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].0, UDID);
        let (names, wanted) = question(&phones);
        assert_eq!(names, [offered_to("BUID")]);
        assert_eq!(wanted, [MAC]);
        // Read again only when it changes.
        assert!(Arc::ptr_eq(&paired.phones(&dir).await[0].1, &phones[0].1));
        std::fs::remove_file(dir.join(format!("{UDID}.plist"))).unwrap();
        assert!(paired.phones(&dir).await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Follows the phones paired in `dir`, asking with `look`, until aborted: what's reported goes into the list.
    fn following<L, LF>(
        dir: &Path,
        look: L,
    ) -> (Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>)
    where
        L: FnMut(Vec<String>, Vec<String>, Vec<Answer>) -> LF + Send + 'static,
        LF: Future<Output = Vec<Offer>> + Send,
    {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (dir, reported) = (dir.to_owned(), events.clone());
        let task = tokio::spawn(async move {
            follow(&dir, look, |event| {
                reported.lock().unwrap().push(match event {
                    WifiEvent::Found(device) => format!("found {}", device.udid),
                    WifiEvent::Gone(_) => "gone".to_owned(),
                });
                async { true }
            })
            .await
        });
        (events, task)
    }

    /// The whole round: a paired phone that answers is listed, gone once it leaves, and listed again when it's back.
    #[tokio::test]
    async fn a_phone_is_listed_gone_when_it_leaves_and_listed_again_when_back() {
        let dir = folder("follow");
        let keys = keys();
        let bytes = pairing(&keys, "HOST-ID")
            .as_ref()
            .clone()
            .serialize()
            .unwrap();
        std::fs::write(dir.join(format!("{UDID}.plist")), &bytes).unwrap();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        let heard = fake_phone("127.0.0.13", phone, &keys, (usize::MAX, false)).await;
        let address: IpAddr = "127.0.0.13".parse().unwrap();

        let answering = Arc::new(AtomicBool::new(true));
        let asks = Arc::new(Mutex::new(0));
        let look = {
            let (answering, asks) = (answering.clone(), asks.clone());
            move |names: Vec<String>, wanted: Vec<String>, known: Vec<Answer>| {
                assert_eq!(
                    (names, wanted, known),
                    (vec![offered_to("BUID")], vec![MAC.to_owned()], vec![])
                );
                *asks.lock().unwrap() += 1;
                let here = answering.load(SeqCst);
                async move {
                    match here {
                        true => vec![offer(address)],
                        false => Vec::new(),
                    }
                }
            }
        };
        let (events, following) = following(&dir, look);
        let seen = |n: usize| events.lock().unwrap().len() >= n;

        assert!(within(Duration::from_secs(10), || seen(1)).await, "found");
        // Listed: the network isn't asked again.
        let asked = *asks.lock().unwrap();
        tokio::time::sleep(LOOK * 2).await;
        assert_eq!(*asks.lock().unwrap(), asked, "not asked while listed");

        answering.store(false, SeqCst);
        heard.left.store(true, SeqCst);
        assert!(within(Duration::from_secs(10), || seen(2)).await, "gone");
        tokio::time::sleep(LOOK).await;
        heard.left.store(false, SeqCst);
        answering.store(true, SeqCst);
        assert!(
            within(LOOK + Duration::from_secs(5), || seen(3)).await,
            "back"
        );
        assert_eq!(
            *events.lock().unwrap(),
            [
                format!("found {UDID}"),
                "gone".into(),
                format!("found {UDID}")
            ]
        );
        following.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A listed phone whose pairing is made again (trusted again: new keys) is let go, to be reached afresh with the new
    /// one; its file written again unchanged keeps it listed.
    #[tokio::test]
    async fn a_phone_trusted_again_is_let_go_and_reached_afresh() {
        let dir = folder("again");
        let keys = keys();
        let file = dir.join(format!("{UDID}.plist"));
        let write = |pairing: Arc<PairingFile>| {
            std::fs::write(&file, pairing.as_ref().clone().serialize().unwrap()).unwrap()
        };
        write(pairing(&keys, "HOST-ID"));
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        fake_phone("127.0.0.43", phone, &keys, (usize::MAX, false)).await;
        let address: IpAddr = "127.0.0.43".parse().unwrap();
        let look = move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| async move {
            vec![offer(address)]
        };
        let (events, following) = following(&dir, look);
        let seen = |n: usize| events.lock().unwrap().len() >= n;
        assert!(within(Duration::from_secs(10), || seen(1)).await, "found");

        write(pairing(&keys, "HOST-ID"));
        tokio::time::sleep(LOOK * 2).await;
        assert_eq!(
            events.lock().unwrap().len(),
            1,
            "kept while the pairing is the same"
        );

        write(pairing(&crate::wifi::reach::tests::keys(), "HOST-ID"));
        assert!(within(Duration::from_secs(5), || seen(2)).await, "let go");
        assert_eq!(
            events.lock().unwrap()[..2],
            [format!("found {UDID}"), "gone".into()]
        );
        following.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While a paired phone is missing, the network is asked every second, and each question quotes the answer of the
    /// phone already listed, which then stays quiet: not an answer a second from each phone all day.
    #[tokio::test]
    async fn the_phones_listed_have_their_answers_quoted() {
        let dir = folder("known");
        let keys = keys();
        let here = pairing(&keys, "HOST-ID").as_ref().clone();
        std::fs::write(dir.join(format!("{UDID}.plist")), here.serialize().unwrap()).unwrap();
        let mut away = pairing(&keys, "HOST-ID").as_ref().clone();
        away.wifi_mac_address = "02:00:00:00:00:01".into();
        let away_file = dir.join("00008110-00000000000000AB.plist");
        std::fs::write(&away_file, away.serialize().unwrap()).unwrap();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        fake_phone("127.0.0.17", phone, &keys, (usize::MAX, false)).await;
        let address: IpAddr = "127.0.0.17".parse().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let look = {
            let asked = asked.clone();
            move |_: Vec<String>, wanted: Vec<String>, known: Vec<Answer>| {
                asked.lock().unwrap().push((wanted, known));
                async move { vec![offer(address)] }
            }
        };
        let following = {
            let dir = dir.clone();
            tokio::spawn(async move { follow(&dir, look, |_| async { true }).await })
        };
        let questions = || asked.lock().unwrap().len();
        assert!(within(Duration::from_secs(10), || questions() >= 3).await);
        following.abort();
        let asked = asked.lock().unwrap();
        // Nothing known at first, both wanted; then only the one away, with the answer of the one here quoted.
        assert_eq!((asked[0].0.len(), asked[0].1.len()), (2, 0));
        let last = asked.last().unwrap();
        assert_eq!(last.0, ["02:00:00:00:00:01"]);
        assert_eq!(last.1, [offer(address).answer]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A phone with a rotating private Wi-Fi address answers with a made-up one its pairing doesn't hold: it's still
    /// found, with its own pairing of the two on this computer (the other's is refused by it), and listed once.
    #[tokio::test]
    async fn a_phone_answering_with_a_private_address_is_still_found() {
        let dir = folder("private");
        let keys = keys();
        both_paired(&dir, &keys);
        fake_phone(
            "127.0.0.21",
            ("Test iPhone", "iPhone18,1", UDID),
            &keys,
            (usize::MAX, false),
        )
        .await;
        let address: IpAddr = "127.0.0.21".parse().unwrap();
        let look = move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| async move {
            vec![offer_from(PRIVATE, address)]
        };
        let (events, following) = following(&dir, look);
        let found = || !events.lock().unwrap().is_empty();
        assert!(within(Duration::from_secs(10), found).await, "found");
        tokio::time::sleep(LOOK * 3).await;
        assert_eq!(*events.lock().unwrap(), [format!("found {UDID}")]);
        following.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two phones answering with private addresses are each found with their own pairing, whichever is tried first.
    #[tokio::test]
    async fn two_phones_answering_with_private_addresses_are_both_found() {
        let dir = folder("two-private");
        let keys = keys();
        both_paired(&dir, &keys);
        fake_phone(
            "127.0.0.22",
            ("Test iPhone", "iPhone18,1", UDID),
            &keys,
            (usize::MAX, false),
        )
        .await;
        fake_phone(
            "127.0.0.23",
            ("Test iPad", "iPad16,3", OTHER),
            &keys,
            (usize::MAX, false),
        )
        .await;
        let here: IpAddr = "127.0.0.22".parse().unwrap();
        let there: IpAddr = "127.0.0.23".parse().unwrap();
        let look = move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| async move {
            vec![
                offer_from(PRIVATE, here),
                offer_from("0a:11:22:33:44:66", there),
            ]
        };
        let (events, following) = following(&dir, look);
        let both = || events.lock().unwrap().len() >= 2;
        assert!(within(Duration::from_secs(15), both).await, "both found");
        tokio::time::sleep(LOOK * 3).await;
        let mut found = events.lock().unwrap().clone();
        found.sort();
        assert_eq!(found, [format!("found {UDID}"), format!("found {OTHER}")]);
        following.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asked for one phone, another paired phone's answer with its own address isn't taken for it (it's still waited
    /// for), while an answer with an address no pairing holds ends the wait after `TRIES`, to be tried.
    #[tokio::test(start_paused = true)]
    async fn only_an_unknown_address_is_tried_for_a_phone_asked_for() {
        let keys = keys();
        let here = vec![(UDID.to_owned(), paired_as(&keys, MAC))];
        let mut all = here.clone();
        all.push((OTHER.to_owned(), paired_as(&keys, "02:00:00:00:00:01")));
        let address: IpAddr = "127.0.0.24".parse().unwrap();
        let asks = Arc::new(Mutex::new(0));
        let answering = |mac: &'static str| {
            let asks = asks.clone();
            move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| {
                *asks.lock().unwrap() += 1;
                async move { vec![offer_from(mac, address)] }
            }
        };
        let wait = Duration::from_secs(600);

        let offers = answers_of(&here, &all, answering("02:00:00:00:00:01"), wait).await;
        assert_eq!(*asks.lock().unwrap(), 601);
        assert!(offered(&offers, &here[0].1).is_none() && unknown(&offers, &all).is_empty());

        *asks.lock().unwrap() = 0;
        let offers = answers_of(&here, &all, answering(PRIVATE), wait).await;
        assert_eq!(*asks.lock().unwrap(), TRIES);
        assert_eq!(unknown(&offers, &all).len(), 1);
    }

    /// A phone that answers but can't be reached (it doesn't take this computer's pairing) is tried less and less often.
    #[tokio::test]
    async fn a_phone_that_cant_be_reached_is_tried_less_often() {
        let dir = folder("unreached");
        let keys = keys();
        let bytes = pairing(&keys, "ANOTHER-COMPUTER")
            .as_ref()
            .clone()
            .serialize()
            .unwrap();
        std::fs::write(dir.join(format!("{UDID}.plist")), &bytes).unwrap();
        let phone = ("Test iPhone", "iPhone18,1", UDID);
        fake_phone("127.0.0.14", phone, &keys, (usize::MAX, false)).await;
        let address: IpAddr = "127.0.0.14".parse().unwrap();
        let asks = Arc::new(Mutex::new(0));
        let look = {
            let asks = asks.clone();
            move |_: Vec<String>, _: Vec<String>, _: Vec<Answer>| {
                *asks.lock().unwrap() += 1;
                async move { vec![offer(address)] }
            }
        };
        let listed = Arc::new(AtomicBool::new(false));
        let following = {
            let (dir, listed) = (dir.clone(), listed.clone());
            tokio::spawn(async move {
                follow(&dir, look, |_| {
                    listed.store(true, SeqCst);
                    async { true }
                })
                .await
            })
        };
        // Asked at 0 s, then rested 1 s three times, then 2 s, 4 s, 8 s...: about 6 asks in 15 s, where asking every
        // second would be 15.
        tokio::time::sleep(Duration::from_secs(15)).await;
        let asked = *asks.lock().unwrap();
        assert!((4..=8).contains(&asked), "{asked}");
        assert!(!listed.load(SeqCst));
        following.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
