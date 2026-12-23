//! The install screen: the app's own view first, then More options with every option in groups; the
//! label between them swaps the two (`motion.rs`).
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use iced::Alignment::{Center, End};
use iced::Length::Fill;
use iced::widget::text::LineHeight;
use iced::widget::{Column, button, column, container, hover, image, row, stack, text, text_input};
use iced::{Border, Color, Element, Radians, Rotation, Shadow, Task, Vector, padding};
use rust_i18n::t;
use sidelight_store::RefreshDevice;
use sidelight_utils::addons::{APP_CLIP, Addon, WATCH};
use sidelight_utils::own_certificate::Refusal;
use sidelight_utils::{Package, PlistInfoTrait, SignerInstallMode, SignerMode, SignerOptions};

use super::github_link::{FollowSetup, Origin};
use crate::app_updates::follow::Following;
use sidelight_utils::installs::Kept;
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

use super::parts::{
    group, gutter, headed, help, in_group, labelled, line, lined, main_button, menu, menu_item,
    menu_row, note, page_list, select, setting, setting_with, small, text_field, words,
};
use crate::appearance::{
    self, Align, GAP, INTER_SEMIBOLD, Look, MENU_GAP_NEAR, Symbol, nudge, popover, ringed, shift,
    standby, style, switch, symbol, symbol_stroke, tick,
};
use crate::motion::{self, Direction, Parts};
use crate::picker::{self, Choose};

/// More options' list, snapped back to its top each time it opens.
pub const OPTIONS: &str = "install-options";
const MENU_W: f32 = 250.0;

#[derive(Debug, Clone)]
pub enum Message {
    /// What is typed for the app's name, bundle ID and version.
    Name(String),
    /// None for the ID it gets anyway.
    BundleId(Option<String>),
    Version(String),
    /// A tick box or switch changed.
    Set(Flag, bool),
    Signing(SignerMode),
    Mode(SignerInstallMode),
    /// A file dialog for one kind of file, and what was picked in it.
    Pick(Pick),
    Picked(Pick, Vec<PathBuf>),
    /// A tweak or bundle taken off the list, by its place in it.
    Remove(usize),
    /// An add-on ticked or unticked, by its place in the app's list; and all of them at once.
    Addon(usize),
    AllAddons,
    ClearIcon,
    ClearEntitlements,
    MoreOptions,
    Frame(Instant),
    Menu(Option<Choice>),
    /// The Sign with row's button with nothing to sign with: the sign-in window.
    ChangeAccount,
    /// Sign with's menu: an Apple ID by its email, a certificate by its fingerprint, or a way to add either.
    PickAppleId(String),
    PickCertificate(String),
    AddCertificate,
    AddAppleId,
    /// The device's ID, for whoever makes the profile.
    CopyId,
    /// Updates from GitHub switched on or off.
    FollowGitHub(bool),
    Back,
    RequestInstallation,
}

/// The options turned on and off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flag {
    OlderVersions,
    FileSharing,
    IpadFullscreen,
    GameMode,
    ProMotion,
    OneProfile,
    LiquidGlass,
    ElleKit,
    AutoRefresh,
}

/// The kinds of file the page asks for.
#[derive(Debug, Clone, Copy)]
pub enum Pick {
    Tweaks,
    Bundles,
    Icon,
    Entitlements,
}

/// The two choices drawn as a field with a menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Mode,
    Signing,
    SignWith,
}

/// The install page's "Sign with" row, as the window works it out (install_flow.rs).
#[derive(Clone, Debug, Default)]
pub struct SignWithRow {
    /// The Apple ID's email or the certificate's name; empty when nothing signs.
    pub shown: String,
    /// With a certificate chosen.
    pub certificate: Option<CertificateRow>,
    /// Its menu's rows: the Apple IDs, then the certificates.
    pub choices: Vec<MenuChoice>,
    /// The bundle ID the app gets when none is typed; none when it keeps its own.
    pub app_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CertificateRow {
    /// When apps signed with it stop opening.
    pub until: SystemTime,
    /// Why it can't sign for this device and app.
    pub refusal: Option<Refusal>,
    /// A one-app profile's ID, when the app gets another.
    pub profile_id: Option<String>,
    /// The device as the device menu names it.
    pub device: String,
}

impl SignWithRow {
    /// The bundle ID `app` gets when none is typed.
    fn id_of(&self, app: &Package) -> Option<String> {
        self.app_id.clone().or_else(|| app.get_bundle_identifier())
    }
}

#[derive(Clone, Debug)]
pub struct MenuChoice {
    pub name: String,
    pub help: String,
    pub chosen: bool,
    pub pick: Message,
}

/// The views swapping: `t` seconds in, as of the last frame; `from`, the scroll handle's strength when a close began.
#[derive(Debug, Clone, Copy)]
struct Moving {
    direction: Direction,
    start: Instant,
    t: f32,
    from: f32,
}

struct LastOn {
    name: String,
    apple_tv: bool,
}

pub struct PackageScreen {
    pub selected_package: Option<Package>,
    pub options: SignerOptions,
    /// The app's own icon, and the picture chosen in its place, each in the iOS shape.
    own_icon: Option<image::Handle>,
    chosen_icon: Option<image::Handle>,
    /// More options is open (or opening).
    advanced: bool,
    transition: Option<Moving>,
    menu: Option<Choice>,
    /// Auto Refresh switched by hand: it no longer follows the chosen device.
    refresh_touched: bool,
    /// The app is on the chosen device's Auto Refresh list: the device's name, if it's the last app there.
    last_on: Option<LastOn>,
    /// Updates from GitHub, for an app from a GitHub link or one followed on the chosen device.
    pub github: Option<GitHubRow>,
    /// The device the row was looked up for (`github_for`).
    github_device: Option<Option<String>>,
    /// What's kept of the chosen device's apps, to show the ID and date an install would give; none until read.
    pub installs: Option<Vec<Kept>>,
    /// SideStore's first install by its own button: the finished page lists what's left on the phone.
    pub phone_steps: Option<super::sidestore::PhoneSteps>,
}

/// The row Updates from GitHub: what it follows and whether it will.
#[derive(Debug, Clone)]
pub struct GitHubRow {
    /// From the Install from GitHub box; `None` for an app followed already.
    pub setup: Option<FollowSetup>,
    /// Under the row's name: the page, and the file when it's known; or the app and its source's host.
    pub said: String,
    /// The source's name, for an app from a source.
    pub source: Option<String>,
    pub on: bool,
}

impl PackageScreen {
    pub fn new(app: Option<Package>, options: SignerOptions) -> Self {
        let own_icon = app
            .as_ref()
            .and_then(|app| app.app_icon_data.as_deref())
            .and_then(icon_handle_from_bytes);
        let chosen_icon = options.custom_icon.as_deref().and_then(icon_from_file);
        Self {
            selected_package: app,
            options,
            own_icon,
            chosen_icon,
            advanced: false,
            transition: None,
            menu: None,
            refresh_touched: false,
            last_on: None,
            github: None,
            github_device: None,
            installs: None,
            phone_steps: None,
        }
    }

    /// The row for an app downloaded by the Install from GitHub box: on.
    pub fn github_from(&mut self, setup: FollowSetup) {
        let (said, source) = match &setup.from {
            Origin::Page(page) => (format!("{} · {}", page.path(), setup.file_name), None),
            Origin::Source { url, name, .. } => {
                let app = self.selected_package.as_ref().and_then(|p| p.get_name());
                let host = super::link_source::host(url);
                (
                    format!("{} · {host}", app.unwrap_or_default()),
                    Some(name.clone()),
                )
            }
        };
        self.github = Some(GitHubRow {
            setup: Some(setup),
            said,
            source,
            on: true,
        });
    }

    /// Whether the row needs looking up for the chosen device `udid`.
    pub fn github_stale(&self, udid: Option<&str>) -> bool {
        self.github_device.as_ref().map(Option::as_deref) != Some(udid)
    }

