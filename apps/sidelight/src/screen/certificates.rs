//! Settings' Certificates group and the Add Certificate box: your own .p12 and its profiles, kept in the data folder.
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use iced::Alignment::Center;
use iced::widget::{Column, Space, column, container, row};
use iced::{Element, Fill, Task, padding};
use rust_i18n::t;
use sidelight_core::MobileProvision;
use sidelight_core::revocation::{self, Revocation};
use sidelight_utils::own_certificate::{self, ImportRefusal, OwnCertificate};
use zeroize::Zeroizing;

use super::parts::{
    self, choices, group, help, in_group, item_then_remove, labelled, line, lined, setting_with,
    small, text_field, words,
};
use super::{Message as App, Sidelight};
use crate::appearance::{self, Align, Look, MENU_GAP_NEAR, Symbol, popover, ringed, style, symbol};
use crate::background::{Threads, task};
use crate::defaults::get_data_path;
use crate::install::long_date;
use crate::picker::{self, Choose};

const MENU_W: f32 = 190.0;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Apple's revocation answer, waited for at most this long.
const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub enum Message {
    OpenAdd,
    ChooseP12,
    ChooseProfiles,
    P12Chosen(Option<PathBuf>),
    ProfilesChosen(Vec<PathBuf>),
    Dropped(Vec<PathBuf>),
    Password(Secret),
    Add,
    Added(Result<(), (Field, String)>),
    Cancel,
    /// A certificate's "…" menu, by its place in the list; none closes it.
    Menu(Option<usize>),
    /// Profiles for the certificate with this fingerprint.
    AddProfiles(String),
    Remove(String),
    /// Removed (or kept, if the person said no): the list is read again.
    Removed,
    Checked(String, Revocation),
}

/// The typed password, never shown in a log.
#[derive(Clone)]
pub struct Secret(pub(super) String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// Where a refusal shows in the box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Certificate,
    Password,
    Profiles,
}

/// The Add Certificate box's fields, or the Add Profiles box's when `adding_to` names a certificate.
#[derive(Default)]
pub struct AddBox {
    p12: Option<PathBuf>,
    password: Zeroizing<String>,
    profiles: Vec<PathBuf>,
    refusal: Option<(Field, String)>,
    /// The fingerprint of the certificate the profiles are for.
    adding_to: Option<String>,
    /// While Add runs.
    adding: bool,
}

impl AddBox {
    /// Files chosen or dropped, each to its field by its ending; any other is refused by name.
    pub(super) fn take(&mut self, files: Vec<PathBuf>) {
        if !files.is_empty() {
            self.refusal = None;
        }
        let field = match self.adding_to {
            Some(_) => Field::Profiles,
            None => Field::Certificate,
        };
        for file in files {
            let ending = file
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase());
            match ending.as_deref() {
                Some("p12" | "pfx") if self.adding_to.is_none() => self.p12 = Some(file),
                Some("mobileprovision") if self.profiles.contains(&file) => {}
                Some("mobileprovision") => self.profiles.push(file),
                _ => self.refusal = Some((field, super::package::cant_use(&file))),
            }
        }
    }

    /// Add is greyed until there is something to add.
    fn ready(&self) -> bool {
        !self.adding
            && match self.adding_to {
                Some(_) => !self.profiles.is_empty(),
                None => self.p12.is_some(),
            }
    }

    pub fn view<'a>(
        &'a self,
        look: Look,
        certificates: &'a [OwnCertificate],
    ) -> Element<'a, Message> {
        let adding_to = self
            .adding_to
            .as_ref()
            .and_then(|fp| certificates.iter().find(|c| c.summary.fingerprint == *fp));
        let name = match adding_to {
            Some(cert) => cert.summary.name.clone(),
            None => t!("certificate_add").to_string(),
        };
        let title = parts::box_title(Symbol::File, look.accent, name);
        let refusal = |field: Field| {
            self.refusal
                .as_ref()
                .filter(|(at, _)| *at == field)
                .map(|(_, said)| lined(help(said.clone(), look.red)))
        };
        let file = |shown: String, choose: Message, field: Field| {
            let chosen = container(lined(words(shown, appearance::TEXT, look.text)))
                .width(Fill)
                .center_y(appearance::FIELD_H)
                .padding(padding::left(11))
                .style(move |_| style::group(look));
            let pick = small(look, t!("certificate_choose").into(), None, Some(choose));
            column![row![chosen, pick].spacing(8).align_y(Center)]
                .push(refusal(field))
                .spacing(4)
        };
        let profiles = match self.profiles.len() {
            0 => String::new(),
            1 => t!("certificate_one_profile").to_string(),
            count => t!("certificate_profiles_count", count = count).to_string(),
        };
        let labelled = |name, control| labelled(look, name, control);
        let profiles = labelled(
            t!("certificate_field_profiles"),
            file(profiles, Message::ChooseProfiles, Field::Profiles),
        );
        let mut fields = Column::new().spacing(12);
        let mut said = None;
        if adding_to.is_none() {
            let p12 = self.p12.as_ref().and_then(|p| p.file_name());
            let p12 = p12
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let password = text_field(look, "", &self.password)
                .secure(true)
                .on_input(|typed| Message::Password(Secret(typed)))
                .width(Fill);
            let password = column![appearance::field_ring(look, password)]
                .push(refusal(Field::Password))
                .spacing(4);
            fields = fields
                .push(labelled(
                    t!("certificate_field_file"),
                    file(p12, Message::ChooseP12, Field::Certificate),
                ))
                .push(labelled(t!("certificate_field_password"), password));
            let line = parts::box_words(look, t!("certificate_box_text").into());
            said = Some(container(line).padding(parts::indent(8.0, 0.0)));
        }
        let add = self.ready().then_some(Message::Add);
        let dialog = container(
            column![title]
                .push(said)
                .push(container(fields.push(profiles)).padding(padding::top(14)))
                .push(Space::new().height(18))
                .push(choices(
                    look,
                    (t!("cancel").into(), Some(Message::Cancel)),
                    (t!("certificate_add_button").into(), add),
                ))
                .width(Fill),
        )
        .width(400)
        .padding(iced::Padding::new(18.0).bottom(16.0))
        .style(move |_| style::menu_box(look, 14.0));
        iced::widget::opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| style::scrim(look)),
        )
    }
}

