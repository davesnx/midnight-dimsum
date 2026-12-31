//! The detector behind [`crate::mask::page_region`]: pixels of one colour
//! share its tests, masks are rows of bits, and a hole is measured only as
//! far as its verdict needs.

use std::cell::{Cell, OnceCell};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use crate::bits::{Bits, Blobs, Run, components, equal, ones, passing, spans};
use crate::color::{js_round, linear_to_srgb, oklab_to_linear, rgba_to_lab, srgb_to_lab, toe_inv};
use crate::image::{Rgba, Shrunk};
use crate::mask::{Lab, MaskOptions, RegionStats, mask_size};
use crate::threads::{bands, parallel, portion};

/// Bits of `Colour::tag`.
const KNOWN: u32 = 1;
const LIGHT: u32 = 1 << 1;
const DARK: u32 = 1 << 2;
const MID: u32 = 1 << 3;

/// Lightness levels of the paper's histogram.
const LEVELS: usize = 200;

/// Holes with fewer drawn pixels than this have no dominant colour.
const VOTE_MIN: usize = 20;
/// Dominant colour: OKLab (toe) quantised to this step ...
const VOTE_STEP: f64 = 0.03;
/// ... covering at least this share of the hole's core (or drawn) pixels.
const VOTE_SHARE: f64 = 0.5;
/// The steps of a and b that sRGB colours reach, and how many each has.
const VOTE_FROM: [usize; 2] = [8, 6];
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
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Colour {
    pub(crate) lab: [f32; 3],
    tag: u32,
}

impl Colour {
    fn new(lab: [f32; 3], o: &MaskOptions) -> Self {
        let [l, a, b] = lab.map(f64::from);
        let flag = |on: bool, bit: u32| if on { bit } else { 0 };
        Colour {
            lab,
            tag: KNOWN
                | flag(l >= o.light_min && at_most(a, b, o.chroma_max), LIGHT)
                | flag(l < 0.6, DARK)
                | flag(l > 0.3 && l < 0.75, MID),
        }
    }

    fn is_light(&self) -> bool {
        self.tag & LIGHT != 0
    }

    fn is_dark(&self) -> bool {
        self.tag & DARK != 0
    }

    fn level(&self) -> usize {
        ((self.lab[0] as f64 * LEVELS as f64 + 0.5) as usize).min(LEVELS)
    }

