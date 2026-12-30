//! `textInvert` of a page from bytes to bytes: what
//! [`crate::transforms::text_invert`] computes on planes, with the pixels of
//! one colour sharing its result.

use std::cell::{Cell, OnceCell};

use crate::bits::{Bits, Blobs, ones, packed, passing};
use crate::color::{
    DECODE, encode8_f32, length, linear_to_lab, linear_to_srgb, smoothstep, srgb_to_linear,
};
use crate::context::Context;
use crate::direct::{Census, Dimmed, Tone, opacity};
use crate::image::Rgba;
use crate::mask::{SEAM, SEAM_CHROMA, SEAM_DARK};
use crate::page::{Found, Page, Scene};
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
    fn new(bits: u32) -> Self {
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
    inverted: [f32; 3],
}

/// Pixels are RGBA8 in little-endian order; those from here on are opaque.
const OPAQUE: u32 = 0xff << 24;

fn floor(px: u32) -> u8 {
    let [r, g, b, _] = px.to_le_bytes();
    r.min(g).min(b)
}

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

/// How far the light of a mixed pixel can be from what `Painter::inside`
/// adds up: straight lines between the 8-bit levels, clamped to them.
const MIX_SLACK: f64 = 2e-5;

struct Painter<'a> {
    scene: &'a Scene,
    found: &'a Found,
    ctx: Context,
    /// The page background, in sRGB.
    bg: [f64; 3],
    /// How much of its light solid ink keeps.
    lowered: f64,
    depth: [f32; 256],
    own: Memo<[f64; 3]>,
    /// The inverted colours in sRGB.
    inks: Memo<[f64; 3]>,
    floors: OnceCell<Vec<u8>>,
    near_paper: OnceCell<Bits>,
    diluted: OnceCell<Bits>,
}

impl<'a> Painter<'a> {
    fn new(page: &'a Page, ctx: Context) -> Self {
        let s = &ctx.settings;
        Painter {
            scene: &page.scene,
            found: &page.found,
            bg: ctx.bg_lin.map(linear_to_srgb),
            lowered: srgb_to_linear(s.white_mostly) / srgb_to_linear(s.brightness),
            depth: std::array::from_fn(|c| 1.0 - c as f32 / 255.0),
            own: Memo::new(12),
            inks: Memo::new(10),
            floors: OnceCell::new(),
            near_paper: OnceCell::new(),
            diluted: OnceCell::new(),
            ctx,
        }
    }

    fn px(&self, x: usize, y: usize) -> u32 {
        self.scene.px[y * self.scene.w + x]
    }

    fn lum(&self, rgb: [f32; 3]) -> f64 {
        let [r, g, b] = rgb.map(f64::from);
        self.ctx.lum(r, g, b)
    }

    /// OKLab of a pixel whatever its alpha.
    fn lab(&self, px: u32) -> [f64; 3] {
        if px >= OPAQUE {
            return self.scene.of(px).lab.map(f64::from);
        }
        let [r, g, b, _] = px.to_le_bytes().map(|c| DECODE[c as usize] as f64);
        linear_to_lab(r, g, b).map(f64::from)
    }

    fn chroma(&self, px: u32) -> f64 {
        let [_, a, b] = self.lab(px);
        length(a, b)
    }

    /// The inverted colour, before it is unmixed from the paper.
    fn own(&self, px: u32, tinted: bool) -> [f64; 3] {
        self.own.get(px & !OPAQUE | (tinted as u32) << 24, || {
            let [l, a, b] = self.lab(px);
            let paper = if tinted {
                smoothstep((l - self.ctx.text_lab[0]) / TINT_RAMP)
            } else {
                0.0
            };
            invert_pixel(
                l,
                a,
                b,
                (1.0 - paper) * keep_weight(length(a, b)),
                &self.ctx,
            )
        })
    }

