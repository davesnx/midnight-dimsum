//! The "page" part of an image: light, near-neutral paper connected to the
//! border, plus the ink on it. Ported from `src/mask.js` (commit 8b7a67b).
//! The detector is in `page`.

use std::borrow::Cow;

use crate::color::{linear_to_oklab, linear_to_srgb, srgb_to_linear, toe};
use crate::image::{Planes, Rgba, shrink};
use crate::page::{self, Scene};

/// Thresholds (`DEFAULT_MASK`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskOptions {
    /// Toe lightness a background pixel must reach.
    pub light_min: f64,
    /// OKLab chroma above which a pixel is not "paper".
    pub chroma_max: f64,
    /// Max OKLab distance between neighbours while growing.
    pub step: f64,
    /// Paper pixels lie within this lightness of the mode ...
    pub paper_band: f64,
    /// ... for at least this share (snow and sky are spread out).
    pub paper_share: f64,
    /// Those paper pixels are one colour: their RMS OKLab a/b distance from
    /// their mean colour is at most this (a pastel photo's sky, wall and
    /// umbrellas are not; cream paper is).
    pub paper_spread: f64,
    /// Paper must carry dark ink covering this share of the image.
    pub min_ink: f64,
    /// Paper touching less than this share of the border (a white shirt at
    /// the bottom of a portrait) ...
    pub border_min: f64,
    /// ... must carry ink covering at least this share of the page.
    pub border_ink: f64,
    /// Holes below this share of the image join the page, unless they have
    /// photo texture (an avatar, a thumbnail; see `page::TEXTURE_SPREAD`).
    pub small_hole: f64,
    /// A thick hole larger than this share is never ink (a dark panel).
    pub max_ink: f64,
    /// A hole that mostly vanishes under this erosion is a stroke ...
    pub thin_radius: usize,
    /// ... "mostly": less than this share survives.
    pub thin_share: f64,
    /// A neutral hole (mean chroma below this) ...
    pub ink_chroma: f64,
    /// ... or below this when mostly dark: dark grey ink is truly grey, a
    /// dull photo (a portrait in a navy coat) is not ...
    pub ink_chroma_dark: f64,
    /// ... with fewer mid-tone pixels than this is ink.
    pub ink_midtones: f64,
    /// A non-ink hole this flat is a graphic.
    pub graphic_flat: f64,
    /// A hole up to `max_ink` with no paper inside and at least this share
    /// of flat drawn pixels is a flat mark (a chart bar, a badge, an avatar
    /// disc), judged ink whatever its size or colour; the colour vote may
    /// still overrule it. It is no evidence of a page: its pixels do not
    /// count toward `min_ink` (a map's legend bar is such a mark). Above 1
    /// the rule is off.
    pub mark_flat: f64,
    /// Holes of one dominant colour get one treatment: the one covering more
    /// of their pixels (see `page::Holes::settle`).
    pub colour_vote: bool,
    /// White enclosed by a graphic is page only as one area this large.
    pub enclosed_min: f64,
    /// Mostly dark ink whose core (what survives the `thin_radius` erosion)
    /// covers at least this share of its drawn pixels is solid: a filled
    /// button, a bar, a dark panel, which inversion turns into a light area. Coloured holes of one dominant colour are judged
    /// together; neutral ones (black text and a black button) one by one.
    /// Needs `colour_vote`.
    pub solid_share: f64,
    /// Matte blur radius in pixels.
    pub feather: usize,
}

impl Default for MaskOptions {
    fn default() -> Self {
        MaskOptions {
            light_min: 0.82,
            chroma_max: 0.05,
            step: 0.04,
            paper_band: 0.03,
            paper_share: 0.6,
            paper_spread: 0.012,
            min_ink: 0.002,
            border_min: 0.1,
            border_ink: 0.05,
            small_hole: 0.004,
            max_ink: 0.2,
            thin_radius: 2,
            thin_share: 0.35,
            ink_chroma: 0.05,
            ink_chroma_dark: 0.02,
            ink_midtones: 0.4,
            graphic_flat: 0.5,
            mark_flat: 0.5,
            colour_vote: true,
            enclosed_min: 0.01,
            solid_share: 0.5,
            feather: 1,
        }
    }
}

