// Runs the package the way a host does. The corpus test compares textInvert
// with the JS reference of tag 0.1.0 (`make golden` writes target/golden-js);
// it is skipped when the corpus or the goldens are missing.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { init, dim, Dimmer, version } from "midnight-dimsum";
import { readPam } from "../../../scripts/pam.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
await init();

function image(w, h, fn) {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) data.set([...fn(x, y), 255], (y * w + x) * 4);
  return { width: w, height: h, data };
}

test("version", () => assert.equal(version, "0.1.0"));

test("a text screenshot turns dark with light text", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const r = dim(img);
  assert.equal(r.info.applied, "textInvert");
  assert.ok(r.data[0] < 10, `paper ${r.data[0]}`);
  const ink = 50 * 4;
  assert.ok(r.data[ink] > 120 && r.data[ink] <= 155, `ink ${r.data[ink]}`);
  assert.ok(r.info.textZone > 0.9);
  assert.equal(img.data[0], 255, "input untouched");
});

test("processInPlace, Uint8Array input, theme and options", () => {
  const img = image(64, 64, () => [240, 240, 240]);
  const data = new Uint8Array(img.data.buffer);
  const d = new Dimmer({ theme: "x-dim", white: 0.5, transform: "whites" });
  const info = d.processInPlace({ width: 64, height: 64, data });
  d.free();
  assert.equal(info.applied, "whites");
  assert.ok(data[0] < 240);
});

test("bad input throws", () => {
  assert.throws(() => dim({ width: 10, height: 10, data: new Uint8Array(3) }), /buffer must be/);
  assert.throws(() => dim(image(2, 2, () => [0, 0, 0]), { bg: "red" }), /bad colour/);
  assert.throws(() => dim(image(2, 2, () => [0, 0, 0]), { transform: "nope" }), /unknown transform/);
});

const pam = `${root}corpus/pam`;
const golden = `${root}target/golden-js`;
test("matches the 0.1.0 reference on the corpus", { skip: !existsSync(pam) || !existsSync(golden) }, () => {
  const d = new Dimmer();
  let n = 0;
  for (const f of readdirSync(pam).filter((f) => f.endsWith(".pam"))) {
    const ref = `${golden}/${f.replace(/\.pam$/, ".textInvert.pam")}`;
    if (!existsSync(ref)) continue;
    const out = d.process(readPam(`${pam}/${f}`));
    const want = readPam(ref);
    assert.equal(Buffer.compare(Buffer.from(out.data), Buffer.from(want.data)), 0, `${f} differs`);
    n++;
  }
  d.free();
  assert.ok(n > 100, `compared ${n}`);
});
