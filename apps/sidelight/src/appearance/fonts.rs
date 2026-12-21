use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use iced::{Font, font};

/// Inter (one variable file: the text engine draws each weight from it), and Hack for the UDID only.
pub(crate) const INTER: Font = Font::with_name("Inter Variable");
pub(crate) const INTER_MEDIUM: Font = Font {
    weight: font::Weight::Medium,
    ..INTER
};
pub(crate) const INTER_SEMIBOLD: Font = Font {
    weight: font::Weight::Semibold,
    ..INTER
};
pub(crate) const HACK: Font = Font::with_name("Hack");

/// The font files, handed to iced at start-up.
pub(crate) fn load_fonts() -> Vec<Cow<'static, [u8]>> {
    let files: [&'static [u8]; 2] = [
        include_bytes!("InterVariable.ttf"),
        include_bytes!("Hack-Regular.ttf"),
    ];
    files.map(Cow::Borrowed).into()
}

/// How wide `text` is drawn at `size` in `font` (its widest line), measured by the text engine that draws it.
pub(crate) fn text_width(text: &str, size: f32, font: Font) -> f32 {
    width_in(text, text, size, font)
}

/// How wide `part` of the words `whole` is drawn: `whole` decides the shaping, as it does when drawn.
fn width_in(part: &str, whole: &str, size: f32, font: Font) -> f32 {
    shaped(part, whole, size, font)
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0, f32::max)
}

/// `part` of `whole` laid out by the text engine that draws it, unwrapped (one line per paragraph). Shaped as iced
/// draws `whole` (`Shaping::Auto`): all-ASCII words without kerning, which makes them a little wider, others with it.
fn shaped(
    part: &str,
    whole: &str,
    size: f32,
    font: Font,
) -> iced::advanced::graphics::text::cosmic_text::Buffer {
    use iced::advanced::graphics::text::{cosmic_text as ct, font_system, to_attributes};
    let shaping = match whole.is_ascii() {
        true => ct::Shaping::Basic,
        false => ct::Shaping::Advanced,
    };
    let mut system = font_system().write().unwrap_or_else(|e| e.into_inner());
    let raw = system.raw();
    let mut buffer = ct::Buffer::new(raw, ct::Metrics::new(size, size * 1.3));
    buffer.set_size(raw, None, None);
    buffer.set_text(raw, part, &to_attributes(font), shaping, None);
    buffer
}

/// `text` in the fewest lines that fit `width`, each as near the same length as can be (the design's CSS
/// `text-wrap: balance`).
pub(crate) fn balance(text: &str, width: f32, size: f32, font: Font) -> String {
    type Key = (String, u32, u32, Font);
    static MADE: LazyLock<Mutex<HashMap<Key, String>>> = LazyLock::new(Default::default);
    let key = (text.to_string(), width.to_bits(), size.to_bits(), font);
    if let Some(found) = MADE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    // Chinese and Japanese break between their own letters too, so their lines are measured from one shaping.
    let wide = text.chars().any(chinese_or_japanese);
    let (paragraphs, x) = match wide {
        true => (pieces(text), positions(text, size, font)),
        false => Default::default(),
    };
    let wrap = |w: f32| {
        let mut lines: Vec<String> = Vec::new();
        if wide {
            // Within a point of the room, measured exactly: a line drawn a hair too wide would be wrapped again.
            let fits = |a: usize, b: usize| match (x.get(&a), x.get(&b)) {
                (Some(start), Some(end)) if (end - start - w).abs() > 1.0 => end - start <= w,
                _ => width_in(&text[a..b], text, size, font) <= w,
            };
            for paragraph in &paragraphs {
                let mut line: Option<(usize, usize)> = None;
                for words in paragraph {
                    let (start, end) = (words[0].start, words[words.len() - 1].end);
                    // A Latin phrase ("Apple ID") moves whole; only one too long for any line breaks at its spaces.
                    let whole = [start..end];
                    let parts = match line.is_some_and(|(a, _)| fits(a, end)) || fits(start, end) {
                        true => &whole[..],
                        false => &words[..],
                    };
                    for part in parts {
                        line = match line {
                            Some((a, _)) if fits(a, part.end) => Some((a, part.end)),
                            Some((a, b)) => {
                                lines.push(text[a..b].to_string());
                                Some((part.start, part.end))
                            }
                            None => Some((part.start, part.end)),
                        };
                    }
                }
                lines.extend(line.map(|(a, b)| text[a..b].to_string()));
            }
            return lines;
        }
        // A no-break space ("7\u{a0}DAYS") keeps its words together, as the text engine itself does.
        for word in text
            .split(|c: char| c.is_whitespace() && c != '\u{a0}')
            .filter(|w| !w.is_empty())
        {
            match lines.last_mut() {
                Some(line) if width_in(&format!("{line} {word}"), text, size, font) <= w => {
                    line.push(' ');
                    line.push_str(word);
                }
                _ => lines.push(word.to_string()),
            }
        }
        lines
    };
    let count = wrap(width).len();
    let (mut low, mut high) = (0.0, width);
    for _ in 0..12 {
        let mid = (low + high) / 2.0;
        if wrap(mid).len() <= count {
            high = mid
        } else {
            low = mid
        }
    }
    let made = wrap(high).join("\n");
    MADE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, made.clone());
    made
}

