//! The detector behind [`crate::mask::page_region`]: pixels of one colour
//! share its tests, masks are rows of bits, and a hole is measured only as
//! far as its verdict needs.

use std::ops::Range;

use crate::bits::{Bits, Blobs, Run, components, count, equal, ones, spans};
use crate::color::{
    DECODE, js_round, linear_to_lab, linear_to_srgb, oklab_to_linear, srgb_to_linear, toe_inv,
};
use crate::image::{Planes, Rgba, shrink};
use crate::mask::{Lab, MaskOptions, RegionStats, lab_on_white, lab_planes, mask_size};

/// Bits of `Colour::tag`; below them are its level and its hue key.
const LIGHT: u32 = 1 << 31;
const DARK: u32 = 1 << 30;
const MID: u32 = 1 << 29;
const LEVEL: u32 = 16;

/// Lightness levels of the paper's histogram.
const LEVELS: usize = 200;

/// Holes with fewer drawn pixels than this have no dominant colour.
const VOTE_MIN: usize = 20;
/// Dominant colour: OKLab (toe) quantised to this step ...
const VOTE_STEP: f64 = 0.03;
/// ... covering at least this share of the hole's core (or drawn) pixels.
const VOTE_SHARE: f64 = 0.5;
/// The steps of a and b that sRGB colours reach, and how many each has.
const VOTE_FROM: [f64; 2] = [8.0, 6.0];
const VOTE_SPAN: usize = 18;
const VOTE_KEYS: usize = 34 * VOTE_SPAN * VOTE_SPAN;
/// A hole that is thick, has fewer than `mark_flat` flat drawn pixels and
/// colours this spread (see `Holes::colours`) has photo texture and is not
/// ink, whatever its chroma. Text on a box, a diagram, a noisy flat fill or
/// a panel of paper is spread over a few colours. Above `small_hole`, a hole
/// lettered on the paper (`TINT_TEXT` of its drawn pixels dark and in a
/// stroke whose ground is paper) keeps the other rules: text drawn over a
/// textured blob stays ink.
const TEXTURE_SPREAD: f64 = 12.0;
/// An ink hole carries text when at least this share of its drawn pixels is
/// text: dark, in a thin stroke (see `STROKE`) and in the hole's core, so an
/// outline around a legend swatch is not text, and of neutral ink once
/// unmixed from its ground (see `Scene::neutral_ink`). Coloured ink is kept,
/// not inverted, so it needs no dark ground.
const TINT_TEXT: f64 = 0.03;
/// A hole whose pixels in or next to a stroke are at least this share of
/// its drawn pixels is a ground carrying strokes: the mark and texture rules
/// take its flatness from the pixels outside them. The graphic rule keeps
/// every drawn pixel, so the line art of a whole panel does not make it a
/// graphic.
const STROKE_SHARE: f64 = 0.2;
/// Strokes are at most `2 * STROKE - 1` px across ...
const STROKE: isize = 2;
/// ... and darker (toe L) than their ground on both sides by this much.
const STROKE_CONTRAST: f64 = 0.2;
/// Most an unmixed text pixel may stray (sRGB, per channel) from a mix of
/// its ground and a grey ink ...
const INK_TOLERANCE: f64 = 0.05;
/// ... whose sRGB value is at most this.
const INK_GREY: f64 = 0.4;
/// Holes with fewer core pixels than this (a 20 px blob) have no spread:
/// in blurred glyphs and small logos, edges and gradients fill the core.
const TEXTURE_CORE: usize = 256;

/// OKLab with toe lightness, and what the detector asks of it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Colour {
    pub(crate) lab: [f32; 3],
    tag: u32,
}

impl Colour {
    fn new(lab: [f32; 3], o: &MaskOptions) -> Self {
        let [l, a, b] = lab.map(f64::from);
        let flag = |on: bool, bit: u32| if on { bit } else { 0 };
        let level = js_round(l * LEVELS as f64).clamp(0.0, LEVELS as f64) as u32;
        let step = |v: f64, from: f64, span: usize| {
            ((v / VOTE_STEP).floor() - from).clamp(0.0, span as f64 - 1.0) as usize
        };
        let key = (step(l, 0.0, 34) * VOTE_SPAN + step(a + 0.5, VOTE_FROM[0], VOTE_SPAN))
            * VOTE_SPAN
            + step(b + 0.5, VOTE_FROM[1], VOTE_SPAN);
        Colour {
            lab,
            tag: flag(l >= o.light_min && at_most(a, b, o.chroma_max), LIGHT)
                | flag(l < 0.6, DARK)
                | flag(l > 0.3 && l < 0.75, MID)
                | level << LEVEL
                | key as u32,
        }
    }

    fn is_light(&self) -> bool {
        self.tag & LIGHT != 0
    }

    fn is_dark(&self) -> bool {
        self.tag & DARK != 0
    }

    fn level(&self) -> usize {
        (self.tag >> LEVEL & 0xff) as usize
    }

    fn key(&self) -> usize {
        (self.tag & 0xffff) as usize
    }

    fn chroma(&self) -> f64 {
        let (a, b) = (self.lab[1] as f64, self.lab[2] as f64);
        (a * a + b * b).sqrt()
    }

    fn within(&self, chroma: f64) -> bool {
        at_most(self.lab[1] as f64, self.lab[2] as f64, chroma)
    }

