//! Pieces the screens share: groups and their rows, the buttons, typed fields, fields you choose from and their menus.
use iced::Alignment::Center;
use iced::Length::{Fill, FillPortion, Fixed, Shrink};
use iced::alignment::Horizontal;
use iced::{
    Color, Element, Length, Padding,
    widget::{
        Button, Column, Row, Space, TextInput, button, column, container, progress_bar, responsive,
        row, rule, scrollable, text, text::LineHeight, text_input,
    },
};

use crate::appearance::{
    self, Align, GUTTER, INTER_MEDIUM, INTER_SEMIBOLD, LINE, Look, MENU_GAP, RADIUS, Symbol,
    popover, ringed, style, symbol,
};

/// Cancel and the main button below a question, sign-in or update: two halves of the full width, at the main buttons'
/// height; either can be switched off.
pub(super) fn choices<'a, M: Clone + 'a>(
    look: Look,
    cancel: (String, Option<M>),
    go: (String, Option<M>),
) -> Element<'a, M> {
    row![
        choice(look, cancel.0, false).on_press_maybe(cancel.1),
        choice(look, go.0, true).on_press_maybe(go.1)
    ]
    .spacing(10)
    .into()
}

/// One of them, or a box's only button.
pub(super) fn choice<'a, M: Clone + 'a>(look: Look, label: String, primary: bool) -> Button<'a, M> {
    button(text(label).font(INTER_SEMIBOLD).width(Fill).center())
        .width(Fill)
        .height(appearance::MAIN_H)
        .padding(0)
        .style(move |_, status| {
            if primary {
                style::primary(look, status)
            } else {
                style::secondary(look, status)
            }
        })
}

/// A main button (Back, Install, Import): its symbol and label, the symbol at 40% too while it can't be pressed.
pub(super) fn main_button<'a, M: Clone + 'a>(
    look: Look,
    mark: Symbol,
    label: String,
    primary: bool,
    message: Option<M>,
) -> Button<'a, M> {
    let ink = if primary { look.on_accent } else { look.text };
    let ink = if message.is_some() {
        ink
    } else {
        ink.scale_alpha(0.4)
    };
    let inside = row![symbol(mark, 16.0, ink), text(label).font(INTER_SEMIBOLD)]
        .spacing(8)
        .align_y(Center);
    button(container(inside).center(Fill))
        .height(appearance::MAIN_H)
        .padding(0)
        .style(move |_, status| {
            if primary {
                style::primary(look, status)
            } else {
                style::secondary(look, status)
            }
        })
        .on_press_maybe(message)
}

pub(super) fn words<'a>(content: impl Into<String>, size: f32, color: Color) -> text::Text<'a> {
    text(content.into())
        .size(size)
        .color(color)
        .line_height(LINE)
}

/// Small print a line or more long: help under a status or a menu row, an error.
pub(super) fn help<'a>(content: impl Into<String>, color: Color) -> text::Text<'a> {
    text(content.into())
        .size(appearance::TEXT_HELP)
        .color(color)
        .line_height(1.35)
}

/// Where a line of words starts in its own room: the right in Arabic (the window itself is mirrored as a whole).
pub(super) fn start() -> Horizontal {
    match crate::language::right_to_left() {
        true => Horizontal::Right,
        false => Horizontal::Left,
    }
}

/// A box's words as a block set where reading starts, each line too.
pub(super) fn lined<'a>(words: text::Text<'a>) -> text::Text<'a> {
    words.width(Fill).align_x(start())
}

/// A box's dim words.
pub(super) fn box_words<'a>(look: Look, words: String) -> text::Text<'a> {
    lined(
        text(words)
            .size(appearance::TEXT)
            .line_height(1.45)
            .color(look.dim),
    )
}

/// Room before a box's words, in line with its title's.
pub(super) const INDENT: f32 = 25.0;
pub(super) fn indent(top: f32, bottom: f32) -> Padding {
    Padding::ZERO.left(INDENT).top(top).bottom(bottom)
}

