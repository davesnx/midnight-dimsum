// Shared by node.js and browser.js: wraps the wasm Engine (crates/wiod-js).
import initWasm, { Engine } from "./wasm/wiod_js.js";

export const version = "0.1.0";

/** Transform ids. "textInvert" is the algorithm; the rest are for comparison. */
export const TRANSFORMS = [
  "textInvert", "textInvertNoCap", "whites", "night", "auto", "matte", "rolloff",
  "invertRange", "chromiumHsl", "cssInvertHue", "cssBrightness", "none",
];

/** Built-in page themes: id -> { bg, text }. */
export const THEMES = {
  "x-lights-out": { bg: "#000000", text: "#e7e9ea" },
  "x-dim": { bg: "#15202b", text: "#f7f9f9" },
  reddit: { bg: "#0e1113", text: "#d7dadc" },
  "hn-dark": { bg: "#181a1b", text: "#d8d4cf" },
  shiori: { bg: "#0a0a0a", text: "#ededed" },
};

let ready;

/** @param {() => Promise<BufferSource | Response | URL>} source */
export function makeInit(source) {
  return (wasm) => (ready ??= (async () => {
    await initWasm({ module_or_path: wasm ?? (await source()) });
  })());
}

function bytesOf(data) {
  if (data instanceof Uint8Array) return data;
  if (data instanceof Uint8ClampedArray || ArrayBuffer.isView(data))
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  throw new TypeError("data must be a Uint8Array or Uint8ClampedArray of RGBA8 pixels");
}

function configure(engine, o) {
  if (o.theme) engine.setTheme(o.theme);
  if (o.bg || o.text) engine.setPage(o.bg ?? "#000000", o.text ?? "#e7e9ea");
  if (o.white !== undefined) engine.setWhite(o.white);
  if (o.whiteMostly !== undefined) engine.setWhiteMostly(o.whiteMostly);
  if (o.darkMax !== undefined) engine.setDarkMax(o.darkMax);
  if (o.redFilter !== undefined) engine.setRedFilter(o.redFilter);
}

function infoOf(i) {
  const out = { applied: i.applied, gain: i.gain, textZone: i.textZone, lightShare: i.lightShare, level: i.level };
  i.free();
  return out;
}

/**
 * Reusable processor; keeps its buffers between images. Call init() first.
 */
export class Dimmer {
  #engine;
  #options;
  constructor(options = {}) {
    if (!ready) throw new Error("midnight-dimsum: await init() before creating a Dimmer");
    this.#engine = new Engine();
    this.#options = { transform: "textInvert", ...options };
    configure(this.#engine, this.#options);
  }

  /** Dims `image.data` in place and returns what was done. */
  processInPlace(image) {
    const { width, height } = image;
    return infoOf(this.#engine.process(width, height, bytesOf(image.data), this.#options.transform));
  }

  /** Returns a new image; the input is left unchanged. */
  process(image) {
    const data = new Uint8ClampedArray(image.data);
    const info = this.processInPlace({ width: image.width, height: image.height, data });
    return { width: image.width, height: image.height, data, info };
  }

  free() {
    this.#engine.free();
  }
}

/** One-off: returns a dimmed copy of `image` ({ width, height, data }). */
export function dim(image, options) {
  const d = new Dimmer(options);
  try {
    return d.process(image);
  } finally {
    d.free();
  }
}
