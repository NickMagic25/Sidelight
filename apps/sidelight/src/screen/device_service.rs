//! The main page's line on a PC without Apple's device service: the offer to set it up, and how that goes
//! (docs/windows-device-service.md).

use iced::widget::{Space, container, row};
use iced::{Alignment, Element, Fill, Padding};
use rust_i18n::t;
use sidelight_utils::device_service_setup::{SetupError, Step};

use super::Message;
use super::parts;
use super::remote::{Tone, status};
use crate::appearance::{Look, style};

/// Where setting up Apple's device service stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Setup {
    /// No device service on this PC: the offer.
    Missing,
    /// Getting it from Apple, in bytes so far and in all.
    Downloading {
        done: u64,
        total: u64,
    },
    /// Windows is asking the user to allow the change.
    Allow,
    Installing,
    /// Set up, until the first phone appears.
    Ready,
    /// Set up, but Apple's device service isn't running: a restart of the PC starts it.
    Restart,
    /// The same of one installed before, which stopped or never started: said until it answers.
    Silent,
    /// It didn't work, and why, in plain words.
    Failed(String),
}

impl Setup {
    /// Setting up is under way, so nothing else changes the line.
    pub fn under_way(&self) -> bool {
        matches!(
            self,
            Setup::Downloading { .. } | Setup::Allow | Setup::Installing
        )
    }
}

impl From<Step> for Setup {
    fn from(step: Step) -> Self {
        match step {
            Step::Downloading { done, total } => Setup::Downloading { done, total },
            Step::Allow => Setup::Allow,
            Step::Installing => Setup::Installing,
        }
    }
}

/// This PC can be offered Set up: it runs Windows on a processor Apple's package supports, without Apple Mobile Device
/// Support.
pub fn can_set_up() -> bool {
    #[cfg(windows)]
    return !sidelight_utils::device_service_setup::installed()
        && sidelight_utils::device_service_setup::supported();
    #[cfg(not(windows))]
    false
}

/// Apple Mobile Device Support is on this PC, so its service should be answering.
pub fn installed() -> bool {
    #[cfg(windows)]
    return sidelight_utils::device_service_setup::installed();
    #[cfg(not(windows))]
    false
}

/// Runs Set up on a thread of its own; its steps, and how it ended, come back as messages.
#[cfg(windows)]
pub fn set_up() -> iced::Task<Message> {
    use iced::futures::{StreamExt, channel::mpsc};
    let messages = iced::stream::channel(100, |output: mpsc::Sender<Message>| async move {
        let (tx, rx) = mpsc::unbounded::<Message>();
        crate::background::thread(move || {
            let steps = tx.clone();
            let result = sidelight_utils::device_service_setup::set_up(|step| {
                let _ = steps.unbounded_send(Message::DeviceServiceStep(step));
            });
            let result = result.map_err(|error| {
                log::warn!("Setting up Apple's device service: {error}");
                failure_words(&error)
            });
            let _ = tx.unbounded_send(Message::DeviceServiceSetUp(result));
        });
        let _ = rx.map(Ok).forward(output).await;
    });
    iced::Task::run(messages, |message| message)
}

/// How long Ready waits for Apple's device service to answer, after Set up or a stop, before asking for a restart.
const SERVICE_START: std::time::Duration = std::time::Duration::from_secs(30);

/// Tells the app once `SERVICE_START` has passed.
pub fn wait_for_service() -> iced::Task<Message> {
    let (tx, rx) = iced::futures::channel::oneshot::channel::<()>();
    std::thread::spawn(move || {
        std::thread::sleep(SERVICE_START);
        let _ = tx.send(());
    });
    iced::Task::future(async move {
        let _ = rx.await;
        Message::DeviceServiceWaited
    })
}

/// The line after Apple's device service stops or starts answering. `can_set_up`: this is Windows and Apple Mobile
/// Device Support isn't installed (installed but stopped, setting it up again wouldn't help).
pub fn after_service(line: Option<Setup>, answering: bool, can_set_up: bool) -> Option<Setup> {
    match line {
        // Ready waits for a phone, and waits out a stop (`after_wait`).
        Some(setup) if setup.under_way() || setup == Setup::Ready => Some(setup),
        Some(Setup::Restart) if answering => Some(Setup::Ready),
        _ if answering => None,
        None if can_set_up => Some(Setup::Missing),
        line => line,
    }
}

