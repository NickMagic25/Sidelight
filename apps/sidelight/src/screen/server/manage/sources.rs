//! Apps the server gets from links, and the ones it follows for new versions. Only the server reaches a source: nothing
//! here opens its address.
use iced::widget::column;

use super::*;
use crate::server::api::App;
use crate::server::manage::{
    Choice, Follow, Found, Holds, Source, Usage, is_repository, public_link,
};

/// Codes with words of their own here (`manage_source_…`).
pub(super) const CODES: &[&str] = &[
    "already_followed",
    "app_import_limit",
    "asset_changed",
    "bundle_mismatch",
    "busy",
    "current",
    "digest_mismatch",
    "import_limit_invalid",
    "imported",
    "invalid_ipa",
    "invalid_link",
    "invalid_source",
    "limit",
    "no_apps",
    "not_found",
    "not_managed",
    "source_too_large",
    "source_unavailable",
    "storage_error",
    "too_large",
    "total_import_limit",
    "unverified_release",
    "update_paused",
    "update_queued",
    "update_waiting",
    "version_conflict",
    "version_mismatch",
];
const GOOD: &[&str] = &["imported", "current", "update_queued", "update_waiting"];
/// Apps of a source shown at once.
const SHOWN: usize = 100;

#[derive(Debug, Clone)]
pub enum Act {
    Read,
    Listed(u64, Result<Vec<Source>, Error>),
    Address(String),
    Prereleases(bool),
    Preview,
    Previewed(u64, Result<Found, Error>),
    Search(String),
    Pick(String),
    Follow(bool),
    Import,
    Imported(u64, Result<(App, bool), Error>),
    ToList,
    Check(String),
    /// A source no longer updates a device by itself.
    Off(String, String),
    Changed(u64, Result<Source, Error>),
    Stopped(u64, Result<(), Error>),
}

/// What a link holds, to choose from.
struct Offer {
    /// Another offer has another number.
    no: u64,
    url: String,
    prereleases: bool,
    found: Found,
    search: String,
    picked: Option<String>,
    follow: bool,
}

#[derive(Clone, PartialEq)]
enum What {
    /// From the offer with this number.
    Import {
        follow: bool,
        no: u64,
    },
    Check,
    Update(bool),
    Stop,
}

#[derive(Default)]
pub struct State {
    list: Option<Vec<Source>>,
    reading: Option<Wait>,
    problem: Option<String>,
    address: String,
    prereleases: bool,
    refusal: Option<String>,
    /// The link being read, and whether its pre-releases were asked for.
    preview: Option<(Wait, String, bool)>,
    offer: Option<Offer>,
    change: Option<(Wait, What)>,
}

impl State {
    pub(super) fn leave(&mut self) {
        let change = self.change.take();
        *self = Self {
            change,
            ..Self::default()
        };
    }

    /// Management ended: what was asked for goes. A link still being typed stays.
    pub(super) fn pause(&mut self) {
        (self.reading, self.problem, self.refusal) = (None, None, None);
        (self.preview, self.offer) = (None, None);
    }

    fn source(&self, id: &str) -> Option<&Source> {
        self.list.iter().flatten().find(|source| source.id == id)
    }

    fn take(&mut self, id: u64) -> Option<What> {
        self.change
            .take_if(|(wait, _)| wait.id == id)
            .map(|(_, what)| what)
    }

    #[cfg(test)]
    pub(super) fn typed(&self) -> (&str, Option<&str>) {
        (&self.address, self.refusal.as_deref())
    }

    /// The preview waited for, and the link and choice of the one that shows.
    #[cfg(test)]
    pub(super) fn previewed(&self) -> (Option<u64>, Option<(&str, bool)>) {
        let offer = self.offer.as_ref();
        (
            self.preview.as_ref().map(|(wait, ..)| wait.id),
            offer.map(|offer| (offer.url.as_str(), offer.prereleases)),
        )
    }

