//! A signed file made by the server without installing it: which device it's for, and downloading it while the server
//! still has it (15 minutes). It leaves the device alone, so it doesn't matter whether that can be reached.
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;

use futures::channel::mpsc;
use iced::widget::column;

use super::*;
use crate::picker::{self, Choose};
use crate::screen::plain_error::package_error;
use crate::server::api::{self, Action, App, Job, Status};
use crate::server::plain;
use crate::server::request::download::{Cut, Got};

/// The longest name offered for a file, without its ending.
const FILE_NAME: usize = 120;

#[derive(Debug, Clone)]
pub enum Act {
    /// The menu of devices.
    Devices(bool),
    For(String),
    /// Ask where the file of this export goes, by the export's ID.
    Save(String),
    /// The place chosen, by the number of the question.
    Place(u64, String, Option<PathBuf>),
    /// More of it is here.
    More,
    Saved(u64, Result<(), Failure>),
    Cancel,
}

/// Why a file wasn't saved.
#[derive(Debug, Clone)]
pub enum Failure {
    Server(Error),
    /// What this computer says of it.
    Here(String),
}

struct Download {
    /// Ends once nothing of it is left in the folder for work.
    gone: std::sync::mpsc::Receiver<()>,
    wait: Wait,
    name: String,
    got: Got,
    /// The server's signing key is in it.
    key: bool,
}

#[derive(Default)]
pub struct State {
    device: Option<String>,
    open: bool,
    /// The box that asks where to save is open, and the number of the question.
    asking: Option<u64>,
    /// One that was open when management ended.
    over: Option<u64>,
    download: Option<Download>,
}

impl State {
    /// A download goes on when the screen is left.
    pub(super) fn leave(&mut self) {
        self.open = false;
    }

    /// Nothing stays chosen.
    pub(super) fn start_over(&mut self) {
        self.device = None;
    }

    /// Management ended. A download goes on, but where to save another is asked again.
    pub(super) fn pause(&mut self) {
        self.open = false;
        self.over = self.asking.take().or(self.over);
    }

    /// Drops the download as Sidelight quits. What it returns ends once its folder, which may hold a signing key, is gone.
    pub(super) fn quit(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        self.download.take().map(|download| download.gone)
    }

    #[cfg(test)]
    pub(super) fn asks(&self) -> Option<u64> {
        self.asking
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        self.download.as_ref().map(|download| download.wait.id)
    }
}

/// `Name-1.2-34-signed.ipa`, with nothing a disk refuses or a person can't see.
pub(super) fn file_name(app: &App) -> String {
    let parts = [&app.name, &app.version, &app.build];
    let parts: Vec<_> = parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect();
    let bad = |c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c);
    let name = plain(&parts.join("-").replace(bad, " "), 1000);
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name
        .trim_start_matches(['.', ' '])
        .chars()
        .take(FILE_NAME)
        .collect();
    let name = match name.trim() {
        "" => "app",
        name => name,
    };
    format!("{name}-signed.ipa")
}

/// The computer's own box for where to save a file.
async fn choose_place(title: String, name: String) -> Option<PathBuf> {
    let asked = picker::without_desktop(Choose::SaveAs, &title, None, Some(&name)).await;
    if let Some(mut picked) = asked {
        return picked.pop();
    }
    let picked = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(name)
        .save_file()
        .await;
    picked.map(|file| file.path().to_path_buf())
}

/// The folder goes first, and then `Download::gone` hears of it.
struct Work {
    stage: sidelight_utils::Stage,
    _gone: std::sync::mpsc::Sender<()>,
}

/// Downloads to a folder of our own, and puts the file where it was wanted only once it's whole.
pub(super) async fn save(
    linked: Linked,
    job: String,
    place: PathBuf,
    got: Got,
    gone: std::sync::mpsc::Sender<()>,
) -> Result<(), Failure> {
    let failed = |error: std::io::Error| Failure::Here(t!("save_failed", error = error).into());
    let stage =
        sidelight_utils::Stage::new("signed").map_err(|e| Failure::Here(package_error(&e)))?;
    let stage = Work { stage, _gone: gone };
    let path = stage.stage.path().join("signed.ipa");
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600); // it may hold a signing key
    let mut file = options.open(&path).await.map_err(failed)?;
    api::exported(&linked, &job, &mut file, &got)
        .await
        .map_err(|cut| match cut {
            Cut::Server(error) => Failure::Server(error),
            Cut::Disk(error) if error.kind() == ErrorKind::StorageFull => {
                Failure::Here(t!("manage_export_disk_full").into())
            }
            Cut::Disk(error) => failed(error),
            Cut::Size => Failure::Here(t!("manage_export_size").into()),
            Cut::NoRoom(needed) => {
                Failure::Here(package_error(&sidelight_utils::Error::NoRoom(needed)))
            }
        })?;
    drop(file);
    let copied = tokio::task::spawn_blocking(move || {
        let _saving = crate::busy::sending(); // Sidelight's own update waits for it
        let done = sidelight_utils::save_file(&path, &place, |_| ());
        drop(stage);
        done
    });
    match copied.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(sidelight_utils::Error::Io(error))) => Err(failed(error)),
        Ok(Err(error)) => Err(Failure::Here(package_error(&error))),
        Err(error) => Err(Failure::Here(error.to_string())),
    }
}

