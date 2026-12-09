//! `v006`, smart invert, in three layers:
//!
//! 1. [`confidence`]: per pixel, how sure it lies on a smooth surface that
//!    carries content (0..1), from the mask size and [`SCALE`] of it.
//! 2. [`invert_pixel`]: OKLab lightness inversion with separate output
//!    ranges for surfaces and content, and relative chroma.
//! 3. [`decide`] and [`smart`]: one decision per surface (with its content):
//!    inverted when its confidence is above [`INVERT`], unless inverting
//!    makes it brighter than dimming or splits a drawing ([`COLLAPSE`]).
//!    Everything else gets the v0.0.4 dim.
//!
//! When the layers are unsure, the result is dimmed, never a negative.

use std::f64::consts::TAU;
use std::sync::LazyLock;

use crate::color::{
    clamp01, in_gamut, linear_to_srgb, oklab_to_linear, oklab_to_linear_clipped, smoothstep,
    srgb_to_linear, toe_inv,
};
use crate::context::Context;
use crate::elevation::{Rules, adjust, panels, pixels};
use crate::image::{Planes, Rgba, shrink};
use crate::mask::{Lab, box_blur, erode, lab_planes, mask_size, neighbours};
use crate::pieces::{Followed, follow_paper, kept_joins, pictures};
use crate::surfaces::nearest;
use crate::transforms::{
    Cache, DimOpts, DimScratch, NEUTRAL, Note, Output, UNMIX_RADIUS, UNMIX_TOLERANCE, dim,
    keep_weight, text_invert_context, white_level,
};

/// Largest OKLab step (central difference) and second difference between
/// neighbours of a smooth pixel. Slow gradients stay under it, texture and
/// edges do not.
pub const SMOOTH: f64 = 0.012;
/// Radius in mask pixels that the thick part of a photo must survive
/// (erosion); a surface needs a core of half of it (at least 1 px). Scaled
/// by [`SCALE`] in the second run.
pub const THIN: usize = 2;
/// A piece is photo when at least this share of its marks survives the
/// [`THIN`] erosion; otherwise it is content of its surface.
pub const THICK_SHARE: f64 = 0.5;
/// OKLab distance from the local surface colour at which a pixel is fully
/// ink: it takes the content range when inverted.
pub const INK_STEP: f64 = 0.15;
/// Share of a surface (with its content) covered by ink marks for full
/// confidence that it carries content.
pub const CONTENT_MIN: f64 = 0.01;
/// Share of a surface (with its content) that must be open (smooth) for
/// full confidence: texture breaks a surface into specks.
pub const OPEN: f64 = 0.5;
/// A surface is inverted when its mean confidence is above this.
pub const INVERT: f64 = 0.5;
/// Lightest an inverted surface gets, as a share of the range from the page
/// background to the text.
pub const SURFACE_TOP: f64 = 0.35;
/// Darkest inverted content gets, as a share of the same range.
pub const CONTENT_FLOOR: f64 = 0.8;
/// An inverted surface is dimmed when the surfaces next to it (sharing an
/// outline) that stay dimmed are larger than this share of it: one drawing
/// would get two treatments. A flat, strongly coloured neighbour smaller
/// than a neutral surface (a bar on a chart's page) counts less (see
/// `held`): it keeps its look next to the inverted page.
pub const COLLAPSE: f64 = 0.25;

/// Size of the second run of layer 1, as a share of the mask size (not a
/// threshold: where the two runs disagree, confidence is 0).
pub const SCALE: f64 = 0.75;

const NONE: u32 = u32::MAX;

/// Parameters of layer 1.
#[derive(Debug, Clone, Copy)]
pub struct ConfidenceParams {
    pub smooth: f64,
    pub thin: usize,
    pub thick_share: f64,
    pub content_min: f64,
    pub open: f64,
    /// Size of the second run, as a share of the mask size.
    pub scale: f64,
    /// Surfaces joined by content are one surface when their colours are
    /// within half of this.
    pub ink_step: f64,
}

impl Default for ConfidenceParams {
    fn default() -> Self {
        ConfidenceParams {
            smooth: SMOOTH,
            thin: THIN,
            thick_share: THICK_SHARE,
            content_min: CONTENT_MIN,
            open: OPEN,
            scale: SCALE,
            ink_step: INK_STEP,
        }
    }
}

/// Parameters of layer 2.
#[derive(Debug, Clone, Copy)]
pub struct InvertParams {
    pub ink_step: f64,
    pub surface_top: f64,
    pub content_floor: f64,
}

impl Default for InvertParams {
    fn default() -> Self {
        InvertParams {
            ink_step: INK_STEP,
            surface_top: SURFACE_TOP,
            content_floor: CONTENT_FLOOR,
        }
    }
}

/// Parameters of layer 3.
#[derive(Debug, Clone, Copy)]
pub struct DecideParams {
    pub invert: f64,
    pub collapse: f64,
}

impl Default for DecideParams {
    fn default() -> Self {
        DecideParams {
            invert: INVERT,
            collapse: COLLAPSE,
        }
    }
}

/// What a pixel is at the mask size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Thick non-smooth area, or one on no surface.
    Photo,
    Surface,
    /// Thin or small piece on a surface.
    Content,
}

/// Layer 1's result at the mask size.
#[derive(Debug, Clone)]
pub struct Confidence {
    pub width: usize,
    pub height: usize,
    pub kind: Vec<Kind>,
    /// The surface of a surface pixel, or the one whose content it is.
    pub owner: Vec<u32>,
    pub surfaces: usize,
    /// Per pixel, 0..1.
    pub conf: Vec<f32>,
    /// Per pixel, the local colour of its surface (toe OKLab).
    pub paper: [Vec<f32>; 3],
    /// Content pixels with no other surface within [`THIN`]: ink that may
    /// take the content range (an edge between two surfaces may not).
    pub ink: Vec<bool>,
    /// Per surface, the surfaces of another colour that share content with
    /// it (an outline between them).
    pub adjacent: Vec<Vec<u32>>,
    /// The stroke of a content pixel off its surface's colour (`u32::MAX`
    /// for any other): strokes are joined where they touch.
    pub piece: Vec<u32>,
    /// Per stroke, the surfaces around it (pixels of their colour next to
    /// it).
    pub touches: Vec<Vec<u32>>,
}

