//! The signing options of an install, and of a signed file (sidelight-web's options.js). They change the signed copy;
//! the one in the library stays as it is.
//!
//! A draft belongs to one version on one device, and lasts until the app is there. Only an admin sees what uses the
//! server's files or its key. While management is locked the rest still works, and nothing chosen is lost.
use std::collections::{BTreeSet, HashMap};

use iced::widget::column;

use super::super::asking::InstallBox;
use super::files::asset_name;
use super::*;
use crate::server::api::{Action, App, Options, Order, Platform, Status};
use crate::server::manage::{Asset, Kind};
use crate::server::plain;

/// The most tweaks the server puts into an app.
const TWEAKS: usize = 32;
/// The most letters of a name.
const NAME: usize = 60;
/// The choosers' menus, and how tall before they scroll.
const MENU: iced::Size = iced::Size::new(300.0, 200.0);

/// A switch: the server's name for it, ours in the locale files, and whether an Apple TV has any use for it.
pub(super) struct Flag {
    pub(super) key: &'static str,
    words: &'static str,
    helped: bool,
    on_tv: bool,
}

const fn flag(key: &'static str, words: &'static str, helped: bool, on_tv: bool) -> Flag {
    Flag {
        key,
        words,
        helped,
        on_tv,
    }
}

const STRIP: &str = "stripAddons";
const SINGLE: &str = "singleProfile";
const SHARE: &str = "shareKey";
pub(super) const FLAGS: [Flag; 9] = [
    flag(STRIP, "strip", true, true),
    flag(SINGLE, "single", true, true),
    flag("olderVersions", "older", true, true),
    flag("fileSharing", "sharing", true, true),
    flag("gameMode", "game", false, false),
    flag("proMotion", "promotion", false, false),
    flag("ipadFullScreen", "full", false, false),
    flag("liquidGlass", "glass", true, true),
    flag("ellekit", "ellekit", true, true),
];

impl Flag {
    pub(super) fn name(&self) -> String {
        t!(format!("manage_options_{}", self.words)).into()
    }

    pub(super) fn help(&self) -> Option<String> {
        self.helped
            .then(|| t!(format!("manage_options_{}_help", self.words)).into())
    }
}

/// What the app is signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    Account,
    /// One of the server's certificates.
    Certificate(String),
    AdHoc,
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Signed,
    Entitlements,
    Icon,
}

#[derive(Debug, Clone)]
pub enum Act {
    /// From the install box: a version, and the device it goes to.
    Edit(String, String),
    /// The same for a signed file.
    Export(String, String),
    Read,
    Listed(u64, Result<Vec<Asset>, Error>),
    Menu(Option<Menu>),
    How(How),
    Name(String),
    Identifier(String),
    Version(String),
    Flag(&'static str, bool),
    /// An add-on, by its folder.
    Addon(String),
    Tweak(String),
    Entitlements(String),
    Icon(String),
    Apply,
}

#[derive(Debug, Clone)]
struct Editing {
    app: String,
    device: String,
    export: bool,
    /// What the install box had chosen, for when it's back.
    auto: bool,
    how: How,
    name: String,
    identifier: String,
    version: String,
    flags: BTreeSet<&'static str>,
    removed: BTreeSet<String>,
    /// In the order they go in.
    tweaks: Vec<String>,
    entitlements: String,
    icon: String,
    open: Option<Menu>,
    problem: Option<String>,
}

#[derive(Default)]
pub struct State {
    /// By device and version. An empty one is a choice too: it drops what a failed try had.
    drafts: HashMap<(String, String), Options>,
    editing: Option<Editing>,
    /// The signing files. Their names are needed after the screen closes too.
    files: Option<Vec<Asset>>,
    reading: Option<Wait>,
    problem: Option<String>,
}

impl State {
    pub(super) fn leave(&mut self) {
        (self.editing, self.reading, self.problem) = (None, None, None);
    }

    fn file(&self, id: &str) -> Option<&Asset> {
        self.files.iter().flatten().find(|file| file.id == id)
    }

    /// Management ran out. What was chosen waits for it to be unlocked again.
    pub(super) fn pause(&mut self) {
        (self.reading, self.problem) = (None, None);
    }

