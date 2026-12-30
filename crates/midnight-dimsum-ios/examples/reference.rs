use midnight_dimsum::{Rgb8, Settings, image};
use std::{env, fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from(env::args_os().nth(1).expect("output directory"));
    let mut pixels = vec![255; 200 * 120 * 4];
    for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 200, i / 200);
        if x < 150 && y % 12 < 3 {
            px[..3].fill(0);
        } else if x >= 150 {
            px.copy_from_slice(&[x as u8, (2 * y) as u8, 60, (i % 256) as u8]);
        }
    }
    fs::write(dir.join("input.rgba"), &pixels).unwrap();
    let custom = Settings {
        background: Rgb8([19, 20, 27]),
        text: Rgb8([184, 190, 199]),
        brightness: 0.8,
        red_filter: true,
        ..Settings::default()
    };
    let png = fs::read("docs/images/v3-rings-danhollick.png").unwrap();
    fs::write(dir.join("input.png"), &png).unwrap();
    fs::write(dir.join("custom.png"), image(&png, &custom).unwrap()).unwrap();
    for (name, settings) in [("default", Settings::default()), ("custom", custom)] {
        let output = midnight_dimsum::pixels(&pixels, 200, 120, &settings).unwrap();
        assert_ne!(output.data, pixels);
        fs::write(dir.join(format!("{name}.rgba")), output.data).unwrap();
        let info = output.info;
        let values = [info.gain, info.text_zone, info.light_share, info.level];
        let bytes = values.map(|v| v.unwrap_or(f64::NAN).to_le_bytes());
        fs::write(dir.join(format!("{name}.info")), bytes.concat()).unwrap();
    }
}
