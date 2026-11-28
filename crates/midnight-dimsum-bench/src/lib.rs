//! Bindings for the browser bench (`bench/dimsum.js` wraps them) and the
//! JSON layer shared with the native corpus runner (`src/bin/corpus.rs`).
//!
//! Build: `make wasm` (cargo + wasm-bindgen --target web into bench/pkg/).

pub mod bench;

use midnight_dimsum::{Rgba, Scratch};
use wasm_bindgen::prelude::*;

/// One per worker; keeps its scratch between images.
#[wasm_bindgen]
pub struct Engine {
    scratch: Scratch,
}

/// Result of [`Engine::process_image`]: JSON plus the concatenated pixels
/// of every result, in the order of the ids.
#[wasm_bindgen]
pub struct Processed {
    json: String,
    pixels: Vec<u8>,
}

#[wasm_bindgen]
impl Processed {
    #[wasm_bindgen(getter)]
    pub fn json(&self) -> String {
        self.json.clone()
    }

    /// Moves the pixels out (a fresh `Uint8Array` in JS).
    #[wasm_bindgen(js_name = takePixels)]
    pub fn take_pixels(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pixels)
    }
}

#[wasm_bindgen]
impl Engine {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Engine {
        Engine {
            scratch: Scratch::new(),
        }
    }

    /// `settings` is the bench's settings object as JSON; `ids` is a
    /// comma-separated list of transform ids.
    #[wasm_bindgen(js_name = processImage)]
    pub fn process_image(
        &mut self,
        width: u32,
        height: u32,
        data: &[u8],
        settings: &str,
        ids: &str,
        area_frac: f64,
    ) -> Result<Processed, JsError> {
        let settings: serde_json::Value = serde_json::from_str(settings)?;
        let settings = bench::settings_from_json(&settings).map_err(|e| JsError::new(&e))?;
        let ids = bench::transforms_from_ids(ids).map_err(|e| JsError::new(&e))?;
        let img = Rgba::new(width, height, data).map_err(|e| JsError::new(&e.to_string()))?;
        let p = bench::process_image(img, &settings, &ids, area_frac, &mut self.scratch, &now);
        Ok(Processed {
            json: p.json.to_string(),
            pixels: p.pixels.concat(),
        })
    }
}

/// Themes, default settings, transform ids and classes, as JSON.
#[wasm_bindgen]
pub fn catalog() -> String {
    bench::catalog().to_string()
}

fn now() -> f64 {
    let perf = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("performance")).ok();
    perf.and_then(|p| {
        let f = js_sys::Reflect::get(&p, &JsValue::from_str("now")).ok()?;
        js_sys::Function::from(f).call0(&p).ok()?.as_f64()
    })
    .unwrap_or_else(js_sys::Date::now)
}
