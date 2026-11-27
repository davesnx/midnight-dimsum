import { test } from "node:test";
import assert from "node:assert/strict";

import {
  linearToOklab,
  oklabToLinear,
  toe,
  toeInv,
  luminance,
  DECODE,
  encode8,
} from "../src/color.js";
import { makeContext } from "../src/context.js";
import { decode } from "../src/image.js";
import { pageRegion, labPlanes } from "../src/mask.js";
import * as T from "../src/transforms.js";
import { chromiumFeatures, chromiumDecision } from "../src/analyze.js";
import { processImage } from "../src/pipeline.js";

const close = (a, b, eps, msg) =>
  assert.ok(Math.abs(a - b) <= eps, `${msg ?? ""} ${a} vs ${b} (eps ${eps})`);

/** w x h RGBA image filled by fn(x, y) -> [r, g, b, a?] in 0..255. */
function image(w, h, fn) {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) {
      const [r, g, b, a = 255] = fn(x, y);
      data.set([r, g, b, a], (y * w + x) * 4);
    }
  return { width: w, height: h, data };
}

test("OKLab round-trips and white is L=1", () => {
  const [L, a, b] = linearToOklab(1, 1, 1);
  close(L, 1, 1e-6);
  close(a, 0, 1e-6);
  close(b, 0, 1e-6);
  const rgb = oklabToLinear(...linearToOklab(0.2, 0.5, 0.9));
  [0.2, 0.5, 0.9].forEach((v, i) => close(rgb[i], v, 1e-6));
});

test("toe lightness puts Y 0.184 at 0.5 and inverts mid-grey to itself", () => {
  for (const x of [0, 0.1, 0.5, 0.9, 1]) close(toeInv(toe(x)), x, 1e-9);
  close(toe(linearToOklab(0.18419, 0.18419, 0.18419)[0]), 0.5, 1e-3);
  // Research doc §3.4: L_r inversion maps grey Y=0.18 to Y≈0.188.
  const lr = toe(linearToOklab(0.18, 0.18, 0.18)[0]);
  const back = oklabToLinear(toeInv(1 - lr), 0, 0)[0];
  close(back, 0.188, 0.002);
});

test("invertRange maps paper to the page background and ink to the text colour", () => {
  const settings = { bg: "#15202b", text: "#f7f9f9" };
  const ctx = makeContext(settings);
  const img = image(2, 1, (x) => (x === 0 ? [255, 255, 255] : [0, 0, 0]));
  const p = decode(img);
  const out = T.invertRange(p, ctx, T.makeCache(p));
  const px = (i) => [out.r[i], out.g[i], out.b[i]].map(encode8);
  px(0).forEach((v, i) => close(v, [0x15, 0x20, 0x2b][i], 1, "white->bg"));
  px(1).forEach((v, i) => close(v, [0xf7, 0xf9, 0xf9][i], 1, "black->text"));
});

test("invertRange keeps hue of a saturated colour", () => {
  const ctx = makeContext({ bg: "#000000", text: "#ffffff" });
  const img = image(1, 1, () => [200, 30, 30]);
  const p = decode(img);
  const out = T.invertRange(p, ctx, T.makeCache(p));
  const [, a0, b0] = linearToOklab(p.r[0], p.g[0], p.b[0]);
  const [, a1, b1] = linearToOklab(out.r[0], out.g[0], out.b[0]);
  const hue = (a, b) => (Math.atan2(b, a) * 180) / Math.PI;
  close(hue(a1, b1), hue(a0, b0), 3, "hue");
});