    /// The row for a dropped app already followed on the chosen device `udid`, from the followed list.
    pub fn github_for(&mut self, list: &sidelight_store::AppUpdates, udid: Option<&str>) {
        self.github_device = Some(udid.map(str::to_owned));
        self.installs = None;
        if self.github.as_ref().is_some_and(|row| row.setup.is_some()) {
            return;
        }
        let id = self
            .selected_package
            .as_ref()
            .and_then(|p| p.get_bundle_identifier());
        let followed = udid.zip(id).and_then(|(udid, id)| list.find(udid, &id));
        self.github = followed.map(|app| GitHubRow {
            setup: None,
            said: match app.source.is_empty() {
                true => app.page.clone(),
                false => format!("{} · {}", app.name, super::link_source::host(&app.source)),
            },
            source: (!app.source.is_empty()).then(|| app.source_name.clone()),
            on: true,
        });
    }

    /// What installing to a device does to the app's updates from GitHub.
    pub fn following(&self) -> Option<Following> {
        let row = self.github.as_ref()?;
        match (&row.setup, row.on) {
            (Some(setup), true) => Some(Following::Start(setup.clone())),
            (Some(_), false) => None,
            (None, true) => Some(Following::Keep),
            (None, false) => Some(Following::Stop),
        }
    }

    /// Auto Refresh starts as `RefreshDevice::on_list` says for the chosen device, until switched by hand.
    pub fn follow(&mut self, device: Option<&RefreshDevice>) {
        let id = self
            .selected_package
            .as_ref()
            .and_then(|p| p.get_bundle_identifier());
        let on_list = device.zip(id).and_then(|(d, id)| d.on_list(&id));
        let set_up = |d: &&RefreshDevice| on_list == Some(true) && !crate::remote::too_old(d);
        self.last_on = device.filter(set_up).map(|d| LastOn {
            name: d.shown_name().to_string(),
            apple_tv: d.apple_tv,
        });
        if !self.refresh_touched {
            self.options.refresh = on_list.is_some();
        }
    }

    /// Switching Auto Refresh off for the device's last app on the list ends its set-up: said first.
    fn last_app_warning(&self) -> Option<String> {
        let last = self.last_on.as_ref().filter(|_| !self.options.refresh)?;
        let words = match last.apple_tv {
            true => t!("auto_refresh_last_app_tv", device = last.name),
            false => t!("auto_refresh_last_app", device = last.name),
        };
        Some(words.into())
    }

    /// Each part's opacity and offset now.
    fn parts(&self) -> Parts {
        match self.transition {
            Some(m) => motion::parts(m.direction, m.t),
            None => motion::rest(self.advanced),
        }
    }

    /// Frames are needed while the views swap.
    pub fn moving(&self) -> bool {
        self.transition.is_some()
    }

    fn swap(&mut self) -> Task<Message> {
        let now = Instant::now();
        if let Some(m) = self.transition
            && now.duration_since(m.start).as_secs_f32() < m.direction.len()
        {
            return Task::none();
        }
        // Closing while the handle still shows after opening: it fades from there, not from nothing.
        let from = if self.advanced {
            self.transition.map_or(0.0, |_| self.parts().hint)
        } else {
            1.0
        };
        self.advanced = !self.advanced;
        self.menu = None;
        let direction = if self.advanced {
            Direction::Open
        } else {
            Direction::Close
        };
        self.transition = Some(Moving {
            direction,
            start: now,
            t: 0.0,
            from,
        });
        if self.advanced {
            iced::widget::operation::snap_to(
                OPTIONS,
                iced::widget::operation::RelativeOffset::START,
            )
        } else {
            Task::none()
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Name(typed) => {
                self.options.custom_name = unless_own(typed, self.own(Package::get_name));
            }
            Message::BundleId(typed) => self.options.custom_identifier = typed,
            Message::Version(typed) => {
                self.options.custom_version = unless_own(typed, self.own(Package::get_version));
            }
            Message::Set(flag, on) => {
                self.refresh_touched |= flag == Flag::AutoRefresh;
                *self.flag(flag) = on;
            }
            Message::FollowGitHub(on) => {
                if let Some(row) = &mut self.github {
                    row.on = on;
                }
            }
            Message::Signing(mode) => {
                self.options.mode = mode;
                self.menu = None;
            }
            Message::Mode(mode) => {
                self.options.install_mode = mode;
                self.menu = None;
            }
            Message::Pick(kind) => {
                return Task::perform(pick(kind), move |files| Message::Picked(kind, files));
            }
            Message::Picked(kind, files) => self.picked(kind, files),
            Message::Remove(place) => {
                if let Some(tweaks) = &mut self.options.tweaks
                    && place < tweaks.len()
                {
                    tweaks.remove(place);
                }
            }
            Message::Addon(place) => {
                let folder = self.addons().get(place).map(|a| a.folder.clone());
                if let Some(folder) = folder {
                    let removed = &mut self.options.removed_addons;
                    match removed.iter().position(|f| *f == folder) {
                        Some(at) => drop(removed.remove(at)),
                        None => removed.push(folder),
                    }
                }
            }
            Message::AllAddons => {
                let all: Vec<String> = self.addons().iter().map(|a| a.folder.clone()).collect();
                let kept = all.iter().any(|f| !self.options.removed_addons.contains(f));
                self.options.removed_addons = if kept { all } else { Vec::new() };
            }
            Message::ClearIcon => {
                self.options.custom_icon = None;
                self.chosen_icon = None;
            }
            Message::ClearEntitlements => self.options.custom_entitlements = None,
            Message::MoreOptions => return self.swap(),
            Message::Frame(now) => {
                if let Some(m) = &mut self.transition {
                    m.t = super::preview::frame(now.duration_since(m.start).as_secs_f32());
                    if m.t >= m.direction.lasts() {
                        self.transition = None;
                    }
                }
            }
            Message::Menu(choice) => self.menu = choice,
            // The window answers these (install_flow.rs).
            Message::ChangeAccount | Message::Back | Message::RequestInstallation => {}
            Message::PickAppleId(_)
            | Message::PickCertificate(_)
            | Message::AddCertificate
            | Message::AddAppleId
            | Message::CopyId => self.menu = None,
        }
        Task::none()
    }

    /// The app's add-ons.
    fn addons(&self) -> &[Addon] {
        self.selected_package
            .as_ref()
            .map_or(&[], |package| package.addons.as_slice())
    }

    /// The app's own name, bundle ID or version, empty if it has none.
    fn own(&self, read: impl Fn(&Package) -> Option<String>) -> String {
        self.selected_package
            .as_ref()
            .and_then(read)
            .unwrap_or_default()
    }

    fn flag(&mut self, flag: Flag) -> &mut bool {
        let o = &mut self.options;
        match flag {
            Flag::OlderVersions => &mut o.features.support_minimum_os_version,
            Flag::FileSharing => &mut o.features.support_file_sharing,
            Flag::IpadFullscreen => &mut o.features.support_ipad_fullscreen,
            Flag::GameMode => &mut o.features.support_game_mode,
            Flag::ProMotion => &mut o.features.support_pro_motion,
            Flag::OneProfile => &mut o.embedding.single_profile,
            Flag::LiquidGlass => &mut o.features.support_liquid_glass,
            Flag::ElleKit => &mut o.features.support_ellekit,
            Flag::AutoRefresh => &mut o.refresh,
        }
    }

    /// Tweaks join the list; of folders, only a framework, bundle or app extension; an icon or entitlements
    /// file takes the place of any chosen before. A dialog closed with nothing picked changes nothing else.
    fn picked(&mut self, kind: Pick, files: Vec<PathBuf>) {
        match kind {
            Pick::Tweaks => self.options.tweaks.get_or_insert_default().extend(files),
            Pick::Bundles => {
                for file in files {
                    match is_bundle(&file) {
                        true => self.options.tweaks.get_or_insert_default().push(file),
                        false => crate::remote::notice(&cant_use(&file)),
                    }
                }
            }
            Pick::Icon => {
                if let Some(file) = files.into_iter().next() {
                    let Some(icon) = icon_from_file(&file) else {
                        return crate::remote::notice(&cant_use(&file));
                    };
                    self.chosen_icon = Some(icon);
                    self.options.custom_icon = Some(file);
                }
            }
            Pick::Entitlements => {
                if let Some(file) = files.into_iter().next() {
                    self.options.custom_entitlements = Some(file);
                }
            }
        }
    }