/// Toe-lightness OKLab planes.
#[derive(Debug, Clone, Default)]
pub struct Lab {
    pub l: Vec<f32>,
    pub a: Vec<f32>,
    pub b: Vec<f32>,
}

impl Lab {
    #[cfg_attr(not(target_arch = "wasm32"), inline)]
    pub fn chroma(&self, i: usize) -> f64 {
        (self.a[i] as f64).hypot(self.b[i] as f64)
    }
}

/// Per-pixel OKLab with toe lightness (`labPlanes`).
pub fn lab_planes(p: &Planes, out: &mut Lab) {
    let n = p.len();
    for v in [&mut out.l, &mut out.a, &mut out.b] {
        v.resize(n, 0.0);
    }
    let mut last = [f32::NAN; 3];
    let mut lab = [0f32; 3];
    for i in 0..n {
        let rgb = [p.r[i], p.g[i], p.b[i]];
        if rgb != last {
            last = rgb;
            let [l, a, b] = linear_to_oklab(rgb[0] as f64, rgb[1] as f64, rgb[2] as f64);
            lab = [toe(l) as f32, a as f32, b as f32];
        }
        [out.l[i], out.a[i], out.b[i]] = lab;
    }
}

/// Scalar results of `pageRegion`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RegionStats {
    pub edge_frac: f64,
    pub closed_frac: f64,
    pub border_light_frac: f64,
    pub paper_share: f64,
    /// Toe lightness of the paper (the mode of `edge`).
    pub paper_l: f64,
    pub ink_frac: f64,
    pub is_page: bool,
}

/// `pageRegion`: the masks and their statistics.
#[derive(Debug, Clone, Default)]
pub struct Region {
    /// Light region connected to the border.
    pub edge: Vec<u8>,
    /// Page: paper plus the ink on it (all zero when not a page).
    pub closed: Vec<u8>,
    /// `closed`, feathered.
    pub soft: Vec<f32>,
    /// Solid ink in the page (see `MaskOptions::solid_share`); all zero when
    /// not a page.
    pub solid: Vec<u8>,
    /// Tinted paper in the page: the thick part of an ink hole that carries
    /// text (see `page::TINT_TEXT`), such as a highlight, a callout or a
    /// badge. Its colours lighter than the text are inverted like paper. All
    /// zero when not a page.
    pub tinted: Vec<u8>,
    /// Pixels within [`SEAM`] px of the page's boundary (`closed` dilated
    /// and not eroded); empty when there is no page.
    pub seam: Vec<u8>,
    pub stats: RegionStats,
}

/// Width in pixels of the band along the page/photo boundary where `matte`
/// takes the darkest of the two treatments and the nearest photo pixel; on
/// the photo side the inverted treatment competes only up to
/// [`SEAM_CHROMA`], and not on paper mixed with a pale tinted photo (see
/// [`SEAM_DARK`]).
pub const SEAM: usize = 2;

/// Paper mixed with grey or black ink is near-neutral: a seam pixel on the
/// photo side with more OKLab chroma than this is photo (a pale sky at a
/// photo's edge), and inverting it would leave a dark tinted rim. A photo
/// whose mean chroma is above this is tinted.
pub const SEAM_CHROMA: f64 = 0.015;

/// OKLab lightness below which a pixel is ink. Paper mixed with a pale
/// tinted photo (a sky at L 0.8 or more) is near-neutral, as the paper
/// dilutes its chroma below [`SEAM_CHROMA`]. A seam pixel on the photo side
/// with a pixel above [`SEAM_CHROMA`] and no ink within [`SEAM`] px looks
/// like that mix; `matte` keeps a connected stretch of such near-neutral
/// pixels on a tinted photo as photo when most of the stretch looks so.
pub const SEAM_DARK: f64 = 0.7;

