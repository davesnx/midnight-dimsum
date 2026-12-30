use std::sync::LazyLock;

use crate::color::{DECODE, encode8_f32, smoothstep, srgb_to_linear};
use crate::context::Context;
use crate::image::Rgba;
use crate::transforms::{BINS, Exposure};

struct Luma([[f64; 256]; 3]);

impl Luma {
    fn new(ctx: &Context) -> Self {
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
    fn of(&self, px: [u8; 4]) -> f64 {
        let [r, g, b] = &self.0;
        r[px[0] as usize] + g[px[1] as usize] + b[px[2] as usize]
    }
}

#[inline]
fn bin(y: f64) -> usize {
    ((y as f32 * BINS as f32) as usize).min(BINS - 1)
}

struct Census {
    hist: Vec<f64>,
    fixed_sum: f64,
    light_share: f64,
}

impl Census {
    fn of(img: Rgba<'_>, ctx: &Context) -> Self {
        let luma = Luma::new(ctx);
        let light_y = srgb_to_linear(0.7);
        let (hist, fixed_sum, light, counted) = if is_opaque(img.data()) {
            let mut lanes = [[0u32; BINS]; 4];
            let mut light = 0usize;
            let mut chunks = img.data().chunks_exact(16);
            for quad in &mut chunks {
                for (lane, px) in lanes.iter_mut().zip(pixels(quad)) {
                    let y = luma.of(px);
                    light += (y >= light_y) as usize;
                    lane[bin(y)] += 1;
                }
            }
            for px in pixels(chunks.remainder()) {
                let y = luma.of(px);
                light += (y >= light_y) as usize;
                lanes[0][bin(y)] += 1;
            }
            let hist = (0..BINS)
                .map(|k| lanes.iter().map(|lane| lane[k] as f64).sum())
                .collect();
            (hist, 0.0, light, img.pixels())
        } else {
            let mut hist = vec![0.0; BINS];
            let (mut fixed_sum, mut light, mut counted) = (0.0, 0, 0);
            for px in pixels(img.data()) {
                let y = luma.of(px);
                let a = (px[3] as f64 / 255.0) as f32 as f64;
                hist[bin(y)] += a;
                fixed_sum += (1.0 - a) * ctx.y_bg;
                if px[3] >= 128 {
                    counted += 1;
                    light += (y >= light_y) as usize;
                }
            }
            (hist, fixed_sum, light, counted)
        };
        Census {
            hist,
            fixed_sum,
            light_share: if counted > 0 {
                light as f64 / counted as f64
            } else {
                0.0
            },
        }
    }
}

fn pixels(data: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    data.chunks_exact(4).map(|px| [px[0], px[1], px[2], px[3]])
}

fn is_opaque(data: &[u8]) -> bool {
    data.chunks(4096)
        .all(|chunk| pixels(chunk).fold(u8::MAX, |all, px| all & px[3]) == u8::MAX)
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
            let distance = |t: f32| (start - t).max(t - end).max(0.0);
            let below = (0..255)
                .min_by(|&i, &j| distance(at[i]).total_cmp(&distance(at[j])))
                .expect("255 thresholds");
            Step {
                at: at[below],
                below: below as u32,
            }
        })
        .collect()
});

const SEGMENTS: usize = 2048;

struct Shoulder {
    knee: f32,
    scale: f32,
    segments: Vec<[f32; 2]>,
    slack: f32,
}

impl Shoulder {
    fn new(light: Exposure) -> Self {
        let (knee, top) = (light.curve.knee(), light.gain.max(light.curve.knee()));
        let step = (top - knee) / SEGMENTS as f64;
        let ratio = |i: usize| {
            let t = knee + i as f64 * step;
            light.curve.apply(t) / t
        };
        let nodes: Vec<f64> = (0..=SEGMENTS + 1).map(ratio).collect();
        let cap = knee / 0.6;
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
        let i = (x as usize).min(SEGMENTS);
        let [from, rise] = self.segments[i];
        from + (x - i as f32) * rise
    }
}

struct Tone {
    light: Exposure,
    luma: Luma,
    luma32: [f32; 3],
    flat: [[u32; 256]; 3],
    shoulder: Option<Shoulder>,
}

const OVER: u32 = 1 << 24;

impl Tone {
    fn new(light: Exposure, ctx: &Context) -> Self {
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
        Tone {
            light,
            luma: Luma::new(ctx),
            luma32: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
                .map(|[r, g, b]| ctx.lum(r, g, b) as f32),
            flat: [shift(0), shift(8), shift(16)],
            shoulder: (light.curve.knee() > 0.0 && light.gain > light.curve.knee())
                .then(|| Shoulder::new(light))
                .filter(|s| s.slack < 5e-5),
        }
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

    fn apply(&self, img: Rgba<'_>, out: &mut [u8]) -> f64 {
        const BLOCK: usize = 256;
        let decode = &*DECODE;
        let codes: &[Step; STEPS] = CODES[..].try_into().expect("one step per bucket");
        let [red, green, blue] = &self.flat;
        let mut capped = 0.0;
        let mut last = ([0; 4], (0, false));
        last.1 = self.exact(last.0);
        for (src, dst) in img.data().chunks(4 * BLOCK).zip(out.chunks_mut(4 * BLOCK)) {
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
                    capped += (px[3] as f64 / 255.0) as f32 as f64;
                }
                dst[at].copy_from_slice(&(v | (px[3] as u32) << 24).to_le_bytes());
            }
        }
        capped
    }
}

pub(crate) struct Photo {
    pub(crate) light_share: f64,
    pub(crate) level: f64,
    pub(crate) white_y: f64,
    pub(crate) gain: f64,
    pub(crate) capped: f64,
}

pub(crate) fn photo(img: Rgba<'_>, ctx: &Context, out: &mut [u8]) -> Photo {
    let census = Census::of(img, ctx);
    let s = &ctx.settings;
    let t = smoothstep((census.light_share - 0.3) / 0.6);
    let level = s.brightness + (s.white_mostly - s.brightness) * t;
    let white_y = srgb_to_linear(level);
    let n = img.pixels();
    let (light, _) = Exposure::solve(&census.hist, None, census.fixed_sum, n, white_y, ctx);
    let capped = Tone::new(light, ctx).apply(img, out);
    Photo {
        light_share: census.light_share,
        level,
        white_y,
        gain: light.gain,
        capped: capped / n as f64,
    }
}
