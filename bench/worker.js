// Decodes, downsizes and processes one image off the main thread.
const engine = import("./dimsum.js");

const bitmaps = new Map(); // url@maxSide -> ImageData, reused across settings

async function load(url, maxSide) {
  const key = `${url}@${maxSide}`;
  if (bitmaps.has(key)) return bitmaps.get(key);
  const blob = await (await fetch(url)).blob();
  const probe = await createImageBitmap(blob);
  const scale = Math.min(1, maxSide / Math.max(probe.width, probe.height));
  const w = Math.max(1, Math.round(probe.width * scale));
  const h = Math.max(1, Math.round(probe.height * scale));
  const bmp =
    scale < 1
      ? await createImageBitmap(blob, { resizeWidth: w, resizeHeight: h, resizeQuality: "high" })
      : probe;
  const canvas = new OffscreenCanvas(w, h);
  const g = canvas.getContext("2d", { willReadFrequently: true });
  g.drawImage(bmp, 0, 0);
  const data = g.getImageData(0, 0, w, h);
  const entry = { data, natural: [probe.width, probe.height] };
  if (bitmaps.size > 64) bitmaps.delete(bitmaps.keys().next().value);
  bitmaps.set(key, entry);
  return entry;
}

self.onmessage = async (e) => {
  const { job, url, maxSide, settings, ids, feedWidth, viewport, ref } = e.data;
  try {
    const { processImage } = await engine;
    const { data, natural } = await load(url, maxSide);
    // Feeds show images at the column width, cropped to ~1.5x that height.
    const shownH = Math.min((feedWidth * data.height) / data.width, feedWidth * 1.5);
    const areaFrac = Math.min(1, (feedWidth * shownH) / (viewport[0] * viewport[1]));
    const r = processImage(
      { width: data.width, height: data.height, data: data.data },
      settings,
      ref && ids.includes(ref) ? ids : ids.concat(ref ? [ref] : []),
      areaFrac,
      ref,
    );
    const transfer = [];
    for (const res of Object.values(r.results)) transfer.push(res.rgba.data.buffer);
    self.postMessage({ job, ok: true, natural, areaFrac, ...r }, transfer);
  } catch (err) {
    self.postMessage({ job, ok: false, error: String(err?.stack || err) });
  }
};