/// A part of a box set where reading starts.
pub(super) fn at_start<'a, M: 'a>(part: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(part).width(Fill).into()
}

/// Lines already balanced, each centred.
pub(super) fn centred<'a>(
    lines: String,
    size: f32,
    height: f32,
    color: Color,
    font: iced::Font,
) -> text::Text<'a> {
    text(lines)
        .size(size)
        .line_height(height)
        .color(color)
        .font(font)
        .align_x(Center)
}

/// A box 400 wide over the whole window, title bar too; opaque, so nothing behind it can be pressed meanwhile.
pub(super) fn over_window<'a, M: 'a>(
    look: Look,
    body: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    boxed(look, 400.0, Padding::new(18.0).bottom(16.0), body)
}

fn boxed<'a, M: 'a>(
    look: Look,
    width: f32,
    padding: Padding,
    body: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let dialog = container(body)
        .width(width)
        .padding(padding)
        .style(move |_| style::menu_box(look, 14.0));
    iced::widget::opaque(
        container(dialog)
            .center(Fill)
            .style(move |_| style::scrim(look)),
    )
}

/// A wider box, whose words may be too tall for the window: they scroll between the title and the buttons,
/// their handle in the box's own margin so every edge lines up. `error` stays in sight above the buttons.
pub(super) fn tall_box<'a, M: Clone + 'a>(
    look: Look,
    title: Element<'a, M>,
    body: Element<'a, M>,
    error: Option<text::Text<'a>>,
    actions: Element<'a, M>,
) -> Element<'a, M> {
    let edge = Padding::ZERO.right(12);
    // The words get their height first, so they leave room for an error of four lines.
    let most = if error.is_some() { 260.0 } else { 310.0 };
    let body = scrollable(container(body).padding(edge))
        .direction(scrollable::Direction::Vertical(style::scrollbar()));
    let content = column![
        container(title).padding(edge),
        container(body).max_height(most)
    ]
    .push(error.map(|e| container(e).padding(edge)))
    .push(container(actions).padding(edge))
    .spacing(12);
    boxed(look, 500.0, Padding::new(18.0).right(6), content)
}

/// A box's title: its mark, then the title, from where reading starts.
pub(super) fn box_title<'a, M: 'a>(mark: Symbol, tint: Color, title: String) -> Element<'a, M> {
    let title = text(title).size(14).font(INTER_SEMIBOLD);
    at_start(
        row![symbol(mark, 16.0, tint), title]
            .spacing(9)
            .align_y(Center),
    )
}

/// A progress bar `girth` points high, its share `done` (0 to 1) filled from where reading starts.
pub(super) fn progress<'a, M: 'a>(
    look: Look,
    done: f32,
    length: impl Into<Length>,
    girth: f32,
) -> Element<'a, M> {
    let bar = style::bar(look, girth);
    match crate::language::right_to_left() {
        true => in_parts(bar, done, length.into(), girth),
        false => progress_bar(0.0..=1.0, done)
            .length(length)
            .girth(girth)
            .style(move |_| bar)
            .into(),
    }
}

/// iced's bar is drawn whole, so a mirrored window can't turn it: for Arabic the same two rounded pieces, laid out
/// fill first, which the mirror sets on the right.
fn in_parts<'a, M: 'a, R: iced::advanced::Renderer + 'a>(
    bar: progress_bar::Style,
    done: f32,
    length: Length,
    girth: f32,
) -> Element<'a, M, iced::Theme, R> {
    let piece = move |fill| {
        move |_: &_| container::Style {
            background: Some(fill),
            border: bar.border,
            ..Default::default()
        }
    };
    // A share of 0 shrinks to nothing: iced lays out FillPortion(0) as all the room, and drops a Fixed(0.0) part.
    let share = |n| if n == 0 { Shrink } else { FillPortion(n) };
    let filled = (done.clamp(0.0, 1.0) * 1000.0).round() as u16;
    let fill = container(Space::new()).width(share(filled)).height(girth);
    let track = row![
        fill.style(piece(bar.bar)),
        Space::new().width(share(1000 - filled))
    ];
    container(track)
        .width(length)
        .style(piece(bar.background))
        .into()
}

