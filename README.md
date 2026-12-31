# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript, Android and iOS.

## The problem

Dark mode stops at the edges of an image.

You can turn your screen brightness all the way down, enable all accessibility features on your device
and still get blinded by a screenshot of a white website while scrolling
through your feed.

Dimming every image makes photographs too dark. Inverting every image
turns photographs into negatives and some images contain both text and
photographs. `midnight-dimsum` handles each of these cases differently.

## Get started

- [JavaScript and TypeScript (Node.js or Bun)](packages/midnight-dimsum/README.md) · Dim a file, byte array or readable stream with `Dimsum.image`.
- [Kotlin (Android)](android/lib/README.md) · Dim a file, byte array or input stream on a worker thread.
- [Swift (iOS)](#swift) · Dim `Data`, a file URL or an input stream.
- [Rust](crates/midnight-dimsum/README.md) · Enable the `image` feature for encoded bytes.
- Experimental browser extension for [Chrome and Brave](extension/README.md#chrome-and-brave) or [Firefox](extension/README.md#firefox) · Dim bright images on dark pages.

[Teach your agent how to use this](docs/agent.md)

Use `image` for PNG, JPEG or WebP input. It returns PNG bytes and applies
EXIF orientation. The limits are 16 MiB of input and 4,194,304 pixels.

Use `pixels` for decoded RGBA8. It returns `data`, `width`, `height` and
diagnostic `info`. Both functions return a result and preserve the input by default.
In the examples below, `data`, `width` and `height` come from your image decoder.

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
when (val result = Dimsum.pixels(data, width, height, options)) {
    is Dimsum.Ok -> println("${result.value.data.size} RGBA bytes")
    is Dimsum.Error -> println(result.error)
}
```

### Swift

For iOS 15 or later, use a Mac with Xcode and the `aarch64-apple-ios` and
`aarch64-apple-ios-sim` Rust targets. Run `make ios` from the repository root
to build `ios/CMidnightDimsum.xcframework` for arm64 devices, arm64 simulators
and the host Mac. For Intel simulators, also install the `x86_64-apple-ios`
Rust target and run `make ios IOS_INTEL_SIM=1`.

Add `ios/` as a local Swift package in Xcode and link `MidnightDimsum` to your
app target. Rebuild the XCFramework after changing Rust or the C header.

```swift
import Foundation
import MidnightDimsum

let options = Dimsum.Options(background: 0x13141b, brightness: 0.8)
switch Dimsum.image(fileURL, options: options) {
case .success(let png): print("\(png.count) PNG bytes")
case .failure(let error): print(error)
}
switch Dimsum.pixels(data, width: width, height: height, options: options) {
case .success(let image): print("\(image.data.count) RGBA bytes")
case .failure(let error): print(error)
}
```

Run both calls off the main thread. `Dimsum.image` returns `Result<Data, Dimsum.Failure>`
and accepts `Data`, a local file `URL` or a blocking `InputStream`. It closes
only streams it opens.

`Dimsum.pixels` takes packed, straight-alpha RGBA8 `[UInt8]`.
The result contains `Dimsum.ProcessedImage` or `Dimsum.Failure`.
Use `Dimsum.pixels(inPlace: &data, width: width, height: height)` to replace
the input on success.

Run `make ios-test` on macOS to compare Swift output byte for byte with
Rust `image` and `pixels`. This test builds a
temporary host package and needs no iOS Rust targets.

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

const pixels = Dimsum.pixels(data, { width, height, ...options });
if (pixels.status === "ok") {
  console.log(pixels.value.data.length, "RGBA bytes");
} else {
  console.error(pixels.error._tag, pixels.error.message);
}
```

`Dimsum.pixels` returns its result synchronously.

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

let pixels = dimsum::pixels(&data, width, height, &options)?;
println!("{} RGBA bytes", pixels.data.len());
```

## License

All rights reserved. [Contact David Sancho Moreno](https://github.com/davesnx)
for permission, including for private evaluation. See the [license notice](LICENSE).
