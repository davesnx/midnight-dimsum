//! Compares the plain CSS filter `invert(1) hue-rotate(180deg)` followed by
//! the `grey` dim with `v006`, `v008` and `v009`, per PAM image in a
//! directory: run time, page darkness and hue error on saturated colours,
//! as tab-separated lines; the outputs go to `<name>.<variant>.pam`.
//!
//!   cargo run --release -p midnight-dimsum --example css_filter -- IN_DIR OUT_DIR

use std::path::Path;
use std::time::Instant;
use std::{env, fs};

use midnight_dimsum::color::{DECODE, linear_to_oklab};
use midnight_dimsum::context::Context;
use midnight_dimsum::image::{Planes, decode, encode};
use midnight_dimsum::transforms::{css_invert_hue, run};
use midnight_dimsum::{Job, Rgba, Scratch, Settings, Transform};

const VARIANTS: [&str; 4] = ["v006", "v008", "v009", "plain"];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [input, output] = &args[..] else {
        eprintln!("usage: css_filter IN_DIR OUT_DIR");
        std::process::exit(2);
    };
    fs::create_dir_all(output).unwrap();
    let mut paths: Vec<_> = fs::read_dir(input)
        .unwrap_or_else(|e| panic!("{input}: {e}"))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "pam"))
        .collect();
    paths.sort();
    let settings = Settings::default();
    let ctx = Context::new(&settings);
    let mut scratch = Scratch::new();
    println!("image\tvariant\tms\tmean_y\tpage\thue_err\tgreyed\tsaturated");
    for path in &paths {
        let (w, h, data) = read_pam(path);
        let img = Rgba::new(w, h, &data).unwrap();
        let name = path.file_stem().unwrap().to_string_lossy();
        for v in VARIANTS {
            let mut out = vec![0u8; data.len()];
            let start = Instant::now();
            if v == "plain" {
                let mut p = Planes::default();
                decode(img, &mut p);
                let o = run(Transform::Grey, &css_invert_hue(&p), &ctx, None);
                encode(&o.planes, &mut out);
            } else {
                let t = Transform::from_id(v).unwrap();
                let mut job = Job::new(img, &settings, &mut scratch);
                job.process(t, &mut out).unwrap();
            }
            let ms = start.elapsed().as_secs_f64() * 1e3;
            let s = score(&data, &out);
            println!(
                "{name}\t{v}\t{ms:.1}\t{:.4}\t#{:02x}{:02x}{:02x}\t{:.1}\t{:.3}\t{:.3}",
                s.mean_y, s.page[0], s.page[1], s.page[2], s.hue_err, s.greyed, s.saturated
            );
            write_pam(
                &Path::new(output).join(format!("{name}.{v}.pam")),
                w,
                h,
                &out,
            );
        }
    }
}

struct Score {
    mean_y: f64,
    page: [u8; 3],
    hue_err: f64,
    greyed: f64,
    saturated: f64,
}

fn lab(px: &[u8]) -> [f64; 3] {
    let [r, g, b] = [0, 1, 2].map(|k| DECODE[px[k] as usize] as f64);
    linear_to_oklab(r, g, b)
}

/// Mean luminance of the output; output colour of the most common input
/// colour; mean OKLab hue error (degrees) of saturated input pixels (OKLab
/// chroma above 0.1) that keep chroma above 0.03, and the share of them that
/// do not; the share of saturated pixels in the image.
fn score(input: &[u8], output: &[u8]) -> Score {
    let n = input.len() / 4;
    let mut counts = std::collections::HashMap::<[u8; 3], (usize, usize)>::new();
    let (mut sum_y, mut err, mut kept, mut sat) = (0.0, 0.0, 0usize, 0usize);
    for i in 0..n {
        let (a, b) = (&input[i * 4..i * 4 + 4], &output[i * 4..i * 4 + 4]);
        let [r, g, bl] = [0, 1, 2].map(|k| DECODE[b[k] as usize] as f64);
        sum_y += 0.2126 * r + 0.7152 * g + 0.0722 * bl;
        counts.entry([a[0], a[1], a[2]]).or_insert((0, i)).0 += 1;
        let (l0, l1) = (lab(a), lab(b));
        if l0[1].hypot(l0[2]) > 0.1 {
            sat += 1;
            if l1[1].hypot(l1[2]) > 0.03 {
                let d = (l1[2].atan2(l1[1]) - l0[2].atan2(l0[1])).to_degrees().abs() % 360.0;
                err += d.min(360.0 - d);
                kept += 1;
            }
        }
    }
    let (_, (_, at)) = counts.into_iter().max_by_key(|(_, (c, _))| *c).unwrap();
    Score {
        mean_y: sum_y / n as f64,
        page: [output[at * 4], output[at * 4 + 1], output[at * 4 + 2]],
        hue_err: if kept > 0 { err / kept as f64 } else { 0.0 },
        greyed: if sat > 0 {
            1.0 - kept as f64 / sat as f64
        } else {
            0.0
        },
        saturated: sat as f64 / n as f64,
    }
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