/// The line once a phone appears: the offer, a failure or "ready" have done their job.
pub fn after_phone(line: Option<Setup>) -> Option<Setup> {
    line.filter(Setup::under_way)
}

/// The line once Set up ends. A phone may already be listed, or the service answering by other means, since the
/// service starts before the installer ends.
pub fn after_setup(result: Result<(), String>, answering: bool, phone: bool) -> Option<Setup> {
    match result {
        _ if phone => None,
        Ok(()) => Some(Setup::Ready),
        Err(_) if answering => None,
        Err(why) => Some(Setup::Failed(why)),
    }
}

/// The line once a wait for the service ends: ready, but silent for the whole wait, needs a restart. `silent_for`: how
/// long the service hasn't answered (`None` while it answers). Where there's no line yet its silence is said, as no phone
/// on the cable shows: installed on this PC (`installed`), or taken off it since it stopped (`can_set_up`).
pub fn after_wait(
    line: Option<Setup>,
    silent_for: Option<std::time::Duration>,
    installed: bool,
    can_set_up: bool,
) -> Option<Setup> {
    let silent = silent_for.is_some_and(|silent| silent >= SERVICE_START);
    match line {
        Some(Setup::Ready) if silent => Some(Setup::Restart),
        None if silent && installed => Some(Setup::Silent),
        None if silent && can_set_up => Some(Setup::Missing),
        line => line,
    }
}

/// Why setting up failed, in plain words for the line.
fn failure_words(error: &SetupError) -> String {
    match error {
        SetupError::CatalogueUnreadable | SetupError::NotListed => t!("devsvc_not_listed"),
        SetupError::Download(_) | SetupError::WrongSize { .. } => t!("devsvc_download_failed"),
        SetupError::Saving(_) => t!("devsvc_save_failed"),
        SetupError::NotApple => t!("devsvc_not_apple"),
        SetupError::NotAllowed => t!("devsvc_not_allowed"),
        SetupError::InstallInProgress => t!("devsvc_install_busy"),
        SetupError::InstallFailed(code) => t!("devsvc_install_failed", code = code),
    }
    .to_string()
}

/// Every state has a headline and a dimmer line under it, so the page doesn't jump as the state changes; shown in
/// a box, with a thin bar beside the words while downloading.
pub fn view(look: Look, setup: &Setup) -> Element<'_, Message> {
    let mb = |bytes: u64| (bytes as f64 / 1e6).round() as u64;
    let (tone, words, help, button) = match setup {
        Setup::Missing => (
            Tone::Action,
            t!("devsvc_missing"),
            t!("devsvc_missing_help"),
            Some(t!("devsvc_set_up")),
        ),
        // Before Apple's catalogue gives the size.
        Setup::Downloading { total: 0, .. } => (
            Tone::Quiet,
            t!("devsvc_downloading"),
            t!("devsvc_missing_help"),
            None,
        ),
        Setup::Downloading { done, total } => (
            Tone::Quiet,
            t!("devsvc_downloading"),
            t!(
                "devsvc_downloading_help",
                done = mb(*done),
                total = mb(*total)
            ),
            None,
        ),
        Setup::Allow => (
            Tone::Quiet,
            t!("devsvc_allow"),
            t!("devsvc_allow_help"),
            None,
        ),
        Setup::Installing => (
            Tone::Quiet,
            t!("devsvc_installing"),
            t!("devsvc_installing_help"),
            None,
        ),
        Setup::Ready => (
            Tone::Good,
            t!("devsvc_ready"),
            t!("devsvc_ready_help"),
            None,
        ),
        Setup::Restart | Setup::Silent => (
            Tone::Action,
            t!("devsvc_restart"),
            t!("devsvc_restart_help"),
            None,
        ),
        Setup::Failed(why) => (
            Tone::Bad,
            t!("devsvc_failed"),
            why.clone().into(),
            Some(t!("devsvc_try_again")),
        ),
    };
    let bar = matches!(*setup, Setup::Downloading { total, .. } if total > 0);
    // Words take the room left, so a long line wraps and never squeezes the button; with a bar they keep their own width.
    let wide = if bar { iced::Length::Shrink } else { Fill };
    let mut line = row![status(
        look,
        tone,
        words.into(),
        vec![(help.into(), false)],
        wide
    )]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if let Setup::Downloading { done, total } = *setup
        && total > 0
    {
        let bar = parts::progress(look, done as f32 / total as f32, BAR_W, BAR_H);
        line = line.push(bar);
    }
    if bar {
        line = line.push(Space::new().width(Fill));
    }
    if let Some(button) = button {
        line = line.push(parts::small(
            look,
            button.into(),
            None,
            Some(Message::SetUpDeviceService),
        ));
    }
    panel(look, line)
}