    pub(super) fn made_up(&mut self, list: Vec<Source>, offer: Option<(String, Found)>) {
        self.list = Some(list);
        self.offer = offer.map(|(url, found)| Offer::new(url, false, found));
    }
}

impl Offer {
    fn new(url: String, prereleases: bool, found: Found) -> Self {
        let only = (found.choices.len() == 1).then(|| found.choices[0].key.clone());
        Self {
            no: next_id(),
            url,
            prereleases,
            found,
            search: String::new(),
            picked: only,
            follow: false,
        }
    }

    fn matching(&self) -> Vec<&Choice> {
        let wanted = self.search.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        self.found
            .choices
            .iter()
            .filter(|app| wanted.is_empty() || has(&app.name) || has(&app.bundle_id))
            .collect()
    }
}

fn source_name(source: &Source) -> String {
    let name = say::plain_name(if source.name.is_empty() {
        &source.bundle_id
    } else {
        &source.name
    });
    format!("{name} {}", crate::server::plain(&source.version, 30))
        .trim()
        .to_owned()
}

/// Which app a question is about, and where it comes from.
fn whence(source: &Source) -> String {
    let bundle = crate::server::plain(&source.bundle_id, 200);
    format!("{bundle}\n{}", crate::server::plain(&source.url, 2048))
}

/// What a check found, or why it didn't.
fn result(code: &str) -> String {
    coded("manage_source_", CODES, code).unwrap_or_else(|| t!("manage_source_other").into())
}

/// How much of the owner's limit automatic imports use.
fn usage(label: String, used: Usage) -> String {
    let releases = match used.max_releases {
        -1 => t!("manage_sources_releases_free", count = used.releases),
        most => t!(
            "manage_sources_releases",
            count = used.releases,
            most = most
        ),
    };
    let size = |bytes: i64| sidelight_utils::size_text(u64::try_from(bytes).unwrap_or_default());
    let bytes = match used.max_bytes {
        -1 => t!("manage_sources_size_free", size = size(used.bytes)),
        most => t!(
            "manage_sources_size",
            size = size(used.bytes),
            most = size(most)
        ),
    };
    format!("{label}: {releases}, {bytes}")
}

