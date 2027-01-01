//! Settings' "Refresh from anywhere" section (docs/refresh-from-anywhere.md).

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use iced::widget::{button, column, container, image, row, text_input};
use iced::{Alignment, Color, Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_store::{AccountStore, RefreshDevice};

use super::guide::Guide;
use super::parts;
use super::settings::Message;
use crate::appearance::{self, INTER_MEDIUM, Look, Symbol, style, switch, tick};
use crate::remote::tailnet::{BackendState, Peer, TailnetStatus};
use crate::remote::{PhoneState, Snapshot};

/// The QR code: dark modules on its paper (see-through, so the box's paper shows), in a 92-point box with a line round
/// it.
const QR_INK: [u8; 4] = [0x0f, 0x17, 0x26, 0xff];
pub(super) const QR_BOX: f32 = 92.0;
const QR_PAPER_DARK: Color = Color::from_rgb8(0xe9, 0xee, 0xf7);
const QR_PAPER_LIGHT: Color = Color::WHITE;

/// The section's state between polls.
#[derive(Debug, Default)]
pub struct RemoteSection {
    snapshot: Option<Snapshot>,
    /// The QR picture of the link waiting now, its side in pixels.
    qr: Option<(String, image::Handle, u32)>,
    /// The QR picture of the phone page's address (installing from the phone).
    page_qr: Option<(String, image::Handle, u32)>,
    pub polling: bool,
    pub checking: bool,
    pub signing_out: bool,
    /// Names being typed, by phone.
    drafts: HashMap<String, String>,
    /// What the Tailscale side last showed, as the log says it.
    shown: String,
}

impl RemoteSection {
    pub fn status(&self) -> Option<&Result<TailnetStatus, String>> {
        self.snapshot.as_ref().map(|s| &s.status)
    }

    /// The login link waiting now.
    pub fn login_link(&self) -> Option<String> {
        self.qr.as_ref().map(|(url, ..)| url.clone())
    }

    pub fn set_snapshot(&mut self, snapshot: Snapshot) {
        let url = snapshot
            .status
            .as_ref()
            .ok()
            .and_then(|s| s.auth_url.clone());
        if url.as_ref() != self.qr.as_ref().map(|(u, ..)| u) {
            self.qr = url.and_then(qr_picture);
        }
        let page = snapshot.status.as_ref().ok().and_then(page_address);
        if page.as_ref() != self.page_qr.as_ref().map(|(u, ..)| u) {
            self.page_qr = page.and_then(qr_picture);
        }
        let now_shown = shown(&snapshot.status);
        if now_shown != self.shown {
            log::info!("Refresh from anywhere: Tailscale shows {now_shown}");
            self.shown = now_shown;
        }
        self.snapshot = Some(snapshot);
        self.polling = false;
    }

    /// "Check now"'s answers, kept until the next poll brings the same from the hub.
    pub fn checked(&mut self, states: Vec<(String, PhoneState)>) {
        if let Some(s) = self.snapshot.as_mut() {
            s.phones.extend(states);
        }
        self.checking = false;
    }

    pub fn edit_name(&mut self, udid: String, typed: String) {
        self.drafts.insert(udid, typed);
    }

    pub fn name_saved(&mut self, udid: &str) {
        self.drafts.remove(udid);
    }

    /// Refresh from anywhere in Settings: the switch in the heading, a line of help, then two columns, Tailscale on
    /// the left and the devices on the right, and the reminders tick box.
    pub fn view<'a>(&'a self, look: Look, store: &'a AccountStore) -> Element<'a, Message> {
        let on = store.remote_refresh();
        let help = column![
            parts::note(look, t!("remote_help")),
            more_help(look, Guide::Remote)
        ]
        .spacing(8);
        let help = container(help).padding([10, 12]);
        let mut body = column![help];
        if on {
            let now = Utc::now();
            let status = self.status();
            let ok = status.and_then(|s| s.as_ref().ok());
            let line = tailscale_line(status);
            let column_of = |title: std::borrow::Cow<'_, str>, inside: Element<'a, Message>| {
                column![
                    parts::words(title, appearance::TEXT_HELP, look.dim).font(INTER_MEDIUM),
                    inside
                ]
                .spacing(10)
                .width(Fill)
            };
            let columns = row![
                column_of(
                    t!("remote_tailscale"),
                    self.view_tailscale(look, &line, ok, now)
                ),
                column_of(
                    t!("remote_devices"),
                    self.view_devices(look, store, &line, ok, now)
                ),
            ]
            .spacing(16);
            body = body.push(container(columns).padding(parts::in_group(4.0, 12.0)));
            body = body.push(parts::line(look)).push(self.view_phone_install(
                look,
                store.phone_install(),
                ok,
            ));
            if cfg!(target_os = "macos") {
                let remind = store.remind_on_phone();
                let tick = button(
                    row![
                        tick(look, remind),
                        parts::words(t!("remote_remind"), appearance::TEXT, look.text)
                    ]
                    .spacing(9)
                    .height(Fill)
                    .align_y(Alignment::Center),
                )
                .width(Fill)
                .height(30)
                .padding([0, 12])
                .style(move |_, status| style::bare(look, status))
                .on_press(Message::ToggleRemindOnPhone(!remind));
                body = body.push(parts::line(look)).push(tick);
            }
        }
        parts::headed(
            look,
            t!("remote_title"),
            Some(switch(look, on, Message::ToggleRemote)),
            true,
            body,
        )
    }

    /// Installing from the phone: its switch, then while on, the page's QR code and address, or why it's off.
    fn view_phone_install<'a>(
        &'a self,
        look: Look,
        on: bool,
        status: Option<&TailnetStatus>,
    ) -> Element<'a, Message> {
        let heading = row![
            column![
                parts::words(t!("phone_install_title"), appearance::TEXT, look.text),
                parts::help(t!("phone_install_help"), look.dim),
            ]
            .spacing(3)
            .width(Fill),
            switch(look, on, Message::TogglePhoneInstall),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let mut items = column![heading, more_help(look, Guide::Phone)].spacing(10);
        let running = status.is_some_and(|s| s.state == BackendState::Running);
        match (&self.page_qr, on && running) {
            (_, false) if !on => {}
            (Some(qr), true) => {
                let words = column![
                    parts::words(t!("phone_install_scan"), appearance::TEXT, look.text),
                    parts::help(t!("phone_install_open", address = qr.0.as_str()), look.dim),
                ]
                .spacing(4)
                .width(Fill);
                items = items.push(row![qr_box(look, qr).0, words].spacing(12));
            }
            _ => {
                items = items.push(parts::help(
                    t!("phone_install_off_until_tailscale"),
                    look.dim,
                ))
            }
        }
        container(items).padding([10, 12]).into()
    }

    fn view_tailscale(
        &self,
        look: Look,
        line: &TailscaleLine,
        status: Option<&TailnetStatus>,
        now: DateTime<Utc>,
    ) -> Element<'_, Message> {
        match line {
            TailscaleLine::Qr(_) => {
                let mut items = column![].spacing(10);
                if let Some(qr) = &self.qr {
                    items = items.push(qr_box(look, qr).0);
                }
                items
                    .push(parts::words(t!("remote_scan"), appearance::TEXT, look.text))
                    .push(parts::help(t!("remote_scan_help"), look.dim))
                    .push(
                        row![
                            parts::small(
                                look,
                                t!("remote_open_link").into(),
                                Some(Symbol::Link),
                                Some(Message::OpenLoginLink)
                            ),
                            parts::small(
                                look,
                                t!("remote_copy_link").into(),
                                Some(Symbol::Copy),
                                Some(Message::CopyLoginLink)
                            ),
                        ]
                        .spacing(8)
                        .wrap(),
                    )
                    .into()
            }
            TailscaleLine::SignedIn(name) => {
                let mut under = vec![(name.clone(), false)];
                let mut buttons = row![].spacing(8);
                if let Some(at) = status.and_then(|s| expiring(s.key_expiry, now)) {
                    under.push((computer_key_line(at), true));
                    let again = Some(Message::SignInAgain);
                    buttons = buttons.push(parts::small(
                        look,
                        t!("remote_sign_in_again").into(),
                        None,
                        again,
                    ));
                }
                let out = (!self.signing_out).then_some(Message::SignOutTailscale);
                buttons = buttons.push(parts::small(look, t!("remote_sign_out").into(), None, out));
                column![
                    state(look, Tone::Good, t!("remote_signed_in").into(), under),
                    buttons.wrap()
                ]
                .spacing(10)
                .into()
            }
            TailscaleLine::NotSignedIn => column![
                state(
                    look,
                    Tone::Action,
                    t!("remote_not_signed_in").into(),
                    vec![]
                ),
                parts::small(
                    look,
                    t!("remote_sign_in").into(),
                    None,
                    Some(Message::SignInAgain)
                ),
            ]
            .spacing(10)
            .into(),
            TailscaleLine::Starting => {
                state(look, Tone::Quiet, t!("remote_starting").into(), vec![])
            }
            TailscaleLine::Broken(why) => state(
                look,
                Tone::Action,
                t!("remote_broken").into(),
                vec![(why.clone(), false)],
            ),
        }
    }

    /// Each device with Auto Refresh apps, then "Check now".
    fn view_devices<'a>(
        &'a self,
        look: Look,
        store: &'a AccountStore,
        line: &TailscaleLine,
        status: Option<&TailnetStatus>,
        now: DateTime<Utc>,
    ) -> Element<'a, Message> {
        let Some(snapshot) = &self.snapshot else {
            return state(look, Tone::Quiet, t!("remote_starting").into(), vec![]);
        };
        let rows = phone_rows(
            store.refreshes(),
            &snapshot.phones,
            |u| snapshot.paired.contains(u),
            |u| snapshot.by_code.contains(u),
            status,
            now,
        );
        if rows.is_empty() {
            return parts::help(t!("remote_no_phones"), look.dim).into();
        }
        let mut list = column![].spacing(10);
        for r in rows {
            let mut under = vec![(r.line.clone(), r.tone == Tone::Action)];
            under.extend(r.key_line.map(|key| (key, true)));
            let mut block = column![state(look, r.tone, r.name.clone(), under)];
            if r.name_box {
                block = block.push(
                    container(self.view_name_box(look, &r.udid, store, status))
                        .padding(padding::top(8).left(DOT + DOT_GAP)),
                );
            }
            list = list.push(block);
        }
        let signed_in = matches!(line, TailscaleLine::SignedIn(_));
        let check = if self.checking {
            t!("remote_checking")
        } else {
            t!("remote_check_now")
        };
        let press = (signed_in && !self.checking).then_some(Message::CheckNow);
        list.push(parts::small(
            look,
            check.into(),
            Some(Symbol::Refresh),
            press,
        ))
        .into()
    }

    /// The name box under a device Sidelight can't find, with the account's iPhones and iPads to pick.
    fn view_name_box<'a>(
        &'a self,
        look: Look,
        udid: &str,
        store: &AccountStore,
        status: Option<&TailnetStatus>,
    ) -> Element<'a, Message> {
        let stored = store
            .get_refresh_device(udid)
            .and_then(|d| d.remote.typed_name.clone());
        let draft = self
            .drafts
            .get(udid)
            .cloned()
            .or(stored)
            .unwrap_or_default();
        let id = udid.to_string();
        let input = appearance::field_ring(
            look,
            text_input(&t!("remote_name_placeholder"), &draft)
                .on_input(move |typed| Message::EditName(id.clone(), typed))
                .on_submit(Message::TypedName(udid.to_string(), draft.clone()))
                .size(appearance::TEXT_HELP)
                .padding([6, 9])
                .style(move |_, s| style::field(look, s)),
        );
        let save = Some(Message::TypedName(udid.to_string(), draft));
        let mut boxes = column![
            row![
                input,
                parts::small(look, t!("remote_name_save").into(), None, save)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8);
        let offered = status
            .map(|s| offered_names(s, store.refreshes(), udid))
            .unwrap_or_default();
        if !offered.is_empty() {
            let mut picks = row![].spacing(8);
            for name in offered {
                let pick = Some(Message::TypedName(udid.to_string(), name.clone()));
                picks = picks.push(parts::small(look, name, None, pick));
            }
            boxes = boxes
                .push(parts::words(
                    t!("remote_name_pick"),
                    appearance::TEXT_HELP,
                    look.dim,
                ))
                .push(picks.wrap());
        }
        boxes.into()
    }
}

