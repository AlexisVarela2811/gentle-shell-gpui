//! A scene that holds still, drawn once into a picture.
//!
//! The window paints everything it shows again on each of its redraws (a
//! blinking caret, a spinner, streamed text), and a frame of thousands of
//! overlapping shapes costs the GPU the same each time. A frame that doesn't
//! change is drawn here instead, off the UI thread, and the window then
//! paints one picture. It must look as if [`super::paint_frame`] had painted
//! it, since the picture takes over from it on screen: shapes land on the
//! same pixels, and gradients mix and dither as GPUI's shaders do.
//!
//! Glyphs stay with GPUI, whose text can't be drawn elsewhere: they are
//! pictures in its atlas already. So does what the scene drew over a glyph.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::{Bounds, RenderImage, point, px};
use resvg::tiny_skia::{FillRule, Mask, Path, PathBuilder, Stroke, Transform};

use super::scene::STRIDE;
use super::{GLOW_LEVELS, GLOW_SIZE, glow_picture, glow_picture_bounds, subpaths};

type Command = [f64; STRIDE];

/// The longest a picture may take to draw. The shipped scenes need well
/// under a second on a 4K window; one that fills it thousands of times over
/// stays with the GPU.
const LONGEST: Duration = Duration::from_secs(5);

/// What a still frame came to.
pub struct Still {
    pub picture: RenderImage,
    /// The commands left to paint over the picture, in their order.
    pub rest: Vec<f64>,
}

/// Draw `commands` (`kit.js` documents them; their paths point into
/// `points`) for a window of `size` logical pixels at `scale`. `None` when
/// the window has no size, or it takes longer than [`LONGEST`].
pub fn draw(commands: &[f64], points: &[f64], size: (f32, f32), scale: f32) -> Option<Still> {
    let mut canvas = Canvas::new(snap(size.0, scale), snap(size.1, scale))?;
    let mut rest = Vec::new();
    let mut kept = Kept::new(canvas.width as usize, canvas.height as usize);
    let mut glows = HashMap::new();
    let started = Instant::now();
    for command in commands.as_chunks::<STRIDE>().0 {
        if started.elapsed() > LONGEST {
            return None;
        }
        let glyph = command[0] as u32 == 3;
        if let Some(area) = area(command, points, scale)
            && (glyph || kept.touches(area))
        {
            kept.add(area);
            rest.extend_from_slice(command);
        } else {
            canvas.draw(command, points, scale, &mut glows);
        }
    }
    let buffer = image::RgbaImage::from_raw(
        canvas.width as u32,
        canvas.height as u32,
        canvas.into_straight_bgra(),
    )?;
    Some(Still {
        picture: RenderImage::new(vec![image::Frame::new(buffer)]),
        rest,
    })
}

/// The device pixel `at` falls on, as GPUI rounds it: halves toward zero.
fn snap(at: f32, scale: f32) -> i32 {
    let at = at * scale;
    (at.abs() - 0.5).ceil().copysign(at) as i32
}

/// The left, top, right and bottom device pixels a command may draw on, as
/// [`Canvas::draw`] places it; `None` when it draws nothing.
fn area(c: &Command, points: &[f64], scale: f32) -> Option<[i32; 4]> {
    let at = |i: usize| c[i] as f32;
    // What isn't snapped covers every pixel it reaches into.
    let reached = |[l, t, r, b]: [f32; 4]| {
        [
            (l * scale).floor() as i32,
            (t * scale).floor() as i32,
            (r * scale).ceil() as i32,
            (b * scale).ceil() as i32,
        ]
    };
    Some(match c[0] as u32 {
        1 | 5 => pixels_of([at(1), at(2), at(3), at(4)], scale),
        2 => {
            let (x, y, rx, ry) = (at(1), at(2), at(3), at(4));
            pixels_of([x - rx, y - ry, rx * 2., ry * 2.], scale)
        }
        // The glyph's line: a monospace font's is at most 1.4 em tall.
        3 => {
            let (x, y, half) = (at(1), at(2), at(3).clamp(4., 200.) * 0.7);
            reached([x - half, y - half, x + half, y + half])
        }
        4 => {
            let (x, y, r) = (at(1), at(2), at(3));
            pixels_of([x - r, y - r, r * 2., r * 2.], scale)
        }
        6 => {
            let half = at(5).max(0.5) / 2.;
            reached([
                at(1).min(at(3)) - half,
                at(2).min(at(4)) - half,
                at(1).max(at(3)) + half,
                at(2).max(at(4)) + half,
            ])
        }
        7 | 8 => {
            // A miter reaches as far as twice the line's width.
            let reach = if c[0] == 7. { at(3).max(0.) * 2. } else { 0. };
            let mut around: Option<[f32; 4]> = None;
            for (run, _) in subpaths(points, c[1], c[2]) {
                for p in run {
                    let (x, y) = (p[0] as f32, p[1] as f32);
                    let [l, t, r, b] = around.unwrap_or([x, y, x, y]);
                    around = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
                }
            }
            let [l, t, r, b] = around?;
            reached([l - reach, t - reach, r + reach, b + reach])
        }
        _ => return None,
    })
}

