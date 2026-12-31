# midnight dimsum experimental extension

A Chromium and Firefox extension to test the algorithm on real pages. It dims bright
images on dark pages, in the page, with the Midnight Dimsum
core compiled to WebAssembly. Nothing leaves the browser. The extension
only dims images the page could read itself: it downloads each image again
from the page, as the page's own script could (`fetch` with CORS and the
page's credentials rule), and skips it when that is refused.

The extension always runs the newest version of the algorithm. The npm
package and the apps can be behind it.

## Build

### Chrome and Brave

```
make extension
```

Load `extension/src` as an unpacked extension in Chrome 140 or newer, Brave or another Chromium browser.

### Firefox

```
make extension-firefox
```

Open `about:debugging#/runtime/this-firefox`,
click **Load Temporary Add-on**, and select `target/firefox/manifest.json`.
Firefox removes the temporary add-on on restart. After rebuilding, click
**Reload** on the add-on and refresh the pages you want to test.

## Settings

Click the toolbar icon to open Settings in a new tab. It shows image
counts and controls dimming globally or for the site you opened it from.
You can also open Settings from the browser's extension manager.
Automatic mode excludes sites you switch off.
Selected sites only keeps a separate list of sites you switch on. Click
**Remove** to delete a site from the active list. Choose Gentle, Balanced (default) or
Strong, then reload open tabs to apply changes.

For each image, the extension combines its CSS background colour with the
backgrounds behind it. On a dark background it looks for readable text
colour on the image or its ancestors, starting outside any enclosing link.
The algorithm uses these colours to invert text and its background
where appropriate and dim photographic regions. Images on light backgrounds
or without a contrasting text colour stay as they are.

The extension skips images whose shorter displayed side is 96 CSS pixels
or less. It also skips larger images when the image or its immediate parent
is labelled as an avatar or profile picture.

To compare the output with the original, move the pointer over a dimmed
image: a small button at its top-right corner shows which one is on screen,
`dimmed` or `original`. Click it to switch. The click does not reach the
page, so links and page handlers do not run. The choice stays until the
image changes.

`make extension-check` runs the Playwright tests in Chromium.

## Developer reporting

Reporting is off by default. Enable **Advanced settings → Developer mode**
in Settings and reload the site. Hover over the comparison button to
see the background and text colours and processing time.
Hover over a dimmed image on a secure page and click **Report**. This
copies the original pixels as a PNG and opens a GitHub issue draft. Paste
the image into the description, review it and submit it yourself. The
extension sends no image or source URL to GitHub.

Uncheck Developer mode and reload to turn it off. Developer mode retains
the original image files in memory while their dimmed copies are in use.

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
- Pages dark only through `color-scheme`, a gradient, or a backdrop
  that is not behind the image in the DOM are treated as light. Images
  update when the system colour preference changes, when `html` or `body`
  changes class or inline style, or when `data-theme`, `data-color-mode`
  or `data-color-scheme` changes. Other theme switches may need a reload.
- Images larger than 4 megapixels are processed at 4 megapixels; files over
  16 MB or 64 megapixels are left as they are.
- A page that keeps undoing the extension's changes to an image gets the
  original back after 5 tries.
- After the extension is reloaded or disabled, open tabs show new
  images undimmed until they are reloaded.
- Not active in private windows.
- Printing prints the dimmed images.
