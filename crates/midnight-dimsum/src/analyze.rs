//! Image features and classifiers. Ported from `src/analyze.js` (tag 0.1.0).
//!
//! - Chromium's DarkModeImageClassifier (`dark_mode_image_classifier.cc` and
//!   the tfNative net in `darkmode/darkmode_classifier.cc`, Chromium main
//!   2026-11-26), as a baseline: "would Chrome invert this if it were an icon?".
//! - `features`: what the bench exports to `corpus/dataset.json` (Chromium's,
//!   Athitsos 1997's, ours).
//! - `classify_v0`: hand-written rules that pick one transform per image, the
//!   `auto` baseline. The algorithm (v1-v3) decides per pixel instead.

use core::fmt;

use crate::Transform;
use crate::color::{js_round, pct, quantile_in_place, to_fixed};
use crate::context::Context;
use crate::image::{Planes, Rgba};
use crate::mask::{Lab, Region};

/// Blink's sampled features (`chromiumFeatures`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChromiumFeatures {
    pub is_colorful: bool,
    pub color_buckets_ratio: f64,
    pub transparency_ratio: f64,
    pub background_ratio: f64,
    pub high_luminance_ratio: f64,
    pub saturated_pixel_ratio: f64,
    pub chromatic_pixel_ratio: f64,
}

/// `features`. `chromium` is `None` when no opaque pixel was sampled.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Features {
    pub width: u32,
    pub height: u32,
    pub aspect: f64,
    pub chromium: Option<ChromiumFeatures>,
    pub chromium_invert: bool,
    pub prevalent_color: f64,
    pub distinct_colors15: f64,
    pub sharp_edge_frac: f64,
    pub flat_frac: f64,
    pub mean_chroma: f64,
    pub mean_y: f64,
    pub p99_y: f64,
    pub above_text_frac: f64,
    pub dark_frac: f64,
    pub edge_light_frac: f64,
    pub page_frac: f64,
    pub paper_share: f64,
    pub ink_frac: f64,
    pub is_page: bool,
    pub border_light_frac: f64,
}

/// `CLASSES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Screenshot, document, tweet, code, diagram on white.
    Text,
    /// Chart, map, infographic.
    Chart,
    /// Meme with caption bar, photo inside a white card.
    Mixed,
    Photo,
    /// Logo, sticker, illustration with meaningful colours.
    Graphic,
    /// Glyph or logo on transparency.
    Transparent,
    /// Already dark, leave alone.
    Dark,
    Other,
}

impl Class {
    pub const ALL: [Class; 8] = [
        Class::Text,
        Class::Chart,
        Class::Mixed,
        Class::Photo,
        Class::Graphic,
        Class::Transparent,
        Class::Dark,
        Class::Other,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Class::Text => "text",
            Class::Chart => "chart",
            Class::Mixed => "mixed",
            Class::Photo => "photo",
            Class::Graphic => "graphic",
            Class::Transparent => "transparent",
            Class::Dark => "dark",
            Class::Other => "other",
        }
    }
}

/// Why Chromium would (not) invert: the JS `why` strings as data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChromiumReason {
    NoSamples,
    LightGlyphOnTransparency,
    SaturatedPalette,
    LightFieldSaturatedAccent,
    ChromaticPalette,
    FewColours,
    PhotoLike,
    /// The tfNative net's output; inverts when > 0.
    Net(f64),
}

impl fmt::Display for ChromiumReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChromiumReason::NoSamples => f.write_str("no samples"),
            ChromiumReason::LightGlyphOnTransparency => f.write_str("light glyph on transparency"),
            ChromiumReason::SaturatedPalette => f.write_str("saturated palette"),
            ChromiumReason::LightFieldSaturatedAccent => {
                f.write_str("light field + saturated accent")
            }
            ChromiumReason::ChromaticPalette => f.write_str("chromatic palette"),
            ChromiumReason::FewColours => f.write_str("few colours"),
            ChromiumReason::PhotoLike => f.write_str("photo-like"),
            ChromiumReason::Net(v) => write!(f, "net {}", to_fixed(*v, 2)),
        }
    }
}

/// Chromium's verdict on an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromiumDecision {
    pub invert: bool,
    pub reason: ChromiumReason,
}

