use std::sync::LazyLock;

use crate::color::{DECODE, encode8_f32, smoothstep, srgb_to_linear};
use crate::context::Context;
use crate::image::Rgba;
use crate::threads::{parallel, portion};
use crate::transforms::{BINS, Exposure};

/// The luminance of 8-bit colours.
pub(crate) struct Luma([[f64; 256]; 3]);

impl Luma {
    pub(crate) fn new(ctx: &Context) -> Self {
        let table = |unit: [f64; 3]| {
            let weight = ctx.lum(unit[0], unit[1], unit[2]);
            std::array::from_fn(|c| weight * DECODE[c] as f64)
        };
        Luma([
            table([1.0, 0.0, 0.0]),
            table([0.0, 1.0, 0.0]),
            table([0.0, 0.0, 1.0]),
        ])
    }

    #[inline]
    pub(crate) fn of(&self, px: [u8; 4]) -> f64 {
        let [r, g, b] = &self.0;
        r[px[0] as usize] + g[px[1] as usize] + b[px[2] as usize]
    }
}

#[inline]
fn bin(y: f64) -> usize {
    ((y as f32 * BINS as f32) as usize).min(BINS - 1)
}

/// What the photo pixels of an image weigh, gathered in any order.
pub(crate) struct Census<'a> {
    ctx: &'a Context,
    luma: Luma,
    light_y: f64,
    /// Whole opaque pixels by luminance, and how many of them are light.
    lanes: Vec<[u32; BINS]>,
    whole_light: usize,
    /// The other pixels.
    hist: Vec<f64>,
    veil: f64,
    counted: f64,
    light: f64,
    /// One less than the lowest alpha above 0 in `add_all`.
    faintest: u8,
}

/// The luminance histogram of the photo and the white level it asks for.
pub(crate) struct Tally {
    pub(crate) hist: Vec<f64>,
    /// Luminance of the page background seen through transparent pixels.
    pub(crate) veil: f64,
    pub(crate) light_share: f64,
    pub(crate) level: f64,
    pub(crate) white_y: f64,
}

impl<'a> Census<'a> {
    pub(crate) fn new(ctx: &'a Context) -> Self {
        Census {
            ctx,
            luma: Luma::new(ctx),
            light_y: srgb_to_linear(0.7),
            lanes: Vec::new(),
            whole_light: 0,
            hist: vec![0.0; BINS],
            veil: 0.0,
            counted: 0.0,
            light: 0.0,
            faintest: u8::MAX - 1,
        }
    }

    /// Adds a pixel of which `share` is photo.
    pub(crate) fn add(&mut self, px: [u8; 4], share: f64) {
        let y = self.luma.of(px);
        self.hist[bin(y)] += (share * opacity(px[3])) as f32 as f64;
        self.veil += self.behind(px);
        if px[3] >= 128 {
            self.counted += share;
            if y >= self.light_y {
                self.light += share;
            }
        }
    }

    /// The light of the page background seen through a pixel.
    fn behind(&self, px: [u8; 4]) -> f64 {
        (1.0 - opacity(px[3])) * self.ctx.y_bg
    }

    /// What both have counted.
    pub(crate) fn join(mut self, other: Self) -> Self {
        let lanes = self.lanes.len().max(other.lanes.len());
        self.lanes.resize(lanes, [0; BINS]);
        for (lane, counts) in self.lanes.iter_mut().zip(&other.lanes) {
            for (sum, count) in lane.iter_mut().zip(counts) {
                *sum += count;
            }
        }
        for (sum, weight) in self.hist.iter_mut().zip(&other.hist) {
            *sum += weight;
        }
        self.whole_light += other.whole_light;
        self.veil += other.veil;
        self.counted += other.counted;
        self.light += other.light;
        self.faintest = self.faintest.min(other.faintest);
        self
    }

    /// Adds photo pixels (RGBA8).
    pub(crate) fn add_all(&mut self, data: &[u8]) {
        for block in data.chunks(CHECKED) {
            if is_opaque(block) {
                self.add_opaque(block);
            } else {
                let less = pixels(block).map(|px| px[3].wrapping_sub(1));
                self.faintest = less.fold(self.faintest, u8::min);
                pixels(block).for_each(|px| self.add(px, 1.0));
            }
        }
    }

    fn add_opaque(&mut self, data: &[u8]) {
        self.lanes.resize(4, [0; BINS]);
        let mut light = 0usize;
        let mut chunks = data.chunks_exact(16);
        for quad in &mut chunks {
            for (lane, px) in self.lanes.iter_mut().zip(pixels(quad)) {
                let y = self.luma.of(px);
                light += (y >= self.light_y) as usize;
                lane[bin(y)] += 1;
            }
        }
        for px in pixels(chunks.remainder()) {
            let y = self.luma.of(px);
            light += (y >= self.light_y) as usize;
            self.lanes[0][bin(y)] += 1;
        }
        self.whole_light += light;
    }

