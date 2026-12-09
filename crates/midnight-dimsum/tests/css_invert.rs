//! CSS `invert(1) hue-rotate(180deg)` (Filter Effects 1) and the `v009`
//! invert layer built on it.

use midnight_dimsum::color::{DECODE, linear_to_oklab, linear_to_srgb, toe};
use midnight_dimsum::context::Context;
use midnight_dimsum::css_invert::{HUE_180, filter, hue_matrix, hue_rotate, invert, invert_pixel};
use midnight_dimsum::smart::InvertParams;
use midnight_dimsum::{Job, Note, Rgb8, Rgba, Scratch, Settings, Transform};

fn close(got: [f64; 3], want: [f64; 3]) {
    assert!(
        (0..3).all(|k| (got[k] - want[k]).abs() < 1e-9),
        "{got:?} != {want:?}"
    );
}

#[test]
fn white_becomes_black_and_black_white() {
    close(filter([1.0; 3]), [0.0; 3]);
    close(filter([0.0; 3]), [1.0; 3]);
}

#[test]
fn pure_red_becomes_a_light_red_with_a_clipped_channel() {
    close(filter([1.0, 0.0, 0.0]), [1.0, 0.574, 0.574]);
}

#[test]
fn mid_colours_follow_the_spec_matrix() {
    close(filter([0.4, 0.5, 0.6]), [0.4282, 0.5282, 0.6282]);
    close(filter([0.2, 0.4, 0.8]), [0.4276, 0.6276, 1.0]);
}

#[test]
fn blue_becomes_light_and_yellow_dark() {
    close(filter([0.0, 0.0, 1.0]), [0.856, 0.856, 1.0]);
    close(filter([1.0, 1.0, 0.0]), [0.144, 0.144, 0.0]);
}

#[test]
fn invert_and_hue_rotate_by_zero_follow_their_definitions() {
    close(invert([0.25, 0.5, 1.0]), [0.75, 0.5, 0.0]);
    close(hue_rotate([0.25, 0.5, 1.0], 0.0), [0.25, 0.5, 1.0]);
}

#[test]
fn the_written_out_180_degree_matrix_is_the_spec_matrix() {
    let m = hue_matrix(180.0);
    for k in 0..3 {
        close(m[k], HUE_180[k]);
    }
    let c = [0.3, 0.6, 0.9];
    close(filter(c), hue_rotate(invert(c), 180.0));
}

#[test]
fn greys_are_exactly_lightness_inverted() {
    for v in 0..=255 {
        let c = v as f64 / 255.0;
        let out = filter([c; 3]);
        assert!(out.iter().all(|&o| (o - (1.0 - c)).abs() < 1e-12), "{v}");
    }
}

/// HSL hue in degrees and saturation of encoded sRGB.
fn hue_sat(rgb: [f64; 3]) -> (f64, f64) {
    let [r, g, b] = rgb;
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

fn hue_error(c: [f64; 3]) -> f64 {
    let (h0, _) = hue_sat(c);
    let (h1, _) = hue_sat(filter(c));
    let d = (h1 - h0).abs();
    d.min(360.0 - d)
}

#[test]
fn hue_is_roughly_kept() {
    let steps = [0.1, 0.3, 0.5, 0.7, 0.9];
    let mut errors = vec![];
    for r in steps {
        for g in steps {
            for b in steps {
                if hue_sat([r, g, b]).1 > 0.1 {
                    errors.push(hue_error([r, g, b]));
                }
            }
        }
    }
    let mean = errors.iter().sum::<f64>() / errors.len() as f64;
    assert!(mean < 10.0, "mean hue error {mean}");
    assert!(hue_error([0.0, 0.0, 1.0]) < 1.0);
    assert!(hue_error([1.0, 1.0, 0.0]) < 1.0);
}

fn linear(c: [u8; 3]) -> [f64; 3] {
    c.map(|v| DECODE[v as usize] as f64)
}

fn lab(rgb: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    [toe(l), a, b]
}

fn wcag_y(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

#[test]
fn paper_takes_the_page_background_and_ink_the_page_text() {
    let ctx = Context::new(&Settings {
        bg: Rgb8([0x12, 0x12, 0x16]),
        text: Rgb8([0xe0, 0xe0, 0xe0]),
        ..Settings::default()
    });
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

const PAPER: [u8; 3] = [255, 255, 255];
const BAND: [u8; 3] = [0xcf, 0xe3, 0xff];
const INK: [u8; 3] = [20, 20, 20];

/// A white page with lines of text, and a light blue band with text across
/// its middle; then v0.0.9 of it.
#[test]
fn v009_inverts_a_page_and_keeps_a_light_blue_band_blue() {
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
    let outcome = job.process(Transform::V009, &mut out).expect("process");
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
    let (hue, sat) = hue_sat(blue.map(linear_to_srgb));
    let (hue0, _) = hue_sat(linear(BAND).map(linear_to_srgb));
    assert!(
        (hue - hue0).abs() < 2.0 && sat > 0.5,
        "band {:?}",
        at(120, 64)
    );
}

fn chroma(rgb: [f64; 3]) -> f64 {
    let [_, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    a.hypot(b)
}

/// White paper with three bands of text: dark purple, navy and dark grey.
#[test]
fn v009_ink_keeps_its_chroma_and_grey_stays_grey() {
    const INKS: [[u8; 3]; 3] = [[0x5b, 0x21, 0xb6], [0x0b, 0x1b, 0x4d], [0x20, 0x20, 0x20]];
    let (w, h) = (240, 144);
    let text = |x: u32, y: u32| x >= 8 && x + 8 < w && y % 12 < 2 && (x * 7 / 5 + y) % 37 < 30;
    let colour = |x: u32, y: u32| {
        if text(x, y) {
            INKS[(y / 48) as usize]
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
    job.process(Transform::V009, &mut out).expect("process");
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        [out[i], out[i + 1], out[i + 2]]
    };
    assert!(wcag_y(linear(at(120, 6))) < 0.01, "paper {:?}", at(120, 6));
    for (k, ink) in INKS.iter().enumerate() {
        let (x, y) = (0..w)
            .flat_map(|x| (0..48).map(move |y| (x, k as u32 * 48 + y)))
            .find(|&(x, y)| text(x, y) && text(x + 1, y) && text(x, y + 1))
            .expect("a text pixel");
        let got = at(x, y);
        assert!(wcag_y(linear(got)) > 0.1, "ink {ink:?} -> {got:?}");
        assert!(
            chroma(linear(got)) <= chroma(linear(*ink)) + 0.01,
            "ink {ink:?} -> {got:?}"
        );
        if ink[0] == ink[1] && ink[1] == ink[2] {
            assert!(got[0] == got[1] && got[1] == got[2], "grey -> {got:?}");
        }
    }
}
