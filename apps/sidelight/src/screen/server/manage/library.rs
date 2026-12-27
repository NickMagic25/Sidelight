//! One app's versions in the library: which one other clients get, and deleting one.
use iced::widget::column;

use super::*;
use crate::screen::server::library::groups;
use crate::server::api::App;

#[derive(Debug, Clone)]
pub enum Act {
    Default(String, bool),
    Chosen(u64, bool, Result<(), Error>),
    Deleted(u64, Result<(), Error>),
}

#[derive(Default)]
pub struct State {
    /// The change on its way, and the name and version it's about.
    change: Option<(Wait, String)>,
}

impl Server {
    pub(super) fn on_library(&mut self, act: Act) -> Tasks {
        match act {
            Act::Default(id, on) => {
                let Some(app) = self
                    .app(&id)
                    .filter(|_| self.manage.library.change.is_none())
                else {
                    return Task::none();
                };
                let name = named(app);
                let job = self.job(
                    Access::Management,
                    move |linked| async move { ask::set_default(&linked, &id, on).await },
                    move |id, done| Act::Chosen(id, on, done),
                );
                let Some((wait, task)) = job else {
                    return Task::none();
                };
                self.note = None;
                self.manage.library.change = Some((wait, name));
                task
            }
            Act::Chosen(id, on, done) => {
                let Some(name) = self.changed_library(id) else {
                    return Task::none();
                };
                let (said, warns): (String, bool) = match self.heard(done) {
                    Ok(()) if on => (t!("manage_default_set", app = name).into(), false),
                    Ok(()) => (t!("manage_default_cleared", app = name).into(), false),
                    Err(error) => (self.why_library(&error, &name), true),
                };
                Task::batch([self.tell(said, warns), self.look(true)])
            }
            Act::Deleted(id, done) => {
                let Some(name) = self.changed_library(id) else {
                    return Task::none();
                };
                let (said, warns): (String, bool) = match self.heard(done) {
                    Ok(()) => (t!("manage_deleted", name = name).into(), false),
                    Err(error) => (self.why_library(&error, &name), true),
                };
                Task::batch([self.tell(said, warns), self.look(true)])
            }
        }
    }

    fn changed_library(&mut self, id: u64) -> Option<String> {
        let change = &mut self.manage.library.change;
        change
            .take_if(|(wait, _)| wait.id == id)
            .map(|(_, name)| name)
    }

    fn why_library(&self, error: &Error, name: &str) -> String {
        match error {
            Error::Unknown => t!("manage_library_unsure", app = name).into(),
            error => self.why(error, |code| coded("manage_library_", &["not_found"], code)),
        }
    }

    pub(super) fn delete_app(&mut self, id: String) -> Tasks {
        let Some(app) = self.app(&id).filter(|app| self.kept(app).is_none()) else {
            return Task::none();
        };
        let name = named(app);
        if self.manage.library.change.is_some() {
            return Task::none();
        }
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::delete_app(&linked, &id).await },
            Act::Deleted,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.manage.library.change = Some((wait, name));
        task
    }

    /// Why a version can't be deleted now.
    fn kept(&self, app: &App) -> Option<String> {
        let mut held = self
            .installations()
            .iter()
            .filter(|held| held.app_id == app.id)
            .peekable();
        if app.is_default {
            return Some(t!("manage_delete_default").into());
        }
        held.peek()?;
        let gone = held
            .clone()
            .any(|held| self.device(&held.device_id).is_none());
        let on: Vec<_> = held.map(|held| self.device_name(&held.device_id)).collect();
        Some(match gone {
            true => t!("manage_delete_gone").into(),
            false => t!("manage_delete_needed", devices = on.join(", ")).into(),
        })
    }

    pub(super) fn ask_delete_app(&self, id: &str) -> Option<(String, String, String)> {
        let app = self.app(id).filter(|app| self.kept(app).is_none())?;
        let mut body = t!("manage_delete_app_body").into_owned();
        if self
            .apps()
            .iter()
            .any(|other| other.bundle_id == app.bundle_id && other.id != app.id)
        {
            body = format!("{body} {}", t!("manage_delete_app_others"));
        }
        body = format!("{body}\n\n{}", self.about_version(app));
        Some((
            t!("manage_delete_title", name = named(app)).into(),
            body,
            t!("manage_delete").into(),
        ))
    }

    fn about_version(&self, app: &App) -> String {
        let size = sidelight_utils::size_text(app.size_bytes);
        t!(
            "manage_version_about",
            size = size,
            date = say::day(app.uploaded_at)
        )
        .into()
    }

    pub(super) fn view_app(&self, look: Look, bundle: &str) -> Element<'_, super::super::Message> {
        let groups = groups(self.apps());
        let mut groups = groups.into_iter();
        let group = groups.find(|group| group.apps.iter().any(|app| app.bundle_id == bundle));
        let apps = group.map(|group| group.apps).unwrap_or_default();
        let page = column![fine(t!("manage_default_help"), look.dim)].spacing(14);
        if apps.is_empty() {
            return page
                .push(dim(look, t!("manage_library_not_found").into()))
                .into();
        }
        let free = self.manage.library.change.is_none() && self.problem.is_none();
        let device = self.export_device(&apps).map(str::to_owned);
        let several = say::platforms_differ(&apps);
        let rows = apps
            .into_iter()
            .map(|app| {
                let kept = self.kept(app);
                let label = match app.is_default {
                    true => t!("manage_default_clear"),
                    false => t!("manage_default_use"),
                };
                let set = Act::Default(app.id.clone(), !app.is_default);
                let mut buttons = vec![
                    small(look, label.into(), None, self.may(free, set)),
                    self.sure_button(
                        look,
                        t!("manage_delete"),
                        free && kept.is_none(),
                        Sure::DeleteApp(app.id.clone()),
                    ),
                ];
                let mut about = vec![
                    (self.about_version(app), look.dim),
                    (kept.unwrap_or_default(), look.dim),
                ];
                if let Some(device) = &device {
                    let misfit = self.misfit(app, device);
                    let can = self.why_no_export(app, device).is_none();
                    let export = super::options::Act::Export(app.id.clone(), device.clone());
                    let label = t!("manage_export");
                    buttons.push(small(look, label.into(), None, self.may(can, export)));
                    let (lines, download) = self.export_lines(look, app, device);
                    about.extend(lines);
                    about.extend(misfit.map(|_| (t!("manage_export_misfit").into(), look.dim)));
                    buttons.extend(download);
                }
                let mark = app.is_default.then(|| t!("manage_default").into());
                entry(look, say::copy(app, several), mark, about, buttons)
            })
            .collect();
        page.push(boxed(look, t!("manage_versions").into(), None, rows))
            .push(device.map(|device| self.view_export_device(look, &device)))
            .push(
                self.manage
                    .library
                    .change
                    .is_some()
                    .then(|| dim(look, t!("manage_working").into())),
            )
            .into()
    }
}

fn named(app: &App) -> String {
    format!("{} {}", say::plain_name(&app.name), say::version(app))
}