    fn key(&self) -> usize {
        let step = |v: f64, from: usize, span: usize| {
            ((v / VOTE_STEP) as usize).clamp(from, from + span - 1) - from
        };
        let [l, a, b] = self.lab.map(f64::from);
        (step(l, 0, 34) * VOTE_SPAN + step(a + 0.5, VOTE_FROM[0], VOTE_SPAN)) * VOTE_SPAN
            + step(b + 0.5, VOTE_FROM[1], VOTE_SPAN)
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

/// Whether every byte of `px` reaches 256 minus that byte of `gap`, for
/// bounds of 128 and up.
fn reaches(px: u32, gap: u32) -> bool {
    ((px & 0x7f7f_7f7f) + gap) & px & 0x8080_8080 == 0x8080_8080
}

/// What the bytes of an opaque sRGB pixel, alpha last, tell about its colour
/// with the default `light_min` and `chroma_max`, also when they are rounded.
fn may_be_light(px: u32) -> bool {
    reaches(px, 0x015a_425b)
}

fn surely_light(px: u32) -> bool {
    reaches(px, 0x011c_1c1c)
}

fn may_be_dark(px: u32) -> bool {
    !(reaches(px, 0x016e_6e6e) || reaches(px | 0xff_00ff, 0x0101_4e01))
}

fn surely_dark(px: u32) -> bool {
    ((px & 0x7f_7f7f) + 0x70_7070) & px & 0x80_8080 == 0
}

/// Two light pixels 7 codes apart in each channel are within `step`.
fn surely_near(a: u32, b: u32) -> bool {
    let apart = (a & 0x7f_7f7f | 0x80_8080) - (b & 0x7f_7f7f) + 0x08_0808;
    apart & 0xf0_f0f0 == 0x80_8080
}

/// An RGBA pixel laid over white in sRGB, rounded.
fn over_white(px: u32) -> u32 {
    let a = px >> 24;
    let over = |shift: u32| {
        let v = (px >> shift & 255) * a + 255 * (255 - a) + 128;
        ((v + (v >> 8)) >> 8) << shift
    };
    over(0) | over(8) | over(16) | 0xff00_0000
}

/// The colours of an image by pixel value, worked out when first asked for.
#[derive(Debug, Clone)]
struct Palette {
    known: Vec<Cell<(u32, Colour)>>,
    spread: u32,
    shift: u32,
    o: MaskOptions,
    /// What pixel values stand for: RGBA, or places in these sRGB colours.
    srgb: Vec<[f32; 4]>,
}

impl Palette {
    /// For RGBA pixels, `n` of them.
    fn of_image(n: usize, o: &MaskOptions) -> Self {
        let bits = n.next_power_of_two().ilog2().clamp(6, 12);
        Palette {
            known: vec![Cell::default(); 1 << bits],
            spread: 0x9e37_79b1,
            shift: 32 - bits,
            o: *o,
            srgb: Vec::new(),
        }
    }

    /// With a place for each pixel value from 0.
    fn of_places(known: Vec<Cell<(u32, Colour)>>, srgb: Vec<[f32; 4]>, o: &MaskOptions) -> Self {
        Palette {
            known,
            spread: 1,
            shift: 0,
            o: *o,
            srgb,
        }
    }

    #[inline(always)]
    fn of(&self, px: u32) -> Colour {
        let slot = &self.known[(px.wrapping_mul(self.spread) >> self.shift) as usize];
        let (known, colour) = slot.get();
        if known == px && colour.tag & KNOWN != 0 {
            colour
        } else {
            let colour = self.evaluate(px);
            slot.set((px, colour));
            colour
        }
    }

    /// Transparent pixels are judged over white (in sRGB, as browsers do).
    #[inline(never)]
    fn evaluate(&self, px: u32) -> Colour {
        let lab = match self.srgb.get(px as usize) {
            Some(&px) => srgb_to_lab(px),
            None => rgba_to_lab(px.to_le_bytes()),
        };
        Colour::new(lab, &self.o)
    }
}

/// Where a scene has the bytes of its pixels.
#[derive(Debug, Clone)]
enum Bytes {
    /// The pixel values are opaque RGBA.
    Values,
    /// A shrunk or translucent image, over white.
    Rounded(Arc<Vec<u32>>),
    /// OKLab planes have none.
    Missing,
}

/// An image as the detector sees it. Clones share the pixels and have a
/// palette each.
#[derive(Debug, Clone)]
pub(crate) struct Scene {
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// RGBA, or places in the palette for a shrunk image or OKLab planes.
    pub(crate) px: Arc<Vec<u32>>,
    bytes: Bytes,
    palette: Palette,
    /// The pixels equal to the one on their left.
    pub(crate) left: Arc<Bits>,
    /// The pixels equal to the one above them.
    up: OnceCell<Bits>,
}

/// The pixels in rows of `w` that equal the one on their left.
fn same_as_left(px: &[u32], w: usize) -> Bits {
    let mut left = Bits::new(w, px.len() / w);
    for (y, row) in px.chunks_exact(w).enumerate() {
        for (k, (left, px)) in left.row_mut(y).iter_mut().zip(row.chunks(64)).enumerate() {
            *left = if k == 0 {
                equal(&px[1..], px) << 1
            } else {
                equal(px, &row[k * 64 - 1..])
            };
        }
    }
    left
}

/// Calls `f` with the values of the pixels of a row that `mask` sets in
/// `from..to`, and how many pixels in a row have each. `same` has the pixels
/// equal to the one on their left.
#[inline]
pub(crate) fn lengths(
    px: &[u32],
    same: &[u64],
    mask: &[u64],
    from: usize,
    to: usize,
    mut f: impl FnMut(u32, usize),
) {
    for (k, inside) in spans(from, to) {
        let mut word = mask[k] & inside;
        let same = same[k];
        while word != 0 {
            let x = word.trailing_zeros();
            let len = 1 + ((word & same) >> x >> 1).trailing_ones();
            f(px[k * 64 + x as usize], len as usize);
            word &= !(u64::MAX >> (64 - x - len));
        }
    }
}

impl Scene {
    fn new(w: usize, px: Vec<u32>, left: Bits, bytes: Bytes, palette: Palette) -> Self {
        Scene {
            w,
            h: left.h,
            px: Arc::new(px),
            bytes,
            palette,
            left: Arc::new(left),
            up: OnceCell::new(),
        }
    }

    /// [`parallel`], where each thread has a scene of its own.
    pub(crate) fn parallel<J: Send, S, T: Send>(
        &self,
        threads: usize,
        jobs: impl Iterator<Item = J> + Send,
        start: impl Fn() -> S + Sync,
        work: impl Fn(&Scene, &mut S, J) -> T + Sync,
    ) -> Vec<T> {
        if threads < 2 {
            let mut state = start();
            return jobs.map(|job| work(self, &mut state, job)).collect();
        }
        let scene = Mutex::new(self.clone());
        let clone = || scene.lock().expect("cloning does not panic").clone();
        let start = || (clone(), start());
        parallel(threads, jobs, start, |(scene, state), job| {
            work(scene, state, job)
        })
    }

    /// Whether some pixels are partly transparent.
    pub(crate) fn is_partly(&self) -> bool {
        let is_partly = |px: &u32| ((px >> 24) as u8).wrapping_add(1) > 1;
        let some = |px: &[u32]| px.iter().fold(false, |some, px| some | is_partly(px));
        !matches!(self.bytes, Bytes::Values) && self.px.chunks(1 << 10).any(some)
    }

    fn up(&self) -> &Bits {
        self.up.get_or_init(|| {
            let mut up = Bits::new(self.w, self.h);
            let rows = self.px.chunks_exact(self.w);
            for (y, (row, above)) in rows.clone().skip(1).zip(rows).enumerate() {
                let words = row.chunks(64).zip(above.chunks(64));
                for (up, (px, above)) in up.row_mut(y + 1).iter_mut().zip(words) {
                    *up = equal(px, above);
                }
            }
            up
        })
    }

    pub(crate) fn of_lab(lab: &Lab, w: usize, h: usize, o: &MaskOptions) -> Self {
        let mut known: Vec<Cell<(u32, Colour)>> = Vec::new();
        let mut px: Vec<u32> = Vec::with_capacity(w * h);
        for i in 0..w * h {
            let lab = [lab.l[i], lab.a[i], lab.b[i]];
            let is = |j: Option<usize>| {
                let id = px[j?];
                (known[id as usize].get().1.lab == lab).then_some(id)
            };
            let same = is(i.checked_sub(1)).or_else(|| is(i.checked_sub(w)));
            px.push(same.unwrap_or_else(|| {
                let id = known.len() as u32;
                known.push(Cell::new((id, Colour::new(lab, o))));
                id
            }));
        }
        let palette = Palette::of_places(known, Vec::new(), o);
        let left = same_as_left(&px, w);
        Scene::new(w, px, left, Bytes::Missing, palette)
    }

    /// A shrunk image, where equal pixels mostly share the place of one.
    /// Several threads work out its light colours ahead, as a page needs
    /// nearly all of them.
    fn of_srgb(srgb: Vec<[f32; 4]>, w: usize, o: &MaskOptions, threads: usize) -> Self {
        let mut latest = [0u32; 1 << 10];
        let mut px = Vec::with_capacity(srgb.len());
        for (i, v) in srgb.iter().enumerate() {
            let hash = v.iter().fold(0u32, |hash, v| {
                (hash ^ v.to_bits()).wrapping_mul(0x9e37_79b1)
            });
            let place = &mut latest[hash as usize >> 22];
            if srgb[*place as usize] != *v {
                *place = i as u32;
            }
            px.push(*place);
        }
        let rounded = srgb.iter().map(|&[r, g, b, a]| {
            let byte = |v: f32| ((a * v + 1.0 - a) * 255.0 + 0.5) as u8;
            u32::from_le_bytes([byte(r), byte(g), byte(b), 255])
        });
        let rounded: Vec<u32> = rounded.collect();
        let mut known = vec![Cell::default(); srgb.len()];
        if threads > 1 {
            let part = portion(known.len(), threads);
            let jobs = (0..known.len()).step_by(part).zip(known.chunks_mut(part));
            parallel(
                threads,
                jobs,
                || (),
                |_, (from, known)| {
                    for (i, known) in (from..).zip(known) {
                        if px[i] == i as u32 && may_be_light(rounded[i]) {
                            known.set((px[i], Colour::new(srgb_to_lab(srgb[i]), o)));
                        }
                    }
                },
            );
        }
        let bytes = Bytes::Rounded(Arc::new(rounded));
        let left = same_as_left(&px, w);
        Scene::new(w, px, left, bytes, Palette::of_places(known, srgb, o))
    }

    fn of_image(img: Rgba<'_>, palette: Palette, threads: usize) -> Self {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let part = w * portion(h, threads);
        let mut px = vec![0; w * h];
        let jobs = img.data().chunks(4 * part).zip(px.chunks_mut(part));
        let parts = parallel(
            threads,
            jobs,
            || (),
            |_, (data, px)| {
                for (px, v) in px.iter_mut().zip(data.chunks_exact(4)) {
                    *px = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
                }
                let all = px.iter().fold(!0, |all, px| all & px);
                (all >= 0xff00_0000, same_as_left(px, w))
            },
        );
        let below = |(is_opaque, mut left): (bool, Bits), (part, more)| {
            left.append(more);
            (is_opaque & part, left)
        };
        let (is_opaque, left) = parts.into_iter().reduce(below).expect("an image has rows");
        let bytes = if is_opaque {
            Bytes::Values
        } else {
            let mut bytes = vec![0; px.len()];
            let jobs = px.chunks(part).zip(bytes.chunks_mut(part));
            parallel(
                threads,
                jobs,
                || (),
                |_, (px, bytes)| {
                    for (bytes, &px) in bytes.iter_mut().zip(px) {
                        *bytes = over_white(px);
                    }
                },
            );
            Bytes::Rounded(Arc::new(bytes))
        };
        Scene::new(w, px, left, bytes, palette)
    }

    /// The bytes of the pixels, when they tell what the options ask.
    fn bytes(&self) -> Option<&[u32]> {
        let (o, usual) = (&self.palette.o, MaskOptions::default());
        let bytes = match &self.bytes {
            Bytes::Values => &self.px[..],
            Bytes::Rounded(bytes) => &bytes[..],
            Bytes::Missing => return None,
        };
        (o.light_min == usual.light_min && o.chroma_max == usual.chroma_max && o.step >= usual.step)
            .then_some(bytes)
    }

    /// The colour of a pixel value of this scene.
    #[inline(always)]
    pub(crate) fn of(&self, px: u32) -> Colour {
        self.palette.of(px)
    }

    #[inline(always)]
    pub(crate) fn colour(&self, i: usize) -> Colour {
        self.of(self.px[i])
    }

    /// The pixels of `among` (without it, all) in `rows` whose colour passes
    /// `test`; both masks have only those rows. It is asked once per run of a
    /// colour, and only where the bytes `may` pass and do not `surely` pass.
    fn select(
        &self,
        rows: Range<usize>,
        among: Option<&Bits>,
        may: impl Fn(u32) -> bool,
        surely: impl Fn(u32) -> bool,
        test: impl Fn(Colour) -> bool,
    ) -> Bits {
        let bytes = self.bytes();
        let mut out = Bits::new(self.w, rows.len());
        for (i, y) in rows.enumerate() {
            let row = &self.px[y * self.w..][..self.w];
            let same = self.left.row(y);
            let (mut was_open, mut was_in) = (0, 0);
            for (k, (out, px)) in out.row_mut(i).iter_mut().zip(row.chunks(64)).enumerate() {
                let mut open = among.map_or(!0 >> (64 - px.len()), |a| a.row(i)[k]);
                let mut sure = 0;
                if let Some(bytes) = bytes.filter(|_| open != 0) {
                    let bytes = &bytes[y * self.w + k * 64..][..px.len()];
                    open &= passing(bytes, same[k], &may);
                    if open != 0 {
                        sure = open & passing(bytes, same[k], &surely);
                        open &= !sure;
                    }
                }
                let follows = open & same[k] & (open << 1 | was_open);
                let passed = ones(open & !follows)
                    .fold(0, |passed, x| passed | u64::from(test(self.of(px[x]))) << x);
                let failed = follows.wrapping_add((passed << 1 | was_in) & follows);
                *out = sure | passed | follows & !failed;
                (was_open, was_in) = (open >> 63, (*out & open) >> 63);
            }
        }
        out
    }

    fn light(&self, rows: Range<usize>, among: Option<&Bits>) -> Bits {
        self.select(rows, among, may_be_light, surely_light, |c| c.is_light())
    }

    /// The pixels of `light` within `band` of the lightness `l`.
    fn like_paper(&self, rows: Range<usize>, light: &Bits, l: f64, band: f64) -> Bits {
        self.select(
            rows,
            Some(light),
            |_| true,
            |_| false,
            |c| (c.lab[0] as f64 - l).abs() <= band,
        )
    }

    fn dark(&self, among: &Bits) -> Bits {
        self.select(0..self.h, Some(among), may_be_dark, surely_dark, |c| {
            c.is_dark()
        })
    }

    /// Calls `f` with the values of the set pixels of `mask` in `from..to`
    /// of row `y`, and how many pixels in a row have each.
    #[inline]
    pub(crate) fn lengths(
        &self,
        mask: &Bits,
        y: usize,
        from: usize,
        to: usize,
        f: impl FnMut(u32, usize),
    ) {
        let px = &self.px[y * self.w..][..self.w];
        lengths(px, self.left.row(y), mask.row(y), from, to, f);
    }

    /// `lengths` by colour.
    fn tally(
        &self,
        mask: &Bits,
        y: usize,
        from: usize,
        to: usize,
        mut f: impl FnMut(Colour, usize),
    ) {
        self.lengths(mask, y, from, to, |px, len| f(self.of(px), len));
    }

    /// Of the pixels of word `k` in row `y`, those equal to the pixels on
    /// their right and below them, or without them.
    fn plain(&self, y: usize, k: usize) -> u64 {
        let left = self.left.row(y);
        let next = left
            .get(k + 1)
            .map_or(1 << ((self.w - 1) % 64), |v| v << 63);
        let below = if y + 1 < self.h {
            self.up().row(y + 1)[k]
        } else {
            !0
        };
        (left[k] >> 1 | next) & below
    }

    /// Whether `i` and the pixels on its right and below it are too close
    /// for an edge between them.
    fn is_flat(&self, i: usize) -> bool {
        let alike = |j: usize| self.px[i] == self.px[j] || self.colour(i).alike(&self.colour(j));
        (i % self.w == self.w - 1 || alike(i + 1))
            && (i + self.w >= self.px.len() || alike(i + self.w))
    }

    /// Of the pixels of word `k` in row `y`, those with another colour within
    /// `STROKE` px on both sides along their row or their column.
    fn may_be_stroke(&self, y: usize, k: usize) -> u64 {
        let left = self.left.row(y);
        let (word, before) = (left[k], k.checked_sub(1).map_or(0, |k| left[k]));
        let after = left.get(k + 1).copied().unwrap_or(0);
        let same_left = word & (word << 1 | before >> 63);
        let same_right = (word >> 1 | after << 63) & (word >> 2 | after << 62);
        let up = |y: usize| if y < self.h { self.up().row(y)[k] } else { 0 };
        let same_above = up(y) & y.checked_sub(1).map_or(0, up);
        let same_below = up(y + 1) & up(y + 2);
        !(same_left | same_right) | !(same_above | same_below)
    }

    /// Whether `i` has a ground.
    fn is_stroke(&self, i: usize) -> bool {
        let (x, y) = (i % self.w, i / self.w);
        let least = self.colour(i).lab[0] as f64 + STROKE_CONTRAST;
        let lit = |j: usize| self.colour(j).lab[0] as f64 >= least;
        let between = |before: usize, after: usize, step: usize| {
            (1..=before.min(STROKE as usize)).any(|d| lit(i - d * step))
                && (1..=after.min(STROKE as usize)).any(|d| lit(i + d * step))
        };
        between(x, self.w - 1 - x, 1) || self.w > 1 && between(y, self.h - 1 - y, self.w)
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

/// The part of an image inside its frame, and the pixels along the border
/// of that part.
#[derive(Debug, PartialEq)]
struct Frame {
    rows: Range<usize>,
    cols: Range<usize>,
    border: usize,
    light: usize,
}

impl Frame {
    fn of_pixels(w: usize, h: usize, o: &MaskOptions, colour: impl Fn(usize) -> Colour) -> Self {
        let row = |y: usize| (y * w..(y + 1) * w).map(&colour).collect();
        let column = |x: usize| (0..h).map(|y| colour(y * w + x)).collect();
        Frame::find(w, h, o, row, column)
    }

    /// That of a shrunk image, from the few lines it takes.
    fn of_shrunk(small: &Shrunk<'_>, w: usize, h: usize, o: &MaskOptions) -> Self {
        let colours = |line: Vec<[f32; 4]>| {
            let colour = |px| Colour::new(srgb_to_lab(px), o);
            line.into_iter().map(colour).collect()
        };
        let row = |y: usize| colours(small.row(y));
        let column = |x: usize| colours(small.column(x));
        Frame::find(w, h, o, row, column)
    }

    /// A thin frame: on each side, uniform lines that are not paper,
    /// followed by a line that mostly is. A side whose uniform lines are
    /// followed by ink (text at the frame) counts when the opposite side has
    /// a frame of the same width. A side whose lines stay uniform and dark
    /// past `min(w, h) / 40` (at least 3) has none. `row` and `column` give
    /// the colours of a line.
    fn find(
        w: usize,
        h: usize,
        o: &MaskOptions,
        row: impl Fn(usize) -> Vec<Colour>,
        column: impl Fn(usize) -> Vec<Colour>,
    ) -> Self {
        let max = (w.min(h) / 40).max(3).min(w.min(h).saturating_sub(1));
        let mut lines: [Vec<Vec<Colour>>; 4] = Default::default();
        let found: [(usize, bool); 4] = std::array::from_fn(|side| {
            let end = (0..=max).find_map(|d| {
                let line = match side {
                    0 => row(d),
                    1 => row(h - 1 - d),
                    2 => column(d),
                    _ => column(w - 1 - d),
                };
                let end = ends_frame(&line, o);
                lines[side].push(line);
                end.map(|is_paper| (d, is_paper))
            });
            end.unwrap_or((0, false))
        });
        let sides: [usize; 4] = std::array::from_fn(|s| match (found[s], found[s ^ 1]) {
            ((d, true), _) => d,
            ((d, false), (e, true)) if d == e => d,
            _ => 0,
        });
        let [top, bottom, left, right] = if sides[0] + sides[1] >= h || sides[2] + sides[3] >= w {
            [0; 4]
        } else {
            sides
        };

        let (rows, cols) = (top..h - bottom, left..w - right);
        let (iw, ih) = (cols.len(), rows.len());
        let light = |side: usize, d: usize, part: Range<usize>| {
            lines[side][d][part].iter().filter(|c| c.is_light()).count()
        };
        let between = rows.start + 1..rows.end.max(rows.start + 2) - 1;
        let light = light(0, top, cols.clone())
            + if ih > 1 {
                light(1, bottom, cols.clone())
            } else {
                0
            }
            + light(2, left, between.clone())
            + if iw > 1 { light(3, right, between) } else { 0 };
        Frame {
            border: iw * ih.min(2) + ih.saturating_sub(2) * iw.min(2),
            light,
            rows,
            cols,
        }
    }
}

/// Whether a line is no more of a frame, and then, whether it is paper.
fn ends_frame(line: &[Colour], o: &MaskOptions) -> Option<bool> {
    if 2 * line.iter().filter(|c| c.is_light()).count() >= line.len() {
        return Some(true);
    }
    let mut mean = [0.0f64; 3];
    for c in line {
        for (sum, v) in mean.iter_mut().zip(c.lab) {
            *sum += v as f64;
        }
    }
    let mean = mean.map(|v| v / line.len() as f64);
    let near = |c: &&Colour| c.apart(mean) <= o.step * o.step;
    (10 * line.iter().filter(near).count() < 9 * line.len()).then_some(false)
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
    fn find(scene: &Scene, frame: Frame, o: &MaskOptions) -> Self {
        let (w, h) = (scene.w, scene.h);
        let Frame { rows, cols, .. } = frame;
        let light = scene.light(0..h, None);
        let mut inside = Bits::new(w, h);
        for y in rows.clone() {
            inside.fill(y, cols.start, cols.end);
        }
        let inside = inside.zip(&light, |a, b| a & b);
        let far = o.step * o.step;
        let bytes = scene.bytes();
        let near = |i: usize, j: usize| {
            scene.px[i] == scene.px[j]
                || bytes.is_some_and(|px| surely_near(px[i], px[j]))
                || scene.colour(i).apart(scene.colour(j).lab.map(f64::from)) <= far
        };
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
            |y, from, to| (y * w + from..y * w + to).any(|i| near(i, i - w)),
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

        let mut levels = [0usize; LEVELS + 1];
        for y in rows.clone() {
            scene.tally(&edge, y, 0, w, |c, len| levels[c.level()] += len);
        }
        let (share, l) = flat_share(&levels, o.paper_band);
        let alike = scene.like_paper(0..h, &light, l, o.paper_band);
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
            border_light_frac: if frame.border > 0 {
                frame.light as f64 / frame.border as f64
            } else {
                0.0
            },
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
    pub(crate) fn of(img: Rgba<'_>, o: &MaskOptions, threads: usize) -> Option<Self> {
        let palette = Palette::of_image(img.pixels(), o);
        let Some((w, h)) = mask_size(img.width(), img.height()) else {
            let (w, h) = (img.width() as usize, img.height() as usize);
            let colour = |i: usize| {
                let px = &img.data()[4 * i..][..4];
                palette.of(u32::from_le_bytes([px[0], px[1], px[2], px[3]]))
            };
            let frame = Frame::of_pixels(w, h, o, colour);
            if frame.light == 0 {
                return None;
            }
            let scene = Scene::of_image(img, palette, threads);
            let found = find_page(&scene, frame, o)?;
            return Some(Page { scene, found });
        };
        let small = Shrunk::new(img, w, h);
        let (w, h) = (w as usize, h as usize);
        let frame = Frame::of_shrunk(&small, w, h, o);
        if frame.light == 0 {
            return None;
        }
        let found = find_page(&Scene::of_srgb(small.all(threads), w, o, threads), frame, o)?;
        let scene = Scene::of_image(img, palette, threads);
        let found = found.scaled(&scene, o, threads);
        Some(Page { scene, found })
    }
}

impl Found {
    /// The masks at the size of `scene`, where paper-coloured pixels next
    /// to the paper join it.
    fn scaled(&self, scene: &Scene, o: &MaskOptions, threads: usize) -> Self {
        let (near_edge, near_closed) = (self.edge.grow(1), self.closed.grow(1));
        let some = |scene: &Scene, _: &mut (), rows: Range<usize>| {
            let scaled = |mask: &Bits| mask.scaled(scene.w, scene.h, rows.clone());
            let (mut edge, mut closed) = (scaled(&self.edge), scaled(&self.closed));
            let (by_edge, by_closed) = (scaled(&near_edge), scaled(&near_closed));
            let beside = by_closed.zip(&closed, |by, c| by & !c);
            let light = edge.zip(&by_edge, |e, by| e | by);
            let light = light.zip(&beside, |l, by| l | by);
            let light = scene.light(rows.clone(), Some(&light));
            edge = edge.zip(&light, |e, l| e & l);
            let beside = beside.zip(&by_edge.zip(&edge, |by, e| by & !e), |c, e| c | e);
            let beside = beside.zip(&light, |by, l| by & l);
            let paper = scene.like_paper(rows.clone(), &beside, self.stats.paper_l, o.paper_band);
            edge = edge.zip(&by_edge.zip(&paper, |by, p| by & p), |e, p| e | p);
            closed = closed.zip(&by_closed.zip(&paper, |by, p| by & p), |c, p| c | p);
            Found {
                edge,
                closed,
                solid: scaled(&self.solid),
                tinted: scaled(&self.tinted),
                stats: self.stats,
            }
        };
        let below = |mut all: Found, more: Found| {
            all.edge.append(more.edge);
            all.closed.append(more.closed);
            all.solid.append(more.solid);
            all.tinted.append(more.tinted);
            all
        };
        let parts = scene.parallel(threads, bands(scene.h, threads), || (), some);
        parts.into_iter().reduce(below).expect("an image has rows")
    }
}

pub(crate) fn find(scene: &Scene, o: &MaskOptions) -> Found {
    let frame = Frame::of_pixels(scene.w, scene.h, o, |i| scene.colour(i));
    judge(scene, Paper::find(scene, frame, o), o, true)
}

/// `find` for a caller that only wants pages.
fn find_page(scene: &Scene, frame: Frame, o: &MaskOptions) -> Option<Found> {
    let paper = Paper::find(scene, frame, o);
    if !paper.is_one_colour(o) {
        return None;
    }
    Some(judge(scene, paper, o, false)).filter(|f| f.stats.is_page)
}

fn judge(scene: &Scene, paper: Paper, o: &MaskOptions, exact: bool) -> Found {
    let n = (scene.w * scene.h) as f64;
    let (mut closed, mut solid, mut tinted, ink) = classify(scene, &paper, o, exact);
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

/// Connected pixels that are not paper, and how many there are.
struct Hole<'a> {
    runs: &'a [Run],
    all: usize,
    /// Those not of the paper's lightness ...
    drawn: usize,
    /// ... and of these, those in the core and the dark ones.
    thick: usize,
    dark: usize,
}

impl Hole<'_> {
    /// The words its runs touch: the row, the place in it, the bits.
    fn words(&self) -> impl Iterator<Item = (usize, usize, u64)> + '_ {
        self.runs.iter().flat_map(|r| {
            spans(r.from as usize, r.to as usize).map(move |(k, inside)| (r.y as usize, k, inside))
        })
    }

    fn count(&self, mask: &Bits) -> usize {
        self.words()
            .map(|(y, k, inside)| (mask.row(y)[k] & inside).count_ones() as usize)
            .sum()
    }

    fn fill(&self, mask: &mut Bits) {
        for r in self.runs {
            mask.fill(r.y as usize, r.from as usize, r.to as usize);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    Photo,
    Ink,
    /// Ink only as a flat mark: not counted toward `min_ink`.
    Mark,
}

/// The holes of the paper.
struct Holes<'a> {
    scene: &'a Scene,
    o: &'a MaskOptions,
    paper: &'a Paper,
    n: f64,
    /// Drawn pixels, those that survive the `thin_radius` erosion, and the
    /// dark ones (all of them until `classify` looks at the colours).
    rest: Bits,
    core: Bits,
    dark: Bits,
    /// Drawn pixels in a thin stroke, in the rows asked for so far.
    strokes: Bits,
    known: Vec<bool>,
    /// Pixel counts per quantised colour (zero between uses).
    counts: Vec<u32>,
    touched: Vec<u32>,
}

impl Holes<'_> {
    fn measure<'b>(&self, blobs: &'b Blobs) -> Vec<Hole<'b>> {
        let measured = |runs: &'b [Run]| {
            let mut hole = Hole {
                runs,
                all: runs.iter().map(|r| (r.to - r.from) as usize).sum(),
                drawn: 0,
                thick: 0,
                dark: 0,
            };
            hole.drawn = hole.count(&self.rest);
            hole.thick = hole.count(&self.core);
            hole.dark = hole.count(&self.dark);
            hole
        };
        blobs.iter().map(measured).collect()
    }

