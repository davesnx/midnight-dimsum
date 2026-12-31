//! Edges judged by both of their sides, the stage `v0012` adds to `v0011`.
//!
//! `v0011` reads every edge as ink on one paper. Where two other colours
//! meet (a line on a fill, hair on a face) that gives a pale rim, a line in
//! dashes or bites in a shape. Here a pixel between two colours is a mix of
//! them and gets the same mix of their outputs; a pixel that is no mix is
//! part of a shape or a line and is treated as that.

use crate::bits::Bits;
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
    let srgb = |i: usize| [0, 1, 2].map(|q| encoded[img.px(i)[q] as usize]);
    let same = |i: usize, j: usize| img.px(i) == img.px(j) || same(lab, i, j);
    let (encode, decode) = (Memo::new(linear_to_srgb), Memo::new(srgb_to_linear));
    let mut mixes: Vec<(usize, [f32; 3])> = Vec::new();
    for i in candidates(img, label, REACH, CHANGE).each() {
        let v = srgb(i);
        let mut best: Option<(usize, usize, f64)> = None;
        let (mut widest, mut least) = (STEP * STEP, LEAST);
        for line in lines(i, w, n) {
            let mut next = (i, i);
            for (s, t, a, b) in line.sides(i) {
                if (s, t) == (1, 1) {
                    next = (a, b);
                }
                let [own, pa, pb] = [i, a, b].map(|j| img.px(j).map(i32::from));
                let apart: i32 = (0..3).map(|q| (pb[q] - pa[q]) * (pb[q] - pa[q])).sum();
                let along: i32 = (0..3).map(|q| (own[q] - pa[q]) * (pb[q] - pa[q])).sum();
                if apart < least
                    || !(0..=apart).contains(&along)
                    || [i, a, b].iter().all(|&j| label[j] == NONE)
                    || pa[3].min(pb[3]) < 128
                {
                    continue;
                }
                let (va, vb) = (srgb(a), srgb(b));
                let step = [0, 1, 2].map(|q| vb[q] - va[q]);
                let wide: f64 = step.iter().map(|s| s * s).sum();
                let f = (0..3).map(|q| (v[q] - va[q]) * step[q]).sum::<f64>() / wide;
                let strays =
                    |side: usize| label[side] != NONE && label[side] != label[i] && same(i, side);
                if wide <= widest || joint && (strays(a) || strays(b)) {
                    continue;
                }
                let fits = (0..3)
                    .all(|q| (v[q] - va[q] - f * step[q]).abs() <= NOISE + TOLERANCE * wide.sqrt());
                if !(0.0..=1.0).contains(&f) || !fits {
                    continue;
                }
                let goes_on = |side: usize, step: isize| same(side, side.wrapping_add_signed(step));
                let before = if same(i, next.0) {
                    s == 1
                } else {
                    s == line.before || goes_on(a, -line.step)
                };
                let after = if same(i, next.1) {
                    t == 1
                } else {
                    t == line.after || goes_on(b, line.step)
                };
                if before && after {
                    (best, widest, least) = (Some((a, b, f)), wide, apart);
                }
            }
        }
        if let Some((a, b, f)) = best {
            let shown = |j: usize| [out.r[j], out.g[j], out.b[j]].map(|v| encode.of(v as f64));
            let (oa, ob) = (shown(a), shown(b));
            let mix = [0, 1, 2].map(|q| decode.of(oa[q] + f * (ob[q] - oa[q])) as f32);
            mixes.push((i, mix));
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
}
