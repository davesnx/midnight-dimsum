// Node only. Loads the wasm (crates/midnight-dimsum-js) synchronously at import time, so
// there is no init step; one engine is reused by every call.
import { readFileSync } from "node:fs";
import { initSync, Engine } from "./wasm/midnight_dimsum_js.js";

initSync({ module: readFileSync(new URL("./wasm/midnight_dimsum_js_bg.wasm", import.meta.url)) });

export const version = "0.0.4";

const engine = new Engine();

function bytesOf(data) {
  if (data instanceof Uint8Array) return data;
  if (data instanceof Uint8ClampedArray || ArrayBuffer.isView(data))
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  throw new TypeError("data must be a Uint8Array, Uint8ClampedArray or Buffer of RGBA8 pixels");
}

/**
 * Dims an RGBA8 image for a dark page. Returns a new image unless
 * `options.inPlace`, which overwrites `image.data` (no copy).
 */
export function dim(image, options = {}) {
  const { width, height } = image;
  const { brightness = 0.6 } = options;
  if (!Number.isFinite(brightness)) throw new TypeError("brightness must be a finite number");
  engine.setBrightness(brightness);
  engine.setPage(options.background ?? "#000000", options.text ?? "#e7e9ea");
  const data = options.inPlace ? bytesOf(image.data) : new Uint8Array(bytesOf(image.data));
  const i = engine.dim(width, height, data, options._transform ?? "textInvert");
  const info = { textZone: i.textZone, lightShare: i.lightShare, level: i.level, gain: i.gain };
  i.free();
  return { width, height, data, info };
}
