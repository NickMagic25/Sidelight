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
    Tv,
    X,
}

impl Symbol {
    #[cfg(test)]
    pub const ALL: [Symbol; 23] = [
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
        Symbol::Tv,
        Symbol::X,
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
            Symbol::Tv => include_bytes!("symbols/tv.svg"),
            Symbol::X => include_bytes!("symbols/x.svg"),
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
}