test("rolloff caps a white image at T2 and leaves dark tones alone", () => {
  const ctx = makeContext({ bg: "#000000", text: "#e7e9ea", k: 3 });
  const white = decode(image(10, 10, () => [255, 255, 255]));
  const out = T.rolloff(white, ctx, T.makeCache(white));
  const y = luminance(out.r[0], out.g[0], out.b[0]);
  assert.ok(y <= ctx.maxMean * 1.01, `white -> ${y}, T2 ${ctx.maxMean}`);
  assert.ok(y < ctx.maxY);

  const dark = decode(image(10, 10, () => [20, 20, 20]));
  const outDark = T.rolloff(dark, ctx, T.makeCache(dark));
  close(outDark.r[0], dark.r[0], 1e-6, "dark grey unchanged");
});

test("curve is identity below the knee, monotone, and below the cap", () => {
  const f = T.curve(0.4, 0.5);
  close(f(0.1), 0.1, 1e-12);
  let prev = 0;
  for (let y = 0; y <= 1; y += 0.01) {
    const v = f(y);
    assert.ok(v >= prev && v <= 0.4);
    prev = v;
  }
});

test("pageRegion covers a text screenshot and excludes a photo in a card", () => {
  // White page with thin black "text" strokes.
  const text = image(120, 80, (x, y) =>
    y % 10 < 2 && x > 10 && x < 110 ? [0, 0, 0] : [255, 255, 255],
  );
  const pt = decode(text);
  const rt = pageRegion(pt, labPlanes(pt));
  assert.ok(rt.closedFrac > 0.95, `text closed ${rt.closedFrac}`);

  // White card with a line of text above a large colourful "photo".
  const card = image(120, 80, (x, y) =>
    x > 20 && x < 100 && y > 15 && y < 65
      ? [(x * 7) % 255, (y * 5) % 255, 120]
      : y >= 5 && y < 8 && x > 10 && x < 110 && x % 4 !== 0
        ? [0, 0, 0]
        : [255, 255, 255],
  );
  const pc = decode(card);
  const rc = pageRegion(pc, labPlanes(pc));
  const photoShare = (79 * 49) / (120 * 80);
  close(rc.closedFrac, 1 - photoShare, 0.06, "card region");
});

test("Chromium tree inverts a two-colour image and keeps a photo", () => {
  const twoTone = image(64, 64, (x) => (x % 8 < 2 ? [0, 0, 0] : [255, 255, 255]));
  assert.equal(chromiumDecision(chromiumFeatures(twoTone)).invert, true);
  let s = 7;
  const rand = () => ((s = (s * 1103515245 + 12345) & 0x7fffffff) % 256);
  const noise = image(64, 64, () => [rand(), rand(), rand()]);
  assert.equal(chromiumDecision(chromiumFeatures(noise)).invert, false);
});

test("auto sends a text screenshot to the matte and meets T1 and T2", () => {
  const text = image(200, 120, (x, y) =>
    y % 12 < 2 && x > 10 && x < 190 ? [15, 20, 25] : [255, 255, 255],
  );
  const r = processImage(text, { bg: "#000000", text: "#e7e9ea" }, ["auto"], 0.3);
  assert.equal(r.decision.label, "text");
  assert.equal(r.results.auto.via, "matte");
  assert.ok(r.results.auto.metrics.t1 && r.results.auto.metrics.t2, JSON.stringify(r.results.auto.metrics));
});

test("DECODE and encode8 agree", () => {
  for (let i = 0; i < 256; i++) assert.equal(encode8(DECODE[i]), i);
});

test("pageRegion fills bold ink but not a dark photo without a light border", () => {
  // Bold 12px-thick black bar on white: a hole the old closing missed.
  const bold = image(120, 80, (x, y) => (y > 30 && y < 42 && x > 10 && x < 110 ? [0, 0, 0] : [255, 255, 255]));
  const pb = decode(bold);
  assert.ok(pageRegion(pb, labPlanes(pb)).closedFrac > 0.99);
  // Dark grey-scale image with no light border: nothing is page.
  const dark = image(60, 40, (x) => [x * 2, x * 2, x * 2]);
  const pd = decode(dark);
  assert.equal(pageRegion(pd, labPlanes(pd)).closedFrac, 0);
});