/// A status: its dot, a line, and dim lines under it (amber where the user is needed).
fn state<'a>(
    look: Look,
    tone: Tone,
    title: String,
    under: Vec<(String, bool)>,
) -> Element<'a, Message> {
    status(look, tone, title, under, Fill)
}

/// `state` at any width: the device-service line keeps its words to their own width, so its bar sits beside them.
pub(super) fn status<'a, M: 'a>(
    look: Look,
    tone: Tone,
    title: String,
    under: Vec<(String, bool)>,
    width: iced::Length,
) -> Element<'a, M> {
    let mut words = column![parts::words(title, appearance::TEXT, look.text)];
    for (line, warm) in under {
        let ink = if warm { look.amber_text } else { look.dim };
        words = words.push(container(parts::help(line, ink)).padding(padding::top(1)));
    }
    let colour = match tone {
        Tone::Good => look.green,
        Tone::Action => look.amber_dot,
        Tone::Bad => look.red,
        Tone::Quiet => look.dim.scale_alpha(0.55),
    };
    let dot = container(appearance::dot(colour)).padding(padding::top(6));
    row![dot, words.width(width)].spacing(DOT_GAP).into()
}

/// The status dot, and the room after it: lines under a dotted one start where its words do.
pub(super) const DOT: f32 = 7.0;
pub(super) const DOT_GAP: f32 = 9.0;

