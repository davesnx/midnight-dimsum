if (typeof importScripts === "function") importScripts("wasm/midnight_dimsum_js.js");

const api = globalThis.browser ?? chrome;
const MIN_SIDE = 64;
const MAX_PIXELS = 4 * 1024 * 1024;
const MAX_DECODE = 64 * 1024 * 1024;

const ready = wasm_bindgen({ module_or_path: "wasm/midnight_dimsum_js_bg.wasm" });
let engine;

api.action.onClicked.addListener(openSettings);

function openSettings(tab) {
  return api.tabs.create({ url: "settings.html", windowId: tab.windowId, openerTabId: tab.id });
}

api.runtime.onMessage.addListener((msg, _sender, reply) => {
  if (msg?.type === "report") {
    openIssue().then(reply, () => reply(false));
    return true;
  }
  if (msg?.type !== "dim") return false;
  dim(msg).then(reply, (e) => reply({ error: String(e) }));
  return true;
});

async function openIssue() {
  if ((await api.storage.local.get("devMode")).devMode !== true) return false;
  await api.tabs.create({ url: "https://github.com/davesnx/midnight-dimsum/issues/new?title=Image+report" });
  return true;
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

function fits(width, height, size) {
  if (size.exact) return width === size.width && height === size.height;
  const ratio = size.width / size.height;
  return Math.abs(width / height - ratio) <= ratio * (0.01 + 1 / Math.min(size.width, size.height));
}

async function dim({ file, mime, bg, text, size, strength }) {
  const bytes = Uint8Array.fromBase64(file);
  if (animated(bytes)) return { skip: "animated" };
  if (size?.exact && size.width * size.height > MAX_DECODE) return { skip: "too large" };
  if (/svg/.test(mime)) return { skip: "type" };
  const blob = new Blob([bytes], { type: mime });
  let bitmap;
  try {
    bitmap = await createImageBitmap(blob);
  } catch {
    return { skip: "decode" };
  }
  if (bitmap.width * bitmap.height > MAX_DECODE) {
    bitmap.close();
    return { skip: "too large" };
  }
  if (size && !fits(bitmap.width, bitmap.height, size)) {
    bitmap.close();
    return { skip: "different image" };
  }
  const scale = Math.min(1, Math.sqrt(MAX_PIXELS / (bitmap.width * bitmap.height)));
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
  engine.setBrightness(strength === "gentle" ? 0.75 : strength === "strong" ? 0.45 : 0.6);
  engine.setDarkMax(strength === "gentle" ? 0.9 : strength === "strong" ? 0.7 : 0.8);
  const t0 = performance.now();
  engine.dim(width, height, new Uint8Array(image.data.buffer), "latest").free();
  const ms = performance.now() - t0;
  ctx.putImageData(image, 0, 0);
  const png = new Uint8Array(await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer());
  return { dataUrl: `data:image/png;base64,${png.toBase64()}`, width, height, scaled: scale < 1, ms };
}