    fn is_thin(&self, hole: &Hole) -> bool {
        (hole.thick as f64) < self.o.thin_share * hole.drawn as f64
    }

    fn is_small(&self, hole: &Hole) -> bool {
        hole.drawn as f64 <= self.o.small_hole * self.n
    }

    /// May have a dominant colour, and vote.
    fn votes(&self, hole: &Hole) -> bool {
        hole.drawn as f64 <= self.o.max_ink * self.n
    }

    /// Has enough paper inside for a large area of it.
    fn may_split(&self, hole: &Hole) -> bool {
        let paper = hole.all - hole.drawn;
        paper > 0 && paper as f64 >= self.o.enclosed_min * self.n
    }

    /// Whether the verdicts on `holes` can add up to `min_ink`. A hole too
    /// large to vote only has ink in the parts it may split into.
    fn may_have_ink(&self, holes: &[Hole]) -> bool {
        let may_be_ink = |h: &Hole| self.is_thin(h) || self.is_small(h) || self.votes(h);
        let most = |holes: &[Hole]| -> usize {
            let ink = holes.iter().filter(|h| may_be_ink(h));
            ink.map(|h| h.dark).sum()
        };
        let is_enough = |ink: usize| ink as f64 / self.n >= self.o.min_ink;
        let ink = most(holes);
        let large: Vec<&Hole> = holes
            .iter()
            .filter(|h| !may_be_ink(h) && self.may_split(h))
            .collect();
        is_enough(ink)
            || !large.is_empty() && {
                let parts = self.split(&large, &mut Bits::new(self.scene.w, self.scene.h));
                is_enough(ink + most(&self.measure(&Blobs::of(&parts, 0))))
            }
    }