/// The device pixels the commands left to the window draw on: what touches
/// one must stay over it.
struct Kept {
    width: usize,
    height: usize,
    /// Empty until something is kept.
    pixels: Vec<bool>,
}

impl Kept {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: Vec::new(),
        }
    }

    /// The columns and rows of `area` inside the window.
    fn inside(&self, [l, t, r, b]: [i32; 4]) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let clip = |from: i32, to: i32, end: usize| {
            let to = (to.max(0) as usize).min(end);
            (from.max(0) as usize).min(to)..to
        };
        (clip(l, r, self.width), clip(t, b, self.height))
    }

    fn add(&mut self, area: [i32; 4]) {
        if self.pixels.is_empty() {
            self.pixels = vec![false; self.width * self.height];
        }
        let (columns, rows) = self.inside(area);
        for y in rows {
            let row = y * self.width;
            self.pixels[row + columns.start..row + columns.end].fill(true);
        }
    }

    fn touches(&self, area: [i32; 4]) -> bool {
        if self.pixels.is_empty() {
            return false;
        }
        let (columns, mut rows) = self.inside(area);
        rows.any(|y| {
            let row = y * self.width;
            self.pixels[row + columns.start..row + columns.end].contains(&true)
        })
    }
}

/// A color as red, green, blue and alpha, 0–1.
fn rgba(hex: f64, alpha: f64) -> [f32; 4] {
    let [_, r, g, b] = (hex as u32).to_be_bytes();
    let part = |v: u8| f32::from(v) / 255.;
    [part(r), part(g), part(b), alpha.clamp(0., 1.) as f32]
}

/// What a shape is filled with.
enum Fill {
    Solid([f32; 4]),
    Gradient {
        from: [f32; 4],
        to: [f32; 4],
        /// How far along a pixel is: `x · step.0 + y · step.1 + start`.
        step: (f32, f32),
        start: f32,
    },
}

/// The space GPUI's shaders mix a gradient's colors in, and back.
fn encode(v: f32) -> f32 {
    if v < 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}

