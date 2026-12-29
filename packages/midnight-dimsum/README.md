# midnight-dimsum

Dims some images, so your feed doesn't wake you up at midnight. Node ≥ 22
and Bun ≥ 1.4 (both tested: byte-identical on the corpus). The algorithm is Rust (`crates/midnight-dimsum`)
compiled to wasm (`crates/midnight-dimsum-js`), loaded synchronously at import. Not
published yet (decision 15): `"private": true`.

```js
import { dim } from "midnight-dimsum";

const out = dim({ width, height, data }, { background: "#141414", text: "#b1b0b0", brightness: 0.8 });
// out.data: RGBA8 (Uint8Array); out.info: { textZone, lightShare, level, gain }
```

Options:

- `background`, `text`: the page the image sits on, as `"#rrggbb"`. `text`
  is the body text colour, not a link or accent colour: inverted text in the
  image takes its colour, and greys are mixes of the two. Default: X
  "Lights out", `#000000` and `#e7e9ea`.
- `brightness`: a value from `0` to `1` (default `0.6`). Raise it to
  `0.8` for brighter inverted text. The page’s `text` lightness still limits
  the result. This also changes the highlight target for photos.
- `inPlace`: overwrite `data`, no copy.

Decoding and encoding are yours, for example with sharp:

```js
const { data, info } = await sharp(file).ensureAlpha().raw().toBuffer({ resolveWithObject: true });
dim({ width: info.width, height: info.height, data }, { ...page, inPlace: true });
await sharp(data, { raw: { width: info.width, height: info.height, channels: 4 } }).webp().toFile(out);
```

`make pkg` builds `wasm/`; `make pkg-test` runs the tests on Node, and on
Bun when `bun` is on the PATH (`npm run test:bun`).
