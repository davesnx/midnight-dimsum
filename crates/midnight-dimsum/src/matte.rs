//! `textInvert` of a page from bytes to bytes: what
//! [`crate::transforms::text_invert`] computes on planes, with the pixels of
//! one colour sharing its result.

use std::cell::{Cell, OnceCell};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bits::{Bits, Blobs, Run, lowest, ones, passing, spans};
use crate::color::{
    DECODE, decode_f32, encode8_f32, length, linear_to_lab, linear_to_srgb, smoothstep,
    srgb_to_linear,
};
use crate::context::Context;
use crate::direct::{Census, Dimmed, Luma, Tone, opacity};
use crate::image::Rgba;
use crate::mask::{SEAM, SEAM_CHROMA, SEAM_DARK};
use crate::page::{Found, Page, Scene, lengths};
use crate::threads::{self, bands, parallel, portion};
use crate::transforms::{
    Exposure, NEUTRAL, PAPER_BAND, PAPER_RADIUS, TINT_RAMP, UNMIX_RADIUS, UNMIX_TOLERANCE,
    invert_pixel, keep_weight, text_invert_context,
};

/// A direct-mapped cache.
struct Memo<V> {
    slots: Vec<Cell<Option<(u32, V)>>>,
    shift: u32,
}

impl<V: Copy> Memo<V> {
    /// For up to `n` keys, in at most `1 << most` slots.
    fn new(n: usize, most: u32) -> Self {
        let bits = n.next_power_of_two().ilog2().clamp(1, most);
        Memo {
            slots: vec![Cell::new(None); 1 << bits],
            shift: 32 - bits,
        }
    }

    #[inline]
    fn get(&self, key: u32, make: impl FnOnce() -> V) -> V {
        let slot = &self.slots[(key.wrapping_mul(0x9e37_79b1) >> self.shift) as usize];
        match slot.get() {
            Some((known, v)) if known == key => v,
            _ => {
                let v = make();
                slot.set(Some((key, v)));
                v
            }
        }
    }
}

/// [`crate::mask::feather`] of a mask, one pixel at a time.
struct Soft<'a> {
    closed: &'a Bits,
    known: Memo<f32>,
}

impl Soft<'_> {
    fn at(&self, x: usize, y: usize) -> f32 {
        let b = self.closed;
        let rows = |dy: usize| (y + dy).checked_sub(2).filter(|&y| y < b.h);
        let grid = || {
            [0, 1, 2, 3, 4].map(|dy| {
                [0, 1, 2, 3, 4].map(|dx: usize| {
                    let x = (x + dx).checked_sub(2).filter(|&x| x < b.w)?;
                    Some(f32::from(u8::from(b.get(x, rows(dy)?))))
                })
            })
        };
        if x < 2 || y < 2 || x + 2 >= b.w || y + 2 >= b.h {
            return blurred(grid());
        }
        let key = (y - 2..y + 3).fold(0, |key, y| key << 5 | b.window(x, y, 2) as u32);
        self.known.get(key, || blurred(grid()))
    }
}

/// The centre of a 5x5 square after two box blurs of radius 1; `None` is
/// outside the image.
fn blurred(grid: [[Option<f32>; 5]; 5]) -> f32 {
    let mean = |v: [Option<f32>; 3]| {
        v[1]?;
        let (sum, count) = v
            .iter()
            .flatten()
            .fold((0.0, 0), |(sum, count), &v| (sum + v as f64, count + 1));
        Some((sum / count as f64) as f32)
    };
    let across = grid.map(|r| [0, 1, 2].map(|x| mean([r[x], r[x + 1], r[x + 2]])));
    let once = [0, 1, 2]
        .map(|y| [0, 1, 2].map(|x| mean([across[y][x], across[y + 1][x], across[y + 2][x]])));
    mean(once.map(mean)).unwrap_or(0.0)
}

/// A pixel of the seam between page and photo.
struct Rim {
    x: usize,
    y: usize,
    soft: f32,
}

/// Pixels are RGBA8 in little-endian order; those from here on are opaque.
const OPAQUE: u32 = 0xff << 24;

fn floor(px: u32) -> u8 {
    let [r, g, b, _] = px.to_le_bytes();
    r.min(g).min(b)
}

/// How far the channels of a colour are apart.
fn spread(px: u32) -> u8 {
    let [r, g, b, _] = px.to_le_bytes();
    r.max(g).max(b) - floor(px)
}

/// The bytes of `a` below those of `b`, by their highest bits.
fn lower(a: u64, b: u64) -> u64 {
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let reaches = (a | HIGH) - (b & !HIGH);
    (!a & b | !(a ^ b) & !reaches) & HIGH
}