pub(super) fn note<'a>(look: Look, words: impl Into<String>) -> text::Text<'a> {
    text(words.into())
        .size(appearance::TEXT_HELP)
        .color(look.dim)
        .line_height(1.4)
}

/// A group's own padding: its rows' 12-point sides, with their own top and bottom.
pub(super) fn in_group(top: f32, bottom: f32) -> Padding {
    Padding {
        top,
        bottom,
        left: 12.0,
        right: 12.0,
    }
}

/// A page part that stops short of the scroll handle's gutter (`appearance::GUTTER`).
pub(super) fn gutter<'a, M: 'a>(part: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(part).padding(iced::padding::right(GUTTER)).into()
}

/// The most Settings is wide, so its rows stay together in a bigger window.
const READING_WIDTH: f32 = 680.0;

/// `part` no wider than Settings' page, in the middle of a bigger window (inside the gutter, as the page is).
pub(super) fn middle<'a, M: 'a>(part: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(container(part).max_width(READING_WIDTH))
        .center_x(Fill)
        .into()
}

/// A page that scrolls, its handle in the gutter; `thumb` and `resting` are the handle's strength (see `style::scroll`).
pub(super) fn page_list<'a, M: 'a>(
    look: Look,
    id: &'static str,
    content: impl Into<Element<'a, M>>,
    thumb: f32,
    resting: f32,
) -> scrollable::Scrollable<'a, M> {
    scrollable(gutter(content))
        .id(id)
        .direction(scrollable::Direction::Vertical(style::scrollbar()))
        .style(move |_, status| style::scroll(look, status, thumb, resting))
        .height(Fill)
}

/// An options group: its name, then its box.
pub(super) fn group<'a, M: 'a>(
    look: Look,
    title: impl Into<String>,
    body: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    headed(look, title, None, false, body)
}

/// A group whose heading carries a control on its right (a switch, a small button); `strong` is the
/// heading Refresh from anywhere has, 13 points in the text colour.
pub(super) fn headed<'a, M: 'a>(
    look: Look,
    title: impl Into<String>,
    control: Option<Element<'a, M>>,
    strong: bool,
    body: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let name = if strong {
        words(title, appearance::TEXT, look.text)
    } else {
        words(title, appearance::TEXT_HELP, look.dim)
    };
    let head = Row::new()
        .push(name.font(INTER_SEMIBOLD).width(Fill).align_x(start()))
        .push(control)
        .align_y(Center);
    let gap = if strong { 8.0 } else { 6.0 };
    // Its control on the line of the rows' controls (12 points in, past the group's 1-point border).
    column![
        container(head).padding(iced::padding::left(4).right(13).bottom(gap)),
        container(body)
            .width(Fill)
            .padding(1)
            .style(move |_| style::group(look)),
    ]
    .into()
}

pub(super) fn line<'a, M: 'a>(look: Look) -> Element<'a, M> {
    // Never under a pixel at 100% scaling, or it is lost. Asked at each layout: a resize changes the zoom.
    responsive(move |_| {
        rule::horizontal((1.05 / appearance::zoom()).max(1.0))
            .style(move |_| style::divider(look))
            .into()
    })
    .height(Shrink)
    .into()
}

/// A setting's row: its name (and a line of help) on the left, its control on the right.
pub(super) fn setting<'a, M: 'a>(
    look: Look,
    name: impl Into<String>,
    help: Option<String>,
    control: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    setting_with(look, name, help.map(|help| (help, look.dim)), control)
}

/// A setting's row with its line of help in a colour of its own (amber for a warning).
pub(super) fn setting_with<'a, M: 'a>(
    look: Look,
    name: impl Into<String>,
    help: Option<(String, Color)>,
    control: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let names = column![words(name, appearance::TEXT, look.text)]
        .push(help.map(|(help, ink)| words(help, appearance::TEXT_HELP, ink)))
        .spacing(1)
        .width(Fill);
    // At least 40 points tall, as a row with only a switch is.
    let tall = Space::new().height(appearance::SMALL_H);
    container(row![names, Space::new().width(12), control.into(), tall].align_y(Center))
        .padding([6, 12])
        .into()
}