    /// The parts of `graphics`: what is drawn, with the small areas of paper
    /// in it (letters). The large ones go to `page`.
    fn split(&self, graphics: &[&Hole], page: &mut Bits) -> Bits {
        let mut area = Bits::new(self.scene.w, self.scene.h);
        for hole in graphics {
            hole.fill(&mut area);
        }
        let mut parts = area.zip(&self.rest, |a, r| a & r);
        let white = Blobs::of(&area.zip(&self.paper.alike, |a, p| a & p), 0);
        for hole in self.measure(&white) {
            let large = hole.all as f64 >= self.o.enclosed_min * self.n;
            hole.fill(if large { &mut *page } else { &mut parts });
        }
        parts
    }

    fn verdict(&mut self, hole: &Hole) -> Verdict {
        let (thin, small) = (self.is_thin(hole), self.is_small(hole));
        if thin || !self.votes(hole) || small && hole.thick < TEXTURE_CORE {
            return if thin || small {
                Verdict::Ink
            } else {
                Verdict::Photo
            };
        }
        if !small && !self.is_neutral(hole) {
            return if hole.all == hole.drawn && self.is_flat(hole) {
                Verdict::Mark
            } else {
                Verdict::Photo
            };
        }
        let textured = self.colours(hole).1 >= TEXTURE_SPREAD
            && !self.is_flat(hole)
            && (small || (self.lettering(hole) as f64) < TINT_TEXT * hole.drawn as f64);
        if textured {
            Verdict::Photo
        } else {
            Verdict::Ink
        }
    }

