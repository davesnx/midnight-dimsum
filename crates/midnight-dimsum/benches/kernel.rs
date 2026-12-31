//! Public textInvert latency and separate stage timings on the PAM corpus.
//!
//!   make corpus                       # once: corpus -> corpus/pam/
//!   cargo bench -p midnight-dimsum --bench kernel -- [--iters 5] [--out DIR] [DIR]
//!
//! Single thread. Timings exclude file reading. With `--out`, writes the
//! invertRange and dim outputs as PAM.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs, hint::black_box};

use midnight_dimsum::color::srgb_to_linear;
use midnight_dimsum::context::Context;
use midnight_dimsum::image::{Planes, decode, encode};
use midnight_dimsum::mask::{Lab, lab_planes};
use midnight_dimsum::mask::{MaskOptions, page_region_fixed};
use midnight_dimsum::transforms::{Cache, Inverted, run};
use midnight_dimsum::transforms::{DimOpts, DimScratch, dim, invert_range, text_invert_context};
use midnight_dimsum::{Job, Rgba, Scratch, Settings, Transform};

const STAGES: [&str; 5] = ["decode", "lab", "invertRange", "dim", "encode"];

struct Pam {
    name: String,
    width: u32,
    height: u32,
    data: Vec<u8>,
}

fn read_pam(path: &Path) -> Pam {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let end = bytes
        .windows(7)
        .position(|w| w == b"ENDHDR\n")
        .expect("PAM header")
        + 7;
    let header = std::str::from_utf8(&bytes[..end]).expect("PAM header utf8");
    let field = |key: &str| -> u32 {
        header
            .lines()
            .find_map(|l| l.strip_prefix(key)?.trim().parse().ok())
            .unwrap_or_else(|| panic!("{}: no {key}", path.display()))
    };
    let (width, height) = (field("WIDTH "), field("HEIGHT "));
    assert_eq!(field("DEPTH "), 4, "{}: need RGBA", path.display());
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    Pam {
        name,
        width,
        height,
        data: bytes[end..].to_vec(),
    }
}

fn write_pam(path: &Path, width: u32, height: u32, data: &[u8]) {
    let mut out = format!(
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    )
    .into_bytes();
    out.extend_from_slice(data);
    fs::write(path, out).unwrap();
}

fn main() {
    let mut iters = 5;
    let mut out_dir: Option<PathBuf> = None;
    let mut dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../corpus/pam"));
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--iters" => iters = args.next().expect("--iters N").parse().expect("--iters N"),
            "--out" => out_dir = Some(args.next().expect("--out DIR").into()),
            "--bench" => {}
            _ => dir = a.into(),
        }
    }
    let mut paths: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e} (run scripts/corpus-pam.sh)", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "pam"))
        .collect();
    paths.sort();
    assert!(
        !paths.is_empty() && iters > 0,
        "need PAM images and iterations"
    );
    let images: Vec<Pam> = paths.iter().map(|p| read_pam(p)).collect();
    if out_dir.is_none() {
        return profile(&images, iters);
    }
    let pixels: usize = images
        .iter()
        .map(|i| i.width as usize * i.height as usize)
        .sum();

    let ctx = Context::new(&Settings::default());
    let white_y = srgb_to_linear(ctx.settings.brightness);
    let ctx3 = text_invert_context(&ctx, white_y);
    let opts = DimOpts {
        weight: None,
        fixed_sum: None,
        white_y,
        channel_cap: true,
        whole_highlight: false,
    };

    let (mut p, mut lab, mut inv, mut dimmed) = (
        Planes::default(),
        Lab::default(),
        Planes::default(),
        Planes::default(),
    );
    let mut ds = DimScratch::default();
    let mut bytes = Vec::new();
    // One warm-up pass.
    let mut runs: Vec<[Duration; 5]> = Vec::new();
    for iter in 0..=iters {
        let mut t = [Duration::ZERO; 5];
        for img in &images {
            let rgba = Rgba::new(img.width, img.height, &img.data).unwrap();
            let mut lap = Instant::now();
            let mut tick = |k: usize, t: &mut [Duration; 5]| {
                let now = Instant::now();
                t[k] += now - lap;
                lap = now;
            };
            decode(rgba, &mut p);
            tick(0, &mut t);
            lab_planes(&p, &mut lab);
            tick(1, &mut t);
            invert_range(&p, &lab, &ctx3, None, &mut inv);
            tick(2, &mut t);
            black_box(dim(&p, &ctx3, opts, &mut ds, &mut dimmed));
            tick(3, &mut t);
            bytes.resize(img.data.len(), 0);
            encode(&dimmed, &mut bytes);
            black_box(&bytes);
            tick(4, &mut t);
            if iter == 0 {
                if let Some(o) = &out_dir {
                    fs::create_dir_all(o).unwrap();
                    write_pam(
                        &o.join(format!("{}.dim.pam", img.name)),
                        img.width,
                        img.height,
                        &bytes,
                    );
                    let mut inv_bytes = vec![0; img.data.len()];
                    encode(&inv, &mut inv_bytes);
                    write_pam(
                        &o.join(format!("{}.inv.pam", img.name)),
                        img.width,
                        img.height,
                        &inv_bytes,
                    );
                }
            }
        }
        if iter > 0 {
            runs.push(t);
        }
    }
    report("rust", images.len(), pixels, iters, &runs);
}

