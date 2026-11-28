# midnight-dimsum

Dims some images, so your feed doesn't wake you up at midnight. The
algorithm is Rust (`crates/wiod`) compiled to wasm (`crates/wiod-js`); this
package is a small ES-module wrapper. One build runs in Node ≥ 22, Bun and
browsers. Not published yet (decision 15): `"private": true`.

```sh
make pkg        # builds wasm/ (cargo + wasm-bindgen)
make pkg-test   # node --test, plus bun test if bun is installed
```

```js
import { init, dim, Dimmer } from "midnight-dimsum";

await init(); // Node reads the .wasm from disk; browsers fetch it next to the module

const out = dim({ width, height, data }, { bg: "#141414", text: "#b1b0b0" });
// out.data: RGBA8; out.info: { applied, textZone, lightShare, level, gain }

const d = new Dimmer({ theme: "x-lights-out" }); // reuse for many images
d.processInPlace(image);
d.free();
```

Decoding and encoding are the host's job, for example with sharp:

```js
const { data, info } = await sharp(file).ensureAlpha().raw().toBuffer({ resolveWithObject: true });
new Dimmer(page).processInPlace({ width: info.width, height: info.height, data });
await sharp(data, { raw: { ...info, channels: 4 } }).webp().toFile(out);
```

Options: `theme`, `bg`, `text`, `white` (0.6), `whiteMostly` (0.4),
`darkMax` (0.8), `redFilter`, `transform` (`"textInvert"`). Types in
`index.d.ts`.
