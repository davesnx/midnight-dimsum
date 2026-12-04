# Changes

**In development.** These versions are internal; nothing is published (no npm package, extension or app store release) until the algorithm reaches release quality.

## 0.0.4 (2026-11-27)

"Invert text + dim" (`textInvert`). Text zones (v0.0.2's page mask) are
inverted with text capped at `brightness(.6)`; coloured pixels keep their
lightness; photos are dimmed towards a white level that falls as the image
gets lighter. Details and evidence:
[docs/v3-invert-text-dim.md](docs/v3-invert-text-dim.md),
[docs/v0.0.4.md](docs/v0.0.4.md).

- White enclosed by a flat graphic (the inside of a ring diagram) is page,
  so it turns black instead of a grey disk.
- Enclosed white is page only as one area covering at least 1 % of the
  image, so white letters on a flat cartoon stay with the picture.
- Kept colours in text zones are capped per channel at the text level, so
  a vivid red is no brighter than the text through a red screen filter.
- Photos get the same per-channel cap as a soft shoulder (median photo:
  2.4 % of pixels changed).
- Within 2 px of a page/photo boundary the darker treatment wins, so no
  light seam appears between an inverted page and a dimmed photo.
- The compare page shows several transforms, filters by source, and can
  add a column from an older copy of `src/`.

## 0.0.3 (2026-11-26)

"Dim whites". No inversion: when an image has a white peak, only
the whites are dimmed, harder the more of the image is white.
[docs/v2-dim-whites.md](docs/v2-dim-whites.md)

## 0.0.2 (2026-11-26)

"Night". Paper and ink are inverted into the page's range, and photos
are dimmed by a gain. It also includes the bench: corpus, grid, feed with
a night simulation, stats, and labels.
[docs/v1-night.md](docs/v1-night.md)