/// The spreads from which on every colour has at least `NEUTRAL` chroma, and
/// more than `SEAM_CHROMA`.
const HUED_SPREAD: u8 = 6;
const TINTED_SPREAD: u8 = 19;

/// What `Painter::inside` writes for the page pixels of one colour.
#[derive(Clone, Copy, Default)]
struct Entry {
    px: u32,
    flags: u32,
    out: u32,
    /// Its luminance before `lower_solid`, times `Y_ONE`.
    light: i32,
}

const KNOWN: u32 = 1;
const TINTED: u32 = 2;
const SOLID: u32 = 4;
const CAPPED: u32 = 8;
const Y_ONE: f64 = (1 << 26) as f64;
const _: () = assert!(UNMIX_RADIUS == 1, "`Painter::ink` looks one pixel far");

/// How far the light of a mixed pixel can be from that of the 8-bit levels
/// written for it: half a level near white.
const MIX_SLACK: f64 = 0.0045;

/// Where a page is itself, where it meets a photo, and where the photos are.
struct Zones {
    inside: Bits,
    seam: Bits,
    photo: Bits,
}

impl Zones {
    fn of(closed: &Bits) -> Self {
        let (grown, inside) = (closed.grow(SEAM), closed.shrink(SEAM));
        Zones {
            seam: grown.zip(&inside, |g, i| g & !i),
            photo: grown.not(),
            inside,
        }
    }
}

/// The words that `runs` touch, each with the bits they have inside.
fn words(runs: &[Run]) -> impl Iterator<Item = (usize, usize, u64)> {
    runs.iter().flat_map(|r| {
        let y = r.y as usize;
        spans(r.from as usize, r.to as usize).map(move |(k, inside)| (y, k, inside))
    })
}

fn size(runs: &[Run]) -> u32 {
    runs.iter().map(|r| r.to - r.from).sum()
}

impl Scene {
    /// OKLab of a pixel whatever its alpha.
    fn lab(&self, px: u32) -> [f64; 3] {
        if px >= OPAQUE {
            return self.of(px).lab.map(f64::from);
        }
        let [r, g, b, _] = px.to_le_bytes().map(|c| DECODE[c as usize] as f64);
        linear_to_lab(r, g, b).map(f64::from)
    }

    fn chroma(&self, px: u32) -> f64 {
        let [_, a, b] = self.lab(px);
        length(a, b)
    }

    fn is_hued(&self, px: u32) -> bool {
        spread(px) >= HUED_SPREAD || self.chroma(px) >= NEUTRAL
    }

    fn is_tinted(&self, px: u32) -> bool {
        spread(px) >= TINTED_SPREAD || self.chroma(px) > SEAM_CHROMA
    }

    /// The pixels of `among` that pass `test`.
    fn sift(
        &self,
        threads: usize,
        among: &Bits,
        test: impl Fn(&Scene, u32) -> bool + Sync,
    ) -> Bits {
        let sift = |scene: &Scene, _: &mut (), rows: Range<usize>| {
            let mut out = Bits::new(scene.w, rows.len());
            for (i, y) in rows.enumerate() {
                let px = scene.px[y * scene.w..][..scene.w].chunks(64);
                let words = out.row_mut(i).iter_mut().zip(among.row(y));
                for ((out, &word), px) in words.zip(px) {
                    for x in ones(word) {
                        *out |= (test(scene, px[x]) as u64) << x;
                    }
                }
            }
            out
        };
        let parts = self.parallel(threads, bands(self.h, threads), || (), sift);
        let join = |mut all: Bits, below: Bits| {
            all.append(below);
            all
        };
        parts.into_iter().reduce(join).expect("a page has rows")
    }

    /// Whether the photo in `area`, a part of `open`, is tinted on average.
    /// Whole numbers add up to the same in any order, but each is cut a bit
    /// short; next to the limit, `f64`s in order decide.
    fn is_tinted_area(&self, threads: usize, open: &Bits, area: &[Run]) -> bool {
        const ONE: f64 = (1u64 << 36) as f64;
        let limit = (SEAM_CHROMA * size(area) as f64 * ONE) as u64;
        let near = limit >> 20;
        let threads = threads::threads(size(area) as usize, threads);
        let sum = AtomicU64::new(0);
        let parts = area.chunks(portion(area.len(), threads));
        let add = |scene: &Scene, _: &mut (), runs: &[Run]| {
            for r in runs {
                if sum.load(Ordering::Relaxed) > limit + near {
                    break;
                }
                let (from, to, mut own) = (r.from as usize, r.to as usize, 0);
                scene.lengths(open, r.y as usize, from, to, |px, len| {
                    own += len as u64 * (scene.chroma(px) * ONE) as u64;
                });
                sum.fetch_add(own, Ordering::Relaxed);
            }
        };
        self.parallel(threads, parts, || (), add);
        let sum = sum.into_inner();
        if sum.abs_diff(limit) > near {
            return sum > limit;
        }
        let mut sum = 0.0;
        for r in area {
            let (from, to) = (r.from as usize, r.to as usize);
            self.lengths(open, r.y as usize, from, to, |px, len| {
                sum += len as f64 * self.chroma(px);
            });
        }
        sum / size(area) as f64 > SEAM_CHROMA
    }