    /// Management was locked: options that use the server's files or key go whole, so that no install goes out with half
    /// of what was chosen. Whether there were any.
    pub(super) fn end(&mut self) -> bool {
        let before = self.drafts.len();
        self.drafts.retain(|_, draft| !draft.for_admins());
        self.files = None;
        self.drafts.len() < before
    }

    /// Nothing of the server's files or its key stays chosen.
    pub(super) fn no_longer_admin(&mut self) {
        (self.files, self.reading, self.problem) = (None, None, None);
        for draft in self.drafts.values_mut() {
            draft.drop_admins();
        }
    }

    pub(super) fn made_up(&mut self, files: Vec<Asset>) {
        self.files = Some(files);
    }

    #[cfg(test)]
    pub(super) fn draft(&self, device: &str, app: &str) -> Option<&Options> {
        self.drafts.get(&(device.to_owned(), app.to_owned()))
    }

    #[cfg(test)]
    pub(super) fn problem(&self) -> Option<&str> {
        self.editing.as_ref()?.problem.as_deref()
    }
}

/// Only these apps sign others with the server's certificate. The server checks again.
fn signs_apps(app: &App) -> bool {
    let known = format!("{} {}", app.bundle_id, app.name).to_lowercase();
    ["sidestore", "altstore", "livecontainer"]
        .iter()
        .any(|name| known.contains(name))
}

/// An add-on's folder as it's shown. A character that turns the reading direction could make one read as another.
fn seen(folder: &str) -> String {
    let turns = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    folder.replace(turns, "\u{fffd}")
}

/// What an add-on is, and its name without the ending.
fn addon(folder: &str) -> (String, String) {
    let kind = match folder.split('/').next() {
        Some("Watch") => t!("manage_options_watch"),
        Some("AppClips") => t!("manage_options_clip"),
        _ => t!("manage_options_extension"),
    };
    let name = seen(folder.rsplit('/').next().unwrap_or(folder));
    let bare = name
        .rsplit_once('.')
        .filter(|(_, end)| end.eq_ignore_ascii_case("appex") || end.eq_ignore_ascii_case("app"));
    (
        kind.into(),
        bare.map_or(name.clone(), |(bare, _)| bare.to_owned()),
    )
}

impl Editing {
    fn new(app: &App, device: &str, export: bool, auto: bool, saved: &Options) -> Self {
        let text = |key| saved.text(key).to_owned();
        let how = match (saved.text("signing"), saved.text("certificateId")) {
            ("keep", _) => How::Keep,
            ("adhoc", _) if export => How::AdHoc,
            (_, "") => How::Account,
            (_, id) => How::Certificate(id.to_owned()),
        };
        let flags = FLAGS.iter().map(|flag| flag.key).chain([SHARE]);
        let folders = app.addons.iter().flatten();
        let gone = saved.list("removedAddons");
        Self {
            app: app.id.clone(),
            device: device.to_owned(),
            export,
            auto,
            how,
            name: text("name"),
            identifier: text("identifier"),
            version: text("version"),
            flags: flags.filter(|key| saved.on(key)).collect(),
            // The server takes only folders it lists for this version.
            removed: folders
                .filter(|folder| gone.contains(&folder.as_str()))
                .cloned()
                .collect(),
            tweaks: saved
                .list("tweaks")
                .into_iter()
                .map(str::to_owned)
                .collect(),
            entitlements: text("entitlementsId"),
            icon: text("iconId"),
            open: None,
            problem: None,
        }
    }

    fn on(&self, key: &str) -> bool {
        self.flags.contains(key)
    }

    /// Entitlements of one's own go into the main app's one profile, which an ad hoc signature hasn't got.
    fn takes_entitlements(&self) -> bool {
        self.on(SINGLE) && self.how != How::AdHoc
    }

