import { createServer } from "node:http";
import { crc32, deflateSync } from "node:zlib";

function chunk(type, data) {
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  out.write(type, 4, "ascii");
  data.copy(out, 8);
  out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length);
  return out;
}

function rows({ width, height, data }) {
  const raw = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0; y < height; y++) data.copy(raw, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4);
  return deflateSync(raw);
}

function header(width, height) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr.set([8, 6, 0, 0, 0], 8);
  return [Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr)];
}

function png(image) {
  return Buffer.concat([...header(image.width, image.height), chunk("IDAT", rows(image)), chunk("IEND", Buffer.alloc(0))]);
}

function apng(frames, padding = 0) {
  const { width, height } = frames[0];
  const control = (seq) => {
    const c = Buffer.alloc(26);
    c.writeUInt32BE(seq, 0);
    c.writeUInt32BE(width, 4);
    c.writeUInt32BE(height, 8);
    c.writeUInt16BE(1, 20);
    c.writeUInt16BE(2, 22);
    return chunk("fcTL", c);
  };
  const actl = Buffer.alloc(8);
  actl.writeUInt32BE(frames.length, 0);
  const second = rows(frames[1]);
  const seq = Buffer.alloc(4);
  seq.writeUInt32BE(2, 0);
  return Buffer.concat([
    ...header(width, height),
    ...(padding ? [chunk("tEXt", Buffer.alloc(padding, 0x41))] : []),
    chunk("acTL", actl),
    control(0),
    chunk("IDAT", rows(frames[0])),
    control(1),
    chunk("fdAT", Buffer.concat([seq, second])),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function canvas(width, height, fill) {
  const data = Buffer.alloc(width * height * 4);
  for (let y = 0; y < height; y++)
    for (let x = 0; x < width; x++) data.set([...fill(x, y), 255], (y * width + x) * 4);
  return { width, height, data };
}

function random(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

function screenshot(seed) {
  const rnd = random(seed);
  const words = [];
  for (let line = 0; line < 14; line++) {
    let x = 32;
    while (x < 560) {
      const w = 20 + Math.floor(rnd() * 60);
      words.push([x, 40 + line * 24, w]);
      x += w + 10;
    }
  }
  return canvas(640, 400, (x, y) => {
    if (y > 360 && y < 384 && x > 32 && x < 160) return [29, 155, 240];
    for (const [wx, wy, ww] of words) if (x >= wx && x < wx + ww && y >= wy && y < wy + 10) return [20, 23, 26];
    if (x < 2 || y < 2 || x > 637 || y > 397) return [207, 217, 222];
    return [255, 255, 255];
  });
}

function photo(seed) {
  const rnd = random(seed);
  const noise = Array.from({ length: 64 }, () => rnd() * 24 - 12);
  return canvas(600, 400, (x, y) => {
    const n = noise[(x * 7 + y * 13) % 64];
    const sun = Math.hypot(x - 420, y - 90) < 40;
    if (sun) return [255, 252, 240];
    if (y < 260) {
      const t = y / 260;
      return [150 + 100 * t + n, 190 + 60 * t + n, 240 + 10 * t].map(clamp);
    }
    return [70 + n, 110 + n, 50 + n].map(clamp);
  });
}

function chart() {
  const colours = [
    [29, 155, 240],
    [249, 24, 128],
    [0, 186, 124],
    [255, 212, 0],
  ];
  return canvas(480, 480, (x, y) => {
    if (x === 40 || y === 440) return [0, 0, 0];
    const bar = Math.floor((x - 60) / 100);
    if (bar >= 0 && bar < 4 && (x - 60) % 100 < 70 && y < 440 && y > 120 + bar * 70) return colours[bar];
    return [255, 255, 255];
  });
}

function icon() {
  return canvas(40, 40, (x, y) => (Math.hypot(x - 20, y - 20) < 16 ? [255, 120, 0] : [255, 255, 255]));
}

function clamp(v) {
  return Math.max(0, Math.min(255, Math.round(v)));
}

export const IMAGES = {
  "screenshot.png": screenshot(1),
  "screenshot2.png": screenshot(2),
  "photo.png": photo(3),
  "chart.png": chart(),
  "icon.png": icon(),
};

const encoded = Object.fromEntries(Object.entries(IMAGES).map(([k, v]) => [k, png(v)]));
encoded["big.png"] = png(canvas(4096, 1100, (x, y) => (y % 24 < 10 ? [255, 255, 255] : [20, 20, 20])));
const frames = [canvas(128, 128, () => [255, 255, 255]), canvas(128, 128, (x) => (x < 64 ? [255, 255, 255] : [0, 0, 0]))];
encoded["animated.png"] = apng(frames);
encoded["animated-late.png"] = apng(frames, 16384);

export const BLACK = { bg: "#000000", text: "#e7e9ea" };
export const DIM = { bg: "#15202b", text: "#f7f9f9" };
export const OVERLAY = { bg: "#333333", text: BLACK.text };

function post(img, body) {
  return `<article class="post"><p>A post with some text.</p>${body ?? `<img src="${img}" data-expect="dim" alt="">`}</article>`;
}

export function pages(imageOrigin) {
  const u = (name, q = "") => `${imageOrigin}/img/${name}${q}`;
  const style = (bg, text) => `
    <style>
      html, body { margin: 0; background: ${bg}; color: ${text}; font: 15px system-ui, sans-serif; }
      .post { padding: 12px 16px; border-bottom: 1px solid #2f3336; }
      .post img { display: block; max-width: 100%; border-radius: 12px; }
      .card { background: ${DIM.bg}; color: ${DIM.text}; padding: 12px; }
      .bg { width: 600px; height: 400px; background-size: cover; border-radius: 12px; }
      .spacer { height: 3000px; }
    </style>`;
  const head = (title, bg = BLACK.bg, text = BLACK.text) =>
    `<!doctype html><html><head><meta charset="utf-8"><title>${title}</title>${style(bg, text)}</head><body>`;
  const swap = `<script>window.swap = (url) => { document.getElementById("slot").src = url; };</script>`;
  const feed = `${head("feed")}
    ${post(null, `<img src="${u("screenshot.png")}" data-expect="dim" data-w="640" alt="">`)}
    ${post(null, `<img src="${u("icon.png")}" data-expect="skip" alt="">`)}
    ${post(null, `<div class="bg" id="bad-url" data-expect="skip" style="background-image: url(&quot;http://[&quot;)"></div>`)}
    ${post(null, `<div class="bg" id="photo-bg" data-expect="dim" data-w="600" style="background-image: url(&quot;${u("photo.png")}&quot;)"></div>`)}
    ${post(null, `<img id="dense" srcset="${u("chart.png")} 2x" data-expect="dim" data-w="240" alt="">`)}
    ${post(null, `<div class="card"><img src="${u("screenshot2.png")}" data-expect="dim" data-w="640" alt=""></div>`)}
    ${post(null, `<div class="bg" id="layers" data-expect="dim" style="background-image: linear-gradient(rgba(0, 0, 0, 0.5), rgba(0, 0, 0, 0)), url(&quot;${u("chart.png", "?layers")}&quot;)"></div>`)}
    ${post(null, `<div style="background: rgba(255, 255, 255, 0.2)"><img id="overlay" src="${u("screenshot.png", "?overlay")}" data-expect="dim" alt=""></div>`)}
    ${post(null, `<picture><source type="image/png" srcset="${u("photo.png", "?typed")}"><img id="typed" src="${u("chart.png", "?fallback")}" data-expect="dim" data-w="600" alt=""></picture>`)}
    ${post(null, `<picture><source media="(min-width: 1px)" srcset="${u("photo.png", "?art")}"><img id="art" src="${u("chart.png", "?art")}" data-expect="skip" alt=""></picture>`)}
    <div class="spacer"></div>
    ${post(null, `<img src="${u("photo.png", "?lazy")}" loading="lazy" data-expect="dim" data-w="600" alt="">`)}
  </body></html>`;
  const light = `${head("light", "#ffffff", "#0f1419")}
    ${post(null, `<img src="${u("screenshot.png")}" data-expect="original" alt="">`)}
  </body></html>`;
  const reuse = `${head("reuse")}
    ${post(null, `<img id="slot" src="${u("screenshot.png")}" data-expect="dim" alt="">`)}
    ${swap}
  </body></html>`;
  const retry = `${head("retry")}
    ${post(null, `<img id="slot" src="${u("screenshot.png", "?failfirst")}" data-expect="any" alt="">`)}
    ${swap}
  </body></html>`;
  const strict = `${head("strict")}
    ${post(null, `<img src="/same/screenshot.png" data-expect="any" alt="">`)}
    ${post(null, `<div class="bg" id="strict-bg" data-expect="any" style="background-image: url(&quot;/same/photo.png&quot;)"></div>`)}
  </body></html>`;
  const animate = `${head("animate")}
    ${post(null, `<img id="moving" src="${u("screenshot.png", "?moving")}" data-expect="dim" alt="">`)}
    ${post(null, `<div class="bg" id="sliding" data-expect="dim" style="background-image: url(&quot;${u("photo.png", "?sliding")}&quot;)"></div>`)}
    ${post(null, `<img id="icon" src="${u("icon.png", "?moving")}" data-expect="skip" alt="">`)}
    <script>
      const tick = (t) => {
        for (const id of ["moving", "sliding", "icon"]) document.getElementById(id).style.transform = "translateX(" + (Math.sin(t / 200) * 4).toFixed(2) + "px)";
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    </script>
  </body></html>`;
  const stall = `${head("stall")}
    ${post(null, `<img id="stalled" src="${u("stall")}" data-expect="any" alt="">`)}
  </body></html>`;
  const animated = `${head("animated")}
    ${post(null, `<img id="anim" src="${u("animated.png")}" data-expect="skip" alt="">`)}
  </body></html>`;
  const long = `${head("long")}
    ${Array.from({ length: 60 }, (_, i) => {
      const name = ["screenshot.png", "photo.png", "chart.png", "screenshot2.png"][i % 4];
      return post(null, `<img src="${u(name, `?n=${i}`)}" loading="lazy" width="600" height="400" data-expect="dim" alt="">`);
    }).join("\n")}
  </body></html>`;
  const plain = (title, body, extra = "") =>
    `<!doctype html><html><head><meta charset="utf-8"><title>${title}</title>${extra}<style>body{margin:0;font:15px system-ui}</style></head><body>${body}</body></html>`;
  const dark = "html,body{background:#000;color:#e7e9ea}";
  const blockers = {
    stallext: `${head("stallext")}
      ${post(null, `<img id="si" src="${u("photo.png", "?stallext")}" data-expect="any" alt="">`)}
      ${post(null, `<div class="bg" id="sb" data-expect="any" style="background-image: url(&quot;${u("screenshot.png", "?stallext")}&quot;)"></div>`)}
    </body></html>`,
    cspbg: `${head("cspbg").replace("<title>", `<meta http-equiv="Content-Security-Policy" content="img-src 'self'"><title>`)}
      ${post(null, `<div class="bg" id="secret" data-expect="any" style="background-image: url(&quot;${u("photo.png", "?secret")}&quot;)"></div>`)}
    </body></html>`,
    editable: `${head("editable")}
      <div id="editor" contenteditable="true">${post(null, `<img id="e" src="${u("screenshot.png", "?editable")}" data-expect="any" alt="">`)}</div>
    </body></html>`,
    pictureswap: `${head("pictureswap")}
      ${post(null, `<picture><source id="s" type="image/png" srcset="${u("screenshot.png", "?pic")}"><img id="p" src="${u("chart.png", "?pic")}" data-expect="dim" alt=""></picture>`)}
    </body></html>`,
    progressive: `${head("progressive")}
      ${post(null, `<img id="p" src="${u("photo.png", "?low")}" data-expect="dim" alt="">`)}
      <script>
        window.loads = 0;
        const full = ${JSON.stringify(u("photo.png", "?full"))};
        const p = document.getElementById("p");
        p.addEventListener("load", () => { loads++; if (p.src !== full) p.src = full; });
      </script>
    </body></html>`,
    guard: `${head("guard")}
      ${post(null, `<img id="g" src="${u("screenshot.png", "?guard")}" data-expect="dim" alt="">`)}
      <script>
        window.rewrites = 0;
        const g = document.getElementById("g");
        const original = g.getAttribute("src");
        new MutationObserver(() => {
          if (g.getAttribute("src") !== original) { rewrites++; g.setAttribute("src", original); g.removeAttribute("srcset"); }
        }).observe(g, { attributes: true, attributeFilter: ["src", "srcset"] });
      </script>
    </body></html>`,
    offroot: `${head("offroot")}
      ${post(null, `<img id="o" src="${u("screenshot.png", "?offroot")}" alt="">`)}
      <script>
        setTimeout(() => {
          for (const a of [...document.documentElement.attributes]) document.documentElement.removeAttribute(a.name);
          const img = document.createElement("img");
          img.id = "late";
          img.src = ${JSON.stringify(u("chart.png", "?offroot"))};
          document.body.append(img);
        }, 500);
      </script>
    </body></html>`,
    print: `${head("print")}
      ${post(null, `<img src="${u("screenshot.png", "?print")}" data-expect="dim" alt="">`)}
      <div style="height: 6000px"></div>
      ${post(null, `<img id="far" src="${u("chart.png", "?print")}" alt="">`)}
    </body></html>`,
    sizes: `${head("sizes")}
      <img id="z" srcset="${u("chart.png", "?sizes")} 480w" sizes="50vw" data-expect="dim" alt="">
    </body></html>`,
    textcolour: plain("textcolour", `<img id="t" src="${u("screenshot.png", "?text")}" data-expect="dim" alt="">`, `<style>html{background:#000} body{color:#e7e9ea}</style>`),
    theme: `<!doctype html><html class="dark"><head><meta charset="utf-8"><title>theme</title><style>body{margin:0;background:#fff;color:#0f1419} html.dark body{background:#000;color:#e7e9ea}</style></head><body>
      <img id="th" src="${u("screenshot.png", "?theme")}" data-expect="any" alt="">
      <div id="dollar" data-expect="any" style="width:300px;height:200px;background-image:url(&quot;${u("photo.png", "?d=$&amp;$'")}&quot;)"></div>
    </body></html>`,
    themeslow: `<!doctype html><html class="dark"><head><meta charset="utf-8"><title>themeslow</title><style>body{margin:0;background:#fff;color:#0f1419} html.dark body{background:#000;color:#e7e9ea}</style></head><body>
      <img id="slow" src="${u("screenshot.png", "?delay=1500&themeslow")}" data-expect="any" alt="">
    </body></html>`,
    wrapper: plain("wrapper", `<div id="wrap" class="dark"><img id="w" src="${u("screenshot.png", "?wrapper")}" data-expect="any" alt=""></div>`, `<style>body{background:#fff;color:#0f1419} #wrap{background:#fff;color:#0f1419;transition:background-color .3s,color .3s} #wrap.dark{background:#000;color:#e7e9ea}</style>`),
    animatedlate: `${head("animatedlate")}
      ${post(null, `<img id="late" src="${u("animated-late.png")}" data-expect="skip" alt="">`)}
    </body></html>`,
    strip: `${head("strip")}
      ${post(null, `<img id="x" src="${u("screenshot.png", "?strip")}" alt="">`)}
      <script>
        const x = document.getElementById("x");
        new MutationObserver(() => x.hasAttribute("data-md") && x.removeAttribute("data-md")).observe(x, { attributes: true, attributeFilter: ["data-md"] });
      </script>
    </body></html>`,
    stylereset: `${head("stylereset")}
      ${post(null, `<img id="c" src="${u("screenshot.png", "?stylereset")}" data-expect="any" alt="">`)}
      <script>
        const c = document.getElementById("c");
        new MutationObserver(() => c.style.getPropertyValue("content") && c.style.removeProperty("content")).observe(c, { attributes: true, attributeFilter: ["style"] });
      </script>
    </body></html>`,
    xhtml: `<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>xhtml</title><style>html,body{background:#000;color:#e7e9ea}</style></head><body><img id="xh" src="${u("screenshot.png", "?xhtml")}" alt=""/></body></html>`,
    bigbg: plain("bigbg", `<div id="big" data-expect="any" style="width:700px;height:480px;background-image:url(&quot;${u("big.png")}&quot;)"></div>`, `<style>${dark}</style>`),
    hotlink: `${head("hotlink")}
      ${post(null, `<img id="h" src="${u("screenshot.png", "?hotlink")}" data-expect="any" alt="">`)}
    </body></html>`,
    nocors: `${head("nocors")}
      ${post(null, `<img id="n" src="${u("screenshot.png", "?nocors")}" data-expect="any" alt="">`)}
      ${post(null, `<img id="y" src="/same/screenshot.png?cookies" data-expect="any" alt="">`)}
    </body></html>`,
    xhover: `${head("xhover")}
      <style>
        .tweet { padding: 12px 16px; transition-property: background-color, box-shadow; transition-duration: 0.2s; }
        .tweet.hovered { background-color: rgba(255, 255, 255, 0.03); }
        .tweet a { color: inherit; text-decoration: none; }
        .media { position: relative; width: 600px; height: 400px; overflow: hidden; border-radius: 16px; }
        .fill { position: absolute; inset: 0; background-size: cover; background-repeat: no-repeat; background-position: center; }
        .media img { position: absolute; inset: 0; width: 100%; height: 100%; opacity: 0; z-index: -1; }
      </style>
      <div data-testid="cellInnerDiv"><article id="tweet" class="tweet" data-testid="tweet">
        <p>A post with a photo.</p>
        <a href="#photo"><div class="media" aria-label="Image">
          <div id="xbg" class="fill" data-expect="dim" style="background-image: url(&quot;${u("photo.png", "?xhover")}&quot;)"></div>
          <img id="ximg" src="${u("photo.png", "?xhover")}" alt="Image" draggable="true" data-expect="any">
        </div></a>
      </article></div>
      <script>
        const tweet = document.getElementById("tweet");
        tweet.addEventListener("mouseenter", () => tweet.classList.add("hovered"));
        tweet.addEventListener("mouseleave", () => tweet.classList.remove("hovered"));
      </script>
    </body></html>`,
    away: `${head("away")}
      ${post(null, `<img id="slow" src="${u("photo.png", "?delay=1500&away")}" data-expect="any" alt="">`)}
    </body></html>`,
  };
  return { feed, light, reuse, retry, strict, animate, stall, animated, long, ...blockers };
}

function listen(server) {
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server.address().port)));
}

export async function serve() {
  const failed = new Set();
  const requests = [];
  const images = createServer((req, res) => {
    const url = new URL(req.url, "http://x");
    const name = url.pathname.replace("/img/", "");
    const fromPage = req.headers["sec-fetch-dest"] === "image";
    requests.push({ url: req.url, cookie: req.headers.cookie ?? null, fromPage, origin: req.headers.origin ?? null });
    if (!url.searchParams.has("nocors")) res.setHeader("access-control-allow-origin", "*");
    if (name === "stall") return;
    if (url.searchParams.has("stallext") && !fromPage) return;
    if (url.searchParams.has("hotlink") && !fromPage) return res.writeHead(200, { "content-type": "image/png" }).end(encoded["chart.png"]);
    const body = encoded[name];
    if (!body) return res.writeHead(404).end();
    if (url.searchParams.has("failfirst") && req.headers["sec-fetch-dest"] !== "image" && !failed.has(req.url)) {
      failed.add(req.url);
      return res.writeHead(500).end();
    }
    const delay = Number(url.searchParams.get("delay") ?? 30);
    setTimeout(() => res.writeHead(200, { "content-type": "image/png" }).end(body), delay);
  });
  const imagePort = await listen(images);
  const imageOrigin = `http://localhost:${imagePort}`;
  const html = pages(imageOrigin);
  const site = createServer((req, res) => {
    const path = new URL(req.url, "http://x").pathname;
    if (path.startsWith("/same/")) {
      requests.push({
        url: req.url,
        cookie: req.headers.cookie ?? null,
        fromPage: req.headers["sec-fetch-dest"] === "image",
        origin: req.headers.origin ?? null,
      });
      const body = encoded[path.slice(6)];
      return body ? res.writeHead(200, { "content-type": "image/png" }).end(body) : res.writeHead(404).end();
    }
    if (path === "/favicon.ico") return res.writeHead(204).end();
    const name = path.slice(1).replace(/\.html$/, "");
    if (!html[name]) return res.writeHead(404).end();
    const headers = { "content-type": "text/html; charset=utf-8" };
    if (name === "strict") headers["content-security-policy"] = "img-src 'self'";
    if (name === "xhtml") headers["content-type"] = "application/xhtml+xml";
    res.writeHead(200, headers).end(html[name]);
  });
  const sitePort = await listen(site);
  return {
    origin: `http://127.0.0.1:${sitePort}`,
    port: sitePort,
    imageOrigin,
    requests,
    close: () =>
      Promise.all(
        [images, site].map((s) => {
          s.closeAllConnections();
          return new Promise((r) => s.close(r));
        }),
      ),
  };
}