    /// Whether the hole is a flat graphic around large areas of paper.
    fn is_graphic(&self, hole: &Hole) -> bool {
        self.may_split(hole)
            && self.is_mostly_flat(
                hole,
                |y, k| self.rest.row(y)[k],
                hole.drawn,
                self.o.graphic_flat,
            )
    }

    fn is_neutral(&self, hole: &Hole) -> bool {
        let o = self.o;
        let limit = if 2 * hole.dark > hole.drawn {
            o.ink_chroma_dark
        } else {
            o.ink_chroma
        };
        let drawn = hole.drawn as f64;
        let (mut chroma, mut mid) = (0.0, 0);
        for r in hole.runs {
            let (y, from, to) = (r.y as usize, r.from as usize, r.to as usize);
            self.scene.tally(&self.rest, y, from, to, |c, len| {
                chroma += c.chroma() * len as f64;
                mid += if c.tag & MID != 0 { len } else { 0 };
            });
            if chroma > limit * drawn * (1.0 + 1e-6) {
                return false;
            }
        }
        chroma / drawn <= limit && mid as f64 / drawn <= o.ink_midtones
    }

    /// Mean OKLab chroma of the drawn pixels.
    fn chroma(&self, hole: &Hole) -> f64 {
        let mut chroma = 0.0;
        for r in hole.runs {
            let (y, from, to) = (r.y as usize, r.from as usize, r.to as usize);
            self.scene.tally(&self.rest, y, from, to, |c, len| {
                chroma += c.chroma() * len as f64;
            });
        }
        chroma / hole.drawn as f64
    }

