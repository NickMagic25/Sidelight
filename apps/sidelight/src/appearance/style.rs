//! How each control looks. Every function takes the `Look`, so a faded look fades the control with it.
use iced::widget::{button, container, progress_bar, rule, scrollable, text_input};
use iced::{Background, Border, Color, Shadow, Vector, border};

use super::{Look, RADIUS, RADIUS_GROUP, RADIUS_SMALL};

fn edge(color: Color, radius: f32) -> Border {
    Border {
        color,
        width: 1.0,
        radius: radius.into(),
    }
}

/// A disabled control: the whole of it at 40%, as in the design (`opacity: .4`).
fn disabled(style: button::Style) -> button::Style {
    button::Style {
        background: style.background.map(|b| b.scale_alpha(0.4)),
        text_color: style.text_color.scale_alpha(0.4),
        border: Border {
            color: style.border.color.scale_alpha(0.4),
            ..style.border
        },
        ..style
    }
}

fn plain(look: Look, background: Color, line: Color, radius: f32) -> button::Style {
    button::Style {
        background: Some(background.into()),
        text_color: look.text,
        border: edge(line, radius),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// Import, Install, Next, Verify, Continue.
pub(crate) fn primary(look: Look, status: button::Status) -> button::Style {
    let fill = match status {
        button::Status::Hovered => look.accent_hover,
        button::Status::Pressed => look.press(look.accent),
        _ => look.accent,
    };
    // No border at all: iced paints even a see-through one over the fill, a point in from each edge.
    let style = button::Style {
        text_color: look.on_accent,
        border: border::rounded(RADIUS),
        ..plain(look, fill, Color::TRANSPARENT, RADIUS)
    };
    if status == button::Status::Disabled {
        disabled(style)
    } else {
        style
    }
}

/// Back, Cancel: the raised fill with the line border.
pub(crate) fn secondary(look: Look, status: button::Status) -> button::Style {
    raised(look, status, RADIUS)
}

/// The small buttons in lists and groups (Sign out, Check now, Set up), 28 high.
pub(crate) fn small(look: Look, status: button::Status) -> button::Style {
    raised(look, status, RADIUS_SMALL)
}

fn raised(look: Look, status: button::Status, radius: f32) -> button::Style {
    let fill = match status {
        button::Status::Hovered => look.raised2,
        button::Status::Pressed => look.press(look.raised2),
        _ => look.raised,
    };
    let style = plain(look, fill, look.line, radius);
    if status == button::Status::Disabled {
        disabled(style)
    } else {
        style
    }
}

/// The 34 x 34 buttons (Settings' cogwheel, the back arrow) and the device menu's button.
pub(crate) fn square(look: Look, status: button::Status) -> button::Style {
    let fill = match status {
        button::Status::Hovered => look.raised,
        button::Status::Pressed => look.raised2,
        _ => look.fill,
    };
    plain(look, fill, look.line, RADIUS)
}

/// A whole box that opens a page (Settings' Apps and Profiles): as `square`, with a group's corners.
pub(crate) fn card(look: Look, status: button::Status) -> button::Style {
    button::Style {
        border: edge(look.line, RADIUS_GROUP),
        ..square(look, status)
    }
}

/// The device menu's button: as `square`, with the accent border while its menu is open.
pub(crate) fn chip(look: Look, open: bool, status: button::Status) -> button::Style {
    let style = square(look, status);
    if open {
        button::Style {
            border: edge(look.accent, RADIUS),
            ..style
        }
    } else {
        style
    }
}

/// A row in a menu: the chosen one, and any under the pointer, on the second raised fill.
pub(crate) fn menu_row(look: Look, chosen: bool, status: button::Status) -> button::Style {
    let lit = chosen || matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: lit.then(|| look.raised2.into()),
        text_color: look.text,
        border: border::rounded(RADIUS_SMALL),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// A field you choose from on `fill`, ringed in the accent while its menu is open.
pub(crate) fn select(
    look: Look,
    open: bool,
    fill: Color,
    radius: f32,
    status: button::Status,
) -> button::Style {
    let fill = match status {
        button::Status::Hovered => look.hover(fill),
        button::Status::Pressed => look.press(fill),
        _ => fill,
    };
    plain(
        look,
        fill,
        if open { look.accent } else { look.line },
        radius,
    )
}

/// A control with nothing round it (a tick box's row, the app's icon, More options).
pub(crate) fn bare(look: Look, _status: button::Status) -> button::Style {
    button::Style {
        background: None,
        text_color: look.text,
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// A row of tabs: a well round them.
pub(crate) fn segments(look: Look) -> container::Style {
    container::Style {
        background: Some(look.fill.into()),
        border: edge(look.line, RADIUS),
        ..container::Style::default()
    }
}

/// One tab: the chosen one raised, the others bare until the pointer is over them.
pub(crate) fn segment(look: Look, chosen: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (fill, line) = match (chosen, hovered) {
        (true, _) => (look.raised2, look.line),
        (false, true) => (look.raised, Color::TRANSPARENT),
        (false, false) => (Color::TRANSPARENT, Color::TRANSPARENT),
    };
    button::Style {
        text_color: if chosen { look.text } else { look.dim },
        ..plain(look, fill, line, RADIUS_SMALL)
    }
}

/// A settings or options group: the fill, a fine border, corners 12.
pub(crate) fn group(look: Look) -> container::Style {
    container::Style {
        text_color: Some(look.text),
        background: Some(look.fill.into()),
        border: edge(look.line, RADIUS_GROUP),
        ..container::Style::default()
    }
}

/// One of a few to pick from, each in a box of its own: the picked one's edge gold, as its radio.
pub(crate) fn choice(look: Look, on: bool) -> container::Style {
    let line = if on { look.gold } else { look.line };
    container::Style {
        border: Border {
            width: if on { 1.5 } else { 1.0 },
            ..edge(line, RADIUS_GROUP)
        },
        ..group(look)
    }
}

/// A box drawn like a field without being one (the failed screen's words).
pub(crate) fn field_box(look: Look) -> container::Style {
    container::Style {
        text_color: Some(look.text),
        background: Some(look.fill.into()),
        border: edge(look.line, RADIUS),
        ..container::Style::default()
    }
}

/// USB or Wi-Fi beside a device's name.
pub(crate) fn tag(look: Look) -> container::Style {
    container::Style {
        text_color: Some(look.dim),
        border: edge(look.tag_line, 6.0),
        ..container::Style::default()
    }
}

/// An open menu or pop-up: the fill, a fine border and a soft shadow below.
pub(crate) fn menu_box(look: Look, radius: f32) -> container::Style {
    container::Style {
        text_color: Some(look.text),
        background: Some(look.fill.into()),
        border: edge(look.line, radius),
        shadow: Shadow {
            color: look.menu_shadow,
            offset: Vector::new(0.0, 12.0),
            blur_radius: 30.0,
        },
        snap: true,
    }
}

/// What lies behind a pop-up.
pub(crate) fn scrim(look: Look) -> container::Style {
    container::Style {
        background: Some(look.scrim.into()),
        ..container::Style::default()
    }
}

/// A round well of a colour (the drop area's symbol, finished and failed).
pub(crate) fn well(color: Color) -> container::Style {
    container::Style {
        background: Some(color.into()),
        border: border::rounded(999.0),
        ..container::Style::default()
    }
}

/// Name, identifier, Apple ID and password fields; the accent border while typing.
pub(crate) fn field(look: Look, status: text_input::Status) -> text_input::Style {
    let line = match status {
        text_input::Status::Focused { .. } => look.accent,
        _ => look.line,
    };
    let style = text_input::Style {
        background: Background::Color(look.fill),
        border: edge(line, RADIUS),
        icon: look.dim,
        placeholder: look.dim,
        value: look.text,
        selection: look.ring,
    };
    if status == text_input::Status::Disabled {
        text_input::Style {
            value: look.text.scale_alpha(0.4),
            ..style
        }
    } else {
        style
    }
}

/// Lists: no rail; a dim handle, at `thumb` under the pointer and `resting` away from it.
pub(crate) fn scroll(
    look: Look,
    status: scrollable::Status,
    thumb: f32,
    resting: f32,
) -> scrollable::Style {
    let over = !matches!(status, scrollable::Status::Active { .. });
    let handle = look
        .dim
        .scale_alpha(0.35 * if over { thumb } else { resting });
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: handle.into(),
            border: border::rounded(3.0),
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: look.fill.into(),
            border: edge(look.line, RADIUS),
            shadow: Shadow::default(),
            icon: look.text,
        },
    }
}

/// The 6 px rail for `scroll`'s handle.
pub(crate) fn scrollbar() -> scrollable::Scrollbar {
    scrollable::Scrollbar::new()
        .width(6)
        .scroller_width(6)
        .margin(1)
}

/// A progress bar `girth` tall, with round ends.
pub(crate) fn bar(look: Look, girth: f32) -> progress_bar::Style {
    progress_bar::Style {
        background: look.line.into(),
        bar: look.accent.into(),
        border: border::rounded(girth / 2.0),
    }
}

pub(crate) fn divider(look: Look) -> rule::Style {
    rule::Style {
        color: look.line,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(style: button::Style) -> Color {
        match style.background {
            Some(Background::Color(c)) => c,
            _ => Color::TRANSPARENT,
        }
    }

    #[test]
    fn hover_lightens_in_dark_and_darkens_in_light() {
        let lum = |c: Color| c.relative_luminance();
        let (on, off) = (button::Status::Hovered, button::Status::Active);
        assert!(lum(fill(primary(Look::DARK, on))) > lum(fill(primary(Look::DARK, off))));
        assert!(lum(fill(primary(Look::LIGHT, on))) < lum(fill(primary(Look::LIGHT, off))));
        assert!(lum(fill(secondary(Look::DARK, on))) > lum(fill(secondary(Look::DARK, off))));
        assert!(lum(fill(secondary(Look::LIGHT, on))) < lum(fill(secondary(Look::LIGHT, off))));
    }

    #[test]
    fn disabled_is_40_percent() {
        let style = primary(Look::DARK, button::Status::Disabled);
        assert_eq!(fill(style).a, 0.4);
        assert_eq!(style.text_color.a, 0.4);
    }

    #[test]
    fn scroll_thumb_alpha() {
        let handle = |status, thumb, resting| match scroll(Look::DARK, status, thumb, resting)
            .vertical_rail
            .scroller
            .background
        {
            Background::Color(c) => c.a,
            _ => -1.0,
        };
        let over = scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered: false,
            is_vertical_scrollbar_hovered: false,
            is_horizontal_scrollbar_disabled: true,
            is_vertical_scrollbar_disabled: false,
        };
        let away = scrollable::Status::Active {
            is_horizontal_scrollbar_disabled: true,
            is_vertical_scrollbar_disabled: false,
        };
        assert!((handle(over, 1.0, 0.0) - 0.35).abs() < 1e-6);
        assert_eq!(handle(over, 0.0, 1.0), 0.0);
        assert_eq!(handle(away, 1.0, 0.0), 0.0);
        assert!((handle(away, 1.0, 0.5) - 0.175).abs() < 1e-6);
    }
}
