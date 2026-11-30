//! The page an image sits on. Ported from `src/context.js` (tag 0.1.0).
//!
//! Every target is relative to the page: the eye is adapted to it.

use crate::color::{DECODE, linear_to_oklab, luminance, srgb_to_linear, toe};

/// An 8-bit sRGB colour (the JS takes "#rrggbb"; hosts parse hex).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb8(pub [u8; 3]);

impl Rgb8 {
    fn linear(self) -> [f64; 3] {
        self.0.map(|c| DECODE[c as usize] as f64)
    }
}

/// Luminance used for glare targets and metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LumMode {
    /// Rec. 709 relative luminance.
    #[default]
    Y,
    /// The red channel: what reaches the eye through an OS red filter.
    Red,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub bg: Rgb8,
    pub text: Rgb8,
}

/// Dark themes of the apps we care about (`THEMES`).
pub const THEMES: [Theme; 5] = [
    Theme {
        id: "x-lights-out",
        name: "X lights out",
        bg: Rgb8([0x00, 0x00, 0x00]),
        text: Rgb8([0xe7, 0xe9, 0xea]),
    },
    Theme {
        id: "x-dim",
        name: "X dim",
        bg: Rgb8([0x15, 0x20, 0x2b]),
        text: Rgb8([0xf7, 0xf9, 0xf9]),
    },
    Theme {
        id: "reddit",
        name: "Reddit dark",
        bg: Rgb8([0x0e, 0x11, 0x13]),
        text: Rgb8([0xd7, 0xda, 0xdc]),
    },
    Theme {
        id: "hn-dark",
        name: "HN (Dark Reader-ish)",
        bg: Rgb8([0x18, 0x1a, 0x1b]),
        text: Rgb8([0xd8, 0xd4, 0xcf]),
    },
    Theme {
        id: "shiori",
        name: "Shiori dark",
        bg: Rgb8([0x0a, 0x0a, 0x0a]),
        text: Rgb8([0xed, 0xed, 0xed]),
    },
];

/// User-facing settings (`DEFAULT_SETTINGS`). Field docs follow the JS typedef.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Page background.
    pub bg: Rgb8,
    /// Page primary text.
    pub text: Rgb8,
    /// T2: image mean may be at most k x viewport mean.
    pub k: f64,
    pub lum_mode: LumMode,
    /// Share of the viewport covered by text (for the viewport mean).
    pub text_share: f64,
    /// Lower bound for the viewport mean (pure black themes).
    pub viewport_floor: f64,
    /// Roll-off knee as a fraction of the cap.
    pub knee: f64,
    /// Where a photo's highlights land, as a CSS brightness() factor on white.
    pub white: f64,
    /// The most a dark photo is kept, as a brightness() factor.
    pub dark_max: f64,
    /// v2: share of near-white pixels that makes a "white peak".
    pub white_share: f64,
    /// v2: encoded lightness below which colours are left alone.
    pub white_knee: f64,
    /// v2: brightness() applied to an image that is (almost) all white.
    pub white_mostly: f64,
    /// Reproduce 0.1.0 (`make parity`): no flat marks or colour vote in the
    /// page mask, and kept colours without edge unmixing in `invert_range`.
    pub legacy_0_1_0: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let theme = THEMES[0];
        Settings {
            bg: theme.bg,
            text: theme.text,
            k: 3.0,
            lum_mode: LumMode::Y,
            text_share: 0.1,
            viewport_floor: 0.02,
            knee: 0.5,
            white: 0.6,
            dark_max: 0.8,
            white_share: 0.1,
            white_knee: 0.4,
            white_mostly: 0.4,
            legacy_0_1_0: false,
        }
    }
}

/// Everything the transforms derive from the settings (`makeContext`), plus
/// the two fields v3 adds (`keepColor`, `maxChannel`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Context {
    pub settings: Settings,
    pub bg_lin: [f64; 3],
    pub text_lin: [f64; 3],
    pub y_bg: f64,
    pub y_text: f64,
    pub y_viewport: f64,
    /// T1: no pixel brighter than the page text.
    pub max_y: f64,
    /// T2: bounded adaptation load.
    pub max_mean: f64,
    pub white_y: f64,
    pub max_gain: f64,
    /// Toe-lightness OKLab of the page background and text.
    pub bg_lab: [f64; 3],
    pub text_lab: [f64; 3],
    /// v3: colourful pixels in text zones keep their lightness.
    pub keep_color: bool,
    /// v3: no channel of a kept colour above this linear level.
    pub max_channel: f64,
}

impl Context {
    pub fn new(settings: &Settings) -> Self {
        let s = *settings;
        let lum = |c: [f64; 3]| match s.lum_mode {
            LumMode::Y => luminance(c[0], c[1], c[2]),
            LumMode::Red => c[0],
        };
        let bg_lin = s.bg.linear();
        let text_lin = s.text.linear();
        let y_bg = lum(bg_lin);
        let y_text = lum(text_lin);
        let y_viewport = s
            .viewport_floor
            .max(y_bg * (1.0 - s.text_share) + y_text * s.text_share);
        let toe_lab = |c: [f64; 3]| {
            let [l, a, b] = linear_to_oklab(c[0], c[1], c[2]);
            [toe(l), a, b]
        };
        Context {
            settings: s,
            bg_lin,
            text_lin,
            y_bg,
            y_text,
            y_viewport,
            max_y: y_text,
            max_mean: s.k * y_viewport,
            white_y: srgb_to_linear(s.white),
            max_gain: srgb_to_linear(s.dark_max),
            bg_lab: toe_lab(bg_lin),
            text_lab: toe_lab(text_lin),
            keep_color: false,
            max_channel: f64::INFINITY,
        }
    }

    /// Glare luminance under `lum_mode`.
    #[inline]
    pub fn lum(&self, r: f64, g: f64, b: f64) -> f64 {
        match self.settings.lum_mode {
            LumMode::Y => luminance(r, g, b),
            LumMode::Red => r,
        }
    }
}
