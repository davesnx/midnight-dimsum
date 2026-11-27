// Finds the "page" part of an image: the light, near-neutral region that
// touches the border (a screenshot's white background, a meme's caption bar,
// the white card around a photo), plus the text that sits on it.

import { linearToOklab, toe } from "./color.js";

/** Per-pixel OKLab with toe lightness. @param {import("./image.js").Planes} p */
export function labPlanes(p) {
  const n = p.width * p.height;
  const L = new Float32Array(n);
  const A = new Float32Array(n);
  const B = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const [l, a, b] = linearToOklab(p.r[i], p.g[i], p.b[i]);
    L[i] = toe(l);
    A[i] = a;
    B[i] = b;
  }
  return { L, A, B };
}

export const DEFAULT_MASK = {
  lightMin: 0.82, // toe lightness a background pixel must reach
  chromaMax: 0.05, // OKLab chroma above which a pixel is not "paper"
  step: 0.04, // max OKLab distance between neighbours while growing
  paperBand: 0.03, // paper pixels lie within this lightness of the mode ...
  paperShare: 0.6, // ... for at least this share (snow and sky are spread out)
  minInk: 0.002, // paper must carry dark ink covering this share of the image
  smallHole: 0.004, // holes below this share of the image always join the page
  maxInk: 0.2, // a thick hole larger than this share is never ink (a dark panel)
  thinRadius: 2, // a hole that mostly vanishes under this erosion is a stroke
  thinShare: 0.35, // ... "mostly": less than this share survives
  inkChroma: 0.05, // a neutral hole (mean chroma below this) ...
  inkMidtones: 0.4, // ... with fewer mid-tone pixels than this is ink
  graphicFlat: 0.5, // a non-ink hole this flat (share of pixels equal to their neighbours) is a graphic
  enclosedMin: 0.01, // white enclosed by a graphic is page only as one area this large (a ring's inside, not letters)
  feather: 1, // matte blur radius in pixels
};

/**
 * Splits an image into "page" (paper plus the ink on it, to be inverted) and
 * "photo" (to be dimmed).
 *
 * 1. Paper: the light, near-neutral region connected to the border.
 * 2. It only counts as paper when it is flat (most pixels at one lightness)
 *    and carries dark ink. That rejects snow, clouds and blown-out sky, which
 *    are light and touch the border but are textured or blank.
 * 3. Every other connected component is ink unless it is a photo: ink is
 *    small, or thin (a chart line, a stroke), or neutral without mid-tones
 *    (black text, a grey logo). Photos are large, thick and colourful or
 *    mid-toned.
 *
 * @returns {{edge: Uint8Array, closed: Uint8Array, soft: Float32Array,
 *            edgeFrac: number, closedFrac: number, borderLightFrac: number,
 *            paperShare: number, inkFrac: number, isPage: boolean}}
 */
export function pageRegion(p, lab, opts = {}) {
  const o = { ...DEFAULT_MASK, ...opts };
  const { width: w, height: h } = p;
  const n = w * h;
  const { L, A, B } = lab;
  const light = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    light[i] =
      p.a[i] > 0.5 && L[i] >= o.lightMin && Math.hypot(A[i], B[i]) <= o.chromaMax
        ? 1
        : 0;
  }

  const edge = new Uint8Array(n);
  const queue = new Int32Array(n);
  let head = 0;
  let tail = 0;
  let border = 0;
  let borderLight = 0;
  const seed = (i) => {
    border++;
    if (light[i]) {
      borderLight++;
      if (!edge[i]) {
        edge[i] = 1;
        queue[tail++] = i;
      }
    }
  };
  for (let x = 0; x < w; x++) {
    seed(x);
    if (h > 1) seed((h - 1) * w + x);
  }
  for (let y = 1; y < h - 1; y++) {
    seed(y * w);
    if (w > 1) seed(y * w + w - 1);
  }
  const s2 = o.step * o.step;
  const tryPush = (i, j) => {
    if (edge[j] || !light[j]) return;
    const dL = L[i] - L[j];
    const dA = A[i] - A[j];
    const dB = B[i] - B[j];
    if (dL * dL + dA * dA + dB * dB > s2) return;
    edge[j] = 1;
    queue[tail++] = j;
  };
  while (head < tail) {
    const i = queue[head++];
    const x = i % w;
    if (x > 0) tryPush(i, i - 1);
    if (x < w - 1) tryPush(i, i + 1);
    if (i >= w) tryPush(i, i - w);
    if (i < n - w) tryPush(i, i + w);
  }

  const { share: paperShare, mode: paperL } = flatShare(edge, L, o.paperBand);
  const paperish = new Uint8Array(n);
  for (let i = 0; i < n; i++)
    paperish[i] = light[i] && Math.abs(L[i] - paperL) <= o.paperBand ? 1 : 0;
  const { out: closed, inkFrac } = classifyHoles(edge, paperish, p, lab, o);
  const isPage = tail > 0 && paperShare >= o.paperShare && inkFrac >= o.minInk;
  if (!isPage) closed.fill(0);
  const soft = feather(closed, w, h, o.feather);

  let edgeCount = 0;
  let closedCount = 0;
  for (let i = 0; i < n; i++) {
    edgeCount += edge[i];
    closedCount += closed[i];
  }
  return {
    edge,
    closed,
    soft,
    edgeFrac: edgeCount / n,
    closedFrac: closedCount / n,
    borderLightFrac: border ? borderLight / border : 0,
    paperShare,
    inkFrac,
    isPage,
  };
}

