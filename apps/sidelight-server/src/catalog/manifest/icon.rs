//! The app's icon, for clients to show beside its name. An archive is never refused over it: an icon that isn't there,
//! can't be read or is over a limit is left out. Apple TV apps have theirs only in `Assets.car`, which isn't read.
use bytes::Bytes;
use flate2::read::ZlibDecoder;
use std::io::{Read, Seek};
use zip::ZipArchive;

#[path = "../../../../../crates/sidelight_utils/src/cgbi.rs"]
mod cgbi;

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Icons are 60 to 180 pixels wide, and 1024 in the App Store.
const MAX_SIDE: u32 = 1024;
/// Each one read, and how many are.
const MAX_READ: u64 = 1 << 20;
const MAX_TRIES: usize = 4;
/// What the library keeps. It is held in memory and in the archive's record.
pub(super) const MAX_KEPT: usize = 256 << 10;

/// The widest icon with one of these names from Info.plist, as an ordinary PNG. `root` is the app's folder.
pub(super) fn find<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    root: &str,
    names: &[String],
) -> Option<Bytes> {
    let mut found = Vec::new();
    for name in names {
        let name = name.strip_suffix(".png").unwrap_or(name);
        for scale in ["@3x", "@2x", "", "@1x"] {
            for device in ["", "~ipad", "~iphone"] {
                let path = format!("{root}{name}{scale}{device}.png");
                let Some(idx) = zip.index_for_name(&path) else {
                    continue;
                };
                if found.iter().any(|&(_, other)| other == idx) {
                    continue;
                }
                if let Some(side) = read(zip, idx, 64).as_deref().and_then(side) {
                    found.push((side, idx));
                }
            }
        }
    }
    found.sort_by_key(|&(side, _)| std::cmp::Reverse(side));
    found.into_iter().take(MAX_TRIES).find_map(|(_, idx)| {
        let png = read(zip, idx, MAX_READ + 1).filter(|png| png.len() as u64 <= MAX_READ)?;
        let png = cgbi::normalize(png, MAX_SIDE as usize);
        (png.len() <= MAX_KEPT && is_whole(&png)).then(|| png.into())
    })
}

