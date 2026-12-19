//! Which `locales/` file the app's words come from, for a chosen language or the computer's own.

/// Puts the app's words in `chosen`'s language, or the computer's when none is chosen (English if it can't be read).
pub fn use_words(chosen: Option<&str>) {
    let code = chosen.map(str::to_string).or_else(computer_language);
    let file = file_for(code.as_deref().unwrap_or("en"));
    log::info!(
        "Language: {}, words from {file}",
        code.as_deref().unwrap_or("none")
    );
    rust_i18n::set_locale(&file);
    iced::advanced::graphics::text::set_right_to_left(right_to_left());
    iced::widget::scrollable::set_bars_on_left(right_to_left());
}

/// Whether the app's words read from the right (Arabic).
pub fn right_to_left() -> bool {
    reads_from_right(&rust_i18n::locale())
}

/// Whether `lang`'s words (a `locales/` file's name) read from the right.
pub fn reads_from_right(lang: &str) -> bool {
    lang.starts_with("ar")
}

/// The computer's language.
#[cfg(not(target_os = "linux"))]
fn computer_language() -> Option<String> {
    current_locale::current_locale()
        .map_err(|e| log::info!("Language not found, English it is: {e}"))
        .ok()
}

/// The computer's language, read as Linux apps read it: `LANGUAGE`'s list in order of choice ("de:en"), then the one
/// locale `LC_ALL`, `LC_MESSAGES` or `LANG` sets ("de_DE.UTF-8", "de"); the first the app has words for.
#[cfg(target_os = "linux")]
fn computer_language() -> Option<String> {
    let var = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let locale = var("LC_ALL")
        .or_else(|| var("LC_MESSAGES"))
        .or_else(|| var("LANG"));
    let languages = var("LANGUAGE").unwrap_or_default();
    let found = first_with_words(languages.split(':').map(str::to_string).chain(locale));
    if found.is_none() {
        log::info!("Language not found, English it is");
    }
    found
}

/// The first code the app has words for: English counts; `C`, and languages with no `locales/` file, don't.
#[cfg(any(target_os = "linux", test))]
fn first_with_words(codes: impl IntoIterator<Item = String>) -> Option<String> {
    codes.into_iter().find(|code| {
        file_for(code) != "en"
            || code.to_ascii_lowercase().split(['_', '-', '.', '@']).next() == Some("en")
    })
}

/// The `locales/` file for a language code from the computer or Settings (`zh-Hant-TW`, `uk_UA`, `zh_cn`); English if none.
pub fn file_for(code: &str) -> String {
    let code = code
        .split(['@', '.'])
        .next()
        .unwrap_or_default()
        .replace('_', "-")
        .to_ascii_lowercase();
    let mut parts = code.split('-');
    let file = match parts.next().unwrap_or_default() {
        // The script decides (it comes before the place); without one, the place does: Traditional in Taiwan, Hong
        // Kong and Macau, Simplified elsewhere. (`chs` and `cht` are Windows' old names.)
        "zh" => parts
            .find_map(|part| match part {
                "hans" | "chs" | "cn" | "sg" => Some("zh_cn"),
                "hant" | "cht" | "tw" | "hk" | "mo" => Some("zh_tw"),
                _ => None,
            })
            .unwrap_or("zh_cn"),
        // Ukrainian's file is named after the country.
        "uk" => "ua",
        language => language,
    };
    let known = rust_i18n::available_locales!()
        .iter()
        .any(|known| known == file);
    if known { file } else { "en" }.to_string()
}

#[cfg(test)]
mod tests {
    use super::{file_for, first_with_words};

    /// Of the languages a Linux computer lists, the first with words is used; English counts, `C` and languages
    /// without words don't.
    #[test]
    fn the_first_language_with_words_is_used() {
        let first = |codes: &[&str]| {
            first_with_words(codes.iter().map(|code| code.to_string())).map(|code| file_for(&code))
        };
        assert_eq!(first(&["pt_BR", "de", "fr_FR.UTF-8"]), Some("de".into()));
        assert_eq!(first(&["en_GB", "de"]), Some("en".into()));
        assert_eq!(first(&["", "C.UTF-8", "uk_UA.UTF-8"]), Some("ua".into()));
        assert_eq!(first(&["de_DE.UTF-8@euro"]), Some("de".into()));
        assert_eq!(first(&["pt_BR", "C"]), None);
        assert_eq!(first(&[""]), None);
    }

    /// Every way a computer names a language reaches that language's file.
    #[test]
    fn each_system_language_reaches_its_file() {
        let cases = [
            ("zh-Hans", "zh_cn"),
            ("zh-Hans-GB", "zh_cn"),
            ("zh-Hans_CN", "zh_cn"),
            ("zh-CN", "zh_cn"),
            ("zh_CN.UTF-8", "zh_cn"),
            ("zh-SG", "zh_cn"),
            ("zh-CHS", "zh_cn"),
            ("zh", "zh_cn"),
            ("zh-Hans-HK", "zh_cn"),
            ("zh-Hant", "zh_tw"),
            ("zh-Hant-TW", "zh_tw"),
            ("zh-Hant_GB", "zh_tw"),
            ("zh-TW", "zh_tw"),
            ("zh_HK", "zh_tw"),
            ("zh-HK", "zh_tw"),
            ("zh-MO", "zh_tw"),
            ("zh-CHT", "zh_tw"),
            ("uk", "ua"),
            ("uk-UA", "ua"),
            ("uk_GB", "ua"),
            ("uk_UA.UTF-8", "ua"),
            ("de-DE", "de"),
            ("de_AT", "de"),
            ("en-GB", "en"),
            ("en_US@rg=gbzzzz", "en"),
            ("fr-CA", "fr"),
            ("es-419", "es"),
            ("ja_JP@calendar=japanese", "ja"),
            ("ar-SA", "ar"),
            ("vi-VN", "vi"),
            // No file: English.
            ("pt-BR", "en"),
            ("ko-KR", "en"),
            ("C", "en"),
            ("", "en"),
        ];
        for (code, file) in cases {
            assert_eq!(file_for(code), file, "{code}");
        }
    }

    /// A file's own name (as Settings saves it) stays that file.
    #[test]
    fn each_file_name_stays_itself() {
        for code in rust_i18n::available_locales!() {
            assert_eq!(file_for(&code), code, "{code}");
        }
    }

    /// The Mac app declares every language it has (macOS otherwise tells a bundled app its words are English, whatever
    /// the computer's language), each reaching its own file.
    #[test]
    fn the_mac_app_declares_every_language() {
        let plist = include_str!("../../../package/macos/Sidelight.app/Contents/Info.plist");
        let list = plist
            .split("<key>CFBundleLocalizations</key>")
            .nth(1)
            .unwrap();
        let list = &list[..list.find("</array>").unwrap()];
        let mut files: Vec<String> = list
            .split("<string>")
            .skip(1)
            .map(|s| file_for(&s[..s.find('<').unwrap()]))
            .collect();
        files.sort();
        let mut known: Vec<String> = rust_i18n::available_locales!()
            .iter()
            .map(|s| s.to_string())
            .collect();
        known.sort();
        assert_eq!(files, known);
    }
}