test("auto never inverts a dark-mode screenshot with bright text", () => {
  const dark = image(200, 120, (x, y) => (y % 12 < 2 && x > 10 && x < 190 ? [255, 255, 255] : [3, 3, 3]));
  const r = processImage(dark, { bg: "#000000", text: "#e7e9ea" }, ["auto"], 0.3);
  assert.equal(r.decision.label, "dark");
  assert.notEqual(r.results.auto.via, "invertRange");
  assert.ok(r.results.auto.metrics.meanY < 0.2);
});

test("pageRegion rejects textured light regions (snow) and blank white sky", () => {
  let seed = 3;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 1000) / 1000;
  // Light, neutral, textured "snow" on top, dark rock below.
  const snow = image(120, 80, (x, y) => {
    if (y < 40) { const v = 215 + Math.round(rand() * 40); return [v, v, v]; }
    return [60 + (x % 30), 50, 40];
  });
  const ps = decode(snow);
  assert.equal(pageRegion(ps, labPlanes(ps)).isPage, false, "snow");
  // Flat white sky without any ink above a photo.
  const sky = image(120, 80, (x, y) => (y < 30 ? [255, 255, 255] : [(x * 7) % 255, (y * 5) % 255, 120]));
  const pk = decode(sky);
  assert.equal(pageRegion(pk, labPlanes(pk)).isPage, false, "sky");
});

test("pageRegion treats thin coloured chart lines as ink", () => {
  const chart = image(160, 100, (x, y) => {
    if (Math.abs(y - (80 - x / 3)) < 1.2) return [220, 40, 40];
    if (Math.abs(y - (60 - x / 5)) < 1.2) return [40, 90, 220];
    if (y === 90 || x === 10) return [0, 0, 0];
    return [255, 255, 255];
  });
  const pc = decode(chart);
  const r = pageRegion(pc, labPlanes(pc));
  assert.ok(r.isPage);
  assert.ok(r.closedFrac > 0.99, `closed ${r.closedFrac}`);
});

test("night dims photos by the photo gain and inverts paper", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  // Bright textured photo: highlights land at the white level (brightness(.6)
  // of white, Y ~ 0.32), so it is dimmed more than a dark photo, which is
  // capped at darkMax (brightness(.8), gain ~ 0.6). Neither is inverted.
  let seed = 9;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 60);
  const bright = image(80, 60, () => { const v = 190 + rand(); return [v, v - 10, v - 20]; });
  const rb = processImage(bright, ctx, ["night", "none"], 0.3);
  close(rb.results.night.metrics.p99Y, 0.32, 0.03, "bright photo highlights");
  const dark = image(80, 60, () => { const v = 30 + rand(); return [v, v - 10, v - 20]; });
  const rd = processImage(dark, ctx, ["night", "none"], 0.3);
  close(rd.results.night.gain, 0.6, 0.02, "dark photo gain");
  assert.ok(rb.results.night.gain < rd.results.night.gain);
  // Text on white: inverted.
  const text = image(200, 120, (x, y) => (y % 12 < 2 && x > 10 && x < 190 ? [15, 20, 25] : [255, 255, 255]));
  const rt = processImage(text, ctx, ["night", "none"], 0.3);
  const m = rt.results.night.metrics;
  assert.ok(rt.features.isPage === 1 && m.t1 && m.t2);
  assert.ok(m.meanY < rt.results.none.metrics.meanY / 5, `mean ${m.meanY}`);
  // Dark coloured logo on transparency: dimmed, keeps its hue (not inverted to a light colour).
  const logo = image(40, 40, (x, y) => (Math.hypot(x - 20, y - 20) < 10 ? [120, 20, 20, 255] : [0, 0, 0, 0]));
  const rl = processImage(logo, ctx, ["night"], 0.3);
  const d = rl.results.night.rgba.data;
  const c = (20 * 40 + 20) * 4;
  assert.ok(d[c] < 120 && d[c] > d[c + 1], `centre ${d[c]},${d[c + 1]},${d[c + 2]}`);
});

