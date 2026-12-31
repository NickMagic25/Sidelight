//! The installing, finished and failed pages.
use std::collections::HashMap;

use iced::Alignment::Center;
use iced::padding;
use iced::widget::{Column, column, container, image, row, scrollable};
use iced::{Color, Element, Fill, Shrink, Task};
use rust_i18n::t;
use sidelight_utils::Device;

use super::package::{icon_picture, icon_shadow};
use super::parts::{centred, main_button, words};
use super::plain_error::{PlainError, failure, percent_text};
use super::sidestore::PhoneSteps;
use crate::appearance::{
    self, INTER, INTER_MEDIUM, INTER_SEMIBOLD, Look, Symbol, balance, style, symbol_stroke,
    text_width,
};
use crate::subscriptions::Progress;

const ICON: f32 = 64.0;
const BAR_W: f32 = 360.0;
const NOTE_W: f32 = 320.0;
const STEPS_W: f32 = 510.0;
/// The error box's width (420) less its padding and border.
const ERROR_MARGIN: f32 = 16.0;
const ERROR_W: f32 = 420.0 - 2.0 * ERROR_MARGIN - 2.0;

#[derive(Debug, Clone)]
pub enum Message {
    /// A step's words and how far the install has got: -1 failed (the words say why), 100 finished.
    Step(String, i32),
    /// Failed with these words (a preview).
    Failed(String),
    Finished,
    /// The device's own names for the apps a failure lists.
    AppNames(HashMap<String, String>),
    Back,
    /// SideStore's own install guide, from its phone steps.
    Guide,
}

/// A step's place for a note on the finished page in place of how far it has got.
pub const NOTE: i32 = 101;

/// The step that ends an install the person cancelled: back to the app's page, nothing said.
pub const CANCELLED: i32 = 102;

pub(crate) fn last_step_of_unfinished(why: &str) -> (String, i32) {
    match why == t!("error_install_cancelled") {
        true => (String::new(), CANCELLED),
        false => (format!("Error: {why}"), -1),
    }
}

