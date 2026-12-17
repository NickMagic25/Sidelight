//! The update box: a newer Sidelight on GitHub, offered over the window before anything else can be pressed; then
//! its download and install, or why it stopped.
use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Column, button, column, container, hover, progress_bar, row, text};
use iced::{Element, Padding};
use rust_i18n::t;

use super::parts;
use crate::appearance::{
    self, INTER, INTER_SEMIBOLD, Look, Symbol, balance, chinese_or_japanese, fit, style, symbol,
};

/// The box's width, and the room its words have beside the title's mark.
const WIDTH: f32 = 400.0;
const PAD: f32 = 18.0;
const INDENT: f32 = 25.0;
pub(crate) const WORDS_W: f32 = WIDTH - 2.0 * PAD - INDENT;
/// The offered box's title and words, so the working steps keep the box the same size.
const BODY_H: f32 = 69.0;
/// A line of the box's words, and the room a summary line's dot takes.
const LINE_H: f32 = appearance::TEXT * 1.45;
const DOT: f32 = 13.0;

/// Where an offered update stands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stage {
    Offered,
    Downloading {
        done: u64,
        total: u64,
    },
    /// Windows' admin box is showing, for the installed copy's installer.
    Allow,
    /// Checked and being put in place; Sidelight closes and opens again.
    Installing,
    /// Stopped, with the reason in plain words; nothing was changed.
    Failed(String),
}

#[derive(Debug, Clone)]
pub(crate) struct UpdateBox {
    pub version: String,
    /// The summary's points in this language.
    pub summary: Vec<String>,
    pub stage: Stage,
    /// Measured when first drawn: fonts load with a window.
    shown: std::cell::OnceCell<Vec<String>>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Later,
    Update,
    WhatsNew,
    Cancel,
    /// The tray's Update Available: the box, even after Later.
    Show,
}

impl UpdateBox {
    pub fn new(version: String, summary: Vec<String>, stage: Stage) -> Self {
        let shown = Default::default();
        UpdateBox {
            version,
            summary,
            stage,
            shown,
        }
    }

    fn points_shown(&self) -> &[String] {
        self.shown
            .get_or_init(|| self.summary.iter().map(|point| shown(point)).collect())
    }

    /// The offered box's title and words: the summary's lines in place of the question's one.
    fn body_height(&self) -> f32 {
        if self.summary.is_empty() {
            return BODY_H;
        }
        let lines: usize = self
            .points_shown()
            .iter()
            .map(|point| point.lines().count())
            .sum();
        BODY_H + (lines as f32 - 1.0) * LINE_H + (self.summary.len() as f32 - 1.0) * 4.0
    }

