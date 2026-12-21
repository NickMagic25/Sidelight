mod drop;
mod fonts; // Inter and Hack, and fitting text to a width
mod look;
pub(crate) mod style;
mod symbols;
mod widgets;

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
pub(crate) const TEXT_DROP: f32 = 17.0;
/// Inter's own line height (CSS's "normal", as in the design); iced's default is 1.3. For lines stacked one on another.
pub(crate) const LINE: f32 = 1.21;
