//! Everyone who has signed in, where the server uses an identity provider. People are made and put in groups there, never
//! here.
use iced::widget::column;

use super::*;
use crate::server::manage::Person;

#[derive(Debug, Clone)]
pub enum Act {
    Read,
    Listed(u64, Result<Vec<Person>, Error>),
    /// Someone was signed out everywhere, or removed (`true`).
    Changed(u64, bool, Result<(), Error>),
}

#[derive(Default)]
pub struct State {
    pub(super) list: Option<Vec<Person>>,
    reading: Option<Wait>,
    problem: Option<String>,
    change: Option<(Wait, Person)>,
}

impl State {
    pub(super) fn leave(&mut self) {
        let change = self.change.take();
        *self = Self {
            change,
            ..Self::default()
        };
    }

    /// Management ended.
    pub(super) fn pause(&mut self) {
        (self.reading, self.problem) = (None, None);
    }

    pub(super) fn person(&self, id: &str) -> Option<&Person> {
        self.list.iter().flatten().find(|person| person.id == id)
    }

    pub(super) fn reading(&self) -> bool {
        self.reading.is_some()
    }

    pub(super) fn problem(&self) -> Option<&String> {
        self.problem.as_ref()
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        self.change.as_ref().map(|(wait, _)| wait.id)
    }
}

pub(super) fn called(person: &Person) -> String {
    person
        .called()
        .unwrap_or_else(|| t!("manage_unnamed_person").into())
}

/// Their address, where that isn't what they're called by.
pub(super) fn address(person: &Person) -> String {
    let address = crate::server::plain(&person.email, 120);
    if address == called(person) {
        String::new()
    } else {
        address
    }
}

impl Server {
    pub(super) fn read_people(&mut self) -> Tasks {
        let job = self.job(
            Access::Management,
            |linked| async move { ask::people(&linked).await },
            Act::Listed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.people;
        (state.reading, state.problem) = (Some(wait), None);
        task
    }

    pub(super) fn on_people(&mut self, act: Act) -> Tasks {
        match act {
            Act::Read => self.read_people(),
            Act::Listed(id, list) => {
                if answers(&mut self.manage.people.reading, id) {
                    match self.heard(list) {
                        Ok(list) => self.manage.people.list = Some(list),
                        Err(error) => self.manage.people.problem = Some(self.why(&error, |_| None)),
                    }
                }
                Task::none()
            }
            Act::Changed(id, removed, done) => {
                let Some((_, person)) =
                    self.manage.people.change.take_if(|(wait, _)| wait.id == id)
                else {
                    return Task::none();
                };
                let name = called(&person);
                let (said, warns): (String, bool) = match self.heard(done) {
                    Ok(()) if removed => (t!("manage_removed", name = name).into(), false),
                    Ok(()) => (t!("manage_people_signed_out", name = name).into(), false),
                    Err(Error::Unknown) => (t!("manage_people_unsure", name = name).into(), true),
                    Err(error) if removed && error.code() == Some("busy") => {
                        (t!("manage_people_busy").into(), true)
                    }
                    Err(error) => (self.why(&error, |_| None), true),
                };
                let mut tasks = vec![self.tell(said, warns), self.look(false)];
                if self.manage.at == Some(Area::People) {
                    tasks.push(self.read_people());
                }
                Task::batch(tasks)
            }
        }
    }

    /// Signs someone out everywhere, or removes them.
    pub(super) fn change_person(&mut self, id: String, removes: bool) -> Tasks {
        let state = &self.manage.people;
        let Some(person) = state
            .person(&id)
            .cloned()
            .filter(|_| state.change.is_none())
        else {
            return Task::none();
        };
        let job = self.job(
            Access::Management,
            move |linked| async move {
                match removes {
                    true => ask::remove_person(&linked, &id).await,
                    false => ask::sign_out_person(&linked, &id).await,
                }
            },
            move |id, done| Act::Changed(id, removes, done),
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.manage.people.change = Some((wait, person));
        task
    }

    pub(super) fn ask_end_sessions(&self, id: &str) -> Option<(String, String, String)> {
        let person = self.manage.people.person(id)?;
        let mut body = t!("manage_people_out_body").into_owned();
        if self.my_id() == Some(id) {
            body = format!("{} {body}", t!("manage_people_out_you"));
        }
        if person.device_count > 0 {
            body = format!("{body}\n\n{}", t!("manage_people_out_devices"));
        }
        let title = t!("manage_people_out_title", name = called(person));
        Some((title.into(), body, t!("manage_sign_out").into()))
    }

    pub(super) fn ask_remove_person(&self, id: &str) -> Option<(String, String, String)> {
        let person = self
            .manage
            .people
            .person(id)
            .filter(|_| self.my_id() != Some(id))?;
        let devices = match person.device_count {
            0 => t!("manage_people_remove_none"),
            1 => t!("manage_people_remove_one"),
            count => t!("manage_people_remove_many", count = count),
        };
        let body = format!(
            "{}\n\n{devices} {}",
            t!("manage_people_remove_body"),
            t!("manage_no_undo")
        );
        let title = t!("manage_remove_title", name = called(person));
        Some((title.into(), body, t!("manage_remove").into()))
    }

    pub(super) fn view_people(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.people;
        let mut page = column![fine(t!("manage_people_help"), look.dim)].spacing(14);
        let Some(list) = &state.list else {
            return page
                .push(self.unread_list(look, state.reading(), state.problem(), Act::Read))
                .into();
        };
        let free = state.change.is_none();
        let mut rows: Vec<_> = list
            .iter()
            .map(|person| {
                let me = self.my_id() == Some(&person.id);
                let role = match person.role {
                    Role::Admin => t!("server_link_admin"),
                    Role::User => t!("server_link_user"),
                };
                let devices = match person.device_count {
                    0 => t!("manage_people_no_devices"),
                    1 => t!("manage_people_one_device"),
                    count => t!("manage_people_devices", count = count),
                };
                let inside = match person.signed_in {
                    true => t!("manage_people_in"),
                    false => t!("manage_people_out"),
                };
                let mut about = vec![role.into_owned(), devices.into(), inside.into()];
                about.extend(
                    person
                        .last_sign_in_at
                        .map(|at| t!("manage_people_last", date = say::when(at)).into()),
                );
                let mut buttons = Vec::new();
                if person.signed_in {
                    let sure = Sure::EndSessions(person.id.clone());
                    buttons.push(self.sure_button(
                        look,
                        t!("manage_people_out_everywhere"),
                        free,
                        sure,
                    ));
                }
                if !me {
                    let sure = Sure::RemovePerson(person.id.clone());
                    buttons.push(self.sure_button(look, t!("manage_remove"), free, sure));
                }
                let about = vec![(address(person), look.dim), (about.join(" · "), look.dim)];
                entry(
                    look,
                    called(person),
                    me.then(|| t!("manage_people_you").into()),
                    about,
                    buttons,
                )
            })
            .collect();
        if rows.is_empty() {
            rows.push(dim(look, t!("manage_people_none").into()));
        }
        page = page.push(boxed(look, t!("manage_people").into(), None, rows));
        page = page.push((!free).then(|| dim(look, t!("manage_working").into())));
        page.push(
            state
                .problem()
                .map(|problem| fine(problem.clone(), look.red)),
        )
        .push(fine(t!("manage_people_groups"), look.dim))
        .into()
    }
}
