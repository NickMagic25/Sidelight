//! The few controls iced 0.14 has no exact match for: the 30 x 18 switch, the tick box and radio as in the design, the
//! status dot, a menu anchored under its button, a shift that stays inside its parent's clip, and a window mirrored for
//! a language read from the right.
//! Also pastes through Sidelight's own Wayland link.
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, clipboard, mouse, overlay, renderer};
use iced::widget::{Space, container, mouse_area};
use iced::{
    Border, Color, Element, Event, Length, Point, Rectangle, Renderer, Shadow, Size, Theme, Vector,
    keyboard,
};

use super::{Look, Symbol, symbol_stroke};

/// On or off settings: 30 x 18, gold when on.
pub(crate) fn switch<'a, M: Clone + 'a>(
    look: Look,
    on: bool,
    on_toggle: impl Fn(bool) -> M + 'a,
) -> Element<'a, M> {
    mouse_area(track(look, on))
        .on_press(on_toggle(!on))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

/// A switch for a setting this computer can't have: off, faded and fixed.
pub(crate) fn switch_unavailable<'a, M: 'a>(look: Look) -> Element<'a, M> {
    track(look.fade(0.4), false).into()
}

fn track<'a, M: 'a>(look: Look, on: bool) -> container::Container<'a, M> {
    let knob = container(Space::new())
        .width(14)
        .height(14)
        .style(move |_| container::Style {
            background: Some(if on { look.knob_on } else { look.knob_off }.into()),
            border: iced::border::rounded(7.0),
            shadow: if on && look.dark {
                Shadow::default()
            } else {
                Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.25 * look.text.a),
                    offset: Vector::new(0.0, 1.0),
                    blur_radius: 2.0,
                }
            },
            ..container::Style::default()
        });
    container(knob)
        .width(30)
        .height(18)
        .padding(iced::padding::top(2).left(if on { 14.0 } else { 2.0 }))
        .style(move |_| container::Style {
            background: Some(if on {
                look.gold_fill()
            } else {
                look.line.into()
            }),
            border: iced::border::rounded(9.0),
            ..container::Style::default()
        })
}

/// The install options' tick box: 16 x 16, corners 4, gold with its tick when on.
pub(crate) fn tick<'a, M: 'a>(look: Look, on: bool) -> Element<'a, M> {
    let inside: Element<'a, M> = if on {
        symbol_stroke(Symbol::Check, 12.0, 2.4, look.on_accent).into()
    } else {
        Space::new().into()
    };
    container(inside)
        .width(16)
        .height(16)
        .center(16)
        .style(move |_| container::Style {
            background: Some(if on {
                look.gold_fill()
            } else {
                look.fill.into()
            }),
            border: Border {
                color: if on { look.gold } else { look.dash },
                width: 1.25,
                radius: 4.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// The chosen Apple ID: a 16 px ring, filled to a thick gold ring when chosen.
pub(crate) fn radio<'a, M: 'a>(look: Look, on: bool) -> Element<'a, M> {
    container(Space::new())
        .width(16)
        .height(16)
        .style(move |_| container::Style {
            background: Some(look.fill.into()),
            border: Border {
                color: if on { look.gold } else { look.dash },
                width: if on { 5.0 } else { 1.25 },
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// A 7 px status dot: green ready, amber needs you, red failed, dim waiting.
pub(crate) fn dot<'a, M: 'a>(color: Color) -> Element<'a, M> {
    container(Space::new())
        .width(7)
        .height(7)
        .style(move |_| container::Style {
            background: Some(color.into()),
            border: iced::border::rounded(3.5),
            ..container::Style::default()
        })
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Right,
}

pub(crate) const MENU_GAP: f32 = 8.0;
/// Under a small button, and above a field with no room below, covering its label.
pub(crate) const MENU_GAP_NEAR: f32 = 3.0;

/// `anchor`, and while `menu` is given, the menu `gap` under it (or `MENU_GAP_NEAR` above), its left or right edge on
/// the anchor's. A press outside the menu, or Escape, sends `on_dismiss`.
pub(crate) fn popover<'a, M: Clone + 'a>(
    anchor: impl Into<Element<'a, M>>,
    menu: Option<Element<'a, M>>,
    align: Align,
    gap: f32,
    on_dismiss: M,
) -> Element<'a, M> {
    let open = menu.is_some();
    // A mirrored window opens the menu from its button's other end.
    let align = match (crate::language::right_to_left(), align) {
        (true, Align::Left) => Align::Right,
        (true, Align::Right) => Align::Left,
        (false, align) => align,
    };
    Element::new(Popover {
        anchor: anchor.into(),
        menu: menu.unwrap_or_else(|| Space::new().into()),
        open,
        align,
        gap,
        on_dismiss,
    })
}

struct Popover<'a, M> {
    anchor: Element<'a, M>,
    menu: Element<'a, M>,
    open: bool,
    align: Align,
    gap: f32,
    on_dismiss: M,
}

impl<M: Clone> Widget<M, Theme, Renderer> for Popover<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.anchor), Tree::new(&self.menu)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[self.anchor.as_widget(), self.menu.as_widget()]);
    }

    fn size(&self) -> Size<Length> {
        self.anchor.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.anchor.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.anchor
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.anchor.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.anchor.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.anchor.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.anchor
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        if !self.open {
            let [anchor, _] = tree.children.as_mut_slice() else {
                return None;
            };
            return self.anchor.as_widget_mut().overlay(
                anchor,
                layout,
                renderer,
                viewport,
                translation,
            );
        }
        Some(overlay::Element::new(Box::new(Menu {
            menu: &mut self.menu,
            tree: &mut tree.children[1],
            anchor: layout.bounds() + translation,
            align: self.align,
            gap: self.gap,
            on_dismiss: self.on_dismiss.clone(),
        })))
    }
}

