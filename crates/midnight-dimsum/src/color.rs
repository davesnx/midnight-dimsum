//! Colour maths shared by every transform. Ported from `src/color.js` (commit 8b7a67b).
//!
//! Spaces: "encoded" sRGB 0..1, "linear" light 0..1 (luminance lives here),
//! and OKLab with Ottosson's toe lightness L_r.
//!
//! The JS computes in f64 (`Math`) and stores in `Float32Array`. Do the same
//! here: f64 maths, f32 storage, or the output drifts.

use std::cell::Cell;
use std::f64::consts::TAU;
use std::sync::LazyLock;

pub fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `srgb_to_linear` halfway between 256ths, and the inverse of the base of
/// its power there.
static LINEAR: LazyLock<[[f64; 2]; 257]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let c = (i as f64 + 0.5) / 256.0;
        [((c + 0.055) / 1.055).powf(2.4), 1.0 / (c + 0.055)]
    })
});

/// `srgb_to_linear` up to 1, off by less than 4e-13 of its value: the
/// series of `(1 + u)^2.4` from the nearest place in `LINEAR`.
fn quick_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    let i = (c * 256.0) as usize;
    let [value, inverse] = LINEAR[i];
    let u = (c - (i as f64 + 0.5) / 256.0) * inverse;
    value * (1.0 + u * (2.4 + u * (1.68 + u * (0.224 + u * (-0.0336 + u * 0.010752)))))
}

/// `srgb_to_linear`, rounded to f32 as the planes store it.
pub(crate) fn decode_f32(c: f64) -> f32 {
    if c <= 1.0 {
        let v = quick_linear(c);
        let (low, high) = ((v * (1.0 - 1e-12)) as f32, (v * (1.0 + 1e-12)) as f32);
        if low == high {
            return low;
        }
    }
    srgb_to_linear(c) as f32
}

pub fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Linear value for each 8-bit encoded value (`DECODE`, a `Float32Array`).
pub static DECODE: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f64 / 255.0) as f32));

/// `linear_to_srgb` of `DECODE`.
pub(crate) static ENCODED: LazyLock<[f64; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| linear_to_srgb(DECODE[i] as f64)));

/// A function of one number with the results of its latest calls.
pub(crate) struct Memo {
    f: fn(f64) -> f64,
    slots: Vec<Cell<(u64, f64)>>,
}

impl Memo {
    pub(crate) fn new(f: fn(f64) -> f64) -> Self {
        let slots = vec![Cell::new((0f64.to_bits(), f(0.0))); 4096];
        Self { f, slots }
    }