/// Layer 1: classifies the image (`p`, from `img`) over white at the mask
/// size and at [`SCALE`] of it; a pixel's confidence is its surface's, or 0
/// where the two sizes disagree on inverting it.
pub fn confidence(p: &Planes, img: Rgba<'_>, params: &ConfidenceParams) -> Confidence {
    let size = mask_size(p.width, p.height);
    let small = over_white(p, img, size);
    let (w, h) = (small.width as usize, small.height as usize);
    let mut lab = Lab::default();
    lab_planes(&small, &mut lab);
    let full = classify(&lab, w, h, params.thin, params, None);
    let scaled = |v: usize| ((v as f64 * params.scale).round() as u32).max(1);
    let second = over_white(p, img, Some((scaled(w), scaled(h))));
    let (hw, hh) = (second.width as usize, second.height as usize);
    let mut second_lab = Lab::default();
    lab_planes(&second, &mut second_lab);
    let thin = ((params.thin as f64 * params.scale).round() as usize).max(1);
    let other = classify(&second_lab, hw, hh, thin, params, None);
    let at = |c: &Classes, k: usize| match c.owner[k] {
        NONE => 0.0,
        s => c.conf[s as usize],
    };
    let conf = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let j = (y * hh / h).min(hh - 1) * hw + (x * hw / w).min(hw - 1);
            let (a, b) = (at(&full, i), at(&other, j));
            if (a > INVERT) == (b > INVERT) {
                a as f32
            } else {
                0.0
            }
        })
        .collect();
    full.with_conf(w, h, conf)
}

/// Layer 3: per surface, whether it is inverted (mean confidence of its
/// pixels, content included, above `p.invert`).
pub fn decide(c: &Confidence, p: &DecideParams) -> Vec<bool> {
    let (mut sum, mut count) = (vec![0f64; c.surfaces], vec![0usize; c.surfaces]);
    for (i, &o) in c.owner.iter().enumerate() {
        if o != NONE {
            sum[o as usize] += c.conf[i] as f64;
            count[o as usize] += 1;
        }
    }
    (0..c.surfaces)
        .map(|s| count[s] > 0 && sum[s] / count[s] as f64 > p.invert)
        .collect()
}

pub(crate) struct Classes {
    pub(crate) kind: Vec<Kind>,
    pub(crate) owner: Vec<u32>,
    /// Per surface, 0..1.
    pub(crate) conf: Vec<f64>,
    paper: [Vec<f32>; 3],
    ink: Vec<bool>,
    adjacent: Vec<Vec<u32>>,
    piece: Vec<u32>,
    touches: Vec<Vec<u32>>,
}

impl Classes {
    /// The result of layer 1 with `conf` per pixel.
    pub(crate) fn with_conf(self, width: usize, height: usize, conf: Vec<f32>) -> Confidence {
        Confidence {
            width,
            height,
            kind: self.kind,
            owner: self.owner,
            surfaces: self.conf.len(),
            conf,
            paper: self.paper,
            ink: self.ink,
            adjacent: self.adjacent,
            piece: self.piece,
            touches: self.touches,
        }
    }
}

#[derive(Default, Clone)]
struct Surf {
    area: usize,
    texture: f64,
    lab: [f64; 3],
    content: usize,
    marks: usize,
}

impl Surf {
    fn mean(&self) -> [f64; 3] {
        self.lab.map(|v| v / self.area as f64)
    }

    fn add(&mut self, o: &Surf) {
        self.area += o.area;
        self.texture += o.texture;
        (0..3).for_each(|k| self.lab[k] += o.lab[k]);
        self.content += o.content;
        self.marks += o.marks;
    }
}

fn find(parent: &mut [u32], mut s: u32) -> u32 {
    while parent[s as usize] != s {
        parent[s as usize] = parent[parent[s as usize] as usize];
        s = parent[s as usize];
    }
    s
}

pub(crate) fn colour(lab: &Lab, i: usize) -> [f64; 3] {
    [lab.l[i] as f64, lab.a[i] as f64, lab.b[i] as f64]
}

pub(crate) fn dist(x: [f64; 3], y: [f64; 3]) -> f64 {
    ((x[0] - y[0]).powi(2) + (x[1] - y[1]).powi(2) + (x[2] - y[2]).powi(2)).sqrt()
}

/// Largest OKLab central difference and second difference over the four
/// directions; one-sided difference where a neighbour is outside.
pub(crate) fn roughness(lab: &Lab, w: usize, h: usize, i: usize) -> f64 {
    let (x, y) = ((i % w) as isize, (i / w) as isize);
    let c = colour(lab, i);
    let at = |x: isize, y: isize| {
        (x >= 0 && y >= 0 && x < w as isize && y < h as isize)
            .then(|| colour(lab, y as usize * w + x as usize))
    };
    let mut r = 0f64;
    for (dx, dy) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
        match (at(x - dx, y - dy), at(x + dx, y + dy)) {
            (Some(p), Some(q)) => {
                let second = dist(
                    [p[0] + q[0] - c[0], p[1] + q[1] - c[1], p[2] + q[2] - c[2]],
                    c,
                );
                r = r.max(second).max(dist(p, q) / 2.0);
            }
            (Some(o), None) | (None, Some(o)) => r = r.max(dist(o, c)),
            (None, None) => {}
        }
    }
    r
}

