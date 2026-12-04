# Docs

How the image-darkening algorithm got to where it is, with evidence from
each version.

- [v0.1.md](v0.1.md): **release 0.1.0**, with evidence. Changes:
  [../CHANGES.md](../CHANGES.md).
- [plan.md](plan.md): the problem, the approach, what is done, what is next.
- v0.0.1: hand-written rules that pick one transform per image (`auto`);
  numbers in [evaluation.md](evaluation.md).
- [v1-night.md](v1-night.md), v0.0.2 (tag 0.0.1): invert paper and ink, dim
  photos by a gain.
- [v2-dim-whites.md](v2-dim-whites.md), v0.0.3 (tag 0.0.2): no inversion, dim
  only the whites.
- [v3-invert-text-dim.md](v3-invert-text-dim.md), v0.0.4 (tag 0.0.3, then
  0.1.0): invert text zones, dim everything on top. The current algorithm.
- [evaluation.md](evaluation.md): bench numbers for each version.

Algorithm versions are named v0.0.1 to v0.0.4. The git tags are numbered
one behind: `0.0.1` (`606d5a3`) is v0.0.2, `0.0.2` (`0cff30c`) is v0.0.3,
`0.0.3` (`b5bd0a4`) and `0.1.0` are v0.0.4. The code of v0.0.1 to v0.0.3
is gone; check out their tags to run them. Every image in `images/` was rendered by the bench's compare page
(`/bench/compare.html`) at the commit that introduced the version, on the X
"lights out" page (#000000 background, #e7e9ea text) with default settings.
Left is the original, right is the result.

The sample images come from Reddit and Hacker News link previews. They are
here as research evidence and belong to their owners.