fn decode(v: f32) -> f32 {
    if v < 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

impl Fill {
    /// A linear gradient at a CSS `angle` over the box from (`x`, `y`), `w`
    /// by `h` device pixels.
    fn gradient(
        angle: f64,
        [x, y, w, h]: [f32; 4],
        [r0, g0, b0, a0]: [f32; 4],
        [r1, g1, b1, a1]: [f32; 4],
    ) -> Self {
        let turn = (angle as f32 % 360. - 90.).to_radians();
        let (mut dx, mut dy) = (turn.cos(), turn.sin());
        if w > h {
            dy *= h / w;
        } else {
            dx *= w / h;
        }
        let extent = if dx.abs() > dy.abs() { w } else { h };
        let length = dx.hypot(dy) * extent;
        let (dx, dy) = if length > 0. {
            (dx / length, dy / length)
        } else {
            (0., 0.)
        };
        Self::Gradient {
            from: [encode(r0), encode(g0), encode(b0), a0],
            to: [encode(r1), encode(g1), encode(b1), a1],
            step: (dx, dy),
            start: 0.5 - (x + w / 2.) * dx - (y + h / 2.) * dy,
        }
    }

    /// Its color at a pixel, before a gradient's dither.
    fn at(&self, x: i32, y: i32) -> [f32; 4] {
        match self {
            Self::Solid(color) => *color,
            Self::Gradient {
                from,
                to,
                step,
                start,
            } => {
                let along = (x as f32 + 0.5) * step.0 + (y as f32 + 0.5) * step.1 + start;
                let along = along.clamp(0., 1.);
                let mix = |i: usize| from[i] + (to[i] - from[i]) * along;
                [decode(mix(0)), decode(mix(1)), decode(mix(2)), mix(3)]
            }
        }
    }

    /// Whether every pixel of a row has one color.
    fn level(&self) -> bool {
        match self {
            Self::Solid(_) => true,
            Self::Gradient { step, .. } => step.0.abs() < 1e-7,
        }
    }
}

/// The ordered dither GPUI's shaders add to gradients, -1 to 1.
fn dither(x: i32, y: i32) -> f32 {
    let (x, y) = (x as u32 & 3, y as u32 & 3);
    let z = x ^ y;
    let threshold = ((z & 1) << 3) | ((y & 1) << 2) | (z & 2) | ((y & 2) >> 1);
    (threshold as f32 + 0.5) / 8. - 1.
}

/// The picture being drawn, as RGBA pixels with their alpha multiplied in.
struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Option<Self> {
        (width > 0 && height > 0).then(|| Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        })
    }

    /// GPUI's images are BGRA, their alpha apart.
    fn into_straight_bgra(self) -> Vec<u8> {
        let mut pixels = self.pixels;
        for [r, _, b, _] in pixels.as_chunks_mut::<4>().0 {
            std::mem::swap(r, b);
        }
        for [b, g, r, a] in pixels.as_chunks_mut::<4>().0 {
            if *a != 0 && *a != 255 {
                let (alpha, half) = (u32::from(*a), u32::from(*a) / 2);
                for v in [b, g, r] {
                    *v = ((u32::from(*v) * 255 + half) / alpha).min(255) as u8;
                }
            }
        }
        pixels
    }

    /// Lay `fill` over the pixels of `[left, top, right, bottom]`, each as
    /// much as `coverage` says (0–1).
    fn lay(
        &mut self,
        [left, top, right, bottom]: [i32; 4],
        fill: &Fill,
        coverage: impl Fn(i32, i32) -> f32,
    ) {
        let (left, right) = (left.max(0), right.min(self.width));
        let level = fill.level();
        let dithered = matches!(fill, Fill::Gradient { .. });
        for y in top.max(0)..bottom.min(self.height) {
            if left >= right {
                return;
            }
            let row = level.then(|| fill.at(left, y));
            let start = (y as usize * self.width as usize + left as usize) * 4;
            let end = start + (right - left) as usize * 4;
            let pixels = self.pixels[start..end].as_chunks_mut::<4>().0;
            for (x, pixel) in (left..right).zip(pixels) {
                let covered = coverage(x, y);
                if covered <= 0. {
                    continue;
                }
                let [mut r, mut g, mut b, mut a] = row.unwrap_or_else(|| fill.at(x, y));
                if dithered {
                    let by = dither(x, y) / 255.;
                    (r, g, b, a) = (r + by, g + by, b + by, a + by * 1.5);
                }
                a *= covered;
                let through = 1. - a.clamp(0., 1.);
                for (under, over) in pixel.iter_mut().zip([r * a, g * a, b * a, a]) {
                    let over = over.clamp(0., 1.) * 255.;
                    // Adding a half and cutting off rounds: both are positive.
                    *under = (over + f32::from(*under) * through + 0.5) as u8;
                }
            }
        }
    }

    /// Lay `fill` over a box at (`x`, `y`), `w` by `h` logical pixels, its
    /// corners rounded by `radius`.
    fn quad(&mut self, [x, y, w, h]: [f32; 4], radius: f32, scale: f32, fill: &Fill) {
        let area = pixels_of([x, y, w, h], scale);
        let [left, top, right, bottom] = area.map(|v| v as f32);
        if radius <= 0. {
            return self.lay(area, fill, |_, _| 1.);
        }
        let radius = radius * scale;
        let (half_w, half_h) = ((right - left) / 2., (bottom - top) / 2.);
        let (middle_x, middle_y) = (left + half_w, top + half_h);
        self.lay(area, fill, |x, y| {
            // How far past the corner's center, then past its edge.
            let dx = (x as f32 + 0.5 - middle_x).abs() - half_w + radius;
            let dy = (y as f32 + 0.5 - middle_y).abs() - half_h + radius;
            let past = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius;
            (0.5 - past).clamp(0., 1.)
        });
    }

    /// Lay what `fill` makes of the path's box, in device pixels, over
    /// `path`.
    fn path(&mut self, path: &Path, rule: FillRule, fill: impl FnOnce([f32; 4]) -> Fill) {
        let bounds = path.bounds();
        let left = (bounds.left().floor() as i32).max(0);
        let top = (bounds.top().floor() as i32).max(0);
        let right = (bounds.right().ceil() as i32).min(self.width);
        let bottom = (bounds.bottom().ceil() as i32).min(self.height);
        if left >= right || top >= bottom {
            return;
        }
        let width = (right - left) as usize;
        let Some(mut mask) = Mask::new(width as u32, (bottom - top) as u32) else {
            return;
        };
        let moved = Transform::from_translate(-left as f32, -top as f32);
        mask.fill_path(path, rule, true, moved);
        let covered = mask.data();
        let fill = fill([bounds.x(), bounds.y(), bounds.width(), bounds.height()]);
        self.lay([left, top, right, bottom], &fill, |x, y| {
            let at = (y - top) as usize * width + (x - left) as usize;
            f32::from(covered[at]) / 255.
        });
    }

    /// Draw one command, as [`super::paint_run`] paints it. `glows`: the
    /// falloffs drawn so far, by their strength.
    fn draw(
        &mut self,
        c: &Command,
        points: &[f64],
        scale: f32,
        glows: &mut HashMap<u8, RenderImage>,
    ) {
        let at = |i: usize| c[i] as f32;
        match c[0] as u32 {
            // rect: x, y, w, h, radius, color, alpha
            1 if c[7] >= 0.005 => {
                let fill = Fill::Solid(rgba(c[6], c[7]));
                self.quad([at(1), at(2), at(3), at(4)], at(5), scale, &fill);
            }
            // ellipse: x, y, rx, ry, color, alpha
            2 if c[6] >= 0.005 => {
                let (x, y, rx, ry) = (at(1), at(2), at(3), at(4));
                let fill = Fill::Solid(rgba(c[5], c[6]));
                let around = [x - rx, y - ry, rx * 2., ry * 2.];
                self.quad(around, rx.min(ry), scale, &fill);
            }
            // glow: x, y, r, color, alpha
            4 => {
                let level = (c[5].clamp(0., 1.) * GLOW_LEVELS).round() as u8;
                if level == 0 {
                    return;
                }
                if let std::collections::hash_map::Entry::Vacant(new) = glows.entry(level) {
                    let Some(picture) = glow_picture(0, f64::from(level) / GLOW_LEVELS) else {
                        return;
                    };
                    new.insert(picture);
                }
                let Some(falloff) = glows[&level].as_bytes(0) else {
                    return;
                };
                let (x, y, r) = (at(1), at(2), at(3));
                let area = pixels_of([x - r, y - r, r * 2., r * 2.], scale);
                let [left, top, right, bottom] = area.map(|v| px(v as f32));
                let disc = Bounds::from_corners(point(left, top), point(right, bottom));
                let whole = glow_picture_bounds(disc);
                let across = [whole.left(), whole.right()].map(f32::from);
                let down = [whole.top(), whole.bottom()].map(f32::from);
                // The falloff stretched over the glow, between its pixels.
                let last = GLOW_SIZE as usize - 1;
                let place = |at: i32, [from, to]: [f32; 2]| {
                    let along = (at as f32 + 0.5 - from) / (to - from) * GLOW_SIZE as f32 - 0.5;
                    let along = along.clamp(0., last as f32);
                    (along as usize, along.fract())
                };
                let alpha =
                    |x: usize, y: usize| f32::from(falloff[(y * (last + 1) + x) * 4 + 3]) / 255.;
                self.lay(area, &Fill::Solid(rgba(c[4], 1.)), |x, y| {
                    let ((x, u), (y, v)) = (place(x, across), place(y, down));
                    let (x1, y1) = ((x + 1).min(last), (y + 1).min(last));
                    let above = alpha(x, y) * (1. - u) + alpha(x1, y) * u;
                    let below = alpha(x, y1) * (1. - u) + alpha(x1, y1) * u;
                    above * (1. - v) + below * v
                });
            }
            // gradient: x, y, w, h, angle, from, to, from alpha, to alpha
            5 => {
                let area = [at(1), at(2), at(3), at(4)];
                let [left, top, right, bottom] = pixels_of(area, scale).map(|v| v as f32);
                if left >= right || top >= bottom {
                    return;
                }
                let around = [left, top, right - left, bottom - top];
                let fill = Fill::gradient(c[5], around, rgba(c[6], c[8]), rgba(c[7], c[9]));
                self.quad(area, 0., scale, &fill);
            }
            // line: x1, y1, x2, y2, width, color, alpha
            6 => {
                let mut path = PathBuilder::new();
                path.move_to(at(1) * scale, at(2) * scale);
                path.line_to(at(3) * scale, at(4) * scale);
                if let Some(path) = path
                    .finish()
                    .and_then(|p| stroked(&p, at(5).max(0.5), scale))
                {
                    self.path(&path, FillRule::Winding, |_| Fill::Solid(rgba(c[6], c[7])));
                }
            }
            // path: start, count, stroke width (0 fills), color, alpha
            // path gradient: start, count, angle, from, to, from alpha, to alpha
            kind @ (7 | 8) => {
                let gradient = kind == 8;
                let width = if gradient { 0. } else { at(3) };
                if !gradient && c[5] < 0.005 {
                    return;
                }
                let mut path = PathBuilder::new();
                for (run, closed) in subpaths(points, c[1], c[2]) {
                    let [first, rest @ ..] = run else { continue };
                    if rest.is_empty() {
                        continue;
                    }
                    path.move_to(first[0] as f32 * scale, first[1] as f32 * scale);
                    for p in rest {
                        path.line_to(p[0] as f32 * scale, p[1] as f32 * scale);
                    }
                    if closed || width == 0. {
                        path.close();
                    }
                }
                let Some(path) = path.finish() else { return };
                if gradient {
                    self.path(&path, FillRule::EvenOdd, |around| {
                        Fill::gradient(c[3], around, rgba(c[4], c[6]), rgba(c[5], c[7]))
                    });
                } else if width > 0. {
                    if let Some(path) = stroked(&path, width, scale) {
                        self.path(&path, FillRule::Winding, |_| Fill::Solid(rgba(c[4], c[5])));
                    }
                } else {
                    self.path(&path, FillRule::EvenOdd, |_| Fill::Solid(rgba(c[4], c[5])));
                }
            }
            _ => {}
        }
    }
}