/// One size of layer 1. Surfaces are smooth components with a core; the
/// other pixels form pieces, each on the surface it touches most. The paper
/// of a piece's pixel is the colour of the surfaces near it; with none in
/// reach of the blur, the colour of the nearest pixel (through the piece) of
/// a surface it touches within half of `ink_step` of its host's colour. A
/// piece whose marks (pixels off the local surface colour) are mostly thick is
/// photo, any other is content; surfaces of one colour that a content
/// piece touches are one surface (table cells, the inside of a letter).
/// With `before`, the result of this layer for the same image and size, the
/// stages of `crate::pieces` refine it: paper is followed, pictures in content
/// are photo, and what is one surface there is not split.
pub(crate) fn classify(
    lab: &Lab,
    w: usize,
    h: usize,
    thin: usize,
    p: &ConfidenceParams,
    before: Option<&Confidence>,
) -> Classes {
    let n = w * h;
    let rough: Vec<f64> = (0..n).map(|i| roughness(lab, w, h, i)).collect();
    let smooth: Vec<u8> = rough.iter().map(|&r| u8::from(r <= p.smooth)).collect();
    let core = erode(&smooth, w, h, (thin / 2).max(1));

    let mut owner = vec![NONE; n];
    let mut kind = vec![Kind::Photo; n];
    let mut surfs: Vec<Surf> = Vec::new();
    for c in crate::surfaces::components(w, h, |i| smooth[i] != 0, |_, _| true) {
        if !c.iter().any(|&i| core[i as usize] != 0) {
            continue;
        }
        let id = surfs.len() as u32;
        let mut s = Surf::default();
        for &i in &c {
            let i = i as usize;
            owner[i] = id;
            kind[i] = Kind::Surface;
            s.area += 1;
            s.texture += 1.0 - rough[i] / p.smooth;
            let v = colour(lab, i);
            (0..3).for_each(|k| s.lab[k] += v[k]);
        }
        surfs.push(s);
    }

    let on: Vec<f32> = owner.iter().map(|&o| f32::from(o != NONE)).collect();
    let radius = 3 * thin;
    let weight = box_blur(&on, w, h, radius);
    let blurred = [&lab.l, &lab.a, &lab.b].map(|v| {
        let m: Vec<f32> = v.iter().zip(&on).map(|(&c, &m)| c * m).collect();
        box_blur(&m, w, h, radius)
    });
    let followed = match before {
        Some(_) => follow_paper(lab, &owner, w, 2.0 * p.smooth),
        None => Followed::default(),
    };
    for &(i, s) in &followed.pixels {
        owner[i] = s;
        kind[i] = Kind::Surface;
    }
    let mut paper = [lab.l.clone(), lab.a.clone(), lab.b.clone()];
    let mut nearest = vec![NONE; n];

    let mut marks = vec![0u8; n];
    let mut pieces: Vec<(Vec<usize>, u32)> = Vec::new();
    crate::transforms::components(
        w,
        n,
        |i| owner[i] == NONE,
        |piece| {
            let mut votes = std::collections::HashMap::<u32, usize>::new();
            for &i in piece {
                for (inside, j) in neighbours(i, w, n) {
                    if inside && owner[j] != NONE {
                        *votes.entry(owner[j]).or_default() += 1;
                    }
                }
            }
            let host = votes
                .iter()
                .max_by_key(|&(&s, &v)| (v, std::cmp::Reverse(s)))
                .map_or(NONE, |(&s, _)| s);
            let mut queue = std::collections::VecDeque::new();
            if host != NONE {
                let mean = surfs[host as usize].mean();
                let family = |s: u32| dist(surfs[s as usize].mean(), mean) <= p.ink_step / 2.0;
                for &i in piece {
                    let seed = neighbours(i, w, n)
                        .into_iter()
                        .find(|&(inside, j)| inside && owner[j] != NONE && family(owner[j]));
                    if let Some((_, j)) = seed {
                        nearest[i] = j as u32;
                        queue.push_back(i);
                    }
                }
            }
            while let Some(i) = queue.pop_front() {
                for (inside, j) in neighbours(i, w, n) {
                    if inside && owner[j] == NONE && nearest[j] == NONE {
                        nearest[j] = nearest[i];
                        queue.push_back(j);
                    }
                }
            }
            for &i in piece {
                let local = if weight[i] > 0.01 {
                    [0, 1, 2].map(|k| blurred[k][i] / weight[i])
                } else if nearest[i] != NONE {
                    let j = nearest[i] as usize;
                    [lab.l[j], lab.a[j], lab.b[j]]
                } else if host != NONE {
                    surfs[host as usize].mean().map(|v| v as f32)
                } else {
                    [lab.l[i], lab.a[i], lab.b[i]]
                };
                (0..3).for_each(|k| paper[k][i] = local[k]);
                let d = dist(colour(lab, i), local.map(|v| v as f64));
                marks[i] = if host == NONE || d <= 2.0 * p.smooth {
                    0
                } else if d <= p.ink_step / 2.0 {
                    1
                } else {
                    2
                };
            }
            pieces.push((piece.to_vec(), host));
        },
    );
    let thick = erode(&marks, w, h, thin);
    let mut parent: Vec<u32> = (0..surfs.len() as u32).collect();
    for &(a, b) in &followed.met {
        if dist(surfs[a as usize].mean(), surfs[b as usize].mean()) <= p.ink_step / 2.0 {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            parent[rb as usize] = ra;
        }
    }
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    for (piece, host) in &pieces {
        if *host == NONE {
            continue;
        }
        let nm = piece.iter().filter(|&&i| marks[i] != 0).count();
        let strong = piece.iter().filter(|&&i| marks[i] == 2).count();
        let nt = piece.iter().filter(|&&i| thick[i] != 0).count();
        if strong > 0 && nt as f64 >= p.thick_share * nm as f64 {
            continue;
        }
        let photo = if before.is_some() && strong > 0 {
            let marked: Vec<usize> = piece.iter().copied().filter(|&i| marks[i] != 0).collect();
            pictures(lab, &paper, piece, &marked, w, 2.0 * p.ink_step)
        } else {
            Vec::new()
        };
        for &i in piece {
            kind[i] = Kind::Content;
            owner[i] = *host;
        }
        for &i in &photo {
            kind[i] = Kind::Photo;
            owner[i] = NONE;
        }
        let mut touched: Vec<(u32, bool)> = Vec::new();
        for &i in piece {
            let drawn = kind[i] == Kind::Content;
            for (inside, j) in neighbours(i, w, n) {
                if !inside || kind[j] != Kind::Surface {
                    continue;
                }
                match touched.iter_mut().find(|t| t.0 == owner[j]) {
                    Some(t) => t.1 |= drawn,
                    None => touched.push((owner[j], drawn)),
                }
            }
        }
        for (k, &(a, drawn_a)) in touched.iter().enumerate() {
            for &(b, drawn_b) in &touched[k + 1..] {
                if dist(surfs[a as usize].mean(), surfs[b as usize].mean()) > p.ink_step / 2.0 {
                    pairs.push((a, b));
                } else if drawn_a && drawn_b {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    parent[rb as usize] = ra;
                }
            }
        }
    }
    for &(i, _) in &followed.pixels {
        kind[i] = Kind::Content;
    }
    if let Some(b) = before {
        for (a, c) in kept_joins(&kind, &owner, &b.owner, w) {
            let (ra, rc) = (find(&mut parent, a), find(&mut parent, c));
            parent[rc as usize] = ra;
        }
    }
    let mut own_paper = paper.clone();
    for (i, o, local) in surrounding(lab, &kind, &owner, w, h, p.smooth, radius) {
        owner[i] = o;
        if let Some(local) = local {
            (0..3).for_each(|k| own_paper[k][i] = local[k]);
        }
        surfs[o as usize].content += 1;
        surfs[o as usize].marks += usize::from(marks[i] == 2);
    }
    let stroke: Vec<bool> = (0..n)
        .map(|i| {
            let local = [0, 1, 2].map(|q| own_paper[q][i] as f64);
            kind[i] == Kind::Content && dist(colour(lab, i), local) > 2.0 * p.smooth
        })
        .collect();
    let mut piece_of = vec![NONE; n];
    let mut touches: Vec<Vec<u32>> = Vec::new();
    crate::transforms::components(
        w,
        n,
        |i| stroke[i],
        |piece| {
            let mut touched: Vec<u32> = Vec::new();
            for &i in piece {
                piece_of[i] = touches.len() as u32;
                for (inside, j) in neighbours(i, w, n) {
                    if inside && !stroke[j] && owner[j] != NONE && !touched.contains(&owner[j]) {
                        touched.push(owner[j]);
                    }
                }
            }
            touches.push(touched);
        },
    );
    let mut id = vec![NONE; surfs.len()];
    let mut merged: Vec<Surf> = Vec::new();
    for s in 0..surfs.len() as u32 {
        let r = find(&mut parent, s) as usize;
        if id[r] == NONE {
            id[r] = merged.len() as u32;
            merged.push(Surf::default());
        }
        id[s as usize] = id[r];
        merged[id[r] as usize].add(&surfs[s as usize]);
    }
    let surfs = merged;
    for o in owner.iter_mut().filter(|o| **o != NONE) {
        *o = id[*o as usize];
    }
    for t in &mut touches {
        let mut merged: Vec<u32> = t.iter().map(|&s| id[s as usize]).collect();
        merged.sort_unstable();
        merged.dedup();
        *t = merged;
    }
    let mut adjacent: Vec<Vec<u32>> = vec![Vec::new(); surfs.len()];
    for (a, b) in pairs {
        let (a, b) = (id[a as usize], id[b as usize]);
        if a != b && !adjacent[a as usize].contains(&b) {
            adjacent[a as usize].push(b);
            adjacent[b as usize].push(a);
        }
    }

    let r = thin as isize;
    let ink: Vec<bool> = (0..n)
        .map(|i| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let local = [0, 1, 2].map(|q| paper[q][i] as f64);
            kind[i] == Kind::Content
                && (-r..=r).all(|dy| {
                    (-r..=r).all(|dx| {
                        let (xx, yy) = (x + dx, y + dy);
                        let outside = xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize;
                        outside || {
                            let j = yy as usize * w + xx as usize;
                            kind[j] != Kind::Surface
                                || dist(colour(lab, j), local) <= p.ink_step / 2.0
                        }
                    })
                })
        })
        .collect();

    let (mut inked, mut other) = (vec![0usize; surfs.len()], vec![0usize; surfs.len()]);
    for i in (0..n).filter(|&i| kind[i] == Kind::Surface) {
        let s = owner[i] as usize;
        for (inside, j) in neighbours(i, w, n) {
            if inside && kind[j] != Kind::Surface {
                if ink[j] && owner[j] as usize == s {
                    inked[s] += 1;
                } else {
                    other[s] += 1;
                }
            }
        }
    }
    let conf = surfs
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let whole = (s.area + s.content) as f64;
            let open = (s.area as f64 / whole / p.open).min(1.0);
            let texture = open.min(s.texture / s.area as f64);
            let share = s.marks as f64 / whole;
            let content = smoothstep(share / p.content_min);
            let contacts = inked[k] + other[k];
            let enclosed = if contacts == 0 {
                1.0
            } else {
                inked[k] as f64 / contacts as f64
            };
            texture.min(content).min(enclosed)
        })
        .collect();
    Classes {
        kind,
        owner,
        conf,
        paper: own_paper,
        ink,
        adjacent,
        piece: piece_of,
        touches,
    }
}

