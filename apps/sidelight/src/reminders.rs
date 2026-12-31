//! The reminder on the phone (Mac only): one reminder per app per phone in the iCloud Reminders
//! list "Sidelight", going off two days before the app stops opening (docs/refresh-from-anywhere.md).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Timelike};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_event_kit::{
    EKAlarm, EKAuthorizationStatus, EKCalendar, EKEntityType, EKEventStore, EKReminder, EKSource,
    EKSourceType,
};
use objc2_foundation::{NSArray, NSDate, NSDateComponents, NSError, NSString};
use sidelight_store::{RefreshApp, RefreshDevice};

/// The Reminders list Sidelight keeps its reminders in; Impactor's list is renamed to it.
const LIST: &str = "Sidelight";
const OLD_LIST: &str = "Impactor";

/// When the reminder goes off: two days before the app stops opening, moved into the daytime
/// (09:00 to 21:00, this computer's time), always earlier, never later.
pub fn alert_time(runs_out: DateTime<Local>) -> DateTime<Local> {
    let t = runs_out - Duration::days(2);
    let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
    let evening = NaiveTime::from_hms_opt(21, 0, 0).unwrap();
    let day = if t.time() < nine {
        t.date_naive() - Duration::days(1)
    } else if t.time() > evening {
        t.date_naive()
    } else {
        return t;
    };
    Local
        .from_local_datetime(&day.and_time(evening))
        .earliest()
        .unwrap_or(t)
}

/// The reminder's title, short and with no date (the reminder shows its own).
pub fn title(app: &str, phone: &str) -> String {
    rust_i18n::t!("reminder_title", app = app, phone = phone).to_string()
}

/// Whether a reminder in Sidelight's own list is this app's on this phone: its title, in any of
/// Sidelight's languages, so two Macs on one iCloud share it and nothing technical shows in it.
pub fn is_for(found: &str, app: &str, phone: &str) -> bool {
    rust_i18n::available_locales!()
        .iter()
        .any(|l| rust_i18n::t!("reminder_title", locale = l, app = app, phone = phone) == found)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    Granted,
    Denied,
    NotInICloud,
}

/// Whether Sidelight may use Reminders, and whether they reach the phone (iCloud).
pub fn access() -> Access {
    let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) };
    if status != EKAuthorizationStatus::FullAccess {
        return Access::Denied;
    }
    let store = unsafe { EKEventStore::new() };
    if icloud(&store).is_some() {
        Access::Granted
    } else {
        Access::NotInICloud
    }
}

/// Asks macOS for full access to Reminders (its question shows only the first time).
pub async fn request_access() -> bool {
    let store = unsafe { EKEventStore::new() };
    let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
    let tx = Mutex::new(Some(tx));
    let done = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(granted.as_bool());
        }
    });
    unsafe { store.requestFullAccessToRemindersWithCompletion(RcBlock::as_ptr(&done)) };
    rx.await.unwrap_or(false)
}

fn icloud(store: &EKEventStore) -> Option<Retained<EKSource>> {
    unsafe { store.sources() }
        .to_vec()
        .into_iter()
        .find(|s| unsafe {
            s.sourceType() == EKSourceType::CalDAV && s.title().to_string() == "iCloud"
        })
}

/// The list called `title` in iCloud, if there is one.
fn find_list(store: &EKEventStore, source: &EKSource, title: &str) -> Option<Retained<EKCalendar>> {
    unsafe { store.calendarsForEntityType(EKEntityType::Reminder) }
        .to_vec()
        .into_iter()
        .find(|c| unsafe {
            c.title().to_string() == title
                && c.source().is_some_and(|s| {
                    s.sourceIdentifier().to_string() == source.sourceIdentifier().to_string()
                })
        })
}

