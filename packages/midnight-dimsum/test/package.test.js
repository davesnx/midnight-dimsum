// Runs the package the way a host does. The corpus test compares textInvert
// with the Rust crate's output (`make pkg-test` writes target/golden-now);
// it is skipped when the corpus or that output is missing.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dim, version } from "midnight-dimsum";
import { readPam } from "../../../scripts/pam.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));

function image(w, h, fn) {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) data.set([...fn(x, y), 255], (y * w + x) * 4);
  return { width: w, height: h, data };
}

test("version", () => assert.equal(version, "0.0.4"));

test("a text screenshot turns dark with light text", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const r = dim(img);
  assert.ok(r.data[0] < 10, `paper ${r.data[0]}`);
  const ink = 50 * 4;
  assert.ok(r.data[ink] > 120 && r.data[ink] <= 155, `ink ${r.data[ink]}`);
  assert.ok(r.info.textZone > 0.9);
  assert.equal(img.data[0], 255, "input untouched");
  assert.ok(dim(img, { brightness: 0.8 }).data[ink] > 195);
  assert.equal(dim(img, { brightness: 0.8, text: "#777777" }).data[ink], 119);
  assert.equal(dim(img).data[ink], r.data[ink]);
});

test("inPlace, Buffer input", () => {
  const img = image(64, 64, () => [240, 240, 240]);
  const data = Buffer.from(img.data.buffer);
  const r = dim({ width: 64, height: 64, data }, { inPlace: true });
  assert.equal(r.data.buffer, data.buffer, "no copy");
  assert.ok(data[0] < 240);
});

test("the default page is X Lights out", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const lightsOut = dim(img, { background: "#000000", text: "#e7e9ea" });
  assert.deepEqual(dim(img).data, lightsOut.data);
});

test("background sets the colour the paper turns into", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const r = dim(img, { background: "#15202b", text: "#f7f9f9" });
  assert.deepEqual([...r.data.subarray(0, 3)], [0x15, 0x20, 0x2b]);
});

test("bad input throws", () => {
  for (const brightness of [-0.1, 1.1, NaN, "0.8"]) {
    assert.throws(() => dim(image(2, 2, () => [0, 0, 0]), { brightness }), /brightness/);
  }
  assert.throws(() => dim({ width: 10, height: 10, data: new Uint8Array(3) }), /buffer must be/);
  assert.throws(() => dim(image(2, 2, () => [0, 0, 0]), { background: "red" }), /bad colour/);
});

const pam = `${root}corpus/pam`;
const golden = `${root}target/golden-now`;
test("matches the Rust crate on the corpus", { skip: !existsSync(pam) || !existsSync(golden) }, () => {
  let n = 0;
  for (const f of readdirSync(pam).filter((f) => f.endsWith(".pam"))) {
    const ref = `${golden}/${f.replace(/\.pam$/, ".textInvert.pam")}`;
    if (!existsSync(ref)) continue;
    const out = dim(readPam(`${pam}/${f}`));
    const want = readPam(ref);
    assert.equal(Buffer.compare(Buffer.from(out.data), Buffer.from(want.data)), 0, `${f} differs`);
    n++;
  }
  assert.ok(n > 100, `compared ${n}`);
});