/// Why `classify_v0` picked its transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    MeetsT1AndT2,
    HighlightsAboveText,
    LightOnTransparency,
    DarkOnTransparency,
    /// Share of the image that is page.
    Page(f64),
    Chromium(ChromiumReason),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::MeetsT1AndT2 => f.write_str("meets T1 and T2"),
            Reason::HighlightsAboveText => f.write_str("meets T2, highlights above text"),
            Reason::LightOnTransparency => f.write_str("light on transparency"),
            Reason::DarkOnTransparency => f.write_str("dark on transparency"),
            Reason::Page(share) => write!(f, "page {}", pct(*share)),
            Reason::Chromium(r) => write!(f, "chromium: {r}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decision {
    pub class: Class,
    pub transform: Transform,
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Analysis {
    pub features: Features,
    pub decision: Decision,
}

fn is_gray(r: i32, g: i32, b: i32) -> bool {
    (r - g).abs() + (g - b).abs() <= 8
}

fn is_light(r: i32, g: i32, b: i32) -> bool {
    (r * 299 + g * 587 + b * 114) / 1000 >= 96
}

fn chroma8(r: i32, g: i32, b: i32) -> i32 {
    r.max(g).max(b) - r.min(g).min(b)
}

/// Blink's sampling and features (`chromiumFeatures`).
pub fn chromium_features(img: Rgba<'_>) -> Option<ChromiumFeatures> {
    let (w, h, data) = (img.width() as usize, img.height() as usize, img.data());
    let num_sampled = 1000.min(w * h);
    let bx = 10.min(w);
    let by = 10.min(h);
    let per_block = num_sampled / (bx * by);
    let grid = |size: usize, blocks: usize| -> Vec<usize> {
        (0..=blocks)
            .map(|i| js_round(size as f64 / blocks as f64 * i as f64) as usize)
            .collect()
    };
    let (grid_x, grid_y) = (grid(w, bx), grid(h, by));
    let mut samples: Vec<[i32; 3]> = Vec::with_capacity(num_sampled + 4 * bx * by);
    let (mut transparent, mut opaque, mut foreground_blocks) = (0usize, 0usize, 0usize);
    let step = |extent: usize| (extent as f64 / (per_block as f64).sqrt()).ceil() as usize;
    for y in 0..by {
        for x in 0..bx {
            let (x0, y0) = (grid_x[x], grid_y[y]);
            let (bw, bh) = (grid_x[x + 1] - x0, grid_y[y + 1] - y0);
            let (cx, cy) = (step(bw), step(bh));
            for yy in (y0..y0 + bh).step_by(cy) {
                for xx in (x0..x0 + bw).step_by(cx) {
                    let j = (yy * w + xx) * 4;
                    if data[j + 3] < 128 {
                        transparent += 1;
                    } else {
                        samples.push([data[j] as i32, data[j + 1] as i32, data[j + 2] as i32]);
                        opaque += 1;
                    }
                }
            }
            // Blink compares the cumulative opaque count, not the block's own
            // count (as of 2026-11-26); kept as is to reproduce Chrome.
            if opaque as f64 > 0.2 * per_block as f64 {
                foreground_blocks += 1;
            }
        }
    }
    if samples.is_empty() {
        return None;
    }
    let (mut color, mut light, mut saturated, mut chromatic) = (0usize, 0usize, 0usize, 0usize);
    for &[r, g, b] in &samples {
        color += usize::from(!is_gray(r, g, b));
        light += usize::from(is_light(r, g, b));
        let c = chroma8(r, g, b);
        saturated += usize::from(c >= 80);
        chromatic += usize::from(c >= 20);
    }
    let n = samples.len();
    let is_colorful = color > n / 100;
    let mut buckets = [false; 4096];
    for &[r, g, b] in &samples {
        let key = if is_colorful {
            ((r >> 4) << 8) + ((g >> 4) << 4) + (b >> 4)
        } else {
            (r * 5 + g * 3 + b * 2) / 10 / 16
        };
        buckets[key as usize] = true;
    }
    let distinct = buckets.iter().filter(|&&b| b).count();
    let nf = n as f64;
    Some(ChromiumFeatures {
        is_colorful,
        color_buckets_ratio: distinct as f64 / if is_colorful { 4096.0 } else { 16.0 },
        transparency_ratio: transparent as f64 / (transparent + opaque) as f64,
        background_ratio: 1.0 - foreground_blocks as f64 / (bx * by) as f64,
        high_luminance_ratio: light as f64 / nf,
        saturated_pixel_ratio: saturated as f64 / nf,
        chromatic_pixel_ratio: chromatic as f64 / nf,
    })
}

// tfNative 4 -> 10 (ReLU) -> 1, weights decoded from darkmode_classifier.cc.
// W0 is row-major [input][hidden].
#[rustfmt::skip]
const W0: [f64; 40] = [
    -0.539593, 1.095908, -0.175971, -0.428507, -0.217121, 1.401299, -0.585555,
    -0.706147, -0.062065, -0.543784, -0.649716, 1.060191, -0.726291, -0.488242,
    -0.526391, 1.010223, -1.041159, 0.061669, -0.367478, 0.520635, -0.078939,
    -0.191113, 1.134977, 0.027764, 0.974988, -0.553959, 0.412126, -1.267925,
    -0.083337, 0.24012, -0.163682, -0.348991, 1.137619, -0.329186, 1.394477,
    -0.413183, 1.420348, 1.330586, -0.432479, -0.413681,
];
#[rustfmt::skip]
const B0: [f64; 10] = [
    0.0, 0.206462, 0.407729, 0.0, 0.376653, 0.177642, 0.768145, 0.412089, 0.0, 0.011955,
];
#[rustfmt::skip]
const W1: [f64; 10] = [
    0.722932, -1.520689, 1.488266, 0.162201, 1.297657, -1.43585, 1.645307, 1.824144, -0.72892,
    0.133228,
];
const B1: f64 = -0.421466;

pub fn chromium_net(input: [f64; 4]) -> f64 {
    let mut out = B1;
    for o in 0..10 {
        let mut v = B0[o];
        for i in 0..4 {
            v += input[i] * W0[i * 10 + o];
        }
        out += v.max(0.0) * W1[o];
    }
    out
}

/// Blink's decision (`chromiumDecision`): would Chrome invert this icon?
pub fn chromium_decision(f: Option<&ChromiumFeatures>) -> ChromiumDecision {
    use ChromiumReason::*;
    let keep = |reason| ChromiumDecision {
        invert: false,
        reason,
    };
    let Some(f) = f else { return keep(NoSamples) };
    let (low, high) = if f.is_colorful {
        (0.015137, 0.025635)
    } else {
        (0.8125, 1.0)
    };
    let few_colors = f.is_colorful && f.color_buckets_ratio < high;
    if f.transparency_ratio > 0.4 && f.high_luminance_ratio > 0.5 {
        return keep(LightGlyphOnTransparency);
    }
    if few_colors && f.saturated_pixel_ratio > 0.3 {
        return keep(SaturatedPalette);
    }
    if few_colors && f.high_luminance_ratio > 0.5 && f.saturated_pixel_ratio > 0.1 {
        return keep(LightFieldSaturatedAccent);
    }
    if few_colors && f.chromatic_pixel_ratio > 0.5 {
        return keep(ChromaticPalette);
    }
    if f.color_buckets_ratio < low {
        return ChromiumDecision {
            invert: true,
            reason: FewColours,
        };
    }
    if f.color_buckets_ratio > high {
        return keep(PhotoLike);
    }
    let net = chromium_net([
        if f.is_colorful { 1.0 } else { 0.0 },
        f.color_buckets_ratio,
        f.transparency_ratio,
        f.background_ratio,
    ]);
    ChromiumDecision {
        invert: net > 0.0,
        reason: Net(net),
    }
}

/// `features`: everything the bench exports per image.
pub fn features(img: Rgba<'_>, p: &Planes, lab: &Lab, region: &Region, ctx: &Context) -> Features {
    let (w, h, data) = (img.width() as usize, img.height() as usize, img.data());
    let n = w * h;
    let chromium = chromium_features(img);

    // Luminance as shown on the page (composited over the background).
    let mut ys = vec![0f32; n];
    let (mut sum_y, mut sum_c) = (0f64, 0f64);
    let (mut above_text, mut dark) = (0usize, 0usize);
    for i in 0..n {
        let a = p.a[i] as f64;
        let y = a * ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64) + (1.0 - a) * ctx.y_bg;
        ys[i] = y as f32;
        sum_y += y;
        above_text += usize::from(y > ctx.y_text);
        dark += usize::from(a > 0.5 && (lab.l[i] as f64) < 0.25);
        sum_c += lab.chroma(i);
    }

    // Athitsos et al. 1997: prevalent colour and farthest-neighbour edges.
    let mut counts = vec![0u32; 1 << 15];
    let (mut distinct, mut max_count, mut sharp, mut nonzero) = (0usize, 0u32, 0usize, 0usize);
    let px = |j: usize| [data[j] as i32, data[j + 1] as i32, data[j + 2] as i32];
    for y in 0..h {
        for x in 0..w {
            let j = (y * w + x) * 4;
            let [r, g, b] = px(j);
            let key = ((r >> 3) << 10) | ((g >> 3) << 5) | (b >> 3);
            let c = &mut counts[key as usize];
            *c += 1;
            distinct += usize::from(*c == 1);
            max_count = max_count.max(*c);
            let diff = |k: usize| {
                let [r2, g2, b2] = px(k);
                (r - r2).abs() + (g - g2).abs() + (b - b2).abs()
            };
            let mut d = 0;
            if x + 1 < w {
                d = d.max(diff(j + 4));
            }
            if y + 1 < h {
                d = d.max(diff(j + 4 * w));
            }
            nonzero += usize::from(d > 0);
            sharp += usize::from(d >= 264);
        }
    }

    let nf = n as f64;
    let s = &region.stats;
    Features {
        width: img.width(),
        height: img.height(),
        aspect: w as f64 / h as f64,
        chromium,
        chromium_invert: chromium_decision(chromium.as_ref()).invert,
        prevalent_color: max_count as f64 / nf,
        distinct_colors15: distinct as f64 / nf,
        sharp_edge_frac: if nonzero > 0 {
            sharp as f64 / nonzero as f64
        } else {
            0.0
        },
        flat_frac: 1.0 - nonzero as f64 / nf,
        mean_chroma: sum_c / nf,
        mean_y: sum_y / nf,
        p99_y: quantile_in_place(&mut ys, 0.99) as f64,
        above_text_frac: above_text as f64 / nf,
        dark_frac: dark as f64 / nf,
        edge_light_frac: s.edge_frac,
        page_frac: s.closed_frac,
        paper_share: s.paper_share,
        ink_frac: s.ink_frac,
        is_page: s.is_page,
        border_light_frac: s.border_light_frac,
    }
}