    /// Squared OKLab distance.
    fn apart(&self, other: [f64; 3]) -> f64 {
        let d = |c: usize| self.lab[c] as f64 - other[c];
        let (l, a, b) = (d(0), d(1), d(2));
        l * l + a * a + b * b
    }

    /// Too close for an edge between them.
    fn alike(&self, other: &Colour) -> bool {
        (0..3).all(|c| (self.lab[c] as f64 - other.lab[c] as f64).abs() < 0.01)
    }
}

/// `a.hypot(b) <= max`.
fn at_most(a: f64, b: f64, max: f64) -> bool {
    let c = (a * a + b * b).sqrt();
    if (c - max).abs() > c * (4.0 * f64::EPSILON) {
        c <= max
    } else {
        a.hypot(b) <= max
    }
}

/// An image as the detector sees it.
#[derive(Debug, Clone)]
pub(crate) struct Scene {
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// Per pixel, its colour in `colours`.
    pub(crate) px: Vec<u32>,
    pub(crate) colours: Vec<Colour>,
    /// The RGBA of each colour; empty for a scene of OKLab planes.
    pub(crate) rgba: Vec<[u8; 4]>,
    /// The pixels equal to the one on their left, and above them.
    pub(crate) left: Bits,
    up: Bits,
}

impl Scene {
    fn new(w: usize, h: usize, px: Vec<u32>, colours: Vec<Colour>, rgba: Vec<[u8; 4]>) -> Self {
        let (mut left, mut up) = (Bits::new(w, h), Bits::new(w, h));
        for y in 0..h {
            let row = &px[y * w..][..w];
            for (k, (left, px)) in left.row_mut(y).iter_mut().zip(row.chunks(64)).enumerate() {
                *left = if k == 0 {
                    equal(&px[1..], px) << 1
                } else {
                    equal(px, &row[k * 64 - 1..])
                };
            }
            if y > 0 {
                let above = &px[(y - 1) * w..][..w];
                for ((up, px), above) in up
                    .row_mut(y)
                    .iter_mut()
                    .zip(row.chunks(64))
                    .zip(above.chunks(64))
                {
                    *up = equal(px, above);
                }
            }
        }
        Scene {
            w,
            h,
            px,
            colours,
            rgba,
            left,
            up,
        }
    }

    pub(crate) fn of_lab(lab: &Lab, w: usize, h: usize, o: &MaskOptions) -> Self {
        let mut colours: Vec<Colour> = Vec::new();
        let mut px: Vec<u32> = Vec::with_capacity(w * h);
        for i in 0..w * h {
            let lab = [lab.l[i], lab.a[i], lab.b[i]];
            let is = |j: Option<usize>| {
                let id = px[j?];
                (colours[id as usize].lab == lab).then_some(id)
            };
            let known = is(i.checked_sub(1)).or_else(|| is(i.checked_sub(w)));
            px.push(known.unwrap_or_else(|| {
                colours.push(Colour::new(lab, o));
                colours.len() as u32 - 1
            }));
        }
        Scene::new(w, h, px, colours, Vec::new())
    }

    /// Transparent pixels are judged over white (in sRGB, as browsers do).
    pub(crate) fn of_image(img: Rgba<'_>, o: &MaskOptions) -> Self {
        const SLOTS: u32 = 12;
        let decode: &[f32; 256] = &DECODE;
        let mut slots = vec![(0u32, u32::MAX); 1 << SLOTS];
        let (mut colours, mut rgba) = (Vec::new(), Vec::new());
        let (mut last, mut id) = (0, u32::MAX);
        let px = img
            .data()
            .chunks_exact(4)
            .map(|px| {
                let px = [px[0], px[1], px[2], px[3]];
                let key = u32::from_le_bytes(px);
                if key != last || id == u32::MAX {
                    let slot = &mut slots[(key.wrapping_mul(0x9e37_79b1) >> (32 - SLOTS)) as usize];
                    if slot.0 != key || slot.1 == u32::MAX {
                        *slot = (key, colours.len() as u32);
                        let [r, g, b, a] = px;
                        let a = (a as f64 / 255.0) as f32 as f64;
                        let c = |v: u8| {
                            let v = decode[v as usize] as f64;
                            if a < 1.0 {
                                srgb_to_linear(a * linear_to_srgb(v) + 1.0 - a)
                            } else {
                                v
                            }
                        };
                        colours.push(Colour::new(linear_to_lab(c(r), c(g), c(b)), o));
                        rgba.push(px);
                    }
                    (last, id) = *slot;
                }
                id
            })
            .collect();
        let (w, h) = (img.width() as usize, img.height() as usize);
        Scene::new(w, h, px, colours, rgba)
    }

    pub(crate) fn colour(&self, i: usize) -> &Colour {
        &self.colours[self.px[i] as usize]
    }

    /// The pixels whose colour passes `test`.
    fn having(&self, test: impl Fn(&Colour) -> bool) -> Bits {
        self.marked(|id| test(&self.colours[id]))
    }

    /// The pixels whose colour, given by its place in `colours`, passes
    /// `test`.
    pub(crate) fn marked(&self, test: impl Fn(usize) -> bool) -> Bits {
        let mut out = Bits::new(self.w, self.h);
        for y in 0..self.h {
            let px = &self.px[y * self.w..][..self.w];
            let mut last = 0;
            for ((out, &same), px) in out
                .row_mut(y)
                .iter_mut()
                .zip(self.left.row(y))
                .zip(px.chunks(64))
            {
                let first = !same & !0 >> (64 - px.len());
                let mut passed = 0;
                for x in ones(first) {
                    passed |= u64::from(test(px[x] as usize)) << x;
                }
                let carried = same.wrapping_add(passed << 1).wrapping_add(last);
                *out = passed | same & !carried;
                last = *out >> 63;
            }
        }
        out
    }