/// The small 28-point buttons; an empty label makes a square one for its symbol.
pub(super) fn small<M: Clone + 'static>(
    look: Look,
    label: String,
    mark: Option<Symbol>,
    message: Option<M>,
) -> Element<'static, M> {
    sized_small(look, label, mark, message, appearance::SMALL_H, 12.5)
}

/// The same button at another height and size of words.
pub(super) fn sized_small<M: Clone + 'static>(
    look: Look,
    label: String,
    mark: Option<Symbol>,
    message: Option<M>,
    height: f32,
    size: f32,
) -> Element<'static, M> {
    let ink = if message.is_some() {
        look.text
    } else {
        look.text.scale_alpha(0.4)
    };
    let square = label.is_empty();
    let inside = row![]
        .push(mark.map(|mark| symbol(mark, size + 0.5, ink)))
        .push((!square).then(|| text(label).size(size).font(INTER_MEDIUM).line_height(LINE)))
        .spacing((size / 2.0).round())
        .align_y(Center);
    let (width, across, side) = if square {
        (Fixed(height), Fill, 0.0)
    } else {
        (Shrink, Shrink, height / 2.0 - 1.0)
    };
    button(container(inside).center_y(Fill).center_x(across))
        .height(height)
        .width(width)
        .padding([0.0, side])
        .style(move |_, status| style::small(look, status))
        .on_press_maybe(message)
        .into()
}

/// A typed field's name over it.
pub(super) fn labelled<'a, M: 'a>(
    look: Look,
    name: impl Into<String>,
    control: impl Into<Element<'a, M>>,
) -> Column<'a, M> {
    column![
        words(name, appearance::TEXT_HELP, look.dim).font(INTER_MEDIUM),
        control.into()
    ]
    .spacing(4)
}

/// A typed field at the fields' 32-point height (wrap it in `appearance::field_ring`).
pub(super) fn text_field<'a, M: Clone + 'a>(
    look: Look,
    hint: &str,
    value: &str,
) -> TextInput<'a, M> {
    text_input(hint, value)
        .size(appearance::TEXT)
        .line_height(LineHeight::Absolute(16.0.into()))
        .padding([8, 11])
        .style(move |_, status| style::field(look, status))
}

/// A menu's one-line row, lit while `chosen` or under the pointer.
pub(super) fn menu_item<'a, M: Clone + 'a>(
    look: Look,
    chosen: bool,
    content: impl Into<Element<'a, M>>,
    message: impl Into<Option<M>>,
) -> Element<'a, M> {
    button(container(content).center_y(Fill))
        .width(Fill)
        .height(appearance::SQUARE)
        .padding([0, 9])
        .style(move |_, status| style::menu_row(look, chosen, status))
        .on_press_maybe(message.into())
        .into()
}

/// A menu's row: its name, a line of help if it has one, and a tick when chosen.
pub(super) fn menu_row<M: Clone + 'static>(
    look: Look,
    name: String,
    help: Option<String>,
    chosen: bool,
    message: M,
) -> Element<'static, M> {
    let tall = help.is_some();
    let names = column![words(name, appearance::TEXT, look.text)]
        .push(help.map(|help| self::help(help, look.dim)))
        .spacing(1);
    let row = row![names.width(Fill)]
        .push(chosen.then(|| symbol(Symbol::Check, 14.0, look.accent)))
        .align_y(Center);
    if !tall {
        return menu_item(look, chosen, row, message);
    }
    button(container(row))
        .width(Fill)
        .padding([6, 9])
        .style(move |_, status| style::menu_row(look, chosen, status))
        .on_press(message)
        .into()
}

