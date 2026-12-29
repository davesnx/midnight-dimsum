# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript and Android.

The [JavaScript](packages/midnight-dimsum/) and [Android](android/lib/)
bindings are available from source only.

## The problem

Dark mode stops at the edges of an image.

You can turn your screen brightness all the way down, enable dark mode,
and still get blinded by a screenshot of a white website while scrolling
through your feed at night.

Dimming every image makes photographs too dark. Inverting every image
turns photographs into negatives. And some images contain both text and
photographs.

midnight-dimsum handles each of these cases differently.

[See before and after comparisons from v0.0.4](docs/v0.0.4.md).

## Matching your reader’s theme

Pass the reader’s background and body text colours to `dim`. If text inside
screenshots looks too dim, raise `brightness` from `0.6` to `0.8`. Inverted
ink stays within the lightness of the page text. For example,
with `text: "#777777"`, raising `brightness` above `0.6` won’t make black ink
any brighter.

`brightness` also sets the highlight target for photos. Midnight Dimsum adjusts
that target for very bright images. The reader’s own text stays unchanged.

| Option | Default | Meaning |
| --- | --- | --- |
| `background` | `#000000` | Page colour behind the image |
| `text` | `#e7e9ea` | Page body text colour |
| `brightness` | `0.6` | Inverted text ceiling and photo highlight target, from `0` to `1` |

Runtime integrations can enable `redFilter` (`red_filter` in Rust) when
the reader uses a red display filter. It defaults to `false`. Omit this
option when building images with the JavaScript package.

The examples start with decoded RGBA8 pixels.

### Kotlin

```kotlin
MidnightDimsum.dim(
    width, height, rgba,
    background = 0x13141b,
    text = 0xe7e9ea,
    brightness = 0.8,
)
```

Kotlin updates the `ByteArray` in place.

### JavaScript

```js
import { dim } from "midnight-dimsum";

const result = dim({ width, height, data: rgba }, {
  background: "#13141b",
  text: "#e7e9ea",
  brightness: 0.8,
});
```

Read the new pixels from `result.data`, or pass `inPlace: true` to reuse `rgba`.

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

## Migrating existing calls

Rename `white` to `brightness`. In the Wasm engine, use `setBrightness`
instead of `setWhite`. Remove `redFilter` from JavaScript package calls.
Rename `process` to `dim` in Rust and the Wasm engine. Rename `bg`
to `background`. In Rust, replace `lum_mode: LumMode::Red` with
`red_filter: true` and `LumMode::Y` with `false`.

In Kotlin, rename `process` to `dim`, `bg` to `background` and `DEFAULT_BG`
to `DEFAULT_BACKGROUND`. Pass `redFilter` by name because `brightness` now
precedes it.
