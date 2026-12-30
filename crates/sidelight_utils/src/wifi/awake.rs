//! Keeping a phone reached over the network awake while Sidelight works on it. A locked phone left alone dozes between short
//! wakes and closes every connection as it falls asleep, an install's too. Apple's Wi-Fi-sync power assertion, asked
//! of the phone's assertion agent, keeps it awake while that connection stays open, up to the time asked for. One
//! asked for in the first seconds of a wake can be ended about 11 s into it (it was, wherever Apple's own device
//! service reached the phone too), so a second is asked for 7 s after the first, and kept once the first has had 12 s.

use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use idevice::{Idevice, IdeviceError, IdeviceService, ReadWrite, RsdService};
use plist::{Dictionary, Value};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::Error;
use crate::link::DeviceLink;

/// How long a phone may take to wake and take a connection before Sidelight gives up on it: a locked iPad dozed up to
/// 9 minutes at a time.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) const WAKE_WAIT: Duration = Duration::from_secs(600);
/// The same through a tunnel, which has already reached it: one that ends doesn't come back.
pub(crate) const TUNNEL_WAIT: Duration = Duration::from_secs(5);
/// How long one that took a request goes on being asked: just woken, it may drop the first.
const TOOK_ONE: Duration = Duration::from_secs(30);
pub(crate) const STAYED_ASLEEP: &str =
    "Device stayed asleep on Wi-Fi for 10 minutes: unlock it, or use a cable";

/// How a phone is kept awake; quicker in the tests.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    /// How long asking for an assertion may take, and how soon a phone that took no connection is asked again.
    ask: Duration,
    again: Duration,
    /// After the first assertion: when the second is asked for, and when it's known to have lasted.
    second: Duration,
    settled: Duration,
    /// How long each assertion lasts unless its connection closes sooner, and how often a new one takes its place.
    lasts: Duration,
    renew: Duration,
}

pub(crate) const PACE: Pace = Pace {
    ask: Duration::from_secs(10),
    again: Duration::from_secs(2),
    second: Duration::from_secs(7),
    settled: Duration::from_secs(12),
    lasts: Duration::from_secs(300),
    renew: Duration::from_secs(120),
};

/// The phone's assertion agent.
#[derive(Debug)]
pub struct Agent(Idevice);

impl IdeviceService for Agent {
    fn service_name() -> std::borrow::Cow<'static, str> {
        "com.apple.mobile.assertion_agent".into()
    }

    async fn from_stream(idevice: Idevice) -> Result<Self, IdeviceError> {
        Ok(Self(idevice))
    }
}

impl RsdService for Agent {
    fn rsd_service_name() -> std::borrow::Cow<'static, str> {
        "com.apple.mobile.assertion_agent.shim.remote".into()
    }

    async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
        let mut idevice = Idevice::new(stream, "Sidelight");
        idevice.rsd_checkin().await?;
        Ok(Self(idevice))
    }
}

/// An assertion the phone holds while its connection stays open; closed when dropped.
struct Held {
    open: JoinHandle<()>,
    at: Instant,
}

impl Held {
    /// Whether the phone has closed it.
    fn closed(&self) -> bool {
        self.open.is_finished()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.open.abort();
    }
}

/// Asks the phone at `way` for Apple's Wi-Fi-sync assertion, lasting `pace.lasts` unless its connection closes sooner.
async fn assert(way: &DeviceLink, pace: &Pace) -> Result<Held, Error> {
    let asking = async {
        let Agent(mut agent) = way.assertion_agent().await?;
        let asked = Dictionary::from_iter([
            (
                "CommandKey".to_owned(),
                Value::from("CommandCreateAssertion"),
            ),
            (
                "AssertionTypeKey".to_owned(),
                Value::from("AMDPowerAssertionTypeWirelessSync"),
            ),
            ("AssertionNameKey".to_owned(), Value::from("Sidelight")),
            (
                "AssertionTimeoutKey".to_owned(),
                Value::from(pace.lasts.as_secs_f64()),
            ),
        ]);
        let mut body = Vec::new();
        Value::Dictionary(asked).to_writer_xml(&mut body)?;
        let message = [(body.len() as u32).to_be_bytes().as_slice(), &body].concat();
        agent.send_raw(&message).await?;
        // It answers with an empty dictionary.
        let length = agent.read_raw(4).await?;
        let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]) as usize;
        if length > 1 << 16 {
            return Err(Error::Other(format!(
                "the assertion agent answered with {length} bytes"
            )));
        }
        let answer: Dictionary = plist::from_bytes(&agent.read_raw(length).await?)?;
        if let Some(error) = answer.get("Error") {
            return Err(Error::Other(format!(
                "the assertion agent refused: {error:?}"
            )));
        }
        Ok(agent)
    };
    let mut agent = tokio::time::timeout(pace.ask, asking)
        .await
        .map_err(|_| Error::Other("the assertion agent didn't answer in time".into()))??;
    // Held until the phone closes the connection, or this is dropped.
    let open = tokio::spawn(async move {
        while agent.read_any(64).await.is_ok_and(|read| !read.is_empty()) {}
    });
    Ok(Held {
        open,
        at: Instant::now(),
    })
}