/// Per content pixel (whose `owner` is its piece's host), the surface that
/// surrounds it and that surface's colour there. Each surface first takes
/// the content pixels of its own colour (within `2 * smooth` of the surface
/// pixel they grow from): the fill around a label inside a bar. Any other
/// content pixel belongs to the surface met most often looking left, right,
/// up and down within `reach` (the nearest on a tie; its host when none is
/// met).
fn surrounding(
    lab: &Lab,
    kind: &[Kind],
    owner: &[u32],
    w: usize,
    h: usize,
    smooth: f64,
    reach: usize,
) -> Vec<(usize, u32, Option<[f32; 3]>)> {
    let n = w * h;
    let mut grown = vec![NONE; n];
    let mut seed = vec![[0f64; 3]; n];
    let mut queue = std::collections::VecDeque::new();
    for i in (0..n).filter(|&i| kind[i] == Kind::Surface) {
        grown[i] = owner[i];
        seed[i] = colour(lab, i);
        queue.push_back(i);
    }
    while let Some(i) = queue.pop_front() {
        for (inside, j) in neighbours(i, w, n) {
            if inside
                && kind[j] == Kind::Content
                && grown[j] == NONE
                && dist(colour(lab, j), seed[i]) <= 2.0 * smooth
            {
                grown[j] = grown[i];
                seed[j] = seed[i];
                queue.push_back(j);
            }
        }
    }
    let mut near = vec![[NONE as usize; 4]; n];
    for y in 0..h {
        let row = y * w..(y + 1) * w;
        let mut last = NONE as usize;
        for i in row.clone() {
            near[i][0] = last;
            if grown[i] != NONE {
                last = i;
            }
        }
        last = NONE as usize;
        for i in row.rev() {
            near[i][1] = last;
            if grown[i] != NONE {
                last = i;
            }
        }
    }
    for x in 0..w {
        let mut last = NONE as usize;
        for i in (x..n).step_by(w) {
            near[i][2] = last;
            if grown[i] != NONE {
                last = i;
            }
        }
        last = NONE as usize;
        for i in (x..n).step_by(w).rev() {
            near[i][3] = last;
            if grown[i] != NONE {
                last = i;
            }
        }
    }
    let span = |i: usize, j: usize| {
        if i.abs_diff(j) < w {
            i.abs_diff(j)
        } else {
            i.abs_diff(j) / w
        }
    };
    (0..n)
        .filter(|&i| kind[i] == Kind::Content)
        .map(|i| {
            if grown[i] != NONE {
                return (i, grown[i], Some(seed[i].map(|v| v as f32)));
            }
            let hits: Vec<usize> = near[i]
                .into_iter()
                .filter(|&j| j != NONE as usize && span(i, j) <= reach)
                .collect();
            let best = hits
                .iter()
                .map(|&j| {
                    let same = hits.iter().filter(|&&k| grown[k] == grown[j]);
                    (same.count(), std::cmp::Reverse(span(i, j)), j)
                })
                .max();
            let Some((_, _, j)) = best else {
                return (i, owner[i], None);
            };
            let o = grown[j];
            let same: Vec<usize> = hits.iter().copied().filter(|&k| grown[k] == o).collect();
            let local = [0, 1, 2]
                .map(|q| same.iter().map(|&k| seed[k][q]).sum::<f64>() / same.len() as f64);
            (i, o, Some(local.map(|v| v as f32)))
        })
        .collect()
}

