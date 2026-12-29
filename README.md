# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript, Android and iOS.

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

- [JavaScript (Node.js)](packages/midnight-dimsum/README.md) · Convert a PNG or JPEG to a dimmed PNG with Sharp.
- [Kotlin (Android)](android/lib/README.md) · Load an image from assets and display it in an `ImageView`.
- [Swift (iOS)](#swift) · Build the local Swift package and dim RGBA pixels in place.
- [Rust](crates/midnight-dimsum/README.md) · Read a PNG or JPEG and save the result with the `image` crate.

[Teach your agent how to use this](docs/agent.md)

| Option | Default | Meaning |
| --- | --- | --- |
| `background` | `#000000` | Page colour behind the image |
| `text` | `#e7e9ea` | Page body text colour |
| `brightness` | `0.6` | Inverted text ceiling and photo highlight target, from `0` to `1` |

### Kotlin

```kotlin
MidnightDimsum.dim(
    width, height, rgba,
    background = 0x13141b,
    text = 0xe7e9ea,
    brightness = 0.8,
)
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
import MidnightDimsum

try MidnightDimsum.dim(
    width: width, height: height, rgba: &rgba,
    background: 0x13141b, text: 0xe7e9ea, brightness: 0.8, redFilter: false)
```

Pass a mutable `[UInt8]` of RGBA8 pixels with straight alpha, top row first
and no padding. The call updates the array synchronously. Set `redFilter`
to `true` to measure glare on the red channel. It defaults to `false`.

Invalid dimensions, a byte count other than `width * height * 4`, colours
outside `0x000000...0xffffff` or a `brightness` outside `0...1` throw
`MidnightDimsum.DimError.invalidInput`. Errors leave the pixels unchanged.

Run `make ios-test` on macOS to compare Swift output byte for byte with
Rust `TextInvert` using default and custom settings. This test builds a
temporary host package and needs no iOS Rust targets.

### JavaScript

```js
import { dim } from "midnight-dimsum";

const result = dim({ width, height, data: rgba }, {
  background: "#13141b",
  text: "#e7e9ea",
  brightness: 0.8,
});
```

### Rust

```rust
use midnight_dimsum::{Job, Rgb8, Rgba, Scratch, Settings, Transform};

let settings = Settings {
    background: Rgb8([0x13, 0x14, 0x1b]),
    text: Rgb8([0xe7, 0xe9, 0xea]),
    brightness: 0.8,
    ..Settings::default()
};
let mut scratch = Scratch::new();
let image = Rgba::new(width, height, &rgba)?;
let mut output = vec![0; rgba.len()];
Job::new(image, &settings, &mut scratch).dim(Transform::TextInvert, &mut output)?;
```

## License

All rights reserved. [Contact David Sancho Moreno](https://github.com/davesnx)
for permission, including for private evaluation. See the [license notice](LICENSE).