test("whites dims only the white of a text screenshot, without inverting", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  const text = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const r = processImage(text, ctx, ["whites"], 0.3);
  const d = r.results.whites.rgba.data;
  // 75 % white: between brightness(.6) at 10 % and brightness(.4) at 90 %.
  assert.ok(d[0] < 140 && d[0] > 102, `paper ${d[0]}`);
  const ink = (0 * 200 + 50) * 4;
  assert.equal(d[ink], 0, "black ink unchanged");
  assert.match(r.results.whites.note, /white 7\d%/);
  // Almost all white: plain brightness(.4), so white -> 102 and greys scale.
  const page = image(200, 120, (x, y) => (y === 60 && x > 10 && x < 30 ? [0, 0, 0] : x === 100 && y < 4 ? [128, 128, 128] : [255, 255, 255]));
  const rp = processImage(page, ctx, ["whites"], 0.3);
  const dp = rp.results.whites.rgba.data;
  close(dp[0], 102, 2, "mostly white -> brightness(.4)");
  close(dp[100 * 4], Math.round(128 * 0.4), 3, "grey scales with it");
  // A little white (12 %): mid-grey stays below the knee, unchanged.
  const grey = image(100, 60, (x) => (x < 12 ? [255, 255, 255] : x < 22 ? [0, 0, 0] : [90, 90, 90]));
  const rg = processImage(grey, ctx, ["whites"], 0.3);
  assert.equal(rg.results.whites.rgba.data[(10 * 100 + 80) * 4], 90);
});

test("textInvert inverts a text screenshot with text no brighter than #999, and dims pale photos hard", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  const text = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const r = processImage(text, ctx, ["textInvert"], 0.3);
  const d = r.results.textInvert.rgba.data;
  assert.ok(d[0] < 10, `paper -> page bg, got ${d[0]}`);
  const ink = (0 * 200 + 50) * 4;
  assert.ok(d[ink] > 120 && d[ink] <= 155, `ink -> light grey <= #999, got ${d[ink]}`);
  // Pale textured photo, no page: highlights well below brightness(.6) of white.
  let seed = 5;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 40);
  const pale = image(80, 60, () => { const v = 200 + rand(); return [v - 10, v - 5, v]; });
  const rp = processImage(pale, ctx, ["textInvert"], 0.3);
  assert.ok(rp.results.textInvert.metrics.p99Y < 0.2, `p99 ${rp.results.textInvert.metrics.p99Y}`);
});

test("textInvert keeps the lightness of coloured text instead of inverting it", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  // Light-blue "link" text and black text on white.
  const img = image(200, 120, (x, y) =>
    y % 12 < 3 && x > 10 && x < 100 ? [0, 0, 0] : y % 12 < 3 && x >= 100 && x < 190 ? [80, 150, 220] : [255, 255, 255]);
  const r = processImage(img, ctx, ["textInvert"], 0.3);
  const d = r.results.textInvert.rgba.data;
  const blue = (0 * 200 + 150) * 4;
  assert.ok(d[blue + 2] > 150 && d[blue + 2] > d[blue], `blue stays light blue, got ${d[blue]},${d[blue + 1]},${d[blue + 2]}`);
});