/// Layer 2: one pixel (toe OKLab) of an inverted surface, as linear RGB.
/// `paper` is the local colour of its surface; `ink` says whether the pixel
/// may take the content range (content enclosed by its surface).
pub fn invert_pixel(
    lab: [f64; 3],
    paper: [f64; 3],
    ink: bool,
    ctx: &Context,
    p: &InvertParams,
) -> [f64; 3] {
    let [l, a, b] = lab;
    let [bg_l, bg_a, bg_b] = ctx.bg_lab;
    let [tx_l, tx_a, tx_b] = ctx.text_lab;
    let range = tx_l - bg_l;
    let plain = 1.0 - l;
    let surface = plain.min(p.surface_top);
    let content = plain.max(p.content_floor);
    let w = if ink {
        smoothstep(dist(lab, paper) / p.ink_step)
    } else {
        0.0
    };
    let t = clamp01(surface + w * (content - surface));
    let lr = bg_l + t * range;
    let c = a.hypot(b);
    let own = smoothstep((c - 2.0 * NEUTRAL) / (4.0 * NEUTRAL));
    let k = if c > 0.0 {
        own * cmax(toe_inv(lr), a, b) / cmax(toe_inv(l), a, b).max(c)
    } else {
        0.0
    };
    let a2 = k * a + (1.0 - t) * bg_a + t * tx_a;
    let b2 = k * b + (1.0 - t) * bg_b + t * tx_b;
    oklab_to_linear_clipped(toe_inv(clamp01(lr)), a2, b2)
}

const LUT_L: usize = 128;
const LUT_H: usize = 96;

/// Largest in-gamut OKLab chroma per (L, hue), by bisection.
static CMAX: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let mut t = vec![0f32; (LUT_L + 1) * LUT_H];
    for li in 0..=LUT_L {
        let l = li as f64 / LUT_L as f64;
        for hi in 0..LUT_H {
            let (s, c) = (hi as f64 * TAU / LUT_H as f64).sin_cos();
            let (mut lo, mut up) = (0.0, 0.5);
            for _ in 0..20 {
                let mid = (lo + up) / 2.0;
                if in_gamut(oklab_to_linear(l, mid * c, mid * s)) {
                    lo = mid;
                } else {
                    up = mid;
                }
            }
            t[li * LUT_H + hi] = lo as f32;
        }
    }
    t
});

