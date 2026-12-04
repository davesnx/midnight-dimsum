//! Image transforms on linear planes. Ported from `src/transforms.js`
//! (tag 0.1.0). Each takes linear planes and a context and returns new
//! linear planes; alpha is kept.
//!
//! Baselines reproduce what shipping software does; candidates are ours. v3
//! (`TextInvert`) is the chosen direction.

use core::fmt;

use crate::color::{
    DECODE, clamp01, encode8_f32, js_round, linear_to_srgb, oklab_to_linear_clipped, pct,
    smoothstep, srgb_to_linear, to_fixed, toe, toe_inv,
};
use crate::context::Context;
use crate::image::Planes;
use std::cell::RefCell;
use std::sync::Arc;

use crate::mask::{Lab, Region};

/// The transforms of `TRANSFORMS` in the bench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transform {
    /// Original.
    None,
    /// CSS `brightness(.6)`.
    CssBrightness,
    /// CSS `invert(1) hue-rotate(180deg)`.
    CssInvertHue,
    /// Chromium Auto Dark Mode's HSL lightness inversion.
    ChromiumHsl,
    /// L_r inverted into the page range.
    InvertRange,
    /// Highlight roll-off.
    Rolloff,
    /// Page matte: invert the page, roll off the rest.
    Matte,
    /// Whatever `classify_v0` picks.
    Auto,
    /// Algorithm v1.
    Night,
    /// Algorithm v2.
    Whites,
    /// Algorithm v3.
    TextInvert,
    /// v3 without the per-channel cap on photos.
    TextInvertNoCap,
}

impl Transform {
    pub const ALL: [Transform; 12] = [
        Transform::None,
        Transform::CssBrightness,
        Transform::CssInvertHue,
        Transform::ChromiumHsl,
        Transform::InvertRange,
        Transform::Rolloff,
        Transform::Matte,
        Transform::Auto,
        Transform::Night,
        Transform::Whites,
        Transform::TextInvert,
        Transform::TextInvertNoCap,
    ];

    /// The id used by the bench.
    pub fn id(self) -> &'static str {
        match self {
            Transform::None => "none",
            Transform::CssBrightness => "cssBrightness",
            Transform::CssInvertHue => "cssInvertHue",
            Transform::ChromiumHsl => "chromiumHsl",
            Transform::InvertRange => "invertRange",
            Transform::Rolloff => "rolloff",
            Transform::Matte => "matte",
            Transform::Auto => "auto",
            Transform::Night => "night",
            Transform::Whites => "whites",
            Transform::TextInvert => "textInvert",
            Transform::TextInvertNoCap => "textInvertNoCap",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// Whether the transform reads the OKLab planes or the page mask.
    pub fn needs_mask(self) -> bool {
        !matches!(
            self,
            Transform::None
                | Transform::CssBrightness
                | Transform::CssInvertHue
                | Transform::ChromiumHsl
                | Transform::Rolloff
        )
    }
}

/// What a transform reports besides its pixels (the bench shows it).
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    TextInvert {
        /// Share of the image inverted as text zone, when it is a page.
        text_zone: Option<f64>,
        light_share: f64,
        /// White level, as a brightness() factor.
        level: f64,
        /// Share of pixels the channel cap touched, when it is on.
        channel_capped: Option<f64>,
    },
    WhitesPhoto {
        white_share: f64,
    },
    Whites {
        white_share: f64,
        brightness: f64,
    },
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Note::TextInvert {
                text_zone,
                light_share,
                level,
                channel_capped,
            } => {
                if let Some(z) = text_zone {
                    write!(f, "text zone {}, ", pct(*z))?;
                }
                write!(
                    f,
                    "light {} → white {}",
                    pct(*light_share),
                    to_fixed(*level, 2)
                )?;
                if let Some(c) = channel_capped {
                    write!(f, ", channel-capped {}", pct(*c))?;
                }
                Ok(())
            }
            Note::WhitesPhoto { white_share } => write!(f, "photo, white {}", pct(*white_share)),
            Note::Whites {
                white_share,
                brightness,
            } => {
                write!(
                    f,
                    "white {} → brightness({})",
                    pct(*white_share),
                    to_fixed(*brightness, 2)
                )
            }
        }
    }
}

/// A transform's result.
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub planes: Planes,
    /// Luminance cap (roll-off) or white level (dim).
    pub cap: Option<f64>,
    /// Linear gain of the photo part.
    pub gain: Option<f64>,
    /// Share of pixels the channel cap touched.
    pub capped: Option<f64>,
    pub note: Option<Note>,
}

