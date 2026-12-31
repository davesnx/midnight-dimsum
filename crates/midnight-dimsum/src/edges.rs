//! Edges judged by both of their sides, the stage `v0012` adds to `v0011`.
//!
//! `v0011` reads every edge as ink on one paper. Where two other colours
//! meet (a line on a fill, hair on a face) that gives a pale rim, a line in
//! dashes or bites in a shape. Here a pixel between two colours is a mix of
//! them and gets the same mix of their outputs; a pixel that is no mix is
//! part of a shape or a line and is treated as that.

use crate::bits::{Bits, ones};
use crate::color::{ENCODED, Memo, linear_to_srgb, srgb_to_linear};
use crate::context::Context;
use crate::elevation::Rules;
use crate::image::{Planes, Rgba};
use crate::mask::{Lab, neighbours};
use crate::pieces::{Treatment, treat};
use crate::smart::{INK_STEP, SMOOTH, colour, dist};
use crate::transforms::{Cache, Output};

const NONE: u32 = u32::MAX;
/// Pixels from an edge pixel to a side of its edge, at most.
const REACH: usize = 2;
/// Least sRGB distance between the two sides of an edge.
const STEP: f64 = 0.15;
/// Least squared distance between the two sides of an edge in 8-bit sRGB.
const LEAST: i32 = (STEP * STEP * 255.0 * 255.0) as i32 + 1;
/// Two sides differ by 23 or more in a channel. They are at most
/// `4 * REACH` steps to the right or down apart, so one of these steps is as
/// large as this.
const CHANGE: u8 = 3;
/// Two sides are at most `2 * REACH` steps apart, so one of these changes a
/// colour channel by this or more.
const LEAP: u8 = 6;
/// The directions of [`lines`].
const DIRECTIONS: [(isize, isize); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];
/// Most an edge pixel may stray (per channel) from the mix of its sides, as a
/// share of the distance between them. Resampling overshoots next to a thin
/// line; a pale line between two pale colours is no mix.
const TOLERANCE: f64 = 0.13;
/// Added to [`TOLERANCE`], for compression noise.
const NOISE: f64 = 0.01;

/// The `v0012` transform.
pub fn v0012(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    treat(p, cache, &Treatment::v0012(ctx))
}

/// White level of an image that is (almost) all light under `v0013`, as a
/// brightness() factor; no dimmed image is brighter on average than white
/// at this level.
const WHITE_MOSTLY: f64 = 0.3;

/// The `v0013` transform: `v0012`, an object that is mostly dimmed is
/// dimmed whole (`Rules::joint`), and light images are dimmed further
/// ([`WHITE_MOSTLY`]).
pub fn v0013(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    treat(p, cache, &Treatment::v0013(ctx))
}

impl Treatment {
    pub(crate) fn v0012(ctx: &Context) -> Treatment {
        Treatment {
            rules: Rules {
                two_sided: true,
                ..Rules::OFF
            },
            ..Treatment::v0011(ctx)
        }
    }

    pub(crate) fn v0013(ctx: &Context) -> Treatment {
        let mut t = Treatment::v0012(ctx);
        t.rules.joint = true;
        t.ctx.settings.white_mostly = WHITE_MOSTLY;
        t.ctx.max_mean = t.ctx.max_mean.min(srgb_to_linear(WHITE_MOSTLY));
        t
    }
}

fn same(lab: &Lab, i: usize, j: usize) -> bool {
    dist(colour(lab, i), colour(lab, j)) <= 2.0 * SMOOTH
}

/// A line of pixels through one of them: the step of the index along it, and
/// how many pixels it has before and after that one.
#[derive(Clone, Copy)]
struct Line {
    step: isize,
    before: usize,
    after: usize,
}

/// The lines through `i` in the four directions.
fn lines(i: usize, w: usize, n: usize) -> [Line; 4] {
    let (left, up) = (i % w, i / w);
    let (right, down) = (w - 1 - left, n / w - 1 - up);
    let line = |step, before, after| Line {
        step,
        before,
        after,
    };
    let w = w as isize;
    [
        line(1, left, right),
        line(w, up, down),
        line(w + 1, left.min(up), right.min(down)),
        line(1 - w, left.min(down), right.min(up)),
    ]
}