/// Largest in-gamut chroma at OKLab lightness `l` with the hue of (a, b).
fn cmax(l: f64, a: f64, b: f64) -> f64 {
    let t = &*CMAX;
    let u = clamp01(l) * LUT_L as f64;
    let l0 = (u as usize).min(LUT_L - 1);
    let fl = u - l0 as f64;
    let v = b.atan2(a).rem_euclid(TAU) / TAU * LUT_H as f64;
    let h0 = (v as usize) % LUT_H;
    let h1 = (h0 + 1) % LUT_H;
    let fh = v - v.floor();
    let at = |li: usize, hi: usize| t[li * LUT_H + hi] as f64;
    let row = |li: usize| at(li, h0) + fh * (at(li, h1) - at(li, h0));
    row(l0) + fl * (row(l0 + 1) - row(l0))
}

/// The pixel function of layer 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// [`invert_pixel`], OKLab lightness inversion (`v006`).
    Oklab,
    /// [`crate::contrast_invert::invert_pixel`], WCAG contrast-preserving
    /// inversion (`v008`).
    Contrast,
}

/// The output of an inverted surface of colour `paper` (toe OKLab), as
/// linear RGB.
fn surface_out(layer: Layer, paper: [f64; 3], ctx: &Context, ip: &InvertParams) -> [f64; 3] {
    match layer {
        Layer::Oklab => invert_pixel(paper, paper, false, ctx, ip),
        Layer::Contrast => crate::contrast_invert::invert_pixel(
            oklab_to_linear(toe_inv(paper[0]), paper[1], paper[2]).map(clamp01),
            paper,
            paper,
            false,
            ctx,
            ip,
        ),
    }
}

/// The `v006` transform, or `v008` with [`Layer::Contrast`]; `rules`
/// adds flat shading and raised panels (`v0061`, `v0081`).
pub fn smart(p: &Planes, ctx: &Context, cache: Cache<'_>, layer: Layer, rules: Rules) -> Output {
    let c = confidence(p, cache.img, &ConfidenceParams::default());
    smart_with(p, ctx, cache, layer, rules, &c)
}

/// [`smart`] on the confidence map `c` of the image.
pub fn smart_with(
    p: &Planes,
    ctx: &Context,
    cache: Cache<'_>,
    layer: Layer,
    rules: Rules,
    c: &Confidence,
) -> Output {
    let (light_share, level) = white_level(p, ctx, None);
    let white_y = srgb_to_linear(level);
    let ctx3 = text_invert_context(ctx, white_y);
    let dp = DecideParams::default();
    let mut invert = decide(c, &dp);
    let ip = InvertParams::default();
    let (w, h) = (p.width as usize, p.height as usize);
    let (sw, sh) = (c.width, c.height);
    let n = w * h;
    let cell: Vec<usize> = {
        let idx: Vec<usize> = (0..sw * sh).collect();
        nearest(&idx, sw, sh, w, h)
    };
    let lab = cache.lab;
    let mut scratch = DimScratch::default();
    let mut dimmed = Planes::default();
    let fill = fills(c);
    loop {
        let (label, ink) = labels(c, &invert, &fill, &cell, lab, w, h);
        let mut inv = Planes::default();
        inv.reset_like(p);
        let mut weight = vec![0f32; n];
        let mut fixed = 0f64;
        for i in 0..n {
            let a = p.a[i] as f64;
            fixed += (1.0 - a) * ctx3.y_bg;
            if label[i] == NONE {
                weight[i] = a as f32;
                continue;
            }
            let k = cell[i];
            let paper = [0, 1, 2].map(|q| c.paper[q][k] as f64);
            let rgb = match layer {
                Layer::Oklab => invert_pixel(colour(lab, i), paper, ink[i], &ctx3, &ip),
                Layer::Contrast => crate::contrast_invert::invert_pixel(
                    [p.r[i], p.g[i], p.b[i]].map(f64::from),
                    colour(lab, i),
                    paper,
                    ink[i],
                    &ctx3,
                    &ip,
                ),
            };
            (inv.r[i], inv.g[i], inv.b[i]) = (rgb[0] as f32, rgb[1] as f32, rgb[2] as f32);
            fixed += a * ctx3.lum(rgb[0], rgb[1], rgb[2]);
        }
        let opt = DimOpts {
            weight: Some(&weight),
            fixed_sum: Some(fixed),
            white_y,
            channel_cap: true,
            whole_highlight: true,
        };
        let r = dim(p, &ctx3, opt, &mut scratch, &mut dimmed);
        let lum = |q: &Planes, i: usize| ctx3.lum(q.r[i] as f64, q.g[i] as f64, q.b[i] as f64);
        let (mut li, mut ld) = (vec![0f64; c.surfaces], vec![0f64; c.surfaces]);
        for i in 0..n {
            let k = cell[i];
            if label[i] != NONE && c.kind[k] == Kind::Surface {
                li[label[i] as usize] += lum(&inv, i);
                ld[label[i] as usize] += lum(&dimmed, i);
            }
        }
        let brighter: Vec<usize> = (0..c.surfaces)
            .filter(|&s| invert[s] && li[s] > ld[s])
            .collect();
        if !brighter.is_empty() {
            brighter.into_iter().for_each(|s| invert[s] = false);
            continue;
        }
        let collapsed: Vec<usize> = (0..c.surfaces)
            .filter(|&s| {
                let against: f64 = c.adjacent[s]
                    .iter()
                    .map(|&t| t as usize)
                    .filter(|&t| !invert[t])
                    .map(|t| held(&fill[s], &fill[t]))
                    .sum();
                invert[s] && against > dp.collapse * fill[s].size as f64
            })
            .collect();
        if !collapsed.is_empty() {
            collapsed.into_iter().for_each(|s| invert[s] = false);
            continue;
        }
        let mut out = dimmed;
        let mut share = 0f64;
        for i in (0..n).filter(|&i| label[i] != NONE) {
            (out.r[i], out.g[i], out.b[i]) = (inv.r[i], inv.g[i], inv.b[i]);
            share += 1.0;
        }
        let paper_at = |k: usize| [0, 1, 2].map(|q| c.paper[q][k] as f64);
        let out = if rules.on() {
            let pan = panels(c, &invert);
            let (px, shade) = pixels(&pan, c, &cell, &label, lab, w);
            let lum3 = |v: [f64; 3]| ctx3.lum(v[0], v[1], v[2]);
            let mode_out: Vec<[f64; 3]> = pan
                .mode
                .iter()
                .map(|&m| surface_out(layer, m, &ctx3, &ip))
                .collect();
            let fit = |v: [f64; 3], i: usize, shading: Option<[f64; 3]>| {
                adjust(v, px[i], shading, &pan, &mode_out, &rules, lum3)
            };
            let shading = |i: usize| {
                let (k, v) = (cell[i], colour(lab, i));
                let own = px[i] != NONE && dist(v, pan.mode[px[i] as usize]) <= 2.0 * SMOOTH;
                let near = dist(v, paper_at(k)) <= 2.0 * SMOOTH;
                (c.kind[k] == Kind::Surface || shade[i] || own || near).then_some(v)
            };
            for i in (0..n).filter(|&i| label[i] != NONE) {
                let v = [out.r[i], out.g[i], out.b[i]].map(f64::from);
                let v = fit(v, i, shading(i));
                (out.r[i], out.g[i], out.b[i]) = (v[0] as f32, v[1] as f32, v[2] as f32);
            }
            let paper_out = |i: usize| {
                let k = cell[i];
                fit(
                    surface_out(layer, paper_at(k), &ctx3, &ip),
                    i,
                    Some(paper_at(k)),
                )
            };
            unmix(p, &out, &label, c, &cell, paper_out)
        } else {
            let paper_out = |i: usize| {
                let k = cell[i];
                invert_pixel(paper_at(k), paper_at(k), false, &ctx3, &ip)
            };
            unmix(p, &out, &label, c, &cell, paper_out)
        };
        let photo = c.kind.iter().filter(|&&k| k == Kind::Photo).count();
        return Output {
            planes: out,
            cap: Some(white_y),
            gain: Some(r.gain),
            capped: Some(r.capped),
            note: Some(Note::Smart {
                surfaces: invert.iter().filter(|&&v| v).count(),
                inverted: share / n as f64,
                photo: photo as f64 / (sw * sh) as f64,
                light_share,
                level,
            }),
        };
    }
}

