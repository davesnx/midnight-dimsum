//! Stages of `v0010` on the pieces of layer 1 ([`crate::smart`]).

use crate::context::Context;
use crate::elevation::Rules;
use crate::image::{Planes, Rgba};
use crate::mask::{Lab, dilate, erode, lab_planes, mask_size, neighbours};
use crate::smart::{
    self, Confidence, ConfidenceParams, DecideParams, INVERT, Kind, Layer, SMOOTH, classify,
    colour, decide, dist, over_white, smart_with,
};
use crate::transforms::{Cache, Output};

const NONE: u32 = u32::MAX;

/// The paper of the surfaces beyond their smooth pixels.
#[derive(Default)]
pub(crate) struct Followed {
    /// Pixels of no surface where the paper of one continues.
    pub(crate) pixels: Vec<(usize, u32)>,
    /// Surfaces whose papers meet.
    pub(crate) met: std::collections::BTreeSet<(u32, u32)>,
}

/// OKLab lightness from which a surface pixel is paper to follow. Lines in
/// the colour of a dark frame are drawn, not more frame.
pub const PAPER: f64 = 0.5;

/// Follows the paper from each light surface (`owner`, `u32::MAX` for none)
/// through pixels within `tolerance` of the surface pixel they are reached
/// from.
pub(crate) fn follow_paper(lab: &Lab, owner: &[u32], w: usize, tolerance: f64) -> Followed {
    let n = owner.len();
    let mut reached = owner.to_vec();
    let mut seed: Vec<u32> = (0..n as u32).collect();
    let mut queue: std::collections::VecDeque<usize> = (0..n)
        .filter(|&i| owner[i] != NONE && lab.l[i] as f64 >= PAPER)
        .collect();
    let mut pixels = Vec::new();
    let mut met = std::collections::BTreeSet::new();
    while let Some(i) = queue.pop_front() {
        for (inside, j) in neighbours(i, w, n) {
            if !inside || dist(colour(lab, j), colour(lab, seed[i] as usize)) > tolerance {
                continue;
            }
            if reached[j] == NONE {
                reached[j] = reached[i];
                seed[j] = seed[i];
                pixels.push((j, reached[j]));
                queue.push_back(j);
            } else if reached[j] != reached[i] {
                met.insert((reached[i].min(reached[j]), reached[i].max(reached[j])));
            }
        }
    }
    Followed { pixels, met }
}

/// Pairs of surfaces (ids in `owner`) that are one surface in `before`. A
/// surface inside a picture, with no content next to it, stays apart.
pub(crate) fn kept_joins(
    kind: &[Kind],
    owner: &[u32],
    before: &[u32],
    w: usize,
) -> Vec<(u32, u32)> {
    let n = kind.len();
    let mut first = std::collections::BTreeMap::<u32, u32>::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut joins = Vec::new();
    for i in (0..n).filter(|&i| kind[i] == Kind::Surface && before[i] != NONE) {
        let drawn = |&(inside, j): &(bool, usize)| inside && kind[j] == Kind::Content;
        if !seen.contains(&owner[i]) && neighbours(i, w, n).iter().any(drawn) {
            seen.insert(owner[i]);
            joins.push((*first.entry(before[i]).or_insert(owner[i]), owner[i]));
        }
    }
    joins
}

/// Share of a piece's own ink step from which a mark is solid, not blur.
pub const SOLID: f64 = 0.35;
/// Shortest side in mask pixels of a picture: smaller pieces are as high as
/// text, and blurred text has as many colours as a photo.
pub const SIDE: usize = 8;
/// A body is drawn, not a photo, when at least half of it lies within this
/// OKLab distance of one of two colours,
pub const NEAR: f64 = 0.05;
/// or when at least this share of it is plain: within `2 * SMOOTH` of its
/// right and lower neighbours.
pub const PLAIN: f64 = 0.2;
/// Share of its bounding box that the body of a picture covers: a map or a
/// word is not one compact object.
pub const COMPACT: f64 = 0.5;

