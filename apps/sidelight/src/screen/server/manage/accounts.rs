//! The server's Apple Accounts: signing in with its codes, choosing one and its team, its certificates and App IDs.
//! A password or code is taken out of its field into one request, which is never sent twice.
use iced::widget::column;

use super::*;
use crate::enrollment::Private;
use crate::server::manage::{About, Account, AccountChange, Certificate, Challenge, Phone, SignIn};

/// Codes with words of their own here (`manage_apple_…`).
pub(super) const CODES: &[&str] = &[
    "account_locked",
    "account_not_found",
    "account_unknown",
    "accounts_damaged",
    "anisette_unavailable",
    "apple_refused",
    "apple_unavailable",
    "certificate_not_found",
    "challenge_expired",
    "code_asked_again",
    "code_empty",
    "code_refused",
    "code_unchecked",
    "codes_limited",
    "codes_paused",
    "computer_refused",
    "credentials_refused",
    "developer_refused",
    "extra_step_required",
    "new_identity",
    "push_failed",
    "save_failed",
    "sign_in_expired",
    "sign_in_required",
    "sms_failed",
    "sms_number_refused",
    "team_pinned",
    "team_unavailable",
    "time_limit",
    "try_again",
];

#[derive(Debug, Clone)]
pub enum Act {
    Read,
    Listed(u64, Result<Vec<Account>, Error>),
    /// Sign in, again with the address given.
    Form(String),
    Email(Private),
    Password(Private),
    SignIn,
    Code(Private),
    SendCode,
    /// Get the code by text, on the phone with this ID.
    Text(String),
    Stepped(u64, Result<SignIn, Error>),
    ToList,
    Choose(String),
    Team(String, String),
    Changed(u64, Result<(), Error>, Option<Vec<Account>>),
    Details(String),
    Known(u64, About),
    Revoked(u64, Result<(), Error>),
}

#[derive(Default)]
enum View {
    #[default]
    List,
    Form,
    Code(Challenge),
    About(String, About),
}

/// A change on its way: whose, what, and what the person is told once it's done.
struct Change {
    wait: Option<Wait>,
    account: Account,
    what: Option<AccountChange>,
    /// What a certificate that's being revoked is called.
    name: String,
}

#[derive(Default)]
pub struct State {
    list: Option<Vec<Account>>,
    reading: Option<Wait>,
    view: View,
    email: Private,
    password: Private,
    code: Private,
    step: Option<Wait>,
    change: Option<Change>,
    /// Steps whose form is gone, and whose they are. They may still have signed the server in.
    late: Vec<(Wait, Private)>,
    problem: Option<String>,
}

impl State {
    /// Management ended: the secrets go, and so does what was asked for. An email still being typed stays.
    pub(super) fn pause(&mut self) {
        (self.password, self.code) = Default::default();
        (self.reading, self.problem) = (None, None);
        if let Some(step) = self.step.take() {
            self.late.push((step, self.email.clone()));
        }
        if matches!(self.view, View::Code(_)) {
            self.view = View::Form;
        }
    }

    /// Ends a sign-in that waits for a code here, and says which the server has to end.
    pub(super) fn let_go(&mut self) -> Option<String> {
        let challenge = self.challenge()?;
        self.view = View::default();
        Some(challenge)
    }

    pub(super) fn challenge(&self) -> Option<String> {
        match &self.view {
            View::Code(challenge) => Some(challenge.id.clone()),
            _ => None,
        }
    }

    fn account(&self, id: &str) -> Option<&Account> {
        self.list.iter().flatten().find(|account| account.id == id)
    }

    fn certificate(&self, id: &str) -> Option<&Certificate> {
        match &self.view {
            View::About(_, about) => about
                .certificates
                .iter()
                .flatten()
                .find(|listed| listed.id == id),
            _ => None,
        }
    }

    fn free(&self) -> bool {
        self.step.is_none() && self.change.is_none()
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        let change = self.change.as_ref().and_then(|change| change.wait.as_ref());
        self.step
            .as_ref()
            .or(change)
            .or(self.reading.as_ref())
            .map(|wait| wait.id)
    }

