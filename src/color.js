// Colour math shared by every transform. All functions are pure.
//
// Spaces:
// - "encoded": sRGB values in 0..1 as stored in images and CSS.
// - "linear":  linear-light sRGB in 0..1; luminance Y lives here.
// - OKLab (Ottosson 2020), with Ottosson's toe lightness L_r (2021) so that
//   lightness 0.5 sits at Y ~ 0.184 like CIELAB L*. Raw OKLab L would put
//   mid-grey Y 0.18 at Y 0.08 after inversion.

export const srgbToLinear = (c) =>
  c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;

export const linearToSrgb = (c) =>
  c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;

/** Linear value for each 8-bit encoded value. */
export const DECODE = new Float32Array(256).map((_, i) => srgbToLinear(i / 255));

/** Encode a linear value to 0..255, clamped. */
export const encode8 = (c) => {
  if (!(c > 0)) return 0;
  if (c >= 1) return 255;
  return Math.round(linearToSrgb(c) * 255);
};

/** Relative luminance (Rec. 709 / sRGB primaries) of linear RGB. */
export const luminance = (r, g, b) => 0.2126 * r + 0.7152 * g + 0.0722 * b;

/**
 * The luminance used for glare. With an OS red filter the light that reaches
 * the eye is roughly the red channel; "y" is standard relative luminance.
 */
export const glareLuminance = (mode) =>
  mode === "red" ? (r) => r : luminance;

export function linearToOklab(r, g, b) {
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

export function oklabToLinear(L, a, b) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

const K1 = 0.206;
const K2 = 0.03;
const K3 = (1 + K1) / (1 + K2);

/** Ottosson's toe: OKLab L -> L_r, close to CIELAB L* / 100. */
export const toe = (x) =>
  0.5 * (K3 * x - K1 + Math.sqrt((K3 * x - K1) ** 2 + 4 * K2 * K3 * x));

/** Inverse of {@link toe}. */
export const toeInv = (x) => (x * x + K1 * x) / (K3 * (x + K2));

const inGamut = (rgb, eps = 1e-4) =>
  rgb[0] >= -eps && rgb[0] <= 1 + eps &&
  rgb[1] >= -eps && rgb[1] <= 1 + eps &&
  rgb[2] >= -eps && rgb[2] <= 1 + eps;

/**
 * OKLab -> linear sRGB, reducing chroma at constant L and hue until the
 * colour fits the sRGB gamut (Ottosson's "keep lightness" clipping, done by
 * bisection instead of the analytic cusp).
 */
export function oklabToLinearClipped(L, a, b) {
  const rgb = oklabToLinear(L, a, b);
  if (inGamut(rgb)) return rgb;
  if (L >= 1) return [1, 1, 1];
  if (L <= 0) return [0, 0, 0];
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 12; i++) {
    const mid = (lo + hi) / 2;
    if (inGamut(oklabToLinear(L, a * mid, b * mid))) lo = mid;
    else hi = mid;
  }
  const out = oklabToLinear(L, a * lo, b * lo);
  return [clamp01(out[0]), clamp01(out[1]), clamp01(out[2])];
}

export const clamp01 = (x) => (x < 0 ? 0 : x > 1 ? 1 : x);

/** Parse "#rrggbb" into [r, g, b] in 0..255. */
export function parseHex(hex) {
  const h = hex.replace("#", "");
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
}

/** Quantile of a Float32Array without sorting the original. */
export function quantile(values, q, weights) {
  const n = values.length;
  if (n === 0) return 0;
  if (!weights) {
    const sorted = Float32Array.from(values).sort();
    return sorted[Math.min(n - 1, Math.floor(q * n))];
  }
  const idx = Array.from({ length: n }, (_, i) => i).sort(
    (i, j) => values[i] - values[j],
  );
  let total = 0;
  for (let i = 0; i < n; i++) total += weights[i];
  let acc = 0;
  for (const i of idx) {
    acc += weights[i];
    if (acc >= q * total) return values[i];
  }
  return values[idx[n - 1]];
}
