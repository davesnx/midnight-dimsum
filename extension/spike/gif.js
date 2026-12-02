import init, { Engine } from "./wasm/midnight_dimsum_js.js";

const PAGE = { bg: "#000000", text: "#e7e9ea" };
const SMALL = [160, 90];
const params = new URLSearchParams(location.search);
const verify = params.has("verify");

const toLin = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const hexY = (hex) => {
  const [r, g, b] = [1, 3, 5].map((i) => toLin(parseInt(hex.slice(i, i + 2), 16) / 255));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const textY = hexY(PAGE.text);

await init();
const engine = new Engine();
engine.setPage(PAGE.bg, PAGE.text);

const decoder = new ImageDecoder({ data: (await fetch(params.get("src"))).body, type: "image/gif" });
await decoder.tracks.ready;
const count = decoder.tracks.selectedTrack.frameCount;
const first = (await decoder.decode({ frameIndex: 0 })).image;
const width = first.displayWidth;
const height = first.displayHeight;
first.close();

const original = document.getElementById("original");
const dimmed = document.getElementById("dimmed");
original.width = dimmed.width = width;
original.height = dimmed.height = height;
const view = original.getContext("2d");
const small = new OffscreenCanvas(...SMALL).getContext("2d", { willReadFrequently: true });
small.imageSmoothingEnabled = false;
const full = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true });
const gl = dimmed.getContext("webgl", { premultipliedAlpha: false, preserveDrawingBuffer: true });

const program = link(
  `attribute vec2 p; varying vec2 uv;
   void main() { uv = vec2(p.x + 1.0, 1.0 - p.y) / 2.0; gl_Position = vec4(p, 0.0, 1.0); }`,
  `precision highp float;
   uniform sampler2D frame; uniform float gain, knee, span, pass; varying vec2 uv;
   vec3 toLin(vec3 c) { return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), c)); }
   vec3 toSrgb(vec3 c) { return mix(12.92 * c, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c)); }
   float f(float y) { return y <= knee ? y : knee + span * (1.0 - exp(-(y - knee) / span)); }
   void main() {
     vec4 s = texture2D(frame, uv);
     if (pass > 0.5) { gl_FragColor = s; return; }
     vec3 c = toLin(s.rgb);
     float y = dot(c, vec3(0.2126, 0.7152, 0.0722));
     float k = y > 0.0 ? f(gain * y) / y : gain;
     float m = max(c.r, max(c.g, c.b)) * k;
     if (m > 0.0) k *= f(m) / m;
     gl_FragColor = vec4(toSrgb(clamp(c * k, 0.0, 1.0)), s.a);
   }`,
);
gl.useProgram(program);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
gl.enableVertexAttribArray(0);
gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
for (const [k, v] of [
  [gl.TEXTURE_MIN_FILTER, gl.NEAREST],
  [gl.TEXTURE_MAG_FILTER, gl.NEAREST],
  [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE],
  [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
])
  gl.texParameteri(gl.TEXTURE_2D, k, v);
gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
const u = Object.fromEntries(["gain", "knee", "span", "pass"].map((n) => [n, gl.getUniformLocation(program, n)]));

function link(vs, fs) {
  const p = gl.createProgram();
  for (const [type, src] of [
    [gl.VERTEX_SHADER, vs],
    [gl.FRAGMENT_SHADER, fs],
  ]) {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
    gl.attachShader(p, s);
  }
  gl.bindAttribLocation(p, 0, "p");
  gl.linkProgram(p);
  return p;
}

function analyse(data, w, h) {
  const i = engine.process(w, h, data, "textInvert");
  const info = { gain: i.gain, level: i.level, page: i.textZone !== undefined };
  i.free();
  return info;
}

function draw(source, info) {
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source);
  const cap = Math.min(textY, toLin(info?.level ?? 1) * 1.25);
  gl.uniform1f(u.pass, info ? 0 : 1);
  gl.uniform1f(u.gain, info?.gain ?? 1);
  gl.uniform1f(u.knee, 0.6 * cap);
  gl.uniform1f(u.span, 0.4 * cap);
  gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
}

function shown() {
  const px = new Uint8Array(width * height * 4);
  gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, px);
  return px;
}

function diff(a, b) {
  let max = 0;
  let sum = 0;
  for (let i = 0; i < a.length; i++) {
    if ((i & 3) === 3) continue;
    const d = Math.abs(a[i] - b[i]);
    sum += d;
    if (d > max) max = d;
  }
  return { max, mean: sum / ((a.length / 4) * 3) };
}

function flip(px) {
  const out = new Uint8Array(px.length);
  for (let y = 0; y < height; y++) out.set(px.subarray((height - 1 - y) * width * 4, (height - y) * width * 4), y * width * 4);
  return out;
}

async function render(i) {
  const { image } = await decoder.decode({ frameIndex: i });
  view.drawImage(image, 0, 0);
  const t0 = performance.now();
  small.drawImage(image, 0, 0, ...SMALL);
  const info = analyse(new Uint8Array(small.getImageData(0, 0, ...SMALL).data.buffer), ...SMALL);
  const t1 = performance.now();
  if (info.page) {
    full.drawImage(image, 0, 0);
    const img = full.getImageData(0, 0, width, height);
    analyse(new Uint8Array(img.data.buffer), width, height);
    draw(img, null);
  } else draw(image, info);
  gl.finish();
  const t2 = performance.now();
  const frame = { analysisMs: t1 - t0, renderMs: t2 - t1, page: info.page, duration: image.duration };
  if (verify) {
    full.drawImage(image, 0, 0);
    const core = new Uint8Array(full.getImageData(0, 0, width, height).data.buffer);
    const exact = analyse(core, width, height);
    frame.vsCore = diff(flip(shown()), core);
    if (!info.page) {
      draw(image, exact);
      frame.shaderVsCore = diff(flip(shown()), core);
      draw(image, info);
    }
  }
  image.close();
  return frame;
}

const frames = [];
for (let i = 0; i < count; i++) frames.push(await render(i));
document.getElementById("stats").textContent = frames
  .map(
    (f, i) =>
      `frame ${i}: analysis ${f.analysisMs.toFixed(1)} ms, render ${f.renderMs.toFixed(1)} ms${f.page ? " (page: full core)" : ""}`,
  )
  .join("\n");
window.__spike = { width, height, count, frames };

if (!verify)
  for (let i = 0; ; i = (i + 1) % count) {
    const t = performance.now();
    const f = await render(i);
    await new Promise((r) => setTimeout(r, Math.max(0, (f.duration ?? 100000) / 1000 - (performance.now() - t))));
  }
