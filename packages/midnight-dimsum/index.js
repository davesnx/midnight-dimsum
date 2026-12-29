// Node only. Loads the wasm (crates/midnight-dimsum-js) synchronously at import time, so
// there is no init step; one engine is reused by every call.
import { Buffer } from "node:buffer";
import { createReadStream, readFileSync } from "node:fs";
import { initSync, Engine, ImageFailure } from "./wasm/midnight_dimsum_js.js";

initSync({ module: readFileSync(new URL("./wasm/midnight_dimsum_js_bg.wasm", import.meta.url)) });

export const version = "0.0.4";

const engine = new Engine();

function failure(_tag, message, details) {
  return { status: "error", error: { _tag, message, ...details } };
}

function settings({ brightness = 0.6, background = "#000000", text = "#e7e9ea", redFilter = false }) {
  if (!Number.isFinite(brightness) || brightness < 0 || brightness > 1)
    return failure("InvalidBrightness", "brightness must be between 0 and 1", { brightness });
  for (const color of [background, text]) {
    if (typeof color !== "string" || !/^#?[0-9a-f]{6}$/i.test(color))
      return failure("InvalidColor", "expected a colour in #rrggbb format", { color });
  }
  return { status: "ok", value: { brightness, background, text, redFilter } };
}

function configure({ brightness, background, text, redFilter }) {
  engine.setBrightness(brightness);
  engine.setRedFilter(redFilter);
  engine.setPage(background, text);
}

const maxBytes = 16 * 1024 * 1024;

function tooManyBytes() {
  return failure("ImageTooLarge", "image exceeds 16 MiB", { limit: maxBytes, unit: "bytes" });
}

async function readImage(stream) {
  if (typeof stream?.[Symbol.asyncIterator] !== "function")
    throw new TypeError("expected a file path, Uint8Array or readable byte stream");
  let data = Buffer.alloc(0);
  let length = 0;
  for await (const chunk of stream) {
    if (!(chunk instanceof Uint8Array)) throw new TypeError("expected a binary stream");
    const end = length + chunk.length;
    if (end > maxBytes) return tooManyBytes();
    if (end > data.length) {
      const next = Buffer.alloc(Math.min(maxBytes, Math.max(end, data.length * 2)));
      next.set(data);
      data = next;
    }
    data.set(chunk, length);
    length = end;
  }
  return { status: "ok", value: data.subarray(0, length) };
}

export async function image(input, options = {}) {
  const config = settings(options);
  if (config.status === "error") return config;
  let bytes = input;
  if (!(input instanceof Uint8Array)) {
    try {
      const result = await readImage(typeof input === "string" ? createReadStream(input) : input);
      if (result.status === "error") return result;
      bytes = result.value;
    } catch (cause) {
      return failure("ReadError", "could not read image", { cause });
    }
  }
  if (bytes.length > maxBytes) return tooManyBytes();
  configure(config.value);
  try {
    const png = engine.image(bytes);
    return { status: "ok", value: Buffer.from(png.buffer, png.byteOffset, png.byteLength) };
  } catch (error) {
    if (!(error instanceof ImageFailure)) throw error;
    const { tag, message } = error;
    error.free();
    if (tag === "ImageTooLarge")
      return failure(tag, message, { limit: 4194304, unit: "pixels" });
    if (tag === "UnsupportedFormat") return failure(tag, message);
    const action = tag === "DecodeError" ? "decode image" : "encode PNG";
    return failure(tag, `could not ${action}: ${message}`, { cause: message });
  }
}

export function pixels(input, options = {}) {
  const { width, height } = options;
  if (!Number.isSafeInteger(width) || width <= 0 || !Number.isSafeInteger(height) || height <= 0)
    return failure("InvalidDimensions", "width and height must be positive integers", { width, height });
  const expected = width * height * 4;
  if (!(input instanceof Uint8Array || input instanceof Uint8ClampedArray) || input.length !== expected)
    return failure("InvalidBuffer", "expected packed RGBA8 pixels", { expected, actual: input?.byteLength ?? 0 });
  const config = settings(options);
  if (config.status === "error") return config;
  configure(config.value);
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  const data = options.inPlace ? bytes : new Uint8Array(bytes);
  const i = engine.dim(width, height, data, "textInvert");
  const info = { textZone: i.textZone, lightShare: i.lightShare, level: i.level, gain: i.gain };
  i.free();
  return { status: "ok", value: { width, height, data, info } };
}
