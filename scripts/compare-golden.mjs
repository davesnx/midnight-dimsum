// Compares two corpus runs (scripts/golden.mjs, or the Rust corpus runner):
// pixels within ±1 per channel, numbers within a relative 1e-9 (absolute
// 1e-12), strings and booleans equal. Timings (ms, analyseMs) are ignored.
// The JS reference (commit 8b7a67b) also has v0.0.1 (`auto`, with its per-image
// `decision`), v0.0.2 (`night`) and v0.0.3 (`whites`), which Rust no longer
// has: those outputs are skipped in the first run, and only there.
// Exit 1 on any difference.
//
//   node scripts/compare-golden.mjs target/golden-js target/golden-rust

import { readdirSync, readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { readPam } from "./pam.mjs";

const [a, b] = process.argv.slice(2);
const IGNORED = new Set(["ms", "analyseMs"]);
const RETIRED = new Set(["auto", "night", "whites"]);
const retiredPam = (f) => RETIRED.has(f.split(".").at(-2));
const withoutRetired = ({ decision, results, ...rest }) => ({
  ...rest,
  results: Object.fromEntries(Object.entries(results).filter(([id]) => !RETIRED.has(id))),
});
let bad = 0;
let worstPx = 0;
let worstRel = 0;
const report = (msg) => {
  if (bad++ < 40) console.log(msg);
};

function diff(x, y, path) {
  if (typeof x === "number" && typeof y === "number") {
    const d = Math.abs(x - y);
    const rel = d / Math.max(Math.abs(x), Math.abs(y), 1e-300);
    if (d > 1e-12) worstRel = Math.max(worstRel, rel);
    if (d > 1e-12 && rel > 1e-9) report(`${path}: ${x} vs ${y}`);
    return;
  }
  if (x && y && typeof x === "object" && typeof y === "object") {
    const keys = new Set([...Object.keys(x), ...Object.keys(y)]);
    for (const k of keys) if (!IGNORED.has(k)) diff(x[k], y[k], `${path}.${k}`);
    return;
  }
  if (x !== y) report(`${path}: ${JSON.stringify(x)} vs ${JSON.stringify(y)}`);
}

let images = 0;
let pams = 0;
let skipped = 0;
for (const f of readdirSync(a).sort()) {
  if (f.endsWith(".pam") && retiredPam(f)) {
    skipped++;
    if (existsSync(join(b, f))) report(`retired output present in ${b}: ${f}`);
    continue;
  }
  if (!existsSync(join(b, f))) {
    report(`missing in ${b}: ${f}`);
    continue;
  }
  if (f.endsWith(".json")) {
    images++;
    diff(withoutRetired(JSON.parse(readFileSync(join(a, f)))), JSON.parse(readFileSync(join(b, f))), f);
  } else if (f.endsWith(".pam")) {
    pams++;
    const x = readPam(join(a, f));
    const y = readPam(join(b, f));
    let max = 0;
    for (let i = 0; i < x.data.length; i++) max = Math.max(max, Math.abs(x.data[i] - y.data[i]));
    worstPx = Math.max(worstPx, max);
    if (max > 1) report(`${f}: channel difference ${max}`);
  }
}
console.log(`${images} images, ${pams} outputs (${skipped} retired outputs skipped); worst channel difference ${worstPx}, worst relative number difference ${worstRel.toExponential(1)}; ${bad} problems`);
process.exit(bad ? 1 : 0);