/// Where a refusal shows: under the field it's about.
fn field_of(refusal: &ImportRefusal) -> Field {
    match refusal {
        ImportRefusal::WrongPassword => Field::Password,
        ImportRefusal::NoSigningKey
        | ImportRefusal::KeyMismatch
        | ImportRefusal::RanOut(_)
        | ImportRefusal::Unwritable(_) => Field::Certificate,
        ImportRefusal::NotAProfile(_)
        | ImportRefusal::ProfileRanOut(..)
        | ImportRefusal::OtherCertificate(_)
        | ImportRefusal::AppStore(_) => Field::Profiles,
    }
}

fn words_for(refusal: &ImportRefusal) -> String {
    refusal.words(|key| t!(key).into_owned(), long_date)
}

/// Within a week of running out: how soon, in words.
fn runs_out(days: u64) -> Option<String> {
    let said = match days {
        0 => t!("certificate_runs_out_today"),
        1 => t!("certificate_runs_out_tomorrow"),
        2..=7 => t!("certificate_runs_out_in", days = days),
        _ => return None,
    };
    Some(said.to_string())
}

/// Whole days left until `until`; none once it has passed.
fn days_left(until: SystemTime, now: SystemTime) -> Option<u64> {
    until
        .duration_since(now)
        .ok()
        .map(|left| left.as_secs() / DAY.as_secs())
}

/// Runs out within a week, or ran out (amber).
pub(super) fn soon(until: SystemTime, now: SystemTime) -> Option<String> {
    match days_left(until, now) {
        None => Some(t!("certificate_ran_out", date = long_date(until)).to_string()),
        Some(days) => runs_out(days),
    }
}

/// `usual`, unless `soon` has words.
fn dated(usual: String, until: SystemTime, now: SystemTime) -> (String, bool) {
    soon(until, now).map_or((usual, false), |soon| (soon, true))
}

/// The line under a certificate's name, and whether it warns.
fn certificate_line(cert: &OwnCertificate, now: SystemTime) -> (String, bool) {
    if cert.checked.is_some_and(|c| c.revoked) {
        return (t!("certificate_revoked").to_string(), true);
    }
    let until = long_date(cert.summary.not_after);
    let usual = match cert.summary.kind {
        sidelight_core::CertKind::Distribution => t!("certificate_kind_distribution", date = until),
        sidelight_core::CertKind::Development => t!("certificate_kind_development", date = until),
    };
    dated(usual.to_string(), cert.summary.not_after, now)
}