    /// The icon the app is shown and installed with.
    fn shown_icon(&self) -> Option<image::Handle> {
        self.chosen_icon.clone().or_else(|| self.own_icon.clone())
    }

    /// Your own certificate that can't sign for this device or app, which keeps Install greyed.
    pub fn blocked(&self, sign_with: &SignWithRow) -> bool {
        self.options.mode == SignerMode::Pem
            && sign_with
                .certificate
                .as_ref()
                .is_some_and(|c| c.refusal.is_some())
    }

    /// `sign_with`: what it signs with, as the window works it out.
    pub fn view<'a>(
        &'a self,
        look: Look,
        has_device: bool,
        sign_with: &SignWithRow,
    ) -> Element<'a, Message> {
        let Some(pkg) = &self.selected_package else {
            return column![
                text(t!("options_no_package"))
                    .size(appearance::TEXT_TITLE)
                    .color(look.text),
                text(t!("options_go_back_and_get_package")).color(look.dim),
            ]
            .spacing(appearance::INNER)
            .into();
        };
        let parts = self.parts();
        // Both views stay laid out, the hidden one faded to nothing, so neither has to be made in the middle of the motion.
        let basic = standby(
            !self.advanced,
            shift(
                parts.basic.1,
                gutter(self.basic(look, parts.basic.0, pkg, sign_with)),
            ),
        );
        let options = standby(self.advanced, self.options(look, parts, pkg, sign_with));
        let blocked = self.blocked(sign_with);
        column![
            stack![basic, options].width(Fill).height(Fill),
            gutter(more_label(look, parts)),
            gutter(self.buttons(look, has_device, blocked)),
        ]
        .spacing(GAP)
        .into()
    }

    /// The options the app is installed with: a field left empty keeps the app's own name, bundle ID or version, and a
    /// space pasted along with one isn't part of it.
    pub fn install_options(&self) -> SignerOptions {
        let mut options = self.options.clone();
        for field in [
            &mut options.custom_name,
            &mut options.custom_identifier,
            &mut options.custom_version,
        ] {
            let typed = field.take().map(|typed| typed.trim().to_owned());
            *field = typed.filter(|typed| !typed.is_empty());
        }
        options
    }

    /// The app's name and icon as they'll be installed, for the progress screen.
    pub fn face(&self) -> (String, Option<image::Handle>) {
        let name = self
            .install_options()
            .custom_name
            .or_else(|| self.selected_package.as_ref().and_then(|p| p.get_name()))
            .unwrap_or_default();
        (name, self.shown_icon())
    }

    /// The app's icon; clicked, it asks for another picture (or goes back to the app's own).
    fn icon(
        &self,
        look: Look,
        alpha: f32,
        size: f32,
        badge: f32,
        hang: Vector,
    ) -> Element<'static, Message> {
        let picture = icon_picture(look, self.shown_icon(), size, alpha);
        let pencil = container(symbol_stroke(Symbol::Pencil, 10.0, 2.2, look.text))
            .center(badge)
            .style(move |_| tile(look, badge / 2.0));
        let corner = container(nudge(hang, pencil))
            .align_right(size)
            .align_bottom(size);
        let message = match self.options.custom_icon {
            Some(_) => Message::ClearIcon,
            None => Message::Pick(Pick::Icon),
        };
        button(stack![picture, corner])
            .padding(0)
            .style(move |_, status| style::bare(look, status))
            .on_press(message)
            .into()
    }

    /// The basic view: the icon, the name, Auto Refresh (or Works until) and Sign with, in the middle of the page.
    fn basic<'a>(
        &'a self,
        look: Look,
        alpha: f32,
        pkg: &Package,
        sign_with: &SignWithRow,
    ) -> Element<'a, Message> {
        let look = look.fade(alpha);
        let [name, id, version] = self.fields(pkg, sign_with);
        let icon = icon_shadow(
            self.icon(look, alpha, 76.0, 24.0, Vector::new(6.0, 6.0)),
            76.0,
            0.22 * alpha,
        );
        let name_field = appearance::field_ring(
            look,
            text_input("", &name)
                .on_input(Message::Name)
                .size(15)
                .font(INTER_SEMIBOLD)
                .line_height(LineHeight::Absolute(18.0.into()))
                .align_x(Center)
                .padding([9, 11])
                .width(260)
                .style(move |_, status| style::field(look, status)),
        );
        let ident = column![
            container(icon).padding(padding::bottom(4)),
            name_field,
            words(format!("{id} · {version}"), appearance::TEXT_HELP, look.dim),
        ]
        .spacing(10)
        .align_x(Center);
        let refusal = sign_with
            .certificate
            .as_ref()
            .and_then(|c| Some((c.refusal.as_ref()?, c.device.as_str())));
        let first = match &sign_with.certificate {
            // It can't sign here, so no date to promise: the reason shows under Sign with instead.
            Some(_) if refusal.is_some() => None,
            Some(certificate) => {
                let (said, warns) = works_until(certificate.until, SystemTime::now());
                let ink = if warns { look.amber_text } else { look.text };
                let date = words(
                    crate::install::long_date(certificate.until),
                    appearance::TEXT,
                    ink,
                );
                let help_ink = if warns { look.amber_text } else { look.dim };
                Some(setting_with(
                    look,
                    t!("works_until"),
                    Some((said, help_ink)),
                    date,
                ))
            }
            None => Some(setting(
                look,
                t!("options_auto_refresh"),
                Some(t!("options_auto_refresh_help").into()),
                switch(look, self.options.refresh, |on| {
                    Message::Set(Flag::AutoRefresh, on)
                }),
            )),
        };
        let mut rows = Column::new();
        if let Some(first) = first {
            rows = rows.push(first).push(line(look));
        }
        if let Some(followed) = self.github_row(look) {
            rows = rows.push(followed).push(line(look));
        }
        rows = rows.push(self.sign_with_row(look, sign_with));
        if let Some((refusal, device)) = refusal {
            rows = rows
                .push(line(look))
                .push(refusal_view(look, refusal, device));
        }
        let rows = container(rows)
            .width(440)
            .padding(1)
            .style(move |_| style::group(look));
        let warning = self
            .last_app_warning()
            .filter(|_| sign_with.certificate.is_none()) // a certificate install shows Works until instead
            .map(|w| container(words(w, appearance::TEXT_HELP, look.amber_text)).width(440));
        container(column![ident, rows, warning].spacing(22).align_x(Center))
            .center(Fill)
            .into()
    }

    /// Updates from GitHub: the page (and file) under its name, and its switch. A test build shows it made up with
    /// SIDELIGHT_PREVIEW_GITHUB=row or =rowoff.
    fn github_row(&self, look: Look) -> Option<Element<'static, Message>> {
        let made_up = || {
            option_env!("SIDELIGHT_TEST_SWITCHES")?;
            let state = std::env::var("SIDELIGHT_PREVIEW_GITHUB").ok()?;
            let on = match state.as_str() {
                "row" | "source-row" => true,
                "rowoff" => false,
                _ => return None,
            };
            let (said, source) = match state.as_str() {
                "source-row" => (
                    "Pixel Arcade · apps.harbourlabs.dev".to_string(),
                    Some("Harbour Labs".to_string()),
                ),
                _ => ("example/PixelArcade · PixelArcade.ipa".to_string(), None),
            };
            Some(GitHubRow {
                setup: None,
                said,
                source,
                on,
            })
        };
        let row = self.github.clone().or_else(made_up)?;
        let named = match &row.source {
            Some(name) => t!("source_row", source = super::link_source::short_name(name)),
            None => t!("github_row"),
        };
        Some(setting(
            look,
            named,
            Some(row.said),
            switch(look, row.on, Message::FollowGitHub),
        ))
    }

    /// Sign with: the Apple ID or certificate, and Change with its menu; with nothing to sign with, Sign in.
    fn sign_with_row(&self, look: Look, sign_with: &SignWithRow) -> Element<'static, Message> {
        if sign_with.choices.is_empty() {
            let shown = words(t!("not_signed_in"), appearance::TEXT, look.dim);
            let sign_in = small(
                look,
                t!("sign_in").into(),
                None,
                Some(Message::ChangeAccount),
            );
            let who = row![shown, sign_in].spacing(10).align_y(Center);
            return setting(look, t!("sign_with"), None, who);
        }
        let (shown, ink) = match sign_with.shown.as_str() {
            "" => (t!("not_signed_in").to_string(), look.dim),
            name => (name.to_string(), look.text),
        };
        let open = self.menu == Some(Choice::SignWith);
        let toggle = Message::Menu((!open).then_some(Choice::SignWith));
        let change = small(look, t!("change").into(), None, Some(toggle));
        let change = popover(
            ringed(open, look, appearance::RADIUS_SMALL, change),
            open.then(|| sign_with_menu(look, &sign_with.choices)),
            Align::Right,
            MENU_GAP_NEAR,
            Message::Menu(None),
        );
        let who = row![words(shown, appearance::TEXT, ink), change]
            .spacing(10)
            .align_y(Center);
        setting(look, t!("sign_with"), None, who)
    }

    /// More options: every option, in two columns of groups that rise into place a row at a time.
    fn options(
        &self,
        look: Look,
        parts: Parts,
        pkg: &Package,
        sign_with: &SignWithRow,
    ) -> Element<'_, Message> {
        let certificate = sign_with.certificate.as_ref();
        let place = |k: usize, group: Element<'static, Message>| shift(parts.groups[k].1, group);
        let fade = |k: usize| look.fade(parts.groups[k].0);
        let general = self.general_group(fade(0));
        let top_right = match self.addons_group(fade(0)) {
            Some(addons) => column![addons, general].spacing(GAP).into(),
            None => general,
        };
        let left = column![
            place(
                0,
                self.app_group(fade(0), parts.groups[0].0, pkg, sign_with)
            ),
            place(1, self.entitlements_group(fade(1))),
            place(2, self.tweaks_group(fade(2))),
        ];
        let right = column![
            place(0, top_right),
            place(1, self.advanced_group(fade(1), certificate.is_some())),
            place(2, self.install_group(fade(2), certificate.is_some())),
        ];
        let columns = row![
            left.spacing(GAP).width(Fill),
            right.spacing(GAP).width(Fill)
        ]
        .spacing(GAP);
        let resting = parts.thumb * parts.hint * self.transition.map_or(0.0, |m| m.from);
        page_list(look, OPTIONS, columns, parts.thumb, resting).into()
    }

    /// The name, bundle ID and version the fields show: what was typed, else what the app gets.
    fn fields(&self, pkg: &Package, sign_with: &SignWithRow) -> [String; 3] {
        let o = &self.options;
        [
            (&o.custom_name, pkg.get_name()),
            (&o.custom_identifier, sign_with.id_of(pkg)),
            (&o.custom_version, pkg.get_version()),
        ]
        .map(|(typed, own)| typed.clone().or(own).unwrap_or_default())
    }

    /// A one-app profile's ID is a press away: notifications and some features work only with it.
    fn app_group(
        &self,
        look: Look,
        alpha: f32,
        pkg: &Package,
        sign_with: &SignWithRow,
    ) -> Element<'static, Message> {
        let [name, id, version] = self.fields(pkg, sign_with);
        let certificate = sign_with.certificate.as_ref();
        let use_profiles = certificate.and_then(|c| c.profile_id.clone()).map(|id| {
            let press = Some(Message::BundleId(Some(id)));
            small(look, t!("options_profile_id").into(), None, press)
        });
        let given = sign_with.id_of(pkg).unwrap_or_default();
        let typed = move |typed| Message::BundleId(unless_own(typed, given.clone()));
        let size = id_size(&id);
        let id = text_field(look, "", &id).on_input(typed).size(size);
        let identifier = column![appearance::field_ring(look, id)]
            .push(use_profiles)
            .spacing(6);
        let top = row![
            self.icon(look, alpha, 52.0, 20.0, Vector::new(5.0, 5.0)),
            labelled(look, t!("options_name"), field(look, name, Message::Name)),
        ]
        .spacing(10)
        .align_y(End)
        .padding(in_group(12.0, 0.0));
        let body = column![
            top,
            labelled(look, t!("options_identifier"), identifier).padding(in_group(8.0, 0.0)),
            labelled(
                look,
                t!("options_version"),
                field(look, version, Message::Version)
            )
            .padding(in_group(8.0, 12.0)),
        ];
        group(look, t!("options_app"), body)
    }

    fn entitlements_group(&self, look: Look) -> Element<'static, Message> {
        let on = self.options.embedding.single_profile;
        let file = self
            .options
            .custom_entitlements
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let shown = file
            .clone()
            .unwrap_or_else(|| t!("options_no_entitlements").into());
        let row = row![
            symbol(Symbol::File, 16.0, look.dim),
            words(
                shown,
                appearance::TEXT,
                if on && file.is_some() {
                    look.text
                } else {
                    look.dim
                }
            )
            .width(Fill),
            small(
                look,
                String::new(),
                Some(Symbol::Plus),
                on.then_some(Message::Pick(Pick::Entitlements))
            ),
            small(
                look,
                String::new(),
                Some(Symbol::Minus),
                (on && file.is_some()).then_some(Message::ClearEntitlements)
            ),
        ]
        .spacing(8)
        .align_y(Center)
        .padding(in_group(8.0, 0.0));
        let note =
            container(note(look, t!("options_entitlements_warn"))).padding(in_group(6.0, 10.0));
        group(look, t!("options_entitlements"), column![row, note])
    }

    /// The app's add-ons, each with a tick: the ticked ones are installed. None for an app without any.
    fn addons_group(&self, look: Look) -> Option<Element<'static, Message>> {
        let addons = self.addons();
        if addons.is_empty() {
            return None;
        }
        // "Keep exactly as it came" changes nothing in the app, so the list is shown but can't be changed.
        let free = self.options.mode != SignerMode::None;
        let removed = &self.options.removed_addons;
        // With nothing changed in the app, every add-on stays, whatever was chosen before.
        let kept = |a: &Addon| !free || !removed.contains(&a.folder);
        let (all_label, all_symbol) = match addons.iter().any(kept) {
            true => (t!("options_addons_remove_all"), Symbol::Minus),
            false => (t!("options_addons_keep_all"), Symbol::Plus),
        };
        let all = small(
            look,
            all_label.into(),
            Some(all_symbol),
            free.then_some(Message::AllAddons),
        );
        // Add-ons often carry the app's own name: when two read the same, the folder's name tells them apart.
        let shown = |a: &Addon| match addons.iter().filter(|b| b.name == a.name).count() > 1 {
            true => {
                let file = a.folder.rsplit('/').next().unwrap_or(&a.folder);
                format!(
                    "{} ({})",
                    a.name,
                    file.rsplit_once('.').map_or(file, |f| f.0)
                )
            }
            false => a.name.clone(),
        };
        let mut rows = Column::new();
        for (i, addon) in addons.iter().enumerate() {
            if i > 0 {
                rows = rows.push(line(look));
            }
            let ink = if free { look.text } else { look.dim };
            let kind =
                addon_kind(&addon.point).map(|kind| words(kind, appearance::TEXT_HELP, look.dim));
            let row = row![
                tick(look, kept(addon)),
                lined(words(shown(addon), appearance::TEXT, ink)),
                kind
            ]
            .spacing(9)
            .align_y(Center);
            rows = rows.push(
                button(row)
                    .width(Fill)
                    .padding([if i > 0 { 6.5 } else { 7.0 }, 12.0])
                    .style(move |_, status| style::bare(look, status))
                    .on_press_maybe(free.then_some(Message::Addon(i))),
            );
        }
        let note = container(note(look, t!("options_addons_note"))).padding(in_group(8.0, 10.0));
        let body = column![rows, line(look), note];
        Some(headed(look, t!("options_addons"), Some(all), false, body))
    }

    fn tweaks_group(&self, look: Look) -> Element<'static, Message> {
        let tweaks = self.options.tweaks.as_deref().unwrap_or_default();
        let mut body = Column::new();
        if tweaks.is_empty() {
            body = body
                .push(container(note(look, t!("options_no_tweaks"))).padding(in_group(10.0, 4.0)));
        }
        for (i, tweak) in tweaks.iter().enumerate() {
            let name = tweak
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            body = body.push(
                row![
                    symbol(Symbol::File, 16.0, look.dim),
                    lined(words(name, appearance::TEXT, look.text)),
                    small(
                        look,
                        String::new(),
                        Some(Symbol::Minus),
                        Some(Message::Remove(i))
                    ),
                ]
                .spacing(8)
                .align_y(Center)
                .padding(in_group(8.0, 0.0)),
            );
        }
        let add = row![
            small(
                look,
                t!("options_add_tweak").into(),
                Some(Symbol::Plus),
                Some(Message::Pick(Pick::Tweaks))
            ),
            small(
                look,
                t!("options_add_bundle").into(),
                Some(Symbol::Plus),
                Some(Message::Pick(Pick::Bundles))
            ),
        ]
        .spacing(8)
        .padding(in_group(8.0, 12.0))
        .wrap(); // the second goes below rather than break its words
        group(look, t!("options_tweaks"), body.push(add))
    }

    fn general_group(&self, look: Look) -> Element<'static, Message> {
        let f = &self.options.features;
        let ticks = [
            (
                t!("options_support_versions"),
                f.support_minimum_os_version,
                Flag::OlderVersions,
            ),
            (
                t!("options_file_sharing"),
                f.support_file_sharing,
                Flag::FileSharing,
            ),
            (
                t!("options_ipad_fullscreen"),
                f.support_ipad_fullscreen,
                Flag::IpadFullscreen,
            ),
            (t!("options_game_mode"), f.support_game_mode, Flag::GameMode),
            (
                t!("options_pro_motion"),
                f.support_pro_motion,
                Flag::ProMotion,
            ),
        ];
        let ticks = ticks.map(|(name, on, flag)| (name, on, Some(flag)));
        group(look, t!("options_general"), ticked(look, ticks))
    }

    /// `certificate`: your own certificate signs, so Auto Refresh is off and greyed (it renews only with Apple IDs).
    fn advanced_group(&self, look: Look, certificate: bool) -> Element<'static, Message> {
        let o = &self.options;
        let ticks = [
            (
                t!("options_register_main_bundle"),
                o.embedding.single_profile,
                Some(Flag::OneProfile),
            ),
            (
                t!("options_liquid_glass"),
                o.features.support_liquid_glass,
                Some(Flag::LiquidGlass),
            ),
            (
                t!("options_ellekit"),
                o.features.support_ellekit,
                Some(Flag::ElleKit),
            ),
            (
                t!("options_auto_refresh"),
                o.refresh && !certificate,
                (!certificate).then_some(Flag::AutoRefresh),
            ),
        ];
        group(look, t!("options_advanced"), ticked(look, ticks))
    }

    fn install_group(&self, look: Look, certificate: bool) -> Element<'static, Message> {
        let mode = |m: SignerInstallMode| match m {
            SignerInstallMode::Install => t!("install"),
            SignerInstallMode::Export => t!("export"),
        };
        let chosen_mode = self.options.install_mode;
        let modes = move || {
            [SignerInstallMode::Install, SignerInstallMode::Export].map(|m| {
                menu_row(
                    look,
                    mode(m).into(),
                    None,
                    m == chosen_mode,
                    Message::Mode(m),
                )
            })
        };
        let (signed, signed_help) = signing_label(certificate);
        let signings = [
            (SignerMode::Pem, signed.into(), signed_help.into()),
            (
                SignerMode::Adhoc,
                t!("signing_none"),
                t!("signing_none_help"),
            ),
            (
                SignerMode::None,
                t!("signing_keep"),
                t!("signing_keep_help"),
            ),
        ];
        let chosen_signing = self.options.mode;
        let signing_name = signings
            .iter()
            .find(|s| s.0 == chosen_signing)
            .map(|s| s.1.clone())
            .unwrap_or_default();
        let signings = move || {
            signings.map(|(m, name, help)| {
                menu_row(
                    look,
                    name.into(),
                    Some(help.into()),
                    m == chosen_signing,
                    Message::Signing(m),
                )
            })
        };
        let body = column![
            labelled(
                look,
                t!("options_mode"),
                self.select(look, Choice::Mode, mode(chosen_mode).into(), modes)
            )
            .padding(in_group(8.0, 0.0)),
            labelled(
                look,
                t!("options_signing"),
                self.select(look, Choice::Signing, signing_name.into(), signings)
            )
            .padding(in_group(8.0, 12.0)),
        ];
        group(look, t!("options_install_group"), body)
    }

    /// A field you choose from, its menu's rows made only while it is open.
    fn select<const N: usize>(
        &self,
        look: Look,
        choice: Choice,
        value: String,
        rows: impl FnOnce() -> [Element<'static, Message>; N],
    ) -> Element<'static, Message> {
        let open = self.menu == Some(choice);
        let toggle = Message::Menu((!open).then_some(choice));
        select(
            look,
            open,
            value,
            Fill,
            toggle,
            Message::Menu(None),
            move || menu(look, MENU_W, rows()),
        )
    }

    /// `blocked`: your own certificate can't sign for this device or app.
    fn buttons(&self, look: Look, has_device: bool, blocked: bool) -> Element<'static, Message> {
        let (ready, label, mark) = match self.options.install_mode {
            SignerInstallMode::Install => (has_device, t!("install"), Symbol::Import),
            SignerInstallMode::Export => (true, t!("export"), Symbol::Share),
        };
        let ready = ready && !blocked;
        let back = main_button(
            look,
            Symbol::Back,
            t!("back").into(),
            false,
            Some(Message::Back),
        );
        let install = main_button(
            look,
            mark,
            label.into(),
            true,
            ready.then_some(Message::RequestInstallation),
        );
        row![back.width(Fill), install.width(Fill)]
            .spacing(10)
            .into()
    }
}

