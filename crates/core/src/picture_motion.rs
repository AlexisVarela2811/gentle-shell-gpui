//! What could move in a still picture, read off its pixels: water that
//! falls, leaves, the sky, lamps. The theme's effects animate only those, so
//! a photo or a painting comes alive without anyone tracing it.
//!
//! It looks for how each thing is painted, not for what it means. Falling
//! water is pale, brighter than the rock around it and streaked along a way
//! that leads down: the streaks also say which way it runs, point by point.
//! Leaves are saturated and speckled every which way; the sky is smooth and
//! reaches the picture's top; a lamp is a small warm spot in the dark. What
//! is doubtful is left still: a wall that flows is worse than a brook that
//! doesn't.

/// Pictures are read at most this wide: finer detail says nothing more.
const MAX_WIDTH: u32 = 1200;
/// And with at most this many pixels, however tall: reading one takes some
/// 80 bytes for each.
const MAX_READ: f32 = 2_000_000.;
/// The most lamps found, the brightest first.
pub const MAX_LAMPS: usize = 8;
/// The room around a lamp for its halo, as a share of the picture's width.
pub const LAMP_ROOM: f32 = 0.016;
/// Past this share of its colored pixels, a color is the picture's own cast
/// (a room by candlelight, a sepia print, a blue night) and says nothing of
/// what wears it: a golden face isn't autumn leaves.
const CAST: f32 = 0.75;

/// What was found, one value per pixel of the picture as it was read.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub width: usize,
    pub height: usize,
    /// Falling water, 0 to 1.
    pub falls: Vec<f32>,
    /// Which way it runs there (y is down, length 1).
    pub run: Vec<[f32; 2]>,
    /// How large the fall is, 0 (a thread far away) to 1.
    pub near: Vec<f32>,
    pub leaves: Vec<f32>,
    pub sky: Vec<f32>,
    pub lamps: Vec<Lamp>,
    /// Where the picture's light comes from, if from somewhere.
    pub source: Option<Source>,
    /// Small bright dots all over it: snow, dust, petals of light.
    pub specks: Option<Specks>,
    /// The leaves' and the falling water's usual color, `0xRRGGBB`.
    pub leaf: u32,
    pub water: u32,
    /// How bright the picture is, 0 to 1.
    pub usual: f32,
}

/// A small light: a lamp, a candle, a lit window far away.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    /// The light itself, `[x0, y0, x1, y1]` in shares of the picture.
    pub lit: [f32; 4],
    /// The same with room around it for its halo.
    pub region: [f32; 4],
    /// Taller than wide, as a flame is.
    pub flame: bool,
}

/// A large bright part: a window, a low sun, an opening in the clouds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Source {
    pub at: [f32; 2],
    /// `0xRRGGBB`.
    pub color: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Specks {
    /// Their usual width, as a share of the picture's height.
    pub size: f32,
    pub color: u32,
}

impl Found {
    /// How much of the picture `values` cover, 0 to 1.
    pub fn share(values: &[f32]) -> f32 {
        values.iter().sum::<f32>() / values.len().max(1) as f32
    }
}

/// The average of some pixels' colors, `0xRRGGBB`.
fn average(colors: &[[f32; 3]], of: impl Iterator<Item = usize>) -> u32 {
    let (sum, count) = of.fold(([0f32; 3], 0f32), |(sum, count), i| {
        (std::array::from_fn(|c| sum[c] + colors[i][c]), count + 1.)
    });
    let [r, g, b] = sum.map(|c| (c / count.max(1.) * 255.).round() as u32);
    (r << 16) | (g << 8) | b
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let k = ((x - from) / (to - from)).clamp(0., 1.);
    k * k * (3. - 2. * k)
}

/// A plane of values the size of the picture.
struct Plane<'a> {
    width: usize,
    height: usize,
    line: &'a mut Vec<f32>,
}