impl Output {
    fn plain(planes: Planes) -> Self {
        Output {
            planes,
            ..Output::default()
        }
    }
}

/// Shared per-image work (JS `makeCache`), computed by the caller.
#[derive(Clone, Copy)]
pub struct Cache<'a> {
    pub lab: &'a Lab,
    pub region: &'a Region,
    /// `invertRange` outputs already computed for this image.
    pub inverted: &'a Inverted,
}

/// `invertRange` outputs of one image, keyed by the context fields it reads.
/// `matte`, `night`, `textInvert` and `invertRange` share them when several
/// transforms run on one image (the bench runs all of them).
#[derive(Debug, Clone, Default)]
pub struct Inverted(RefCell<Vec<([u64; 8], Arc<Planes>)>>);

impl Inverted {
    pub fn clear(&mut self) {
        self.0.get_mut().clear();
    }

    /// `invert_range(p, lab, ctx, region)`, computed once per distinct
    /// context (the region is the image's own).
    pub fn get(&self, p: &Planes, lab: &Lab, ctx: &Context, region: &Region) -> Arc<Planes> {
        let [bl, ba, bb] = ctx.bg_lab;
        let [tl, ta, tb] = ctx.text_lab;
        let key = [
            bl,
            ba,
            bb,
            tl,
            ta,
            tb,
            ctx.max_channel,
            f64::from(u8::from(ctx.keep_color)),
        ]
        .map(f64::to_bits);
        if let Some((_, planes)) = self.0.borrow().iter().find(|(k, _)| *k == key) {
            return Arc::clone(planes);
        }
        let mut out = Planes::default();
        invert_range(p, lab, ctx, Some(region), &mut out);
        let out = Arc::new(out);
        self.0.borrow_mut().push((key, Arc::clone(&out)));
        out
    }
}

/// Runs one transform (not `Auto`, which the caller resolves).
pub fn run(t: Transform, p: &Planes, ctx: &Context, cache: Option<Cache<'_>>) -> Output {
    let cache = || cache.expect("transform needs the OKLab planes and the page mask");
    match t {
        Transform::None => Output::plain(p.clone()),
        Transform::CssBrightness => Output::plain(css_brightness(p, 0.6)),
        Transform::CssInvertHue => Output::plain(css_invert_hue(p)),
        Transform::ChromiumHsl => Output::plain(chromium_hsl(p)),
        Transform::InvertRange => {
            let c = cache();
            Output::plain((*c.inverted.get(p, c.lab, ctx, c.region)).clone())
        }
        Transform::Rolloff => rolloff(p, ctx, RollOpts::default()),
        Transform::Matte => matte(p, ctx, cache(), Photo::Rolloff),
        Transform::Auto => panic!("resolve Transform::Auto with classify_v0 first"),
        Transform::Night => night(p, ctx, cache()),
        Transform::Whites => whites(p, ctx, cache().lab),
        Transform::TextInvert => text_invert(p, ctx, cache(), true),
        Transform::TextInvertNoCap => text_invert(p, ctx, cache(), false),
    }
}

/// CSS `filter: brightness(f)`: multiplies encoded sRGB values.
pub fn css_brightness(p: &Planes, f: f64) -> Planes {
    map_encoded(p, |r, g, b| [r * f, g * f, b * f])
}

/// CSS `filter: invert(1) hue-rotate(180deg)`, the usual "smart invert" hack.
/// Filter functions operate on encoded sRGB (Filter Effects 1, §6).
pub fn css_invert_hue(p: &Planes) -> Planes {
    map_encoded(p, |r, g, b| {
        let (r, g, b) = (1.0 - r, 1.0 - g, 1.0 - b);
        [
            -0.574 * r + 1.43 * g + 0.144 * b,
            0.426 * r + 0.43 * g + 0.144 * b,
            0.426 * r + 1.43 * g - 0.856 * b,
        ]
    })
}

/// Chromium Auto Dark Mode's image filter: Skia SkHighContrastFilter with
/// kInvertLightness, i.e. HSL lightness inversion on linear-light values.
pub fn chromium_hsl(p: &Planes) -> Planes {
    let mut out = Planes::default();
    out.reset_like(p);
    for i in 0..p.len() {
        let [r, g, b] = invert_hsl_lightness(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64);
        out.r[i] = r as f32;
        out.g[i] = g as f32;
        out.b[i] = b as f32;
    }
    out
}