/// Sign with's menu: the Apple IDs and certificates, the current one ticked, then a way to add either.
fn sign_with_menu(look: Look, choices: &[MenuChoice]) -> Element<'static, Message> {
    let add = |label: String, message: Message| {
        let inside = row![
            symbol(Symbol::Plus, 14.0, look.text),
            words(label, appearance::TEXT, look.text)
        ]
        .spacing(8)
        .align_y(Center);
        menu_item(look, false, inside, message)
    };
    let rows = choices.iter().map(|c| {
        menu_row(
            look,
            c.name.clone(),
            Some(c.help.clone()),
            c.chosen,
            c.pick.clone(),
        )
    });
    let adds = [
        container(line(look)).padding([2, 6]).into(),
        add(
            t!("sign_with_add_certificate").into(),
            Message::AddCertificate,
        ),
        add(t!("sign_with_add_apple_id").into(), Message::AddAppleId),
    ];
    menu(look, MENU_W, rows.chain(adds))
}

/// Why your own certificate can't sign here, in amber, with what to do (and Copy ID when it's the device's ID).
fn refusal_view(look: Look, refusal: &Refusal, device: &str) -> Element<'static, Message> {
    let (said, what_to_do, copy) = refusal_row(refusal, device);
    let said = column![
        words(said, appearance::TEXT, look.amber_text),
        help(what_to_do, look.dim),
    ]
    .spacing(2)
    .width(Fill);
    let copy = copy.then(|| {
        small(
            look,
            t!("sign_with_copy_id").into(),
            Some(Symbol::Copy),
            Some(Message::CopyId),
        )
    });
    let alert = container(symbol(Symbol::Alert, 15.0, look.amber_dot)).padding(padding::top(2));
    container(row![alert, said].push(copy).spacing(10).align_y(Center))
        .padding([9, 12])
        .into()
}