/// An install's steps passed on to its page until `pass` refuses one. An install that ends without its last step (its
/// thread stopped short) is passed on as failed, so its page doesn't wait for ever with Back greyed out.
pub(crate) fn pass_on(
    steps: &std::sync::mpsc::Receiver<(String, i32)>,
    mut pass: impl FnMut((String, i32)) -> bool,
) {
    let mut ended = false;
    while let Ok(step) = steps.recv() {
        // The page's own rule (`update`): 100 finishes, -1 fails, a cancelled one goes back, a note is neither.
        ended |= step.1 == -1 || (step.1 >= 100 && step.1 != NOTE);
        if !pass(step) {
            return;
        }
    }
    if !ended {
        pass((
            "Error: the install stopped before it finished. Try again.".into(),
            -1,
        ));
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProgressScreen {
    pub status: String,
    pub progress: i32,
    /// Until it finishes or fails; Back waits meanwhile.
    pub installing: bool,
    /// The install's steps as it sends them.
    pub steps: Option<Progress>,
    pub app: String,
    pub icon: Option<image::Handle>,
    pub device: Option<Device>,
    pub failure: Option<PlainError>,
    /// Signed here with an Apple ID: only then can a refused signature be Apple's block on that Apple ID.
    pub apple_id_signed: bool,
    /// An install sent from the phone, shown here while it runs.
    pub from_phone: bool,
    /// An export: the app is saved to a file, on no device.
    pub to_file: bool,
    names: HashMap<String, String>,
    /// Lines for the finished page.
    notes: Vec<String>,
    /// What's left on the phone after SideStore's first install, with WireGuard's QR code.
    phone_steps: Option<(PhoneSteps, Vec<Qr>)>,
}

type Qr = (String, image::Handle, u32);

impl ProgressScreen {
    /// An install of `app` to `device` just begun, its steps arriving on `steps`.
    pub fn started(
        steps: Progress,
        app: String,
        icon: Option<image::Handle>,
        device: Option<Device>,
        apple_id_signed: bool,
    ) -> Self {
        Self {
            installing: true,
            apple_id_signed,
            steps: Some(steps),
            app,
            icon,
            device,
            ..Self::default()
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Step(why, -1) | Message::Failed(why) => self.fail(&why),
            Message::Step(note, NOTE) => {
                self.notes.push(note);
                Task::none()
            }
            Message::Step(_, CANCELLED) => {
                self.end();
                Task::done(Message::Back)
            }
            Message::Step(words, done) => {
                (self.status, self.progress) = (words, done);
                if done < 100 {
                    return Task::none();
                }
                self.end();
                Task::done(Message::Finished)
            }
            Message::Finished => {
                self.progress = 100;
                self.end();
                Task::none()
            }
            Message::AppNames(names) => {
                self.names = names;
                Task::none()
            }
            Message::Back => Task::none(),
            Message::Guide => {
                if let Some((steps, _)) = &self.phone_steps {
                    super::general::open_page(steps.store.guide());
                }
                Task::none()
            }
        }
    }

    /// The finished page lists what's left on the phone (a store's first install).
    pub fn with_phone_steps(mut self, steps: Option<PhoneSteps>) -> Self {
        self.phone_steps = steps.map(|steps| {
            let codes = steps.steps().into_iter().filter_map(|(_, code)| code);
            let codes = codes.filter_map(|code| super::remote::qr_picture(code.into()));
            let codes = codes.collect();
            (steps, codes)
        });
        self
    }

    fn end(&mut self) {
        self.steps = None;
        self.installing = false;
    }

    /// The device as the device menu names it ("This Mac", or iPhone or iPad when it gave no name).
    fn device_name(&self) -> String {
        self.device
            .as_ref()
            .map(super::top_bar::name)
            .unwrap_or_default()
    }

    /// The failed state; when the words name apps, asks the device what it calls them.
    fn fail(&mut self, raw: &str) -> Task<Message> {
        log::warn!("Install failed: {raw}");
        let tv = self.device.as_ref().is_some_and(|d| d.apple_tv);
        let mut failure = failure(raw, self.apple_id_signed, tv);
        if self.to_file {
            failure.title = t!("progress_export_failed").into();
        }
        self.progress = -1;
        self.end();
        let ask = self.device.clone().filter(|_| !failure.apps.is_empty());
        self.failure = Some(failure);
        // In a runtime of its own: the phone's connection needs Tokio's, which the window's executor isn't.
        match ask {
            Some(device) => crate::background::task(
                crate::background::Threads::Many,
                move || async move {
                    match crate::install::reach_by_code(&device).await {
                        Ok(device) => device.app_names().await.unwrap_or_default(),
                        Err(_) => Default::default(),
                    }
                },
                Message::AppNames,
            ),
            None => Task::none(),
        }
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let device = self.device_name();
        let centre = match (&self.failure, self.progress >= 100) {
            (Some(failure), _) => self.failed(look, failure),
            (None, true) if let Some((steps, codes)) = self.on_phone() => {
                self.finish_on_phone(look, steps, codes)
            }
            (None, true) => column![
                well(look.green, Symbol::Check),
                words(t!("progress_finished"), appearance::TEXT_TITLE, look.text)
                    .font(INTER_SEMIBOLD),
                words(self.done(&device), 12.5, look.dim),
            ]
            .extend(self.notes.iter().map(|note| {
                container(warning(look, note, NOTE_W))
                    .padding(padding::top(10))
                    .into()
            })),
            (None, false) => self.installing(look, &device),
        };
        // Centred when it fits; a long finished page (many steps, a note, a long language) scrolls instead of being cut.
        let centre = container(centre.spacing(4).align_x(Center)).center_x(Fill);
        let centre = scrollable(centre)
            .height(Shrink)
            .direction(scrollable::Direction::Vertical(style::scrollbar()))
            .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
        column![container(centre).center(Fill), self.back(look)]
            .spacing(appearance::GAP)
            .into()
    }

    /// What's left on the phone, for a store installed there (not saved to a file).
    fn on_phone(&self) -> Option<&(PhoneSteps, Vec<Qr>)> {
        self.phone_steps.as_ref().filter(|_| !self.to_file)
    }

    /// The finished page's line: where the app is now.
    fn done(&self, device: &str) -> String {
        match self.to_file {
            true => t!("progress_saved", app = self.app).into(),
            false => t!("progress_now_on", app = self.app, device = device).into(),
        }
    }

    /// The line over the bar, and for a device, which one and to keep it connected.
    fn doing(&self, device: &str) -> (String, Option<[String; 2]>) {
        if self.to_file {
            return (t!("progress_export_title", app = self.app).into(), None);
        }
        let on = t!("progress_on", device = device).into();
        let keep = t!("progress_keep_connected");
        let keep = balance(&keep, NOTE_W, appearance::TEXT_HELP, INTER);
        let doing = t!("progress_installing", app = self.app).into();
        (doing, Some([on, keep]))
    }

    /// Its name installed (big, with its tick), a line, then the steps left on the phone, numbered, the WireGuard one
    /// with its QR code; a note (a pairing file that didn't go in) above the steps.
    fn finish_on_phone(&self, look: Look, steps: &PhoneSteps, codes: &[Qr]) -> Column<'_, Message> {
        let number = |n: usize| {
            container(words(n.to_string(), 11.5, look.accent).font(INTER_SEMIBOLD))
                .center(20)
                .style(move |_| style::well(look.accent.scale_alpha(0.14)))
        };
        let guide = super::parts::small(
            look,
            steps.store.guide_label(),
            Some(Symbol::Share),
            Some(Message::Guide),
        );
        let tick = container(symbol_stroke(Symbol::Check, 16.0, 1.6, look.green))
            .center(32)
            .style(move |_| style::well(look.green.scale_alpha(0.14)));
        let installed = words(steps.store.installed_label(), 22.0, look.text).font(INTER_SEMIBOLD);
        let head = container(row![tick, installed].spacing(12).align_y(Center))
            .center_x(Fill)
            .padding(padding::bottom(4));
        let title = words(steps.title(), appearance::TEXT, look.text).font(INTER_SEMIBOLD);
        let mut list = Column::new()
            .spacing(10)
            .push(head)
            .push(container(super::parts::line(look)).padding(padding::bottom(2)))
            .extend(
                self.notes
                    .iter()
                    .map(|note| warning(look, note, STEPS_W - 32.0).into()),
            )
            .push(row![title.width(Fill), guide].spacing(10).align_y(Center));
        // The QR codes stand at the top beside the steps, each with its step's number, so both are in view at once
        // (at the smallest window size the second can need a short scroll: smaller, it couldn't be read).
        let (mut shown, mut widest) = (column![].spacing(10), 0.0);
        let said = steps.steps();
        for (n, (_, code)) in (1..).zip(&said) {
            let code = code.and_then(|code| codes.iter().find(|(data, ..)| data == code));
            if let Some(code) = code {
                let (code, side) = super::remote::qr_box(look, code);
                shown = shown.push(row![number(n), code].spacing(8));
                widest = side.max(widest);
            }
        }
        // Each step in even lines for its room (a little less, as a small window's letters are wider), so none ends on
        // a lone word.
        let room = STEPS_W - 32.0 - 30.0 - (widest + 20.0 + 8.0 + 12.0) - 8.0;
        let mut beside = column![].spacing(10).width(Fill);
        for (n, (step, _)) in (1..).zip(&said) {
            let step = balance(step, room, appearance::TEXT_HELP, INTER);
            let step = words(step, appearance::TEXT_HELP, look.text).width(Fill);
            beside = beside.push(row![number(n), step].spacing(10));
        }
        list = list.push(row![beside, shown].spacing(12));
        column![
            container(list)
                .width(STEPS_W)
                .padding([14, 16])
                .style(move |_| style::group(look))
        ]
    }

    /// The step under the bar, with how far it has got; a whole sentence (`progress_waking`) stands alone.
    fn step(&self) -> String {
        match percent_text(self.progress) {
            _ if self.status.ends_with(['.', '。']) => self.status.clone(),
            Some(percent) if !self.status.is_empty() => format!("{} · {percent}", self.status),
            Some(percent) => percent,
            None => self.status.clone(),
        }
    }

    fn installing(&self, look: Look, device: &str) -> Column<'_, Message> {
        let step = balance(&self.step(), BAR_W, 12.5, INTER);
        let bar =
            super::parts::progress(look, self.progress.clamp(0, 100) as f32 / 100.0, BAR_W, 6.0);
        let (doing, about) = self.doing(device);
        let (on, keep) = about.map(|[on, keep]| (on, keep)).unzip();
        column![
            gap_below(
                icon_shadow(icon_picture(look, self.icon.clone(), ICON, 1.0), ICON, 0.25),
                10.0
            ),
            words(doing, appearance::TEXT_TITLE, look.text).font(INTER_SEMIBOLD),
        ]
        .push(on.map(|on| words(on, 12.5, look.dim)))
        .push(container(bar).padding(padding::top(14).bottom(4)))
        .push(centred(step, 12.5, 1.3, look.dim, INTER))
        .push(keep.map(|keep| {
            container(centred(keep, appearance::TEXT_HELP, 1.4, look.dim, INTER))
                .padding(padding::top(10))
        }))
    }

    /// The error's words in a box, and the apps it names by the device's own names where it gave them.
    fn failed(&self, look: Look, failure: &PlainError) -> Column<'_, Message> {
        let body = balance(&failure.body, ERROR_W, appearance::TEXT_HELP, INTER);
        let names: Vec<String> = failure
            .apps
            .iter()
            .map(|id| self.names.get(id).unwrap_or(id).clone())
            .collect();
        // As wide as the widest line, words or app name, with an even margin: no empty band either side.
        // The words measured whole, as they are drawn: a line alone could be shaped differently.
        let widest = names
            .iter()
            .map(|name| text_width(name, appearance::TEXT_HELP, INTER_MEDIUM))
            .fold(text_width(&body, appearance::TEXT_HELP, INTER), f32::max);
        let mut inside = column![centred(body, appearance::TEXT_HELP, 1.45, look.text, INTER)]
            .spacing(6)
            .width(Fill)
            .align_x(Center);
        if !names.is_empty() {
            inside = inside.push(
                Column::from_iter(names.into_iter().map(|name| {
                    centred(name, appearance::TEXT_HELP, 1.45, look.text, INTER_MEDIUM).into()
                }))
                .align_x(Center),
            );
        }
        let error = container(inside)
            .padding([10.0, ERROR_MARGIN])
            .width(widest.ceil().min(ERROR_W) + 2.0 * ERROR_MARGIN + 2.0)
            .style(move |_| style::field_box(look));
        column![
            well(look.red, Symbol::X),
            words(failure.title.clone(), appearance::TEXT_TITLE, look.text).font(INTER_SEMIBOLD),
            container(error).padding(padding::top(12)),
        ]
    }

    /// Back, which waits while the app is installing.
    fn back(&self, look: Look) -> Element<'_, Message> {
        let back = (!self.installing).then_some(Message::Back);
        main_button(look, Symbol::Back, t!("back").into(), false, back)
            .width(Fill)
            .into()
    }
}