    /// The near-neutral photo pixels of `seam` that are paper mixed with a
    /// pale tinted photo (see `transforms::diluted_rims`).
    fn diluted(&self, threads: usize, closed: &Bits, seam: &Bits) -> Bits {
        let open = closed.not();
        let both = |a: &Bits, b: &Bits| a.zip(b, |a, b| a & b);
        let pale = self.sift(threads, &both(seam, &open), |s, px| !s.is_tinted(px));
        let beside = both(&pale.grow(SEAM), &open);
        let tinted = self.sift(threads, &beside, Scene::is_tinted);
        let mixed = both(&pale, &tinted.grow(SEAM));
        let dark = self.sift(threads, &mixed.grow(SEAM), |s, px| s.lab(px)[0] < SEAM_DARK);
        let mixed = mixed.zip(&dark.grow(SEAM), |m, d| m & !d);

        let mut out = Bits::new(self.w, self.h);
        for stretch in Blobs::of(&pale, 1).iter() {
            let mixed = words(stretch).map(|(y, k, inside)| mixed.row(y)[k] & inside);
            if 2 * mixed.map(u64::count_ones).sum::<u32>() > size(stretch) {
                for (y, k, inside) in words(stretch) {
                    out.row_mut(y)[k] |= inside;
                }
            }
        }
        if out.total() == 0 {
            return out;
        }
        for area in Blobs::of(&open, 1).iter() {
            let has_any = words(area).any(|(y, k, inside)| out.row(y)[k] & inside != 0);
            if has_any && !self.is_tinted_area(threads, &open, area) {
                for (y, k, inside) in words(area) {
                    out.row_mut(y)[k] &= !inside;
                }
            }
        }
        out
    }
}

/// What the painters of a page share.
struct Canvas<'a> {
    found: &'a Found,
    zones: Zones,
    ctx: &'a Context,
    tone: Tone,
    /// The page background, in sRGB.
    bg: [f64; 3],
    /// How much of its light solid ink keeps.
    lowered: f64,
    luma: Luma,
    /// How far the levels of a channel are from white.
    depth: [f32; 256],
    /// Pixels whose lowest channel is at least this are paper.
    paper: usize,
}

/// What a thread has worked out about the colours of a page.
struct Colours {
    own: Memo<[f64; 3]>,
    /// The inverted colours in sRGB.
    inks: Memo<[f64; 3]>,
    dimmed: Memo<[f32; 3]>,
    entries: Vec<Cell<Entry>>,
}

impl Colours {
    /// For a page of `n` pixels.
    fn new(n: usize) -> Self {
        let entries = (n / 32).next_power_of_two().clamp(1 << 8, 1 << 14);
        Colours {
            own: Memo::new(n, 12),
            inks: Memo::new(n, 10),
            dimmed: Memo::new(n, 10),
            entries: vec![Cell::default(); entries],
        }
    }
}

/// What painted rows weigh.
struct Painted {
    /// Luminance of the page in them, before `lower_solid`.
    light: f64,
    /// How far off that can be.
    off: f64,
    /// How many of the pixels the tone caps, by alpha.
    capped: f64,
    /// Seam pixels painted as photo that are this unless they are diluted.
    pale: Vec<(usize, usize, [u8; 4])>,
}

/// Paints some rows of a page.
struct Painter<'a> {
    scene: &'a Scene,
    canvas: &'a Canvas<'a>,
    colours: &'a Colours,
    found: &'a Found,
    ctx: &'a Context,
    rows: Range<usize>,
    floors: OnceCell<Vec<u8>>,
    near_paper: OnceCell<Bits>,
}

impl<'a> Painter<'a> {
    fn new(
        scene: &'a Scene,
        canvas: &'a Canvas<'a>,
        colours: &'a Colours,
        rows: Range<usize>,
    ) -> Self {
        Painter {
            scene,
            canvas,
            colours,
            found: canvas.found,
            ctx: canvas.ctx,
            rows,
            floors: OnceCell::new(),
            near_paper: OnceCell::new(),
        }
    }

