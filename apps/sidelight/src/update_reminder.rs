//! Settings' "Remind Me to Update My Devices" (off by default): each time a device connects, whether Apple has a newer
//! system for it. What's found is kept in `reminder.json` in the data folder; `screen/update_reminder.rs` shows it.
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sidelight_utils::Device;
use sidelight_utils::system_updates::{self, Newest, Running};

use crate::defaults::{change_kept, kept};
use crate::self_update::{DAY, now};

/// How long after Apple's list couldn't be read before it's asked for again.
const HOUR: u64 = 60 * 60;

/// How long a device has to say what it runs.
const ANSWER: Duration = Duration::from_secs(30);

/// A device with a newer system waiting for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub udid: String,
    pub name: String,
    /// Such as "iOS 27.3.1".
    pub system: String,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    name: String,
    /// The newer system it could have, and when that was found (seconds since 1970).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting: Option<(String, u64)>,
    /// The last one its box was closed for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told: Option<String>,
    /// When it was last reached from anywhere: such a device isn't in the window's list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reached: Option<u64>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    /// Apple's newest for each model, and when to ask again.
    #[serde(default)]
    newest: Newest,
    #[serde(default)]
    ask_after: u64,
    #[serde(default)]
    devices: BTreeMap<String, Known>,
}

/// A device that has connected.
struct Seen {
    udid: String,
    name: String,
    system: &'static str,
    running: Running,
    away: bool,
}

impl Saved {
    /// Whether to ask Apple again; a time further off than a day is a clock since put right.
    fn stale(&self, now: u64) -> bool {
        now >= self.ask_after || self.ask_after > now + DAY.as_secs()
    }

    fn note(&mut self, seen: &Seen, now: u64) {
        if self.newest.is_empty() {
            return;
        }
        let Some(version) = seen.running.behind(&self.newest) else {
            self.devices.remove(&seen.udid);
            return;
        };
        let system = format!("{} {version}", seen.system);
        let known = self.devices.entry(seen.udid.clone()).or_default();
        known.name.clone_from(&seen.name);
        known.reached = seen.away.then_some(now);
        if known.waiting.as_ref().map(|(s, _)| s) != Some(&system) {
            known.waiting = Some((system, now));
        }
    }

    /// The devices to tell of in a window opened at `opened`: found before then, and sure not to have been updated
    /// since. Updating restarts a device, so one checked and still `connected` hasn't.
    fn due(&self, connected: &HashSet<String>, opened: u64, now: u64) -> Vec<Offer> {
        let sure = |udid: &String, known: &Known| {
            let lately = |at| now < at + DAY.as_secs();
            connected.contains(udid) || known.reached.is_some_and(lately)
        };
        self.devices
            .iter()
            .filter(|(udid, known)| sure(udid, known))
            .filter_map(|(udid, known)| {
                let (system, found) = known.waiting.as_ref()?;
                let due = *found < opened && known.told.as_ref() != Some(system);
                due.then(|| Offer {
                    udid: udid.clone(),
                    name: known.name.clone(),
                    system: system.clone(),
                })
            })
            .collect()
    }

    fn told(&mut self, offers: &[Offer]) {
        for offer in offers {
            if let Some(known) = self.devices.get_mut(&offer.udid) {
                known.told = Some(offer.system.clone());
            }
        }
    }
}

const KEPT: &str = "reminder.json";

fn load() -> Saved {
    kept(KEPT)
}

fn change(how: impl FnOnce(&mut Saved)) {
    change_kept(KEPT, how);
}

pub(crate) fn due(connected: &HashSet<String>, opened: u64) -> Vec<Offer> {
    load().due(connected, opened, now())
}

pub(crate) fn told(offers: &[Offer]) {
    change(|saved| saved.told(offers));
}

fn switched_on() -> bool {
    crate::screen::saved_settings().remind_updates()
}

/// A device the window lists has connected: one paired by a code is reached first. True once it has said what it runs.
pub(crate) async fn check(device: Device) -> bool {
    if let Ok(device) = crate::install::reach_by_code(&device).await
        && let Some(seen) = ask(&device, false).await
    {
        look(seen).await;
        return true;
    }
    false
}

/// A device has been reached from anywhere; whoever reached it doesn't wait for Apple.
pub(crate) async fn reached(device: &Device) {
    if switched_on()
        && let Some(seen) = ask(device, true).await
    {
        drop(crate::background::run(
            crate::background::Threads::One,
            move || look(seen),
        ));
    }
}

async fn ask(device: &Device, away: bool) -> Option<Seen> {
    let running = tokio::time::timeout(ANSWER, device.running()).await;
    Some(Seen {
        udid: device.udid.clone(),
        name: device.shown_name().into(),
        system: device.system_name(),
        running: running.ok()??,
        away,
    })
}

