# white-img-on-dark

A bench for darkening bright images on dark pages, so that a white
screenshot in a night-time feed stops waking you up. It compares transforms
on real feed images, scores them, and collects labels for training a
classifier. The code in `src/` is plain ES modules with no dependencies,
meant to move into a browser extension or a reading app unchanged.

Background and sources: `.workplace/docs/image-darkening-research.md`.

## Run

```sh
npm run fetch-corpus   # ~190 images from Reddit (via Arctic Shift) and HN og:images
npm run serve          # http://127.0.0.1:4719/bench/
node scripts/serve.mjs --host 0.0.0.0 --port 25000   # reachable from other machines
npm test
```

Drop your own images into `corpus/images/`; they show up with source "local".

## The bench

- **Grid**: one row per image, one column per transform, with metrics under
  each cell. Set the image's class with the select, and click the cell that
  looks best. Both are saved to `corpus/labels.json`.
- **Feed**: a single column like X, showing one transform. Tap an image to
  flip to the original. Turn on **night** (iOS red filter plus dimming) and
  scroll it in a dark room.
- **Stats**: runs every filtered image through every transform and
  aggregates the metrics, your labels and your picks. **Save dataset** writes
  features, labels and metrics to `corpus/dataset.json` for training.

Settings: page theme (background and text colour), `k`, the roll-off knee,
the luminance used for glare (luminance or red channel), and the working
resolution.

## Targets

Every target is relative to the page, because the eye is adapted to it.

- **T1**: the image's 99th-percentile luminance is at most the page's text
  luminance.
- **T2**: the image's mean luminance, composited on the page, is at most
  `k` × the viewport mean (default `k = 3`). `jump` in the grid is the image
  mean ÷ the viewport mean.

Both numbers are borrowed from office-lighting standards and are not
validated for night reading (research doc §1.2). The roll-off and the matte
are built to meet them, so passing T1 and T2 says nothing about quality.
Judge quality by eye and by the labels.

## Transforms

| id | what it does |
|---|---|
| `none` | original |
| `cssBrightness` | CSS `brightness(.6)` |
| `cssInvertHue` | CSS `invert(1) hue-rotate(180deg)` |
| `chromiumHsl` | Chromium Auto Dark Mode's image filter (HSL lightness inversion in linear light) |
| `invertRange` | OKLab with Ottosson's toe lightness L_r, inverted into the page range (paper → page background, ink → page text), hue kept, chroma clipped to the gamut |
| `rolloff` | global highlight roll-off on luminance, applied as a ratio. Identity below the knee; the cap starts at T1 and drops until T2 holds |
| `matte` | the light region connected to the image border, plus the ink it encloses, gets `invertRange`; the rest (photos, avatars, coloured bars) gets `rolloff`; the two are blended with a feathered mask |
| `auto` | rules v0 (`src/analyze.js` `classifyV0`): dark → none/rolloff, transparent → by glyph lightness, page region ≥ 15 % → matte, Chromium's tree says invert → invertRange, else rolloff |

The grid also shows the decision of a port of Chromium's image classifier,
including its decision tree and its 4→10→1 network, with the weights decoded
from `darkmode_classifier.cc`.

## Layout

```
src/color.js      sRGB, OKLab, toe lightness, gamut clipping
src/context.js    page themes and the T1/T2 targets
src/image.js      RGBA <-> linear planes
src/mask.js       page region: border flood fill + ink-hole filling + feather
src/transforms.js baselines and candidates
src/analyze.js    features, Chromium classifier port, rules v0
src/metrics.js    T1/T2, jump, glare proxy, hue error, contrast kept
src/pipeline.js   analyse + run + score one image
bench/            the web UI (module worker pool, no build step)
scripts/          corpus fetcher, server
```