/// The list "Sidelight" in iCloud (Impactor's list, renamed, the first time), made if missing (only
/// with `make`).
fn list(store: &EKEventStore, make: bool) -> Result<Option<Retained<EKCalendar>>, String> {
    let source = icloud(store).ok_or("Reminders on this Mac aren't in iCloud")?;
    if let Some(list) = find_list(store, &source, LIST) {
        return Ok(Some(list));
    }
    if let Some(list) = find_list(store, &source, OLD_LIST) {
        unsafe {
            list.setTitle(&NSString::from_str(LIST));
            store
                .saveCalendar_commit_error(&list, true)
                .map_err(|e| e.localizedDescription().to_string())?;
        }
        return Ok(Some(list));
    }
    if !make {
        return Ok(None);
    }
    unsafe {
        let list = EKCalendar::calendarForEntityType_eventStore(EKEntityType::Reminder, store);
        list.setTitle(&NSString::from_str(LIST));
        list.setSource(Some(&source));
        store
            .saveCalendar_commit_error(&list, true)
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok(Some(list))
    }
}

/// Every reminder in the list.
async fn reminders(store: &EKEventStore, list: &EKCalendar) -> Vec<Retained<EKReminder>> {
    let calendars = NSArray::from_slice(&[list]);
    let predicate = unsafe { store.predicateForRemindersInCalendars(Some(&calendars)) };
    let (tx, rx) = tokio::sync::oneshot::channel::<Vec<Retained<EKReminder>>>();
    let tx = Mutex::new(Some(tx));
    let done = RcBlock::new(move |found: *mut NSArray<EKReminder>| {
        let found = unsafe { Retained::retain(found) }
            .map(|a| a.to_vec())
            .unwrap_or_default();
        if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(found);
        }
    });
    unsafe { store.fetchRemindersMatchingPredicate_completion(&predicate, &done) };
    rx.await.unwrap_or_default()
}

fn title_of(reminder: &EKReminder) -> String {
    unsafe { reminder.title() }.to_string()
}

fn id_of(reminder: &EKReminder) -> String {
    unsafe { reminder.calendarItemIdentifier() }.to_string()
}

static ACCESS_LOST: AtomicBool = AtomicBool::new(false);

/// Says once on the computer that Reminders can't be reached; true while access is there.
fn usable() -> bool {
    let access = access();
    let ok = access == Access::Granted;
    if ok {
        ACCESS_LOST.store(false, Ordering::Relaxed);
    } else if !ACCESS_LOST.swap(true, Ordering::Relaxed) {
        let text = if access == Access::NotInICloud {
            rust_i18n::t!("reminders_not_in_icloud")
        } else {
            rust_i18n::t!("reminders_unreachable")
        }
        .to_string();
        crate::remote::notice(&text);
    }
    ok
}

/// Moves the app's reminder (one per app per phone, found by its title); with `create`, makes it if
/// it's missing, deleted or ticked off. macOS is asked for access only with `ask` (someone is at
/// the computer); without it, a Reminders never allowed is left alone, quietly.
pub async fn set_reminder(
    app: &RefreshApp,
    phone: &RefreshDevice,
    create: bool,
    ask: bool,
) -> Result<(), String> {
    if unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) }
        == EKAuthorizationStatus::NotDetermined
    {
        if !ask {
            return Ok(());
        }
        request_access().await;
    }
    if !create && access() != Access::Granted {
        return Ok(());
    }
    if !usable() {
        return Err("no access to Reminders".into());
    }
    let (name, shown) = (crate::refresh::app_name(app), phone.shown_name());
    let store = unsafe { EKEventStore::new() };
    let Some(list) = list(&store, create)? else {
        return Ok(()); // nothing made yet, and only moving
    };
    let existing = reminders(&store, &list)
        .await
        .into_iter()
        .find(|r| is_for(&title_of(r), &name, shown));
    if existing.is_none() && !create {
        return Ok(());
    }
    let runs_out: DateTime<Local> = crate::refresh::runs_out(app).with_timezone(&Local);
    let alert = alert_time(runs_out);
    let title = title(&name, shown);
    save(
        &store,
        &list,
        existing,
        &title,
        &notes(phone, create),
        alert,
    )?;
    log::info!("Reminder for {name} on {shown} set for {alert}");
    Ok(())
}

