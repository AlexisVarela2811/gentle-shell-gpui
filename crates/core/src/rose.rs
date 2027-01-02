//! The rose that greets, seen from above: which dots paint it at each moment
//! of its opening. Petals in the order they grow, each turned by the golden
//! angle; the inner ones lie over the outer ones. The outer ones open first,
//! the heart last.

use std::time::Duration;

use crate::contrast::{AA_TEXT, Rgb, ratio};

/// The most dots of a rose: up to about 1300x900 its cells are the design's.
pub const MAX_DOTS: usize = 24_000;

/// How long it takes to open and dim, and to close.
pub const OPENS: Duration = Duration::from_millis(3200);
pub const CLOSES: Duration = Duration::from_millis(650);

/// How strong it is as it opens, and once it rests where the theme's text
/// allows it.
const GREETS: f32 = 0.8;
pub const REST: f32 = 0.36;

/// How far a dot is from the next one, px, in a window where they fit.
const CELL: f32 = 7.;
const PETALS: usize = 64;
/// The golden angle, in radians: no petal grows right over another.
const TURN: f32 = 2.399_96;

/// A square dot: its middle and its side, px, and its share (0 to 1) of the
/// rose's glow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dot {
    pub x: f32,
    pub y: f32,
    pub side: f32,
    pub tone: f32,
}

/// How open (0 a bud, 1 whole) and how strong the rose is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub open: f32,
    pub glow: f32,
}

impl Moment {
    pub fn resting(rest: f32) -> Self {
        Self {
            open: 1.,
            glow: rest,
        }
    }

    /// `elapsed` after it began to open; it ends dimmed to `rest`.
    pub fn opening(elapsed: Duration, rest: f32) -> Self {
        let t = share(elapsed, OPENS);
        if t >= 1. {
            return Self::resting(rest);
        }
        Self {
            open: if t < 0.5 {
                2. * t * t
            } else {
                1. - (2. - 2. * t).powi(2) / 2.
            },
            glow: if t < 0.7 {
                GREETS * (t * 5.).min(1.)
            } else {
                GREETS - (GREETS - rest) * (t - 0.7) / 0.3
            },
        }
    }

    /// `elapsed` after it began to close from this moment.
    pub fn closing(self, elapsed: Duration) -> Self {
        let t = share(elapsed, CLOSES);
        Self {
            open: self.open * (1. - t * t),
            glow: self.glow * (1. - t.powi(3)),
        }
    }
}

fn share(elapsed: Duration, of: Duration) -> f32 {
    (elapsed.as_secs_f32() / of.as_secs_f32()).min(1.)
}

/// How strong a rose of `dot`'s color may rest, [`REST`] at most, so `text`
/// still reads (AA) over its lightest dots on each of `grounds`. A ground where
/// the text doesn't read with no rose doesn't count.
pub fn readable_rest(text: Rgb, dot: Rgb, grounds: &[Rgb]) -> f32 {
    const STEPS: u32 = 72;
    let reads = |rest: f32, ground: Rgb| ratio(text, dot.over(f64::from(rest), ground)) >= AA_TEXT;
    (1..=STEPS)
        .map(|step| REST * step as f32 / STEPS as f32)
        .take_while(|&rest| {
            grounds
                .iter()
                .all(|&ground| reads(rest, ground) || !reads(0., ground))
        })
        .last()
        .unwrap_or(0.)
}

/// A petal in the window: its middle, where it points to, how wide it is and
/// how much light it gets for where it points to.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Petal {
    x: f32,
    y: f32,
    to: (f32, f32),
    wide: f32,
    light: f32,
}

/// The petals, the innermost first. The outer ones open first, and each
/// unfolds from the bud.
fn petals(open: f32, (width, height): (f32, f32)) -> [Petal; PETALS] {
    let reach = width.hypot(height) * 0.56;
    std::array::from_fn(|i| {
        let at = i as f32 / (PETALS - 1) as f32;
        let turn = i as f32 * TURN;
        let to = (turn.cos(), turn.sin());
        let opened = 1. - (1. - (open * 1.55 - (1. - at) * 0.55).clamp(0., 1.)).powi(3);
        let size = reach * (0.13 + 0.87 * opened);
        let far = size * (0.01 + 0.84 * at.powf(0.95));
        Petal {
            x: width / 2. + to.0 * far,
            y: height * 0.47 + to.1 * far,
            to,
            wide: size * (0.035 + 0.235 * at.powf(0.8)),
            light: 0.1 * (turn + 2.2).cos(),
        }
    })
}

