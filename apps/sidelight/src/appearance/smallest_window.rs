//! For the tests of a box: its main buttons, pressed in the smallest window.

use super::{LEAST, MAIN_H, SMALL, TITLE_BAR, smallest, zoom_for};
use iced::advanced::widget::Tree;
use iced::advanced::{Layout, Shell, clipboard, layout, mouse, renderer::Headless as _};
use iced::{Element, Event, Rectangle, Size};

/// What each main button of `dialog` says when pressed, from the top. Fails if one is outside the window.
pub(crate) fn pressed_in_smallest<M>(frame: &str, dialog: Element<'_, M>) -> Vec<M> {
    iced::advanced::graphics::text::font_system()
        .write()
        .unwrap()
        .load_font(include_bytes!("InterVariable.ttf")[..].into());
    let make = iced::Renderer::new(super::INTER, 16.0.into(), Some("tiny-skia"));
    let renderer = futures::executor::block_on(make).unwrap();
    // The shorter Windows window at its smallest zoom, without the title bar.
    let zoom = zoom_for(smallest(), 1.0);
    let size = (LEAST - Size::new(0.0, TITLE_BAR)) * (SMALL / zoom);
    let mut dialog = super::reading_order(dialog);
    let mut tree = Tree::new(&dialog);
    let limits = layout::Limits::new(Size::ZERO, size);
    let node = dialog.as_widget_mut().layout(&mut tree, &renderer, &limits);
    let mut found = Vec::new();
    buttons(Layout::new(&node), &mut found);
    let mut messages = Vec::new();
    for rect in found {
        assert!(rect.y + rect.height <= size.height - 8.0, "{frame}");
        for event in [
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::ButtonReleased(mouse::Button::Left),
        ] {
            dialog.as_widget_mut().update(
                &mut tree,
                &Event::Mouse(event),
                Layout::new(&node),
                mouse::Cursor::Available(rect.center()),
                &renderer,
                &mut clipboard::Null,
                &mut Shell::new(&mut messages),
                &Rectangle::with_size(size),
            );
        }
    }
    messages
}

/// The innermost parts of a main button's size: a box round a button can be as tall.
fn buttons(node: Layout<'_>, found: &mut Vec<Rectangle>) {
    let before = found.len();
    for child in node.children() {
        buttons(child, found);
    }
    let bounds = node.bounds();
    let sized = bounds.height == MAIN_H && bounds.width > 120.0;
    if found.len() == before && sized && node.children().count() == 1 {
        found.push(bounds);
    }
}