impl Line {
    /// The pairs of pixels on opposite sides of `i`, within [`REACH`], each
    /// after its distances from `i`; the nearest pair is first.
    fn sides(self, i: usize) -> impl Iterator<Item = (usize, usize, usize, usize)> {
        let at = move |k: isize| i.wrapping_add_signed(k * self.step);
        (1..=self.before.min(REACH)).flat_map(move |s| {
            (1..=self.after.min(REACH)).map(move |t| (s, t, at(-(s as isize)), at(t as isize)))
        })
    }
}

/// The pixels of one colour connected to `start` through pixels that `part`
/// accepts and that are not `seen` yet.
fn grow(
    lab: &Lab,
    w: usize,
    start: usize,
    seen: &mut [bool],
    part: impl Fn(usize) -> bool,
) -> Vec<usize> {
    seen[start] = true;
    let mut shape = vec![start];
    let mut next = 0;
    while next < shape.len() {
        let i = shape[next];
        next += 1;
        for (inside, j) in neighbours(i, w, seen.len()) {
            if inside
                && !seen[j]
                && part(j)
                && same(lab, i, j)
                && dist(colour(lab, start), colour(lab, j)) <= INK_STEP / 2.0
            {
                seen[j] = true;
                shape.push(j);
            }
        }
    }
    shape
}

/// Corrects `moved`, the pixels at the border of the two treatments that were
/// judged by their distance from paper. Those that became paper but touch no
/// other paper of their colour are dimmed again. Each shape of one colour
/// with dimmed pixels among them gets one treatment: the label of the
/// inverted mark that it mostly is away from that border, or else dimmed.
pub(crate) fn settle(lab: &Lab, w: usize, moved: &[usize], label: &mut [u32], ink: &mut [bool]) {
    let n = label.len();
    let mut open = vec![false; n];
    moved.iter().for_each(|&i| open[i] = true);
    let mut seen = vec![false; n];
    for &start in moved {
        if seen[start] || label[start] == NONE {
            continue;
        }
        let shape = grow(lab, w, start, &mut seen, |j| open[j] && label[j] != NONE);
        let paper = |i: usize| {
            neighbours(i, w, n)
                .into_iter()
                .any(|(inside, j)| inside && !open[j] && label[j] != NONE && same(lab, i, j))
        };
        if !shape.iter().any(|&i| paper(i)) {
            shape.into_iter().for_each(|i| label[i] = NONE);
        }
    }
    seen.fill(false);
    for &start in moved {
        if seen[start] || label[start] != NONE {
            continue;
        }
        let shape = grow(lab, w, start, &mut seen, |j| label[j] == NONE || ink[j]);
        let mark = |&&i: &&usize| !open[i] && label[i] != NONE;
        let marks = shape.iter().filter(mark).count();
        let to = shape.iter().find(mark).map_or(NONE, |&i| label[i]);
        if 2 * marks > shape.len() {
            for i in shape.into_iter().filter(|&i| open[i]) {
                (label[i], ink[i]) = (to, true);
            }
        } else {
            for i in shape {
                (label[i], ink[i]) = (NONE, false);
            }
        }
    }
}

/// Whether pixel `i`, or a neighbour of its colour, lies on a line between
/// inverted pixels (`label`): darker than both of two opposite sides, or
/// lighter than both, by more than half of [`INK_STEP`]. No mix of them is.
pub(crate) fn is_line(lab: &Lab, w: usize, i: usize, label: &[u32]) -> bool {
    let n = label.len();
    let between = |i: usize| {
        let v = colour(lab, i);
        let mut pairs = lines(i, w, n).into_iter().flat_map(|line| line.sides(i));
        pairs.any(|(_, _, a, b)| {
            if label[a] == NONE || label[b] == NONE {
                return false;
            }
            let (a, b) = (colour(lab, a), colour(lab, b));
            let step = INK_STEP / 2.0;
            v[0] < a[0].min(b[0]) - step || v[0] > a[0].max(b[0]) + step
        })
    };
    between(i)
        || neighbours(i, w, n)
            .into_iter()
            .any(|(inside, j)| inside && same(lab, i, j) && between(j))
}

