// Image transforms. Each takes linear planes and a context (see context.js)
// and returns new linear planes; alpha is kept.
//
// Baselines reproduce what shipping software does; candidates are ours.

import {
  encode8,
  DECODE,
  oklabToLinearClipped,
  toe,
  toeInv,
  linearToSrgb,
  srgbToLinear,
  clamp01,
} from "./color.js";
import { emptyLike } from "./image.js";
import { labPlanes, pageRegion, dilate, erode } from "./mask.js";

/**
 * Shared per-image work, computed on first use.
 * @param {import("./image.js").Planes} p
 */
export function makeCache(p) {
  const c = {};
  return {
    get lab() {
      return (c.lab ??= labPlanes(p));
    },
    region(opts) {
      return (c.region ??= pageRegion(p, this.lab, opts));
    },
  };
}


/** No change. */
export function none(p) {
  return { ...p, r: p.r.slice(), g: p.g.slice(), b: p.b.slice() };
}

/** CSS `filter: brightness(f)`: multiplies encoded sRGB values. */
export function cssBrightness(p, _ctx, _cache, f = 0.6) {
  return mapEncoded(p, (r, g, b) => [r * f, g * f, b * f]);
}

/**
 * CSS `filter: invert(1) hue-rotate(180deg)`, the usual "smart invert" hack.
 * Filter functions operate on encoded sRGB (Filter Effects 1, §6).
 */
export function cssInvertHue(p) {
  return mapEncoded(p, (r, g, b) => {
    r = 1 - r;
    g = 1 - g;
    b = 1 - b;
    return [
      -0.574 * r + 1.43 * g + 0.144 * b,
      0.426 * r + 0.43 * g + 0.144 * b,
      0.426 * r + 1.43 * g - 0.856 * b,
    ];
  });
}

/**
 * Chromium Auto Dark Mode's image filter: Skia SkHighContrastFilter with
 * kInvertLightness, i.e. HSL lightness inversion on linear-light values.
 */
export function chromiumHsl(p) {
  const out = emptyLike(p);
  const n = p.width * p.height;
  for (let i = 0; i < n; i++) {
    const [r, g, b] = invertHslLightness(p.r[i], p.g[i], p.b[i]);
    out.r[i] = r;
    out.g[i] = g;
    out.b[i] = b;
  }
  return out;
}


/**
 * Invert toe lightness into the page's own range: paper white becomes the
 * page background, black ink becomes the page's text colour. Hue is kept;
 * chroma is reduced only where the colour leaves the sRGB gamut. The page's
 * own tint (e.g. X "dim" blue) is blended in so neutral pixels land exactly
 * on the page colours.
 */
export function invertRange(p, ctx, cache) {
  const out = emptyLike(p);
  const { L, A, B } = cache.lab;
  const [bgL, bgA, bgB] = ctx.bgLab;
  const [txL, txA, txB] = ctx.textLab;
  const n = p.width * p.height;
  for (let i = 0; i < n; i++) {
    const t = 1 - L[i]; // 0 = paper white, 1 = black ink
    let lr = bgL + t * (txL - bgL);
    let w = 0;
    if (ctx.keepColor) {
      // Colourful pixels keep their own lightness (capped at the text level):
      // inverting a mid-tone colour only makes it darker and muddier.
      const c = Math.hypot(A[i], B[i]);
      w = smoothstep((c - 0.03) / 0.07);
      lr = (1 - w) * lr + w * Math.min(L[i], txL);
    }
    const a = A[i] + (1 - t) * bgA + t * txA;
    const b = B[i] + (1 - t) * bgB + t * txB;
    let [r, g, bb] = oklabToLinearClipped(toeInv(clamp01(lr)), a, b);
    if (w > 0) {
      // No channel of a kept colour may be brighter than the inverted text:
      // a saturated red at the text's lightness still has a red channel ~3x
      // the text's, which is all that gets through a red screen filter, and
      // saturated colours look brighter than greys of equal luminance.
      const m = Math.max(r, g, bb);
      if (m > ctx.maxChannel) {
        const k = 1 - w * (1 - ctx.maxChannel / m);
        r *= k;
        g *= k;
        bb *= k;
      }
    }
    out.r[i] = r;
    out.g[i] = g;
    out.b[i] = bb;
  }
  return out;
}

