import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { after, before, test } from "node:test";
import { chromium } from "playwright";
import { IMAGES } from "./fixtures.js";

const W = 480;
const H = 270;
const PHOTO_FRAMES = 24;
const PAGE_FRAMES = 4;

function crop({ width, data }, x0, y0) {
  const out = Buffer.alloc(W * H * 4);
  for (let y = 0; y < H; y++) data.copy(out, y * W * 4, ((y0 + y) * width + x0) * 4, ((y0 + y) * width + x0 + W) * 4);
  return out;
}

function gif() {
  const photo = IMAGES["photo.png"];
  const page = IMAGES["screenshot.png"];
  const frames = [
    ...Array.from({ length: PHOTO_FRAMES }, (_, k) =>
      crop(photo, Math.round((k / (PHOTO_FRAMES - 1)) * (photo.width - W)), Math.round((k / (PHOTO_FRAMES - 1)) * (photo.height - H))),
    ),
    ...Array.from({ length: PAGE_FRAMES }, (_, k) => crop(page, 20 * k, 20 * k)),
  ];
  return execFileSync(
    "ffmpeg",
    [
      ...["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", `${W}x${H}`, "-r", "12", "-i", "-"],
      ...["-vf", "split[a][b];[a]palettegen[p];[b][p]paletteuse", "-f", "gif", "-"],
    ],
    { input: Buffer.concat(frames), maxBuffer: 1 << 26 },
  );
}

const FILES = {
  "/gif.html": [new URL("../spike/gif.html", import.meta.url), "text/html"],
  "/gif.js": [new URL("../spike/gif.js", import.meta.url), "text/javascript"],
  "/wasm/midnight_dimsum_js.js": [
    new URL("../../packages/midnight-dimsum/wasm/midnight_dimsum_js.js", import.meta.url),
    "text/javascript",
  ],
  "/wasm/midnight_dimsum_js_bg.wasm": [
    new URL("../../packages/midnight-dimsum/wasm/midnight_dimsum_js_bg.wasm", import.meta.url),
    "application/wasm",
  ],
};

let server;
let origin;
let browser;

before(async () => {
  const demo = gif();
  server = createServer(async (req, res) => {
    const path = new URL(req.url, "http://x").pathname;
    if (path === "/favicon.ico") return res.writeHead(204).end();
    if (path === "/demo.gif") return res.writeHead(200, { "content-type": "image/gif" }).end(demo);
    const file = FILES[path];
    if (!file) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": file[1] }).end(await readFile(file[0]));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  origin = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ channel: "chromium", headless: true });
});

after(async () => {
  await browser?.close();
  await new Promise((r) => server?.close(r));
});

test("GIF: per-frame analysis at 160x90 plus the WebGL shader matches the core", async () => {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  await page.goto(`${origin}/gif.html?src=demo.gif&verify`);
  await page.waitForFunction(() => window.__spike, null, { timeout: 60000 });
  const { frames, count, width, height } = await page.evaluate(() => window.__spike);
  assert.deepEqual([count, width, height], [PHOTO_FRAMES + PAGE_FRAMES, W, H]);
  assert.deepEqual(errors, []);
  const photos = frames.filter((f) => !f.page);
  const pages = frames.filter((f) => f.page);
  assert.equal(photos.length, PHOTO_FRAMES);
  assert.equal(pages.length, PAGE_FRAMES);
  for (const f of photos) assert.ok(f.shaderVsCore.max <= 1, `shader with the core's own gain: ${JSON.stringify(f)}`);
  for (const f of pages) assert.equal(f.vsCore.max, 0, `page frames run the core: ${JSON.stringify(f)}`);
  const mean = (xs) => xs.reduce((a, b) => a + b, 0) / xs.length;
  const max = (xs) => Math.max(...xs);
  console.log(
    JSON.stringify({
      photoAnalysisMs: { mean: mean(photos.map((f) => f.analysisMs)), max: max(photos.map((f) => f.analysisMs)) },
      photoRenderMs: { mean: mean(photos.map((f) => f.renderMs)), max: max(photos.map((f) => f.renderMs)) },
      photoVsCore: { mean: mean(photos.map((f) => f.vsCore.mean)), max: max(photos.map((f) => f.vsCore.max)) },
      pageMs: mean(pages.map((f) => f.analysisMs + f.renderMs)),
    }),
  );
  await page.close();
});
