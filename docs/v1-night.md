# v0.0.2: invert paper and ink, dim photos by a gain

Commit `606d5a3`. Transform id `night`.

## Why

The first 119 picks showed two patterns:

- **Photos:** the user chose plain CSS `brightness(.6)` for 64 images,
  even dark ones. A highlight roll-off, which leaves mid-tones untouched,
  looked too bright next to a dark page.
- **Text, maps and charts:** the user chose an inversion.

The earlier rules (v0.0.1) also broke in three ways:

- Snow and white sky were inverted into black blotches.
- Chart lines kept white halos.
- Dark images with a thin light border were inverted to white.

## Design

1. **Paper:** the light, near-neutral region connected to the image border
   (`src/mask.js`). It counts as paper only when it is flat (60 % of it
   within 0.03 lightness of the most common value) and carries dark ink
   covering at least 0.2 % of the image. That rejects snow, clouds and
   blank sky.
2. **Ink or photo:** every other connected region is ink when it is
   - small;
   - thin, so that less than 35 % of it survives an erosion of radius 2
     (chart lines, strokes);
   - or neutral without mid-tones (black text, a grey logo).

   Paper-coloured pixels inside a region are ignored when judging it, and
   no single ink region may cover more than 20 % of the image. Everything
   else is photo.
3. **Inversion:** paper and ink are inverted into the page's range, in
   OKLab with Ottosson's toe lightness. Paper becomes the page background,
   ink becomes the page text colour, hue is kept, and chroma is clipped to
   the sRGB gamut.
4. **Photos:** dimmed by one linear gain of 0.32 (the same as
   `brightness(.6)`), lowered further if the image mean would exceed 3×
   the viewport mean.
5. **Images with no paper** are dimmed whole. Dark neutral glyphs on
   transparency are inverted so they stay visible on a dark page.

## Result

| | rules v0.0.1 | v0.0.2 |
|---|---|---|
| mean distance to the user's pick | 0.081 | 0.041 |
| images within 3 % of the pick | 41 % | 76 % |

![v0.0.2 on screenshots and memes](images/v1-screenshots.png)
![v0.0.2 on charts and photos](images/v1-charts-photos.png)

## What was wrong with it

The user: "no need to invert that, just apply more brightness to only the
white".

- Inverted text took the page's text colour (#e7e9ea), which made it the
  brightest thing in the image.
- Turning a screenshot into a negative was more than the user wanted.
