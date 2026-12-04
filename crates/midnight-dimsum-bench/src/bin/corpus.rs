//! Runs every PAM image in a directory through `processImage` with every
//! transform, like `scripts/golden.mjs` does with the JS reference, and
//! writes `<name>.json` plus `<name>.<transform>.pam` per image.
//!
//!   cargo run --release -p midnight-dimsum-bench --bin corpus -- [--0.0.4] IN_DIR OUT_DIR
//!
//! `--0.0.4` turns off what changed since the JS reference (flat marks, the
//! colour vote, edge unmixing), for `make parity`.

use std::path::Path;
use std::time::Instant;
use std::{env, fs};

use midnight_dimsum::{Rgba, Scratch, Settings, Transform};
use midnight_dimsum_bench::bench::process_image;

fn main() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let reference = args.first().is_some_and(|a| a == "--0.0.4");
    if reference {
        args.remove(0);
    }
    let [input, output] = &args[..] else {
        eprintln!("usage: corpus [--0.0.4] IN_DIR OUT_DIR");
        std::process::exit(2);
    };
    fs::create_dir_all(output).unwrap();
    let mut paths: Vec<_> = fs::read_dir(input)
        .unwrap_or_else(|e| panic!("{input}: {e}"))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "pam"))
        .collect();
    paths.sort();
    let start = Instant::now();
    let now = || start.elapsed().as_secs_f64() * 1e3;
    let mut scratch = Scratch::new();
    let settings = Settings {
        legacy_0_0_4: reference,
        ..Settings::default()
    };
    for path in &paths {
        let (w, h, data) = read_pam(path);
        let img = Rgba::new(w, h, &data).unwrap();
        let p = process_image(img, &settings, &Transform::ALL, 0.3, &mut scratch, &now);
        let name = path.file_stem().unwrap().to_string_lossy();
        let out = Path::new(output);
        fs::write(out.join(format!("{name}.json")), p.json.to_string()).unwrap();
        for (t, px) in Transform::ALL.iter().zip(&p.pixels) {
            write_pam(&out.join(format!("{name}.{}.pam", t.id())), w, h, px);
        }
    }
    eprintln!("{} images in {:.1} s", paths.len(), now() / 1e3);
}

fn read_pam(path: &Path) -> (u32, u32, Vec<u8>) {
    let bytes = fs::read(path).unwrap();
    let end = bytes
        .windows(7)
        .position(|w| w == b"ENDHDR\n")
        .expect("PAM header")
        + 7;
    let header = std::str::from_utf8(&bytes[..end]).unwrap();
    let field = |key: &str| -> u32 {
        header
            .lines()
            .find_map(|l| l.strip_prefix(key)?.trim().parse().ok())
            .expect("PAM field")
    };
    (field("WIDTH "), field("HEIGHT "), bytes[end..].to_vec())
}

fn write_pam(path: &Path, w: u32, h: u32, data: &[u8]) {
    let mut out =
        format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n")
            .into_bytes();
    out.extend_from_slice(data);
    fs::write(path, out).unwrap();
}
