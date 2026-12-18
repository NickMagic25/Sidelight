//! The Install from a link box with a source pasted (AltStore, SideStore, Feather): Which app?, its search, the apps
//! that can't go on the chosen device, and the one warning for an app the source gives no checksum for.
use iced::widget::{Column, button, column, container, image, row, scrollable};
use iced::{Center, Element, Fill, Shrink};
use rust_i18n::t;

use super::github_link::{Message, mb};
use super::parts::{self, help, labelled, lined, text_field, words};
use crate::appearance::{self, INTER_MEDIUM, Look, radio, style};

/// An app a source lists, as Which app? shows it.
#[derive(Debug, Clone)]
pub struct Listed {
    pub name: String,
    pub developer: String,
    pub version: String,
    pub size: u64,
    /// The source puts it out as a test version (`beta`, or a nightly or alpha track).
    pub test: bool,
    /// The source gives the download's SHA-256.
    pub checksum: bool,
    /// Why it can't go on the chosen device, if it can't.
    pub unfit: Option<String>,
    /// Its icon, once fetched (a list with icons shows the empty tile until then).
    pub icon: Option<image::Handle>,
}

/// A source read: its name and apps, what's typed in its search, and whether the no-checksum warning has shown.
#[derive(Debug, Clone, Default)]
pub struct SourceList {
    pub name: String,
    pub apps: Vec<Listed>,
    pub search: String,
    pub warned: bool,
    /// The list shows each app's icon.
    pub icons: bool,
}

/// Past this many apps, the list gets a search field.
const SEARCH_FROM: usize = 8;
/// A source's name is cut here with an ellipsis, and a developer's and a version under an app's name.
const NAME_MOST: usize = 32;
const DEVELOPER_MOST: usize = 18;
const VERSION_MOST: usize = 12;
/// Each app's row.
const ROW: f32 = 48.0;
/// The list's most height: four rows, the lines between them and its border, then it scrolls.
const LIST_MOST: f32 = 4.0 * ROW + 3.0 + 2.0;

/// A source's name as the box and the install page show it.
pub fn short_name(name: &str) -> String {
    cut(name, NAME_MOST)
}

fn cut(name: &str, most: usize) -> String {
    match name.chars().count() > most {
        true => format!(
            "{}…",
            name.chars().take(most - 1).collect::<String>().trim_end()
        ),
        false => name.into(),
    }
}

/// An address's host, as a source's row names it.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#', ':']).next().unwrap_or(rest)
}

impl SourceList {
    /// The apps the search lets through, with their place in the source.
    pub fn shown(&self) -> Vec<(usize, &Listed)> {
        let typed = self.search.trim().to_lowercase();
        self.apps
            .iter()
            .enumerate()
            .filter(|(_, a)| typed.is_empty() || a.name.to_lowercase().contains(&typed))
            .collect()
    }

    /// The source's line, its parts and the buttons' Next words, for the box at its Which app? step.
    pub fn view<'a>(
        &'a self,
        look: Look,
        chosen: usize,
        refusal: Option<String>,
    ) -> (String, Column<'a, Message>, String) {
        let name = short_name(&self.name);
        let line = match self.apps.len() {
            1 => t!("source_box_one_app", source = name),
            count => t!("source_box_apps", source = name, count = count),
        }
        .to_string();
        let mut body = Column::new().spacing(12);
        if self.apps.len() > SEARCH_FROM {
            let hint = t!("source_box_search", count = self.apps.len());
            let field = text_field(look, &hint, &self.search)
                .on_input(Message::Search)
                .width(Fill);
            body = body.push(appearance::field_ring(look, field));
        }
        let shown = self.shown();
        let mut list = Column::new();
        for (n, (i, app)) in shown.iter().enumerate() {
            if n > 0 {
                list = list.push(parts::line(look));
            }
            list = list.push(entry(look, app, *i == chosen, *i, self.icons));
        }
        if shown.is_empty() {
            let none = t!("source_box_none_found", typed = self.search.trim());
            list = list
                .push(container(lined(words(none, appearance::TEXT, look.dim))).padding([14, 12]));
        }
        let list = container(
            scrollable(list)
                .direction(scrollable::Direction::Vertical(style::scrollbar()))
                .style(move |_, status| style::scroll(look, status, 1.0, 1.0))
                .height(Shrink),
        )
        .max_height(LIST_MOST)
        .padding(1)
        .style(move |_| style::group(look));
        let keeps = words(t!("source_box_which_help"), appearance::TEXT_HELP, look.dim);
        let warning = self.warned.then(|| {
            let app = self.apps.get(chosen).map_or("", |a| a.name.as_str());
            let said = t!("source_box_no_checksum", source = name, app = app);
            lined(words(said, appearance::TEXT_HELP, look.amber_text))
        });
        body = body.push(labelled(
            look,
            t!("source_box_which"),
            column![list, lined(keeps)]
                .push(warning)
                .push(refusal.map(|r| lined(help(r, look.red))))
                .spacing(6),
        ));
        let next = match self.warned {
            true => t!("source_box_install_anyway"),
            false => t!("github_box_next"),
        };
        (line, body, next.into())
    }
}

/// One app's row: its ring, its name over its maker and version (or why it can't go on), its size.
fn entry<'a>(look: Look, app: &'a Listed, on: bool, i: usize, icons: bool) -> Element<'a, Message> {
    let ink = match app.unfit {
        Some(_) => look.dim,
        None => look.text,
    };
    let below = match &app.unfit {
        Some(why) => why.clone(),
        None if app.test => t!(
            "source_app_test",
            developer = cut(&app.developer, DEVELOPER_MOST),
            version = cut(&app.version, VERSION_MOST)
        )
        .into(),
        None => t!(
            "source_app_line",
            developer = cut(&app.developer, DEVELOPER_MOST),
            version = cut(&app.version, VERSION_MOST)
        )
        .into(),
    };
    let named = column![
        lined(words(app.name.clone(), appearance::TEXT, ink).font(INTER_MEDIUM)),
        lined(words(below, appearance::TEXT_HELP, look.dim)),
    ]
    .spacing(2);
    let size = (app.unfit.is_none() && app.size > 0)
        .then(|| words(mb(app.size), appearance::TEXT_HELP, look.dim));
    let alpha = if app.unfit.is_some() { 0.45 } else { 1.0 };
    let icon = icons.then(|| super::package::icon_picture(look, app.icon.clone(), 32.0, alpha));
    let line = row![radio(look, on && app.unfit.is_none())]
        .push(icon)
        .push(named)
        .push(size)
        .spacing(10)
        .align_y(Center);
    button(container(line).padding([0, 12]).height(ROW).center_y(ROW))
        .padding(0)
        .width(Fill)
        .style(move |_, s| style::bare(look, s))
        .on_press_maybe(app.unfit.is_none().then_some(Message::Chosen(i)))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_and_versions_are_cut() {
        assert_eq!(cut("Harbour", 22), "Harbour");
        assert_eq!(
            cut("0.6.2-nightly.2026.10.27.1", VERSION_MOST),
            "0.6.2-night…"
        );
        assert_eq!(short_name(&"ab ".repeat(20)).chars().count(), NAME_MOST);
        assert_eq!(
            host("https://apps.example.com:8443/s.json?x=1"),
            "apps.example.com"
        );
    }
}
