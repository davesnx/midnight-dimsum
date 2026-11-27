# Docs

How the image-darkening algorithm got to where it is, with evidence from
each version.

- [plan.md](plan.md): the problem, the approach, what is done, what is next.
- [v1-night.md](v1-night.md): invert paper and ink, dim photos by a gain.
- [v2-dim-whites.md](v2-dim-whites.md): no inversion, dim only the whites.
- [v3-invert-text-dim.md](v3-invert-text-dim.md): invert text zones, dim
  everything on top. **Current direction.**
- [evaluation.md](evaluation.md): bench numbers for each version.

Every image in `images/` was rendered by the bench's compare page
(`/bench/compare.html`) at the commit that introduced the version, on the X
"lights out" page (#000000 background, #e7e9ea text) with default settings.
Left is the original, right is the result.

The sample images come from Reddit and Hacker News link previews. They are
here as research evidence and belong to their owners.
