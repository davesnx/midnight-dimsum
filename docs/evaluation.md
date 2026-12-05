# Evaluation

All numbers come from the bench's Stats view, over the 192 corpus images,
with the X "lights out" page and default settings. They were measured at
each version's commit (`606d5a3`, `0cff30c`, `b5bd0a4`).

## Columns

- **T1:** the 99th-percentile luminance is no higher than the page's text
  luminance.
- **T2:** the image mean is at most 3× the viewport mean.
- **jump:** the image mean ÷ the viewport mean (lower means a smaller
  brightness step).
- **dist to pick:** the mean absolute difference, in 8-bit sRGB ÷ 255,
  from the result the user clicked as best. 119 images have a pick.

## Caveat

The picks were made before v0.0.3 and v0.0.4 existed, among the baselines, the
roll-off, the matte and auto (mostly `brightness(.6)` and the matte). So
"dist to pick" favours transforms that resemble those columns. It is not a
verdict on v0.0.3 or v0.0.4; those were judged by eye, on the user's feedback.

| Transform | T1 and T2 | median jump | p90 jump | dist to pick | within 3 % of pick |
|---|---|---|---|---|---|
| Original | 31 % | 3.8 | 11.0 | 0.395 | 8 % |
| CSS `brightness(.6)` | 77 % | 1.3 | 3.5 | 0.206 | 55 % |
| CSS `invert(1) hue-rotate(180deg)` | 31 % | 3.3 | 10.1 | 0.390 | 24 % |
| Chromium HSL invert | 6 % | 8.2 | 11.8 | 0.533 | 2 % |
| rules v0.0.1 (`auto`) | 100 % | 1.0 | 3.0 | 0.077 | 42 % |
| **v0.0.2** at `606d5a3` | 100 % | 0.4 | 1.5 | 0.044 | 76 % |
| **v0.0.3** at `0cff30c` | 100 % | 1.4 | 2.0 | 0.165 | 39 % |
| **v0.0.4** at `b5bd0a4` | 100 % | 0.4 | 1.4 | 0.050 | 57 % |

## Reading it

- **v0.0.4 has the lowest brightness jump:** a typical image ends up at 0.4×
  the page's average brightness, and 9 in 10 at 1.4× or less. The original
  is 3.8× typical and 11× at p90.
- **v0.0.3 is the closest to "just dim"**, so it keeps the biggest jump of the
  three.
- **Speed:** every version runs in 10–20 ms per image at 480 px in a
  desktop browser worker.
