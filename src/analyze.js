// Image features and classifiers.
//
// - chromiumFeatures / chromiumDecision: a faithful port of Blink's
//   DarkModeImageClassifier (dark_mode_image_classifier.cc and the tfNative
//   net in darkmode/darkmode_classifier.cc, Chromium main 2026-11-26), used as
//   a baseline: "would Chrome invert this if it were an icon?".
// - features: everything the bench exports to corpus/dataset.json (Chromium's,
//   Athitsos 1997's, ours).
// - classifyV0: hand-written rules that pick one transform per image, kept as
//   the `auto` baseline. The algorithm (v1-v3) decides per pixel instead.

import { quantile } from "./color.js";


const isGray = (r, g, b) => Math.abs(r - g) + Math.abs(g - b) <= 8;
const isLight = (r, g, b) =>
  Math.floor((r * 299 + g * 587 + b * 114) / 1000) >= 96;
const chroma8 = (r, g, b) => Math.max(r, g, b) - Math.min(r, g, b);

/** @param {import("./image.js").Rgba} img */
export function chromiumFeatures(img) {
  const { width: w, height: h, data } = img;
  const numSampled = Math.min(1000, w * h);
  const bx = Math.min(10, w);
  const by = Math.min(10, h);
  const perBlock = Math.floor(numSampled / (bx * by));
  const gridX = Array.from({ length: bx + 1 }, (_, i) =>
    Math.round((w / bx) * i),
  );
  const gridY = Array.from({ length: by + 1 }, (_, i) =>
    Math.round((h / by) * i),
  );
  const samples = [];
  let transparent = 0;
  let opaque = 0;
  let foregroundBlocks = 0;
  for (let y = 0; y < by; y++) {
    for (let x = 0; x < bx; x++) {
      const x0 = gridX[x];
      const y0 = gridY[y];
      const bw = gridX[x + 1] - x0;
      const bh = gridY[y + 1] - y0;
      const cx = Math.ceil(bw / Math.sqrt(perBlock));
      const cy = Math.ceil(bh / Math.sqrt(perBlock));
      for (let yy = y0; yy < y0 + bh; yy += cy) {
        for (let xx = x0; xx < x0 + bw; xx += cx) {
          const j = (yy * w + xx) * 4;
          if (data[j + 3] < 128) transparent++;
          else {
            samples.push([data[j], data[j + 1], data[j + 2]]);
            opaque++;
          }
        }
      }
      // Blink compares the cumulative opaque count, not the block's own
      // count (as of 2026-11-26); kept as is to reproduce Chrome.
      if (opaque > 0.2 * perBlock) foregroundBlocks++;
    }
  }
  if (samples.length === 0) return null;
  let color = 0;
  let light = 0;
  let saturated = 0;
  let chromatic = 0;
  for (const [r, g, b] of samples) {
    if (!isGray(r, g, b)) color++;
    if (isLight(r, g, b)) light++;
    const c = chroma8(r, g, b);
    if (c >= 80) saturated++;
    if (c >= 20) chromatic++;
  }
  const n = samples.length;
  const isColorful = color > Math.floor(n / 100);
  const buckets = new Set();
  for (const [r, g, b] of samples) {
    buckets.add(
      isColorful
        ? ((r >> 4) << 8) + ((g >> 4) << 4) + (b >> 4)
        : Math.floor(Math.floor((r * 5 + g * 3 + b * 2) / 10) / 16),
    );
  }
  return {
    isColorful,
    colorBucketsRatio: buckets.size / (isColorful ? 4096 : 16),
    transparencyRatio: transparent / (transparent + opaque),
    backgroundRatio: 1 - foregroundBlocks / (bx * by),
    highLuminanceRatio: light / n,
    saturatedPixelRatio: saturated / n,
    chromaticPixelRatio: chromatic / n,
  };
}

