// Runs the JS reference pipeline on every PAM image, like the Rust corpus
// runner (crates/midnight-dimsum-bench/src/bin/corpus.rs), writing <name>.json and
// <name>.<transform>.pam per image. The reference is src/ at commit 8b7a67b:
//
//   git archive 8b7a67b src | tar -x -C target/js-ref
//   node scripts/golden.mjs target/js-ref/src corpus/pam target/golden-js

import { readdirSync, mkdirSync, writeFileSync } from "node:fs";
import { join, basename, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { readPam, writePam } from "./pam.mjs";

const [srcDir, inDir, outDir] = process.argv.slice(2);
const { processImage, TRANSFORMS } = await import(pathToFileURL(resolve(srcDir, "pipeline.js")));
const { DEFAULT_SETTINGS } = await import(pathToFileURL(resolve(srcDir, "context.js")));
const ids = TRANSFORMS.map((t) => t.id);
mkdirSync(outDir, { recursive: true });
const t0 = performance.now();
const files = readdirSync(inDir).filter((f) => f.endsWith(".pam")).sort();
for (const f of files) {
  const name = basename(f, ".pam");
  const img = readPam(join(inDir, f));
  const r = processImage(img, DEFAULT_SETTINGS, ids, 0.3);
  for (const id of ids) {
    writePam(join(outDir, `${name}.${id}.pam`), r.results[id].rgba);
    delete r.results[id].rgba;
  }
  writeFileSync(join(outDir, `${name}.json`), JSON.stringify(r));
}
console.error(`${files.length} images in ${((performance.now() - t0) / 1e3).toFixed(1)} s`);
