# midnight-dimsum

## Install

The Node.js package is unpublished. You'll need Node.js 22+, npm, rustup,
Make and FFmpeg
(`make setup` checks for it). The package also supports Bun 1.4+.

Run these commands from the directory where you want the two projects.
`make setup` installs the matching `wasm-bindgen` CLI if needed. `make pkg`
builds the WebAssembly files that the package loads at import time.

```sh
git clone https://github.com/davesnx/midnight-dimsum.git
make -C midnight-dimsum setup
make -C midnight-dimsum pkg
mkdir dim-example
cd dim-example
npm init -y
npm install ../midnight-dimsum/packages/midnight-dimsum sharp
```

## How to use

Put a light screenshot named `input.png` in `dim-example` and save this
as `dim.mjs`. Sharp decodes the file and encodes the result. You can also
use a JPEG by changing the input filename.

```js
import sharp from "sharp";
import { dim } from "midnight-dimsum";

const { data, info } = await sharp("input.png")
  .autoOrient()
  .toColourspace("srgb")
  .ensureAlpha()
  .raw()
  .toBuffer({ resolveWithObject: true });

const { width, height } = info;
const out = dim(
  { width, height, data },
  { background: "#141414", text: "#b1b0b0", brightness: 0.8 },
);

await sharp(out.data, { raw: { width, height, channels: 4 } })
  .png()
  .toFile("dimmed.png");
```

Run `node dim.mjs`. Open `dimmed.png` next to the original. The white
background should look darker and the text should remain readable.

If your app already decodes images, pass `dim` a `Buffer`, `Uint8Array`
or `Uint8ClampedArray` of **RGBA8 pixels**. Each pixel takes four bytes
(red, green, blue, straight alpha), left to right, top to bottom, with no
row padding. The length must be `width * height * 4`. Encoded PNG or JPEG
bytes need decoding first.

`out.data` holds the processed pixels in the same layout. `out.width` and
`out.height` are unchanged. `out.info` contains diagnostic values that can
change between versions.

## Options

- `background` and `text`: the page background and body text in `#rrggbb`.
  Defaults: `#000000` and `#e7e9ea`.
- `brightness`: a value from `0` to `1` (default `0.6`). Raise it to
  `0.8` for brighter inverted text. The page’s `text` lightness still limits
  the result. This also changes the highlight target for photos.
- `inPlace`: set to `true` to overwrite the input pixels. By default,
  `dim` returns a copy.

From the repository root, `make pkg-test` runs the package tests on Node
and, if installed, Bun.
