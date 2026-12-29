use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use futures::StreamExt;
use idevice::IdeviceError;
use idevice::usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdDevice, UsbmuxdListenEvent};

use crate::Device;
use tokio::time::timeout;

/// A phone appearing on Apple's device service (usbmuxd), or leaving it.
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    Attached(UsbmuxdDevice),
    Detached(u32),
    /// Whether the service answers: false once when it stops or isn't there, true once when it's back.
    Service(bool),
}

/// Reports the phones on the device service, then each one that comes or goes, until `report` returns false.
/// When the service stops, restarts, is replaced or hangs, every phone it listed is reported gone (a new one
/// renumbers them) and it's tried again every `retry`; connecting and each first answer get `setup_limit`.
pub async fn follow_devices<F, Fut>(
    addr: UsbmuxdAddr,
    retry: Duration,
    setup_limit: Duration,
    mut report: F,
) where
    F: FnMut(DeviceEvent) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut listed = BTreeSet::new();
    let mut answering = true;
    loop {
        match follow_once(&addr, setup_limit, &mut listed, &mut answering, &mut report).await {
            End::Stop => return,
            End::Lost(why) => {
                if answering {
                    log::warn!(
                        "Apple's device service isn't answering ({why}); trying again every {} s",
                        retry.as_secs_f32()
                    );
                }
            }
        }
        for id in std::mem::take(&mut listed) {
            log::debug!("Device service: phone {id} gone with the service");
            if !report(DeviceEvent::Detached(id)).await {
                return;
            }
        }
        if std::mem::replace(&mut answering, false) && !report(DeviceEvent::Service(false)).await {
            return;
        }
        tokio::time::sleep(retry).await;
    }
}

enum End {
    Stop,
    Lost(String),
}

/// One connection to the service, from connecting until it ends.
async fn follow_once<F, Fut>(
    addr: &UsbmuxdAddr,
    setup_limit: Duration,
    listed: &mut BTreeSet<u32>,
    answering: &mut bool,
    report: &mut F,
) -> End
where
    F: FnMut(DeviceEvent) -> Fut,
    Fut: Future<Output = bool>,
{
    let setup = async {
        let mut muxer = addr.connect(0).await?;
        let devices = muxer.get_devices().await?;
        Ok::<_, IdeviceError>((muxer, devices))
    };
    let (mut muxer, devices) = match timeout(setup_limit, setup).await {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => return End::Lost(e.to_string()),
        Err(_) => return End::Lost("no answer".into()),
    };
    // The list is reported only once the service agrees to tell of changes, so one that won't doesn't make the
    // phones come and go on every try.
    let mut events = match timeout(setup_limit, muxer.listen()).await {
        Ok(Ok(events)) => events,
        Ok(Err(e)) => return End::Lost(e.to_string()),
        Err(_) => return End::Lost("no answer to Listen".into()),
    };
    if !*answering {
        log::info!("Apple's device service is answering again");
        *answering = true;
        if !report(DeviceEvent::Service(true)).await {
            return End::Stop;
        }
    }
    for dev in devices.into_iter().filter(|dev| !left_out(dev)) {
        if listed.insert(dev.device_id) && !report(attached(dev)).await {
            return End::Stop;
        }
    }
    while let Some(event) = events.next().await {
        let event = match event {
            // The service also announces, to a new listener, the phones it just listed.
            Ok(UsbmuxdListenEvent::Connected(dev))
                if !left_out(&dev) && listed.insert(dev.device_id) =>
            {
                attached(dev)
            }
            Ok(UsbmuxdListenEvent::Disconnected(id)) if listed.remove(&id) => {
                log::debug!("Device service: phone {id} detached");
                DeviceEvent::Detached(id)
            }
            Ok(_) => continue,
            Err(e) => return End::Lost(e.to_string()),
        };
        if !report(event).await {
            return End::Stop;
        }
    }
    End::Lost("it closed the connection".into())
}

/// A device that was `silent` when it was listed, asked again every so often until it says what it is; none once the
/// service no longer lists it (its number may be another device's by then). A service that doesn't answer, restarting
/// perhaps, says neither.
pub async fn once_it_answers(
    service: UsbmuxdAddr,
    at: UsbmuxdDevice,
    every: Duration,
) -> Option<Device> {
    loop {
        tokio::time::sleep(every).await;
        let Ok(listed) = crate::service_devices(&service).await else {
            continue;
        };
        let same = |d: &UsbmuxdDevice| d.device_id == at.device_id && d.udid == at.udid;
        if !listed.iter().any(same) {
            return None;
        }
        let device = Device::listed_by(service.clone(), at.clone()).await;
        if !device.silent() {
            return Some(device);
        }
    }
}

