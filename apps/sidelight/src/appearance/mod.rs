mod drop;
mod fonts; // Inter and Hack, and fitting text to a width
mod look;
#[cfg(test)]
mod smallest_window;
pub(crate) mod style;
mod switch;
mod symbols;
mod widgets;

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(crate) use drop::drop_back;
pub(crate) use fonts::{
    HACK, INTER, INTER_MEDIUM, INTER_SEMIBOLD, balance, chinese_or_japanese, fit, load_fonts,
    text_width,
};
pub(crate) use look::Look;
#[cfg(test)]
pub(crate) use smallest_window::pressed_in_smallest;
pub(crate) use switch::{switch, switch_unavailable};
pub(crate) use symbols::{Symbol, symbol, symbol_stroke};
#[cfg(all(test, debug_assertions))]
pub(crate) use widgets::flip;
pub(crate) use widgets::{
    Align, MENU_GAP, MENU_GAP_NEAR, dot, field_ring, left_to_right, nudge, own_paste, pasting,
    popover, radio, reading_order, ringed, shift, standby, tick, whole_parts,
};

/// The Mac's title bar, which the page runs under; Windows draws its own above the page.
pub(crate) const TITLE_BAR: f32 = if cfg!(target_os = "macos") { 28.0 } else { 0.0 };
pub(crate) const SCALE: f32 = 1.15;
pub(crate) const MOST: f32 = 2.2; // full screen on a 2560 x 1440 monitor
/// The size the window opens at.
pub(crate) const LEAST: iced::Size = iced::Size::new(700.0, 600.0 + TITLE_BAR);
pub(crate) const SMALL: f32 = 0.65;
/// How much of the window's shrinking the zoom takes, so text stays readable: 0.85 at the smallest.
const EASE: f32 = (1.0 - 0.85 / SCALE) / (1.0 - SMALL);
/// 1.3.0's opening size, which nobody chose.
const BEFORE: iced::Size = iced::Size::new(575.0, 500.0 + TITLE_BAR);

pub(crate) fn smallest() -> iced::Size {
    LEAST * SMALL
}

/// The least a kept window opens at. 1.3.0's own opening size was nobody's choice.
#[cfg(target_os = "linux")]
pub(crate) fn kept_least(kept: iced::Size, fit: f32) -> iced::Size {
    let before =
        (kept.width - BEFORE.width).abs() < 2.0 && (kept.height - BEFORE.height).abs() < 2.0;
    if before { LEAST * fit } else { smallest() }
}

// The main window's zoom, which iced also multiplies window sizes by (an f32's bits).
static ZOOM: AtomicU32 = AtomicU32::new(0);
// Under 1 on a screen too small for `LEAST`, which draws everything smaller.
static FIT: AtomicU32 = AtomicU32::new(0);
// The main window's screen: its pixels per point before the zoom.
static SCREEN: AtomicU32 = AtomicU32::new(0);

pub(crate) fn screen_fit() -> f32 {
    match FIT.load(Relaxed) {
        0 => 1.0,
        bits => f32::from_bits(bits),
    }
}

pub(crate) fn set_screen(screen: iced::Size) -> f32 {
    let fit = fit_in(screen);
    FIT.store(fit.to_bits(), Relaxed);
    fit
}

pub(crate) fn fit_in(screen: iced::Size) -> f32 {
    let room = ((screen.width - 20.0) / LEAST.width).min((screen.height - 90.0) / LEAST.height);
    room.clamp(0.7, 1.0)
}

pub(crate) fn zoom() -> f32 {
    match ZOOM.load(Relaxed) {
        0 => SCALE,
        bits => f32::from_bits(bits),
    }
}

pub(crate) fn set_zoom(zoom: f32) {
    ZOOM.store(zoom.to_bits(), Relaxed);
}

/// The screen's pixels in one of the page's points.
pub(crate) fn pixels() -> f32 {
    let screen = match SCREEN.load(Relaxed) {
        0 => 2.0,
        bits => f32::from_bits(bits),
    };
    screen * zoom()
}

pub(crate) fn set_pixels(screen: f32) {
    SCREEN.store(screen.to_bits(), Relaxed);
}

/// The size a window should take on its screen, if not its own.
pub(crate) fn size_for(
    window: iced::Size,
    screen: iced::Size,
    opening: bool,
) -> Option<iced::Size> {
    let fit = fit_in(screen);
    let usual = LEAST * fit;
    let near = |size: iced::Size| {
        (window.width - size.width).abs() < 1.0 && (window.height - size.height).abs() < 1.0
    };
    // No taller: GNOME cuts the height to the screen before the window is first measured.
    let cut = (window.width - LEAST.width).abs() < 1.0
        && window.height < LEAST.height + 1.0
        && window.height > screen.height - 120.0;
    let unchosen = opening && (near(BEFORE) || (fit < 1.0 && cut));
    let too_tall = fit < 1.0 && window.height > screen.height;
    ((unchosen || too_tall) && !near(usual)).then_some(usual)
}

