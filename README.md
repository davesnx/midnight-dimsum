# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript and Android.

The [JavaScript](packages/midnight-dimsum/) and [Android](android/lib/)
bindings are available from source only.

## The problem

Dark mode stops at the edges of an image.

You can turn your screen brightness all the way down, enable dark mode,
and still get blinded by a screenshot of a white website while scrolling
through your feed at night.

Dimming every image makes photographs too dark. Inverting every image
turns photographs into negatives. And some images contain both text and
photographs.

midnight-dimsum handles each of these cases differently.

[See before and after comparisons from v0.0.4](docs/v0.0.4.md).