/// The pixels with both an inverted one (`label`) and a step from one pixel
/// to the next, of `least` or more in a colour channel, within `r` px.
pub(crate) fn candidates(img: Rgba<'_>, label: &[u32], r: usize, least: u8) -> Bits {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let row = |y: usize| img.data()[4 * w * y..][..4 * w].chunks_exact(4);
    let step = |a: &[u8], b: &[u8]| {
        u8::from((0..3).fold(false, |far, q| far | (a[q].abs_diff(b[q]) >= least)))
    };
    let mut steps = vec![0u8; w * h];
    for (y, steps) in steps.chunks_exact_mut(w).enumerate() {
        for ((s, left), px) in steps[1..].iter_mut().zip(row(y)).zip(row(y).skip(1)) {
            *s = step(px, left);
        }
        if y > 0 {
            for ((s, above), px) in steps.iter_mut().zip(row(y - 1)).zip(row(y)) {
                *s |= step(px, above);
            }
        }
    }
    let inverted: Vec<u8> = label.iter().map(|&l| u8::from(l != NONE)).collect();
    let near = |m: &[u8]| Bits::of_bytes(m, w, h).grow(r);
    near(&inverted).zip(&near(&steps), |a, b| a & b)
}

/// Per direction, the pixels from which the colour goes on to the next one,
/// and those from which it changes by [`LEAP`] or more.
struct Steps {
    same: [Bits; 4],
    leap: [Bits; 4],
    inside: Bits,
}

/// Of 64 pixels, those whose neighbours at a distance of 1 and 2 px can be
/// the sides of an edge (see [`blend`]), before and after them on a line.
struct Ends {
    before: [u64; REACH],
    after: [u64; REACH],
}

impl Steps {
    /// The steps on the lines through `near`, within [`REACH`] and one px more.
    fn new(img: Rgba<'_>, near: &Bits, same: impl Fn(usize, usize) -> bool) -> Self {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let none = || [(); 4].map(|()| Bits::new(w, h));
        let (mut goes_on, mut leap) = (none(), none());
        let far = |a: [u8; 4], b: [u8; 4]| (0..3).any(|q| a[q].abs_diff(b[q]) >= LEAP);
        let close = near.grow(REACH + 1);
        for y in 0..h {
            let rows = DIRECTIONS.map(|(_, dy)| y.checked_add_signed(dy).filter(|&y| y < h));
            for (k, &word) in close.row(y).iter().enumerate() {
                let mut found = [[0u64; 2]; 4];
                for bit in ones(word) {
                    let (x, i) = (64 * k + bit, y * w + 64 * k + bit);
                    for q in 0..4 {
                        let x = x + DIRECTIONS[q].0 as usize;
                        let Some(y) = rows[q].filter(|_| x < w) else {
                            continue;
                        };
                        let j = y * w + x;
                        found[q][0] |= u64::from(same(i, j)) << bit;
                        found[q][1] |= u64::from(far(img.px(i), img.px(j))) << bit;
                    }
                }
                for (q, [same, far]) in found.into_iter().enumerate() {
                    goes_on[q].row_mut(y)[k] = same;
                    leap[q].row_mut(y)[k] = far;
                }
            }
        }
        Steps {
            same: goes_on,
            leap,
            inside: Bits::new(w, h).not(),
        }
    }

    /// Per direction, of the pixels `near` among `64 * k..` of row `y` those
    /// with a possible side on both ends of a line that has a leap.
    fn ends(&self, k: usize, y: usize, near: u64) -> [Ends; 4] {
        core::array::from_fn(|q| {
            let (dx, dy) = DIRECTIONS[q];
            let at = |m: &Bits, t: isize| m.moved(k, y, (t * dx, t * dy));
            let same = |t: isize| at(&self.same[q], t);
            let inside = |t: isize| at(&self.inside, t);
            let side = |s: usize, next: u64, goes_on: u64| match s {
                0 => next | goes_on,
                _ => !next & goes_on,
            };
            let before: [u64; REACH] = core::array::from_fn(|s| {
                let t = -1 - s as isize;
                inside(t) & side(s, same(-1), same(t - 1) | !inside(t - 1))
            });
            let after: [u64; REACH] = core::array::from_fn(|s| {
                let t = 1 + s as isize;
                inside(t) & side(s, same(0), same(t) | !inside(t + 1))
            });
            let reach = REACH as isize;
            let leap = (-reach..reach).fold(0, |any, t| any | at(&self.leap[q], t));
            let any = |ends: &[u64]| ends.iter().fold(0, |any, end| any | end);
            let found = near & leap & any(&before) & any(&after);
            Ends {
                before: before.map(|end| end & found),
                after: after.map(|end| end & found),
            }
        })
    }
}