// tfNative 4 -> 10 (ReLU) -> 1, weights decoded from darkmode_classifier.cc.
// W0 is row-major [input][hidden].
const W0 = [
  -0.539593, 1.095908, -0.175971, -0.428507, -0.217121, 1.401299, -0.585555,
  -0.706147, -0.062065, -0.543784, -0.649716, 1.060191, -0.726291, -0.488242,
  -0.526391, 1.010223, -1.041159, 0.061669, -0.367478, 0.520635, -0.078939,
  -0.191113, 1.134977, 0.027764, 0.974988, -0.553959, 0.412126, -1.267925,
  -0.083337, 0.24012, -0.163682, -0.348991, 1.137619, -0.329186, 1.394477,
  -0.413183, 1.420348, 1.330586, -0.432479, -0.413681,
];
const B0 = [
  0.0, 0.206462, 0.407729, 0.0, 0.376653, 0.177642, 0.768145, 0.412089, 0.0,
  0.011955,
];
const W1 = [
  0.722932, -1.520689, 1.488266, 0.162201, 1.297657, -1.43585, 1.645307,
  1.824144, -0.72892, 0.133228,
];
const B1 = -0.421466;

export function chromiumNet(input) {
  let out = B1;
  for (let o = 0; o < 10; o++) {
    let v = B0[o];
    for (let i = 0; i < 4; i++) v += input[i] * W0[i * 10 + o];
    out += Math.max(0, v) * W1[o];
  }
  return out;
}

/** @returns {{invert: boolean, why: string}} */
export function chromiumDecision(f) {
  if (!f) return { invert: false, why: "no samples" };
  const low = f.isColorful ? 0.015137 : 0.8125;
  const high = f.isColorful ? 0.025635 : 1;
  const fewColors = f.isColorful && f.colorBucketsRatio < high;
  if (f.transparencyRatio > 0.4 && f.highLuminanceRatio > 0.5)
    return { invert: false, why: "light glyph on transparency" };
  if (fewColors && f.saturatedPixelRatio > 0.3)
    return { invert: false, why: "saturated palette" };
  if (fewColors && f.highLuminanceRatio > 0.5 && f.saturatedPixelRatio > 0.1)
    return { invert: false, why: "light field + saturated accent" };
  if (fewColors && f.chromaticPixelRatio > 0.5)
    return { invert: false, why: "chromatic palette" };
  if (f.colorBucketsRatio < low) return { invert: true, why: "few colours" };
  if (f.colorBucketsRatio > high) return { invert: false, why: "photo-like" };
  const net = chromiumNet([
    f.isColorful ? 1 : 0,
    f.colorBucketsRatio,
    f.transparencyRatio,
    f.backgroundRatio,
  ]);
  return { invert: net > 0, why: `net ${net.toFixed(2)}` };
}


/**
 * @param {import("./image.js").Rgba} img
 * @param {import("./image.js").Planes} p
 * @param {ReturnType<import("./transforms.js").makeCache>} cache
 * @param {ReturnType<import("./context.js").makeContext>} ctx
 */
