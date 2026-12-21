//! Every colour of Sidelight's look, in dark (Night Window) and light, chosen by the computer's own mode.
use iced::theme::{Mode, Palette, palette};
use iced::{Color, Theme, color};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Look {
    pub dark: bool,
    pub bg: Color,
    pub fill: Color,
    pub raised: Color,
    /// Raised under the pointer, and a chosen menu row.
    pub raised2: Color,
    pub line: Color,
    pub dash: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub on_accent: Color,
    pub amber_dot: Color,
    pub amber_text: Color,
    pub green: Color,
    pub red: Color,
    pub scrim: Color,
    /// The drop area's glow (still, and while a file is held over it) and the well behind its symbol.
    pub glow: Color,
    pub glow2: Color,
    pub well: Color,
    /// The 3 px ring round an open menu's button or a field being typed in.
    pub ring: Color,
    pub tag_line: Color,
    pub knob_off: Color,
    pub knob_on: Color,
    pub menu_shadow: Color,
    /// The icon's gold, for what's switched on or chosen: flat for edges, top to bottom for fills.
    pub gold: Color,
    pub gold_top: Color,
    pub gold_bottom: Color,
}

impl Look {
    pub const DARK: Look = Look {
        dark: true,
        bg: color!(0x0f1726),
        fill: color!(0x162135),
        raised: color!(0x1c2a42),
        raised2: color!(0x22324e),
        line: color!(0x25344f),
        dash: color!(0x2d3f62),
        text: color!(0xdce6f5),
        dim: color!(0x8a9ab5),
        accent: color!(0x86adff),
        accent_hover: color!(0x9cbdff),
        on_accent: color!(0x0b1527),
        amber_dot: color!(0xffc46b),
        amber_text: color!(0xffc46b),
        green: color!(0x6fd3a0),
        red: color!(0xff8b8b),
        scrim: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
        glow: color!(0x182640),
        glow2: color!(0x1d3152),
        well: Color::from_rgba8(0x86, 0xad, 0xff, 0.12),
        ring: Color::from_rgba8(0x86, 0xad, 0xff, 0.35),
        tag_line: color!(0x33476b),
        knob_off: color!(0xb9c4d6),
        knob_on: color!(0x0b1527),
        menu_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
        gold: color!(0xf5c17a),
        gold_top: color!(0xf8d596),
        gold_bottom: color!(0xf3ae67),
    };

    pub const LIGHT: Look = Look {
        dark: false,
        bg: color!(0xeef2f8),
        fill: color!(0xffffff),
        raised: color!(0xf5f7fb),
        raised2: color!(0xeaeff7),
        line: color!(0xd5deeb),
        dash: color!(0xb7c6de),
        text: color!(0x17223a),
        dim: color!(0x5b6a84),
        accent: color!(0x2c60d6),
        accent_hover: color!(0x2655c0),
        on_accent: color!(0xffffff),
        amber_dot: color!(0xe8902e),
        amber_text: color!(0x9a5408),
        green: color!(0x1a7a4b),
        red: color!(0xc43a3a),
        scrim: Color::from_rgba8(0x17, 0x22, 0x3a, 0.35),
        glow: color!(0xf9fbff),
        glow2: color!(0xe6eefc),
        well: Color::from_rgba8(0x2c, 0x60, 0xd6, 0.10),
        ring: Color::from_rgba8(0x2c, 0x60, 0xd6, 0.28),
        tag_line: color!(0xcdd7e6),
        knob_off: color!(0xffffff),
        knob_on: color!(0xffffff),
        menu_shadow: Color::from_rgba8(0x1e, 0x32, 0x5a, 0.18),
        gold: color!(0xd18b2c),
        gold_top: color!(0xe2a645),
        gold_bottom: color!(0xc47822),
    };

    /// The computer's mode; with none, light on Linux (as GNOME's apps), else Night Window.
    pub fn for_mode(mode: Mode) -> Look {
        match mode {
            Mode::Light => Look::LIGHT,
            Mode::None if cfg!(target_os = "linux") => Look::LIGHT,
            Mode::Dark | Mode::None => Look::DARK,
        }
    }

    /// The same look with every colour's alpha times `alpha`: how a whole group of widgets fades.
    pub fn fade(self, alpha: f32) -> Look {
        let f = |c: Color| c.scale_alpha(alpha);
        Look {
            dark: self.dark,
            bg: f(self.bg),
            fill: f(self.fill),
            raised: f(self.raised),
            raised2: f(self.raised2),
            line: f(self.line),
            dash: f(self.dash),
            text: f(self.text),
            dim: f(self.dim),
            accent: f(self.accent),
            accent_hover: f(self.accent_hover),
            on_accent: f(self.on_accent),
            amber_dot: f(self.amber_dot),
            amber_text: f(self.amber_text),
            green: f(self.green),
            red: f(self.red),
            scrim: f(self.scrim),
            glow: f(self.glow),
            glow2: f(self.glow2),
            well: f(self.well),
            ring: f(self.ring),
            tag_line: f(self.tag_line),
            knob_off: f(self.knob_off),
            knob_on: f(self.knob_on),
            menu_shadow: f(self.menu_shadow),
            gold: f(self.gold),
            gold_top: f(self.gold_top),
            gold_bottom: f(self.gold_bottom),
        }
    }