/// The server still has the file.
fn there(job: &Job) -> bool {
    job.status == Status::Succeeded && job.export_until.is_some_and(|until| until > Utc::now())
}

impl Server {
    /// The latest signed file asked for of this version, for a device.
    pub(super) fn last_export(&self, app: &str, device: &str) -> Option<&Job> {
        self.operations()
            .iter()
            .filter(|job| {
                job.action == Action::Export && job.app_id == app && job.device_id == device
            })
            .max_by_key(|job| job.created_at)
    }

    /// Why a version can't be signed for a device now.
    pub(super) fn why_no_export(&self, app: &App, device: &str) -> Option<String> {
        self.why_not(Action::Export, device)
            .or_else(|| self.misfit(app, device))
    }

    pub(super) fn on_exports(&mut self, act: Act) -> Tasks {
        let state = &mut self.manage.exports;
        match act {
            Act::Devices(open) => state.open = open,
            Act::For(device) => (state.device, state.open) = (Some(device), false),
            Act::Save(job) => {
                if state.download.is_some() || state.asking.is_some() {
                    return Task::none();
                }
                let listed = self.operations().iter().find(|one| one.id == job);
                let Some(listed) = listed.filter(|listed| there(listed) && self.unlocked()) else {
                    return Task::none();
                };
                let name = match self.app(&listed.app_id) {
                    Some(app) => file_name(app),
                    None => "app-signed.ipa".into(),
                };
                let no = next_id();
                self.manage.exports.asking = Some(no);
                if self.fake {
                    return Task::none();
                }
                let asked = choose_place(t!("dialog_save_package").into(), name);
                return Task::perform(asked, move |place| {
                    Act::Place(no, job.clone(), place).into()
                });
            }
            Act::Place(no, job, place) => {
                // The box may have outlasted management, the person's role or the link.
                let ours = state.asking.take_if(|asked| *asked == no).is_some();
                let over = state.over.take_if(|asked| *asked == no).is_some();
                return match place {
                    Some(place) if ours && self.is_admin() => self.download(job, place),
                    Some(_) if over => {
                        let why = self.why(&Error::ManageRequired, |_| None);
                        self.tell(why, true)
                    }
                    _ => Task::none(),
                };
            }
            Act::More => {}
            Act::Saved(id, saved) => {
                let Some(download) = state.download.take_if(|one| one.wait.id == id) else {
                    return Task::none();
                };
                return self.saved(&download, saved);
            }
            // Once it's all here it's being put in its place, which is over in a moment.
            Act::Cancel => _ = state.download.take_if(|download| download.got.part() < 1.0),
        }
        Task::none()
    }

    fn download(&mut self, job: String, place: PathBuf) -> Tasks {
        if self.manage.exports.download.is_some() {
            return Task::none();
        }
        // Where to save it may have been asked for before another server was linked.
        let Some(listed) = self.operations().iter().find(|one| one.id == job) else {
            return self.tell(t!("manage_export_gone"), true);
        };
        let key = listed.options.shares_key();
        let name = place.file_name().unwrap_or_default().to_string_lossy();
        let name = plain(&name, 80);
        let got = Got::default();
        let (tell, told) = mpsc::unbounded();
        let so_far = got.clone();
        let (going, gone) = std::sync::mpsc::channel();
        let begun = self.job(
            Access::Management,
            move |linked| async move {
                let mut saving = std::pin::pin!(save(linked, job, place, so_far, going));
                loop {
                    tokio::select! {
                        biased;
                        done = &mut saving => return done,
                        () = tokio::time::sleep(Duration::from_millis(250)) => {
                            let _ = tell.unbounded_send(Act::More.into());
                        }
                    }
                }
            },
            Act::Saved,
        );
        let Some((wait, task)) = begun else {
            return self.tell(t!("manage_ran_out"), true);
        };
        self.note = None;
        self.manage.exports.download = Some(Download {
            gone,
            wait,
            name,
            got,
            key,
        });
        Task::batch([task, Task::run(told, |message| message)])
    }

    fn saved(&mut self, download: &Download, saved: Result<(), Failure>) -> Tasks {
        let name = &download.name;
        let error = match saved {
            Ok(()) => {
                let mut said = t!("manage_export_saved", name = name).into_owned();
                if download.key {
                    said = format!("{said} {}", t!("manage_export_key"));
                }
                return self.tell(said, download.key);
            }
            Err(Failure::Here(why)) => why,
            Err(Failure::Server(error)) => match self.heard::<()>(Err(error)) {
                Err(Error::Refused(refusal)) if refusal.code == "not_found" => {
                    t!("manage_export_gone").into()
                }
                Err(error) => self.why(&error, |_| None),
                Ok(()) => return Task::none(),
            },
        };
        let told = self.tell(
            t!("manage_export_not_saved", name = name, error = error),
            true,
        );
        Task::batch([told, self.look(false)])
    }

