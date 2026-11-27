// One entry point for the bench (and later the extension): analyse an image,
// run transforms, score them.

import { makeContext } from "./context.js";
import { decode, encode } from "./image.js";
import { metrics } from "./metrics.js";
import { features, classifyV0, chromiumDecision, chromiumFeatures } from "./analyze.js";
import * as T from "./transforms.js";

export const TRANSFORMS = [
  { id: "none", name: "Original", kind: "baseline", fn: T.none },
  { id: "cssBrightness", name: "CSS brightness(.6)", kind: "baseline", fn: T.cssBrightness },
  { id: "cssInvertHue", name: "CSS invert+hue-rotate", kind: "baseline", fn: T.cssInvertHue },
  { id: "chromiumHsl", name: "Chromium HSL invert", kind: "baseline", fn: T.chromiumHsl },
  { id: "invertRange", name: "L_r invert to page", kind: "candidate", fn: T.invertRange },
  { id: "rolloff", name: "Highlight roll-off", kind: "candidate", fn: T.rolloff },
  { id: "matte", name: "Page matte", kind: "candidate", fn: T.matte },
  { id: "auto", name: "Auto (rules v0)", kind: "candidate", fn: null },
  { id: "night", name: "Night (algo v1)", kind: "candidate", fn: T.night },
  { id: "whites", name: "Dim whites (v2)", kind: "candidate", fn: T.whites },
  { id: "textInvert", name: "Invert text + dim (v3)", kind: "candidate", fn: T.textInvert },
  { id: "textInvertNoCap", name: "v3 without photo channel cap", kind: "candidate", fn: T.textInvertNoCap },
];

const byId = Object.fromEntries(TRANSFORMS.map((t) => [t.id, t]));

/**
 * @param {import("./image.js").Rgba} img
 * @param {object} settings  see context.js
 * @param {string[]} ids     transforms to run
 * @param {number} areaFrac  share of the viewport the image covers
 * @param {string} [refId]   the transform the user picked; each result gets
 *   `pickDist`, the mean absolute difference from it in 8-bit sRGB / 255
 */
export function processImage(img, settings, ids, areaFrac, refId) {
  const ctx = makeContext(settings);
  const p = decode(img);
  const cache = T.makeCache(p);
  const t0 = now();
  const feats = features(img, p, cache, ctx);
  const decision = classifyV0(feats, ctx);
  const chromium = chromiumDecision(chromiumFeatures(img));
  const analyseMs = now() - t0;

  const results = {};
  for (const id of ids) {
    const realId = id === "auto" ? decision.transform : id;
    const t1 = now();
    const out = byId[realId].fn(p, ctx, cache);
    const ms = now() - t1;
    results[id] = {
      rgba: encode(out),
      ms,
      cap: out.cap,
      gain: out.gain,
      note: out.note,
      via: id === "auto" ? realId : undefined,
      metrics: metrics(out, cache.lab, ctx, areaFrac),
    };
  }
  const ref = refId && results[refId];
  if (ref) {
    for (const r of Object.values(results)) r.metrics.pickDist = rgbDistance(r.rgba, ref.rgba);
  }
  return { features: feats, decision, chromium, analyseMs, results };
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

const now = () =>
  typeof performance !== "undefined" ? performance.now() : Date.now();