/**
 * Global highlight roll-off on glare luminance, applied as a ratio so hue and
 * saturation are kept. Identity below a knee, then an exponential shoulder
 * that never exceeds the cap. The cap starts at T1 (the page's text
 * luminance) and is lowered until the composited mean meets T2.
 *
 * @param {object} [opt]
 * @param {Float32Array} [opt.weight] per-pixel share handled by this curve (matte)
 * @param {number} [opt.fixedSum] luminance sum already contributed by other pixels
 */
export function rolloff(p, ctx, _cache, opt = {}) {
  const n = p.width * p.height;
  const Y = new Float32Array(n);
  for (let i = 0; i < n; i++) Y[i] = ctx.lum(p.r[i], p.g[i], p.b[i]);
  const cap = rolloffCap(Y, p.a, ctx, opt);
  const f = curve(cap, ctx.settings.knee);
  const out = emptyLike(p);
  for (let i = 0; i < n; i++) {
    const y = Y[i];
    const s = y > 0 ? f(y) / y : 1;
    out.r[i] = p.r[i] * s;
    out.g[i] = p.g[i] * s;
    out.b[i] = p.b[i] * s;
  }
  out.cap = cap;
  return out;
}

/**
 * Page-region matte: the edge-connected light region (and the text on it) is
 * inverted into the page range, everything else (photos, avatars) gets the
 * roll-off. The two are blended with a feathered mask.
 */
const SEAM = 2;

export function matte(p, ctx, cache, photo = rolloff) {
  const region = cache.region();
  const m = region.soft;
  const inv = invertRange(p, ctx, cache);
  const n = p.width * p.height;
  // Luminance the inverted part contributes to the composited mean.
  let fixedSum = 0;
  const weight = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const a = p.a[i];
    fixedSum +=
      m[i] * a * ctx.lum(inv.r[i], inv.g[i], inv.b[i]) + (1 - a) * ctx.yBg;
    weight[i] = (1 - m[i]) * a;
  }
  const roll = photo(p, ctx, cache, { weight, fixedSum });
  // Seam band: pixels within SEAM px of a page/photo boundary. There the
  // darker of the two treatments wins. Boundary pixels are often light
  // (anti-aliasing, JPEG ringing, a gridline touching a chart bar) and get
  // attached to the photo; dimming keeps them light next to a page that
  // turned black, which showed as a thin bright line.
  const { width: w, height: h } = p;
  const grown = dilate(region.closed, w, h, SEAM);
  const shrunk = erode(region.closed, w, h, SEAM);
  const out = emptyLike(p);
  for (let i = 0; i < n; i++) {
    if (grown[i] && !shrunk[i]) {
      const src =
        ctx.lum(inv.r[i], inv.g[i], inv.b[i]) <= ctx.lum(roll.r[i], roll.g[i], roll.b[i]) ? inv : roll;
      out.r[i] = src.r[i];
      out.g[i] = src.g[i];
      out.b[i] = src.b[i];
      continue;
    }
    const k = m[i];
    out.r[i] = k * inv.r[i] + (1 - k) * roll.r[i];
    out.g[i] = k * inv.g[i] + (1 - k) * roll.g[i];
    out.b[i] = k * inv.b[i] + (1 - k) * roll.b[i];
  }
  out.cap = roll.cap;
  out.gain = roll.gain;
  out.capped = roll.capped;
  return out;
}


/**
 * Photo dimming: one gain on linear light (like CSS brightness(), which keeps
 * contrast and hue), chosen per image so its highlights (99th percentile)
 * land at the white level. A bright photo is dimmed more than a dark one; a
 * dark photo is still dimmed to at most `darkMax`. The gain is lowered
 * further if the image would break T2, and a shoulder rounds off the top 1 %
 * so nothing passes the white level by much (and never T1).
 * Options as for {@link rolloff}.
 */
