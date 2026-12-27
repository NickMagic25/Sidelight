//! The signing files the server keeps: certificates with their profiles, tweaks, entitlements and icons. A certificate's
//! password goes from its field into one request.
use std::path::{Path, PathBuf};

use iced::widget::column;

use super::*;
use crate::enrollment::Private;
use crate::picker::{self, Choose};
use crate::server::manage::{Asset, Kind, NewAsset};

/// The most profiles the server takes with a certificate.
const PROFILES: usize = 64;

#[derive(Debug, Clone)]
pub enum Act {
    Read,
    Listed(u64, Result<Vec<Asset>, Error>),
    Add(Kind),
    /// Choose the file, or a certificate's profiles (`true`).
    Pick(bool),
    /// The same, by the number of the form it was chosen for.
    Picked(u64, bool, Vec<PathBuf>),
    Password(Private),
    Send,
    Sent(u64, Result<Asset, Error>),
    Cancel,
    Deleted(u64, Result<(), Error>),
}

struct Adding {
    /// Another form has another number.
    no: u64,
    kind: Kind,
    file: Option<PathBuf>,
    profiles: Vec<PathBuf>,
    password: Private,
    problem: Option<String>,
    sending: Option<Wait>,
}

#[derive(Default)]
pub struct State {
    list: Option<Vec<Asset>>,
    reading: Option<Wait>,
    problem: Option<String>,
    adding: Option<Adding>,
    /// Files on their way whose form is gone, and their names.
    late: Vec<(Wait, String)>,
    /// A file being deleted, and its name.
    change: Option<(Wait, String)>,
}

impl State {
    /// Closes the form of a file on its way.
    fn see_through(&mut self) {
        if let Some(adding) = self.adding.take_if(|adding| adding.sending.is_some()) {
            let name = adding.name();
            self.late.extend(adding.sending.map(|wait| (wait, name)));
        }
    }

    /// Management ended: the password goes, and so does what was asked for. The rest of the form stays, as another one
    /// to a box for choosing files that's still open.
    pub(super) fn pause(&mut self) {
        self.see_through();
        (self.reading, self.problem) = (None, None);
        if let Some(adding) = &mut self.adding {
            (adding.password, adding.problem) = (Private::default(), None);
            adding.no = next_id();
        }
    }

    /// A file on its way is seen through, so what came of it is said, but not in another form.
    pub(super) fn leave(&mut self) {
        self.see_through();
        let change = self.change.take();
        let late = std::mem::take(&mut self.late);
        *self = Self {
            change,
            late,
            ..Self::default()
        };
    }

    fn asset(&self, id: &str) -> Option<&Asset> {
        self.list.iter().flatten().find(|asset| asset.id == id)
    }

    pub(super) fn made_up(&mut self, list: Vec<Asset>, adding: Option<Kind>) {
        self.list = Some(list);
        self.adding = adding.map(Adding::new);
    }

    /// The open form's number, and how many profiles it has.
    #[cfg(test)]
    pub(super) fn form(&self) -> Option<(u64, usize)> {
        let adding = self.adding.as_ref()?;
        Some((adding.no, adding.profiles.len()))
    }

    #[cfg(test)]
    pub(super) fn typed(&self) -> Option<(&str, bool)> {
        let adding = self.adding.as_ref()?;
        Some((&adding.password.0, adding.file.is_some()))
    }

    #[cfg(test)]
    pub(super) fn sends(&self) -> Option<u64> {
        let sending = self.adding.as_ref()?.sending.as_ref();
        sending.map(|wait| wait.id)
    }

    #[cfg(test)]
    pub(super) fn trouble(&self) -> Option<&str> {
        self.adding.as_ref()?.problem.as_deref()
    }
}

impl Adding {
    fn new(kind: Kind) -> Self {
        Self {
            no: next_id(),
            kind,
            file: None,
            profiles: Vec::new(),
            password: Private::default(),
            problem: None,
            sending: None,
        }
    }

    fn name(&self) -> String {
        self.file.as_deref().map(file_name).unwrap_or_default()
    }
}

/// What a kind is called: its heading, "Add …", what it is and what file it takes.
pub(super) fn kind_words(kind: Kind) -> [String; 4] {
    let key = match kind {
        Kind::Certificate => "certificate",
        Kind::Tweak => "tweak",
        Kind::Entitlements => "entitlements",
        Kind::Icon | Kind::Other => "icon",
    };
    ["title", "add", "about", "file"].map(|part| t!(format!("manage_files_{key}_{part}")).into())
}

