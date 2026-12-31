//! Edges judged by both of their sides, the stage `v0012` adds to `v0011`.
//!
//! `v0011` reads every edge as ink on one paper. Where two other colours
//! meet (a line on a fill, hair on a face) that gives a pale rim, a line in
//! dashes or bites in a shape. Here a pixel between two colours is a mix of
//! them and gets the same mix of their outputs; a pixel that is no mix is
//! part of a shape or a line and is treated as that.

use crate::color::{DECODE, linear_to_srgb, srgb_to_linear};
use crate::context::Context;
use crate::elevation::Rules;
use crate::image::{Planes, Rgba};
use crate::mask::{Lab, dilate, neighbours};
use crate::smart::{INK_STEP, Layer, SMOOTH, colour, dist, smart_with};
use crate::transforms::{Cache, Output};

const NONE: u32 = u32::MAX;
/// Pixels from an edge pixel to a side of its edge, at most.
const REACH: isize = 2;
/// Least sRGB distance between the two sides of an edge.
const STEP: f64 = 0.15;
/// Most an edge pixel may stray (per channel) from the mix of its sides, as a
/// share of the distance between them. Resampling overshoots next to a thin
/// line; a pale line between two pale colours is no mix.
const TOLERANCE: f64 = 0.13;
/// Added to [`TOLERANCE`], for compression noise.
const NOISE: f64 = 0.01;

/// The `v0012` transform.
pub fn v0012(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    let c = crate::pieces::layer_one(p, cache.img, true);
    let rules = Rules {
        two_sided: true,
        ..Rules::OFF
    };
    smart_with(p, ctx, cache, Layer::Oklab, rules, &c)
}

/// White level of an image that is (almost) all light under `v0013`, as a
/// brightness() factor; no dimmed image is brighter on average than white
/// at this level.
const WHITE_MOSTLY: f64 = 0.3;

/// The `v0013` transform: `v0012`, an object that is mostly dimmed is
/// dimmed whole (`Rules::joint`), and light images are dimmed further
/// ([`WHITE_MOSTLY`]).
pub fn v0013(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    let c = crate::pieces::layer_one(p, cache.img, true);
    let rules = Rules {
        two_sided: true,
        joint: true,
        ..Rules::OFF
    };
    let mut ctx = *ctx;
    ctx.settings.white_mostly = WHITE_MOSTLY;
    ctx.max_mean = ctx.max_mean.min(srgb_to_linear(WHITE_MOSTLY));
    smart_with(p, &ctx, cache, Layer::Oklab, rules, &c)
}

fn same(lab: &Lab, i: usize, j: usize) -> bool {
    dist(colour(lab, i), colour(lab, j)) <= 2.0 * SMOOTH
}

/// Whether the colour of `a`, a side of `i`, goes on for one more pixel away
/// from `i`: a drawn shape, not the soft edge of something in a photo.
fn flat(lab: &Lab, w: usize, i: usize, a: usize) -> bool {
    let step = |p: usize, q: usize| (q as isize - p as isize).signum();
    let x = (a % w) as isize + step(i % w, a % w);
    let y = (a / w) as isize + step(i / w, a / w);
    let inside = x >= 0 && y >= 0 && x < w as isize && y < (lab.l.len() / w) as isize;
    !inside || same(lab, a, y as usize * w + x as usize)
}