/// How a device or Tailscale stands, shown by the dot's colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    /// Working.
    Good,
    /// Needs the user (plug in, Trust, a name, a sign-in).
    Action,
    /// Nothing to do now (away, not reached yet, or too old for it).
    Quiet,
    /// Failed (the device-service line).
    Bad,
}

/// A device's tone from its state.
pub fn tone(state: Option<&PhoneState>) -> Tone {
    match state {
        Some(PhoneState::Ready(_)) => Tone::Good,
        Some(
            PhoneState::NeedsCable
            | PhoneState::NeedsCode
            | PhoneState::NeedsTrust
            | PhoneState::NoTailscale,
        ) => Tone::Action,
        Some(PhoneState::NotReachable | PhoneState::TooOld) | None => Tone::Quiet,
    }
}

/// The line under this computer's name when its Tailscale sign-in runs out soon.
pub fn computer_key_line(at: DateTime<Utc>) -> String {
    t!("remote_key_computer_short", day = date(at)).to_string()
}

/// Runs `work` on a thread of its own with a Tokio runtime (the helper's client and the tunnel
/// need one), then gives its result to the screen.
pub fn on_thread<T, F>(
    work: impl FnOnce() -> F + Send + 'static,
    done: impl Fn(T) -> super::Message + Send + 'static,
) -> Task<super::Message>
where
    F: std::future::Future<Output = T> + 'static,
    T: Send + 'static,
{
    crate::background::task(crate::background::Threads::One, work, done)
}

/// The helper's state for the log, never the sign-in link itself.
pub fn shown(status: &Result<TailnetStatus, String>) -> String {
    match status {
        Err(why) => format!("not working ({why})"),
        Ok(s) if s.auth_url.is_some() => format!("{:?}, with a sign-in link", s.state),
        Ok(s) => format!("{:?}", s.state),
    }
}

/// The Tailscale line of the section.
#[derive(Debug, Clone, PartialEq)]
pub enum TailscaleLine {
    /// Waiting for the helper's first answer, or Tailscale starting.
    Starting,
    /// A sign-in waits: the QR code of this link.
    Qr(String),
    /// "signed in (<this computer's name>)".
    SignedIn(String),
    /// Signed out with no link yet: a "Sign in" button.
    NotSignedIn,
    /// The helper isn't answering.
    Broken(String),
}

pub fn tailscale_line(status: Option<&Result<TailnetStatus, String>>) -> TailscaleLine {
    match status {
        None => TailscaleLine::Starting,
        Some(Err(why)) => TailscaleLine::Broken(why.clone()),
        Some(Ok(s)) => match (&s.auth_url, &s.state) {
            (Some(url), _) => TailscaleLine::Qr(url.clone()),
            (None, BackendState::Running) => TailscaleLine::SignedIn(s.self_name.clone()),
            (None, BackendState::NeedsLogin) => TailscaleLine::NotSignedIn,
            _ => TailscaleLine::Starting,
        },
    }
}

/// A key that runs out within this many days gets a line in Settings and a notice.
pub const KEY_WARNING_DAYS: i64 = 14;

/// How often Settings asks the helper: every 30 s while signed in and running, else every 2 s.
pub fn poll_every(status: Option<&Result<TailnetStatus, String>>) -> Duration {
    match status {
        Some(Ok(s)) if s.state == BackendState::Running && s.auth_url.is_none() => {
            Duration::from_secs(30)
        }
        _ => Duration::from_secs(2),
    }
}

