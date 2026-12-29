# Teach your agent how to use midnight-dimsum

Copy this prompt into your coding agent in the app you want to change.

```text
Integrate midnight-dimsum into this app so bright images are easier to
read in dark mode.

First confirm with me that I have written permission for the intended
use, including installation and testing. If permission is missing or
unclear, stop before downloading or running the library. Keep evaluation
work local unless the permission explicitly allows deployment.

Find where the app decodes and displays images and how it gets its
background and body text colours. Identify the runtime. If several paths
fit, ask which one to change. If none fit, explain the mismatch and stop.

Use the authorized source checkout of https://github.com/davesnx/midnight-dimsum
and follow the matching guide at that revision:
- Node.js: packages/midnight-dimsum/README.md
- Kotlin on Android: android/lib/README.md
- Rust: crates/midnight-dimsum/README.md

Build from source. Run the guide's example on a local screenshot first.
For the integration, reuse the app's decoder. Pass packed RGBA8 pixels
with straight alpha, width and height, and the actual page colours.
Process off the UI thread. Display or encode the result using the app's
existing image pipeline. Keep originals intact and bypass processing in
light mode. Keep cached results separate for different themes.

Verify with a bright screenshot and a photograph. Check that the
screenshot darkens, text stays legible, the photo retains natural colours,
and switching back to light mode restores the original. Run the project's
relevant checks. Report the revision, changed files, commands, how I can
preview the result, and anything you couldn't verify.
```