fn map_encoded(p: &Planes, f: impl Fn(f64, f64, f64) -> [f64; 3]) -> Planes {
    let mut out = Planes::default();
    out.reset_like(p);
    let dec = |c: f64| DECODE[js_round(clamp01(c) * 255.0) as usize];
    let enc = |c: f32| encode8_f32(c) as f64 / 255.0;
    for i in 0..p.len() {
        let [r, g, b] = f(enc(p.r[i]), enc(p.g[i]), enc(p.b[i]));
        out.r[i] = dec(r);
        out.g[i] = dec(g);
        out.b[i] = dec(b);
    }
    out
}

fn invert_hsl_lightness(r: f64, g: f64, b: f64) -> [f64; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return [1.0 - l; 3];
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    hsl_to_rgb(h, s, 1.0 - l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0)]
}

/// `curve`: identity below the knee, then a shoulder with slope 1 that tends
/// to `cap`.
#[derive(Debug, Clone, Copy)]
pub struct Curve {
    knee: f64,
    span: f64,
}

impl Curve {
    pub fn new(cap: f64, knee_frac: f64) -> Self {
        let knee = knee_frac * cap;
        Curve {
            knee,
            span: cap - knee,
        }
    }

    #[inline]
    pub fn apply(self, y: f64) -> f64 {
        if y <= self.knee {
            y
        } else {
            self.knee + self.span * (1.0 - (-(y - self.knee) / self.span).exp())
        }
    }
}

const BINS: usize = 2048;

#[inline]
fn bin(y: f32) -> usize {
    ((y as f64 * BINS as f64).floor() as usize).min(BINS - 1)
}

/// The context v3 uses inside text zones (from `textInvert`): kept colours,
/// inverted ink no brighter than white under brightness(`white`).
pub fn text_invert_context(ctx: &Context, white_y: f64) -> Context {
    // OKLab L of a grey is the cube root of its luminance.
    let text_l = ctx.text_lab[0].min(toe(ctx.white_y.cbrt()));
    Context {
        white_y,
        keep_color: true,
        max_channel: toe_inv(text_l).powi(3),
        text_lab: [text_l, ctx.text_lab[1], ctx.text_lab[2]],
        ..*ctx
    }
}

/// `invertRange`: toe lightness inverted into the page's own range: paper
/// white becomes the page background, black ink the page's text colour.
///
/// With `region`, kept colours inside the page (and on its seam) are
/// unmixed at their edges; see [`invert_range_unmixed`].
pub fn invert_range(
    p: &Planes,
    lab: &Lab,
    ctx: &Context,
    region: Option<&Region>,
    out: &mut Planes,
) {
    out.reset_like(p);
    if let Some(region) = region
        && ctx.keep_color
        && !ctx.settings.legacy_0_1_0
        && region.stats.is_page
    {
        return invert_range_unmixed(p, lab, ctx, region, out);
    }
    for i in 0..p.len() {
        let (li, ai, bi) = (lab.l[i] as f64, lab.a[i] as f64, lab.b[i] as f64);
        let w = if ctx.keep_color {
            keep_weight(ai.hypot(bi))
        } else {
            0.0
        };
        let [r, g, b] = invert_pixel(li, ai, bi, w, ctx);
        out.r[i] = r as f32;
        out.g[i] = g as f32;
        out.b[i] = b as f32;
    }
}

/// How much a pixel of OKLab chroma `c` keeps its colour (0 = inverted).
fn keep_weight(c: f64) -> f64 {
    smoothstep((c - 0.03) / 0.07)
}

/// One pixel of `invertRange`, kept by `w` (linear RGB).
fn invert_pixel(li: f64, ai: f64, bi: f64, w: f64, ctx: &Context) -> [f64; 3] {
    let [bg_l, bg_a, bg_b] = ctx.bg_lab;
    let [tx_l, tx_a, tx_b] = ctx.text_lab;
    let t = 1.0 - li; // 0 = paper white, 1 = black ink
    let mut lr = bg_l + t * (tx_l - bg_l);
    if w > 0.0 {
        // Colourful pixels keep their own lightness (capped at the text
        // level): inverting a mid-tone colour only makes it muddier. A dark
        // colour is ink and takes the inverted lightness, so it stays
        // readable on the dark page.
        let own = if ctx.settings.legacy_0_1_0 {
            li
        } else {
            li.max(lr)
        };
        lr = (1.0 - w) * lr + w * own.min(tx_l);
    }
    // A near-grey pixel takes the page's colours only: its faint own tint
    // added to the page's would tint grey text.
    let own = if ctx.settings.legacy_0_1_0 {
        1.0
    } else {
        smoothstep((ai.hypot(bi) - NEUTRAL) / (2.0 * NEUTRAL))
    };
    let a = own * ai + (1.0 - t) * bg_a + t * tx_a;
    let b = own * bi + (1.0 - t) * bg_b + t * tx_b;
    let [mut r, mut g, mut bb] = oklab_to_linear_clipped(toe_inv(clamp01(lr)), a, b);
    if w > 0.0 {
        // No channel of a kept colour may be brighter than the inverted
        // text (a red screen filter passes only the red channel).
        let m = r.max(g).max(bb);
        if m > ctx.max_channel {
            let k = 1.0 - w * (1.0 - ctx.max_channel / m);
            r *= k;
            g *= k;
            bb *= k;
        }
    }
    [r, g, bb]
}

