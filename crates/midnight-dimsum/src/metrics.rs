//! Objective scores of a transformed image as shown on the page. Ported
//! from `src/metrics.js` (commit 8b7a67b). Bench only: hosts that just darken
//! images never call this.

use crate::color::{linear_to_oklab, quantile_in_place, toe};
use crate::context::Context;
use crate::image::Planes;
use crate::mask::Lab;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Metrics {
    pub p99_y: f64,
    pub mean_y: f64,
    pub above_text_frac: f64,
    /// T1: the 99th percentile is at most the text luminance (2 % slack).
    pub t1: bool,
    /// T2: the mean is at most k x the viewport mean (2 % slack).
    pub t2: bool,
    /// Relative glare proxy (UGR-style L^2 x area / background); 1 = mean
    /// at the viewport mean covering the whole viewport.
    pub glare: f64,
    /// Image mean / viewport mean.
    pub jump: f64,
    pub hue_err_deg: f64,
    pub contrast_kept: f64,
}

/// Scores `out` against the input's OKLab planes. `area_frac` is the share
/// of the viewport the image covers when shown.
pub fn metrics(out: &Planes, in_lab: &Lab, ctx: &Context, area_frac: f64) -> Metrics {
    let n = out.len();
    let step = if n > 200_000 { 3 } else { 1 }; // subsample big images for the slow parts
    let mut ys = vec![0f32; n];
    let (mut sum, mut above) = (0f64, 0usize);
    for i in 0..n {
        let a = out.a[i] as f64;
        let y =
            a * ctx.lum(out.r[i] as f64, out.g[i] as f64, out.b[i] as f64) + (1.0 - a) * ctx.y_bg;
        ys[i] = y as f32;
        sum += y;
        above += usize::from(y > ctx.y_text);
    }
    let mean = sum / n as f64;
    let mut sampled: Vec<f32> = if step == 1 {
        ys
    } else {
        ys.iter().step_by(step).copied().collect()
    };
    let p99 = quantile_in_place(&mut sampled, 0.99) as f64;

    // Hue error on chromatic pixels, and how much lightness spread is kept.
    let (mut hue_err, mut hue_count) = (0f64, 0usize);
    let (mut m_in, mut m_out, mut s_in, mut s_out, mut cnt) = (0f64, 0f64, 0f64, 0f64, 0usize);
    for i in (0..n).step_by(step) {
        if (out.a[i] as f64) < 0.5 {
            continue;
        }
        let [l, a, b] = linear_to_oklab(out.r[i] as f64, out.g[i] as f64, out.b[i] as f64);
        let lo = toe(l);
        let li = in_lab.l[i] as f64;
        m_in += li;
        m_out += lo;
        s_in += li * li;
        s_out += lo * lo;
        cnt += 1;
        let c_in = in_lab.chroma(i);
        let c_out = a.hypot(b);
        if c_in > 0.05 && c_out > 0.02 {
            let mut d = (b.atan2(a) - (in_lab.b[i] as f64).atan2(in_lab.a[i] as f64)).abs();
            if d > core::f64::consts::PI {
                d = 2.0 * core::f64::consts::PI - d;
            }
            hue_err += d * 180.0 / core::f64::consts::PI;
            hue_count += 1;
        }
    }
    let c = cnt as f64;
    let sd = |s: f64, m: f64| (s / c - (m / c).powi(2)).max(0.0).sqrt();
    let spread_in = if cnt > 0 { sd(s_in, m_in) } else { 0.0 };
    let spread_out = if cnt > 0 { sd(s_out, m_out) } else { 0.0 };

    Metrics {
        p99_y: p99,
        mean_y: mean,
        above_text_frac: above as f64 / n as f64,
        t1: p99 <= ctx.max_y * 1.02,
        t2: mean <= ctx.max_mean * 1.02,
        glare: (mean / ctx.y_viewport).powi(2) * area_frac,
        jump: mean / ctx.y_viewport,
        hue_err_deg: if hue_count > 0 {
            hue_err / hue_count as f64
        } else {
            0.0
        },
        contrast_kept: if spread_in > 1e-3 {
            spread_out / spread_in
        } else {
            1.0
        },
    }
}
