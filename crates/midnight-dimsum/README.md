# Dim an image with Rust

## Install

Get [written permission](../../LICENSE) first. Install current stable Rust
and Cargo. Create a binary next to the source checkout:

```sh
git clone https://github.com/davesnx/midnight-dimsum.git
cargo new dim-example
cd dim-example
```

Add these lines under `[dependencies]` in `dim-example/Cargo.toml`.
The local crate processes pixels. `image` reads and writes files.

```toml
midnight-dimsum = { path = "../midnight-dimsum/crates/midnight-dimsum" }
image = { version = "0.25", default-features = false, features = ["png", "jpeg"] }
```

## How to use

Put a screenshot named `input.png` in `dim-example` and replace `src/main.rs`
with the following. For a JPEG, change the input filename.

```rust
use midnight_dimsum::{Job, Rgb8, Rgba, Scratch, Settings, Transform};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pixels = image::open("input.png")?.into_rgba8();
    let (width, height) = pixels.dimensions();
    let input = Rgba::new(width, height, pixels.as_raw())?;
    let settings = Settings {
        bg: Rgb8([0x14; 3]),
        text: Rgb8([0xb1, 0xb0, 0xb0]),
        ..Settings::default()
    };
    let mut scratch = Scratch::new();
    let mut job = Job::new(input, &settings, &mut scratch);
    let mut output = vec![0; pixels.as_raw().len()];
    job.process(Transform::TextInvert, &mut output)?;
    image::save_buffer("dimmed.png", &output, width, height, image::ColorType::Rgba8)?;
    Ok(())
}
```

Run `cargo run --release` from `dim-example`. Open `dimmed.png` and compare
it with `input.png`. The dimensions should match, with a darker page and
readable text.

`into_rgba8()` decodes the image into rows of red, green, blue and straight
alpha bytes. If you already have decoded pixels, pass them to `Rgba::new`
in that order, top row first, without padding. Both buffers must be exactly
`width * height * 4` bytes. `process` writes to `output` and leaves the
input intact.

Use your page background for `bg` and body text colour for `text`. For a
feed, reuse one `Scratch` per worker and create a new `Job` for each image.