async fn look(seen: Seen) {
    // Devices that connect together share one answer from Apple.
    static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _held = ASKING.lock().await;
    if !switched_on() {
        return;
    }
    if load().stale(now()) {
        let found = system_updates::newest().await;
        change(|saved| match found {
            Ok(newest) => {
                saved.newest = newest;
                saved.ask_after = now() + DAY.as_secs();
            }
            Err(e) => {
                log::info!("Reminder to update: {e}");
                saved.ask_after = now() + HOUR;
            }
        });
    }
    change(|saved| saved.note(&seen, now()));
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;

    fn seen(udid: &str, version: &str) -> Seen {
        Seen {
            udid: udid.into(),
            name: format!("{udid}'s name"),
            system: "iOS",
            running: Running {
                model: "iPhone18,3".into(),
                version: version.into(),
                build: "24C101".into(),
            },
            away: false,
        }
    }

    fn offering(version: &str) -> Saved {
        Saved {
            newest: [("iPhone18,3".into(), version.into())].into(),
            ..Default::default()
        }
    }

    fn listed(udids: &[&str]) -> HashSet<String> {
        udids.iter().map(|u| u.to_string()).collect()
    }

    fn systems(offers: &[Offer]) -> Vec<(&str, &str)> {
        let each = offers.iter();
        each.map(|o| (o.udid.as_str(), o.system.as_str())).collect()
    }

    #[test]
    fn found_while_the_window_is_open_it_waits_for_the_next_opening() {
        let mut saved = offering("27.3.1");
        saved.note(&seen("A", "27.2.1"), NOW);
        assert!(saved.due(&listed(&["A"]), NOW - 5, NOW).is_empty());
        assert!(saved.due(&listed(&["A"]), NOW, NOW).is_empty());
        let due = saved.due(&listed(&["A"]), NOW + 5, NOW + 5);
        assert_eq!(systems(&due), [("A", "iOS 27.3.1")]);
        assert_eq!(due[0].name, "A's name");
        // Connecting again doesn't make it new.
        saved.note(&seen("A", "27.2.1"), NOW + 9);
        assert_eq!(saved.due(&listed(&["A"]), NOW + 5, NOW + 9).len(), 1);
    }

    /// One that has gone may have been updated since, so it's told of once it connects again.
    #[test]
    fn a_device_updated_meanwhile_is_never_told_of() {
        let mut saved = offering("27.3.1");
        saved.note(&seen("A", "27.2.1"), NOW);
        assert!(saved.due(&listed(&[]), NOW + 5, NOW + 5).is_empty());
        saved.note(&seen("A", "27.3.1"), NOW + 9);
        assert!(saved.due(&listed(&["A"]), NOW + 5, NOW + 9).is_empty());
    }

    #[test]
    fn each_new_system_is_told_of_once_for_each_device() {
        let mut saved = offering("27.3.1");
        saved.note(&seen("A", "27.2.1"), NOW);
        saved.note(&seen("B", "27.2.1"), NOW);
        let both = listed(&["A", "B"]);
        let due = saved.due(&both, NOW + 5, NOW + 5);
        assert_eq!(systems(&due), [("A", "iOS 27.3.1"), ("B", "iOS 27.3.1")]);
        saved.told(&due[..1]);
        let due = saved.due(&both, NOW + 5, NOW + 5);
        assert_eq!(systems(&due), [("B", "iOS 27.3.1")]);
        saved.told(&due);
        // The same at every later connection and opening, until there's a newer one.
        saved.note(&seen("A", "27.2.1"), NOW + 50);
        assert!(saved.due(&both, NOW + 90, NOW + 90).is_empty());
        saved.newest = offering("27.4").newest;
        saved.note(&seen("A", "27.2.1"), NOW + 100);
        assert!(saved.due(&both, NOW + 90, NOW + 100).is_empty());
        let due = saved.due(&both, NOW + 200, NOW + 200);
        assert_eq!(systems(&due), [("A", "iOS 27.4")]);
    }

    /// One reached from anywhere is never in the window's list: what it said counts for a day.
    #[test]
    fn a_device_reached_from_anywhere_counts_for_a_day() {
        let mut saved = offering("27.3.1");
        let away = |version| Seen {
            away: true,
            ..seen("A", version)
        };
        saved.note(&away("27.2.1"), NOW);
        let day = DAY.as_secs();
        assert_eq!(saved.due(&listed(&[]), NOW + 5, NOW + day - 1).len(), 1);
        assert!(saved.due(&listed(&[]), NOW + 5, NOW + day).is_empty());
        // At home again since: only its connection counts.
        saved.note(&seen("A", "27.2.1"), NOW + 9);
        assert!(saved.due(&listed(&[]), NOW + 5, NOW + 10).is_empty());
    }

    #[test]
    fn apple_is_asked_once_a_day_at_most() {
        let mut saved = Saved::default();
        assert!(saved.stale(NOW));
        saved.ask_after = NOW + DAY.as_secs();
        assert!(!saved.stale(NOW));
        assert!(!saved.stale(saved.ask_after - 1));
        assert!(saved.stale(saved.ask_after));
        // The clock was wrong when it was saved.
        assert!(saved.stale(NOW - 10));
    }

    #[test]
    fn a_device_not_on_the_list_or_a_list_not_read_leaves_nothing() {
        let mut saved = Saved::default();
        saved.note(&seen("A", "27.2.1"), NOW);
        assert_eq!(saved, Saved::default());
        let text = serde_json::to_string(&offering("27.3.1")).unwrap();
        assert_eq!(
            serde_json::from_str::<Saved>(&text).unwrap(),
            offering("27.3.1")
        );
        assert_eq!(
            serde_json::from_str::<Saved>("{}").unwrap(),
            Saved::default()
        );
    }
}