    /// Calls `f` with the colours of the set pixels of `mask` in `from..to`
    /// of row `y`, and how many pixels in a row have each.
    #[inline]
    fn tally(
        &self,
        mask: &Bits,
        y: usize,
        from: usize,
        to: usize,
        mut f: impl FnMut(&Colour, usize),
    ) {
        self.lengths(mask, y, from, to, |id, len| f(&self.colours[id], len));
    }

    /// `tally` with the colour given by its place in `colours`.
    #[inline]
    pub(crate) fn lengths(
        &self,
        mask: &Bits,
        y: usize,
        from: usize,
        to: usize,
        mut f: impl FnMut(usize, usize),
    ) {
        let (row, same) = (mask.row(y), self.left.row(y));
        for (k, inside) in spans(from, to) {
            let mut word = row[k] & inside;
            let same = same[k];
            while word != 0 {
                let x = word.trailing_zeros();
                let len = 1 + ((word & same) >> x >> 1).trailing_ones();
                f(
                    self.px[y * self.w + k * 64 + x as usize] as usize,
                    len as usize,
                );
                word &= !(u64::MAX >> (64 - x - len));
            }
        }
    }

    /// Rows (top, bottom) and columns (left, right) of a thin frame: on each
    /// side, uniform lines that are not paper, followed by a line that mostly
    /// is. A side whose uniform lines are followed by ink (text at the frame)
    /// counts when the opposite side has a frame of the same width. A side
    /// whose lines stay uniform and dark past `min(w, h) / 40` (at least 3)
    /// has none.
    fn frame(&self, tol: f64) -> [usize; 4] {
        let (w, h) = (self.w, self.h);
        let max = (w.min(h) / 40).max(3).min(w.min(h).saturating_sub(1));
        let side = |line: &dyn Fn(usize, usize) -> usize, len: usize| {
            for d in 0..=max {
                let px = || (0..len).map(|k| self.colour(line(d, k)));
                if 2 * px().filter(|c| c.is_light()).count() >= len {
                    return (d, true);
                }
                let mut mean = [0.0f64; 3];
                for c in px() {
                    for (sum, v) in mean.iter_mut().zip(c.lab) {
                        *sum += v as f64;
                    }
                }
                let mean = mean.map(|v| v / len as f64);
                if 10 * px().filter(|c| c.apart(mean) <= tol * tol).count() < 9 * len {
                    return (d, false);
                }
            }
            (0, false)
        };
        let found = [
            side(&|d, k| d * w + k, w),
            side(&|d, k| (h - 1 - d) * w + k, w),
            side(&|d, k| k * w + d, h),
            side(&|d, k| k * w + w - 1 - d, h),
        ];
        let sides: [usize; 4] = std::array::from_fn(|s| match (found[s], found[s ^ 1]) {
            ((d, true), _) => d,
            ((d, false), (e, true)) if d == e => d,
            _ => 0,
        });
        if sides[0] + sides[1] >= h || sides[2] + sides[3] >= w {
            return [0; 4];
        }
        sides
    }

    /// Whether `i` and the pixels on its right and below it are too close
    /// for an edge between them.
    fn is_flat(&self, i: usize) -> bool {
        let alike = |j: usize| self.px[i] == self.px[j] || self.colour(i).alike(self.colour(j));
        (i % self.w == self.w - 1 || alike(i + 1))
            && (i + self.w >= self.px.len() || alike(i + self.w))
    }

    /// The ground of a pixel in a thin stroke: along its row or its column,
    /// pixels within `STROKE` px on both sides at least `STROKE_CONTRAST`
    /// lighter; the lightest of them. A hole's flatness is measured outside
    /// strokes (text on a block, lines on a photo), so the strokes do not
    /// decide whether the block is flat.
    fn ground(&self, i: usize) -> Option<usize> {
        let (w, n, x) = (
            self.w as isize,
            self.px.len() as isize,
            (i % self.w) as isize,
        );
        let l = |j: isize| self.colour(j as usize).lab[0];
        let li = l(i as isize) as f64 + STROKE_CONTRAST;
        let side = |step: isize, sign: isize| {
            (1..=STROKE)
                .map(|d| sign * d)
                .filter(|&d| step != 1 || (0..w).contains(&(x + d)))
                .map(|d| i as isize + d * step)
                .filter(|&j| (0..n).contains(&j) && l(j) as f64 >= li)
                .max_by(|&a, &b| l(a).total_cmp(&l(b)))
        };
        [1, w]
            .into_iter()
            .filter_map(|step| Some((side(step, -1)?, side(step, 1)?)))
            .flat_map(|(a, b)| [a, b])
            .max_by(|&a, &b| l(a).total_cmp(&l(b)))
            .map(|j| j as usize)
    }