    /// The pixels with paper within `PAPER_RADIUS`.
    fn near_paper(&self) -> &Bits {
        self.near_paper.get_or_init(|| {
            let (s, edge) = (self.scene, &self.found.edge);
            let veiled = s.px.iter().any(|&px| px < OPAQUE);
            let (mut sum, mut count) = (0.0, 0.0);
            for y in 0..s.h {
                s.lengths(edge, y, 0, s.w, |px, len| {
                    let a = opacity((px >> 24) as u8);
                    let darkness = self.depth[floor(px) as usize] as f64;
                    let (times, len) = if veiled { (len, 1) } else { (1, len) };
                    for _ in 0..times {
                        sum += len as f64 * (a * darkness);
                        count += len as f64 * a;
                    }
                });
            }
            let dark = if count > 0.0 {
                (sum / count) as f32
            } else {
                0.0
            } + PAPER_BAND;
            let paper = self.depth.partition_point(|&d| d > dark);
            let mut near = edge.clone();
            for (y, row) in s.px.chunks_exact(s.w).enumerate() {
                for (word, px) in near.row_mut(y).iter_mut().zip(row.chunks(64)) {
                    *word |= passing(px, |px| floor(px) as usize >= paper);
                }
            }
            near.grow(PAPER_RADIUS)
        })
    }

    /// The pixels of a word that touch one with a lower channel.
    fn beside_ink(&self, y: usize, k: usize) -> u64 {
        let (s, stride) = (self.scene, self.scene.w + 2);
        let floors = self.floors.get_or_init(|| {
            let mut out = vec![u8::MAX; stride * (s.h + 2)];
            let rows = out.chunks_exact_mut(stride).skip(1);
            for (row, px) in rows.zip(s.px.chunks_exact(s.w)) {
                for (c, &px) in row[1..].iter_mut().zip(px) {
                    *c = floor(px);
                }
            }
            out
        });
        let width = (s.w - 64 * k).min(64) + 2;
        let [above, row, below] =
            [y, y + 1, y + 2].map(|y| floors[y * stride + 64 * k..][..width].windows(3));
        let mut lanes = [0; 64];
        for ((lane, a), (r, b)) in lanes.iter_mut().zip(above).zip(row.zip(below)) {
            let least = |v: &[u8]| v[0].min(v[1]).min(v[2]);
            *lane = u8::from(least(a).min(least(r)).min(least(b)) < r[1]);
        }
        packed(lanes)
    }

    /// A pixel mixed from paper and darker ink next to it: the same mix of
    /// the page background and the inverted ink, in sRGB.
    fn unmixed(&self, x: usize, y: usize) -> Option<[f64; 3]> {
        let s = self.scene;
        let depth = |px: u32| px.to_le_bytes().map(|c| self.depth[c as usize]);
        let px = self.px(x, y);
        let (dp, own) = (depth(px), self.depth[floor(px) as usize]);
        let (mut ink, mut least) = (None, floor(px));
        for ny in y.saturating_sub(UNMIX_RADIUS)..(y + UNMIX_RADIUS + 1).min(s.h) {
            for nx in x.saturating_sub(UNMIX_RADIUS)..(x + UNMIX_RADIUS + 1).min(s.w) {
                let px = self.px(nx, ny);
                if floor(px) >= least || px < 128 << 24 {
                    continue;
                }
                let share = own / self.depth[floor(px) as usize];
                let d = depth(px);
                if (0..3).all(|c| (dp[c] - share * d[c]).abs() <= UNMIX_TOLERANCE) {
                    least = floor(px);
                    ink = Some((px, self.found.tinted.get(nx, ny), share as f64));
                }
            }
        }
        let (px, tinted, share) = ink?;
        let key = px & !OPAQUE | (tinted as u32) << 24;
        let inked = self
            .inks
            .get(key, || self.own(px, tinted).map(linear_to_srgb));
        Some([0, 1, 2].map(|c| self.bg[c] + share * (inked[c] - self.bg[c])))
    }

    fn inverted(&self, x: usize, y: usize) -> [f32; 3] {
        let px = self.px(x, y);
        let mixed = (self.chroma(px) >= NEUTRAL && self.near_paper().get(x, y))
            .then(|| self.unmixed(x, y))
            .flatten();
        mixed
            .map(|rgb| rgb.map(srgb_to_linear))
            .unwrap_or_else(|| self.own(px, self.found.tinted.get(x, y)))
            .map(|c| c as f32)
    }