    /// The quantised colours of the hole's core pixels (its drawn pixels
    /// when it has too few core pixels): the one covering at least
    /// `VOTE_SHARE` of them; and the spread of the core pixels and the
    /// paper inside, as one more colour: the number of equally common
    /// colours with the same chance that two pixels match (0 with fewer
    /// than `TEXTURE_CORE` core pixels).
    fn colours(&mut self, hole: &Hole) -> (Option<usize>, f64) {
        let (mask, total) = if hole.thick >= VOTE_MIN {
            (&self.core, hole.thick)
        } else {
            (&self.rest, hole.drawn)
        };
        if total < VOTE_MIN {
            return (None, 0.0);
        }
        self.counts.resize(VOTE_KEYS, 0);
        let (counts, touched) = (&mut self.counts, &mut self.touched);
        for r in hole.runs {
            let (y, from, to) = (r.y as usize, r.from as usize, r.to as usize);
            self.scene.tally(mask, y, from, to, |c, len| {
                let key = c.key();
                if counts[key] == 0 {
                    touched.push(key as u32);
                }
                counts[key] += len as u32;
            });
        }
        let (mut best, mut top, mut matches) = (0, 0, 0.0);
        for k in touched.drain(..).map(|k| k as usize) {
            let c = std::mem::take(&mut counts[k]);
            matches += c as f64 * c as f64;
            if c > top || (c == top && k < best) {
                (best, top) = (k, c);
            }
        }
        let dominant = top as f64 >= VOTE_SHARE * total as f64;
        let spread = if hole.thick >= TEXTURE_CORE {
            let paper = (hole.all - hole.drawn) as f64;
            (total as f64 + paper).powi(2) / (matches + paper * paper)
        } else {
            0.0
        };
        (dominant.then_some(best), spread)
    }

    /// Whether at least `share` of the hole's `total` pixels in `judged`
    /// are flat.
    fn is_mostly_flat(
        &self,
        hole: &Hole,
        judged: impl Fn(usize, usize) -> u64,
        total: usize,
        share: f64,
    ) -> bool {
        let enough = share * total as f64;
        let (mut flat, mut left) = (0, total);
        for (y, k, inside) in hole.words() {
            let judged = judged(y, k) & inside;
            let plain = judged & self.scene.plain(y, k);
            let at = y * self.scene.w + k * 64;
            let by_colour = ones(judged & !plain).filter(|x| self.scene.is_flat(at + x));
            flat += plain.count_ones() as usize + by_colour.count();
            left -= judged.count_ones() as usize;
            if flat as f64 >= enough || ((flat + left) as f64) < enough {
                break;
            }
        }
        flat as f64 >= enough
    }

    fn find_strokes(&mut self, rows: Range<usize>) {
        for y in rows {
            if std::mem::replace(&mut self.known[y], true) {
                continue;
            }
            for (k, found) in self.strokes.row_mut(y).iter_mut().enumerate() {
                let at = y * self.scene.w + k * 64;
                *found = ones(self.rest.row(y)[k] & self.scene.may_be_stroke(y, k))
                    .filter(|x| self.scene.is_stroke(at + x))
                    .fold(0, |found, x| found | 1 << x);
            }
        }
    }

    /// The drawn pixels of word `k` in row `y` in a stroke or next to one.
    fn lined(&self, y: usize, k: usize) -> u64 {
        let h = self.scene.h;
        if y == h || k == self.rest.stride {
            return 0;
        }
        let near = (y.saturating_sub(1)..(y + 2).min(h)).fold(0, |near, y| {
            let row = self.strokes.row(y);
            let before = k.checked_sub(1).map_or(0, |k| row[k] >> 63);
            let after = row.get(k + 1).map_or(0, |v| v << 63);
            near | row[k] | row[k] << 1 | before | row[k] >> 1 | after
        });
        near & self.rest.row(y)[k]
    }

