//! Sidelight's notices among the system's notifications.
//!
//! On Linux every notice goes out on one D-Bus connection, kept while Sidelight runs. GNOME Shell takes a notice away
//! as soon as the connection that sent it closes, whenever it can match the sender to an app with a window open
//! (`notificationDaemon.js`, `_onNameVanished`). notify-rust opens a connection for each notice and closes it with
//! the handle, so while Sidelight's window was open every notice vanished unseen.

/// Shows a notification from Sidelight: `summary` as its title, `body` under it. On Linux a thread of its own sends
/// it, so a slow or stuck desktop D-Bus never holds up the caller (the window's thread among them).
pub fn show(summary: &str, body: &str) {
    log::info!("Notice: {body}");
    #[cfg(test)]
    SHOWN.with_borrow_mut(|shown| shown.push(body.into()));
    if cfg!(test) {
        return;
    }
    #[cfg(target_os = "linux")]
    linux::queue(summary, body, None);
    #[cfg(not(target_os = "linux"))]
    {
        let sent = notify_rust::Notification::new()
            .summary(summary)
            .body(body)
            .show();
        if let Err(e) = sent {
            log::warn!("Couldn't show the notice: {e}");
        }
    }
}

#[cfg(test)]
thread_local! {
    /// What a test's own thread has shown, in place of notices on the computer running it.
    static SHOWN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn shown() -> Vec<String> {
    SHOWN.take()
}

/// The same, for a program about to quit: returns once the notice has gone out (at most a few seconds).
pub fn show_before_quitting(summary: &str, body: &str) {
    #[cfg(target_os = "linux")]
    {
        let (done, gone) = std::sync::mpsc::sync_channel(1);
        linux::queue(summary, body, Some(done));
        let _ = gone.recv_timeout(std::time::Duration::from_secs(6));
    }
    #[cfg(not(target_os = "linux"))]
    show(summary, body);
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::zvariant::Value;

    struct Notice {
        summary: String,
        body: String,
        done: Option<SyncSender<()>>,
    }

    /// Hands the notice to the notices thread, started with the first one.
    pub(super) fn queue(summary: &str, body: &str, done: Option<SyncSender<()>>) {
        static NOTICES: OnceLock<Sender<Notice>> = OnceLock::new();
        let notices = NOTICES.get_or_init(|| {
            let (notices, waiting) = mpsc::channel();
            let thread = std::thread::Builder::new().name("notices".into());
            if let Err(e) = thread.spawn(move || deliver(waiting)) {
                log::warn!("No notices thread: {e}");
            }
            notices
        });
        let notice = Notice {
            summary: summary.to_owned(),
            body: body.to_owned(),
            done,
        };
        if notices.send(notice).is_err() {
            log::warn!("Couldn't show the notice: no notices thread");
        }
    }

    /// The notices thread: owns the connection, and sends each notice as it comes.
    fn deliver(waiting: Receiver<Notice>) {
        let mut bus = None;
        for notice in waiting {
            let wait = Duration::from_secs(5);
            let session = || {
                within(
                    wait,
                    zbus::connection::Builder::session().map(|b| b.method_timeout(wait)),
                )
            };
            if let Err(e) = send(&mut bus, session, &notice.summary, &notice.body) {
                log::warn!("Couldn't show the notice: {e}");
            }
            if let Some(done) = notice.done {
                let _ = done.send(());
            }
        }
    }

    /// Sends a notice on the kept connection, connecting first if there's none. Only a connection that has closed
    /// (the desktop's D-Bus restarted, say) is replaced, once: a refusal or a late answer leaves it, as dropping it
    /// would take down the notices on screen. Returns the notice's number.
    pub(super) fn send(
        bus: &mut Option<Connection>,
        connect: impl FnOnce() -> zbus::Result<Connection>,
        summary: &str,
        body: &str,
    ) -> zbus::Result<u32> {
        if let Some(kept) = bus.as_ref() {
            match notify(kept, summary, body) {
                Err(zbus::Error::InputOutput(e)) if e.kind() != std::io::ErrorKind::TimedOut => {}
                result => return result,
            }
        }
        notify(bus.insert(connect()?), summary, body)
    }

    /// Connects with `builder`, giving up after `wait`: a method timeout doesn't cover the bus's first answer.
    pub(crate) fn within(
        wait: Duration,
        builder: zbus::Result<zbus::connection::Builder<'_>>,
    ) -> zbus::Result<Connection> {
        let made = std::pin::pin!(async { builder?.build().await });
        let late = std::pin::pin!(async_io::Timer::after(wait));
        match async_io::block_on(futures::future::select(made, late)) {
            futures::future::Either::Left((made, _)) => made.map(Connection::from),
            futures::future::Either::Right(_) => {
                Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
            }
        }
    }

    /// The notification service's Notify: Sidelight's name and icon, which a desktop shows as the notice's sender
    /// (GNOME's heading when it matches no window, KDE's always), no actions, no hints, the desktop's own time on
    /// screen. (No desktop-entry hint: with it GNOME ties even a notice sent with no window open to the app, and takes
    /// it down when Sidelight quits.)
    fn notify(bus: &Connection, summary: &str, body: &str) -> zbus::Result<u32> {
        let hints: HashMap<&str, Value> = HashMap::new();
        let none: Vec<&str> = Vec::new();
        let icon = icon(
            dirs::data_dir(),
            std::env::var_os("APPDIR").map(PathBuf::from),
        );
        bus.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                crate::APP_NAME,
                0u32,
                icon,
                summary,
                body,
                none,
                hints,
                -1i32,
            ),
        )?
        .body()
        .deserialize()
    }

    /// Sidelight's icon, by its path: the copy its menu entry put in the data folder (`menu_entry.rs`), still there
    /// in the notices list after Sidelight quits; else the AppImage's own while it runs; else none.
    pub(super) fn icon(data: Option<PathBuf>, appdir: Option<PathBuf>) -> String {
        let picture = format!("icons/hicolor/256x256/apps/{}.png", crate::defaults::APP_ID);
        [data, appdir.map(|dir| dir.join("usr/share"))]
            .into_iter()
            .flatten()
            .map(|share| share.join(&picture))
            .find(|path| path.is_file())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) mod tests {
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use zbus::blocking::Connection;

        /// Who sent each notice, its words, and the sender's name it came with.
        type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

        /// A stand-in notification service that keeps who sent each notice and what it said, answering after
        /// the given wait.
        struct StandIn(Seen, Duration);

        #[zbus::interface(name = "org.freedesktop.Notifications")]
        impl StandIn {
            #[allow(clippy::too_many_arguments)]
            fn notify(
                &self,
                #[zbus(header)] header: zbus::message::Header<'_>,
                app: String,
                _replaces: u32,
                _icon: String,
                summary: String,
                body: String,
                _actions: Vec<String>,
                _hints: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                _timeout: i32,
            ) -> u32 {
                std::thread::sleep(self.1);
                let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
                let mut seen = self.0.lock().unwrap();
                seen.push((sender, format!("{summary}: {body}"), app));
                seen.len() as u32
            }
        }

        /// A bus of the test's own with no service folders, so no notification service on the computer can be
        /// started on it; gone when the test ends.
        pub(crate) struct PrivateBus(Child, pub(crate) String);

        impl Drop for PrivateBus {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

        pub(crate) fn private_bus() -> Option<PrivateBus> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let config = std::env::temp_dir()
                .join(format!("sidelight-notices-{}-{n}.conf", std::process::id()));
            std::fs::write(&config, CONFIG).ok()?;
            let daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut bus = daemon.ok().map(|daemon| PrivateBus(daemon, String::new()));
            if let Some(PrivateBus(daemon, address)) = bus.as_mut() {
                if let Some(out) = daemon.stdout.take() {
                    let _ = BufReader::new(out).read_line(address);
                }
                *address = address.trim().to_owned();
            }
            // Read by now: the daemon prints its address after its configuration.
            let _ = std::fs::remove_file(&config);
            bus.filter(|bus| !bus.1.is_empty())
        }

        fn connect(address: &str) -> zbus::Result<Connection> {
            connect_waiting(address, Duration::from_secs(5))
        }

        fn connect_waiting(address: &str, wait: Duration) -> zbus::Result<Connection> {
            let builder =
                zbus::connection::Builder::address(address).map(|b| b.method_timeout(wait));
            super::within(Duration::from_secs(5), builder)
        }

        /// A private bus with the stand-in on it, its connection, and what it has seen.
        fn stand_in(answer_after: Duration) -> Option<(PrivateBus, Connection, Seen)> {
            let bus = private_bus()?;
            let seen = Seen::default();
            let service = zbus::connection::Builder::address(bus.1.as_str())
                .and_then(|b| b.name("org.freedesktop.Notifications"))
                .and_then(|b| {
                    b.serve_at(
                        "/org/freedesktop/Notifications",
                        StandIn(seen.clone(), answer_after),
                    )
                });
            let service = super::within(Duration::from_secs(5), service).unwrap();
            Some((bus, service, seen))
        }

        #[test]
        fn notices_share_one_connection() {
            let Some((bus, _service, seen)) = stand_in(Duration::ZERO) else {
                eprintln!("no dbus-daemon here: skipped");
                return;
            };
            let mut kept = None;
            assert_eq!(
                super::send(&mut kept, || connect(&bus.1), "Sidelight", "first").unwrap(),
                1
            );
            let never = || panic!("a working connection is kept");
            assert_eq!(
                super::send(&mut kept, never, "Sidelight", "second").unwrap(),
                2
            );

            let seen = seen.lock().unwrap();
            assert_eq!(seen[0].1, "Sidelight: first");
            assert_eq!(seen[1].1, "Sidelight: second");
            assert_eq!(seen[0].0, seen[1].0, "both notices came on one connection");
            assert_eq!(
                seen[0].2, "Sidelight",
                "named as Sidelight, not by its program file"
            );
        }

        /// The data folder's copy first (it outlasts the AppImage's), then the AppImage's own, then none.
        #[test]
        fn the_icon_outlasting_sidelight_comes_first() {
            let root =
                std::env::temp_dir().join(format!("sidelight-notice-icon-{}", std::process::id()));
            let (data, appdir) = (root.join("data"), root.join("appdir"));
            let picture = format!("icons/hicolor/256x256/apps/{}.png", crate::defaults::APP_ID);
            let icon = || super::icon(Some(data.clone()), Some(appdir.clone()));
            assert_eq!(icon(), "");
            let packaged = appdir.join("usr/share").join(&picture);
            std::fs::create_dir_all(packaged.parent().unwrap()).unwrap();
            std::fs::write(&packaged, b"png").unwrap();
            assert_eq!(icon(), packaged.to_string_lossy());
            let kept = data.join(&picture);
            std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
            std::fs::write(&kept, b"png").unwrap();
            assert_eq!(icon(), kept.to_string_lossy());
            assert_eq!(super::icon(None, None), "");
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn only_a_closed_connection_is_replaced() {
            let Some((bus, _service, seen)) = stand_in(Duration::ZERO) else {
                eprintln!("no dbus-daemon here: skipped");
                return;
            };
            // A connection to a bus that has gone: its notice fails, and a new connection sends it.
            let gone = private_bus().unwrap();
            let mut kept = Some(connect(&gone.1).unwrap());
            drop(gone);
            assert_eq!(
                super::send(&mut kept, || connect(&bus.1), "Sidelight", "after").unwrap(),
                1
            );
            assert_eq!(seen.lock().unwrap()[0].1, "Sidelight: after");

            // A refusal (no service there) comes back as it is, and the connection stays.
            let empty = private_bus().unwrap();
            let mut kept = Some(connect(&empty.1).unwrap());
            let never = || panic!("a refused notice keeps its connection");
            assert!(super::send(&mut kept, never, "Sidelight", "nobody").is_err());
            assert!(kept.is_some());

            // So does a late answer.
            let (slow, _slow_service, _) = stand_in(Duration::from_millis(600)).unwrap();
            let mut kept = Some(connect_waiting(&slow.1, Duration::from_millis(100)).unwrap());
            let never = || panic!("a late notice keeps its connection");
            let late = super::send(&mut kept, never, "Sidelight", "late");
            assert!(
                matches!(late, Err(zbus::Error::InputOutput(e)) if e.kind() == std::io::ErrorKind::TimedOut)
            );
            assert!(kept.is_some());
        }
    }
}
