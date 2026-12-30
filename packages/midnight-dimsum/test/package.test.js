// Runs the package the way a host does. The corpus test compares textInvert
// with the Rust crate's output (`make pkg-test` writes target/golden-now);
// it is skipped when the corpus or that output is missing.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createReadStream, existsSync, readdirSync } from "node:fs";
import { Readable } from "node:stream";
import { fileURLToPath } from "node:url";
import * as Dimsum from "midnight-dimsum";
import { readPam } from "../../../scripts/pam.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));

function image(w, h, fn) {
  const data = new Uint8ClampedArray(w * h * 4);
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) data.set([...fn(x, y), 255], (y * w + x) * 4);
  return { width: w, height: h, data };
}

function ok(result) {
  assert.equal(result.status, "ok", result.error?.message);
  return result.value;
}

function failure(result, tag) {
  assert.equal(result.status, "error");
  assert.equal(result.error._tag, tag);
  assert.ok(result.error.message);
  return result.error;
}

test("version", () => assert.equal(Dimsum.version, "0.0.4"));

test("a text screenshot turns dark with light text", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const { data, width, height } = img;
  const r = ok(Dimsum.pixels(data, { width, height }));
  assert.ok(r.data[0] < 10, `paper ${r.data[0]}`);
  const ink = 50 * 4;
  assert.ok(r.data[ink] > 120 && r.data[ink] <= 155, `ink ${r.data[ink]}`);
  assert.ok(r.info.textZone > 0.9);
  assert.equal(img.data[0], 255, "input untouched");
  assert.ok(ok(Dimsum.pixels(data, { width, height, brightness: 0.8 })).data[ink] > 195);
  assert.equal(ok(Dimsum.pixels(data, { width, height, brightness: 0.8, text: "#777777" })).data[ink], 119);
  assert.equal(ok(Dimsum.pixels(data, { width, height })).data[ink], r.data[ink]);
});

test("one blue step crosses the paper chroma threshold", () => {
  for (const [blue, textZone] of [[216, undefined], [217, 1]]) {
    const { data, width, height } = image(64, 64, (x, y) =>
      x >= 24 && x < 40 && y >= 24 && y < 40 ? [0, 0, 0] : [255, 255, blue],
    );
    assert.equal(ok(Dimsum.pixels(data, { width, height })).info.textZone, textZone);
  }
});

test("inPlace, Buffer input", () => {
  const img = image(64, 64, () => [240, 240, 240]);
  const data = Buffer.from(img.data.buffer);
  const r = ok(Dimsum.pixels(data, { width: 64, height: 64, inPlace: true }));
  assert.equal(r.data.buffer, data.buffer, "no copy");
  assert.ok(data[0] < 240);
});

test("redFilter only affects the current call", () => {
  const { data, width, height } = image(100, 100, () => [255, 0, 0]);
  const normal = ok(Dimsum.pixels(data, { width, height }));
  const filtered = ok(Dimsum.pixels(data, { width, height, redFilter: true }));
  assert.ok(filtered.data[0] < normal.data[0]);
  assert.deepEqual(ok(Dimsum.pixels(data, { width, height })).data, normal.data);
});

test("the default page is X Lights out", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const { data, width, height } = img;
  const lightsOut = ok(Dimsum.pixels(data, { width, height, background: "#000000", text: "#e7e9ea" }));
  assert.deepEqual(ok(Dimsum.pixels(data, { width, height })).data, lightsOut.data);
});

test("background sets the colour the paper turns into", () => {
  const img = image(200, 120, (x, y) => (y % 12 < 3 && x > 10 && x < 190 ? [0, 0, 0] : [255, 255, 255]));
  const { data, width, height } = img;
  const r = ok(Dimsum.pixels(data, { width, height, background: "#15202b", text: "#f7f9f9" }));
  assert.deepEqual([...r.data.subarray(0, 3)], [0x15, 0x20, 0x2b]);
});

test("invalid pixels and settings return tagged errors without modifying input", () => {
  const data = new Uint8Array(16).fill(255);
  const options = { width: 2, height: 2, inPlace: true };
  for (const brightness of [-0.1, 1.1, NaN, "0.8"]) {
    const error = failure(Dimsum.pixels(data, { ...options, brightness }), "InvalidBrightness");
    assert.equal(error.brightness, brightness);
  }
  failure(Dimsum.pixels(data, { ...options, width: 2.5 }), "InvalidDimensions");
  const size = failure(Dimsum.pixels(data, { ...options, width: 3 }), "InvalidBuffer");
  assert.deepEqual([size.expected, size.actual], [24, 16]);
  assert.equal(failure(Dimsum.pixels(data, { ...options, text: "red" }), "InvalidColor").color, "red");
  assert.ok(data.every((byte) => byte === 255));
});

test("encoded bytes and chunked streams produce the same PNG with independent settings", async () => {
  const webp = Buffer.from("UklGRjgAAABXRUJQVlA4TCwAAAAvx8AdAA8w//M///MfeFDaSAqEo/+O6GwtP45E9F9AUGiCF6j4GBUd6BV9BA==", "base64");
  const stream = Readable.from([webp.subarray(0, 3), webp.subarray(3)]);
  const [png, other] = (await Promise.all([
    Dimsum.image(stream),
    Dimsum.image(webp, { background: "#334455", brightness: 0.2 }),
  ])).map(ok);
  assert.ok(Buffer.isBuffer(png));
  assert.equal(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");
  assert.equal(png.readUInt32BE(16), 200);
  assert.equal(png.readUInt32BE(20), 120);
  failure(await Dimsum.image(webp, { brightness: 2 }), "InvalidBrightness");
  failure(await Dimsum.image(png.subarray(0, 12)), "DecodeError");
  assert.deepEqual(png, ok(await Dimsum.image(new Uint8Array(webp))));
  assert.notDeepEqual(other, png);
});

test("invalid options leave the input stream untouched", async () => {
  let read = false;
  async function* input() {
    read = true;
    yield Buffer.from("unused");
  }
  failure(await Dimsum.image(input(), { brightness: 2 }), "InvalidBrightness");
  assert.equal(read, false);
  failure(await Dimsum.image(`${root}missing.png`, { text: "red" }), "InvalidColor");
});

test("encoded input distinguishes unsupported formats, read errors and size limits", async () => {
  failure(await Dimsum.image(Buffer.from("broken")), "UnsupportedFormat");
  const missing = failure(await Dimsum.image(createReadStream(`${root}missing.png`)), "ReadError");
  assert.equal(missing.cause.code, "ENOENT");
  failure(await Dimsum.image(Readable.from(["text"])), "ReadError");
  const oversized = Readable.from([Buffer.alloc(16 * 1024 * 1024), Buffer.alloc(1)]);
  assert.equal(failure(await Dimsum.image(oversized), "ImageTooLarge").unit, "bytes");
});

const pam = `${root}corpus/pam`;
const golden = `${root}target/golden-now`;
test("matches the Rust crate on the corpus", { skip: !existsSync(pam) || !existsSync(golden) }, () => {
  let n = 0;
  for (const f of readdirSync(pam).filter((f) => f.endsWith(".pam"))) {
    const ref = `${golden}/${f.replace(/\.pam$/, ".textInvert.pam")}`;
    if (!existsSync(ref)) continue;
    const { data, width, height } = readPam(`${pam}/${f}`);
    const out = ok(Dimsum.pixels(data, { width, height }));
    const want = readPam(ref);
    assert.equal(Buffer.compare(Buffer.from(out.data), Buffer.from(want.data)), 0, `${f} differs`);
    n++;
  }
  assert.ok(n > 100, `compared ${n}`);
});