    pub(crate) fn finish(mut self) -> Tally {
        let mut whole = [0u64; BINS];
        for lane in &self.lanes {
            for (sum, &count) in whole.iter_mut().zip(lane) {
                *sum += count as u64;
            }
        }
        for (sum, &count) in self.hist.iter_mut().zip(&whole) {
            *sum += count as f64;
        }
        let counted = self.counted + whole.iter().sum::<u64>() as f64;
        let light_share = if counted > 0.0 {
            (self.light + self.whole_light as f64) / counted
        } else {
            0.0
        };
        let s = &self.ctx.settings;
        let t = smoothstep((light_share - 0.3) / 0.6);
        let level = s.brightness + (s.white_mostly - s.brightness) * t;
        Tally {
            hist: self.hist,
            veil: self.veil,
            light_share,
            level,
            white_y: srgb_to_linear(level),
        }
    }
}

/// The alpha of a decoded pixel.
#[inline]
pub(crate) fn opacity(alpha: u8) -> f64 {
    (alpha as f64 / 255.0) as f32 as f64
}

fn pixels(data: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    data.chunks_exact(4).map(|px| [px[0], px[1], px[2], px[3]])
}

/// Bytes whose opacity is checked at once.
const CHECKED: usize = 4096;

fn is_opaque(block: &[u8]) -> bool {
    pixels(block).fold(u8::MAX, |all, px| all & px[3]) == u8::MAX
}

#[derive(Clone, Copy, Default)]
struct Step {
    at: f32,
    below: u32,
}

const STEPS: usize = 4096;

static CODES: LazyLock<Vec<Step>> = LazyLock::new(|| {
    let at: Vec<f32> = (1..=255).map(crate::color::code_threshold).collect();
    (0..STEPS)
        .map(|b| {
            let [start, end] = [b, b + 1].map(|b| b as f32 / STEPS as f32);
            let next = at.partition_point(|&t| t < start).min(254);
            let is_last_nearer = next > 0 && start - at[next - 1] <= at[next] - end;
            let below = next - is_last_nearer as usize;
            Step {
                at: at[below],
                below: below as u32,
            }
        })
        .collect()
});

fn steps() -> &'static [Step; STEPS] {
    CODES[..].try_into().expect("one step per bucket")
}

const SEGMENTS_PER_CAP: f64 = 512.0;
const MOST_SEGMENTS: f64 = 4096.0;
/// The numbers around a lower knee are too small for the `f32` of the table.
const LEAST_KNEE: f64 = 1e-30;

struct Shoulder {
    knee: f32,
    scale: f32,
    segments: Vec<[f32; 2]>,
    slack: f32,
}

impl Shoulder {
    fn new(light: Exposure) -> Self {
        let knee = light.curve.knee();
        let (cap, range) = (knee / 0.6, light.gain - knee);
        let count = (range / cap * SEGMENTS_PER_CAP).ceil().min(MOST_SEGMENTS);
        let step = range / count;
        let ratio = |i: usize| {
            let t = knee + i as f64 * step;
            light.curve.apply(t) / t
        };
        let nodes: Vec<f64> = (0..=count as usize + 1).map(ratio).collect();
        let bend = 9.8 / (cap * cap) * step * step / 8.0;
        Shoulder {
            knee: knee as f32,
            scale: (1.0 / step) as f32,
            segments: nodes
                .windows(2)
                .map(|w| [w[0] as f32, (w[1] - w[0]) as f32])
                .collect(),
            slack: (4.0 * bend + 2e-6) as f32,
        }
    }

    #[inline]
    fn ratio(&self, y: f32) -> f32 {
        let x = ((y - self.knee) * self.scale).max(0.0);
        let i = (x as usize).min(self.segments.len() - 1);
        let [from, rise] = self.segments[i];
        from + (x - i as f32) * rise
    }
}

/// The dimmed colour of every photo pixel.
pub(crate) struct Tone {
    pub(crate) light: Exposure,
    luma: Luma,
    luma32: [f32; 3],
    flat: [[u32; 256]; 3],
    shoulder: Option<Shoulder>,
    black: (u32, bool),
    /// From here on the largest channel alone tells that a colour is capped:
    /// the first level whose grey is, as grey has the most luminance.
    capped_from: usize,
}

const OVER: u32 = 1 << 24;