    pub fn view(&self, look: Look) -> Element<'_, Message> {
        let mb = |bytes: u64| (bytes as f64 / 1e6).round() as u64;
        let (top, answers) = match &self.stage {
            Stage::Offered => (
                headed(
                    (Symbol::Import, look.accent),
                    t!("update_title", version = &self.version).into(),
                    match self.summary.is_empty() {
                        true => column![
                            said(look, t!("update_message").into()),
                            notes_link(look, t!("update_whats_new").into())
                        ],
                        false => column![
                            points(look, self.points_shown()),
                            notes_link(look, t!("update_release_notes").into())
                        ],
                    }
                    .spacing(8),
                ),
                parts::choices(
                    look,
                    (t!("update_later").into(), Some(Message::Later)),
                    (t!("update_now").into(), Some(Message::Update)),
                ),
            ),
            Stage::Failed(why) => (
                headed(
                    (Symbol::Alert, look.amber_dot),
                    t!("update_failed_title").into(),
                    column![said(look, why.clone())],
                ),
                parts::choices(
                    look,
                    (t!("update_close").into(), Some(Message::Later)),
                    (t!("devsvc_try_again").into(), Some(Message::Update)),
                ),
            ),
            // Once Update is pressed: only how it's going, in the middle. Once the download is checked, the swap
            // runs to its end.
            stage => {
                let (headline, bar, below) = match *stage {
                    Stage::Downloading { done, total } => (
                        t!("update_downloading"),
                        Some(done as f32 / total.max(1) as f32),
                        t!(
                            "devsvc_downloading_help",
                            done = mb(done),
                            total = mb(total)
                        ),
                    ),
                    Stage::Allow => (t!("update_allow"), None, t!("update_allow_help")),
                    _ => (t!("update_installing"), Some(1.0), t!("update_reopens")),
                };
                let mut going = column![
                    text(headline)
                        .size(appearance::TEXT_TITLE)
                        .font(INTER_SEMIBOLD)
                        .color(look.text)
                ]
                .spacing(10)
                .align_x(Center);
                if let Some(done) = bar {
                    going = going.push(
                        progress_bar(0.0..=1.0, done)
                            .girth(6.0)
                            .style(move |_| style::bar(look, 6.0)),
                    );
                }
                let going = going.push(text(below).size(12.5).color(look.dim));
                (
                    container(going)
                        .center_x(Fill)
                        .center_y(self.body_height())
                        .into(),
                    parts::choices(
                        look,
                        (
                            t!("cancel").into(),
                            matches!(stage, Stage::Downloading { .. }).then_some(Message::Cancel),
                        ),
                        (t!("update_updating").into(), None),
                    ),
                )
            }
        };
        // A summary's words take the room the working steps are given, so the box keeps its size.
        let top = match self.stage {
            Stage::Offered if !self.summary.is_empty() => {
                container(top).height(self.body_height()).into()
            }
            _ => top,
        };
        let dialog = container(column![top, answers].spacing(16).width(Fill))
            .width(WIDTH)
            .padding(Padding::new(PAD).bottom(16.0))
            .style(move |_| style::menu_box(look, 14.0));
        // Over the whole window, title bar too; opaque, so nothing behind it can be pressed meanwhile.
        iced::widget::opaque(
            container(dialog)
                .center(Fill)
                .style(move |_| style::scrim(look)),
        )
    }
}

/// A summary point wrapped evenly in the room beside its dot.
fn wrapped(point: &str) -> String {
    balance(point, WORDS_W - DOT, appearance::TEXT, INTER)
}

/// A point as the box shows it: wrapped evenly in at most two lines, each inside the room (a cut one ends "…").
fn shown(point: &str) -> String {
    let room = WORDS_W - DOT;
    let fitted = |line: &str| fit(line, room, appearance::TEXT, INTER);
    let balanced = wrapped(point);
    let mut lines = balanced.lines();
    let first = lines.next().unwrap_or_default();
    let Some(second) = lines.next() else {
        return fitted(first);
    };
    if lines.next().is_none() {
        return format!("{}\n{}", fitted(first), fitted(second));
    }
    // Longer: the second line holds as much of the rest as fits, cut at a word's end where words are spaced.
    let rest = point.strip_prefix(first).map_or_else(
        || balanced[first.len()..].replace('\n', " "),
        str::to_string,
    );
    let rest = rest.trim_start();
    let cut = fitted(rest);
    let mut kept = cut.strip_suffix('…').unwrap_or(&cut);
    if !point.chars().any(chinese_or_japanese)
        && !rest[kept.len()..].starts_with(' ')
        && let Some(space) = kept.rfind(' ')
    {
        kept = &kept[..space];
    }
    let kept = kept.trim_end_matches([' ', ',', ';', ':', '.', '、', '，', '،', '。']);
    format!("{}\n{kept}…", fitted(first))
}

/// The language the app's words are in: the `locales/` file `locale` reads from (English when none).
fn in_use_for(locale: &str) -> String {
    let name = t!("_language_name", locale = locale);
    rust_i18n::available_locales!()
        .into_iter()
        .find(|code| t!("_language_name", locale = code) == name)
        .map_or("en".into(), |code| code.to_string())
}

/// The summary's points in the language of the app's words.
pub(crate) fn summary_in_use(summary: &sidelight_utils::self_update::Summary) -> Vec<String> {
    summary.points(&in_use_for(&rust_i18n::locale())).to_vec()
}