/// Splits an image into "page" (paper plus the ink on it, to be inverted)
/// and "photo" (to be dimmed). See `src/mask.js` at 0.0.4 for the reasoning.
/// A transparent image is judged as shown on the white page it was made
/// for: transparency is paper, and dark content on it is ink. Paper inside
/// a thin frame (see `page::Scene::frame`) counts as touching the border. The frame
/// itself is never ink, so its colour does not depend on what touches it.
pub fn page_region(p: &Planes, lab: &Lab, o: &MaskOptions) -> Region {
    let (w, h) = (p.width as usize, p.height as usize);
    let scene = Scene::of_lab(&lab_on_white(p, lab), w, h, o);
    Region::of(page::find(&scene, o), o)
}

impl Region {
    pub(crate) fn of(found: page::Found, o: &MaskOptions) -> Self {
        let (w, h) = (found.closed.w, found.closed.h);
        let closed = found.closed.to_bytes();
        let seam = if found.stats.is_page {
            seam_band(&closed, w, h)
        } else {
            Vec::new()
        };
        Region {
            edge: found.edge.to_bytes(),
            soft: feather(&closed, w, h, o.feather),
            closed,
            solid: found.solid.to_bytes(),
            tinted: found.tinted.to_bytes(),
            seam,
            stats: found.stats,
        }
    }
}

/// `lab` of the image composited (in sRGB, as browsers do) over white.
fn lab_on_white<'a>(p: &Planes, lab: &'a Lab) -> Cow<'a, Lab> {
    if p.a.iter().all(|&a| a >= 1.0) {
        return Cow::Borrowed(lab);
    }
    let mut out = lab.clone();
    for i in (0..p.len()).filter(|&i| p.a[i] < 1.0) {
        let a = p.a[i] as f64;
        let c = |v: f32| srgb_to_linear(a * linear_to_srgb(v as f64) + 1.0 - a);
        let [l, aa, b] = linear_to_oklab(c(p.r[i]), c(p.g[i]), c(p.b[i]));
        out.l[i] = toe(l) as f32;
        out.a[i] = aa as f32;
        out.b[i] = b as f32;
    }
    Cow::Owned(out)
}

fn is_light(lab: &Lab, o: &MaskOptions, i: usize) -> bool {
    if lab.l[i] as f64 >= o.light_min {
        if cfg!(target_arch = "wasm32") {
            let a = f64::from(lab.a[i]);
            let b = f64::from(lab.b[i]);
            let c = (a * a + b * b).sqrt();
            if (c - o.chroma_max).abs() > c * (4.0 * f64::EPSILON) {
                return c <= o.chroma_max;
            }
        }
        return lab.chroma(i) <= o.chroma_max;
    }
    false
}

fn seam_band(closed: &[u8], w: usize, h: usize) -> Vec<u8> {
    let grown = dilate(closed, w, h, SEAM);
    let shrunk = erode(closed, w, h, SEAM);
    grown
        .iter()
        .zip(&shrunk)
        .map(|(&g, &s)| u8::from(g != 0 && s == 0))
        .collect()
}

/// Long side at which [`page_region_fixed`] computes the mask. The
/// thresholds in pixels (`step`, `thin_radius`, flatness, `feather`, [`SEAM`])
/// are tuned at this size.
pub const MASK_SIDE: u32 = 480;