    /// A dark pixel in a thin stroke of neutral ink: neutral once unmixed
    /// from its ground (see [`Scene::ground`]); without one, near neutral
    /// itself with light (toe L 0.6) within `STROKE` px on both sides along
    /// its row or its column. Never a blend of two opposite colours (see
    /// `Scene::is_blend`).
    fn is_text(&self, i: usize, o: &MaskOptions) -> bool {
        if self.is_blend(i, o) {
            return false;
        }
        if let Some(g) = self.ground(i) {
            return self.neutral_ink(i, g, o);
        }
        let (w, n, x) = (
            self.w as isize,
            self.px.len() as isize,
            (i % self.w) as isize,
        );
        let light = |j: isize| !self.colour(j as usize).is_dark();
        let row = |d: isize| (0..w).contains(&(x + d)) && light(i as isize + d);
        let col = |d: isize| {
            let j = i as isize + d * w;
            (0..n).contains(&j) && light(j)
        };
        let lit = |f: &dyn Fn(isize) -> bool, s: isize| (1..=STROKE).any(|d| f(s * d));
        ((lit(&row, -1) && lit(&row, 1)) || (lit(&col, -1) && lit(&col, 1)))
            && self.colour(i).within(o.ink_chroma)
    }

    /// Whether two of the 8 neighbours of `i` have colour (chroma above
    /// `MaskOptions::ink_chroma`) of opposite hues (negative a/b dot
    /// product): at the edge of navy letters on a gold shield, the mix of
    /// the two is near grey without being grey ink.
    fn is_blend(&self, i: usize, o: &MaskOptions) -> bool {
        let (x, y) = (i % self.w, i / self.w);
        let mut hues = [(0.0f64, 0.0f64); 8];
        let mut k = 0;
        for yy in y.saturating_sub(1)..(y + 2).min(self.h) {
            for xx in x.saturating_sub(1)..(x + 2).min(self.w) {
                let c = self.colour(yy * self.w + xx);
                if (xx, yy) == (x, y) || c.within(o.ink_chroma) {
                    continue;
                }
                let hue = (c.lab[1] as f64, c.lab[2] as f64);
                if hues[..k].iter().any(|p| p.0 * hue.0 + p.1 * hue.1 < 0.0) {
                    return true;
                }
                hues[k] = hue;
                k += 1;
            }
        }
        false
    }

    /// Whether a stroke pixel is grey ink over its ground `g`: in sRGB, a
    /// mix `s * g + t` of the ground and a grey whose own value `t / (1 -
    /// s)` is at most `INK_GREY`, within `INK_TOLERANCE`. Anti-aliased black
    /// text on a vivid yellow box is a dark yellow, not near neutral.
    fn neutral_ink(&self, i: usize, g: usize, o: &MaskOptions) -> bool {
        let srgb = |k: usize| {
            let [l, a, b] = self.colour(k).lab.map(f64::from);
            oklab_to_linear(toe_inv(l), a, b).map(|c| linear_to_srgb(c.clamp(0.0, 1.0)))
        };
        let mean = |v: [f64; 3]| v.iter().sum::<f64>() / 3.0;
        let q = srgb(g);
        let mq = mean(q);
        let var: f64 = q.iter().map(|c| (c - mq).powi(2)).sum();
        if var < 1e-3 {
            return self.colour(i).within(o.ink_chroma);
        }
        let p = srgb(i);
        let mp = mean(p);
        let s = (0..3).map(|c| (p[c] - mp) * (q[c] - mq)).sum::<f64>() / var;
        let t = mp - s * mq;
        (0.0..1.0).contains(&s)
            && t <= INK_GREY * (1.0 - s)
            && (0..3).all(|c| (p[c] - s * q[c] - t).abs() <= INK_TOLERANCE)
    }
}

/// The paper: the light pixels connected to the border.
struct Paper {
    /// Inside the frame.
    rows: Range<usize>,
    cols: Range<usize>,
    edge: Bits,
    /// Every pixel of the paper's lightness, connected or not.
    alike: Bits,
    border_light_frac: f64,
    share: f64,
    l: f64,
    spread: f64,
}