/// A field you choose from: its value and a chevron, ringed while its menu shows under it. 26 points tall when
/// `width` is `Shrink` (the team picker, on the raised fill), else a 32-point field.
pub(super) fn select<M: Clone + 'static>(
    look: Look,
    open: bool,
    value: String,
    width: Length,
    toggle: M,
    dismiss: M,
    menu: impl FnOnce() -> Element<'static, M>,
) -> Element<'static, M> {
    let mini = width == Shrink;
    let (fill, radius, size, height) = if mini {
        (look.raised, 7.0, 12.0, 26.0)
    } else {
        (look.fill, RADIUS, appearance::TEXT, appearance::FIELD_H)
    };
    let inside = row![
        words(value, size, look.text)
            .width(if mini { Shrink } else { Fill })
            .align_x(start()),
        symbol(Symbol::Chev, 14.0, look.dim)
    ]
    .spacing(8)
    .height(Fill)
    .align_y(Center);
    let field = button(inside)
        .width(width)
        .height(height)
        .padding(iced::padding::left(11).right(10))
        .style(move |_, status| style::select(look, open, fill, radius, status))
        .on_press(toggle);
    popover(
        ringed(open, look, radius, field),
        open.then(menu),
        Align::Right,
        MENU_GAP,
        dismiss,
    )
}

/// A "…" menu: one choice, then a line, then a removal in red.
pub(super) fn item_then_remove<M: Clone + 'static>(
    look: Look,
    width: f32,
    (mark, label, message): (Symbol, String, M),
    (remove, removing): (String, M),
) -> Element<'static, M> {
    let item = (mark, label, Some(message));
    let removal = (Symbol::Minus, remove, Some(removing));
    items_then_removals(look, width, [item], [removal])
}

/// A choice in a "…" menu: greyed without a message.
type Choice<M> = (Symbol, String, Option<M>);

/// A "…" menu: its choices, then a line (if there were any), then the removals in red.
pub(super) fn items_then_removals<M: Clone + 'static>(
    look: Look,
    width: f32,
    items: impl IntoIterator<Item = Choice<M>>,
    removals: impl IntoIterator<Item = Choice<M>>,
) -> Element<'static, M> {
    let item = |(mark, label, message): Choice<M>, ink: Color| {
        let ink = if message.is_some() { ink } else { look.dim };
        let inside = row![symbol(mark, 14.0, ink), words(label, appearance::TEXT, ink)]
            .spacing(8)
            .align_y(Center);
        menu_item(look, false, inside, message)
    };
    let mut rows = Vec::from_iter(items.into_iter().map(|i| item(i, look.text)));
    if !rows.is_empty() {
        rows.push(container(line(look)).padding([2, 6]).into());
    }
    rows.extend(removals.into_iter().map(|r| item(r, look.red)));
    menu(look, width, rows)
}

