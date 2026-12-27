//! How the Server page looks: its tabs, rows and boxes, in the style of Apps and Profiles.
use chrono::Utc;
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Column, button, column, container, row, text};
use iced::{Color, Element, padding};
use rust_i18n::t;

use super::super::parts::{
    self, box_title, box_words, choices, gutter, headed, in_group, indent, line, menu, menu_item,
    menu_row, middle, over_window, page_list, progress, setting, setting_with, small, words,
};
use super::library::{Group, group_of, groups, newest_first};
use super::manage::{self, Area};
use super::words as say;
use super::{Busy, Dialog, InstallBox, Message, Phase, SCROLL, Server, Tab};
use crate::appearance::{
    self, Align, INTER_MEDIUM, INTER_SEMIBOLD, Look, MENU_GAP_NEAR, Symbol, field_ring,
    left_to_right, popover, ringed, style, switch, symbol,
};
use crate::server::api::{Action, App, Device, Installation, Job, Platform, Role, Status};

/// An app's tile in its row.
const ICON: f32 = 32.0;
/// An installed app's menu: wide enough for "Turn Off Automatic Refresh" and a version.
const MENU_W: f32 = 260.0;
/// Rows of recent activity.
const RECENT: usize = 30;
/// Devices a box shows before they scroll.
const DEVICES_H: f32 = 132.0;
/// A question's words before they scroll, so its buttons stay in the smallest window.
const QUESTION_H: f32 = 270.0;