    fn px(&self, x: usize, y: usize) -> u32 {
        self.scene.px[y * self.scene.w + x]
    }

    fn lum(&self, rgb: [f32; 3]) -> f64 {
        let [r, g, b] = rgb.map(f64::from);
        self.ctx.lum(r, g, b)
    }

    /// The inverted colour, before it is unmixed from the paper.
    fn own(&self, px: u32, tinted: bool) -> [f64; 3] {
        self.colours
            .own
            .get(px & !OPAQUE | (tinted as u32) << 24, || {
                let [l, a, b] = self.scene.lab(px);
                let paper = if tinted {
                    smoothstep((l - self.ctx.text_lab[0]) / TINT_RAMP)
                } else {
                    0.0
                };
                invert_pixel(l, a, b, (1.0 - paper) * keep_weight(length(a, b)), self.ctx)
            })
    }

    /// The pixels of row `y` with paper within `PAPER_RADIUS`.
    fn near_paper(&self, y: usize) -> &[u64] {
        let from = self.rows.start.saturating_sub(PAPER_RADIUS);
        let near = self.near_paper.get_or_init(|| {
            let (s, edge) = (self.scene, &self.found.edge);
            let to = s.h.min(self.rows.end + PAPER_RADIUS);
            let mut paper = Bits::new(s.w, to - from);
            for y in from..to {
                let words = paper.row_mut(y - from).iter_mut();
                let known = edge.row(y).iter().zip(s.left.row(y));
                let px = s.px[y * s.w..][..s.w].chunks(64);
                for ((word, (&edge, &same)), px) in words.zip(known).zip(px) {
                    let is_paper = |px| floor(px) as usize >= self.canvas.paper;
                    *word = edge | passing(px, same, is_paper);
                }
            }
            paper.grow(PAPER_RADIUS)
        });
        near.row(y - from)
    }

    /// The lowest channels of `N` pixels from the one before `x` on, in the
    /// row above `y`, in `y` and in the row below. Those outside are white.
    #[inline(always)]
    fn floors<const N: usize>(&self, x: usize, y: usize) -> [&[u8; N]; 3] {
        let (s, stride) = (self.scene, self.scene.w.next_multiple_of(64) + 2);
        let floors = self.floors.get_or_init(|| {
            let mut out = vec![u8::MAX; stride * (self.rows.len() + 2)];
            for (below, row) in (self.rows.start..).zip(out.chunks_exact_mut(stride)) {
                if (1..=s.h).contains(&below) {
                    for (c, &px) in row[1..].iter_mut().zip(&s.px[(below - 1) * s.w..][..s.w]) {
                        *c = floor(px);
                    }
                }
            }
            out
        });
        let above = y - self.rows.start;
        [above, above + 1, above + 2].map(|y| {
            let row = floors[y * stride + x..].first_chunk();
            row.expect("rows are framed")
        })
    }

    /// The pixels of a word that touch one with a lower channel. Bits past the
    /// end of the row say nothing.
    fn beside_ink(&self, y: usize, k: usize) -> u64 {
        let [above, row, below] = self.floors::<66>(64 * k, y);
        (0..8).fold(0, |word, i| {
            let at = |row: &[u8; 66], x: usize| {
                let bytes = row[8 * i + x..].first_chunk();
                u64::from_le_bytes(*bytes.expect("eight bytes"))
            };
            let own = at(row, 1);
            let ink = lower(at(above, 0), own)
                | lower(at(above, 1), own)
                | lower(at(above, 2), own)
                | lower(at(row, 0), own)
                | lower(at(row, 2), own)
                | lower(at(below, 0), own)
                | lower(at(below, 1), own)
                | lower(at(below, 2), own);
            word | lowest(ink >> 7) << (8 * i)
        })
    }

    /// How much of `ink` over paper makes `px`, if any amount does.
    fn share(&self, px: u32, ink: u32) -> Option<f32> {
        let depth = |px: u32| px.to_le_bytes().map(|c| self.canvas.depth[c as usize]);
        let share = self.canvas.depth[floor(px) as usize] / self.canvas.depth[floor(ink) as usize];
        let (px, d) = (depth(px), depth(ink));
        (ink >= 128 << 24 && (0..3).all(|c| (px[c] - share * d[c]).abs() <= UNMIX_TOLERANCE))
            .then_some(share)
    }