impl Petal {
    /// How far any of it is from its middle.
    fn radius(&self) -> f32 {
        self.wide * 1.12
    }

    /// How light it is at a point (0 to 1), if it is there: dark where it goes
    /// under the next one, light at its rim.
    fn shade(&self, x: f32, y: f32) -> Option<f32> {
        let (x, y) = (x - self.x, y - self.y);
        if x * x + y * y > self.radius().powi(2) {
            return None;
        }
        let out = (x * self.to.0 + y * self.to.1) / (self.wide * 0.92);
        let across = (y * self.to.0 - x * self.to.1) / (self.wide * 1.1);
        let edge = out * out + across * across;
        if edge > 1. {
            return None;
        }
        let rim = if edge > 0.88 && out > -0.2 { 0.3 } else { 0. };
        let from_heart = ((out + 1.) / 2.).max(0.);
        Some((0.02 + 0.62 * from_heart.powf(1.6) + rim + self.light).clamp(0., 1.))
    }
}

/// How far apart the dots are in a window of `size`: more in a big one, so
/// they are [`MAX_DOTS`] at most.
fn cell((width, height): (f32, f32)) -> f32 {
    let mut cell = CELL.max((width * height / MAX_DOTS as f32).sqrt());
    while (width / cell).ceil() * (height / cell).ceil() > MAX_DOTS as f32 {
        cell *= 1.01;
    }
    cell
}