/// Where Chinese or Japanese `text` may end a line: each paragraph's groups of words, as byte ranges without their
/// trailing spaces. A group ends between Chinese or Japanese letters where Unicode's line-breaking rules allow (never
/// before "。" or "、", never after "（"), at a space beside one of them, and at "\n"; a space between Latin words
/// ("Apple ID") only splits words inside a group.
fn pieces(text: &str) -> Vec<Vec<Vec<std::ops::Range<usize>>>> {
    use unicode_linebreak::BreakOpportunity::Mandatory;
    let wide = |c: Option<char>| c.is_some_and(chinese_or_japanese);
    let mut paragraphs = vec![vec![Vec::new()]];
    let mut start = 0;
    for (end, kind) in unicode_linebreak::linebreaks(text) {
        let piece = text[start..end].trim_end();
        let after = text[end..].chars().next();
        let ends_group = kind == Mandatory || wide(piece.chars().last()) || wide(after);
        if !ends_group && piece.len() == end - start {
            continue; // a Latin break without a space (after "-" or "/"): kept whole, as in other languages
        }
        let first = start + (piece.len() - piece.trim_start().len());
        let paragraph = paragraphs.last_mut().unwrap();
        if first < start + piece.len() {
            paragraph
                .last_mut()
                .unwrap()
                .push(first..start + piece.len());
        }
        if kind == Mandatory && after.is_some() {
            paragraphs.push(vec![Vec::new()]);
        } else if ends_group && !paragraph.last().unwrap().is_empty() {
            paragraph.push(Vec::new());
        }
        start = end;
    }
    for paragraph in &mut paragraphs {
        paragraph.retain(|words| !words.is_empty());
    }
    paragraphs
}

/// Where each letter of `text` starts and ends, by byte, laid out in one line per paragraph as the text engine draws it.
fn positions(text: &str, size: f32, font: Font) -> HashMap<usize, f32> {
    let mut x = HashMap::new();
    for run in shaped(text, text, size, font).layout_runs() {
        let line = text
            .lines()
            .take(run.line_i)
            .map(|l| l.len() + 1)
            .sum::<usize>();
        for glyph in run.glyphs {
            x.entry(line + glyph.start).or_insert(glyph.x);
            x.insert(line + glyph.end, glyph.x + glyph.w);
        }
    }
    x
}

