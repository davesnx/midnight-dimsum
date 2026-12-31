//! `v006`, smart invert, in three layers:
//!
//! 1. [`confidence`]: per pixel, how sure it lies on a smooth surface that
//!    carries content (0..1), from the mask size and [`SCALE`] of it.
//! 2. [`invert_pixel`]: OKLab lightness inversion with separate output
//!    ranges for surfaces and content, and relative chroma.
//! 3. [`decide`] and [`smart`]: one decision per surface (with its content):
//!    inverted when its confidence is above [`INVERT`], unless inverting
//!    makes it brighter than dimming or splits a drawing ([`COLLAPSE`]).
//!    Everything else gets the v0.0.4 dim, except a plain fill that dimming
//!    would hide on the inverted surface around it: that fill is a mark on
//!    the surface and is inverted as its content ([`FILL_CONTRAST`]).
//!
//! When the layers are unsure, the result is dimmed, never a negative.

use std::cell::Cell;

use crate::bits::Bits;
use crate::color::{
    DECODE, ENCODED, Gamut, Memo, clamp01, linear_to_lab, linear_to_srgb, oklab_to_linear,
    oklab_to_linear_clipped, smoothstep, srgb_to_linear, toe_inv,
};
use crate::context::Context;
use crate::contrast_invert::Inverter;
use crate::edges::{blend, candidates, is_line, settle};
use crate::elevation::{Rules, adjust, panels, pixels};
use crate::image::{Planes, Rgba, shrink};
use crate::mask::{Lab, box_blur, dilate, erode, lab_planes, mask_size, neighbours};
use crate::pieces::{
    Bodies, Followed, bodies, follow_paper, kept_joins, one_treatment, pictures, text_lines,
};
use crate::surfaces::nearest;
use crate::transforms::{
    Cache, DimOpts, DimScratch, Exposure, NEUTRAL, Note, Output, UNMIX_RADIUS, UNMIX_TOLERANCE,
    dim, dim_output, keep_weight, text_invert_context, white_level,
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
/// `held`): it keeps its look next to the inverted page. The flat open
/// page around a closed, even, neutral panel counts only when it comes out
/// lighter than the panel by [`FILL_CONTRAST`].
pub const COLLAPSE: f64 = 0.25;
/// Least WCAG contrast ratio a dimmed plain fill (flat, [`PLAIN`], clear
/// of photo and the image border) keeps against the larger inverted
/// surface it lies on. A fill that had at least this against that surface
/// and would keep less is content of the surface instead: a dark shape on
/// an inverted page turns light, as a smaller one of its colour does. A
/// fill that meets other surfaces along more than [`COLLAPSE`] of its
/// outline is part of a drawing and stays dimmed.
pub const FILL_CONTRAST: f64 = 1.25;
/// Highest mean confidence (that it carries content) of a plain fill for
/// [`FILL_CONTRAST`]: a fill this unsure is a shape, not a panel or a
/// picture with content of its own. A neutral fill within [`INK_STEP`] of
/// black, even and bare (`Fill::even`, `Fill::bare`) is plain too, whatever
/// its confidence: ink drawn as a shape (a dot, a button), which only its
/// own edge makes look enclosed, not a textured one (hair in a drawing).
pub const PLAIN: f64 = 0.3;

/// Size of the second run of layer 1, as a share of the mask size (not a
/// threshold: where the two runs disagree, confidence is 0).
pub const SCALE: f64 = 0.75;

/// Share of a piece's outline along the surface that reaches it from which
/// the piece is a part of that surface (see [`papers`]).
const CONTACT: f64 = 1.0 / 3.0;
/// The same share for a piece at least [`GAP_WIDTH`] wide: a gap between
/// shapes that opens to the surface, not a line that starts there.
const OPENING: f64 = 1.0 / 8.0;
/// Mean width of a gap, in mask cells.
const GAP_WIDTH: f64 = 0.75;
/// Least share of the span of its rows, and of its columns, that a plain
/// shape covers: letters that cut a panel open leave less.
const SOLID: f64 = 0.9;
/// Steps out of a piece to a pixel past its soft edge.
const PAST_EDGE: usize = UNMIX_RADIUS + 2;

/// Share of an object that is dimmed from which all of it is (see `whole`).
const WHOLE: f64 = 2.0 / 3.0;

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
    /// The text line of a pixel's glyph (`u32::MAX` for none); empty when
    /// lines are not formed.
    pub line: Vec<u32>,
    /// Per text line, the surface that hosts all its pieces (`u32::MAX`
    /// when they have more than one host).
    pub line_host: Vec<u32>,
}

/// Layer 1: classifies the image (`p`, from `img`) over white at the mask
/// size and at [`SCALE`] of it; a pixel's confidence is its surface's, or 0
/// where the two sizes disagree on inverting it.
pub fn confidence(p: &Planes, img: Rgba<'_>, params: &ConfidenceParams) -> Confidence {
    let g = Ground::of(img, || p.clone(), params);
    let c = classify(&g, params, None, false);
    let conf = confidences(
        &c.kind,
        &c.owner,
        &c.surfs,
        g.w,
        params,
        f64::NEG_INFINITY,
        |j| c.ink[j],
    );
    let sure = sure_smaller(img, &g, params);
    let conf = c
        .owner
        .iter()
        .zip(sure)
        .map(|(&s, sure)| {
            let a = if s == NONE { 0.0 } else { conf[s as usize] };
            if (a > INVERT) == sure { a as f32 } else { 0.0 }
        })
        .collect();
    c.with_conf(g.w, g.h, conf)
}

/// Per pixel of `g`, whether its surface is sure at [`SCALE`] of that size.
fn sure_smaller(img: Rgba<'_>, g: &Ground, params: &ConfidenceParams) -> Vec<bool> {
    let scaled = |v: usize| ((v as f64 * params.scale).round() as u32).max(1);
    let thin = ((params.thin as f64 * params.scale).round() as usize).max(1);
    let small = shrunk(img, scaled(g.w), scaled(g.h));
    let small = Ground::new(&small, thin, params);
    if !small.hopeful() {
        return vec![false; g.w * g.h];
    }
    let (owner, conf) = judge(&small, params);
    let sure: Vec<bool> = owner
        .iter()
        .map(|&s| s != NONE && conf[s as usize] > INVERT)
        .collect();
    nearest(&sure, small.w, small.h, g.w, g.h)
}

/// Per surface of [`judge`] (`owner`, `conf`), whether layers 1 and 3 of
/// `v006` invert it: [`decide`] on [`confidence`]. The smaller size is left
/// out when no surface of `g` is sure: it makes none sure.
pub(crate) fn sure(
    img: Rgba<'_>,
    g: &Ground,
    params: &ConfidenceParams,
    owner: &[u32],
    conf: &[f64],
) -> Vec<bool> {
    let mut count = vec![(0usize, 0usize); conf.len()];
    if conf.iter().any(|&a| a > INVERT) {
        for (&s, sure) in owner.iter().zip(sure_smaller(img, g, params)) {
            if s != NONE {
                let (all, agreed) = &mut count[s as usize];
                *all += 1;
                *agreed += usize::from(sure);
            }
        }
    }
    conf.iter()
        .zip(count)
        .map(|(&a, (all, agreed))| {
            a > INVERT && agreed as f64 * f64::from(a as f32) / all as f64 > INVERT
        })
        .collect()
}

/// Whether inverting the `possible` surfaces of `c`, all or some of them,
/// makes each pixel that takes part in the comparison with the dim brighter
/// than any dim leaves it. The smooth core of a surface always takes part,
/// so the first round of [`invert_surfaces`] then drops them all, and
/// nothing is inverted.
pub(crate) fn only_brightens(
    img: Rgba<'_>,
    ctx: &Context,
    g: &Ground,
    c: &Classes,
    possible: &[bool],
) -> bool {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let most = Exposure::most(ctx) * (1.0 + 1e-6);
    let ctx3 = text_invert_context(ctx, ctx.white_y);
    let ip = InvertParams::default();
    let inverse = Inverse::new(&ctx3, &ip);
    let lit: Vec<u8> = c
        .owner
        .iter()
        .map(|&s| u8::from(s != NONE && possible[s as usize]))
        .collect();
    let near = dilate(&lit, g.w, g.h, 1);
    let span =
        |k: usize, from: usize, to: usize| (k * to).div_ceil(from)..((k + 1) * to).div_ceil(from);
    let mut known = vec![0u32; 1 << 12];
    (0..g.w * g.h)
        .filter(|&k| near[k] != 0 && c.kind[k] == Kind::Surface)
        .all(|k| {
            let (x, y) = (k % g.w, k / g.w);
            let edge = (y.saturating_sub(1)..=(y + 1).min(g.h - 1)).any(|y| {
                let row = &c.owner[y * g.w..][x.saturating_sub(1)..=(x + 1).min(g.w - 1)];
                row.iter().any(|&s| s != c.owner[k])
            });
            let paper = edge.then(|| [0, 1, 2].map(|q| f64::from(c.paper[q][k])));
            let mut certain = |i: usize| {
                let [r, g, b, _] = img.px(i);
                let key = u32::from_le_bytes([r, g, b, 1]);
                let slot = &mut known[(key.wrapping_mul(0x9e37_79b1) >> 20) as usize];
                if *slot == key && paper.is_none() {
                    return true;
                }
                let [r, g, b] = [r, g, b].map(|v| f64::from(DECODE[v as usize]));
                let lab = linear_to_lab(r, g, b).map(f64::from);
                let least = most * ctx3.lum(r, g, b);
                let brighter = |paper: [f64; 3], ink: bool| {
                    let [r, g, b] = inverse.of(lab, paper, ink).map(|v| f64::from(v as f32));
                    ctx3.lum(r, g, b) > least
                };
                let certain =
                    brighter(lab, false) && paper.is_none_or(|paper| brighter(paper, true));
                if certain {
                    *slot = key;
                }
                certain
            };
            span(y, g.h, h).all(|y| span(x, g.w, w).all(|x| certain(y * w + x)))
        })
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
    surfs: Vec<Surf>,
    paper: [Vec<f32>; 3],
    ink: Vec<bool>,
    adjacent: Vec<Vec<u32>>,
    piece: Vec<u32>,
    touches: Vec<Vec<u32>>,
    line: Vec<u32>,
    line_host: Vec<u32>,
}