/// The key's end, if it falls within `KEY_WARNING_DAYS` of now.
pub fn expiring(expiry: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    expiry.filter(|at| *at - now <= chrono::Duration::days(KEY_WARNING_DAYS))
}

/// A day in the language Sidelight shows: "Tuesday 8 December" (notices and reminders).
pub fn day(at: DateTime<Utc>) -> String {
    in_words(at, true, &rust_i18n::locale())
}

/// A date in Settings' narrow columns: "8 December" (always within two weeks).
pub fn date(at: DateTime<Utc>) -> String {
    in_words(at, false, &rust_i18n::locale())
}

/// A date a year or so away in `lang`, with its year (when a certificate runs out).
pub fn date_with_year(at: DateTime<Utc>, lang: &str) -> String {
    let order = t!("date_year", locale = lang);
    let date = at
        .with_timezone(&Local)
        .format_localized(&order, names_for(lang));
    whole(date.to_string(), lang)
}

/// In Arabic, a date set apart by marks drawn as nothing, so a name before it can't take its day. The older
/// embedding marks: Windows' own menus (the tray) draw the newer isolate marks as boxes.
fn whole(date: String, lang: &str) -> String {
    match crate::language::reads_from_right(lang) {
        true => format!("\u{202B}{date}\u{202C}"),
        false => date,
    }
}

/// A date in words in `lang`: the order its locale file gives (`date_long` with the weekday,
/// `date_short` without) and its own month and day names.
pub fn in_words(at: DateTime<Utc>, long: bool, lang: &str) -> String {
    let order = if long {
        t!("date_long", locale = lang)
    } else {
        t!("date_short", locale = lang)
    };
    let date = at
        .with_timezone(&Local)
        .format_localized(&order, names_for(lang));
    whole(date.to_string(), lang)
}

/// The date library's month and day names for one of Sidelight's `locales/` files (English otherwise).
fn names_for(lang: &str) -> chrono::Locale {
    use chrono::Locale::*;
    match lang {
        "de" => de_DE,
        "es" => es_ES,
        "fr" => fr_FR,
        "it" => it_IT,
        "ja" => ja_JP,
        "zh_cn" => zh_CN,
        "zh_tw" => zh_TW,
        "ru" => ru_RU,
        "ua" => uk_UA,
        "pl" => pl_PL,
        "tr" => tr_TR,
        "fi" => fi_FI,
        "vi" => vi_VN,
        "ar" => ar_SA,
        _ => en_GB,
    }
}

/// What's typed in a phone's name box, as it's stored: trimmed, or nothing.
pub fn typed_value(text: &str) -> Option<String> {
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

/// The account's iPhones and iPads, by Tailscale name, offered under the name box.
pub fn ios_peers(status: &TailnetStatus) -> Vec<String> {
    let mut names: Vec<String> = status
        .peers
        .iter()
        .filter(|p| p.os == "iOS")
        .map(|p| p.name.clone())
        .collect();
    names.sort();
    names
}

/// The names offered under a phone's name box: the account's iPhones and iPads, less those already
/// found to be another phone in the list.
pub fn offered_names(
    status: &TailnetStatus,
    devices: &HashMap<String, RefreshDevice>,
    udid: &str,
) -> Vec<String> {
    let taken: Vec<&str> = devices
        .values()
        .filter(|d| d.udid != udid)
        .filter_map(|d| peer_for(d, status))
        .map(|p| p.name.as_str())
        .collect();
    ios_peers(status)
        .into_iter()
        .filter(|n| !taken.contains(&n.as_str()))
        .collect()
}

/// The account's device that is this phone: where it was last reached, or the name it was found by.
pub fn peer_for<'a>(device: &RefreshDevice, status: &'a TailnetStatus) -> Option<&'a Peer> {
    let link = &device.remote;
    let named = |p: &&Peer| {
        [&link.name, &link.typed_name]
            .into_iter()
            .flatten()
            .any(|n| p.name.eq_ignore_ascii_case(n.trim()))
    };
    status
        .peers
        .iter()
        .find(|p| link.address.is_some_and(|ip| p.ips.contains(&ip)))
        .or_else(|| status.peers.iter().find(named))
}

/// One phone's line in Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneRow {
    pub udid: String,
    pub name: String,
    pub line: String,
    /// The name box: only for a phone Sidelight can't find among the account's devices.
    pub name_box: bool,
    /// "Open Tailscale on it by …" when the phone's Tailscale key runs out soon.
    pub key_line: Option<String>,
    pub tone: Tone,
}

/// Every device in the Auto Refresh list but this Mac, by name: the state the last check left, else
/// what's known without one.
pub fn phone_rows(
    devices: &HashMap<String, RefreshDevice>,
    states: &HashMap<String, PhoneState>,
    has_pairing: impl Fn(&str) -> bool,
    by_code: impl Fn(&str) -> bool,
    status: Option<&TailnetStatus>,
    now: DateTime<Utc>,
) -> Vec<PhoneRow> {
    let mut phones: Vec<&RefreshDevice> =
        devices.values().filter(|d| d.through_tailscale()).collect();
    phones.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.udid.cmp(&b.udid)));
    phones
        .into_iter()
        .map(|d| {
            let unpaired = || PhoneState::unpaired(d, by_code(&d.udid));
            let state = match states.get(&d.udid) {
                // The last check may have come before it said its system, or before that was updated.
                Some(PhoneState::NeedsCable | PhoneState::TooOld) => Some(unpaired()),
                Some(state) => Some(state.clone()),
                None if !has_pairing(&d.udid) => Some(unpaired()),
                None => d.remote.last_reached.map(PhoneState::Ready),
            };
            let key_line = status
                .and_then(|s| peer_for(d, s))
                .and_then(|p| expiring(p.key_expiry, now))
                .map(|at| t!("remote_key_phone_short", day = date(at)).to_string());
            PhoneRow {
                udid: d.udid.clone(),
                name: d.shown_name().to_string(),
                line: match &state {
                    Some(state) => state.line(now),
                    None => t!("remote_phone_not_checked").to_string(),
                },
                // Every Apple TV on the account has been tried: a name wouldn't help.
                name_box: state == Some(PhoneState::NoTailscale) && !d.apple_tv,
                key_line,
                tone: tone(state.as_ref()),
            }
        })
        .collect()
}