/// The summary: a dot before each point.
fn points<'a>(look: Look, summary: &[String]) -> Column<'a, Message> {
    let line = |words: String| {
        text(words)
            .size(appearance::TEXT)
            .line_height(1.45)
            .color(look.dim)
    };
    let points = summary
        .iter()
        .map(|point| row![container(line("•".into())).width(DOT), line(point.clone())].into());
    Column::with_children(points).spacing(4)
}

/// The mark and title, with the words under the title.
fn headed<'a>(
    (mark, tint): (Symbol, iced::Color),
    title: String,
    words: Column<'a, Message>,
) -> Element<'a, Message> {
    column![
        row![
            symbol(mark, 16.0, tint),
            text(title).size(14).font(INTER_SEMIBOLD),
        ]
        .spacing(9)
        .align_y(Center),
        container(words).padding(Padding::ZERO.top(8).left(INDENT)),
    ]
    .into()
}

/// Words under a title, each sentence the box sets on its own line wrapped evenly.
fn said<'a>(look: Look, words: String) -> Element<'a, Message> {
    let lines: Vec<String> = words
        .lines()
        .map(|line| balance(line, WORDS_W, appearance::TEXT, INTER))
        .collect();
    text(lines.join("\n"))
        .size(appearance::TEXT)
        .line_height(1.45)
        .color(look.dim)
        .into()
}

/// The release's page on GitHub ("What's New", or "Release Notes" under a summary), dim, and the text colour under
/// the pointer.
fn notes_link(look: Look, label: String) -> Element<'static, Message> {
    let drawn = move |colour| {
        button(
            row![
                symbol(Symbol::Link, 13.0, colour),
                text(label.clone()).size(12)
            ]
            .spacing(6)
            .align_y(Center),
        )
        .padding(0)
        .style(move |_, status| button::Style {
            text_color: colour,
            ..style::bare(look, status)
        })
        .on_press(Message::WhatsNew)
    };
    hover(drawn(look.dim), drawn(look.text))
}