struct Menu<'a, 'b, M> {
    menu: &'b mut Element<'a, M>,
    tree: &'b mut Tree,
    anchor: Rectangle,
    align: Align,
    gap: f32,
    on_dismiss: M,
}

impl<M: Clone> overlay::Overlay<M, Theme, Renderer> for Menu<'_, '_, M> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let node = self.menu.as_widget_mut().layout(
            self.tree,
            renderer,
            // At least as wide as its button.
            &layout::Limits::new(Size::new(self.anchor.width, 0.0), bounds),
        );
        let size = node.size();
        let x = match self.align {
            Align::Left => self.anchor.x,
            Align::Right => self.anchor.x + self.anchor.width - size.width,
        };
        let below = self.anchor.y + self.anchor.height + self.gap;
        let y = if below + size.height <= bounds.height {
            below
        } else {
            self.anchor.y - MENU_GAP_NEAR - size.height
        };
        // Its place follows its mirrored button; only its inside is mirrored here.
        let node = match crate::language::right_to_left() {
            true => flip(&node),
            false => node,
        };
        node.move_to(Point::new(
            x.clamp(0.0, (bounds.width - size.width).max(0.0)),
            y.max(0.0),
        ))
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.menu.as_widget().draw(
            self.tree,
            renderer,
            theme,
            style,
            layout,
            cursor,
            &layout.bounds(),
        );
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
    ) {
        let bounds = layout.bounds();
        self.menu.as_widget_mut().update(
            self.tree, event, layout, cursor, renderer, clipboard, shell, &bounds,
        );
        let outside = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_)))
            && !cursor.is_over(bounds);
        let escape = matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            })
        );
        if outside || escape {
            shell.publish(self.on_dismiss.clone());
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.menu.as_widget().mouse_interaction(
            self.tree,
            layout,
            cursor,
            &layout.bounds(),
            renderer,
        )
    }
}

/// `content` drawn `dy` lower than its place, inside its parent's clip, with its layout and input unchanged (iced's
/// `Float` draws a moved widget as an overlay, above every clip).
pub(crate) fn shift<'a, M: 'a>(dy: f32, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    nudge(Vector::new(0.0, dy), content)
}

/// As `shift`, any way: a badge drawn hanging over its picture's corner (the other way across in a mirrored window).
pub(crate) fn nudge<'a, M: 'a>(by: Vector, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let by = match crate::language::right_to_left() {
        true => Vector::new(-by.x, by.y),
        false => by,
    };
    Element::new(Shift {
        by,
        ..Shift::new(content)
    })
}