impl Paper {
    fn find(scene: &Scene, o: &MaskOptions) -> Self {
        let (w, h) = (scene.w, scene.h);
        let light = scene.having(Colour::is_light);
        let [top, bottom, left, right] = scene.frame(o.step);
        let (rows, cols) = (top..h - bottom, left..w - right);

        let mut inside = Bits::new(w, h);
        for y in rows.clone() {
            inside.fill(y, cols.start, cols.end);
        }
        let inside = inside.zip(&light, |a, b| a & b);
        let far = o.step * o.step;
        let near =
            |i: usize, j: usize| scene.colour(i).apart(scene.colour(j).lab.map(f64::from)) <= far;
        let runs = components(
            &inside,
            0,
            |y, k, both| {
                let same = scene.left.row(y)[k];
                ones(both & !same).fold(same, |joined, x| {
                    let i = y * w + k * 64 + x;
                    joined | u64::from(near(i, i - 1)) << x
                })
            },
            |y, from, to| {
                let up = scene.up.row(y);
                spans(from, to).any(|(k, inside)| up[k] & inside != 0)
                    || (y * w + from..y * w + to).any(|i| near(i, i - w))
            },
        );
        let mut outer = vec![false; runs.len()];
        for r in &runs {
            let y = r.y as usize;
            outer[r.root as usize] |= y == rows.start
                || y + 1 == rows.end
                || r.from as usize == cols.start
                || r.to as usize == cols.end;
        }
        let mut edge = Bits::new(w, h);
        for r in runs.iter().filter(|r| outer[r.root as usize]) {
            edge.fill(r.y as usize, r.from as usize, r.to as usize);
        }

        let (iw, ih) = (cols.len(), rows.len());
        let lines = |y: usize| light.count(y, cols.start, cols.end);
        let ends = |y: usize| {
            usize::from(light.get(cols.start, y))
                + usize::from(iw > 1 && light.get(cols.end - 1, y))
        };
        let border = iw * ih.min(2) + ih.saturating_sub(2) * iw.min(2);
        let border_light = lines(rows.start)
            + if ih > 1 { lines(rows.end - 1) } else { 0 }
            + (rows.start + 1..rows.end.saturating_sub(1))
                .map(ends)
                .sum::<usize>();
        let border_light_frac = if border > 0 {
            border_light as f64 / border as f64
        } else {
            0.0
        };

        let mut levels = [0usize; LEVELS + 1];
        for y in rows.clone() {
            scene.tally(&edge, y, 0, w, |c, len| levels[c.level()] += len);
        }
        let (share, l) = flat_share(&levels, o.paper_band);
        let alike = scene.having(|c| c.is_light() && (c.lab[0] as f64 - l).abs() <= o.paper_band);
        let on_edge = edge.zip(&alike, |e, a| e & a);
        let (mut n, mut a, mut b, mut sq) = (0usize, 0f64, 0f64, 0f64);
        for y in rows.clone() {
            scene.tally(&on_edge, y, 0, w, |c, len| {
                let (ca, cb, k) = (c.lab[1] as f64, c.lab[2] as f64, len as f64);
                n += len;
                a += k * ca;
                b += k * cb;
                sq += k * (ca * ca + cb * cb);
            });
        }
        let spread = if n == 0 {
            0.0
        } else {
            let n = n as f64;
            (sq / n - (a / n).powi(2) - (b / n).powi(2)).max(0.0).sqrt()
        };
        Paper {
            rows,
            cols,
            edge,
            alike,
            border_light_frac,
            share,
            l,
            spread,
        }
    }

    fn is_one_colour(&self, o: &MaskOptions) -> bool {
        self.share >= o.paper_share && self.spread <= o.paper_spread
    }
}

/// The share of pixels within `band` of one lightness, and the most common
/// lightness.
fn flat_share(levels: &[usize; LEVELS + 1], band: f64) -> (f64, f64) {
    let total: usize = levels.iter().sum();
    if total == 0 {
        return (0.0, 1.0);
    }
    let r = js_round(band * LEVELS as f64) as usize;
    let mut peak = 0;
    for c in 1..=LEVELS {
        if levels[c] > levels[peak] {
            peak = c;
        }
    }
    let best = (0..=LEVELS)
        .map(|c| {
            levels[c.saturating_sub(r)..=(c + r).min(LEVELS)]
                .iter()
                .sum()
        })
        .max()
        .unwrap_or(0usize);
    (best as f64 / total as f64, peak as f64 / LEVELS as f64)
}

/// The masks of an image, one bit per pixel (see [`crate::mask::Region`]).
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) edge: Bits,
    pub(crate) closed: Bits,
    pub(crate) solid: Bits,
    pub(crate) tinted: Bits,
    pub(crate) stats: RegionStats,
}

/// An image with a page in it.
#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub(crate) scene: Scene,
    pub(crate) found: Found,
}

impl Page {
    /// Large images are judged as in [`crate::mask::page_region_fixed`].
    pub(crate) fn of(img: Rgba<'_>, o: &MaskOptions) -> Option<Self> {
        let Some((w, h)) = mask_size(img.width(), img.height()) else {
            let scene = Scene::of_image(img, o);
            let found = find_page(&scene, o)?;
            return Some(Page { scene, found });
        };
        let mut small = Planes::default();
        shrink(img, w, h, &mut small);
        let mut lab = Lab::default();
        lab_planes(&small, &mut lab);
        let lab = lab_on_white(&small, &lab);
        let small = Scene::of_lab(&lab, w as usize, h as usize, o);
        let found = find_page(&small, o)?;
        let scene = Scene::of_image(img, o);
        let found = found.scaled(&scene, o);
        Some(Page { scene, found })
    }
}

impl Found {
    /// The masks at the size of `scene`, where paper-coloured pixels next
    /// to the paper join it.
    fn scaled(&self, scene: &Scene, o: &MaskOptions) -> Self {
        let (w, h) = (scene.w, scene.h);
        let light = scene.having(Colour::is_light);
        let l = self.stats.paper_l;
        let paper = scene.having(|c| c.is_light() && (c.lab[0] as f64 - l).abs() <= o.paper_band);
        let near = |mask: &Bits| mask.grow(1).scaled(w, h).zip(&paper, |near, p| near & p);
        let edge = self.edge.scaled(w, h).zip(&light, |e, l| e & l);
        Found {
            edge: edge.zip(&near(&self.edge), |e, n| e | n),
            closed: self
                .closed
                .scaled(w, h)
                .zip(&near(&self.closed), |c, n| c | n),
            solid: self.solid.scaled(w, h),
            tinted: self.tinted.scaled(w, h),
            stats: self.stats,
        }
    }
}

pub(crate) fn find(scene: &Scene, o: &MaskOptions) -> Found {
    judge(scene, Paper::find(scene, o), o)
}