/// Neighbourhood radius in which an edge pixel looks for its ink.
const UNMIX_RADIUS: usize = 1;
/// Most an edge pixel may stray (sRGB, per channel) from the mix of paper
/// white and its ink.
const UNMIX_TOLERANCE: f32 = 0.05;

/// A pixel this close to the page paper's darkness (1 - sRGB) is paper.
const PAPER_BAND: f32 = 0.03;
/// An edge pixel has paper within this radius (between two strokes it may
/// be two pixels away).
const PAPER_RADIUS: usize = 2;

/// Below this OKLab chroma a pixel is neutral and skips the ink search.
const NEUTRAL: f64 = 0.005;

/// `invert_range` with kept colours unmixed at their edges. An anti-aliased
/// edge pixel is a mix, in sRGB, of white paper and the ink next to it;
/// judged alone it is a paler colour, kept at its own (higher) lightness, so
/// coloured text and marks got a light rim. Each pixel finds its ink (the
/// darkest pixel within `UNMIX_RADIUS` on the same line from white) and its
/// ink share. Only pixels next to paper (the page mask's `edge`, or as
/// light) are edges, so textures and colour ramps keep their own colours.
/// An edge pixel becomes the same mix (in sRGB) of the page background and
/// the ink's output, so a stroke fades into the page the way inverted black
/// text does. Every other pixel is `invert_range`'s own.
fn invert_range_unmixed(p: &Planes, lab: &Lab, ctx: &Context, region: &Region, out: &mut Planes) {
    let (w, h) = (p.width as usize, p.height as usize);
    // Ink depth per pixel: 1 - sRGB, so paper white is 0.
    let depth: Vec<[f32; 3]> = (0..p.len())
        .map(|i| [p.r[i], p.g[i], p.b[i]].map(|c| 1.0 - encode8_f32(c) as f32 / 255.0))
        .collect();
    let darkness = |d: &[f32; 3]| d[0].max(d[1]).max(d[2]);
    let bg = ctx.bg_lin.map(linear_to_srgb);
    // Paper: the page mask's border-connected paper, and anything as light
    // (the inside of an e or an o is paper too, but enclosed).
    let (mut sum, mut count) = (0.0f64, 0usize);
    for (i, &e) in region.edge.iter().enumerate() {
        if e != 0 {
            sum += darkness(&depth[i]) as f64;
            count += 1;
        }
    }
    let paper_dark = if count > 0 {
        (sum / count as f64) as f32
    } else {
        0.0
    } + PAPER_BAND;
    let is_paper = |j: usize| region.edge[j] != 0 || darkness(&depth[j]) <= paper_dark;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let (li, ai, bi) = (lab.l[i] as f64, lab.a[i] as f64, lab.b[i] as f64);
            let used = region.soft[i] > 0.0 || region.seam.get(i).is_some_and(|&v| v != 0);
            if !used || ai.hypot(bi) < NEUTRAL {
                // Photo pixels: the matte does not use them. A neutral pixel
                // mixes paper with neutral ink: inverted.
                let own = if used { 0.0 } else { keep_weight(ai.hypot(bi)) };
                let [r, g, b] = invert_pixel(li, ai, bi, own, ctx);
                (out.r[i], out.g[i], out.b[i]) = (r as f32, g as f32, b as f32);
                continue;
            }
            let dp = depth[i];
            let own = darkness(&dp);
            // The ink: the darkest neighbour of which this pixel is a mix
            // with paper (itself when none is darker).
            let (mut ink, mut ink_dark) = (i, own);
            let near = |r: usize| {
                let (ys, xs) = (
                    y.saturating_sub(r)..(y + r + 1).min(h),
                    x.saturating_sub(r)..(x + r + 1).min(w),
                );
                ys.flat_map(move |ny| xs.clone().map(move |nx| ny * w + nx))
            };
            if !near(PAPER_RADIUS).any(is_paper) {
                // Not an edge against paper (texture, a palette): itself.
                let [r, g, b] = invert_pixel(li, ai, bi, keep_weight(ai.hypot(bi)), ctx);
                (out.r[i], out.g[i], out.b[i]) = (r as f32, g as f32, b as f32);
                continue;
            }
            for ny in y.saturating_sub(UNMIX_RADIUS)..(y + UNMIX_RADIUS + 1).min(h) {
                for nx in x.saturating_sub(UNMIX_RADIUS)..(x + UNMIX_RADIUS + 1).min(w) {
                    let j = ny * w + nx;
                    let dn = darkness(&depth[j]);
                    if dn <= ink_dark {
                        continue;
                    }
                    let share = own / dn;
                    let fits =
                        (0..3).all(|c| (dp[c] - share * depth[j][c]).abs() <= UNMIX_TOLERANCE);
                    if fits {
                        (ink, ink_dark) = (j, dn);
                    }
                }
            }
            let own_keep = keep_weight(ai.hypot(bi));
            let rgb = if ink == i || ink_dark <= 0.0 {
                invert_pixel(li, ai, bi, own_keep, ctx)
            } else {
                // The same mix of the page background and the ink's output.
                let share = (own / ink_dark) as f64;
                let (l, a, b) = (lab.l[ink] as f64, lab.a[ink] as f64, lab.b[ink] as f64);
                let inked = invert_pixel(l, a, b, keep_weight(a.hypot(b)), ctx);
                let mut rgb = [0.0; 3];
                for c in 0..3 {
                    rgb[c] = srgb_to_linear(bg[c] + share * (linear_to_srgb(inked[c]) - bg[c]));
                }
                rgb
            };
            out.r[i] = rgb[0] as f32;
            out.g[i] = rgb[1] as f32;
            out.b[i] = rgb[2] as f32;
        }
    }
}

