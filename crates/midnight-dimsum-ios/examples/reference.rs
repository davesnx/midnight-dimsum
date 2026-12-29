use midnight_dimsum::{Job, Rgb8, Rgba, Scratch, Settings, Transform};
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
    let image = Rgba::new(200, 120, &pixels).unwrap();
    let custom = Settings {
        background: Rgb8([19, 20, 27]),
        text: Rgb8([184, 190, 199]),
        brightness: 0.8,
        red_filter: true,
        ..Settings::default()
    };
    for (name, settings) in [("default", Settings::default()), ("custom", custom)] {
        let mut output = vec![0; pixels.len()];
        Job::new(image, &settings, &mut Scratch::new())
            .dim(Transform::TextInvert, &mut output)
            .unwrap();
        assert_ne!(output, pixels);
        fs::write(dir.join(format!("{name}.rgba")), output).unwrap();
    }
}
