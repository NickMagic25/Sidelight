//! The drop area's background: a radial glow and a dashed edge whose dashes run round the
//! corners, drawn with tiny-skia at the screen's own pixels (iced 0.14 draws neither).
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use iced::widget::{image, responsive};
use iced::{Color, ContentFit, Element};
use tiny_skia as sk;

use super::{Look, RADIUS_DROP};

/// The background, filling its place; `screen` is the screen's pixels per point.
pub(crate) fn drop_back<'a, M: 'a>(look: Look, lit: bool, screen: f32) -> Element<'a, M> {
    responsive(move |size| {
        // Asked each time it is laid out: a resize changes the zoom without a new view.
        let scale = screen * super::zoom();
        image(handle(look, lit, size.width, size.height, scale))
            .width(size.width)
            .height(size.height)
            .content_fit(ContentFit::Fill)
            .into()
    })
    .into()
}

/// Kept, as it changes only with the window's size and scale, the mode and a file held over it.
fn handle(look: Look, lit: bool, width: f32, height: f32, scale: f32) -> image::Handle {
    type Key = (u32, u32, u32, bool, bool, u8);
    static MADE: LazyLock<Mutex<HashMap<Key, image::Handle>>> = LazyLock::new(Default::default);
    let (w, h) = (
        (width * scale).round() as u32,
        (height * scale).round() as u32,
    );
    let key = (
        w,
        h,
        scale.to_bits(),
        look.dark,
        lit,
        look.bg.into_rgba8()[3],
    );
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    // Only the size shown, unfaded: as the window is resized each picture is a new size.
    made.retain(|kept, _| kept.0 == w && kept.1 == h && kept.2 == key.2 && kept.5 == 255);
    made.entry(key)
        .or_insert_with(|| draw(look, lit, w, h, scale))
        .clone()
}

fn colour(c: Color) -> sk::Color {
    let [r, g, b, a] = c.into_rgba8();
    sk::Color::from_rgba8(r, g, b, a)
}

/// Steps in the glow's table.
const STEPS: usize = 4096;

