//! Pairing an Apple TV with a file, for a server that can't reach the TV's network: `sidelight-cli` makes it there, and
//! this sends it once. It's a pairing of the server's own.
use std::path::{Path, PathBuf};
use std::time::Duration;

use iced::widget::column;
use tokio::io::AsyncReadExt;
use zeroize::Zeroizing;

use super::devices::{Act as Devices, Page};
use super::files::{choose, file_name};
use super::*;
use crate::server::api::Device;
use crate::server::manage::refusal;

/// The most the server takes.
pub(super) const LIMIT: usize = 16 * 1024;
/// By when the server has finished with a file, whether or not its answer got here.
const ANSWER: Duration = Duration::from_secs(45);
const COMMAND: &str = "sidelight-cli apple-tv pair --for-server TV.sltv";

#[derive(Debug, Clone)]
pub enum Act {
    /// The way to do it shows, or not.
    Show,
    Copy,
    Pick,
    /// The file chosen, by the number of the question.
    Picked(u64, Vec<PathBuf>),
    Send,
    Sent(u64, Result<(), Error>),
}

#[derive(Default)]
pub struct State {
    open: bool,
    copied: bool,
    file: Option<PathBuf>,
    /// The box for choosing it is open, and the number of the question.
    asking: Option<u64>,
    sending: Option<Wait>,
}

impl State {
    pub(super) fn active(&self) -> bool {
        self.sending.is_some()
    }

    /// A file on its way is seen through.
    pub(super) fn leave(&mut self) {
        (self.open, self.copied, self.file, self.asking) = (false, false, None, None);
    }

    #[cfg(test)]
    pub(super) fn chosen(&self) -> (Option<u64>, bool) {
        (self.asking, self.file.is_some())
    }

    pub(super) fn made_up(&mut self) {
        (self.open, self.file) = (true, Some("/home/me/TV.sltv".into()));
    }

    #[cfg(test)]
    pub(super) fn waits(&self) -> Option<u64> {
        self.sending.as_ref().map(|wait| wait.id)
    }
}

/// The whole file, if it's one that can be a pairing. It's wiped from memory once sent.
async fn read(path: &Path) -> Result<Zeroizing<Vec<u8>>, Error> {
    let file = tokio::fs::File::open(path).await.map_err(|_| Error::File)?;
    // Room for all of it from the start: growing would leave copies behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
    let mut file = file.take(LIMIT as u64 + 1);
    while bytes.len() <= LIMIT {
        let read = file.read_buf(&mut *bytes).await;
        if read.map_err(|_| Error::File)? == 0 {
            break;
        }
    }
    match bytes.len() {
        1..=LIMIT => Ok(bytes),
        _ => Err(refusal("invalid_request")),
    }
}

/// Sends the file once. If the answer is lost, the server's record says whether it saved the pairing.
pub(super) async fn send(linked: Linked, device: String, path: PathBuf) -> Result<(), Error> {
    let bytes = read(&path).await?;
    let until = tokio::time::Instant::now() + ANSWER;
    let sent = ask::send_tv_file(&linked, &device, bytes).await;
    if sent == Err(Error::Unknown) && super::tv::settled(&linked, &device, until).await {
        return Ok(());
    }
    sent
}

