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
npm install ../midnight-dimsum/packages/midnight-dimsum
```

## How to use

Put a light screenshot named `input.png` in `dim-example` and save this
as `dim.mjs`. The package includes TypeScript declarations and decodes
PNG, JPEG and WebP files.

```js
import { writeFile } from "node:fs/promises";
import * as Dimsum from "midnight-dimsum";

const result = await Dimsum.image("input.png", { background: "#141414" });
if (result.status === "ok") {
  await writeFile("dimmed.png", result.value);
} else {
  console.error(result.error._tag, result.error.message);
  process.exitCode = 1;
}
```

Run `node dim.mjs`. Open `dimmed.png` next to the original. The white
background should look darker and the text should remain readable.

You can also pass a `Buffer`, a `Uint8Array` or a binary readable stream:

```js
import { createReadStream } from "node:fs";
import * as Dimsum from "midnight-dimsum";

const result = await Dimsum.image(createReadStream("input.jpg"));
```

`Dimsum.image` buffers one image (up to 16 MiB and 4,194,304 pixels) and
resolves to a result. On success, `result.value` is a PNG `Buffer`.
The conversion applies EXIF orientation and drops metadata.
Decoding, dimming and encoding run synchronously after the read. Use a
worker if you need to keep the event loop responsive.

## Dim raw pixels

```js
import * as Dimsum from "midnight-dimsum";

const result = Dimsum.pixels(data, { width, height, brightness: 0.8 });
const pixels = result.status === "ok" ? result.value.data : data;
```

If your app already decodes images, pass `Dimsum.pixels` a `Buffer`, `Uint8Array`
or `Uint8ClampedArray` of **RGBA8 pixels**. Each pixel takes four bytes
(red, green, blue, straight alpha), left to right, top to bottom, with no
row padding. The length must be `width * height * 4`. Encoded PNG or JPEG
bytes need decoding first.

On success, `result.value` contains `data` in the same layout, the original
`width` and `height`, and diagnostic `info` that can change between versions.

## Options

- `background` and `text`: the page background and body text in `#rrggbb`.
  Defaults: `#000000` and `#e7e9ea`.
- `brightness`: a value from `0` to `1` (default `0.6`). Raise it to
  `0.8` for brighter inverted text. The page’s `text` lightness still limits
  the result. This also changes the highlight target for photos.
- `redFilter`: set to `true` to measure glare on the red channel when the
  display uses a red filter. Defaults to `false`.
- `inPlace` (`pixels` only): set to `true` to overwrite the input pixels. By default,
  `Dimsum.pixels` returns a copy.

## Handle errors

Both functions report expected failures as `{ status: "error", error }`.
Use `error._tag` to choose how to recover and `error.message` for diagnostics.

- Both: `InvalidBrightness` or `InvalidColor`.
- `pixels`: `InvalidDimensions` or `InvalidBuffer` (expected and actual byte counts).
- `image`: `ReadError`, `UnsupportedFormat`, `DecodeError`, `EncodeError` or
  `ImageTooLarge` (the `limit` and its `unit`, `"bytes"` or `"pixels"`).

TypeScript narrows `Result<ProcessedImage, PixelError>` and
`Promise<Result<Buffer, ImageError>>` after you await `image` and check
`status`. File writes and unexpected runtime failures can still throw.

## Test the package

From the repository root, `make pkg-test` runs the package tests on Node
and, if installed, Bun.