    pub(crate) fn of(&self, v: f64) -> f64 {
        let key = v.to_bits();
        let slot = &self.slots[(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize];
        let (known, value) = slot.get();
        if known == key {
            return value;
        }
        let value = (self.f)(v);
        slot.set((key, value));
        value
    }
}

/// Linear value to 0..=255, clamped (`encode8`).
pub fn encode8(c: f64) -> u8 {
    if c.is_nan() || c <= 0.0 {
        0
    } else if c >= 1.0 {
        255
    } else {
        (linear_to_srgb(c) * 255.0).round() as u8
    }
}

/// Smallest f32 that encodes to each code: `THRESHOLDS[k]` is the least
/// `c` with `encode8(c) >= k` (index 0 unused). Found by bisection on the
/// f32 bit pattern, which orders like the value for non-negative floats.
static THRESHOLDS: LazyLock<[f32; 256]> = LazyLock::new(|| {
    let mut t = [0f32; 256];
    for (k, slot) in t.iter_mut().enumerate().skip(1) {
        let (mut lo, mut hi) = (0u32, 1f32.to_bits());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if (encode8(f32::from_bits(mid) as f64) as usize) < k {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        *slot = f32::from_bits(lo);
    }
    t
});

pub(crate) fn code_threshold(code: usize) -> f32 {
    THRESHOLDS[code]
}

const BUCKETS: usize = 4096;

/// For each of `BUCKETS` equal slices of 0..1, the code of its lower end.
/// The steepest part of the sRGB curve spans under one code per bucket, so
/// `encode8_f32` walks at most a step or two from here.
static BUCKET_START: LazyLock<[u8; BUCKETS]> =
    LazyLock::new(|| std::array::from_fn(|b| encode8_f32_slow((b as f64 / BUCKETS as f64) as f32)));

fn encode8_f32_slow(c: f32) -> u8 {
    let t = &*THRESHOLDS;
    (t[1..].partition_point(|&th| th <= c)) as u8
}

/// `encode8` for f32 inputs (all planes are f32) by table lookup instead of
/// a `powf`. Exactly equal to `encode8(c as f64)` for every f32
/// (`encode8_f32_matches_encode8_for_every_f32`).
#[inline]
pub fn encode8_f32(c: f32) -> u8 {
    if c.is_nan() || c <= 0.0 {
        return 0;
    }
    if c >= 1.0 {
        return 255;
    }
    let t = &*THRESHOLDS;
    let mut k = BUCKET_START[(c * BUCKETS as f32) as usize];
    while k < 255 && c >= t[k as usize + 1] {
        k += 1;
    }
    k
}

/// Rec. 709 relative luminance of linear RGB.
pub fn luminance(r: f64, g: f64, b: f64) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn linear_to_oklab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
}

/// `linear_to_oklab` with toe lightness, rounded to f32 as `mask::Lab`
/// stores it.
pub fn linear_to_lab(r: f64, g: f64, b: f64) -> [f32; 3] {
    #[cfg(target_arch = "wasm32")]
    if let Some(lab) = quick_lab(r, g, b) {
        return lab;
    }
    let [l, a, b] = linear_to_oklab(r, g, b);
    [toe(l) as f32, a as f32, b as f32]
}

/// `linear_to_lab` for a target without fused multiply-add, where `cbrt`
/// emulates one; `None` when its error could change the rounding to f32.
#[cfg(any(test, target_arch = "wasm32"))]
fn quick_lab(r: f64, g: f64, b: f64) -> Option<[f32; 3]> {
    let lab = quick_oklab(r, g, b);
    lab.iter()
        .all(|&v| rounds_alike(v, 1e-14))
        .then(|| lab.map(|v| v as f32))
}

/// `linear_to_lab` of an sRGB colour, alpha last, that is decoded to f32
/// and laid over white in sRGB. The a and b of a grey, both below `GREY`,
/// can be off by 5e-12.
pub(crate) fn srgb_to_lab(px: [f32; 4]) -> [f32; 3] {
    quick_srgb_to_lab(px).unwrap_or_else(|| {
        let [r, g, b, a] = px;
        let c = |v: f32| on_white(decode_f32(v as f64) as f64, a as f64);
        linear_to_lab(c(r), c(g), c(b))
    })
}

/// `linear_to_lab` of an RGBA8 pixel laid over white in sRGB. The a and b
/// of a translucent grey, both below `GREY`, can be off by 5e-12.
pub(crate) fn rgba_to_lab([r, g, b, a]: [u8; 4]) -> [f32; 3] {
    if a == 255 {
        let c = |v: u8| DECODE[v as usize] as f64;
        return linear_to_lab(c(r), c(g), c(b));
    }
    let a = (a as f64 / 255.0) as f32 as f64;
    let over = [r, g, b].map(|v| a * ENCODED[v as usize] + 1.0 - a);
    quick_lab_of(over.map(quick_linear)).unwrap_or_else(|| {
        let [r, g, b] = over.map(srgb_to_linear);
        linear_to_lab(r, g, b)
    })
}

/// A linear channel laid over white in sRGB, as browsers do.
pub(crate) fn on_white(v: f64, a: f64) -> f64 {
    if a < 1.0 {
        srgb_to_linear(a * linear_to_srgb(v) + 1.0 - a)
    } else {
        v
    }
}

const GREY: f64 = 1e-6;

/// `srgb_to_lab` for an alpha next to 1, as sums of weights leave it; `None`
/// when its error could change the rounding to f32.
fn quick_srgb_to_lab([r, g, b, a]: [f32; 4]) -> Option<[f32; 3]> {
    const KNEE: f64 = 0.04045;
    let veil = 1.0 - a as f64;
    let near_knee = |c: f32| (c as f64 - KNEE).abs() < 2e-5;
    if veil > 1e-5 || near_knee(r) || near_knee(g) || near_knee(b) {
        return None;
    }
    let c = |c: f32| {
        let (v, c) = (decode_f32(c as f64) as f64, c as f64);
        let step = veil * (1.0 - c);
        if c <= KNEE {
            v + step / 12.92
        } else {
            let u = step / (c + 0.055);
            v * (1.0 + u * (2.4 + u * 1.68))
        }
    };
    quick_lab_of([c(r), c(g), c(b)])
}

/// `linear_to_lab` of channels off by up to 1e-12 of their value; `None`
/// when that could change the rounding to f32.
fn quick_lab_of([r, g, b]: [f64; 3]) -> Option<[f32; 3]> {
    const ERROR: f64 = 5e-12;
    let [l, a, b] = quick_oklab(r, g, b);
    let is_grey = a.abs() < GREY && b.abs() < GREY;
    let is_sure = |v: f64| rounds_alike(v, ERROR);
    (is_sure(l) && (is_grey || is_sure(a) && is_sure(b))).then_some([l as f32, a as f32, b as f32])
}

/// Whether everything within `error` of `v` is the same f32.
fn rounds_alike(v: f64, error: f64) -> bool {
    (v - error) as f32 == (v + error) as f32
}

/// `linear_to_oklab` with toe lightness, off by less than 1e-14.
fn quick_oklab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let l = quick_cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    let m = quick_cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    let s = quick_cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    [
        toe(0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s),
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
}

/// Cube root of a normal positive number within a few ulps: two steps of the
/// series of `(1 - e)^(-1/3)` towards `1 / cbrt(x)`.
fn quick_cbrt(x: f64) -> f64 {
    const GUESS: u32 = 0x553e_f0ff;
    let y = f64::from_bits(((GUESS - (x.to_bits() >> 32) as u32 / 3) as u64) << 32);
    let e = 1.0 - x * y * (y * y);
    let y = y + y * e * (1.0 / 3.0 + e * (2.0 / 9.0 + e * (14.0 / 81.0 + e * (35.0 / 243.0))));
    let e = 1.0 - x * y * (y * y);
    let y = y + y * e * (1.0 / 3.0 + e * (2.0 / 9.0));
    x * (y * y)
}

/// Length of the vector of two f32 values.
pub(crate) fn length(a: f64, b: f64) -> f64 {
    #[cfg(target_arch = "wasm32")]
    return (a * a + b * b).sqrt();
    #[cfg(not(target_arch = "wasm32"))]
    a.hypot(b)
}

pub fn oklab_to_linear(l: f64, a: f64, b: f64) -> [f64; 3] {
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.291485548 * b).powi(3);
    [
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_,
    ]
}