    /// The darkest pixel around one that makes it when laid over paper, and
    /// how much of it does.
    fn ink(&self, x: usize, y: usize) -> Option<(usize, usize, f32)> {
        let px = self.px(x, y);
        let own = floor(px);
        let (mut darker, mut count) = ([(0, 0, 0); 8], 0);
        for (dy, row) in self.floors::<3>(x, y).into_iter().enumerate() {
            for (dx, &c) in row.iter().enumerate() {
                if c < own {
                    darker[count] = (c, dy, dx);
                    count += 1;
                }
            }
        }
        let mut darker = &mut darker[..count];
        while let Some((i, &(_, dy, dx))) = darker.iter().enumerate().min_by_key(|(_, v)| **v) {
            let (x, y) = (x + dx - 1, y + dy - 1);
            if let Some(share) = self.share(px, self.px(x, y)) {
                return Some((x, y, share));
            }
            let last = darker.len() - 1;
            darker.swap(i, last);
            darker = &mut darker[..last];
        }
        None
    }

    /// A pixel mixed from paper and darker ink next to it: the same mix of
    /// the page background and the inverted ink, in sRGB.
    fn unmixed(&self, x: usize, y: usize) -> Option<[f64; 3]> {
        let (x, y, share) = self.ink(x, y)?;
        let (px, tinted, share) = (self.px(x, y), self.found.tinted.get(x, y), share as f64);
        let key = px & !OPAQUE | (tinted as u32) << 24;
        let inked = self
            .colours
            .inks
            .get(key, || self.own(px, tinted).map(linear_to_srgb));
        Some([0, 1, 2].map(|c| self.canvas.bg[c] + share * (inked[c] - self.canvas.bg[c])))
    }

    fn inverted(&self, x: usize, y: usize) -> [f32; 3] {
        let px = self.px(x, y);
        let mixed = (self.scene.is_hued(px) && self.near_paper(y)[x / 64] >> (x % 64) & 1 != 0)
            .then(|| self.unmixed(x, y))
            .flatten();
        match mixed {
            Some(rgb) => rgb.map(decode_f32),
            None => self.own(px, self.found.tinted.get(x, y)).map(|c| c as f32),
        }
    }

    fn encoded(&self, rgb: [f32; 3], solid: bool, alpha: u8) -> [u8; 4] {
        let mut rgb = rgb;
        if solid {
            for (c, bg) in rgb.iter_mut().zip(self.ctx.bg_lin) {
                *c = (bg + self.canvas.lowered * (*c as f64 - bg)) as f32;
            }
        }
        let [r, g, b] = rgb.map(encode8_f32);
        [r, g, b, alpha]
    }

    fn entry(&self, px: u32, flags: u32) -> Entry {
        let rgb = self.own(px, flags & TINTED != 0).map(|c| c as f32);
        let bytes = px.to_le_bytes();
        let a = opacity(bytes[3]);
        let y = a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
        Entry {
            px,
            flags: flags
                | if self.canvas.tone.caps(bytes) {
                    CAPPED
                } else {
                    0
                },
            out: u32::from_le_bytes(self.encoded(rgb, flags & SOLID != 0, bytes[3])),
            light: (y * Y_ONE).round() as i32,
        }
    }