/// Anti-aliased pixels next to an inverted surface: a pixel that is a mix
/// (in sRGB) of the surface's local colour and a neighbour within
/// `UNMIX_RADIUS` farther from it (`UNMIX_TOLERANCE` per channel) becomes
/// the same mix of the inverted surface and that neighbour's output. Stroke
/// edges keep their weight, and a rim between inverted paper and a dimmed
/// fill lies between the two. Surface pixels of inverted surfaces, and
/// pixels with no inverted pixel near, keep `out`. `paper_out` is the
/// output of the local surface colour of an inverted full-size pixel
/// (linear RGB).
fn unmix(
    p: &Planes,
    out: &Planes,
    label: &[u32],
    c: &Confidence,
    cell: &[usize],
    paper_out: impl Fn(usize) -> [f64; 3],
) -> Planes {
    let (w, h) = (p.width as usize, p.height as usize);
    let srgb = |q: &Planes, i: usize| [q.r[i], q.g[i], q.b[i]].map(|v| linear_to_srgb(v as f64));
    let surface = |j: usize| label[j] != NONE && c.kind[cell[j]] == Kind::Surface;
    let mut res = out.clone();
    for i in 0..w * h {
        if surface(i) {
            continue;
        }
        let (x, y) = (i % w, i / w);
        let near = || {
            (y.saturating_sub(UNMIX_RADIUS)..(y + UNMIX_RADIUS + 1).min(h)).flat_map(move |ny| {
                (x.saturating_sub(UNMIX_RADIUS)..(x + UNMIX_RADIUS + 1).min(w))
                    .map(move |nx| ny * w + nx)
            })
        };
        let from = if label[i] != NONE {
            Some(i)
        } else {
            near().find(|&j| label[j] != NONE)
        };
        let Some(from) = from else {
            continue;
        };
        let paper = [0, 1, 2].map(|q| c.paper[q][cell[from]] as f64);
        let paper_in = oklab_to_linear(toe_inv(paper[0]), paper[1], paper[2]).map(linear_to_srgb);
        let paper_out = paper_out(from).map(linear_to_srgb);
        let si = srgb(p, i);
        let di: [f64; 3] = [0, 1, 2].map(|q| si[q] - paper_in[q]);
        let norm = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>();
        let mut best: Option<(usize, f64)> = None;
        let mut reach = norm(di);
        for j in near() {
            if p.a[j] < 0.5 {
                continue;
            }
            let sj = srgb(p, j);
            let dj: [f64; 3] = [0, 1, 2].map(|q| sj[q] - paper_in[q]);
            let nj = norm(dj);
            if nj <= reach {
                continue;
            }
            let f = (0..3).map(|q| di[q] * dj[q]).sum::<f64>() / nj;
            let tol = UNMIX_TOLERANCE as f64;
            if (0.0..=1.0).contains(&f) && (0..3).all(|q| (di[q] - f * dj[q]).abs() <= tol) {
                best = Some((j, f));
                reach = nj;
            }
        }
        if let Some((j, f)) = best {
            let ink = srgb(out, j);
            let v = [0, 1, 2]
                .map(|q| srgb_to_linear(paper_out[q] + f * (ink[q] - paper_out[q])) as f32);
            (res.r[i], res.g[i], res.b[i]) = (v[0], v[1], v[2]);
        }
    }
    res
}