/// A refusal's line, what to do, and whether the device's ID helps.
fn refusal_row(refusal: &Refusal, device: &str) -> (String, String, bool) {
    let (said, what_to_do) = crate::install::refusal_words(refusal, device);
    (said, what_to_do, *refusal == Refusal::NotListed)
}

/// Works until's line: no refreshing needed, or how soon it runs out (amber) within a week.
fn works_until(until: SystemTime, now: SystemTime) -> (String, bool) {
    super::certificates::soon(until, now).map_or_else(
        || (t!("works_until_help").to_string(), false),
        |soon| (soon, true),
    )
}

/// More options' first signing choice: the Apple ID's, or your own certificate's.
fn signing_label(certificate: bool) -> (String, String) {
    let (name, help) = match certificate {
        true => (t!("signing_certificate"), t!("signing_certificate_help")),
        false => (t!("signing_apple_id"), t!("signing_apple_id_help")),
    };
    (name.into(), help.into())
}

/// What was typed, or nothing when it's what the app has anyway.
fn unless_own(typed: String, own: String) -> Option<String> {
    (typed != own).then_some(typed)
}

/// Said of a chosen file that isn't of the kind asked for.
pub(super) fn cant_use(file: &std::path::Path) -> String {
    let named = file.file_name().unwrap_or_default().to_string_lossy();
    t!("file_refused", file = named).into()
}

