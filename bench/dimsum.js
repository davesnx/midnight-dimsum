// The algorithm, as wasm (crates/midnight-dimsum-bench, built by `make wasm` into
// bench/pkg/). Same exports as the old src/ modules the bench used.

import init, { Engine, catalog } from "./pkg/midnight_dimsum_bench.js";

await init();

const cat = JSON.parse(catalog());
/** Dark themes of the apps we care about: id -> {name, bg, text}. */
export const THEMES = cat.themes;
export const DEFAULT_SETTINGS = cat.defaultSettings;
/** [{id, name, kind}] in display order. */
export const TRANSFORMS = cat.transforms;
export const CLASSES = cat.classes;

const engine = new Engine();

/**
 * Analyse an image, run transforms, score them.
 * @param {{width: number, height: number, data: Uint8ClampedArray}} img
 * @param {object} settings  bench settings (see DEFAULT_SETTINGS)
 * @param {string[]} ids     transforms to run
 * @param {number} areaFrac  share of the viewport the image covers
 * @param {string} [refId]   the transform the user picked; each result gets
 *   `pickDist`, the mean absolute difference from it in 8-bit sRGB / 255
 */
export function processImage(img, settings, ids, areaFrac, refId) {
  const { width, height } = img;
  const p = engine.processImage(width, height, img.data, JSON.stringify(settings), ids.join(","), areaFrac);
  const r = JSON.parse(p.json);
  const pixels = p.takePixels();
  p.free();
  const size = width * height * 4;
  ids.forEach((id, k) => {
    const data = new Uint8ClampedArray(pixels.buffer.slice(k * size, (k + 1) * size));
    r.results[id].rgba = { width, height, data };
  });
  const ref = refId && r.results[refId];
  if (ref) {
    for (const res of Object.values(r.results)) res.metrics.pickDist = rgbDistance(res.rgba, ref.rgba);
  }
  return r;
}

function rgbDistance(a, b) {
  let s = 0;
  let n = 0;
  for (let i = 0; i < a.data.length; i += 4) {
    s +=
      Math.abs(a.data[i] - b.data[i]) +
      Math.abs(a.data[i + 1] - b.data[i + 1]) +
      Math.abs(a.data[i + 2] - b.data[i + 2]);
    n += 3;
  }
  return s / n / 255;
}