/// Picks a transform from features (`classifyV0`).
pub fn classify_v0(f: &Features, ctx: &Context) -> Decision {
    let pick = |class, transform, reason| Decision {
        class,
        transform,
        reason,
    };
    // Already dark on average: never invert it (a dark-mode screenshot would
    // turn white); at most pull bright text down to the page's text level.
    if f.mean_y <= ctx.max_mean {
        return if f.p99_y <= ctx.max_y * 1.02 {
            pick(Class::Dark, Transform::None, Reason::MeetsT1AndT2)
        } else {
            pick(Class::Dark, Transform::Rolloff, Reason::HighlightsAboveText)
        };
    }
    if let Some(c) = f.chromium
        && c.transparency_ratio > 0.4
    {
        return if c.high_luminance_ratio > 0.5 {
            pick(
                Class::Transparent,
                Transform::Rolloff,
                Reason::LightOnTransparency,
            )
        } else {
            pick(
                Class::Transparent,
                Transform::InvertRange,
                Reason::DarkOnTransparency,
            )
        };
    }
    if f.page_frac >= 0.85 {
        return pick(Class::Text, Transform::Matte, Reason::Page(f.page_frac));
    }
    if f.page_frac >= 0.15 {
        return pick(Class::Mixed, Transform::Matte, Reason::Page(f.page_frac));
    }
    // Without samples the JS rebuilt an empty feature object, whose net
    // output is NaN: no inversion.
    let cr = match &f.chromium {
        Some(c) => chromium_decision(Some(c)),
        None => ChromiumDecision {
            invert: false,
            reason: ChromiumReason::Net(f64::NAN),
        },
    };
    if cr.invert {
        return pick(
            Class::Graphic,
            Transform::InvertRange,
            Reason::Chromium(cr.reason),
        );
    }
    let graphic = f
        .chromium
        .is_some_and(|c| c.is_colorful && c.color_buckets_ratio < 0.025635);
    pick(
        if graphic {
            Class::Graphic
        } else {
            Class::Photo
        },
        Transform::Rolloff,
        Reason::Chromium(cr.reason),
    )
}
