# v0.0.4: invert text zones, dim everything on top

Commits `7075aab` and `b5bd0a4` (keep coloured pixels). Transform id
`textInvert`. **Current direction.**

## Why

v0.0.3 left page-like screenshots as large grey blocks. The user asked to
detect which parts are text, invert those, and apply the dimming on top.

## Design

1. **Text zones:** v0.0.2's mask (`src/mask.js`), unchanged. That is the flat
   light page connected to the border plus the ink on it, with photos
   inside excluded.
2. **Invert the text zones** into the page's range (`invertRange`):
   - Paper becomes the page background.
   - Neutral ink becomes light grey, capped at `brightness(white)` (#999 by
     default). Capping text at the mostly-white level (0.4) was tried and
     made small text unreadable.
   - Colourful pixels in the zone (links, coloured headings, highlights,
     red marks) keep their own lightness, capped at the same level,
     instead of being inverted. Inverting a mid-tone colour only made it
     darker and muddier. The blend goes by OKLab chroma, from 0.03 to
     0.10.
3. **Dim on top:** the rest (photos inside the page, or the whole image
   when there is no page) gets one gain per image. The gain maps the
   99th-percentile luminance to a white level, which falls from `brightness`
   (0.6) to `whiteMostly` (0.4) as the share of light pixels (encoded
   luminance ≥ 0.7) goes from 30 % to 90 %. Pale photos with no pure white
   are therefore dimmed hard too.

## Result

The four hard cases from v0.0.3:

| Image | v0.0.4 |
|---|---|
| GitHub card | text zone 93 %: black card, grey text, the logo and colour bar dimmed |
| LoRA article header | text zone 100 %: dark background, grey title, figure dimmed |
| Glass photo | no text, 82 % light: dimmed with gain 0.15 instead of 0.33 |
| AT&T email | text zone 99 %: black, grey body text, blue links and red marks kept |

![v0.0.4 on screenshots and memes](images/v3-screenshots.png)
![v0.0.4 on charts and photos](images/v3-charts-photos.png)

## Enclosed white (`mask.js`, ring diagrams)

Dan Hollick's "What happens if P = NP?" illustrations showed that the
white inside a ring diagram is not connected to the border. That white was
lumped together with the ring, judged as a photo and dimmed, which left a
grey disk on a black image.

A region enclosed by the page that is not ink but is a **flat graphic**
(at least half of its drawn pixels equal their neighbours: solid fills,
not photo texture) now gets a second pass:

- its paper-coloured pixels count as page;
- its drawn pixels are split into their own regions and judged again, so
  text inside the ring is still ink.

Photos are textured, so a white patch inside a photo stays photo.

![v0.0.4 on the P = NP article illustrations](images/v3-rings-danhollick.png)

## Bright colours in text zones (`invertRange`)

The three dots in the "Set Daily" header stayed vivid after inversion. A
kept colour was capped by lightness only, and this red (`[234, 28, 45]`,
OKLab lightness 0.53) was already under the text cap, so it passed through
unchanged. Its luminance (0.19) is below the text's (0.25), but:

- with an iOS red colour filter, only the red channel reaches the eye: 0.82
  linear against 0.24 for the text, **3.4× brighter**;
- saturated colours look brighter than greys of equal luminance
  (Helmholtz–Kohlrausch effect), more so on black.

Now no channel of a kept colour may exceed the inverted text's level: the
pixel is scaled down, keeping hue and saturation. The red becomes
`[153, 15, 27]`.

## Bright colours in photos (`dim`, channel cap)

The photo gain is set by luminance, so a vivid red could stay far brighter
in its red channel. After the gain, a second soft shoulder now caps the
brightest channel at the image's white level. Hue and saturation are kept,
and pixels under the shoulder do not change. Measured on the 114 images
without a text zone:

| | before | after |
|---|---|---|
| red-channel p99, median photo | 0.30 | 0.29 |
| red-channel p99, p90 | 0.37 | 0.33 |
| red-channel p99, max | 0.51 | 0.37 |
| photos with red p99 > 0.40 | 7 | 0 |
| mean luminance, median photo | 0.046 | 0.045 |

The median photo has 2.4 % of its pixels changed. Most photos look the
same; solid vivid colours (a red logo background) get visibly darker.
`textInvertNoCap` keeps the old behaviour for comparison.

## Letters on a flat picture

The enclosed-white rule above first turned the white meme text on a flat
cartoon ("Socks & slides") into dark letters: the cartoon counted as a flat
graphic, so all its white pixels became page. Enclosed white is now page
only as one area covering at least 1 % of the image. A ring's inside is
one large area; letters are many small ones and stay with the picture.

## Seams between page and photo (`matte`)

A thin light line showed wherever an inverted page met a dimmed photo.
Debugging at 6× zoom found three causes, all light pixels at the boundary
getting the photo treatment:

- **Light edge pixels:** anti-aliasing and JPEG ringing at a photo's edge
  are slightly too grey to be paper, so they join the photo. Dimming keeps
  them light next to a page that turned black. In the Pooh meme, `[210]`
  came out 104 between black and the dimmed photo.
- **Thin lines touching a photo region:** a light gridline touching the
  chart bars joins their region and is dimmed (54) instead of inverted
  (about 13).
- **The 1 px feather:** paper at the mask's edge was a 50/50 blend of
  inverted (black) and dimmed (light grey) paper.

Fix: within 2 px of every page/photo boundary, each pixel takes whichever
treatment is darker. A seam can no longer be brighter than both sides. A
checker for "brighter than both sides, on a mask edge" went from 366 to 30
pixels on the bar chart and from 2,441 to 21 on the Thanksgiving tweet. The
Pooh seam went from 103 to 19. The Pooh count itself rose because its grey
divider is now a crisp, correctly inverted line (79 → 43) that the checker
still flags.

## Known limits

- **Few colours in an image become one tone:** a colour that sits between
  light and dark keeps its lightness, so a coloured caption on a coloured
  block can lose contrast.
- **Text zones need a flat page on the border.** Text on a gradient or on
  a photo is dimmed as photo, not inverted.
- **Dark photos are dimmed little** (gain up to 0.6), by design.