    /// Whether the hole's drawn pixels are flat: those outside strokes in a
    /// ground that carries strokes, not judged next to a stroke.
    fn is_flat(&mut self, hole: &Hole) -> bool {
        let [first, last] = [hole.runs[0], hole.runs[hole.runs.len() - 1]].map(|r| r.y as usize);
        self.find_strokes(first.saturating_sub(1)..(last + 3).min(self.scene.h));
        let ground = |y: usize, k: usize| self.rest.row(y)[k] & !self.lined(y, k);
        let judged = |y: usize, k: usize| {
            let right = self.lined(y, k) >> 1 | self.lined(y, k + 1) << 63;
            ground(y, k) & !right & !self.lined(y + 1, k)
        };
        let (mut outside, mut total) = (0, 0);
        for (y, k, inside) in hole.words() {
            outside += (ground(y, k) & inside).count_ones() as usize;
            total += (judged(y, k) & inside).count_ones() as usize;
        }
        let share = self.o.mark_flat;
        if total > 0 && (hole.drawn - outside) as f64 >= STROKE_SHARE * hole.drawn as f64 {
            self.is_mostly_flat(hole, judged, total, share)
        } else {
            self.is_mostly_flat(hole, |y, k| self.rest.row(y)[k], hole.drawn, share)
        }
    }

    /// Dark pixels in a stroke on paper.
    fn lettering(&self, hole: &Hole) -> usize {
        let (scene, w) = (self.scene, self.scene.w);
        let on_paper = |i: usize| {
            let ground = scene.ground(i);
            ground.is_some_and(|g| self.paper.alike.get(g % w, g / w))
        };
        hole.words()
            .map(|(y, k, inside)| {
                ones(self.dark.row(y)[k] & inside)
                    .filter(|x| on_paper(y * w + k * 64 + x))
                    .count()
            })
            .sum()
    }

    /// Whether the hole's text is at least `TINT_TEXT` of its drawn pixels.
    fn has_text(&self, hole: &Hole) -> bool {
        let words = || {
            hole.words().map(|(y, k, inside)| {
                let dark = self.core.row(y)[k] & self.dark.row(y)[k] & inside;
                (y * self.scene.w + k * 64, dark)
            })
        };
        let enough = TINT_TEXT * hole.drawn as f64;
        let mut left: usize = words().map(|(_, dark)| dark.count_ones() as usize).sum();
        let mut found = 0;
        for (at, dark) in words() {
            if found as f64 >= enough || ((found + left) as f64) < enough {
                break;
            }
            found += ones(dark)
                .filter(|x| self.scene.is_text(at + x, self.o))
                .count();
            left -= dark.count_ones() as usize;
        }
        found as f64 >= enough
    }

    /// The dominant colours that can change a verdict: none do unless one
    /// is that of a photo or of solid ink.
    fn vote(&mut self, holes: &[(Hole, Verdict)]) -> Vec<Option<usize>> {
        let mut colours = vec![None; holes.len()];
        if !self.o.colour_vote {
            return colours;
        }
        let share = self.o.solid_share;
        for telling in [true, false] {
            for (colour, (hole, verdict)) in colours.iter_mut().zip(holes) {
                let tells =
                    *verdict == Verdict::Photo || hole.thick as f64 >= share * hole.drawn as f64;
                if tells == telling && self.votes(hole) {
                    *colour = self.colours(hole).0;
                }
            }
            if colours.iter().all(Option::is_none) {
                break;
            }
        }
        colours
    }

    /// The colour vote: holes of one dominant colour take the treatment that
    /// covers more of their drawn pixels. Dark neutral ink (text) stays ink,
    /// so a dark photo never drags text into the dim. Returns the dark ink.
    fn settle(
        &mut self,
        holes: &[(Hole, Verdict)],
        out: &mut Bits,
        solid: &mut Bits,
        tinted: &mut Bits,
    ) -> usize {
        #[derive(Default, Clone, Copy)]
        struct Tally {
            ink: usize,
            photo: usize,
            thick: usize,
            dark: usize,
        }
        let o = self.o;
        let colours = self.vote(holes);
        let voted = colours.iter().any(Option::is_some);
        let mut tallies = vec![Tally::default(); if voted { VOTE_KEYS } else { 0 }];
        for ((hole, verdict), k) in holes.iter().zip(&colours) {
            let Some(k) = *k else { continue };
            let t = &mut tallies[k];
            if *verdict == Verdict::Photo {
                t.photo += hole.drawn;
            } else {
                t.ink += hole.drawn;
            }
            t.thick += hole.thick;
            t.dark += hole.dark;
        }
        let is_solid = |thick: usize, dark: usize, drawn: usize| {
            2 * dark > drawn && thick as f64 >= o.solid_share * drawn as f64
        };
        let mut dark_ink = 0;
        let mut area: Option<Bits> = None;
        for ((hole, verdict), k) in holes.iter().zip(&colours) {
            let is_ink = *verdict != Verdict::Photo;
            let group = k.map(|k| tallies[k]);
            let stays =
                || is_ink && 2 * hole.dark > hole.drawn && self.chroma(hole) <= o.ink_chroma;
            if !group.map_or(is_ink, |t| t.ink >= t.photo || stays()) {
                continue;
            }
            if *verdict != Verdict::Mark {
                dark_ink += hole.dark;
            }
            hole.fill(out);
            if !o.colour_vote {
                continue;
            }
            let own = is_solid(hole.thick, hole.dark, hole.drawn);
            let shared = group.map_or(own, |t| is_solid(t.thick, t.dark, t.ink + t.photo));
            let is_solid_ink = if own != shared && self.chroma(hole) > o.ink_chroma {
                shared
            } else {
                own
            };
            if is_solid_ink {
                hole.fill(solid);
            }
            if self.has_text(hole) {
                let area = area.get_or_insert_with(|| self.core.grow(o.thin_radius));
                for (y, k, inside) in hole.words() {
                    let drawn = !self.paper.alike.row(y)[k] & inside;
                    tinted.row_mut(y)[k] |= area.row(y)[k] & drawn;
                }
            }
        }
        dark_ink
    }
}

