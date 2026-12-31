//! wasm bindings for the `midnight-dimsum` JS package.
//!
//! Unlike `midnight-dimsum-bench` (the bench: JSON in and out, every transform,
//! metrics), this is the small API a host needs: set the page, set a few
//! settings, process RGBA8 in place. `packages/midnight-dimsum/` wraps it.

use midnight_dimsum::{Job, Rgb8, Rgba, Scratch, Settings, Transform};
use wasm_bindgen::prelude::*;

#[cfg(feature = "image")]
#[wasm_bindgen(getter_with_clone)]
pub struct ImageFailure {
    pub tag: String,
    pub message: String,
}

/// One per thread or worker. Keeps its scratch buffers between images.
#[wasm_bindgen]
pub struct Engine {
    scratch: Scratch,
    settings: Settings,
    input: Vec<u8>,
}

/// What [`Engine::dim`] did to one image.
#[wasm_bindgen]
pub struct Info(midnight_dimsum::Info);

#[wasm_bindgen]
impl Info {
    /// Linear gain applied to the photo part, if any.
    #[wasm_bindgen(getter)]
    pub fn gain(&self) -> Option<f64> {
        self.0.gain
    }
    /// Share of the image inverted as a text zone (textInvert), if it is a page.
    #[wasm_bindgen(getter, js_name = textZone)]
    pub fn text_zone(&self) -> Option<f64> {
        self.0.text_zone
    }
    /// Share of light pixels (textInvert).
    #[wasm_bindgen(getter, js_name = lightShare)]
    pub fn light_share(&self) -> Option<f64> {
        self.0.light_share
    }
    /// White level used, as a CSS brightness() factor (textInvert).
    #[wasm_bindgen(getter)]
    pub fn level(&self) -> Option<f64> {
        self.0.level
    }
}

#[wasm_bindgen]
impl Engine {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Engine {
        Engine {
            scratch: Scratch::new(),
            settings: Settings::default(),
            input: Vec::new(),
        }
    }

    /// Page colours as "#rrggbb".
    #[wasm_bindgen(js_name = setPage)]
    pub fn set_page(&mut self, background: &str, text: &str) -> Result<(), JsError> {
        self.settings.background = parse_hex(background)?;
        self.settings.text = parse_hex(text)?;
        Ok(())
    }

    /// Where a photo's highlights land, as CSS brightness() of white (default 0.6).
    #[wasm_bindgen(js_name = setBrightness)]
    pub fn set_brightness(&mut self, v: f64) {
        self.settings.brightness = v;
    }

    /// White level for an image that is (almost) all light (default 0.4).
    #[wasm_bindgen(js_name = setWhiteMostly)]
    pub fn set_white_mostly(&mut self, v: f64) {
        self.settings.white_mostly = v;
    }

    /// The least a dark photo is dimmed, as CSS brightness() (default 0.8).
    #[wasm_bindgen(js_name = setDarkMax)]
    pub fn set_dark_max(&mut self, v: f64) {
        self.settings.dark_max = v;
    }

    /// Measure glare on the red channel (an OS red filter is on).
    #[wasm_bindgen(js_name = setRedFilter)]
    pub fn set_red_filter(&mut self, on: bool) {
        self.settings.red_filter = on;
    }

    #[cfg(feature = "image")]
    pub fn image(&self, bytes: &[u8]) -> Result<Vec<u8>, JsValue> {
        use midnight_dimsum::Error;
        midnight_dimsum::image(bytes, &self.settings).map_err(|e| {
            let tag = match e {
                Error::UnsupportedFormat => "UnsupportedFormat",
                Error::Decode(_) => "DecodeError",
                Error::Encode(_) => "EncodeError",
                Error::ImageTooLarge => "ImageTooLarge",
                _ => return JsError::new(&e.to_string()).into(),
            };
            ImageFailure {
                tag: tag.into(),
                message: e.to_string(),
            }
            .into()
        })
    }

    /// Transforms `data` (RGBA8, `width * height * 4` bytes) in place.
    /// `transform` is a transform id. The package runs "textInvert", the
    /// extension "latest", the newest version.
    pub fn dim(
        &mut self,
        width: u32,
        height: u32,
        data: &mut [u8],
        transform: &str,
    ) -> Result<Info, JsError> {
        let t = Transform::from_id(transform)
            .ok_or_else(|| JsError::new(&format!("unknown transform {transform:?}")))?;
        self.input.clear();
        self.input.extend_from_slice(data);
        let img =
            Rgba::new(width, height, &self.input).map_err(|e| JsError::new(&e.to_string()))?;
        let mut job = Job::new(img, &self.settings, &mut self.scratch);
        let o = job.dim(t, data).map_err(|e| JsError::new(&e.to_string()))?;
        Ok(Info(o.into()))
    }
}

fn parse_hex(hex: &str) -> Result<Rgb8, JsError> {
    let h = hex.strip_prefix('#').unwrap_or(hex);
    let bad = || JsError::new(&format!("bad colour {hex:?}, expected #rrggbb"));
    if h.len() != 6 || !h.is_ascii() {
        return Err(bad());
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).map_err(|_| bad());
    Ok(Rgb8([c(0)?, c(2)?, c(4)?]))
}