/// [`page_region`] made independent of the image size: an image larger than
/// [`MASK_SIDE`] is shrunk to it, and the masks are scaled back up. At full
/// size, paper-coloured pixels within one shrunk pixel of the paper join it,
/// so thin lines on the paper keep no halo. `p` and `lab` are `img` at full
/// size; transparent pixels are judged over white, as in [`page_region`].
pub fn page_region_fixed(img: Rgba<'_>, p: &Planes, lab: &Lab, o: &MaskOptions) -> Region {
    let (w, h) = (img.width(), img.height());
    let Some((sw, sh)) = mask_size(w, h) else {
        return page_region(p, lab, o);
    };
    let mut small = Planes::default();
    shrink(img, sw, sh, &mut small);
    let mut small_lab = Lab::default();
    lab_planes(&small, &mut small_lab);
    let r = page_region(&small, &small_lab, o);
    let (sw, sh, w, h) = (sw as usize, sh as usize, w as usize, h as usize);
    let up = |m: &[u8]| upscale(m, sw, sh, w, h);
    let (mut edge, mut closed) = (up(&r.edge), up(&r.closed));
    let near_edge = up(&dilate(&r.edge, sw, sh, 1));
    let near_closed = up(&dilate(&r.closed, sw, sh, 1));
    let lab: &Lab = &lab_on_white(p, lab);
    for i in 0..w * h {
        let light = is_light(lab, o, i);
        let paper = light && (lab.l[i] as f64 - r.stats.paper_l).abs() <= o.paper_band;
        edge[i] = u8::from((edge[i] != 0 && light) || (near_edge[i] != 0 && paper));
        closed[i] |= u8::from(near_closed[i] != 0 && paper);
    }
    let soft = feather(&closed, w, h, o.feather);
    let seam = if r.stats.is_page {
        seam_band(&closed, w, h)
    } else {
        Vec::new()
    };
    Region {
        edge,
        solid: up(&r.solid),
        tinted: up(&r.tinted),
        closed,
        soft,
        seam,
        stats: r.stats,
    }
}

/// The size of a `w` x `h` image shrunk to [`MASK_SIDE`] on its long side;
/// `None` when it is no larger.
pub fn mask_size(w: u32, h: u32) -> Option<(u32, u32)> {
    let long = w.max(h);
    if long <= MASK_SIDE {
        return None;
    }
    let side =
        |v: u32| ((v as u64 * MASK_SIDE as u64 + long as u64 / 2) / long as u64).max(1) as u32;
    Some((side(w), side(h)))
}

fn upscale(m: &[u8], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u8> {
    let axis = |len: usize, slen: usize| -> Vec<(usize, usize, f32)> {
        (0..len)
            .map(|x| {
                let u = ((x as f64 + 0.5) * slen as f64 / len as f64 - 0.5).max(0.0);
                let x0 = (u as usize).min(slen - 1);
                (x0, (x0 + 1).min(slen - 1), (u - x0 as f64) as f32)
            })
            .collect()
    };
    let (xs, ys) = (axis(w, sw), axis(h, sh));
    let mut out = vec![0u8; w * h];
    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        for (x, &(x0, x1, fx)) in xs.iter().enumerate() {
            let v = |yy: usize, xx: usize| m[yy * sw + xx] as f32;
            let top = v(y0, x0) + fx * (v(y0, x1) - v(y0, x0));
            let bottom = v(y1, x0) + fx * (v(y1, x1) - v(y1, x0));
            out[y * w + x] = u8::from(top + fy * (bottom - top) >= 0.5);
        }
    }
    out
}

/// The 4-neighbours of `i`, in the JS visit order (left, right, up, down).
#[inline]
pub(crate) fn neighbours(i: usize, w: usize, n: usize) -> [(bool, usize); 4] {
    let x = i % w;
    [
        (x > 0, i.wrapping_sub(1)),
        (x + 1 < w, i + 1),
        (i >= w, i.wrapping_sub(w)),
        (i + w < n, i + w),
    ]
}

