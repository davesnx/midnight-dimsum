//! The last step of `v008grey`: light neutral pixels of a finished image
//! become a quiet tinted grey.
//!
//! Lightness is read as the WCAG 2 contrast ratio with the ground: the page
//! background, or the image's own dark when that is lighter. One curve and
//! one tint serve the whole image: equal colours stay equal, and greys keep
//! their order.

use crate::color::{linear_to_oklab, oklab_to_linear, quantile_in_place, smoothstep};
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
    /// Share of the image's readable edges whose dark side is no lighter than
    /// the ground.
    pub readable: f64,
    /// OKLab chroma from which a pixel is a colour and stays as it is.
    pub colour: f64,
    /// OKLab chroma of the tint, as a share of the pixel's OKLab lightness.
    pub tint: f64,
    /// OKLab chroma of the image's light greys from which they set the hue
    /// on a neutral background.
    pub image_hue: f64,
    /// Chroma over lightness (OKLab, with the flare) of the background from
    /// which it alone sets the hue.
    pub bg_hue: f64,
}

impl Default for SoftWhiteParams {
    fn default() -> Self {
        SoftWhiteParams {
            knee: 4.5,
            top: 5.5,
            readable: 0.9,
            colour: 0.1,
            tint: 0.03,
            image_hue: 0.03,
            bg_hue: 0.01,
        }
    }
}

/// OKLab (a, b) direction of the tint when neither the background nor the
/// image has a hue: 250 degrees, a slight blue.
const BLUE: [f64; 2] = [-0.342, -0.940];

/// `from` turned toward the direction of `v`, fully when `v` is `full` long.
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

/// Luminance plus flare of the ground: the page background, or the dark side
/// of the image's readable edges (contrast at least `knee` across 1/120 of
/// the longer side) when that is lighter.
fn ground(p: &Planes, ctx: &Context, s: &SoftWhiteParams) -> f64 {
    let (w, h) = (p.width as usize, p.height as usize);
    let step = (w.max(h) / 120).max(1);
    let level: Vec<f64> = (0..p.len())
        .map(|i| {
            let [r, g, b] = rgb(p, i);
            ctx.lum(r, g, b) + FLARE
        })
        .collect();
    let mut dark = Vec::new();
    let mut edge = |i: usize, j: usize| {
        let (lo, hi) = (level[i].min(level[j]), level[i].max(level[j]));
        if hi >= s.knee * lo && p.a[i].min(p.a[j]) >= 0.5 {
            dark.push(lo as f32);
        }
    };
    for i in 0..p.len() {
        if i % w + step < w {
            edge(i, i + step);
        }
        if i / w + step < h {
            edge(i, i + step * w);
        }
    }
    (quantile_in_place(&mut dark, s.readable) as f64).max(ctx.y_bg + FLARE)
}

/// `p` with its light neutral pixels darkened along one curve and tinted.
/// Pixels no lighter than the ground, and colours, stay as they are.
pub fn soft_white(p: &Planes, ctx: &Context, s: &SoftWhiteParams) -> Planes {
    let ground = ground(p, ctx, s);
    let knee = s.knee.ln();
    let curve = Curve::new(s.top.ln(), knee / s.top.ln());
    let mut lean = [0f64; 3];
    let mut soft = Vec::new();
    for i in 0..p.len() {
        let [r, g, b] = rgb(p, i);
        let y = ctx.lum(r, g, b);
        let contrast = ((y + FLARE) / ground).ln();
        if contrast <= 0.0 {
            continue;
        }
        let [_, a, b] = linear_to_oklab(r, g, b);
        let neutral = 1.0 - smoothstep(a.hypot(b) / s.colour);
        if neutral <= 0.0 {
            continue;
        }
        let goal = y + neutral * (ground * curve.apply(contrast).exp() - FLARE - y);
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
    let image = turned(BLUE, [lean[0] / lean[2], lean[1] / lean[2]], s.image_hue);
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