/// Follows the window without steps, so a drag is smooth.
pub(crate) fn zoom_for(window: iced::Size, fit: f32) -> f32 {
    let share = |size: f32, usual: f32| match (size - usual).abs() < 1.0 {
        true => 1.0, // read back a hair off at some display scales
        false => size / usual,
    };
    let usual = LEAST * fit;
    let held = share(window.width, usual.width).min(share(window.height, usual.height));
    let grown = held.max(SMALL / fit) - 1.0;
    let zoom = SCALE * fit * (1.0 + grown * if grown < 0.0 { EASE } else { 0.75 });
    zoom.min(MOST)
}
pub(crate) const MARGIN: f32 = 16.0;
/// The page's top margin: 8 under the Mac's title bar, 12 under Windows' own.
pub(crate) const PAGE_TOP: f32 = if cfg!(target_os = "macos") {
    TITLE_BAR + 8.0
} else {
    12.0
};
pub(crate) const GAP: f32 = 12.0;
/// Room at the page's right edge (the left in a mirrored window) for a list's scroll handle: lists run into it, everything else stops short of it.
pub(crate) const GUTTER: f32 = 10.0;
pub(crate) const INNER: f32 = 8.0;
pub(crate) const RADIUS: f32 = 10.0;
pub(crate) const RADIUS_GROUP: f32 = 12.0;
pub(crate) const RADIUS_DROP: f32 = 16.0;
pub(crate) const RADIUS_SMALL: f32 = 8.0;
pub(crate) const MAIN_H: f32 = 38.0;
pub(crate) const SMALL_H: f32 = 28.0;
pub(crate) const SQUARE: f32 = 34.0;
pub(crate) const GEAR: f32 = 48.0; // the Settings button
/// On the Mac its taller row grows upwards, so nothing under it moves.
pub(crate) const PAGE_TOP_GEAR: f32 = if cfg!(target_os = "macos") {
    PAGE_TOP - (GEAR - SQUARE)
} else {
    PAGE_TOP
};
pub(crate) const FIELD_H: f32 = 32.0;
pub(crate) const TEXT_HELP: f32 = 12.0;
pub(crate) const TEXT: f32 = 13.0;
pub(crate) const TEXT_TITLE: f32 = 15.0;
pub(crate) const TEXT_DROP: f32 = 21.0;
/// Inter's own line height (CSS's "normal", as in the design); iced's default is 1.3. For lines stacked one on another.
pub(crate) const LINE: f32 = 1.21;

#[cfg(test)]
mod zoom_tests {
    use super::*;

    #[test]
    fn the_window_never_shows_less_than_at_its_usual_size() {
        assert_eq!(zoom_for(LEAST, 1.0), SCALE);
        assert_eq!(zoom_for(LEAST * 4.0, 1.0), MOST);
        // Made larger, the page has at least the room it was drawn for; smaller, never under 85% of it.
        for step in 0..60 {
            let window = LEAST * (SMALL + step as f32 * 0.05);
            let room = if step < 7 { 0.85 } else { 1.0 };
            assert!(window.width / zoom_for(window, 1.0) >= LEAST.width / SCALE * room - 0.5);
            assert!(window.height / zoom_for(window, 1.0) >= LEAST.height / SCALE * room - 0.5);
        }
        // As read back at a display scale of 4/3.
        let short = iced::Size::new(699.75, LEAST.height);
        assert_eq!(zoom_for(short, 1.0), SCALE);
    }

    #[test]
    fn a_smaller_window_draws_everything_smaller() {
        // Less than the window does.
        assert!((zoom_for(smallest(), 1.0) - 0.85).abs() < 0.001);
        assert!(zoom_for(LEAST * 0.8, 1.0) > 0.9);
        assert_eq!(zoom_for(LEAST * 0.1, 1.0), zoom_for(smallest(), 1.0));
    }

    #[test]
    fn a_drag_has_no_steps() {
        for fit in [1.0, 0.8] {
            let mut last = zoom_for(smallest(), fit);
            for point in 0..2000 {
                let zoom = zoom_for(smallest() + iced::Size::new(1.0, 1.0) * point as f32, fit);
                assert!(
                    zoom >= last && zoom - last < 0.004,
                    "{point}: {last} {zoom}"
                );
                last = zoom;
            }
        }
    }

    #[test]
    fn a_small_screen_draws_the_same_page_smaller() {
        assert_eq!(fit_in(iced::Size::new(1408.0, 881.0)), 1.0);
        let laptop = fit_in(iced::Size::new(1093.0, 614.0)); // 1366 x 768 at 125%
        assert!(laptop < 0.9 && LEAST.height * laptop <= 614.0 - 89.0);
        assert_eq!(zoom_for(LEAST * laptop, laptop), SCALE * laptop);
    }

    #[test]
    fn a_window_keeps_the_size_it_was_given() {
        let (desk, laptop) = (
            iced::Size::new(1920.0, 1080.0),
            iced::Size::new(1093.0, 614.0),
        );
        let usual = LEAST * fit_in(laptop);
        assert_eq!(size_for(LEAST, desk, true), None);
        assert_eq!(size_for(smallest(), desk, true), None);
        assert_eq!(size_for(iced::Size::new(620.0, 560.0), desk, true), None);
        // 1.3.0's usual size, and a usual one a small screen can't show.
        assert_eq!(size_for(BEFORE, desk, true), Some(LEAST));
        assert_eq!(size_for(LEAST, laptop, true), Some(usual));
        assert_eq!(size_for(usual, laptop, true), None);
        let cut = iced::Size::new(LEAST.width, LEAST.height - 91.0);
        assert_eq!(size_for(cut, laptop, true), Some(usual));
        assert_eq!(size_for(smallest(), laptop, true), None);
        // As wide as it opens, but made short by hand.
        let short = iced::Size::new(LEAST.width, 450.0);
        assert_eq!(size_for(short, laptop, true), None);
        // Once open, only one taller than the screen itself comes back.
        assert_eq!(size_for(BEFORE, desk, false), None);
        assert_eq!(size_for(iced::Size::new(1093.0, 590.0), laptop, true), None);
        assert_eq!(
            size_for(iced::Size::new(1100.0, 880.0), laptop, false),
            Some(usual)
        );
        assert_eq!(size_for(iced::Size::new(1200.0, 1100.0), desk, false), None);
    }
}
