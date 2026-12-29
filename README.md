# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript and Android.

## The problem

Dark mode stops at the edges of an image.

You can turn your screen brightness all the way down, enable dark mode,
and still get blinded by a screenshot of a white website while scrolling
through your feed at night.

Dimming every image makes photographs too dark. Inverting every image
turns photographs into negatives. And some images contain both text and
photographs.

midnight-dimsum handles each of these cases differently.

## Get started

- [JavaScript and TypeScript (Node.js or Bun)](packages/midnight-dimsum/README.md) · Dim a file, byte array or readable stream with `Dimsum.image`.
- [Kotlin (Android)](android/lib/README.md) · Dim a file, byte array or input stream on a worker thread.
- [Rust](crates/midnight-dimsum/README.md) · Enable the `image` feature for encoded bytes.

[Teach your agent how to use this](docs/agent.md)

Use `image` for PNG, JPEG or WebP input. It returns PNG bytes and applies
EXIF orientation. The limits are 16 MiB of input and 4,194,304 pixels.

Use `pixels` for decoded RGBA8. It returns `data`, `width`, `height` and
diagnostic `info`. Both functions return a result and preserve the input by default.

| Option | Default | Meaning |
| --- | --- | --- |
| `background` | `#000000` | Page colour behind the image |
| `text` | `#e7e9ea` | Page body text colour |
| `brightness` | `0.6` | Inverted text ceiling and photo highlight target, from `0` to `1` |
| `redFilter` (`red_filter` in Rust) | `false` | Measure glare on the red channel when the display uses a red filter |

### Kotlin

```kotlin
import dev.sancho.midnightdimsum.Dimsum
import java.io.File

val options = Dimsum.Options(
    background = 0x13141b,
    text = 0xe7e9ea,
    brightness = 0.8,
)
when (val result = Dimsum.image(File("input.jpg"), options)) {
    is Dimsum.Ok -> println("${result.value.size} PNG bytes")
    is Dimsum.Error -> println(result.error)
}
```

For decoded pixels, call `Dimsum.pixels(data, width, height, options)`.

### JavaScript

```js
import * as Dimsum from "midnight-dimsum";

const options = {
  background: "#13141b",
  text: "#e7e9ea",
  brightness: 0.8,
};

const result = await Dimsum.image("input.jpg", options);
if (result.status === "ok") {
  console.log(result.value.length, "PNG bytes");
} else {
  console.error(result.error._tag, result.error.message);
}
```

For decoded RGBA8 data, `Dimsum.pixels(data, { width, height, ...options })`
returns a result synchronously. On success, `result.value.data` holds the pixels.

### Rust

```rust
use midnight_dimsum::{self as dimsum, Rgb8, Settings};

let options = Settings {
    background: Rgb8([0x13, 0x14, 0x1b]),
    text: Rgb8([0xe7, 0xe9, 0xea]),
    brightness: 0.8,
    ..Settings::default()
};
let input = std::fs::read("input.jpg")?;
let png = dimsum::image(&input, &options)?;
println!("{} PNG bytes", png.len());
```

For decoded pixels, call `dimsum::pixels(&data, width, height, &options)?`.

## License

All rights reserved. [Contact David Sancho Moreno](https://github.com/davesnx)
for permission, including for private evaluation. See the [license notice](LICENSE).