/// The box the main page's lines sit in: this one and the Trust line.
pub(super) fn panel<'a>(look: Look, line: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(line)
        .width(Fill)
        .padding(PADDING)
        .style(move |_| style::group(look))
        .into()
}

/// The box's room between its parts, its padding, and the download bar's size. The design has 10 above and below;
/// iced sets the two lines 2.5 points tighter than the browser it was drawn in.
const GAP: f32 = 12.0;
const PADDING: Padding = Padding {
    top: 11.5,
    right: 12.0,
    bottom: 11.0,
    left: 13.0,
};
const BAR_W: f32 = 120.0;
const BAR_H: f32 = 4.0;

/// A test build's preview of the line (`SIDELIGHT_PREVIEW_DEVICE_SERVICE` = `missing`, `finding`, `downloading`,
/// `allow`, `installing`, `ready`, `restart`, or `failed` and each failure's own words: `failed-listed`,
/// `failed-download`, `failed-save`, `failed-apple`, `failed-busy`, `failed-code`), with fake numbers; nothing is
/// downloaded or installed.
pub fn preview() -> Option<Setup> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    Some(
        match std::env::var("SIDELIGHT_PREVIEW_DEVICE_SERVICE")
            .ok()?
            .as_str()
        {
            "missing" => Setup::Missing,
            "finding" => Setup::Downloading { done: 0, total: 0 },
            "downloading" => Setup::Downloading {
                done: 12_600_000,
                total: 40_308_736,
            },
            "allow" => Setup::Allow,
            "installing" => Setup::Installing,
            "ready" => Setup::Ready,
            "restart" => Setup::Restart,
            "failed" => Setup::Failed(failure_words(&SetupError::NotAllowed)),
            "failed-listed" => Setup::Failed(failure_words(&SetupError::NotListed)),
            "failed-download" => Setup::Failed(failure_words(&SetupError::Download(String::new()))),
            "failed-save" => Setup::Failed(failure_words(&SetupError::Saving(String::new()))),
            "failed-apple" => Setup::Failed(failure_words(&SetupError::NotApple)),
            "failed-busy" => Setup::Failed(failure_words(&SetupError::InstallInProgress)),
            "failed-code" => Setup::Failed(failure_words(&SetupError::InstallFailed(1603))),
            _ => return None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNDER_WAY: [Setup; 3] = [
        Setup::Downloading { done: 1, total: 2 },
        Setup::Allow,
        Setup::Installing,
    ];

    #[test]
    fn a_missing_service_is_offered_only_where_it_can_be_set_up() {
        assert_eq!(after_service(None, false, true), Some(Setup::Missing));
        assert_eq!(after_service(None, false, false), None);
        assert_eq!(after_service(None, true, true), None);
    }

    #[test]
    fn the_offer_or_a_failure_goes_once_the_service_answers_by_other_means() {
        assert_eq!(after_service(Some(Setup::Missing), true, true), None);
        assert_eq!(
            after_service(Some(Setup::Failed("why".into())), true, true),
            None
        );
        assert_eq!(
            after_service(Some(Setup::Failed("why".into())), false, true),
            Some(Setup::Failed("why".into()))
        );
    }

    #[test]
    fn setting_up_and_ready_stay_while_the_service_comes_and_goes() {
        for setup in UNDER_WAY.into_iter().chain([Setup::Ready]) {
            for answering in [true, false] {
                assert_eq!(
                    after_service(Some(setup.clone()), answering, true),
                    Some(setup.clone())
                );
            }
        }
        // Ready waits out a stop (`after_wait` decides on a restart).
        assert_eq!(
            after_service(Some(Setup::Ready), false, false),
            Some(Setup::Ready)
        );
    }

    #[test]
    fn a_phone_already_listed_when_set_up_ends_ends_the_line() {
        assert_eq!(after_setup(Ok(()), true, true), None);
        assert_eq!(after_setup(Err("why".into()), true, true), None);
    }

    #[test]
    fn set_up_ends_ready_or_with_why_it_failed_unless_the_service_answers_by_other_means() {
        assert_eq!(after_setup(Ok(()), true, false), Some(Setup::Ready));
        assert_eq!(after_setup(Ok(()), false, false), Some(Setup::Ready));
        assert_eq!(
            after_setup(Err("why".into()), false, false),
            Some(Setup::Failed("why".into()))
        );
        assert_eq!(after_setup(Err("why".into()), true, false), None);
    }

    #[test]
    fn ready_without_the_service_answering_asks_for_a_restart() {
        let second = std::time::Duration::from_secs(1);
        // Silent for the whole wait (Windows wanted a restart, say).
        assert_eq!(
            after_wait(Some(Setup::Ready), Some(SERVICE_START), false, true),
            Some(Setup::Restart)
        );
        // Answering, or silent only since a later stop that has its own wait.
        assert_eq!(
            after_wait(Some(Setup::Ready), None, true, false),
            Some(Setup::Ready)
        );
        assert_eq!(
            after_wait(
                Some(Setup::Ready),
                Some(SERVICE_START - second),
                true,
                false
            ),
            Some(Setup::Ready)
        );
        assert_eq!(after_wait(None, Some(SERVICE_START), false, false), None);
        // Once the service answers it's ready again, until a phone appears.
        assert_eq!(
            after_service(Some(Setup::Restart), true, false),
            Some(Setup::Ready)
        );
        assert_eq!(after_phone(Some(Setup::Restart)), None);
    }

    /// Installed long ago, but stopped, switched off or not started with Windows: no phone shows, and the line says why.
    #[test]
    fn an_installed_service_that_stays_silent_asks_for_a_restart() {
        let second = std::time::Duration::from_secs(1);
        let line = after_service(None, false, false);
        assert_eq!(line, None, "a moment's silence says nothing");
        let wait = |line, silent_for| after_wait(line, silent_for, true, false);
        assert_eq!(wait(None, Some(SERVICE_START - second)), None);
        assert_eq!(wait(None, None), None);
        let line = wait(line, Some(SERVICE_START));
        assert_eq!(line, Some(Setup::Silent));
        assert_eq!(after_service(line.clone(), false, false), line);
        assert_eq!(after_service(line.clone(), true, false), None);
        assert_eq!(after_phone(line), None);
        // The offer to set it up, or how that went, is never written over.
        for line in [Setup::Missing, Setup::Failed("why".into())] {
            let kept = wait(Some(line.clone()), Some(SERVICE_START));
            assert_eq!(kept, Some(line));
        }
    }

    /// Another iTunes takes the place of the one that brought the service: it's stopped first, and removed after.
    #[test]
    fn a_service_removed_after_it_stopped_is_offered_again() {
        let line = after_service(None, false, false);
        assert_eq!(line, None, "still installed as it stops");
        let line = after_wait(line, Some(SERVICE_START), false, true);
        assert_eq!(line, Some(Setup::Missing));
    }

    /// The window itself waits out a silence and then says so, as this computer has the service or not.
    #[test]
    fn the_window_says_so_once_the_service_has_been_silent() {
        let mut window = crate::screen::Sidelight::at_rest(Default::default());
        let waits = window.update(Message::DeviceServiceAnswering(false));
        assert_eq!(
            waits.units() > 0,
            !can_set_up(),
            "offered at once, or waited for"
        );
        window.device_service = None;
        window.service_silent_since = std::time::Instant::now().checked_sub(SERVICE_START);
        let _ = window.update(Message::DeviceServiceWaited);
        let said = after_wait(None, Some(SERVICE_START), installed(), can_set_up());
        assert_eq!(window.device_service, said);
        let _ = window.update(Message::DeviceServiceAnswering(true));
        assert_eq!(window.device_service, None);
        assert_eq!(window.service_silent_since, None);
    }

    #[test]
    fn every_failure_has_plain_words_of_its_own() {
        let words: Vec<String> = [
            SetupError::CatalogueUnreadable,
            SetupError::NotListed,
            SetupError::Download("reset".into()),
            SetupError::WrongSize {
                expected: 2,
                got: 1,
            },
            SetupError::Saving("disk full".into()),
            SetupError::NotApple,
            SetupError::NotAllowed,
            SetupError::InstallInProgress,
            SetupError::InstallFailed(1603),
        ]
        .iter()
        .map(failure_words)
        .collect();
        for said in &words {
            assert!(
                !said.is_empty() && !said.starts_with("devsvc_"),
                "{words:?}"
            );
        }
        assert!(words[8].contains("1603"), "{}", words[8]);
        // The two catalogue failures say the same, as do the two download failures; the rest each differ.
        assert_eq!((&words[0], &words[2]), (&words[1], &words[3]));
        assert_eq!(
            words.iter().collect::<std::collections::HashSet<_>>().len(),
            7,
            "{words:?}"
        );
    }

    /// Every language keeps each of the line's two lines on one line beside its button (and the download bar), so
    /// the page never jumps: measured in Inter at the window's fixed width, with 4 points spare for Windows' rendering.
    #[test]
    fn every_translation_fits_on_one_line_beside_its_button() {
        use crate::appearance::{INTER, INTER_MEDIUM, MARGIN, TEXT, TEXT_HELP, text_width};
        use crate::screen::remote::{DOT, DOT_GAP};
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(
                include_bytes!("../appearance/InterVariable.ttf")
                    .as_slice()
                    .into(),
            );
        const SPARE: f32 = 4.0;
        // The window's 575 less the page's margins, the box's border and padding, the dot, and the gap before the
        // space that pushes the button right.
        let room =
            575.0 - 2.0 * MARGIN - 2.0 - PADDING.left - PADDING.right - DOT - DOT_GAP - GAP - SPARE;
        let mut too_long = Vec::new();
        for locale in rust_i18n::available_locales!() {
            let button = |key: &str| {
                GAP + text_width(&t!(key, locale = locale), 12.5, INTER_MEDIUM) + 2.0 * 13.0
            };
            let (set_up, try_again, bar) = (
                button("devsvc_set_up"),
                button("devsvc_try_again"),
                BAR_W + GAP,
            );
            let lines = [
                ("devsvc_missing", set_up, true),
                ("devsvc_missing_help", set_up, false),
                ("devsvc_downloading", bar, true),
                ("devsvc_downloading_help", bar, false),
                ("devsvc_allow", 0.0, true),
                ("devsvc_allow_help", 0.0, false),
                ("devsvc_installing", 0.0, true),
                ("devsvc_installing_help", 0.0, false),
                ("devsvc_ready", 0.0, true),
                ("devsvc_ready_help", 0.0, false),
                ("devsvc_restart", 0.0, true),
                ("devsvc_restart_help", 0.0, false),
                ("devsvc_failed", try_again, true),
                ("devsvc_not_allowed", try_again, false),
                ("devsvc_not_listed", try_again, false),
                ("devsvc_download_failed", try_again, false),
                ("devsvc_save_failed", try_again, false),
                ("devsvc_not_apple", try_again, false),
                ("devsvc_install_busy", try_again, false),
                ("devsvc_install_failed", try_again, false),
            ];
            for (key, beside, headline) in lines {
                let words = t!(key, locale = locale, code = 1603, done = 40, total = 40);
                let width = text_width(&words, if headline { TEXT } else { TEXT_HELP }, INTER);
                if words.starts_with("devsvc_") || width + beside > room {
                    too_long.push(format!(
                        "{locale} {key}: {width:.0} + {beside:.0} > {room:.0}: {words}"
                    ));
                }
            }
            let progress = t!(
                "devsvc_downloading_help",
                locale = locale,
                done = 13,
                total = 40
            );
            assert!(
                progress.contains("13") && progress.contains("40"),
                "{locale}: {progress}"
            );
        }
        assert!(too_long.is_empty(), "{too_long:#?}");
    }

    #[test]
    fn a_phone_ends_the_line_unless_setting_up_is_under_way() {
        for setup in [Setup::Missing, Setup::Ready, Setup::Failed("why".into())] {
            assert_eq!(after_phone(Some(setup)), None);
        }
        for setup in UNDER_WAY {
            assert_eq!(after_phone(Some(setup.clone())), Some(setup));
        }
    }
}
