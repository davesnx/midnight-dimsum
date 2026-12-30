# Teach your agent how to use midnight-dimsum

Copy this prompt into your coding agent in the app you want to change.

```text
Integrate midnight-dimsum into this app so bright images are easier to
read in dark mode.

First confirm with me that I have written permission for the intended
use, including installation and testing. If permission is missing or
unclear, stop before downloading or running the library. Keep evaluation
work local unless the permission explicitly allows deployment.

Ask me: “Should we generate dark versions of images at build time,
process them at runtime as the app loads them, or do both?” Wait for my
answer before choosing a library or changing code. If I choose both,
confirm which images belong to each group.

Find where the chosen pipeline decodes images and where the app defines
its background and body text colours. If several paths fit, ask which
one to change. If none fit, explain the mismatch and stop.

Use the authorized source checkout of https://github.com/davesnx/midnight-dimsum
and follow the matching guide at that revision:
- Node.js: packages/midnight-dimsum/README.md
- Kotlin on Android: android/lib/README.md
- Swift on iOS: README.md#swift
- Rust: crates/midnight-dimsum/README.md

Build from source. Run the guide's example on a local screenshot first.
In Node.js, import * as Dimsum from "midnight-dimsum".
Use Dimsum.image(input, options) for encoded images and
Dimsum.pixels(data, { width, height, ...options }) for raw pixels.
Await Dimsum.image. Check result.status before using result.value.
On "error", keep the original and report result.error._tag and result.error.message.
In Kotlin, import dev.sancho.midnightdimsum.Dimsum. Call Dimsum.image(input, options)
or Dimsum.pixels(data, width, height, options) off the UI thread.
Handle Dimsum.Ok and Dimsum.Error. Close streams you open.
In Swift, import MidnightDimsum. Run Dimsum.image(input, options: options)
or Dimsum.pixels(data, width: width, height: height, options: options)
off the main thread. Handle .success and .failure.
In Rust, use midnight_dimsum::image(&input, &options) with the image feature
or midnight_dimsum::pixels(&data, width, height, &options). Propagate errors.
For raw pixels, pass packed RGBA8 with straight alpha, width and height. Keep
originals intact and use them in light mode.

At build time, generate a separate asset for each supported dark theme
using its configured colours. Select the matching asset when displaying
the image.

At runtime, process images off the UI thread using the active theme's
colours. Cache results separately for each theme. Skip images that
already have a matching build-time variant.

Verify with a bright screenshot and a photograph. Check that the
screenshot darkens, text stays legible, the photo retains natural colours,
and switching back to light mode restores the original. Run the project's
relevant checks. Report the revision, changed files, commands, how I can
preview the result, and anything you couldn't verify.
```