/// The pixels of a content piece that are dimmed: the pictures in it, each
/// with the pixels of the piece within 2 px of its body, or the whole piece
/// when it is mostly pictures. `marks` are its pixels off the paper, `paper`
/// the local paper per pixel. A body darker than `dark` is not a
/// picture: dimmed, it would vanish on an inverted page.
pub(crate) fn pictures(
    lab: &Lab,
    paper: &[Vec<f32>; 3],
    piece: &[usize],
    marks: &[usize],
    w: usize,
    dark: f64,
) -> Vec<usize> {
    let whole = |v: &dyn Fn(usize) -> usize| {
        piece
            .iter()
            .fold((usize::MAX, 0), |(lo, hi), &i| (lo.min(v(i)), hi.max(v(i))))
    };
    let ((x0, x1), (y0, y1)) = (whole(&|i| i % w), whole(&|i| i / w));
    let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
    let at = |i: usize| (i / w - y0) * bw + i % w - x0;
    let step = |i: usize| dist(colour(lab, i), [0, 1, 2].map(|q| paper[q][i] as f64));
    let mut steps: Vec<f64> = marks.iter().map(|&i| step(i)).collect();
    steps.sort_by(|a, b| b.total_cmp(a));
    let top = &steps[..(steps.len() / 4).max(1)];
    let least = SOLID * top.iter().sum::<f64>() / top.len() as f64;
    let mut solid = vec![0u8; bw * bh];
    for &i in marks.iter().filter(|&&i| step(i) >= least) {
        solid[at(i)] = 1;
    }
    let body = erode(&solid, bw, bh, 1);
    let pixel = |k: usize| colour(lab, (k / bw + y0) * w + k % bw + x0);
    let vanishes = |v: &[usize]| {
        let mut light: Vec<f64> = v.iter().map(|&k| pixel(k)[0]).collect();
        light.sort_by(f64::total_cmp);
        light[light.len() / 2] < dark
    };
    let drawn = |v: &[usize]| {
        let plain = v.iter().filter(|&&k| {
            let next = dist(pixel(k), pixel(k + 1)).max(dist(pixel(k), pixel(k + bw)));
            next <= 2.0 * SMOOTH
        });
        let c: Vec<[f64; 3]> = v.iter().map(|&k| pixel(k)).collect();
        plain.count() as f64 >= PLAIN * v.len() as f64 || 2 * near_two_colours(&c) >= v.len()
    };
    let inner = |k: &usize| {
        let (x, y) = (k % bw, k / bw);
        body[*k] != 0 && x > 0 && y > 0 && x + 1 < bw && y + 1 < bh
    };
    let open = dilate(&body, bw, bh, 1);
    let mut dimmed = vec![0u8; bw * bh];
    for blob in crate::surfaces::components(bw, bh, |k| open[k] != 0, |_, _| true) {
        let v: Vec<usize> = blob.iter().map(|&k| k as usize).filter(inner).collect();
        if !v.is_empty() && compact(&blob, bw) && !vanishes(&v) && !drawn(&v) {
            blob.iter().for_each(|&k| dimmed[k as usize] = 1);
        }
    }
    let covered = marks.iter().filter(|&&i| dimmed[at(i)] != 0).count();
    if 2 * covered >= marks.len() {
        return piece.to_vec();
    }
    let reach = dilate(&dimmed, bw, bh, 1);
    piece
        .iter()
        .copied()
        .filter(|&i| reach[at(i)] != 0)
        .collect()
}

fn compact(blob: &[u32], w: usize) -> bool {
    let w = w as u32;
    let span = |v: &dyn Fn(u32) -> u32| {
        let (lo, hi) = blob
            .iter()
            .fold((u32::MAX, 0), |(lo, hi), &k| (lo.min(v(k)), hi.max(v(k))));
        (hi - lo + 1) as usize
    };
    let (bw, bh) = (span(&|k| k % w), span(&|k| k / w));
    bw.min(bh) >= SIDE && blob.len() as f64 >= COMPACT * (bw * bh) as f64
}

/// Colours within [`NEAR`] of one of the two that fit them best (2-means).
fn near_two_colours(v: &[[f64; 3]]) -> usize {
    let mean =
        |c: &[[f64; 3]]| [0, 1, 2].map(|q| c.iter().map(|x| x[q]).sum::<f64>() / c.len() as f64);
    let far = |from: [f64; 3]| {
        v.iter()
            .copied()
            .max_by(|a, b| dist(*a, from).total_cmp(&dist(*b, from)))
            .expect("a body has pixels")
    };
    let mut a = far(mean(v));
    let mut b = far(a);
    for _ in 0..10 {
        let (p, q): (Vec<[f64; 3]>, Vec<[f64; 3]>) =
            v.iter().partition(|x| dist(**x, a) < dist(**x, b));
        if p.is_empty() || q.is_empty() {
            break;
        }
        (a, b) = (mean(&p), mean(&q));
    }
    v.iter()
        .filter(|&&x| dist(x, a).min(dist(x, b)) <= NEAR)
        .count()
}

/// Layer 1 of `v0010`: the pieces are formed again with the stages of this
/// module, and a surface is sure only where layers 1 and 3 of `v006` invert
/// more than [`INVERT`] of its pixels. The stages move pixels between a
/// page and its pictures; they never make a new surface sure.
pub fn confidence(p: &Planes, img: Rgba<'_>) -> Confidence {
    let params = ConfidenceParams::default();
    let sure = smart::confidence(p, img, &params);
    let inverted = decide(&sure, &DecideParams::default());
    let (w, h) = (sure.width, sure.height);
    let mut lab = Lab::default();
    lab_planes(&over_white(p, img, mask_size(p.width, p.height)), &mut lab);
    let c = classify(&lab, w, h, params.thin, &params, Some(&sure));
    let mut count = vec![(0usize, 0usize); c.conf.len()];
    for i in (0..w * h).filter(|&i| c.kind[i] == Kind::Surface) {
        let (all, inv) = &mut count[c.owner[i] as usize];
        *all += 1;
        *inv += usize::from(sure.owner[i] != NONE && inverted[sure.owner[i] as usize]);
    }
    let conf = c
        .owner
        .iter()
        .map(|&s| match s {
            NONE => 0.0,
            s if count[s as usize].1 as f64 <= INVERT * count[s as usize].0 as f64 => 0.0,
            _ => 1.0,
        })
        .collect();
    c.with_conf(w, h, conf)
}

/// The `v0010` transform: `v006` with the layer 1 of this module.
pub fn v0010(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    let c = confidence(p, cache.img);
    smart_with(p, ctx, cache, Layer::Oklab, Rules::OFF, &c)
}