/// How the device can be reached, for its reminder; `away`: refresh from anywhere is on.
fn notes(phone: &RefreshDevice, away: bool) -> String {
    match away && !phone.apple_tv && !crate::remote::too_old(phone) {
        true => rust_i18n::t!("reminder_notes").into(),
        false => crate::remote::reach::reach_advice(phone, false, away)
            .trim()
            .into(),
    }
}

/// Writes the reminder (`existing`, or a new one) into the list, going off at `alert`; gives its ID.
fn save(
    store: &EKEventStore,
    list: &EKCalendar,
    existing: Option<Retained<EKReminder>>,
    title: &str,
    notes: &str,
    alert: DateTime<Local>,
) -> Result<String, String> {
    unsafe {
        let reminder = existing.unwrap_or_else(|| EKReminder::reminderWithEventStore(store));
        reminder.setCalendar(Some(list));
        reminder.setTitle(Some(&NSString::from_str(title)));
        reminder.setNotes(Some(&NSString::from_str(notes)));
        reminder.setCompleted(false);
        let due = NSDateComponents::new();
        due.setYear(alert.year() as isize);
        due.setMonth(alert.month() as isize);
        due.setDay(alert.day() as isize);
        due.setHour(alert.hour() as isize);
        due.setMinute(alert.minute() as isize);
        reminder.setDueDateComponents(Some(&due));
        reminder.setAlarms(None);
        reminder.addAlarm(&EKAlarm::alarmWithAbsoluteDate(
            &NSDate::dateWithTimeIntervalSince1970(alert.timestamp() as f64),
        ));
        store
            .saveReminder_commit_error(&reminder, true)
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok(reminder.calendarItemIdentifier().to_string())
    }
}

/// When your own certificate's reminder goes off: a week before it (or its profile) runs out, in the daytime.
pub fn certificate_alert(runs_out: DateTime<Local>) -> DateTime<Local> {
    alert_time(runs_out - Duration::days(5))
}

pub fn certificate_title(certificate: &str, device: &str) -> String {
    rust_i18n::t!(
        "certificate_reminder_title",
        certificate = certificate,
        device = device
    )
    .to_string()
}

/// Each certificate's reminders, by device name, kept in its own folder: certificates can share a name.
const REMINDER_IDS: &str = "reminders.json";

fn reminder_ids(folder: &Path) -> BTreeMap<String, String> {
    let saved = sidelight_core::read_saved(&folder.join(REMINDER_IDS));
    saved.ok().flatten().unwrap_or_default()
}

fn kept_reminder_id(folder: &Path, device: &str) -> Option<String> {
    reminder_ids(folder).remove(device)
}

fn keep_reminder_id(folder: &Path, device: &str, id: &str) {
    let mut ids = reminder_ids(folder);
    ids.insert(device.into(), id.into());
    if let Err(e) = serde_json::to_vec(&ids)
        .map_err(std::io::Error::other)
        .and_then(|json| sidelight_core::replace_file(&folder.join(REMINDER_IDS), &json))
    {
        log::warn!("Couldn't note the reminder: {e}");
    }
}

/// The certificate's reminders, read before its folder goes to the Bin.
pub fn certificate_reminder_ids(folder: &Path) -> Vec<String> {
    reminder_ids(folder).into_values().collect()
}