/// Square structuring element, separable. Outside the image counts as "set"
/// for erosion so that a region touching the border does not shrink there.
fn morph(src: &[u8], w: usize, h: usize, r: usize, is_max: bool) -> Vec<u8> {
    let (outside, init, stop) = if is_max { (0, 0, 1) } else { (1, 1, 0) };
    let better = |s: u8, v: u8| if is_max { s > v } else { s < v };
    let r = r as isize;
    let mut tmp = vec![0u8; w * h];
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut v = init;
            for d in -r..=r {
                let xx = x as isize + d;
                let s = if xx < 0 || xx >= w as isize {
                    outside
                } else {
                    src[y * w + xx as usize]
                };
                if better(s, v) {
                    v = s;
                }
                if v == stop {
                    break;
                }
            }
            tmp[y * w + x] = v;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut v = init;
            for d in -r..=r {
                let yy = y as isize + d;
                let s = if yy < 0 || yy >= h as isize {
                    outside
                } else {
                    tmp[yy as usize * w + x]
                };
                if better(s, v) {
                    v = s;
                }
                if v == stop {
                    break;
                }
            }
            out[y * w + x] = v;
        }
    }
    out
}

pub fn dilate(m: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    morph(m, w, h, r, true)
}

pub fn erode(m: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    morph(m, w, h, r, false)
}

/// Two box blurs of radius r: a soft matte from a binary mask.
pub fn feather(mask: &[u8], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut out: Vec<f32> = mask.iter().map(|&v| v as f32).collect();
    if cfg!(target_arch = "wasm32") {
        return box_blur(&box_blur(&out, w, h, r), w, h, r);
    }
    out.truncate(w * h);
    let mut tmp = vec![0f32; w * h];
    for _ in 0..2 {
        blur_rows(&out, &mut tmp, w, h, r);
        blur_columns(&tmp, &mut out, w, h, r);
    }
    out
}

pub(crate) fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut tmp = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    blur_rows(src, &mut tmp, w, h, r);
    blur_columns(&tmp, &mut out, w, h, r);
    out
}

#[inline]
fn blur_rows(src: &[f32], tmp: &mut [f32], w: usize, h: usize, r: usize) {
    let (wi, r) = (w as isize, r as isize);
    for y in 0..h {
        let (mut acc, mut cnt) = (0f64, 0i64);
        for x in -r..wi {
            if x + r < wi {
                acc += src[y * w + (x + r) as usize] as f64;
                cnt += 1;
            }
            if x > r {
                acc -= src[y * w + (x - r - 1) as usize] as f64;
                cnt -= 1;
            }
            if x >= 0 {
                tmp[y * w + x as usize] = (acc / cnt as f64) as f32;
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn blur_columns(tmp: &[f32], out: &mut [f32], w: usize, h: usize, r: usize) {
    let (hi, r) = (h as isize, r as isize);
    for x in 0..w {
        let (mut acc, mut cnt) = (0f64, 0i64);
        for y in -r..hi {
            if y + r < hi {
                acc += tmp[(y + r) as usize * w + x] as f64;
                cnt += 1;
            }
            if y > r {
                acc -= tmp[(y - r - 1) as usize * w + x] as f64;
                cnt -= 1;
            }
            if y >= 0 {
                out[y as usize * w + x] = (acc / cnt as f64) as f32;
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn blur_columns(tmp: &[f32], out: &mut [f32], w: usize, h: usize, r: usize) {
    let (hi, r) = (h as isize, r as isize);
    const COLUMNS: usize = 128;
    for x in (0..w).step_by(COLUMNS) {
        let mut sums = [0.0f64; COLUMNS];
        let width = (w - x).min(COLUMNS);
        let sums = &mut sums[..width];
        let mut count = 0.0;
        for y in -r..hi {
            if y + r < hi {
                let start = (y + r) as usize * w + x;
                for (sum, &v) in sums.iter_mut().zip(&tmp[start..start + width]) {
                    *sum += f64::from(v);
                }
                count += 1.0;
            }
            if y > r {
                let start = (y - r - 1) as usize * w + x;
                for (sum, &v) in sums.iter_mut().zip(&tmp[start..start + width]) {
                    *sum -= f64::from(v);
                }
                count -= 1.0;
            }
            if y >= 0 {
                let start = y as usize * w + x;
                for (dest, sum) in out[start..start + width].iter_mut().zip(sums.iter()) {
                    *dest = (*sum / count) as f32;
                }
            }
        }
    }
}
