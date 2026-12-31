//! Darken bright images so they sit on a dark page.
//!
//! Up to 0.0.4 the algorithm was JavaScript (`src/` at commit 8b7a67b); this
//! crate started as an exact port of it.
//! Maths runs in f64 with f32 planes, like the JS did, which is why some
//! helpers mirror JS semantics (`js_round`, `to_fixed`).
//!
//! ```
//! use midnight_dimsum::{pixels, Settings};
//! let data = vec![255; 64 * 64 * 4];
//! let output = pixels(&data, 64, 64, &Settings::default())?;
//! assert!(output.data[0] < data[0]);
//! # Ok::<(), midnight_dimsum::Error>(())
//! ```
//!
//! A [`Job`] decodes the image once and caches the OKLab planes and the page
//! mask, like the JS `makeCache`, so `analyse` and `dim` (and several
//! transforms on one image) share the work.

// The stage modules are public for the benchmark and the tests, not
// for hosts; their items may change without notice.
#[doc(hidden)]
pub mod analyze;
mod bits;
#[doc(hidden)]
pub mod color;
#[doc(hidden)]
pub mod context;
#[doc(hidden)]
pub mod contrast_invert;
#[doc(hidden)]
pub mod css_invert;
mod direct;
#[doc(hidden)]
pub mod edges;
#[doc(hidden)]
pub mod elevation;
#[doc(hidden)]
pub mod image;
#[doc(hidden)]
pub mod mask;
mod matte;
#[doc(hidden)]
pub mod metrics;
mod page;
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
mod threads;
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
    #[cfg(feature = "image")]
    UnsupportedFormat,
    #[cfg(feature = "image")]
    Decode(String),
    #[cfg(feature = "image")]
    Encode(String),
    #[cfg(feature = "image")]
    ImageTooLarge,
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
            #[cfg(feature = "image")]
            Error::UnsupportedFormat => f.write_str("expected PNG, JPEG or WebP"),
            #[cfg(feature = "image")]
            Error::Decode(message) | Error::Encode(message) => f.write_str(message),
            #[cfg(feature = "image")]
            Error::ImageTooLarge => f.write_str("image exceeds 16 MiB or 4194304 pixels"),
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

#[derive(Debug)]
pub struct ProcessedImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub info: Info,
}

#[derive(Debug, Default)]
pub struct Info {
    pub gain: Option<f64>,
    pub text_zone: Option<f64>,
    pub light_share: Option<f64>,
    pub level: Option<f64>,
}

impl From<Outcome> for Info {
    fn from(outcome: Outcome) -> Self {
        let mut info = Info {
            gain: outcome.gain,
            ..Info::default()
        };
        if let Some(Note::TextInvert {
            text_zone,
            light_share,
            level,
            ..
        }) = outcome.note
        {
            info.text_zone = text_zone;
            info.light_share = Some(light_share);
            info.level = Some(level);
        }
        info
    }
}

pub fn pixels(data: &[u8], width: u32, height: u32, settings: &Settings) -> Result<ProcessedImage> {
    let input = Rgba::new(width, height, data)?;
    let mut data = vec![0; data.len()];
    let info = Job::new(input, settings, &mut Scratch::new())
        .dim(Transform::TextInvert, &mut data)?
        .into();
    Ok(ProcessedImage {
        width,
        height,
        data,
        info,
    })
}

#[cfg(feature = "image")]
pub fn image(bytes: &[u8], settings: &Settings) -> Result<Vec<u8>> {
    use ::image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader};

    if bytes.len() > 16 * 1024 * 1024 {
        return Err(Error::ImageTooLarge);
    }
    let format = ::image::guess_format(bytes).map_err(|_| Error::UnsupportedFormat)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err(Error::UnsupportedFormat);
    }
    let reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let decode = |e: ::image::ImageError| Error::Decode(e.to_string());
    let mut decoder = reader.into_decoder().map_err(decode)?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 4_194_304 {
        return Err(Error::ImageTooLarge);
    }
    let orientation = decoder.orientation().map_err(decode)?;
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(decode)?;
    decoded.apply_orientation(orientation);
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    let output = pixels(&rgba, width, height, settings)?;
    let mut png = Vec::new();
    ::image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &output.data,
            width,
            height,
            ::image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| Error::Encode(e.to_string()))?;
    Ok(png)
}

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
    /// The transform whose planes [`Job::metrics`] still has to make.
    planes_due: Option<Transform>,
}

