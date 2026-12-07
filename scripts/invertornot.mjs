import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";
import * as ort from "onnxruntime-web";
import { parsePam } from "./pam.mjs";

const usage = `Score each corpus image with the InvertOrNot model and write corpus/invertornot.json
({ "<id>": p(invert) }, 0..1, >= 0.5 means invert). A second opinion for review in
bench/compare.html; it is not part of the algorithm.

  make invertornot
  node scripts/invertornot.mjs [--model PATH]

Model: https://github.com/mattismegevand/invertornot (MIT, Mattis Megevand), api/model.onnx.
Without --model it is downloaded once to target/invertornot/model.onnx. It runs locally;
no image leaves the machine. Preprocessing follows api/nn.py (shorter side to 128 px
with Pillow's bicubic resize, centre crop 128x128, RGB / 255), except that transparent
pixels are composited on white first (the upstream API drops alpha, which can flip the
answer). Needs ffmpeg (first frame) and the corpus images.`;

const MODEL_URL =
  "https://raw.githubusercontent.com/mattismegevand/invertornot/ddbdd4070c1553ffc315baa7cc1adb4c929b043f/api/model.onnx";
const MODEL_SHA256 = "92d56e3828462bf79ea95ecf2dee9a305b3bd91df9d4d9240e80df17b25cc638";
const SIZE = 128;

const root = path.resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
if (args.includes("--help") || args.includes("-h")) {
  console.log(usage);
  process.exit(0);
}
const modelArg = args.includes("--model") ? args[args.indexOf("--model") + 1] : null;
if (args.includes("--model") && !modelArg) throw new Error(`--model needs a path\n\n${usage}`);

const sha256 = (buf) => createHash("sha256").update(buf).digest("hex");

async function model() {
  if (modelArg) return readFileSync(modelArg);
  const file = path.join(root, "target/invertornot/model.onnx");
  if (!existsSync(file)) {
    const res = await fetch(MODEL_URL);
    if (!res.ok) throw new Error(`${MODEL_URL}: HTTP ${res.status}`);
    const buf = Buffer.from(await res.arrayBuffer());
    if (sha256(buf) !== MODEL_SHA256) throw new Error(`${MODEL_URL}: unexpected sha256 ${sha256(buf)}`);
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(`${file}.part`, buf);
    renameSync(`${file}.part`, file);
  }
  return readFileSync(file);
}

const ffmpeg = (argv, input) =>
  execFileSync("ffmpeg", ["-v", "error", ...argv], { input, maxBuffer: 1 << 30 });

const roundHalfEven = (x) => {
  const f = Math.floor(x);
  return x - f !== 0.5 ? Math.round(x) : f % 2 === 0 ? f : f + 1;
};

const bicubic = (x) => {
  x = Math.abs(x);
  return x < 1 ? (1.5 * x - 2.5) * x * x + 1 : x < 2 ? (((x - 5) * x + 8) * x - 4) * -0.5 : 0;
};

function coeffs(inSize, outSize) {
  const scale = inSize / outSize;
  const filterscale = Math.max(scale, 1);
  const support = 2 * filterscale;
  return Array.from({ length: outSize }, (_, xx) => {
    const center = (xx + 0.5) * scale;
    const xmin = Math.max(Math.trunc(center - support + 0.5), 0);
    const xmax = Math.min(Math.trunc(center + support + 0.5), inSize);
    const ss = 1 / filterscale;
    const k = [];
    for (let x = xmin; x < xmax; x++) k.push(bicubic((x - center + 0.5) * ss));
    const ww = k.reduce((a, b) => a + b, 0);
    const fixed = k.map((w) => (ww ? w / ww : w) * 2 ** 22).map((v) => Math.trunc(v < 0 ? v - 0.5 : v + 0.5));
    return { xmin, k: fixed };
  });
}

function resample(src, w, h, outW, outH, horizontal) {
  const n = horizontal ? w : h;
  const out = new Uint8Array(outW * outH * 3);
  const cs = coeffs(n, horizontal ? outW : outH);
  for (let y = 0; y < outH; y++)
    for (let x = 0; x < outW; x++) {
      const { xmin, k } = cs[horizontal ? x : y];
      for (let c = 0; c < 3; c++) {
        let ss = 2 ** 21;
        for (let i = 0; i < k.length; i++)
          ss += k[i] * src[(horizontal ? y * w + xmin + i : (xmin + i) * w + x) * 3 + c];
        out[(y * outW + x) * 3 + c] = Math.min(255, Math.max(0, Math.floor(ss / 2 ** 22)));
      }
    }
  return out;
}

function tensor(file) {
  const { width: w, height: h, data } = parsePam(
    ffmpeg(["-i", file, "-frames:v", "1", "-sws_flags", "accurate_rnd+full_chroma_int", "-pix_fmt", "rgba", "-c:v", "pam", "-f", "image2pipe", "-"]),
    file,
  );
  let rgb = new Uint8Array(w * h * 3);
  for (let i = 0, j = 0; i < data.length; i += 4, j += 3) {
    const a = data[i + 3];
    for (let c = 0; c < 3; c++) {
      const t = 128 * (data[i + c] * a + 255 * (255 - a)) + 16384;
      rgb[j + c] = (((t >> 8) + t) >> 8) >> 7;
    }
  }
  const [rw, rh] = h > w ? [SIZE, Math.trunc((SIZE * h) / w)] : [Math.trunc((SIZE * w) / h), SIZE];
  if (rw !== w) rgb = resample(rgb, w, h, rw, h, true);
  if (rh !== h) rgb = resample(rgb, rw, h, rw, rh, false);
  const x0 = roundHalfEven((rw - SIZE) / 2);
  const y0 = roundHalfEven((rh - SIZE) / 2);
  const chw = new Float32Array(3 * SIZE * SIZE);
  for (let y = 0; y < SIZE; y++)
    for (let x = 0; x < SIZE; x++)
      for (let c = 0; c < 3; c++)
        chw[c * SIZE * SIZE + y * SIZE + x] = rgb[((y + y0) * rw + x + x0) * 3 + c] / 255;
  return new ort.Tensor("float32", chw, [1, 3, SIZE, SIZE]);
}

ort.env.wasm.numThreads = 1;
const session = await ort.InferenceSession.create(await model());
const manifest = JSON.parse(readFileSync(path.join(root, "corpus/manifest.json"), "utf8"));
const scores = {};
for (const { id, file } of [...manifest].sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))) {
  const src = path.join(root, "corpus/images", file);
  if (!existsSync(src)) throw new Error(`${src} missing; run make fetch-corpus`);
  const out = await session.run({ [session.inputNames[0]]: tensor(src) });
  scores[id] = Number(out[session.outputNames[0]].data[0].toFixed(4));
}
const dest = path.join(root, "corpus/invertornot.json");
writeFileSync(dest, JSON.stringify(scores, null, 2) + "\n");
console.log(`${Object.keys(scores).length} scores -> ${path.relative(root, dest)}`);
