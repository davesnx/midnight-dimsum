//! Darken bright images so they sit on a dark page.
//!
//! Up to 0.1.0 the algorithm was JavaScript; this crate reproduces it
//! exactly (`make parity` checks the corpus against `src/` at tag 0.1.0).
//! Maths runs in f64 with f32 planes, like the JS did, which is why some
//! helpers mirror JS semantics (`js_round`, `to_fixed`).
//!
//! ```ignore
//! let mut scratch = midnight_dimsum::Scratch::new();          // once per thread, reused
//! let img = midnight_dimsum::Rgba::new(w, h, &pixels)?;
//! let mut job = midnight_dimsum::Job::new(img, &settings, &mut scratch);
//! let analysis = job.analyse();                    // optional
//! let outcome = job.process(Transform::TextInvert, &mut out)?;
//! ```
//!
//! A [`Job`] decodes the image once and caches the OKLab planes and the page
//! mask, like the JS `makeCache`, so `analyse` and `process` (and several
//! transforms on one image) share the work.

// The stage modules are public for the benchmark and the parity harness, not
// for hosts; their items may change without notice.
#[doc(hidden)]
pub mod analyze;
#[doc(hidden)]
pub mod color;
#[doc(hidden)]
pub mod context;
#[doc(hidden)]
pub mod image;
#[doc(hidden)]
pub mod mask;
#[doc(hidden)]
pub mod metrics;
#[doc(hidden)]
pub mod scratch;
#[doc(hidden)]
pub mod transforms;

pub use analyze::{Analysis, ChromiumDecision, ChromiumReason, Class, Decision, Features, Reason};
pub use context::{LumMode, Rgb8, Settings, THEMES, Theme};
pub use image::Rgba;
pub use metrics::Metrics;
pub use scratch::Scratch;
pub use transforms::{Note, Transform};

use context::Context;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Width or height is zero, or `width * height * 4` overflows.
    BadDimensions { width: u32, height: u32 },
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
            Error::BadDimensions { width, height } => write!(f, "bad dimensions {width}x{height}"),
            Error::BadLength { what, needed, got } => {
                write!(f, "{what} buffer must be {needed} bytes, got {got}")
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;

/// What [`Job::process`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The transform applied; differs from the one asked only for `Auto`.
    pub applied: Transform,
    /// Luminance cap (roll-off) or white level (dim), when the transform has one.
    pub cap: Option<f64>,
    /// Linear gain of the photo part, when the transform dims.
    pub gain: Option<f64>,
    pub note: Option<Note>,
}

/// One image on one page. Decodes the image once and caches the OKLab
/// planes, the page mask and the analysis (JS `makeCache`), so `analyse`
/// and several `process` calls share the work.
pub struct Job<'a, 's> {
    img: Rgba<'a>,
    ctx: Context,
    legacy: bool,
    s: &'s mut Scratch,
}

impl<'a, 's> Job<'a, 's> {
    /// Decodes `img` into `scratch`.
    pub fn new(img: Rgba<'a>, settings: &Settings, scratch: &'s mut Scratch) -> Self {
        image::decode(img, &mut scratch.input);
        scratch.lab_ready = false;
        scratch.region = None;
        scratch.inverted.clear();
        scratch.analysis = None;
        Job {
            img,
            ctx: Context::new(settings),
            legacy: settings.legacy_0_1_0,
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
            let options = mask::MaskOptions {
                mark_flat: if self.legacy { 2.0 } else { 0.5 },
                colour_vote: !self.legacy,
                border_min: if self.legacy { 0.0 } else { 0.1 },
                ..mask::MaskOptions::default()
            };
            let r = mask::page_region(&self.s.input, &self.s.lab, &options);
            self.s.region = Some(r);
        }
    }

    /// Features and the transform rules v0 would pick (`features` +
    /// `classifyV0`).
    pub fn analyse(&mut self) -> Analysis {
        if let Some(a) = self.s.analysis {
            return a;
        }
        self.ensure_region();
        let s = &*self.s;
        let region = s.region.as_ref().expect("region computed");
        let features = analyze::features(self.img, &s.input, &s.lab, region, &self.ctx);
        let a = Analysis {
            features,
            decision: analyze::classify_v0(&features, &self.ctx),
        };
        self.s.analysis = Some(a);
        a
    }

    /// Chromium's verdict on the image as an icon (a baseline).
    pub fn chromium(&self) -> ChromiumDecision {
        analyze::chromium_decision(analyze::chromium_features(self.img).as_ref())
    }

    /// Runs `transform` and writes RGBA8 into `out` (`width * height * 4`
    /// bytes, may be the buffer the input was copied from).
    pub fn process(&mut self, transform: Transform, out: &mut [u8]) -> Result<Outcome> {
        let needed = self.img.data().len();
        if out.len() != needed {
            return Err(Error::BadLength {
                what: "output",
                needed,
                got: out.len(),
            });
        }
        let applied = match transform {
            Transform::Auto => self.analyse().decision.transform,
            t => t,
        };
        if applied.needs_mask() {
            self.ensure_region();
        }
        let s = &*self.s;
        let cache = s.region.as_ref().map(|region| transforms::Cache {
            lab: &s.lab,
            region,
            inverted: &s.inverted,
        });
        let o = transforms::run(applied, &s.input, &self.ctx, cache);
        image::encode(&o.planes, out);
        self.s.out = o.planes;
        Ok(Outcome {
            applied,
            cap: o.cap,
            gain: o.gain,
            note: o.note,
        })
    }

    /// Scores the last [`Job::process`] output as shown on the page;
    /// `area_frac` is the share of the viewport the image covers.
    pub fn metrics(&mut self, area_frac: f64) -> metrics::Metrics {
        self.ensure_lab();
        metrics::metrics(&self.s.out, &self.s.lab, &self.ctx, area_frac)
    }
}