export function dim(p, ctx, _cache, opt = {}) {
  const n = p.width * p.height;
  const Y = new Float32Array(n);
  for (let i = 0; i < n; i++) Y[i] = ctx.lum(p.r[i], p.g[i], p.b[i]);
  const whiteY = opt.whiteY ?? ctx.whiteY;
  const f = curve(Math.min(ctx.maxY, whiteY * 1.25), 0.6);
  const hist = new Float64Array(BINS);
  let fixedSum = opt.fixedSum ?? 0;
  for (let i = 0; i < n; i++) {
    const a = p.a[i];
    hist[Math.min(BINS - 1, Math.floor(Y[i] * BINS))] += opt.weight ? opt.weight[i] : a;
    if (opt.fixedSum === undefined) fixedSum += (1 - a) * ctx.yBg;
  }
  const meanFor = (g) => {
    let s = fixedSum;
    for (let k = 0; k < BINS; k++) if (hist[k]) s += hist[k] * f(g * ((k + 0.5) / BINS));
    return s / n;
  };
  let total = 0;
  for (let k = 0; k < BINS; k++) total += hist[k];
  let acc = 0;
  let k99 = BINS - 1;
  for (let k = 0; k < BINS; k++) {
    acc += hist[k];
    if (acc >= 0.99 * total) {
      k99 = k;
      break;
    }
  }
  const highlight = Math.max(1e-4, (k99 + 0.5) / BINS);
  let g = Math.min(ctx.maxGain, whiteY / highlight);
  if (meanFor(g) > ctx.maxMean) {
    let lo = 0.02;
    let hi = g;
    for (let it = 0; it < 24; it++) {
      const mid = (lo + hi) / 2;
      if (meanFor(mid) <= ctx.maxMean) lo = mid;
      else hi = mid;
    }
    g = lo;
  }
  const out = emptyLike(p);
  // Optional second shoulder on the brightest channel: a vivid red can sit
  // under the luminance cap while its red channel (all that passes a red
  // screen filter) is far above it.
  const fc = opt.channelCap ? curve(Math.min(ctx.maxY, whiteY * 1.25), 0.6) : null;
  let capped = 0;
  for (let i = 0; i < n; i++) {
    const y = Y[i];
    let s = y > 0 ? f(g * y) / y : g;
    if (fc) {
      const m = Math.max(p.r[i], p.g[i], p.b[i]) * s;
      if (m > 0) {
        const c = fc(m) / m;
        if (c < 0.999) capped += p.a[i];
        s *= c;
      }
    }
    out.r[i] = p.r[i] * s;
    out.g[i] = p.g[i] * s;
    out.b[i] = p.b[i] * s;
  }
  out.capped = capped / n;
  out.cap = whiteY;
  out.gain = g;
  out.highlight = highlight;
  return out;
}

/**
 * Algorithm v1, one rule for every image: paper and the ink on it are
 * inverted into the page's range, photos are dimmed. Images without paper
 * are dimmed whole, except dark neutral glyphs on transparency (black text,
 * a black logo), which would vanish on a dark page and are inverted. Dark
 * coloured logos keep their colour and are dimmed.
 */
export function night(p, ctx, cache) {
  const n = p.width * p.height;
  let transparent = 0;
  let opaqueL = 0;
  let opaqueC = 0;
  const { L, A, B } = cache.lab;
  for (let i = 0; i < n; i++) {
    if (p.a[i] < 0.5) transparent++;
    else {
      opaqueL += L[i];
      opaqueC += Math.hypot(A[i], B[i]);
    }
  }
  const opaque = n - transparent;
  if (transparent > 0.4 * n && opaque > 0) {
    return opaqueL / opaque < 0.35 && opaqueC / opaque < 0.05
      ? invertRange(p, ctx, cache)
      : dim(p, ctx, cache);
  }
  return cache.region().isPage ? matte(p, ctx, cache, dim) : dim(p, ctx, cache);
}