/// Options of `rolloff` (the JS `opt`).
#[derive(Debug, Clone, Copy, Default)]
pub struct RollOpts<'a> {
    /// Per-pixel share handled by this curve (matte); alpha when `None`.
    pub weight: Option<&'a [f32]>,
    /// Luminance sum already contributed by other pixels.
    pub fixed_sum: Option<f64>,
}

/// `rolloff`: global highlight roll-off on glare luminance, as a ratio so
/// hue and saturation are kept. The cap starts at T1 and is lowered until
/// the composited mean meets T2.
pub fn rolloff(p: &Planes, ctx: &Context, opt: RollOpts<'_>) -> Output {
    let n = p.len();
    let ys: Vec<f32> = (0..n)
        .map(|i| ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64) as f32)
        .collect();
    let cap = rolloff_cap(&ys, &p.a, ctx, opt);
    let f = Curve::new(cap, ctx.settings.knee);
    let mut out = Planes::default();
    out.reset_like(p);
    for i in 0..n {
        let y = ys[i] as f64;
        let s = if y > 0.0 { f.apply(y) / y } else { 1.0 };
        out.r[i] = (p.r[i] as f64 * s) as f32;
        out.g[i] = (p.g[i] as f64 * s) as f32;
        out.b[i] = (p.b[i] as f64 * s) as f32;
    }
    Output {
        planes: out,
        cap: Some(cap),
        ..Output::default()
    }
}

