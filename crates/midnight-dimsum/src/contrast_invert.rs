//! Contrast-preserving inversion (Jordan Yoon-Buck, "Contrast preserving
//! color inversion", 2024, <https://jordan.yoonbuck.com/post/contrast-preserving-inversion/>),
//! the invert layer of `v008`.
//!
//! The article inverts WCAG 2 relative luminance with
//! `f(Y) = (1 - Y) / (20 Y + 1)`, so that the WCAG contrast ratio
//! `(Y1 + 0.05) / (Y2 + 0.05)` of any two colours is the same after
//! inversion, and then finds the colour with the same HSL hue and saturation
//! (HSL of encoded sRGB) whose luminance is `f(Y)`, by bisection on HSL
//! lightness ([`invert`]). HSL hue is not perceived hue (blue turns purple),
//! so `v008` keeps the OKLab hue instead ([`with_luminance_oklab`]).
//!
//! On the WCAG contrast scale ([`position`]) `f` is a reflection, so the
//! page mapping in [`invert_pixel`] scales that scale onto the range from
//! the page background to the page text: every contrast ratio `r` between
//! two inverted pixels of one range becomes `r^s`, with `s` the same for all
//! pairs.

use std::cell::RefCell;

use crate::color::{
    Gamut, clamp01, linear_to_oklab, linear_to_srgb, luminance, oklab_to_linear,
    oklab_to_linear_clipped, smoothstep, srgb_to_linear, toe_inv,
};
use crate::context::Context;
use crate::smart::InvertParams;

const BISECT: usize = 32;

/// The article's luminance inversion: `(1 - y) / (20 y + 1)`, in 0..1.
pub fn invert_luminance(y: f64) -> f64 {
    clamp01((1.0 - y) / (20.0 * y + 1.0))
}

/// Position of luminance `y` on the WCAG contrast scale: 0 for black,
/// 1 for white, `ln((y + 0.05) / 0.05) / ln 21`.
pub fn position(y: f64) -> f64 {
    ((y + 0.05) / 0.05).ln() / 21f64.ln()
}

/// The luminance at position `t` of the WCAG contrast scale.
pub fn luminance_at(t: f64) -> f64 {
    0.05 * 21f64.powf(t) - 0.05
}

/// HSL hue (0..6) and saturation of linear RGB, from its encoded sRGB.
fn hue_saturation(rgb: [f64; 3]) -> (f64, f64) {
    let [r, g, b] = rgb.map(|c| linear_to_srgb(clamp01(c)));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d <= 0.0 {
        return (0.0, 0.0);
    }
    let l = (max + min) / 2.0;
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h, s.min(1.0))
}

/// Linear RGB of HSL (`h` in 0..6) on encoded sRGB.
fn hsl_linear(h: f64, s: f64, l: f64) -> [f64; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as usize {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| srgb_to_linear(clamp01(v + m)))
}