    /// Writes the page pixels of its band that are away from the seams.
    fn inside(&self, out: &mut [u8]) -> Painted {
        let (s, found) = (self.scene, self.found);
        let shift = 32 - self.colours.entries.len().ilog2();
        let entry = |px: u32, flags: u32| {
            let slot = &self.colours.entries[(px.wrapping_mul(0x9e37_79b1) >> shift) as usize];
            let mut entry = slot.get();
            if entry.px != px || entry.flags & (KNOWN | TINTED | SOLID) != flags {
                entry = self.entry(px, flags);
                slot.set(entry);
            }
            entry
        };
        let (mut light, mut capped) = (0i64, 0u64);
        let (mut mixed, mut mixes, mut veiled) = (0.0, 0u32, 0.0);
        for (y, out) in self.rows.clone().zip(out.chunks_exact_mut(4 * s.w)) {
            let px = s.px[y * s.w..][..s.w].chunks(64);
            for (k, (px, dst)) in px.zip(out.chunks_mut(256)).enumerate() {
                let word = self.canvas.zones.inside.row(y)[k];
                if word == 0 {
                    continue;
                }
                let (tinted, solid) = (found.tinted.row(y)[k], found.solid.row(y)[k]);
                let same = s.left.row(y)[k];
                let mut rest = word;
                let mut hued = word & passing(px, same, |px| (px ^ px >> 8) & 0xffff != 0);
                if hued != 0 {
                    hued &= self.near_paper(y)[k];
                }
                if hued != 0 {
                    hued &= self.beside_ink(y, k);
                }
                for x in ones(hued) {
                    if !self.scene.is_hued(px[x]) {
                        continue;
                    }
                    let Some(rgb) = self.unmixed(64 * k + x, y) else {
                        continue;
                    };
                    rest &= !(1 << x);
                    let bytes = px[x].to_le_bytes();
                    let a = opacity(bytes[3]);
                    let solid = solid >> x & 1 != 0;
                    let codes = if solid { [None; 3] } else { rgb.map(code) };
                    let (rgba, y) = if let [Some(r), Some(g), Some(b)] = codes {
                        let rgba = [r, g, b, bytes[3]];
                        (rgba, self.canvas.luma.of(rgba))
                    } else {
                        let rgb = rgb.map(decode_f32);
                        (self.encoded(rgb, solid, bytes[3]), self.lum(rgb))
                    };
                    mixed += a * y + (1.0 - a) * self.ctx.y_bg;
                    mixes += 1;
                    dst[4 * x..][..4].copy_from_slice(&rgba);
                    if self.canvas.tone.caps(bytes) {
                        capped += 1;
                        veiled += 1.0 - a;
                    }
                }
                let mut write = |e: Entry, dst: &mut [u8]| {
                    for dst in dst.chunks_exact_mut(4) {
                        dst.copy_from_slice(&e.out.to_le_bytes());
                    }
                    let len = dst.len() / 4;
                    light += len as i64 * e.light as i64;
                    capped += len as u64 * (e.flags / CAPPED) as u64;
                    if e.flags & CAPPED != 0 && e.px < OPAQUE {
                        veiled += len as f64 * (1.0 - opacity((e.px >> 24) as u8));
                    }
                };
                if rest == !0 && (tinted | solid) == 0 {
                    let len = if same | 1 == !0 { 64 } else { 1 };
                    for (px, dst) in px.chunks_exact(len).zip(dst.chunks_exact_mut(4 * len)) {
                        write(entry(px[0], KNOWN), dst);
                    }
                } else {
                    for x in ones(rest) {
                        let flag = |mask: u64, flag: u32| (mask >> x & 1) as u32 * flag;
                        let flags = KNOWN | flag(tinted, TINTED) | flag(solid, SOLID);
                        write(entry(px[x], flags), &mut dst[4 * x..][..4]);
                    }
                }
            }
        }
        Painted {
            light: light as f64 / Y_ONE + mixed,
            off: (s.w * self.rows.len()) as f64 / Y_ONE + mixes as f64 * MIX_SLACK,
            capped: capped as f64 - veiled,
            pale: Vec::new(),
        }
    }

    /// The colour as a photo pixel.
    fn dimmed(&self, px: u32) -> [f32; 3] {
        self.colours.dimmed.get(px, || {
            let [r, g, b, _] = px.to_le_bytes().map(|c| DECODE[c as usize] as f64);
            let y = self.ctx.lum(r, g, b) as f32 as f64;
            let (k, _) = self.canvas.tone.light.at(r, g, b, y, true);
            [r, g, b].map(|c| (c * k) as f32)
        })
    }

    /// Writes its band, `src` before, with `rims` in the seam.
    fn paint(&self, rims: &[Rim], src: &[u8], out: &mut [u8]) -> Painted {
        let (w, photo) = (self.scene.w, &self.canvas.zones.photo);
        let mut painted = self.inside(out);
        let rows = src.chunks_exact(4 * w).zip(out.chunks_exact_mut(4 * w));
        for (y, (src, dst)) in self.rows.clone().zip(rows) {
            for run in photo.runs(y) {
                let at = 4 * run.start..4 * run.end;
                painted.capped += self.canvas.tone.apply(&src[at.clone()], &mut dst[at]);
            }
        }
        for &Rim { x, y, soft } in rims {
            let (px, inverted) = (self.px(x, y), self.inverted(x, y));
            let bytes = px.to_le_bytes();
            let (a, own) = (opacity(bytes[3]), self.lum(inverted));
            painted.light += soft as f64 * a * own;
            if self.canvas.tone.caps(bytes) {
                painted.capped += a;
            }
            let dimmed = self.dimmed(px);
            let least = self.lum(dimmed);
            let beside = (least > 0.0).then(|| nearest(photo, x, y)).flatten();
            let beside = beside.map(|(x, y)| self.dimmed(self.px(x, y)));
            let solid = self.found.solid.get(x, y);
            let darker = |rgb: [f32; 3], least: f64| {
                let other = beside.filter(|&other| self.lum(other) < least);
                self.encoded(other.unwrap_or(rgb), solid, bytes[3])
            };
            let rgba = if own > least {
                darker(dimmed, least)
            } else if self.found.closed.get(x, y) {
                darker(inverted, own)
            } else {
                let (page, photo) = (darker(inverted, own), darker(dimmed, least));
                if page != photo && !self.scene.is_tinted(px) {
                    painted.pale.push((x, y, page));
                }
                photo
            };
            out[4 * ((y - self.rows.start) * w + x)..][..4].copy_from_slice(&rgba);
        }
        painted
    }

