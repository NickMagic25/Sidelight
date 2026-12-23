//! Sidelight's own line symbols (drawn for it: 16 px, stroke 1.75, round ends), tinted at draw time.
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use iced::Color;
use iced::widget::{Svg, svg};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Symbol {
    Alert,
    Back,
    Check,
    Chev,
    Cog,
    Copy,
    File,
    Grid,
    Heart,
    Import,
    Laptop,
    Link,
    Minus,
    More,
    Pencil,
    Phone,
    Plus,
    Refresh,
    Share,
    Star,
    Tablet,
    Trash,
    Tv,
    X,
    /// The X site's mark, for the link to it: filled, unlike the line symbols.
    XLogo,
}

impl Symbol {
    #[cfg(test)]
    pub const ALL: [Symbol; 25] = [
        Symbol::Alert,
        Symbol::Back,
        Symbol::Check,
        Symbol::Chev,
        Symbol::Cog,
        Symbol::Copy,
        Symbol::File,
        Symbol::Grid,
        Symbol::Heart,
        Symbol::Import,
        Symbol::Laptop,
        Symbol::Link,
        Symbol::Minus,
        Symbol::More,
        Symbol::Pencil,
        Symbol::Phone,
        Symbol::Plus,
        Symbol::Refresh,
        Symbol::Share,
        Symbol::Star,
        Symbol::Tablet,
        Symbol::Trash,
        Symbol::Tv,
        Symbol::X,
        Symbol::XLogo,
    ];

    fn bytes(self) -> &'static [u8] {
        match self {
            Symbol::Alert => include_bytes!("symbols/alert.svg"),
            Symbol::Back => include_bytes!("symbols/back.svg"),
            Symbol::Check => include_bytes!("symbols/check.svg"),
            Symbol::Chev => include_bytes!("symbols/chev.svg"),
            Symbol::Cog => include_bytes!("symbols/cog.svg"),
            Symbol::Copy => include_bytes!("symbols/copy.svg"),
            Symbol::File => include_bytes!("symbols/file.svg"),
            Symbol::Grid => include_bytes!("symbols/grid.svg"),
            Symbol::Heart => include_bytes!("symbols/heart.svg"),
            Symbol::Import => include_bytes!("symbols/import.svg"),
            Symbol::Laptop => include_bytes!("symbols/laptop.svg"),
            Symbol::Link => include_bytes!("symbols/link.svg"),
            Symbol::Minus => include_bytes!("symbols/minus.svg"),
            Symbol::More => include_bytes!("symbols/more.svg"),
            Symbol::Pencil => include_bytes!("symbols/pencil.svg"),
            Symbol::Phone => include_bytes!("symbols/phone.svg"),
            Symbol::Plus => include_bytes!("symbols/plus.svg"),
            Symbol::Refresh => include_bytes!("symbols/refresh.svg"),
            Symbol::Share => include_bytes!("symbols/share.svg"),
            Symbol::Star => include_bytes!("symbols/star.svg"),
            Symbol::Tablet => include_bytes!("symbols/tablet.svg"),
            Symbol::Trash => include_bytes!("symbols/trash.svg"),
            Symbol::Tv => include_bytes!("symbols/tv.svg"),
            Symbol::X => include_bytes!("symbols/x.svg"),
            Symbol::XLogo => include_bytes!("symbols/x_logo.svg"),
        }
    }
}

const STROKE: f32 = 1.75;

/// A symbol at its usual stroke.
pub(crate) fn symbol<'a>(s: Symbol, size: f32, color: Color) -> Svg<'a> {
    symbol_stroke(s, size, STROKE, color)
}

/// A symbol with its own stroke (the design uses 1.6 at 28 px, 2.2 at 10 px, 2.4 for a tick box's tick).
pub(crate) fn symbol_stroke<'a>(s: Symbol, size: f32, stroke: f32, color: Color) -> Svg<'a> {
    // iced tints a symbol with the colour's red, green and blue only: its alpha goes in as the opacity.
    // Back points the way the window reads from: to the right in a mirrored one.
    let turn = match s == Symbol::Back && crate::language::right_to_left() {
        true => std::f32::consts::PI,
        false => 0.0,
    };
    svg(handle(s, stroke))
        .rotation(iced::Radians(turn))
        .width(size)
        .height(size)
        .opacity(color.a)
        .style(move |_, _| svg::Style {
            color: Some(Color { a: 1.0, ..color }),
        })
}

