// Bench server: static files plus a tiny JSON API that stores labels and
// exported features under corpus/. No dependencies.
//
//   node scripts/serve.mjs [--port 8719] [--host 127.0.0.1]
//
// Any image dropped into corpus/images that is not in manifest.json shows up
// in the bench with source "local".

import http from "node:http";
import { readFile, writeFile, readdir, stat } from "node:fs/promises";
import { existsSync } from "node:fs";
import { execFile } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const corpus = path.join(root, "corpus");
const args = process.argv.slice(2);
const port = Number(args[args.indexOf("--port") + 1]) || 8719;
const host = args.includes("--host") ? args[args.indexOf("--host") + 1] : "127.0.0.1";

const types = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".avif": "image/avif",
  ".svg": "image/svg+xml",
};

const readJson = async (file, fallback) =>
  existsSync(file) ? JSON.parse(await readFile(file, "utf8")) : fallback;

async function manifest() {
  const listed = await readJson(path.join(corpus, "manifest.json"), []);
  const known = new Set(listed.map((e) => e.file));
  const files = await readdir(path.join(corpus, "images")).catch(() => []);
  const local = files
    .filter((f) => !known.has(f) && /\.(png|jpe?g|webp|gif|avif)$/i.test(f))
    .map((f) => ({ id: `local-${f}`, file: f, source: "local", title: f }));
  return [...listed, ...local];
}

async function body(req) {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  return JSON.parse(Buffer.concat(chunks).toString("utf8") || "null");
}

const send = (res, code, data, type = "application/json; charset=utf-8") => {
  res.writeHead(code, { "content-type": type, "cache-control": "no-store" });
  res.end(typeof data === "string" || Buffer.isBuffer(data) ? data : JSON.stringify(data));
};

const pkgDir = "/bench/pkg/";
const pkgEntry = `${pkgDir}midnight_dimsum_bench.js`;
let build = null;
const buildWasm = () =>
  (build ??= new Promise((resolve) => {
    execFile("make", ["wasm"], { cwd: root, maxBuffer: 1 << 24 }, (err, stdout, stderr) => {
      build = null;
      if (err) console.error(stderr);
      resolve(err ? `${err.message}\n${stderr}` : null);
    });
  }));

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, "http://x");
    if (url.pathname === "/") {
      res.writeHead(302, { location: "/bench/" });
      return res.end();
    }
    // Writes need a JSON content type (forces a CORS preflight, which this
    // server never answers) and a same-origin Origin, so other sites cannot
    // overwrite the labels.
    if (req.method === "POST") {
      const origin = req.headers.origin;
      const json = (req.headers["content-type"] || "").startsWith("application/json");
      if (!json || (origin && origin !== `http://${req.headers.host}`))
        return send(res, 403, { error: "cross-origin write" });
    }
    if (url.pathname === "/api/manifest") return send(res, 200, await manifest());
    if (url.pathname === "/api/labels") {
      const file = path.join(corpus, "labels.json");
      if (req.method === "POST") {
        // Body: { [imageId]: { label?, best?, note? } } merged into the file.
        const patch = await body(req);
        const all = await readJson(file, {});
        for (const [id, v] of Object.entries(patch)) {
          all[id] = { ...all[id], ...v, at: new Date().toISOString() };
        }
        await writeFile(file, JSON.stringify(all, null, 2) + "\n");
        return send(res, 200, { ok: true });
      }
      return send(res, 200, await readJson(file, {}));
    }
    if (url.pathname === "/api/dataset" && req.method === "POST") {
      const data = await body(req);
      await writeFile(path.join(corpus, "dataset.json"), JSON.stringify(data, null, 1) + "\n");
      return send(res, 200, { ok: true, rows: data.rows?.length ?? 0 });
    }

    if (url.pathname === pkgEntry) {
      const failure = await buildWasm();
      if (failure)
        return send(res, 200, `throw new Error(${JSON.stringify(`make wasm failed:\n${failure}`)});\n`, types[".js"]);
    } else if (url.pathname.startsWith(pkgDir) && build) await build;

    const file = path.normalize(path.join(root, decodeURIComponent(url.pathname)));
    if (!file.startsWith(root + path.sep)) return send(res, 403, "forbidden", "text/plain");
    let target = file;
    if ((await stat(target).catch(() => null))?.isDirectory()) {
      if (!url.pathname.endsWith("/")) {
        res.writeHead(301, { location: `${url.pathname}/${url.search}` });
        return res.end();
      }
      target = path.join(target, "index.html");
    }
    if (!existsSync(target)) return send(res, 404, "not found", "text/plain");
    const type = types[path.extname(target).toLowerCase()] || "application/octet-stream";
    return send(res, 200, await readFile(target), type);
  } catch (e) {
    console.error(e);
    return send(res, 500, { error: String(e) });
  }
});

server.listen(port, host, () =>
  console.log(`bench: http://${host}:${port}/bench/`),
);
