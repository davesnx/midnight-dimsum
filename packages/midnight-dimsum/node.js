import { readFile } from "node:fs/promises";
import { makeInit } from "./core.js";

export { Dimmer, dim, version, TRANSFORMS, THEMES } from "./core.js";

/** Loads the wasm from disk. Pass bytes or a module to override. */
export const init = makeInit(() => readFile(new URL("./wasm/midnight_dimsum_js_bg.wasm", import.meta.url)));
