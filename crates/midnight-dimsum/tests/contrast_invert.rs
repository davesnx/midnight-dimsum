//! Contrast-preserving inversion (the `v008` invert layer): WCAG 2 contrast
//! ratios, HSL hue and saturation, and its place in the page range.

use midnight_dimsum::color::{DECODE, linear_to_oklab, linear_to_srgb, toe};
use midnight_dimsum::context::Context;
use midnight_dimsum::contrast_invert::{invert, invert_pixel};
use midnight_dimsum::smart::InvertParams;
use midnight_dimsum::{Job, Note, Rgb8, Rgba, Scratch, Settings, Transform};

/// WCAG 2.2 relative luminance of linear RGB.
fn wcag_y(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// WCAG 2.2 contrast ratio.
fn ratio(p: [f64; 3], q: [f64; 3]) -> f64 {
    let (a, b) = (wcag_y(p), wcag_y(q));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn linear(c: [u8; 3]) -> [f64; 3] {
    c.map(|v| DECODE[v as usize] as f64)
}

fn lab(rgb: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    [toe(l), a, b]
}

/// HSL hue in degrees and saturation of encoded sRGB.
fn hue_sat(rgb: [f64; 3]) -> (f64, f64) {
    let [r, g, b] = rgb.map(linear_to_srgb);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (d, l) = (max - min, (max + min) / 2.0);
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s)
}

fn colours() -> Vec<[u8; 3]> {
    let mut s = 7u32;
    let mut rand = move || {
        s = s.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        (s >> 16) as u8
    };
    let mut v: Vec<[u8; 3]> = (0..200).map(|_| [rand(), rand(), rand()]).collect();
    v.extend([
        [255, 255, 255],
        [0, 0, 0],
        [255, 0, 0],
        [0, 0, 255],
        [255, 220, 0],
        [0x59, 0x1a, 0x9f],
        [0xc4, 0xcf, 0xe0],
    ]);
    v
}

#[test]
fn contrast_ratio_of_every_pair_is_kept() {
    let cs: Vec<[f64; 3]> = colours().into_iter().map(linear).collect();
    let inv: Vec<[f64; 3]> = cs.iter().map(|&c| invert(c)).collect();
    for i in 0..cs.len() {
        for j in i + 1..cs.len() {
            let (before, after) = (ratio(cs[i], cs[j]), ratio(inv[i], inv[j]));
            assert!(
                (after / before - 1.0).abs() < 1e-6,
                "{:?} {:?}: {before} -> {after}",
                cs[i],
                cs[j]
            );
        }
    }
}

#[test]
fn the_lighter_of_two_colours_becomes_the_darker() {
    let cs: Vec<[f64; 3]> = colours().into_iter().map(linear).collect();
    for p in &cs {
        for q in &cs {
            if wcag_y(*p) > wcag_y(*q) + 1e-3 {
                assert!(wcag_y(invert(*p)) < wcag_y(invert(*q)), "{p:?} {q:?}");
            }
        }
    }
}

#[test]
fn black_and_white_swap() {
    let white = invert([1.0; 3]);
    let black = invert([0.0; 3]);
    assert!(white.iter().all(|&c| c < 1e-6), "white -> {white:?}");
    assert!(black.iter().all(|&c| c > 1.0 - 1e-6), "black -> {black:?}");
}

#[test]
fn hsl_hue_and_saturation_are_kept() {
    for c in colours() {
        let rgb = linear(c);
        let (h0, s0) = hue_sat(rgb);
        if s0.is_nan() || s0 < 0.05 {
            continue;
        }
        let (h1, s1) = hue_sat(invert(rgb));
        let dh = (h1 - h0).abs().min(360.0 - (h1 - h0).abs());
        assert!(dh < 1.0, "{c:?}: hue {h0} -> {h1}");
        assert!((s1 - s0).abs() < 0.01, "{c:?}: saturation {s0} -> {s1}");
    }
}

fn page_context() -> Context {
    Context::new(&Settings {
        bg: Rgb8([0x12, 0x12, 0x16]),
        text: Rgb8([0xe0, 0xe0, 0xe0]),
        ..Settings::default()
    })
}

#[test]
fn paper_takes_the_page_background_and_ink_the_page_text() {
    let ctx = page_context();
    let p = InvertParams::default();
    let paper = linear([255, 255, 255]);
    let ink = linear([0, 0, 0]);
    let out_paper = invert_pixel(paper, lab(paper), lab(paper), false, &ctx, &p);
    let out_ink = invert_pixel(ink, lab(ink), lab(paper), true, &ctx, &p);
    let bg = wcag_y(linear([0x12, 0x12, 0x16]));
    let text = wcag_y(linear([0xe0, 0xe0, 0xe0]));
    assert!((wcag_y(out_paper) - bg).abs() < 1e-4, "{out_paper:?}");
    assert!((wcag_y(out_ink) - text).abs() < 1e-3, "{out_ink:?}");
}

#[test]
fn light_surfaces_keep_contrast_ratios_raised_to_one_power() {
    let ctx = page_context();
    let p = InvertParams::default();
    let bg = linear([0x12, 0x12, 0x16]);
    let text = linear([0xe0, 0xe0, 0xe0]);
    let power = ratio(bg, text).ln() / 21f64.ln();
    let light: Vec<[f64; 3]> = colours()
        .into_iter()
        .map(linear)
        .filter(|&c| wcag_y(c) > 0.4)
        .collect();
    assert!(light.len() > 10, "{} light colours", light.len());
    let out: Vec<[f64; 3]> = light
        .iter()
        .map(|&c| invert_pixel(c, lab(c), lab(c), false, &ctx, &p))
        .collect();
    for i in 0..light.len() {
        for j in i + 1..light.len() {
            let want = ratio(light[i], light[j]).powf(power);
            let got = ratio(out[i], out[j]);
            assert!(
                (got / want - 1.0).abs() < 1e-4,
                "{:?} {:?}: {want} vs {got}",
                light[i],
                light[j]
            );
        }
    }
}

const PAPER: [u8; 3] = [255, 255, 255];
const BAND: [u8; 3] = [0xcf, 0xe3, 0xff];
const INK: [u8; 3] = [20, 20, 20];

/// A white page with lines of text, and a light blue band with text across
/// its middle; then v0.0.8 of it.
#[test]
fn v008_inverts_a_page_and_keeps_a_light_blue_band_blue() {
    let (w, h) = (240, 160);
    let band = |y: u32| (60..100).contains(&y);
    let text = |x: u32, y: u32| {
        x >= 8 && x + 8 < w && y >= 8 && y + 8 < h && y % 12 < 2 && (x * 7 / 5 + y) % 37 < 30
    };
    let colour = |x: u32, y: u32| {
        if text(x, y) {
            INK
        } else if band(y) {
            BAND
        } else {
            PAPER
        }
    };
    let data: Vec<u8> = (0..h)
        .flat_map(|y| {
            (0..w).flat_map(move |x| {
                let [r, g, b] = colour(x, y);
                [r, g, b, 255]
            })
        })
        .collect();
    let mut scratch = Scratch::new();
    let img = Rgba::new(w, h, &data).expect("valid image");
    let mut job = Job::new(img, &Settings::default(), &mut scratch);
    let mut out = vec![0u8; data.len()];
    let outcome = job.process(Transform::V008, &mut out).expect("process");
    let Some(Note::Smart { inverted, .. }) = outcome.note else {
        panic!("note {:?}", outcome.note);
    };
    assert!(inverted > 0.9, "inverted share {inverted}");
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [out[i], out[i + 1], out[i + 2]]
    };
    let (paper, blue) = (linear(at(120, 3)), linear(at(120, 64)));
    let ink = (0..w)
        .flat_map(|x| (0..h).map(move |y| (x, y)))
        .find(|&(x, y)| text(x, y) && text(x + 1, y) && text(x, y + 1) && !band(y))
        .map(|(x, y)| linear(at(x, y)))
        .expect("a text pixel");
    assert!(wcag_y(paper) < 0.01, "paper {:?}", at(120, 3));
    assert!(wcag_y(blue) > wcag_y(paper), "band {:?}", at(120, 64));
    assert!(wcag_y(ink) > wcag_y(blue), "ink {ink:?}");
    let (hue, sat) = hue_sat(blue);
    let (hue0, _) = hue_sat(linear(BAND));
    assert!(
        (hue - hue0).abs() < 2.0 && sat > 0.5,
        "band {:?}",
        at(120, 64)
    );
}

/// OKLab hue in degrees of linear RGB.
fn oklab_hue(rgb: [f64; 3]) -> f64 {
    let [_, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    b.atan2(a).to_degrees()
}

#[test]
fn ink_keeps_its_oklab_hue() {
    let ctx = page_context();
    let p = InvertParams::default();
    let paper = lab(linear([255, 255, 255]));
    for c in [[0, 0, 255], [0, 0, 0x40], [0x1a, 0x23, 0x7e], [0x40, 0, 0]] {
        let rgb = linear(c);
        let out = invert_pixel(rgb, lab(rgb), paper, true, &ctx, &p);
        let d = (oklab_hue(out) - oklab_hue(rgb)).abs();
        let d = d.min(360.0 - d);
        assert!(d < 3.0, "{c:?}: hue moves {d:.1} degrees, to {out:?}");
    }
}
