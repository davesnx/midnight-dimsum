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

Up to 0.1.0 the algorithm was JavaScript (`src/` at commit `8b7a67b`). The Rust
port reproduced it exactly: on the 204-image corpus every output of all 12
transforms was identical to the JS, and every feature, decision and metric
matched to 1e-12. Versions v0.0.1 to v0.0.3 have since been removed from
Rust. `make parity` re-checks the 9 transforms that remain: it runs `src/`
from the tag (`git archive 8b7a67b src`) and the Rust code on `corpus/pam/`,
and compares their outputs, features, Chromium verdicts and metrics. It
skips the JS outputs of the removed versions. Once the algorithm changes in
Rust, parity holds only for the unchanged transforms; update the reference
tag when a change is accepted.

`make bench` times the v0.0.4 pixel stages (decode, OKLab, invertRange, dim,
encode) in Rust. On the corpus the Rust port runs the whole bench pipeline
about 3.6x faster than the JS did (69 s against 251 s, native, one thread).

## The bench

- **Grid**: one row per image, one column per transform, with metrics under
  each cell. Set the image's class with the select, and click the cell that
  looks best. Both are saved to `corpus/labels.json`.
- **Feed**: a single column like X, showing one transform. Tap an image to
  flip to the original. Turn on **night** (iOS red filter plus dimming) and
  scroll it in a dark room.
- **Compare** (`/bench/compare.html`): original → `textInvert` side by side for every image; `?ids=a,b` picks images, `?transform=matte` compares another transform.
- **Stats**: runs every filtered image through every transform and
  aggregates the metrics, your labels and your picks. **Save dataset** writes
  features, labels and metrics to `corpus/dataset.json` for analysis.

Settings: page background and text colour, `k`, the roll-off knee, the photo white level, the white level of a mostly light image and the dark maximum,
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
| `textInvert` | **algorithm v0.0.4**: text zones (the page mask, below) are inverted, with inverted text capped at `brightness(white)` (#999); photos and images without a page are dimmed by one gain in linear light so highlights land at a white level that drops from `white` to `whiteMostly` as the share of light pixels goes from 30 % to 90 %. A dark photo is kept at most at `brightness(darkMax)` |
| `textInvertNoCap` | v0.0.4 without the per-channel cap on photos |

Earlier versions (v0.0.1 rules, v0.0.2 `night`, v0.0.3 `whites`) are
described in [`docs/`](docs/README.md); their code is gone.

### The page mask

The text zones of v0.0.4 and of `matte` come from `mask.rs`:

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
Stats compares each transform's output with the one you picked
(`dist to pick`: mean |Δ| in 8-bit sRGB ÷ 255).

The grid also shows the decision of a port of Chromium's image classifier,
including its decision tree and its 4→10→1 network, with the weights decoded
from `darkmode_classifier.cc`.

## Layout

```
crates/midnight-dimsum/src/color.rs       sRGB, OKLab, toe lightness, gamut clipping
crates/midnight-dimsum/src/context.rs     settings and the T1/T2 targets
crates/midnight-dimsum/src/image.rs       RGBA <-> linear planes
crates/midnight-dimsum/src/mask.rs        page region: border flood fill + ink-hole filling + feather
crates/midnight-dimsum/src/transforms.rs  baselines and candidates
crates/midnight-dimsum/src/analyze.rs     features, Chromium classifier port
crates/midnight-dimsum/src/metrics.rs     T1/T2, jump, glare proxy, hue error, contrast kept
crates/midnight-dimsum/src/lib.rs         Job: analyse + process + metrics for one image
crates/midnight-dimsum/tests/             behaviour tests (ported from the JS tests)
crates/midnight-dimsum/benches/kernel.rs  per-stage timing
crates/midnight-dimsum-bench/             wasm bindings for the bench (JSON), native corpus runner
crates/midnight-dimsum-js/                wasm bindings for the npm package (packages/midnight-dimsum)
bench/                                    the web UI (module worker pool; bench/dimsum.js loads bench/pkg)
scripts/                                  corpus fetcher, server, PAM corpus, JS reference runner, compare
```
