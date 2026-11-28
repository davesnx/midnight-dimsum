import { makeInit } from "./core.js";

export { Dimmer, dim, version, TRANSFORMS, THEMES } from "./core.js";

/**
 * Fetches the wasm next to this file (bundlers copy it as an asset).
 * Pass a URL, Response or bytes to load it from elsewhere.
 */
export const init = makeInit(async () => new URL("./wasm/wiod_js_bg.wasm", import.meta.url));