/// What runs out soon, as (what it is, the words for Settings and the notice): this computer's
/// Tailscale sign-in ("this computer"), then each phone's (its UDID).
pub fn key_warnings(
    status: &TailnetStatus,
    devices: &HashMap<String, RefreshDevice>,
    now: DateTime<Utc>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(at) = expiring(status.key_expiry, now) {
        out.push((
            "this computer".to_string(),
            t!("remote_key_computer", day = day(at)).to_string(),
        ));
    }
    let mut phones: Vec<&RefreshDevice> =
        devices.values().filter(|d| d.through_tailscale()).collect();
    phones.sort_by(|a, b| a.name.cmp(&b.name));
    for d in phones {
        if let Some(at) = peer_for(d, status).and_then(|p| expiring(p.key_expiry, now)) {
            out.push((
                d.udid.clone(),
                t!("remote_key_phone", phone = d.shown_name(), day = day(at)).to_string(),
            ));
        }
    }
    out
}

/// The QR code's picture: RGBA pixels, `scale` pixels a module, 4 modules of margin, square.
/// The phone page's address, from Tailscale's status: the computer's tailnet IPv4 address.
pub fn page_address(status: &TailnetStatus) -> Option<String> {
    let ipv4 = status.self_ips.iter().find(|ip| ip.is_ipv4())?;
    Some(format!("http://{ipv4}/"))
}

/// The QR picture of `data`, a pixel a module, and its modules a side.
pub(super) fn qr_picture(data: String) -> Option<(String, image::Handle, u32)> {
    let (modules, px) = qr_pixels(&data, 1, QR_INK, [0; 4])?;
    let picture = image::Handle::from_rgba(modules, modules, px);
    Some((data, picture, modules))
}

/// The side of a QR code in points, each module whole `pixels` of the screen: uneven ones can't be read.
fn qr_side(modules: u32, pixels: f32) -> f32 {
    let points = ((QR_BOX as u32 - 2) * 2 / modules).max(4) as f32 / 2.0;
    modules as f32 * (points * pixels).round().max(2.0) / pixels
}

/// A QR picture on its paper, and the paper's side.
pub(super) fn qr_box<'a, M: 'a>(
    look: Look,
    (_, handle, modules): &(String, image::Handle, u32),
) -> (Element<'a, M>, f32) {
    let shown = qr_side(*modules, appearance::pixels());
    let side = QR_BOX.max(shown + 2.0);
    let code = image(handle.clone())
        .width(shown)
        .height(shown)
        .filter_method(image::FilterMethod::Nearest);
    let paper = if look.dark {
        QR_PAPER_DARK
    } else {
        QR_PAPER_LIGHT
    };
    let paper = container(code)
        .center(side)
        .style(move |_| container::Style {
            background: Some(paper.into()),
            border: iced::Border {
                color: look.line,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });
    (paper.into(), side)
}

pub fn qr_pixels(data: &str, scale: u32, dark: [u8; 4], light: [u8; 4]) -> Option<(u32, Vec<u8>)> {
    const MARGIN: u32 = 2;
    // A long one's modules: fewer and larger, for a camera.
    let spare = match data.len() {
        ..100 => qrcode::EcLevel::M,
        _ => qrcode::EcLevel::L,
    };
    let code = qrcode::QrCode::with_error_correction_level(data.as_bytes(), spare).ok()?;
    let modules = code.width() as u32;
    let colors = code.to_colors();
    let side = (modules + 2 * MARGIN) * scale;
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let (mx, my) = (
                (x / scale).wrapping_sub(MARGIN),
                (y / scale).wrapping_sub(MARGIN),
            );
            let is_dark = mx < modules
                && my < modules
                && colors[(my * modules + mx) as usize] == qrcode::Color::Dark;
            pixels.extend_from_slice(if is_dark { &dark } else { &light });
        }
    }
    Some((side, pixels))
}