impl Server {
    pub(super) fn on_tv_file(&mut self, device: String, act: Act) -> Tasks {
        let free = self
            .manage
            .devices
            .pages()
            .get(&device)
            .is_some_and(|page| self.setup_free(page));
        let fake = self.fake;
        let page = self.manage.devices.page(&device);
        let state = &mut page.tv.file;
        match act {
            Act::Show if state.open => state.leave(),
            Act::Show => state.open = true,
            Act::Copy => {
                state.copied = true;
                return iced::clipboard::write(COMMAND.to_owned());
            }
            Act::Pick => {
                let no = next_id();
                state.asking = Some(no);
                if fake {
                    return Task::none();
                }
                let title = t!("manage_tv_file").into();
                let whose = device.clone();
                return Task::perform(choose(title, &["sltv"], false), move |picked| {
                    Devices::Pair(whose.clone(), super::tv::Act::File(Act::Picked(no, picked)))
                        .into()
                });
            }
            Act::Picked(no, picked) => {
                if state.asking.take_if(|asked| *asked == no).is_none() {
                    return Task::none();
                }
                if let Some(file) = picked
                    .into_iter()
                    .next()
                    .filter(|_| state.sending.is_none())
                {
                    state.file = Some(file);
                    page.setup.problem = None;
                }
            }
            Act::Send if free => {
                let Some(file) = state.file.clone() else {
                    page.setup.say(t!("manage_tv_file_first"), true);
                    return Task::none();
                };
                let (id, whose) = (device.clone(), device.clone());
                let job = self.job(
                    Access::Management,
                    move |linked| send(linked, id, file),
                    move |id, sent| {
                        Devices::Pair(whose.clone(), super::tv::Act::File(Act::Sent(id, sent)))
                    },
                );
                let Some((wait, task)) = job else {
                    return Task::none();
                };
                let page = self.manage.devices.page(&device);
                (page.setup.problem, page.setup.notice) = (None, None);
                (page.tv.file.file, page.tv.file.sending) = (None, Some(wait));
                return task;
            }
            Act::Send => {}
            Act::Sent(id, sent) => {
                if !answers(&mut state.sending, id) {
                    return Task::none();
                }
                let (said, warns): (String, bool) = match self.heard(sent) {
                    Ok(()) => {
                        self.manage.devices.page(&device).tv.file.leave();
                        (t!("manage_tv_file_saved").into(), false)
                    }
                    Err(Error::Unknown) => (t!("manage_tv_file_unsure").into(), true),
                    Err(error) => (self.why_tv_file(&device, &error), true),
                };
                let task = self.tv_over(&device, said, warns);
                if !warns {
                    // What it says is the last word: the file still has to go.
                    self.manage.devices.page(&device).setup.settle = None;
                }
                return task;
            }
        }
        Task::none()
    }

    fn why_tv_file(&self, device: &str, error: &Error) -> String {
        match error.code() {
            Some("invalid_request") => t!("manage_tv_file_bad").into(),
            Some("enrollment_invalid") => t!("manage_setup_already_enrolled").into(),
            _ => self.why_tv(device, error),
        }
    }

    pub(super) fn view_tv_file<'a>(
        &'a self,
        look: Look,
        device: &Device,
        page: &'a Page,
    ) -> Vec<Element<'a, super::super::Message>> {
        let state = &page.tv.file;
        if !state.open {
            return Vec::new();
        }
        let send = |act| Devices::Pair(device.id.clone(), super::tv::Act::File(act));
        let copy = match state.copied {
            true => t!("manage_tv_file_copied"),
            false => t!("manage_tv_file_copy"),
        };
        let command = row![
            words(COMMAND, appearance::TEXT, look.text).width(Fill),
            small(
                look,
                copy.into(),
                Some(Symbol::Copy),
                Some(send(Act::Copy).into())
            ),
        ]
        .spacing(10)
        .align_y(Center);
        let chosen = match &state.file {
            Some(file) => words(file_name(file), appearance::TEXT, look.text),
            None => words(t!("manage_files_nothing"), appearance::TEXT_HELP, look.dim),
        };
        let pick = small(
            look,
            t!("manage_files_pick").into(),
            None,
            Some(send(Act::Pick).into()),
        );
        let go = self.may(
            self.setup_free(page) && state.file.is_some(),
            send(Act::Send),
        );
        vec![
            body(t!("manage_tv_file_help"), look.text),
            column![
                body(t!("manage_tv_file_step_1"), look.text),
                body(t!("manage_tv_file_step_2"), look.text),
                appearance::left_to_right(command),
                body(t!("manage_tv_file_step_3"), look.text),
            ]
            .spacing(6)
            .into(),
            fine(t!("manage_tv_file_care"), look.dim),
            parts::labelled(
                look,
                t!("manage_tv_file"),
                row![pick, chosen.width(Fill)].spacing(10).align_y(Center),
            )
            .into(),
            small(look, t!("manage_tv_file_send").into(), None, go),
        ]
    }
}
