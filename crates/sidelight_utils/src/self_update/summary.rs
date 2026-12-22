//! What an update brings, in short, for the update box: a block in the release's notes that GitHub doesn't show,
//! `<!-- update-summary`, then a `<language>:` line before each language's `- ` points, up to `-->`.

use std::collections::BTreeMap;

/// The most points the box shows, and the most characters a point keeps.
pub const MOST_POINTS: usize = 3;
const LONGEST_POINT: usize = 200;

/// Each language's points, by its `locales/` name (`en`, `de`, `zh_cn`, ...).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary(BTreeMap<String, Vec<String>>);

impl Summary {
    /// The first block in `notes`; none if there is no block or it never ends before another comment starts.
    pub fn read(notes: &str) -> Self {
        let Some((_, block)) = notes.split_once("<!-- update-summary") else {
            return Self::default();
        };
        let Some((block, _)) = block
            .split_once("-->")
            .filter(|(block, _)| !block.contains("<!--"))
        else {
            return Self::default();
        };
        let mut summary = Self::default();
        let mut language = None;
        for line in block.lines().map(str::trim) {
            if let Some(code) = line.strip_suffix(':').filter(|code| is_code(code)) {
                language = Some(summary.0.entry(code.to_lowercase()).or_default());
            } else if let (Some(point), Some(points)) = (line.strip_prefix("- "), &mut language) {
                // One space between words, as the box wraps and cuts them.
                let point = point.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                let point: String = point.chars().take(LONGEST_POINT).collect();
                if !point.is_empty() {
                    points.push(point);
                }
            }
        }
        summary.0.retain(|_, points| !points.is_empty());
        summary
    }

    /// The points in `language`, else in English, else none.
    pub fn points(&self, language: &str) -> &[String] {
        let points = self.0.get(language).or_else(|| self.0.get("en"));
        points.map_or(&[], |points| &points[..points.len().min(MOST_POINTS)])
    }

    /// Every language with its points.
    pub fn languages(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.0
            .iter()
            .map(|(code, points)| (code.as_str(), points.as_slice()))
    }
}

/// A language's name as `locales/` names it: letters and an underscore.
fn is_code(text: &str) -> bool {
    (2..=5).contains(&text.len()) && text.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(summary: &Summary, language: &str) -> Vec<String> {
        summary.points(language).to_vec()
    }

    const NOTES: &str = "## Sidelight 1.1.0\n\nAll the details.\n\n<!-- update-summary\nen:\n- Install from your phone\n\
        - Your own certificate\n\nde:\n- Vom Telefon installieren\n-->\n";

    #[test]
    fn a_no_break_space_stays_one() {
        let notes = "<!-- update-summary\nfr:\n-  Nouveau\u{a0}:   «\u{a0}Installer\u{a0}» \n-->";
        assert_eq!(
            points(&Summary::read(notes), "fr"),
            ["Nouveau\u{a0}: «\u{a0}Installer\u{a0}»"]
        );
    }

    #[test]
    fn reads_each_languages_points() {
        let summary = Summary::read(NOTES);
        assert_eq!(
            points(&summary, "en"),
            ["Install from your phone", "Your own certificate"]
        );
        assert_eq!(points(&summary, "de"), ["Vom Telefon installieren"]);
        assert_eq!(summary.languages().count(), 2);
    }

    #[test]
    fn windows_line_endings() {
        let summary = Summary::read(&NOTES.replace('\n', "\r\n"));
        assert_eq!(
            points(&summary, "en"),
            ["Install from your phone", "Your own certificate"]
        );
    }

    #[test]
    fn no_end_means_none() {
        let summary =
            Summary::read("<!-- update-summary\nen:\n- One\n\n## The rest of the notes\n- Two\n");
        assert_eq!(summary, Summary::default());
        assert!(summary.points("en").is_empty());
    }

    #[test]
    fn none_when_no_block() {
        assert_eq!(
            Summary::read("## Sidelight 1.0.1\n- A fix\n"),
            Summary::default()
        );
        assert_eq!(Summary::read(""), Summary::default());
    }

    #[test]
    fn shows_three_points() {
        let summary = Summary::read("<!-- update-summary\nen:\n- 1\n- 2\n- 3\n- 4\n-->");
        assert_eq!(points(&summary, "en"), ["1", "2", "3"]);
        assert_eq!(summary.languages().next().unwrap().1.len(), 4);
    }

    #[test]
    fn long_point_capped_at_200_characters() {
        let long = "é".repeat(250);
        let summary = Summary::read(&format!("<!-- update-summary\nen:\n- {long}\n-->"));
        assert_eq!(summary.points("en")[0], "é".repeat(200));
    }

    #[test]
    fn unknown_lines_skipped() {
        let notes = "<!-- update-summary\n- before any language\nen:\nsome words\n-   Spaced out  \n-\n- \nzh_cn:\n- 从手机安装\n-->\nen:\n- after the end\n";
        let summary = Summary::read(notes);
        assert_eq!(points(&summary, "en"), ["Spaced out"]);
        assert_eq!(points(&summary, "zh_cn"), ["从手机安装"]);
        assert_eq!(summary.languages().count(), 2);
    }

    #[test]
    fn the_first_block_wins() {
        let notes =
            "<!-- update-summary\nen:\n- First\n-->\n<!-- update-summary\nen:\n- Second\n-->";
        assert_eq!(points(&Summary::read(notes), "en"), ["First"]);
    }

    #[test]
    fn falls_back_to_english() {
        let summary = Summary::read(NOTES);
        assert_eq!(
            points(&summary, "fr"),
            ["Install from your phone", "Your own certificate"]
        );
        let german_only = Summary::read("<!-- update-summary\nde:\n- Nur Deutsch\n-->");
        assert!(german_only.points("fr").is_empty());
    }

    #[test]
    fn spaces_in_a_point_are_single() {
        let notes = "<!-- update-summary\nen:\n- Sign  apps\twith  your\rown certificate\n-->";
        assert_eq!(
            points(&Summary::read(notes), "en"),
            ["Sign apps with your own certificate"]
        );
    }

    #[test]
    fn a_mistyped_end_means_none() {
        let notes = "<!-- update-summary\nen:\n- One\n\u{2014}>\n\nFixed a crash\n<!-- a note -->";
        assert_eq!(Summary::read(notes), Summary::default());
    }

    #[test]
    fn only_dash_space_lines_are_points() {
        let notes = "<!-- update-summary\nen:\n-dashed\n---\n- Kept\n-->";
        assert_eq!(points(&Summary::read(notes), "en"), ["Kept"]);
    }
}
