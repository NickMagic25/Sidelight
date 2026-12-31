//! The device a source's words say a file is for. `sidelight-server` compiles this file too: only `std` here.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MadeFor {
    Phone,
    Tv,
    Other,
}

/// A source's `platform`, as JSON: SideStore's number, or a name. None if it says nothing known, or both kinds.
pub fn platform_said(json: &str) -> Option<MadeFor> {
    let said = json.trim_matches(['"', ' ']).to_ascii_lowercase();
    match said.as_str() {
        "0" => Some(MadeFor::Phone),
        "1" => Some(MadeFor::Tv),
        _ => match (names_iphone(&said), sounds_apple_tv(&said)) {
            (true, false) => Some(MadeFor::Phone),
            (false, true) => Some(MadeFor::Tv),
            (true, true) => None,
            (false, false) => {
                let other = ["mac", "osx", "vision", "xr", "watch"];
                let other = said.parse::<u32>().is_ok() || other.iter().any(|o| said.contains(o));
                other.then_some(MadeFor::Other)
            }
        },
    }
}

/// The file's name says it's an Apple TV's.
pub fn names_apple_tv(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    ["tvos", "appletv", "apple-tv", "apple_tv"]
        .iter()
        .any(|tv| lower.contains(tv))
}

/// iOS, iPhone or iPad is a word of its own ("iOS16" too).
pub fn names_iphone(name: &str) -> bool {
    name.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()))
        .any(|word| ["ios", "iphone", "ipad", "iphoneos", "ipados"].contains(&word))
}

fn sounds_apple_tv(words: &str) -> bool {
    names_apple_tv(words) || has_tv(words, |_| true)
}

/// TV as a word of its own ("HarbourTV", not "IPTV" or "tvbox"), after a character that `counts`.
fn has_tv(words: &str, counts: fn(u8) -> bool) -> bool {
    let bytes = words.as_bytes();
    let lower = words.to_ascii_lowercase();
    lower.match_indices("tv").any(|(i, _)| {
        let before = i.checked_sub(1).map_or(b' ', |b| bytes[b]);
        let starts = !before.is_ascii_alphabetic()
            || before.is_ascii_lowercase() && &bytes[i..i + 2] == b"TV";
        starts && counts(before) && !bytes.get(i + 2).is_some_and(u8::is_ascii_alphabetic)
    })
}

/// Without a web address's start ("tv.garden", `tv.example.app`).
fn without_address(words: &str) -> &str {
    let file = |rest: &str| ["ipa", "tipa"].iter().any(|f| rest.eq_ignore_ascii_case(f));
    words
        .split_at_checked(3)
        .filter(|(tv, rest)| {
            tv.eq_ignore_ascii_case("tv.") && !rest.starts_with(' ') && !file(rest)
        })
        .map_or(words, |(_, rest)| rest)
}

fn plain(words: &str) -> String {
    let kept = words.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

/// For an app, or a whole source. A web address as its name ("Example.tv") isn't a sign.
pub fn app_sounds_tv(name: &str, id: &str, source: bool) -> bool {
    let words = without_address(name);
    let name_does = || names_apple_tv(words) || has_tv(words, |before| before != b'.');
    !names_iphone(name) && (source || name_does() || sounds_apple_tv(without_address(id)))
}

/// How much a file sounds like an Apple TV's. One that does so more than its app's others isn't an iPhone's. The app's
/// own `name` says nothing, however it's spelt.
pub fn tv_words(name: &str, app: bool, path: &str) -> u8 {
    let does = |part: &str| {
        let rest = || plain(part).replacen(&plain(name), "", 1);
        sounds_apple_tv(without_address(part)) && rest().contains("tv")
    };
    let path = match names_apple_tv(path) {
        true => 2,
        false => u8::from(path.split('/').any(does)),
    };
    u8::from(app) + path
}