/// The line under a profile's name: its app, its devices, how many, and until when.
fn profile_line(profile: &MobileProvision, now: SystemTime) -> (String, bool) {
    let app = match profile.bundle_id().as_deref() {
        None | Some("*") => t!("certificate_profile_any_app").to_string(),
        Some(id) => id.to_string(),
    };
    let kind = match profile.for_apple_tv() {
        true => t!("certificate_profile_tv"),
        false => t!("certificate_profile_ios"),
    };
    let count = match (profile.all_devices(), profile.device_count()) {
        (true, _) => t!("certificate_profile_any_device"),
        (false, 1) => t!("certificate_profile_one_device"),
        (false, count) => t!("certificate_profile_devices", count = count),
    };
    let start = format!("{app} · {kind} · {count}");
    let until = t!(
        "certificate_profile_until",
        date = long_date(profile.expires())
    );
    let (end, warns) = dated(until.to_string(), profile.expires(), now);
    (format!("{start} · {end}"), warns)
}

/// Settings' group, under the Apple IDs: each certificate with its profiles, then Add Certificate; with none, a row
/// saying what it's for.
pub fn view(
    look: Look,
    certificates: &[OwnCertificate],
    open: Option<usize>,
) -> Element<'_, Message> {
    let add = small(
        look,
        t!("certificate_add").into(),
        Some(Symbol::Plus),
        Some(Message::OpenAdd),
    );
    if certificates.is_empty() {
        let help = Some((t!("certificate_none_help").into(), look.dim));
        let row = setting_with(look, t!("certificate_none"), help, add);
        return group(look, t!("certificate_group"), row);
    }
    let now = SystemTime::now();
    let mut body = Column::new();
    for (place, cert) in certificates.iter().enumerate() {
        if place > 0 {
            body = body.push(line(look));
        }
        let is_open = open == Some(place);
        let toggle = Message::Menu((!is_open).then_some(place));
        let more = small(look, String::new(), Some(Symbol::More), Some(toggle));
        let more = popover(
            ringed(is_open, look, appearance::RADIUS_SMALL, more),
            is_open.then(|| certificate_menu(look, &cert.summary.fingerprint)),
            Align::Right,
            MENU_GAP_NEAR,
            Message::Menu(None),
        );
        let (said, warns) = certificate_line(cert, now);
        let ink = if warns { look.amber_text } else { look.dim };
        body = body.push(setting_with(
            look,
            cert.summary.name.clone(),
            Some((said, ink)),
            more,
        ));
        for profile in &cert.profiles {
            body = body.push(line(look)).push(profile_row(look, profile, now));
        }
    }
    body = body
        .push(line(look))
        .push(container(add).padding(in_group(9.0, 12.0)));
    group(look, t!("certificate_group"), body)
}

/// A profile under its certificate, indented: what it's for by its symbol, its name, and its line.
fn profile_row(
    look: Look,
    profile: &MobileProvision,
    now: SystemTime,
) -> Element<'static, Message> {
    let mark = if profile.for_apple_tv() {
        Symbol::Tv
    } else {
        Symbol::Phone
    };
    let (said, warns) = profile_line(profile, now);
    let ink = if warns { look.amber_text } else { look.dim };
    let names = column![
        words(profile.name().to_string(), appearance::TEXT, look.text),
        words(said, appearance::TEXT_HELP, ink),
    ]
    .spacing(1);
    container(
        row![symbol(mark, 15.0, look.dim), names]
            .spacing(10)
            .align_y(Center),
    )
    .padding(padding::left(28).right(12).top(7).bottom(7))
    .into()
}

/// A certificate's menu: Add Profiles…, then Remove Certificate in red.
fn certificate_menu(look: Look, fingerprint: &str) -> Element<'static, Message> {
    let add = t!("certificate_add_profiles").into();
    let remove = t!("certificate_remove").into();
    item_then_remove(
        look,
        MENU_W,
        (
            Symbol::Plus,
            add,
            Message::AddProfiles(fingerprint.to_string()),
        ),
        (remove, Message::Remove(fingerprint.to_string())),
    )
}

/// The .p12, or the profiles, chosen in the computer's own file window.
async fn pick(p12: bool) -> Vec<PathBuf> {
    let (what, title, kinds) = match p12 {
        true => (Choose::File, t!("certificate_add"), &["p12", "pfx"][..]),
        false => (
            Choose::Files,
            t!("certificate_field_profiles"),
            &["mobileprovision"][..],
        ),
    };
    let only = Some((kinds[0], kinds));
    if let Some(picked) = picker::without_desktop(what, &title, only, None).await {
        return picked;
    }
    let picker = rfd::AsyncFileDialog::new().add_filter(kinds[0], kinds);
    let picked = match p12 {
        true => picker.pick_file().await.into_iter().collect(),
        false => picker.pick_files().await.unwrap_or_default(),
    };
    picked
        .into_iter()
        .map(|file| file.path().to_path_buf())
        .collect()
}