/// Laid out and drawn while hidden too, so its words and symbols are ready before it shows; takes no clicks unless `live`.
pub(crate) fn standby<'a, M: 'a>(live: bool, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Shift {
        live,
        ..Shift::new(content)
    })
}

/// A `parts::page_list` of a column, as tall as the parts that fit whole with `clear` left over; the rest scroll.
pub(crate) fn whole_parts<'a, M: 'a>(
    clear: f32,
    list: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    Element::new(Shift {
        whole: Some(clear),
        ..Shift::new(list)
    })
}

/// The foot of the last part of a laid-out list that is whole in `room`, `clear` left over: the first one's at least.
fn whole_height(list: &layout::Node, room: f32, clear: f32) -> f32 {
    let column = &list.children()[0].children()[0];
    let mut feet = column.children().iter().map(|part| {
        let part = part.bounds();
        part.y + part.height
    });
    let first = feet.next().unwrap_or(0.0);
    let more = feet.take_while(|foot| *foot <= room - clear);
    more.last().unwrap_or(first).min(room)
}

/// A 3 px ring round `content` while `on`, outside it so nothing moves.
pub(crate) fn ringed<'a, M: 'a>(
    on: bool,
    look: Look,
    radius: f32,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    Element::new(Shift {
        ring: on.then_some((look.ring, radius)),
        ..Shift::new(content)
    })
}

/// A field with the 3 px ring round it while it is being typed in.
pub(crate) fn field_ring<'a, M: 'a>(
    look: Look,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    Element::new(Shift {
        ring: Some((look.ring, super::RADIUS)),
        on_focus: true,
        ..Shift::new(content)
    })
}

/// A window's view whose fields paste through `own_paste` when the window library's clipboard is empty.
pub(crate) fn pasting<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Shift {
        pasting: true,
        ..Shift::new(content)
    })
}

/// Clipboard text via Sidelight's Wayland link (`wayland_drop`), which GNOME keeps when it cuts the window
/// library's. Linux only.
pub(crate) fn own_paste() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        crate::wayland_drop::pasted()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The window library's clipboard, with `own_paste` for an empty paste.
struct OwnPaste<'c>(&'c mut dyn Clipboard);

impl Clipboard for OwnPaste<'_> {
    fn read(&self, kind: clipboard::Kind) -> Option<String> {
        let text = self.0.read(kind).filter(|text| !text.is_empty());
        match kind {
            clipboard::Kind::Standard => text.or_else(own_paste),
            clipboard::Kind::Primary => text,
        }
    }

    fn write(&mut self, kind: clipboard::Kind, contents: String) {
        self.0.write(kind, contents);
    }
}

/// Whether the text field in `tree` is being typed in.
fn typing(tree: &Tree) -> bool {
    type Input =
        iced::widget::text_input::State<<Renderer as iced::advanced::text::Renderer>::Paragraph>;
    match &tree.state {
        widget::tree::State::Some(state) => {
            state.downcast_ref::<Input>().is_some_and(Input::is_focused)
        }
        widget::tree::State::None => false,
    }
}

struct Shift<'a, M> {
    by: Vector,
    ring: Option<(Color, f32)>,
    /// The ring only while the text field inside is being typed in.
    on_focus: bool,
    live: bool,
    /// Pastes go through `OwnPaste`.
    pasting: bool,
    /// Laid out mirrored (`reading_order`).
    mirror: bool,
    /// Cut to whole parts (`whole_parts`).
    whole: Option<f32>,
    content: Element<'a, M>,
}

impl<'a, M> Shift<'a, M> {
    fn new(content: impl Into<Element<'a, M>>) -> Self {
        Self {
            by: Vector::ZERO,
            ring: None,
            on_focus: false,
            live: true,
            pasting: false,
            mirror: false,
            whole: None,
            content: content.into(),
        }
    }
}