/// A surface's area and colour, for [`COLLAPSE`].
struct Fill {
    /// Surface pixels at the mask size.
    size: usize,
    /// `keep_weight` of the chroma of its mean colour: 0 neutral, 1 strong.
    colour: f64,
    /// Its colours lie within half of [`INK_STEP`] of their mean (root mean
    /// square): one flat fill, not a texture.
    flat: bool,
    /// Mean colour of its surface pixels (toe OKLab).
    mean: [f64; 3],
}

fn fills(c: &Confidence) -> Vec<Fill> {
    let surface = |k: usize| (c.kind[k] == Kind::Surface).then(|| (k, c.owner[k] as usize));
    let at = |k: usize| [0, 1, 2].map(|q| c.paper[q][k] as f64);
    let mut size = vec![0usize; c.surfaces];
    let mut sum = vec![[0f64; 3]; c.surfaces];
    for (k, s) in (0..c.owner.len()).filter_map(surface) {
        size[s] += 1;
        let v = at(k);
        (0..3).for_each(|q| sum[s][q] += v[q]);
    }
    let mean: Vec<[f64; 3]> = (0..c.surfaces)
        .map(|s| sum[s].map(|v| v / size[s].max(1) as f64))
        .collect();
    let mut spread = vec![0f64; c.surfaces];
    for (k, s) in (0..c.owner.len()).filter_map(surface) {
        spread[s] += dist(at(k), mean[s]).powi(2);
    }
    (0..c.surfaces)
        .map(|s| Fill {
            size: size[s],
            colour: keep_weight(mean[s][1].hypot(mean[s][2])),
            flat: (spread[s] / size[s].max(1) as f64).sqrt() <= INK_STEP / 2.0,
            mean: mean[s],
        })
        .collect()
}

/// How much of dimmed surface `t` counts against inverting its neighbour
/// `s` ([`COLLAPSE`]): all of it, less its colour when it is a flat
/// coloured fill smaller than `s` and `s` is neutral (a bar on a page).
fn held(s: &Fill, t: &Fill) -> f64 {
    let figure = if t.flat && t.size < s.size {
        t.colour * (1.0 - s.colour)
    } else {
        0.0
    };
    t.size as f64 * (1.0 - figure)
}

/// Per full-size pixel: the inverted surface it belongs to (or `NONE`), and
/// whether it may take the content range. Surfaces end at real edges: next
/// to the other treatment, a pixel within half of [`INK_STEP`] of the
/// surface colour is inverted with the surface range, any other is dimmed.
/// Content within half of [`INK_STEP`] of a dimmed flat coloured fill
/// that its stroke touches is part of that drawing and dimmed with it (a
/// thin bar on the axis of wide bars); a stroke the inverted surface alone
/// surrounds (coloured text) is not.
fn labels(
    c: &Confidence,
    invert: &[bool],
    fill: &[Fill],
    cell: &[usize],
    lab: &Lab,
    w: usize,
    h: usize,
) -> (Vec<u32>, Vec<bool>) {
    let (sw, sh) = (c.width, c.height);
    let inv_cell: Vec<u32> = c
        .owner
        .iter()
        .map(|&o| {
            if o != NONE && invert[o as usize] {
                o
            } else {
                NONE
            }
        })
        .collect();
    let near = |k: usize| {
        let (x, y) = (k % sw, k / sw);
        let mut other = None;
        for yy in y.saturating_sub(1)..=(y + 1).min(sh - 1) {
            for xx in x.saturating_sub(1)..=(x + 1).min(sw - 1) {
                let j = yy * sw + xx;
                if (inv_cell[j] == NONE) != (inv_cell[k] == NONE) {
                    other = Some(j);
                }
            }
        }
        other
    };
    let band: Vec<Option<usize>> = (0..sw * sh).map(near).collect();
    let sibling = |i: usize, k: usize| {
        let v = colour(lab, i);
        keep_weight(lab.chroma(i)) > 0.0
            && c.piece[k] != NONE
            && c.touches[c.piece[k] as usize].iter().any(|&s| {
                let t = &fill[s as usize];
                !invert[s as usize] && t.flat && t.colour > 0.0 && dist(v, t.mean) <= INK_STEP / 2.0
            })
    };
    let mut label = vec![NONE; w * h];
    let mut ink = vec![false; w * h];
    for i in 0..w * h {
        let k = cell[i];
        label[i] = inv_cell[k];
        if label[i] != NONE && c.kind[k] == Kind::Content && sibling(i, k) {
            label[i] = NONE;
            continue;
        }
        let Some(j) = band[k] else {
            ink[i] = label[i] != NONE && c.ink[k];
            continue;
        };
        let (from, to) = if label[i] == NONE {
            (j, inv_cell[j])
        } else {
            (k, NONE)
        };
        let paper = [0, 1, 2].map(|q| c.paper[q][from] as f64);
        let d = dist(colour(lab, i), paper);
        if (label[i] == NONE) == (d <= INK_STEP / 2.0) {
            label[i] = to;
        }
    }
    (label, ink)
}

/// `p` at `size` (its own size when `None`), composited over white (the
/// page it was made for).
pub(crate) fn over_white(p: &Planes, img: Rgba<'_>, size: Option<(u32, u32)>) -> Planes {
    let mut small = match size {
        Some((sw, sh)) => {
            let mut s = Planes::default();
            shrink(img, sw, sh, &mut s);
            s
        }
        None => p.clone(),
    };
    for i in 0..small.len() {
        let a = small.a[i];
        small.r[i] = a * small.r[i] + 1.0 - a;
        small.g[i] = a * small.g[i] + 1.0 - a;
        small.b[i] = a * small.b[i] + 1.0 - a;
        small.a[i] = 1.0;
    }
    small
}
