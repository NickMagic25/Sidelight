//! Apple's "CgBI" PNGs, the form Xcode packs app icons in: a CgBI chunk first, the pixels deflated without
//! zlib's wrapper, and stored blue-green-red-alpha with each colour already multiplied by its alpha. Nothing
//! else reads them, so they are turned back into ordinary PNGs before they are shown.
//!
//! `sidelight-server` compiles this file by its path too. It may use only `std` and `flate2`.

use flate2::{Compression, Crc, read::DeflateDecoder, write::ZlibEncoder};
use std::io::{Read, Write};

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// An ordinary PNG made from a CgBI one; anything else, or a CgBI PNG that can't be read, comes back as it was.
/// So does one wider or higher than `max_side`, which keeps a made-up size from filling the memory.
pub fn normalize(png: Vec<u8>, max_side: usize) -> Vec<u8> {
    let is_cgbi = png.len() >= 20 && png[..8] == SIGNATURE && &png[12..16] == b"CgBI";
    if !is_cgbi {
        return png;
    }
    convert(&png, max_side).unwrap_or(png)
}

/// Only 8-bit colour with alpha is converted, the one kind Xcode writes. More than one header means that it isn't Xcode's.
fn convert(png: &[u8], max_side: usize) -> Option<Vec<u8>> {
    let mut kept: Vec<(&[u8], &[u8])> = Vec::new();
    let mut header = None;
    let mut deflated = Vec::new();
    let mut rest = &png[8..];
    while rest.len() >= 12 {
        let length = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let (kind, Some(body)) = (&rest[4..8], rest.get(8..8 + length)) else {
            break;
        };
        match kind {
            b"CgBI" => {}
            b"IDAT" => deflated.extend_from_slice(body),
            _ => {
                if kind == b"IHDR" && (body.len() != 13 || header.replace(body).is_some()) {
                    return None;
                }
                kept.push((kind, body));
                if kind == b"IEND" {
                    break;
                }
            }
        }
        rest = rest.get(12 + length..).unwrap_or_default();
    }

    let header = header?;
    if deflated.is_empty() || header[8] != 8 || header[9] != 6 {
        return None;
    }
    let width = u32::from_be_bytes(header[0..4].try_into().ok()?) as usize;
    let height = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
    if width > max_side || height > max_side {
        return None;
    }
    let line = width * 4 + 1;
    let whole = height * line;

    let mut filtered = Vec::new();
    DeflateDecoder::new(deflated.as_slice())
        .take(whole as u64)
        .read_to_end(&mut filtered)
        .ok()?;
    if filtered.len() < whole {
        return None;
    }

    // Rewritten unfiltered (filter 0 on every row), so each row is its filter byte and its pixels as they are.
    let mut rows = Vec::with_capacity(whole);
    let mut above = vec![0; line - 1];
    for stored in filtered.chunks_exact(line).take(height) {
        let row = unfilter(stored[0], &stored[1..], &above);
        rows.push(0);
        row.chunks_exact(4)
            .for_each(|pixel| rows.extend(straight(pixel)));
        above = row;
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&rows).ok()?;
    let pixels = encoder.finish().ok()?;

    // The pixels go in one chunk just before the end; with no end chunk there is nowhere to put them.
    let mut out = SIGNATURE.to_vec();
    for (kind, body) in kept {
        if kind == b"IEND" {
            write_chunk(&mut out, b"IDAT", &pixels);
        }
        write_chunk(&mut out, kind, body);
    }
    Some(out)
}

/// Undoes one of PNG's five row filters, which store each byte as a difference from a neighbour's.
fn unfilter(filter: u8, stored: &[u8], above: &[u8]) -> Vec<u8> {
    let mut row = stored.to_vec();
    for i in 0..row.len() {
        let left = if i >= 4 { row[i - 4] } else { 0 };
        let above_left = if i >= 4 { above[i - 4] } else { 0 };
        let guess = match filter {
            1 => left,
            2 => above[i],
            3 => ((left as u16 + above[i] as u16) / 2) as u8,
            4 => paeth(left, above[i], above_left),
            _ => 0,
        };
        row[i] = row[i].wrapping_add(guess);
    }
    row
}

/// Whichever neighbour is closest to left + above - above-left.
fn paeth(left: u8, above: u8, above_left: u8) -> u8 {
    let estimate = left as i16 + above as i16 - above_left as i16;
    let distance = |n: u8| (estimate - n as i16).abs();
    if distance(left) <= distance(above) && distance(left) <= distance(above_left) {
        left
    } else if distance(above) <= distance(above_left) {
        above
    } else {
        above_left
    }
}

/// Blue-green-red-alpha with premultiplied colour, to red-green-blue-alpha with the colour on its own.
fn straight(pixel: &[u8]) -> [u8; 4] {
    let [blue, green, red, alpha] = pixel.try_into().unwrap_or([0; 4]);
    match alpha {
        0 => [0; 4],
        255 => [red, green, blue, 255],
        _ => {
            let scale = 255.0 / alpha as f32;
            let undo = |colour: u8| (colour as f32 * scale).round().min(255.0) as u8;
            [undo(red), undo(green), undo(blue), alpha]
        }
    }
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
    let mut crc = Crc::new();
    crc.update(kind);
    crc.update(body);
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(body);
    out.extend(crc.sum().to_be_bytes());
}