impl Server {
    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let mut top = Column::new().spacing(14);
        let linked = self.linked.is_some();
        if linked {
            top = top.push(tabs(look, self.tab));
        }
        let mut page = Column::new().spacing(14);
        if let Some(note) = &self.note {
            let close = small(
                look,
                String::new(),
                Some(Symbol::X),
                Some(Message::NoteRead),
            );
            let ink = if note.warns {
                look.amber_text
            } else {
                look.text
            };
            page = page.push(banner(look, note.words.clone(), ink, Some(close)));
        }
        if let Some(problem) = &self.problem {
            let again = small(
                look,
                t!("server_try_again").into(),
                None,
                Some(Message::Reload),
            );
            page = page.push(banner(look, problem.clone(), look.red, Some(again)));
        }
        page = page
            .push(self.importing(look))
            .push(self.downloading(look))
            .push(self.under_way(look));
        page = page.push(match (linked, self.record.is_some()) {
            (true, _) => match (self.area(look), self.tab) {
                (Some(area), _) => area,
                (None, Tab::Installed) => self.installed(look),
                (None, Tab::Library) => self.library(look),
                (None, Tab::Activity) => self.activity(look),
                (None, Tab::Link) => self.link_tab(look),
            },
            // Linked, but the keychain hasn't given its token (yet).
            (false, true) => self.unread(look),
            (false, false) => self.linking(look),
        });
        let page = container(page).padding(padding::bottom(8));
        let list = page_list(look, SCROLL, middle(page), 1.0, 1.0);
        match linked {
            true => column![gutter(middle(top)), list].spacing(14).into(),
            false => list.into(),
        }
    }

    /// A file on its way to the library.
    fn importing(&self, look: Look) -> Option<Element<'_, Message>> {
        let import = self.import.as_ref()?;
        let done = import.sent.as_ref().map_or(0.0, |sent| sent.part());
        let said = match done >= 1.0 {
            true => t!("server_import_checking", name = import.name),
            false => t!("server_import_sending", name = import.name),
        };
        // Pressed once.
        let cancel = import.cancel.as_ref().map(|_| Message::CancelImport);
        let head = row![
            words(said, appearance::TEXT, look.text).width(Fill),
            small(look, t!("cancel").into(), None, cancel)
        ]
        .spacing(12)
        .align_y(Center);
        let body = column![head, progress(look, done, Fill, 6.0)].spacing(8);
        Some(boxed_in(look, body))
    }

    /// What the server is doing now, or was asked to and hasn't confirmed.
    fn under_way(&self, look: Look) -> Option<Element<'_, Message>> {
        if let Some(starting) = &self.starting {
            let order = &starting.order;
            let app = self.app_name(&order.app_id, &starting.bundle);
            let device = self.device_name(&order.device_id);
            let doing = say::doing(order.action, &app, &device);
            let (said, ink) = match starting.phase {
                Phase::Sending => (t!("server_sending", doing = doing), look.text),
                Phase::Unsure(_) => (t!("server_unsure", doing = doing), look.amber_text),
                Phase::Quiet if order.action == Action::Export => {
                    (t!("server_quiet_export", doing = doing), look.amber_text)
                }
                Phase::Quiet => (
                    t!("server_quiet", doing = doing, device = device),
                    look.amber_text,
                ),
            };
            return Some(banner(look, said.into(), ink, None));
        }
        let job = self.operations().iter().find(|job| job.active())?;
        Some(banner(look, self.job_words(job), look.text, None))
    }

    fn job_words(&self, job: &Job) -> String {
        let app = self.app_name(&job.app_id, &job.bundle_id);
        let device = self.device_name(&job.device_id);
        let doing = say::doing(job.action, &app, &device);
        match job.status {
            Status::Queued => t!("server_queued", doing = doing).into(),
            Status::Running => format!("{doing}…"),
            _ => self.outcome(job),
        }
    }

    // ---- Linking

    fn linking(&self, look: Look) -> Element<'_, Message> {
        let form = &self.form;
        let mut body = Column::new().spacing(10);
        if let Some(busy) = self.busy {
            let said = match (busy, &form.asked) {
                (Busy::Linking, None) => t!("server_wait_link"),
                (Busy::Linking, Some(_)) => t!("server_wait_link_token"),
                _ => t!("server_looking"),
            };
            let cancel = small(look, t!("cancel").into(), None, Some(Message::Cancel));
            body = body
                .push(words(said, appearance::TEXT, look.text))
                .push(cancel);
        } else if let Some(origin) = &form.asked {
            let help = t!("server_owner_help", server = origin.host());
            let token = parts::text_field(look, "", &form.token.0)
                .secure(true)
                .on_input(|typed| Message::Token(typed.into()))
                .on_submit(Message::Next);
            let go = (!form.token.0.is_empty()).then_some(Message::Next);
            body = body
                .push(words(help, appearance::TEXT, look.text))
                .push(parts::labelled(
                    look,
                    t!("server_owner_token"),
                    left_to_right(field_ring(look, token)),
                ))
                .push(self.form_refusal(look))
                .push(
                    row![
                        small(look, t!("server_link").into(), Some(Symbol::Link), go),
                        small(
                            look,
                            t!("server_other_address").into(),
                            None,
                            Some(Message::OtherAddress)
                        ),
                    ]
                    .spacing(10)
                    .wrap(),
                );
        } else {
            let address = parts::text_field(look, "https://server.example", &form.address.0)
                .on_input(|typed| Message::Address(typed.into()))
                .on_submit(Message::Next);
            let go = (!form.address.0.trim().is_empty()).then_some(Message::Next);
            body = body
                .push(words(t!("server_link_help"), appearance::TEXT, look.text))
                .push(parts::labelled(
                    look,
                    t!("server_address"),
                    left_to_right(field_ring(look, address)),
                ))
                .push(self.form_refusal(look))
                .push(small(
                    look,
                    t!("server_continue").into(),
                    Some(Symbol::Link),
                    go,
                ));
        }
        headed(
            look,
            t!("server_link_this"),
            None,
            false,
            container(body).padding(in_group(12.0, 12.0)),
        )
    }

    fn form_refusal(&self, look: Look) -> Option<Element<'_, Message>> {
        let refusal = self.form.refusal.clone()?;
        Some(words(refusal, appearance::TEXT_HELP, look.red).into())
    }

    /// A saved link whose token isn't read: still reading, or refused, when it can at least be forgotten.
    fn unread(&self, look: Look) -> Element<'_, Message> {
        let said = match self.busy {
            Some(Busy::Unlinking) => t!("server_unlinking"),
            Some(_) => t!("server_reading"),
            None => {
                return boxed(
                    look,
                    t!("server_this_link").into(),
                    None,
                    vec![self.unlink_row(look)],
                );
            }
        };
        dim(look, said.into())
    }

    // ---- Installed

    fn installed(&self, look: Look) -> Element<'_, Message> {
        if self.fleet.is_none() {
            return self.loading(look);
        }
        let mut page = Column::new().spacing(14);
        let mut auto = false;
        for device in self.devices() {
            let held: Vec<_> = self
                .installations()
                .iter()
                .filter(|held| held.device_id == device.id)
                .collect();
            auto |= held.iter().any(|held| held.auto_refresh);
            let mut rows = Vec::new();
            if !device.ready {
                rows.push(dim(look, self.unready(device)));
            }
            if held.is_empty() && device.ready {
                rows.push(dim(look, t!("server_none_installed").into()));
            }
            rows.extend(held.iter().map(|held| self.held_row(look, held, true)));
            page = page.push(boxed(look, say::plain_name(&device.name), None, rows));
        }
        if self.devices().is_empty() {
            page = page.push(dim(look, t!("server_no_devices").into()));
        }
        let gone: Vec<_> = self
            .installations()
            .iter()
            .filter(|held| self.device(&held.device_id).is_none())
            .collect();
        if !gone.is_empty() {
            let rows = std::iter::once(dim(look, t!("server_gone_help").into()))
                .chain(gone.iter().map(|held| self.held_row(look, held, false)))
                .collect();
            page = page.push(boxed(look, t!("server_gone_device").into(), None, rows));
        }
        if auto {
            let once = parts::note(look, t!("server_one_refresher"));
            page = page.push(container(once).padding([0, 4]));
        }
        page.into()
    }

    fn unready(&self, device: &Device) -> String {
        let reason = device.reason.as_deref().unwrap_or_default();
        match crate::server::plain(reason, 300) {
            reason if reason.is_empty() => t!(
                "server_why_not_ready",
                device = say::plain_name(&device.name)
            )
            .into(),
            reason => reason,
        }
    }

    /// An app the server looks after: its version, how long it works, how its refreshes stand and what's wrong.
    fn held_row<'a>(
        &'a self,
        look: Look,
        held: &'a Installation,
        here: bool,
    ) -> Element<'a, Message> {
        let app = self.app(&held.app_id);
        let name = self.app_name(&held.app_id, &held.bundle_id);
        let lasting = !held.options.renewable();
        let mut lines = column![words(name, appearance::TEXT, look.text)]
            .spacing(2)
            .width(Fill);
        let small_print = |said: String, ink: Color| words(said, appearance::TEXT_HELP, ink);
        let (until, ink) = match held.expires_at {
            None => (String::new(), look.dim),
            Some(at) if at > Utc::now() => (
                t!("server_works_until", date = say::day(at)).into(),
                look.dim,
            ),
            Some(at) if lasting => (
                t!("server_expired_lasting", date = say::day(at)).into(),
                look.red,
            ),
            Some(at) => (t!("server_expired", date = say::day(at)).into(), look.red),
        };
        let about = [app.map(say::version).unwrap_or_default(), until];
        let about: Vec<_> = about.into_iter().filter(|part| !part.is_empty()).collect();
        if !about.is_empty() {
            lines = lines.push(small_print(about.join(" · "), ink));
        }
        if here {
            lines = lines.push(small_print(self.refreshing(held), look.dim));
        }
        // What went wrong last, unless something was asked for since.
        let last = self.last(&held.bundle_id, &held.device_id);
        let trouble = match last {
            Some(last) if last.active() => None,
            Some(last) if last.status != Status::Succeeded => Some(self.outcome(last)),
            _ => held
                .attention
                .as_deref()
                .filter(|code| !code.is_empty())
                .map(|code| say::advice(Some(code), true, self.is_admin())),
        };
        if let Some(trouble) = trouble.filter(|_| here) {
            lines = lines.push(small_print(trouble, look.amber_text));
        }

        let key = (held.app_id.clone(), held.device_id.clone());
        let open = self.menu.as_ref() == Some(&key);
        let toggle = (!self.waits() && self.problem.is_none())
            .then(|| Message::Menu((!open).then(|| key.clone())));
        let more = small(look, String::new(), Some(Symbol::More), toggle);
        let more = popover(
            ringed(open, look, appearance::RADIUS_SMALL, more),
            open.then(|| self.held_menu(look, held, here)),
            Align::Right,
            MENU_GAP_NEAR,
            Message::Menu(None),
        );
        app_row(look, self.icon(&held.app_id), lines, Some(more))
    }

    /// How an app's own refreshing stands.
    fn refreshing(&self, held: &Installation) -> String {
        let ready = self.device(&held.device_id).is_some_and(|d| d.ready);
        let attention = held.attention.as_deref().is_some_and(|a| !a.is_empty());
        match (held.auto_refresh, held.next_refresh_at) {
            _ if !held.options.renewable() => t!("server_lasting"),
            (false, _) => t!("server_auto_off"),
            (true, _) if !ready => t!("server_auto_waits"),
            (true, Some(at)) if attention => t!("server_auto_retry", date = say::when(at)),
            (true, None) if attention => t!("server_auto_stuck"),
            (true, Some(at)) => t!("server_next_refresh", date = say::when(at)),
            (true, None) => t!("server_auto_on"),
        }
        .into()
    }

    fn held_menu(&self, look: Look, held: &Installation, here: bool) -> Element<'static, Message> {
        let (app, device) = (held.app_id.clone(), held.device_id.clone());
        let item = |mark: Symbol, label: String, ink: Color, message: Message| {
            let inside = row![symbol(mark, 14.0, ink), words(label, appearance::TEXT, ink)]
                .spacing(8)
                .align_y(Center);
            menu_item(look, false, inside, message)
        };
        let mut rows = Vec::new();
        if here {
            let can = |action| self.why_not(action, &device).is_none();
            if held.options.renewable() && can(Action::Refresh) {
                rows.push(item(
                    Symbol::Refresh,
                    t!("server_refresh_now").into(),
                    look.text,
                    Message::Go(Action::Refresh, app.clone(), device.clone()),
                ));
            }
            // The newest in the library that fits, if that's another one.
            let newest = self
                .apps()
                .iter()
                .filter(|listed| listed.bundle_id == held.bundle_id)
                .filter(|listed| self.misfit(listed, &device).is_none())
                .min_by(|a, b| newest_first(a, b));
            if let Some(newest) = newest.filter(|n| n.id != held.app_id && can(Action::Update)) {
                rows.push(item(
                    Symbol::Import,
                    t!("server_update_to", version = say::version(newest)).into(),
                    look.text,
                    Message::Go(Action::Update, newest.id.clone(), device.clone()),
                ));
            }
            // The server turns this on only once a refresh has worked.
            let attention = held.attention.as_deref().is_some_and(|a| !a.is_empty());
            if held.options.renewable() && (held.auto_refresh || !attention) {
                let label = match held.auto_refresh {
                    true => t!("server_auto_turn_off"),
                    false => t!("server_auto_turn_on"),
                };
                let set = Message::AutoRefresh(app.clone(), device.clone(), !held.auto_refresh);
                rows.push(item(Symbol::Check, label.into(), look.text, set));
            }
            if !rows.is_empty() {
                rows.push(container(line(look)).padding([2, 6]).into());
            }
        }
        rows.push(item(
            Symbol::Minus,
            t!("server_stop").into(),
            look.red,
            Message::StopManaging(app, device),
        ));
        menu(look, MENU_W, rows)
    }

    // ---- Library

    fn library(&self, look: Look) -> Element<'_, Message> {
        let Some(fleet) = self.fleet.as_ref().filter(|fleet| fleet.apps.is_some()) else {
            return self.loading(look);
        };
        let admin = fleet.me.role == Role::Admin;
        let import = admin.then(|| {
            let press =
                (self.import.is_none() && self.problem.is_none()).then_some(Message::Import);
            small(
                look,
                t!("server_import").into(),
                Some(Symbol::Import),
                press,
            )
        });
        let mut rows: Vec<Element<'_, Message>> = groups(self.apps())
            .iter()
            .map(|group| {
                let app = group.apps[0];
                let several = say::platforms_differ(&group.newest);
                let mut about: Vec<String> = match several {
                    true => group.newest.iter().map(|a| say::copy(a, true)).collect(),
                    false => vec![say::version(app)],
                };
                if group.apps.len() > group.newest.len() {
                    about.push(t!("server_versions", count = group.apps.len()).into());
                }
                if !several {
                    about.push(sidelight_utils::size_text(app.size_bytes));
                }
                let stands = self.standing(group, admin);
                let lines = column![
                    words(say::plain_name(&app.name), appearance::TEXT, look.text),
                    words(about.join(" · "), appearance::TEXT_HELP, look.dim)
                ]
                .push(stands.map(|said| words(said, appearance::TEXT_HELP, look.dim)))
                .spacing(2)
                .width(Fill);
                let choose = (!self.devices().is_empty() && self.problem.is_none())
                    .then(|| Message::Choose(app.id.clone()));
                let install = small(look, t!("server_install").into(), None, choose);
                // Its versions are an admin's to change.
                let versions = admin.then(|| {
                    let open = manage::Message::Open(Area::App(app.bundle_id.clone()));
                    small(look, t!("manage_versions").into(), None, Some(open.into()))
                });
                let ends = row![].push(versions).push(install).spacing(8);
                app_row(
                    look,
                    self.group_icon(group, &app.id),
                    lines,
                    Some(ends.into()),
                )
            })
            .collect();
        if rows.is_empty() {
            let said = match admin {
                true => t!("server_library_empty"),
                false => t!("server_library_empty_user"),
            };
            rows.push(dim(look, said.into()));
        }
        boxed(look, t!("server_tab_library").into(), import, rows)
    }

    /// Which copy other clients get, for admins, and where the app is.
    fn standing(&self, group: &Group<'_>, admin: bool) -> Option<String> {
        let mut said = Vec::new();
        let chosen: Vec<&App> = group
            .apps
            .iter()
            .copied()
            .filter(|a| a.is_default)
            .collect();
        let several = say::platforms_differ(&group.apps);
        if admin && !chosen.is_empty() {
            let all = chosen.len() == group.newest.len()
                && group.newest.iter().all(|newest| newest.is_default);
            said.push(match all {
                true => t!("manage_default").into_owned(),
                false => {
                    let which: Vec<_> = chosen.iter().map(|a| say::copy(a, several)).collect();
                    t!("server_default_is", version = which.join(", ")).into()
                }
            });
        }
        let on: Vec<_> = self
            .devices()
            .iter()
            .filter(|device| {
                self.installations().iter().any(|held| {
                    held.device_id == device.id && group.apps.iter().any(|a| a.id == held.app_id)
                })
            })
            .map(|device| say::plain_name(&device.name))
            .collect();
        if !on.is_empty() {
            said.push(t!("server_on_devices", devices = on.join(", ")).into());
        }
        (!said.is_empty()).then(|| said.join(" · "))
    }

    // ---- Activity

    fn activity(&self, look: Look) -> Element<'_, Message> {
        if self.fleet.is_none() {
            return self.loading(look);
        }
        let mut jobs: Vec<&Job> = self.operations().iter().collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.created_at));
        let mut rows: Vec<Element<'_, Message>> = jobs
            .into_iter()
            .take(RECENT)
            .map(|job| self.job_row(look, job))
            .collect();
        if rows.is_empty() {
            rows.push(dim(look, t!("server_activity_empty").into()));
        }
        boxed(look, t!("server_tab_activity").into(), None, rows)
    }

    fn job_row<'a>(&'a self, look: Look, job: &Job) -> Element<'a, Message> {
        let (dot, ink) = match job.status {
            Status::Succeeded => (look.green, look.text),
            Status::Queued | Status::Running => (look.accent, look.text),
            Status::NeedsAttention | Status::Uncertain => (look.amber_dot, look.text),
        };
        let mut when = say::when(job.created_at);
        if job.automatic {
            when = format!("{when} · {}", t!("server_by_itself"));
        }
        let mut lines = column![
            words(self.job_words(job), appearance::TEXT, ink),
            words(when, appearance::TEXT_HELP, look.dim)
        ]
        .spacing(2)
        .width(Fill);
        if self.may_replace(job) {
            let press = self
                .why_not(Action::Install, &job.device_id)
                .is_none()
                .then(|| Message::Replace(job.id.clone()));
            let replace = small(look, t!("server_replace").into(), None, press);
            lines = lines.push(container(replace).padding(padding::top(6)));
        }
        let mark = container(iced::widget::Space::new())
            .width(7)
            .height(7)
            .style(move |_| container::Style {
                background: Some(dot.into()),
                border: iced::border::rounded(4),
                ..Default::default()
            });
        container(row![container(mark).padding(padding::top(6)), lines].spacing(10))
            .padding([8, 12])
            .into()
    }

    // ---- The link itself, and management

    fn link_tab(&self, look: Look) -> Element<'_, Message> {
        let value = |said: String| words(said, appearance::TEXT, look.text);
        let mut page = Column::new().spacing(14);
        if let Some(record) = &self.record {
            let mut rows = vec![setting(
                look,
                t!("server_link_server"),
                None,
                value(record.origin.text()),
            )];
            if let Some(fleet) = &self.fleet {
                let role = match fleet.me.role {
                    Role::Admin => t!("server_link_admin"),
                    Role::User => t!("server_link_user"),
                };
                let who = match &fleet.me.user {
                    None => t!("server_link_owner").into(),
                    Some(user) => {
                        let named = [&user.name, &user.email];
                        let named = named.into_iter().find(|name| !name.is_empty());
                        let named = named.map(|name| say::plain_name(name)).unwrap_or_default();
                        format!("{named} ({role})")
                    }
                };
                rows.push(setting(look, t!("server_link_as"), None, value(who)));
            }
            rows.push(setting(
                look,
                t!("server_link_name"),
                None,
                value(record.name.clone()),
            ));
            rows.push(setting(
                look,
                t!("server_link_until"),
                None,
                value(say::day(record.expires)),
            ));
            rows.push(self.unlink_row(look));
            page = page.push(boxed(look, t!("server_this_link").into(), None, rows));
        }
        if self.fleet.is_some() {
            page = page.push(self.device_list(look));
        }
        page.push(self.management(look)).into()
    }

    fn unlink_row(&self, look: Look) -> Element<'_, Message> {
        let press = self.busy.is_none().then_some(Message::Unlink);
        let label = match self.busy {
            Some(Busy::Unlinking) => t!("server_unlinking"),
            _ => t!("server_unlink"),
        };
        setting(
            look,
            t!("server_unlink"),
            Some(t!("server_unlink_help").into()),
            small(look, label.into(), None, press),
        )
    }

    fn device_list(&self, look: Look) -> Element<'_, Message> {
        let mut rows: Vec<Element<'_, Message>> = self
            .devices()
            .iter()
            .map(|device| {
                let open = manage::Message::Open(Area::Device(device.id.clone()));
                let open = small(look, t!("manage_open").into(), None, Some(open.into()));
                let end = row![symbol(kind(device), 16.0, look.dim), open]
                    .spacing(10)
                    .align_y(Center);
                let about = match device.ready {
                    true => (t!("server_device_ready").into(), look.dim),
                    false => (self.unready(device), look.amber_text),
                };
                setting_with(look, say::plain_name(&device.name), Some(about), end)
            })
            .collect();
        if rows.is_empty() {
            rows.push(dim(look, t!("server_no_devices").into()));
        }
        let add = self.unlocked().then(|| {
            let add = manage::Message::Open(Area::AddDevice);
            small(
                look,
                t!("manage_add_device").into(),
                Some(Symbol::Plus),
                Some(add.into()),
            )
        });
        boxed(look, t!("server_devices").into(), add, rows)
    }

    /// Management's lock, then `management_rows`.
    fn management(&self, look: Look) -> Element<'_, Message> {
        let held = self.linked.as_ref().and_then(|linked| linked.management());
        let unlocking = self.busy == Some(Busy::Unlocking);
        let row = match held {
            _ if unlocking && self.dialog.is_none() => setting(
                look,
                t!("server_wait_unlock"),
                None,
                small(look, t!("cancel").into(), None, Some(Message::Cancel)),
            ),
            Some(held) => setting(
                look,
                t!("server_management_until", time = say::clock(held.expires)),
                Some(t!("server_management_help").into()),
                small(look, t!("server_lock").into(), None, Some(Message::Lock)),
            ),
            None => {
                let press = self.busy.is_none().then_some(Message::Unlock);
                setting(
                    look,
                    t!("server_management_locked"),
                    Some(t!("server_management_help").into()),
                    small(look, t!("server_unlock").into(), None, press),
                )
            }
        };
        let rows = std::iter::once(row).chain(self.management_rows(look, held.is_some()));
        boxed(look, t!("server_management").into(), None, rows.collect())
    }

    /// The first look isn't back yet (nothing, once it failed: the line above says so).
    fn loading(&self, look: Look) -> Element<'_, Message> {
        match self.problem {
            Some(_) => Column::new().into(),
            None => dim(look, t!("server_loading").into()),
        }
    }

    // ---- The box over the page

    pub fn view_dialog(&self, look: Look) -> Option<Element<'_, Message>> {
        Some(match self.dialog.as_ref()? {
            Dialog::Install(chosen) => self.install_box(look, chosen),
            Dialog::Question(question) => {
                let words =
                    container(box_words(look, question.body.clone())).padding(padding::right(10));
                let words = iced::widget::scrollable(words)
                    .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
                let body = column![
                    box_title(Symbol::Alert, look.amber_dot, question.title.clone()),
                    container(words)
                        .max_height(QUESTION_H)
                        .padding(indent(8.0, 16.0)),
                    choices(
                        look,
                        (t!("cancel").into(), Some(Message::CloseDialog)),
                        (question.yes.clone(), Some(Message::Yes)),
                    )
                ];
                over_window(look, body)
            }
            Dialog::Unlock(typed, refusal) => {
                let busy = self.busy == Some(Busy::Unlocking);
                let token = parts::text_field(look, "", &typed.0).secure(true);
                let token = match busy {
                    true => token,
                    false => token
                        .on_input(|typed| Message::Token(typed.into()))
                        .on_submit(Message::Unlock),
                };
                let said = match busy {
                    true => t!("server_wait_unlock_token"),
                    false => t!("server_unlock_body"),
                };
                let mut inside = column![
                    box_words(look, said.into()),
                    parts::labelled(
                        look,
                        t!("server_owner_token"),
                        left_to_right(field_ring(look, token)),
                    )
                ]
                .spacing(10);
                if let Some(refusal) = refusal {
                    inside = inside.push(parts::help(refusal.clone(), look.red));
                }
                let go = (!busy && !typed.0.is_empty()).then_some(Message::Unlock);
                let body = column![
                    box_title(Symbol::Link, look.accent, t!("server_unlock_title").into()),
                    container(inside).padding(indent(8.0, 16.0)),
                    choices(
                        look,
                        (t!("cancel").into(), Some(Message::CloseDialog)),
                        (t!("server_unlock").into(), go),
                    )
                ];
                over_window(look, body)
            }
        })
    }

    fn install_box<'a>(&'a self, look: Look, chosen: &'a InstallBox) -> Element<'a, Message> {
        let Some(app) = self.app(&chosen.app) else {
            // Taken out of the library meanwhile.
            let gone = box_words(look, t!("server_code_ipa_mismatch").into());
            let close = small(look, t!("cancel").into(), None, Some(Message::CloseDialog));
            return over_window(look, column![gone, close].spacing(12));
        };
        let device = chosen.device.as_deref().unwrap_or_default();
        let action = self.action_for(app, device);
        let mut inside = Column::new().spacing(10);

        let versions = group_of(self.apps(), &app.id).map(|group| group.apps);
        let versions = versions.unwrap_or_default();
        let several = say::platforms_differ(&versions);
        if versions.len() > 1 {
            let rows: Vec<_> = versions
                .iter()
                .map(|listed| {
                    menu_row(
                        look,
                        say::copy(listed, several),
                        None,
                        listed.id == app.id,
                        Message::Version(listed.id.clone()),
                    )
                })
                .collect();
            let list = move || {
                let list = iced::widget::scrollable(Column::from_iter(rows).spacing(2))
                    .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
                let list = container(list).max_height(DEVICES_H * 1.5);
                menu(look, 230.0, [list.into()])
            };
            let field = parts::select(
                look,
                chosen.versions,
                say::copy(app, several),
                Fill,
                Message::Versions(!chosen.versions),
                Message::Versions(false),
                list,
            );
            inside = inside.push(parts::labelled(look, t!("server_version"), field));
        }

        let devices = self.devices().iter().map(|device| {
            let on = chosen.device.as_ref() == Some(&device.id);
            let name = row![
                symbol(kind(device), 16.0, look.dim),
                words(say::plain_name(&device.name), appearance::TEXT, look.text).width(Fill),
            ]
            .push(on.then(|| symbol(Symbol::Check, 14.0, look.accent)))
            .spacing(8)
            .align_y(Center);
            menu_item(look, on, name, Message::On(device.id.clone()))
        });
        let devices = iced::widget::scrollable(Column::from_iter(devices).spacing(2))
            .style(move |_, status| style::scroll(look, status, 1.0, 1.0));
        inside = inside.push(parts::labelled(
            look,
            t!("server_install_on"),
            container(devices).max_height(DEVICES_H),
        ));

        let print = |said: String, ink: Color| words(said, appearance::TEXT_HELP, ink);
        let options = self.options_for(app, device);
        match action {
            Action::Install => {
                if options.renewable() {
                    let help = match chosen.auto {
                        true => {
                            format!("{} {}", t!("server_auto_help"), t!("server_one_refresher"))
                        }
                        false => t!("server_auto_help_off").into(),
                    };
                    let auto = row![
                        words(t!("server_auto_refresh"), appearance::TEXT, look.text).width(Fill),
                        switch(look, chosen.auto, Message::Auto)
                    ]
                    .align_y(Center);
                    inside = inside.push(column![auto, print(help, look.dim)].spacing(4));
                } else {
                    inside = inside.push(print(t!("server_lasting").into(), look.dim));
                }
            }
            Action::Update => {
                let held = self.installation(&app.bundle_id, device);
                let old = held
                    .and_then(|held| self.app(&held.app_id))
                    .map_or_else(|| t!("server_installed_version").into(), say::version);
                let said = t!("server_action_update", version = old);
                inside = inside.push(print(said.into(), look.dim));
            }
            _ => inside = inside.push(print(t!("server_action_refresh").into(), look.dim)),
        }
        inside = inside.push(self.options_row(look, app, device));
        // A copy that isn't signed with an Apple Account can't be refreshed in place.
        let lasting = action == Action::Refresh
            && self
                .installation(&app.bundle_id, device)
                .is_some_and(|held| !held.options.renewable());
        let why = match lasting {
            true => Some(t!("server_lasting").into()),
            false => {
                let misfit = self.misfit(app, device);
                let misfit = misfit.filter(|_| action != Action::Refresh);
                misfit.or_else(|| self.why_not(action, device))
            }
        };
        let go = why
            .is_none()
            .then(|| Message::Install(chosen.no, action, app.id.clone(), device.to_owned()));
        if let Some(why) = why {
            inside = inside.push(print(why, look.amber_text));
        }
        let label = match action {
            Action::Update => t!("server_update"),
            Action::Refresh => t!("server_refresh"),
            _ => t!("server_install"),
        };
        let title = t!("server_install_title", app = say::plain_name(&app.name));
        let body = column![
            box_title(Symbol::Import, look.accent, title.into()),
            container(inside).padding(padding::top(12).bottom(16)),
            choices(
                look,
                (t!("cancel").into(), Some(Message::CloseDialog)),
                (label.into(), go),
            )
        ];
        over_window(look, body)
    }
}