    #[cfg(test)]
    pub(super) fn typed(&self) -> (&str, &str, &str) {
        (&self.email.0, &self.password.0, &self.code.0)
    }

    pub(super) fn made_up(&mut self, list: Vec<Account>, about: Option<(String, About)>) {
        self.list = Some(list);
        if let Some((account, about)) = about {
            self.view = View::About(account, about);
        }
    }
}

fn same(one: &str, other: &str) -> bool {
    one.trim().to_lowercase() == other.trim().to_lowercase()
}

fn certificate_name(certificate: &Certificate) -> String {
    let mut known = [&certificate.machine, &certificate.name]
        .into_iter()
        .map(|name| say::plain_name(name));
    known
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| t!("manage_unnamed").into())
}

fn email_of(account: &Account) -> String {
    crate::server::plain(&account.email, 120)
}

/// Whom the server is signed in as now, after a sign-in with `email`.
fn signed_in(list: &[Account], email: &Private) -> String {
    let now = list.iter().find(|account| same(&account.email, &email.0));
    let email = now.map_or_else(|| crate::server::plain(&email.0, 120), email_of);
    match now.is_some_and(|now| !now.selected) {
        true => t!("manage_apple_in_other", email = email).into(),
        false => t!("manage_apple_in", email = email).into(),
    }
}

/// A step whose answer was lost is never sent again: the accounts say whether it worked.
async fn settle(
    linked: Linked,
    email: Private,
    before: Option<Account>,
    challenge: Option<String>,
    answer: Result<SignIn, Error>,
) -> Result<SignIn, Error> {
    if answer != Err(Error::Unknown) {
        return answer;
    }
    if let Some(challenge) = challenge {
        ask::cancel_sign_in(&linked, &challenge).await;
    }
    let list = ask::accounts(&linked).await.map_err(|_| Error::Unknown)?;
    let now = list
        .iter()
        .any(|account| same(&account.email, &email.0) && !account.expired);
    match now && before.is_none_or(|before| before.expired) {
        true => Ok(SignIn::Done(list)),
        false => Err(Error::Unknown),
    }
}

impl Server {
    pub(super) fn read_accounts(&mut self) -> Tasks {
        let read = self.job(
            Access::Management,
            |linked| async move { ask::accounts(&linked).await },
            Act::Listed,
        );
        let state = &mut self.manage.accounts;
        let Some((wait, task)) = read else {
            return Task::none();
        };
        state.reading = Some(wait);
        if matches!(state.view, View::List) {
            state.problem = None;
        }
        task
    }

    /// Ends a sign-in under way, on the server too. A change goes on, and so does a step that was already sent.
    pub(super) fn leave_accounts(&mut self) {
        if let Some(challenge) = self.manage.accounts.challenge() {
            self.aside(|linked| async move { ask::cancel_sign_in(&linked, &challenge).await });
        }
        let state = &mut self.manage.accounts;
        let change = state.change.take();
        let mut late = std::mem::take(&mut state.late);
        let step = state.step.take();
        late.extend(step.map(|wait| (wait, std::mem::take(&mut state.email))));
        *state = State {
            change,
            late,
            ..State::default()
        };
    }