/// The article's `withLuminance`: the colour with the HSL hue and
/// saturation of `rgb` (linear) whose relative luminance is `y`.
pub fn with_luminance(rgb: [f64; 3], y: f64) -> [f64; 3] {
    let (h, s) = hue_saturation(rgb);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..BISECT {
        let mid = (lo + hi) / 2.0;
        let [r, g, b] = hsl_linear(h, s, mid);
        if luminance(r, g, b) > y {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hsl_linear(h, s, (lo + hi) / 2.0)
}

/// The colour with the OKLab hue of `rgb` (linear) whose relative luminance
/// is `y`, by bisection on OKLab lightness. Its chroma shrinks as the gamut
/// at the new lightness has less room than at the old one, as in `v006`,
/// and never grows.
pub fn with_luminance_oklab(rgb: [f64; 3], y: f64) -> [f64; 3] {
    let [r, g, b] = rgb.map(clamp01);
    with_luminance_lab(linear_to_oklab(r, g, b), y)
}

/// [`with_luminance_oklab`] of the OKLab colour `[l, a, b]`, which may lie
/// outside the gamut.
pub fn with_luminance_lab([l, a, b]: [f64; 3], y: f64) -> [f64; 3] {
    let gamut = (a.hypot(b) > 0.0).then(|| Gamut::of(l, a, b));
    let at = |l2: f64| {
        let k = gamut.as_ref().map_or(0.0, |g| g.gain(l2));
        oklab_to_linear_clipped(l2, k * a, k * b)
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..BISECT {
        let mid = (lo + hi) / 2.0;
        let [r, g, b] = at(mid);
        if luminance(r, g, b) > y {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    at((lo + hi) / 2.0)
}

/// The article's `invertCP` on linear RGB: black becomes white, white
/// black, and the WCAG contrast ratio of any two inverted colours is kept.
pub fn invert(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb;
    with_luminance(rgb, invert_luminance(luminance(r, g, b)))
}

fn lab_luminance(lab: [f64; 3]) -> f64 {
    let [r, g, b] = oklab_to_linear(toe_inv(lab[0]), lab[1], lab[2]).map(clamp01);
    luminance(r, g, b)
}

/// Layer 2 of `v008`: one pixel (`rgb` linear, `lab` its toe OKLab) of an
/// inverted surface, as linear RGB. The article's inversion, read as a
/// position on the WCAG contrast scale, takes the surface range (at most
/// `surface_top`) or, for ink (`ink` and far from `paper`), the content
/// range (at least `content_floor`), like `v006`; that position is then
/// placed between the page background (0) and the page text (1) on the same
/// scale ([`level`]), and the pixel keeps its OKLab hue
/// ([`with_luminance_oklab`]).
pub fn invert_pixel(
    rgb: [f64; 3],
    lab: [f64; 3],
    paper: [f64; 3],
    ink: bool,
    ctx: &Context,
    p: &InvertParams,
) -> [f64; 3] {
    invert_weighted(rgb, ink_weight(lab, paper, ink, p), ctx, p)
}

fn invert_weighted(rgb: [f64; 3], w: f64, ctx: &Context, p: &InvertParams) -> [f64; 3] {
    let [r, g, b] = rgb;
    let plain = position(invert_luminance(luminance(r, g, b)));
    with_luminance_oklab(rgb, level(plain, w, ctx, p))
}

/// [`invert_pixel`] that keeps its last results by their exact input: an
/// image repeats few colours many times.
pub(crate) struct Inverter {
    ctx: Context,
    p: InvertParams,
    slots: RefCell<Vec<([u64; 4], [f64; 3])>>,
}

impl Inverter {
    const BITS: u32 = 12;

    pub(crate) fn new(ctx: Context, p: InvertParams) -> Self {
        let slots = RefCell::new(vec![([u64::MAX; 4], [0.0; 3]); 1 << Self::BITS]);
        Inverter { ctx, p, slots }
    }

    pub(crate) fn pixel(
        &self,
        rgb: [f64; 3],
        lab: [f64; 3],
        paper: [f64; 3],
        ink: bool,
    ) -> [f64; 3] {
        let w = ink_weight(lab, paper, ink, &self.p);
        let key = [rgb[0], rgb[1], rgb[2], w].map(f64::to_bits);
        let hash = key.iter().fold(0u64, |h, k| {
            (h.rotate_left(5) ^ k).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let slot = &mut self.slots.borrow_mut()[(hash >> (64 - Self::BITS)) as usize];
        if slot.0 != key {
            *slot = (key, invert_weighted(rgb, w, &self.ctx, &self.p));
        }
        slot.1
    }
}

/// How much of the content range a pixel takes: 0 the surface range, 1 the
/// content range.
pub fn ink_weight(lab: [f64; 3], paper: [f64; 3], ink: bool, p: &InvertParams) -> f64 {
    if !ink {
        return 0.0;
    }
    let d = (0..3)
        .map(|k| (lab[k] - paper[k]).powi(2))
        .sum::<f64>()
        .sqrt();
    smoothstep(d / p.ink_step)
}

/// The page mapping of [`invert_pixel`]: position `plain` on the WCAG
/// contrast scale takes the surface or content range (by `w`, see
/// [`ink_weight`]) and is placed between the page background and the page
/// text; returns that relative luminance.
pub fn level(plain: f64, w: f64, ctx: &Context, p: &InvertParams) -> f64 {
    let surface = plain.min(p.surface_top);
    let content = plain.max(p.content_floor);
    let t = clamp01(surface + w * (content - surface));
    let lo = position(lab_luminance(ctx.bg_lab));
    let hi = position(lab_luminance(ctx.text_lab));
    luminance_at(lo + t * (hi - lo))
}
