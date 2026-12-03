# Midnight Dimsum for Chrome and Firefox

Dims bright images on dark pages, in the page, with the Midnight Dimsum
core compiled to WebAssembly. Nothing leaves the browser. The extension
only dims images the page could read itself: it downloads each image again
from the page, as the page's own script could (`fetch` with CORS and the
page's credentials rule), and skips it when that is refused.

## Build and load

```
make extension
```

- Chrome: `chrome://extensions`, Developer mode, Load unpacked,
  `extension/src`.
- Firefox 127 or later: `about:debugging#/runtime/this-firefox`, Load
  Temporary Add-on, `extension/src/manifest.json`.

The toolbar button switches the current site off and on, and tells the
algorithm that a red screen filter is on.

`make extension-check` runs the Playwright tests in Chromium and Firefox.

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
- In Chrome, pages whose Content Security Policy blocks `data:` images are
  not dimmed.
- A page is dark when an element behind the image has a dark background
  colour. Pages dark only through `color-scheme`, a gradient, or a backdrop
  that is not behind the image in the DOM are treated as light. A theme
  change through a new stylesheet is noticed on reload only.
- Images larger than 4 megapixels are processed at 4 megapixels; files over
  16 MB or 64 megapixels are left as they are.
- A page that keeps undoing the extension's changes to an image gets the
  original back after 5 tries.
- After the extension is reloaded or disabled in Chrome, open tabs show new
  images undimmed until they are reloaded.
- Not active in private windows.
- Printing prints the dimmed images.
- Safari is not tested.