fn profile(images: &[Pam], iters: usize) {
    let settings = Settings {
        max_threads: 1,
        ..Settings::default()
    };
    let mut scratch = Scratch::new();
    let mut out = Vec::new();
    let mut p = Planes::default();
    let mut lab = Lab::default();
    let mut inverted = Inverted::default();
    let mut encoded = Vec::new();
    println!(
        "image,pixels,iteration,job_ns,decode_ns,lab_ns,region_ns,transform_ns,encode_ns,warmup"
    );
    for img in images {
        let rgba = Rgba::new(img.width, img.height, &img.data).unwrap();
        out.resize(img.data.len(), 0);
        encoded.resize(img.data.len(), 0);
        let mut samples = Vec::with_capacity(iters + 5);
        for _ in 0..iters + 5 {
            let start = Instant::now();
            let mut job = Job::new(rgba, &settings, &mut scratch);
            black_box(job.dim(Transform::TextInvert, &mut out).unwrap());
            black_box(&out);
            samples.push(start.elapsed());
        }
        let mut sorted = samples[5..].to_vec();
        sorted.sort_unstable();
        let median = sorted[iters / 2];
        let pixels = img.data.len() / 4;
        eprintln!(
            "{}: first {:?}, median {:?}, p95 {:?}, {:.2} Mpx/s",
            img.name,
            samples[0],
            median,
            sorted[(iters * 95).div_ceil(100) - 1],
            pixels as f64 / median.as_secs_f64() / 1e6
        );
        for (i, sample) in samples.iter().enumerate() {
            inverted.clear();
            let start = Instant::now();
            decode(rgba, &mut p);
            let ctx = Context::new(&settings);
            let decoded = Instant::now();
            lab_planes(&p, &mut lab);
            let mapped = Instant::now();
            let region = page_region_fixed(rgba, &p, &lab, &MaskOptions::default());
            let detected = Instant::now();
            let cache = Cache {
                img: rgba,
                lab: &lab,
                region: Some(&region),
                inverted: &inverted,
            };
            let result = run(Transform::TextInvert, &p, &ctx, Some(cache));
            let transformed = Instant::now();
            encode(&result.planes, &mut encoded);
            let end = Instant::now();
            assert!(encoded == out, "stage mismatch: {}", img.name);
            println!(
                "{},{pixels},{i},{},{},{},{},{},{},{}",
                img.name,
                sample.as_nanos(),
                (decoded - start).as_nanos(),
                (mapped - decoded).as_nanos(),
                (detected - mapped).as_nanos(),
                (transformed - detected).as_nanos(),
                (end - transformed).as_nanos(),
                i < 5
            );
        }
    }
}

fn report(lang: &str, images: usize, pixels: usize, iters: usize, runs: &[[Duration; 5]]) {
    println!(
        "{lang}: {images} images, {:.1} Mpx, median of {iters} runs",
        pixels as f64 / 1e6
    );
    let median = |k: usize| {
        let mut v: Vec<f64> = runs.iter().map(|r| r[k].as_secs_f64() * 1e3).collect();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let mut total = 0.0;
    for (k, s) in STAGES.iter().enumerate() {
        let ms = median(k);
        total += ms;
        println!(
            "  {s:<12} {ms:>9.1} ms  {:>7.1} ns/px",
            ms * 1e6 / pixels as f64
        );
    }
    println!(
        "  {:<12} {total:>9.1} ms  {:>7.1} ns/px",
        "total",
        total * 1e6 / pixels as f64
    );
}
