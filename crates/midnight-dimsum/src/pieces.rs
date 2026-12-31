//! Stages of `v0010` and `v0011` on the pieces of layer 1 ([`crate::smart`]).

use crate::context::Context;
use crate::elevation::Rules;
use crate::image::{Planes, Rgba};
use crate::mask::{Lab, dilate, erode, neighbours};
use crate::smart::{
    Classes, Confidence, ConfidenceParams, Ground, INK_STEP, INVERT, Kind, Layer, SMOOTH, classify,
    colour, dim_whole, dist, invert_surfaces, judge, kinds, only_brightens, photo_share, sure,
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

/// A body of solid marks in a content piece: a picture, or a glyph (solid
/// marks away from the pictures).
pub(crate) struct Body {
    /// Its pixels in the box of its piece.
    blob: Vec<u32>,
    x: (usize, usize),
    y: (usize, usize),
    ink: [f64; 3],
    picture: bool,
}

/// The bodies of a content piece, in the box of the piece (`bw` x `bh` at
/// `x0`, `y0`).
pub(crate) struct Bodies {
    x0: usize,
    y0: usize,
    bw: usize,
    bh: usize,
    list: Vec<Body>,
}

/// The bodies of a content piece: its pictures and, with `glyphs`, its
/// glyphs. `marks` are its pixels off the paper, `paper` the local paper per
/// pixel. A body darker than `dark` is not a picture: dimmed, it would
/// vanish on an inverted page.
pub(crate) fn bodies(
    lab: &Lab,
    paper: &[Vec<f32>; 3],
    piece: &[usize],
    marks: &[usize],
    w: usize,
    dark: f64,
    glyphs: bool,
) -> Bodies {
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
    let make = |blob: Vec<u32>, of: &[usize], picture: bool| {
        let span = |f: &dyn Fn(u32) -> usize| {
            blob.iter()
                .fold((usize::MAX, 0), |(lo, hi), &k| (lo.min(f(k)), hi.max(f(k))))
        };
        let x = span(&|k| k as usize % bw + x0);
        let y = span(&|k| k as usize / bw + y0);
        let c: Vec<[f64; 3]> = of.iter().map(|&k| pixel(k)).collect();
        let ink = [0, 1, 2].map(|q| c.iter().map(|v| v[q]).sum::<f64>() / c.len() as f64);
        Body {
            blob,
            x,
            y,
            ink,
            picture,
        }
    };
    let open = dilate(&body, bw, bh, 1);
    let mut list = Vec::new();
    for blob in crate::surfaces::components(bw, bh, |k| open[k] != 0, |_, _| true) {
        let v: Vec<usize> = blob.iter().map(|&k| k as usize).filter(inner).collect();
        if !v.is_empty() && compact(&blob, bw) && !vanishes(&v) && !drawn(&v) {
            list.push(make(blob, &v, true));
        }
    }
    if glyphs {
        let mut taken = vec![0u8; bw * bh];
        for b in &list {
            b.blob.iter().for_each(|&k| taken[k as usize] = 1);
        }
        let near = dilate(&taken, bw, bh, 1);
        let free = |k: usize| solid[k] != 0 && near[k] == 0;
        for glyph in crate::surfaces::components(bw, bh, free, |_, _| true) {
            let v: Vec<usize> = glyph.iter().map(|&k| k as usize).collect();
            list.push(make(glyph, &v, false));
        }
    }
    Bodies {
        x0,
        y0,
        bw,
        bh,
        list,
    }
}

/// The pixels of a content piece that are dimmed: the pictures in it, each
/// with the pixels of the piece within 2 px of its body, or the whole piece
/// when it is mostly pictures. `marks` are its pixels off the paper.
pub(crate) fn pictures(b: &Bodies, piece: &[usize], marks: &[usize], w: usize) -> Vec<usize> {
    let at = |i: usize| (i / w - b.y0) * b.bw + i % w - b.x0;
    let mut dimmed = vec![0u8; b.bw * b.bh];
    for body in b.list.iter().filter(|b| b.picture) {
        body.blob.iter().for_each(|&k| dimmed[k as usize] = 1);
    }
    let covered = marks.iter().filter(|&&i| dimmed[at(i)] != 0).count();
    if 2 * covered >= marks.len() {
        return piece.to_vec();
    }
    let reach = dilate(&dimmed, b.bw, b.bh, 1);
    piece
        .iter()
        .copied()
        .filter(|&i| reach[at(i)] != 0)
        .collect()
}

/// Largest gap between two members of a text line, in heights of the lower
/// one: a word space is about a third of a line, and rows of icons sit
/// farther apart.
pub const GAP: f64 = 0.5;
/// Fewest members of a text line: an icon and its own fringe make two.
pub const LINE: usize = 3;

/// The text lines of the bodies `found` per piece, as a line id per pixel
/// (`u32::MAX` for none). Two bodies are on one line when their tops or
/// bottoms are within a quarter of the larger height, their centres within
/// half of it, their heights within 2x, the gap at most [`GAP`] of the
/// lower height, they overlap in x by at most half of the narrower, their
/// inks are within half of [`INK_STEP`], and no `photo` pixel lies between
/// them in their shared rows. A body on the image border, or higher than an eighth of its short
/// side, is on no line, and a picture on no line is `photo` too. A line has
/// [`LINE`] bodies or more, including a glyph or a body at least twice as
/// wide as it is high. Line ids mark only the pixels of a body's own
/// piece (`of_piece`, per pixel). Also returns per line its pieces. A
/// picture on a line whose pieces all have one host in `paper` (`u32::MAX`
/// for a piece on more than one paper) is lettering: it is no longer a
/// picture.
pub(crate) fn text_lines(
    found: &mut [Option<Bodies>],
    of_piece: &[u32],
    paper: &[u32],
    mut photo: Vec<bool>,
    w: usize,
    h: usize,
) -> (Vec<u32>, Vec<Vec<usize>>) {
    let pixels = |b: &Bodies, m: &Body, p: usize| -> Vec<usize> {
        m.blob
            .iter()
            .map(|&q| (q as usize / b.bw + b.y0) * w + q as usize % b.bw + b.x0)
            .filter(|&i| of_piece[i] == p as u32)
            .collect()
    };
    let mut members: Vec<(usize, usize)> = Vec::new();
    for (p, b) in found.iter().enumerate() {
        let Some(b) = b else { continue };
        for (k, m) in b.list.iter().enumerate() {
            let border = m.x.0 == 0 || m.y.0 == 0 || m.x.1 + 1 == w || m.y.1 + 1 == h;
            if !border && 8 * (m.y.1 - m.y.0 + 1) <= w.min(h) {
                members.push((p, k));
            } else if m.picture {
                pixels(b, m, p).into_iter().for_each(|i| photo[i] = true);
            }
        }
    }
    let body = |&(p, k): &(usize, usize)| &found[p].as_ref().expect("a member has bodies").list[k];
    let height = |m: &Body| (m.y.1 - m.y.0 + 1) as f64;
    let linked = |a: &Body, c: &Body| {
        let (l, r) = if a.x.0 <= c.x.0 { (a, c) } else { (c, a) };
        let (low, high) = (height(a).min(height(c)), height(a).max(height(c)));
        let centre = |m: &Body| (m.y.0 + m.y.1) as f64 / 2.0;
        let gap = r.x.0 as f64 - l.x.1 as f64 - 1.0;
        let narrow = (l.x.1 - l.x.0).min(r.x.1 - r.x.0) as f64 + 1.0;
        let rows = r.y.0.max(l.y.0)..=r.y.1.min(l.y.1);
        let crossed = || {
            rows.clone()
                .any(|y| (l.x.1 + 1..r.x.0).any(|x| photo[y * w + x]))
        };
        (l.y.0.abs_diff(r.y.0) as f64 <= 0.25 * high || l.y.1.abs_diff(r.y.1) as f64 <= 0.25 * high)
            && (centre(l) - centre(r)).abs() <= 0.5 * high
            && high <= 2.0 * low
            && gap <= GAP * low
            && -gap <= 0.5 * narrow
            && dist(a.ink, c.ink) <= INK_STEP / 2.0
            && !crossed()
    };
    let mut parent: Vec<usize> = (0..members.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_key(|&i| body(&members[i]).x.0);
    for (at, &i) in order.iter().enumerate() {
        let a = body(&members[i]);
        let reach = a.x.1 as f64 + 1.0 + GAP * height(a);
        for &j in &order[at + 1..] {
            let c = body(&members[j]);
            if c.x.0 as f64 > reach {
                break;
            }
            if linked(a, c) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[rj] = ri;
            }
        }
    }
    let mut groups = std::collections::BTreeMap::<usize, Vec<usize>>::new();
    for i in 0..members.len() {
        groups.entry(root(&mut parent, i)).or_default().push(i);
    }
    let mut line = vec![NONE; w * h];
    let mut pieces = Vec::new();
    let lines: Vec<Vec<usize>> = groups
        .into_values()
        .filter(|g| {
            g.len() >= LINE
                && g.iter().any(|&i| {
                    let m = body(&members[i]);
                    !m.picture || m.x.1 - m.x.0 + 1 >= 2 * (m.y.1 - m.y.0 + 1)
                })
        })
        .collect();
    for (id, group) in lines.into_iter().enumerate() {
        let mut of: Vec<usize> = group.iter().map(|&i| members[i].0).collect();
        of.sort_unstable();
        of.dedup();
        let first = paper[of[0]];
        let lettering = first != NONE && of.iter().all(|&p| paper[p] == first);
        for &i in &group {
            let (p, k) = members[i];
            let b = found[p].as_mut().expect("a member has bodies");
            b.list[k].picture &= !lettering;
            let b = found[p].as_ref().expect("a member has bodies");
            pixels(b, &b.list[k], p)
                .into_iter()
                .for_each(|i| line[i] = id as u32);
        }
        pieces.push(of);
    }
    (line, pieces)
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
    let g = Ground::of(img, || p.clone(), &params);
    let (owner, conf) = judge(&g, &params);
    let inverted = sure(img, &g, &params, &owner, &conf);
    refined(
        classify(&g, &params, Some(&owner), false),
        &g,
        &owner,
        &inverted,
    )
}

/// Per surface of `c`, whether more than [`INVERT`] of it lies on the
/// `inverted` surfaces of `owner`.
fn mostly(c: &Classes, owner: &[u32], inverted: &[bool]) -> Vec<bool> {
    let mut count = vec![(0usize, 0usize); c.surfaces()];
    for i in (0..owner.len()).filter(|&i| c.kind[i] == Kind::Surface) {
        let (all, inv) = &mut count[c.owner[i] as usize];
        *all += 1;
        *inv += usize::from(owner[i] != NONE && inverted[owner[i] as usize]);
    }
    count
        .iter()
        .map(|&(all, inv)| inv as f64 > INVERT * all as f64)
        .collect()
}

/// [`confidence`] from its pieces and the surfaces (`owner`) that `v006`
/// inverts.
fn refined(c: Classes, g: &Ground, owner: &[u32], inverted: &[bool]) -> Confidence {
    let sure = mostly(&c, owner, inverted);
    let conf = c
        .owner
        .iter()
        .map(|&s| f32::from(s != NONE && sure[s as usize]))
        .collect();
    c.with_conf(g.w, g.h, conf)
}

/// What tells `v0010` to `v0013` apart.
pub(crate) struct Treatment {
    pub(crate) ctx: Context,
    pub(crate) rules: Rules,
    /// Whether layer 1 forms text lines ([`text_lines`]).
    pub(crate) lines: bool,
}

impl Treatment {
    pub(crate) fn v0010(ctx: &Context) -> Treatment {
        Treatment {
            ctx: *ctx,
            rules: Rules::OFF,
            lines: false,
        }
    }

    pub(crate) fn v0011(ctx: &Context) -> Treatment {
        Treatment {
            lines: true,
            ..Treatment::v0010(ctx)
        }
    }

    /// Layer 1 of the image, or `None` when no surface is sure or inverting
    /// them only brightens the image, and the share of the image that is
    /// photo. `planes` as in [`Ground::of`].
    pub(crate) fn layer_one(
        &self,
        img: Rgba<'_>,
        planes: impl FnOnce() -> Planes,
    ) -> (Option<Confidence>, f64) {
        let params = ConfidenceParams::default();
        let g = Ground::of(img, planes, &params);
        let (owner, conf) = if g.hopeful() {
            judge(&g, &params)
        } else {
            Default::default()
        };
        let alone: Vec<bool> = conf.iter().map(|&a| a > INVERT).collect();
        if !alone.contains(&true) {
            return (None, photo_share(&kinds(&g, &params, self.lines)));
        }
        let c = classify(&g, &params, Some(&owner), self.lines);
        let photo = photo_share(&c.kind);
        if only_brightens(img, &self.ctx, &g, &c, &mostly(&c, &owner, &alone)) {
            return (None, photo);
        }
        let inverted = sure(img, &g, &params, &owner, &conf);
        let layer = inverted
            .contains(&true)
            .then(|| refined(c, &g, &owner, &inverted));
        (layer, photo)
    }

    /// The output by layer 1, or `None` when no surface is inverted in the
    /// end. Without one the image is dimmed whole.
    pub(crate) fn invert(&self, p: &Planes, cache: Cache<'_>, c: &Confidence) -> Option<Output> {
        invert_surfaces(p, &self.ctx, cache, Layer::Oklab, self.rules, c)
    }
}

/// Treats the image (`p`, from `cache.img`) as `t` says.
pub(crate) fn treat(p: &Planes, cache: Cache<'_>, t: &Treatment) -> Output {
    let (c, photo) = t.layer_one(cache.img, || p.clone());
    c.and_then(|c| t.invert(p, cache, &c))
        .unwrap_or_else(|| dim_whole(p, &t.ctx, photo))
}

/// The `v0010` transform: `v006` with the layer 1 of this module.
pub fn v0010(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    treat(p, cache, &Treatment::v0010(ctx))
}

/// The `v0011` transform: `v0010` with text lines. A picture on a line is
/// lettering, and a line that is partly dimmed takes the label of the
/// inverted surface that hosts its pieces ([`one_treatment`]).
pub fn v0011(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    treat(p, cache, &Treatment::v0011(ctx))
}

/// Gives each text line of `c` (at full size through `cell`) one treatment.
/// A line whose glyphs, in the band from their median top to their median
/// bottom, are partly dimmed (`label` `u32::MAX`) takes the label of the
/// host of its pieces in layer 1 (`Confidence::line_host`), when `invert`
/// inverts that host, some glyph pixel has its label already, every glyph
/// is content, and every dimmed glyph steps from its paper in the direction
/// of the line and has an ink within [`INK_STEP`] of the line's. A line is
/// left as it is when its box holds a photo pixel, or a whole patch of a
/// surface that `invert` dims: a swatch, an icon's fill or the body of a
/// bold letter, which would keep its treatment while its outline changes.
/// With `joint`, dark lettering on one inverted surface can carry pale
/// paper across a fade, including pale patches inside letters. Returns
/// the pixels to invert again.
pub(crate) fn one_treatment(
    c: &Confidence,
    invert: &[bool],
    cell: &[usize],
    lab: &Lab,
    w: usize,
    (label, ink): (&mut [u32], &mut [bool]),
    joint: bool,
) -> Vec<usize> {
    if c.line.is_empty() {
        return Vec::new();
    }
    let (sw, sh) = (c.width, c.height);
    let span = |cells: &mut dyn Iterator<Item = usize>| {
        cells.fold((usize::MAX, usize::MAX, 0, 0), |b, k| {
            (
                b.0.min(k % sw),
                b.1.min(k / sw),
                b.2.max(k % sw),
                b.3.max(k / sw),
            )
        })
    };
    let glyphs =
        crate::surfaces::components(sw, sh, |k| c.line[k] != NONE, |a, b| c.line[a] == c.line[b]);
    let boxes: Vec<_> = glyphs
        .iter()
        .map(|g| span(&mut g.iter().map(|&k| k as usize)))
        .collect();
    let mut glyph_of = vec![NONE; sw * sh];
    for (g, cells) in glyphs.iter().enumerate() {
        cells.iter().for_each(|&k| glyph_of[k as usize] = g as u32);
    }
    let mut px: Vec<Vec<usize>> = vec![Vec::new(); glyphs.len()];
    for (i, &k) in cell.iter().enumerate() {
        if glyph_of[k] != NONE {
            px[glyph_of[k] as usize].push(i);
        }
    }
    let mut lines = std::collections::BTreeMap::<u32, Vec<usize>>::new();
    for (g, cells) in glyphs.iter().enumerate() {
        lines.entry(c.line[cells[0] as usize]).or_default().push(g);
    }
    let dimmed_surface = |k: usize| c.kind[k] == Kind::Surface && !invert[c.owner[k] as usize];
    let patches: Vec<_> =
        crate::surfaces::components(sw, sh, dimmed_surface, |a, b| c.owner[a] == c.owner[b])
            .iter()
            .map(|f| span(&mut f.iter().map(|&k| k as usize)))
            .collect();
    let paper = |i: usize| [0, 1, 2].map(|q| c.paper[q][cell[i]] as f64);
    let median = |v: &[usize], f: &dyn Fn(usize) -> [f64; 3]| {
        [0, 1, 2].map(|q| {
            let mut c: Vec<f64> = v.iter().map(|&i| f(i)[q]).collect();
            c.sort_by(f64::total_cmp);
            c[c.len() / 2]
        })
    };
    let n = label.len();
    let mut moved = Vec::new();
    for members in lines.values() {
        let content = |&g: &usize| {
            glyphs[g]
                .iter()
                .all(|&k| c.kind[k as usize] == Kind::Content)
        };
        if !members.iter().all(content) {
            continue;
        }
        let b = span(
            &mut members
                .iter()
                .flat_map(|&g| [boxes[g].0 + boxes[g].1 * sw, boxes[g].2 + boxes[g].3 * sw]),
        );
        let photo = (b.1..=b.3).any(|y| (b.0..=b.2).any(|x| c.kind[y * sw + x] == Kind::Photo));
        let holds = patches
            .iter()
            .any(|p| p.0 >= b.0 && p.1 >= b.1 && p.2 <= b.2 && p.3 <= b.3);
        if photo {
            continue;
        }
        let mut tops: Vec<usize> = members.iter().map(|&g| boxes[g].1).collect();
        let mut bottoms: Vec<usize> = members.iter().map(|&g| boxes[g].3).collect();
        tops.sort_unstable();
        bottoms.sort_unstable();
        let band = tops[tops.len() / 2]..=bottoms[bottoms.len() / 2];
        let inside = |i: usize| band.contains(&(cell[i] / sw));
        let banded: Vec<Vec<usize>> = members
            .iter()
            .map(|&g| px[g].iter().copied().filter(|&i| inside(i)).collect())
            .collect();
        let all: Vec<usize> = banded.iter().flatten().copied().collect();
        let s = c.line_host[c.line[glyphs[members[0]][0] as usize] as usize];
        let anchored = s != NONE && invert[s as usize] && all.iter().any(|&i| label[i] == s);
        if joint {
            let h = n / w;
            let pad = (b.3 - b.1).div_ceil(3);
            let extent = |lo: usize, hi: usize, small: usize, full: usize| {
                (lo.saturating_sub(pad) * full).div_ceil(small)
                    ..((hi + 1 + pad).min(small) * full).div_ceil(small)
            };
            let xs = extent(b.0, b.2, sw, w);
            let ys = extent(b.1, b.3, sh, h);
            let area = ys.flat_map(|y| xs.clone().map(move |x| y * w + x));
            let pale = |i| colour(lab, i)[0] >= PAPER + INK_STEP;
            let dark = |g: &[usize]| {
                g.iter().filter(|&&i| colour(lab, i)[0] < PAPER).count() > g.len() / 2
            };
            let Some(t) = all.iter().map(|&i| label[i]).find(|&t| t != NONE) else {
                continue;
            };
            if area
                .clone()
                .any(|i| label[i] == NONE && inside(i) && pale(i))
                && area.clone().all(|i| {
                    c.kind[cell[i]] != Kind::Photo
                        && (label[i] == NONE || label[i] == t)
                        && (!dimmed_surface(cell[i]) || paper(i)[0] >= PAPER + INK_STEP)
                })
                && banded.iter().all(|g| dark(g))
            {
                for i in area {
                    (label[i], ink[i]) = (t, !pale(i));
                    moved.push(i);
                }
                continue;
            }
        }
        if holds || !anchored || all.iter().all(|&i| label[i] != NONE) {
            continue;
        }
        let on: Vec<usize> = all.iter().copied().filter(|&i| label[i] == s).collect();
        let (line_paper, line_ink) = (median(&on, &paper), median(&on, &|i| colour(lab, i)));
        let alike = banded.iter().all(|mine| {
            if !mine.iter().any(|&i| label[i] == NONE) {
                return true;
            }
            let (own_paper, own_ink) = (median(mine, &paper), median(mine, &|i| colour(lab, i)));
            let step = (line_ink[0] - line_paper[0]) * (own_ink[0] - own_paper[0]);
            step > 0.0 && dist(own_ink, line_ink) <= INK_STEP
        });
        if !alike {
            continue;
        }
        for &i in &all {
            if label[i] == NONE || label[i] == s && !ink[i] {
                (label[i], ink[i]) = (s, true);
                moved.push(i);
            }
        }
        for &i in &all {
            for (ok, j) in neighbours(i, w, n) {
                if ok && label[j] == NONE && inside(j) && c.kind[cell[j]] == Kind::Content {
                    (label[j], ink[j]) = (s, c.ink[cell[j]]);
                    moved.push(j);
                }
            }
        }
    }
    moved
}