/// The outline of `path`, in device pixels, drawn `width` logical pixels
/// wide.
fn stroked(path: &Path, width: f32, scale: f32) -> Option<Path> {
    let stroke = Stroke {
        width: width * scale,
        ..Stroke::default()
    };
    path.stroke(&stroke, 1.)
}

/// The left, top, right and bottom device pixels a box lands on.
fn pixels_of([x, y, w, h]: [f32; 4], scale: f32) -> [i32; 4] {
    let (left, top) = (snap(x, scale), snap(y, scale));
    [
        left,
        top,
        snap(x + w, scale).max(left),
        snap(y + h, scale).max(top),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: f64 = 0xff0000 as f64;
    const BLUE: f64 = 0x0000ff as f64;

    fn rect(x: f64, y: f64, w: f64, h: f64, color: f64, alpha: f64) -> Command {
        [1., x, y, w, h, 0., color, alpha, 0., 0.]
    }

    fn glyph(x: f64, y: f64) -> Command {
        [3., x, y, 10., 'o' as u32 as f64, RED, 1., 0., 0., 0.]
    }

    /// A pixel as red, green, blue and alpha.
    fn pixel(still: &Still, x: usize, y: usize) -> [u8; 4] {
        let width = still.picture.size(0).width.0 as usize;
        let at = (y * width + x) * 4;
        let [b, g, r, a] = still.picture.as_bytes(0).unwrap()[at..at + 4] else {
            unreachable!()
        };
        [r, g, b, a]
    }

    fn drawn(commands: &[Command], scale: f32) -> Still {
        draw(commands.as_flattened(), &[], (40., 40.), scale).unwrap()
    }

    #[test]
    fn what_a_scene_draws_over_a_glyph_stays_over_it() {
        let under = rect(0., 0., 40., 40., BLUE, 1.);
        let over = rect(14., 14., 8., 8., RED, 1.);
        // It touches the rect over the glyph, not the glyph.
        let over_that = rect(20., 20., 8., 8., RED, 1.);
        let apart = rect(32., 0., 8., 8., RED, 1.);
        let still = drawn(&[under, glyph(10., 10.), over, over_that, apart], 1.);
        assert_eq!(
            still.rest,
            [glyph(10., 10.), over, over_that].as_flattened()
        );
        assert_eq!(pixel(&still, 10, 10), [0, 0, 255, 255]);
        assert_eq!(pixel(&still, 25, 25), [0, 0, 255, 255]);
        assert_eq!(pixel(&still, 35, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn shapes_apart_that_share_a_device_pixel_keep_their_order() {
        // Kept for the glyph it covers, and ending halfway into the 32nd
        // device pixel, where the rect right after it starts.
        let points = [[10., 8.], [21., 8.], [21., 12.], [10., 12.], [f64::NAN, 1.]];
        let over = [7., 0., 5., 0., RED, 1., 0., 0., 0., 0.];
        let beside = rect(21., 8., 5., 4., BLUE, 1.);
        let commands = [glyph(10., 10.), over, beside];
        let draw = |scale| {
            let (commands, points) = (commands.as_flattened(), points.as_flattened());
            draw(commands, points, (40., 40.), scale).unwrap().rest
        };
        assert_eq!(draw(1.5), commands.as_flattened());
        // On whole pixels they don't touch.
        assert_eq!(draw(2.), commands[..2].as_flattened());
    }

    #[test]
    fn shapes_blend_in_order_and_leave_the_rest_see_through() {
        let still = drawn(
            &[
                rect(0., 0., 20., 20., BLUE, 1.),
                rect(0., 0., 10., 40., RED, 0.5),
            ],
            2.,
        );
        assert_eq!(still.picture.size(0).width.0, 80);
        assert!(still.rest.is_empty());
        assert_eq!(pixel(&still, 10, 10), [128, 0, 128, 255]);
        assert_eq!(pixel(&still, 30, 30), [0, 0, 255, 255]);
        // Over nothing, its color is whole and its alpha its own.
        assert_eq!(pixel(&still, 10, 60), [255, 0, 0, 128]);
        assert_eq!(pixel(&still, 60, 60), [0, 0, 0, 0]);
    }

    /// The same pixels of the picture as [`super::paint_run`] draws, so a
    /// scene that stops keeps the size of its glows.
    #[test]
    fn a_glow_is_drawn_from_inside_its_pictures_edge() {
        let glow = [4., 155., 155., 155., BLUE, 1., 0., 0., 0., 0.];
        let still = draw(&glow, &[], (310., 310.), 1.).unwrap();
        let (picture, side) = (glow_picture(0, 1.).unwrap(), GLOW_SIZE as usize);
        let falloff = picture.as_bytes(0).unwrap();
        // Each pixel of the picture but the last all around, over five.
        for (x, y) in (1..side - 1).flat_map(|y| (1..side - 1).map(move |x| (x, y))) {
            let [.., alpha] = pixel(&still, x * 5 - 3, y * 5 - 3);
            let of = falloff[(y * side + x) * 4 + 3];
            assert!(alpha.abs_diff(of) <= 1, "{x}, {y}: {alpha}, not {of}");
        }
    }

    #[test]
    fn a_window_without_a_size_has_no_picture() {
        assert!(draw(&[], &[], (0., 40.), 1.).is_none());
    }
}