/// Keeps a phone awake until dropped: the assertion that holds it, replaced with a new one before it runs out.
pub(crate) struct Awake(JoinHandle<()>);

impl Awake {
    /// Whether the phone has closed the assertion (it fell asleep anyway, or left), so this no longer holds it.
    fn lost(&self) -> bool {
        self.0.is_finished()
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Waits up to `within` for the phone `id` at `way` to take a connection, then keeps it awake until the result is
/// dropped.
async fn keep_awake(
    id: u32,
    way: DeviceLink,
    pace: Pace,
    within: Duration,
) -> Result<Awake, Error> {
    let started = Instant::now();
    let mut within = within;
    let held = loop {
        if started.elapsed() >= within {
            log::debug!("Device {id} on this Wi-Fi: not kept awake");
            return Err(Error::Other(STAYED_ASLEEP.into()));
        }
        let Ok(first) = assert(&way, &pace).await else {
            tokio::time::sleep(pace.again).await;
            continue;
        };
        within = within.max(TOOK_ONE);
        tokio::time::sleep(pace.second).await;
        // Closed this soon, it fell asleep: the next wake is waited for.
        if first.closed() {
            continue;
        }
        let Ok(second) = assert(&way, &pace).await else {
            continue;
        };
        tokio::time::sleep_until(first.at + pace.settled).await;
        if !second.closed() {
            break second;
        }
    };
    let took = started.elapsed().as_secs_f32();
    log::debug!("Device {id} on this Wi-Fi: kept awake, after {took:.1} s");
    Ok(Awake(tokio::spawn(renew(id, way, pace, held))))
}

/// Takes a new assertion every `pace.renew` and lets the one it replaces go, so the phone is never without; ends once
/// the phone closes the one held.
async fn renew(id: u32, way: DeviceLink, pace: Pace, mut held: Held) {
    let mut next = held.at + pace.renew;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            _ = &mut held.open => {
                log::debug!("Device {id} on this Wi-Fi: no longer kept awake: it closed the assertion");
                return;
            }
        }
        match assert(&way, &pace).await {
            Ok(new) => {
                held = new;
                next = held.at + pace.renew;
            }
            // Asked again soon, while the one held lasts.
            Err(e) => {
                log::debug!("Device {id} on this Wi-Fi: assertion not renewed: {e}");
                next = Instant::now() + pace.again;
            }
        }
    }
}

/// What keeps one phone awake, shared by everything working on it at once.
#[derive(Default)]
pub(crate) struct Keeper(Mutex<Weak<Awake>>);

/// Where phones are kept awake: a runtime of its own, so what keeps a phone awake outlasts the job that asked first.
/// Each job in the app runs on a runtime that ends with it, and Auto Refresh's runs only during a pass, while another
/// job may still be holding the phone.
static KEEPING: LazyLock<Option<tokio::runtime::Runtime>> = LazyLock::new(|| {
    let built = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("keeping phones awake")
        .enable_all()
        .build();
    built
        .inspect_err(|e| log::warn!("Phones are kept awake on each job's own runtime: {e}"))
        .ok()
});

/// `work` on `KEEPING` (always running), else on the caller's runtime.
pub(crate) fn spawn<F>(work: F) -> JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    match KEEPING.as_ref() {
        Some(keeping) => keeping.spawn(work),
        None => tokio::spawn(work),
    }
}

/// Stops asking a phone to stay awake if what asked gives up waiting (an install cancelled while the phone dozes).
struct Asking(tokio::task::AbortHandle);

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Keeper {
    /// Keeps the phone `id` at `way` awake until every result is dropped: as it is already, or once it has taken a
    /// connection within `within`.
    pub(crate) async fn hold(
        &self,
        id: u32,
        way: DeviceLink,
        pace: Pace,
        within: Duration,
    ) -> Result<Arc<Awake>, Error> {
        let mut kept = self.0.lock().await;
        if let Some(awake) = kept.upgrade().filter(|awake| !awake.lost()) {
            return Ok(awake);
        }
        let awake = match KEEPING.as_ref() {
            Some(keeping) => {
                let task = keeping.spawn(keep_awake(id, way, pace, within));
                let _asking = Asking(task.abort_handle());
                task.await.map_err(|e| Error::Other(e.to_string()))??
            }
            None => keep_awake(id, way, pace, within).await?,
        };
        let awake = Arc::new(awake);
        *kept = Arc::downgrade(&awake);
        Ok(awake)
    }
}

