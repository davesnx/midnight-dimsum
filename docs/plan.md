# Plan

## Problem

Reading Twitter/X, Reddit, Hacker News and Shiori at night on a phone, in
dark mode, at minimum brightness, with a red colour filter. The eyes adapt
to the dark page; then a white image (a screenshot of a light web page, a
meme with white caption bars, a chart on white) scrolls in, and the sudden
jump in brightness wakes the reader up.

Stock iOS cannot fix this system-wide: no app can draw over or change
another app's pixels. So the work targets a reference implementation that
reading apps (such as Shiori) and a browser extension can adopt.

## Approach

1. **Research** (`.workplace/docs/image-darkening-research.md`, local):
   - No shipping dark mode darkens large images. Chromium's Auto Dark Mode
     skips anything over 64 CSS px; Android, Dark Reader and Apple Smart
     Invert leave photos alone.
   - Invert lightness in a perceptual space (CIELAB L\* or OKLab with
     Ottosson's toe), not raw OKLab L or HSL.
   - Dim photos with a global curve; avoid local tone mapping.
2. **Bench** (`bench/`, `src/`): 192 real feed images, every transform side
   by side, objective metrics, and labels: the user clicks the best result
   for each image. `src/` has no dependencies, so it moves into an
   extension unchanged.
3. **Algorithm, by iteration on the user's picks and feedback:**
   - [v0.0.2](v1-night.md) inverted screenshots and dimmed photos.
   - [v0.0.3](v2-dim-whites.md) dropped inversion and dimmed only the whites.
   - [v0.0.4](v3-invert-text-dim.md) brings inversion back for the text zones
     only and dims everything on top.

## Status

| Step | State |
|---|---|
| Research | done |
| Bench, corpus of 192 images, 119 picks | done |
| v0.0.1, v0.0.2, v0.0.3 | done, removed from the code; described here |
| v0.0.4 | done (`b5bd0a4`), then 0.1.0 with fixes (`8b7a67b`) |
| Chrome extension | next |
| Shiori integration | later |

## Next

1. **Chrome MV3 extension** running `src/`:
   - fetch images through the service worker, so cross-origin pixels can
     be read;
   - process them in a worker or WebGL;
   - swap or hide each image before it is first painted, so there is no
     bright flash.
2. **Measure the cost per image** on a mid-range phone.
3. **Night test on the phone:** Edge or Firefox for Android, since Chrome
   for Android has no extensions.
4. **Open questions:**
   - Lighter dark pages (X "dim", Reddit).
   - GIFs and video.
   - Whether thin coloured text needs its own rule.