    pub(super) fn on_accounts(&mut self, act: Act) -> Tasks {
        let state = &mut self.manage.accounts;
        match act {
            Act::Read => return self.read_accounts(),
            Act::Listed(id, list) => {
                if answers(&mut state.reading, id) {
                    match self.heard(list) {
                        Ok(list) => self.manage.accounts.list = Some(list),
                        Err(error) => {
                            let why = self.why_apple(&error);
                            let state = &mut self.manage.accounts;
                            if matches!(state.view, View::List) {
                                state.problem = Some(why);
                            }
                        }
                    }
                }
            }
            Act::Form(email) => {
                state.view = View::Form;
                state.email = email.into();
                state.problem = None;
                self.note = None;
                return to_top();
            }
            Act::Email(typed) => (state.email, state.problem) = (typed, None),
            Act::Password(typed) => (state.password, state.problem) = (typed, None),
            Act::Code(typed) => (state.code, state.problem) = (typed, None),
            Act::SignIn if state.free() && matches!(state.view, View::Form) => {
                let email: Private = state.email.0.trim().to_owned().into();
                if email.0.is_empty() || state.password.0.is_empty() {
                    state.problem = Some(t!("manage_apple_both").into());
                    return Task::none();
                }
                if !self.unlocked() {
                    return Task::none();
                }
                let password = std::mem::take(&mut self.manage.accounts.password);
                return self.step(move |linked| async move {
                    ask::sign_in(&linked, &email, &password).await
                });
            }
            Act::SendCode if state.free() => {
                let View::Code(challenge) = &state.view else {
                    return Task::none();
                };
                let digits: Private = state
                    .code
                    .0
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '-')
                    .collect::<String>()
                    .into();
                let usable = (4..=10).contains(&digits.0.len())
                    && digits.0.bytes().all(|b| b.is_ascii_digit());
                let id = challenge.id.clone();
                state.code = Private::default();
                if !usable {
                    state.problem = Some(t!("manage_apple_digits").into());
                    return Task::none();
                }
                return self.step(move |linked| async move {
                    ask::send_code(&linked, &id, &digits).await
                });
            }
            Act::Text(phone) if state.free() => {
                if let Some(id) = state.challenge() {
                    return self.step(move |linked| async move {
                        ask::text_code(&linked, &id, &phone).await
                    });
                }
            }
            Act::Stepped(id, answer) => {
                if answers(&mut state.step, id) {
                    return self.stepped(answer);
                }
                if let Some(at) = state.late.iter().position(|(wait, _)| wait.id == id) {
                    let (_, email) = state.late.remove(at);
                    return self.stepped_late(&email, answer);
                }
            }
            Act::ToList => {
                self.leave_accounts();
                return Task::batch([self.read_accounts(), to_top()]);
            }
            Act::Choose(account) => return self.change_account(account, AccountChange::Select),
            Act::Team(account, team) => {
                return self.change_account(account, AccountChange::Team(team));
            }
            Act::Changed(id, done, list) => {
                if let Some(change) = state
                    .change
                    .take_if(|c| c.wait.as_ref().is_some_and(|w| w.id == id))
                {
                    return self.changed_account(change, done, list);
                }
            }
            Act::Details(account) => return self.read_about(account),
            Act::Known(id, about) => {
                if answers(&mut state.reading, id) {
                    let error = about.error.clone();
                    if let View::About(_, shown) = &mut state.view {
                        *shown = about;
                    }
                    if let Some(error) = error {
                        let ended = error.code() == Some("sign_in_required");
                        let _ = self.heard::<()>(Err(error));
                        if ended {
                            self.expire();
                        }
                    }
                }
            }
            Act::Revoked(id, done) => {
                if let Some(change) = state
                    .change
                    .take_if(|c| c.wait.as_ref().is_some_and(|w| w.id == id))
                {
                    return self.revoked(change, done);
                }
            }
            Act::SignIn | Act::SendCode | Act::Text(_) => {}
        }
        Task::none()
    }

    /// Apple ended the sign-in of the account whose details show.
    fn expire(&mut self) {
        let state = &mut self.manage.accounts;
        if let View::About(id, _) = &state.view
            && let Some(account) = state
                .list
                .iter_mut()
                .flatten()
                .find(|account| account.id == *id)
        {
            account.expired = true;
        }
    }

    fn why_apple(&self, error: &Error) -> String {
        self.why(error, |code| coded("manage_apple_", CODES, code))
    }

    /// One step of a sign-in. Whatever secret `work` holds goes no further.
    fn step<F>(&mut self, work: impl FnOnce(Linked) -> F + Send + 'static) -> Tasks
    where
        F: Future<Output = Result<SignIn, Error>> + 'static,
    {
        let state = &self.manage.accounts;
        let (email, challenge) = (state.email.clone(), state.challenge());
        let before = state
            .list
            .iter()
            .flatten()
            .find(|account| same(&account.email, &email.0))
            .cloned();
        let job = self.job(
            Access::Management,
            move |linked| async move {
                let answer = work(linked.clone()).await;
                settle(linked, email, before, challenge, answer).await
            },
            Act::Stepped,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.note = None;
        let state = &mut self.manage.accounts;
        (state.step, state.problem) = (Some(wait), None);
        task
    }

    /// What came of a step whose form is gone. Left by choice, only what may have changed the server is said.
    fn stepped_late(&mut self, email: &Private, answer: Result<SignIn, Error>) -> Tasks {
        let ended = self.is_late();
        let (said, warns) = match self.heard(answer) {
            Ok(SignIn::Done(list)) => (signed_in(&list, email), false),
            Ok(SignIn::Code(challenge)) => {
                self.aside(
                    |linked| async move { ask::cancel_sign_in(&linked, &challenge.id).await },
                );
                if !ended {
                    return Task::none();
                }
                (t!("manage_apple_over").into(), true)
            }
            Err(Error::Unknown) => (t!("manage_apple_unsure").into(), true),
            Err(_) if !ended => return Task::none(),
            Err(error) => (self.why_apple(&error), true),
        };
        let read = match self.manage.at == Some(Area::Accounts) {
            true => self.read_accounts(),
            false => Task::none(),
        };
        Task::batch([self.tell(said, warns), self.look(false), read])
    }

    fn stepped(&mut self, answer: Result<SignIn, Error>) -> Tasks {
        let answer = self.heard(answer);
        if self.is_late() {
            // It ended management, and the form with it.
            let said = answer.err().map(|error| self.why_apple(&error));
            return self.tell(said.unwrap_or_default(), true);
        }
        let state = &mut self.manage.accounts;
        match answer {
            Ok(SignIn::Done(list)) => {
                let said = signed_in(&list, &state.email);
                (state.view, state.email, state.list) =
                    (View::List, Private::default(), Some(list));
                return Task::batch([self.tell(said, false), self.look(false)]);
            }
            Ok(SignIn::Code(challenge)) => {
                state.problem = challenge.code.as_deref().map(|code| {
                    coded("manage_apple_", CODES, code)
                        .unwrap_or_else(|| say::advice(Some(code), false, true))
                });
                state.view = View::Code(challenge);
            }
            Err(error) => {
                state.view = View::Form;
                let code = error.code().unwrap_or_default();
                // These ask for another code, but the sign-in is over.
                let asks = code.starts_with("code_") || code.starts_with("sms_");
                let asks = asks
                    || ["push_failed", "try_again", "new_identity", "codes_limited"]
                        .contains(&code);
                let said = match (&error, asks) {
                    (Error::Unknown, _) => t!("manage_apple_unsure").into(),
                    (_, true) => t!("manage_apple_ended").into(),
                    _ => self.why_apple(&error),
                };
                self.manage.accounts.problem = Some(said);
            }
        }
        to_top()
    }

    /// Chooses an account or its team, or signs it out. The server's own list says whether it's done.
    pub(super) fn change_account(&mut self, account: String, what: AccountChange) -> Tasks {
        let state = &self.manage.accounts;
        let Some(account) = state.account(&account).cloned().filter(|_| state.free()) else {
            return Task::none();
        };
        let (id, wanted) = (account.id.clone(), what.clone());
        let job = self.job(
            Access::Management,
            move |linked| async move {
                let done = |list: &[Account]| {
                    let now = list.iter().find(|account| account.id == id);
                    match &wanted {
                        AccountChange::Select => now.is_some_and(|now| now.selected),
                        AccountChange::SignOut => now.is_none(),
                        AccountChange::Team(team) => now.is_some_and(|now| now.team_id == *team),
                    }
                };
                match ask::change_account(&linked, &id, &wanted).await {
                    Ok(list) => (Ok(()), Some(list)),
                    Err(error) => match ask::accounts(&linked).await {
                        Ok(list) if done(&list) => (Ok(()), Some(list)),
                        list => (Err(error), list.ok()),
                    },
                }
            },
            |id, (done, list)| Act::Changed(id, done, list),
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.note = None;
        self.manage.accounts.change = Some(Change {
            wait: Some(wait),
            account,
            what: Some(what),
            name: String::new(),
        });
        task
    }

    fn changed_account(
        &mut self,
        change: Change,
        done: Result<(), Error>,
        list: Option<Vec<Account>>,
    ) -> Tasks {
        let done = self.heard(done);
        let late = self.is_late();
        let state = &mut self.manage.accounts;
        let mut read = Task::none();
        match self.manage.at == Some(Area::Accounts) {
            // The list there is now may be newer.
            true if late => read = self.read_accounts(),
            true => state.list = list.or(state.list.take()),
            false => {}
        }
        let email = email_of(&change.account);
        let (said, warns): (String, bool) = match (&done, &change.what) {
            (Err(Error::Unknown), _) => (t!("manage_maybe_later").into(), true),
            (Err(error), _) => (self.why_apple(error), true),
            (Ok(()), Some(AccountChange::SignOut)) => {
                (t!("manage_apple_out", email = email).into(), false)
            }
            (Ok(()), Some(AccountChange::Team(_))) => {
                (t!("manage_apple_team_changed").into(), false)
            }
            (Ok(()), _) => (t!("manage_apple_chosen", email = email).into(), false),
        };
        let mut tasks = vec![self.tell(said, warns), self.look(false), read];
        // The certificates and App IDs shown belong to the team before.
        if matches!(&self.manage.accounts.view, View::About(id, _) if *id == change.account.id) {
            tasks.push(self.read_about(change.account.id));
        }
        Task::batch(tasks)
    }

    fn read_about(&mut self, account: String) -> Tasks {
        let id = account.clone();
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::about_account(&linked, &id).await },
            Act::Known,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.accounts;
        let opened = !matches!(&state.view, View::About(shown, _) if *shown == account);
        (state.reading, state.problem) = (Some(wait), None);
        state.view = View::About(account, About::default());
        if opened {
            Task::batch([task, to_top()])
        } else {
            task
        }
    }

    /// Apple can't undo it, so it goes out once for each yes, and only a plain answer counts as one.
    pub(super) fn revoke(&mut self, account: String, certificate: String) -> Tasks {
        let state = &self.manage.accounts;
        let found = state
            .account(&account)
            .cloned()
            .zip(state.certificate(&certificate));
        let Some((account, listed)) = found.filter(|_| state.free()) else {
            return Task::none();
        };
        let (id, name) = (account.id.clone(), certificate_name(listed));
        let job = self.job(
            Access::Management,
            move |linked| async move { ask::revoke(&linked, &id, &certificate).await },
            Act::Revoked,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        self.manage.accounts.change = Some(Change {
            wait: Some(wait),
            account,
            what: None,
            name,
        });
        task
    }

    fn revoked(&mut self, change: Change, done: Result<(), Error>) -> Tasks {
        let (said, warns): (String, bool) = match self.heard(done) {
            Ok(()) => (t!("manage_apple_revoked", name = change.name).into(), false),
            Err(Error::Unknown) => (
                t!("manage_apple_revoke_unsure", name = change.name).into(),
                true,
            ),
            Err(error) => {
                let why = self.why_apple(&error);
                (
                    t!("manage_apple_not_revoked", name = change.name, error = why).into(),
                    true,
                )
            }
        };
        let told = self.tell(said, warns);
        let read = match &self.manage.accounts.view {
            View::About(id, _) if *id == change.account.id => self.read_about(change.account.id),
            _ => Task::none(),
        };
        Task::batch([told, read])
    }

    pub(super) fn ask_sign_out(&self, account: &str) -> Option<(String, String, String)> {
        let account = self.manage.accounts.account(account)?;
        let mut body = t!("manage_apple_out_body").into_owned();
        if self.mode() == Mode::Oidc {
            body = format!("{body} {}", t!("manage_apple_out_others"));
        }
        if account.selected {
            body = format!("{body} {}", t!("manage_apple_out_selected"));
        }
        body = format!("{body} {}", t!("manage_apple_out_elsewhere"));
        let title = t!("manage_apple_out_title", email = email_of(account));
        Some((title.into(), body, t!("manage_sign_out").into()))
    }

    pub(super) fn ask_revoke(
        &self,
        account: &str,
        certificate: &str,
    ) -> Option<(String, String, String)> {
        self.manage.accounts.account(account)?;
        let listed = self.manage.accounts.certificate(certificate)?;
        let which = match listed.server {
            true => t!("manage_apple_revoke_server"),
            false => t!("manage_apple_revoke_other"),
        };
        let mut known = vec![crate::server::plain(&listed.name, 100)];
        known.extend(
            listed
                .expires_at
                .map(|at| t!("manage_until", date = say::day(at)).into()),
        );
        known.retain(|part| !part.is_empty());
        let mut body = format!(
            "{}\n\n{which}\n\n{}",
            t!("manage_apple_revoke_body"),
            t!("manage_no_undo")
        );
        if !known.is_empty() {
            body = format!("{}\n\n{body}", known.join(" · "));
        }
        let title = t!("manage_apple_revoke_title", name = certificate_name(listed));
        Some((title.into(), body, t!("manage_apple_revoke").into()))
    }

    // ---- On screen

    pub(super) fn view_accounts(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.accounts;
        match &state.view {
            View::List => self.view_account_list(look),
            View::Form => self.view_sign_in(look),
            View::Code(challenge) => self.view_code(look, challenge),
            View::About(id, about) => self.view_about(look, id, about),
        }
    }

    fn view_account_list(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.accounts;
        let mut page = column![fine(t!("manage_apple_help"), look.dim)].spacing(14);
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
        let button =
            |label: String, act: Act| small(look, label, None, self.may(state.free(), act));
        let mut rows: Vec<_> = list
            .iter()
            .map(|account| {
                let id = || account.id.clone();
                let about = match (account.expired, account.team_id.is_empty()) {
                    (true, _) => (t!("manage_apple_expired").into(), look.amber_text),
                    (_, true) => (t!("manage_apple_no_team").into(), look.amber_text),
                    _ => (
                        t!(
                            "manage_team",
                            team = crate::server::plain(&account.team_id, 40)
                        )
                        .into(),
                        look.dim,
                    ),
                };
                let mut buttons = Vec::new();
                match account.expired {
                    true => buttons.push(button(
                        t!("manage_apple_again").into(),
                        Act::Form(account.email.clone()),
                    )),
                    false => buttons.push(button(t!("manage_details").into(), Act::Details(id()))),
                }
                if !account.selected {
                    buttons.push(button(t!("manage_apple_use").into(), Act::Choose(id())));
                }
                buttons.push(self.sure_button(
                    look,
                    t!("manage_sign_out"),
                    state.free(),
                    Sure::SignOut(id()),
                ));
                let mark = account.selected.then(|| t!("manage_apple_in_use").into());
                entry(look, email_of(account), mark, vec![about], buttons)
            })
            .collect();
        if rows.is_empty() {
            rows.push(dim(look, t!("manage_apple_none").into()));
        }
        let label = match list.is_empty() {
            true => t!("manage_sign_in"),
            false => t!("manage_apple_add"),
        };
        let add = button(label.into(), Act::Form(String::new()));
        page = page.push(boxed(look, t!("manage_accounts").into(), Some(add), rows));
        page = page.push(self.changing_account(look));
        if list.len() > 1 {
            page = page.push(fine(t!("manage_apple_several"), look.dim));
        }
        page.into()
    }

    fn changing_account(&self, look: Look) -> Option<Element<'_, super::super::Message>> {
        let change = self.manage.accounts.change.as_ref()?;
        let said = match &change.what {
            None => t!("manage_apple_revoking", name = change.name),
            Some(AccountChange::SignOut) => t!("manage_apple_signing_out"),
            Some(AccountChange::Select) => t!("manage_apple_switching"),
            Some(AccountChange::Team(_)) => t!("manage_apple_team_changing"),
        };
        Some(dim(look, said.into()))
    }

    fn view_sign_in(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.accounts;
        let busy = state.step.is_some();
        let email: fn(String) -> super::super::Message = |typed| Act::Email(typed.into()).into();
        let password: fn(String) -> super::super::Message =
            |typed| Act::Password(typed.into()).into();
        let known = state.list.iter().flatten();
        let other = known.clone().count() > 0
            && !known
                .clone()
                .any(|account| same(&account.email, &state.email.0));
        let mut parts = vec![
            body(t!("manage_apple_form"), look.text),
            field(
                look,
                t!("manage_apple_email"),
                "",
                &state.email.0,
                false,
                (!busy).then_some(email),
                None,
            ),
            field(
                look,
                t!("manage_apple_password"),
                "",
                &state.password.0,
                true,
                (!busy).then_some(password),
                self.may(!busy, Act::SignIn),
            ),
        ];
        parts.extend(state.problem.clone().map(|problem| fine(problem, look.red)));
        if busy {
            parts.push(fine(t!("manage_apple_signing_in"), look.dim));
        }
        parts.push(self.step_buttons(look, t!("manage_sign_in").into(), Act::SignIn));
        if other {
            parts.push(fine(t!("manage_apple_new_one"), look.dim));
        }
        parts.push(fine(t!("manage_apple_password_help"), look.dim));
        parts.push(fine(t!("manage_apple_separate"), look.dim));
        form(look, t!("manage_apple_form_title").into(), parts)
    }

    fn step_buttons(
        &self,
        look: Look,
        label: String,
        go: Act,
    ) -> Element<'_, super::super::Message> {
        let free = self.manage.accounts.free();
        row![
            small(look, label, None, self.may(free, go)),
            small(look, t!("cancel").into(), None, Some(Act::ToList.into())),
        ]
        .spacing(8)
        .into()
    }

    fn view_code(&self, look: Look, challenge: &Challenge) -> Element<'_, super::super::Message> {
        let state = &self.manage.accounts;
        let busy = state.step.is_some();
        let said = match challenge.by_text {
            true => t!("manage_apple_code_text"),
            false => t!("manage_apple_code_device"),
        };
        let code: fn(String) -> super::super::Message = |typed| Act::Code(typed.into()).into();
        let who = t!(
            "manage_apple_as",
            email = crate::server::plain(&state.email.0, 120)
        );
        let mut parts = vec![
            body(said, look.text),
            fine(who, look.dim),
            field(
                look,
                t!("manage_apple_code"),
                "",
                &state.code.0,
                false,
                (!busy).then_some(code),
                self.may(!busy, Act::SendCode),
            ),
        ];
        parts.extend(state.problem.clone().map(|problem| fine(problem, look.red)));
        if busy {
            parts.push(fine(t!("manage_apple_code_waiting"), look.dim));
        }
        parts.push(self.step_buttons(look, t!("manage_apple_verify").into(), Act::SendCode));
        parts.push(fine(t!("manage_apple_code_time"), look.dim));
        if !challenge.phones.is_empty() {
            parts.push(fine(t!("manage_apple_no_code"), look.dim));
            let text = |phone: &Phone| {
                let label = match (phone.ending.is_empty(), challenge.by_text) {
                    (true, _) => t!("manage_apple_text"),
                    (false, true) => t!("manage_apple_text_again", ending = phone.ending),
                    (false, false) => t!("manage_apple_text_to", ending = phone.ending),
                };
                small(
                    look,
                    label.into(),
                    None,
                    self.may(!busy, Act::Text(phone.id.clone())),
                )
            };
            let phones = challenge.phones.iter().map(text);
            parts.push(
                iced::widget::Row::from_iter(phones)
                    .spacing(8)
                    .wrap()
                    .into(),
            );
        }
        form(look, t!("manage_apple_code_title").into(), parts)
    }

    fn view_about(
        &self,
        look: Look,
        id: &str,
        about: &About,
    ) -> Element<'_, super::super::Message> {
        let state = &self.manage.accounts;
        let account = state.account(id);
        let free = state.free() && state.reading.is_none();
        let back = small(
            look,
            t!("manage_apple_back").into(),
            None,
            Some(Act::ToList.into()),
        );
        let who = words(
            account.map(email_of).unwrap_or_default(),
            appearance::TEXT,
            look.text,
        );
        let mut page = column![row![who.width(Fill), back].spacing(12).align_y(Center)].spacing(14);
        page = page.push(self.changing_account(look));
        if let Some(teams) = &about.teams {
            let mut rows: Vec<Element<'_, _>> = teams
                .iter()
                .map(|team| {
                    let name = say::plain_name(if team.name.is_empty() {
                        &team.id
                    } else {
                        &team.name
                    });
                    let choose = (teams.len() > 1 && !team.selected).then(|| {
                        let act = Act::Team(id.to_owned(), team.id.clone());
                        small(
                            look,
                            t!("manage_apple_team_use").into(),
                            None,
                            self.may(free, act),
                        )
                    });
                    let mark = team.selected.then(|| t!("manage_apple_in_use").into());
                    let team = crate::server::plain(&team.id, 40);
                    entry(
                        look,
                        name,
                        mark,
                        vec![(team, look.dim)],
                        choose.into_iter().collect(),
                    )
                })
                .collect();
            if rows.is_empty() {
                rows.push(dim(look, t!("manage_apple_no_teams").into()));
            }
            page = page.push(boxed(look, t!("manage_apple_teams").into(), None, rows));
        }
        if let Some(certificates) = &about.certificates {
            let mut rows: Vec<_> = certificates
                .iter()
                .map(|listed| self.certificate_row(look, id, listed, free))
                .collect();
            if rows.is_empty() {
                rows.push(dim(look, t!("manage_none").into()));
            }
            page = page.push(boxed(
                look,
                t!("manage_apple_certificates").into(),
                None,
                rows,
            ));
        }
        if let Some(app_ids) = &about.app_ids {
            let mut rows: Vec<_> = app_ids
                .iter()
                .map(|app| {
                    let bundle = crate::server::plain(&app.bundle_id, 200);
                    let name = Some(say::plain_name(&app.name)).filter(|name| !name.is_empty());
                    entry(
                        look,
                        name.unwrap_or_else(|| bundle.clone()),
                        None,
                        vec![(bundle, look.dim)],
                        Vec::new(),
                    )
                })
                .collect();
            if rows.is_empty() {
                rows.push(dim(look, t!("manage_none").into()));
            }
            rows.push(dim(look, t!("manage_apple_app_ids_help").into()));
            page = page.push(boxed(look, t!("manage_apple_app_ids").into(), None, rows));
        }
        if state.reading.is_some() {
            page = page.push(dim(look, t!("manage_apple_reading").into()));
        } else if let Some(error) = &about.error {
            let again = Some(Act::Details(id.to_owned()).into());
            let again = small(look, t!("server_try_again").into(), None, again);
            page = page.push(banner(look, self.why_apple(error), look.red, Some(again)));
        }
        page.into()
    }

    fn certificate_row(
        &self,
        look: Look,
        account: &str,
        listed: &Certificate,
        free: bool,
    ) -> Element<'_, super::super::Message> {
        let machine = !listed.machine.is_empty();
        let mut about = vec![(
            if machine {
                crate::server::plain(&listed.name, 100)
            } else {
                Default::default()
            },
            look.dim,
        )];
        about.extend(listed.expires_at.map(|at| match at > Utc::now() {
            true => (t!("manage_until", date = say::day(at)).into(), look.dim),
            false => (
                t!("manage_expired", date = say::day(at)).into(),
                look.amber_text,
            ),
        }));
        let revoke = (!listed.id.is_empty()).then(|| {
            let sure = Sure::Revoke(account.to_owned(), listed.id.clone());
            self.sure_button(look, t!("manage_apple_revoke"), free, sure)
        });
        let mark = listed.server.then(|| t!("manage_this_server").into());
        entry(
            look,
            certificate_name(listed),
            mark,
            about,
            revoke.into_iter().collect(),
        )
    }
}
