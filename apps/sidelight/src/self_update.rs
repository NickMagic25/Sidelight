//! Sidelight updating itself (`screen/update.rs` is its box): whether this copy may, what is kept between starts
//! (`update.json` in the data folder), and the work, away from the window.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rust_i18n::t;
use serde::{Deserialize, Serialize};
use sidelight_utils::self_update::{self as updates, Release, Source, ThisCopy, UpdateError};

use crate::screen::Message;

/// How long Later waits, and how often a running Sidelight looks again.
pub(crate) const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where to look, if this copy updates itself: only GitHub's builds (the release workflow sets
/// SIDELIGHT_RELEASE), or a test build pointed at a made-up release with SIDELIGHT_TEST_UPDATES.
pub(crate) fn source() -> Option<(Source, ThisCopy)> {
    let source = match test_switch("SIDELIGHT_TEST_UPDATES") {
        Some(base) => Source::local(&base),
        None if option_env!("SIDELIGHT_RELEASE").is_some() => Source::github(),
        None => return None,
    };
    Some((source, updates::this_copy()?))
}

fn test_switch(name: &str) -> Option<String> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    std::env::var(name).ok()
}

/// This copy's version (a test build may say another with SIDELIGHT_TEST_VERSION).
pub(crate) fn have() -> String {
    test_switch("SIDELIGHT_TEST_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
}

/// Kept between starts.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    /// Later was chosen: the box waits until then (seconds since 1970).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    later_until: Option<u64>,
    /// The newest version the box or a notification has told of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told: Option<String>,
    /// An update put in place: the version it brings, compared at the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
}

fn saved_at() -> PathBuf {
    crate::defaults::get_data_path().join("update.json")
}

fn load() -> Saved {
    let saved = sidelight_core::read_saved(&saved_at());
    saved.ok().flatten().unwrap_or_default()
}

fn change(how: impl FnOnce(&mut Saved)) {
    let mut saved = load();
    how(&mut saved);
    let written = serde_json::to_vec(&saved)
        .map_err(std::io::Error::other)
        .and_then(|bytes| sidelight_core::replace_file(&saved_at(), &bytes));
    if let Err(e) = written {
        log::warn!("Couldn't save the update's state: {e}");
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Later was chosen less than a day ago.
pub(crate) fn waiting_after_later() -> bool {
    load().later_until.is_some_and(|until| now() < until)
}

pub(crate) fn later() {
    change(|saved| saved.later_until = Some(now() + DAY.as_secs()));
}

/// True the first time it's asked about `version`: one box or notification per version.
pub(crate) fn first_telling(version: &str) -> bool {
    let first = load().told.as_deref() != Some(version);
    if first {
        change(|saved| saved.told = Some(version.to_string()));
    }
    first
}

/// The version an update was to bring, if this copy isn't it: the update didn't finish. Forgotten either way.
pub(crate) fn unfinished() -> Option<String> {
    let pending = load().pending?;
    change(|saved| saved.pending = None);
    (updates::version(&pending) != updates::version(&have())).then_some(pending)
}

/// Asks GitHub, if this copy updates itself; the answer arrives as `UpdateFound`.
pub(crate) fn check() -> iced::Task<Message> {
    let Some((source, copy)) = source() else {
        return iced::Task::none();
    };
    crate::background::task(
        crate::background::Threads::One,
        move || async move {
            let client = updates::web_client(&source).map_err(|e| e.to_string())?;
            updates::latest(&client, &source, &have(), copy.kind)
                .await
                .map_err(|e| e.to_string())
        },
        |found| {
            Message::UpdateFound(found.unwrap_or_else(|e| {
                log::warn!("Couldn't look for Sidelight's updates: {e}");
                None
            }))
        },
    )
}

/// Downloads `release` (or the newest, if not known) and puts it in place, telling the window each step; ends with
/// `UpdateEnded`: Ok means quit, for the new copy to open; `Err(None)` was Cancel.
pub(crate) fn run(release: Option<Release>, cancel: Arc<AtomicBool>) -> iced::Task<Message> {
    use iced::futures::{StreamExt, channel::mpsc};
    let messages = iced::stream::channel(100, |output: mpsc::Sender<Message>| async move {
        let (tx, rx) = mpsc::unbounded::<Message>();
        crate::background::thread(move || {
            let steps = tx.clone();
            let ended = update(release, &cancel, |step| {
                let _ = steps.unbounded_send(Message::UpdateStep(step));
            });
            let _ = tx.unbounded_send(Message::UpdateEnded(ended));
        });
        let _ = rx.map(Ok).forward(output).await;
    });
    iced::Task::run(messages, |message| message)
}

fn update(
    release: Option<Release>,
    cancel: &AtomicBool,
    step: impl FnMut(updates::Step),
) -> Result<(), Option<String>> {
    let failed = |e: UpdateError| {
        log::warn!("Sidelight's update: {e}");
        words(&e)
    };
    let (source, copy) = source().ok_or_else(|| Some(t!("update_failed_replace").to_string()))?;
    let release = match release {
        Some(release) => release,
        None => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| failed(UpdateError::Download(e.to_string())))?;
            let client = updates::web_client(&source)
                .map_err(|e| failed(UpdateError::Download(e.to_string())))?;
            runtime
                .block_on(updates::latest(&client, &source, &have(), copy.kind))
                .map_err(failed)?
                .ok_or_else(|| Some(t!("update_failed_gone").to_string()))?
        }
    };
    let mut closed = None;
    let before = || {
        // Not in the middle of an install or refresh, and none started from now on; and noted, to be checked when
        // Sidelight next starts.
        closed = Some(crate::busy::close());
        change(|saved| saved.pending = Some(release.version.clone()));
    };
    let asking = t!("update_admin_prompt");
    let done = updates::update(&source, &release, &copy, step, cancel, before, &asking);
    if done.is_err() {
        change(|saved| saved.pending = None);
        if let Some(closed) = closed {
            closed.reopen(); // a quit asked for meanwhile still stands
        }
    }
    done.map_err(failed)
}