impl Classes {
    pub(crate) fn surfaces(&self) -> usize {
        self.surfs.len()
    }

    /// The result of layer 1 with `conf` per pixel.
    pub(crate) fn with_conf(self, width: usize, height: usize, conf: Vec<f32>) -> Confidence {
        Confidence {
            width,
            height,
            kind: self.kind,
            owner: self.owner,
            surfaces: self.surfs.len(),
            conf,
            paper: self.paper,
            ink: self.ink,
            adjacent: self.adjacent,
            piece: self.piece,
            touches: self.touches,
            line: self.line,
            line_host: self.line_host,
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

/// [`roughness`] of all pixels.
fn all_roughness(lab: &Lab, w: usize, h: usize) -> Vec<f64> {
    let n = w * h;
    let inner = |i: usize| {
        let c = colour(lab, i);
        let mut most = 0f64;
        for step in [1, w - 1, w, w + 1] {
            let (p, q) = (colour(lab, i - step), colour(lab, i + step));
            let (mut second, mut central) = (0.0, 0.0);
            for k in 0..3 {
                let bend = p[k] + q[k] - c[k] - c[k];
                let slope = p[k] - q[k];
                second += bend * bend;
                central += slope * slope;
            }
            most = most.max(second).max(central / 4.0);
        }
        most.sqrt()
    };
    (0..n)
        .map(|i| {
            let x = i % w;
            if x == 0 || x + 1 == w || i < w || i + w >= n {
                roughness(lab, w, h, i)
            } else {
                inner(i)
            }
        })
        .collect()
}

/// One size of the image as layer 1 starts from it: its surfaces (smooth
/// components with a core) and their colour near every pixel.
pub(crate) struct Ground {
    pub(crate) w: usize,
    pub(crate) h: usize,
    lab: Lab,
    thin: usize,
    /// The surface of a smooth pixel (`u32::MAX` for any other).
    owner: Vec<u32>,
    surfs: Vec<Surf>,
    means: Vec<[f64; 3]>,
    /// Per pixel, the share of surface pixels around it, ..
    weight: Vec<f32>,
    /// .. and their mean colour times that share.
    blurred: [Vec<f32>; 3],
}

impl Ground {
    /// The image over white at the mask size. Only an image that is no larger
    /// than that needs its `planes`.
    pub(crate) fn of(
        img: Rgba<'_>,
        planes: impl FnOnce() -> Planes,
        params: &ConfidenceParams,
    ) -> Ground {
        let small = match mask_size(img.width(), img.height()) {
            Some((w, h)) => shrunk(img, w, h),
            None => over_white(planes()),
        };
        Ground::new(&small, params.thin, params)
    }

    fn new(p: &Planes, thin: usize, params: &ConfidenceParams) -> Ground {
        let (w, h) = (p.width as usize, p.height as usize);
        let mut lab = Lab::default();
        lab_planes(p, &mut lab);
        let rough = all_roughness(&lab, w, h);
        let smooth: Vec<u8> = rough
            .iter()
            .map(|&r| u8::from(r <= params.smooth))
            .collect();
        let core = erode(&smooth, w, h, (thin / 2).max(1));
        let mut owner = vec![NONE; w * h];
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
                s.area += 1;
                s.texture += 1.0 - rough[i] / params.smooth;
                let v = colour(&lab, i);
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
        Ground {
            w,
            h,
            lab,
            thin,
            owner,
            means: surfs.iter().map(Surf::mean).collect(),
            surfs,
            weight,
            blurred,
        }
    }

    /// Whether a surface can be sure. None is surer than it is smooth, and
    /// joined ones are no smoother than the smoothest of them. With a `smooth`
    /// of 0 their smoothness is NaN and does not limit them.
    pub(crate) fn hopeful(&self) -> bool {
        self.surfs
            .iter()
            .any(|s| s.texture.is_nan() || s.texture > INVERT * s.area as f64)
    }
}

/// What the pixels off the surfaces of a [`Ground`] are.
struct Pieces {
    kind: Vec<Kind>,
    /// The surface of a surface pixel, or the host of a content pixel.
    owner: Vec<u32>,
    /// Colour of the surfaces near a pixel of a piece.
    paper: [Vec<f32>; 3],
    /// How far a pixel is off its paper: 0 on it, 2 beyond half of
    /// `ink_step`, else 1.
    marks: Vec<u8>,
    /// Per piece, its host.
    hosts: Vec<u32>,
    /// Which surfaces are one (see [`find`]).
    parent: Vec<u32>,
    /// Surfaces of two colours that share content.
    pairs: Vec<(u32, u32)>,
    /// The text line of a pixel, and per line its pieces.
    line: Vec<u32>,
    line_pieces: Vec<Vec<usize>>,
}

/// The pixels off the surfaces form pieces, each on the surface it touches
/// most. The paper of a piece's pixel is the colour of the surfaces near it;
/// with none in reach of the blur, the colour of the nearest pixel (through
/// the piece) of a surface it touches within half of `ink_step` of its
/// host's colour. A piece whose marks (pixels off the local surface colour)
/// are mostly thick is photo, any other is content; surfaces of one colour
/// that a content piece touches are one surface (table cells, the inside of
/// a letter). With `refine` the stages of `crate::pieces` refine it: paper is
/// followed, and pictures in content are photo. With `lines` too, the bodies
/// of content pieces form text lines, and a picture on a line of one paper
/// is lettering, not photo (`crate::pieces::text_lines`).
fn pieces(g: &Ground, p: &ConfidenceParams, refine: bool, lines: bool) -> Pieces {
    let (lab, w, h, thin) = (&g.lab, g.w, g.h, g.thin);
    let (means, weight, blurred) = (&g.means, &g.weight, &g.blurred);
    let n = w * h;
    let mut owner = g.owner.clone();
    let followed = if refine {
        follow_paper(lab, &owner, w, 2.0 * p.smooth)
    } else {
        Followed::default()
    };
    for &(i, s) in &followed.pixels {
        owner[i] = s;
    }
    let mut kind: Vec<Kind> = owner
        .iter()
        .map(|&o| {
            if o == NONE {
                Kind::Photo
            } else {
                Kind::Surface
            }
        })
        .collect();
    let mut paper = [lab.l.clone(), lab.a.clone(), lab.b.clone()];
    let mut nearest = vec![NONE; n];

    let mut marks = vec![0u8; n];
    let mut pieces: Vec<(Vec<usize>, u32)> = Vec::new();
    let mut votes = vec![0usize; means.len()];
    crate::transforms::components(
        w,
        n,
        |i| owner[i] == NONE,
        |piece| {
            let mut voted: Vec<u32> = Vec::new();
            for &i in piece {
                for (inside, j) in neighbours(i, w, n) {
                    if inside && owner[j] != NONE {
                        if votes[owner[j] as usize] == 0 {
                            voted.push(owner[j]);
                        }
                        votes[owner[j] as usize] += 1;
                    }
                }
            }
            let host = voted
                .iter()
                .copied()
                .max_by_key(|&s| (votes[s as usize], std::cmp::Reverse(s)))
                .unwrap_or(NONE);
            voted.iter().for_each(|&s| votes[s as usize] = 0);
            let in_reach = |i: usize| weight[i] > 0.01;
            let mut queue = std::collections::VecDeque::new();
            if host != NONE && !piece.iter().all(|&i| in_reach(i)) {
                let mean = means[host as usize];
                let family = |s: u32| dist(means[s as usize], mean) <= p.ink_step / 2.0;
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
                let local = if in_reach(i) {
                    [0, 1, 2].map(|k| blurred[k][i] / weight[i])
                } else if nearest[i] != NONE {
                    let j = nearest[i] as usize;
                    [lab.l[j], lab.a[j], lab.b[j]]
                } else if host != NONE {
                    means[host as usize].map(|v| v as f32)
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
    let mut parent: Vec<u32> = (0..means.len() as u32).collect();
    for &(a, b) in &followed.met {
        if dist(means[a as usize], means[b as usize]) <= p.ink_step / 2.0 {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            parent[rb as usize] = ra;
        }
    }
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let content: Vec<bool> = pieces
        .iter()
        .map(|(piece, host)| {
            let nm = piece.iter().filter(|&&i| marks[i] != 0).count();
            let strong = piece.iter().filter(|&&i| marks[i] == 2).count();
            let nt = piece.iter().filter(|&&i| thick[i] != 0).count();
            *host != NONE && !(strong > 0 && nt as f64 >= p.thick_share * nm as f64)
        })
        .collect();
    let marked = |piece: &[usize]| -> Vec<usize> {
        piece.iter().copied().filter(|&i| marks[i] != 0).collect()
    };
    let mut found: Vec<Option<Bodies>> = pieces
        .iter()
        .zip(&content)
        .map(|((piece, _), &c)| {
            (c && refine && piece.iter().any(|&i| marks[i] == 2)).then(|| {
                let dark = 2.0 * p.ink_step;
                bodies(lab, &paper, piece, &marked(piece), w, dark, lines)
            })
        })
        .collect();
    let (line, line_pieces) = if lines {
        let mut photo = vec![false; n];
        let mut one_paper = vec![NONE; pieces.len()];
        for (k, (piece, host)) in pieces.iter().enumerate() {
            if !content[k] {
                piece.iter().for_each(|&i| photo[i] = true);
                continue;
            }
            let mean = means[*host as usize];
            let other = piece.iter().any(|&i| {
                neighbours(i, w, n).into_iter().any(|(inside, j)| {
                    inside
                        && owner[j] != NONE
                        && dist(means[owner[j] as usize], mean) > p.ink_step / 2.0
                })
            });
            if !other {
                one_paper[k] = find(&mut parent, *host);
            }
        }
        let mut of_piece = vec![NONE; n];
        for (k, (piece, _)) in pieces.iter().enumerate() {
            piece.iter().for_each(|&i| of_piece[i] = k as u32);
        }
        text_lines(&mut found, &of_piece, &one_paper, photo, w, h)
    } else {
        (Vec::new(), Vec::new())
    };
    for (k, (piece, host)) in pieces.iter().enumerate() {
        if !content[k] {
            continue;
        }
        let photo = match &found[k] {
            Some(b) => pictures(b, piece, &marked(piece), w),
            None => Vec::new(),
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
                if dist(means[a as usize], means[b as usize]) > p.ink_step / 2.0 {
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
    Pieces {
        kind,
        owner,
        paper,
        marks,
        hosts: pieces.iter().map(|&(_, host)| host).collect(),
        parent,
        pairs,
        line,
        line_pieces,
    }
}

impl Pieces {
    /// Gives each content pixel to the surface around it ([`surrounding`])
    /// and makes one of the surfaces that are one. Returns those, and the
    /// new id of each surface of `g`. `near` takes each content pixel and the
    /// surface pixels whose mean is its surface's colour there.
    fn join(
        &mut self,
        g: &Ground,
        p: &ConfidenceParams,
        mut near: impl FnMut(usize, &[u32]),
    ) -> (Vec<Surf>, Vec<u32>) {
        let mut surfs = g.surfs.clone();
        let (kind, reach) = (&self.kind, 3 * g.thin);
        surrounding(
            &g.lab,
            kind,
            &mut self.owner,
            g.w,
            p.smooth,
            reach,
            |i, o, through| {
                near(i, through);
                surfs[o as usize].content += 1;
                surfs[o as usize].marks += usize::from(self.marks[i] == 2);
            },
        );
        let mut id = vec![NONE; surfs.len()];
        let mut joined: Vec<Surf> = Vec::new();
        for s in 0..surfs.len() as u32 {
            let r = find(&mut self.parent, s) as usize;
            if id[r] == NONE {
                id[r] = joined.len() as u32;
                joined.push(Surf::default());
            }
            id[s as usize] = id[r];
            joined[id[r] as usize].add(&surfs[s as usize]);
        }
        for o in self.owner.iter_mut().filter(|o| **o != NONE) {
            *o = id[*o as usize];
        }
        (joined, id)
    }

    /// Whether the surface pixels around `i` all have the colour of its
    /// paper.
    fn on_one_paper(&self, g: &Ground, p: &ConfidenceParams, i: usize) -> bool {
        let (x, y) = (i % g.w, i / g.w);
        let paper = [0, 1, 2].map(|q| self.paper[q][i] as f64);
        let fits = |j: usize| {
            self.kind[j] != Kind::Surface || dist(colour(&g.lab, j), paper) <= p.ink_step / 2.0
        };
        (y.saturating_sub(g.thin)..=(y + g.thin).min(g.h - 1)).all(|y| {
            (x.saturating_sub(g.thin)..=(x + g.thin).min(g.w - 1)).all(|x| fits(y * g.w + x))
        })
    }
}

/// Per surface, how sure it is to carry content (0..1): as sure as it is
/// open, smooth, marked and enclosed by its own `ink`. One that cannot be as
/// sure as `least` has 0.
fn confidences(
    kind: &[Kind],
    owner: &[u32],
    surfs: &[Surf],
    w: usize,
    p: &ConfidenceParams,
    least: f64,
    ink: impl Fn(usize) -> bool,
) -> Vec<f64> {
    let n = kind.len();
    let most: Vec<f64> = surfs
        .iter()
        .map(|s| {
            let whole = (s.area + s.content) as f64;
            let open = (s.area as f64 / whole / p.open).min(1.0);
            let texture = open.min(s.texture / s.area as f64);
            let share = s.marks as f64 / whole;
            texture.min(smoothstep(share / p.content_min))
        })
        .collect();
    let mut contacts = vec![(0usize, 0usize); surfs.len()];
    for i in (0..n).filter(|&i| kind[i] == Kind::Surface) {
        let s = owner[i];
        if most[s as usize] < least {
            continue;
        }
        for (inside, j) in neighbours(i, w, n) {
            if inside && kind[j] != Kind::Surface {
                let (all, inked) = &mut contacts[s as usize];
                *all += 1;
                *inked += usize::from(owner[j] == s && ink(j));
            }
        }
    }
    most.iter()
        .zip(contacts)
        .map(|(&most, (all, inked))| match all {
            _ if most < least => 0.0,
            0 => most.min(1.0),
            _ => most.min(inked as f64 / all as f64),
        })
        .collect()
}

/// The surface of each pixel as [`classify`] finds it without `before`, and
/// per surface its confidence, 0 where that is certain to be below
/// [`INVERT`].
pub(crate) fn judge(g: &Ground, p: &ConfidenceParams) -> (Vec<u32>, Vec<f64>) {
    let mut s = pieces(g, p, false, false);
    let (surfs, _) = s.join(g, p, |_, _| {});
    let ink = |j: usize| s.kind[j] == Kind::Content && s.on_one_paper(g, p, j);
    let conf = confidences(&s.kind, &s.owner, &surfs, g.w, p, INVERT, ink);
    (s.owner, conf)
}

/// The share of the image that is photo.
pub(crate) fn photo_share(kind: &[Kind]) -> f64 {
    kind.iter().filter(|&&k| k == Kind::Photo).count() as f64 / kind.len() as f64
}

/// The kinds that [`classify`] gives with `before`. They do not depend on it.
pub(crate) fn kinds(g: &Ground, p: &ConfidenceParams, lines: bool) -> Vec<Kind> {
    pieces(g, p, true, lines).kind
}

/// Layer 1 at the size of `g`: its pieces ([`pieces`]) and the strokes in
/// them. With `before`, the surface of each pixel as this layer finds it
/// without, the pieces are refined, and what is one surface there is not
/// split.
pub(crate) fn classify(
    g: &Ground,
    p: &ConfidenceParams,
    before: Option<&[u32]>,
    lines: bool,
) -> Classes {
    let (lab, w, h) = (&g.lab, g.w, g.h);
    let n = w * h;
    let mut s = pieces(g, p, before.is_some(), lines);
    if let Some(before) = before {
        for (a, c) in kept_joins(&s.kind, &s.owner, before, w) {
            let (ra, rc) = (find(&mut s.parent, a), find(&mut s.parent, c));
            s.parent[rc as usize] = ra;
        }
    }
    let mut own_paper = s.paper.clone();
    let (surfs, id) = s.join(g, p, |i, near| {
        for (own, lab) in own_paper.iter_mut().zip([&lab.l, &lab.a, &lab.b]) {
            if !near.is_empty() {
                let sum: f64 = near.iter().map(|&j| lab[j as usize] as f64).sum();
                own[i] = (sum / near.len() as f64) as f32;
            }
        }
    });
    let stroke: Vec<bool> = (0..n)
        .map(|i| {
            let local = [0, 1, 2].map(|q| own_paper[q][i] as f64);
            s.kind[i] == Kind::Content && dist(colour(lab, i), local) > 2.0 * p.smooth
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
                    let o = s.owner[if inside { j } else { i }];
                    if inside && !stroke[j] && o != NONE && !touched.contains(&o) {
                        touched.push(o);
                    }
                }
            }
            touched.sort_unstable();
            touches.push(touched);
        },
    );
    let line_host = s
        .line_pieces
        .iter()
        .map(|of| {
            let host = |k: &usize| match s.hosts[*k] {
                NONE => NONE,
                s => id[s as usize],
            };
            let first = host(&of[0]);
            if of.iter().all(|k| host(k) == first) {
                first
            } else {
                NONE
            }
        })
        .collect();
    let mut adjacent: Vec<Vec<u32>> = vec![Vec::new(); surfs.len()];
    for &(a, b) in &s.pairs {
        let (a, b) = (id[a as usize], id[b as usize]);
        if a != b && !adjacent[a as usize].contains(&b) {
            adjacent[a as usize].push(b);
            adjacent[b as usize].push(a);
        }
    }
    let surface: Vec<u8> = s
        .kind
        .iter()
        .map(|&k| u8::from(k == Kind::Surface))
        .collect();
    let beside = dilate(&surface, w, h, g.thin);
    let ink = (0..n)
        .map(|i| s.kind[i] == Kind::Content && (beside[i] == 0 || s.on_one_paper(g, p, i)))
        .collect();
    Classes {
        kind: s.kind,
        owner: s.owner,
        surfs,
        paper: own_paper,
        ink,
        adjacent,
        piece: piece_of,
        touches,
        line: s.line,
        line_host,
    }
}

/// Gives each content pixel (whose `owner` is its piece's host) to the
/// surface that surrounds it. Each surface first takes the content pixels of
/// its own colour (within `2 * smooth` of the surface pixel they grow from):
/// the fill around a label inside a bar. Any other content pixel belongs to
/// the surface met most often looking left, right, up and down within `reach`
/// (the nearest on a tie; its host when none is met). `found` takes each
/// content pixel, its surface and the pixels of that surface it was met
/// through, whose mean is the surface's colour there.
fn surrounding(
    lab: &Lab,
    kind: &[Kind],
    owner: &mut [u32],
    w: usize,
    smooth: f64,
    reach: usize,
    mut found: impl FnMut(usize, u32, &[u32]),
) {
    let n = owner.len();
    let mut seed = vec![NONE; n];
    let mut queue = std::collections::VecDeque::new();
    for i in (0..n).filter(|&i| kind[i] == Kind::Surface) {
        seed[i] = i as u32;
        let mut beside = neighbours(i, w, n).into_iter();
        if beside.any(|(inside, j)| inside && kind[j] == Kind::Content) {
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let from = colour(lab, seed[i] as usize);
        for (inside, j) in neighbours(i, w, n) {
            if inside
                && kind[j] == Kind::Content
                && seed[j] == NONE
                && dist(colour(lab, j), from) <= 2.0 * smooth
            {
                seed[j] = seed[i];
                queue.push_back(j);
            }
        }
    }
    for i in (0..n).filter(|&i| kind[i] == Kind::Content) {
        if seed[i] != NONE {
            owner[i] = owner[seed[i] as usize];
            found(i, owner[i], &[seed[i]]);
            continue;
        }
        let (x, y, step) = (i % w, i / w, w as isize);
        let rays = [(x, -1), (w - 1 - x, 1), (y, -step), ((n - 1 - i) / w, step)];
        let met = rays.map(|(room, step)| {
            let at = |far: usize| i.wrapping_add_signed(step * far as isize);
            let far = (1..=room.min(reach)).find(|&far| seed[at(far)] != NONE)?;
            Some((owner[seed[at(far)] as usize], far, at(far)))
        });
        let hits = || met.iter().flatten();
        let same = |o: u32| hits().filter(move |hit| hit.0 == o);
        let best = hits().max_by_key(|&&(o, far, j)| (same(o).count(), std::cmp::Reverse(far), j));
        let mut through = [NONE; 4];
        if let Some(&(o, ..)) = best {
            owner[i] = o;
            (through.iter_mut().zip(same(o))).for_each(|(to, hit)| *to = seed[hit.2]);
        }
        let count = through.iter().filter(|&&j| j != NONE).count();
        found(i, owner[i], &through[..count]);
    }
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
    invert_by(lab, ink_share(lab, paper, ink, p), ctx, p)
}

/// How much of the content range a pixel takes.
fn ink_share(lab: [f64; 3], paper: [f64; 3], ink: bool, p: &InvertParams) -> f64 {
    if ink {
        smoothstep(dist(lab, paper) / p.ink_step)
    } else {
        0.0
    }
}

/// [`invert_pixel`] of a pixel that takes the share `w` of the content range.
fn invert_by(lab: [f64; 3], w: f64, ctx: &Context, p: &InvertParams) -> [f64; 3] {
    let [l, a, b] = lab;
    let [bg_l, bg_a, bg_b] = ctx.bg_lab;
    let [tx_l, tx_a, tx_b] = ctx.text_lab;
    let range = tx_l - bg_l;
    let plain = 1.0 - l;
    let surface = plain.min(p.surface_top);
    let content = plain.max(p.content_floor);
    let t = clamp01(surface + w * (content - surface));
    let lr = bg_l + t * range;
    let c = a.hypot(b);
    let own = smoothstep((c - 2.0 * NEUTRAL) / (4.0 * NEUTRAL));
    let k = if own > 0.0 {
        own * Gamut::of(toe_inv(l), a, b).gain(toe_inv(lr))
    } else {
        0.0
    };
    let a2 = k * a + (1.0 - t) * bg_a + t * tx_a;
    let b2 = k * b + (1.0 - t) * bg_b + t * tx_b;
    oklab_to_linear_clipped(toe_inv(clamp01(lr)), a2, b2)
}

/// [`invert_pixel`] that remembers its results.
struct Inverse<'a> {
    ctx: &'a Context,
    p: &'a InvertParams,
    known: Vec<Cell<([u64; 4], [f64; 3])>>,
}

impl<'a> Inverse<'a> {
    fn new(ctx: &'a Context, p: &'a InvertParams) -> Self {
        let known = vec![Cell::new(([u64::MAX; 4], [0.0; 3])); 1 << 12];
        Inverse { ctx, p, known }
    }

    fn of(&self, lab: [f64; 3], paper: [f64; 3], ink: bool) -> [f64; 3] {
        let w = ink_share(lab, paper, ink, self.p);
        let key = [lab[0], lab[1], lab[2], w].map(f64::to_bits);
        let mix = |h: u64, k: &u64| (h.rotate_left(5) ^ k).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let slot = &self.known[(key.iter().fold(0, mix) >> 52) as usize];
        let (known, rgb) = slot.get();
        if known == key {
            return rgb;
        }
        let rgb = invert_by(lab, w, self.ctx, self.p);
        slot.set((key, rgb));
        rgb
    }
}

/// The pixel function of layer 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// [`invert_pixel`], OKLab lightness inversion (`v006`).
    Oklab,
    /// [`crate::contrast_invert::invert_pixel`], WCAG contrast-preserving
    /// inversion (`v008`).
    Contrast,
    /// [`crate::css_invert::invert_pixel`], CSS `invert(1)
    /// hue-rotate(180deg)` (`v009`).
    Css,
}

/// The output of an inverted surface of colour `paper` (toe OKLab), as
/// linear RGB.
fn surface_out(
    layer: Layer,
    inverter: &Inverter,
    paper: [f64; 3],
    ctx: &Context,
    ip: &InvertParams,
) -> [f64; 3] {
    match layer {
        Layer::Oklab => invert_pixel(paper, paper, false, ctx, ip),
        Layer::Contrast => inverter.pixel(
            oklab_to_linear(toe_inv(paper[0]), paper[1], paper[2]).map(clamp01),
            paper,
            paper,
            false,
        ),
        Layer::Css => crate::css_invert::surface_pixel(paper, ctx, ip),
    }
}

/// The `v006` transform, or `v008` with [`Layer::Contrast`] and `v009`
/// with [`Layer::Css`]; `rules`
/// adds flat shading and raised panels (`v0061`, `v0081`).
pub fn smart(p: &Planes, ctx: &Context, cache: Cache<'_>, layer: Layer, rules: Rules) -> Output {
    let c = confidence(p, cache.img, &ConfidenceParams::default());
    smart_with(p, ctx, cache, layer, rules, &c)
}

/// The output when no surface is inverted; `photo` is the share of the image
/// that is photo.
pub(crate) fn dim_whole(p: &Planes, ctx: &Context, photo: f64) -> Output {
    let (light_share, level) = white_level(p, ctx, None);
    let white_y = srgb_to_linear(level);
    let opt = DimOpts {
        weight: None,
        fixed_sum: None,
        white_y,
        channel_cap: true,
        whole_highlight: true,
    };
    let mut out = dim_output(p, &text_invert_context(ctx, white_y), opt);
    out.note = Some(Note::Smart {
        surfaces: 0,
        inverted: 0.0,
        photo,
        light_share,
        level,
    });
    out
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
    invert_surfaces(p, ctx, cache, layer, rules, c)
        .unwrap_or_else(|| dim_whole(p, ctx, photo_share(&c.kind)))
}

/// [`smart_with`], or `None` when no surface is inverted in the end.
pub(crate) fn invert_surfaces(
    p: &Planes,
    ctx: &Context,
    cache: Cache<'_>,
    layer: Layer,
    rules: Rules,
    c: &Confidence,
) -> Option<Output> {
    let (light_share, level) = white_level(p, ctx, None);
    let white_y = srgb_to_linear(level);
    let ctx3 = text_invert_context(ctx, white_y);
    let dp = DecideParams::default();
    let decided = decide(c, &dp);
    let mut invert = decided.clone();
    let ip = InvertParams::default();
    let (w, h) = (p.width as usize, p.height as usize);
    let (sw, sh) = (c.width, c.height);
    let n = w * h;
    let cell: Vec<usize> = {
        let idx: Vec<usize> = (0..sw * sh).collect();
        nearest(&idx, sw, sh, w, h)
    };
    let lab = cache.lab;
    let inverter = Inverter::new(ctx3, ip);
    let inverse = Inverse::new(&ctx3, &ip);
    let surface_out = |paper: [f64; 3]| match layer {
        Layer::Oklab => inverse.of(paper, paper, false),
        _ => surface_out(layer, &inverter, paper, &ctx3, &ip),
    };
    let inverted = |i: usize, paper: [f64; 3], ink: bool| {
        let rgb = [p.r[i], p.g[i], p.b[i]].map(f64::from);
        let v = colour(lab, i);
        match layer {
            Layer::Oklab => inverse.of(v, paper, ink),
            Layer::Contrast => inverter.pixel(rgb, v, paper, ink),
            Layer::Css => crate::css_invert::invert_pixel(rgb, v, paper, ink, &ctx3, &ip),
        }
    };
    let mut scratch = DimScratch::default();
    let mut dimmed = Planes::default();
    let mut inv = Planes::default();
    inv.reset_like(p);
    let mut weight = vec![0f32; n];
    let fill = fills(c);
    let mut host = vec![NONE; c.surfaces];
    let mut absorbed = None;
    let mut rim = None;
    loop {
        if !invert.contains(&true) {
            return None;
        }
        let eff = absorbed.as_ref().unwrap_or(c);
        let (mut label, mut ink) = labels(eff, &invert, &fill, &cell, lab, w, h, rules);
        let mut fixed = 0f64;
        let mut plain = None;
        for i in 0..n {
            let a = p.a[i] as f64;
            if a != 1.0 {
                fixed += (1.0 - a) * ctx3.y_bg;
            }
            if label[i] == NONE {
                weight[i] = p.a[i];
                continue;
            }
            weight[i] = 0.0;
            let v = [lab.l[i], lab.a[i], lab.b[i]].map(f32::to_bits);
            let rgb = match plain {
                Some((u, rgb)) if u == v && !ink[i] => rgb,
                _ => inverted(i, paper_at(eff, cell[i]), ink[i]),
            };
            if !ink[i] && layer == Layer::Oklab {
                plain = Some((v, rgb));
            }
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
        let mut shown = vec![(0f64, 0usize); c.surfaces];
        for i in 0..n {
            let k = cell[i];
            if eff.kind[k] != Kind::Surface {
                continue;
            }
            let o = &mut shown[eff.owner[k] as usize];
            if label[i] != NONE {
                li[label[i] as usize] += lum(&inv, i);
                ld[label[i] as usize] += lum(&dimmed, i);
                o.0 += lum(&inv, i);
            } else {
                o.0 += lum(&dimmed, i);
            }
            o.1 += 1;
        }
        let brighter: Vec<usize> = (0..c.surfaces)
            .filter(|&s| invert[s] && li[s] > ld[s])
            .collect();
        if !brighter.is_empty() {
            brighter.into_iter().for_each(|s| invert[s] = false);
            continue;
        }
        let shown: Vec<f64> = shown.iter().map(|&(v, k)| v / k.max(1) as f64).collect();
        let panel = |s: usize, t: usize| {
            let sibling = |u: usize| {
                u != s
                    && invert[u]
                    && !fill[u].open
                    && fill[u].even
                    && dist(fill[u].mean, fill[s].mean) <= INK_STEP / 2.0
            };
            let smaller = fill[s].size < fill[t].size;
            !fill[s].open || smaller && eff.adjacent[t].iter().any(|&u| sibling(u as usize))
        };
        let collapsed: Vec<usize> = (0..c.surfaces)
            .filter(|&s| {
                let against: f64 = eff.adjacent[s]
                    .iter()
                    .map(|&t| t as usize)
                    .filter(|&t| !invert[t])
                    .map(|t| held(&fill[s], &fill[t], panel(s, t), shown[s], shown[t]))
                    .sum();
                invert[s] && against > dp.collapse * fill[s].size as f64
            })
            .collect();
        if !collapsed.is_empty() {
            collapsed.into_iter().for_each(|s| invert[s] = false);
            continue;
        }
        let lum_of = |v: [f64; 3]| {
            let rgb = oklab_to_linear(toe_inv(v[0]), v[1], v[2]).map(clamp01);
            ctx3.lum(rgb[0], rgb[1], rgb[2])
        };
        let rims = rim.get_or_insert_with(|| rims(c));
        let lost = |t: usize, s: usize| {
            let (a, b) = (fill[t].mean, fill[s].mean);
            contrast(shown[t], shown[s]) < FILL_CONTRAST
                && contrast(lum_of(a), lum_of(b)) >= FILL_CONTRAST
        };
        let next = hosts(rims, &invert, &fill, &host, lost);
        if next != host {
            host = next;
            absorbed = Some(absorb(c, &host, &fill));
            invert.clone_from(&decided);
            continue;
        }
        for i in one_treatment(
            eff,
            &invert,
            &cell,
            lab,
            w,
            (&mut label, &mut ink),
            rules.joint,
        ) {
            let rgb = inverted(i, paper_at(eff, cell[i]), ink[i]);
            (inv.r[i], inv.g[i], inv.b[i]) = (rgb[0] as f32, rgb[1] as f32, rgb[2] as f32);
        }
        let papers = papers(eff, &label, &cell, lab, w);
        let paper_of = |i: usize| paper_at(eff, papers[i]);
        let dims = |i: usize, s: u32| {
            let like = |&t: &u32| {
                let t = &fill[t as usize];
                t.flat && !t.open && dist(t.mean, colour(lab, i)) <= INK_STEP / 2.0
            };
            let [r, g, b] = surface_out(paper_of(i));
            contrast(lum(&dimmed, i), ctx3.lum(r, g, b)) >= FILL_CONTRAST
                && eff.adjacent[s as usize]
                    .iter()
                    .any(|t| !invert[*t as usize] && like(t))
        };
        let fills = flat_shapes(eff, &mut label, &cell, &papers, lab, w, dims);
        if rules.joint {
            let mut seen = vec![NONE; n];
            let dark = |i: usize| {
                cache.img.data()[4 * i + 3] >= 128 && dist(colour(lab, i), [0.0; 3]) <= INK_STEP
            };
            for i in 0..n {
                if seen[i] != NONE || label[i] == NONE || !dark(i) {
                    continue;
                }
                let tip = flood(i, i as u32, &mut seen, w, |j| label[j] != NONE && dark(j));
                let solid = |&a: &usize| {
                    [(1, 0), (0, 1), (1, 1)]
                        .into_iter()
                        .all(|side| along(a, side, 1, w, n).is_some_and(|b| seen[b] == i as u32))
                };
                if tip.len() > PAST_EDGE * PAST_EDGE || tip.iter().any(solid) {
                    continue;
                }
                let joins = |&a: &usize| {
                    neighbours(a, w, n)
                        .into_iter()
                        .any(|(inside, b)| inside && label[b] == NONE && dark(b))
                };
                let continues = |&a: &usize| {
                    [(1, 1), (1, -1), (-1, 1), (-1, -1)]
                        .into_iter()
                        .filter_map(|side| along(a, side, 1, w, n))
                        .any(|b| seen[b] != i as u32 && label[b] != NONE && dark(b))
                };
                if tip.iter().any(joins) && !tip.iter().any(continues) {
                    tip.into_iter().for_each(|a| label[a] = NONE);
                }
            }
        }
        let mut out = dimmed;
        let mut share = 0f64;
        for i in (0..n).filter(|&i| label[i] != NONE) {
            (out.r[i], out.g[i], out.b[i]) = (inv.r[i], inv.g[i], inv.b[i]);
            if papers[i] != cell[i] || fills[i] {
                let v = inverted(i, paper_of(i), ink[i] && !fills[i]);
                (out.r[i], out.g[i], out.b[i]) = (v[0] as f32, v[1] as f32, v[2] as f32);
            }
            share += 1.0;
        }
        if rules.on() {
            let pan = panels(eff, &invert);
            let (px, shade) = pixels(&pan, eff, &cell, &label, lab, w);
            let lum3 = |v: [f64; 3]| ctx3.lum(v[0], v[1], v[2]);
            let mode_out: Vec<[f64; 3]> = pan.mode.iter().map(|&m| surface_out(m)).collect();
            let fit = |v: [f64; 3], i: usize, shading: Option<[f64; 3]>| {
                adjust(v, px[i], shading, &pan, &mode_out, &rules, lum3)
            };
            let shading = |i: usize| {
                let (k, v) = (cell[i], colour(lab, i));
                let own = px[i] != NONE && dist(v, pan.mode[px[i] as usize]) <= 2.0 * SMOOTH;
                let near = dist(v, paper_of(i)) <= 2.0 * SMOOTH;
                (eff.kind[k] == Kind::Surface || shade[i] || own || near).then_some(v)
            };
            for i in (0..n).filter(|&i| label[i] != NONE) {
                let v = [out.r[i], out.g[i], out.b[i]].map(f64::from);
                let v = fit(v, i, shading(i));
                (out.r[i], out.g[i], out.b[i]) = (v[0] as f32, v[1] as f32, v[2] as f32);
            }
            let paper_out = |i: usize| fit(surface_out(paper_of(i)), i, Some(paper_of(i)));
            unmix(cache.img, &mut out, &label, eff, &cell, &papers, paper_out);
        } else {
            let paper_out = |i: usize| surface_out(paper_of(i));
            unmix(cache.img, &mut out, &label, eff, &cell, &papers, paper_out);
        }
        if rules.two_sided {
            blend(cache.img, lab, &mut out, &label, rules.joint);
        }
        return Some(Output {
            planes: out,
            cap: Some(white_y),
            gain: Some(r.gain),
            capped: Some(r.capped),
            note: Some(Note::Smart {
                surfaces: invert.iter().filter(|&&v| v).count(),
                inverted: share / n as f64,
                photo: photo_share(&c.kind),
                light_share,
                level,
            }),
        });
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
    img: Rgba<'_>,
    out: &mut Planes,
    label: &[u32],
    c: &Confidence,
    cell: &[usize],
    papers: &[usize],
    paper_out: impl Fn(usize) -> [f64; 3],
) {
    let (w, h) = (out.width as usize, out.height as usize);
    let encoded = &*ENCODED;
    let srgb = |i: usize| [0, 1, 2].map(|q| encoded[img.px(i)[q] as usize]);
    let (encode, decode) = (Memo::new(linear_to_srgb), Memo::new(srgb_to_linear));
    let surface = |j: usize| label[j] != NONE && c.kind[cell[j]] == Kind::Surface;
    let mut mixes: Vec<(usize, [f32; 3])> = Vec::new();
    let (mut last, mut paper_in) = ([f64::NAN; 3], [0f64; 3]);
    for i in candidates(img, label, UNMIX_RADIUS, 1).each() {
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
        let paper = paper_at(c, papers[from]);
        if last != paper {
            last = paper;
            paper_in = oklab_to_linear(toe_inv(paper[0]), paper[1], paper[2]).map(|v| encode.of(v));
        }
        let si = srgb(i);
        let di: [f64; 3] = [0, 1, 2].map(|q| si[q] - paper_in[q]);
        let norm = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>();
        let mut best: Option<(usize, f64)> = None;
        let mut reach = norm(di);
        for j in near() {
            if img.px(j)[3] < 128 || img.px(j) == img.px(i) {
                continue;
            }
            let sj = srgb(j);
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
            let paper_out = paper_out(from).map(|v| encode.of(v));
            let ink = [out.r[j], out.g[j], out.b[j]].map(|v| encode.of(v as f64));
            let mix =
                [0, 1, 2].map(|q| decode.of(paper_out[q] + f * (ink[q] - paper_out[q])) as f32);
            mixes.push((i, mix));
        }
    }
    for (i, [r, g, b]) in mixes {
        (out.r[i], out.g[i], out.b[i]) = (r, g, b);
    }
}

/// A surface's area and colour, for [`COLLAPSE`] and [`FILL_CONTRAST`].
struct Fill {
    /// Surface pixels at the mask size.
    size: usize,
    /// `keep_weight` of the chroma of its mean colour: 0 neutral, 1 strong.
    colour: f64,
    /// Its colours lie within half of [`INK_STEP`] of their mean (root mean
    /// square): one flat fill, not a texture.
    flat: bool,
    /// Its colours lie within [`SMOOTH`] of their mean (root mean square):
    /// even paper, not the soft light on the backdrop of a photo.
    even: bool,
    /// Its surface pixels are at least [`OPEN`] of its pixels, content
    /// included but not the content along its outline (not
    /// [`Confidence::ink`]), whose share grows as the fill gets smaller: it
    /// carries little content of its own.
    bare: bool,
    /// Mean colour of its surface pixels (toe OKLab).
    mean: [f64; 3],
    /// Some of its surface pixels touch photo or the image border: it is
    /// not a shape drawn on the surfaces around it.
    open: bool,
    /// Mean confidence of its pixels, content included.
    conf: f64,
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
    let mut open = vec![false; c.surfaces];
    let n = c.owner.len();
    let mut conf = vec![(0f64, 0usize); c.surfaces];
    let mut inner = vec![0usize; c.surfaces];
    for k in (0..n).filter(|&k| c.owner[k] != NONE) {
        let o = &mut conf[c.owner[k] as usize];
        (o.0, o.1) = (o.0 + c.conf[k] as f64, o.1 + 1);
        inner[c.owner[k] as usize] += usize::from(c.kind[k] == Kind::Content && c.ink[k]);
    }
    for (k, s) in (0..n).filter_map(surface) {
        spread[s] += dist(at(k), mean[s]).powi(2);
        open[s] |= neighbours(k, c.width, n)
            .into_iter()
            .any(|(inside, j)| !inside || c.kind[j] == Kind::Photo);
    }
    (0..c.surfaces)
        .map(|s| Fill {
            size: size[s],
            colour: keep_weight(mean[s][1].hypot(mean[s][2])),
            flat: (spread[s] / size[s].max(1) as f64).sqrt() <= INK_STEP / 2.0,
            even: (spread[s] / size[s].max(1) as f64).sqrt() <= SMOOTH,
            bare: size[s] as f64 >= OPEN * (size[s] + inner[s]) as f64,
            mean: mean[s],
            open: open[s],
            conf: conf[s].0 / conf[s].1.max(1) as f64,
        })
        .collect()
}

/// Surface outlines at the mask size: per surface, the pixels off surfaces
/// within [`THIN`] of it (its rim); per such pixel, the surfaces within
/// [`THIN`] of it (`near`, from `start`).
struct Rims {
    rim: Vec<Vec<u32>>,
    start: Vec<usize>,
    near: Vec<u32>,
}

impl Rims {
    fn near(&self, k: u32) -> &[u32] {
        &self.near[self.start[k as usize]..self.start[k as usize + 1]]
    }
}

fn rims(c: &Confidence) -> Rims {
    let (w, h) = (c.width, c.height);
    let mut rim = vec![Vec::new(); c.surfaces];
    let (mut start, mut near) = (vec![0usize; w * h + 1], Vec::new());
    for k in 0..w * h {
        if c.kind[k] != Kind::Surface {
            let (x, y) = (k % w, k / w);
            let from = near.len();
            for yy in y.saturating_sub(THIN)..(y + THIN + 1).min(h) {
                for j in yy * w + x.saturating_sub(THIN)..yy * w + (x + THIN + 1).min(w) {
                    if c.kind[j] == Kind::Surface && !near[from..].contains(&c.owner[j]) {
                        near.push(c.owner[j]);
                        rim[c.owner[j] as usize].push(k as u32);
                    }
                }
            }
        }
        start[k + 1] = near.len();
    }
    Rims { rim, start, near }
}

/// Per surface, the inverted surface it is a mark on, or `NONE`: a plain
/// fill ([`PLAIN`], or black, [`Fill::even`] and [`Fill::bare`]; flat, not
/// [`Fill::open`]) on a larger inverted surface whose contrast with it was
/// `lost` when dimmed (of those, the one along most of its rim). A fill is
/// part of a drawing, and stays dimmed with it, when more than [`COLLAPSE`]
/// of its rim where surfaces meet lies near other surfaces (not its host,
/// nor fills on it). A fill keeps its `held` host: should the host be
/// dimmed after all, the fill is dimmed with it as before.
fn hosts(
    rims: &Rims,
    invert: &[bool],
    fill: &[Fill],
    held: &[u32],
    lost: impl Fn(usize, usize) -> bool,
) -> Vec<u32> {
    let plain = |t: usize| {
        let f = &fill[t];
        let ink = f.colour == 0.0 && f.mean[0] <= INK_STEP;
        let shape = f.conf <= PLAIN || ink && f.even && f.bare;
        held[t] == NONE && shape && f.flat && !f.open
    };
    let fits = |t: usize, s: usize| invert[s] && fill[t].size < fill[s].size && lost(t, s);
    let mut host = held.to_vec();
    for t in (0..host.len()).filter(|&t| plain(t)) {
        let mut along = std::collections::HashMap::<u32, usize>::new();
        for &k in &rims.rim[t] {
            for &s in rims.near(k).iter().filter(|&&s| s as usize != t) {
                if fits(t, s as usize) {
                    *along.entry(s).or_default() += 1;
                }
            }
        }
        if let Some((&s, _)) = along
            .iter()
            .max_by_key(|&(&s, &k)| (k, std::cmp::Reverse(s)))
        {
            host[t] = s;
        }
    }
    loop {
        let parted: Vec<usize> = (0..host.len())
            .filter(|&t| held[t] == NONE && host[t] != NONE)
            .filter(|&t| {
                let s = host[t];
                let other = |u: u32| u as usize != t && u != s && host[u as usize] != s;
                let (mut met, mut against) = (0usize, 0usize);
                for &k in rims.rim[t].iter().filter(|&&k| rims.near(k).len() > 1) {
                    met += 1;
                    against += usize::from(rims.near(k).iter().any(|&u| other(u)));
                }
                against as f64 > COLLAPSE * met as f64
            })
            .collect();
        if parted.is_empty() {
            return host;
        }
        parted.into_iter().for_each(|t| host[t] = NONE);
    }
}

/// WCAG contrast ratio of two luminances.
fn contrast(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `c` with each surface that has a `host` turned into content of it. The
/// pixels of those fills take as paper the colour of their host's surface
/// near them, and content near them takes its ink again as [`classify`]
/// does with the remaining surfaces.
fn absorb(c: &Confidence, host: &[u32], fill: &[Fill]) -> Confidence {
    let (w, h, n) = (c.width, c.height, c.owner.len());
    let mut e = c.clone();
    for s in e.line_host.iter_mut().filter(|s| **s != NONE) {
        if host[*s as usize] != NONE {
            *s = host[*s as usize];
        }
    }
    let mut moved = vec![0f32; n];
    for k in 0..n {
        let o = c.owner[k];
        if o != NONE && host[o as usize] != NONE {
            e.kind[k] = Kind::Content;
            e.owner[k] = host[o as usize];
            moved[k] = 1.0;
        }
    }
    let radius = 3 * THIN;
    let mut hosting: Vec<u32> = host.iter().copied().filter(|&s| s != NONE).collect();
    hosting.sort_unstable();
    hosting.dedup();
    for s in hosting {
        let on: Vec<f32> = (0..n)
            .map(|j| f32::from(e.kind[j] == Kind::Surface && e.owner[j] == s))
            .collect();
        let weight = box_blur(&on, w, h, radius);
        let blurred = [0, 1, 2].map(|q| {
            let m: Vec<f32> = c.paper[q].iter().zip(&on).map(|(&v, &m)| v * m).collect();
            box_blur(&m, w, h, radius)
        });
        for k in (0..n).filter(|&k| moved[k] > 0.0 && e.owner[k] == s) {
            let local = if weight[k] > 0.01 {
                [0, 1, 2].map(|q| blurred[q][k] / weight[k])
            } else {
                fill[s as usize].mean.map(|v| v as f32)
            };
            (0..3).for_each(|q| e.paper[q][k] = local[q]);
        }
    }
    let near = box_blur(&moved, w, h, radius);
    let r = THIN as isize;
    for k in (0..n).filter(|&k| near[k] > 0.0 && e.kind[k] == Kind::Content) {
        let local = [0, 1, 2].map(|q| e.paper[q][k] as f64);
        let (x, y) = ((k % w) as isize, (k / w) as isize);
        e.ink[k] = (-r..=r).all(|dy| {
            (-r..=r).all(|dx| {
                let (xx, yy) = (x + dx, y + dy);
                let outside = xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize;
                outside || {
                    let j = yy as usize * w + xx as usize;
                    let at = [0, 1, 2].map(|q| c.paper[q][j] as f64);
                    e.kind[j] != Kind::Surface || dist(at, local) <= INK_STEP / 2.0
                }
            })
        });
    }
    let kept = |s: &u32| host[*s as usize] == NONE;
    for (t, a) in e.adjacent.iter_mut().enumerate() {
        if host[t] == NONE {
            a.retain(kept);
        } else {
            a.clear();
        }
    }
    e.touches.iter_mut().for_each(|t| t.retain(kept));
    e
}

/// How much of dimmed surface `t` counts against inverting its neighbour
/// `s` ([`COLLAPSE`]): all of it, less its colour when it is a flat
/// coloured fill smaller than `s` and `s` is neutral (a bar on a page).
/// The flat open page around an even, neutral panel ([`Fill::open`],
/// [`Fill::even`]) counts only when its output (mean luminance `out_t`) is
/// lighter than the output of the panel (`out_s`) by at least
/// [`FILL_CONTRAST`]: a dark page around a white card splits nothing. A
/// panel is `closed`, or smaller than the page and has a closed, even,
/// inverted sibling of its colour on it: the image edge that cuts one card
/// of a column does not make it the page. Around a coloured panel (a tile,
/// a logo) the page counts in full, by the panel's colour, and so does a
/// picture around a panel (a speech bubble in a comic) or the page around a
/// photo's lit backdrop.
fn held(s: &Fill, t: &Fill, closed: bool, out_s: f64, out_t: f64) -> f64 {
    let figure = if t.flat && t.size < s.size {
        t.colour * (1.0 - s.colour)
    } else {
        0.0
    };
    let lighter = out_t > out_s && contrast(out_t, out_s) >= FILL_CONTRAST;
    let page = if closed && s.even && t.open && t.flat && !lighter {
        1.0 - s.colour
    } else {
        0.0
    };
    t.size as f64 * (1.0 - figure) * (1.0 - page)
}

/// Per full-size pixel: the inverted surface it belongs to (or `NONE`), and
/// whether it may take the content range. Surfaces end at real edges: next
/// to the other treatment, a pixel within half of [`INK_STEP`] of the
/// surface colour is inverted with the surface range, any other is dimmed.
/// Content within half of [`INK_STEP`] of a dimmed flat coloured fill
/// that its stroke touches is part of that drawing and dimmed with it (a
/// thin bar on the axis of wide bars); a stroke the inverted surface alone
/// surrounds (coloured text) is not. With `joint`, the shapes of a mostly
/// dimmed object are dimmed too ([`whole`]); with `two_sided`, [`settle`]
/// corrects the result.
#[allow(clippy::too_many_arguments)]
fn labels(
    c: &Confidence,
    invert: &[bool],
    fill: &[Fill],
    cell: &[usize],
    lab: &Lab,
    w: usize,
    h: usize,
    rules: Rules,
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
    let joined = if rules.joint {
        whole(c, &inv_cell, cell, lab)
    } else {
        Vec::new()
    };
    let lit: Vec<u8> = inv_cell.iter().map(|&o| u8::from(o != NONE)).collect();
    let lit = Bits::of_bytes(&lit, sw, sh);
    let band = lit.grow(1).zip(&lit.not().grow(1), |a, b| a & b);
    let mut across = vec![NONE; sw * sh];
    for k in band.each() {
        let (x, y) = (k % sw, k / sw);
        for yy in y.saturating_sub(1)..=(y + 1).min(sh - 1) {
            for xx in x.saturating_sub(1)..=(x + 1).min(sw - 1) {
                let j = yy * sw + xx;
                if (inv_cell[j] == NONE) != (inv_cell[k] == NONE) {
                    across[k] = j as u32;
                }
            }
        }
    }
    let sibling = |i: usize, k: usize| {
        let v = colour(lab, i);
        let alike = |s: u32| {
            let t = &fill[s as usize];
            !invert[s as usize] && t.flat && t.colour > 0.0 && dist(v, t.mean) <= INK_STEP / 2.0
        };
        c.piece[k] != NONE
            && c.touches[c.piece[k] as usize].iter().any(|&s| alike(s))
            && keep_weight(lab.chroma(i)) > 0.0
    };
    let off = |i: usize, k: usize| dist(colour(lab, i), paper_at(c, k)) > INK_STEP / 2.0;
    let mut label = vec![NONE; w * h];
    let mut ink = vec![false; w * h];
    let mut moved = Vec::new();
    for (i, &k) in cell.iter().enumerate() {
        let (own, beside) = (inv_cell[k], across[k]);
        if own == NONE && beside == NONE {
            continue;
        }
        let part = || sibling(i, k) || !joined.is_empty() && joined[k] && off(i, k);
        if own != NONE && c.kind[k] == Kind::Content && part() {
            continue;
        }
        label[i] = own;
        if beside == NONE {
            ink[i] = c.ink[k];
            continue;
        }
        let (from, to) = if own == NONE {
            (beside as usize, inv_cell[beside as usize])
        } else {
            (k, NONE)
        };
        if (own == NONE) != off(i, from) {
            label[i] = to;
            moved.push(i);
        }
    }
    if rules.two_sided {
        settle(lab, w, &moved, &mut label, &mut ink);
        for i in 0..w * h {
            let edge = label[i] != NONE && !ink[i] && c.kind[cell[i]] == Kind::Content;
            ink[i] |= edge && is_line(lab, w, i, &label);
        }
    }
    (label, ink)
}

/// Per cell, whether its marks are dimmed with their object though their
/// surface is inverted (`inv_cell`, `u32::MAX` for a dimmed cell). An object
/// is made of touching dimmed cells and thick marks: the cells off the
/// inverted surfaces, beyond half of [`INK_STEP`] from the local paper, that
/// an erosion by [`THIN`] leaves (no line or letter). A shape is made of
/// the marks within [`THIN`] of one that has only marks of its own colour
/// (within half of [`INK_STEP`]) that near: no hatching, nor digits on a
/// bar. Of an object that is at least [`WHOLE`] dimmed, the shapes are
/// dimmed too, and the cells within twice [`THIN`] of them: their edges and
/// their thin ends. Empty when there is no shape.
fn whole(c: &Confidence, inv_cell: &[u32], cell: &[usize], lab: &Lab) -> Vec<bool> {
    let (w, h) = (c.width, c.height);
    let mut at = vec![0usize; w * h];
    cell.iter().enumerate().for_each(|(i, &k)| at[k] = i);
    let off = |k: usize| dist(colour(lab, at[k]), paper_at(c, k)) > INK_STEP / 2.0;
    let mark: Vec<bool> = (0..w * h)
        .map(|k| inv_cell[k] != NONE && c.kind[k] != Kind::Surface && off(k))
        .collect();
    let around = |k: usize| {
        let (x, y) = (k % w, k / w);
        let inner = x >= THIN && y >= THIN && x + THIN < w && y + THIN < h;
        let rows = if inner { y - THIN..y + THIN + 1 } else { 0..0 };
        rows.flat_map(move |yy| (x - THIN..x + THIN + 1).map(move |xx| yy * w + xx))
    };
    let alike = |k: usize, j: usize| {
        mark[j] && dist(colour(lab, at[j]), colour(lab, at[k])) <= INK_STEP / 2.0
    };
    let mut core = vec![0u8; w * h];
    for k in (0..w * h).filter(|&k| mark[k]) {
        core[k] = u8::from(around(k).count() > 0 && around(k).all(|j| alike(k, j)));
    }
    if !core.contains(&1) {
        return Vec::new();
    }
    let shape = dilate(&core, w, h, THIN);
    let shape = |k: usize| shape[k] != 0 && mark[k];
    let marks: Vec<u8> = mark.iter().map(|&m| u8::from(m)).collect();
    let thick = dilate(&erode(&marks, w, h, THIN), w, h, THIN);
    let thick = |k: usize| thick[k] != 0 && mark[k];
    let part = |k: usize| inv_cell[k] == NONE || thick(k);
    let mut joined = vec![0u8; w * h];
    for object in crate::surfaces::components(w, h, part, |_, _| true) {
        let lit = object.iter().filter(|&&k| thick(k as usize)).count();
        if lit > 0 && (object.len() - lit) as f64 >= WHOLE * object.len() as f64 {
            let shapes = object.iter().filter(|&&k| shape(k as usize));
            shapes.for_each(|&k| joined[k as usize] = 1);
        }
    }
    let near = dilate(&joined, w, h, 2 * THIN);
    near.into_iter().map(|v| v != 0).collect()
}

fn paper_at(c: &Confidence, k: usize) -> [f64; 3] {
    [0, 1, 2].map(|q| c.paper[q][k] as f64)
}

fn along(i: usize, (dx, dy): (isize, isize), steps: usize, w: usize, n: usize) -> Option<usize> {
    let x = (i % w).checked_add_signed(dx * steps as isize)?;
    let y = (i / w).checked_add_signed(dy * steps as isize)?;
    (x < w && y < n / w).then(|| y * w + x)
}

const SIDES: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Per full-size pixel, the mask cell that holds its paper: its own cell, or
/// the cell of a surface that reaches it. A surface grows through inverted
/// pixels of its colour (within `2 * SMOOTH`), and at most the width of a
/// mask cell into pixels within half of [`INK_STEP`] of it (soft edges,
/// noise, faint lines to cross, but not along a line that leaves it). It
/// claims the pixels of its colour, and those farther than half of
/// [`INK_STEP`] from their own paper. A claimed piece with little
/// [`CONTACT`] with that surface (less for a wide one, see [`OPENING`]) is a
/// mark, a letter that its panel cuts off or a border, and keeps its own cell,
/// unless it is wide and lies mostly along two or more [`plain`] shapes larger
/// than itself: paper between them, whose opening soft edges may close.
fn papers(c: &Confidence, label: &[u32], cell: &[usize], lab: &Lab, w: usize) -> Vec<usize> {
    let n = label.len();
    let reach = w.div_ceil(c.width);
    let off = |i: usize, k: usize| dist(colour(lab, i), paper_at(c, k));
    let mut from = cell.to_vec();
    let mut run = vec![usize::MAX; n];
    for i in 0..n {
        let k = cell[i];
        if label[i] != NONE && c.kind[k] == Kind::Surface && off(i, k) <= 2.0 * SMOOTH {
            run[i] = 0;
        }
    }
    let open = |(inside, j): (bool, usize)| inside && label[j] != NONE && run[j] != 0;
    let mut queue: std::collections::VecDeque<_> = (0..n)
        .filter(|&i| run[i] == 0 && neighbours(i, w, n).into_iter().any(open))
        .map(|i| (i, cell[i], 0))
        .collect();
    let mut claimed = Vec::new();
    while let Some((i, k, steps)) = queue.pop_front() {
        if steps > run[i] {
            continue;
        }
        for (inside, j) in neighbours(i, w, n) {
            if !inside || label[j] == NONE || run[j] == 0 {
                continue;
            }
            let d = off(j, k);
            let steps = if d <= 2.0 * SMOOTH { 0 } else { steps + 1 };
            if d > INK_STEP / 2.0 || steps > reach || steps >= run[j] {
                continue;
            }
            run[j] = steps;
            queue.push_back((j, k, steps));
            let own = off(j, cell[j]);
            if own > INK_STEP / 2.0 || steps == 0 && own > 2.0 * SMOOTH {
                if from[j] == cell[j] {
                    claimed.push(j);
                }
                from[j] = k;
            }
        }
    }
    if claimed.is_empty() {
        return from;
    }
    claimed.sort_unstable();
    let thick = thickness(c, w);
    let mut of = vec![NONE; n];
    let mut sizes: Vec<usize> = Vec::new();
    let mut seen = vec![false; n];
    let mut returned = Vec::new();
    for i in claimed {
        if seen[i] {
            continue;
        }
        let k = from[i];
        let part = |j: usize| {
            from[j] != cell[j] && dist(paper_at(c, from[j]), paper_at(c, k)) <= INK_STEP / 2.0
        };
        let mut piece = vec![i];
        seen[i] = true;
        let mut next = 0;
        let (mut contact, mut outline) = (0usize, 0usize);
        while next < piece.len() {
            let a = piece[next];
            next += 1;
            for side in SIDES {
                let Some(b) = along(a, side, 1, w, n) else {
                    continue;
                };
                if part(b) {
                    if !seen[b] {
                        seen[b] = true;
                        piece.push(b);
                    }
                    continue;
                }
                outline += 1;
                if label[b] != NONE && off(b, k) <= INK_STEP / 2.0 {
                    contact += 1;
                }
            }
        }
        let width = 2.0 * piece.len() as f64 / outline as f64 * c.width as f64 / w as f64;
        let wide = width >= GAP_WIDTH;
        let least = if wide { OPENING } else { CONTACT };
        if contact as f64 >= least * outline as f64 {
            continue;
        }
        let mut sides = Vec::new();
        for (&a, side) in piece.iter().flat_map(|a| SIDES.map(|side| (a, side))) {
            if !wide || along(a, side, 1, w, n).is_none_or(part) {
                continue;
            }
            let Some(b) = along(a, side, PAST_EDGE, w, n).filter(|&b| !part(b)) else {
                continue;
            };
            if of[b] == NONE {
                let shape = flood(b, sizes.len() as u32, &mut of, w, |j| {
                    dist(colour(lab, j), colour(lab, b)) <= 2.0 * SMOOTH
                });
                sizes.push(if plain(&shape, w, thick) {
                    shape.len()
                } else {
                    0
                });
            }
            if sizes[of[b] as usize] > piece.len() {
                sides.push(of[b]);
            }
        }
        let between = sides.iter().any(|&s| s != sides[0]);
        if !between || 2 * sides.len() <= outline - contact {
            returned.extend(piece);
        }
    }
    returned.into_iter().for_each(|j| from[j] = cell[j]);
    from
}

/// Full-size pixels of plain shapes that are fills, not marks: content with
/// one colour (within `2 * SMOOTH`), without holes, [`SOLID`], at least twice
/// [`THIN`] mask cells thick and darker than its ground, with a surface of
/// nearly its colour (half of [`INK_STEP`]) on or beside the same inverted
/// surface. Whether such a shape has a core at the mask size depends on its
/// place on the grid; it looks like those that have one. When only `dims` (a
/// pixel and its inverted surface) finds such a surface, the shape is dimmed.
/// The shape goes on behind a line of at most [`THIN`] mask cells, but not
/// across paper. A shape with a mark of its colour that is not plain just
/// across the paper is a stroke of a word, or the inside of a letter on a
/// panel, and stays a mark.
fn flat_shapes(
    c: &Confidence,
    label: &mut [u32],
    cell: &[usize],
    papers: &[usize],
    lab: &Lab,
    w: usize,
    dims: impl Fn(usize, u32) -> bool,
) -> Vec<bool> {
    let n = label.len();
    let scale = w as f64 / c.width as f64;
    let thick = thickness(c, w);
    let gap = (THIN as f64 * scale).ceil() as usize;
    let paper = |i: usize| dist(colour(lab, i), paper_at(c, papers[i])) <= INK_STEP / 2.0;
    let mark: Vec<bool> = (0..n)
        .map(|i| label[i] != NONE && c.kind[cell[i]] == Kind::Content && !paper(i))
        .collect();
    let near = |i: usize, j: usize, d: f64| dist(colour(lab, i), colour(lab, j)) <= d;
    let mut of = vec![NONE; n];
    let mut shapes: Vec<(Vec<usize>, bool)> = Vec::new();
    for i in 0..n {
        if of[i] != NONE || !mark[i] {
            continue;
        }
        let id = shapes.len() as u32;
        let shape = flood(i, id, &mut of, w, |j| mark[j] && near(i, j, 2.0 * SMOOTH));
        let plain = plain(&shape, w, thick);
        let stroke = !plain && shape.len() >= thick;
        shapes.push((if plain { shape } else { Vec::new() }, stroke));
    }
    let mut fills = vec![false; n];
    for id in 0..shapes.len() {
        let mut shape = std::mem::take(&mut shapes[id].0);
        if shape.is_empty() {
            continue;
        }
        let i = shape[0];
        if label[i] == NONE {
            continue;
        }
        let (mut lighter, mut darker) = (0usize, 0usize);
        let mut word = false;
        for &a in &shape {
            for side in SIDES {
                if along(a, side, 1, w, n).is_none_or(|b| of[b] == id as u32) {
                    continue;
                }
                word |= (1..=thick)
                    .map_while(|t| along(a, side, t, w, n))
                    .skip_while(|&b| !paper(b))
                    .any(|b| mark[b] && shapes[of[b] as usize].1 && near(i, b, INK_STEP / 2.0));
                match along(a, side, PAST_EDGE, w, n) {
                    Some(b) if lab.l[b] > lab.l[i] => lighter += 1,
                    Some(_) => darker += 1,
                    None => {}
                }
            }
        }
        if lighter <= darker || word {
            continue;
        }
        let inverted = (0..c.kind.len()).any(|k| {
            c.kind[k] == Kind::Surface
                && c.owner[k] == label[i]
                && dist(paper_at(c, k), colour(lab, i)) <= INK_STEP / 2.0
        });
        if !inverted && !dims(i, label[i]) {
            continue;
        }
        shape.iter().for_each(|&a| fills[a] = true);
        let mut next = 0;
        while next < shape.len() {
            let a = shape[next];
            for side in SIDES {
                let line = (1..=gap)
                    .map_while(|t| along(a, side, t, w, n))
                    .take_while(|&b| label[b] == label[i] && !paper(b));
                for b in line {
                    if !fills[b] && mark[b] && near(i, b, 2.0 * SMOOTH) {
                        fills[b] = true;
                        shape.push(b);
                    }
                }
            }
            next += 1;
        }
        if !inverted {
            shape.into_iter().for_each(|a| label[a] = NONE);
        }
    }
    fills
}

fn thickness(c: &Confidence, w: usize) -> usize {
    (2.0 * THIN as f64 * w as f64 / c.width as f64).ceil() as usize
}

fn flood(i: usize, id: u32, of: &mut [u32], w: usize, part: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut shape = vec![i];
    of[i] = id;
    let mut next = 0;
    while next < shape.len() {
        for (inside, j) in neighbours(shape[next], w, of.len()) {
            if inside && of[j] == NONE && part(j) {
                of[j] = id;
                shape.push(j);
            }
        }
        next += 1;
    }
    shape
}

fn plain(shape: &[usize], w: usize, thick: usize) -> bool {
    if shape.len() < thick * thick {
        return false;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
    for &i in shape {
        (x0, x1) = (x0.min(i % w), x1.max(i % w));
        (y0, y1) = (y0.min(i / w), y1.max(i / w));
    }
    let (bw, bh) = (x1 - x0 + 3, y1 - y0 + 3);
    let mut square = vec![0usize; bw * bh];
    for &i in shape {
        square[(i / w - y0 + 1) * bw + i % w - x0 + 1] = 1;
    }
    let mut outside = vec![false; bw * bh];
    outside[0] = true;
    let mut stack = vec![0];
    let mut rest = bw * bh - 1;
    while let Some(k) = stack.pop() {
        for (inside, j) in neighbours(k, bw, bw * bh) {
            if inside && !outside[j] && square[j] == 0 {
                outside[j] = true;
                rest -= 1;
                stack.push(j);
            }
        }
    }
    let mut rows = vec![(usize::MAX, 0); bh];
    let mut columns = vec![(usize::MAX, 0); bw];
    for &i in shape {
        let (x, y) = (i % w - x0, i / w - y0);
        rows[y] = (rows[y].0.min(x), rows[y].1.max(x + 1));
        columns[x] = (columns[x].0.min(y), columns[x].1.max(y + 1));
    }
    let span =
        |v: Vec<(usize, usize)>| -> usize { v.into_iter().map(|(a, b)| b.saturating_sub(a)).sum() };
    let solid = shape.len() as f64 >= SOLID * span(rows).max(span(columns)) as f64;
    let mut widest = 0;
    for k in bw + 1..bw * bh {
        if square[k] != 0 {
            square[k] = 1 + square[k - 1].min(square[k - bw]).min(square[k - bw - 1]);
            widest = widest.max(square[k]);
        }
    }
    solid && widest >= thick && rest == shape.len()
}

/// The image at `w` x `h`, [`over_white`].
fn shrunk(img: Rgba<'_>, w: u32, h: u32) -> Planes {
    let mut small = Planes::default();
    shrink(img, w, h, &mut small);
    over_white(small)
}

/// `p` composited over white (the page it was made for).
fn over_white(mut p: Planes) -> Planes {
    for i in 0..p.len() {
        let a = p.a[i];
        p.r[i] = a * p.r[i] + 1.0 - a;
        p.g[i] = a * p.g[i] + 1.0 - a;
        p.b[i] = a * p.b[i] + 1.0 - a;
        p.a[i] = 1.0;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The surface that `surrounding` gives the pixel `(x, y)` of `rows`, and
    /// the pixels it is met through. Letters are surfaces, dots content on
    /// `c`.
    fn around(rows: &[&str], (x, y): (usize, usize), reach: usize) -> (char, Vec<u32>) {
        let (w, cells) = (rows[0].len(), rows.concat().into_bytes());
        let each = |c: &u8| match c {
            b'.' => (Kind::Content, 2, 0.2),
            _ => (
                Kind::Surface,
                u32::from(c - b'a'),
                0.9 - 0.1 * f32::from(c - b'a'),
            ),
        };
        let kind: Vec<Kind> = cells.iter().map(|c| each(c).0).collect();
        let mut owner: Vec<u32> = cells.iter().map(|c| each(c).1).collect();
        let grey = vec![0.0; cells.len()];
        let lab = Lab {
            l: cells.iter().map(|c| each(c).2).collect(),
            a: grey.clone(),
            b: grey,
        };
        let mut met = Vec::new();
        surrounding(
            &lab,
            &kind,
            &mut owner,
            w,
            SMOOTH,
            reach,
            |i, _, through| {
                if i == y * w + x {
                    met = through.to_vec();
                }
            },
        );
        (char::from(b'a' + owner[y * w + x] as u8), met)
    }

    #[test]
    fn content_is_on_the_surface_met_most_often_within_reach() {
        assert_eq!(around(&["a..."], (3, 0), 3), ('a', vec![0]));
        assert_eq!(around(&["a..."], (3, 0), 2), ('c', vec![]));
        assert_eq!(
            around(&["b..a", "....", ".a.."], (1, 0), 2),
            ('a', vec![3, 9])
        );
        assert_eq!(around(&["b.", ".a"], (0, 1), 2), ('a', vec![3]));
    }
}
