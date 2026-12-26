//! The person's linked computers. The link itself may read the list. Removing another computer needs management.
use iced::widget::column;

use super::*;
use crate::server::manage::Link;

#[derive(Debug, Clone)]
pub enum Act {
    Read,
    Listed(u64, Result<Vec<Link>, Error>),
    Removed(u64, Result<(), Error>),
}

#[derive(Default)]
pub struct State {
    pub(super) list: Option<Vec<Link>>,
    reading: Option<Wait>,
    problem: Option<String>,
    change: Option<(Wait, String)>,
}

impl State {
    pub(super) fn leave(&mut self) {
        let change = self.change.take();
        *self = Self {
            change,
            ..Self::default()
        };
    }

    pub(super) fn made_up(&mut self, list: Vec<Link>) {
        self.list = Some(list);
    }

    fn link(&self, id: &str) -> Option<&Link> {
        self.list.iter().flatten().find(|link| link.id == id)
    }
}

impl Server {
    pub(super) fn read_links(&mut self) -> Tasks {
        let job = self.job(
            Access::Everyday,
            |linked| async move { ask::links(&linked).await },
            Act::Listed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.links;
        (state.reading, state.problem) = (Some(wait), None);
        task
    }

    pub(super) fn on_links(&mut self, act: Act) -> Tasks {
        match act {
            Act::Read => self.read_links(),
            Act::Listed(id, list) => {
                if answers(&mut self.manage.links.reading, id) {
                    match self.heard(list) {
                        Ok(list) => self.manage.links.list = Some(list),
                        Err(error) => self.manage.links.problem = Some(self.why(&error, |_| None)),
                    }
                }
                Task::none()
            }
            Act::Removed(id, done) => {
                let Some((_, name)) = self.manage.links.change.take_if(|(wait, _)| wait.id == id)
                else {
                    return Task::none();
                };
                let (said, warns): (String, bool) = match self.heard(done) {
                    Ok(()) => (t!("manage_removed", name = name).into(), false),
                    Err(Error::Unknown) => (t!("manage_again_safe").into(), true),
                    Err(error) => (self.why(&error, |_| None), true),
                };
                let told = self.tell(said, warns);
                match self.manage.at == Some(Area::Links) {
                    true => Task::batch([told, self.read_links()]),
                    false => told,
                }
            }
        }
    }

    pub(super) fn remove_link(&mut self, id: String) -> Tasks {
        let state = &self.manage.links;
        let Some(link) = state.link(&id).filter(|_| state.change.is_none()) else {
            return Task::none();
        };
        let name = say::plain_name(&link.name);
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::remove_link(&linked, &id).await },
            Act::Removed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.manage.links.change = Some((wait, name));
        task
    }

    pub(super) fn ask_remove_link(&self, id: &str) -> Option<(String, String, String)> {
        let link = self
            .manage
            .links
            .link(id)
            .filter(|_| !self.is_this_link(id))?;
        let title = t!("manage_remove_title", name = say::plain_name(&link.name));
        Some((
            title.into(),
            t!("manage_links_body").into(),
            t!("manage_remove").into(),
        ))
    }

    /// This computer's own link, which Unlink ends.
    fn is_this_link(&self, id: &str) -> bool {
        self.record.as_ref().is_some_and(|record| record.id == id)
    }

    pub(super) fn view_links(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.links;
        let help = match self.mode() {
            Mode::Oidc => t!("manage_links_help_you"),
            Mode::Token => t!("manage_links_help_owner"),
        };
        let page = column![fine(help, look.dim)].spacing(14);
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
        let rows = list
            .iter()
            .map(|link| {
                let here = self.is_this_link(&link.id);
                let date = |key: &str, at: Option<chrono::DateTime<Utc>>| {
                    at.map(|at| t!(key, date = say::day(at)).into_owned())
                };
                let used = date("manage_links_used", link.last_used_at);
                let about = [
                    date("manage_links_since", link.created_at),
                    used.or_else(|| Some(t!("manage_links_unused").into())),
                    date("manage_links_ends", link.expires_at),
                ];
                let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let remove = (!here).then(|| {
                    let sure = Sure::RemoveLink(link.id.clone());
                    self.sure_button(look, t!("manage_remove"), state.change.is_none(), sure)
                });
                let mark = here.then(|| t!("server_this_link").into());
                entry(
                    look,
                    say::plain_name(&link.name),
                    mark,
                    vec![(about, look.dim)],
                    remove.into_iter().collect(),
                )
            })
            .collect();
        page.push(boxed(look, t!("manage_links").into(), None, rows))
            .push(state.problem.clone().map(|problem| fine(problem, look.red)))
            .push(fine(t!("manage_links_add"), look.dim))
            .into()
    }
}
