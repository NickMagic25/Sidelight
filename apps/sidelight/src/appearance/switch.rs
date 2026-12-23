//! On or off settings: a 30 x 18 switch, gold when on. Pressed, its knob swells into a drop of glass, slides over and
//! settles (`motion::knob`).
use std::time::Instant;

use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Layout, Renderer, Shell, layout, mouse, renderer};
use iced::{
    Background, Border, Color, Element, Event, Length, Point, Rectangle, Shadow, Size, Theme,
    Vector, gradient, touch, window,
};

use super::Look;
use crate::motion::{KNOB_LEN, Knob, knob};

const SIZE: Size = Size::new(30.0, 18.0);
const KNOB: f32 = 14.0;
const EDGE: f32 = 2.0;
/// How much further the drop of glass reaches than the knob: at each side, and above and below.
const SWELL: Vector = Vector::new(5.5, 3.0);

pub(crate) fn switch<'a, M: Clone + 'a>(
    look: Look,
    on: bool,
    on_toggle: impl Fn(bool) -> M + 'a,
) -> Element<'a, M> {
    let pressed = Some(on_toggle(!on));
    Element::new(Switch { look, on, pressed })
}

/// A switch for a setting this computer can't have: off, faded and fixed.
pub(crate) fn switch_unavailable<'a, M: Clone + 'a>(look: Look) -> Element<'a, M> {
    Element::new(Switch {
        look: look.fade(0.4),
        on: false,
        pressed: None,
    })
}

struct Switch<M> {
    look: Look,
    on: bool,
    pressed: Option<M>,
}

struct State {
    on: bool,
    /// Only a press moves the knob: a page whose rows have shifted hands a switch another's state.
    pressed: bool,
    now: Knob,
    moving: Option<Moving>,
}

struct Moving {
    from: Knob,
    /// None until the first frame.
    since: Option<Instant>,
}

impl State {
    fn at_rest(on: bool) -> Self {
        Self {
            on,
            pressed: false,
            now: Knob::at_rest(on),
            moving: None,
        }
    }

    fn turn(&mut self, on: bool) {
        if self.on == on {
            return;
        }
        // A film of a test build has no pointer.
        if !self.pressed && option_env!("SIDELIGHT_TEST_SWITCHES").is_none() {
            *self = Self::at_rest(on);
            return;
        }
        self.on = on;
        self.pressed = false;
        self.moving = Some(Moving {
            from: self.now,
            since: None,
        });
    }

    /// Where the knob is at `now`; true while it moves.
    fn frame(&mut self, now: Instant) -> bool {
        let Some(moving) = &mut self.moving else {
            return false;
        };
        let since = *moving.since.get_or_insert(now);
        let t = now.saturating_duration_since(since).as_secs_f32();
        self.now = knob(moving.from, self.on, t);
        if t >= KNOB_LEN {
            self.moving = None;
        }
        self.moving.is_some()
    }
}

impl<M: Clone, R: Renderer> Widget<M, Theme, R> for Switch<M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::at_rest(self.on))
    }

    fn diff(&self, tree: &mut Tree) {
        tree.state.downcast_mut::<State>().turn(self.on);
    }

    fn size(&self) -> Size<Length> {
        Size::new(SIZE.width.into(), SIZE.height.into())
    }

    fn layout(&mut self, _: &mut Tree, _: &R, _: &layout::Limits) -> layout::Node {
        layout::Node::new(SIZE)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &R,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.frame(*now) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if cursor.is_over(layout.bounds()) =>
            {
                if let Some(message) = &self.pressed {
                    state.pressed = true;
                    shell.publish(message.clone());
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &R,
    ) -> mouse::Interaction {
        match self.pressed.is_some() && cursor.is_over(layout.bounds()) {
            true => mouse::Interaction::Pointer,
            false => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut R,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let (look, Knob { place, glass, gold }) = (self.look, state.now);
        let moving = state.moving.is_some();
        let mut fill = |bounds: Rectangle, border: Border, shadow, fill: Background| {
            let mut quad = renderer::Quad {
                bounds,
                border,
                shadow,
                ..renderer::Quad::default()
            };
            quad.snap &= !moving; // between whole pixels, or it moves in jerks
            renderer.fill_quad(quad, fill);
        };
        let track = layout.bounds();
        let round = |bounds: Rectangle| iced::border::rounded(bounds.height / 2.0);
        if gold < 1.0 {
            fill(track, round(track), Shadow::default(), look.line.into());
        }
        if gold > 0.0 {
            let gold = look.gold_fill().scale_alpha(gold);
            fill(track, round(track), Shadow::default(), gold);
        }

        let shown = knob_in(track, place, glass, crate::language::right_to_left());
        let shade = 0.25 * if look.dark { 1.0 - gold } else { 1.0 };
        let shade = shade.max(0.3 * glass) * look.text.a;
        let shadow = match shade > 0.0 {
            true => Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, shade),
                offset: Vector::new(0.0, 1.0),
                blur_radius: 2.0,
            },
            false => Shadow::default(),
        };
        let solid = blend(look.knob_off, look.knob_on, gold).scale_alpha(1.0 - glass);
        fill(shown, round(shown), shadow, solid.into());
        if glass > 0.0 {
            let white = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a * glass * look.text.a);
            let sheen = gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                .add_stop(0.0, white(0.42))
                .add_stop(0.6, white(0.16))
                .add_stop(1.0, white(0.26));
            let rim = Border {
                color: white(0.85),
                width: 0.75,
                ..round(shown)
            };
            let sheen = iced::Gradient::Linear(sheen).into();
            fill(shown, rim, Shadow::default(), sheen);
        }
    }
}