fn is_bundle(folder: &std::path::Path) -> bool {
    let kind = folder.extension().and_then(|e| e.to_str());
    kind.is_some_and(|kind| ["framework", "bundle", "appex"].contains(&kind))
}

/// The file dialog for one kind of file; nothing picked is an empty list.
async fn pick(kind: Pick) -> Vec<PathBuf> {
    let (what, title, only): (_, _, Option<(_, &[&str])>) = match kind {
        Pick::Tweaks => (
            Choose::Files,
            t!("dialog_tweaks"),
            Some((t!("filter_tweaks"), &["deb", "dylib"])),
        ),
        Pick::Bundles => (Choose::Folders, t!("dialog_bundles"), None),
        Pick::Icon => (
            Choose::File,
            t!("dialog_icon"),
            Some((t!("filter_images"), &["png", "jpg", "jpeg"])),
        ),
        Pick::Entitlements => (
            Choose::File,
            t!("dialog_entitlements"),
            Some((t!("filter_entitlements"), &["plist", "xml", "entitlements"])),
        ),
    };
    let shown = only.as_ref().map(|(name, kinds)| (name.as_ref(), *kinds));
    if let Some(picked) = picker::without_desktop(what, &title, shown, None).await {
        return picked;
    }
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some((name, kinds)) = only {
        dialog = dialog.add_filter(name, kinds);
    }
    match what {
        Choose::Files => dialog.pick_files().unwrap_or_default(),
        Choose::Folders => dialog.pick_folders().unwrap_or_default(),
        Choose::File | Choose::SaveAs => dialog.pick_file().into_iter().collect(),
    }
}

/// What an add-on is, from what it plugs into; none for a kind with no name here.
fn addon_kind(point: &str) -> Option<std::borrow::Cow<'static, str>> {
    Some(match point {
        "com.apple.widgetkit-extension" | "com.apple.widget-extension" => t!("addon_widget"),
        "com.apple.share-services" => t!("addon_share"),
        "com.apple.keyboard-service" => t!("addon_keyboard"),
        "com.apple.Safari.web-extension" | "com.apple.Safari.extension" => t!("addon_safari"),
        "com.apple.usernotifications.service" | "com.apple.usernotifications.content-extension" => {
            t!("addon_notifications")
        }
        "com.apple.intents-service" | "com.apple.intents-ui-service" => t!("addon_siri"),
        "com.apple.message-payload-provider" => t!("addon_messages"),
        "com.apple.fileprovider-nonui" | "com.apple.fileprovider-actionsui" => t!("addon_files"),
        WATCH => t!("addon_watch"),
        APP_CLIP => t!("addon_clip"),
        _ => return None,
    })
}

/// Tick boxes, one to a row with a line between rows, each with its flag; one with none is greyed.
fn ticked<const N: usize>(
    look: Look,
    ticks: [(std::borrow::Cow<'static, str>, bool, Option<Flag>); N],
) -> Element<'static, Message> {
    let mut rows = Column::new();
    for (i, (name, on, flag)) in ticks.into_iter().enumerate() {
        if i > 0 {
            rows = rows.push(line(look));
        }
        let ink = if flag.is_some() { look.text } else { look.dim };
        let row = row![tick(look, on), words(name, appearance::TEXT, ink)]
            .spacing(9)
            .align_y(Center);
        rows = rows.push(
            // Grows with a label that wraps; one line is 29 high (30 for the first).
            button(row)
                .width(Fill)
                .padding([if i > 0 { 6.5 } else { 7.0 }, 12.0])
                .style(move |_, status| style::bare(look, status))
                .on_press_maybe(flag.map(|flag| Message::Set(flag, !on))),
        );
    }
    rows.into()
}

fn field(
    look: Look,
    value: String,
    on_input: impl Fn(String) -> Message + 'static,
) -> Element<'static, Message> {
    appearance::field_ring(look, text_field(look, "", &value).on_input(on_input))
}

/// The Identifier's text size: a long ID is drawn smaller, so its end, where the team is, shows too.
fn id_size(id: &str) -> f32 {
    const ROOM: f32 = 236.0; // the field's, in the narrowest page
    let wide = appearance::text_width(id, appearance::TEXT, appearance::INTER);
    (appearance::TEXT * ROOM / wide.max(ROOM)).max(10.0)
}

/// "More options" and "Fewer options" in one place, each with its arrow: one fades out as the other comes in.
fn more_label(look: Look, parts: Parts) -> Element<'static, Message> {
    let (more, fewer) = (
        t!("more_options").to_string(),
        t!("fewer_options").to_string(),
    );
    let (size, font) = (12.5, INTER_SEMIBOLD);
    let width = appearance::text_width(&more, size, font)
        .max(appearance::text_width(&fewer, size, font))
        + 5.0
        + 14.0;
    let turn = Rotation::Floating(Radians(parts.arrow_deg.to_radians()));
    let labels = move |ink: Color| {
        let one = |words: &str, alpha: f32| {
            let ink = ink.scale_alpha(alpha);
            container(
                row![
                    text(words.to_string()).size(size).font(font).color(ink),
                    symbol(Symbol::Chev, 14.0, ink).rotation(turn)
                ]
                .spacing(5)
                .align_y(Center),
            )
            .center(Fill)
        };
        stack![one(&more, parts.more_label), one(&fewer, parts.fewer_label)]
            .width(width)
            .height(26.5)
    };
    container(
        button(hover(labels(look.accent), labels(look.accent_hover)))
            .padding(0)
            .style(move |_, status| style::bare(look, status))
            .on_press(Message::MoreOptions),
    )
    .center_x(Fill)
    .into()
}

/// An app's icon at `size`, faded to `alpha`, or the grid when it has none.
pub(crate) fn icon_picture<M: 'static>(
    look: Look,
    icon: Option<image::Handle>,
    size: f32,
    alpha: f32,
) -> Element<'static, M> {
    match icon {
        Some(handle) => image(handle).width(size).height(size).opacity(alpha).into(),
        None => container(symbol(Symbol::Grid, size * 0.4, look.dim))
            .center(size)
            .style(move |_| tile(look, size * IOS_ICON_CORNER_RADIUS_FACTOR))
            .into(),
    }
}