/// Paper-coloured pixels enclosed by ink take no part in a hole's
/// statistics: the hole is judged by what is drawn on the paper. A non-ink
/// hole that is a flat graphic gets a second pass: its large paper-coloured
/// areas are page, and its drawn pixels are split into their own components
/// and judged again. Frame pixels belong to no hole, so a frame does not
/// join the holes along it into one. Returns the page, its solid and tinted
/// parts and the dark ink on it, in pixels. Unless `exact`, stops with none
/// once that ink cannot reach `min_ink`.
fn classify(
    scene: &Scene,
    paper: &Paper,
    o: &MaskOptions,
    exact: bool,
) -> (Bits, Bits, Bits, usize) {
    let (w, h, n) = (scene.w, scene.h, (scene.w * scene.h) as f64);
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
        n,
        core: rest.shrink(o.thin_radius),
        dark: rest.clone(),
        rest,
        strokes: Bits::new(w, h),
        known: vec![false; h],
        counts: Vec::new(),
        touched: Vec::new(),
    };
    let blobs = Blobs::of(&unseen, 0);
    let mut found = holes.measure(&blobs);
    if !exact && !holes.may_have_ink(&found) {
        return (out, solid, tinted, 0);
    }
    holes.dark = scene.dark(&holes.rest);
    for hole in &mut found {
        hole.dark = hole.count(&holes.dark);
    }
    if !exact && !holes.may_have_ink(&found) {
        return (out, solid, tinted, 0);
    }

    let (mut judged, mut graphics) = (Vec::new(), Vec::new());
    for hole in found {
        match holes.verdict(&hole) {
            Verdict::Photo if holes.is_graphic(&hole) => graphics.push(hole),
            verdict => judged.push((hole, verdict)),
        }
    }
    let parts = Blobs::of(
        &holes.split(&graphics.iter().collect::<Vec<_>>(), &mut out),
        0,
    );
    for hole in holes.measure(&parts) {
        let verdict = holes.verdict(&hole);
        judged.push((hole, verdict));
    }
    let ink = holes.settle(&judged, &mut out, &mut solid, &mut tinted);
    (out, solid, tinted, ink)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An opaque colour in 0..=255 and the pixel it is rounded to.
    fn rounded(rgb: [f32; 3]) -> (u32, Colour) {
        let [r, g, b] = rgb.map(|v| v.round() as u32);
        let lab = srgb_to_lab([rgb[0] / 255.0, rgb[1] / 255.0, rgb[2] / 255.0, 1.0]);
        let px = r | g << 8 | b << 16 | 0xff00_0000;
        (px, Colour::new(lab, &MaskOptions::default()))
    }

    #[test]
    fn rounded_bytes_agree_with_the_colour() {
        let check = |rgb| {
            let (px, c) = rounded(rgb);
            assert!(may_be_light(px) || !c.is_light(), "{rgb:?}");
            assert!(c.is_light() || !surely_light(px), "{rgb:?}");
            assert!(may_be_dark(px) || !c.is_dark(), "{rgb:?}");
            assert!(c.is_dark() || !surely_dark(px), "{rgb:?}");
        };
        for bound in [144.0, 146.0, 165.0, 166.0, 178.0, 190.0, 228.0] {
            for at in [bound - 0.51, bound - 0.5] {
                check([at; 3]);
                for i in 0..171 * 171 {
                    let (u, v) = ((i / 171) as f32 * 1.5, (i % 171) as f32 * 1.5);
                    check([at, u, v]);
                    check([u, at, v]);
                    check([u, v, at]);
                }
            }
        }
    }

    #[test]
    fn near_rounded_bytes_are_near_colours() {
        let o = MaskOptions::default();
        for i in 0..18 * 18 * 18 {
            let at = [i / 324, i / 18 % 18, i % 18].map(|v| (165 + 5 * v) as f32);
            for corner in 0..8 {
                let ends = [0, 1, 2].map(|c| match corner >> c & 1 {
                    0 => [at[c] + 0.49, at[c] - 7.5],
                    _ => [at[c] - 0.5, (at[c] + 8.49).min(255.0)],
                });
                let [(a, one), (b, other)] = [0, 1].map(|k| rounded(ends.map(|e| e[k])));
                assert!(surely_near(a, b));
                let apart = one.apart(other.lab.map(f64::from));
                let light = one.is_light() && other.is_light();
                assert!(!light || apart <= o.step * o.step, "{ends:?}");
            }
        }
        for c in 0..3 {
            let mut other = [200.0; 3];
            for far in [192.0, 209.0] {
                other[c] = far;
                assert!(!surely_near(rounded([200.0; 3]).0, rounded(other).0));
            }
        }
    }

    #[test]
    fn over_white_rounds_to_the_nearest_level() {
        for a in 0..=255u32 {
            for c in 0..=255u32 {
                let rgb = [c, 255 - c, c ^ 85];
                let over = |c: u32| ((c * a + 255 * (255 - a)) as f64 / 255.0).round() as u32;
                let place = |[r, g, b]: [u32; 3], a: u32| r | g << 8 | b << 16 | a << 24;
                let want = place(rgb.map(over), 255);
                assert_eq!(over_white(place(rgb, a)), want, "{c} at {a}");
            }
        }
    }

    #[test]
    fn plain_pixels_match_their_right_and_lower_neighbours() {
        for (w, h) in [(150, 9), (128, 5), (64, 3), (1, 4)] {
            let level = |x: usize, y: usize| match y {
                0..=1 => 90,
                2..=3 => y as u8,
                _ => (x / 3 * y % 2) as u8,
            };
            let data: Vec<u8> = (0..w * h)
                .flat_map(|i| [level(i % w, i / w), 7, 7, 255])
                .collect();
            let img = Rgba::new(w as u32, h as u32, &data).unwrap();
            let palette = Palette::of_image(w * h, &MaskOptions::default());
            let scene = Scene::of_image(img, palette, 2);
            for i in 0..w * h {
                let (x, y) = (i % w, i / w);
                let right = x + 1 == w || level(x + 1, y) == level(x, y);
                let below = y + 1 == h || level(x, y + 1) == level(x, y);
                let is_plain = scene.plain(y, x / 64) >> (x % 64) & 1 == 1;
                assert_eq!(is_plain, right && below, "{x},{y} of {w}x{h}");
            }
        }
    }

    #[test]
    fn frame_of_a_shrunk_image() {
        let data: Vec<u8> = (0..960 * 640)
            .flat_map(|i| {
                let (x, y) = (i % 960, i / 960);
                let is_inside = (12..960 - 16).contains(&x) && (4..640 - 8).contains(&y);
                let is_ink = x < 40 && y < 30
                    || (200..240).contains(&x) && y > 600
                    || x > 900 && (100..120).contains(&y);
                match (is_inside, is_ink) {
                    (false, _) => [20, 30, 60, 255],
                    (_, true) => [0, 0, 0, 255],
                    _ => [255; 4],
                }
            })
            .collect();
        let (w, h, o) = (480, 320, MaskOptions::default());
        let small = Shrunk::new(Rgba::new(960, 640, &data).unwrap(), 480, 320);
        let frame = Frame::of_shrunk(&small, w, h, &o);
        assert_eq!((&frame.rows, &frame.cols), (&(2..316), &(6..472)));

        let scene = Scene::of_srgb(small.all(1), w, &o, 1);
        let mut ring = Vec::new();
        for y in 2..316 {
            for x in 6..472 {
                if y == 2 || y == 315 || x == 6 || x == 471 {
                    ring.push(scene.colour(y * w + x));
                }
            }
        }
        let light = ring.iter().filter(|c| c.is_light()).count();
        assert_eq!((frame.border, frame.light), (ring.len(), light));
        assert_eq!(frame, Frame::of_pixels(w, h, &o, |i| scene.colour(i)));
    }
}