impl Sidelight {
    pub(super) fn on_certificates(&mut self, message: Message) -> Task<App> {
        if let Some(add) = &mut self.add_certificate {
            match &message {
                Message::P12Chosen(file) => add.take(file.iter().cloned().collect()),
                Message::ProfilesChosen(files) | Message::Dropped(files) => add.take(files.clone()),
                Message::Password(Secret(typed)) => {
                    add.password = Zeroizing::new(typed.clone());
                    add.refusal.take_if(|(field, _)| *field == Field::Password);
                }
                Message::Added(Err(refusal)) => {
                    add.adding = false;
                    add.refusal = Some(refusal.clone());
                }
                _ => {}
            }
        }
        match message {
            Message::OpenAdd => self.add_certificate = Some(AddBox::default()),
            Message::AddProfiles(fingerprint) => {
                let adding_to = Some(fingerprint);
                self.add_certificate = Some(AddBox {
                    adding_to,
                    ..AddBox::default()
                });
            }
            Message::Cancel => self.add_certificate = None,
            Message::ChooseP12 => {
                return Task::perform(pick(true), |files| {
                    App::Certificates(Message::P12Chosen(files.into_iter().next()))
                });
            }
            Message::ChooseProfiles => {
                return Task::perform(pick(false), |files| {
                    App::Certificates(Message::ProfilesChosen(files))
                });
            }
            Message::Add => return self.add(),
            Message::Added(Ok(())) => {
                self.add_certificate = None;
                self.reload_certificates();
                return self.check_due();
            }
            Message::Remove(fingerprint) => return self.remove(&fingerprint),
            Message::Removed => self.reload_certificates(),
            Message::Checked(fingerprint, answer) => {
                self.checking.remove(&fingerprint);
                let cert = self
                    .certificates
                    .iter()
                    .find(|c| c.summary.fingerprint == fingerprint);
                if let Some(cert) = cert.filter(|_| answer != Revocation::Unknown) {
                    if let Err(e) = own_certificate::note_check(cert, answer == Revocation::Revoked)
                    {
                        log::warn!("Revocation answer not kept: {e}");
                    }
                    self.reload_certificates();
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// Your own certificates read again from the data folder.
    fn reload_certificates(&mut self) {
        self.certificates = own_certificate::load_all(&get_data_path());
    }

    /// The box's files checked and kept, away from the window's thread.
    fn add(&mut self) -> Task<App> {
        let Some(add) = self.add_certificate.as_mut().filter(|add| add.ready()) else {
            return Task::none();
        };
        add.adding = true;
        let (p12, password, profiles) =
            (add.p12.clone(), add.password.clone(), add.profiles.clone());
        let to = add.adding_to.as_ref();
        let cert = to
            .and_then(|fp| {
                self.certificates
                    .iter()
                    .find(|c| c.summary.fingerprint == *fp)
            })
            .cloned();
        task(
            Threads::One,
            move || async move {
                let now = SystemTime::now();
                let added = match (cert, p12) {
                    (Some(cert), _) => own_certificate::add_profiles(&cert, &profiles, now),
                    (None, Some(p12)) => {
                        let read =
                            std::fs::read(&p12).map_err(|e| (Field::Certificate, e.to_string()))?;
                        own_certificate::import(&get_data_path(), &read, &password, &profiles, now)
                    }
                    (None, None) => return Ok(()),
                };
                added
                    .map(|_| ())
                    .map_err(|refusal| (field_of(&refusal), words_for(&refusal)))
            },
            |added| App::Certificates(Message::Added(added)),
        )
    }

    /// Asks first, then puts the certificate's folder in the Bin.
    fn remove(&self, fingerprint: &str) -> Task<App> {
        let Some(cert) = self
            .certificates
            .iter()
            .find(|c| c.summary.fingerprint == fingerprint)
        else {
            return Task::none();
        };
        let title = t!("certificate_remove_title", name = cert.summary.name).to_string();
        let until = long_date(cert.summary.not_after);
        let question = t!("certificate_remove_message", date = until).to_string();
        let (name, folder) = (cert.summary.name.clone(), cert.folder.clone());
        task(
            Threads::One,
            move || async move {
                if !crate::certificate_reset::ask(&title, &question) {
                    return;
                }
                #[cfg(target_os = "macos")]
                let reminders = crate::reminders::certificate_reminder_ids(&folder);
                if let Err(e) = crate::remote::to_bin(&folder) {
                    let text = t!("notice_not_removed", name = name, error = e);
                    return crate::remote::notice(&text);
                }
                #[cfg(target_os = "macos")]
                crate::reminders::remove_certificate_reminders(reminders).await;
            },
            |()| App::Certificates(Message::Removed),
        )
    }

    /// Asks Apple about each certificate not asked about for a day, one question at a time per certificate.
    pub(super) fn check_due(&mut self) -> Task<App> {
        let now = SystemTime::now();
        let stale = |cert: &&OwnCertificate| {
            cert.checked
                .is_none_or(|c| now.duration_since(c.at).is_ok_and(|since| since >= DAY))
        };
        let due: Vec<_> = self
            .certificates
            .iter()
            .filter(stale)
            .filter(|c| !self.checking.contains(&c.summary.fingerprint))
            .map(|c| (c.summary.fingerprint.clone(), c.cert_der.clone()))
            .collect();
        Task::batch(due.into_iter().map(|(fingerprint, der)| {
            self.checking.insert(fingerprint.clone());
            task(
                Threads::One,
                move || async move { revocation::check(&der, WAIT).await },
                move |answer| App::Certificates(Message::Checked(fingerprint.clone(), answer)),
            )
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sidelight_utils::own_certificate::ImportRefusal;

    use super::*;

    #[test]
    fn refusal_goes_under_its_field() {
        let at = std::time::SystemTime::UNIX_EPOCH;
        assert_eq!(field_of(&ImportRefusal::WrongPassword), Field::Password);
        for refusal in [
            ImportRefusal::NoSigningKey,
            ImportRefusal::KeyMismatch,
            ImportRefusal::RanOut(at),
        ] {
            assert_eq!(field_of(&refusal), Field::Certificate);
        }
        let file = || "b.mobileprovision".to_string();
        for refusal in [
            ImportRefusal::NotAProfile(file()),
            ImportRefusal::ProfileRanOut(file(), at),
            ImportRefusal::OtherCertificate(file()),
            ImportRefusal::AppStore(file()),
        ] {
            assert_eq!(field_of(&refusal), Field::Profiles);
        }
    }

    #[test]
    fn refusal_words() {
        rust_i18n::set_locale("en");
        let refusal = ImportRefusal::OtherCertificate("b.mobileprovision".into());
        assert_eq!(
            words_for(&refusal),
            "b.mobileprovision is for another certificate"
        );
    }

    #[test]
    fn dropped_files_sorted_by_ending() {
        let mut add = AddBox::default();
        add.take(vec![
            PathBuf::from("/x.p12"),
            PathBuf::from("/a.mobileprovision"),
            PathBuf::from("/z.txt"),
        ]);
        assert_eq!(add.p12, Some(PathBuf::from("/x.p12")));
        assert_eq!(add.profiles, vec![PathBuf::from("/a.mobileprovision")]);
        // The same profile dropped again isn't listed twice.
        add.take(vec![PathBuf::from("/a.mobileprovision")]);
        assert_eq!(add.profiles.len(), 1);
        // Windows names the same kind of file .pfx.
        add.take(vec![PathBuf::from("/y.PFX")]);
        assert_eq!(add.p12, Some(PathBuf::from("/y.PFX")));
    }

    #[test]
    fn a_file_of_another_kind_is_refused_by_name() {
        rust_i18n::set_locale("en");
        let refused =
            |field, name: &str| Some((field, format!("Sidelight can't use {name} here.")));
        let mut add = AddBox::default();
        add.take(vec!["/z.txt".into()]);
        assert_eq!(add.refusal, refused(Field::Certificate, "z.txt"));
        add.take(Vec::new());
        assert!(add.refusal.is_some(), "the picker cancelled");
        add.take(vec!["/x.p12".into()]);
        assert_eq!(add.refusal, None);
        let mut add = AddBox {
            adding_to: Some("f".into()),
            ..Default::default()
        };
        add.take(vec!["/x.p12".into()]);
        assert_eq!(add.refusal, refused(Field::Profiles, "x.p12"));
    }

    #[test]
    fn runs_out_words() {
        rust_i18n::set_locale("en");
        assert_eq!(runs_out(0).as_deref(), Some("Runs out today"));
        assert_eq!(runs_out(1).as_deref(), Some("Runs out tomorrow"));
        assert_eq!(runs_out(5).as_deref(), Some("Runs out in 5 days"));
        assert_eq!(runs_out(8), None);
    }
}
