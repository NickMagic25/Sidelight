//! A switch's knob (`knob`), and the More options transition: opening, the app's own view leaves upwards, then the option groups
//! rise into place a row at a time while the label swaps and its arrow turns; closing plays the other way, quicker.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Open,
    Close,
}

pub const OPEN_LEN: f32 = 0.56;
pub const CLOSE_LEN: f32 = 0.44;
/// Once open, the scroll handle stays this long, then fades over `HINT_FADE` unless the pointer is over the list.
pub const HINT_HOLD: f32 = 1.0;
pub const HINT_FADE: f32 = 0.3;

impl Direction {
    /// How long it moves; a click before then is ignored.
    pub fn len(self) -> f32 {
        match self {
            Direction::Open => OPEN_LEN,
            Direction::Close => CLOSE_LEN,
        }
    }

    /// How long frames are needed: opening, the handle's moment too.
    pub fn lasts(self) -> f32 {
        match self {
            Direction::Open => OPEN_LEN + HINT_HOLD + HINT_FADE,
            Direction::Close => CLOSE_LEN,
        }
    }
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` at `x`, the curve's own time found by halving 60 times.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let at = |t: f64, a: f64, b: f64| {
        3.0 * a * (1.0 - t).powi(2) * t + 3.0 * b * (1.0 - t) * t * t + t.powi(3)
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if at(mid, x1.into(), x2.into()) < f64::from(x) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at((lo + hi) / 2.0, y1.into(), y2.into()) as f32
}

/// Arrivals: quick to start, a long gentle settle.
fn arrive(x: f32) -> f32 {
    bezier(0.23, 1.0, 0.32, 1.0, x)
}

/// Departures: leave gently, then go.
fn leave(x: f32) -> f32 {
    bezier(0.4, 0.0, 1.0, 1.0, x)
}

fn part(t: f32, start: f32, length: f32) -> f32 {
    ((t - start) / length).clamp(0.0, 1.0)
}

/// Each part's opacity and how far below its place it is drawn (points), `t` seconds into the transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parts {
    pub basic: (f32, f32),
    /// The option groups by their place in their column, top first.
    pub groups: [(f32, f32); 3],
    pub thumb: f32,
    /// The handle's strength while the pointer is away from the list, times `thumb`.
    pub hint: f32,
    pub more_label: f32,
    pub fewer_label: f32,
    pub arrow_deg: f32,
}

pub fn parts(direction: Direction, t: f32) -> Parts {
    match direction {
        Direction::Open => {
            let p = leave(part(t, 0.0, 0.15));
            let group = |k: f32| {
                let p = arrive(part(t, 0.10 + 0.045 * k, 0.34));
                (p, 16.0 * (1.0 - p))
            };
            Parts {
                basic: (1.0 - p, -8.0 * p),
                groups: [group(0.0), group(1.0), group(2.0)],
                thumb: arrive(part(t, 0.25, 0.20)),
                hint: 1.0 - leave(part(t, OPEN_LEN + HINT_HOLD, HINT_FADE)),
                more_label: 1.0 - part(t, 0.0, 0.10),
                fewer_label: arrive(part(t, 0.08, 0.16)),
                arrow_deg: 180.0 * arrive(part(t, 0.0, 0.30)),
            }
        }
        Direction::Close => {
            let p = leave(part(t, 0.0, 0.16));
            let q = arrive(part(t, 0.12, 0.30));
            Parts {
                basic: (q, -8.0 * (1.0 - q)),
                groups: [(1.0 - p, 10.0 * p); 3],
                thumb: 1.0 - p,
                hint: 1.0 - p,
                more_label: arrive(part(t, 0.08, 0.16)),
                fewer_label: 1.0 - part(t, 0.0, 0.10),
                arrow_deg: 180.0 * (1.0 - arrive(part(t, 0.0, 0.30))),
            }
        }
    }
}

/// Each part at rest, open or closed.
pub fn rest(open: bool) -> Parts {
    if open {
        parts(Direction::Open, Direction::Open.lasts())
    } else {
        parts(Direction::Close, CLOSE_LEN)
    }
}

/// How long a switch's knob takes.
pub const KNOB_LEN: f32 = 0.5;

/// A switch's knob: how far over it is, how much of it is glass, and how gold the track is, each 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Knob {
    pub place: f32,
    pub glass: f32,
    pub gold: f32,
}

impl Knob {
    pub fn at_rest(on: bool) -> Self {
        let on = if on { 1.0 } else { 0.0 };
        Knob {
            place: on,
            glass: 0.0,
            gold: on,
        }
    }
}

/// The knob `t` seconds after it was pressed at `from`: it swells into glass, slides over and settles.
pub fn knob(from: Knob, on: bool, t: f32) -> Knob {
    let end = Knob::at_rest(on);
    if t >= KNOB_LEN {
        return end;
    }
    let smooth = |x| bezier(0.4, 0.0, 0.2, 1.0, x);
    let towards = |from: f32, to: f32, share: f32| from + (to - from) * share;
    let slid = bezier(0.45, 0.0, 0.15, 1.0, part(t, 0.07, 0.33));
    let swollen = towards(from.glass, 1.0, smooth(part(t, 0.0, 0.13)));
    Knob {
        place: towards(from.place, end.place, slid),
        glass: swollen * (1.0 - smooth(part(t, 0.30, 0.20))),
        gold: towards(from.gold, end.gold, smooth(part(t, 0.08, 0.28))),
    }
}

#[cfg(test)]
mod tests {
    use super::Direction::{Close, Open};
    use super::*;

    fn near(found: f32, wanted: f32) {
        assert!((found - wanted).abs() < 0.001, "{found} is not {wanted}");
    }

    fn pair(found: (f32, f32), wanted: (f32, f32)) {
        near(found.0, wanted.0);
        near(found.1, wanted.1);
    }

    // The approved film's own numbers at these moments.
    #[test]
    fn opening_matches_the_film() {
        let s = parts(Open, 0.05);
        pair(s.basic, (0.8367, -1.306));
        s.groups.iter().for_each(|&g| pair(g, (0.0, 16.0)));
        near(s.more_label, 0.5);
        near(s.fewer_label, 0.0);
        near(s.arrow_deg, 108.3995);
        let s = parts(Open, 0.12);
        pair(s.basic, (0.3012, -5.5907));
        pair(s.groups[0], (0.2448, 12.0827));
        pair(s.groups[1], (0.0, 16.0));
        near(s.fewer_label, 0.7754);
        near(s.arrow_deg, 166.5273);
        let s = parts(Open, 0.20);
        pair(s.basic, (0.0, -8.0));
        pair(s.groups[0], (0.8362, 2.621));
        pair(s.groups[1], (0.5892, 6.572));
        pair(s.groups[2], (0.1255, 13.9927));
        near(s.thumb, 0.0);
        let s = parts(Open, 0.30);
        pair(s.groups[0], (0.9842, 0.2523));
        pair(s.groups[1], (0.9514, 0.777));
        pair(s.groups[2], (0.8677, 2.1164));
        near(s.thumb, 0.7754);
        near(s.arrow_deg, 180.0);
        let s = parts(Open, OPEN_LEN);
        pair(s.basic, (0.0, -8.0));
        s.groups.iter().for_each(|&g| pair(g, (1.0, 0.0)));
        near(s.thumb, 1.0);
        near(s.more_label, 0.0);
        near(s.fewer_label, 1.0);
    }

    #[test]
    fn closing_matches_the_film() {
        let s = parts(Close, 0.08);
        s.groups.iter().for_each(|&g| pair(g, (0.6752, 3.2481)));
        near(s.thumb, 0.6752);
        pair(s.basic, (0.0, -8.0));
        near(s.fewer_label, 0.2);
        near(s.arrow_deg, 35.9142);
        let s = parts(Close, 0.20);
        s.groups.iter().for_each(|&g| pair(g, (0.0, 10.0)));
        pair(s.basic, (0.8005, -1.5962));
        near(s.more_label, 0.9974);
        near(s.arrow_deg, 1.2982);
        let s = parts(Close, CLOSE_LEN);
        pair(s.basic, (1.0, 0.0));
        near(s.more_label, 1.0);
        near(s.fewer_label, 0.0);
        near(s.arrow_deg, 0.0);
    }

    #[test]
    fn the_handle_stays_a_moment_then_rests() {
        near(parts(Open, OPEN_LEN + HINT_HOLD).hint, 1.0);
        near(
            parts(Open, OPEN_LEN + HINT_HOLD + HINT_FADE / 2.0).hint,
            1.0 - leave(0.5),
        );
        let open = rest(true);
        near(open.hint, 0.0);
        near(open.thumb, 1.0);
        pair(open.basic, (0.0, -8.0));
        let closed = rest(false);
        pair(closed.basic, (1.0, 0.0));
        assert!(closed.groups.iter().all(|g| g.0 == 0.0));
    }

    /// Every frame at 60 a second is a small step from the one before, on, off and turned back at any moment.
    #[test]
    fn the_knob_moves_in_small_steps() {
        let frames = |from, on| (0..=31).map(move |n| knob(from, on, n as f32 / 60.0));
        let small = |a: Knob, b: Knob, to: bool| {
            let forward = if to { 1.0 } else { -1.0 };
            let step = (b.place - a.place) * forward;
            assert!((0.0..0.16).contains(&step), "{a:?} {b:?}");
            assert!((b.glass - a.glass).abs() < 0.35, "{a:?} {b:?}");
            assert!((b.gold - a.gold).abs() < 0.16, "{a:?} {b:?}");
        };
        for on in [true, false] {
            let there: Vec<_> = frames(Knob::at_rest(!on), on).collect();
            assert_eq!(there[0], Knob::at_rest(!on));
            assert_eq!(there[31], Knob::at_rest(on));
            there
                .windows(2)
                .for_each(|pair| small(pair[0], pair[1], on));
            for turned in there {
                let back: Vec<_> = frames(turned, !on).collect();
                assert_eq!(back[0], turned);
                assert_eq!(back[31], Knob::at_rest(!on));
                back.windows(2)
                    .for_each(|pair| small(pair[0], pair[1], !on));
            }
        }
    }
}