    fn encoded(&self, rgb: [f32; 3], solid: bool, alpha: u8) -> [u8; 4] {
        let mut rgb = rgb;
        if solid {
            for (c, bg) in rgb.iter_mut().zip(self.ctx.bg_lin) {
                *c = (bg + self.lowered * (*c as f64 - bg)) as f32;
            }
        }
        let [r, g, b] = rgb.map(encode8_f32);
        [r, g, b, alpha]
    }

    fn entry(&self, px: u32, flags: u32, tone: &Tone) -> Entry {
        let rgb = self.own(px, flags & TINTED != 0).map(|c| c as f32);
        let bytes = px.to_le_bytes();
        let a = opacity(bytes[3]);
        let y = a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
        Entry {
            px,
            flags: flags | if tone.caps(bytes) { CAPPED } else { 0 },
            out: u32::from_le_bytes(self.encoded(rgb, flags & SOLID != 0, bytes[3])),
            light: (y * Y_ONE).round() as i32,
        }
    }

    /// Writes the page pixels away from its seams. Returns their luminance
    /// with how far off it can be, and how many of them the tone would cap,
    /// by alpha.
    fn inside(&self, inside: &Bits, tone: &Tone, out: &mut [u8]) -> ([f64; 2], f64) {
        let (s, found) = (self.scene, self.found);
        let bits = (s.w * s.h / 32).next_power_of_two().ilog2().clamp(8, 14);
        let mut known = vec![Entry::default(); 1 << bits];
        let mut entry = |px: u32, flags: u32| {
            let slot = &mut known[(px.wrapping_mul(0x9e37_79b1) >> (32 - bits)) as usize];
            if slot.px != px || slot.flags & (KNOWN | TINTED | SOLID) != flags {
                *slot = self.entry(px, flags, tone);
            }
            *slot
        };
        let (mut light, mut capped) = (0i64, 0u64);
        let (mut mixed, mut mixes, mut veiled) = (0.0, 0u32, 0.0);
        for y in 0..s.h {
            let px = s.px[y * s.w..][..s.w].chunks(64);
            let dst = out[4 * y * s.w..][..4 * s.w].chunks_mut(256);
            for (k, (px, dst)) in px.zip(dst).enumerate() {
                let word = inside.row(y)[k];
                if word == 0 {
                    continue;
                }
                let (tinted, solid) = (found.tinted.row(y)[k], found.solid.row(y)[k]);
                let mut rest = word;
                let mut hued = word & passing(px, |px| (px ^ px >> 8) & 0xffff != 0);
                if hued != 0 {
                    hued &= self.near_paper().row(y)[k];
                }
                if hued != 0 {
                    hued &= self.beside_ink(y, k);
                }
                for x in ones(hued) {
                    if self.chroma(px[x]) < NEUTRAL {
                        continue;
                    }
                    let Some(rgb) = self.unmixed(64 * k + x, y) else {
                        continue;
                    };
                    rest &= !(1 << x);
                    let bytes = px[x].to_le_bytes();
                    let a = opacity(bytes[3]);
                    let [r, g, b] = rgb.map(decoded);
                    mixed += a * self.ctx.lum(r, g, b) + (1.0 - a) * self.ctx.y_bg;
                    mixes += 1;
                    let solid = solid >> x & 1 != 0;
                    let codes = if solid { [None; 3] } else { rgb.map(code) };
                    let rgba = match codes {
                        [Some(r), Some(g), Some(b)] => [r, g, b, bytes[3]],
                        _ => self.encoded(rgb.map(|c| srgb_to_linear(c) as f32), solid, bytes[3]),
                    };
                    dst[4 * x..][..4].copy_from_slice(&rgba);
                    if tone.caps(bytes) {
                        capped += 1;
                        veiled += 1.0 - a;
                    }
                }
                let mut write = |e: Entry, dst: &mut [u8]| {
                    dst.copy_from_slice(&e.out.to_le_bytes());
                    light += e.light as i64;
                    capped += (e.flags / CAPPED) as u64;
                    if e.flags & CAPPED != 0 && e.px < OPAQUE {
                        veiled += 1.0 - opacity((e.px >> 24) as u8);
                    }
                };
                if rest == !0 && (tinted | solid) == 0 {
                    if s.left.row(y)[k] | 1 == !0 {
                        let e = entry(px[0], KNOWN);
                        for dst in dst.chunks_exact_mut(4) {
                            write(e, dst);
                        }
                    } else {
                        for (&px, dst) in px.iter().zip(dst.chunks_exact_mut(4)) {
                            write(entry(px, KNOWN), dst);
                        }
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
        let sum = light as f64 / Y_ONE + mixed;
        let off = (s.w * s.h) as f64 / Y_ONE + mixes as f64 * MIX_SLACK;
        ([sum, off], capped as f64 - veiled)
    }

    /// The near-neutral photo pixels of the seam that are paper mixed with a
    /// pale tinted photo (see `transforms::diluted_rims`).
    fn diluted(&self, seam: &[Rim]) -> &Bits {
        self.diluted.get_or_init(|| {
            let (s, open) = (self.scene, self.found.closed.not());
            let mut tinted = Bits::new(s.w, s.h);
            for area in Blobs::of(&open, 1).iter() {
                let len: u32 = area.iter().map(|r| r.to - r.from).sum();
                let mut sum = 0.0;
                for r in area {
                    let (from, to) = (r.from as usize, r.to as usize);
                    s.lengths(&open, r.y as usize, from, to, |px, len| {
                        sum += len as f64 * self.chroma(px);
                    });
                }
                if sum / len as f64 > SEAM_CHROMA {
                    for r in area {
                        tinted.fill(r.y as usize, r.from as usize, r.to as usize);
                    }
                }
            }
            let mut rims = Bits::new(s.w, s.h);
            for r in seam {
                if tinted.get(r.x, r.y) && self.chroma(self.px(r.x, r.y)) <= SEAM_CHROMA {
                    rims.fill(r.y, r.x, r.x + 1);
                }
            }
            let mixed = |x: usize, y: usize| {
                let near = |f: &dyn Fn(usize, usize) -> bool| {
                    (y.saturating_sub(SEAM)..(y + SEAM + 1).min(s.h))
                        .any(|y| (x.saturating_sub(SEAM)..(x + SEAM + 1).min(s.w)).any(|x| f(x, y)))
                };
                near(&|x, y| open.get(x, y) && self.chroma(self.px(x, y)) > SEAM_CHROMA)
                    && !near(&|x, y| self.lab(self.px(x, y))[0] < SEAM_DARK)
            };
            let mut out = Bits::new(s.w, s.h);
            for stretch in Blobs::of(&rims, 1).iter() {
                let len: u32 = stretch.iter().map(|r| r.to - r.from).sum();
                let of_mix = stretch
                    .iter()
                    .flat_map(|r| (r.from..r.to).map(|x| (x as usize, r.y as usize)))
                    .filter(|&(x, y)| mixed(x, y))
                    .count();
                if 2 * of_mix > len as usize {
                    for r in stretch {
                        out.fill(r.y as usize, r.from as usize, r.to as usize);
                    }
                }
            }
            out
        })
    }

    /// Luminance of the page in raster order, as `matte` adds it up.
    fn fixed_sum(&self, inside: &Bits, seam: &[Rim]) -> f64 {
        let s = self.scene;
        let mut seam = seam.iter().peekable();
        let mut sum = 0.0;
        for y in 0..s.h {
            for x in 0..s.w {
                let a = opacity((self.px(x, y) >> 24) as u8);
                let (soft, rgb) = if inside.get(x, y) {
                    (1.0, self.inverted(x, y))
                } else if let Some(r) = seam.next_if(|r| (r.x, r.y) == (x, y)) {
                    (r.soft as f64, r.inverted)
                } else {
                    (0.0, [0.0; 3])
                };
                sum += soft * a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
            }
        }
        sum
    }
}

/// The light of an sRGB level, on a straight line between two 8-bit ones.
fn decoded(v: f64) -> f64 {
    let v = 255.0 * v.clamp(0.0, 1.0);
    let below = (v as usize).min(254);
    let [from, to] = [below, below + 1].map(|c| DECODE[c] as f64);
    from + (v - below as f64) * (to - from)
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
/// the range where the photo's light is finite.
pub(crate) fn page(img: Rgba<'_>, page: &Page, ctx: &Context, out: &mut [u8]) -> Option<Dimmed> {
    let (w, h, n) = (page.scene.w, page.scene.h, img.pixels());
    let closed = &page.found.closed;
    let (grown, inside) = (closed.grow(SEAM), closed.shrink(SEAM));
    let (seam, photo) = (grown.zip(&inside, |g, i| g & !i), grown.not());

    let mut census = Census::new(ctx);
    let soft = Soft {
        closed,
        known: Memo::new(10),
    };
    let mut rims: Vec<Rim> = Vec::new();
    for y in 0..h {
        let row = &img.data()[4 * y * w..][..4 * w];
        for run in photo.runs(y) {
            census.add_all(&row[4 * run.start..4 * run.end]);
        }
        for (k, &word) in seam.row(y).iter().enumerate() {
            for x in ones(word).map(|bit| k * 64 + bit) {
                let soft = soft.at(x, y);
                census.add(page.scene.px[y * w + x].to_le_bytes(), 1.0 - soft as f64);
                rims.push(Rim {
                    x,
                    y,
                    soft,
                    inverted: [0.0; 3],
                });
            }
        }
    }
    let tally = census.finish();
    let ctx = text_invert_context(ctx, tally.white_y);
    let solve =
        |fixed_sum: f64| Exposure::solve(&tally.hist, None, fixed_sum, n, tally.white_y, &ctx).0;
    let mut light = solve(0.0);
    let bounded = |v: f64| v >= 0.0 && v.is_finite();
    if !bounded(light.gain) || !bounded(light.curve.knee()) {
        return None;
    }

    let painter = Painter::new(page, ctx);
    let mut rim_light = 0.0;
    for r in &mut rims {
        r.inverted = painter.inverted(r.x, r.y);
        let a = opacity((painter.px(r.x, r.y) >> 24) as u8);
        rim_light += r.soft as f64 * a * painter.lum(r.inverted);
    }
    let (tone, mut capped) = loop {
        let tone = Tone::new(light, &ctx);
        let ([inner, off], capped) = painter.inside(&inside, &tone, out);
        let sum = tally.veil + rim_light + inner;
        let slack = off + 1e-9 * sum.abs();
        let [most, least] = [sum - slack, sum + slack].map(solve);
        let exact = if most.gain == least.gain {
            most
        } else {
            solve(painter.fixed_sum(&inside, &rims))
        };
        if exact.gain == light.gain {
            break (tone, capped);
        }
        light = exact;
    };
    for y in 0..h {
        for run in photo.runs(y) {
            let at = 4 * (y * w + run.start)..4 * (y * w + run.end);
            capped += tone.apply(&img.data()[at.clone()], &mut out[at]);
        }
    }
    let dimmed = Memo::new(10);
    let dim = |px: u32| {
        dimmed.get(px, || {
            let [r, g, b, _] = px.to_le_bytes().map(|c| DECODE[c as usize] as f64);
            let y = ctx.lum(r, g, b) as f32 as f64;
            let (k, _) = light.at(r, g, b, y, true);
            [r, g, b].map(|c| (c * k) as f32)
        })
    };
    for r in &rims {
        let (x, y) = (r.x, r.y);
        let px = painter.px(x, y);
        let (mut rgb, own) = (dim(px), painter.lum(r.inverted));
        let mut least = painter.lum(rgb);
        if own <= least
            && (closed.get(x, y)
                || painter.chroma(px) <= SEAM_CHROMA && !painter.diluted(&rims).get(x, y))
        {
            (rgb, least) = (r.inverted, own);
        }
        if least > 0.0 {
            if let Some((x, y)) = nearest(&photo, x, y) {
                let other = dim(painter.px(x, y));
                if painter.lum(other) < least {
                    rgb = other;
                }
            }
        }
        let px = px.to_le_bytes();
        if tone.caps(px) {
            capped += opacity(px[3]);
        }
        out[4 * (y * w + x)..][..4].copy_from_slice(&painter.encoded(
            rgb,
            page.found.solid.get(x, y),
            px[3],
        ));
    }
    Some(Dimmed::new(&tally, light, capped, n))
}
