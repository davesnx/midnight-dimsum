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

  // White card with a large colourful "photo" in the middle.
  const card = image(120, 80, (x, y) =>
    x > 20 && x < 100 && y > 15 && y < 65
      ? [(x * 7) % 255, (y * 5) % 255, 120]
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