impl Plane<'_> {
    /// `values` averaged over a box `reach` pixels out each way, `times`
    /// over (twice comes close to a Gaussian), clamped at the edges.
    fn blur(&mut self, values: &mut [f32], reach: usize, times: usize) {
        let (width, height) = (self.width, self.height);
        for _ in 0..times {
            for y in 0..height {
                self.pass(values, y * width, 1, width, reach);
            }
            for x in 0..width {
                self.pass(values, x, width, height, reach);
            }
        }
    }

    fn pass(&mut self, values: &mut [f32], start: usize, step: usize, length: usize, reach: usize) {
        let line = &mut *self.line;
        line.clear();
        line.extend((0..length).map(|k| values[start + k * step]));
        let last = length - 1;
        let size = (2 * reach + 1) as f32;
        let mut sum = line[0] * (reach + 1) as f32;
        for k in 1..=reach {
            sum += line[k.min(last)];
        }
        for k in 0..length {
            values[start + k * step] = sum / size;
            sum += line[(k + reach + 1).min(last)] - line[k.saturating_sub(reach)];
        }
    }
}

/// The groups of neighboring pixels where `inside` holds, each as its
/// pixels' places.
fn groups(inside: &[bool], width: usize, mut each: impl FnMut(&[usize])) {
    let height = inside.len() / width;
    let mut seen = vec![false; inside.len()];
    let mut group = Vec::new();
    for start in 0..inside.len() {
        if !inside[start] || seen[start] {
            continue;
        }
        group.clear();
        group.push(start);
        seen[start] = true;
        let mut next = 0;
        while next < group.len() {
            let at = group[next];
            next += 1;
            let (x, y) = (at % width, at / width);
            for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let near = ny * width + nx;
                    if inside[near] && !seen[near] {
                        seen[near] = true;
                        group.push(near);
                    }
                }
            }
        }
        each(&group);
    }
}

/// `values` along the edge of a box (`[x0, y0, x1, y1]`, inclusive): their
/// mean, how much they vary, and the largest.
fn ring(values: &[f32], width: usize, [x0, y0, x1, y1]: [usize; 4]) -> (f32, f32, f32) {
    let edge = (x0..=x1)
        .flat_map(|x| [y0 * width + x, y1 * width + x])
        .chain((y0..=y1).flat_map(|y| [y * width + x0, y * width + x1]));
    let (mut sum, mut squares, mut n, mut most) = (0f32, 0f32, 0f32, 0f32);
    for i in edge {
        let value = values[i];
        sum += value;
        squares += value * value;
        n += 1.;
        most = most.max(value);
    }
    let mean = sum / n;
    (mean, (squares / n - mean * mean).max(0.).sqrt(), most)
}

/// The rows and columns a group spans: `[x0, y0, x1, y1]`, inclusive.
fn span(group: &[usize], width: usize) -> [usize; 4] {
    group.iter().fold([usize::MAX, usize::MAX, 0, 0], |s, at| {
        let (x, y) = (at % width, at / width);
        [s[0].min(x), s[1].min(y), s[2].max(x), s[3].max(y)]
    })
}

/// The size to read a `width` × `height` picture at.
pub fn reading_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (MAX_WIDTH as f32 / w)
        .min((MAX_READ / (w * h)).sqrt())
        .min(1.);
    let side = |n: f32| ((n * scale).round() as u32).max(1);
    (side(w), side(h))
}