impl<M> Widget<M, Theme, Renderer> for Shift<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let content = self.content.as_widget_mut();
        let mut node = content.layout(&mut tree.children[0], renderer, limits);
        if let Some(clear) = self.whole {
            let height = whole_height(&node, limits.max().height, clear);
            let limits = limits.max_height(height);
            node = content.layout(&mut tree.children[0], renderer, &limits);
        }
        match self.mirror {
            true => flip(&node),
            false => node,
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        // Hidden, it still hears each redraw (iced works out a control's look then; without it, drawn as switched off).
        let redraw = matches!(
            event,
            Event::Window(iced::window::Event::RedrawRequested(_))
        );
        if !self.live && !redraw {
            return;
        }
        let cursor = if self.live {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };
        let mut own = OwnPaste(clipboard);
        let clipboard: &mut dyn Clipboard = match self.pasting {
            true => &mut own,
            false => &mut *own.0,
        };
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if !self.live {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        if let Some((color, radius)) = self
            .ring
            .filter(|_| !self.on_focus || typing(&tree.children[0]))
        {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds().expand(3.0),
                    border: Border {
                        color,
                        width: 3.0,
                        radius: (radius + 3.0).into(),
                    },
                    ..renderer::Quad::default()
                },
                Color::TRANSPARENT,
            );
        }
        renderer.with_translation(self.by, |renderer| {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        if !self.live {
            return None;
        }
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation + self.by,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        let content = self.content.as_widget_mut();
        if self.live {
            content.operate(&mut tree.children[0], layout, renderer, operation);
        } else {
            content.operate(
                &mut tree.children[0],
                layout,
                renderer,
                &mut Hidden(operation),
            );
        }
    }
}

/// The window: in a language read from the right (Arabic), laid out as for English, then every part moved to its
/// mirror place in its parent. Words, symbols and pictures are drawn as they are.
pub(crate) fn reading_order<'a, M: 'a>(content: Element<'a, M>) -> Element<'a, M> {
    mirrored(crate::language::right_to_left(), content)
}

/// The same shape mirrored or not, so a language change keeps what the window holds (a list's place, typing).
fn mirrored<'a, M: 'a>(mirror: bool, content: Element<'a, M>) -> Element<'a, M> {
    Element::new(Shift {
        mirror,
        ..Shift::new(content)
    })
}

/// Reads from the left in every language (a code's digits).
pub(crate) fn left_to_right<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    reading_order(content.into())
}

/// `node`'s parts, and theirs, moved to their mirror places; `node` itself stays put.
pub(crate) fn flip(node: &layout::Node) -> layout::Node {
    let width = node.size().width;
    let parts = node.children().iter().map(|part| {
        let at = part.bounds();
        flip(part).move_to(Point::new(width - at.x - at.width, at.y))
    });
    layout::Node::with_children(node.size(), parts.collect()).move_to(node.bounds().position())
}

/// An operation as a hidden view takes it: its fields are let go of and never offered, so Tab can't land in them.
struct Hidden<'a>(&'a mut dyn widget::Operation);