/**
 * Algorithm v3: invert the text zones, dim everything on top.
 *
 * 1. Text zones: the flat light page touching the border plus the ink on it
 *    (src/mask.js, as in v1).
 * 2. Those zones are inverted into the page's range, but the inverted text is
 *    capped at brightness(`white`) (#999 by default): readable, and never
 *    brighter than the UI's own text. Colourful pixels in the zone (links,
 *    highlights, coloured marks) keep their hue and lightness, but no channel
 *    may exceed the text's level (so a vivid red is not brighter than the
 *    text through a red screen filter).
 * 3. The rest (photos, logos, or the whole image when it has no page) is
 *    dimmed so its highlights land at the white level. The lighter the image
 *    overall, the lower that level: from `white` to `whiteMostly` as the share
 *    of light pixels goes from 30 % to 90 % (a pale photo is one big bright
 *    area even without pure white). A second soft shoulder caps the
 *    brightest channel at the same level, so a vivid red is not brighter
 *    than the white level through a red screen filter.
 */
export function textInvert(p, ctx, cache, { channelCap = true } = {}) {
  const s = ctx.settings;
  const n = p.width * p.height;
  let opaque = 0;
  let light = 0;
  for (let i = 0; i < n; i++) {
    if (p.a[i] < 0.5) continue;
    opaque++;
    if (linearToSrgb(Math.max(0, ctx.lum(p.r[i], p.g[i], p.b[i]))) >= 0.7) light++;
  }
  const lightShare = opaque ? light / opaque : 0;
  const t = smoothstep((lightShare - 0.3) / 0.6);
  const level = s.white + (s.whiteMostly - s.white) * t;
  const whiteY = srgbToLinear(level);
  // Inverted ink takes the page's text colour, but no brighter than white
  // under brightness(white): readable, never the brightest thing on screen.
  // (OKLab L of a grey is the cube root of its luminance.)
  const textL = Math.min(ctx.textLab[0], toe(Math.cbrt(ctx.whiteY)));
  // Linear level of the capped text grey (a grey's OKLab L is the cube root
  // of its linear value).
  const maxChannel = toeInv(textL) ** 3;
  const ctx3 = { ...ctx, whiteY, keepColor: true, maxChannel, textLab: [textL, ctx.textLab[1], ctx.textLab[2]] };
  const photo = (pp, c, cc, opt = {}) => dim(pp, c, cc, { ...opt, whiteY, channelCap });
  const region = cache.region();
  const out = region.isPage ? matte(p, ctx3, cache, photo) : photo(p, ctx3, cache);
  out.note = `${region.isPage ? `text zone ${pct(region.closedFrac)}, ` : ""}light ${pct(lightShare)} → white ${level.toFixed(2)}${channelCap ? `, channel-capped ${pct(out.capped ?? 0)}` : ""}`;
  return out;
}

/** v3 before the per-channel cap on photos, kept for comparison. */
export const textInvertNoCap = (p, ctx, cache) => textInvert(p, ctx, cache, { channelCap: false });

/**
 * Algorithm v2: no inversion. When an image has a big peak of white on top
 * of darker content (a screenshot, a meme caption, a chart on white), only
 * the whites are dimmed: lightness above the knee is pulled down so white
 * lands where CSS brightness(white) puts it, and everything below the knee
 * is unchanged. The more of the image is white, the harder it is dimmed:
 * from `white` and `whiteKnee` at `whiteShare` white pixels, sliding to a
 * plain brightness(`whiteMostly`) (knee at black) at 90 % white. Without a
 * white peak the image is a photo and gets {@link dim}. Works on luminance as
 * a ratio, so hues are kept.
 */
export function whites(p, ctx, cache) {
  const s = ctx.settings;
  const n = p.width * p.height;
  const { A, B } = cache.lab;
  const E = new Float32Array(n);
  let opaque = 0;
  let white = 0;
  let dark = 0;
  for (let i = 0; i < n; i++) {
    const e = linearToSrgb(Math.max(0, ctx.lum(p.r[i], p.g[i], p.b[i])));
    E[i] = e;
    if (p.a[i] < 0.5) continue;
    opaque++;
    if (e >= 0.9 && Math.hypot(A[i], B[i]) < 0.06) white++;
    else if (e < 0.5) dark++;
  }
  const whiteShare = opaque ? white / opaque : 0;
  const darkShare = opaque ? dark / opaque : 0;
  // A white peak needs something darker on it, unless white is most of the image.
  if (whiteShare < s.whiteShare || (darkShare < 0.02 && whiteShare < 0.5)) {
    const out = dim(p, ctx, cache);
    out.note = `photo, white ${pct(whiteShare)}`;
    return out;
  }
  const t = smoothstep((whiteShare - s.whiteShare) / (0.9 - s.whiteShare));
  const w = s.white + (s.whiteMostly - s.white) * t;
  const k = Math.min(s.whiteKnee, w * 0.9) * (1 - t);
  const slope = (w - k) / (1 - k);
  const out = emptyLike(p);
  for (let i = 0; i < n; i++) {
    const e = E[i];
    const y = srgbToLinear(e);
    const ratio = e <= k || y <= 0 ? 1 : srgbToLinear(k + (e - k) * slope) / y;
    out.r[i] = p.r[i] * ratio;
    out.g[i] = p.g[i] * ratio;
    out.b[i] = p.b[i] * ratio;
  }
  out.note = `white ${pct(whiteShare)} → brightness(${w.toFixed(2)})`;
  return out;
}