/// `find` for a caller that only wants pages.
fn find_page(scene: &Scene, o: &MaskOptions) -> Option<Found> {
    let paper = Paper::find(scene, o);
    if !paper.is_one_colour(o) {
        return None;
    }
    Some(judge(scene, paper, o)).filter(|f| f.stats.is_page)
}

fn judge(scene: &Scene, paper: Paper, o: &MaskOptions) -> Found {
    let n = (scene.w * scene.h) as f64;
    let (mut closed, mut solid, mut tinted, ink) = classify(scene, &paper, o);
    let lit = paper.edge.total();
    let ink_frac = ink as f64 / n;
    let anchored = paper.border_light_frac >= o.border_min
        || ink_frac >= o.border_ink * closed.total() as f64 / n;
    let is_page = lit > 0 && paper.is_one_colour(o) && ink_frac >= o.min_ink && anchored;
    if !is_page {
        [closed, solid, tinted] = std::array::from_fn(|_| Bits::new(scene.w, scene.h));
    }
    let stats = RegionStats {
        edge_frac: lit as f64 / n,
        closed_frac: closed.total() as f64 / n,
        border_light_frac: paper.border_light_frac,
        paper_share: paper.share,
        paper_l: paper.l,
        ink_frac,
        is_page,
    };
    Found {
        edge: paper.edge,
        closed,
        solid,
        tinted,
        stats,
    }
}

/// Of a set of drawn pixels: how many, how many of them have their
/// flatness judged, and how many of those are flat.
#[derive(Default, Clone, Copy)]
struct Flatness {
    count: usize,
    judged: usize,
    flat: usize,
}

/// A hole awaiting the colour vote.
struct Judged {
    runs: Range<usize>,
    drawn: usize,
    dark: usize,
    thick: usize,
    /// Mean OKLab chroma of the drawn pixels.
    chroma: f64,
    ink: bool,
    /// Ink only as a flat mark: not counted toward `min_ink`.
    mark: bool,
    /// Up to `max_ink`: may have a dominant colour, and vote.
    votes: bool,
}

/// The holes of the paper.
struct Holes<'a> {
    scene: &'a Scene,
    o: &'a MaskOptions,
    paper: &'a Paper,
    /// Drawn pixels, and those that survive the `thin_radius` erosion.
    rest: Bits,
    core: Bits,
    /// Drawn pixels in a thin stroke or next to one.
    strokes: Option<Bits>,
    /// With `colour_vote`: every hole judged so far, its runs in `kept`.
    judged: Vec<Judged>,
    kept: Vec<Run>,
    graphics: Vec<Run>,
    /// Pixel counts per quantised colour (zero between uses).
    counts: Vec<u32>,
    touched: Vec<u32>,
    dark_ink: usize,
}