    pub fn gold_fill(self) -> iced::Background {
        let down = iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI));
        let both = down.add_stop(0.0, self.gold_top);
        iced::Gradient::Linear(both.add_stop(1.0, self.gold_bottom)).into()
    }

    /// A control under the pointer: 6% toward white in dark, toward black in light.
    pub fn hover(self, c: Color) -> Color {
        shade(
            c,
            if self.dark {
                Color::WHITE
            } else {
                Color::BLACK
            },
        )
    }

    /// A control being pressed: 6% the other way from hover.
    pub fn press(self, c: Color) -> Color {
        shade(
            c,
            if self.dark {
                Color::BLACK
            } else {
                Color::WHITE
            },
        )
    }

    /// iced's own theme for what the app doesn't style itself (the window's background, default text).
    pub fn theme(self) -> Theme {
        Theme::custom(
            if self.dark {
                "Sidelight Dark"
            } else {
                "Sidelight Light"
            },
            Palette {
                background: self.bg,
                text: self.text,
                primary: self.accent,
                success: self.green,
                warning: self.amber_dot,
                danger: self.red,
            },
        )
    }
}

fn shade(c: Color, toward: Color) -> Color {
    Color {
        a: c.a,
        ..palette::mix(c, toward, 0.06)
    }
}

/// WCAG contrast ratio of two opaque colours.
#[cfg(test)]
pub(crate) fn contrast(fg: Color, bg: Color) -> f32 {
    let (a, b) = (fg.relative_luminance(), bg.relative_luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: Color) -> u32 {
        let [r, g, b, _] = c.into_rgba8();
        u32::from_be_bytes([0, r, g, b])
    }

    #[test]
    fn dark_and_light_match_the_table() {
        let d = Look::DARK;
        let got = [
            d.bg,
            d.fill,
            d.raised,
            d.line,
            d.dash,
            d.text,
            d.dim,
            d.accent,
            d.on_accent,
            d.amber_dot,
            d.amber_text,
            d.green,
            d.red,
        ]
        .map(hex);
        assert_eq!(
            got,
            [
                0x0f1726, 0x162135, 0x1c2a42, 0x25344f, 0x2d3f62, 0xdce6f5, 0x8a9ab5, 0x86adff,
                0x0b1527, 0xffc46b, 0xffc46b, 0x6fd3a0, 0xff8b8b
            ]
        );
        let l = Look::LIGHT;
        let got = [
            l.bg,
            l.fill,
            l.raised,
            l.line,
            l.dash,
            l.text,
            l.dim,
            l.accent,
            l.on_accent,
            l.amber_dot,
            l.amber_text,
            l.green,
            l.red,
        ]
        .map(hex);
        assert_eq!(
            got,
            [
                0xeef2f8, 0xffffff, 0xf5f7fb, 0xd5deeb, 0xb7c6de, 0x17223a, 0x5b6a84, 0x2c60d6,
                0xffffff, 0xe8902e, 0x9a5408, 0x1a7a4b, 0xc43a3a
            ]
        );
        assert_eq!((hex(d.scrim), d.scrim.a), (0x000000, 0.5));
        assert_eq!((hex(l.scrim), l.scrim.a), (0x17223a, 0.35));
    }

    #[test]
    fn every_text_colour_reads_4_5_to_1() {
        for look in [Look::DARK, Look::LIGHT] {
            for bg in [look.bg, look.fill, look.raised] {
                for fg in [
                    look.text,
                    look.dim,
                    look.accent,
                    look.amber_text,
                    look.green,
                    look.red,
                ] {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{:06x} on {:06x}: {ratio:.2}",
                        hex(fg),
                        hex(bg)
                    );
                }
            }
            assert!(contrast(look.on_accent, look.accent) >= 4.5);
        }
    }

    #[test]
    fn fade_scales_only_alpha() {
        let faded = Look::DARK.fade(0.5);
        assert_eq!(faded.text.a, 0.5);
        assert_eq!(faded.text.r, Look::DARK.text.r);
        assert_eq!(faded.scrim.a, 0.25);
        assert!(faded.dark);
    }

    #[test]
    fn no_preference_is_light_on_linux_only() {
        let expected = match cfg!(target_os = "linux") {
            true => Look::LIGHT,
            false => Look::DARK,
        };
        assert_eq!(Look::for_mode(Mode::None), expected);
    }

    #[test]
    fn mode_change_rebuilds_look() {
        assert_eq!(Look::for_mode(Mode::Dark), Look::DARK);
        assert_eq!(Look::for_mode(Mode::Light), Look::LIGHT);
    }

    #[test]
    fn hover_and_press_go_opposite_ways() {
        let lum = |c: Color| c.relative_luminance();
        let c = Look::DARK.accent;
        assert!(lum(Look::DARK.hover(c)) > lum(c) && lum(Look::DARK.press(c)) < lum(c));
        let c = Look::LIGHT.accent;
        assert!(lum(Look::LIGHT.hover(c)) < lum(c) && lum(Look::LIGHT.press(c)) > lum(c));
    }
}
