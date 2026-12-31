# Midnight Dimsum extension

A Chromium extension to test the algorithm on real pages. It dims bright
images on dark pages, in the page, with the Midnight Dimsum
core compiled to WebAssembly. Nothing leaves the browser. The extension
only dims images the page could read itself: it downloads each image again
from the page, as the page's own script could (`fetch` with CORS and the
page's credentials rule), and skips it when that is refused.

The extension always runs the newest version of the algorithm. The npm
package and the apps can be behind it.

## Build

```
make extension
```

The output is `extension/src`. It needs Chrome 140 or newer.

The toolbar button switches the current site off and on, and tells the
algorithm that a red screen filter is on.

To compare the output with the original, move the pointer over a dimmed
image: a small button at its top-right corner shows which one is on screen,
`dimmed` or `original`. Click it to switch. The click does not reach the
page, so links and page handlers do not run. The choice stays until the
image changes.

`make extension-check` runs the Playwright tests in Chromium.

## Known limits

- Not dimmed: images inside shadow roots or iframes, CSS backgrounds from
  stylesheets, `::before`/`::after`, canvas, SVG images, video and its
  poster, `data:` and `blob:` images, GIFs and other animated images.
- Cross-origin images whose server does not allow the page's origin by CORS
  are left as they are (on X and Mastodon the image servers allow it; Reddit
  and Bluesky are not checked yet).
- Each processed image is downloaded a second time, as a CORS request from
  the page. A server that answers it with another picture of the same size
  gives a dimmed copy of that picture.
- Pages whose Content Security Policy blocks `data:` images are
  not dimmed.
- A page is dark when an element behind the image has a dark background
  colour. Pages dark only through `color-scheme`, a gradient, or a backdrop
  that is not behind the image in the DOM are treated as light. The colours
  are read when the image is processed; a later theme change is noticed on
  reload only.
- Images larger than 4 megapixels are processed at 4 megapixels; files over
  16 MB or 64 megapixels are left as they are.
- A page that keeps undoing the extension's changes to an image gets the
  original back after 5 tries.
- After the extension is reloaded or disabled, open tabs show new
  images undimmed until they are reloaded.
- Not active in private windows.
- Printing prints the dimmed images.