const pct = (x) => `${Math.round(x * 100)}%`;
const smoothstep = (x) => {
  const c = x < 0 ? 0 : x > 1 ? 1 : x;
  return c * c * (3 - 2 * c);
};

/** f(y) = y below the knee, then a shoulder with slope 1 that tends to cap. */
export function curve(cap, kneeFrac = 0.5) {
  const knee = kneeFrac * cap;
  const span = cap - knee;
  return (y) =>
    y <= knee ? y : knee + span * (1 - Math.exp(-(y - knee) / span));
}

const BINS = 2048;

/** Largest cap <= T1 whose composited mean meets T2 (floored at the viewport mean). */
export function rolloffCap(Y, alpha, ctx, opt = {}) {
  const n = Y.length;
  const hist = new Float64Array(BINS);
  let fixedSum = opt.fixedSum;
  const computeFixed = fixedSum === undefined;
  if (computeFixed) fixedSum = 0;
  for (let i = 0; i < n; i++) {
    const a = alpha[i];
    const w = opt.weight ? opt.weight[i] : a;
    hist[Math.min(BINS - 1, Math.floor(Y[i] * BINS))] += w;
    if (computeFixed) fixedSum += (1 - a) * ctx.yBg;
  }
  const meanFor = (cap) => {
    const f = curve(cap, ctx.settings.knee);
    let s = fixedSum;
    for (let k = 0; k < BINS; k++)
      if (hist[k]) s += hist[k] * f((k + 0.5) / BINS);
    return s / n;
  };
  const hiCap = ctx.maxY;
  if (meanFor(hiCap) <= ctx.maxMean) return hiCap;
  let lo = Math.min(ctx.yViewport, hiCap);
  if (meanFor(lo) > ctx.maxMean) return lo;
  let hi = hiCap;
  for (let it = 0; it < 24; it++) {
    const mid = (lo + hi) / 2;
    if (meanFor(mid) <= ctx.maxMean) lo = mid;
    else hi = mid;
  }
  return lo;
}

function mapEncoded(p, fn) {
  const out = emptyLike(p);
  const n = p.width * p.height;
  for (let i = 0; i < n; i++) {
    const [r, g, b] = fn(
      encode8(p.r[i]) / 255,
      encode8(p.g[i]) / 255,
      encode8(p.b[i]) / 255,
    );
    out.r[i] = DECODE[Math.round(clamp01(r) * 255)];
    out.g[i] = DECODE[Math.round(clamp01(g) * 255)];
    out.b[i] = DECODE[Math.round(clamp01(b) * 255)];
  }
  return out;
}

function invertHslLightness(r, g, b) {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return [1 - l, 1 - l, 1 - l];
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h;
  if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
  else if (max === g) h = (b - r) / d + 2;
  else h = (r - g) / d + 4;
  h /= 6;
  return hslToRgb(h, s, 1 - l);
}

function hslToRgb(h, s, l) {
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const hue = (t) => {
    if (t < 0) t += 1;
    if (t > 1) t -= 1;
    if (t < 1 / 6) return p + (q - p) * 6 * t;
    if (t < 1 / 2) return q;
    if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
    return p;
  };
  return [hue(h + 1 / 3), hue(h), hue(h - 1 / 3)];
}