/// The dots of a rose this `open` in a window of `size`.
pub fn dots(open: f32, size: (f32, f32)) -> Vec<Dot> {
    let petals = petals(open, size);
    let cell = cell(size);
    let (x, y) = (size.0 / 2., size.1 * 0.47);
    let far = petals
        .iter()
        .map(|petal| (petal.x - x).hypot(petal.y - y) + petal.radius())
        .fold(0., f32::max);
    let along = |side: f32| {
        (0..)
            .map(move |i| (i as f32 + 0.5) * cell)
            .take_while(move |&at| at < side)
    };
    let mut dots = Vec::new();
    for dot_y in along(size.1) {
        for dot_x in along(size.0) {
            if (dot_x - x).hypot(dot_y - y) > far {
                continue;
            }
            let shade = petals.iter().find_map(|petal| petal.shade(dot_x, dot_y));
            if let Some(shade) = shade {
                dots.push(Dot {
                    x: dot_x,
                    y: dot_y,
                    side: cell * (0.16 + 0.6 * shade),
                    tone: 0.1 + 0.9 * shade,
                });
            }
        }
    }
    dots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contrast::{AA_TEXT, ratio};

    const WINDOW: (f32, f32) = (1280., 820.);

    /// How far the farthest dot is from the heart.
    fn reach(dots: &[Dot]) -> f32 {
        let (x, y) = (WINDOW.0 / 2., WINDOW.1 * 0.47);
        dots.iter()
            .map(|dot| (dot.x - x).hypot(dot.y - y))
            .fold(0., f32::max)
    }

    /// The dots of the heart: the bud's size around the middle.
    fn heart(open: f32) -> Vec<Dot> {
        let (x, y) = (WINDOW.0 / 2., WINDOW.1 * 0.47);
        let mut dots = dots(open, WINDOW);
        dots.retain(|dot| (dot.x - x).hypot(dot.y - y) < 40.);
        dots
    }

    #[test]
    fn a_bud_opens_until_it_fills_the_window() {
        let (bud, half, whole) = (dots(0., WINDOW), dots(0.5, WINDOW), dots(1., WINDOW));
        assert!(!bud.is_empty());
        assert!(reach(&bud) < WINDOW.1 / 4., "{}", reach(&bud));
        assert!(reach(&bud) < reach(&half) && bud.len() < half.len());
        // Whole, there are dots by each corner.
        for (x, y) in [(0., 0.), (1280., 0.), (0., 820.), (1280., 820.)] {
            let near = |dot: &Dot| (dot.x - x).hypot(dot.y - y) < 60.;
            assert!(whole.iter().any(near), "none by {x},{y}");
        }
    }

    #[test]
    fn the_outer_petals_open_first_and_the_heart_last() {
        // The bud has grown a lot and its heart hasn't moved yet.
        assert!(reach(&dots(0.3, WINDOW)) > 2. * reach(&dots(0., WINDOW)));
        assert!(!heart(0.).is_empty());
        let inner = |open| petals(open, WINDOW)[0];
        assert_eq!(inner(0.3), inner(0.));
        assert_ne!(inner(0.7), inner(0.));
    }

    #[test]
    fn dots_are_in_the_window_and_bigger_where_they_are_lighter() {
        let whole = dots(1., WINDOW);
        for dot in &whole {
            assert!((0. ..WINDOW.0).contains(&dot.x) && (0. ..WINDOW.1).contains(&dot.y));
            assert!(dot.side > 0. && dot.tone > 0. && dot.tone <= 1., "{dot:?}");
        }
        let by = |a: &&Dot, b: &&Dot| a.tone.total_cmp(&b.tone);
        let dark = whole.iter().min_by(by).unwrap();
        let light = whole.iter().max_by(by).unwrap();
        assert!(dark.tone < 0.4 && light.tone > 0.8);
        assert!(dark.side < light.side);
    }

    #[test]
    fn a_big_window_has_bigger_cells_not_more_dots() {
        for size in [
            (720., 480.),
            WINDOW,
            (2560., 1440.),
            (7680., 4320.),
            (12_000., 300.),
        ] {
            let count = dots(1., size).len();
            assert!((1000..=MAX_DOTS).contains(&count), "{size:?}: {count}");
        }
        // No size, or none yet: nothing, and no endless loop.
        assert!(dots(1., (0., 0.)).is_empty());
    }

    #[test]
    fn a_common_window_has_the_cells_of_the_design() {
        assert_eq!(cell(WINDOW), CELL);
        assert!(cell((2560., 1440.)) > CELL);
    }

    #[test]
    fn it_opens_then_dims_and_rests() {
        let at = |millis| Moment::opening(Duration::from_millis(millis), 0.3);
        assert_eq!(at(0), Moment { open: 0., glow: 0. });
        let lit = at(2000);
        assert!(lit.open > 0.5 && lit.open < 1. && lit.glow > 0.7);
        assert!(at(2800).glow < lit.glow);
        assert_eq!(at(3200), Moment::resting(0.3));
        assert_eq!(
            at(9000),
            Moment {
                open: 1.,
                glow: 0.3
            }
        );
    }

    #[test]
    fn it_closes_from_where_it_was() {
        let from = Moment {
            open: 0.6,
            glow: 0.8,
        };
        assert_eq!(from.closing(Duration::ZERO), from);
        let half = from.closing(CLOSES / 2);
        assert!(half.open < 0.6 && half.open > 0. && half.glow < 0.8 && half.glow > 0.);
        assert_eq!(from.closing(CLOSES), Moment { open: 0., glow: 0. });
    }

    #[test]
    fn it_rests_as_strong_as_the_text_over_it_allows() {
        let (black, dot) = (Rgb::hex(0x000000), Rgb::hex(0xf095c8));
        // White reads over all of it.
        assert_eq!(readable_rest(Rgb::hex(0xffffff), dot, &[black]), REST);
        // A gray that barely reads on black asks for a dimmer one.
        let gray = Rgb::hex(0x808080);
        let rest = readable_rest(gray, dot, &[black]);
        assert!(rest > 0. && rest < REST, "{rest}");
        assert!(ratio(gray, dot.over(f64::from(rest), black)) >= AA_TEXT);
        // It asks nothing of a ground where it doesn't read anyway.
        assert_eq!(readable_rest(gray, dot, &[black, gray]), rest);
    }
}