    /// Luminance of the page in raster order, as `matte` adds it up. Its band
    /// has to be all rows.
    fn fixed_sum<'r>(&self, rims: impl Iterator<Item = &'r Rim>) -> f64 {
        let (s, inside) = (self.scene, &self.canvas.zones.inside);
        let mut rims = rims.peekable();
        let mut sum = 0.0;
        for y in 0..s.h {
            for x in 0..s.w {
                let a = opacity((self.px(x, y) >> 24) as u8);
                let soft = if inside.get(x, y) {
                    1.0
                } else {
                    let rim = rims.next_if(|r| (r.x, r.y) == (x, y));
                    rim.map_or(0.0, |r| r.soft as f64)
                };
                let rgb = if soft > 0.0 {
                    self.inverted(x, y)
                } else {
                    [0.0; 3]
                };
                sum += soft * a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
            }
        }
        sum
    }
}

/// The 8-bit code of an sRGB level, unless rounding on the way through
/// linear light could change it.
fn code(v: f64) -> Option<u8> {
    let v = 255.0 * v.clamp(0.0, 1.0) + 0.5;
    let rest = v - v.floor();
    (rest > 1e-4 && rest < 1.0 - 1e-4).then_some(v as u8)
}

/// The nearest photo pixel within twice the seam's width of a pixel.
fn nearest(photo: &Bits, x: usize, y: usize) -> Option<(usize, usize)> {
    const R: usize = 2 * SEAM + 1;
    let mut best: Option<(usize, usize, usize)> = None;
    for dy in 0..=R {
        if best.is_some_and(|(d, ..)| dy * dy > d) {
            break;
        }
        let below = (dy > 0 && y + dy < photo.h).then_some(y + dy);
        for y in [y.checked_sub(dy), below].into_iter().flatten() {
            let row = photo.window(x, y, R);
            let left = row << (63 - R);
            let right = row >> R;
            if row == 0 {
                continue;
            }
            let (left, right) = (
                left.leading_zeros() as usize,
                right.trailing_zeros() as usize,
            );
            let (dx, x) = if left <= right {
                (left, x - left)
            } else {
                (right, x + right)
            };
            let found = (dx * dx + dy * dy, y, x);
            if best.is_none_or(|best| found < best) {
                best = Some(found);
            }
        }
    }
    best.map(|(_, y, x)| (x, y))
}

