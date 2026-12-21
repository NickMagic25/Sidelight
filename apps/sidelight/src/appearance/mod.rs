mod drop;
mod fonts; // Inter and Hack, and fitting text to a width
mod look;
pub(crate) mod style;
mod symbols;
mod widgets;

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(crate) use drop::drop_back;
pub(crate) use fonts::{
    HACK, INTER, INTER_MEDIUM, INTER_SEMIBOLD, balance, chinese_or_japanese, fit, load_fonts,
    text_width,
};
pub(crate) use look::Look;
pub(crate) use symbols::{Symbol, symbol, symbol_stroke};
#[cfg(all(test, debug_assertions))]
pub(crate) use widgets::flip;
pub(crate) use widgets::{
    Align, MENU_GAP, MENU_GAP_NEAR, dot, field_ring, left_to_right, nudge, own_paste, pasting,
    popover, radio, reading_order, ringed, shift, standby, switch, switch_unavailable, tick,
};

/// The Mac's title bar, which the page runs under; Windows draws its own above the page.
pub(crate) const TITLE_BAR: f32 = if cfg!(target_os = "macos") { 28.0 } else { 0.0 };
pub(crate) const SCALE: f32 = 1.15;
pub(crate) const MOST: f32 = 1.6;
pub(crate) const LEAST: iced::Size = iced::Size::new(700.0, 600.0 + TITLE_BAR);

// The main window's zoom, which iced also multiplies window sizes by (an f32's bits).
static ZOOM: AtomicU32 = AtomicU32::new(0);
// Under 1 on a screen too small for `LEAST`, which draws everything smaller.
static FIT: AtomicU32 = AtomicU32::new(0);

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

fn fit_in(screen: iced::Size) -> f32 {
    let room = ((screen.width - 20.0) / LEAST.width).min((screen.height - 90.0) / LEAST.height);
    room.clamp(0.7, 1.0)
}

pub(crate) fn zoom() -> f32 {
    match ZOOM.load(Relaxed) {
        0 => SCALE,
        bits => f32::from_bits(bits),
    }
}

// What's on screen now, which lags `zoom` by a frame: iced's sizes are in these points.
static DRAWN: AtomicU32 = AtomicU32::new(0);

pub(crate) fn drawn() -> f32 {
    match DRAWN.load(Relaxed) {
        0 => SCALE,
        bits => f32::from_bits(bits),
    }
}

pub(crate) fn set_drawn(zoom: f32) {
    DRAWN.store(zoom.to_bits(), Relaxed);
}

pub(crate) fn set_zoom(zoom: f32) {
    ZOOM.store(zoom.to_bits(), Relaxed);
}

/// Grows more slowly than the window, in twentieths so text isn't remade at every step of a drag.
pub(crate) fn zoom_for(window: iced::Size, fit: f32) -> f32 {
    let grown = (window.width / LEAST.width).min(window.height / LEAST.height) / fit;
    let zoom = SCALE * fit * (1.0 + (grown - 1.0).max(0.0) * 0.75);
    (zoom.min(MOST) * 20.0 + 0.001).floor() / 20.0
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
    fn the_window_never_shows_less_than_at_its_smallest() {
        assert_eq!(zoom_for(LEAST, 1.0), SCALE);
        assert_eq!(zoom_for(LEAST * 0.8, 1.0), SCALE);
        assert_eq!(zoom_for(LEAST * 4.0, 1.0), MOST);
        for step in 0..40 {
            let grown = LEAST * (1.0 + step as f32 * 0.05);
            assert!(grown.width / zoom_for(grown, 1.0) >= LEAST.width / SCALE - 0.5);
        }
    }

    #[test]
    fn a_small_screen_draws_the_same_page_smaller() {
        assert_eq!(fit_in(iced::Size::new(1408.0, 881.0)), 1.0);
        let laptop = fit_in(iced::Size::new(1093.0, 614.0)); // 1366 x 768 at 125%
        assert!(laptop < 0.9 && LEAST.height * laptop <= 614.0 - 89.0);
        assert!(zoom_for(LEAST * laptop, laptop) <= SCALE * laptop);
    }
}