/// Test builds: `SIDELIGHT_PREVIEW_UPDATE` = `offered`, `downloading`, `allow`, `installing` or `failed` shows the
/// box in that state, offering 1.1.0.
pub(crate) fn preview() -> Option<UpdateBox> {
    option_env!("SIDELIGHT_TEST_SWITCHES")?;
    let stage = match std::env::var("SIDELIGHT_PREVIEW_UPDATE").ok()?.as_str() {
        "offered" => Stage::Offered,
        "downloading" => Stage::Downloading {
            done: 13_400_000,
            total: 36_600_000,
        },
        "allow" => Stage::Allow,
        "installing" => Stage::Installing,
        "failed" => Stage::Failed(t!("update_failed_download").into()),
        _ => return None,
    };
    // SIDELIGHT_PREVIEW_SUMMARY: example points, English or German.
    let summary = match std::env::var_os("SIDELIGHT_PREVIEW_SUMMARY") {
        None => Vec::new(),
        Some(_) if &*rust_i18n::locale() == "de" => vec![
            "Apps direkt vom iPhone oder iPad installieren".into(),
            "Apps mit deinem eigenen Entwicklerzertifikat signieren".into(),
            "Sidelight läuft jetzt auch unter Linux".into(),
        ],
        Some(_) => vec![
            "Install apps straight from your iPhone or iPad".into(),
            "Sign apps with your own developer certificate".into(),
            "Sidelight now runs on Linux".into(),
        ],
    };
    Some(UpdateBox::new("1.1.0".into(), summary, stage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::{TEXT_TITLE, text_width};

    fn load_inter() {
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(
                include_bytes!("../appearance/InterVariable.ttf")
                    .as_slice()
                    .into(),
            );
    }

    /// Every language keeps the box one size from offer to install (titles, the question and each step's two lines
    /// on one line each, every label inside its button) and says why it stopped in at most two lines a sentence:
    /// measured in Inter, with 4 points spare for Windows' rendering.
    #[test]
    fn every_translation_keeps_the_box_its_size() {
        use appearance::TEXT;
        load_inter();
        const SPARE: f32 = 4.0;
        let (beside_mark, across) = (WIDTH - 2.0 * PAD - 16.0 - 9.0, WIDTH - 2.0 * PAD);
        let button = (across - 10.0) / 2.0 - 2.0 * 10.0;
        let failures = [
            "update_failed_download",
            "update_failed_saving",
            "update_failed_check",
            "update_failed_allow",
            "update_failed_replace",
            "update_failed_move",
            "update_failed_installer",
            "update_failed_gone",
        ];
        let mut wrong = Vec::new();
        for locale in rust_i18n::available_locales!() {
            let said = |key: &str| {
                t!(
                    key,
                    locale = locale,
                    version = "1.10.0",
                    done = 100,
                    total = 100
                )
                .to_string()
            };
            let lines = [
                ("update_title", 14.0, INTER_SEMIBOLD, beside_mark),
                ("update_failed_title", 14.0, INTER_SEMIBOLD, beside_mark),
                ("update_release_notes", 12.0, INTER, WORDS_W - 13.0 - 6.0),
                ("update_message", TEXT, INTER, WORDS_W),
                ("update_downloading", TEXT_TITLE, INTER_SEMIBOLD, across),
                ("update_allow", TEXT_TITLE, INTER_SEMIBOLD, across),
                ("update_installing", TEXT_TITLE, INTER_SEMIBOLD, across),
                ("devsvc_downloading_help", 12.5, INTER, across),
                ("update_allow_help", 12.5, INTER, across),
                ("update_reopens", 12.5, INTER, across),
                ("update_later", TEXT, INTER_SEMIBOLD, button),
                ("update_now", TEXT, INTER_SEMIBOLD, button),
                ("update_close", TEXT, INTER_SEMIBOLD, button),
                ("devsvc_try_again", TEXT, INTER_SEMIBOLD, button),
                ("cancel", TEXT, INTER_SEMIBOLD, button),
                ("update_updating", TEXT, INTER_SEMIBOLD, button),
            ];
            for (key, size, font, room) in lines {
                let words = said(key);
                let width = text_width(&words, size, font);
                if width > room - SPARE || words.contains(key) {
                    wrong.push(format!("{locale} {key}: {width:.0} > {room:.0}: {words}"));
                }
            }
            for key in failures.into_iter().chain(["update_tray", "update_notice"]) {
                let words = said(key);
                let long = words
                    .lines()
                    .any(|line| balance(line, WORDS_W - SPARE, TEXT, INTER).lines().count() > 2);
                if long || words.contains(key) {
                    wrong.push(format!("{locale} {key}: {words}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Every point is drawn as the box counts it: at most two lines, each inside the room beside its dot as iced lays it
    /// out (a long one cut, ending "…", Chinese and Japanese filling the second line); a short one is only balanced.
    #[test]
    fn points_fit_the_box() {
        use iced::advanced::graphics::text::Paragraph;
        use iced::advanced::text::{self, Paragraph as _};
        load_inter();
        let room = WORDS_W - DOT;
        let drawn = |content: &str| {
            let paragraph = Paragraph::with_text(text::Text {
                content,
                bounds: iced::Size::new(room, f32::INFINITY),
                size: appearance::TEXT.into(),
                line_height: text::LineHeight::Relative(1.45),
                font: INTER,
                align_x: text::Alignment::Default,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::default(),
                wrapping: text::Wrapping::Word,
            });
            paragraph.buffer().layout_runs().count()
        };
        let long = [
            "Sign apps with your own developer certificate, keep them renewed in the background and refresh them from \
             anywhere at all",
            "自分の開発者証明書でアプリに署名し、バックグラウンドで更新を続け、どこからでもアプリを更新できます。\
             設定は一度だけで、あとは自動で続きます。",
            "自分の開発者証明書でアプリに署名し、バックグラウンドで iPhone と iPad のアプリを更新し続け、\
             どこからでもApple IDで更新できます。",
            "Alle Einzelheiten, und noch viel mehr: https://github.com/second-light/sidelight/releases/tag/v1.1.0",
            "https://github.com/second-light/sidelight/releases/tag/v1.1.0",
            "Verbesserungen der Entwicklerzertifikatsverwaltungsoberflächenkomponenten",
        ];
        let no_spaces = "a".repeat(200);
        for point in long.iter().copied().chain([no_spaces.as_str()]) {
            let shown = shown(point);
            let lines: Vec<&str> = shown.lines().collect();
            assert!(lines.len() <= 2, "{shown}");
            for line in &lines {
                assert!(text_width(line, appearance::TEXT, INTER) <= room, "{line}");
                assert_eq!(drawn(line), 1, "{line}");
            }
            assert_eq!(drawn(&shown), lines.len(), "{shown}");
        }
        for point in &long[..3] {
            let shown = shown(point);
            let second = shown.lines().nth(1).unwrap();
            assert!(second.ends_with('…'), "{shown}");
            assert!(
                text_width(second, appearance::TEXT, INTER) > room * 0.75,
                "{shown}"
            );
        }
        let short = "Install apps straight from your iPhone or iPad";
        assert_eq!(shown(short), wrapped(short));
    }

    /// Points are measured when drawn: fonts load with a window, maybe after the check (started in the tray).
    #[test]
    fn the_box_measures_its_points_when_drawn() {
        use sidelight_utils::self_update::Summary;
        load_inter();
        let long = "Sign apps with your own developer certificate, keep them renewed in the background and refresh them \
                    from anywhere at all";
        let summary = Summary::read(&format!("<!-- update-summary\nen:\n- {long}\n-->"));
        assert_eq!(summary_in_use(&summary), [long]);
        let update = UpdateBox::new("1.1.0".into(), summary_in_use(&summary), Stage::Offered);
        assert_eq!(update.points_shown(), [shown(long)]);
    }

    /// The summary comes in the language of the box's own words.
    #[test]
    fn the_summary_is_in_the_words_language() {
        for code in rust_i18n::available_locales!() {
            assert_eq!(in_use_for(&code), code.as_ref());
        }
        assert_eq!(in_use_for("de-AT"), "de");
        assert_eq!(in_use_for("xx"), "en");
    }

    /// At each release: `SIDELIGHT_RELEASE_NOTES=<the draft notes> cargo test -p sidelight release_summary --
    /// --ignored` checks the notes' summary as the box will show it: every language there, at most three points, English
    /// points on one line and every other point within two, no line wider than the box.
    #[test]
    #[ignore]
    fn release_summary() {
        use sidelight_utils::self_update::{MOST_POINTS, Summary};
        load_inter();
        let notes = std::env::var("SIDELIGHT_RELEASE_NOTES").expect("SIDELIGHT_RELEASE_NOTES");
        let read = std::fs::read_to_string(&notes);
        let summary = Summary::read(&read.unwrap_or_else(|error| panic!("{notes}: {error}")));
        let codes = rust_i18n::available_locales!();
        let mut wrong: Vec<String> = codes
            .iter()
            .filter(|code| summary.languages().all(|(has, _)| has != code.as_ref()))
            .map(|code| format!("{code}: missing"))
            .collect();
        for (code, points) in summary.languages() {
            if !codes.iter().any(|known| known == code) {
                wrong.push(format!("{code}: not one of Sidelight's languages"));
            }
            if points.len() > MOST_POINTS {
                wrong.push(format!("{code}: {} points", points.len()));
            }
            let most = if code == "en" { 1 } else { 2 };
            let room = WORDS_W - DOT - 4.0;
            for point in points {
                let lines = balance(point, room, appearance::TEXT, INTER);
                if lines.lines().count() > most {
                    wrong.push(format!("{code}: more than {most} line(s): {point}"));
                }
                if lines
                    .lines()
                    .any(|line| text_width(line, appearance::TEXT, INTER) > room)
                {
                    wrong.push(format!("{code}: wider than the box: {point}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