impl<'a, 's> Job<'a, 's> {
    /// Drops what `scratch` holds of the previous image; `img` is decoded
    /// when a stage first needs it.
    pub fn new(img: Rgba<'a>, settings: &Settings, scratch: &'s mut Scratch) -> Self {
        scratch.input_ready = false;
        scratch.lab_ready = false;
        scratch.region = None;
        scratch.page = None;
        scratch.inverted.clear();
        Job {
            img,
            ctx: Context::new(settings),
            s: scratch,
            planes_due: None,
        }
    }

    fn ensure_input(&mut self) {
        if !self.s.input_ready {
            image::decode(self.img, &mut self.s.input);
            self.s.input_ready = true;
        }
    }

    fn ensure_lab(&mut self) {
        self.ensure_input();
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
        if transform == Transform::TextInvert {
            if let Some(outcome) = self.text_invert(out) {
                self.planes_due = Some(transform);
                return Ok(outcome);
            }
        }
        if let Some(t) = transform.treatment(&self.ctx) {
            return Ok(self.treat(transform, &t, out));
        }
        let o = self.run(transform);
        Ok(self.write(o, out))
    }

    fn write(&mut self, o: transforms::Output, out: &mut [u8]) -> Outcome {
        image::encode(&o.planes, out);
        self.s.out = o.planes;
        self.planes_due = None;
        Outcome {
            cap: o.cap,
            gain: o.gain,
            note: o.note,
        }
    }

    /// `v0010` to `v0013`, from bytes to bytes when no surface is inverted.
    fn treat(&mut self, transform: Transform, t: &pieces::Treatment, out: &mut [u8]) -> Outcome {
        let img = self.img;
        let (c, photo) = t.layer_one(img, || {
            let mut planes = image::Planes::default();
            image::decode(img, &mut planes);
            planes
        });
        if let Some(c) = c {
            self.ensure_lab();
            if let Some(o) = t.invert(&self.s.input, self.cache(), &c) {
                return self.write(o, out);
            }
        }
        let threads = threads::threads(img.pixels(), self.ctx.settings.max_threads);
        let dimmed = direct::photo(img, &t.ctx, threads, out);
        self.planes_due = Some(transform);
        Outcome {
            cap: Some(dimmed.white_y),
            gain: Some(dimmed.gain),
            note: Some(Note::Smart {
                surfaces: 0,
                inverted: 0.0,
                photo,
                light_share: dimmed.light_share,
                level: dimmed.level,
            }),
        }
    }

    /// `textInvert` from bytes to bytes, or `None` when only the planes give
    /// the result.
    fn text_invert(&mut self, out: &mut [u8]) -> Option<Outcome> {
        let threads = threads::threads(self.img.pixels(), self.ctx.settings.max_threads);
        let detect = || page::Page::of(self.img, &mask::MaskOptions::default(), threads);
        let page = self.s.page.get_or_insert_with(detect).as_ref();
        let dimmed = match page {
            Some(page) => matte::page(self.img, page, &self.ctx, threads, out)?,
            None => direct::photo(self.img, &self.ctx, threads, out),
        };
        Some(Outcome {
            cap: Some(dimmed.white_y),
            gain: Some(dimmed.gain),
            note: Some(Note::TextInvert {
                text_zone: page.map(|p| p.found.stats.closed_frac),
                light_share: dimmed.light_share,
                level: dimmed.level,
                channel_capped: Some(dimmed.capped),
            }),
        })
    }

    fn run(&mut self, transform: Transform) -> transforms::Output {
        if transform.needs_mask() {
            self.ensure_region();
        } else if transform.needs_lab() {
            self.ensure_lab();
        } else {
            self.ensure_input();
        }
        let cache = self.s.lab_ready.then(|| self.cache());
        transforms::run(transform, &self.s.input, &self.ctx, cache)
    }

    fn cache(&self) -> transforms::Cache<'_> {
        transforms::Cache {
            img: self.img,
            lab: &self.s.lab,
            region: self.s.region.as_ref(),
            inverted: &self.s.inverted,
        }
    }

    /// Scores the last [`Job::dim`] output as shown on the page;
    /// `area_frac` is the share of the viewport the image covers.
    pub fn metrics(&mut self, area_frac: f64) -> metrics::Metrics {
        if let Some(transform) = self.planes_due.take() {
            self.s.out = self.run(transform).planes;
        }
        self.ensure_lab();
        metrics::metrics(&self.s.out, &self.s.lab, &self.ctx, area_frac)
    }
}