/** Lightness mode of the masked pixels and the share within `band` of it. */
function flatShare(mask, L, band) {
  const bins = 200;
  const hist = new Uint32Array(bins + 1);
  let total = 0;
  for (let i = 0; i < mask.length; i++) {
    if (!mask[i]) continue;
    hist[Math.min(bins, Math.max(0, Math.round(L[i] * bins)))]++;
    total++;
  }
  if (!total) return { share: 0, mode: 1 };
  const r = Math.round(band * bins);
  let peak = 0;
  for (let c = 1; c <= bins; c++) if (hist[c] > hist[peak]) peak = c;
  let best = 0;
  for (let c = 0; c <= bins; c++) {
    let s = 0;
    for (let k = Math.max(0, c - r); k <= Math.min(bins, c + r); k++) s += hist[k];
    if (s > best) best = s;
  }
  return { share: best / total, mode: peak / bins };
}

// Paper-coloured pixels enclosed by ink (a chart area boxed in by its lines,
// the inside of an "o") take no part in a hole's statistics: the hole is
// judged by what is drawn on the paper.
//
// A hole that is not ink but is a flat graphic (solid fills, not photo
// texture), such as a ring diagram, gets a second pass: its paper-coloured
// areas are page when each is large (the white inside the ring), and its
// drawn pixels are split into their own components and judged again, so
// text inside the ring is still ink. White letters on a cartoon are small
// areas and stay with the picture. Photos are textured and never get this
// pass.
function classifyHoles(edge, paperish, p, lab, o) {
  const { width: w, height: h } = p;
  const n = w * h;
  const out = Uint8Array.from(edge);
  if (!edge.includes(1)) return { out, inkFrac: 0 };
  const rest = new Uint8Array(n);
  for (let i = 0; i < n; i++) rest[i] = edge[i] || paperish[i] ? 0 : 1;
  const core = erode(rest, w, h, o.thinRadius);
  const { L, A, B } = lab;
  const isFlat = (i) => {
    const x = i % w;
    const same = (j) =>
      Math.abs(L[i] - L[j]) < 0.01 && Math.abs(A[i] - A[j]) < 0.01 && Math.abs(B[i] - B[j]) < 0.01;
    return (x === w - 1 || same(i + 1)) && (i >= n - w || same(i + w));
  };
  const stack = new Int32Array(n);
  const members = new Int32Array(n);
  let darkInk = 0;
  const graphics = [];

  // Label the components of pixels not yet `seen`; `split` keeps paper-
  // coloured pixels out (second pass).
  const scan = (seen, split) => {
    for (let start = 0; start < n; start++) {
      if (seen[start]) continue;
      let top = 0;
      let count = 0;
      let chroma = 0;
      let mid = 0;
      let dark = 0;
      let thick = 0;
      let drawn = 0;
      let flat = 0;
      seen[start] = 1;
      stack[top++] = start;
      while (top) {
        const i = stack[--top];
        members[count++] = i;
        if (!paperish[i]) {
          drawn++;
          chroma += Math.hypot(A[i], B[i]);
          const l = L[i];
          if (l > 0.3 && l < 0.75) mid++;
          if (l < 0.6) dark++;
          thick += core[i];
          if (isFlat(i)) flat++;
        }
        const x = i % w;
        if (x > 0 && !seen[i - 1]) (seen[i - 1] = 1), (stack[top++] = i - 1);
        if (x < w - 1 && !seen[i + 1]) (seen[i + 1] = 1), (stack[top++] = i + 1);
        if (i >= w && !seen[i - w]) (seen[i - w] = 1), (stack[top++] = i - w);
        if (i < n - w && !seen[i + w]) (seen[i + w] = 1), (stack[top++] = i + w);
      }
      const ink =
        drawn <= o.smallHole * n ||
        thick < o.thinShare * drawn ||
        (drawn <= o.maxInk * n && chroma / drawn <= o.inkChroma && mid / drawn <= o.inkMidtones);
      if (ink) {
        darkInk += dark;
        for (let k = 0; k < count; k++) out[members[k]] = 1;
      } else if (!split && count > drawn && flat >= o.graphicFlat * drawn) {
        graphics.push(members.slice(0, count));
      }
    }
  };

  scan(Uint8Array.from(edge), false);
  if (graphics.length) {
    const seen = new Uint8Array(n).fill(1);
    const white = new Uint8Array(n);
    for (const hole of graphics) {
      for (const i of hole) {
        if (paperish[i]) white[i] = 1;
        else seen[i] = 0;
      }
    }
    // Large enclosed white areas become page; small ones (letters) do not.
    for (let start = 0; start < n; start++) {
      if (!white[start]) continue;
      let top = 0;
      let count = 0;
      white[start] = 0;
      stack[top++] = start;
      while (top) {
        const i = stack[--top];
        members[count++] = i;
        const x = i % w;
        if (x > 0 && white[i - 1]) (white[i - 1] = 0), (stack[top++] = i - 1);
        if (x < w - 1 && white[i + 1]) (white[i + 1] = 0), (stack[top++] = i + 1);
        if (i >= w && white[i - w]) (white[i - w] = 0), (stack[top++] = i - w);
        if (i < n - w && white[i + w]) (white[i + w] = 0), (stack[top++] = i + w);
      }
      if (count >= o.enclosedMin * n) for (let k = 0; k < count; k++) out[members[k]] = 1;
      else for (let k = 0; k < count; k++) seen[members[k]] = 0;
    }
    scan(seen, true);
  }
  return { out, inkFrac: darkInk / n };
}

