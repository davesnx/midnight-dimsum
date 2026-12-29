# midnight-dimsum

## Install

Install current stable Rust and Cargo. Create a binary next to the source
checkout:

```sh
git clone https://github.com/davesnx/midnight-dimsum.git
cargo new dim-example
cd dim-example
```

Add this line under `[dependencies]` in `dim-example/Cargo.toml`.
Enable `image` to decode PNG, JPEG and WebP and encode PNG.

```toml
midnight-dimsum = { path = "../midnight-dimsum/crates/midnight-dimsum", features = ["image"] }
```

## How to use

Put a screenshot named `input.png` in `dim-example` and replace `src/main.rs`
with the following. For a JPEG, change the input filename.

```rust
use midnight_dimsum::{self as dimsum, Rgb8, Settings};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = std::fs::read("input.png")?;
    let options = Settings {
        background: Rgb8([0x14; 3]),
        text: Rgb8([0xb1, 0xb0, 0xb0]),
        brightness: 0.8,
        ..Settings::default()
    };
    std::fs::write("dimmed.png", dimsum::image(&input, &options)?)?;
    Ok(())
}
```

Run `cargo run --release` from `dim-example`. Open `dimmed.png` and compare
it with `input.png`. The dimensions should match, with a darker page and
readable text.

`dimsum::image` accepts up to 16 MiB and 4,194,304 pixels and applies EXIF orientation.
Set `red_filter: true` in `Settings` when the display uses a red filter.

## Dim raw pixels

If you already have decoded pixels, omit the `image` feature. Pass exactly
`width * height * 4` bytes in red, green, blue, straight alpha order,
top row first, without padding.

```rust
let result = dimsum::pixels(&data, width, height, &options)?;
assert_eq!(result.data.len(), data.len());
```

`ProcessedImage` contains the new `data`, original `width` and `height`,
and diagnostic `info`. Both functions return `Result` and leave input intact.

Use your page background for `background` and body text colour for `text`. For a
feed, reuse one `Scratch` per worker and create a new `Job` for each image.
