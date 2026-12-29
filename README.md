# midnight-dimsum

midnight-dimsum brings dark mode to images. It darkens bright backgrounds,
preserves text contrast, and gently dims photographs. Built in Rust,
available for JavaScript and Android.

## The problem

Dark mode stops at the edges of an image.

You can turn your screen brightness all the way down, enable dark mode,
and still get blinded by a screenshot of a white website while scrolling
through your feed at night.

Dimming every image makes photographs too dark. Inverting every image
turns photographs into negatives. And some images contain both text and
photographs.

midnight-dimsum handles each of these cases differently.

## How to use

Get [written permission](LICENSE) before installing or testing midnight-dimsum.
Build it from source, then use your app's background and text colours to
adapt an image to the page.

- [JavaScript (Node.js)](packages/midnight-dimsum/README.md) · Convert a PNG or JPEG to a dimmed PNG with Sharp.
- [Kotlin (Android)](android/lib/README.md) · Load an image from assets and display it in an `ImageView`.
- [Rust](crates/midnight-dimsum/README.md) · Read a PNG or JPEG and save the result with the `image` crate.

[Teach your agent how to use this](docs/agent.md)

## License

All rights reserved. [Contact David Sancho Moreno](https://github.com/davesnx)
for permission, including for private evaluation. See the [license notice](LICENSE).
