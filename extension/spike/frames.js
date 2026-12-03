import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { initSync, Engine } from "../../packages/midnight-dimsum/wasm/midnight_dimsum_js.js";

initSync({
  module: readFileSync(new URL("../../packages/midnight-dimsum/wasm/midnight_dimsum_js_bg.wasm", import.meta.url)),
});

const PAGE = { bg: "#000000", text: "#e7e9ea" };
const SIZES = process.env.ONLY ? [process.env.ONLY.split("x").map(Number)] : [
  [480, 270],
  [640, 360],
  [854, 480],
  [1280, 720],
];
const FRAMES = 30;
const SMALL = (process.env.SMALL ?? "160x90").split("x").map(Number);
const SAMPLE = process.env.SAMPLE ?? "box";

const engine = new Engine();
engine.setPage(PAGE.bg, PAGE.text);

const toLin = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const toSrgb = (c) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
const DECODE = Float64Array.from({ length: 256 }, (_, i) => toLin(i / 255));
const lum = (r, g, b) => 0.2126 * r + 0.7152 * g + 0.0722 * b;
const textY = lum(...[1, 3, 5].map((i) => DECODE[parseInt(PAGE.text.slice(i, i + 2), 16)]));

function scaled(path, width, height) {
  return new Uint8Array(
    execFileSync(
      "ffmpeg",
      [
        ...["-v", "error", "-i", path, "-frames:v", "1", "-vf"],
        `scale=${width}:${height}:force_original_aspect_ratio=increase,crop=${width}:${height}`,
        ...["-f", "rawvideo", "-pix_fmt", "rgba", "-"],
      ],
      { maxBuffer: 1 << 28 },
    ),
  );
}

function crop(src, sw, x0, y0, w, h) {
  const out = new Uint8Array(w * h * 4);
  for (let y = 0; y < h; y++) out.set(src.subarray(((y0 + y) * sw + x0) * 4, ((y0 + y) * sw + x0 + w) * 4), y * w * 4);
  return out;
}

function shrink(src, w, h, tw, th) {
  const out = new Uint8Array(tw * th * 4);
  if (SAMPLE === "point") {
    for (let ty = 0; ty < th; ty++)
      for (let tx = 0; tx < tw; tx++) {
        const i = (Math.floor(((ty + 0.5) * h) / th) * w + Math.floor(((tx + 0.5) * w) / tw)) * 4;
        out.set(src.subarray(i, i + 4), (ty * tw + tx) * 4);
      }
    return out;
  }
  for (let ty = 0; ty < th; ty++)
    for (let tx = 0; tx < tw; tx++) {
      const x0 = Math.floor((tx * w) / tw);
      const x1 = Math.floor(((tx + 1) * w) / tw);
      const y0 = Math.floor((ty * h) / th);
      const y1 = Math.floor(((ty + 1) * h) / th);
      const sum = [0, 0, 0, 0];
      for (let y = y0; y < y1; y++)
        for (let x = x0; x < x1; x++) for (let c = 0; c < 4; c++) sum[c] += src[(y * w + x) * 4 + c];
      const n = (x1 - x0) * (y1 - y0);
      for (let c = 0; c < 4; c++) out[(ty * tw + tx) * 4 + c] = Math.round(sum[c] / n);
    }
  return out;
}

function core(data, w, h) {
  const out = new Uint8Array(data);
  const t0 = performance.now();
  const i = engine.process(w, h, out, "textInvert");
  const ms = performance.now() - t0;
  const info = { gain: i.gain, level: i.level, textZone: i.textZone };
  i.free();
  return { out, ms, info };
}

function shader(data, { gain, level }) {
  const cap = Math.min(textY, toLin(level) * 1.25);
  const knee = 0.6 * cap;
  const span = cap - knee;
  const f = (y) => (y <= knee ? y : knee + span * (1 - Math.exp(-(y - knee) / span)));
  const out = new Uint8Array(data.length);
  for (let i = 0; i < data.length; i += 4) {
    const r = DECODE[data[i]];
    const g = DECODE[data[i + 1]];
    const b = DECODE[data[i + 2]];
    const y = lum(r, g, b);
    let k = y > 0 ? f(gain * y) / y : gain;
    const m = Math.max(r, g, b) * k;
    if (m > 0) k *= f(m) / m;
    out[i] = Math.round(toSrgb(Math.min(1, r * k)) * 255);
    out[i + 1] = Math.round(toSrgb(Math.min(1, g * k)) * 255);
    out[i + 2] = Math.round(toSrgb(Math.min(1, b * k)) * 255);
    out[i + 3] = data[i + 3];
  }
  return out;
}

function error(a, b) {
  let sum = 0;
  let over = 0;
  let max = 0;
  for (let i = 0; i < a.length; i += 4)
    for (let c = 0; c < 3; c++) {
      const d = Math.abs(a[i + c] - b[i + c]);
      sum += d;
      if (d > 4) over++;
      if (d > max) max = d;
    }
  const n = (a.length / 4) * 3;
  return { mean: sum / n, over4: over / n, max };
}

const median = (xs) => xs.toSorted((a, b) => a - b)[xs.length >> 1];
const mean = (xs) => xs.reduce((a, b) => a + b, 0) / xs.length;

const paths = process.argv.slice(2);
if (!paths.length) {
  console.error("usage: node spike/frames.js <image>...  (any format ffmpeg reads)");
  process.exit(2);
}

for (const [w, h] of SIZES) {
  const rows = [];
  for (const path of paths) {
    const bw = Math.round(w * 1.3);
    const bh = Math.round(h * 1.3);
    const big = scaled(path, bw, bh);
    const frames = Array.from({ length: FRAMES }, (_, k) => {
      const t = k / (FRAMES - 1);
      return crop(big, bw, Math.round(t * (bw - w)), Math.round(t * (bh - h)), w, h);
    });
    const full = frames.map((f) => core(f, w, h));
    const isPage = full.some((r) => r.info.textZone !== undefined);
    const small = frames.map((f) => {
      const t0 = performance.now();
      const s = shrink(f, w, h, ...SMALL);
      const r = core(s, ...SMALL);
      return { ...r, ms: performance.now() - t0 };
    });
    const row = {
      image: path.split("/").pop(),
      kind: isPage ? "page" : "photo",
      fullMs: median(full.map((r) => r.ms)),
      smallMs: median(small.map((r) => r.ms)),
    };
    if (!isPage) {
      row.exact = mean(frames.map((f, k) => error(shader(f, full[k].info), full[k].out).mean));
      const perFrame = frames.map((f, k) => error(shader(f, small[k].info), full[k].out));
      row.perFrame = mean(perFrame.map((e) => e.mean));
      row.perFrameOver4 = mean(perFrame.map((e) => e.over4));
      const perClip = frames.map((f, k) => error(shader(f, small[0].info), full[k].out));
      row.perClip = mean(perClip.map((e) => e.mean));
      row.perClipOver4 = mean(perClip.map((e) => e.over4));
      row.gainSpread = Math.max(...full.map((r) => r.info.gain)) / Math.min(...full.map((r) => r.info.gain));
    }
    rows.push(row);
  }
  console.log(`\n${w}x${h}, ${FRAMES} panned frames per image, analysis at ${SMALL.join("x")} (${SAMPLE}), page ${PAGE.bg} / ${PAGE.text}`);
  console.table(
    rows.map((r) =>
      Object.fromEntries(
        Object.entries(r).map(([k, v]) => [k, typeof v === "number" ? Number(v.toFixed(k.includes("Over") ? 4 : 2)) : v]),
      ),
    ),
  );
}
