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
  smallHole: 0.004, // holes below this share of the image always join the page
  inkChroma: 0.05, // a hole whose mean chroma is below this ...
  inkMidtones: 0.4, // ... and with fewer mid-tone pixels than this is ink
  feather: 1, // matte blur radius in pixels
};

/**
 * Edge-connected light region.
 * @returns {{edge: Uint8Array, closed: Uint8Array, soft: Float32Array,
 *            edgeFrac: number, closedFrac: number, borderLightFrac: number}}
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

  const closed = fillInkHoles(edge, p, lab, o);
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
  };
}

/**
 * Everything enclosed by the page region that looks like ink joins it: text,
 * rules, icons, anti-aliased fringes. A hole is ink when it is small, or when
 * it is near-neutral and mostly dark or light rather than mid-tone (a
 * grey-scale photo is mid-tone). Large colourful holes (photos, avatars,
 * coloured chart bars) stay out and get the photo curve, and so does
 * anything large that reaches the image border.
 */
function fillInkHoles(edge, p, lab, o) {
  const { width: w, height: h } = p;
  const n = w * h;
  const out = Uint8Array.from(edge);
  if (!edge.includes(1)) return out;
  const seen = Uint8Array.from(edge);
  const stack = new Int32Array(n);
  const members = new Int32Array(n);
  for (let start = 0; start < n; start++) {
    if (seen[start]) continue;
    let top = 0;
    let count = 0;
    let chroma = 0;
    let mid = 0;
    let border = false;
    seen[start] = 1;
    stack[top++] = start;
    while (top) {
      const i = stack[--top];
      members[count++] = i;
      chroma += Math.hypot(lab.A[i], lab.B[i]);
      const l = lab.L[i];
      if (l > 0.3 && l < 0.75) mid++;
      const x = i % w;
      if (x === 0 || x === w - 1 || i < w || i >= n - w) border = true;
      if (x > 0 && !seen[i - 1]) (seen[i - 1] = 1), (stack[top++] = i - 1);
      if (x < w - 1 && !seen[i + 1]) (seen[i + 1] = 1), (stack[top++] = i + 1);
      if (i >= w && !seen[i - w]) (seen[i - w] = 1), (stack[top++] = i - w);
      if (i < n - w && !seen[i + w]) (seen[i + w] = 1), (stack[top++] = i + w);
    }
    const ink =
      count <= o.smallHole * n ||
      (!border && chroma / count <= o.inkChroma && mid / count <= o.inkMidtones);
    if (ink) for (let k = 0; k < count; k++) out[members[k]] = 1;
  }
  return out;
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