/// The phones kept awake through a tunnel, by device number, whichever job asked.
static TUNNELLED: std::sync::Mutex<Vec<(u32, Weak<Awake>)>> = std::sync::Mutex::new(Vec::new());

/// What keeps a phone awake for one job: its own asking, which goes on in the background while another's hold does.
pub(crate) struct Through {
    _theirs: Option<Arc<Awake>>,
    own: JoinHandle<Result<Arc<Awake>, Error>>,
}

impl Drop for Through {
    fn drop(&mut self) {
        self.own.abort();
    }
}

/// Keeps the phone `id` awake through this job's own `tunnel`. Ready at once if another job's tunnel already does.
pub(crate) async fn through(id: u32, tunnel: crate::remote::TunnelLink) -> Through {
    let own = spawn(async move {
        let way = DeviceLink::Tunnel(tunnel.clone());
        let awake = tunnel.1.hold(id, way, PACE, TUNNEL_WAIT).await?;
        let mut all = TUNNELLED.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, awake)| awake.strong_count() > 0);
        all.push((id, Arc::downgrade(&awake)));
        Ok(awake)
    });
    let mut through = Through { _theirs: None, own };
    loop {
        let theirs = {
            let all = TUNNELLED.lock().unwrap_or_else(|e| e.into_inner());
            let mut its = all.iter().filter(|(of, _)| *of == id);
            its.find_map(|(_, awake)| awake.upgrade().filter(|awake| !awake.lost()))
        };
        if theirs.is_some() {
            through._theirs = theirs;
            return through;
        }
        if through.own.is_finished() {
            log::info!("The device wasn't kept awake: locked, it may close a long install");
            return through;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tunnelled;

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use crate::Device;
    use crate::wifi::reach::tests::{UDID, fake_phone, keys, pairing, within};
    use std::sync::atomic::Ordering::SeqCst;

    const QUICK: Pace = Pace {
        ask: Duration::from_secs(2),
        again: Duration::from_millis(50),
        second: Duration::from_millis(300),
        settled: Duration::from_millis(600),
        lasts: Duration::from_secs(60),
        renew: Duration::from_secs(60),
    };
    const PHONE: (&str, &str, &str) = ("Test iPhone", "iPhone18,1", UDID);

    fn way(address: &str, keys: &crate::wifi::reach::tests::Keys) -> DeviceLink {
        let (address, pairing) = (address.parse().unwrap(), pairing(keys, "HOST-ID"));
        DeviceLink::Lockdown(Box::new(crate::wifi::OnWifi::new(address, pairing, "test")))
    }

    #[tokio::test]
    async fn a_phone_is_kept_awake_by_one_assertion_until_dropped() {
        let keys = keys();
        let heard = fake_phone("127.0.0.30", PHONE, &keys, (usize::MAX, false)).await;
        let awake = keep_awake(1, way("127.0.0.30", &keys), QUICK, Duration::from_secs(5))
            .await
            .unwrap();
        // Two asked for, the first let go once the second had lasted.
        assert_eq!(heard.assertions.load(SeqCst), 2);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 1).await);
        let asked = heard.asked.lock().unwrap().clone().unwrap();
        assert_eq!(asked["CommandKey"], "CommandCreateAssertion".into());
        assert_eq!(
            asked["AssertionTypeKey"],
            "AMDPowerAssertionTypeWirelessSync".into()
        );
        assert_eq!(asked["AssertionTimeoutKey"], Value::Real(60.0));

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!awake.lost());
        assert_eq!(heard.asserting.load(SeqCst), 1, "held for as long as kept");
        drop(awake);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 0).await);
    }

    /// Taken in the first seconds of a wake, the first can be ended about 11 s in; the second keeps the phone.
    #[tokio::test]
    async fn the_second_keeps_the_phone_when_it_ends_the_first() {
        let keys = keys();
        let heard = fake_phone("127.0.0.31", PHONE, &keys, (usize::MAX, false)).await;
        heard.ends_first.store(450, SeqCst);
        let awake = keep_awake(1, way("127.0.0.31", &keys), QUICK, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 2);
        assert_eq!(heard.asserting.load(SeqCst), 1);
        assert!(!awake.lost());
    }

    /// Ending everything taken early in the wake ends the second too: that's found 12 s after the first, and both are
    /// asked for again.
    #[tokio::test]
    async fn one_ending_both_is_found_and_both_asked_for_again() {
        let keys = keys();
        let heard = fake_phone("127.0.0.40", PHONE, &keys, (usize::MAX, false)).await;
        heard.cuts_early.store(450, SeqCst);
        let awake = keep_awake(1, way("127.0.0.40", &keys), QUICK, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 4);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 1).await);
        assert!(!awake.lost());
    }

    /// Ended before the second is asked for, the phone fell asleep: both are asked for again once it takes a
    /// connection.
    #[tokio::test]
    async fn a_phone_falling_asleep_at_once_is_asked_again() {
        let keys = keys();
        let heard = fake_phone("127.0.0.32", PHONE, &keys, (usize::MAX, false)).await;
        heard.ends_first.store(100, SeqCst);
        let _awake = keep_awake(1, way("127.0.0.32", &keys), QUICK, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 3);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 1).await);
    }

    #[tokio::test]
    async fn a_phone_taking_no_connection_is_asked_again_until_it_does() {
        let keys = keys();
        let heard = fake_phone("127.0.0.33", PHONE, &keys, (usize::MAX, false)).await;
        heard.left.store(true, SeqCst);
        let waking = heard.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            waking.left.store(false, SeqCst);
        });
        let started = Instant::now();
        let _awake = keep_awake(1, way("127.0.0.33", &keys), QUICK, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(400) + QUICK.settled);
        assert_eq!(heard.assertions.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn a_phone_staying_asleep_is_given_up_at_the_limit() {
        let keys = keys();
        let heard = fake_phone("127.0.0.34", PHONE, &keys, (usize::MAX, false)).await;
        heard.left.store(true, SeqCst);
        let started = Instant::now();
        let kept = keep_awake(
            1,
            way("127.0.0.34", &keys),
            QUICK,
            Duration::from_millis(500),
        );
        let kept = tokio::time::timeout(Duration::from_secs(3), kept)
            .await
            .expect("given up");
        assert_eq!(
            kept.err().unwrap().to_string(),
            Error::Other(STAYED_ASLEEP.into()).to_string()
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(heard.assertions.load(SeqCst), 0);
    }

    /// A refusal, or an answer too long to be one, is no assertion.
    #[tokio::test]
    async fn a_refusal_or_an_oversized_answer_is_no_assertion() {
        let keys = keys();
        let heard = fake_phone("127.0.0.39", PHONE, &keys, (usize::MAX, false)).await;
        heard.refuses.store(true, SeqCst);
        let refused = assert(&way("127.0.0.39", &keys), &QUICK)
            .await
            .err()
            .unwrap();
        assert!(refused.to_string().contains("refused"), "{refused}");
        heard.refuses.store(false, SeqCst);
        heard.oversized.store(true, SeqCst);
        let oversized = assert(&way("127.0.0.39", &keys), &QUICK)
            .await
            .err()
            .unwrap();
        assert!(
            oversized.to_string().contains("answered with"),
            "{oversized}"
        );
        assert_eq!(heard.asserting.load(SeqCst), 0);
    }

    /// A new assertion before the old one runs out, and only then the old one let go: never none.
    #[tokio::test]
    async fn the_assertion_is_replaced_before_it_runs_out() {
        let keys = keys();
        let heard = fake_phone("127.0.0.35", PHONE, &keys, (usize::MAX, false)).await;
        // Each lasts 0.7 s, just past the 0.6 s the first two are checked over, so runs out unless replaced.
        let pace = Pace {
            lasts: Duration::from_millis(700),
            renew: Duration::from_millis(200),
            ..QUICK
        };
        let _awake = keep_awake(1, way("127.0.0.35", &keys), pace, Duration::from_secs(5))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(heard.emptied.load(SeqCst), 0, "never without");
        assert!(heard.assertions.load(SeqCst) >= 2 + 4);
        assert!(
            within(Duration::from_millis(300), || heard.asserting.load(SeqCst)
                == 1)
            .await
        );
    }

    #[tokio::test]
    async fn everything_working_on_a_phone_at_once_shares_one() {
        let keys = keys();
        let heard = fake_phone("127.0.0.36", PHONE, &keys, (usize::MAX, false)).await;
        let keeper = Keeper::default();
        let wait = Duration::from_secs(5);
        let (one, two) = tokio::join!(
            keeper.hold(1, way("127.0.0.36", &keys), QUICK, wait),
            keeper.hold(1, way("127.0.0.36", &keys), QUICK, wait),
        );
        let (one, two) = (one.unwrap(), two.unwrap());
        assert!(Arc::ptr_eq(&one, &two));
        assert_eq!(heard.assertions.load(SeqCst), 2);
        drop(one);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(heard.asserting.load(SeqCst), 1, "held while any is");
        drop(two);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 0).await);
        // Asked for again afterwards.
        let _three = keeper
            .hold(1, way("127.0.0.36", &keys), QUICK, wait)
            .await
            .unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 4);
    }

    /// Kept awake on a runtime of its own: the job that asked first can end, its runtime with it, while another still
    /// holds the phone (an install and Auto Refresh at once).
    #[tokio::test]
    async fn it_outlasts_the_job_that_asked_first() {
        let keys = keys();
        let heard = fake_phone("127.0.0.42", PHONE, &keys, (usize::MAX, false)).await;
        let keeper = Arc::new(Keeper::default());
        let first_job = {
            let (keeper, way) = (keeper.clone(), way("127.0.0.42", &keys));
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                // The job's runtime ends with it, as each of the app's does.
                runtime.block_on(keeper.hold(1, way, QUICK, Duration::from_secs(5)))
            })
        };
        let awake = tokio::task::spawn_blocking(move || first_job.join().unwrap())
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!awake.lost(), "still kept awake");
        assert_eq!(heard.asserting.load(SeqCst), 1);
        drop(awake);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 0).await);
    }

    /// An install cancelled while the phone dozes: once the job gives up waiting, the phone isn't asked again.
    #[tokio::test]
    async fn a_wait_given_up_stops_asking() {
        let keys = keys();
        let heard = fake_phone("127.0.0.44", PHONE, &keys, (usize::MAX, false)).await;
        heard.left.store(true, SeqCst);
        let keeper = Keeper::default();
        let held = keeper.hold(1, way("127.0.0.44", &keys), QUICK, Duration::from_secs(5));
        let waited = tokio::time::timeout(Duration::from_millis(300), held).await;
        assert!(waited.is_err(), "still waiting when given up");
        // It wakes after: nothing is left asking it.
        heard.left.store(false, SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(heard.assertions.load(SeqCst), 0);
    }

    /// The phone closing the one held (asleep regardless, or gone): what holds it next asks for a new one.
    #[tokio::test]
    async fn one_the_phone_has_closed_is_asked_for_again() {
        let keys = keys();
        let heard = fake_phone("127.0.0.37", PHONE, &keys, (usize::MAX, false)).await;
        let keeper = Keeper::default();
        let wait = Duration::from_secs(5);
        let first = keeper
            .hold(1, way("127.0.0.37", &keys), QUICK, wait)
            .await
            .unwrap();
        heard.sleep.notify_waiters();
        assert!(within(Duration::from_secs(1), || first.lost()).await);
        let again = keeper
            .hold(1, way("127.0.0.37", &keys), QUICK, wait)
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &again));
        assert_eq!(heard.assertions.load(SeqCst), 4);
        assert!(within(Duration::from_secs(1), || heard.asserting.load(SeqCst) == 1).await);
    }

    /// A phone Sidelight found on Wi-Fi itself is kept awake at the real pace; any other device needs nothing.
    #[tokio::test]
    async fn a_phone_found_on_wifi_is_kept_awake_and_others_need_nothing() {
        let keys = keys();
        let heard = fake_phone("127.0.0.38", PHONE, &keys, (usize::MAX, false)).await;
        let (phone, _gone) = Device::on_wifi(
            UDID,
            "127.0.0.38".parse().unwrap(),
            pairing(&keys, "HOST-ID"),
        )
        .await
        .expect("listed");
        let started = Instant::now();
        let _awake = phone.kept_awake().await.unwrap();
        assert!(started.elapsed() >= PACE.settled);
        assert_eq!(heard.assertions.load(SeqCst), 2);
        let asked = heard.asked.lock().unwrap().clone().unwrap();
        assert_eq!(
            asked["AssertionTimeoutKey"],
            Value::Real(PACE.lasts.as_secs_f64())
        );
        // Held again while held: no more asked for.
        let _again = phone.kept_awake().await.unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 2);

        let elsewhere = Device {
            wifi_pairing: None,
            ..phone.clone()
        };
        let _not = elsewhere.kept_awake().await.unwrap();
        assert_eq!(heard.assertions.load(SeqCst), 2);
    }
}