/// A Chinese or Japanese letter or mark: Han, kana, their punctuation and full-width forms.
pub(crate) fn chinese_or_japanese(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// `text` cut to fit `width`, ending in "…" when cut (iced draws no ellipsis of its own). Kept, as names are few.
pub(crate) fn fit(text: &str, width: f32, size: f32, font: Font) -> String {
    type Key = (String, u32, u32, Font);
    static FITTED: LazyLock<Mutex<HashMap<Key, String>>> = LazyLock::new(Default::default);
    let key = (text.to_string(), width.to_bits(), size.to_bits(), font);
    if let Some(found) = FITTED.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |n: usize| format!("{}…", chars[..n].iter().collect::<String>().trim_end());
    let fitted = if chars.is_empty() || text_width(text, size, font) <= width {
        text.to_string()
    } else {
        let (mut lo, mut hi) = (0, chars.len() - 1);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if text_width(&cut(mid), size, font) <= width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        cut(lo)
    };
    FITTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, fitted.clone());
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_label_truncates() {
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(include_bytes!("./InterVariable.ttf").as_slice().into());
        let long = "iPhone 17 Pro Max of the Design Studio";
        let (size, font) = (13.0, INTER_SEMIBOLD);
        assert!(text_width("iPhone 17", size, font) > 40.0);
        assert_eq!(fit("iPhone 17", 120.0, size, font), "iPhone 17");
        let cut = fit(long, 120.0, size, font);
        assert!(
            cut.ends_with('…') && cut.chars().count() < long.chars().count(),
            "{cut}"
        );
        assert!(text_width(&cut, size, font) <= 120.0);
        let wider = fit(long, 160.0, size, font);
        assert!(wider.chars().count() > cut.chars().count(), "{wider}");
        assert_eq!(fit("", 10.0, size, font), "");
    }

    /// Every weight of Inter is drawn from its one file, even where the system has a font at exactly that weight
    /// (3rdparty cosmic-text's `default_font_match_key`: Windows drew semi-bold words in its Segoe UI Semibold).
    #[test]
    fn every_weight_is_drawn_in_inter() {
        use ct::Fallback as _;
        use iced::advanced::graphics::text::{cosmic_text as ct, to_attributes};
        let mut db = ct::fontdb::Database::new();
        db.load_font_data(include_bytes!("./InterVariable.ttf").to_vec());
        let inter = db.faces().next().unwrap().clone();
        // Stand-ins for the system's own font at the weights Inter's file isn't listed at.
        let system_font = ct::PlatformFallback.common_fallback()[0];
        for weight in [500, 600] {
            let mut face = inter.clone();
            face.families = vec![(system_font.into(), inter.families[0].1)];
            face.weight = ct::Weight(weight);
            db.push_face_info(face);
        }
        let mut system = ct::FontSystem::new_with_locale_and_db("en-US".into(), db);
        for font in [INTER, INTER_MEDIUM, INTER_SEMIBOLD] {
            let mut buffer = ct::Buffer::new(&mut system, ct::Metrics::new(13.0, 17.0));
            let attributes = to_attributes(font);
            buffer.set_text(
                &mut system,
                "Settings",
                &attributes,
                ct::Shaping::Basic,
                None,
            );
            let glyphs: Vec<_> = buffer.layout_runs().flat_map(|run| run.glyphs).collect();
            assert_eq!(glyphs.len(), 8);
            assert!(glyphs.iter().all(|g| g.font_id == inter.id), "{font:?}");
        }
    }

    /// A no-break space holds its words on one line wherever the lines break.
    #[test]
    fn a_no_break_space_is_never_a_line_break() {
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(include_bytes!("./InterVariable.ttf").as_slice().into());
        let said = "then tap the days button beside it (7\u{a0}DAYS, or 365\u{a0}DAYS with a paid Apple ID).";
        for width in (60..400).step_by(7) {
            let lines = balance(said, width as f32, 13.0, INTER);
            assert!(
                lines.contains("7\u{a0}DAYS") && lines.contains("365\u{a0}DAYS"),
                "{width}: {lines:?}"
            );
        }
    }

    /// Chinese and Japanese are balanced between their own letters, not only at spaces (which left "このApple" alone on
    /// a line and the rest in one run for iced to wrap), never inside "Apple ID", never before "。", and lose no words.
    #[test]
    fn chinese_and_japanese_lines_are_balanced() {
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(include_bytes!("./InterVariable.ttf").as_slice().into());
        let details = "インストールに失敗しました：The device refused the app because its provisioning profile for this Apple ID has expired.";
        for line in balance(details, 292.0, 13.0, INTER).lines() {
            assert!(text_width(line, 13.0, INTER) <= 292.0, "{line}");
        }
        for locale in ["ja", "zh_cn", "zh_tw"] {
            for key in [
                "progress_signing_blocked",
                "progress_three_apps",
                "login_only_set_to_fruit",
                "login_apple_limits",
                "cert_reset_message",
            ] {
                let text = rust_i18n::t!(key, locale = locale, ends = "2027/6/28").to_string();
                for width in [292.0, 320.0, 340.0] {
                    let made = balance(&text, width, 13.0, INTER);
                    let lines: Vec<&str> = made.lines().collect();
                    for (i, line) in lines.iter().enumerate() {
                        assert!(
                            text_width(line, 13.0, INTER) <= width,
                            "{locale} {key}: {line}"
                        );
                        assert!(
                            !line.starts_with(['。', '、', '，', '）']),
                            "{locale} {key}: {made}"
                        );
                        assert!(
                            !(line.ends_with("Apple")
                                && lines.get(i + 1).is_some_and(|l| l.starts_with("ID")))
                        );
                    }
                    let squeeze = |s: &str| s.split_whitespace().collect::<String>();
                    assert_eq!(squeeze(&made), squeeze(&text), "{locale} {key}");
                    let widths: Vec<f32> =
                        lines.iter().map(|l| text_width(l, 13.0, INTER)).collect();
                    let (short, long) = widths
                        .iter()
                        .fold((f32::MAX, 0f32), |(s, l), &w| (s.min(w), l.max(w)));
                    if lines.len() > 1 && !text.contains('\n') {
                        assert!(
                            short > long * 0.6,
                            "{locale} {key} at {width}: a short line in\n{made}"
                        );
                    }
                }
            }
        }
    }

    /// Words are drawn in the width they are measured at: balanced messages in every language keep their lines (all-ASCII
    /// words are drawn without kerning, so measuring them with it left "ID." alone under the install page's box), and
    /// names keep to one line.
    #[test]
    fn words_fit_the_width_they_are_measured_at() {
        use iced::advanced::graphics::text::Paragraph;
        use iced::advanced::text::{self, Paragraph as _};
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(include_bytes!("./InterVariable.ttf").as_slice().into());
        let drawn = |content: &str, size: f32, font: Font| {
            let room = text_width(content, size, font).ceil();
            let paragraph = Paragraph::with_text(text::Text {
                content,
                bounds: iced::Size::new(room, f32::INFINITY),
                size: size.into(),
                line_height: text::LineHeight::Relative(1.45),
                font,
                align_x: text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: text::Shaping::default(),
                wrapping: text::Wrapping::Word,
            });
            let lines = paragraph.buffer().layout_runs().count();
            assert_eq!(lines, content.lines().count(), "{content} in {room}");
        };
        let messages = [
            ("progress_signing_blocked", 386.0, 12.0),
            ("progress_not_trusted", 386.0, 12.0),
            ("progress_three_apps", 386.0, 12.0),
            ("login_locked", 386.0, 12.0),
            ("progress_keep_connected", 320.0, 12.0),
            ("login_only_set_to_fruit", 328.0, 13.0),
            ("login_two_fa_desc", 328.0, 13.0),
            ("login_two_fa_sms_desc", 328.0, 13.0),
        ];
        for locale in rust_i18n::available_locales!() {
            for (key, width, size) in messages {
                let words = rust_i18n::t!(key, locale = locale).to_string();
                drawn(&balance(&words, width, size, INTER), size, INTER);
            }
        }
        for name in [
            "iPhone 17 Pro Max",
            "Studio iPad Air",
            "WAVE Tablet",
            "More options",
        ] {
            drawn(name, 13.0, INTER_SEMIBOLD);
        }
    }

    /// Right-to-left words are drawn inside their own measured width, however much room they are offered, and wrapped
    /// lines of Arabic with English names in them stay inside the room they are given (3rdparty: iced_graphics and
    /// cosmic-text; without them Arabic button words were drawn on the next button and sentences ran off the window).
    #[test]
    fn right_to_left_text_stays_in_its_place() {
        use iced::advanced::graphics::text::Paragraph;
        use iced::advanced::text::{self, Paragraph as _};
        let reset = "يحتاج Sidelight إلى إعادة تعيين شهادتك. ستتوقف التطبيقات المثبّتة عبر SideStore أو AltStore عن العمل.";
        for (content, room) in [
            ("إلغاء", 600.0),
            ("استيراد Sidelight", 600.0),
            ("التحقق المُرسَل إلى جهازك:", 600.0),
            (reset, 339.0),
            (reset, 200.0),
        ] {
            for align_x in [
                text::Alignment::Default,
                text::Alignment::Left,
                text::Alignment::Center,
                text::Alignment::Right,
            ] {
                let paragraph = Paragraph::with_text(text::Text {
                    content,
                    bounds: iced::Size::new(room, f32::INFINITY),
                    size: 13.0.into(),
                    line_height: text::LineHeight::Relative(1.45),
                    font: INTER,
                    align_x,
                    align_y: iced::alignment::Vertical::Top,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::Word,
                });
                let width = paragraph.min_bounds().width;
                assert!(
                    width <= room,
                    "{content} ({align_x:?}): {width} wide in {room}"
                );
                for run in paragraph.buffer().layout_runs() {
                    for glyph in run.glyphs {
                        assert!(
                            glyph.x >= -0.5 && glyph.x + glyph.w <= width + 0.5,
                            "{content} ({align_x:?}): a letter at {} to {} outside 0 to {width}",
                            glyph.x,
                            glyph.x + glyph.w
                        );
                    }
                }
            }
        }
    }

    /// Runs `check` with lines holding Arabic laid out from the right (as in Arabic) or not, one test at a time, and
    /// sets it back to off even if `check` fails.
    fn laid_out_from_right<T>(on: bool, check: impl FnOnce() -> T) -> T {
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct Back;
        impl Drop for Back {
            fn drop(&mut self) {
                right_to_left(false);
            }
        }
        fn right_to_left(on: bool) {
            iced::advanced::graphics::text::set_right_to_left(on);
        }
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        right_to_left(on);
        let _back = Back;
        check()
    }

    /// `content` on one line as a text box holds it.
    fn one_line(content: &str) -> iced::advanced::graphics::text::Paragraph {
        use iced::advanced::text::{self, Paragraph as _};
        iced::advanced::graphics::text::Paragraph::with_text(text::Text {
            content,
            bounds: iced::Size::new(600.0, f32::INFINITY),
            size: 13.0.into(),
            line_height: text::LineHeight::Relative(1.45),
            font: INTER,
            align_x: text::Alignment::Default,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::Word,
        })
    }

    /// In Arabic a line starting with a name still reads from the right: the name first, on the right, then the date
    /// as day, month, year (3rdparty cosmic-text's `set_right_to_left`, and dates kept whole by `remote::date_with_year`).
    #[test]
    fn arabic_lines_starting_with_a_name_read_from_the_right() {
        // Whether the line reads from the right, and where each of `words` starts across it.
        let laid_out = |content: &str, words: &[&str]| {
            let paragraph = one_line(content);
            let run = paragraph.buffer().layout_runs().next().unwrap();
            let x = |word: &str| {
                let at = content.find(word).unwrap();
                let glyph = run.glyphs.iter().find(|g| (g.start..g.end).contains(&at));
                glyph.unwrap().x
            };
            (run.rtl, words.iter().map(|w| x(w)).collect::<Vec<_>>())
        };
        use chrono::TimeZone;
        let noon = chrono::Local
            .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .unwrap();
        let date = crate::screen::remote::date_with_year(noon.to_utc(), "ar");
        let line = format!("Provenance alpha · {date}");
        let words = ["Provenance", "16", "ديسمبر", "2026"];
        let ((rtl, x), english) = laid_out_from_right(true, || {
            let english = laid_out("Provenance alpha · 16 December 2026", &[]).0;
            (laid_out(&line, &words), english)
        });
        let off = laid_out_from_right(false, || laid_out(&line, &[]).0);
        // From the right: the name, the day, the month, the year.
        let read_from_right = x.windows(2).all(|pair| pair[0] > pair[1]);
        assert!(rtl && read_from_right, "{line}: {words:?} at {x:?}");
        assert!(
            !english,
            "a line with no Arabic in it keeps reading from the left"
        );
        assert!(!off, "the switch off: from the first letter, as before");
    }

    /// A text box's cursor sits just after the letter before it, whichever way its part of the line reads (3rdparty
    /// iced_graphics' `grapheme_position`): across "iPhone" from the left, across "أحمد" from the right.
    #[test]
    fn the_cursor_follows_the_letters_in_either_direction() {
        use iced::advanced::text::Paragraph as _;
        let name = "iPhone أحمد";
        let places = || {
            let paragraph = one_line(name);
            let at = |i| paragraph.grapheme_position(0, i).unwrap().x;
            (0..=name.chars().count()).map(at).collect::<Vec<_>>()
        };
        for arabic in [false, true] {
            let x = laid_out_from_right(arabic, places);
            let rises = |range: std::ops::Range<usize>| x[range].windows(2).all(|p| p[0] < p[1]);
            let falls = |range: std::ops::Range<usize>| x[range].windows(2).all(|p| p[0] > p[1]);
            assert!(rises(0..7) && falls(8..12), "in Arabic {arabic}: {x:?}");
        }
        // A letter with a vowel mark: after it is past the whole letter, and so is any place past the end.
        let marked = one_line("iPhone بَ");
        let run = marked.buffer().layout_runs().next().unwrap();
        let letter = run.glyphs.iter().filter(|g| g.start >= 7);
        let drawn = letter.map(|g| g.x + g.x_offset * g.font_size);
        let left = drawn.fold(f32::INFINITY, f32::min);
        let after = marked.grapheme_position(0, 8).unwrap().x;
        assert!(
            (after - left).abs() < 0.5,
            "after بَ at {after}, the letter from {left}"
        );
        assert_eq!(
            marked.grapheme_position(0, 50),
            marked.grapheme_position(0, 8)
        );
    }

    /// A text box's selection over "iPhone أحمد" lights every letter it holds, in either direction (3rdparty
    /// iced_widget's `selection_across`): all of it from its leftmost to its rightmost letter, "iPhone " alone
    /// stopping where the Arabic starts.
    #[test]
    fn a_selection_lights_all_it_holds() {
        use iced::widget::text_input::selection_across;
        let name = "iPhone أحمد";
        let spans = || {
            let paragraph = one_line(name);
            let run = paragraph.buffer().layout_runs().next().unwrap();
            let drawn = |g: &iced::advanced::graphics::text::cosmic_text::LayoutGlyph| {
                g.x + g.x_offset * g.font_size
            };
            let ink = run.glyphs.iter().fold((f32::INFINITY, 0f32), |(l, r), g| {
                (l.min(drawn(g)), r.max(drawn(g) + g.w))
            });
            let words = run
                .glyphs
                .iter()
                .filter(|g| g.start < 6)
                .map(|g| drawn(g) + g.w);
            let arabic = run.glyphs.iter().filter(|g| g.start >= 7).map(drawn);
            let all = selection_across(&paragraph, name, 0, 11);
            let start = selection_across(&paragraph, name, 0, 7);
            (
                ink,
                all,
                start,
                words.fold(0f32, f32::max),
                arabic.fold(f32::INFINITY, f32::min),
            )
        };
        for arabic in [false, true] {
            let (ink, all, start, iphone, arabic_at) = laid_out_from_right(arabic, spans);
            let near = |a: f32, b: f32| (a - b).abs() < 1.0;
            assert!(
                near(all.0, ink.0) && near(all.1, ink.1),
                "in Arabic {arabic}: all {all:?}, ink {ink:?}"
            );
            if !arabic {
                assert!(
                    start.1 >= iphone && start.1 < arabic_at + 1.0,
                    "{start:?}: iPhone to {iphone}, Arabic from {arabic_at}"
                );
            }
        }
    }
}