/// Your own certificate's reminder for the device it just installed to, made or moved. Someone is at the computer,
/// so macOS may ask for access.
pub async fn set_certificate_reminder(
    folder: &Path,
    certificate: &str,
    device: &str,
    runs_out: DateTime<Local>,
) {
    if unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) }
        == EKAuthorizationStatus::NotDetermined
    {
        request_access().await;
    }
    if !usable() {
        return;
    }
    let store = unsafe { EKEventStore::new() };
    let list = match list(&store, true) {
        Ok(Some(list)) => list,
        Ok(None) => return,
        Err(e) => return log::warn!("Reminder for {certificate} not made: {e}"),
    };
    let kept = kept_reminder_id(folder, device);
    let existing = reminders(&store, &list)
        .await
        .into_iter()
        .find(|r| kept.as_deref() == Some(id_of(r).as_str()));
    let alert = certificate_alert(runs_out);
    let date = crate::install::long_date(runs_out.into());
    let notes = rust_i18n::t!("certificate_reminder_notes", date = date).to_string();
    let title = certificate_title(certificate, device);
    match save(&store, &list, existing, &title, &notes, alert) {
        Ok(id) => {
            keep_reminder_id(folder, device, &id);
            log::info!("Reminder for {certificate} on {device} set for {alert}");
        }
        Err(e) => log::warn!("Reminder for {certificate} not made: {e}"),
    }
}

/// Removes your own certificate's reminders, for every device (`certificate_reminder_ids`).
pub async fn remove_certificate_reminders(ids: Vec<String>) {
    if access() != Access::Granted {
        return;
    }
    let store = unsafe { EKEventStore::new() };
    let Ok(Some(list)) = list(&store, false) else {
        return;
    };
    for reminder in reminders(&store, &list).await {
        if ids.contains(&id_of(&reminder))
            && let Err(e) = unsafe { store.removeReminder_commit_error(&reminder, true) }
        {
            log::warn!("Couldn't remove a reminder: {}", e.localizedDescription());
        }
    }
}

/// Gives the reminders for `phone`'s apps its new name: they're found by it.
pub async fn rename_phone(phone: &RefreshDevice, name: &str) {
    if access() != Access::Granted {
        return;
    }
    let store = unsafe { EKEventStore::new() };
    let Ok(Some(list)) = list(&store, false) else {
        return;
    };
    for reminder in reminders(&store, &list).await {
        let found = title_of(&reminder);
        let mut apps = phone.apps.iter().map(crate::refresh::app_name);
        let Some(app) = apps.find(|app| is_for(&found, app, phone.shown_name())) else {
            continue;
        };
        unsafe { reminder.setTitle(Some(&NSString::from_str(&title(app, name)))) };
        if let Err(e) = unsafe { store.saveReminder_commit_error(&reminder, true) } {
            log::warn!("Couldn't rename a reminder: {}", e.localizedDescription());
        }
    }
}