test("pageRegion counts the white inside a flat ring diagram as page, not a photo in a card", () => {
  // Thick flat teal ring on white with a small black "0" inside it.
  const ring = image(160, 120, (x, y) => {
    const r = Math.hypot(x - 80, y - 60);
    if (r > 30 && r < 45) return [120, 210, 200];
    if (Math.abs(x - 80) < 3 && Math.abs(y - 60) < 5) return [0, 0, 0];
    return [255, 255, 255];
  });
  const pr = decode(ring);
  const rr = pageRegion(pr, labPlanes(pr));
  const at = (x, y) => rr.closed[y * 160 + x];
  assert.equal(at(80, 45), 1, "white inside the ring is page");
  assert.equal(at(80, 60), 1, "text inside the ring is ink");
  assert.equal(at(80 + 37, 60), 0, "the thick ring itself is not page");
  // A textured photo with a white patch inside a white card: the patch stays photo.
  let seed = 11;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 80);
  const card = image(160, 120, (x, y) => {
    if (y >= 5 && y < 8 && x > 10 && x < 150 && x % 4) return [0, 0, 0];
    if (x > 30 && x < 130 && y > 20 && y < 110) {
      if (x > 60 && x < 100 && y > 50 && y < 80) return [255, 255, 255];
      const v = 60 + rand(); return [v + 40, v, v - 30];
    }
    return [255, 255, 255];
  });
  const pc = decode(card);
  const rc = pageRegion(pc, labPlanes(pc));
  assert.equal(rc.closed[65 * 160 + 80], 0, "white patch inside a photo stays photo");
});

test("textInvert caps every channel of a kept colour at the text level", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  // Vivid red dots and black text on white.
  const img = image(200, 120, (x, y) =>
    y % 12 < 3 && x > 10 && x < 100 ? [0, 0, 0] : y % 12 < 3 && x >= 100 && x < 190 ? [234, 28, 45] : [255, 255, 255]);
  const r = processImage(img, ctx, ["textInvert"], 0.3);
  const d = r.results.textInvert.rgba.data;
  const ink = (0 * 200 + 50) * 4;
  const red = (0 * 200 + 150) * 4;
  assert.ok(d[red] <= d[ink] + 2, `red channel ${d[red]} <= text ${d[ink]}`);
  assert.ok(d[red] > 3 * d[red + 1], `still red: ${d[red]},${d[red + 1]},${d[red + 2]}`);
});

test("pageRegion keeps white letters on a flat cartoon with the picture", () => {
  // Flat two-tone "cartoon" panel inside a white page with a text line,
  // with small white letter blocks on the panel.
  const img = image(200, 160, (x, y) => {
    if (y >= 5 && y < 8 && x > 10 && x < 190 && x % 4) return [0, 0, 0];
    if (x > 20 && x < 180 && y > 20 && y < 150) {
      const letter = y > 60 && y < 75 && x > 40 && x < 160 && x % 20 < 10;
      if (letter) return [255, 255, 255];
      return x < 100 ? [60, 60, 90] : [150, 160, 170];
    }
    return [255, 255, 255];
  });
  const p = decode(img);
  const r = pageRegion(p, labPlanes(p));
  assert.equal(r.closed[67 * 200 + 45], 0, "white letter stays picture");
  assert.equal(r.closed[2 * 200 + 5], 1, "outer page is page");
});

test("textInvert leaves no light seam between page and photo", () => {
  const ctx = { bg: "#000000", text: "#e7e9ea" };
  let seed = 3;
  const rand = () => ((seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 60);
  // White page with a text line, a textured photo, and a 1px off-white
  // column (anti-aliasing) at the photo's right edge.
  const img = image(200, 120, (x, y) => {
    if (y >= 5 && y < 8 && x > 10 && x < 190 && x % 4) return [0, 0, 0];
    if (x >= 20 && x < 100 && y > 20 && y < 110) { const v = 60 + rand(); return [v + 30, v, v - 20]; }
    if (x === 100 && y > 20 && y < 110) return [205, 205, 208];
    return [255, 255, 255];
  });
  const r = processImage(img, ctx, ["textInvert"], 0.3);
  const d = r.results.textInvert.rgba.data;
  const at = (x, y) => d[(y * 200 + x) * 4 + 1];
  for (let y = 30; y < 100; y += 10) {
    const seam = Math.max(at(100, y), at(101, y));
    const right = at(110, y);
    assert.ok(seam <= right + 40, `seam ${seam} vs page ${right} at y=${y}`);
  }
});