/// The soft shadow under an app's icon `size` across, `strength` its darkest.
pub(super) fn icon_shadow<'a, M: 'a>(
    icon: impl Into<Element<'a, M>>,
    size: f32,
    strength: f32,
) -> Element<'a, M> {
    container(icon)
        .style(move |_| container::Style {
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, strength),
                offset: Vector::new(0.0, 6.0),
                blur_radius: 14.0,
            },
            border: iced::border::rounded(size * IOS_ICON_CORNER_RADIUS_FACTOR),
            ..container::Style::default()
        })
        .into()
}

/// The raised fill with a fine line round it: an icon's empty tile, the pencil badge.
fn tile(look: Look, radius: f32) -> container::Style {
    container::Style {
        background: Some(look.raised.into()),
        border: Border {
            color: look.line,
            width: 1.0,
            radius: radius.into(),
        },
        ..container::Style::default()
    }
}

const IOS_ICON_CORNER_RADIUS_FACTOR: f32 = 0.225;
/// The iOS icon's corner: the sides ease into the curve, unlike a plain quarter circle. Each point is how far back
/// along the side coming in and how far on along the side going out, in corner radii: where the side ends, then
/// three curves, each two handles and its end.
const CORNER: [(f32, f32); 10] = [
    (1.528_665, 0.0),
    (1.088_493, 0.0),
    (0.868_406_95, 0.0),
    (0.631_493_8, 0.074_911_39),
    (0.372_823_83, 0.169_059_56),
    (0.169_059_56, 0.372_823_83),
    (0.074_911_39, 0.631_493_8),
    (0.0, 0.868_406_95),
    (0.0, 1.088_493),
    (0.0, 1.528_665),
];

/// An app's own icon (its picture file's bytes) in the iOS shape.
pub(crate) fn icon_handle_from_bytes(data: &[u8]) -> Option<image::Handle> {
    in_icon_shape(::image::load_from_memory(data).ok()?).map(handle)
}

/// An icon a source names, fetched from its own site: read with limits, made small, in the icon's shape.
pub(crate) fn small_icon_handle(data: &[u8]) -> Option<image::Handle> {
    let mut reader = ::image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = ::image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(4096), Some(4096));
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let small = reader
        .decode()
        .ok()?
        .resize_exact(96, 96, ::image::imageops::FilterType::Lanczos3);
    in_icon_shape(small).map(handle)
}