const K1: f64 = 0.206;
const K2: f64 = 0.03;
const K3: f64 = (1.0 + K1) / (1.0 + K2);

/// Ottosson's toe: OKLab L to L_r, close to CIELAB L* / 100.
pub fn toe(x: f64) -> f64 {
    let u = K3 * x - K1;
    0.5 * (u + (u * u + 4.0 * K2 * K3 * x).sqrt())
}

pub fn toe_inv(x: f64) -> f64 {
    (x * x + K1 * x) / (K3 * (x + K2))
}

pub(crate) fn in_gamut(rgb: [f64; 3]) -> bool {
    const EPS: f64 = 1e-4;
    rgb.iter().all(|&c| (-EPS..=1.0 + EPS).contains(&c))
}

/// OKLab to linear sRGB, reducing chroma at constant L and hue until the
/// colour fits the gamut (bisection, 12 steps, as in the JS).
pub fn oklab_to_linear_clipped(l: f64, a: f64, b: f64) -> [f64; 3] {
    let rgb = oklab_to_linear(l, a, b);
    if in_gamut(rgb) {
        return rgb;
    }
    if l >= 1.0 {
        return [1.0; 3];
    }
    if l <= 0.0 {
        return [0.0; 3];
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if in_gamut(oklab_to_linear(l, a * mid, b * mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    oklab_to_linear(l, a * lo, b * lo).map(clamp01)
}

const HUE_BINS: usize = 4096;

static SATURATION: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..=HUE_BINS)
        .map(|i| {
            let (b, a) = (i as f64 * TAU / HUE_BINS as f64).sin_cos();
            let (mut lo, mut hi) = (0.0, 2.0);
            for _ in 0..30 {
                let mid = (lo + hi) / 2.0;
                if oklab_to_linear(1.0, mid * a, mid * b)
                    .iter()
                    .all(|&c| c >= 0.0)
                {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        })
        .collect()
});

// `Gamut::max_chroma` above the cusp ports the Halley step of
// `find_gamut_intersection` from <https://bottosson.github.io/posts/gamutclipping/>.
//
// Copyright (c) 2021 Björn Ottosson
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
pub(crate) struct Gamut {
    k: [f64; 3],
    s: f64,
    cusp: f64,
    room: f64,
}

impl Gamut {
    pub(crate) fn of(l: f64, a: f64, b: f64) -> Gamut {
        let c = a.hypot(b);
        let (a, b) = (a / c, b / c);
        let table = &*SATURATION;
        let u = b.atan2(a).rem_euclid(TAU) / TAU * HUE_BINS as f64;
        let i = (u as usize).min(HUE_BINS - 1);
        let s = table[i] + (u - i as f64) * (table[i + 1] - table[i]);
        let [r, g, bl] = oklab_to_linear(1.0, s * a, s * b);
        let mut gamut = Gamut {
            k: [
                0.3963377774 * a + 0.2158037573 * b,
                -0.1055613458 * a - 0.0638541728 * b,
                -0.0894841775 * a - 1.291485548 * b,
            ],
            s,
            cusp: (1.0 / r.max(g).max(bl)).cbrt(),
            room: 0.0,
        };
        gamut.room = gamut.max_chroma(l).max(c);
        gamut
    }

    pub(crate) fn gain(&self, l2: f64) -> f64 {
        (self.max_chroma(l2) / self.room).min(1.0)
    }

    fn max_chroma(&self, l: f64) -> f64 {
        const RGB: [[f64; 3]; 3] = [
            [4.0767416621, -3.3077115913, 0.2309699292],
            [-1.2684380046, 2.6097574011, -0.3413193965],
            [-0.0041960863, -0.7034186147, 1.707614701],
        ];
        let (k, cusp) = (self.k, self.cusp);
        let l = clamp01(l);
        if l <= cusp {
            return self.s * l;
        }
        let mut t = self.s * cusp * (1.0 - l) / (1.0 - cusp);
        for _ in 0..3 {
            let x = k.map(|k| l + t * k);
            let f0 = x.map(|x| x * x * x);
            let f1 = [0, 1, 2].map(|j| 3.0 * k[j] * x[j] * x[j]);
            let f2 = [0, 1, 2].map(|j| 6.0 * k[j] * k[j] * x[j]);
            let dot = |w: &[f64; 3], f: [f64; 3]| w[0] * f[0] + w[1] * f[1] + w[2] * f[2];
            let step = RGB.iter().map(|w| {
                let (r, r1, r2) = (dot(w, f0) - 1.0, dot(w, f1), dot(w, f2));
                let u = r1 / (r1 * r1 - 0.5 * r * r2);
                if u >= 0.0 { -r * u } else { f64::MAX }
            });
            t += step.fold(f64::MAX, f64::min);
        }
        t
    }
}

/// JS `clamp01`: NaN passes through, like `x < 0 ? 0 : x > 1 ? 1 : x`.
#[allow(clippy::manual_clamp)] // f64::clamp would keep the same NaN, but this reads like the JS
pub fn clamp01(x: f64) -> f64 {
    if x < 0.0 {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// JS `Math.round`: nearest integer, ties toward +infinity.
#[inline]
pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `quantile` without weights: the value at rank `floor(q * n)` in
/// ascending order (`Float32Array.sort` order). Reorders `values`; selects
/// instead of sorting, so linear time.
pub fn quantile_in_place(values: &mut [f32], q: f64) -> f32 {
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    let k = (n - 1).min((q * n as f64).floor() as usize);
    *values.select_nth_unstable_by(k, f32::total_cmp).1
}

/// JS `pct`: `${Math.round(x * 100)}%`.
pub fn pct(x: f64) -> String {
    format!("{}%", js_round(x * 100.0))
}

/// JS `x.toFixed(digits)` for finite x of moderate size (ties away from
/// zero on the exact binary value, which is what the JS does for positives).
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return format!("{x}");
    }
    let scale = 10f64.powi(digits as i32);
    let r = js_round(x.abs() * scale) / scale;
    let s = format!("{:.*}", digits, r);
    if x < 0.0 && r != 0.0 {
        format!("-{s}")
    } else {
        s
    }
}

pub fn smoothstep(x: f64) -> f64 {
    let c = clamp01(x);
    c * c * (3.0 - 2.0 * c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, eps: f64) {
        assert!((a - b).abs() <= eps, "{a} vs {b} (eps {eps})");
    }

    #[test]
    fn oklab_round_trips_and_white_is_l1() {
        let [l, a, b] = linear_to_oklab(1.0, 1.0, 1.0);
        close(l, 1.0, 1e-6);
        close(a, 0.0, 1e-6);
        close(b, 0.0, 1e-6);
        let [l, a, b] = linear_to_oklab(0.2, 0.5, 0.9);
        let rgb = oklab_to_linear(l, a, b);
        for (got, want) in rgb.into_iter().zip([0.2, 0.5, 0.9]) {
            close(got, want, 1e-6);
        }
    }

    #[test]
    fn quick_lab_is_linear_to_lab() {
        let mut quick = 0;
        for i in 0..1 << 24 {
            if i % 97 != 0 {
                continue;
            }
            let [r, g, b] = [i, i >> 8, i >> 16].map(|c| DECODE[c & 0xff] as f64);
            if let Some(lab) = quick_lab(r, g, b) {
                assert_eq!(lab, linear_to_lab(r, g, b), "{i:06x}");
                quick += 1;
            }
        }
        assert!(quick > 170_000);
        for x in [1e-300, 1e-45, 1e-6, 0.3, 1.0, 1.0001] {
            close(quick_cbrt(x) / x.cbrt(), 1.0, 1e-15);
        }
    }

    #[test]
    fn decode_f32_is_srgb_to_linear() {
        for bits in (0..=1f32.to_bits()).step_by(5_003) {
            let c = f32::from_bits(bits);
            assert_eq!(
                decode_f32(c as f64),
                srgb_to_linear(c as f64) as f32,
                "{c:e}"
            );
        }
    }

    #[test]
    fn srgb_to_lab_decodes_and_lays_on_white() {
        let slow = |[r, g, b, a]: [f32; 4]| {
            let c = |v: f32| on_white(srgb_to_linear(v as f64) as f32 as f64, a as f64);
            linear_to_lab(c(r), c(g), c(b))
        };
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1 << 24) as f32
        };
        let mut quick = 0;
        for i in 0..150_000 {
            let [r, g, b, veil] = std::array::from_fn(|_| next());
            let px = [r, g, b, 1.0 - veil * [0.0, 1e-5, 1.0][i % 3]];
            assert_eq!(srgb_to_lab(px), slow(px), "{px:?}");
            quick += usize::from(quick_srgb_to_lab(px).is_some());
        }
        assert!(quick > 90_000);
        for i in 0..=3_000 {
            let c = i as f32 / 3_000.0;
            let px = [c, c, c, 1.0 - next() * 1e-5];
            let (got, want) = (srgb_to_lab(px), slow(px));
            assert_eq!(got[0], want[0], "{px:?}");
            close(got[1] as f64, want[1] as f64, 5e-12);
            close(got[2] as f64, want[2] as f64, 5e-12);
        }
    }

    #[test]
    fn rgba_to_lab_decodes_and_lays_on_white() {
        for a in (0..=255).step_by(5) {
            let alpha = (a as f64 / 255.0) as f32 as f64;
            let c = |v: u8| on_white(DECODE[v as usize] as f64, alpha);
            for i in 0..18 * 18 * 18 {
                let [r, g, b] = [i / 324, i / 18 % 18, i % 18].map(|v| (15 * v) as u8);
                let got = rgba_to_lab([r, g, b, a as u8]);
                let want = linear_to_lab(c(r), c(g), c(b));
                let off = |k: usize| (got[k] as f64 - want[k] as f64).abs();
                let is_grey = want[1].abs().max(want[2].abs()) < GREY as f32;
                let slack = if is_grey { 5e-12 } else { 0.0 };
                assert!(
                    off(0) == 0.0 && off(1).max(off(2)) <= slack,
                    "{r},{g},{b} at {a}"
                );
            }
        }
    }

    #[test]
    fn toe_inverts() {
        for x in [0.0, 0.1, 0.5, 0.9, 1.0] {
            close(toe_inv(toe(x)), x, 1e-9);
        }
    }

    /// About a billion f32 values: run with
    /// `cargo test --release -p midnight-dimsum -- --ignored encode8_f32`.
    #[test]
    #[ignore = "exhaustive, ~10 s in release"]
    fn encode8_f32_matches_encode8_for_every_f32() {
        let one = 1f32.to_bits();
        for bits in 0..=one + 1000 {
            let c = f32::from_bits(bits);
            assert_eq!(encode8_f32(c), encode8(c as f64), "{c:e}");
        }
        for c in [
            -0.0f32,
            -1.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            2.0,
        ] {
            assert_eq!(encode8_f32(c), encode8(c as f64), "{c:e}");
        }
    }

    #[test]
    fn encode8_f32_matches_at_code_boundaries() {
        for k in 1..256 {
            let t = THRESHOLDS[k];
            for c in [
                t,
                f32::from_bits(t.to_bits() - 1),
                f32::from_bits(t.to_bits() + 1),
            ] {
                assert_eq!(encode8_f32(c), encode8(c as f64), "{c:e}");
            }
        }
    }

    #[test]
    fn encode8_round_trips_decode() {
        for i in 0..=255u8 {
            assert_eq!(encode8(DECODE[i as usize] as f64), i);
        }
    }
}