/// Removes the reminders for these apps on the phone.
pub async fn remove_reminders(phone: &str, apps: &[RefreshApp]) {
    if access() != Access::Granted {
        return;
    }
    let store = unsafe { EKEventStore::new() };
    let Ok(Some(list)) = list(&store, false) else {
        return;
    };
    let names: Vec<&str> = apps.iter().map(crate::refresh::app_name).collect();
    for reminder in reminders(&store, &list).await {
        let found = title_of(&reminder);
        if names.iter().any(|n| is_for(&found, n, phone))
            && let Err(e) = unsafe { store.removeReminder_commit_error(&reminder, true) }
        {
            log::warn!("Couldn't remove a reminder: {}", e.localizedDescription());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    fn at(d: u32, h: u32, m: u32) -> chrono::DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap()
    }

    #[test]
    fn certificate_title_has_no_date() {
        rust_i18n::set_locale("en");
        assert_eq!(
            certificate_title("Example Studio", "Living Room"),
            "Renew Example Studio for Living Room"
        );
    }

    #[test]
    fn certificate_alert_a_week_before() {
        let runs_out = Local.with_ymd_and_hms(2027, 3, 10, 12, 0, 0).unwrap();
        let alert = certificate_alert(runs_out);
        assert_eq!(
            alert.date_naive(),
            Local
                .with_ymd_and_hms(2027, 3, 3, 0, 0, 0)
                .unwrap()
                .date_naive()
        );
        assert!((9..=21).contains(&alert.hour()));
    }

    #[test]
    fn certificate_reminders_kept_per_certificate() {
        let dir = std::env::temp_dir().join(format!("sidelight-remind-{}", std::process::id()));
        let (development, distribution) = (dir.join("dev"), dir.join("dist"));
        for folder in [&development, &distribution] {
            std::fs::create_dir_all(folder).unwrap();
        }
        keep_reminder_id(&development, "Living Room", "id-dev");
        keep_reminder_id(&distribution, "Living Room", "id-dist");
        keep_reminder_id(&distribution, "My iPhone", "id-phone");
        assert_eq!(
            kept_reminder_id(&development, "Living Room").as_deref(),
            Some("id-dev")
        );
        assert_eq!(
            kept_reminder_id(&distribution, "Living Room").as_deref(),
            Some("id-dist")
        );
        let mut ids = certificate_reminder_ids(&distribution);
        ids.sort();
        assert_eq!(ids, ["id-dist", "id-phone"]);
        assert!(certificate_reminder_ids(&dir.join("none")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Replaced, not written over: a second name for the old file still finds it whole.
    #[test]
    fn reminder_ids_are_saved_whole() {
        let dir = std::env::temp_dir().join(format!("sidelight-ids-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        keep_reminder_id(&dir, "iPad", "first");
        std::fs::hard_link(dir.join(REMINDER_IDS), dir.join("old")).unwrap();
        keep_reminder_id(&dir, "iPad", "second");
        let old = std::fs::read_to_string(dir.join("old")).unwrap();
        assert_eq!(old, r#"{"iPad":"first"}"#);
        assert_eq!(kept_reminder_id(&dir, "iPad").unwrap(), "second");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn alert_times() {
        assert_eq!(alert_time(at(10, 12, 0)), at(8, 12, 0));
        assert_eq!(alert_time(at(10, 7, 30)), at(7, 21, 0));
        assert_eq!(alert_time(at(10, 23, 15)), at(8, 21, 0));
        assert_eq!(alert_time(at(10, 9, 0)), at(8, 9, 0));
        assert_eq!(alert_time(at(10, 21, 0)), at(8, 21, 0));
    }

    #[test]
    fn titles_are_short_and_found_in_any_language() {
        assert_eq!(title("Notes", "My iPad"), "Refresh Notes on My iPad");
        let french = rust_i18n::t!(
            "reminder_title",
            locale = "fr",
            app = "Notes",
            phone = "My iPad"
        );
        assert!(is_for(&french, "Notes", "My iPad"));
        assert!(!is_for("Refresh Notes on My iPhone", "Notes", "My iPad"));
        assert!(!rust_i18n::t!("reminder_notes").contains("impactor:"));
    }

    /// Tailscale only where it helps: not on a phone too old for it, nor with refresh from anywhere off.
    #[test]
    fn a_reminder_says_how_its_own_device_is_reached() {
        let mut phone = RefreshDevice {
            udid: "u".into(),
            name: "My iPhone".into(),
            account: "a".into(),
            apps: Vec::new(),
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        };
        let home = "Unlock My iPhone on the same Wi-Fi as this computer, or plug it in, so Sidelight can refresh it.";
        let away = "Join Wi-Fi with Tailscale on, or plug it into the computer.";
        assert_eq!([notes(&phone, true), notes(&phone, false)], [away, home]);
        phone.remote.system = Some("16.7.10".into());
        assert_eq!([notes(&phone, true), notes(&phone, false)], [home, home]);
        phone.apple_tv = true;
        assert!(
            notes(&phone, true).contains("Tailscale")
                && !notes(&phone, false).contains("Tailscale")
        );
    }
}