/// Why the update stopped, for its box; none for Cancel.
pub(crate) fn words(error: &UpdateError) -> Option<String> {
    let key = match error {
        UpdateError::Cancelled => return None,
        UpdateError::NoRoom(needed) => {
            let size = sidelight_utils::size_text(*needed);
            return Some(t!("github_refused_no_room", size = size).to_string());
        }
        UpdateError::Download(_) | UpdateError::WrongSize { .. } => "update_failed_download",
        UpdateError::Saving(_) => "update_failed_saving",
        UpdateError::Unreadable(_) | UpdateError::WrongChecksum | UpdateError::NotSidelight(_) => {
            "update_failed_check"
        }
        UpdateError::NotAllowed => "update_failed_allow",
        UpdateError::Replacing(_) => "update_failed_replace",
        UpdateError::MoveFirst => "update_failed_move",
    };
    Some(t!(key).to_string())
}

/// What an earlier update left beside this copy, removed; on Windows the old copy is waited for first, if it
/// started this one (`--after-update <its process>`).
pub(crate) fn tidy_after_update() {
    #[cfg(windows)]
    {
        let mut args = std::env::args()
            .skip_while(|a| a != "--after-update")
            .skip(1);
        if let Some(pid) = args.next().and_then(|p| p.parse().ok()) {
            updates::wait_for_exit(pid, 30);
        }
    }
    if let Some((_, copy)) = source() {
        updates::tidy(&copy);
    }
}

/// Before quitting: kept until the process has gone, so no swap of this app is cut short (`updates::quitting`).
pub(crate) fn quitting() -> std::sync::MutexGuard<'static, ()> {
    updates::quitting(source().map(|(_, copy)| copy).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_written_for_what_isnt_set() {
        assert_eq!(serde_json::to_string(&Saved::default()).unwrap(), "{}");
        let read: Saved = serde_json::from_str(r#"{"told":"1.1.0","other":1}"#).unwrap();
        assert_eq!(read.told.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn every_reason_for_stopping_has_words_but_cancel() {
        let all = [
            UpdateError::Unreadable(String::new()),
            UpdateError::Download(String::new()),
            UpdateError::WrongSize {
                expected: 1,
                got: 2,
            },
            UpdateError::WrongChecksum,
            UpdateError::Saving(String::new()),
            UpdateError::NoRoom(1),
            UpdateError::NotSidelight(String::new()),
            UpdateError::NotAllowed,
            UpdateError::Replacing(String::new()),
            UpdateError::MoveFirst,
        ];
        for error in all {
            let said = words(&error).unwrap();
            assert!(!said.starts_with("update_"), "{error}: {said}");
        }
        assert_eq!(words(&UpdateError::Cancelled), None);
        let full = words(&UpdateError::NoRoom(5_000_000_000)).unwrap();
        assert_eq!(full, t!("github_refused_no_room", size = "5.0 GB"));
    }
}