pub(super) fn file_name(path: &Path) -> String {
    crate::server::plain(&path.file_name().unwrap_or_default().to_string_lossy(), 80)
}

pub(super) fn asset_name(asset: &Asset) -> String {
    match crate::server::plain(&asset.name, 80) {
        name if name.is_empty() => t!("manage_unnamed").into(),
        name => name,
    }
}

/// The computer's own box for choosing files, for those that end as the server takes them.
pub(super) async fn choose(
    title: String,
    kinds: &'static [&'static str],
    many: bool,
) -> Vec<PathBuf> {
    let what = if many { Choose::Files } else { Choose::File };
    let only = Some((title.as_str(), kinds));
    if let Some(picked) = picker::without_desktop(what, &title, only, None).await {
        return picked;
    }
    let picker = rfd::AsyncFileDialog::new()
        .add_filter(&title, kinds)
        .set_title(&title);
    let picked = match many {
        true => picker.pick_files().await.unwrap_or_default(),
        false => picker.pick_file().await.into_iter().collect(),
    };
    picked
        .into_iter()
        .map(|file| file.path().to_path_buf())
        .collect()
}

impl Server {
    pub(super) fn read_files(&mut self) -> Tasks {
        let job = self.job(
            Access::Management,
            |linked| async move { ask::assets(&linked).await },
            Act::Listed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.files;
        (state.reading, state.problem) = (Some(wait), None);
        task
    }

    pub(super) fn on_files(&mut self, act: Act) -> Tasks {
        let state = &mut self.manage.files;
        match act {
            Act::Read => return self.read_files(),
            Act::Listed(id, list) => {
                if answers(&mut state.reading, id) {
                    match self.heard(list) {
                        Ok(list) => self.manage.files.list = Some(list),
                        Err(error) => self.manage.files.problem = Some(self.why(&error, |_| None)),
                    }
                }
            }
            Act::Add(kind) => {
                if state.adding.is_none() {
                    state.adding = Some(Adding::new(kind));
                    self.note = None;
                    return to_top();
                }
            }
            Act::Pick(profiles) => {
                let Some(adding) = state
                    .adding
                    .as_ref()
                    .filter(|adding| adding.sending.is_none())
                else {
                    return Task::none();
                };
                if self.fake {
                    return Task::none();
                }
                let kinds: &[&str] = match adding.kind {
                    _ if profiles => &["mobileprovision"],
                    Kind::Certificate => &["p12"],
                    Kind::Tweak => &["deb", "dylib", "zip"],
                    Kind::Entitlements => &["plist", "entitlements"],
                    Kind::Icon | Kind::Other => &["png"],
                };
                let title = match profiles {
                    true => t!("manage_files_profiles").into(),
                    false => kind_words(adding.kind)[3].clone(),
                };
                let no = adding.no;
                return Task::perform(choose(title, kinds, profiles), move |picked| {
                    Act::Picked(no, profiles, picked).into()
                });
            }
            Act::Picked(no, profiles, picked) => {
                let adding = state
                    .adding
                    .as_mut()
                    .filter(|adding| adding.no == no && adding.sending.is_none());
                if let Some(adding) = adding.filter(|_| !picked.is_empty()) {
                    adding.problem = None;
                    match profiles {
                        true => adding.profiles = picked,
                        false => adding.file = picked.into_iter().next(),
                    }
                }
            }
            Act::Password(typed) => {
                if let Some(adding) = &mut state.adding {
                    (adding.password, adding.problem) = (typed, None);
                }
            }
            Act::Send => return self.send_file(),
            Act::Sent(id, added) => {
                let late = state.late.iter().position(|(wait, _)| wait.id == id);
                if let Some(late) = late {
                    let (_, name) = state.late.remove(late);
                    return self.sent_file(name, true, added);
                }
                if let Some(adding) = &mut state.adding
                    && answers(&mut adding.sending, id)
                {
                    let name = adding.name();
                    return self.sent_file(name, false, added);
                }
            }
            Act::Cancel => {
                let adding = state.adding.take();
                let sending = adding.filter(|adding| adding.sending.is_some());
                // Part of it was on its way, and the server may have it all.
                let told = match sending {
                    Some(adding) => {
                        self.tell(t!("manage_files_unsure", name = adding.name()), true)
                    }
                    None => to_top(),
                };
                return Task::batch([told, self.read_files()]);
            }
            Act::Deleted(id, done) => {
                let Some((_, name)) = state.change.take_if(|(wait, _)| wait.id == id) else {
                    return Task::none();
                };
                let (said, warns): (String, bool) = match self.heard(done) {
                    Ok(()) => (t!("manage_deleted", name = name).into(), false),
                    Err(Error::Unknown) => (t!("manage_maybe_later").into(), true),
                    Err(error) => (
                        self.why(&error, |code| {
                            coded("manage_files_", &["asset_in_use"], code)
                        }),
                        true,
                    ),
                };
                let told = self.tell(said, warns);
                return match self.manage.at == Some(Area::Files) {
                    true => Task::batch([told, self.read_files()]),
                    false => told,
                };
            }
        }
        Task::none()
    }

    fn send_file(&mut self) -> Tasks {
        let unlocked = self.unlocked();
        let Some(adding) = &mut self.manage.files.adding else {
            return Task::none();
        };
        if adding.sending.is_some() || !unlocked {
            return Task::none();
        }
        let certificate = adding.kind == Kind::Certificate;
        let problem = match &adding.file {
            None => Some(t!("manage_files_choose_first")),
            Some(file) if !adding.kind.takes(file) => {
                Some(t!("manage_files_wrong", kinds = kind_words(adding.kind)[3]))
            }
            _ if certificate && adding.profiles.is_empty() => {
                Some(t!("manage_files_choose_profile"))
            }
            _ if adding.profiles.len() > PROFILES => {
                Some(t!("manage_files_profiles_many", count = PROFILES))
            }
            _ => None,
        };
        if let Some(problem) = problem {
            adding.problem = Some(problem.into());
            return Task::none();
        }
        let Some(file) = adding.file.clone() else {
            return Task::none();
        };
        let new = NewAsset {
            kind: adding.kind,
            file,
            password: std::mem::take(&mut adding.password),
            profiles: match certificate {
                true => adding.profiles.clone(),
                false => Vec::new(),
            },
        };
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::add_asset(&linked, &new).await },
            Act::Sent,
        );
        if let (Some((wait, task)), Some(adding)) = (job, &mut self.manage.files.adding) {
            (adding.sending, adding.problem) = (Some(wait), None);
            return task;
        }
        Task::none()
    }

    /// What came of a file. When its answer was lost, nothing tells ours from one of the same name that someone else
    /// added meanwhile, so the list is left to the person.
    fn sent_file(&mut self, name: String, late: bool, added: Result<Asset, Error>) -> Tasks {
        let (said, warns): (String, bool) = match self.heard(added) {
            Ok(asset) => (
                t!("manage_files_added", name = asset_name(&asset)).into(),
                false,
            ),
            Err(Error::Unknown) => (t!("manage_files_unsure", name = name).into(), true),
            Err(error) => {
                let why = self.why(&error, |_| None);
                // Refused, it stays in its form to be put right.
                if !late && let Some(adding) = &mut self.manage.files.adding {
                    adding.problem = Some(why);
                    return self.read_files();
                }
                (t!("manage_files_not_added", error = why).into(), true)
            }
        };
        if !late {
            self.manage.files.adding = None;
        }
        let told = self.tell(said, warns);
        match self.manage.at == Some(Area::Files) {
            true => Task::batch([told, self.read_files()]),
            false => told,
        }
    }

    pub(super) fn ask_delete_file(&self, id: &str) -> Option<(String, String, String)> {
        let asset = self.manage.files.asset(id)?;
        let title = t!("manage_delete_title", name = asset_name(asset));
        Some((
            title.into(),
            t!("manage_files_delete_body").into(),
            t!("manage_delete").into(),
        ))
    }

    pub(super) fn delete_file(&mut self, id: String) -> Tasks {
        let state = &self.manage.files;
        let Some(asset) = state.asset(&id).filter(|_| state.change.is_none()) else {
            return Task::none();
        };
        let name = asset_name(asset);
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::remove_asset(&linked, &id).await },
            Act::Deleted,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.manage.files.change = Some((wait, name));
        task
    }

    pub(super) fn view_files(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.files;
        if let Some(adding) = &state.adding {
            return self.view_add_file(look, adding);
        }
        let mut page = column![fine(t!("manage_files_help"), look.dim)].spacing(14);
        let Some(list) = &state.list else {
            return page
                .push(self.unread_list(
                    look,
                    state.reading.is_some(),
                    state.problem.as_ref(),
                    Act::Read,
                ))
                .into();
        };
        page = page.push(state.problem.clone().map(|problem| fine(problem, look.red)));
        let free = state.change.is_none();
        for kind in Kind::ALL {
            let [title, _, about, _] = kind_words(kind);
            let mut rows: Vec<_> = list
                .iter()
                .filter(|asset| asset.kind == kind)
                .map(|asset| {
                    let team = crate::server::plain(&asset.team_id, 40);
                    let team =
                        (!team.is_empty()).then(|| t!("manage_team", team = team).into_owned());
                    let past = asset.expires_at.is_some_and(|at| at <= Utc::now());
                    let until = asset.expires_at.map(|at| match past {
                        true => t!("manage_expired", date = say::day(at)).into_owned(),
                        false => t!("manage_until", date = say::day(at)).into_owned(),
                    });
                    let known = team
                        .into_iter()
                        .chain(until)
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let ink = if past { look.amber_text } else { look.dim };
                    let delete = self.sure_button(
                        look,
                        t!("manage_delete"),
                        free,
                        Sure::DeleteFile(asset.id.clone()),
                    );
                    entry(
                        look,
                        asset_name(asset),
                        None,
                        vec![(known, ink)],
                        vec![delete],
                    )
                })
                .collect();
            if rows.is_empty() {
                rows.push(dim(look, about));
            }
            let add = small(
                look,
                t!("manage_files_add").into(),
                Some(Symbol::Plus),
                self.may(true, Act::Add(kind)),
            );
            page = page.push(boxed(look, title, Some(add), rows));
        }
        page.into()
    }

    fn view_add_file<'a>(
        &'a self,
        look: Look,
        adding: &'a Adding,
    ) -> Element<'a, super::super::Message> {
        let [_, title, about, takes] = kind_words(adding.kind);
        let busy = adding.sending.is_some();
        let choose = |name: String, chosen: String, profiles: bool| {
            let press = (!busy).then(|| Act::Pick(profiles).into());
            let button = small(look, t!("manage_files_pick").into(), None, press);
            let chosen = match chosen.is_empty() {
                true => words(t!("manage_files_nothing"), appearance::TEXT_HELP, look.dim),
                false => words(chosen, appearance::TEXT, look.text),
            };
            let line = row![button, chosen.width(Fill)].spacing(10).align_y(Center);
            parts::labelled(look, name, line).into()
        };
        let file = adding.file.as_deref().map(file_name).unwrap_or_default();
        let mut parts = vec![body(about, look.text), choose(takes, file, false)];
        if adding.kind == Kind::Certificate {
            let password: fn(String) -> super::super::Message =
                |typed| Act::Password(typed.into()).into();
            parts.push(field(
                look,
                t!("manage_files_password"),
                "",
                &adding.password.0,
                true,
                (!busy).then_some(password),
                None,
            ));
            parts.push(fine(t!("manage_files_password_help"), look.dim));
            let profiles = match &adding.profiles[..] {
                [] => String::new(),
                [one] => file_name(one),
                [one, more @ ..] => t!(
                    "manage_files_and_more",
                    name = file_name(one),
                    count = more.len()
                )
                .into(),
            };
            parts.push(choose(t!("manage_files_profiles").into(), profiles, true));
            parts.push(fine(t!("manage_files_profiles_help"), look.dim));
        }
        parts.extend(
            adding
                .problem
                .clone()
                .map(|problem| fine(problem, look.red)),
        );
        if busy {
            parts.push(fine(t!("manage_files_sending"), look.dim));
        }
        let buttons = row![
            small(
                look,
                t!("manage_files_add").into(),
                None,
                self.may(!busy, Act::Send)
            ),
            small(look, t!("cancel").into(), None, Some(Act::Cancel.into())),
        ];
        parts.push(buttons.spacing(8).into());
        form(look, title, parts)
    }
}