    /// What goes to the server, or what's wrong with what was typed. A switch that can't be seen or used isn't sent.
    fn options(&self, app: &App, tv: bool, admin: bool) -> Result<Options, String> {
        let mut options = Options::default();
        match &self.how {
            How::Keep if admin => {
                options.set("signing", "keep");
                return Ok(options);
            }
            How::AdHoc if admin && self.export => options.set("signing", "adhoc"),
            How::Certificate(id) if admin => options.set("certificateId", id.as_str()),
            _ => {}
        }
        let name = self.name.trim();
        if name.chars().count() > NAME || name.chars().any(char::is_control) {
            return Err(t!("manage_options_name_bad", count = NAME).into());
        }
        let identifier = self.identifier.trim();
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        if identifier.len() > 255 || !identifier.chars().all(fits) {
            return Err(t!("manage_options_identifier_bad").into());
        }
        let version = self.version.trim();
        if version.len() > 64 || !version.chars().all(|c| c.is_ascii_graphic()) {
            return Err(t!("manage_options_version_bad").into());
        }
        if admin && self.tweaks.len() > TWEAKS {
            return Err(t!("manage_options_tweaks_many", count = TWEAKS).into());
        }
        for (key, typed) in [
            ("name", name),
            ("identifier", identifier),
            ("version", version),
        ] {
            if !typed.is_empty() {
                options.set(key, typed);
            }
        }
        for flag in FLAGS.iter().filter(|flag| flag.on_tv || !tv) {
            if self.on(flag.key) {
                options.set(flag.key, true);
            }
        }
        if !self.on(STRIP) && !self.removed.is_empty() {
            let removed: Vec<_> = self.removed.iter().cloned().collect();
            options.set("removedAddons", removed);
        }
        if admin {
            if self.on(SHARE) && self.how == How::Account && signs_apps(app) {
                options.set(SHARE, true);
            }
            if self.takes_entitlements() && !self.entitlements.is_empty() {
                options.set("entitlementsId", self.entitlements.as_str());
            }
            if !self.icon.is_empty() {
                options.set("iconId", self.icon.as_str());
            }
            if !self.tweaks.is_empty() {
                options.set("tweaks", self.tweaks.clone());
            }
        }
        Ok(options)
    }
}

impl Server {
    /// The options chosen here for an install that hasn't been sent yet, or that didn't go through.
    pub(in super::super) fn drafted(&self, app: &str, device: &str) -> Option<&Options> {
        let key = (device.to_owned(), app.to_owned());
        self.manage.options.drafts.get(&key)
    }

    /// Once an app is there, the server's own record of its options counts.
    pub(in super::super) fn settle_drafts(&mut self) {
        let mut drafts = std::mem::take(&mut self.manage.options.drafts);
        drafts.retain(|(device, app), _| {
            self.app(app)
                .is_none_or(|app| self.installation(&app.bundle_id, device).is_none())
        });
        self.manage.options.drafts = drafts;
    }

    fn file_words(&self, id: &str) -> String {
        if !self.is_admin() {
            return t!("manage_options_admins_file").into();
        }
        match self.manage.options.file(id) {
            Some(file) => asset_name(file),
            None if self.manage.options.files.is_some() => t!("manage_options_file_gone").into(),
            None => t!("manage_options_some_file").into(),
        }
    }

    /// The options on one line, or nothing for none.
    pub(in super::super) fn summary(&self, options: &Options) -> String {
        let mut said: Vec<String> = Vec::new();
        let mut say = |words: std::borrow::Cow<'_, str>| said.push(words.into_owned());
        let text = |key: &str| Some(options.text(key)).filter(|text| !text.is_empty());
        if let Some(name) = text("name") {
            say(t!("manage_options_said_name", name = plain(name, NAME)));
        }
        if let Some(id) = text("identifier") {
            say(t!(
                "manage_options_said_identifier",
                identifier = plain(id, 255)
            ));
        }
        if let Some(version) = text("version") {
            say(t!(
                "manage_options_said_version",
                version = plain(version, 64)
            ));
        }
        match options.text("signing") {
            "keep" => say(t!("manage_options_said_keep")),
            "adhoc" => say(t!("manage_options_said_adhoc")),
            _ => {}
        }
        if let Some(id) = text("certificateId") {
            say(t!(
                "manage_options_said_certificate",
                file = self.file_words(id)
            ));
        }
        if options.shares_key() {
            say(t!("manage_options_said_share"));
        }
        let removed = options.list("removedAddons");
        if !removed.is_empty() {
            let mut names: Vec<_> = removed.iter().take(3).map(|one| seen(one)).collect();
            if removed.len() > 3 {
                names.push(t!("manage_options_and_more", count = removed.len() - 3).into());
            }
            say(t!("manage_options_said_removed", names = names.join(", ")));
        }
        for flag in FLAGS.iter().filter(|flag| options.on(flag.key)) {
            say(flag.name().into());
        }
        let tweaks = options.list("tweaks");
        if !tweaks.is_empty() {
            let names: Vec<_> = tweaks.iter().map(|id| self.file_words(id)).collect();
            say(t!("manage_options_said_tweaks", files = names.join(", ")));
        }
        if let Some(id) = text("entitlementsId") {
            say(t!(
                "manage_options_said_entitlements",
                file = self.file_words(id)
            ));
        }
        if let Some(id) = text("iconId") {
            say(t!("manage_options_said_icon", file = self.file_words(id)));
        }
        said.join(" · ")
    }