/// Turns each edge pixel next to an inverted one (`label`) into the mix of
/// the outputs of its two sides that its input is of their inputs (in sRGB).
/// Where the colour of the pixel goes on to one side, that neighbour is the
/// side: the pale fill under a line is also a mix of the line and white. The
/// colour of any other side goes on for one more pixel: a drawn shape, not
/// the soft edge of something in a photo. With `joint`, a pixel does not take
/// after a side of its own colour on an inverted surface that it is not part
/// of.
pub(crate) fn blend(img: Rgba<'_>, lab: &Lab, out: &mut Planes, label: &[u32], joint: bool) {
    let (w, n) = (out.width as usize, label.len());
    let encoded = &*ENCODED;
    let srgb = |v: [u8; 4]| [0, 1, 2].map(|q| encoded[v[q] as usize]);
    let same = |i: usize, j: usize| img.px(i) == img.px(j) || same(lab, i, j);
    let sides = |i: usize, bit: usize, ends: &[Ends; 4]| {
        let own = img.px(i);
        let v = srgb(own);
        let set = |word: u64| word >> bit & 1 != 0;
        let mut best: Option<(usize, usize, f64)> = None;
        let (mut widest, mut least) = (STEP * STEP, LEAST);
        for (line, ends) in lines(i, w, n).into_iter().zip(ends) {
            if !ends.before.iter().any(|&end| set(end)) {
                continue;
            }
            for (s, t, a, b) in line.sides(i) {
                if !(set(ends.before[s - 1]) && set(ends.after[t - 1])) {
                    continue;
                }
                let (pa, pb) = (img.px(a), img.px(b));
                let step = [0, 1, 2].map(|q| i32::from(pb[q]) - i32::from(pa[q]));
                let apart: i32 = step.iter().map(|s| s * s).sum();
                let along: i32 = (0..3)
                    .map(|q| (i32::from(own[q]) - i32::from(pa[q])) * step[q])
                    .sum();
                if apart < least
                    || !(0..=apart).contains(&along)
                    || pa[3].min(pb[3]) < 128
                    || [i, a, b].iter().all(|&j| label[j] == NONE)
                {
                    continue;
                }
                let (va, vb) = (srgb(pa), srgb(pb));
                let step = [0, 1, 2].map(|q| vb[q] - va[q]);
                let wide: f64 = step.iter().map(|s| s * s).sum();
                let f = (0..3).map(|q| (v[q] - va[q]) * step[q]).sum::<f64>() / wide;
                let fits = (0..3)
                    .all(|q| (v[q] - va[q] - f * step[q]).abs() <= NOISE + TOLERANCE * wide.sqrt());
                let strays =
                    |side: usize| label[side] != NONE && label[side] != label[i] && same(i, side);
                if wide > widest
                    && (0.0..=1.0).contains(&f)
                    && fits
                    && !(joint && (strays(a) || strays(b)))
                {
                    (best, widest, least) = (Some((a, b, f)), wide, apart);
                }
            }
        }
        best
    };
    let near = candidates(img, label, REACH, CHANGE);
    let steps = Steps::new(img, &near, same);
    let (encode, decode) = (Memo::new(linear_to_srgb), Memo::new(srgb_to_linear));
    let mut mixes: Vec<(usize, [f32; 3])> = Vec::new();
    for y in 0..n / w {
        for (k, &word) in near.row(y).iter().enumerate() {
            if word == 0 {
                continue;
            }
            let ends = steps.ends(k, y, word);
            let any = ends.iter().flat_map(|e| e.before).fold(0, |a, b| a | b);
            for bit in ones(any) {
                let i = y * w + 64 * k + bit;
                let Some((a, b, f)) = sides(i, bit, &ends) else {
                    continue;
                };
                let shown = |j: usize| [out.r[j], out.g[j], out.b[j]].map(|v| encode.of(v as f64));
                let (oa, ob) = (shown(a), shown(b));
                let mix = [0, 1, 2].map(|q| decode.of(oa[q] + f * (ob[q] - oa[q])) as f32);
                mixes.push((i, mix));
            }
        }
    }
    for (i, [r, g, b]) in mixes {
        (out.r[i], out.g[i], out.b[i]) = (r, g, b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_have_every_edge_at_an_inverted_pixel() {
        let mut seed = 1u32;
        let mut one_in = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n == 0
        };
        for (k, (w, h)) in [(9, 7), (12, 1), (1, 12)]
            .repeat(400)
            .into_iter()
            .enumerate()
        {
            let n = w * h;
            let paper = |i: usize| {
                if k % 2 == 0 {
                    255
                } else {
                    3 * (i % w + i / w) as u8
                }
            };
            let grey: Vec<u8> = (0..n)
                .map(|i| if one_in(12) { 0 } else { paper(i) })
                .collect();
            let label: Vec<u32> = (0..n).map(|_| if one_in(12) { 0 } else { NONE }).collect();
            let data: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v, 255]).collect();
            let img = Rgba::new(w as u32, h as u32, &data).unwrap();
            let found = candidates(img, &label, REACH, CHANGE);
            let far = |a: usize, b: usize| {
                f64::from(grey[a].abs_diff(grey[b])) / 255.0 * 3f64.sqrt() > STEP
            };
            for i in 0..n {
                let mut pairs = lines(i, w, n).into_iter().flat_map(|line| line.sides(i));
                let edge = pairs
                    .any(|(_, _, a, b)| far(a, b) && [i, a, b].iter().any(|&j| label[j] != NONE));
                assert!(!edge || found.get(i % w, i / w), "pixel {i} of {w}x{h}");
            }
        }
    }

    #[test]
    fn sides_are_neighbours_of_the_same_colour_or_colours_that_go_on() {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % 3
        };
        for (w, h) in [(9, 7), (12, 1), (1, 12), (131, 5)].repeat(20) {
            let n = w * h;
            let grey: Vec<u8> = (0..n).map(|_| 120 * next() as u8).collect();
            let data: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v, 255]).collect();
            let img = Rgba::new(w as u32, h as u32, &data).unwrap();
            let same = |i: usize, j: usize| grey[i] == grey[j];
            let near = Bits::new(w, h).not();
            let steps = Steps::new(img, &near, same);
            for i in 0..n {
                let (x, y) = (i % w, i / w);
                let ends = steps.ends(x / 64, y, near.row(y)[x / 64]);
                for (line, ends) in lines(i, w, n).into_iter().zip(ends) {
                    let at = |t: isize| i.wrapping_add_signed(t * line.step);
                    let side = |t: usize, last: usize, way: isize| {
                        let t = t as isize;
                        if same(i, at(way)) {
                            t == 1
                        } else {
                            t == last as isize || same(at(way * t), at(way * (t + 1)))
                        }
                    };
                    for (s, t, a, b) in line.sides(i).filter(|&(_, _, a, b)| !same(a, b)) {
                        let set = |word: u64| word >> (x % 64) & 1 != 0;
                        assert_eq!(
                            set(ends.before[s - 1]) && set(ends.after[t - 1]),
                            side(s, line.before, -1) && side(t, line.after, 1),
                            "pixels {a} and {b} around {i} of {w}x{h}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn sides_far_apart_are_found_across_small_steps_and_words() {
        let ramp = [0, 0, 6, 12, 18, 23, 23];
        let edge = [0, 0, 0, 0, 5, 28, 28];
        let w = 130;
        for (row, s, t) in [(ramp, 2, 2), (edge, 1, 2)] {
            for x in [3, 63, 64] {
                let grey: Vec<u8> = (0..w).map(|i| row[(i + 3).max(x).min(x + 6) - x]).collect();
                let data: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v, 255]).collect();
                let img = Rgba::new(w as u32, 1, &data).expect("rgba");
                let mut near = Bits::new(w, 1);
                near.fill(0, x, x + 1);
                let steps = Steps::new(img, &near, |i, j| grey[i] == grey[j]);
                let ends = &steps.ends(x / 64, 0, near.row(0)[x / 64])[0];
                let both = ends.before[s - 1] & ends.after[t - 1];
                assert!(both >> (x % 64) & 1 == 1, "{row:?} at {x}");
            }
        }
    }
}
