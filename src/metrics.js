// Objective scores for a transformed image, as it appears on the page.

import { linearToOklab, quantile, toe } from "./color.js";

/**
 * @param {import("./image.js").Planes} out  transformed planes
 * @param {{L: Float32Array, A: Float32Array, B: Float32Array}} inLab  input OKLab (toe L)
 * @param {ReturnType<import("./context.js").makeContext>} ctx
 * @param {number} areaFrac  share of the viewport the image covers when shown
 */
export function metrics(out, inLab, ctx, areaFrac = 0.3) {
  const n = out.width * out.height;
  const step = n > 200_000 ? 3 : 1; // subsample big images for the slow parts
  const Y = new Float32Array(n);
  let sum = 0;
  let above = 0;
  for (let i = 0; i < n; i++) {
    const a = out.a[i];
    const y = a * ctx.lum(out.r[i], out.g[i], out.b[i]) + (1 - a) * ctx.yBg;
    Y[i] = y;
    sum += y;
    if (y > ctx.yText) above++;
  }
  const mean = sum / n;
  const p99 = quantile(subsample(Y, step), 0.99);

  // Hue error on chromatic pixels, and how much lightness spread is kept.
  let hueErr = 0;
  let hueCount = 0;
  let mIn = 0;
  let mOut = 0;
  let sIn = 0;
  let sOut = 0;
  let cnt = 0;
  for (let i = 0; i < n; i += step) {
    if (out.a[i] < 0.5) continue;
    const [l, a, b] = linearToOklab(out.r[i], out.g[i], out.b[i]);
    const lo = toe(l);
    const li = inLab.L[i];
    mIn += li;
    mOut += lo;
    sIn += li * li;
    sOut += lo * lo;
    cnt++;
    const cIn = Math.hypot(inLab.A[i], inLab.B[i]);
    const cOut = Math.hypot(a, b);
    if (cIn > 0.05 && cOut > 0.02) {
      let d = Math.abs(Math.atan2(b, a) - Math.atan2(inLab.B[i], inLab.A[i]));
      if (d > Math.PI) d = 2 * Math.PI - d;
      hueErr += (d * 180) / Math.PI;
      hueCount++;
    }
  }
  const sd = (s, m) => Math.sqrt(Math.max(0, s / cnt - (m / cnt) ** 2));
  const spreadIn = cnt ? sd(sIn, mIn) : 0;
  const spreadOut = cnt ? sd(sOut, mOut) : 0;

  return {
    p99Y: p99,
    meanY: mean,
    aboveTextFrac: above / n,
    t1: p99 <= ctx.maxY * 1.02,
    t2: mean <= ctx.maxMean * 1.02,
    // Relative glare proxy (UGR-style L^2 * area / background), 1 = mean at
    // the viewport mean covering the whole viewport.
    glare: (mean / ctx.yViewport) ** 2 * areaFrac,
    jump: mean / ctx.yViewport,
    hueErrDeg: hueCount ? hueErr / hueCount : 0,
    contrastKept: spreadIn > 1e-3 ? spreadOut / spreadIn : 1,
  };
}

function subsample(a, step) {
  if (step === 1) return a;
  const out = new Float32Array(Math.ceil(a.length / step));
  for (let i = 0, j = 0; i < a.length; i += step, j++) out[j] = a[i];
  return out;
}