export function features(img, p, cache, ctx) {
  const { width: w, height: h, data } = img;
  const n = w * h;
  const chromium = chromiumFeatures(img);
  const region = cache.region();
  const { L, A, B } = cache.lab;

  // Luminance as shown on the page (composited over the background).
  const Y = new Float32Array(n);
  let sumY = 0;
  let aboveText = 0;
  let dark = 0;
  let sumC = 0;
  for (let i = 0; i < n; i++) {
    const a = p.a[i];
    const y = a * ctx.lum(p.r[i], p.g[i], p.b[i]) + (1 - a) * ctx.yBg;
    Y[i] = y;
    sumY += y;
    if (y > ctx.yText) aboveText++;
    if (a > 0.5 && L[i] < 0.25) dark++;
    sumC += Math.hypot(A[i], B[i]);
  }

  // Athitsos et al. 1997: prevalent colour and farthest-neighbour edges.
  const counts = new Uint32Array(1 << 15);
  let distinct = 0;
  let maxCount = 0;
  let sharp = 0;
  let nonzero = 0;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const j = (y * w + x) * 4;
      const key = ((data[j] >> 3) << 10) | ((data[j + 1] >> 3) << 5) | (data[j + 2] >> 3);
      const c = ++counts[key];
      if (c === 1) distinct++;
      if (c > maxCount) maxCount = c;
      let d = 0;
      const nb = (k) => {
        const v =
          Math.abs(data[j] - data[k]) +
          Math.abs(data[j + 1] - data[k + 1]) +
          Math.abs(data[j + 2] - data[k + 2]);
        if (v > d) d = v;
      };
      if (x + 1 < w) nb(j + 4);
      if (y + 1 < h) nb(j + 4 * w);
      if (d > 0) nonzero++;
      if (d >= 264) sharp++;
    }
  }

  return {
    width: w,
    height: h,
    aspect: w / h,
    ...prefix("cr_", chromium || {}),
    cr_invert: chromiumDecision(chromium).invert ? 1 : 0,
    prevalentColor: maxCount / n,
    distinctColors15: distinct / n,
    sharpEdgeFrac: nonzero ? sharp / nonzero : 0,
    flatFrac: 1 - nonzero / n,
    meanChroma: sumC / n,
    meanY: sumY / n,
    p99Y: quantile(Y, 0.99),
    aboveTextFrac: aboveText / n,
    darkFrac: dark / n,
    edgeLightFrac: region.edgeFrac,
    pageFrac: region.closedFrac,
    paperShare: region.paperShare,
    inkFrac: region.inkFrac,
    isPage: region.isPage ? 1 : 0,
    borderLightFrac: region.borderLightFrac,
  };
}

const prefix = (pre, obj) =>
  Object.fromEntries(
    Object.entries(obj).map(([k, v]) => [pre + k, typeof v === "boolean" ? +v : v]),
  );


export const CLASSES = [
  "text", // screenshot, document, tweet, code, diagram on white
  "chart", // chart, map, infographic
  "mixed", // meme with caption bar, photo inside a white card
  "photo",
  "graphic", // logo, sticker, illustration with meaningful colours
  "transparent", // glyph or logo on transparency
  "dark", // already dark, leave alone
  "other",
];

/** Pick a transform from features. @returns {{label: string, transform: string, why: string}} */
export function classifyV0(f, ctx) {
  // Already dark on average: never invert it (a dark-mode screenshot would
  // turn white); at most pull bright text down to the page's text level.
  if (f.meanY <= ctx.maxMean)
    return f.p99Y <= ctx.maxY * 1.02
      ? { label: "dark", transform: "none", why: "meets T1 and T2" }
      : { label: "dark", transform: "rolloff", why: "meets T2, highlights above text" };
  if (f.cr_transparencyRatio > 0.4)
    return f.cr_highLuminanceRatio > 0.5
      ? { label: "transparent", transform: "rolloff", why: "light on transparency" }
      : { label: "transparent", transform: "invertRange", why: "dark on transparency" };
  if (f.pageFrac >= 0.85)
    return { label: "text", transform: "matte", why: `page ${pct(f.pageFrac)}` };
  if (f.pageFrac >= 0.15)
    return { label: "mixed", transform: "matte", why: `page ${pct(f.pageFrac)}` };
  const cr = chromiumDecision(
    Object.fromEntries(
      Object.entries(f)
        .filter(([k]) => k.startsWith("cr_"))
        .map(([k, v]) => [k.slice(3), k === "cr_isColorful" ? !!v : v]),
    ),
  );
  if (cr.invert)
    return { label: "graphic", transform: "invertRange", why: `chromium: ${cr.why}` };
  return { label: f.cr_isColorful && f.cr_colorBucketsRatio < 0.025635 ? "graphic" : "photo",
    transform: "rolloff", why: `chromium: ${cr.why}` };
}

const pct = (x) => `${Math.round(x * 100)}%`;