    /// The signing files to choose from, for an admin whose management is unlocked.
    pub(super) fn read_option_files(&mut self) -> Tasks {
        if !self.is_admin() {
            return Task::none();
        }
        let job = self.job(
            Access::Management,
            |linked| async move { ask::assets(&linked).await },
            Act::Listed,
        );
        let Some((wait, task)) = job else {
            return Task::none();
        };
        let state = &mut self.manage.options;
        (state.reading, state.problem) = (Some(wait), None);
        task
    }

    fn edit_options(&mut self, app: &str, device: &str, export: bool) -> Tasks {
        let Some(app) = self.app(app).cloned() else {
            return Task::none();
        };
        let auto = !matches!(&self.dialog, Some(Dialog::Install(chosen)) if !chosen.auto);
        // An uncertain install has to be sent again as it was.
        if !export && self.recovering(&app, device) {
            return Task::none();
        }
        let saved = match export {
            true => self
                .last_export(&app.id, device)
                .map(|job| job.options.clone()),
            false => Some(self.options_for(&app, device)),
        };
        let saved = saved.unwrap_or_default();
        self.leave_area();
        (self.dialog, self.note, self.menu) = (None, None, None);
        self.tab = Tab::Library;
        self.manage.at = Some(Area::Options);
        self.manage.options.editing = Some(Editing::new(&app, device, export, auto, &saved));
        Task::batch([self.read_area(), to_top()])
    }

    /// Closes the options, and goes back to where they were opened from.
    pub(super) fn close_options(&mut self) -> Tasks {
        let Some(editing) = self.manage.options.editing.take() else {
            return Task::none();
        };
        self.leave_area();
        if editing.export {
            return self.open_versions(&editing.app);
        }
        self.boxes += 1;
        self.dialog = Some(Dialog::Install(InstallBox {
            no: self.boxes,
            app: editing.app,
            versions: false,
            device: Some(editing.device),
            auto: editing.auto,
        }));
        to_top()
    }

    fn open_versions(&mut self, app: &str) -> Tasks {
        let Some(app) = self.app(app) else {
            return to_top();
        };
        let area = Area::App(app.bundle_id.clone());
        self.leave_area();
        self.tab = Tab::Library;
        self.manage.at = Some(area);
        Task::batch([self.read_area(), to_top()])
    }

    /// An order for a signed file is about to go out: what became of it shows with the app's versions.
    pub(in super::super) fn follow_export(&mut self, order: &Order) -> Tasks {
        match order.action {
            Action::Export => self.open_versions(&order.app_id),
            _ => Task::none(),
        }
    }

