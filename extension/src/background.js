if (typeof importScripts === "function") importScripts("wasm/midnight_dimsum_js.js");

const api = globalThis.browser ?? globalThis.chrome;
const MIN_SIDE = 64;
const MAX_SIDE = 2048;
const CACHE_CHARS = 32 * 1024 * 1024;

const ready = wasm_bindgen({ module_or_path: "wasm/midnight_dimsum_js_bg.wasm" });
let engine;
const cache = new Map();
let cached = 0;

api.runtime.onMessage.addListener((msg, _sender, reply) => {
  if (msg?.type !== "dim") return false;
  result(msg).then(reply, (e) => reply({ error: String(e) }));
  return true;
});

function result(msg) {
  const key = `${msg.url}|${msg.bg}|${msg.text}|${msg.red}`;
  const hit = cache.get(key);
  if (hit) {
    cache.delete(key);
    cache.set(key, hit);
    return hit.promise;
  }
  const entry = { promise: dim(msg), chars: 0 };
  cache.set(key, entry);
  entry.promise.then(
    (r) => {
      if (cache.get(key) !== entry) return;
      entry.chars = r.dataUrl?.length ?? 0;
      cached += entry.chars;
      for (const [k, e] of cache) {
        if (cached <= CACHE_CHARS || e === entry) break;
        cache.delete(k);
        cached -= e.chars;
      }
    },
    () => {
      if (cache.get(key) === entry) cache.delete(key);
    },
  );
  return entry.promise;
}

function animated(b) {
  const text = (i, n) => String.fromCharCode(...b.subarray(i, i + n));
  const u32 = (i) => ((b[i] << 24) | (b[i + 1] << 16) | (b[i + 2] << 8) | b[i + 3]) >>> 0;
  if (text(0, 4) === "GIF8") return true;
  if (b[0] === 0x89 && text(1, 3) === "PNG") {
    for (let i = 8; i + 8 <= b.length; i += 12 + u32(i)) {
      const type = text(i + 4, 4);
      if (type === "acTL") return true;
      if (type === "IDAT") return false;
    }
    return false;
  }
  if (text(0, 4) === "RIFF" && text(8, 4) === "WEBP") return text(12, 4) === "VP8X" && (b[20] & 0x02) !== 0;
  if (text(4, 4) === "ftyp") {
    const end = Math.min(u32(0), b.length);
    for (let i = 8; i + 4 <= end; i += 4) if (text(i, 4) === "avis") return true;
  }
  return false;
}

async function dim({ url, bg, text, red }) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`HTTP ${res.status} for ${url}`);
  const blob = await res.blob();
  if (/svg/.test(blob.type)) return { skip: "type" };
  if (animated(new Uint8Array(await blob.slice(0, 4096).arrayBuffer()))) return { skip: "animated" };
  let bitmap;
  try {
    bitmap = await createImageBitmap(blob);
  } catch {
    return { skip: "decode" };
  }
  const scale = Math.min(1, MAX_SIDE / Math.max(bitmap.width, bitmap.height));
  const width = Math.round(bitmap.width * scale);
  const height = Math.round(bitmap.height * scale);
  if (Math.min(width, height) < MIN_SIDE) {
    bitmap.close();
    return { skip: "small" };
  }
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  ctx.drawImage(bitmap, 0, 0, width, height);
  bitmap.close();
  const image = ctx.getImageData(0, 0, width, height);
  await ready;
  engine ??= new wasm_bindgen.Engine();
  engine.setPage(bg, text);
  engine.setRedFilter(red);
  const t0 = performance.now();
  engine.process(width, height, new Uint8Array(image.data.buffer), "textInvert").free();
  const ms = performance.now() - t0;
  ctx.putImageData(image, 0, 0);
  const png = new Uint8Array(await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer());
  let s = "";
  for (let i = 0; i < png.length; i += 0x8000) s += String.fromCharCode(...png.subarray(i, i + 0x8000));
  return { dataUrl: `data:image/png;base64,${btoa(s)}`, width, height, ms };
}
