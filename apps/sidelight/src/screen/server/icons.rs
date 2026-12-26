//! The apps' icons, kept in memory while the link lasts. A few are fetched at a time, only while the page shows, and
//! only those it can show. What can't be shown keeps the plain tile.
use std::collections::{HashMap, HashSet};

use iced::Task;
use iced::widget::image::Handle;

use super::library::{self, Group};
use super::{Error, Message, Server};
use crate::screen::package::small_icon_handle;
use crate::server::api;

/// The most icons kept: each is 96 pixels square, so all of them take 7 MB.
const KEPT: usize = 200;
const AT_ONCE: usize = 6;

/// What came of asking for one.
#[derive(Debug, Clone)]
pub enum Fetched {
    Icon(Handle),
    /// The server has none, or it isn't a picture to show: not asked for again.
    None,
    /// No answer this time.
    Failed(Error),
}

#[derive(Default)]
pub struct Icons {
    kept: HashMap<String, Option<Handle>>,
    /// Not asked for again until the next whole look.
    failed: HashSet<String>,
    asking: bool,
}

impl Icons {
    /// A whole look came back: what failed may be asked for again.
    pub(super) fn renew(&mut self) {
        self.failed.clear();
    }

    /// `wanted`, the most important first, is all that's kept. Gives those to ask for now.
    fn next(&mut self, wanted: &[String]) -> Vec<String> {
        let wanted = &wanted[..wanted.len().min(KEPT)];
        self.kept.retain(|id, _| wanted.contains(id));
        if self.asking {
            return Vec::new();
        }
        let missing = |id: &&String| !self.kept.contains_key(*id) && !self.failed.contains(*id);
        wanted
            .iter()
            .filter(missing)
            .take(AT_ONCE)
            .cloned()
            .collect()
    }

    fn take(&mut self, fetched: Vec<(String, Fetched)>) {
        self.asking = false;
        for (id, fetched) in fetched {
            match fetched {
                Fetched::Icon(icon) => _ = self.kept.insert(id, Some(icon)),
                Fetched::None => _ = self.kept.insert(id, None),
                Fetched::Failed(_) => _ = self.failed.insert(id),
            }
        }
    }

    pub(super) fn made_up(&mut self, id: &str, png: &[u8]) {
        self.kept.insert(id.to_owned(), small_icon_handle(png));
    }
}

/// Reads a picture from the server away from the window: `small_icon_handle` bounds what it may unpack to.
fn read(answer: Result<Vec<u8>, Error>) -> Fetched {
    match answer {
        Ok(png) => small_icon_handle(&png).map_or(Fetched::None, Fetched::Icon),
        Err(error) if error.code() == Some("no_icon") => Fetched::None,
        Err(error) => Fetched::Failed(error),
    }
}

/// The copy whose icon stands for this one: its own, or that of the app's newest copy with one. Apple TV copies seldom
/// have one the server can read.
fn source<'a>(group: &Group<'a>, id: &str) -> Option<&'a str> {
    let own = group.apps.iter().find(|app| app.id == id && app.has_icon);
    let any = group.apps.iter().find(|app| app.has_icon);
    own.or(any).map(|app| app.id.as_str())
}

impl Server {
    /// The icon of one copy, by its ID.
    pub(super) fn icon(&self, id: &str) -> Option<Handle> {
        match self.app(id)?.has_icon {
            true => self.icons.kept.get(id)?.clone(),
            false => self.group_icon(&library::group_of(self.apps(), id)?, id),
        }
    }

    /// The same where the group is known, which spares looking for it.
    pub(super) fn group_icon(&self, group: &Group<'_>, id: &str) -> Option<Handle> {
        self.icons.kept.get(source(group, id)?)?.clone()
    }

    /// The icons the page can show: of what's installed, then of each app's row.
    fn wanted_icons(&self) -> Vec<String> {
        let groups = library::groups(self.apps());
        let of = |id: &str| {
            let has = |group: &&Group<'_>| group.apps.iter().any(|app| app.id == id);
            groups.iter().find(has).and_then(|group| source(group, id))
        };
        let held = self
            .installations()
            .iter()
            .filter_map(|held| of(&held.app_id));
        let rows = groups
            .iter()
            .filter_map(|group| source(group, &group.apps[0].id));
        let mut seen = HashSet::new();
        held.chain(rows)
            .filter(|id| seen.insert(*id))
            .map(str::to_owned)
            .collect()
    }