impl Holes<'_> {
    /// The quantised colours of the hole's core pixels (its drawn pixels
    /// when it has too few core pixels): the one covering at least
    /// `VOTE_SHARE` of them; and the spread of the core pixels and the
    /// paper inside, as one more colour: the number of equally common
    /// colours with the same chance that two pixels match (0 with fewer
    /// than `TEXTURE_CORE` core pixels).
    fn colours(&mut self, runs: &[Run], drawn: usize, cores: usize) -> (Option<u32>, f64) {
        let use_core = cores >= VOTE_MIN;
        let (mask, total) = if use_core {
            (&self.core, cores)
        } else {
            (&self.rest, drawn)
        };
        if total < VOTE_MIN {
            return (None, 0.0);
        }
        self.counts.resize(VOTE_KEYS, 0);
        for r in runs {
            let (counts, touched) = (&mut self.counts, &mut self.touched);
            self.scene.tally(
                mask,
                r.y as usize,
                r.from as usize,
                r.to as usize,
                |c, len| {
                    let slot = &mut counts[c.key()];
                    if *slot == 0 {
                        touched.push(c.key() as u32);
                    }
                    *slot += len as u32;
                },
            );
        }
        let (mut best, mut top, mut matches) = (0, 0, 0.0);
        for k in self.touched.drain(..) {
            let c = std::mem::take(&mut self.counts[k as usize]);
            matches += c as f64 * c as f64;
            if c > top || (c == top && k < best) {
                (best, top) = (k, c);
            }
        }
        let dominant = top as f64 >= VOTE_SHARE * total as f64;
        let spread = if cores >= TEXTURE_CORE {
            let count: usize = runs.iter().map(|r| (r.to - r.from) as usize).sum();
            let paper = (count - drawn) as f64;
            (total as f64 + paper).powi(2) / (matches + paper * paper)
        } else {
            0.0
        };
        (dominant.then_some(best), spread)
    }

    /// Flat pixels among the set ones of `mask` in the hole.
    fn flat(&self, mask: &Bits, runs: &[Run]) -> usize {
        let scene = self.scene;
        runs.iter()
            .map(|r| {
                let (y, row) = (r.y as usize, mask.row(r.y as usize));
                spans(r.from as usize, r.to as usize)
                    .map(|(k, inside)| {
                        ones(row[k] & inside)
                            .filter(|x| scene.is_flat(y * scene.w + k * 64 + x))
                            .count()
                    })
                    .sum::<usize>()
            })
            .sum()
    }

    fn strokes(&mut self) -> &Bits {
        let (scene, rest) = (self.scene, &self.rest);
        self.strokes.get_or_insert_with(|| {
            let mut stroke = Bits::new(scene.w, scene.h);
            for y in 0..scene.h {
                for (k, out) in stroke.row_mut(y).iter_mut().enumerate() {
                    for x in ones(rest.row(y)[k]) {
                        *out |= u64::from(scene.ground(y * scene.w + k * 64 + x).is_some()) << x;
                    }
                }
            }
            stroke.grow(1).zip(rest, |s, r| s & r)
        })
    }

    /// The flatness of the hole's drawn pixels outside strokes; not judged
    /// next to a stroke.
    fn ground(&mut self, runs: &[Run]) -> Flatness {
        self.strokes();
        let strokes = self.strokes.as_ref().unwrap();
        let scene = self.scene;
        let mut out = Flatness::default();
        for r in runs {
            let y = r.y as usize;
            let row = strokes.row(y);
            for (k, inside) in spans(r.from as usize, r.to as usize) {
                let ground = self.rest.row(y)[k] & !row[k] & inside;
                let right = row[k] >> 1 | row.get(k + 1).map_or(0, |v| v << 63);
                let below = if y + 1 < scene.h {
                    strokes.row(y + 1)[k]
                } else {
                    0
                };
                let judged = ground & !right & !below;
                out.count += ground.count_ones() as usize;
                out.judged += judged.count_ones() as usize;
                out.flat += ones(judged)
                    .filter(|x| scene.is_flat(y * scene.w + k * 64 + x))
                    .count();
            }
        }
        out
    }

    /// Dark pixels in a stroke on paper.
    fn lettering(&self, runs: &[Run]) -> usize {
        let scene = self.scene;
        let on_paper = |i: usize| {
            scene.colour(i).is_dark()
                && scene
                    .ground(i)
                    .is_some_and(|g| self.paper.alike.get(g % scene.w, g / scene.w))
        };
        runs.iter()
            .map(|r| {
                (r.from as usize..r.to as usize)
                    .filter(|&x| self.rest.get(x, r.y as usize))
                    .filter(|&x| on_paper(r.y as usize * scene.w + x))
                    .count()
            })
            .sum()
    }

    /// Judges the components of `mask`; `split` keeps graphics from being
    /// collected again (second pass).
    fn scan(&mut self, mask: &Bits, split: bool, out: &mut Bits) {
        let (scene, o) = (self.scene, self.o);
        let n = (scene.w * scene.h) as f64;
        let blobs = Blobs::of(mask, 0);
        for runs in blobs.iter() {
            let all: usize = runs.iter().map(|r| (r.to - r.from) as usize).sum();
            let (px, thick) = (count(&self.rest, runs), count(&self.core, runs));
            let (mut dark, mut mid, mut chroma) = (0, 0, 0.0);
            for r in runs {
                scene.tally(
                    &self.rest,
                    r.y as usize,
                    r.from as usize,
                    r.to as usize,
                    |c, len| {
                        dark += if c.tag & DARK != 0 { len } else { 0 };
                        mid += if c.tag & MID != 0 { len } else { 0 };
                        chroma += c.chroma() * len as f64;
                    },
                );
            }
            let drawn = px as f64;
            let chroma = chroma / drawn;
            let thin = (thick as f64) < o.thin_share * drawn;
            let small = drawn <= o.small_hole * n;
            let votes = drawn <= o.max_ink * n;
            let (mut text, mut mark) = (thin || small, false);
            if !thin && votes && (!small || thick >= TEXTURE_CORE) {
                let ground = self.ground(runs);
                let t = if ground.judged > 0 && (px - ground.count) as f64 >= STROKE_SHARE * drawn {
                    ground
                } else {
                    Flatness {
                        count: px,
                        judged: px,
                        flat: self.flat(&self.rest, runs),
                    }
                };
                let is_flat = t.flat as f64 >= o.mark_flat * t.judged as f64;
                let (_, spread) = self.colours(runs, px, thick);
                let textured = !is_flat
                    && spread >= TEXTURE_SPREAD
                    && (small || (self.lettering(runs) as f64) < TINT_TEXT * drawn);
                let neutral = if 2 * dark > px {
                    o.ink_chroma_dark
                } else {
                    o.ink_chroma
                };
                text = !textured
                    && (small || (chroma <= neutral && mid as f64 / drawn <= o.ink_midtones));
                mark = !text && all == px && is_flat;
            }
            let ink = text || mark;
            let graphic = !ink
                && !split
                && all > px
                && self.flat(&self.rest, runs) as f64 >= o.graphic_flat * drawn;
            if graphic {
                self.graphics.extend_from_slice(runs);
            } else if o.colour_vote {
                let start = self.kept.len();
                self.kept.extend_from_slice(runs);
                self.judged.push(Judged {
                    runs: start..self.kept.len(),
                    drawn: px,
                    dark,
                    thick,
                    chroma,
                    ink,
                    mark,
                    votes,
                });
            } else if ink {
                if !mark {
                    self.dark_ink += dark;
                }
                for r in runs {
                    out.fill(r.y as usize, r.from as usize, r.to as usize);
                }
            }
        }
    }

    /// The colour vote: holes of one dominant colour take the treatment that
    /// covers more of their drawn pixels. Dark neutral ink (text) stays ink,
    /// so a dark photo never drags text into the dim.
    fn settle(&mut self, out: &mut Bits, solid: &mut Bits, tinted: &mut Bits) {
        #[derive(Default, Clone, Copy)]
        struct Tally {
            ink: usize,
            photo: usize,
            thick: usize,
            dark: usize,
        }
        let (scene, o) = (self.scene, self.o);
        let (holes, kept) = (
            std::mem::take(&mut self.judged),
            std::mem::take(&mut self.kept),
        );
        let colours: Vec<Option<u32>> = holes
            .iter()
            .map(|j| {
                j.votes
                    .then(|| self.colours(&kept[j.runs.clone()], j.drawn, j.thick).0)
                    .flatten()
            })
            .collect();
        let mut tallies = vec![Tally::default(); VOTE_KEYS];
        for (j, k) in holes.iter().zip(&colours) {
            let Some(k) = *k else { continue };
            let t = &mut tallies[k as usize];
            if j.ink {
                t.ink += j.drawn;
            } else {
                t.photo += j.drawn;
            }
            t.thick += j.thick;
            t.dark += j.dark;
        }
        let mut area: Option<Bits> = None;
        for (j, k) in holes.iter().zip(&colours) {
            let own = (j.ink, j.thick, j.dark, j.drawn);
            let (ink, thick, dark, drawn) = k.map_or(own, |k| {
                let t = tallies[k as usize];
                let ink =
                    t.ink >= t.photo || (j.ink && 2 * j.dark > j.drawn && j.chroma <= o.ink_chroma);
                if j.chroma > o.ink_chroma {
                    (ink, t.thick, t.dark, t.ink + t.photo)
                } else {
                    (ink, j.thick, j.dark, j.drawn)
                }
            });
            if !ink {
                continue;
            }
            if !j.mark {
                self.dark_ink += j.dark;
            }
            let runs = &kept[j.runs.clone()];
            let is_solid = 2 * dark > drawn && thick as f64 >= o.solid_share * drawn as f64;
            for r in runs {
                let (y, from, to) = (r.y as usize, r.from as usize, r.to as usize);
                out.fill(y, from, to);
                if is_solid {
                    solid.fill(y, from, to);
                }
            }
            let text = || {
                runs.iter()
                    .flat_map(|r| {
                        let (y, core) = (r.y as usize, self.core.row(r.y as usize));
                        spans(r.from as usize, r.to as usize).flat_map(move |(k, inside)| {
                            ones(core[k] & inside).map(move |x| y * scene.w + k * 64 + x)
                        })
                    })
                    .filter(|&i| scene.colour(i).is_dark() && scene.is_text(i, o))
                    .count()
            };
            if text() as f64 >= TINT_TEXT * j.drawn as f64 {
                let area = area.get_or_insert_with(|| self.core.grow(o.thin_radius));
                for r in runs {
                    let y = r.y as usize;
                    let (area, drawn) = (area.row(y), self.paper.alike.row(y));
                    let row = tinted.row_mut(y);
                    for (k, inside) in spans(r.from as usize, r.to as usize) {
                        row[k] |= area[k] & !drawn[k] & inside;
                    }
                }
            }
        }
    }
}