/// Whether a phone that has just appeared should be the one chosen in the list: it's the phone last chosen (its number
/// changes when the service restarts or it's plugged in again) and something else is chosen, or the same phone over
/// a lesser way than this entry (`way`).
pub fn choose_again(chosen: Option<&str>, current: Option<&Device>, new: &Device) -> bool {
    if chosen != Some(new.udid.as_str()) {
        return false;
    }
    match current {
        Some(current) if current.udid == new.udid => way(new) > way(current),
        _ => true,
    }
}

/// What to choose once the chosen entry has gone: the same phone's best other entry (unplugged but still on Wi-Fi), else
/// the first in the list.
pub fn choice_after_leaving<'a>(devices: &'a [Device], gone: Option<&str>) -> Option<&'a Device> {
    let same = devices.iter().filter(|d| Some(d.udid.as_str()) == gone);
    same.max_by_key(|d| way(d)).or(devices.first())
}

/// How good a way to its device an entry is: the cable, then the service's Wi-Fi or an Apple TV's code, then a phone's.
pub fn way(device: &Device) -> u8 {
    match on_cable(device) {
        true => 2,
        false => (!device.phone_by_code()).into(),
    }
}

/// Whether the entry is the phone on the cable rather than over Wi-Fi.
pub fn on_cable(device: &Device) -> bool {
    matches!(
        device.usbmuxd_device.as_ref().map(|d| &d.connection_type),
        Some(Connection::Usb)
    )
}

/// Whether a device the service lists is left out: an Apple TV on its pairing page (listed under its address, not a
/// UDID), and on Windows and Linux a phone over Wi-Fi, which `wifi` finds.
pub fn left_out(dev: &UsbmuxdDevice) -> bool {
    dev.udid.contains(':')
        || (cfg!(any(windows, target_os = "linux"))
            && matches!(dev.connection_type, Connection::Network(_)))
}