/// The pairs of pixels on opposite sides of `i`, within [`REACH`], each
/// after its distances from `i`; the nearest pair of a direction is first.
fn sides(i: usize, w: usize, n: usize) -> impl Iterator<Item = (isize, isize, usize, usize)> {
    let (x, y) = ((i % w) as isize, (i / w) as isize);
    let at = move |dx: isize, dy: isize| {
        let (x, y) = (x + dx, y + dy);
        (x >= 0 && y >= 0 && x < w as isize && y < (n / w) as isize)
            .then(|| y as usize * w + x as usize)
    };
    [(1, 0), (0, 1), (1, 1), (1, -1)]
        .into_iter()
        .flat_map(move |(dx, dy)| {
            (1..=REACH).flat_map(move |s| {
                (1..=REACH)
                    .filter_map(move |t| Some((s, t, at(-dx * s, -dy * s)?, at(dx * t, dy * t)?)))
            })
        })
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
        sides(i, w, n).any(|(_, _, a, b)| {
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

/// The pixels with both an inverted one (`label`) and a change of colour
/// within [`REACH`]; [`blend`] leaves all others as they are.
fn candidates(img: Rgba<'_>, label: &[u32]) -> Vec<u8> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let bytes = img.data().chunks_exact(4);
    let px: Vec<u32> = bytes
        .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
        .collect();
    let inverted: Vec<u8> = label.iter().map(|&l| u8::from(l != NONE)).collect();
    let change = |i: usize| (i % w > 0 && px[i] != px[i - 1]) || (i >= w && px[i] != px[i - w]);
    let changes: Vec<u8> = (0..w * h).map(|i| u8::from(change(i))).collect();
    let reach = REACH as usize;
    let near = dilate(&inverted, w, h, reach);
    let mixed = dilate(&changes, w, h, reach);
    near.iter().zip(&mixed).map(|(n, m)| n & m).collect()
}

/// `out` with each edge pixel next to an inverted one (`label`) as the mix
/// of the outputs of its two sides that its input is of their inputs (in
/// sRGB). Where the colour of the pixel goes on to one side, that neighbour is
/// the side: the pale fill under a line is also a mix of the line and white.
/// Any other side is [`flat`]. With `joint`, a pixel does not take after a side
/// of its own colour on an inverted surface that it is not part of.
pub(crate) fn blend(img: Rgba<'_>, lab: &Lab, out: &Planes, label: &[u32], joint: bool) -> Planes {
    let (w, n) = (out.width as usize, label.len());
    let encoded = DECODE.map(|v| linear_to_srgb(v as f64));
    let srgb = |i: usize| [0, 1, 2].map(|q| encoded[img.data()[4 * i + q] as usize]);
    let shown = |i: usize| [out.r[i], out.g[i], out.b[i]].map(|v| linear_to_srgb(v as f64));
    let mut res = out.clone();
    let near = candidates(img, label);
    for i in (0..n).filter(|&i| near[i] != 0) {
        let v = srgb(i);
        let mut best: Option<(usize, usize, f64)> = None;
        let mut widest = STEP * STEP;
        let mut next = (i, i);
        for (s, t, a, b) in sides(i, w, n) {
            if (s, t) == (1, 1) {
                next = (a, b);
            }
            let (va, vb) = (srgb(a), srgb(b));
            let step = [0, 1, 2].map(|q| vb[q] - va[q]);
            let wide: f64 = step.iter().map(|s| s * s).sum();
            if wide <= widest
                || [i, a, b].iter().all(|&j| label[j] == NONE)
                || [a, b].iter().any(|&j| img.data()[4 * j + 3] < 128)
            {
                continue;
            }
            let f = (0..3).map(|q| (v[q] - va[q]) * step[q]).sum::<f64>() / wide;
            let strays =
                |side: usize| label[side] != NONE && label[side] != label[i] && same(lab, i, side);
            if joint && (strays(a) || strays(b)) {
                continue;
            }
            let fits = (0..3)
                .all(|q| (v[q] - va[q] - f * step[q]).abs() <= NOISE + TOLERANCE * wide.sqrt());
            if !(0.0..=1.0).contains(&f) || !fits {
                continue;
            }
            let is_side = |distance: isize, next: usize, side: usize| {
                if same(lab, i, next) {
                    distance == 1
                } else {
                    flat(lab, w, i, side)
                }
            };
            if is_side(s, next.0, a) && is_side(t, next.1, b) {
                (best, widest) = (Some((a, b, f)), wide);
            }
        }
        if let Some((a, b, f)) = best {
            let (oa, ob) = (shown(a), shown(b));
            let mix = [0, 1, 2].map(|q| srgb_to_linear(oa[q] + f * (ob[q] - oa[q])) as f32);
            (res.r[i], res.g[i], res.b[i]) = (mix[0], mix[1], mix[2]);
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_have_every_pair_of_two_colours_at_an_inverted_pixel() {
        let mut seed = 1u32;
        let mut one_in = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n == 0
        };
        for (w, h) in [(9, 7), (12, 1), (1, 12)].repeat(200) {
            let n = w * h;
            let grey: Vec<u8> = (0..n).map(|_| if one_in(12) { 0 } else { 255 }).collect();
            let label: Vec<u32> = (0..n).map(|_| if one_in(12) { 0 } else { NONE }).collect();
            let data: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v, 255]).collect();
            let img = Rgba::new(w as u32, h as u32, &data).unwrap();
            let found = candidates(img, &label);
            for i in 0..n {
                let mixed = sides(i, w, n).any(|(_, _, a, b)| {
                    grey[a] != grey[b] && [i, a, b].iter().any(|&j| label[j] != NONE)
                });
                assert!(!mixed || found[i] != 0, "pixel {i} of {w}x{h}");
            }
        }
    }
}