fn draw(look: Look, lit: bool, w: u32, h: u32, scale: f32) -> image::Handle {
    let Some(mut pixmap) = sk::Pixmap::new(w.max(1), h.max(1)) else {
        return image::Handle::from_rgba(1, 1, vec![0; 4]);
    };
    let (wf, hf) = (w as f32, h as f32);
    let (glow, reach, line, border) = if lit {
        (look.glow2, 0.78, look.accent, 2.0)
    } else {
        (look.glow, 0.72, look.dash, 1.5)
    };
    // CSS radial-gradient(120% 90% at 50% 42%, glow 0%, bg <reach>), each pixel's colour from a table
    // by its squared distance (tiny-skia's own radial gradient takes 70 ms for a big window).
    let (from, to) = (colour(glow), colour(look.bg));
    let at = |t: f32| {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let c = sk::Color::from_rgba(
            mix(from.red(), to.red()),
            mix(from.green(), to.green()),
            mix(from.blue(), to.blue()),
            mix(from.alpha(), to.alpha()),
        );
        c.map_or(sk::PremultipliedColorU8::TRANSPARENT, |c| {
            c.premultiply().to_color_u8()
        })
    };
    let table: Vec<_> = (0..=STEPS)
        .map(|i| at((i as f32 / STEPS as f32).sqrt()))
        .collect();
    let across: Vec<f32> = (0..w.max(1))
        .map(|x| ((x as f32 + 0.5 - 0.5 * wf) / (1.2 * reach * wf)).powi(2))
        .collect();
    for (y, row) in pixmap
        .pixels_mut()
        .chunks_exact_mut(across.len())
        .enumerate()
    {
        let down = ((y as f32 + 0.5 - 0.42 * hf) / (0.9 * reach * hf)).powi(2);
        for (pixel, across) in row.iter_mut().zip(&across) {
            *pixel = table[(((across + down) * STEPS as f32) as usize).min(STEPS)];
        }
    }
    // The page shows through outside the rounded corners.
    let radius = RADIUS_DROP * scale;
    let mut outside = sk::PathBuilder::new();
    if let (Some(all), Some(inside)) = (
        sk::Rect::from_xywh(0.0, 0.0, wf, hf),
        rounded(0.0, 0.0, wf, hf, radius),
    ) {
        outside.push_rect(all);
        outside.push_path(&inside);
    }
    let cut = sk::Paint {
        blend_mode: sk::BlendMode::DestinationOut,
        ..sk::Paint::default()
    };
    if let Some(path) = outside.finish() {
        pixmap.fill_path(
            &path,
            &cut,
            sk::FillRule::EvenOdd,
            sk::Transform::identity(),
            None,
        );
    }
    // Inside the box as a CSS border; dashes twice the border's width and gaps once, as Chrome draws them.
    let b = border * scale;
    let mut pen = sk::Paint::default();
    pen.set_color(colour(line));
    let stroke = sk::Stroke {
        width: b,
        dash: sk::StrokeDash::new(vec![2.0 * b, b], 0.0),
        ..sk::Stroke::default()
    };
    if let Some(path) = rounded(b / 2.0, b / 2.0, wf - b, hf - b, radius - b / 2.0) {
        pixmap.stroke_path(&path, &pen, &stroke, sk::Transform::identity(), None);
    }
    let mut rgba = pixmap.take();
    for pixel in rgba.as_chunks_mut::<4>().0.iter_mut() {
        let [r, g, b, a] = *pixel;
        if let Some(c) = sk::PremultipliedColorU8::from_rgba(r, g, b, a).filter(|_| a != 255) {
            let c = c.demultiply();
            *pixel = [c.red(), c.green(), c.blue(), c.alpha()];
        }
    }
    image::Handle::from_rgba(w.max(1), h.max(1), rgba)
}

/// A rounded rectangle, its corners quarter circles (as cubic curves).
fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<sk::Path> {
    let k = 0.5523 * r;
    let (right, bottom) = (x + w, y + h);
    let mut p = sk::PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(right - r, y);
    p.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    p.line_to(right, bottom - r);
    p.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    p.line_to(x + r, bottom);
    p.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(look: Look, lit: bool, x: u32, y: u32) -> [u8; 4] {
        let image::Handle::Rgba { pixels, width, .. } = draw(look, lit, 400, 300, 1.0) else {
            panic!("not pixels");
        };
        let at = ((y * width + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    #[test]
    fn glow_at_its_centre_and_page_at_its_edge() {
        for look in [Look::DARK, Look::LIGHT] {
            assert_eq!(pixel(look, false, 200, 126), look.glow.into_rgba8());
            assert_eq!(pixel(look, true, 200, 126), look.glow2.into_rgba8());
            // The corner outside the rounding is left clear for the page.
            assert_eq!(pixel(look, false, 0, 0)[3], 0);
        }
    }

    #[test]
    fn the_edge_is_dashed() {
        let look = Look::DARK;
        let top: Vec<bool> = (40..80)
            .map(|x| pixel(look, false, x, 0) == look.dash.into_rgba8())
            .collect();
        assert!(top.iter().any(|&on| on) && top.iter().any(|&on| !on));
    }

    #[test]
    fn the_same_pixels_at_another_scale_are_drawn_again() {
        let look = Look::LIGHT;
        let retina = handle(look, false, 300.0, 200.0, 2.0);
        assert_eq!(handle(look, false, 300.0, 200.0, 2.0).id(), retina.id());
        assert_ne!(handle(look, false, 600.0, 400.0, 1.0).id(), retina.id());
        // A size gone by isn't kept.
        assert_ne!(handle(look, false, 300.0, 200.0, 2.0).id(), retina.id());
    }
}