/// The knob in its track, `place` of the way over; in a language read from the right, the other way round.
fn knob_in(track: Rectangle, place: f32, glass: f32, mirror: bool) -> Rectangle {
    let place = if mirror { 1.0 - place } else { place };
    let left = EDGE + place * (SIZE.width - KNOB - 2.0 * EDGE);
    let knob = Rectangle::new(
        track.position() + Vector::new(left, EDGE),
        Size::new(KNOB, KNOB),
    );
    let swell = SWELL * glass;
    Rectangle::new(
        Point::new(knob.x - swell.x, knob.y - swell.y),
        Size::new(KNOB + 2.0 * swell.x, KNOB + 2.0 * swell.y),
    )
}

fn blend(from: Color, to: Color, share: f32) -> Color {
    let part = |a: f32, b: f32| a + (b - a) * share;
    Color {
        r: part(from.r, to.r),
        g: part(from.g, to.g),
        b: part(from.b, to.b),
        a: part(from.a, to.a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn at_rest_the_knob_is_two_points_from_its_end() {
        let track = Rectangle::new(Point::new(100.0, 50.0), SIZE);
        let knob = |place, mirror| knob_in(track, place, 0.0, mirror);
        let at = |x| Rectangle::new(Point::new(x, 52.0), Size::new(14.0, 14.0));
        assert_eq!(knob(0.0, false), at(102.0));
        assert_eq!(knob(1.0, false), at(114.0));
        // Arabic: on is to the left.
        assert_eq!(knob(0.0, true), at(114.0));
        assert_eq!(knob(1.0, true), at(102.0));
    }

    /// Pressed, it asks for frames until it has settled and then for none; turned back halfway, it carries on from
    /// where it is.
    #[cfg(debug_assertions)] // iced's headless renderer `()` exists only in debug builds
    #[test]
    fn it_moves_when_pressed_and_only_while_it_moves() {
        use iced::advanced::clipboard;
        let look = Look::DARK;
        let made = |on: bool| -> Element<'_, bool, Theme, ()> {
            let pressed = Some(!on);
            Element::new(Switch { look, on, pressed })
        };
        let mut page = made(false);
        let mut tree = Tree::new(&page);
        let node = layout::Node::new(SIZE);
        let start = Instant::now();
        let send = |page: &mut Element<'_, bool, Theme, ()>, tree: &mut Tree, event: Event| {
            let mut told = Vec::new();
            let mut shell = Shell::new(&mut told);
            page.as_widget_mut().update(
                tree,
                &event,
                Layout::new(&node),
                mouse::Cursor::Available(Point::new(5.0, 5.0)),
                &(),
                &mut clipboard::Null,
                &mut shell,
                &Rectangle::with_size(SIZE),
            );
            let again = shell.redraw_request() != window::RedrawRequest::Wait;
            (told, again)
        };
        let press = || Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let frame = |n: u32| {
            let now = start + Duration::from_micros(16_667) * n;
            Event::Window(window::Event::RedrawRequested(now))
        };
        let place = |tree: &Tree| tree.state.downcast_ref::<State>().now.place;
        assert_eq!(send(&mut page, &mut tree, frame(0)), (vec![], false));
        assert_eq!(send(&mut page, &mut tree, press()).0, [true]);
        page = made(true);
        tree.diff(&page);
        let mut last = place(&tree);
        let mut frames = 0;
        while send(&mut page, &mut tree, frame(1 + frames)).1 {
            assert!(place(&tree) >= last && place(&tree) - last < 0.16);
            last = place(&tree);
            frames += 1;
            assert!(frames < 40);
        }
        assert_eq!((place(&tree), frames), (1.0, 30));
        // Back, and back again before it's there.
        send(&mut page, &mut tree, press());
        page = made(false);
        tree.diff(&page);
        for n in 50..62 {
            send(&mut page, &mut tree, frame(n));
        }
        let halfway = place(&tree);
        assert!((0.1..0.9).contains(&halfway), "{halfway}");
        send(&mut page, &mut tree, press());
        page = made(true);
        tree.diff(&page);
        send(&mut page, &mut tree, frame(62));
        assert_eq!(place(&tree), halfway);
    }
}
