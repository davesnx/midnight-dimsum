//! wasm bindings for the `midnight-dimsum` JS package.
//!
//! Unlike `midnight-dimsum-bench` (the bench: JSON in and out, every transform,
//! metrics), this is the small API a host needs: set the page, set a few
//! settings, process RGBA8 in place. `packages/midnight-dimsum/` wraps it.

use midnight_dimsum::{Note, Rgb8, Rgba, Scratch, Settings, THEMES, Transform};
use wasm_bindgen::prelude::*;

/// One per thread or worker. Keeps its scratch buffers between images.
#[wasm_bindgen]
pub struct Engine {
    scratch: Scratch,
    settings: Settings,
    input: Vec<u8>,
}

/// What [`Engine::process`] did to one image.
#[wasm_bindgen]
pub struct Info {
    applied: &'static str,
    gain: Option<f64>,
    text_zone: Option<f64>,
    light_share: Option<f64>,
    level: Option<f64>,
}

#[wasm_bindgen]
impl Info {
    /// Transform id actually applied (differs from the request only for "auto").
    #[wasm_bindgen(getter)]
    pub fn applied(&self) -> String {
        self.applied.to_string()
    }
    /// Linear gain applied to the photo part, if any.
    #[wasm_bindgen(getter)]
    pub fn gain(&self) -> Option<f64> {
        self.gain
    }
    /// Share of the image inverted as a text zone (textInvert), if it is a page.
    #[wasm_bindgen(getter, js_name = textZone)]
    pub fn text_zone(&self) -> Option<f64> {
        self.text_zone
    }
    /// Share of light pixels (textInvert).
    #[wasm_bindgen(getter, js_name = lightShare)]
    pub fn light_share(&self) -> Option<f64> {
        self.light_share
    }
    /// White level used, as a CSS brightness() factor (textInvert).
    #[wasm_bindgen(getter)]
    pub fn level(&self) -> Option<f64> {
        self.level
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
    pub fn set_page(&mut self, bg: &str, text: &str) -> Result<(), JsError> {
        self.settings.bg = parse_hex(bg)?;
        self.settings.text = parse_hex(text)?;
        Ok(())
    }

    /// One of the built-in themes ("x-lights-out", "x-dim", "reddit", "hn-dark", "shiori").
    #[wasm_bindgen(js_name = setTheme)]
    pub fn set_theme(&mut self, id: &str) -> Result<(), JsError> {
        let t = THEMES
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| JsError::new(&format!("unknown theme {id:?}")))?;
        self.settings.bg = t.bg;
        self.settings.text = t.text;
        Ok(())
    }

    /// Where a photo's highlights land, as CSS brightness() of white (default 0.6).
    #[wasm_bindgen(js_name = setWhite)]
    pub fn set_white(&mut self, v: f64) {
        self.settings.white = v;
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
        self.settings.lum_mode = if on {
            midnight_dimsum::LumMode::Red
        } else {
            midnight_dimsum::LumMode::Y
        };
    }

    /// Transforms `data` (RGBA8, `width * height * 4` bytes) in place.
    /// `transform` is a transform id; "textInvert" is the algorithm.
    pub fn process(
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
        let mut job = midnight_dimsum::Job::new(img, &self.settings, &mut self.scratch);
        let o = job
            .process(t, data)
            .map_err(|e| JsError::new(&e.to_string()))?;
        let (text_zone, light_share, level) = match o.note {
            Some(Note::TextInvert {
                text_zone,
                light_share,
                level,
                ..
            }) => (text_zone, Some(light_share), Some(level)),
            _ => (None, None, None),
        };
        Ok(Info {
            applied: o.applied.id(),
            gain: o.gain,
            text_zone,
            light_share,
            level,
        })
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