fn attached(dev: UsbmuxdDevice) -> DeviceEvent {
    log::debug!(
        "Device service: phone {} attached ({:?})",
        dev.device_id,
        dev.connection_type
    );
    DeviceEvent::Attached(dev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::task::{JoinHandle, JoinSet};

    const WAIT: Duration = Duration::from_secs(5);

    /// A fake of Apple's device service, listing the given phones (usbmuxd number, UDID).
    /// Dropping it closes every connection, as stopping the service does.
    struct FakeService(JoinHandle<()>);

    impl FakeService {
        /// Stopped, its address free for another once this returns.
        async fn stop(mut self) {
            self.0.abort();
            let _ = (&mut self.0).await;
        }
    }

    impl Drop for FakeService {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum How {
        Answering,
        /// The first connection is held open and never answered, as by a service that has hung.
        SilentFirst,
        /// Lists its phones but refuses to tell of changes.
        RefusingListen,
        /// Lists its devices, but none can be reached: asleep.
        Asleep,
    }

    async fn start_service(at: SocketAddr, phones: &[(u32, &str)], how: How) -> FakeService {
        let listener = TcpListener::bind(at).await.unwrap();
        let phones: Vec<(u32, String)> = phones
            .iter()
            .map(|(id, udid)| (*id, udid.to_string()))
            .collect();
        FakeService(tokio::spawn(async move {
            let mut connections = JoinSet::new();
            for n in 0.. {
                let (socket, _) = listener.accept().await.unwrap();
                if how == How::SilentFirst && n == 0 {
                    connections.spawn(async move {
                        let _held = socket;
                        std::future::pending::<()>().await
                    });
                } else {
                    connections.spawn(serve(socket, phones.clone(), how));
                }
            }
        }))
    }

    fn attached(id: u32, udid: &str) -> plist::Dictionary {
        let mut properties = plist::Dictionary::new();
        properties.insert("ConnectionType".into(), "USB".into());
        properties.insert("DeviceID".into(), id.into());
        properties.insert("SerialNumber".into(), udid.into());
        let mut entry = plist::Dictionary::new();
        entry.insert("MessageType".into(), "Attached".into());
        entry.insert("DeviceID".into(), id.into());
        entry.insert("Properties".into(), properties.into());
        entry
    }

    async fn send(socket: &mut TcpStream, message: plist::Dictionary) {
        let mut body = Vec::new();
        plist::to_writer_xml(&mut body, &plist::Value::Dictionary(message)).unwrap();
        let mut packet = Vec::new();
        for field in [16 + body.len() as u32, 1, 8, 0] {
            packet.extend_from_slice(&field.to_le_bytes());
        }
        packet.extend_from_slice(&body);
        socket.write_all(&packet).await.unwrap();
    }

    async fn serve(mut socket: TcpStream, phones: Vec<(u32, String)>, how: How) {
        loop {
            let mut header = [0u8; 16];
            if socket.read_exact(&mut header).await.is_err() {
                return;
            }
            let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize - 16;
            let mut body = vec![0u8; length];
            socket.read_exact(&mut body).await.unwrap();
            let request: plist::Dictionary = plist::from_bytes(&body).unwrap();
            match request.get("MessageType").and_then(|v| v.as_string()) {
                Some("ListDevices") => {
                    let list: Vec<plist::Value> = phones
                        .iter()
                        .map(|(id, udid)| attached(*id, udid).into())
                        .collect();
                    let mut answer = plist::Dictionary::new();
                    answer.insert("DeviceList".into(), list.into());
                    send(&mut socket, answer).await;
                }
                Some("Listen") => {
                    let mut answer = plist::Dictionary::new();
                    answer.insert("MessageType".into(), "Result".into());
                    let refuse = how == How::RefusingListen;
                    answer.insert("Number".into(), u64::from(refuse).into());
                    send(&mut socket, answer).await;
                    if refuse {
                        continue;
                    }
                    // Apple's service announces the phones already there to a new listener.
                    for (id, udid) in &phones {
                        send(&mut socket, attached(*id, udid)).await;
                    }
                }
                Some("Connect") => {
                    let id = request
                        .get("DeviceID")
                        .and_then(|v| v.as_unsigned_integer());
                    let model = phones.iter().find(|p| Some(p.0.into()) == id).unwrap();
                    let mut answer = plist::Dictionary::new();
                    answer.insert("MessageType".into(), "Result".into());
                    let asleep = how == How::Asleep;
                    answer.insert("Number".into(), if asleep { 3 } else { 0 }.into());
                    send(&mut socket, answer).await;
                    if asleep {
                        return;
                    }
                    return lockdown(socket, &model.1).await;
                }
                other => panic!("unexpected request {other:?}"),
            }
        }
    }

    /// The device's own answer about itself, as one on Wi-Fi gives it outside a session: its model, no class.
    async fn lockdown(mut socket: TcpStream, model: &str) {
        while let Ok(length) = socket.read_u32().await {
            let mut body = vec![0u8; length as usize];
            socket.read_exact(&mut body).await.unwrap();
            let mut values = plist::Dictionary::new();
            values.insert("DeviceName".into(), "Test".into());
            values.insert("ProductType".into(), model.into());
            values.insert("ProductVersion".into(), "17.3.1".into());
            let mut answer = plist::Dictionary::new();
            answer.insert("Request".into(), "GetValue".into());
            answer.insert("Value".into(), values.into());
            let mut body = Vec::new();
            plist::to_writer_xml(&mut body, &plist::Value::Dictionary(answer)).unwrap();
            socket.write_u32(body.len() as u32).await.unwrap();
            socket.write_all(&body).await.unwrap();
        }
    }

    /// Issue #73: an Apple TV the device service lists was taken for an iPhone, so its app's updates were refused as
    /// another kind of device's.
    #[test]
    fn the_device_service_s_devices_are_known_for_what_they_are() {
        run(async {
            let at = free_address().await;
            let models = ["iPhone18,3", "iPad14,8", "AppleTV14,1", "AppleTV5,3"];
            let listed: Vec<_> = (1..).zip(models).collect();
            let _service = start_service(at, &listed, How::Answering).await;
            for (id, model) in listed {
                let dev = UsbmuxdDevice {
                    connection_type: Connection::Network([192, 168, 1, 9].into()),
                    udid: model.into(),
                    device_id: id,
                };
                let device = Device::listed_by(UsbmuxdAddr::TcpSocket(at), dev).await;
                assert_eq!(device.shown_name(), "Test", "{model}");
                assert_eq!(device.system.as_deref(), Some("17.3.1"), "{model}");
                assert_eq!(device.tablet, model.starts_with("iPad"), "{model}");
                assert_eq!(device.apple_tv, model.starts_with("AppleTV"), "{model}");
            }
        });
    }

    /// Asleep as it's listed, it isn't taken for an iPhone for good: it's asked again until it answers or goes.
    #[test]
    fn a_silent_device_is_asked_again() {
        run(async {
            let at = free_address().await;
            let service = UsbmuxdAddr::TcpSocket(at);
            let dev = |id| UsbmuxdDevice {
                connection_type: Connection::Usb,
                udid: "AppleTV14,1".into(),
                device_id: id,
            };
            let again = |id| once_it_answers(service.clone(), dev(id), Duration::from_millis(20));
            let asleep = start_service(at, &[(1, "AppleTV14,1")], How::Asleep).await;
            assert!(Device::listed_by(service.clone(), dev(1)).await.silent());
            let still = timeout(Duration::from_millis(300), again(1)).await;
            assert!(still.is_err(), "asked for as long as it's listed");
            assert!(again(2).await.is_none(), "gone from the list");
            asleep.stop().await;
            let waited = tokio::task::spawn_local(again(1));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                !waited.is_finished(),
                "the service restarting isn't it gone"
            );
            let _awake = start_service(at, &[(1, "AppleTV14,1")], How::Answering).await;
            let tv = timeout(WAIT, waited).await.unwrap().unwrap().unwrap();
            assert!(tv.apple_tv && !tv.silent());
            let mut other = dev(1);
            other.udid = "iPhone18,3".into();
            let other = once_it_answers(service.clone(), other, Duration::from_millis(20));
            assert!(other.await.is_none(), "its number is another device's now");
        });
    }

    async fn free_address() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
    }

    /// Follows the service at `at`, sending every event to the returned channel.
    fn follow(at: SocketAddr) -> (mpsc::UnboundedReceiver<DeviceEvent>, JoinHandle<()>) {
        let (tx, rx) = mpsc::unbounded_channel();
        // The listen stream isn't Send, so it runs on this thread, as in the app.
        let task = tokio::task::spawn_local(follow_devices(
            UsbmuxdAddr::TcpSocket(at),
            Duration::from_millis(50),
            Duration::from_millis(300),
            move |event| {
                let open = tx.send(event).is_ok();
                async move { open }
            },
        ));
        (rx, task)
    }

    /// Applies events to `phones` (usbmuxd number to UDID) until it matches `expected`.
    async fn wait_for(
        events: &mut mpsc::UnboundedReceiver<DeviceEvent>,
        phones: &mut BTreeMap<u32, String>,
        expected: &[(u32, &str)],
    ) {
        let expected: BTreeMap<u32, String> = expected
            .iter()
            .map(|(id, udid)| (*id, udid.to_string()))
            .collect();
        let deadline = tokio::time::Instant::now() + WAIT;
        while *phones != expected {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Some(DeviceEvent::Attached(dev))) => {
                    phones.insert(dev.device_id, dev.udid);
                }
                Ok(Some(DeviceEvent::Detached(id))) => {
                    phones.remove(&id);
                }
                Ok(Some(DeviceEvent::Service(_))) => {}
                Ok(None) => panic!("stopped following with {phones:?}, expected {expected:?}"),
                Err(_) => panic!("still {phones:?} after {WAIT:?}, expected {expected:?}"),
            }
        }
    }

    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, test);
    }

    #[test]
    fn a_restarted_service_is_followed_again() {
        run(async {
            let at = free_address().await;
            let service = start_service(at, &[(1, "PHONE-A")], How::Answering).await;
            let (mut events, _task) = follow(at);
            let mut phones = BTreeMap::new();
            wait_for(&mut events, &mut phones, &[(1, "PHONE-A")]).await;

            // Stopped: every phone it listed is gone.
            service.stop().await;
            wait_for(&mut events, &mut phones, &[]).await;

            // Back, renumbering its phones.
            let _service =
                start_service(at, &[(7, "PHONE-A"), (8, "PHONE-B")], How::Answering).await;
            wait_for(&mut events, &mut phones, &[(7, "PHONE-A"), (8, "PHONE-B")]).await;
        });
    }

    /// The next report of whether the service answers, skipping phones coming and going.
    async fn next_service_report(events: &mut mpsc::UnboundedReceiver<DeviceEvent>) -> bool {
        loop {
            match tokio::time::timeout(WAIT, events.recv()).await {
                Ok(Some(DeviceEvent::Service(answering))) => return answering,
                Ok(Some(_)) => {}
                Ok(None) => panic!("stopped following"),
                Err(_) => panic!("no report of the service after {WAIT:?}"),
            }
        }
    }

    #[test]
    fn a_missing_service_is_reported_once_and_its_return_too() {
        run(async {
            let at = free_address().await;
            let (mut events, _task) = follow(at);
            assert!(
                !next_service_report(&mut events).await,
                "nothing there: missing"
            );

            let service = start_service(at, &[(1, "PHONE-A")], How::Answering).await;
            assert!(next_service_report(&mut events).await, "started: answering");
            service.stop().await;
            assert!(!next_service_report(&mut events).await, "stopped: missing");

            // Several failed tries in a row are one report, not one each.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _service = start_service(at, &[(2, "PHONE-A")], How::Answering).await;
            assert!(next_service_report(&mut events).await, "back: answering");
        });
    }

    #[test]
    fn a_tv_on_its_pairing_page_is_not_listed() {
        run(async {
            let at = free_address().await;
            // As Apple's service lists an Apple TV on its pairing page.
            let phones = [(659, "fff48:e1:5c:80:18:cffff"), (1, "PHONE-A")];
            let _service = start_service(at, &phones, How::Answering).await;
            let (mut events, _task) = follow(at);
            wait_for(&mut events, &mut BTreeMap::new(), &[(1, "PHONE-A")]).await;
        });
    }

    #[test]
    fn a_service_started_later_is_found() {
        run(async {
            let at = free_address().await;
            let (mut events, _task) = follow(at);
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _service = start_service(at, &[(3, "PHONE-A")], How::Answering).await;
            wait_for(&mut events, &mut BTreeMap::new(), &[(3, "PHONE-A")]).await;
        });
    }

    #[test]
    fn a_service_that_stops_answering_is_tried_again() {
        run(async {
            let at = free_address().await;
            let _service = start_service(at, &[(2, "PHONE-A")], How::SilentFirst).await;
            let (mut events, _task) = follow(at);
            wait_for(&mut events, &mut BTreeMap::new(), &[(2, "PHONE-A")]).await;
        });
    }

    #[test]
    fn following_stops_once_nobody_listens() {
        run(async {
            let at = free_address().await;
            let _service = start_service(at, &[(1, "PHONE-A")], How::Answering).await;
            let (events, task) = follow(at);
            drop(events);
            tokio::time::timeout(WAIT, task)
                .await
                .expect("still following with nobody listening")
                .unwrap();
        });
    }

    #[test]
    fn a_service_refusing_to_tell_of_changes_shows_no_phones() {
        run(async {
            let at = free_address().await;
            let _service = start_service(at, &[(1, "PHONE-A")], How::RefusingListen).await;
            let (mut events, _task) = follow(at);
            // Several tries' worth: no phone is reported, so none comes and goes every try; the service counts as
            // not answering, once.
            let mut got = Vec::new();
            let until = tokio::time::Instant::now() + Duration::from_millis(400);
            while let Ok(Some(event)) = tokio::time::timeout_at(until, events.recv()).await {
                got.push(format!("{event:?}"));
            }
            assert_eq!(got, ["Service(false)"]);
        });
    }

    #[test]
    fn following_stops_when_nobody_listens_as_the_service_goes() {
        run(async {
            let at = free_address().await;
            let service = start_service(at, &[(1, "PHONE-A")], How::Answering).await;
            let (mut events, task) = follow(at);
            wait_for(&mut events, &mut BTreeMap::new(), &[(1, "PHONE-A")]).await;
            drop(events);
            drop(service);
            tokio::time::timeout(WAIT, task)
                .await
                .expect("still following with nobody listening")
                .unwrap();
        });
    }

    #[test]
    fn a_phone_that_never_answers_its_name_does_not_hold_up_the_list() {
        run(async {
            let at = free_address().await;
            let _service = start_service(at, &[], How::SilentFirst).await;
            let dev = UsbmuxdDevice {
                connection_type: Connection::Usb,
                udid: "PHONE-A".into(),
                device_id: 1,
            };
            let named = tokio::time::timeout(
                WAIT,
                crate::device::name_of(
                    &dev.to_provider(UsbmuxdAddr::TcpSocket(at), "test"),
                    Duration::from_millis(300),
                    None,
                ),
            )
            .await
            .expect("timed out waiting for the name");
            assert_eq!(named, None);
        });
    }

    #[test]
    fn on_windows_and_linux_the_services_wifi_entries_are_left_out() {
        let over = |connection_type| UsbmuxdDevice {
            connection_type,
            udid: "00008110-000000000000000A".into(),
            device_id: 1,
        };
        assert!(!left_out(&over(Connection::Usb)));
        let wifi = over(Connection::Network([192, 168, 1, 9].into()));
        assert_eq!(left_out(&wifi), cfg!(any(windows, target_os = "linux")));
    }

    fn phone(id: u32, udid: &str, cable: bool) -> Device {
        let connection_type = if cable {
            Connection::Usb
        } else {
            Connection::Network([192, 168, 1, 9].into())
        };
        Device {
            name: udid.into(),
            udid: udid.into(),
            device_id: id,
            usbmuxd_device: Some(UsbmuxdDevice {
                connection_type,
                udid: udid.into(),
                device_id: id,
            }),
            tunnel: None,
            is_mac: false,
            tablet: false,
            apple_tv: false,
            system: None,
            wifi_pairing: None,
            coded: false,
        }
    }

    fn this_mac() -> Device {
        Device {
            name: "This Mac".into(),
            udid: "MAC".into(),
            device_id: u32::MAX,
            usbmuxd_device: None,
            tunnel: None,
            is_mac: true,
            tablet: false,
            apple_tv: false,
            system: None,
            wifi_pairing: None,
            coded: false,
        }
    }

    #[test]
    fn the_chosen_phone_is_chosen_again_when_it_returns() {
        let (ipad, iphone, mac) = (phone(7, "IPAD", true), phone(8, "IPHONE", true), this_mac());
        // The iPad was chosen; while it was gone the Mac, another phone or nothing stood in.
        assert!(choose_again(Some("IPAD"), Some(&mac), &ipad));
        assert!(choose_again(Some("IPAD"), Some(&iphone), &ipad));
        assert!(choose_again(Some("IPAD"), None, &ipad));
        // Another phone coming back doesn't take over.
        assert!(!choose_again(Some("IPAD"), Some(&mac), &iphone));
        assert!(!choose_again(None, Some(&mac), &ipad));
        // Already chosen: its cable entry takes over from its Wi-Fi one, never the other way round.
        let ipad_wifi = phone(9, "IPAD", false);
        assert!(choose_again(Some("IPAD"), Some(&ipad_wifi), &ipad));
        assert!(!choose_again(Some("IPAD"), Some(&ipad), &ipad_wifi));
    }

    #[test]
    fn the_chosen_phone_stays_chosen_on_wifi_when_unplugged() {
        let (iphone, ipad_wifi, mac) = (
            phone(8, "IPHONE", true),
            phone(9, "IPAD", false),
            this_mac(),
        );
        let left = [mac.clone(), iphone.clone(), ipad_wifi];
        assert_eq!(
            choice_after_leaving(&left, Some("IPAD")).map(|d| d.device_id),
            Some(9)
        );
        // Gone altogether: the first device stands in, as before.
        let left = [mac, iphone];
        assert_eq!(
            choice_after_leaving(&left, Some("IPAD")).map(|d| d.device_id),
            Some(u32::MAX)
        );
        assert!(choice_after_leaving(&[], Some("IPAD")).is_none());
    }

    #[test]
    fn a_phones_code_gives_way_to_the_device_service() {
        let coded = |apple_tv| Device::coded("Den".into(), "IPAD".into(), (apple_tv, false), None);
        let (by_code, cable, wifi) = (
            coded(false),
            phone(7, "IPAD", true),
            phone(9, "IPAD", false),
        );
        assert!(choose_again(Some("IPAD"), Some(&by_code), &cable));
        assert!(choose_again(Some("IPAD"), Some(&by_code), &wifi));
        assert!(!choose_again(Some("IPAD"), Some(&wifi), &by_code));
        for left in [[wifi.clone(), by_code.clone()], [by_code, wifi.clone()]] {
            let next = choice_after_leaving(&left, Some("IPAD")).unwrap();
            assert_eq!(next.device_id, 9);
        }
        // An Apple TV's code is as good as the service's Wi-Fi.
        assert!(!choose_again(Some("IPAD"), Some(&coded(true)), &wifi));
    }
}