fn handle(s: Symbol, stroke: f32) -> svg::Handle {
    static MADE: LazyLock<Mutex<HashMap<(Symbol, u32), svg::Handle>>> =
        LazyLock::new(Default::default);
    let key = (s, (stroke * 100.0).round() as u32);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    made.entry(key)
        .or_insert_with(|| {
            if key.1 == (STROKE * 100.0) as u32 {
                svg::Handle::from_memory(s.bytes())
            } else {
                let text = String::from_utf8_lossy(s.bytes()).replace(
                    "stroke-width=\"1.75\"",
                    &format!("stroke-width=\"{stroke}\""),
                );
                svg::Handle::from_memory(text.into_bytes())
            }
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_symbol_has_an_svg() {
        for s in Symbol::ALL {
            let text = std::str::from_utf8(s.bytes()).unwrap();
            assert!(
                text.starts_with("<svg ") && text.trim_end().ends_with("</svg>"),
                "{s:?}"
            );
            assert!(
                text.contains("viewBox=\"0 0 24 24\"") && text.contains("stroke-width=\"1.75\""),
                "{s:?}"
            );
        }
    }

    /// Each symbol drawn on the graphics card at many zooms, with none of its lines left out: the same light in all as
    /// a picture asked for in whole pixels, half of them turned round as Back can be.
    #[test]
    fn a_symbol_keeps_its_lines_at_any_zoom() {
        use iced::advanced::{Renderer as _, renderer::Headless as _, svg::Renderer as _};
        use iced::{Point, Rectangle, Size};

        const ROOM: u32 = 80;
        let new = iced::Renderer::new(iced::Font::DEFAULT, 16.0.into(), Some("wgpu"));
        let Some(mut renderer) = futures::executor::block_on(new) else {
            eprintln!("not checked: no graphics card to draw on");
            return;
        };
        let sizes = [10.0, 12.0, 13.0, 14.0, 15.0, 16.0, 28.0];
        let shot = Size::new(ROOM * Symbol::ALL.len() as u32, ROOM * sizes.len() as u32);
        let (mut broken, mut drawn) = (Vec::new(), 0);
        for step in 0..14 {
            let zoom = 0.85 + step as f32 * 0.1;
            let mut light = |whole: bool| {
                let scale = if whole { 1.0 } else { zoom };
                renderer.reset(Rectangle::with_size(Size::INFINITE));
                for (row, size) in sizes.iter().enumerate() {
                    for (column, symbol) in Symbol::ALL.iter().enumerate() {
                        let corner = |cell: usize, off: f32| {
                            let at = (cell as u32 * ROOM + 4) as f32;
                            if whole { at } else { at / zoom + off }
                        };
                        let side = if whole { (size * zoom).ceil() } else { *size };
                        let place = Rectangle::new(
                            Point::new(corner(column, column as f32 * 0.13), corner(row, 1.37)),
                            Size::new(side, side),
                        );
                        let turned = !whole && (row + column) % 2 == 1;
                        let picture = iced::advanced::svg::Svg::new(handle(*symbol, STROKE))
                            .color(Color::WHITE)
                            .rotation(if turned { std::f32::consts::PI } else { 0.0 });
                        renderer.draw_svg(picture, place, place);
                    }
                }
                let pixels = renderer.screenshot(shot, scale, Color::BLACK);
                let mut light = vec![0u32; Symbol::ALL.len() * sizes.len()];
                for (at, pixel) in pixels.chunks_exact(4).enumerate() {
                    let (x, y) = (at as u32 % shot.width, at as u32 / shot.width);
                    light[(y / ROOM) as usize * Symbol::ALL.len() + (x / ROOM) as usize] +=
                        pixel[0] as u32;
                }
                light
            };
            for (at, (is, should)) in light(false).into_iter().zip(light(true)).enumerate() {
                drawn += 1;
                if is != should {
                    let symbol = Symbol::ALL[at % Symbol::ALL.len()];
                    broken.push((zoom, symbol, sizes[at / Symbol::ALL.len()], is, should));
                }
            }
        }
        assert!(
            broken.is_empty(),
            "{} of {drawn} not whole: {:?}",
            broken.len(),
            &broken[..broken.len().min(12)]
        );
    }
}