/// `textInvert` of an image with a page, or `None` when the settings leave
/// the range where the photo's light is finite. An image with partly
/// transparent pixels stays on one thread, as how their sums round depends on
/// the order.
pub(crate) fn page(
    img: Rgba<'_>,
    page: &Page,
    ctx: &Context,
    threads: usize,
    out: &mut [u8],
) -> Option<Dimmed> {
    let Page { scene, found } = page;
    let (w, h, n, is_partly) = (scene.w, scene.h, img.pixels(), scene.is_partly());
    let threads = if is_partly { 1 } else { threads };

    let zones = Zones::of(&found.closed);
    let depth: [f32; 256] = std::array::from_fn(|c| 1.0 - c as f32 / 255.0);
    let (px, left) = (&scene.px[..], &*scene.left);
    let soft = || Soft {
        closed: &found.closed,
        known: Memo::new(n, 10),
    };
    let count = |soft: &mut Soft<'_>, rows: Range<usize>| {
        let (mut census, mut edge, mut rims) = (Census::new(ctx), [0.0; 2], Vec::new());
        for y in rows {
            let (px, data) = (&px[y * w..][..w], &img.data()[4 * y * w..][..4 * w]);
            for run in zones.photo.runs(y) {
                census.add_all(&data[4 * run.start..4 * run.end]);
            }
            for (k, &word) in zones.seam.row(y).iter().enumerate() {
                for x in ones(word).map(|bit| k * 64 + bit) {
                    let soft = soft.at(x, y);
                    census.add(px[x].to_le_bytes(), 1.0 - soft as f64);
                    rims.push(Rim { x, y, soft });
                }
            }
            lengths(px, left.row(y), found.edge.row(y), 0, w, |px, len| {
                let a = opacity((px >> 24) as u8);
                let darkness = depth[floor(px) as usize] as f64;
                let (times, len) = if is_partly { (len, 1) } else { (1, len) };
                for _ in 0..times {
                    edge[0] += len as f64 * (a * darkness);
                    edge[1] += len as f64 * a;
                }
            });
        }
        ((census, edge), rims)
    };
    let counts = parallel(threads, bands(h, threads), soft, count);
    let (counts, rims): (Vec<_>, Vec<_>) = counts.into_iter().unzip();
    let (census, edge) = counts
        .into_iter()
        .reduce(|(census, edge), (part, more)| {
            (census.join(part), [edge[0] + more[0], edge[1] + more[1]])
        })
        .expect("a page has rows");
    let tally = census.finish();
    let dark = if edge[1] > 0.0 {
        (edge[0] / edge[1]) as f32
    } else {
        0.0
    } + PAPER_BAND;

    let ctx = &text_invert_context(ctx, tally.white_y);
    let solve =
        |fixed_sum: f64| Exposure::solve(&tally.hist, None, fixed_sum, n, tally.white_y, ctx).0;
    let guess = solve(0.0);
    let bounded = |v: f64| v >= 0.0 && v.is_finite();
    if !bounded(guess.gain) || !bounded(guess.curve.knee()) {
        return None;
    }
    let s = &ctx.settings;
    let mut canvas = Canvas {
        found,
        zones,
        ctx,
        tone: Tone::new(guess, ctx),
        bg: ctx.bg_lin.map(linear_to_srgb),
        lowered: srgb_to_linear(s.white_mostly) / srgb_to_linear(s.brightness),
        luma: Luma::new(ctx),
        depth,
        paper: depth.partition_point(|&d| d > dark),
    };
    let part = 4 * w * portion(h, threads);
    let mut paint = |canvas: &Canvas<'_>| {
        let pixels = img.data().chunks(part).zip(out.chunks_mut(part));
        let painted = scene.parallel(
            threads,
            bands(h, threads).zip(&rims).zip(pixels),
            || Colours::new(n),
            |scene, colours, ((rows, rims), (src, dst))| {
                Painter::new(scene, canvas, colours, rows).paint(rims, src, dst)
            },
        );
        let add = |mut all: Painted, more: Painted| {
            all.light += more.light;
            all.off += more.off;
            all.capped += more.capped;
            all.pale.extend(more.pale);
            all
        };
        painted.into_iter().reduce(add).expect("a page has rows")
    };
    let mut painted = paint(&canvas);
    let sum = tally.veil + painted.light;
    let slack = painted.off + 1e-9 * sum.abs();
    let [most, least] = [sum - slack, sum + slack].map(solve);
    let light = if most.gain == least.gain {
        most
    } else {
        let colours = Colours::new(n);
        let painter = Painter::new(scene, &canvas, &colours, 0..h);
        solve(painter.fixed_sum(rims.iter().flatten()))
    };
    if light.gain != guess.gain {
        canvas.tone = Tone::new(light, ctx);
        painted = paint(&canvas);
    }
    if !painted.pale.is_empty() {
        let diluted = scene.diluted(threads, &found.closed, &canvas.zones.seam);
        for (x, y, rgba) in painted.pale {
            if !diluted.get(x, y) {
                out[4 * (y * w + x)..][..4].copy_from_slice(&rgba);
            }
        }
    }
    Some(Dimmed::new(&tally, light, painted.capped, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_compares_each_byte() {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let (x, y) = ([a, 0, 255, b, a, a, 0, b], [b, 255, 0, a, a, 0, b, 255]);
                let lows = std::array::from_fn(|i| u8::from(x[i] < y[i]) << 7);
                assert_eq!(
                    lower(u64::from_le_bytes(x), u64::from_le_bytes(y)),
                    u64::from_le_bytes(lows),
                );
            }
        }
    }

    /// The lowest chroma of the colours whose channels are `apart` apart.
    fn least_chroma(apart: u8) -> f64 {
        (0..=255 - apart)
            .flat_map(|low| (low..=low + apart).map(move |mid| (low, mid, low + apart)))
            .flat_map(|(l, m, h)| {
                [
                    [l, m, h],
                    [l, h, m],
                    [m, l, h],
                    [m, h, l],
                    [h, l, m],
                    [h, m, l],
                ]
            })
            .map(|rgb| {
                let [r, g, b] = rgb.map(|c| DECODE[c as usize] as f64);
                let [_, a, b] = linear_to_lab(r, g, b).map(f64::from);
                length(a, b)
            })
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn spread_tells_the_chroma() {
        assert!(least_chroma(HUED_SPREAD - 1) < NEUTRAL);
        assert!(least_chroma(TINTED_SPREAD - 1) < SEAM_CHROMA);
        for apart in HUED_SPREAD..=255 {
            let chroma = least_chroma(apart);
            assert!(chroma >= NEUTRAL, "{apart}: {chroma}");
            assert!(
                apart < TINTED_SPREAD || chroma > SEAM_CHROMA,
                "{apart}: {chroma}"
            );
        }
    }
}