impl Tone {
    pub(crate) fn new(light: Exposure, ctx: &Context) -> Self {
        let mut codes = [OVER; 256];
        for (code, &c) in codes.iter_mut().zip(DECODE.iter()) {
            let v = c as f64 * light.gain;
            let around = [1.0 - 1e-15, 1.0 + 1e-15].map(|e| encode8_f32((v * e) as f32));
            if v * (1.0 + 1e-6) > light.curve.knee() || around[0] != around[1] {
                break;
            }
            *code = around[0] as u32;
        }
        let shift = |by: u32| codes.map(|c| if c == OVER { OVER } else { c << by });
        let mut tone = Tone {
            light,
            luma: Luma::new(ctx),
            luma32: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                .map(|[r, g, b]| ctx.lum(r, g, b) as f32),
            flat: [shift(0), shift(8), shift(16)],
            shoulder: (light.curve.knee() > LEAST_KNEE && light.gain > light.curve.knee())
                .then(|| Shoulder::new(light))
                .filter(|s| s.slack < 5e-5),
            black: (0, false),
            capped_from: DECODE.partition_point(|&v| {
                let v = light.curve.apply(light.gain * v as f64);
                !(v > 0.0 && light.curve.apply(v) < (0.999 - 1e-6) * v)
            }),
        };
        tone.black = tone.exact([0; 4]);
        tone
    }

    fn exact(&self, px: [u8; 4]) -> (u32, bool) {
        let [r, g, b, _] = px.map(|c| DECODE[c as usize] as f64);
        let (k, capped) = self.light.at(r, g, b, self.luma.of(px) as f32 as f64, true);
        let [r, g, b] = [r, g, b].map(|c| encode8_f32((c * k) as f32));
        (u32::from_le_bytes([r, g, b, 0]), capped)
    }

    #[inline]
    fn over(&self, px: [u8; 4], decode: &[f32; 256], codes: &[Step; STEPS]) -> (u32, bool) {
        let Some(shoulder) = &self.shoulder else {
            return self.exact(px);
        };
        let gain = self.light.gain as f32;
        let [r, g, b] = [px[0], px[1], px[2]].map(|c| decode[c as usize]);
        let max = decode[px[0].max(px[1]).max(px[2]) as usize];
        let y = self.luma32[0] * r + self.luma32[1] * g + self.luma32[2] * b;
        let k = gain * shoulder.ratio(gain * y);
        let c = shoulder.ratio(max * k);
        let k = k * c;
        let mut near = (c - 0.999).abs() <= shoulder.slack;
        let mut code = |v: f32| {
            let v = v * k;
            let step = codes[((v * STEPS as f32) as usize).min(STEPS - 1)];
            near |= (v - step.at).abs() <= shoulder.slack * v;
            step.below + (v >= step.at) as u32
        };
        let out = code(r) | code(g) << 8 | code(b) << 16;
        if near {
            self.exact(px)
        } else {
            (out, c < 0.999)
        }
    }

    /// Whether the second shoulder lowers the colour (see [`Exposure::at`]).
    pub(crate) fn caps(&self, px: [u8; 4]) -> bool {
        if px[0].max(px[1]).max(px[2]) as usize >= self.capped_from {
            return true;
        }
        let [r, g, b] = &self.flat;
        let v = r[px[0] as usize] | g[px[1] as usize] | b[px[2] as usize];
        v & OVER != 0 && self.over(px, &DECODE, steps()).1
    }

    /// Writes the dimmed `src` to `dst` (RGBA8). Returns how many of the
    /// pixels are capped, by alpha.
    pub(crate) fn apply(&self, src: &[u8], dst: &mut [u8]) -> f64 {
        const BLOCK: usize = 256;
        let decode = &*DECODE;
        let codes = steps();
        let [red, green, blue] = &self.flat;
        let mut capped = 0.0;
        let mut last = ([0; 4], self.black);
        for (src, dst) in src.chunks(4 * BLOCK).zip(dst.chunks_mut(4 * BLOCK)) {
            let mut over = [0u8; BLOCK];
            let mut count = 0;
            for (i, (s, d)) in pixels(src).zip(dst.chunks_exact_mut(4)).enumerate() {
                let v = red[s[0] as usize] | green[s[1] as usize] | blue[s[2] as usize];
                over[count % BLOCK] = i as u8;
                count += (v >> 24) as usize;
                d.copy_from_slice(&(v & 0x00ff_ffff | (s[3] as u32) << 24).to_le_bytes());
            }
            for &i in &over[..count] {
                let at = 4 * i as usize..4 * i as usize + 4;
                let px = &src[at.clone()];
                let px = [px[0], px[1], px[2], px[3]];
                if px != last.0 {
                    last = (px, self.over(px, decode, codes));
                }
                let (v, cap) = last.1;
                if cap {
                    capped += opacity(px[3]);
                }
                dst[at].copy_from_slice(&(v | (px[3] as u32) << 24).to_le_bytes());
            }
        }
        capped
    }
}