fn gap_below<'a>(part: impl Into<Element<'a, Message>>, gap: f32) -> Element<'a, Message> {
    container(part).padding(padding::bottom(gap)).into()
}

/// The finished tick or the failed cross in its tinted round well.
fn well<'a>(color: Color, mark: Symbol) -> Element<'a, Message> {
    gap_below(
        container(symbol_stroke(mark, 28.0, 1.6, color))
            .center(ICON)
            .style(move |_| style::well(color.scale_alpha(0.14))),
        10.0,
    )
}

/// Something still to do after a finished install: amber with a warning sign, not a failure.
fn warning<'a>(look: Look, note: &str, width: f32) -> iced::widget::Row<'a, Message> {
    let sign = symbol_stroke(Symbol::Alert, 15.0, 1.6, look.amber_dot);
    // Measured in regular, with room for medium: medium Arabic takes seconds to balance.
    let lines = balance(note, (width - 23.0) * 0.96, appearance::TEXT_HELP, INTER);
    let said = words(lines, appearance::TEXT_HELP, look.amber_text).font(INTER_MEDIUM);
    row![sign, said].spacing(8).align_y(Center)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_is_named_as_the_device_menu_names_it() {
        let mut screen = ProgressScreen::default();
        let device = |name: &str, is_mac: bool| {
            let mut device = Device::saved(name, "u", is_mac, false);
            device.tablet = true;
            device
        };
        screen.device = Some(device("", false));
        assert_eq!(screen.device_name(), "iPad");
        screen.device = Some(device("Studio Mac", true));
        assert_eq!(screen.device_name(), "This Mac");
        screen.device = Some(device("Fern's iPad", false));
        assert_eq!(screen.device_name(), "Fern's iPad");
    }

    /// Waiting on a sleeping phone isn't getting further, and says what to do instead.
    #[test]
    fn a_wait_shows_no_percentage() {
        let step = |status: &str| {
            let (status, progress) = (status.into(), 10);
            ProgressScreen {
                status,
                progress,
                ..Default::default()
            }
            .step()
        };
        assert!(step("Preparing package…").ends_with("10%"));
        for language in rust_i18n::available_locales!() {
            let waiting = t!("progress_waking", locale = language, phone = "iPhone");
            assert_eq!(step(&waiting), waiting);
        }
    }

    /// What reaches the page once an install that sent `sent` has ended.
    fn passed(sent: &[i32]) -> Vec<i32> {
        let (steps, said) = std::sync::mpsc::channel();
        for &done in sent {
            steps.send((String::new(), done)).unwrap();
        }
        drop(steps);
        let mut passed = Vec::new();
        pass_on(&said, |(_, done)| {
            passed.push(done);
            true
        });
        passed
    }

    #[test]
    fn an_install_that_ends_without_its_last_step_has_failed() {
        assert_eq!(passed(&[50, 100]), [50, 100], "finished: nothing added");
        assert_eq!(passed(&[50, -1]), [50, -1], "failed: nothing added");
        assert_eq!(passed(&[50, NOTE, 100]), [50, NOTE, 100]);
        assert_eq!(passed(&[50, NOTE]), [50, NOTE, -1], "a note isn't the end");
        assert_eq!(passed(&[]), [-1], "its thread never began");
        assert_eq!(passed(&[90, CANCELLED]), [90, CANCELLED], "gone back");
    }

    fn export() -> ProgressScreen {
        rust_i18n::set_locale("en");
        ProgressScreen {
            installing: true,
            to_file: true,
            app: "Tiny".into(),
            ..Default::default()
        }
    }

    #[test]
    fn an_export_never_speaks_of_a_device() {
        let mut page = export();
        assert_eq!(page.doing(""), ("Exporting Tiny".to_string(), None));
        assert_eq!(page.done(""), "Tiny is saved.");
        let _ = page.update(Message::Step("Error: no room".into(), -1));
        assert_eq!(page.failure.unwrap().title, "Export Failed");
        // Back from a store's install that failed, then saved to a file instead: nothing is on the phone.
        let steps = PhoneSteps {
            store: crate::screen::sidestore::Store::SideStore,
            tablet: false,
            developer_mode: None,
            asks_trust: false,
            tunnel: None,
            udid: String::new(),
        };
        let mut page = export().with_phone_steps(Some(steps));
        assert!(page.on_phone().is_none());
        page.to_file = false;
        assert!(page.on_phone().is_some());
    }

    #[test]
    fn an_install_names_its_device() {
        let page = ProgressScreen {
            to_file: false,
            ..export()
        };
        let (doing, about) = page.doing("Test iPad");
        assert_eq!(doing, "Installing Tiny");
        assert_eq!(about.unwrap()[0], "on Test iPad");
        assert_eq!(page.done("Test iPad"), "Tiny is now on Test iPad.");
    }

    #[test]
    fn a_cancelled_save_box_never_finishes() {
        let mut page = export();
        let _ = page.update(Message::Step(String::new(), CANCELLED));
        assert!(page.progress < 100 && page.failure.is_none());
        assert!(!page.installing, "Back works");
    }

    /// A no to any of an install's questions goes back as a cancelled Save box does; a failure still says why.
    #[test]
    fn a_no_to_a_question_is_not_a_failure() {
        let refusal = sidelight_utils::own_certificate::Refusal::Cancelled;
        for why in [
            t!("error_install_cancelled").to_string(),
            crate::install::refusal_words(&refusal, "Test iPad").0,
        ] {
            let mut page = export();
            let (words, done) = super::last_step_of_unfinished(&why);
            let _ = page.update(Message::Step(words, done));
            assert!(page.failure.is_none() && !page.installing, "{why}");
        }
        let mut page = export();
        let (words, done) = super::last_step_of_unfinished("no room");
        let _ = page.update(Message::Step(words, done));
        assert!(page.failure.is_some());
    }
}