/// Read a picture's `rgba` pixels (`width` × `height`); `None` for one too
/// small to say anything.
pub fn find(rgba: &[u8], width: usize, height: usize) -> Option<Found> {
    let count = width * height;
    if width < 32 || height < 32 || rgba.len() < count * 4 {
        return None;
    }
    let mut line = Vec::with_capacity(width.max(height));
    let mut plane = Plane {
        width,
        height,
        line: &mut line,
    };
    let colors: Vec<[f32; 3]> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(count)
        .map(|p| [p[0], p[1], p[2]].map(|c| f32::from(c) / 255.))
        .collect();
    let luma: Vec<f32> = colors
        .iter()
        .map(|[r, g, b]| 0.2126 * r + 0.7152 * g + 0.0722 * b)
        .collect();
    let dull = |[r, g, b]: [f32; 3]| {
        let (top, low) = (r.max(g).max(b), r.min(g).min(b));
        (top - low) / top.max(1e-3)
    };

    // How the picture changes around each pixel: across, down, and both.
    let (mut across, mut down, mut both) =
        (vec![0f32; count], vec![0f32; count], vec![0f32; count]);
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let i = y * width + x;
            let gx = (luma[i + 1] - luma[i - 1]) / 2.;
            let gy = (luma[i + width] - luma[i - width]) / 2.;
            (across[i], down[i], both[i]) = (gx * gx, gy * gy, gx * gy);
        }
    }
    let mut speckle: Vec<f32> = across.iter().zip(&down).map(|(a, b)| a + b).collect();
    plane.blur(&mut speckle, 2, 2);
    let reach = (width / 300).max(2);
    for values in [&mut across, &mut down, &mut both] {
        plane.blur(values, reach, 2);
    }
    let mut around = luma.clone();
    plane.blur(&mut around, width / 50, 2);
    let hue = |[r, g, b]: [f32; 3]| {
        let (top, low) = (r.max(g).max(b), r.min(g).min(b));
        let span = top - low + 1e-5;
        60. * if top == r {
            ((g - b) / span).rem_euclid(6.)
        } else if top == g {
            (b - r) / span + 2.
        } else {
            (r - g) / span + 4.
        }
    };
    // How much of what has a color is golden, green or pink.
    let (mut golden, mut greenish, mut rosy, mut colored) = (0f32, 0f32, 0f32, 1f32);
    for color in &colors {
        if dull(*color) > 0.2 {
            let hue = hue(*color);
            colored += 1.;
            golden += f32::from(u8::from((8. ..52.).contains(&hue)));
            greenish += f32::from(u8::from((52. ..175.).contains(&hue)));
            rosy += f32::from(u8::from((285. ..352.).contains(&hue)));
        }
    }
    let [golden, greenish, rosy] = [golden, greenish, rosy].map(|n| n / colored < CAST);
    let usual = Found::share(&luma);
    /// How upright the streaks are, -1 (level) to 1.
    fn upright(across: f32, down: f32) -> f32 {
        (across - down) / (across + down + 1e-5)
    }

    // ── Falling water ──
    let mut score: Vec<f32> = (0..count)
        .map(|i| {
            let [r, _, b] = colors[i];
            let (jx, jy, jc) = (across[i], down[i], both[i]);
            let streaked = ((jx - jy).powi(2) + 4. * jc * jc).sqrt() / (jx + jy + 2e-5);
            smooth(0.46, 0.26, dull(colors[i]))
                * smooth(0.13, 0.07, r - b)
                * smooth(0., 0.10, luma[i] - around[i])
                * smooth(0.24, 0.42, luma[i])
                * smooth(-0.55, -0.05, upright(jx, jy))
                * smooth(0.12, 0.35, streaked)
        })
        .collect();
    plane.blur(&mut score, 1, 1);
    let mut falls = vec![0f32; count];
    let mut near = vec![0f32; count];
    let likely: Vec<bool> = score.iter().map(|s| *s > 0.25).collect();
    groups(&likely, width, |group| {
        let [_, y0, _, y1] = span(group, width);
        let tall = (y1 - y0 + 1) as f32;
        // Its width where it is, not its box's: a slanted fall has a wide box.
        let wide = group.len() as f32 / tall;
        let sure = group.iter().filter(|i| score[**i] > 0.6).count();
        if tall >= height as f32 * 0.05
            // Long and thin, and surely water for much of it: pale peaks and
            // towers are streaked too, but broad or in part only.
            && tall >= 2.6 * wide
            && sure as f32 >= (group.len() as f32 * 0.25).max(6.)
        {
            let size = smooth(0.03, 0.30, tall / height as f32);
            for i in group {
                (falls[*i], near[*i]) = (1., size);
            }
        }
    });
    // Along its streaks, which are across the way it changes; then down.
    let mut turn: Vec<f32> = (0..count)
        .map(|i| (across[i] - down[i]) * falls[i])
        .collect();
    for (b, f) in both.iter_mut().zip(&falls) {
        *b *= f;
    }
    plane.blur(&mut turn, 4, 1);
    plane.blur(&mut both, 4, 1);
    let run: Vec<[f32; 2]> = turn
        .iter()
        .zip(&both)
        .map(|(d, c)| {
            let angle = 0.5 * (2. * c).atan2(*d);
            let (x, y) = (-angle.sin(), angle.cos());
            if y < 0. { [-x, -y] } else { [x, y] }
        })
        .collect();
    // The size is known only on the water: carried past its edge with it.
    plane.blur(&mut falls, 2, 2);
    plane.blur(&mut near, 2, 2);
    for (n, f) in near.iter_mut().zip(&mut falls) {
        *n = if *f > 1e-3 { (*n / *f).min(1.) } else { 0. };
        *f = (*f * 1.8).min(1.);
    }

    // ── Sky ──
    let calm: Vec<bool> = (0..count)
        .map(|i| speckle[i].max(0.).sqrt() < 0.0085 && dull(colors[i]) < 0.5 && luma[i] > 0.18)
        .collect();
    let mut sky = vec![0f32; count];
    groups(&calm, width, |group| {
        let [_, y0, ..] = span(group, width);
        if (y0 as f32) > height as f32 * 0.03 || (group.len() as f32) < count as f32 * 0.01 {
            return;
        }
        // A wall is smooth and reaches the top too: a sky is blue or gray,
        // or bright with the sun in it.
        let size = group.len() as f32;
        let mean = |f: &dyn Fn(usize) -> f32| group.iter().map(|i| f(*i)).sum::<f32>() / size;
        let (red, blue) = (mean(&|i| colors[i][0]), mean(&|i| colors[i][2]));
        let bright = mean(&|i| luma[i]);
        if blue > red * 1.12 || bright > 0.72 || (blue > red * 0.9 && bright > usual * 0.9) {
            for i in group {
                sky[*i] = 1.;
            }
        }
    });
    plane.blur(&mut sky, 5, 2);
    for (s, f) in sky.iter_mut().zip(&falls) {
        *s = smooth(0.75, 1., *s) * (1. - f);
    }

    // ── Leaves ──
    let mut leaves: Vec<f32> = (0..count)
        .map(|i| {
            let hue = hue(colors[i]);
            let sat = dull(colors[i]);
            let gold = smooth(10., 16., hue)
                * smooth(44., 34., hue)
                * smooth(0.50, 0.62, sat)
                * smooth(0.13, 0.20, luma[i]);
            let green = smooth(52., 64., hue)
                * smooth(175., 150., hue)
                * smooth(0.14, 0.24, sat)
                * smooth(0.07, 0.12, luma[i])
                * smooth(0.60, 0.45, luma[i]);
            let bloom = smooth(285., 300., hue)
                * smooth(352., 340., hue)
                * smooth(0.16, 0.28, sat)
                * smooth(0.16, 0.26, luma[i]);
            let bloom = if rosy { bloom } else { 0. };
            let gold = if golden { gold } else { 0. };
            let green = if greenish { green } else { 0. };
            gold.max(green).max(bloom)
                * smooth(0.010, 0.022, speckle[i].max(0.).sqrt())
                * smooth(0.8, 0.45, upright(across[i], down[i]).abs())
        })
        .collect();
    plane.blur(&mut leaves, (width / 150).max(1), 2);
    for (l, f) in leaves.iter_mut().zip(&falls) {
        *l = smooth(0.35, 0.60, *l) * (1. - f);
    }

    // A brooch is green and a ribbon golden: leaves come by the branch.
    let leafy: Vec<bool> = leaves.iter().map(|l| *l > 0.05).collect();
    for (l, leafy) in leaves.iter_mut().zip(&leafy) {
        *l *= f32::from(u8::from(*leafy));
    }
    groups(&leafy, width, |group| {
        if (group.len() as f32) < count as f32 * 0.0025 {
            for i in group {
                leaves[*i] = 0.;
            }
        }
    });

    // ── Specks ──
    // Dots much brighter than right around them, each alone on something
    // smooth, all over the picture.
    let mut close = luma.clone();
    plane.blur(&mut close, (width / 150).max(2), 2);
    let dots: Vec<bool> = (0..count).map(|i| luma[i] - close[i] > 0.07).collect();
    let largest = (width as f32 * 0.014).max(3.);
    let mut specks = Vec::new();
    let mut places = [false; 24];
    let mut of_specks = vec![false; count];
    groups(&dots, width, |group| {
        let [x0, y0, x1, y1] = span(group, width);
        let (w, h) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        let full = group.len() as f32 / (w * h);
        if group.len() < 4 || w.max(h) > largest || w > 1.8 * h || h > 1.8 * w || full < 0.45 {
            return;
        }
        // What lies around it, a little way off, hardly varies.
        let off = (w.max(h) * 0.8) as usize + 2;
        let (left, right) = (x0.saturating_sub(off), (x1 + off).min(width - 1));
        let (top, bottom) = (y0.saturating_sub(off), (y1 + off).min(height - 1));
        let (_, varies, _) = ring(&luma, width, [left, top, right, bottom]);
        if varies < 0.035 {
            let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
            places[cy * 4 / height * 6 + cx * 6 / width] = true;
            specks.push(w.max(h));
            for i in group {
                of_specks[*i] = true;
            }
        }
    });
    let spread = places.iter().filter(|p| **p).count();
    let color = average(&colors, (0..count).filter(|i| of_specks[*i]));
    let [_, r, g, b] = color.to_be_bytes().map(f32::from);
    // Snow is light: the picture's own grain is dots all over it too.
    let light = 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.48 * 255.;
    let specks = (specks.len() >= 30 && spread >= 10 && light).then(|| {
        specks.sort_by(f32::total_cmp);
        Specks {
            size: specks[specks.len() / 2] / height as f32,
            // As bright as their middles, not as their soft rims.
            color: {
                let up = 242. / r.max(g).max(b);
                let [r, g, b] = [r, g, b].map(|c| (c * up) as u32);
                (r << 16) | (g << 8) | b
            },
        }
    });

    // A bright dot or two aren't snow: they may be lamps.
    if specks.is_none() {
        of_specks.fill(false);
    }

    // ── Where the light comes from ──
    let mut broad = luma.clone();
    plane.blur(&mut broad, width / 24, 2);
    let brightest = (0..count).max_by(|a, b| broad[*a].total_cmp(&broad[*b]))?;
    let source = (broad[brightest] > 0.55 && broad[brightest] > usual + 0.16).then(|| {
        // The middle of all that is nearly as bright, not its brightest dot.
        let level = usual + (broad[brightest] - usual) * 0.75;
        let bright = || (0..count).filter(|i| broad[*i] > level);
        let (x, y, n) = bright().fold((0f32, 0f32, 0f32), |(x, y, n), i| {
            (x + (i % width) as f32, y + (i / width) as f32, n + 1.)
        });
        Source {
            at: [x / n / width as f32, y / n / height as f32],
            color: average(&colors, bright()),
        }
    });

    // ── Lamps ──
    let lit: Vec<bool> = (0..count)
        .map(|i| {
            let [r, _, b] = colors[i];
            !of_specks[i]
                && luma[i] > 0.55
                && r - b > 0.05
                && luma[i] - around[i] > 0.22
                && around[i] < 0.55
        })
        .collect();
    let mut found: Vec<(f32, Lamp)> = Vec::new();
    groups(&lit, width, |group| {
        let size = group.len() as f32 / count as f32;
        let [x0, y0, x1, y1] = span(group, width);
        let (w, h) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        // A flame or a bulb is a solid blob, no wider than it is tall, and
        // warm. The shine on hair or a page is a ragged streak, and snow is
        // gray.
        let full = group.len() as f32 / (w * h);
        let mean = |c: usize| group.iter().map(|i| colors[*i][c]).sum::<f32>();
        let warm = mean(2) < mean(0) * 0.71;
        if group.len() < 4 || size > 1.2e-3 || w > 1.5 * h || h > 6. * w || full < 0.6 || !warm {
            return;
        }
        // Dark on every side: the shine on a sleeve or a page goes on to one.
        let peak = group.iter().map(|i| luma[*i]).fold(0f32, f32::max);
        let off = (w.max(h) * 0.35) as usize + width / 200 + 1;
        let around_it = [
            x0.saturating_sub(off),
            y0.saturating_sub(off),
            (x1 + off).min(width - 1),
            (y1 + off).min(height - 1),
        ];
        let (mean, _, most) = ring(&close, width, around_it);
        if peak > 0.7 && mean < peak - 0.3 && most < peak - 0.16 {
            let shine: f32 = group.iter().map(|i| luma[*i] - around[*i]).sum();
            // Room around it for its halo.
            let room = width as f32 * LAMP_ROOM;
            let share = |n: f32, side: usize| (n / side as f32).clamp(0., 1.);
            let out = |room: f32| {
                [
                    share(x0 as f32 - room, width),
                    share(y0 as f32 - room, height),
                    share((x1 + 1) as f32 + room, width),
                    share((y1 + 1) as f32 + room, height),
                ]
            };
            let lamp = Lamp {
                lit: out(0.),
                region: out(room),
                flame: h > 1.5 * w && h > height as f32 * 0.02,
            };
            found.push((shine, lamp));
        }
    });
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut lamps: Vec<Lamp> = Vec::new();
    for (_, lamp) in found {
        let apart = |other: &Lamp| {
            let (lamp, other) = (lamp.region, other.region);
            lamp[2] < other[0] || other[2] < lamp[0] || lamp[3] < other[1] || other[3] < lamp[1]
        };
        if lamps.len() < MAX_LAMPS && lamps.iter().all(apart) {
            lamps.push(lamp);
        }
    }

    let leaf = average(&colors, (0..count).filter(|i| leaves[*i] > 0.5));
    let water = average(&colors, (0..count).filter(|i| falls[*i] > 0.5));
    Some(Found {
        width,
        height,
        leaf,
        water,
        usual,
        falls,
        run,
        near,
        leaves,
        sky,
        lamps,
        source,
        specks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 400;
    const H: usize = 300;

    fn chance(x: usize, y: usize) -> f32 {
        let h = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
        let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
        ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.
    }

    #[test]
    fn a_very_tall_picture_is_read_small_and_the_usual_ones_as_wide_as_said() {
        assert_eq!(reading_size(3065, 2048), (1200, 802));
        assert_eq!(reading_size(800, 600), (800, 600));
        let (width, height) = reading_size(1000, 20_000);
        assert!(width * height <= 2_010_000, "{width} x {height}");
        assert!((height as f32 / width as f32 - 20.).abs() < 0.1);
        assert_eq!(reading_size(100_000, 1), (1200, 1));
    }

    /// Dark rock under a smooth sky, with whatever `over` paints on it.
    fn picture(over: impl Fn(usize, usize) -> Option<[f32; 3]>) -> Found {
        let mut rgba = Vec::with_capacity(W * H * 4);
        for y in 0..H {
            for x in 0..W {
                let rock = 0.16 + 0.05 * chance(x / 2, y / 2);
                let ground = if y < 80 {
                    let k = y as f32 / 800.;
                    [0.50 + k, 0.56 + k, 0.66 + k]
                } else {
                    [rock, rock * 1.02, rock * 0.98]
                };
                let color = over(x, y).unwrap_or(ground);
                rgba.extend(color.map(|c| (c * 255.) as u8));
                rgba.push(255);
            }
        }
        find(&rgba, W, H).unwrap()
    }

    fn mean(values: &[f32], xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> f32 {
        let count = (xs.len() * ys.len()) as f32;
        ys.flat_map(|y| xs.clone().map(move |x| y * W + x))
            .map(|i| values[i])
            .sum::<f32>()
            / count
    }

    /// Water leaning right by `lean` pixels for each it falls.
    fn water(x: usize, y: usize, lean: f32) -> Option<[f32; 3]> {
        let from = 150. + (y as f32 - 110.) * lean;
        let at = x as f32 - from;
        let (n, k) = ((at.max(0.) / 3.) as usize, (at.max(0.) / 3.).fract());
        let strand = 0.62 + 0.3 * (chance(n, 7) * (1. - k) + chance(n + 1, 7) * k);
        ((110..260).contains(&y) && (0. ..16.).contains(&at)).then_some([
            strand,
            strand,
            strand * 1.02,
        ])
    }

    #[test]
    fn finds_a_fall_and_the_way_it_runs() {
        for lean in [0., 0.5] {
            let found = picture(|x, y| water(x, y, lean));
            let middle = |y: f32| (158. + (y - 110.) * lean) as usize;
            let (a, b) = (middle(150.), middle(220.));
            assert!(
                mean(&found.falls, a - 2..a + 3, 148..153) > 0.8,
                "lean {lean}"
            );
            assert!(
                mean(&found.falls, b - 2..b + 3, 218..223) > 0.8,
                "lean {lean}"
            );
            // The rock beside it stays still, and so does the sky.
            assert!(mean(&found.falls, 300..390, 100..290) < 0.01);
            assert!(mean(&found.falls, 0..W, 0..70) < 0.01);
            let [x, y] = found.run[180 * W + middle(180.)];
            let slope = x / y;
            assert!(y > 0. && (slope - lean).abs() < 0.15, "{slope} for {lean}");
        }
    }

    #[test]
    fn pale_things_that_do_not_fall_stay_still() {
        // A pale wall, a warm facade with columns and a level stream.
        let found = picture(|x, y| match (x, y) {
            (40..120, 120..200) => Some([0.8, 0.8, 0.8]),
            (180..280, 120..200) => {
                let c = if x / 5 % 2 == 0 { 0.8 } else { 0.5 };
                Some([c, c * 0.86, c * 0.62])
            }
            (0..400, 240..256) => {
                let c = 0.55 + 0.3 * chance(3, y);
                Some([c, c, c])
            }
            _ => None,
        });
        assert!(mean(&found.falls, 60..100, 130..190) < 0.02, "the wall");
        assert!(mean(&found.falls, 180..280, 120..200) < 0.05, "the facade");
        assert!(mean(&found.falls, 20..380, 240..256) < 0.05, "the stream");
    }

    #[test]
    fn tells_leaves_sky_and_lamps_from_the_rock() {
        let found = picture(|x, y| match (x, y) {
            (60..160, 120..220) => {
                let c = 0.25 + 0.45 * chance(x / 2, y / 2);
                Some([c, c * 0.55, c * 0.14])
            }
            (300..304, 180..184) => Some([1., 0.8, 0.45]),
            _ => None,
        });
        assert!(mean(&found.leaves, 80..140, 140..200) > 0.7);
        assert!(mean(&found.leaves, 200..390, 100..290) < 0.02, "rock");
        assert!(mean(&found.sky, 20..380, 5..60) > 0.9);
        assert!(mean(&found.sky, 0..W, 100..H) < 0.01);
        let [lamp] = found.lamps[..] else {
            panic!("{:?}", found.lamps)
        };
        let (x, y) = (302. / W as f32, 182. / H as f32);
        let lamp = lamp.region;
        assert!(
            lamp[0] < x && x < lamp[2] && lamp[1] < y && y < lamp[3],
            "{lamp:?}"
        );
    }

    #[test]
    fn a_golden_room_has_no_leaves_and_its_wall_is_no_sky() {
        // All of it by candlelight: a smooth wall up to the top, a speckled
        // golden dress, a green brooch, and one candle's flame.
        let mut rgba = Vec::new();
        for y in 0..H {
            for x in 0..W {
                let c = match (x, y) {
                    (300..306, 60..76) => [1., 0.84, 0.52],
                    (240..246, 200..206) => [0.2, 0.6, 0.3],
                    (150..280, 120..260) => {
                        let c = 0.3 + 0.45 * chance(x / 2, y / 2);
                        [c, c * 0.58, c * 0.22]
                    }
                    _ => [0.42, 0.31, 0.2],
                };
                rgba.extend(c.map(|c: f32| (c * 255.) as u8));
                rgba.push(255);
            }
        }
        let found = find(&rgba, W, H).unwrap();
        assert_eq!(Found::share(&found.leaves), 0.);
        assert_eq!(Found::share(&found.sky), 0.);
        assert_eq!(Found::share(&found.falls), 0.);
        assert_eq!(found.lamps.len(), 1, "{:?}", found.lamps);
        assert!(found.lamps[0].flame);
    }

    #[test]
    fn sees_snow_in_the_air_and_where_the_light_is() {
        let snow = |x: usize, y: usize| {
            let (cx, cy) = (x / 25, y / 25);
            let at = |n: f32| 6 + (n * 12.) as usize;
            let (dx, dy) = (
                (x % 25).abs_diff(at(chance(cx, cy))),
                (y % 25).abs_diff(at(chance(cy, cx + 9))),
            );
            dx * dx + dy * dy <= 4
        };
        let window = |x: usize, y: usize| (240..360).contains(&x) && (20..140).contains(&y);
        let picture = |snowing: bool| {
            let mut rgba = Vec::new();
            for y in 0..H {
                for x in 0..W {
                    let c = if window(x, y) {
                        [230, 215, 180]
                    } else if snowing && snow(x, y) {
                        [220, 220, 225]
                    } else {
                        [70, 60, 50]
                    };
                    rgba.extend(c);
                    rgba.push(255);
                }
            }
            find(&rgba, W, H).unwrap()
        };
        let found = picture(true);
        let specks = found.specks.expect("snow");
        assert!((specks.size * H as f32 - 5.).abs() < 2., "{}", specks.size);
        let [x, y] = found.source.expect("a window").at;
        assert!(
            (x - 0.75).abs() < 0.08 && (y - 0.27).abs() < 0.08,
            "{x} {y}"
        );
        assert_eq!(picture(false).specks, None);
    }

    #[test]
    fn a_picture_too_small_says_nothing() {
        assert_eq!(find(&[0; 16 * 16 * 4], 16, 16), None);
    }
}