impl widget::Operation for Hidden<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn widget::Operation)) {
        self.0.traverse(&mut |inner| operate(&mut Hidden(inner)));
    }

    fn container(&mut self, id: Option<&widget::Id>, bounds: Rectangle) {
        self.0.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&widget::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn widget::operation::Scrollable,
    ) {
        self.0
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(
        &mut self,
        _: Option<&widget::Id>,
        _: Rectangle,
        state: &mut dyn widget::operation::Focusable,
    ) {
        state.unfocus();
    }

    fn text(&mut self, id: Option<&widget::Id>, bounds: Rectangle, text: &str) {
        self.0.text(id, bounds, text);
    }

    fn custom(
        &mut self,
        id: Option<&widget::Id>,
        bounds: Rectangle,
        state: &mut dyn std::any::Any,
    ) {
        self.0.custom(id, bounds, state);
    }

    fn finish(&self) -> widget::operation::Outcome<()> {
        self.0.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::widget::operation::Focusable;

    struct Field(bool);

    impl Focusable for Field {
        fn is_focused(&self) -> bool {
            self.0
        }
        fn focus(&mut self) {
            self.0 = true;
        }
        fn unfocus(&mut self) {
            self.0 = false;
        }
    }

    #[derive(Default)]
    struct Seen {
        fields: usize,
        containers: usize,
    }

    impl widget::Operation for Seen {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn widget::Operation)) {
            operate(self);
        }
        fn container(&mut self, _: Option<&widget::Id>, _: Rectangle) {
            self.containers += 1;
        }
        fn focusable(&mut self, _: Option<&widget::Id>, _: Rectangle, _: &mut dyn Focusable) {
            self.fields += 1;
        }
    }

    /// Whatever their heights: in one language a line's help takes one row, in another two.
    #[test]
    fn a_list_ends_with_a_whole_part() {
        use layout::Node;
        let list = |heights: &[f32]| {
            let mut y = 0.0;
            let part = |height: &f32| {
                let part = Node::new(Size::new(300.0, *height)).move_to(Point::new(0.0, y));
                y += height + 12.0;
                part
            };
            let parts = heights.iter().map(part).collect();
            let column = Node::with_children(Size::new(300.0, 0.0), parts);
            Node::with_children(
                Size::ZERO,
                vec![Node::with_children(Size::ZERO, vec![column])],
            )
        };
        assert_eq!(whole_height(&list(&[56.0; 4]), 160.0, 24.0), 124.0);
        assert_eq!(whole_height(&list(&[72.0; 4]), 160.0, 24.0), 72.0);
        assert_eq!(whole_height(&list(&[72.0, 40.0, 56.0]), 160.0, 24.0), 124.0);
        assert_eq!(whole_height(&list(&[88.0, 56.0]), 90.0, 24.0), 88.0);
        assert_eq!(whole_height(&list(&[120.0]), 90.0, 24.0), 90.0);
    }

    /// Parts swap ends, theirs too; the node stays put, and mirroring twice undoes it.
    #[test]
    fn a_mirror_swaps_every_part_across_its_parent() {
        use layout::Node;
        let label = Node::new(Size::new(60.0, 20.0)).move_to(Point::new(10.0, 4.0));
        let icon = Node::new(Size::new(16.0, 16.0)).move_to(Point::new(80.0, 6.0));
        let button = Node::with_children(Size::new(100.0, 28.0), vec![label, icon])
            .move_to(Point::new(20.0, 0.0));
        let row =
            Node::with_children(Size::new(300.0, 28.0), vec![button]).move_to(Point::new(5.0, 9.0));
        let mirrored = flip(&row);
        let places = |node: &Node| -> Vec<Rectangle> {
            let button = &node.children()[0];
            [button.bounds()]
                .into_iter()
                .chain(button.children().iter().map(Node::bounds))
                .collect()
        };
        assert_eq!(mirrored.bounds(), row.bounds());
        let [button, label, icon] = places(&mirrored)[..] else {
            panic!()
        };
        assert_eq!((button.x, button.y), (180.0, 0.0));
        assert_eq!((label.x, label.y, label.width), (30.0, 4.0, 60.0));
        assert_eq!((icon.x, icon.y), (4.0, 6.0));
        assert_eq!(places(&flip(&mirrored)), places(&row));
    }

    #[test]
    fn a_language_change_keeps_what_the_window_holds() {
        type Input = iced::widget::text_input::State<
            <Renderer as iced::advanced::text::Renderer>::Paragraph,
        >;
        fn input(tree: &mut Tree) -> Option<&mut Input> {
            let here = matches!(&tree.state, widget::tree::State::Some(s) if s.downcast_ref::<Input>().is_some());
            match (&mut tree.state, here) {
                (widget::tree::State::Some(state), true) => state.downcast_mut::<Input>(),
                _ => tree.children.iter_mut().find_map(input),
            }
        }
        let page = || -> Element<'static, ()> {
            iced::widget::container(iced::widget::text_input("", "")).into()
        };
        let mut tree = Tree::new(&mirrored(false, page()));
        input(&mut tree).unwrap().focus();
        for mirror in [true, false] {
            tree.diff(&mirrored(mirror, page()));
            assert!(input(&mut tree).unwrap().is_focused(), "{mirror}");
        }
    }

    #[test]
    fn a_hidden_view_has_no_fields_to_tab_to() {
        let mut seen = Seen::default();
        let mut field = Field(true);
        let mut hidden = Hidden(&mut seen);
        widget::Operation::container(&mut hidden, None, Rectangle::default());
        widget::Operation::focusable(&mut hidden, None, Rectangle::default(), &mut field);
        widget::Operation::traverse(&mut hidden, &mut |op| {
            op.focusable(None, Rectangle::default(), &mut Field(false))
        });
        assert_eq!((seen.fields, seen.containers), (0, 1));
        // A field left focused as its view hid is let go of.
        assert!(!field.0);
    }
}
