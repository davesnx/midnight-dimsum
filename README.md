# Midnight Dimsum

A bench for darkening bright images on dark pages, so that a white
screenshot in a night-time feed stops waking you up. It compares transforms
on real feed images, scores them, and records which result you pick as best,
so each version of the algorithm can be checked against your picks. The
algorithm is a Rust crate with no dependencies (`crates/midnight-dimsum`), meant to embed
in a browser extension (as wasm) or a reading app; the bench runs it as wasm.

Background and sources: `.workplace/docs/image-darkening-research.md`. The algorithm history, with before/after images, is in [`docs/`](docs/README.md).

## Run

Needs Rust (`rust-toolchain.toml`), node and ffmpeg; `make setup` installs the
toolchain and wasm-bindgen.

```sh
make fetch-corpus      # ~190 images from Reddit (via Arctic Shift) and HN og:images
make serve             # builds the wasm, then http://127.0.0.1:4719/bench/
node scripts/serve.mjs --host 0.0.0.0 --port 25000   # reachable from other machines
make test              # Rust tests
make check             # lint, tests, wasm build, parity with the JS reference
make help              # every target
```

Drop your own images into `corpus/images/`; they show up with source "local".

## Reference

Up to 0.1.0 the algorithm was JavaScript (`src/` at tag `0.1.0`). The Rust
port reproduces it exactly: on the 204-image corpus every output of all 12
transforms is identical to the JS, and every feature, decision and metric
matches to 1e-12. `make parity` re-checks this: it runs `src/` from the tag
(`git archive 0.1.0 src`) and the Rust code on `corpus/pam/` and compares.
Once the algorithm changes in Rust, parity holds only for the unchanged
transforms; update the reference tag when a change is accepted.

`make bench` times the v3 pixel stages (decode, OKLab, invertRange, dim,
encode) in Rust. On the corpus the Rust port runs the whole bench pipeline
about 3.6x faster than the JS did (69 s against 251 s, native, one thread).

## The bench

- **Grid**: one row per image, one column per transform, with metrics under
  each cell. Set the image's class with the select, and click the cell that
  looks best. Both are saved to `corpus/labels.json`.
- **Feed**: a single column like X, showing one transform. Tap an image to
  flip to the original. Turn on **night** (iOS red filter plus dimming) and
  scroll it in a dark room.
- **Compare** (`/bench/compare.html`): original → `textInvert` side by side for every image; `?ids=a,b` picks images, `?transform=night` compares another transform.
- **Stats**: runs every filtered image through every transform and
  aggregates the metrics, your labels and your picks. **Save dataset** writes
  features, labels and metrics to `corpus/dataset.json` for analysis.

Settings: page theme (background and text colour), `k`, the roll-off knee, the photo white level and dark maximum,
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
| `night` | **algorithm v1**, one rule for every image (below) |
| `textInvert` | **algorithm v3**: text zones (v1's page mask: flat light page on the border plus the ink on it) are inverted, with inverted text capped at `brightness(white)` (#999); photos and images without a page are dimmed so highlights land at a white level that drops from `white` to `whiteMostly` as the share of light pixels goes from 30 % to 90 % |
| `whites` | **algorithm v2**, no inversion: when at least `whiteShare` (10 %) of the image is near-white and some of it is dark, lightness above `whiteKnee` (0.4) is pulled down so white lands at CSS `brightness(white)` (0.6), and darker colours are unchanged. The more of the image is white, the harder it is dimmed: at 90 % white it becomes a plain `brightness(whiteMostly)` (0.4); images without a white peak get v1's photo dimming |
| `auto` | rules v0 (`analyze.rs` `classify_v0`): dark → none/rolloff, transparent → by glyph lightness, page region ≥ 15 % → matte, Chromium's tree says invert → invertRange, else rolloff |

### Algorithm v1 (`night`)

Built from the first 119 picks: you chose plain `brightness(.6)` for 64 of
them (every photo, even dark ones), and an inversion for text, maps and
charts.

1. **Paper**: the light, near-neutral region connected to the image border
   (`mask.rs`). It only counts as paper when most of it sits at one
   lightness and it carries dark ink. Snow, clouds and blown-out sky are
   light and touch the border, but they are textured or blank, so they are
   not paper.
2. **Ink vs photo**: every other connected region is ink when it is small,
   thin (chart lines, strokes) or neutral without mid-tones (black text, a
   grey logo). Paper-coloured pixels inside a region (a chart area boxed in
   by its lines) are ignored when judging it. Ink is never one region larger
   than 20 % of the image. Everything else is photo.
3. **Paper and ink** are inverted into the page's range (`invertRange`).
4. **Photos** are dimmed by one gain in linear light, chosen per image: the
   photo's highlights (99th percentile) land where white lands under CSS
   `brightness(.6)` (`white`). Bright photos are dimmed more than dark ones,
   and a dark photo is kept at most at `brightness(.8)` (`darkMax`). The gain
   drops further if T2 fails; a shoulder rounds off the top 1 %.
5. **No paper**: the whole image is dimmed. On transparency, dark neutral
   glyphs are inverted so they stay visible, and coloured logos are dimmed.

Stats compares each transform's output with the one you picked
(`dist to pick`: mean |Δ| in 8-bit sRGB ÷ 255). On the first 119 picks:

| | rules v0 | algorithm v1 |
|---|---|---|
| mean distance to pick | 0.081 | 0.041 |
| within 3 % of pick | 41 % | 76 % |

The grid also shows the decision of a port of Chromium's image classifier,
including its decision tree and its 4→10→1 network, with the weights decoded
from `darkmode_classifier.cc`.

## Layout

```
crates/midnight-dimsum/src/color.rs       sRGB, OKLab, toe lightness, gamut clipping
crates/midnight-dimsum/src/context.rs     settings, page themes and the T1/T2 targets
crates/midnight-dimsum/src/image.rs       RGBA <-> linear planes
crates/midnight-dimsum/src/mask.rs        page region: border flood fill + ink-hole filling + feather
crates/midnight-dimsum/src/transforms.rs  baselines and candidates
crates/midnight-dimsum/src/analyze.rs     features, Chromium classifier port, rules v0
crates/midnight-dimsum/src/metrics.rs     T1/T2, jump, glare proxy, hue error, contrast kept
crates/midnight-dimsum/src/lib.rs         Job: analyse + process + metrics for one image
crates/midnight-dimsum/tests/             behaviour tests (ported from the JS tests)
crates/midnight-dimsum/benches/kernel.rs  per-stage timing
crates/midnight-dimsum-bench/             wasm bindings for the bench (JSON), native corpus runner
crates/midnight-dimsum-js/                wasm bindings for the npm package (packages/midnight-dimsum)
bench/                                    the web UI (module worker pool; bench/dimsum.js loads bench/pkg)
scripts/                                  corpus fetcher, server, PAM corpus, JS reference runner, compare
```