    pub(super) fn on_options(&mut self, act: Act) -> Tasks {
        match &act {
            Act::Edit(app, device) => return self.edit_options(app, device, false),
            Act::Export(app, device) => return self.edit_options(app, device, true),
            Act::Read => return self.read_option_files(),
            Act::Apply => return self.apply_options(),
            Act::Listed(id, _) if !answers(&mut self.manage.options.reading, *id) => {
                return Task::none();
            }
            _ => {}
        }
        if let Act::Listed(_, list) = act {
            match self.heard(list) {
                Ok(list) => self.manage.options.files = Some(list),
                Err(error) => self.manage.options.problem = Some(self.why(&error, |_| None)),
            }
            return Task::none();
        }
        let Some(editing) = &mut self.manage.options.editing else {
            return Task::none();
        };
        editing.problem = None;
        editing.open = None;
        match act {
            Act::Menu(open) => editing.open = open,
            Act::How(how) => editing.how = how,
            Act::Name(typed) => editing.name = typed,
            Act::Identifier(typed) => editing.identifier = typed,
            Act::Version(typed) => editing.version = typed,
            Act::Flag(key, true) => _ = editing.flags.insert(key),
            Act::Flag(key, false) => _ = editing.flags.remove(key),
            Act::Addon(folder) => {
                if !editing.removed.remove(&folder) {
                    editing.removed.insert(folder);
                }
            }
            Act::Tweak(id) => match editing.tweaks.iter().position(|one| *one == id) {
                Some(at) => _ = editing.tweaks.remove(at),
                None => editing.tweaks.push(id),
            },
            Act::Entitlements(id) => editing.entitlements = id,
            Act::Icon(id) => editing.icon = id,
            _ => {}
        }
        Task::none()
    }

    fn apply_options(&mut self) -> Tasks {
        let Some(editing) = self.manage.options.editing.clone() else {
            return Task::none();
        };
        let (Some(app), Some(device)) = (self.app(&editing.app), self.device(&editing.device))
        else {
            return Task::none();
        };
        let options = match editing.options(app, device.platform == Platform::Tv, self.is_admin()) {
            Ok(options) => options,
            Err(problem) => {
                if let Some(editing) = &mut self.manage.options.editing {
                    editing.problem = Some(problem);
                }
                return Task::none();
            }
        };
        if !editing.export {
            let key = (editing.device, editing.app);
            self.manage.options.drafts.insert(key, options);
            return self.close_options();
        }
        if !self.unlocked() || self.why_no_export(app, &editing.device).is_some() {
            return Task::none();
        }
        let mut order = Order::new(Action::Export, &editing.device, &editing.app);
        order.confirm_share_key = options.shares_key();
        order.options = options;
        if !order.confirm_share_key {
            return self.send_unlocked(order);
        }
        self.dialog = Some(Dialog::Question(Question {
            title: t!("server_share_title", app = say::plain_name(&app.name)).into(),
            body: t!("server_share_body").into(),
            yes: t!("server_share_yes").into(),
            then: Then::Send(order),
        }));
        Task::none()
    }

    /// The last install of this version there may have worked. Only the same request can settle it.
    pub(in super::super) fn recovering(&self, app: &App, device: &str) -> bool {
        self.last(&app.bundle_id, device).is_some_and(|last| {
            last.app_id == app.id
                && last.action == Action::Install
                && last.status == Status::Uncertain
        })
    }

    /// The install box's way to the options, or the ones that are settled already.
    pub(in super::super) fn options_row(
        &self,
        look: Look,
        app: &App,
        device: &str,
    ) -> Option<Element<'static, super::super::Message>> {
        let settled = |label: String, options: &Options| {
            let said = self.summary(options);
            (!said.is_empty()).then(|| fine(format!("{label} · {said}"), look.dim))
        };
        if let Some(held) = self.installation(&app.bundle_id, device) {
            return settled(t!("manage_options_saved").into(), &held.options);
        }
        let options = self.options_for(app, device);
        if self.recovering(app, device) {
            return settled(t!("manage_options_retry").into(), &options);
        }
        self.device(device)?;
        let said = Some(self.summary(&options)).filter(|said| !said.is_empty());
        let said = said.unwrap_or_else(|| t!("manage_options_none").into());
        let edit = Act::Edit(app.id.clone(), device.to_owned());
        let names = column![
            words(t!("manage_options_install"), appearance::TEXT, look.text),
            words(said, appearance::TEXT_HELP, look.dim)
        ]
        .spacing(1)
        .width(Fill);
        let change = small(
            look,
            t!("manage_options_change").into(),
            None,
            (!self.waits()).then(|| edit.into()),
        );
        Some(row![names, change].spacing(12).align_y(Center).into())
    }

    // ---- The screen

    pub(super) fn options_title(&self) -> String {
        match &self.manage.options.editing {
            Some(editing) if editing.export => t!("manage_export_title").into(),
            _ => t!("manage_options_install").into(),
        }
    }

