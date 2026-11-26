// Planar float images. Transforms read a Planes and write RGBA bytes.

import { DECODE, encode8 } from "./color.js";

/**
 * @typedef {{width: number, height: number, data: Uint8ClampedArray}} Rgba
 * @typedef {{width: number, height: number, r: Float32Array, g: Float32Array,
 *            b: Float32Array, a: Float32Array}} Planes  linear light, alpha 0..1
 */

/** @param {Rgba} img @returns {Planes} */
export function decode(img) {
  const n = img.width * img.height;
  const r = new Float32Array(n);
  const g = new Float32Array(n);
  const b = new Float32Array(n);
  const a = new Float32Array(n);
  const d = img.data;
  for (let i = 0, j = 0; i < n; i++, j += 4) {
    r[i] = DECODE[d[j]];
    g[i] = DECODE[d[j + 1]];
    b[i] = DECODE[d[j + 2]];
    a[i] = d[j + 3] / 255;
  }
  return { width: img.width, height: img.height, r, g, b, a };
}

/** @param {Planes} p @returns {Rgba} */
export function encode(p) {
  const n = p.width * p.height;
  const data = new Uint8ClampedArray(n * 4);
  for (let i = 0, j = 0; i < n; i++, j += 4) {
    data[j] = encode8(p.r[i]);
    data[j + 1] = encode8(p.g[i]);
    data[j + 2] = encode8(p.b[i]);
    data[j + 3] = Math.round(p.a[i] * 255);
  }
  return { width: p.width, height: p.height, data };
}

export function emptyLike(p) {
  const n = p.width * p.height;
  return {
    width: p.width,
    height: p.height,
    r: new Float32Array(n),
    g: new Float32Array(n),
    b: new Float32Array(n),
    a: Float32Array.from(p.a),
  };
}

/** Composite over an opaque background colour (linear), as the page shows it. */
export function overBackground(p, bgLin) {
  const out = emptyLike(p);
  const n = p.width * p.height;
  for (let i = 0; i < n; i++) {
    const a = p.a[i];
    out.r[i] = p.r[i] * a + bgLin[0] * (1 - a);
    out.g[i] = p.g[i] * a + bgLin[1] * (1 - a);
    out.b[i] = p.b[i] * a + bgLin[2] * (1 - a);
    out.a[i] = 1;
  }
  return out;
}
