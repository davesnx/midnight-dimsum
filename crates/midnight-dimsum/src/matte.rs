//! `textInvert` of a page from bytes to bytes: what
//! [`crate::transforms::text_invert`] computes on planes, with the pixels of
//! one colour sharing its result.

use std::cell::{Cell, OnceCell};

use crate::bits::{Bits, Blobs, ones};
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
    slots: Vec<Cell<(u32, V)>>,
    shift: u32,
}

impl<V: Copy + Default> Memo<V> {
    fn new(bits: u32) -> Self {
        Memo {
            slots: vec![Cell::new((u32::MAX, V::default())); 1 << bits],
            shift: 32 - bits,
        }
    }

    #[inline]
    fn get(&self, key: u32, make: impl FnOnce() -> V) -> V {
        let slot = &self.slots[(key.wrapping_mul(0x9e37_79b1) >> self.shift) as usize];
        let (known, v) = slot.get();
        if known == key {
            return v;
        }
        let v = make();
        slot.set((key, v));
        v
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

/// Entries of `Painter::inside`: the RGBA8 output of a colour in the low 32
/// bits, these flags, and the luminance it had before `lower_solid`.
const KNOWN: u64 = 1 << 32;
const CAPPED: u64 = 1 << 33;
const HUED: u64 = 1 << 34;
const VEILED: u64 = 1 << 35;
const Y: u32 = 36;
const Y_ONE: f64 = (1 << 26) as f64;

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
            near_paper: OnceCell::new(),
            diluted: OnceCell::new(),
            ctx,
        }
    }

    fn id(&self, x: usize, y: usize) -> usize {
        self.scene.px[y * self.scene.w + x] as usize
    }

    fn lum(&self, rgb: [f32; 3]) -> f64 {
        let [r, g, b] = rgb.map(f64::from);
        self.ctx.lum(r, g, b)
    }

    /// OKLab of a colour whatever its alpha.
    fn lab(&self, id: usize) -> [f64; 3] {
        let [r, g, b, a] = self.scene.rgba[id];
        if a == u8::MAX {
            return self.scene.colours[id].lab.map(f64::from);
        }
        let [r, g, b] = [r, g, b].map(|c| DECODE[c as usize] as f64);
        linear_to_lab(r, g, b).map(f64::from)
    }

    fn chroma(&self, id: usize) -> f64 {
        let [_, a, b] = self.lab(id);
        length(a, b)
    }

    /// The inverted colour, before it is unmixed from the paper.
    fn own(&self, id: usize, tinted: bool) -> [f64; 3] {
        self.own.get(2 * id as u32 + tinted as u32, || {
            let [l, a, b] = self.lab(id);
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
            let darkness = |id: usize| {
                let [r, g, b, _] = s.rgba[id];
                self.depth[r.min(g).min(b) as usize]
            };
            let veiled = s.rgba.iter().any(|c| c[3] < u8::MAX);
            let (mut sum, mut count) = (0.0, 0.0);
            for y in 0..s.h {
                s.lengths(edge, y, 0, s.w, |id, len| {
                    let a = opacity(s.rgba[id][3]);
                    let (times, len) = if veiled { (len, 1) } else { (1, len) };
                    for _ in 0..times {
                        sum += len as f64 * (a * darkness(id) as f64);
                        count += len as f64 * a;
                    }
                });
            }
            let dark = if count > 0.0 {
                (sum / count) as f32
            } else {
                0.0
            } + PAPER_BAND;
            s.marked(|id| darkness(id) <= dark)
                .zip(edge, |light, edge| light | edge)
                .grow(PAPER_RADIUS)
        })
    }

    /// A pixel mixed from paper and darker ink next to it: the same mix of
    /// the page background and the inverted ink.
    fn unmixed(&self, x: usize, y: usize) -> Option<[f64; 3]> {
        let s = self.scene;
        let depth = |id: usize| {
            let [r, g, b, _] = s.rgba[id];
            [r, g, b].map(|c| self.depth[c as usize])
        };
        let darkness = |d: [f32; 3]| d[0].max(d[1]).max(d[2]);
        let dp = depth(self.id(x, y));
        let own = darkness(dp);
        let (mut ink, mut ink_dark) = (None, own);
        for ny in y.saturating_sub(UNMIX_RADIUS)..(y + UNMIX_RADIUS + 1).min(s.h) {
            for nx in x.saturating_sub(UNMIX_RADIUS)..(x + UNMIX_RADIUS + 1).min(s.w) {
                let id = self.id(nx, ny);
                let d = depth(id);
                let dn = darkness(d);
                if dn <= ink_dark || s.rgba[id][3] < 128 {
                    continue;
                }
                let share = own / dn;
                if (0..3).all(|c| (dp[c] - share * d[c]).abs() <= UNMIX_TOLERANCE) {
                    (ink, ink_dark) = (Some((id, self.found.tinted.get(nx, ny))), dn);
                }
            }
        }
        let (id, tinted) = ink?;
        let share = (own / ink_dark) as f64;
        let inked = self.own(id, tinted).map(linear_to_srgb);
        Some([0, 1, 2].map(|c| {
            let bg = self.bg[c];
            srgb_to_linear(bg + share * (inked[c] - bg))
        }))
    }

    fn inverted(&self, x: usize, y: usize) -> [f32; 3] {
        let id = self.id(x, y);
        let mixed = (self.chroma(id) >= NEUTRAL && self.near_paper().get(x, y))
            .then(|| self.unmixed(x, y))
            .flatten();
        mixed
            .unwrap_or_else(|| self.own(id, self.found.tinted.get(x, y)))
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

    fn entry(&self, id: usize, tinted: bool, solid: bool, tone: &Tone) -> u64 {
        let px = self.scene.rgba[id];
        let rgb = self.own(id, tinted).map(|c| c as f32);
        let a = opacity(px[3]);
        let y = a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
        let flag = |on: bool, bit: u64| if on { bit } else { 0 };
        u32::from_le_bytes(self.encoded(rgb, solid, px[3])) as u64
            | KNOWN
            | flag(tone.caps(px), CAPPED)
            | flag(self.chroma(id) >= NEUTRAL, HUED)
            | flag(px[3] < u8::MAX, VEILED)
            | ((y * Y_ONE).round() as i64 as u64) << Y
    }

    /// Writes the page pixels away from its seams. Returns their luminance
    /// and how many of them the tone would cap, by alpha.
    fn inside(&self, inside: &Bits, tone: &Tone, out: &mut [u8]) -> (f64, f64) {
        let (s, found) = (self.scene, self.found);
        let mut table = vec![0u64; 4 * s.colours.len()];
        let mut entry = |id: u32, tinted: bool, solid: bool| {
            let slot = &mut table[(id << 2) as usize | (tinted as usize) << 1 | solid as usize];
            if *slot == 0 {
                *slot = self.entry(id as usize, tinted, solid, tone);
            }
            *slot
        };
        let (mut light, mut capped) = (0i64, 0u64);
        let (mut mixed, mut veiled) = (0.0, 0.0);
        for y in 0..s.h {
            let px = s.px[y * s.w..][..s.w].chunks(64);
            let dst = out[4 * y * s.w..][..4 * s.w].chunks_mut(256);
            for (k, (px, dst)) in px.zip(dst).enumerate() {
                let word = inside.row(y)[k];
                if word == 0 {
                    continue;
                }
                let (tinted, solid) = (found.tinted.row(y)[k], found.solid.row(y)[k]);
                let mut hued = 0;
                let mut write = |x: usize, e: u64, dst: &mut [u8]| {
                    dst.copy_from_slice(&(e as u32).to_le_bytes());
                    light += e as i64 >> Y;
                    capped += e >> 33 & 1;
                    hued |= (e >> 34 & 1) << x;
                    if e & (VEILED | CAPPED) == VEILED | CAPPED {
                        veiled += 1.0 - opacity((e >> 24) as u8);
                    }
                };
                if word == !0 && (tinted | solid) == 0 {
                    if s.left.row(y)[k] | 1 == !0 {
                        let e = entry(px[0], false, false);
                        for (x, dst) in dst.chunks_exact_mut(4).enumerate() {
                            write(x, e, dst);
                        }
                    } else {
                        for (x, (&id, dst)) in px.iter().zip(dst.chunks_exact_mut(4)).enumerate() {
                            write(x, entry(id, false, false), dst);
                        }
                    }
                } else {
                    for x in ones(word) {
                        let e = entry(px[x], tinted >> x & 1 != 0, solid >> x & 1 != 0);
                        write(x, e, &mut dst[4 * x..][..4]);
                    }
                }
                if hued == 0 {
                    continue;
                }
                for x in ones(hued & self.near_paper().row(y)[k]) {
                    let Some(rgb) = self.unmixed(k * 64 + x, y) else {
                        continue;
                    };
                    let rgb = rgb.map(|c| c as f32);
                    let (tinted, solid) = (tinted >> x & 1 != 0, solid >> x & 1 != 0);
                    let e = entry(px[x], tinted, solid);
                    let alpha = (e >> 24) as u8;
                    let a = opacity(alpha);
                    mixed += a * self.lum(rgb) + (1.0 - a) * self.ctx.y_bg;
                    light -= e as i64 >> Y;
                    dst[4 * x..][..4].copy_from_slice(&self.encoded(rgb, solid, alpha));
                }
            }
        }
        (light as f64 / Y_ONE + mixed, capped as f64 - veiled)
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
                    s.lengths(&open, r.y as usize, from, to, |id, len| {
                        sum += len as f64 * self.chroma(id);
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
                if tinted.get(r.x, r.y) && self.chroma(self.id(r.x, r.y)) <= SEAM_CHROMA {
                    rims.fill(r.y, r.x, r.x + 1);
                }
            }
            let mixed = |x: usize, y: usize| {
                let near = |f: &dyn Fn(usize, usize) -> bool| {
                    (y.saturating_sub(SEAM)..(y + SEAM + 1).min(s.h))
                        .any(|y| (x.saturating_sub(SEAM)..(x + SEAM + 1).min(s.w)).any(|x| f(x, y)))
                };
                near(&|x, y| open.get(x, y) && self.chroma(self.id(x, y)) > SEAM_CHROMA)
                    && !near(&|x, y| self.lab(self.id(x, y))[0] < SEAM_DARK)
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
                let a = opacity(s.rgba[self.id(x, y)][3]);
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
                census.add(
                    page.scene.rgba[page.scene.px[y * w + x] as usize],
                    1.0 - soft as f64,
                );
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
        let a = opacity(page.scene.rgba[painter.id(r.x, r.y)][3]);
        rim_light += r.soft as f64 * a * painter.lum(r.inverted);
    }
    let (tone, mut capped) = loop {
        let tone = Tone::new(light, &ctx);
        let (inner, capped) = painter.inside(&inside, &tone, out);
        let sum = tally.veil + rim_light + inner;
        let slack = n as f64 / Y_ONE + 1e-9 * sum.abs();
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
    let dim = |id: usize| {
        dimmed.get(id as u32, || {
            let [r, g, b, _] = page.scene.rgba[id].map(|c| DECODE[c as usize] as f64);
            let y = ctx.lum(r, g, b) as f32 as f64;
            let (k, _) = light.at(r, g, b, y, true);
            [r, g, b].map(|c| (c * k) as f32)
        })
    };
    for r in &rims {
        let (x, y) = (r.x, r.y);
        let id = painter.id(x, y);
        let (mut rgb, own) = (dim(id), painter.lum(r.inverted));
        let mut least = painter.lum(rgb);
        if own <= least
            && (closed.get(x, y)
                || painter.chroma(id) <= SEAM_CHROMA && !painter.diluted(&rims).get(x, y))
        {
            (rgb, least) = (r.inverted, own);
        }
        if least > 0.0 {
            if let Some((x, y)) = nearest(&photo, x, y) {
                let other = dim(painter.id(x, y));
                if painter.lum(other) < least {
                    rgb = other;
                }
            }
        }
        let px = page.scene.rgba[id];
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