/// A menu's box round its rows.
pub(super) fn menu<'a, M: 'a>(
    look: Look,
    width: f32,
    rows: impl IntoIterator<Item = Element<'a, M>>,
) -> Element<'a, M> {
    container(Column::from_iter(rows).spacing(2))
        .padding(6)
        .width(width)
        .style(move |_| style::menu_box(look, appearance::RADIUS_GROUP))
        .into()
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use iced::Size;
    use iced::advanced::layout::Limits;
    use iced::advanced::widget::Tree;

    /// Every reason a tall box can give leaves its buttons in the smallest window, in every language.
    #[test]
    fn an_error_leaves_room_for_the_buttons() {
        let look = super::Look::DARK;
        for locale in rust_i18n::available_locales!() {
            for key in [
                "usb_bad_address",
                "usb_bad_token",
                "usb_bad_code",
                "usb_check_device",
                "usb_check_server",
                "usb_interrupted",
                "tv_sync_bad_server",
                "tv_sync_disabled",
                "tv_sync_missing",
                "tv_sync_occupied",
                "tv_sync_busy",
                "tv_sync_bad_pairing",
                "sign_in_copy_ended",
                "sign_in_copy_unread",
                "sign_in_copy_route",
                "sign_in_copy_old_server",
                "sign_in_copy_exists",
                "sign_in_copy_in_use",
                "sign_in_copy_team",
                "sign_in_copy_apple",
                "sign_in_copy_storage",
                "sign_in_copy_unknown",
            ] {
                let title = super::box_title(super::Symbol::Link, look.accent, "Title".into());
                let words = iced::widget::space().height(1000).into();
                let error = super::help(rust_i18n::t!(key, locale = locale), look.red);
                let buttons = super::choices(look, ("A".into(), Some(1)), ("B".into(), Some(2)));
                let shown = super::tall_box(look, title, words, Some(error), buttons);
                let frame = format!("{locale} {key}");
                assert_eq!(
                    crate::appearance::pressed_in_smallest(&frame, shown),
                    [1, 2],
                    "{frame}"
                );
            }
        }
    }

    /// Scrolled to its end, a list's foot is on its window's, or its last box loses its border (iced goes by whole
    /// points); short of it, whole points still.
    #[test]
    fn a_list_scrolled_to_its_end_shows_all_of_its_last_line() {
        use iced::advanced::{Layout, widget::Operation, widget::operation::Scrollable};
        use iced::widget::scrollable::{AbsoluteOffset, RelativeOffset};
        use iced::widget::{Id, scrollable, space};
        use iced::{Rectangle, Vector};

        enum Go {
            To(f32),
            End,
            Tell(f32),
        }
        impl Operation for Go {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn scrollable(
                &mut self,
                _: Option<&Id>,
                bounds: Rectangle,
                content: Rectangle,
                translation: Vector,
                list: &mut dyn Scrollable,
            ) {
                match self {
                    Go::To(y) => list.scroll_to(AbsoluteOffset {
                        x: None,
                        y: Some(*y),
                    }),
                    Go::End => list.snap_to(RelativeOffset {
                        x: None,
                        y: Some(1.0),
                    }),
                    Go::Tell(below) => *below = content.height - translation.y - bounds.height,
                }
            }
        }
        for height in [193.2, 193.5, 193.6, 193.9, 194.0] {
            let mut list: iced::Element<'_, (), iced::Theme, ()> =
                scrollable(space().width(50).height(height))
                    .height(56.5)
                    .into();
            let mut tree = Tree::new(&list);
            let room = Limits::new(Size::ZERO, Size::new(50.0, 400.0));
            let node = list.as_widget_mut().layout(&mut tree, &(), &room);
            let mut below = |go: Go| {
                let mut tell = Go::Tell(0.0);
                for step in [&mut { go }, &mut tell] {
                    list.as_widget_mut()
                        .operate(&mut tree, Layout::new(&node), &(), step);
                }
                match tell {
                    Go::Tell(below) => below,
                    _ => unreachable!(),
                }
            };
            assert!(below(Go::End).abs() < 0.001, "{height}");
            assert!((below(Go::To(20.4)) - (height - 56.5 - 20.0)).abs() < 0.001);
        }
    }

    /// Arabic's bar, in its mirrored window, is filled from the right by its share: none, part, all.
    #[test]
    fn the_bar_fills_from_the_right() {
        let look = crate::appearance::Look::DARK;
        for (done, width) in [(0.0, 0.0), (0.25, 175.0), (1.0, 700.0)] {
            let mut bar: iced::Element<'_, (), iced::Theme, ()> = super::in_parts(
                crate::appearance::style::bar(look, 6.0),
                done,
                iced::Fill,
                6.0,
            );
            let mut tree = Tree::new(&bar);
            let limits = Limits::new(Size::ZERO, Size::new(700.0, 100.0));
            let node =
                crate::appearance::flip(&bar.as_widget_mut().layout(&mut tree, &(), &limits));
            let fill = node.children()[0].children()[0].bounds();
            assert_eq!((fill.width, fill.x + fill.width), (width, 700.0), "{done}");
            assert_eq!(node.bounds().height, 6.0, "{done}");
        }
    }
}