// Square structuring element, separable. Outside the image counts as "set"
// for erosion so that a region touching the border does not shrink there.
function morph(src, w, h, r, isMax) {
  const tmp = new Uint8Array(w * h);
  const out = new Uint8Array(w * h);
  const outside = isMax ? 0 : 1;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      let v = isMax ? 0 : 1;
      for (let d = -r; d <= r; d++) {
        const xx = x + d;
        const s = xx < 0 || xx >= w ? outside : src[y * w + xx];
        if (isMax ? s > v : s < v) v = s;
        if (isMax ? v === 1 : v === 0) break;
      }
      tmp[y * w + x] = v;
    }
  }
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      let v = isMax ? 0 : 1;
      for (let d = -r; d <= r; d++) {
        const yy = y + d;
        const s = yy < 0 || yy >= h ? outside : tmp[yy * w + x];
        if (isMax ? s > v : s < v) v = s;
        if (isMax ? v === 1 : v === 0) break;
      }
      out[y * w + x] = v;
    }
  }
  return out;
}

export const dilate = (m, w, h, r) => morph(m, w, h, r, true);
export const erode = (m, w, h, r) => morph(m, w, h, r, false);

/** Two box blurs of radius r: a soft matte from a binary mask. */
export function feather(mask, w, h, r) {
  let a = Float32Array.from(mask);
  for (let pass = 0; pass < 2; pass++) a = boxBlur(a, w, h, r);
  return a;
}

function boxBlur(src, w, h, r) {
  const tmp = new Float32Array(w * h);
  const out = new Float32Array(w * h);
  for (let y = 0; y < h; y++) {
    let acc = 0;
    let cnt = 0;
    for (let x = -r; x < w + r; x++) {
      if (x + r < w && x + r >= 0) {
        acc += src[y * w + x + r];
        cnt++;
      }
      if (x - r - 1 >= 0 && x - r - 1 < w) {
        acc -= src[y * w + x - r - 1];
        cnt--;
      }
      if (x >= 0 && x < w) tmp[y * w + x] = acc / cnt;
    }
  }
  for (let x = 0; x < w; x++) {
    let acc = 0;
    let cnt = 0;
    for (let y = -r; y < h + r; y++) {
      if (y + r < h && y + r >= 0) {
        acc += tmp[(y + r) * w + x];
        cnt++;
      }
      if (y - r - 1 >= 0 && y - r - 1 < h) {
        acc -= tmp[(y - r - 1) * w + x];
        cnt--;
      }
      if (y >= 0 && y < h) out[y * w + x] = acc / cnt;
    }
  }
  return out;
}
