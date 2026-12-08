//! The CSS dark-mode filter `invert(1) hue-rotate(180deg)`, and the invert
//! layer of `v009` built on it.
//!
//! Filter Effects Module Level 1 (W3C Working Draft, 18 December 2018,
//! <https://www.w3.org/TR/filter-effects-1/>):
//!
//! - §5 (`filter` property): "Filter Functions must operate in the sRGB
//!   color space", and `color-interpolation-filters` (initial value
//!   `linearRGB`, §10) has no effect on them. The functions work on encoded
//!   sRGB values in 0..1 and are applied in list order, each on the output
//!   of the one before.
//! - §13.1.5 `invert(amount)` is `feComponentTransfer` with
//!   `tableValues="amount (1 - amount)"` per colour channel; by the table
//!   formula of §9.7.1, `invert(1)` is `C' = 1 - C`.
//! - §13.1.4 `hue-rotate(angle)` is `feColorMatrix type="hueRotate"`, whose
//!   3x3 matrix (§9.6) is [`HUE_BASE`] `+ cos(angle)` [`HUE_COS`]
//!   `+ sin(angle)` [`HUE_SIN`].
//! - §9.1: "The RGBA result from each filter primitive will be clamped into
//!   the allowable ranges for colors", so each function's result is clamped
//!   to 0..1 before the next one. Both functions work on non-premultiplied
//!   colour (§9.6, §9.7).
//!
//! At 180° the matrix is `[-0.574 1.430 0.144; 0.426 0.430 0.144; 0.426
//! 1.430 -0.856]`. Its rows sum to 1, so greys pass unchanged and
//! `invert(1)` alone sets their lightness: `v` becomes `1 - v`. Colours
//! move by a fixed rotation in RGB around the grey axis, not in a
//! perceptual space, so their lightness and hue shift and some channels
//! clip.

use crate::color::{
    clamp01, linear_to_oklab, linear_to_srgb, luminance, oklab_to_linear, srgb_to_linear, toe_inv,
};
use crate::context::Context;
use crate::contrast_invert::{ink_weight, level, position, with_luminance_lab};
use crate::smart::InvertParams;

/// Luminance part of the `hueRotate` matrix (§9.6).
pub const HUE_BASE: [[f64; 3]; 3] = [
    [0.213, 0.715, 0.072],
    [0.213, 0.715, 0.072],
    [0.213, 0.715, 0.072],
];
/// Part of the `hueRotate` matrix scaled by `cos(angle)` (§9.6).
pub const HUE_COS: [[f64; 3]; 3] = [
    [0.787, -0.715, -0.072],
    [-0.213, 0.285, -0.072],
    [-0.213, -0.715, 0.928],
];
/// Part of the `hueRotate` matrix scaled by `sin(angle)` (§9.6).
pub const HUE_SIN: [[f64; 3]; 3] = [
    [-0.213, -0.715, 0.928],
    [0.143, 0.140, -0.283],
    [-0.787, 0.715, 0.072],
];

/// The `hueRotate` matrix at 180° (`cos = -1`, `sin = 0`), written out:
/// computed from the angle, `sin(π)` leaves a residue of about 1e-16.
pub const HUE_180: [[f64; 3]; 3] = [
    [-0.574, 1.43, 0.144],
    [0.426, 0.43, 0.144],
    [0.426, 1.43, -0.856],
];

/// CSS `invert(1)` on encoded sRGB in 0..1.
pub fn invert(srgb: [f64; 3]) -> [f64; 3] {
    srgb.map(|c| 1.0 - c)
}

/// The `hueRotate` matrix for `deg` degrees.
pub fn hue_matrix(deg: f64) -> [[f64; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    [0, 1, 2].map(|k| [0, 1, 2].map(|j| HUE_BASE[k][j] + c * HUE_COS[k][j] + s * HUE_SIN[k][j]))
}

fn apply(m: &[[f64; 3]; 3], c: [f64; 3]) -> [f64; 3] {
    m.map(|row| clamp01(row[0] * c[0] + row[1] * c[1] + row[2] * c[2]))
}

/// CSS `hue-rotate(deg)` on encoded sRGB in 0..1, clamped to 0..1.
pub fn hue_rotate(srgb: [f64; 3], deg: f64) -> [f64; 3] {
    apply(&hue_matrix(deg), srgb)
}

/// CSS `filter: invert(1) hue-rotate(180deg)` on encoded sRGB in 0..1.
pub fn filter(srgb: [f64; 3]) -> [f64; 3] {
    apply(&HUE_180, invert(srgb))
}

/// [`filter`] on linear RGB.
pub fn filter_linear(rgb: [f64; 3]) -> [f64; 3] {
    filter(rgb.map(|c| linear_to_srgb(clamp01(c)))).map(srgb_to_linear)
}

/// Layer 2 of `v009`: one pixel (`rgb` linear, `lab` its toe OKLab) of an
/// inverted surface, as linear RGB. The CSS filter gives the OKLab hue and,
/// as a position on the WCAG contrast scale, the level; [`level`] fits that
/// level into the surface or content range and the page range, as in
/// `v008`. The chroma is that of `rgb`, and shrinks with the gamut as in
/// `v008` ([`with_luminance_lab`]): the filter clips saturated colours,
/// which would otherwise come out at full saturation.
pub fn invert_pixel(
    rgb: [f64; 3],
    lab: [f64; 3],
    paper: [f64; 3],
    ink: bool,
    ctx: &Context,
    p: &InvertParams,
) -> [f64; 3] {
    let css = filter_linear(rgb);
    let [r, g, b] = css;
    let plain = position(luminance(r, g, b));
    let [_, ca, cb] = linear_to_oklab(r, g, b);
    let [r, g, b] = rgb.map(clamp01);
    let [l, a, b] = linear_to_oklab(r, g, b);
    let c = ca.hypot(cb);
    let k = if c > 0.0 { a.hypot(b) / c } else { 0.0 };
    with_luminance_lab(
        [l, k * ca, k * cb],
        level(plain, ink_weight(lab, paper, ink, p), ctx, p),
    )
}

/// [`invert_pixel`] of a surface of colour `paper` (toe OKLab).
pub fn surface_pixel(paper: [f64; 3], ctx: &Context, p: &InvertParams) -> [f64; 3] {
    let rgb = oklab_to_linear(toe_inv(paper[0]), paper[1], paper[2]).map(clamp01);
    invert_pixel(rgb, paper, paper, false, ctx, p)
}
