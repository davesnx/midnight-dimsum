//! Image transforms on linear planes. Ported from `src/transforms.js`
//! (commit 8b7a67b). Each takes linear planes and a context and returns new
//! linear planes; alpha is kept.
//!
//! Baselines reproduce what shipping software does; candidates are ours.
//! v0.0.4 (`TextInvert`) is the algorithm.

use core::fmt;

use crate::color::{
    DECODE, clamp01, encode8_f32, js_round, length, linear_to_srgb, oklab_to_linear_clipped, pct,
    smoothstep, srgb_to_linear, to_fixed, toe, toe_inv,
};
use crate::context::Context;
use crate::image::{Planes, Rgba};
use std::cell::RefCell;
use std::sync::Arc;

use crate::elevation::Rules;
use crate::mask::{Lab, Region, RegionStats};
use crate::pieces::Treatment;
use crate::smart::{Layer, smart};
use crate::soft_white::{SoftWhiteParams, soft_white};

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
    /// Algorithm v0.0.4.
    TextInvert,
    /// v0.0.4 without the per-channel cap on photos.
    TextInvertNoCap,
    /// Experiment: flat surfaces of any colour, inverted or dimmed by area.
    Surfaces,
    /// Experiment: `Surfaces`, inverting a colour only when variants of the
    /// image agree.
    SurfacesAgree,
    /// Experiment: one gain for the whole image, white to mid grey.
    Grey,
    /// Experiment: the whole image is page for `TextInvert`.
    InvertAll,
    /// Experiment: `InvertAll` when the page covers the image, else `Grey`.
    Whole,
    /// v0.0.6: smart invert (confidence map, one decision per surface).
    V006,
    /// v0.0.6-1: v0.0.6 with flat shading and raised light panels
    /// (`crate::elevation`).
    V0061,
    /// v0.0.8: v0.0.6 with contrast-preserving inversion as its invert layer.
    V008,
    /// v0.0.8-grey: v0.0.8 with its whites turned into a tinted grey
    /// (`crate::soft_white`).
    V008Grey,
    /// v0.0.8-1: v0.0.8 with flat shading and raised light panels.
    V0081,
    /// v0.0.9: v0.0.6 with CSS `invert(1) hue-rotate(180deg)` as its invert
    /// layer.
    V009,
    /// v0.0.10: v0.0.6 with the stages of `crate::pieces`.
    V0010,
    /// v0.0.11: v0.0.10 with text lines (`crate::pieces::text_lines`).
    V0011,
    /// v0.0.12: v0.0.11 with edges judged by both sides (`crate::edges`).
    V0012,
    /// v0.0.13: v0.0.12 with mostly dimmed objects dimmed whole.
    V0013,
}

impl Transform {
    /// The newest version comes last.
    pub const ALL: [Transform; 24] = [
        Transform::None,
        Transform::CssBrightness,
        Transform::CssInvertHue,
        Transform::ChromiumHsl,
        Transform::InvertRange,
        Transform::Rolloff,
        Transform::Matte,
        Transform::TextInvert,
        Transform::TextInvertNoCap,
        Transform::Surfaces,
        Transform::SurfacesAgree,
        Transform::Grey,
        Transform::InvertAll,
        Transform::Whole,
        Transform::V006,
        Transform::V0061,
        Transform::V008,
        Transform::V008Grey,
        Transform::V0081,
        Transform::V009,
        Transform::V0010,
        Transform::V0011,
        Transform::V0012,
        Transform::V0013,
    ];

    /// The newest version, "latest" to [`Transform::from_id`].
    pub const LATEST: Transform = Self::ALL[Self::ALL.len() - 1];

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
            Transform::TextInvert => "textInvert",
            Transform::TextInvertNoCap => "textInvertNoCap",
            Transform::Surfaces => "surfaces",
            Transform::SurfacesAgree => "surfacesAgree",
            Transform::Grey => "grey",
            Transform::InvertAll => "invertAll",
            Transform::Whole => "whole",
            Transform::V006 => "v006",
            Transform::V0061 => "v0061",
            Transform::V008 => "v008",
            Transform::V008Grey => "v008grey",
            Transform::V0081 => "v0081",
            Transform::V009 => "v009",
            Transform::V0010 => "v0010",
            Transform::V0011 => "v0011",
            Transform::V0012 => "v0012",
            Transform::V0013 => "v0013",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        if id == "latest" {
            return Some(Self::LATEST);
        }
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// Whether the transform reads the page mask.
    pub fn needs_mask(self) -> bool {
        self.needs_lab()
            && !matches!(
                self,
                Transform::V006
                    | Transform::V0061
                    | Transform::V008
                    | Transform::V008Grey
                    | Transform::V0081
                    | Transform::V009
                    | Transform::V0010
                    | Transform::V0011
                    | Transform::V0012
                    | Transform::V0013
            )
    }