fn kind(device: &Device) -> Symbol {
    match device.platform {
        Platform::Tv => Symbol::Tv,
        Platform::Phone => Symbol::Phone,
    }
}

/// The page's tabs, the chosen one raised.
fn tabs(look: Look, on: Tab) -> Element<'static, Message> {
    let tab = |which: Tab, name: String| {
        let chosen = which == on;
        let font = if chosen { INTER_SEMIBOLD } else { INTER_MEDIUM };
        button(container(text(name).size(appearance::TEXT).font(font)).center(Fill))
            .width(Fill)
            .height(28)
            .padding(0)
            .style(move |_, status| style::segment(look, chosen, status))
            .on_press(Message::Tab(which))
    };
    container(
        row![
            tab(Tab::Installed, t!("server_tab_installed").into()),
            tab(Tab::Library, t!("server_tab_library").into()),
            tab(Tab::Activity, t!("server_tab_activity").into()),
            tab(Tab::Link, t!("server_tab_link").into()),
        ]
        .spacing(2),
    )
    .padding(3)
    .style(move |_| style::segments(look))
    .into()
}

/// A group of rows with lines between, under its heading.
pub(super) fn boxed<'a>(
    look: Look,
    title: String,
    control: Option<Element<'a, Message>>,
    rows: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut body = Column::new();
    for (i, part) in rows.into_iter().enumerate() {
        if i > 0 {
            body = body.push(line(look));
        }
        body = body.push(part);
    }
    headed(look, title, control, false, body)
}

pub(super) fn boxed_in<'a>(
    look: Look,
    body: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(body)
        .padding([10, 12])
        .width(Fill)
        .style(move |_| style::group(look))
        .into()
}

/// A line across the page's top, with its button.
pub(super) fn banner<'a>(
    look: Look,
    said: String,
    ink: Color,
    control: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let said = words(said, appearance::TEXT_HELP, ink).width(Fill);
    boxed_in(look, row![said].push(control).spacing(12).align_y(Center))
}

/// A dim line across a group, or the page.
pub(super) fn dim(look: Look, said: String) -> Element<'static, Message> {
    container(words(said, appearance::TEXT_HELP, look.dim))
        .padding([10, 12])
        .width(Fill)
        .into()
}

fn app_row<'a>(
    look: Look,
    icon: Option<iced::widget::image::Handle>,
    lines: Column<'a, Message>,
    control: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let icon = super::super::package::icon_picture(look, icon, ICON, 1.0);
    container(row![icon, lines].push(control).spacing(12).align_y(Center))
        .padding([8, 12])
        .into()
}