/// At most the first `limit` bytes of a file, whatever size it claims.
fn read<R: Read + Seek>(zip: &mut ZipArchive<R>, idx: usize, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = zip.by_index(idx).ok()?;
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The width of a PNG that isn't larger than any icon. Xcode's own kind has a short `CgBI` part before its header.
fn side(png: &[u8]) -> Option<u32> {
    let body = png.strip_prefix(SIGNATURE)?;
    let header = match body.get(4..8)? {
        b"CgBI" => body.get(16..)?,
        _ => body,
    };
    let int = |at: usize| Some(u32::from_be_bytes(header.get(at..at + 4)?.try_into().ok()?));
    let (width, height) = (int(8)?, int(12)?);
    let fits = |side| (1..=MAX_SIDE).contains(&side);
    (header.get(4..8)? == b"IHDR" && fits(width) && fits(height)).then_some(width)
}

/// Whether an ordinary PNG has all its parts and pixels, so that a broken one doesn't hide a smaller one that works.
/// Browsers look at the rest.
fn is_whole(png: &[u8]) -> bool {
    pixels(png).is_some_and(|(deflated, line, whole)| {
        let mut rows = Vec::new();
        let read = ZlibDecoder::new(deflated.as_slice())
            .take(whole as u64 + 1)
            .read_to_end(&mut rows);
        let rows = rows.get(..whole).unwrap_or_default();
        // Each row starts with one of five filters.
        read.is_ok() && !rows.is_empty() && rows.iter().step_by(line).all(|&filter| filter <= 4)
    })
}

/// The packed pixels, the length of a row and that of them all: 8 MiB at most.
/// An interlaced one, whose rows differ in length, counts as one row that is a little too short.
fn pixels(png: &[u8]) -> Option<(Vec<u8>, usize, usize)> {
    side(png)?;
    let mut rest = png.strip_prefix(SIGNATURE)?;
    let (mut header, mut palette, mut deflated) = (None, false, Vec::new());
    loop {
        let length = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let (kind, body) = (rest.get(4..8)?, rest.get(8..)?.get(..length)?);
        rest = rest.get(12 + length..)?;
        match kind {
            b"IHDR" if length == 13 && header.is_none() => header = Some(body),
            b"PLTE" => palette = true,
            b"IDAT" => deflated.extend_from_slice(body),
            b"IEND" => break,
            // A second header, or Xcode's own kind that couldn't be converted.
            b"IHDR" | b"CgBI" => return None,
            _ => {}
        }
    }
    let header = header?;
    let int = |at: usize| Some(u32::from_be_bytes(header[at..at + 4].try_into().ok()?) as usize);
    let channels = match header[9] {
        0 => 1,
        2 => 3,
        3 if palette => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let depth = usize::from(header[8]);
    let row = int(0)? * channels * depth;
    let (line, whole) = match header[12] {
        0 => (row.div_ceil(8) + 1, (row.div_ceil(8) + 1) * int(4)?),
        _ => (usize::MAX, (row * int(4)?).div_ceil(8)),
    };
    matches!(depth, 1 | 2 | 4 | 8 | 16).then_some((deflated, line, whole))
}

#[cfg(test)]
pub(in crate::catalog) mod tests {
    use super::*;
    use crate::catalog::{App, Platform};
    use flate2::{Compression, Crc, write::DeflateEncoder, write::ZlibEncoder};
    use serde_json::{Value, json};
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(body);
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(body);
        out.extend(crc.sum().to_be_bytes());
    }
    fn header(side: u32) -> Vec<u8> {
        [
            &side.to_be_bytes()[..],
            &side.to_be_bytes(),
            &[8, 6, 0, 0, 0],
        ]
        .concat()
    }
    fn rows(side: u32, pixel: [u8; 4]) -> Vec<u8> {
        let row = [&[0][..], &pixel.repeat(side as usize)].concat();
        row.repeat(side as usize)
    }
    /// A square of one colour.
    pub fn png(side: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut pixels = ZlibEncoder::new(Vec::new(), Compression::default());
        pixels.write_all(&rows(side, rgba)).unwrap();
        let mut out = SIGNATURE.to_vec();
        chunk(&mut out, b"IHDR", &header(side));
        chunk(&mut out, b"IDAT", &pixels.finish().unwrap());
        chunk(&mut out, b"IEND", &[]);
        out
    }
    /// The same as Xcode packs it, with these headers.
    fn packed(side: u32, [r, g, b, a]: [u8; 4], headers: &[u32]) -> Vec<u8> {
        let mut pixels = DeflateEncoder::new(Vec::new(), Compression::default());
        pixels.write_all(&rows(side, [b, g, r, a])).unwrap();
        let mut out = SIGNATURE.to_vec();
        chunk(&mut out, b"CgBI", &[0x50, 0, 0x20, 2]);
        for &side in headers {
            chunk(&mut out, b"IHDR", &header(side));
        }
        chunk(&mut out, b"IDAT", &pixels.finish().unwrap());
        chunk(&mut out, b"IEND", &[]);
        out
    }

    pub fn ipa(extra: Value, files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut info =
            json!({"CFBundleIdentifier":"org.example.test","CFBundleShortVersionString":"1"});
        for (key, value) in extra.as_object().unwrap() {
            info[key] = value.clone();
        }
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        zip.start_file("Payload/A.app/Info.plist", options).unwrap();
        plist::to_writer_binary(&mut zip, &info).unwrap();
        for (name, bytes) in files {
            zip.start_file(format!("Payload/A.app/{name}"), options)
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    fn read_app(extra: Value, files: &[(&str, Vec<u8>)]) -> (App, Option<Bytes>) {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&ipa(extra, files)).unwrap();
        let (app, icon) = super::super::read(file.path()).unwrap();
        assert_eq!(app.has_icon, icon.is_some());
        (app, icon)
    }
    fn named(names: Value) -> Value {
        json!({"CFBundleIcons":{"CFBundlePrimaryIcon":{"CFBundleIconFiles":names,"CFBundleIconName":"Other"},
            "CFBundleAlternateIcons":{"Dark":{"CFBundleIconFiles":["Dark"]}}}})
    }

    const RED: [u8; 4] = [200, 30, 10, 255];

    #[test]
    fn the_widest_icon_of_the_app_becomes_an_ordinary_png() {
        // As Nightjar has them: the iPad's icon is the larger one.
        let files = [
            ("AppIcon60x60@2x.png", png(120, RED)),
            ("AppIcon76x76@2x~ipad.png", png(152, RED)),
            ("Dark@3x.png", png(180, RED)),
            ("Other.png", png(180, RED)),
        ];
        let mut info = named(json!(["AppIcon60x60"]));
        assert_eq!(read_app(info.clone(), &files).1.unwrap(), files[0].1);
        info["CFBundleIcons~ipad"] =
            named(json!(["AppIcon60x60", "AppIcon76x76"]))["CFBundleIcons"].clone();
        assert_eq!(read_app(info, &files).1.unwrap(), files[1].1);
        let old = json!({"CFBundleIconFiles":["Other.png"]});
        assert_eq!(read_app(old, &files).1.unwrap(), files[3].1);

        let xcodes = [("Icon.png", packed(60, RED, &[60]))];
        assert_eq!(
            read_app(named(json!(["Icon"])), &xcodes).1.unwrap(),
            png(60, RED)
        );
    }

    #[test]
    fn an_icon_that_cannot_be_shown_never_refuses_the_app() {
        let good = ("Small.png", png(20, RED));
        let mut noise = png(200, RED);
        noise.truncate(noise.len() - 12);
        chunk(&mut noise, b"teXt", &vec![7; MAX_KEPT]);
        chunk(&mut noise, b"IEND", &[]);
        let mut no_pixels = SIGNATURE.to_vec();
        chunk(&mut no_pixels, b"IHDR", &header(200));
        let mut few_pixels = no_pixels.clone();
        chunk(&mut no_pixels, b"IEND", &[]);
        let mut small = ZlibEncoder::new(Vec::new(), Compression::default());
        small.write_all(&rows(20, RED)).unwrap();
        chunk(&mut few_pixels, b"IDAT", &small.finish().unwrap());
        chunk(&mut few_pixels, b"IEND", &[]);
        let mut odd_filter = no_pixels[..33].to_vec();
        let mut last_row = rows(200, RED);
        last_row[199 * 801] = 5;
        let mut packer = ZlibEncoder::new(Vec::new(), Compression::default());
        packer.write_all(&last_row).unwrap();
        chunk(&mut odd_filter, b"IDAT", &packer.finish().unwrap());
        chunk(&mut odd_filter, b"IEND", &[]);
        // The first part is longer than Xcode's, and what looks like the header is inside it.
        let mut long_start = SIGNATURE.to_vec();
        let mut inside = vec![0x50, 0, 0x20, 2, 0, 0, 0, 0, 0, 0, 0, 13];
        inside.extend(b"IHDR");
        inside.extend(header(60));
        chunk(&mut long_start, b"CgBI", &inside);
        long_start.extend(&packed(MAX_SIDE + 1, RED, &[MAX_SIDE + 1])[24..]);
        let mut two_headers = png(200, RED);
        let first = two_headers[8..33].to_vec();
        two_headers.splice(33..33, first);
        for bad in [
            vec![],
            b"GIF89a".to_vec(),
            png(200, RED)[..20].to_vec(),
            png(MAX_SIDE + 1, RED),
            // Unpacks to more than is read, and to more than is kept.
            [png(200, RED), vec![0; MAX_READ as usize]].concat(),
            noise,
            packed(200, RED, &[200, 60_000]),
            packed(200, RED, &[200, 201]),
            // The first header is within the limit, and the pixels are the second one's.
            packed(MAX_SIDE + 1, RED, &[60, MAX_SIDE + 1]),
            // Only the start, or not all, of a wider icon.
            png(200, RED)[..33].to_vec(),
            no_pixels,
            few_pixels,
            odd_filter,
            long_start,
            two_headers,
        ] {
            let files = [("Big.png", bad), good.clone()];
            let (_, icon) = read_app(named(json!(["Big", "Small"])), &files);
            assert_eq!(icon.unwrap(), good.1);
            assert!(read_app(named(json!(["Big"])), &files).1.is_none());
        }
        for odd in [
            json!({"CFBundleIcons":"Small","CFBundleIconFiles":7,"DTPlatformName":[true]}),
            json!({"CFBundleIcons":{"CFBundlePrimaryIcon":["../A.app/Info", 1.5]},"UIDeviceFamily":"x"}),
            named(json!([{"a":["b"]}, "Missing", "x".repeat(300)])),
        ] {
            let (app, _) = read_app(odd, std::slice::from_ref(&good));
            assert_eq!(app.platform, Some(Platform::Ios));
        }
    }

    #[test]
    fn apple_tv_apps_are_told_apart_as_the_signing_helper_does() {
        for (info, platform) in [
            (
                json!({"DTPlatformName":"iphoneos","UIDeviceFamily":[1,2]}),
                Platform::Ios,
            ),
            (json!({"UIDeviceFamily":[3]}), Platform::Tvos),
            (json!({"UIDeviceFamily":[1,2,3]}), Platform::Ios),
            (
                json!({"DTPlatformName":"iphoneos","UIDeviceFamily":[1,2,3]}),
                Platform::Ios,
            ),
            // As Nightjar has it, with the icon only in Assets.car.
            (
                json!({"DTPlatformName":"appletvos","CFBundleIcons":{"CFBundlePrimaryIcon":"App Icon"}}),
                Platform::Tvos,
            ),
        ] {
            let (app, icon) = read_app(info, &[("Assets.car", vec![1; 9])]);
            assert_eq!((app.platform, icon), (Some(platform), None));
        }
    }
}