    /// Asks for the next few that are missing, until none are.
    pub(super) fn fetch_icons(&mut self) -> Task<Message> {
        if !self.shown || self.fake {
            return Task::none();
        }
        let Some(linked) = self.linked.clone() else {
            return Task::none();
        };
        let wanted = self.wanted_icons();
        let next = self.icons.next(&wanted);
        if next.is_empty() {
            return Task::none();
        }
        self.icons.asking = true;
        let turn = self.turn;
        super::ask(
            move || async move {
                let one = |id: String| async {
                    let icon = api::icon(&linked, &id).await;
                    (id, icon)
                };
                let answers = futures::future::join_all(next.into_iter().map(one)).await;
                // One after another, so only one is unpacked at a time.
                let read = |(id, answer)| (id, read(answer));
                answers.into_iter().map(read).collect()
            },
            move |fetched| Message::Icons(turn, fetched),
        )
    }

    pub(super) fn got_icons(&mut self, fetched: Vec<(String, Fetched)>) -> Task<Message> {
        let lost = |what: &Fetched| matches!(what, Fetched::Failed(Error::Unreachable));
        let away = fetched.iter().any(|(_, what)| lost(what));
        let ended = |what: &Fetched| matches!(what, Fetched::Failed(Error::Ended(_)));
        if fetched.iter().any(|(_, what)| ended(what)) {
            return self.ended();
        }
        self.icons.take(fetched);
        // A server that doesn't answer is left alone until the next look.
        match away {
            true => Task::none(),
            false => self.fetch_icons(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Refusal;

    fn png(side: u32) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        let picture = ::image::DynamicImage::new_rgba8(side, side);
        picture
            .write_to(&mut png, ::image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    #[test]
    fn only_a_sensible_picture_is_shown() {
        let Fetched::Icon(Handle::Rgba { width, height, .. }) = read(Ok(png(512))) else {
            panic!("no picture");
        };
        assert_eq!((width, height), (96, 96));
        assert!(matches!(read(Ok(b"<svg/>".to_vec())), Fetched::None));
        assert!(matches!(read(Ok(png(5000))), Fetched::None)); // small as a file, large once unpacked
        let mut cut = png(64);
        cut.truncate(40);
        assert!(matches!(read(Ok(cut)), Fetched::None));
        let none = Error::Refused(Refusal {
            code: "no_icon".into(),
            message: String::new(),
        });
        assert!(matches!(read(Err(none)), Fetched::None));
        let lost = read(Err(Error::Unreachable));
        assert!(matches!(lost, Fetched::Failed(_)));
    }

    #[test]
    fn a_big_library_never_fills_the_memory() {
        let mut icons = Icons::default();
        let wanted: Vec<String> = (0..KEPT + 50).map(|n| n.to_string()).collect();
        let mut asked = 0;
        loop {
            let next = icons.next(&wanted);
            if next.is_empty() {
                break;
            }
            assert!(next.len() <= AT_ONCE);
            asked += next.len();
            icons.asking = true;
            assert!(icons.next(&wanted).is_empty()); // one lot at a time
            icons.take(next.into_iter().map(|id| (id, Fetched::None)).collect());
        }
        assert_eq!((asked, icons.kept.len()), (KEPT, KEPT));
        // What left the library is dropped. What failed waits for the next whole look.
        assert_eq!(icons.next(&["new".into()]), ["new"]);
        assert!(icons.kept.is_empty());
        icons.take(vec![("new".into(), Fetched::Failed(Error::Unreachable))]);
        assert!(icons.next(&["new".into()]).is_empty());
        icons.renew();
        assert_eq!(icons.next(&["new".into()]), ["new"]);
    }

    /// An older server says nothing about icons, so it's never asked for one.
    #[test]
    fn an_icon_comes_from_the_copy_or_its_app() {
        let mut page = Server::preview();
        page.preview_link(crate::server::Mode::Token);
        let fleet = page.fleet.as_mut().unwrap();
        for app in fleet.apps.as_mut().unwrap() {
            app.has_icon = false;
        }
        assert!(page.wanted_icons().is_empty() && page.icon("a1").is_none());
        let apps = page.fleet.as_mut().unwrap().apps.as_mut().unwrap();
        apps.iter_mut().find(|app| app.id == "a2").unwrap().has_icon = true;
        assert_eq!(page.wanted_icons(), ["a2"]);
        page.icons.made_up("a2", &png(64));
        assert!(page.icon("a1").is_some() && page.icon("b1").is_none());
        page.forget();
        assert!(page.icons.kept.is_empty());
    }
}