    /// A signed file on its way here. It shows on every tab, as it goes on when its screen is left.
    pub(in super::super) fn downloading(
        &self,
        look: Look,
    ) -> Option<Element<'_, super::super::Message>> {
        let download = self.manage.exports.download.as_ref()?;
        let part = download.got.part();
        let said = match part >= 1.0 {
            true => t!("manage_export_putting", name = download.name),
            false => t!("manage_export_downloading", name = download.name),
        };
        let cancel = (part < 1.0).then(|| Act::Cancel.into());
        let head = row![
            words(said, appearance::TEXT, look.text).width(Fill),
            small(look, t!("cancel").into(), None, cancel)
        ]
        .spacing(12)
        .align_y(Center);
        let body = column![head, parts::progress(look, part, Fill, 6.0)].spacing(8);
        Some(super::super::view::boxed_in(look, body))
    }

    /// The device a version is signed for: the one chosen, or the first that some version here is made for.
    pub(super) fn export_device(&self, apps: &[&App]) -> Option<&str> {
        let chosen = self.manage.exports.device.as_deref();
        if let Some(device) = chosen.and_then(|id| self.device(id)) {
            return Some(&device.id);
        }
        let fits = |id: &str| apps.iter().any(|app| self.misfit(app, id).is_none());
        let devices = self.devices();
        let device = devices.iter().find(|device| fits(&device.id));
        device.or(devices.first()).map(|device| device.id.as_str())
    }

    pub(super) fn view_export_device(
        &self,
        look: Look,
        device: &str,
    ) -> Element<'_, super::super::Message> {
        let open = self.manage.exports.open;
        let rows: Vec<_> = self
            .devices()
            .iter()
            .map(|one| {
                let name = say::plain_name(&one.name);
                let act = Act::For(one.id.clone());
                parts::menu_row(look, name, None, one.id == device, act.into())
            })
            .collect();
        let list = move || {
            let rows = iced::widget::scrollable(Column::from_iter(rows).spacing(2))
                .style(move |_, status| appearance::style::scroll(look, status, 1.0, 1.0));
            parts::menu(look, 300.0, [container(rows).max_height(200).into()])
        };
        let field = parts::select(
            look,
            open,
            self.device_name(device),
            Fill,
            Act::Devices(!open).into(),
            Act::Devices(false).into(),
            list,
        );
        let mut parts = vec![
            fine(t!("manage_export_help"), look.dim),
            parts::labelled(look, t!("manage_export_for"), field).into(),
        ];
        // What holds for every version is said once.
        let why = self.why_not(Action::Export, device);
        parts.extend(why.map(|why| fine(why, look.amber_text)));
        form(look, t!("manage_export_title").into(), parts)
    }

    /// How the last signed file of a version stands, and the button to download it.
    pub(super) fn export_lines(
        &self,
        look: Look,
        app: &App,
        device: &str,
    ) -> (
        Vec<(String, Color)>,
        Option<Element<'static, super::super::Message>>,
    ) {
        let mut lines = Vec::new();
        let Some(job) = self.last_export(&app.id, device) else {
            return (lines, None);
        };
        match job.status {
            Status::Queued => lines.push((t!("manage_export_waits").into(), look.dim)),
            Status::Running => lines.push((t!("manage_export_signing").into(), look.dim)),
            Status::NeedsAttention | Status::Uncertain => {
                lines.push((self.outcome(job), look.amber_text));
            }
            Status::Succeeded => {
                let mut signed = t!(
                    "manage_export_signed",
                    device = self.device_name(device),
                    when = say::when(job.created_at)
                )
                .into_owned();
                let options = self.summary(&job.options);
                if !options.is_empty() {
                    signed = format!("{signed} · {options}");
                }
                lines.push((signed, look.dim));
                let until = job.export_until.filter(|_| there(job));
                lines.push(match until {
                    Some(until) => (
                        t!("manage_export_until", time = say::clock(until)).into(),
                        look.dim,
                    ),
                    None => (t!("manage_export_over").into(), look.dim),
                });
                if until.is_some() && job.options.shares_key() {
                    lines.push((t!("manage_export_key").into(), look.red));
                }
            }
        }
        let state = &self.manage.exports;
        let free = state.download.is_none() && state.asking.is_none();
        let button = there(job).then(|| {
            let press = self.may(free, Act::Save(job.id.clone()));
            let label = t!("manage_export_download").into();
            small(look, label, Some(Symbol::Import), press)
        });
        (lines, button)
    }
}