/// Paper-coloured pixels enclosed by ink take no part in a hole's
/// statistics: the hole is judged by what is drawn on the paper. A non-ink
/// hole that is a flat graphic gets a second pass: its large paper-coloured
/// areas are page, and its drawn pixels are split into their own components
/// and judged again. Frame pixels belong to no hole, so a frame does not
/// join the holes along it into one. Returns the page, its solid and tinted
/// parts and the dark ink on it, in pixels.
fn classify(scene: &Scene, paper: &Paper, o: &MaskOptions) -> (Bits, Bits, Bits, usize) {
    let (w, h) = (scene.w, scene.h);
    let mut out = paper.edge.clone();
    let (mut solid, mut tinted) = (Bits::new(w, h), Bits::new(w, h));
    if out.total() == 0 {
        return (out, solid, tinted, 0);
    }
    let mut unseen = Bits::new(w, h);
    for y in paper.rows.clone() {
        unseen.fill(y, paper.cols.start, paper.cols.end);
    }
    let unseen = unseen.zip(&paper.edge, |u, e| u & !e);
    let rest = unseen.zip(&paper.alike, |u, p| u & !p);
    let mut holes = Holes {
        scene,
        o,
        paper,
        core: rest.shrink(o.thin_radius),
        rest,
        strokes: None,
        judged: Vec::new(),
        kept: Vec::new(),
        graphics: Vec::new(),
        counts: Vec::new(),
        touched: Vec::new(),
        dark_ink: 0,
    };
    holes.scan(&unseen, false, &mut out);
    if !holes.graphics.is_empty() {
        let mut graphics = Bits::new(w, h);
        for r in &holes.graphics {
            graphics.fill(r.y as usize, r.from as usize, r.to as usize);
        }
        let mut unseen = graphics.zip(&holes.rest, |g, r| g & r);
        let white = graphics.zip(&paper.alike, |g, p| g & p);
        // Large enclosed white areas become page; small ones (letters) do not.
        for runs in Blobs::of(&white, 0).iter() {
            let px: usize = runs.iter().map(|r| (r.to - r.from) as usize).sum();
            let large = px as f64 >= o.enclosed_min * (w * h) as f64;
            let to = if large { &mut out } else { &mut unseen };
            for r in runs {
                to.fill(r.y as usize, r.from as usize, r.to as usize);
            }
        }
        holes.scan(&unseen, true, &mut out);
    }
    if o.colour_vote {
        holes.settle(&mut out, &mut solid, &mut tinted);
    }
    (out, solid, tinted, holes.dark_ink)
}
