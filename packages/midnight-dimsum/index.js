// Node only. Loads the wasm (crates/midnight-dimsum-js) synchronously at import time, so
// there is no init step; one engine is reused by every call.
import { readFileSync } from "node:fs";
import { initSync, Engine } from "./wasm/midnight_dimsum_js.js";

initSync({ module: readFileSync(new URL("./wasm/midnight_dimsum_js_bg.wasm", import.meta.url)) });

export const version = "0.1.0";

/** Built-in page themes: id -> { bg, text }. */
export const THEMES = {
  "x-lights-out": { bg: "#000000", text: "#e7e9ea" },
  "x-dim": { bg: "#15202b", text: "#f7f9f9" },
  reddit: { bg: "#0e1113", text: "#d7dadc" },
  "hn-dark": { bg: "#181a1b", text: "#d8d4cf" },
  shiori: { bg: "#0a0a0a", text: "#ededed" },
};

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
  const page = options.theme ? THEMES[options.theme] : options;
  if (options.theme && !page) throw new Error(`unknown theme ${JSON.stringify(options.theme)}`);
  engine.setPage(page.bg ?? "#000000", page.text ?? "#e7e9ea");
  engine.setRedFilter(!!options.redFilter);
  const data = options.inPlace ? bytesOf(image.data) : new Uint8Array(bytesOf(image.data));
  const i = engine.process(width, height, data, options._transform ?? "textInvert");
  const info = { textZone: i.textZone, lightShare: i.lightShare, level: i.level, gain: i.gain };
  i.free();
  return { width, height, data, info };
}