/// Largest cap <= T1 whose composited mean meets T2 (floored at the
/// viewport mean).
pub fn rolloff_cap(ys: &[f32], alpha: &[f32], ctx: &Context, opt: RollOpts<'_>) -> f64 {
    let n = ys.len();
    let mut hist = vec![0f64; BINS];
    let mut fixed_sum = opt.fixed_sum.unwrap_or(0.0);
    for i in 0..n {
        let a = alpha[i] as f64;
        hist[bin(ys[i])] += opt.weight.map_or(a, |w| w[i] as f64);
        if opt.fixed_sum.is_none() {
            fixed_sum += (1.0 - a) * ctx.y_bg;
        }
    }
    let mean_for = |cap: f64| {
        let f = Curve::new(cap, ctx.settings.knee);
        let mut s = fixed_sum;
        for (k, &h) in hist.iter().enumerate() {
            if h != 0.0 {
                s += h * f.apply((k as f64 + 0.5) / BINS as f64);
            }
        }
        s / n as f64
    };
    let hi_cap = ctx.max_y;
    if mean_for(hi_cap) <= ctx.max_mean {
        return hi_cap;
    }
    let mut lo = ctx.y_viewport.min(hi_cap);
    if mean_for(lo) > ctx.max_mean {
        return lo;
    }
    let mut hi = hi_cap;
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if mean_for(mid) <= ctx.max_mean {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// How `matte` treats what is not page.
#[derive(Debug, Clone, Copy)]
pub enum Photo {
    Rolloff,
    Dim {
        white_y: Option<f64>,
        channel_cap: bool,
    },
}

/// `matte`: the page (and the text on it) is inverted into the page range,
/// everything else gets `photo`; the two are blended with a feathered mask.
pub fn matte(p: &Planes, ctx: &Context, cache: Cache<'_>, photo: Photo) -> Output {
    let region = cache.region;
    let m = &region.soft;
    let inv = cache.inverted.get(p, cache.lab, ctx, region);
    let inv = &*inv;
    let n = p.len();
    // Luminance the inverted part contributes to the composited mean.
    let mut fixed_sum = 0f64;
    let mut weight = vec![0f32; n];
    for i in 0..n {
        let a = p.a[i] as f64;
        let mi = m[i] as f64;
        fixed_sum += mi * a * ctx.lum(inv.r[i] as f64, inv.g[i] as f64, inv.b[i] as f64)
            + (1.0 - a) * ctx.y_bg;
        weight[i] = ((1.0 - mi) * a) as f32;
    }
    let opt = RollOpts {
        weight: Some(&weight),
        fixed_sum: Some(fixed_sum),
    };
    let roll = match photo {
        Photo::Rolloff => rolloff(p, ctx, opt),
        Photo::Dim {
            white_y,
            channel_cap,
        } => dim_output(
            p,
            ctx,
            DimOpts {
                weight: opt.weight,
                fixed_sum: opt.fixed_sum,
                white_y,
                channel_cap,
            },
        ),
    };
    // Seam band: boundary pixels are often light (anti-aliasing, JPEG
    // ringing) and get attached to the photo; dimming keeps them light next
    // to a page that turned black. There the darker treatment wins.
    let seam = &region.seam;
    let rp = &roll.planes;
    let mut out = Planes::default();
    out.reset_like(p);
    for i in 0..n {
        if !seam.is_empty() && seam[i] != 0 {
            let lum = |q: &Planes| ctx.lum(q.r[i] as f64, q.g[i] as f64, q.b[i] as f64);
            let src = if lum(inv) <= lum(rp) { inv } else { rp };
            out.r[i] = src.r[i];
            out.g[i] = src.g[i];
            out.b[i] = src.b[i];
            continue;
        }
        let k = m[i] as f64;
        out.r[i] = (k * inv.r[i] as f64 + (1.0 - k) * rp.r[i] as f64) as f32;
        out.g[i] = (k * inv.g[i] as f64 + (1.0 - k) * rp.g[i] as f64) as f32;
        out.b[i] = (k * inv.b[i] as f64 + (1.0 - k) * rp.b[i] as f64) as f32;
    }
    Output {
        planes: out,
        cap: roll.cap,
        gain: roll.gain,
        capped: roll.capped,
        note: None,
    }
}

/// Options of `dim` (the JS `opt`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DimOpts<'a> {
    /// Per-pixel share handled by this curve (matte); alpha when `None`.
    pub weight: Option<&'a [f32]>,
    /// Luminance sum already contributed by other pixels.
    pub fixed_sum: Option<f64>,
    /// Overrides `ctx.white_y`.
    pub white_y: Option<f64>,
    pub channel_cap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DimResult {
    pub cap: f64,
    pub gain: f64,
    pub highlight: f64,
    /// Share of pixels (alpha-weighted) the channel cap touched.
    pub capped: f64,
}

/// Buffers `dim` reuses across images.
#[derive(Debug, Clone, Default)]
pub struct DimScratch {
    y: Vec<f32>,
    hist: Vec<f64>,
}

fn dim_output(p: &Planes, ctx: &Context, opt: DimOpts<'_>) -> Output {
    let mut out = Planes::default();
    let r = dim(p, ctx, opt, &mut DimScratch::default(), &mut out);
    Output {
        planes: out,
        cap: Some(r.cap),
        gain: Some(r.gain),
        capped: Some(r.capped),
        note: None,
    }
}

/// `dim`: one gain on linear light (like CSS brightness()) so the image's
/// highlights land at the white level, lowered further for T2, with a
/// shoulder on luminance and optionally on the brightest channel.
pub fn dim(
    p: &Planes,
    ctx: &Context,
    opt: DimOpts<'_>,
    s: &mut DimScratch,
    out: &mut Planes,
) -> DimResult {
    let n = p.len();
    s.y.resize(n, 0.0);
    for i in 0..n {
        s.y[i] = ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64) as f32;
    }
    let white_y = opt.white_y.unwrap_or(ctx.white_y);
    let f = Curve::new(ctx.max_y.min(white_y * 1.25), 0.6);
    s.hist.clear();
    s.hist.resize(BINS, 0.0);
    let mut fixed_sum = opt.fixed_sum.unwrap_or(0.0);
    for i in 0..n {
        let a = p.a[i] as f64;
        s.hist[bin(s.y[i])] += opt.weight.map_or(a, |w| w[i] as f64);
        if opt.fixed_sum.is_none() {
            fixed_sum += (1.0 - a) * ctx.y_bg;
        }
    }
    let hist = &s.hist;
    let mean_for = |g: f64| {
        let mut sum = fixed_sum;
        for (k, &h) in hist.iter().enumerate() {
            if h != 0.0 {
                sum += h * f.apply(g * ((k as f64 + 0.5) / BINS as f64));
            }
        }
        sum / n as f64
    };
    let total: f64 = hist.iter().sum();
    let mut acc = 0.0;
    let mut k99 = BINS - 1;
    for (k, &h) in hist.iter().enumerate() {
        acc += h;
        if acc >= 0.99 * total {
            k99 = k;
            break;
        }
    }
    let highlight = ((k99 as f64 + 0.5) / BINS as f64).max(1e-4);
    let mut g = ctx.max_gain.min(white_y / highlight);
    if mean_for(g) > ctx.max_mean {
        let (mut lo, mut hi) = (0.02, g);
        for _ in 0..24 {
            let mid = (lo + hi) / 2.0;
            if mean_for(mid) <= ctx.max_mean {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        g = lo;
    }
    out.reset_like(p);
    // Second shoulder on the brightest channel: a vivid red can sit under the
    // luminance cap while its red channel is far above it.
    let fc = opt.channel_cap.then_some(f);
    let mut capped = 0.0;
    for i in 0..n {
        let (r, gr, b) = (p.r[i] as f64, p.g[i] as f64, p.b[i] as f64);
        let y = s.y[i] as f64;
        let mut k = if y > 0.0 { f.apply(g * y) / y } else { g };
        if let Some(fc) = fc {
            let m = r.max(gr).max(b) * k;
            if m > 0.0 {
                let c = fc.apply(m) / m;
                if c < 0.999 {
                    capped += p.a[i] as f64;
                }
                k *= c;
            }
        }
        out.r[i] = (r * k) as f32;
        out.g[i] = (gr * k) as f32;
        out.b[i] = (b * k) as f32;
    }
    DimResult {
        cap: white_y,
        gain: g,
        highlight,
        capped: capped / n as f64,
    }
}

/// Algorithm v1: paper and the ink on it are inverted into the page's range,
/// photos are dimmed. Images without paper are dimmed whole, except dark
/// neutral glyphs on transparency, which are inverted.
pub fn night(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    let n = p.len();
    let lab = cache.lab;
    let (mut transparent, mut opaque_l, mut opaque_c) = (0usize, 0f64, 0f64);
    for i in 0..n {
        if (p.a[i] as f64) < 0.5 {
            transparent += 1;
        } else {
            opaque_l += lab.l[i] as f64;
            opaque_c += lab.chroma(i);
        }
    }
    let opaque = n - transparent;
    let dim_plain = || dim_output(p, ctx, DimOpts::default());
    if transparent as f64 > 0.4 * n as f64 && opaque > 0 {
        let o = opaque as f64;
        return if opaque_l / o < 0.35 && opaque_c / o < 0.05 {
            Output::plain((*cache.inverted.get(p, lab, ctx, cache.region)).clone())
        } else {
            dim_plain()
        };
    }
    if cache.region.stats.is_page {
        matte(
            p,
            ctx,
            cache,
            Photo::Dim {
                white_y: None,
                channel_cap: false,
            },
        )
    } else {
        dim_plain()
    }
}

/// Algorithm v3: invert the text zones, dim everything else so its
/// highlights land at a white level that drops as the image gets lighter.
pub fn text_invert(p: &Planes, ctx: &Context, cache: Cache<'_>, channel_cap: bool) -> Output {
    let s = &ctx.settings;
    let n = p.len();
    let (mut opaque, mut light) = (0usize, 0usize);
    for i in 0..n {
        if (p.a[i] as f64) < 0.5 {
            continue;
        }
        opaque += 1;
        if linear_to_srgb(
            ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64)
                .max(0.0),
        ) >= 0.7
        {
            light += 1;
        }
    }
    let light_share = if opaque > 0 {
        light as f64 / opaque as f64
    } else {
        0.0
    };
    let t = smoothstep((light_share - 0.3) / 0.6);
    let level = s.white + (s.white_mostly - s.white) * t;
    let white_y = srgb_to_linear(level);
    let ctx3 = text_invert_context(ctx, white_y);
    let region = cache.region;
    let mut out = if region.stats.is_page {
        matte(
            p,
            &ctx3,
            cache,
            Photo::Dim {
                white_y: Some(white_y),
                channel_cap,
            },
        )
    } else {
        dim_output(
            p,
            &ctx3,
            DimOpts {
                white_y: Some(white_y),
                channel_cap,
                ..DimOpts::default()
            },
        )
    };
    if region.stats.is_page && !s.legacy_0_1_0 {
        // Solid ink (a filled button) inverts to a large light area: it
        // drops to the mostly-white level, which text keeps only for
        // readability.
        let k = srgb_to_linear(s.white_mostly) / srgb_to_linear(s.white);
        let [br, bg, bb] = ctx.bg_lin;
        let o = &mut out.planes;
        for i in (0..n).filter(|&i| region.solid[i] != 0) {
            o.r[i] = (br + k * (o.r[i] as f64 - br)) as f32;
            o.g[i] = (bg + k * (o.g[i] as f64 - bg)) as f32;
            o.b[i] = (bb + k * (o.b[i] as f64 - bb)) as f32;
        }
    }
    out.note = Some(Note::TextInvert {
        text_zone: region.stats.is_page.then_some(region.stats.closed_frac),
        light_share,
        level,
        channel_capped: channel_cap.then_some(out.capped.unwrap_or(0.0)),
    });
    out
}

/// Algorithm v2: no inversion. When an image has a big peak of white on top
/// of darker content, only the whites are dimmed; otherwise it is a photo
/// and gets `dim`.
pub fn whites(p: &Planes, ctx: &Context, lab: &Lab) -> Output {
    let s = &ctx.settings;
    let n = p.len();
    let mut e_plane = vec![0f32; n];
    let (mut opaque, mut white, mut dark) = (0usize, 0usize, 0usize);
    for i in 0..n {
        let e = linear_to_srgb(
            ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64)
                .max(0.0),
        );
        e_plane[i] = e as f32;
        if (p.a[i] as f64) < 0.5 {
            continue;
        }
        opaque += 1;
        if e >= 0.9 && lab.chroma(i) < 0.06 {
            white += 1;
        } else if e < 0.5 {
            dark += 1;
        }
    }
    let share = |k: usize| {
        if opaque > 0 {
            k as f64 / opaque as f64
        } else {
            0.0
        }
    };
    let (white_share, dark_share) = (share(white), share(dark));
    // A white peak needs something darker on it, unless white is most of the image.
    if white_share < s.white_share || (dark_share < 0.02 && white_share < 0.5) {
        let mut out = dim_output(p, ctx, DimOpts::default());
        out.note = Some(Note::WhitesPhoto { white_share });
        return out;
    }
    let t = smoothstep((white_share - s.white_share) / (0.9 - s.white_share));
    let w = s.white + (s.white_mostly - s.white) * t;
    let k = s.white_knee.min(w * 0.9) * (1.0 - t);
    let slope = (w - k) / (1.0 - k);
    let mut out = Planes::default();
    out.reset_like(p);
    for i in 0..n {
        let e = e_plane[i] as f64;
        let y = srgb_to_linear(e);
        let ratio = if e <= k || y <= 0.0 {
            1.0
        } else {
            srgb_to_linear(k + (e - k) * slope) / y
        };
        out.r[i] = (p.r[i] as f64 * ratio) as f32;
        out.g[i] = (p.g[i] as f64 * ratio) as f32;
        out.b[i] = (p.b[i] as f64 * ratio) as f32;
    }
    Output {
        planes: out,
        note: Some(Note::Whites {
            white_share,
            brightness: w,
        }),
        ..Output::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for t in Transform::ALL {
            assert_eq!(Transform::from_id(t.id()), Some(t));
        }
    }
}