/// The same as a PNG, for the phone's page.
pub(crate) fn icon_png(data: &[u8]) -> Option<Vec<u8>> {
    let shaped = in_icon_shape(::image::load_from_memory(data).ok()?)?;
    let mut png = std::io::Cursor::new(Vec::new());
    shaped.write_to(&mut png, ::image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

fn icon_from_file(file: &std::path::Path) -> Option<image::Handle> {
    in_icon_shape(sidelight_utils::picture_in(file).ok()?).map(handle)
}

fn handle(rgba: ::image::RgbaImage) -> image::Handle {
    let (w, h) = rgba.dimensions();
    image::Handle::from_rgba(w, h, rgba.into_raw())
}

/// The picture with all outside the icon shape see-through, its edge smoothed.
fn in_icon_shape(picture: ::image::DynamicImage) -> Option<::image::RgbaImage> {
    let mut rgba = picture.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut inside = Mask::new(w, h)?;
    let outline = icon_outline(w as f32, h as f32)?;
    inside.fill_path(&outline, FillRule::Winding, true, Transform::identity());
    for (pixel, cover) in rgba.pixels_mut().zip(inside.data()) {
        pixel.0[3] = scaled(pixel.0[3], *cover);
    }
    Some(rgba)
}

/// `a` × `b` ÷ 255, to the nearest whole step.
fn scaled(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// The icon shape filling `width` by `height`: the one corner, turned to face each way.
fn icon_outline(width: f32, height: f32) -> Option<tiny_skia::Path> {
    let radius = width.min(height) * IOS_ICON_CORNER_RADIUS_FACTOR;
    // Clockwise from the top right: where each corner is, the way back along the side coming in, the way on.
    let corners = [
        ((width, 0.0), (-1.0, 0.0), (0.0, 1.0)),
        ((width, height), (0.0, -1.0), (-1.0, 0.0)),
        ((0.0, height), (1.0, 0.0), (0.0, -1.0)),
        ((0.0, 0.0), (0.0, 1.0), (1.0, 0.0)),
    ];
    type Corner = ((f32, f32), (f32, f32), (f32, f32));
    let place = |((x, y), (bx, by), (ox, oy)): Corner, (back, on): (f32, f32)| {
        (
            x + radius * (back * bx + on * ox),
            y + radius * (back * by + on * oy),
        )
    };
    let mut shape = PathBuilder::new();
    let (x, y) = place(corners[3], CORNER[9]);
    shape.move_to(x, y);
    for corner in corners {
        let points = CORNER.map(|point| place(corner, point));
        shape.line_to(points[0].0, points[0].1);
        for c in points[1..].chunks_exact(3) {
            shape.cubic_to(c[0].0, c[0].1, c[1].0, c[1].1, c[2].0, c[2].1);
        }
    }
    shape.close();
    shape.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_phone_pages_icon_is_a_png_in_the_ios_shape() {
        let mut png = std::io::Cursor::new(Vec::new());
        let square = ::image::RgbaImage::from_pixel(60, 60, ::image::Rgba([200, 30, 30, 255]));
        square
            .write_to(&mut png, ::image::ImageFormat::Png)
            .unwrap();
        let shaped = icon_png(png.get_ref()).unwrap();
        let shaped = ::image::load_from_memory(&shaped).unwrap().to_rgba8();
        assert_eq!(
            (shaped.get_pixel(0, 0)[3], shaped.get_pixel(30, 30)[3]),
            (0, 255)
        );
    }

    /// A device whose Auto Refresh list holds these apps, signed `<id>.TEAM1234AB`.
    fn listing(apps: &[&str]) -> RefreshDevice {
        RefreshDevice {
            udid: "U".into(),
            name: "Test iPad".into(),
            account: "a@example.com".into(),
            apps: apps
                .iter()
                .map(|id| sidelight_store::RefreshApp {
                    path: PathBuf::new(),
                    name: None,
                    bundle_id: Some(format!("{id}.TEAM1234AB")),
                    scheduled_refresh: chrono::Utc::now(),
                    resign_owed: false,
                    ..Default::default()
                })
                .collect(),
            is_mac: false,
            remote: Default::default(),
            apple_tv: false,
            tablet: false,
        }
    }

    #[test]
    fn auto_refresh_starts_as_the_chosen_device_has_it() {
        let file = std::env::temp_dir().join(format!("tiny-{}.ipa", uuid::Uuid::new_v4().simple()));
        std::fs::write(&file, crate::phone_install::files::tests::tiny_ipa()).unwrap();
        let app = Package::new(file.clone()).unwrap();
        std::fs::remove_file(file).unwrap();
        let mut s = PackageScreen::new(Some(app), SignerOptions::default());
        s.follow(None);
        assert!(!s.options.refresh);
        s.follow(Some(&listing(&["com.other"]))); // a new app for this device
        assert!(!s.options.refresh);
        let two = listing(&["com.example.tiny", "com.other"]);
        s.follow(Some(&two)); // an update of an app on its list
        assert!(s.options.refresh);
        let one = listing(&["com.example.tiny"]);
        s.follow(Some(&one));
        assert!(s.options.refresh && s.last_app_warning().is_none());
        let _ = s.update(Message::Set(Flag::AutoRefresh, false));
        assert!(
            s.last_app_warning()
                .is_some_and(|w| w.contains("Test iPad"))
        );
        let mut old = one.clone(); // on an iOS too old for what the warning says would end
        old.remote.system = Some("16.7.10".into());
        s.follow(Some(&old));
        assert!(s.last_app_warning().is_none());
        s.follow(Some(&two)); // switched by hand: it stays as set
        assert!(!s.options.refresh && s.last_app_warning().is_none());
    }

    fn screen() -> PackageScreen {
        PackageScreen::new(None, SignerOptions::default())
    }

    #[test]
    fn a_long_id_is_drawn_whole() {
        let wide = |id: &str| appearance::text_width(id, id_size(id), appearance::INTER);
        assert_eq!(id_size("com.example.app"), appearance::TEXT);
        for id in [
            "com.example.pixelarcade.ABCDE12345",
            "com.example.pixelarcade.WWWWWWWWWW",
        ] {
            assert!(wide(id) <= 237.0, "{id} {}", wide(id));
        }
    }

    /// The field shows the ID the app will get; any other typed counts, the app's own too.
    #[test]
    fn the_apps_own_id_typed_counts() {
        let app = {
            use crate::phone_install::files::{open, tests::tiny_ipa};
            let stage = sidelight_utils::Stage::new("typed_id").unwrap();
            let file = stage.path().join("Tiny.ipa");
            std::fs::write(&file, tiny_ipa()).unwrap();
            open(stage, file, "Tiny.ipa").unwrap()
        };
        let own = app.get_bundle_identifier().unwrap();
        let given = format!("{own}.ABCDE12345");
        let row = SignWithRow {
            app_id: Some(given.clone()),
            ..Default::default()
        };
        let mut s = screen();
        assert_eq!(s.fields(&app, &row)[1], given);
        assert_eq!(s.fields(&app, &SignWithRow::default())[1], own);
        let typed = unless_own(own.clone(), given.clone());
        let _ = s.update(Message::BundleId(typed));
        assert_eq!(s.install_options().custom_identifier, Some(own.clone()));
        assert_eq!(s.fields(&app, &row)[1], own);
        let _ = s.update(Message::BundleId(unless_own(given.clone(), given)));
        assert_eq!(s.install_options().custom_identifier, None);
    }

    #[test]
    fn a_chosen_file_it_cant_use_is_said() {
        rust_i18n::set_locale("en");
        let mut s = screen();
        let _ = crate::notices::shown();
        s.picked(Pick::Icon, vec!["/no/Logo.png".into()]);
        s.picked(
            Pick::Bundles,
            vec!["/no/Folder".into(), "/no/Good.framework".into()],
        );
        let said = ["Logo.png", "Folder"].map(|f| format!("Sidelight can't use {f} here."));
        assert_eq!(crate::notices::shown(), said);
        assert!(s.options.custom_icon.is_none());
        let good: PathBuf = "/no/Good.framework".into();
        assert_eq!(s.options.tweaks, Some(vec![good]));
    }

    #[test]
    fn row_shows_for_a_followed_app() {
        use crate::app_updates::follow::{Following, apply, tests};
        let dir = std::env::temp_dir().join(format!("row-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let (list, root) = (dir.join("app_updates.json"), dir.join("app_updates"));
        let options = SignerOptions::default();
        apply(
            Following::Start(tests::setup()),
            &tests::install(&options),
            &list,
            &root,
        )
        .unwrap();
        let file = dir.join("tiny.ipa");
        std::fs::write(&file, crate::phone_install::files::tests::tiny_ipa()).unwrap();
        let mut s = PackageScreen::new(Some(Package::new(file).unwrap()), options.clone());

        s.github_for(&sidelight_store::AppUpdates::load(&list), Some("U2")); // not followed on this device
        assert!(s.github.is_none() && s.following().is_none());
        s.github_for(&sidelight_store::AppUpdates::load(&list), Some("U1"));
        assert!(
            s.github
                .as_ref()
                .is_some_and(|row| row.on && row.said == "o/n")
        );
        assert_eq!(s.following(), Some(Following::Keep));
        let _ = s.update(Message::FollowGitHub(false));
        assert_eq!(s.following(), Some(Following::Stop));
        apply(Following::Stop, &tests::install(&options), &list, &root).unwrap();
        assert!(sidelight_store::AppUpdates::load(&list).apps.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_github_install_follows_unless_switched_off() {
        let setup = crate::app_updates::follow::tests::setup();
        let mut s = screen();
        s.github_from(setup.clone());
        assert!(
            s.github
                .as_ref()
                .is_some_and(|row| row.said == "o/n · Tiny.ipa")
        );
        assert_eq!(
            s.following(),
            Some(crate::app_updates::follow::Following::Start(setup))
        );
        let _ = s.update(Message::FollowGitHub(false));
        assert_eq!(s.following(), None); // installs once
    }

    #[test]
    fn refusal_rows() {
        use sidelight_utils::own_certificate::{DeviceKind, Refusal};
        rust_i18n::set_locale("en");
        let (said, help, copy) = refusal_row(&Refusal::NotListed, "Living Room");
        assert_eq!(said, "Living Room isn't on this certificate's profiles");
        assert!(help.starts_with("Give its ID to whoever made the profile"));
        assert!(copy);
        let (said, help, copy) = refusal_row(&Refusal::NoProfileFor(DeviceKind::AppleTv), "TV");
        assert_eq!(said, "This certificate has no Apple TV profile");
        assert_eq!(help, "Add one made for Apple TV in Settings.");
        assert!(!copy);
        let (said, _, copy) = refusal_row(&Refusal::Revoked, "Phone");
        assert_eq!(said, "Apple has revoked this certificate");
        assert!(!copy);
    }

    #[test]
    fn works_until_amber() {
        rust_i18n::set_locale("en");
        let now = std::time::SystemTime::now();
        let day = std::time::Duration::from_secs(24 * 3600);
        let soon = works_until(now + day * 6 + day / 2, now);
        assert_eq!(
            soon,
            (t!("certificate_runs_out_in", days = 6).to_string(), true)
        );
        let later = works_until(now + day * 30, now);
        assert_eq!(
            later,
            ("No refreshing needed until then".to_string(), false)
        );
    }

    #[test]
    fn signing_label_follows() {
        rust_i18n::set_locale("en");
        assert_eq!(signing_label(true).0, "Your Certificate");
        assert_eq!(signing_label(false).0, "Apple ID");
    }

    #[test]
    fn an_emptied_field_keeps_the_apps_own() {
        let mut s = screen();
        s.options.custom_name = Some(String::new());
        s.options.custom_identifier = Some("  ".into());
        s.options.custom_version = Some(String::new());
        let o = s.install_options();
        assert_eq!(
            (o.custom_name, o.custom_identifier, o.custom_version),
            (None, None, None)
        );
        // The field itself keeps what was typed, so it can be cleared and typed again.
        assert_eq!(s.options.custom_name.as_deref(), Some(""));
        s.options.custom_name = Some("Mine".into());
        assert_eq!(s.install_options().custom_name.as_deref(), Some("Mine"));
        assert_eq!(s.face().0, "Mine");
    }

    #[test]
    fn click_during_transition_is_ignored() {
        let mut s = screen();
        let _ = s.update(Message::MoreOptions);
        let first = s.transition.map(|m| m.start);
        let _ = s.update(Message::MoreOptions);
        assert!(s.advanced);
        assert_eq!(s.transition.map(|m| m.start), first);
        // Once it has moved, Fewer options works, even while the scroll handle still shows.
        s.transition = s.transition.map(|m| Moving {
            start: m.start - Duration::from_secs_f32(motion::OPEN_LEN),
            ..m
        });
        let _ = s.update(Message::MoreOptions);
        assert!(!s.advanced);
        assert_eq!(s.transition.map(|m| m.direction), Some(Direction::Close));
    }

    #[test]
    fn reopen_scrolls_to_top() {
        let mut s = screen();
        let settle = |s: &mut PackageScreen| {
            let start = s.transition.map(|m| m.start).unwrap_or_else(Instant::now);
            let _ = s.update(Message::Frame(start + Duration::from_secs(5)));
        };
        assert_eq!(s.update(Message::MoreOptions).units(), 1);
        settle(&mut s);
        assert!(s.transition.is_none());
        assert_eq!(s.update(Message::MoreOptions).units(), 0);
        settle(&mut s);
        // Closed and still: the list isn't drawn, so the next one starts over, snapped to its top as well.
        assert!(s.parts().groups.iter().all(|g| g.0 == 0.0));
        assert_eq!(s.update(Message::MoreOptions).units(), 1);
    }
}