/// What `textInvert` did (see [`crate::transforms::Note::TextInvert`]).
pub(crate) struct Dimmed {
    pub(crate) light_share: f64,
    pub(crate) level: f64,
    pub(crate) white_y: f64,
    pub(crate) gain: f64,
    pub(crate) capped: f64,
}

impl Dimmed {
    pub(crate) fn new(tally: &Tally, light: Exposure, capped: f64, n: usize) -> Self {
        Dimmed {
            light_share: tally.light_share,
            level: tally.level,
            white_y: tally.white_y,
            gain: light.gain,
            capped: capped / n as f64,
        }
    }
}

/// `f32`s add up exactly in `f64`, and so in any order, up to this many times
/// the smallest of them.
const EXACT: f64 = (1 << 29) as f64;

/// All of `img` as photo. Sums that could round are added up in order, so
/// the result does not depend on `threads`.
pub(crate) fn photo(img: Rgba<'_>, ctx: &Context, threads: usize, out: &mut [u8]) -> Dimmed {
    let (data, n) = (img.data(), img.pixels());
    let part = 4 * img.width() as usize * portion(img.height() as usize, threads);
    let count = |_: &mut (), data: &[u8]| {
        let mut census = Census::new(ctx);
        census.add_all(data);
        census
    };
    let parts = parallel(threads, data.chunks(part), || (), count);
    let census = parts.into_iter().reduce(Census::join);
    let mut census = census.expect("an image has pixels");
    if threads > 1 && census.veil > 0.0 {
        let blocks = data.chunks(CHECKED).filter(|block| !is_opaque(block));
        census.veil = blocks.flat_map(pixels).map(|px| census.behind(px)).sum();
    }
    let exact = EXACT * opacity(census.faintest + 1);
    let mut tally = census.finish();
    if tally.hist.iter().any(|&weight| weight > exact) {
        let mut census = Census::new(ctx);
        pixels(data).for_each(|px| census.add(px, 1.0));
        tally = census.finish();
    }
    let (light, _) = Exposure::solve(&tally.hist, None, tally.veil, n, tally.white_y, ctx);
    let tone = Tone::new(light, ctx);
    let mut apply = |part: usize| -> f64 {
        let jobs = data.chunks(part).zip(out.chunks_mut(part));
        let capped = parallel(threads, jobs, || (), |_, (src, dst)| tone.apply(src, dst));
        capped.iter().sum()
    };
    let mut capped = apply(part);
    if threads > 1 && capped > exact {
        capped = apply(data.len());
    }
    Dimmed::new(&tally, light, capped, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Settings;
    use crate::transforms::Curve;

    #[test]
    fn tone_matches_the_exposure() {
        let ctx = Context::new(&Settings::default());
        let mut src: Vec<u8> = (0..=255u8)
            .flat_map(|m| {
                let half = m / 2;
                [
                    [m, m, m],
                    [m, m, half],
                    [m, half, 0],
                    [m, 0, 0],
                    [0, m, 0],
                    [half, 0, m],
                ]
            })
            .flat_map(|[r, g, b]| [r, g, b, 255])
            .collect();
        let mut seed = 1u32;
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = (seed >> 8).to_le_bytes();
            src.extend([r, g, b, 255]);
        }
        for (cap, gain) in [
            (0.4, 0.1),
            (0.4, 0.5),
            (0.4, 1.0),
            (0.2, 1.7),
            (0.75, 9.0),
            (1e-36, 4e-36),
        ] {
            let light = Exposure {
                curve: Curve::new(cap, 0.6),
                gain,
            };
            let tone = Tone::new(light, &ctx);
            let is_over = gain > light.curve.knee();
            assert_eq!(
                tone.shoulder.is_some(),
                is_over && cap > LEAST_KNEE,
                "x{gain}"
            );
            let mut out = vec![0; src.len()];
            let capped = tone.apply(&src, &mut out);
            let mut count = 0;
            for (px, out) in pixels(&src).zip(pixels(&out)) {
                let (rgb, capped) = tone.exact(px);
                assert_eq!(u32::from_le_bytes(out), rgb | 255 << 24, "{px:?} x{gain}");
                assert_eq!(tone.caps(px), capped, "{px:?} x{gain}");
                count += u32::from(capped);
            }
            assert_eq!(capped, f64::from(count));
            assert_eq!(count > 0, is_over, "x{gain}");
        }
    }
}