    /// Whether the whole screen needs management. For an install only the signing files do, and they say so themselves.
    pub(super) fn options_locked(&self) -> bool {
        let editing = self.manage.options.editing.as_ref();
        editing.is_some_and(|editing| editing.export)
    }

    pub(super) fn view_options(&self, look: Look) -> Element<'_, super::super::Message> {
        let state = &self.manage.options;
        let found = state.editing.as_ref().and_then(|editing| {
            let app = self.app(&editing.app)?;
            Some((editing, app, self.device(&editing.device)?))
        });
        let Some((editing, app, device)) = found else {
            return dim(look, t!("manage_library_not_found").into());
        };
        let tv = device.platform == Platform::Tv;
        let admin = self.is_admin();
        let (name, on) = (say::plain_name(&app.name), say::plain_name(&device.name));
        let intro = match editing.export {
            true => t!("manage_export_intro", app = name, device = on),
            false => t!("manage_options_intro", app = name, device = on),
        };
        let mut page = column![fine(intro, look.dim)].spacing(14);
        if admin {
            page = page.push(self.view_signed(look, editing));
        }
        if editing.how != How::Keep || !admin {
            page = page.push(typed_fields(look, editing, app));
            page = page.push(self.view_switches(look, editing, app, tv, admin));
            if !editing.on(STRIP) {
                page = page.push(view_addons(look, editing, app));
            }
            if admin {
                page = page.push(self.view_files_used(look, editing));
            }
        }
        page = page.push(
            editing
                .problem
                .clone()
                .map(|problem| fine(problem, look.red)),
        );
        let (label, why) = match editing.export {
            true => (
                t!("manage_export_sign"),
                self.why_no_export(app, &device.id),
            ),
            false => (t!("manage_options_apply"), None),
        };
        let go = match editing.export {
            true => self.may(why.is_none(), Act::Apply),
            false => Some(Act::Apply.into()),
        };
        let buttons = row![
            small(look, label.into(), None, go),
            small(look, t!("cancel").into(), None, Some(Message::Back.into())),
        ];
        page.push(why.map(|why| fine(why, look.amber_text)))
            .push(buttons.spacing(8))
            .into()
    }

    /// Who signs. The server's certificates are listed once management is unlocked.
    fn view_signed<'a>(
        &'a self,
        look: Look,
        editing: &'a Editing,
    ) -> Element<'a, super::super::Message> {
        let account = || t!("manage_options_account").to_string();
        let keep = || t!("manage_options_keep").to_string();
        let adhoc = || t!("manage_options_adhoc").to_string();
        let chosen = match &editing.how {
            How::Account => account(),
            How::Keep => keep(),
            How::AdHoc => adhoc(),
            How::Certificate(id) => self.file_words(id),
        };
        let mut choices = vec![(account(), Some(How::Account))];
        choices.extend(
            self.choices(Kind::Certificate, &chosen_id(&editing.how))
                .into_iter()
                .map(|(name, id)| (name, id.map(How::Certificate))),
        );
        if editing.export {
            choices.push((adhoc(), Some(How::AdHoc)));
        }
        choices.push((keep(), Some(How::Keep)));
        let choices = choices
            .into_iter()
            .map(|(name, how)| {
                let on = how.as_ref() == Some(&editing.how);
                (name, on, how.map(|how| Act::How(how).into()))
            })
            .collect();
        let effect = match &editing.how {
            How::Account => None,
            How::Keep => Some(t!("manage_options_keep_help")),
            How::AdHoc => Some(t!("manage_options_adhoc_help")),
            How::Certificate(_) => Some(t!("manage_options_certificate_help")),
        };
        let mut parts = vec![chooser(look, editing.open, Menu::Signed, chosen, choices)];
        parts.extend(effect.map(|effect| fine(effect, look.dim)));
        // An export says it's locked at the top.
        if !editing.export && !self.unlocked() {
            parts.push(fine(t!("manage_options_locked"), look.amber_text));
            let unlock = self.busy.is_none().then_some(super::super::Message::Unlock);
            parts.push(small(look, t!("server_unlock").into(), None, unlock));
        }
        let state = &self.manage.options;
        if state.reading.is_some() && state.files.is_none() {
            parts.push(fine(t!("server_loading"), look.dim));
        }
        if let Some(problem) = &state.problem {
            parts.push(fine(problem.clone(), look.red));
            let again = small(
                look,
                t!("server_try_again").into(),
                None,
                self.may(true, Act::Read),
            );
            parts.push(again);
        }
        form(look, t!("manage_options_signed").into(), parts)
    }

    /// The server's files of a kind, with the chosen one even when it's gone, so it isn't dropped without a word. An
    /// expired one can't be chosen anew.
    fn choices(&self, kind: Kind, chosen: &str) -> Vec<(String, Option<String>)> {
        let state = &self.manage.options;
        let files = state.files.iter().flatten();
        let mut choices: Vec<_> = files
            .filter(|file| file.kind == kind)
            .map(|file| {
                let past = file.expires_at.is_some_and(|at| at <= Utc::now());
                let name = match past {
                    true => t!("manage_options_expired", file = asset_name(file)).into(),
                    false => asset_name(file),
                };
                let may = !past || file.id == chosen;
                (name, may.then(|| file.id.clone()))
            })
            .collect();
        if !chosen.is_empty() && state.file(chosen).is_none() {
            choices.push((self.file_words(chosen), Some(chosen.to_owned())));
        }
        choices
    }

    fn view_switches<'a>(
        &'a self,
        look: Look,
        editing: &'a Editing,
        app: &App,
        tv: bool,
        admin: bool,
    ) -> Element<'a, super::super::Message> {
        let mut rows: Vec<Element<'a, super::super::Message>> = FLAGS
            .iter()
            .filter(|flag| flag.on_tv || !tv)
            .map(|flag| {
                let on = appearance::switch(look, editing.on(flag.key), move |on| {
                    Act::Flag(flag.key, on).into()
                });
                setting(look, flag.name(), flag.help(), on)
            })
            .collect();
        if admin && signs_apps(app) {
            let on = match editing.how {
                How::Account => {
                    appearance::switch(look, editing.on(SHARE), |on| Act::Flag(SHARE, on).into())
                }
                _ => appearance::switch_unavailable(look),
            };
            let help = t!("manage_options_share_help").into();
            rows.push(setting(look, t!("manage_options_share"), Some(help), on));
        }
        boxed(look, t!("manage_options_changes").into(), None, rows)
    }

    /// An icon, entitlements and tweaks from the server's signing files.
    fn view_files_used<'a>(
        &'a self,
        look: Look,
        editing: &'a Editing,
    ) -> Element<'a, super::super::Message> {
        let one = |menu, kind, chosen: &str, none: String, act: fn(String) -> Act| {
            let shown = match chosen {
                "" => none.clone(),
                id => self.file_words(id),
            };
            let mut choices: Choices =
                vec![(none, chosen.is_empty(), Some(act(String::new()).into()))];
            for (name, id) in self.choices(kind, chosen) {
                let on = id.as_deref() == Some(chosen);
                choices.push((name, on, id.map(|id| act(id).into())));
            }
            chooser(look, editing.open, menu, shown, choices)
        };
        let icon = one(
            Menu::Icon,
            Kind::Icon,
            &editing.icon,
            t!("manage_options_own_icon").into(),
            Act::Icon,
        );
        let mut parts = vec![parts::labelled(look, t!("manage_options_icon"), icon).into()];
        let entitlements = match editing.takes_entitlements() {
            true => one(
                Menu::Entitlements,
                Kind::Entitlements,
                &editing.entitlements,
                t!("manage_options_own_entitlements").into(),
                Act::Entitlements,
            ),
            false => fine(
                t!("manage_options_entitlements_help", switch = FLAGS[1].name()),
                look.dim,
            ),
        };
        let name = t!("manage_options_entitlements");
        parts.push(parts::labelled(look, name, entitlements).into());

        let mut known = self.choices(Kind::Tweak, "");
        for id in &editing.tweaks {
            if self.manage.options.file(id).is_none() {
                known.push((self.file_words(id), Some(id.clone())));
            }
        }
        let about = match (known.is_empty(), self.manage.options.files.is_some()) {
            (false, _) => t!("manage_options_tweaks_help"),
            (true, true) => t!("manage_options_tweaks_none"),
            (true, false) => t!("manage_options_tweaks_unread"),
        };
        let rows = known.into_iter().filter_map(|(name, id)| {
            let id = id?;
            let place = editing.tweaks.iter().position(|one| *one == id);
            let place = place.map(|at| match editing.tweaks.len() {
                1 => t!("manage_options_tweak_added").into(),
                _ => t!("manage_options_tweak_place", place = at + 1).into(),
            });
            let on = place.is_some();
            Some(pick(look, name, place, on, Act::Tweak(id)))
        });
        let rows = Column::from_iter(rows).spacing(2);
        let tweaks = column![fine(about, look.dim), rows].spacing(6);
        parts.push(parts::labelled(look, t!("manage_options_tweaks"), tweaks).into());
        form(look, t!("manage_options_files").into(), parts)
    }
}

