//! The last step of `v008grey`: light neutral pixels of a finished image
//! become a quiet tinted grey.
//!
//! Lightness is read as the WCAG 2 contrast ratio with the ground: the page
//! background, or the image's own dark when that is lighter. One curve and
//! one tint serve the whole image. The ground rises smoothly near light text
//! on a lighter panel, so that text stays readable; elsewhere equal colours
//! stay equal, and at any place greys and pale colours keep their order.

use crate::color::{linear_to_oklab, oklab_to_linear, smoothstep};
use crate::context::Context;
use crate::image::Planes;
use crate::transforms::Curve;

/// The flare of the WCAG 2 contrast ratio.
const FLARE: f64 = 0.05;

/// Settings of [`soft_white`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoftWhiteParams {
    /// Contrast with the ground up to which greys keep their luminance: the
    /// WCAG 2 minimum for text.
    pub knee: f64,
    /// Contrast with the ground that the lightest grey tends to.
    pub top: f64,
    /// Exponent of the mean of the dark sides that make the ground: the
    /// higher, the more the lighter ones count.
    pub lean: f64,
    /// Share of the readable edges, those with the lightest dark sides, whose
    /// mean is the least ground of the image.
    pub lightest: f64,
    /// Blur radius of the ground, in steps of 1/120 of the longer side.
    pub near: usize,
    /// Readable edges per pixel below which the whole image sets the ground.
    pub few: f64,
    /// OKLab chroma up to which a pixel gets as dark as a grey of its
    /// luminance.
    pub pale: f64,
    /// OKLab chroma from which a pixel is a colour and stays as it is.
    pub vivid: f64,
    /// OKLab chroma from which a pixel has no tint.
    pub colour: f64,
    /// OKLab chroma of the tint at full strength, as a share of the pixel's
    /// OKLab lightness.
    pub tint: f64,
    /// OKLab chroma of the image's light greys from which they set the hue,
    /// at full strength, on a neutral background.
    pub image_hue: f64,
    /// Chroma over lightness (OKLab, with the flare) of the background from
    /// which it alone sets the hue, at full strength.
    pub bg_hue: f64,
}

impl Default for SoftWhiteParams {
    fn default() -> Self {
        SoftWhiteParams {
            knee: 4.5,
            top: 5.5,
            lean: 8.0,
            lightest: 0.2,
            near: 2,
            few: 0.02,
            pale: 0.08,
            vivid: 0.13,
            colour: 0.1,
            tint: 0.03,
            image_hue: 0.03,
            bg_hue: 0.01,
        }
    }
}

/// The tint when neither the background nor the image has a hue, as an OKLab
/// (a, b) vector in units of [`SoftWhiteParams::tint`]: a fifth of the full
/// strength at 250 degrees, a slight cool cast.
const COOL: [f64; 2] = [-0.068, -0.188];

/// `from` blended toward the unit vector along `v`, fully when `v` is `full`
/// long.
fn turned(from: [f64; 2], v: [f64; 2], full: f64) -> [f64; 2] {
    let length = v[0].hypot(v[1]);
    if length <= 0.0 {
        return from;
    }
    let w = smoothstep(length / full);
    [0, 1].map(|k| from[k] + w * (v[k] / length - from[k]))
}

fn rgb(p: &Planes, i: usize) -> [f64; 3] {
    [p.r[i], p.g[i], p.b[i]].map(f64::from)
}

/// Luminance plus flare of the local ground.
struct Ground {
    step: usize,
    width: usize,
    height: usize,
    level: Vec<f64>,
}

impl Ground {
    /// The least ground is the page background, or the mean of the lightest
    /// dark sides of the image's readable edges (contrast at least `knee`
    /// across 1/120 of the longer side). Near light strokes between two dark
    /// sides it rises to the power mean of those sides. Dark ink on light
    /// paper does not count there: its paper is one object.
    fn new(p: &Planes, ctx: &Context, s: &SoftWhiteParams) -> Ground {
        let (w, h) = (p.width as usize, p.height as usize);
        let step = (w.max(h) / 120).max(1);
        let (width, height) = (w.div_ceil(step), h.div_ceil(step));
        let floor = ctx.y_bg + FLARE;
        let level: Vec<f64> = (0..p.len())
            .map(|i| {
                let [r, g, b] = rgb(p, i);
                ctx.lum(r, g, b) + FLARE
            })
            .collect();
        let mut count = vec![0f64; width * height];
        let mut dark = vec![0f64; width * height];
        let mut sides = Vec::new();
        let readable =
            |i: usize, j: usize| level[j] >= s.knee * level[i] && p.a[i].min(p.a[j]) >= 0.5;
        for i in 0..p.len() {
            let (x, y) = (i % w, i / w);
            for (n, v, by) in [(w, x, step), (h, y, step * w)] {
                if v + step < n {
                    let j = i + by;
                    if readable(i, j) || readable(j, i) {
                        sides.push(level[i].min(level[j]).max(floor) as f32);
                    }
                    if v >= step && readable(i - by, i) && readable(j, i) {
                        let c = y / step * width + x / step;
                        count[c] += 1.0;
                        dark[c] += level[i - by].max(level[j]).max(floor).powf(s.lean);
                    }
                }
            }
        }
        let cell = (step * step) as f64;
        let image = tail_mean(&mut sides, s.lightest).unwrap_or(floor);
        for _ in 0..3 {
            count = blurred(&count, width, height, s.near);
            dark = blurred(&dark, width, height, s.near);
        }
        let few = s.few * cell;
        let level = (0..width * height)
            .map(|c| {
                let local = (dark[c] + few * image.powf(s.lean)) / (count[c] + few);
                local.powf(1.0 / s.lean).max(image)
            })
            .collect();
        Ground {
            step,
            width,
            height,
            level,
        }
    }

