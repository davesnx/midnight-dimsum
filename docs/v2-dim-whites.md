# v0.0.3: dim only the whites

Commits `fb7b215` (first version) and `0cff30c` (mostly-white images).
Transform id `whites`.

## Why

The user asked for something like CSS `brightness(.6)`, applied only to
the white, with the amount depending on the image, and no inversion.

## Design

1. **White peak:** at least 10 % of the opaque pixels are near-white
   (encoded luminance ≥ 0.9, OKLab chroma < 0.06), and either some content
   is dark (≥ 2 % below 0.5) or white is at least half the image.
2. **With a white peak**, a curve is applied on encoded luminance, as a
   ratio so hue is kept:
   - below a knee (0.4) nothing changes;
   - above it, lightness is pulled down linearly so white lands where
     `brightness(white)` puts it (0.6, #999).
3. **Mostly-white images are dimmed harder** (`0cff30c`). The white level
   and the knee slide with the share of white pixels (smoothstep from 10 %
   to 90 %). At 90 % white the result is a plain `brightness(whiteMostly)`
   (0.4), which keeps the relative contrast of greys.
4. **Without a white peak** (photos), the image is dimmed by one gain per
   image, so that its 99th-percentile luminance lands at white under
   `brightness(.6)`; dark photos get at most `brightness(.8)`.

## Result

Nothing is inverted:

- White pages become mid-grey (or dark grey when the image is mostly
  white).
- Black text stays black, and colours keep their hue.

![v0.0.3 on screenshots and memes](images/v2-screenshots.png)
![v0.0.3 on charts and photos](images/v2-charts-photos.png)

## What was wrong with it

Screenshots that are almost all page stay a large grey rectangle on a black
page: the GitHub card, the LoRA article header, the AT&T email. A pale
photo with no pure white (the glass) is not caught by the white-peak test.
The user asked to detect the text parts, invert them, and dim on top.
