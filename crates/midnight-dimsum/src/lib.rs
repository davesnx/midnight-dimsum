//! Darken bright images so they sit on a dark page.
//!
//! Up to 0.0.4 the algorithm was JavaScript (`src/` at commit 8b7a67b); this
//! crate started as an exact port of it.
//! Maths runs in f64 with f32 planes, like the JS did, which is why some
//! helpers mirror JS semantics (`js_round`, `to_fixed`).
//!
//! ```ignore
//! let mut scratch = midnight_dimsum::Scratch::new();          // once per thread, reused
//! let img = midnight_dimsum::Rgba::new(w, h, &pixels)?;
//! let mut job = midnight_dimsum::Job::new(img, &settings, &mut scratch);
//! let features = job.analyse();                    // optional
//! let outcome = job.dim(Transform::TextInvert, &mut out)?;
//! ```
//!
//! A [`Job`] decodes the image once and caches the OKLab planes and the page
//! mask, like the JS `makeCache`, so `analyse` and `dim` (and several
//! transforms on one image) share the work.

// The stage modules are public for the benchmark and the tests, not
// for hosts; their items may change without notice.
#[doc(hidden)]
pub mod analyze;
#[doc(hidden)]
pub mod color;
#[doc(hidden)]
pub mod context;
#[doc(hidden)]
pub mod contrast_invert;
#[doc(hidden)]
pub mod css_invert;
#[doc(hidden)]
pub mod edges;
#[doc(hidden)]
pub mod elevation;
#[doc(hidden)]
pub mod image;
#[doc(hidden)]
pub mod mask;
#[doc(hidden)]
pub mod metrics;
#[doc(hidden)]
pub mod pieces;
#[doc(hidden)]
pub mod scratch;
#[doc(hidden)]
pub mod smart;
#[doc(hidden)]
pub mod soft_white;
#[doc(hidden)]
pub mod surfaces;
#[doc(hidden)]
pub mod transforms;

pub use analyze::{ChromiumDecision, ChromiumReason, Class, Features};
pub use context::{Rgb8, Settings};
pub use image::Rgba;
pub use metrics::Metrics;
pub use scratch::Scratch;
pub use transforms::{Note, Transform};

use context::Context;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    InvalidBrightness,
    /// Width or height is zero, or `width * height * 4` overflows.
    BadDimensions {
        width: u32,
        height: u32,
    },
    /// A buffer is not `width * height * 4` bytes long.
    BadLength {
        what: &'static str,
        needed: usize,
        got: usize,
    },
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::InvalidBrightness => write!(f, "brightness must be between 0 and 1"),
            Error::BadDimensions { width, height } => write!(f, "bad dimensions {width}x{height}"),
            Error::BadLength { what, needed, got } => {
                write!(f, "{what} buffer must be {needed} bytes, got {got}")
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;

/// What [`Job::dim`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Luminance cap (roll-off) or white level (dim), when the transform has one.
    pub cap: Option<f64>,
    /// Linear gain of the photo part, when the transform dims.
    pub gain: Option<f64>,
    pub note: Option<Note>,
}

/// One image on one page. Decodes the image once and caches the OKLab
/// planes and the page mask (JS `makeCache`), so `analyse`
/// and several `dim` calls share the work.
pub struct Job<'a, 's> {
    img: Rgba<'a>,
    ctx: Context,
    s: &'s mut Scratch,
}

impl<'a, 's> Job<'a, 's> {
    /// Decodes `img` into `scratch`.
    pub fn new(img: Rgba<'a>, settings: &Settings, scratch: &'s mut Scratch) -> Self {
        image::decode(img, &mut scratch.input);
        scratch.lab_ready = false;
        scratch.region = None;
        scratch.inverted.clear();
        Job {
            img,
            ctx: Context::new(settings),
            s: scratch,
        }
    }

    fn ensure_lab(&mut self) {
        if !self.s.lab_ready {
            mask::lab_planes(&self.s.input, &mut self.s.lab);
            self.s.lab_ready = true;
        }
    }

    fn ensure_region(&mut self) {
        self.ensure_lab();
        if self.s.region.is_none() {
            let r = mask::page_region_fixed(
                self.img,
                &self.s.input,
                &self.s.lab,
                &mask::MaskOptions::default(),
            );
            self.s.region = Some(r);
        }
    }

    /// The image's features (`features`).
    pub fn analyse(&mut self) -> Features {
        self.ensure_region();
        let s = &*self.s;
        let region = s.region.as_ref().expect("region computed");
        analyze::features(self.img, &s.input, &s.lab, region, &self.ctx)
    }

    /// Chromium's verdict on the image as an icon (a baseline).
    pub fn chromium(&self) -> ChromiumDecision {
        analyze::chromium_decision(analyze::chromium_features(self.img).as_ref())
    }

    /// Runs `transform` and writes RGBA8 into `out` (`width * height * 4`
    /// bytes, may be the buffer the input was copied from).
    pub fn dim(&mut self, transform: Transform, out: &mut [u8]) -> Result<Outcome> {
        if !(0.0..=1.0).contains(&self.ctx.settings.brightness) {
            return Err(Error::InvalidBrightness);
        }
        let needed = self.img.data().len();
        if out.len() != needed {
            return Err(Error::BadLength {
                what: "output",
                needed,
                got: out.len(),
            });
        }
        if transform.needs_mask() {
            self.ensure_region();
        } else if transform.needs_lab() {
            self.ensure_lab();
        }
        let s = &*self.s;
        let cache = s.lab_ready.then_some(transforms::Cache {
            img: self.img,
            lab: &s.lab,
            region: s.region.as_ref(),
            inverted: &s.inverted,
        });
        let o = transforms::run(transform, &s.input, &self.ctx, cache);
        image::encode(&o.planes, out);
        self.s.out = o.planes;
        Ok(Outcome {
            cap: o.cap,
            gain: o.gain,
            note: o.note,
        })
    }

    /// Scores the last [`Job::dim`] output as shown on the page;
    /// `area_frac` is the share of the viewport the image covers.
    pub fn metrics(&mut self, area_frac: f64) -> metrics::Metrics {
        self.ensure_lab();
        metrics::metrics(&self.s.out, &self.s.lab, &self.ctx, area_frac)
    }
}