fn chosen_id(how: &How) -> String {
    match how {
        How::Certificate(id) => id.clone(),
        _ => String::new(),
    }
}

/// Each choice's name, whether it's the one, and what choosing it says. Without that it can only be read.
type Choices = Vec<(String, bool, Option<super::super::Message>)>;

fn chooser(
    look: Look,
    open: Option<Menu>,
    menu: Menu,
    chosen: String,
    choices: Choices,
) -> Element<'static, super::super::Message> {
    let open = open == Some(menu);
    let list = move || {
        let rows = choices
            .into_iter()
            .map(|(name, on, message)| match message {
                Some(message) => parts::menu_row(look, name, None, on, message),
                None => container(words(name, appearance::TEXT, look.dim))
                    .padding([8, 9])
                    .into(),
            });
        let rows = iced::widget::scrollable(Column::from_iter(rows).spacing(2))
            .style(move |_, status| appearance::style::scroll(look, status, 1.0, 1.0));
        let rows = container(rows).max_height(MENU.height);
        parts::menu(look, MENU.width, [rows.into()])
    };
    parts::select(
        look,
        open,
        chosen,
        Fill,
        Act::Menu((!open).then_some(menu)).into(),
        Act::Menu(None).into(),
        list,
    )
}

fn typed_fields<'a>(
    look: Look,
    editing: &'a Editing,
    app: &'a App,
) -> Element<'a, super::super::Message> {
    let one = |name: String,
               hint: &str,
               value: &'a str,
               typed: fn(String) -> super::super::Message,
               help: String| {
        let field = field(look, name, hint, value, false, Some(typed), None);
        column![field, fine(help, look.dim)].spacing(4).into()
    };
    let parts = vec![
        one(
            t!("manage_options_name").into(),
            &plain(&app.name, NAME),
            &editing.name,
            |typed| Act::Name(typed).into(),
            t!("manage_options_name_help").into(),
        ),
        one(
            t!("manage_options_identifier").into(),
            &plain(&app.bundle_id, 255),
            &editing.identifier,
            |typed| Act::Identifier(typed).into(),
            t!("manage_options_identifier_help").into(),
        ),
        one(
            t!("manage_options_version").into(),
            &plain(&app.version, 64),
            &editing.version,
            |typed| Act::Version(typed).into(),
            t!("manage_options_version_help").into(),
        ),
    ];
    form(look, t!("manage_options_about").into(), parts)
}

/// One tick for each add-on to keep.
fn view_addons<'a>(
    look: Look,
    editing: &'a Editing,
    app: &'a App,
) -> Element<'a, super::super::Message> {
    let about = match app.addons.as_deref() {
        None => t!("manage_options_addons_unknown"),
        Some([]) => t!("manage_options_addons_none"),
        Some(_) => t!("manage_options_addons_help"),
    };
    let rows = app.addons.iter().flatten().map(|folder| {
        let (kind, name) = addon(folder);
        let help = format!("{kind} · {}", seen(folder));
        let on = !editing.removed.contains(folder);
        pick(look, name, Some(help), on, Act::Addon(folder.clone()))
    });
    let rows = Column::from_iter(rows).spacing(2);
    let mut parts = vec![fine(about, look.dim)];
    if app.addons.as_ref().is_some_and(|all| !all.is_empty()) {
        parts.push(rows.into());
    }
    form(look, t!("manage_options_addons").into(), parts)
}