    /// The ground at pixel (`x`, `y`), bilinear between cell centres.
    fn at(&self, x: usize, y: usize) -> f64 {
        let split = |v: usize, n: usize| {
            let c = ((v as f64 + 0.5) / self.step as f64 - 0.5).clamp(0.0, (n - 1) as f64);
            let lo = c as usize;
            (lo, (lo + 1).min(n - 1), c - lo as f64)
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (split(x, self.width), split(y, self.height));
        let row = |y: usize| {
            let (a, b) = (
                self.level[y * self.width + x0],
                self.level[y * self.width + x1],
            );
            a + fx * (b - a)
        };
        row(y0) + fy * (row(y1) - row(y0))
    }
}

/// The mean of the lightest `share` of `v`.
fn tail_mean(v: &mut [f32], share: f64) -> Option<f64> {
    let n = ((v.len() as f64 * share).ceil() as usize).min(v.len());
    let from = v.len() - n;
    if n == 0 {
        return None;
    }
    v.select_nth_unstable_by(from, f32::total_cmp);
    Some(v[from..].iter().map(|&x| x as f64).sum::<f64>() / n as f64)
}

/// `v` averaged over a square of `2 * r + 1` cells, the border repeated.
fn blurred(v: &[f64], w: usize, h: usize, r: usize) -> Vec<f64> {
    let line = |v: &[f64], n: usize, at: &dyn Fn(usize) -> usize| -> Vec<f64> {
        (0..n)
            .map(|i| {
                (0..=2 * r)
                    .map(|k| v[at((i + k).saturating_sub(r).min(n - 1))])
                    .sum::<f64>()
                    / (2 * r + 1) as f64
            })
            .collect()
    };
    let rows: Vec<f64> = (0..h)
        .flat_map(|y| line(v, w, &move |x| y * w + x))
        .collect();
    let mut out = vec![0f64; w * h];
    for x in 0..w {
        for (y, m) in line(&rows, h, &|y| y * w + x).into_iter().enumerate() {
            out[y * w + x] = m;
        }
    }
    out
}

/// `p` with its light neutral pixels darkened along one curve and tinted.
/// Pixels no lighter than the ground, and colours, stay as they are.
pub fn soft_white(p: &Planes, ctx: &Context, s: &SoftWhiteParams) -> Planes {
    let ground = Ground::new(p, ctx, s);
    let w = p.width as usize;
    let knee = s.knee.ln();
    let curve = Curve::new(s.top.ln(), knee / s.top.ln());
    let mut lean = [0f64; 3];
    let mut soft = Vec::new();
    for i in 0..p.len() {
        let [r, g, b] = rgb(p, i);
        let y = ctx.lum(r, g, b);
        let ground = ground.at(i % w, i / w);
        let contrast = ((y + FLARE) / ground).ln();
        if contrast <= 0.0 {
            continue;
        }
        let [_, a, b] = linear_to_oklab(r, g, b);
        let chroma = a.hypot(b);
        let pale = 1.0 - smoothstep((chroma - s.pale) / (s.vivid - s.pale));
        if pale <= 0.0 {
            continue;
        }
        let neutral = 1.0 - smoothstep(chroma / s.colour);
        let goal = y + pale * (ground * curve.apply(contrast).exp() - FLARE - y);
        let w = neutral * smoothstep(contrast / knee);
        let share = w * p.a[i] as f64;
        lean = [lean[0] + share * a, lean[1] + share * b, lean[2] + share];
        soft.push((i, goal, w));
    }
    let mut out = p.clone();
    if lean[2] <= 0.0 {
        return out;
    }
    let [r, g, b] = ctx.bg_lin.map(|c| c + FLARE);
    let [bg_l, bg_a, bg_b] = linear_to_oklab(r, g, b);
    let image = turned(COOL, [lean[0] / lean[2], lean[1] / lean[2]], s.image_hue);
    let [da, db] = turned(image, [bg_a / bg_l, bg_b / bg_l], s.bg_hue);
    let tint = oklab_to_linear(1.0, s.tint * da, s.tint * db);
    for (i, goal, w) in soft {
        let v = rgb(p, i);
        let [r, g, b] = [0, 1, 2].map(|k| v[k] * (1.0 + w * (tint[k] - 1.0)));
        let gain = (goal / ctx.lum(r, g, b)).min(1.0 / r.max(g).max(b));
        (out.r[i], out.g[i], out.b[i]) = ((gain * r) as f32, (gain * g) as f32, (gain * b) as f32);
    }
    out
}