    /// Whether the transform reads the OKLab planes.
    pub fn needs_lab(self) -> bool {
        !matches!(
            self,
            Transform::None
                | Transform::CssBrightness
                | Transform::CssInvertHue
                | Transform::ChromiumHsl
                | Transform::Rolloff
                | Transform::Grey
        )
    }

    /// How `v0010` to `v0013` treat an image.
    pub(crate) fn treatment(self, ctx: &Context) -> Option<Treatment> {
        match self {
            Transform::V0010 => Some(Treatment::v0010(ctx)),
            Transform::V0011 => Some(Treatment::v0011(ctx)),
            Transform::V0012 => Some(Treatment::v0012(ctx)),
            Transform::V0013 => Some(Treatment::v0013(ctx)),
            _ => None,
        }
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
    Surfaces {
        /// Surface colours with one inversion weight each.
        groups: usize,
        /// Mean inversion weight over the image.
        inverted: f64,
        /// Share of the image dimmed as photo.
        photo: f64,
    },
    Whole {
        /// Inverted whole (else grey).
        inverted: bool,
        /// Share of the image the page mask covers.
        page: f64,
    },
    Smart {
        /// Surfaces inverted.
        surfaces: usize,
        /// Share of the image inverted.
        inverted: f64,
        /// Share of the image that is photo.
        photo: f64,
        light_share: f64,
        /// White level, as a brightness() factor.
        level: f64,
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
            Note::Surfaces {
                groups,
                inverted,
                photo,
            } => write!(
                f,
                "surfaces {groups}, inverted {}, photo {}",
                pct(*inverted),
                pct(*photo)
            ),
            Note::Whole { inverted, page } => write!(
                f,
                "{}, page {}",
                if *inverted { "invert all" } else { "grey" },
                pct(*page)
            ),
            Note::Smart {
                surfaces,
                inverted,
                photo,
                light_share,
                level,
            } => write!(
                f,
                "surfaces inverted {surfaces}, inverted {}, photo {}, light {} → white {}",
                pct(*inverted),
                pct(*photo),
                pct(*light_share),
                to_fixed(*level, 2)
            ),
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
    pub img: Rgba<'a>,
    pub lab: &'a Lab,
    /// The page mask, for a transform that needs it
    /// ([`Transform::needs_mask`]).
    pub region: Option<&'a Region>,
    /// `invertRange` outputs already computed for this image.
    pub inverted: &'a Inverted,
}

impl<'a> Cache<'a> {
    fn region(&self) -> &'a Region {
        self.region.expect("transform needs the page mask")
    }
}

/// `invertRange` outputs of one image, keyed by the context fields it reads.
/// `matte`, `textInvert` and `invertRange` share them when several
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

/// Runs one transform.
pub fn run(t: Transform, p: &Planes, ctx: &Context, cache: Option<Cache<'_>>) -> Output {
    let cache = || cache.expect("transform needs the OKLab planes");
    match t {
        Transform::None => Output::plain(p.clone()),
        Transform::CssBrightness => Output::plain(css_brightness(p, 0.6)),
        Transform::CssInvertHue => Output::plain(css_invert_hue(p)),
        Transform::ChromiumHsl => Output::plain(chromium_hsl(p)),
        Transform::InvertRange => {
            let c = cache();
            Output::plain((*c.inverted.get(p, c.lab, ctx, c.region())).clone())
        }
        Transform::Rolloff => rolloff(p, ctx, RollOpts::default()),
        Transform::Matte => matte(p, ctx, cache(), Photo::Rolloff),
        Transform::TextInvert => text_invert(p, ctx, cache(), true),
        Transform::TextInvertNoCap => text_invert(p, ctx, cache(), false),
        Transform::Surfaces => crate::surfaces::surfaces(p, ctx, cache()),
        Transform::SurfacesAgree => crate::surfaces::surfaces_agree(p, ctx, cache()),
        Transform::Grey => grey(p, ctx),
        Transform::InvertAll => invert_all(p, ctx, cache()),
        Transform::Whole => {
            let c = cache();
            let page = c.region().stats.closed_frac;
            let inverted = page >= WHOLE_PAGE && {
                let f = crate::analyze::features(c.img, p, c.lab, c.region(), ctx);
                f.chromium
                    .is_some_and(|cr| cr.chromatic_pixel_ratio <= WHOLE_CHROMATIC)
                    && f.dark_frac <= WHOLE_DARK
                    && f.flat_frac >= WHOLE_FLAT
            };
            let mut out = if inverted {
                invert_all(p, ctx, cache())
            } else {
                grey(p, ctx)
            };
            out.note = Some(Note::Whole { inverted, page });
            out
        }
        Transform::V006 => smart(p, ctx, cache(), Layer::Oklab, Rules::OFF),
        Transform::V0061 => smart(p, ctx, cache(), Layer::Oklab, Rules::default()),
        Transform::V008 => smart(p, ctx, cache(), Layer::Contrast, Rules::OFF),
        Transform::V008Grey => {
            let mut out = smart(p, ctx, cache(), Layer::Contrast, Rules::OFF);
            out.planes = soft_white(&out.planes, ctx, &SoftWhiteParams::default());
            out
        }
        Transform::V0081 => smart(p, ctx, cache(), Layer::Contrast, Rules::default()),
        Transform::V009 => smart(p, ctx, cache(), Layer::Css, Rules::OFF),
        Transform::V0010 => crate::pieces::v0010(p, ctx, cache()),
        Transform::V0011 => crate::pieces::v0011(p, ctx, cache()),
        Transform::V0012 => crate::edges::v0012(p, ctx, cache()),
        Transform::V0013 => crate::edges::v0013(p, ctx, cache()),
    }
}

/// CSS `filter: brightness(f)`: multiplies encoded sRGB values.
pub fn css_brightness(p: &Planes, f: f64) -> Planes {
    map_encoded(p, |r, g, b| [r * f, g * f, b * f])
}

/// CSS `filter: invert(1) hue-rotate(180deg)`, the usual "smart invert" hack.
/// Filter functions operate on encoded sRGB (Filter Effects 1, §6).
pub fn css_invert_hue(p: &Planes) -> Planes {
    map_encoded(p, |r, g, b| crate::css_invert::filter([r, g, b]))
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

    pub(crate) fn knee(self) -> f64 {
        self.knee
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

pub(crate) const BINS: usize = 2048;

#[inline]
fn bin(y: f32) -> usize {
    ((y as f64 * BINS as f64).floor() as usize).min(BINS - 1)
}

/// The context v0.0.4 uses inside text zones (from `textInvert`): kept colours,
/// inverted ink capped by `brightness`.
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
        && region.stats.is_page
    {
        return invert_range_unmixed(p, lab, ctx, region, out);
    }
    for i in 0..p.len() {
        let (li, ai, bi) = (lab.l[i] as f64, lab.a[i] as f64, lab.b[i] as f64);
        let w = if ctx.keep_color {
            keep_weight(length(ai, bi))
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
pub(crate) fn keep_weight(c: f64) -> f64 {
    smoothstep((c - 0.03) / 0.07)
}

/// One pixel of `invertRange`, kept by `w` (linear RGB).
pub(crate) fn invert_pixel(li: f64, ai: f64, bi: f64, w: f64, ctx: &Context) -> [f64; 3] {
    let [bg_l, bg_a, bg_b] = ctx.bg_lab;
    let [tx_l, tx_a, tx_b] = ctx.text_lab;
    let t = 1.0 - li; // 0 = paper white, 1 = black ink
    let mut lr = bg_l + t * (tx_l - bg_l);
    if w > 0.0 {
        // Colourful pixels keep their own lightness (capped at the text
        // level): inverting a mid-tone colour only makes it muddier. A dark
        // colour is ink and takes the inverted lightness, so it stays
        // readable on the dark page.
        lr = (1.0 - w) * lr + w * li.max(lr).min(tx_l);
    }
    // A near-grey pixel takes the page's colours only: its faint own tint
    // added to the page's would tint grey text.
    let own = smoothstep((length(ai, bi) - NEUTRAL) / (2.0 * NEUTRAL));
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
pub(crate) const UNMIX_RADIUS: usize = 1;
/// Most an edge pixel may stray (sRGB, per channel) from the mix of paper
/// white and its ink.
pub(crate) const UNMIX_TOLERANCE: f32 = 0.05;

/// A pixel this close to the page paper's darkness (1 - sRGB) is paper.
pub(crate) const PAPER_BAND: f32 = 0.03;
/// An edge pixel has paper within this radius (between two strokes it may
/// be two pixels away).
pub(crate) const PAPER_RADIUS: usize = 2;

/// A colour on tinted paper (see `Region::tinted`) this much lighter (OKLab
/// toe L) than the text is inverted like paper; one at the text's lightness
/// is kept. Kept, it would land at the text level, as light as the
/// inverted text on it.
pub(crate) const TINT_RAMP: f64 = 0.2;

/// Below this OKLab chroma a pixel is neutral and skips the ink search.
pub(crate) const NEUTRAL: f64 = 0.005;

/// `invert_range` with kept colours unmixed at their edges. An anti-aliased
/// edge pixel is a mix, in sRGB, of white paper and the ink next to it;
/// judged alone it is a paler colour, kept at its own (higher) lightness, so
/// coloured text and marks got a light rim. Each pixel finds its ink (the
/// darkest opaque pixel within `UNMIX_RADIUS` on the same line from white)
/// and its ink share. Only pixels next to paper (the page mask's `edge`, or
/// as light) are edges, so textures and colour ramps keep their own colours.
/// An edge pixel becomes the same mix (in sRGB) of the page background and
/// the ink's output, so a stroke fades into the page the way inverted black
/// text does. Every other pixel is `invert_range`'s own. On tinted paper,
/// colours lighter than the text are not kept (see `TINT_RAMP`).
fn invert_range_unmixed(p: &Planes, lab: &Lab, ctx: &Context, region: &Region, out: &mut Planes) {
    let (w, h) = (p.width as usize, p.height as usize);
    // Ink depth per pixel: 1 - sRGB, so paper white is 0.
    let depth: Vec<[f32; 3]> = (0..p.len())
        .map(|i| [p.r[i], p.g[i], p.b[i]].map(|c| 1.0 - encode8_f32(c) as f32 / 255.0))
        .collect();
    let darkness = |d: &[f32; 3]| d[0].max(d[1]).max(d[2]);
    let bg = ctx.bg_lin.map(linear_to_srgb);
    // Paper: the page mask's border-connected paper, and anything as light
    // (the inside of an e or an o is paper too, but enclosed). Transparent
    // paper has no colour of its own.
    let (mut sum, mut count) = (0.0f64, 0.0f64);
    for (i, &e) in region.edge.iter().enumerate() {
        if e != 0 {
            let a = p.a[i] as f64;
            sum += a * darkness(&depth[i]) as f64;
            count += a;
        }
    }
    let paper_dark = if count > 0.0 {
        (sum / count) as f32
    } else {
        0.0
    } + PAPER_BAND;
    let is_paper = |j: usize| region.edge[j] != 0 || darkness(&depth[j]) <= paper_dark;
    let keep = |j: usize| {
        let paper = if region.tinted[j] != 0 {
            smoothstep((lab.l[j] as f64 - ctx.text_lab[0]) / TINT_RAMP)
        } else {
            0.0
        };
        (1.0 - paper) * keep_weight(lab.chroma(j))
    };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let (li, ai, bi) = (lab.l[i] as f64, lab.a[i] as f64, lab.b[i] as f64);
            let used = region.soft[i] > 0.0 || region.seam.get(i).is_some_and(|&v| v != 0);
            if !used || length(ai, bi) < NEUTRAL {
                // Photo pixels: the matte does not use them. A neutral pixel
                // mixes paper with neutral ink: inverted.
                let own = if used { 0.0 } else { keep(i) };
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
                let [r, g, b] = invert_pixel(li, ai, bi, keep(i), ctx);
                (out.r[i], out.g[i], out.b[i]) = (r as f32, g as f32, b as f32);
                continue;
            }
            for ny in y.saturating_sub(UNMIX_RADIUS)..(y + UNMIX_RADIUS + 1).min(h) {
                for nx in x.saturating_sub(UNMIX_RADIUS)..(x + UNMIX_RADIUS + 1).min(w) {
                    let j = ny * w + nx;
                    let dn = darkness(&depth[j]);
                    if dn <= ink_dark || p.a[j] < 0.5 {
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
            let rgb = if ink == i || ink_dark <= 0.0 {
                invert_pixel(li, ai, bi, keep(i), ctx)
            } else {
                // The same mix of the page background and the ink's output.
                let share = (own / ink_dark) as f64;
                let (l, a, b) = (lab.l[ink] as f64, lab.a[ink] as f64, lab.b[ink] as f64);
                let inked = invert_pixel(l, a, b, keep(ink), ctx);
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
    Dim { white_y: f64, channel_cap: bool },
}

/// `matte`: the page (and the text on it) is inverted into the page range,
/// everything else gets `photo`; the two are blended with a feathered mask.
pub fn matte(p: &Planes, ctx: &Context, cache: Cache<'_>, photo: Photo) -> Output {
    let region = cache.region();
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
                whole_highlight: false,
            },
        ),
    };
    // Seam band: boundary pixels are often light (anti-aliasing, JPEG
    // ringing) and get attached to the photo; dimming keeps them light next
    // to a page that turned black. A mix of paper and photo is mid-grey under
    // both treatments, so the nearest photo pixel past the band competes too:
    // the darkest of the three wins. On the photo side the inverted pixel
    // competes only when near-neutral (`SEAM_CHROMA`): a tinted pixel there
    // is photo, not paper mixed with ink. Paper mixed with a pale tinted
    // photo is near-neutral too and stays photo (`diluted_rims`).
    let seam = &region.seam;
    let rp = &roll.planes;
    let mut out = Planes::default();
    out.reset_like(p);
    let w = p.width as usize;
    let lum = |q: &Planes, k: usize| ctx.lum(q.r[k] as f64, q.g[k] as f64, q.b[k] as f64);
    let diluted = if seam.is_empty() {
        Vec::new()
    } else {
        diluted_rims(region, cache.lab, w)
    };
    for i in 0..n {
        if !seam.is_empty() && seam[i] != 0 {
            let neutral = cache.lab.chroma(i) <= crate::mask::SEAM_CHROMA;
            let paperlike = region.closed[i] != 0 || (neutral && diluted[i] == 0);
            let (mut src, mut k) = if paperlike && lum(inv, i) <= lum(rp, i) {
                (inv, i)
            } else {
                (rp, i)
            };
            if let Some(c) = nearest_photo(&region.closed, seam, w, i) {
                if lum(rp, c) < lum(src, k) {
                    (src, k) = (rp, c);
                }
            }
            out.r[i] = src.r[k];
            out.g[i] = src.g[k];
            out.b[i] = src.b[k];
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

/// Marks the near-neutral photo-side seam pixels that are paper mixed with
/// a pale tinted photo. A photo is tinted when its mean chroma is above
/// [`crate::mask::SEAM_CHROMA`]; its near-neutral seam pixels are judged in
/// connected stretches, and a stretch is that mix when most of its pixels
/// have the tint and no [`crate::mask::SEAM_DARK`] ink within
/// [`crate::mask::SEAM`] px. One decision per photo and per stretch keeps
/// an outline or a thin line in one treatment where the chroma wavers
/// around the limit.
fn diluted_rims(region: &crate::mask::Region, lab: &crate::mask::Lab, w: usize) -> Vec<u8> {
    let (closed, seam) = (&region.closed, &region.seam);
    let n = closed.len();
    let limit = crate::mask::SEAM_CHROMA;
    let mut tinted = vec![false; n];
    components(
        w,
        n,
        |i| closed[i] == 0,
        |photo| {
            let sum: f64 = photo.iter().map(|&i| lab.chroma(i)).sum();
            if sum / photo.len() as f64 > limit {
                photo.iter().for_each(|&i| tinted[i] = true);
            }
        },
    );
    let mixed = |i: usize| {
        near(w, n, i, |j| closed[j] == 0 && lab.chroma(j) > limit)
            && !near(w, n, i, |j| (lab.l[j] as f64) < crate::mask::SEAM_DARK)
    };
    let mut out = vec![0u8; n];
    components(
        w,
        n,
        |i| tinted[i] && seam[i] != 0 && lab.chroma(i) <= limit,
        |stretch| {
            if 2 * stretch.iter().filter(|&&i| mixed(i)).count() > stretch.len() {
                stretch.iter().for_each(|&i| out[i] = 1);
            }
        },
    );
    out
}

/// Calls `f` with each 8-connected area of pixels for which `member` holds.
pub(crate) fn components(
    w: usize,
    n: usize,
    member: impl Fn(usize) -> bool,
    mut f: impl FnMut(&[usize]),
) {
    let (h, stride) = (n / w, w + 2);
    // In rows of `stride`: a border spares the test for the image's edge.
    let mut left = vec![false; stride * (h + 2)];
    for (y, row) in left.chunks_exact_mut(stride).skip(1).take(h).enumerate() {
        for (x, left) in row[1..=w].iter_mut().enumerate() {
            *left = member(y * w + x);
        }
    }
    let s = stride as isize;
    let around = [-s - 1, -s, 1 - s, -1, 1, s - 1, s, s + 1];
    let mut part = Vec::new();
    for start in 0..left.len() {
        if !left[start] {
            continue;
        }
        left[start] = false;
        part.clear();
        part.push(start);
        let mut head = 0;
        while let Some(&place) = part.get(head) {
            head += 1;
            for step in around {
                let next = place.wrapping_add_signed(step);
                if left[next] {
                    left[next] = false;
                    part.push(next);
                }
            }
        }
        for i in &mut part {
            *i = (*i / stride - 1) * w + *i % stride - 1;
        }
        f(&part);
    }
}

/// Whether `f` holds for a pixel within [`crate::mask::SEAM`] px of `i`.
fn near(w: usize, n: usize, i: usize, f: impl Fn(usize) -> bool) -> bool {
    let h = n / w;
    let r = crate::mask::SEAM;
    let (x0, y0) = (i % w, i / w);
    (y0.saturating_sub(r)..=(y0 + r).min(h - 1))
        .any(|y| (x0.saturating_sub(r)..=(x0 + r).min(w - 1)).any(|x| f(y * w + x)))
}

/// The nearest photo pixel (not page, not seam) within twice the seam width
/// of `i`, so one is found from either side of the band.
fn nearest_photo(closed: &[u8], seam: &[u8], w: usize, i: usize) -> Option<usize> {
    let h = closed.len() / w;
    let r = 2 * crate::mask::SEAM + 1;
    let (x0, y0) = (i % w, i / w);
    let mut best: Option<(usize, usize)> = None;
    for y in y0.saturating_sub(r)..=(y0 + r).min(h - 1) {
        for x in x0.saturating_sub(r)..=(x0 + r).min(w - 1) {
            let j = y * w + x;
            let d = x.abs_diff(x0).pow(2) + y.abs_diff(y0).pow(2);
            if closed[j] == 0 && seam[j] == 0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, j));
            }
        }
    }
    best.map(|(_, j)| j)
}

/// Options of `dim` (the JS `opt`).
#[derive(Debug, Clone, Copy)]
pub struct DimOpts<'a> {
    /// Per-pixel share handled by this curve (matte); alpha when `None`.
    pub weight: Option<&'a [f32]>,
    /// Luminance sum already contributed by other pixels.
    pub fixed_sum: Option<f64>,
    /// Where the highlights land, as linear luminance.
    pub white_y: f64,
    pub channel_cap: bool,
    /// The highlight that lands at `white_y` is the whole image's (alpha
    /// weighted), not that of the weighted pixels: a part dimmed next to
    /// inverted parts keeps the image's white as its reference, so it is
    /// never lifted above the image dimmed whole.
    pub whole_highlight: bool,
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
    whole: Vec<f64>,
}

pub(crate) fn dim_output(p: &Planes, ctx: &Context, opt: DimOpts<'_>) -> Output {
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

/// Lowering the gain for T2 starts here, even when `max_gain` is less.
const LEAST_GAIN: f64 = 0.02;

/// The tone mapping of `dim`: one gain, then a shoulder on luminance.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Exposure {
    pub(crate) curve: Curve,
    pub(crate) gain: f64,
}

impl Exposure {
    /// A factor that `dim` never exceeds, whatever the image: neither the
    /// shoulder nor the channel cap raises a colour. NaN when a level is
    /// negative or NaN.
    pub(crate) fn most(ctx: &Context) -> f64 {
        let levels = [
            ctx.max_y,
            ctx.white_y,
            ctx.settings.white_mostly,
            ctx.max_gain,
        ];
        if levels.iter().all(|&v| v >= 0.0) {
            ctx.max_gain.max(LEAST_GAIN)
        } else {
            f64::NAN
        }
    }

    /// The gain that lands the 99th percentile of `whole` (of `hist` when
    /// `None`) at `white_y`, lowered for T2, and that percentile. The mean
    /// counts `hist` and `fixed_sum` over `n` pixels.
    pub(crate) fn solve(
        hist: &[f64],
        whole: Option<&[f64]>,
        fixed_sum: f64,
        n: usize,
        white_y: f64,
        ctx: &Context,
    ) -> (Self, f64) {
        let curve = Curve::new(ctx.max_y.min(white_y * 1.25), 0.6);
        let centre = |k: usize| (k as f64 + 0.5) / BINS as f64;
        let mean_for = |g: f64| {
            let mut sum = fixed_sum;
            for (k, &h) in hist.iter().enumerate() {
                if h != 0.0 {
                    sum += h * curve.apply(g * centre(k));
                }
            }
            sum / n as f64
        };
        let top = whole.unwrap_or(hist);
        let total: f64 = top.iter().sum();
        let mut acc = 0.0;
        let mut k99 = BINS - 1;
        for (k, &h) in top.iter().enumerate() {
            acc += h;
            if acc >= 0.99 * total {
                k99 = k;
                break;
            }
        }
        let highlight = centre(k99).max(1e-4);
        let mut gain = ctx.max_gain.min(white_y / highlight);
        let unshouldered: f64 = hist.iter().enumerate().map(|(k, &h)| h * centre(k)).sum();
        let surely_within = curve.span >= 0.0
            && (fixed_sum + gain * unshouldered) / n as f64 <= ctx.max_mean * (1.0 - 1e-9);
        if !surely_within && mean_for(gain) > ctx.max_mean {
            let (mut lo, mut hi) = (LEAST_GAIN, gain);
            for _ in 0..24 {
                let mid = (lo + hi) / 2.0;
                if mean_for(mid) <= ctx.max_mean {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            gain = lo;
        }
        (Exposure { curve, gain }, highlight)
    }

    /// The factor for one colour of luminance `y`, and whether the second
    /// shoulder, on the brightest channel, lowered it: a vivid red can sit
    /// under the luminance cap while its red channel is far above it.
    #[inline]
    pub(crate) fn at(self, r: f64, g: f64, b: f64, y: f64, channel_cap: bool) -> (f64, bool) {
        let k = if y > 0.0 {
            self.curve.apply(self.gain * y) / y
        } else {
            self.gain
        };
        let m = r.max(g).max(b) * k;
        if channel_cap && m > 0.0 {
            let c = self.curve.apply(m) / m;
            (k * c, c < 0.999)
        } else {
            (k, false)
        }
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
    let white_y = opt.white_y;
    s.hist.clear();
    s.hist.resize(BINS, 0.0);
    s.whole.clear();
    s.whole
        .resize(if opt.whole_highlight { BINS } else { 0 }, 0.0);
    let mut fixed_sum = opt.fixed_sum.unwrap_or(0.0);
    for i in 0..n {
        let a = p.a[i] as f64;
        s.hist[bin(s.y[i])] += opt.weight.map_or(a, |w| w[i] as f64);
        if opt.whole_highlight {
            s.whole[bin(s.y[i])] += a;
        }
        if opt.fixed_sum.is_none() {
            fixed_sum += (1.0 - a) * ctx.y_bg;
        }
    }
    let whole = opt.whole_highlight.then_some(&s.whole[..]);
    let (light, highlight) = Exposure::solve(&s.hist, whole, fixed_sum, n, white_y, ctx);
    out.reset_like(p);
    let mut capped = 0.0;
    let mut last = [f64::NAN; 3];
    let (mut k, mut cap) = (0.0, false);
    for i in 0..n {
        let (r, gr, b) = (p.r[i] as f64, p.g[i] as f64, p.b[i] as f64);
        if [r, gr, b] != last {
            last = [r, gr, b];
            (k, cap) = light.at(r, gr, b, s.y[i] as f64, opt.channel_cap);
        }
        if cap {
            capped += p.a[i] as f64;
        }
        out.r[i] = (r * k) as f32;
        out.g[i] = (gr * k) as f32;
        out.b[i] = (b * k) as f32;
    }
    DimResult {
        cap: white_y,
        gain: light.gain,
        highlight,
        capped: capped / n as f64,
    }
}

/// Algorithm v0.0.4: invert the text zones, dim everything else so its
/// highlights land at a white level that drops as the image gets lighter.
pub fn text_invert(p: &Planes, ctx: &Context, cache: Cache<'_>, channel_cap: bool) -> Output {
    let region = cache.region();
    let (light_share, level) = white_level(p, ctx, Some(region));
    let white_y = srgb_to_linear(level);
    let ctx3 = text_invert_context(ctx, white_y);
    let mut out = if region.stats.is_page {
        matte(
            p,
            &ctx3,
            cache,
            Photo::Dim {
                white_y,
                channel_cap,
            },
        )
    } else {
        dim_output(
            p,
            &ctx3,
            DimOpts {
                weight: None,
                fixed_sum: None,
                white_y,
                channel_cap,
                whole_highlight: false,
            },
        )
    };
    if region.stats.is_page {
        lower_solid(&mut out.planes, &region.solid, ctx);
    }
    out.note = Some(Note::TextInvert {
        text_zone: region.stats.is_page.then_some(region.stats.closed_frac),
        light_share,
        level,
        channel_capped: channel_cap.then_some(out.capped.unwrap_or(0.0)),
    });
    out
}

/// v0.0.4's white level: the share of light pixels (encoded luminance at
/// least 0.7) and the brightness() level it gives, from `brightness` at 30 %
/// to `white_mostly` at 90 %. With a page `region`, each pixel counts by
/// how far it lies outside the page.
pub(crate) fn white_level(p: &Planes, ctx: &Context, region: Option<&Region>) -> (f64, f64) {
    let s = &ctx.settings;
    let page = region.filter(|r| r.stats.is_page);
    let (mut opaque, mut light) = (0.0, 0.0);
    let edge = srgb_to_linear(0.7);
    for i in 0..p.len() {
        if (p.a[i] as f64) < 0.5 {
            continue;
        }
        let weight = page.map_or(1.0, |r| 1.0 - r.soft[i] as f64);
        opaque += weight;
        let y = ctx.lum(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64);
        let is_light = if (y - edge).abs() < 1e-6 {
            linear_to_srgb(y) >= 0.7
        } else {
            y > edge
        };
        if is_light {
            light += weight;
        }
    }
    let light_share = if opaque > 0.0 { light / opaque } else { 0.0 };
    let t = smoothstep((light_share - 0.3) / 0.6);
    (
        light_share,
        s.brightness + (s.white_mostly - s.brightness) * t,
    )
}

/// `whole` inverts an image whose page covers at least this share of it.
const WHOLE_PAGE: f64 = 0.97;
/// ... and at most this share of its sampled pixels has colour (Chromium's
/// chromatic pixel ratio).
const WHOLE_CHROMATIC: f64 = 0.08;
/// ... and at most this share of it is dark (filled ink, black panels).
const WHOLE_DARK: f64 = 0.04;
/// ... and at least this share of it is flat (no texture or photo).
const WHOLE_FLAT: f64 = 0.6;

/// `grey`: `dim` with the white level of `text_invert`: the text level,
/// lower for a mostly light image.
fn grey(p: &Planes, ctx: &Context) -> Output {
    let (_, level) = white_level(p, ctx, None);
    dim_output(
        p,
        ctx,
        DimOpts {
            weight: None,
            fixed_sum: None,
            white_y: srgb_to_linear(level),
            channel_cap: true,
            whole_highlight: false,
        },
    )
}

/// `text_invert` with every pixel in the page.
fn invert_all(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    let n = p.len();
    let region = Region {
        edge: cache.region().edge.clone(),
        closed: vec![1; n],
        soft: vec![1.0; n],
        solid: cache.region().solid.clone(),
        tinted: cache.region().tinted.clone(),
        seam: Vec::new(),
        stats: RegionStats {
            closed_frac: 1.0,
            is_page: true,
            ..cache.region().stats
        },
    };
    let inverted = Inverted::default();
    text_invert(
        p,
        ctx,
        Cache {
            region: Some(&region),
            inverted: &inverted,
            ..cache
        },
        true,
    )
}

/// Solid ink (a filled button) inverts to a large light area: it drops to
/// the mostly-white level, which text keeps only for readability.
pub(crate) fn lower_solid(o: &mut Planes, solid: &[u8], ctx: &Context) {
    let s = &ctx.settings;
    let k = srgb_to_linear(s.white_mostly) / srgb_to_linear(s.brightness);
    let [br, bg, bb] = ctx.bg_lin;
    for i in (0..o.len()).filter(|&i| solid[i] != 0) {
        o.r[i] = (br + k * (o.r[i] as f64 - br)) as f32;
        o.g[i] = (bg + k * (o.g[i] as f64 - bg)) as f32;
        o.b[i] = (bb + k * (o.b[i] as f64 - bb)) as f32;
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
        assert_eq!(Transform::from_id("latest"), Some(Transform::LATEST));
    }
}