impl Server {
    pub(super) fn read_sources(&mut self) -> Tasks {
        let job = self.job(
            Access::Management,
            |linked| async move { ask::sources(&linked).await },
            Act::Listed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.sources;
        (state.reading, state.problem) = (Some(wait), None);
        task
    }

    fn why_source(&self, error: &Error) -> String {
        match error {
            Error::Unknown => t!("manage_sources_unsure").into(),
            error => self.why(error, |code| coded("manage_source_", CODES, code)),
        }
    }

    pub(super) fn on_sources(&mut self, act: Act) -> Tasks {
        let state = &mut self.manage.sources;
        match act {
            Act::Read => return self.read_sources(),
            Act::Listed(id, list) => {
                if answers(&mut state.reading, id) {
                    match self.heard(list) {
                        Ok(list) => self.manage.sources.list = Some(list),
                        Err(error) => self.manage.sources.problem = Some(self.why_source(&error)),
                    }
                }
            }
            Act::Address(typed) => {
                // A yes to one repository's test builds never carries over to another.
                (state.address, state.prereleases, state.refusal) = (typed, false, None);
                state.preview = None;
            }
            Act::Prereleases(on) => {
                // What's being read was asked for with the other choice.
                (state.prereleases, state.preview) = (on, None);
            }
            Act::Preview => {
                if state.preview.is_some() {
                    return Task::none();
                }
                let url = state.address.trim().to_owned();
                if !public_link(&url) {
                    state.refusal = Some(result("invalid_link"));
                    return Task::none();
                }
                let prereleases = state.prereleases && is_repository(&url);
                state.prereleases = prereleases;
                let link = url.clone();
                let job = self.job(
                    Access::Management,
                    move |linked| async move { ask::preview(&linked, &link, prereleases).await },
                    Act::Previewed,
                );
                if let Some((wait, task)) = job {
                    let state = &mut self.manage.sources;
                    (state.preview, state.refusal) = (Some((wait, url, prereleases)), None);
                    self.note = None;
                    return task;
                }
            }
            Act::Previewed(id, found) => {
                let asked = state.preview.take_if(|(wait, ..)| wait.id == id);
                if let Some((_, url, prereleases)) = asked {
                    let found = self.heard(found);
                    let state = &mut self.manage.sources;
                    match found {
                        Ok(found) => {
                            state.offer = Some(Offer::new(url, prereleases, found));
                            return to_top();
                        }
                        Err(error) => self.manage.sources.refusal = Some(self.why_source(&error)),
                    }
                }
            }
            Act::Search(typed) => {
                if let Some(offer) = &mut state.offer {
                    offer.search = typed;
                    // Nothing out of sight stays chosen.
                    let shown = offer
                        .matching()
                        .into_iter()
                        .take(SHOWN)
                        .any(|app| Some(&app.key) == offer.picked.as_ref());
                    if !shown {
                        offer.picked = None;
                    }
                }
            }
            Act::Pick(key) => {
                if let Some(offer) = &mut state.offer {
                    offer.picked = Some(key);
                }
            }
            Act::Follow(on) => {
                if let Some(offer) = &mut state.offer {
                    offer.follow = on;
                }
            }
            Act::Import => {
                let Some((offer, key)) = state
                    .offer
                    .as_ref()
                    .and_then(|offer| Some((offer, offer.picked.clone()?)))
                else {
                    return Task::none();
                };
                let no = offer.no;
                let follow = offer.follow && offer.found.kind != Holds::Ipa;
                let what = Follow {
                    url: offer.url.clone(),
                    key,
                    follow,
                    include_prereleases: offer.prereleases,
                };
                return self.source_job(
                    What::Import { follow, no },
                    move |linked| async move { ask::bring_in(&linked, &what).await },
                    Act::Imported,
                );
            }
            Act::Imported(id, done) => {
                if let Some(What::Import { follow, no }) = state.take(id) {
                    return self.imported_source(follow, no, done);
                }
            }
            Act::ToList => {
                (state.offer, state.refusal) = (None, None);
                return to_top();
            }
            Act::Check(id) => return self.change_source(id, None),
            Act::Off(id, device) => return self.change_source(id, Some((device, false))),
            Act::Changed(id, done) => {
                let Some(what) = state.take(id) else {
                    return Task::none();
                };
                let (said, warns): (String, bool) = match (self.heard(done), what) {
                    (Ok(source), What::Check) => {
                        (result(&source.code), !GOOD.contains(&source.code.as_str()))
                    }
                    (Ok(_), What::Update(true)) => (t!("manage_sources_updates_on").into(), false),
                    (Ok(_), _) => (t!("manage_sources_updates_off").into(), false),
                    (Err(error), _) => (self.why_source(&error), true),
                };
                return self.source_changed(said, warns);
            }
            Act::Stopped(id, done) => {
                if state.take(id).is_some() {
                    let (said, warns): (String, bool) = match self.heard(done) {
                        Ok(()) => (t!("manage_sources_stopped").into(), false),
                        Err(error) => (self.why_source(&error), true),
                    };
                    return self.source_changed(said, warns);
                }
            }
        }
        Task::none()
    }

    /// One change at a time. It's never sent again on a lost reply.
    fn source_job<T, F>(
        &mut self,
        what: What,
        work: impl FnOnce(Linked) -> F + Send + 'static,
        done: impl Fn(u64, T) -> Act + Send + 'static,
    ) -> Tasks
    where
        F: Future<Output = T> + 'static,
        T: Send + 'static,
    {
        if self.manage.sources.change.is_some() {
            return Task::none();
        }
        let Some((wait, task)) = self.job(Access::Management, work, done) else {
            return Task::none();
        };
        self.note = None;
        self.manage.sources.change = Some((wait, what));
        Task::batch([task, to_top()])
    }

    /// Checks a source now, or turns its updating of a device on or off.
    pub(super) fn change_source(&mut self, id: String, update: Option<(String, bool)>) -> Tasks {
        let what = match &update {
            None => What::Check,
            Some((_, on)) => What::Update(*on),
        };
        self.source_job(
            what,
            move |linked| async move {
                let update = update.as_ref().map(|(device, on)| (device.as_str(), *on));
                ask::change_source(&linked, &id, update).await
            },
            Act::Changed,
        )
    }

    pub(super) fn stop_following(&mut self, id: String) -> Tasks {
        self.source_job(
            What::Stop,
            move |linked| async move { ask::stop_following(&linked, &id).await },
            Act::Stopped,
        )
    }

    fn imported_source(
        &mut self,
        follow: bool,
        no: u64,
        done: Result<(App, bool), Error>,
    ) -> Tasks {
        let (said, warns): (String, bool) = match self.heard(done) {
            Ok((_, there)) => {
                let said = match there {
                    true => t!("manage_sources_had"),
                    false => t!("manage_source_imported"),
                };
                match follow {
                    true => (
                        format!("{said} {}", t!("manage_sources_following_now")),
                        false,
                    ),
                    false => (said.into(), false),
                }
            }
            Err(error) => {
                let mut said = self.why_source(&error);
                // The app may be in the library though it isn't followed.
                if follow && matches!(error.code(), Some("already_followed" | "limit")) {
                    said = format!("{said} {}", t!("manage_sources_look"));
                }
                (said, true)
            }
        };
        let state = &mut self.manage.sources;
        // What's typed or offered by now may be something else.
        if !warns && state.offer.as_ref().is_some_and(|offer| offer.no == no) {
            (state.offer, state.address, state.prereleases) = (None, String::new(), false);
        }
        self.source_changed(said, warns)
    }

    fn source_changed(&mut self, said: String, warns: bool) -> Tasks {
        let mut tasks = vec![self.tell(said, warns), self.look(true)];
        if self.manage.at == Some(Area::Sources) {
            tasks.push(self.read_sources());
        }
        Task::batch(tasks)
    }

    pub(super) fn ask_update_device(
        &self,
        id: &str,
        device: &str,
    ) -> Option<(String, String, String)> {
        let source = self.manage.sources.source(id)?;
        let device = self
            .device(device)
            .map(|device| say::plain_name(&device.name))?;
        let said = t!("manage_sources_update_body", device = device);
        let mut body = format!("{}\n\n{said}", whence(source));
        if source.include_prereleases {
            body = format!("{body}\n\n{}", t!("manage_sources_update_tests"));
        }
        body = format!("{body}\n\n{}", t!("manage_sources_update_trust"));
        let title = t!("manage_sources_update_title", app = source_name(source));
        Some((title.into(), body, t!("manage_turn_on").into()))
    }

    pub(super) fn ask_stop_following(&self, id: &str) -> Option<(String, String, String)> {
        let source = self.manage.sources.source(id)?;
        let mut body = format!("{}\n\n{}", whence(source), t!("manage_sources_stop_body"));
        if self.mode() == Mode::Oidc {
            body = format!("{body} {}", t!("manage_sources_stop_others"));
        }
        let title = t!("manage_sources_stop_title", app = source_name(source));
        Some((title.into(), body, t!("manage_sources_stop").into()))
    }

    pub(super) fn view_sources(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.sources;
        let doing = state.change.as_ref().map(|(_, what)| {
            let said = match what {
                What::Import { .. } => t!("manage_sources_importing"),
                What::Check => t!("manage_sources_checking"),
                What::Update(_) => t!("manage_sources_saving"),
                What::Stop => t!("manage_sources_stopping"),
            };
            dim(look, format!("{said} {}", t!("manage_sources_goes_on")))
        });
        let page = column![].push(doing).spacing(14);
        if let Some(offer) = &state.offer {
            return page.push(self.view_offer(look, offer)).into();
        }
        let page = page.push(self.view_link_form(look));
        let page = match &state.list {
            None => page.push(self.unread_list(
                look,
                state.reading.is_some(),
                state.problem.as_ref(),
                Act::Read,
            )),
            Some(list) => {
                let mut rows: Vec<_> = list
                    .iter()
                    .map(|source| self.source_row(look, source))
                    .collect();
                if rows.is_empty() {
                    rows.push(dim(look, t!("manage_sources_none").into()));
                }
                page.push(boxed(
                    look,
                    t!("manage_sources_following").into(),
                    None,
                    rows,
                ))
            }
        };
        page.into()
    }

    fn view_link_form(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.sources;
        let busy = state.preview.is_some();
        let typed: fn(String) -> super::super::Message = |typed| Act::Address(typed).into();
        let mut parts = vec![
            field(
                look,
                t!("manage_sources_link"),
                "https://",
                &state.address,
                false,
                (!busy).then_some(typed),
                self.may(!busy, Act::Preview),
            ),
            fine(t!("manage_sources_link_help"), look.dim),
        ];
        if is_repository(state.address.trim()) {
            parts.push(toggle(
                look,
                t!("manage_sources_tests").into(),
                state.prereleases,
                |on| Act::Prereleases(on).into(),
            ));
            parts.push(fine(t!("manage_sources_tests_help"), look.dim));
        }
        parts.extend(state.refusal.clone().map(|refusal| fine(refusal, look.red)));
        let label = match busy {
            true => t!("manage_sources_reading"),
            false => t!("manage_sources_preview"),
        };
        parts.push(small(
            look,
            label.into(),
            None,
            self.may(!busy, Act::Preview),
        ));
        form(look, t!("manage_sources_bring").into(), parts)
    }

    fn view_offer<'a>(
        &'a self,
        look: Look,
        offer: &'a Offer,
    ) -> Element<'a, super::super::Message> {
        let title = match offer.found.kind {
            Holds::Ipa => t!("manage_sources_offer_ipa"),
            Holds::Github => t!("manage_sources_offer_github"),
            Holds::Feed => t!("manage_sources_offer_feed"),
        };
        let mut parts = vec![fine(crate::server::plain(&offer.url, 300), look.text)];
        if offer.prereleases {
            parts.push(fine(t!("manage_sources_offer_tests"), look.amber_text));
        }
        parts.push(fine(t!("manage_sources_trust"), look.dim));
        if offer.found.choices.len() > 5 {
            let typed: fn(String) -> super::super::Message = |typed| Act::Search(typed).into();
            parts.push(field(
                look,
                t!("manage_sources_find"),
                "",
                &offer.search,
                false,
                Some(typed),
                None,
            ));
        }
        let matching = offer.matching();
        if matching.is_empty() {
            parts.push(fine(t!("manage_sources_no_match"), look.dim));
        } else if matching.len() > SHOWN {
            parts.push(fine(
                t!(
                    "manage_sources_first",
                    shown = SHOWN,
                    count = matching.len()
                ),
                look.dim,
            ));
        }
        let rows = matching.into_iter().take(SHOWN).map(|app| {
            let name = match say::plain_name(&app.name) {
                name if name.is_empty() => t!("manage_sources_ipa").into(),
                name => name,
            };
            let name = format!("{name} {}", crate::server::plain(&app.version, 30));
            let tests = app
                .prerelease
                .then(|| t!("manage_sources_prerelease").into_owned());
            let bundle =
                Some(crate::server::plain(&app.bundle_id, 200)).filter(|bundle| !bundle.is_empty());
            let help = tests
                .into_iter()
                .chain(bundle)
                .collect::<Vec<_>>()
                .join(" · ");
            let on = offer.picked.as_ref() == Some(&app.key);
            pick(
                look,
                name.trim().into(),
                (!help.is_empty()).then_some(help),
                on,
                Act::Pick(app.key.clone()),
            )
        });
        parts.push(Column::from_iter(rows).spacing(2).into());
        if offer.found.kind != Holds::Ipa {
            parts.push(toggle(
                look,
                t!("manage_sources_follow").into(),
                offer.follow,
                |on| Act::Follow(on).into(),
            ));
            parts.push(fine(t!("manage_sources_follow_help"), look.dim));
        }
        let free = self.manage.sources.change.is_none();
        let buttons = row![
            small(
                look,
                t!("manage_sources_import").into(),
                None,
                self.may(free && offer.picked.is_some(), Act::Import)
            ),
            small(look, t!("cancel").into(), None, Some(Act::ToList.into())),
        ];
        parts.push(buttons.spacing(8).into());
        form(look, title.into(), parts)
    }

    fn source_row(&self, look: Look, source: &Source) -> Element<'_, super::super::Message> {
        let mut about = vec![
            (crate::server::plain(&source.bundle_id, 200), look.dim),
            (crate::server::plain(&source.url, 300), look.dim),
            match source.checked_at {
                Some(at) => (
                    t!("manage_sources_checked", date = say::when(at)).into(),
                    look.dim,
                ),
                None => (t!("manage_sources_unchecked").into(), look.dim),
            },
        ];
        if !source.code.is_empty() {
            let good = GOOD.contains(&source.code.as_str());
            about.push((
                result(&source.code),
                if good { look.dim } else { look.amber_text },
            ));
        }
        if source.kind == "github" {
            let said = match source.include_prereleases {
                true => t!("manage_sources_with_tests"),
                false => t!("manage_sources_stable"),
            };
            about.push((said.into(), look.dim));
        }
        if let Some(kept) = source.retention {
            about.push((usage(t!("manage_sources_kept").into(), kept.app), look.dim));
            about.push((
                usage(t!("manage_sources_kept_all").into(), kept.total),
                look.dim,
            ));
        }
        let updates = |device: &str| source.auto_update_devices.iter().any(|on| on == device);
        let (on, off): (Vec<_>, Vec<_>) = self
            .devices()
            .iter()
            .partition(|device| updates(&device.id));
        let names = on
            .iter()
            .map(|device| say::plain_name(&device.name))
            .collect::<Vec<_>>()
            .join(", ");
        about.push(match on.is_empty() {
            true => (t!("manage_sources_library_only").into(), look.dim),
            false => (
                t!("manage_sources_updates", devices = names).into(),
                look.dim,
            ),
        });
        let free = self.manage.sources.change.is_none();
        let id = || source.id.clone();
        let mut buttons = vec![small(
            look,
            t!("manage_sources_check").into(),
            None,
            self.may(free, Act::Check(id())),
        )];
        for device in off {
            let label = t!(
                "manage_sources_turn_on",
                device = say::plain_name(&device.name)
            );
            buttons.push(self.sure_button(
                look,
                label,
                free,
                Sure::UpdateDevice(id(), device.id.clone()),
            ));
        }
        for device in on {
            let label = t!(
                "manage_sources_turn_off",
                device = say::plain_name(&device.name)
            );
            buttons.push(small(
                look,
                label.into(),
                None,
                self.may(free, Act::Off(id(), device.id.clone())),
            ));
        }
        buttons.push(self.sure_button(
            look,
            t!("manage_sources_stop"),
            free,
            Sure::StopFollowing(id()),
        ));
        let mark = source
            .prerelease
            .then(|| t!("manage_sources_prerelease").into());
        entry(look, source_name(source), mark, about, buttons)
    }
}

fn toggle<'a>(
    look: Look,
    name: String,
    on: bool,
    set: fn(bool) -> super::super::Message,
) -> Element<'a, super::super::Message> {
    row![
        words(name, appearance::TEXT, look.text).width(Fill),
        appearance::switch(look, on, set)
    ]
    .align_y(Center)
    .into()
}