/// Show me how, under a setting's line: opens its short steps.
fn more_help(look: Look, guide: Guide) -> Element<'static, Message> {
    parts::small(
        look,
        t!("guide_show_me_how").into(),
        None,
        Some(Message::Guide(Some(guide))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as Days, TimeZone};
    use sidelight_store::RemoteLink;
    use std::net::IpAddr;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap()
    }

    fn peer(name: &str, os: &str, ip: &str, expiry: Option<DateTime<Utc>>) -> Peer {
        Peer {
            name: name.into(),
            os: os.into(),
            ips: vec![ip.parse().unwrap()],
            online: true,
            key_expiry: expiry,
            direct: false,
        }
    }

    #[test]
    fn every_language_says_when_the_certificate_runs_out() {
        let ends = Local
            .with_ymd_and_hms(2027, 6, 28, 12, 0, 0)
            .unwrap()
            .to_utc();
        for lang in rust_i18n::available_locales!() {
            let date = date_with_year(ends, &lang);
            let asked = crate::certificate_reset::message_in(ends.into(), &lang);
            assert!(
                date.contains("2027") && !date.contains('%'),
                "{lang}: {date}"
            );
            assert!(
                asked.contains(&date) && !asked.contains("%{"),
                "{lang}: {asked}"
            );
        }
        assert_eq!(date_with_year(ends, "en"), "28 June 2027");
        assert_eq!(date_with_year(ends, "ru"), "28 июня 2027");
    }

    #[test]
    fn what_the_log_says_tailscale_shows() {
        let url = "https://login.tailscale.com/a/abc123";
        let waiting = Ok(status(BackendState::NeedsLogin, Some(url), vec![]));
        assert_eq!(shown(&waiting), "NeedsLogin, with a sign-in link");
        assert_eq!(
            shown(&Ok(status(BackendState::Running, None, vec![]))),
            "Running"
        );
        assert_eq!(shown(&Err("no answer".into())), "not working (no answer)");
        assert!(!shown(&waiting).contains("login.tailscale.com"));
    }

    fn status(state: BackendState, auth_url: Option<&str>, peers: Vec<Peer>) -> TailnetStatus {
        TailnetStatus {
            state,
            auth_url: auth_url.map(str::to_string),
            self_name: "sidelight-macbook".into(),
            self_ips: Vec::new(),
            self_dns: String::new(),
            key_expiry: None,
            peers,
        }
    }

    fn device(udid: &str, name: &str, is_mac: bool, remote: RemoteLink) -> RefreshDevice {
        RefreshDevice {
            udid: udid.into(),
            name: name.into(),
            account: "a".into(),
            apps: vec![],
            is_mac,
            remote,
            apple_tv: false,
            tablet: false,
        }
    }

    #[test]
    fn asks_often_only_while_a_sign_in_waits() {
        let signed_in = Ok(status(BackendState::Running, None, vec![]));
        let waiting = Ok(status(
            BackendState::NeedsLogin,
            Some("https://login.example/a/1"),
            vec![],
        ));
        let again = Ok(status(
            BackendState::Running,
            Some("https://login.example/a/2"),
            vec![],
        ));
        let broken: Result<TailnetStatus, String> = Err("no helper".into());
        assert_eq!(poll_every(Some(&signed_in)), Duration::from_secs(30));
        assert_eq!(poll_every(Some(&waiting)), Duration::from_secs(2));
        assert_eq!(poll_every(Some(&again)), Duration::from_secs(2));
        assert_eq!(poll_every(Some(&broken)), Duration::from_secs(2));
        assert_eq!(poll_every(None), Duration::from_secs(2));
    }

    #[test]
    fn the_tailscale_line() {
        let url = "https://login.example/a/1";
        let line = |s: Result<TailnetStatus, String>| tailscale_line(Some(&s));
        assert_eq!(tailscale_line(None), TailscaleLine::Starting);
        assert_eq!(
            line(Ok(status(BackendState::NeedsLogin, Some(url), vec![]))),
            TailscaleLine::Qr(url.into())
        );
        // Signing in again while still signed in: the QR too.
        assert_eq!(
            line(Ok(status(BackendState::Running, Some(url), vec![]))),
            TailscaleLine::Qr(url.into())
        );
        assert_eq!(
            line(Ok(status(BackendState::Running, None, vec![]))),
            TailscaleLine::SignedIn("sidelight-macbook".into())
        );
        assert_eq!(
            line(Ok(status(BackendState::NeedsLogin, None, vec![]))),
            TailscaleLine::NotSignedIn
        );
        assert_eq!(
            line(Ok(status(BackendState::Starting, None, vec![]))),
            TailscaleLine::Starting
        );
        assert_eq!(
            line(Ok(status(BackendState::Stopped, None, vec![]))),
            TailscaleLine::Starting
        );
        assert_eq!(
            line(Err("no answer".into())),
            TailscaleLine::Broken("no answer".into())
        );
    }

    #[test]
    fn keys_running_out_within_14_days() {
        assert_eq!(expiring(None, now()), None);
        let soon = now() + Days::days(14);
        assert_eq!(expiring(Some(soon), now()), Some(soon));
        assert_eq!(expiring(Some(now() + Days::days(15)), now()), None);
        let gone = now() - Days::days(1);
        assert_eq!(expiring(Some(gone), now()), Some(gone));
    }

    #[test]
    fn typed_names() {
        assert_eq!(typed_value("  ipad148-1 "), Some("ipad148-1".into()));
        assert_eq!(typed_value("   "), None);
        assert_eq!(typed_value(""), None);
    }

    #[test]
    fn only_ios_devices_are_offered() {
        let s = status(
            BackendState::Running,
            None,
            vec![
                peer("iphone183", "iOS", "100.64.0.2", None),
                peer("desktop-pc", "windows", "100.64.0.3", None),
                peer("ipad148", "iOS", "100.64.0.4", None),
            ],
        );
        assert_eq!(
            ios_peers(&s),
            vec!["ipad148".to_string(), "iphone183".to_string()]
        );
    }

    #[test]
    fn names_offered_leave_out_other_phones() {
        let s = status(
            BackendState::Running,
            None,
            vec![
                peer("ipad148", "iOS", "100.64.0.4", None),
                peer("iphone171", "iOS", "100.64.0.5", None),
                peer("iphone183", "iOS", "100.64.0.2", None),
                peer("desktop-pc", "windows", "100.64.0.3", None),
            ],
        );
        let mut devices = HashMap::new();
        let at = |ip: &str| RemoteLink {
            address: Some(ip.parse().unwrap()),
            ..Default::default()
        };
        devices.insert(
            "ipad".to_string(),
            device("ipad", "My iPad", false, at("100.64.0.4")),
        );
        let typed = RemoteLink {
            typed_name: Some("iphone171".into()),
            ..Default::default()
        };
        devices.insert(
            "iphone".to_string(),
            device("iphone", "My iPhone", false, typed),
        );
        // The iPad's own device isn't offered for the iPhone; the iPhone's typed one still is.
        assert_eq!(
            offered_names(&s, &devices, "iphone"),
            ["iphone171", "iphone183"]
        );
        assert_eq!(
            offered_names(&s, &devices, "ipad"),
            ["ipad148", "iphone183"]
        );
    }

    #[test]
    fn the_phone_is_found_by_address_or_name() {
        let s = status(
            BackendState::Running,
            None,
            vec![
                peer("ipad148", "iOS", "100.64.0.4", None),
                peer("iphone183", "iOS", "100.64.0.2", None),
            ],
        );
        let by_address = device(
            "1",
            "iPad",
            false,
            RemoteLink {
                address: Some("100.64.0.4".parse::<IpAddr>().unwrap()),
                ..Default::default()
            },
        );
        assert_eq!(
            peer_for(&by_address, &s).map(|p| p.name.as_str()),
            Some("ipad148")
        );
        let by_name = device(
            "2",
            "iPhone",
            false,
            RemoteLink {
                name: Some("iphone183".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            peer_for(&by_name, &s).map(|p| p.name.as_str()),
            Some("iphone183")
        );
        let typed = device(
            "3",
            "iPhone",
            false,
            RemoteLink {
                typed_name: Some("IPHONE183".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            peer_for(&typed, &s).map(|p| p.name.as_str()),
            Some("iphone183")
        );
        let unknown = device("4", "Other", false, RemoteLink::default());
        assert!(peer_for(&unknown, &s).is_none());
    }

    #[test]
    fn phone_lines_in_settings() {
        let mut devices = HashMap::new();
        devices.insert(
            "mac".into(),
            device("mac", "My Mac", true, RemoteLink::default()),
        );
        devices.insert(
            "ipad".into(),
            device("ipad", "My iPad Air", false, RemoteLink::default()),
        );
        devices.insert(
            "iphone".into(),
            device(
                "iphone",
                "My iPhone",
                false,
                RemoteLink {
                    address: Some("100.64.0.2".parse().unwrap()),
                    last_reached: Some(now() - Days::hours(2)),
                    ..Default::default()
                },
            ),
        );
        devices.insert(
            "new".into(),
            device("new", "A new iPad", false, RemoteLink::default()),
        );
        let mut states = HashMap::new();
        states.insert("ipad".to_string(), PhoneState::NoTailscale);
        let s = status(
            BackendState::Running,
            None,
            vec![peer(
                "iphone183",
                "iOS",
                "100.64.0.2",
                Some(now() + Days::days(3)),
            )],
        );
        let paired = |udid: &str| udid != "new";
        let rows = phone_rows(&devices, &states, paired, |_| false, Some(&s), now());

        // The Mac isn't listed; phones are in name order.
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["A new iPad", "My iPad Air", "My iPhone"]);
        // Never paired: plug it in once.
        assert_eq!(rows[0].line, "Plug it in once to set it up");
        assert_eq!(rows[0].tone, Tone::Action);
        assert!(!rows[0].name_box);
        // The last check's state, with the name box for a phone not found.
        assert_eq!(rows[1].line, "Not found on your Tailscale");
        assert_eq!(rows[1].tone, Tone::Action);
        assert!(rows[1].name_box);
        // Reached before: when, and its key running out in 3 days (the phone is named above it).
        assert_eq!(rows[2].line, "Ready · reached 2 hours ago");
        assert_eq!(rows[2].tone, Tone::Good);
        assert!(!rows[2].name_box);
        assert_eq!(
            rows[2].key_line.as_deref(),
            Some("Open Tailscale on it by 8 December")
        );
    }

    /// An iPhone 8 Plus on iOS 16 was asked for its cable for ever, whatever was plugged in.
    #[test]
    fn a_phone_too_old_for_it_is_told_so() {
        let row = |system: &str, last: Option<PhoneState>| {
            let remote = RemoteLink {
                system: Some(system.into()),
                ..Default::default()
            };
            let devices = HashMap::from([("u".into(), device("u", "My iPhone", false, remote))]);
            let states = last.map(|state| ("u".into(), state)).into_iter().collect();
            phone_rows(&devices, &states, |_| false, |_| false, None, now()).remove(0)
        };
        // The last check may have come before it said its system.
        for last in [None, Some(PhoneState::NeedsCable), Some(PhoneState::TooOld)] {
            assert_eq!(
                row("17.4", last.clone()).line,
                "Plug it in once to set it up"
            );
            let old = row("16.7.10", last);
            assert_eq!(old.line, "Its iOS is too old: needs 17.4 or later");
            assert_eq!((old.tone, old.name_box), (Tone::Quiet, false));
        }
    }

    #[test]
    fn a_paired_phone_not_yet_reached() {
        let mut devices = HashMap::new();
        devices.insert(
            "ipad".into(),
            device("ipad", "My iPad Air", false, RemoteLink::default()),
        );
        let rows = phone_rows(&devices, &HashMap::new(), |_| true, |_| false, None, now());
        assert_eq!(rows[0].line, "Not reached yet");
        assert_eq!(rows[0].tone, Tone::Quiet);
        assert_eq!(rows[0].key_line, None);
    }

    #[test]
    fn an_apple_tv_is_listed_in_its_own_words() {
        let mut tv = device("tv", "Living Room", false, RemoteLink::default());
        tv.apple_tv = true;
        let devices = HashMap::from([
            ("tv".to_string(), tv),
            (
                "ipad".to_string(),
                device("ipad", "My iPad Air", false, RemoteLink::default()),
            ),
        ]);
        let rows =
            |coded: bool| phone_rows(&devices, &HashMap::new(), |_| false, |_| coded, None, now());
        // A phone paired by a code goes back to the menu too.
        assert_eq!(rows(true)[1].line, "Pair it again from the device menu");
        let rows = rows(false);
        assert_eq!(rows[0].name, "Living Room");
        assert_eq!(rows[0].line, "Pair it again from the device menu");
        assert_eq!(rows[0].tone, Tone::Action);
        assert_eq!(rows[1].line, "Plug it in once to set it up");
        let states = ["tv", "ipad"].map(|u| (u.to_string(), PhoneState::NoTailscale));
        let rows = phone_rows(
            &devices,
            &HashMap::from(states),
            |_| true,
            |_| false,
            None,
            now(),
        );
        assert_eq!(rows[0].line, "Not found on your Tailscale");
        assert_eq!([rows[0].name_box, rows[1].name_box], [false, true]);
    }

    #[test]
    fn tones() {
        assert_eq!(tone(Some(&PhoneState::Ready(now()))), Tone::Good);
        assert_eq!(tone(Some(&PhoneState::NeedsCable)), Tone::Action);
        assert_eq!(tone(Some(&PhoneState::NeedsCode)), Tone::Action);
        assert_eq!(tone(Some(&PhoneState::NeedsTrust)), Tone::Action);
        assert_eq!(tone(Some(&PhoneState::NoTailscale)), Tone::Action);
        assert_eq!(tone(Some(&PhoneState::NotReachable)), Tone::Quiet);
        assert_eq!(tone(None), Tone::Quiet);
    }

    #[test]
    fn dates_in_each_language() {
        let at = Local
            .with_ymd_and_hms(2026, 12, 15, 12, 0, 0)
            .unwrap()
            .to_utc();
        assert_eq!(in_words(at, true, "en"), "Tuesday 15 December");
        assert_eq!(in_words(at, false, "en-GB"), "15 December");
        assert_eq!(in_words(at, true, "de"), "Dienstag, 15. Dezember");
        assert_eq!(in_words(at, false, "de"), "15. Dezember");
        assert_eq!(in_words(at, false, "fr"), "15 décembre");
        assert_eq!(in_words(at, false, "es"), "15 de diciembre");
        assert_eq!(in_words(at, false, "ja"), "12月15日");
        assert_eq!(in_words(at, false, "zh_tw"), "12月15日");
        assert_eq!(in_words(at, false, "ru"), "15 декабря");
        assert_eq!(in_words(at, false, "ua"), "15 грудня");
        assert_eq!(in_words(at, false, "fi"), "15.12.");
        // A language with no locale file of its own: English.
        assert_eq!(in_words(at, false, "xx"), "15 December");
    }

    #[test]
    fn the_computers_key_line() {
        assert_eq!(
            computer_key_line(now() + Days::days(10)),
            "Sign-in ends 15 December"
        );
    }

    #[test]
    fn keys_running_out() {
        let mut devices = HashMap::new();
        devices.insert(
            "iphone".into(),
            device(
                "iphone",
                "My iPhone",
                false,
                RemoteLink {
                    name: Some("iphone183".into()),
                    ..Default::default()
                },
            ),
        );
        devices.insert(
            "ipad".into(),
            device(
                "ipad",
                "My iPad",
                false,
                RemoteLink {
                    name: Some("ipad148".into()),
                    ..Default::default()
                },
            ),
        );
        let mut s = status(
            BackendState::Running,
            None,
            vec![
                peer(
                    "iphone183",
                    "iOS",
                    "100.64.0.2",
                    Some(now() + Days::days(3)),
                ),
                peer("ipad148", "iOS", "100.64.0.4", Some(now() + Days::days(90))),
            ],
        );
        s.key_expiry = Some(now() + Days::days(10));
        assert_eq!(
            key_warnings(&s, &devices, now()),
            vec![
                (
                    "this computer".to_string(),
                    "Sign in to Tailscale again: this computer's sign-in runs out on Tuesday 15 December".to_string()
                ),
                (
                    "iphone".to_string(),
                    "Open the Tailscale app on My iPhone to keep it signed in (it runs out on Tuesday 8 December)"
                        .to_string()
                ),
            ]
        );
        s.key_expiry = None;
        assert_eq!(key_warnings(&s, &devices, now()).len(), 1);
    }

    #[test]
    fn a_qr_code_has_whole_even_modules_on_any_screen() {
        for modules in [29, 33, 37, 41, 61] {
            for screen in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
                for zoom in [
                    0.85,
                    0.9,
                    1.0,
                    1.07,
                    appearance::SCALE,
                    1.6,
                    appearance::MOST,
                ] {
                    let pixels = screen * zoom;
                    let side = qr_side(modules, pixels);
                    let module = side * pixels / modules as f32;
                    let case = format!("{modules} modules at {screen} x {zoom}: {module} pixels");
                    assert!((module - module.round()).abs() < 0.001, "{case}");
                    assert!(module > 1.99, "{case}");
                }
            }
        }
    }

    #[test]
    fn qr_picture() {
        let dark = [0, 0, 0, 255];
        let light = [255, 255, 255, 255];
        let (side, pixels) = qr_pixels(
            "https://login.tailscale.com/a/0123456789abcdef",
            4,
            dark,
            light,
        )
        .unwrap();
        // Version 4 (33 modules) for a 46-character link at level M, with 2 modules of margin each side.
        assert_eq!(side, (33 + 4) * 4);
        assert_eq!(pixels.len(), (side * side * 4) as usize);
        let at = |x: u32, y: u32| {
            let i = ((y * side + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        assert_eq!(at(0, 0), light); // margin
        assert_eq!(at(2 * 4, 2 * 4), dark); // the finder pattern's corner
        assert_eq!(at(2 * 4 + 4, 2 * 4 + 4), light); // its light ring
        assert_eq!(at(side - 1, side - 1), light);
    }
}
