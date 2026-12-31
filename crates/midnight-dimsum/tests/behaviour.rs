//! Behaviour tests on small synthetic images. Port of the JS
//! `test/core.test.mjs`: same inputs, same thresholds.

use midnight_dimsum::analyze::{chromium_decision, chromium_features};
use midnight_dimsum::color::{
    DECODE, encode8, linear_to_oklab, luminance, oklab_to_linear, toe, toe_inv,
};
use midnight_dimsum::context::Context;
use midnight_dimsum::image::{Planes, decode, encode};
use midnight_dimsum::mask::{Lab, MaskOptions, Region, lab_planes, page_region, page_region_fixed};
use midnight_dimsum::metrics::metrics;
use midnight_dimsum::transforms::{self, Cache, Curve, Inverted, RollOpts};
use midnight_dimsum::{Metrics, Note, Outcome, Rgb8, Rgba, Scratch, Settings, Transform};

#[track_caller]
fn close(a: f64, b: f64, eps: f64, msg: &str) {
    assert!((a - b).abs() <= eps, "{msg} {a} vs {b} (eps {eps})");
}

/// A pixel: `[r, g, b, a]` in 0..255, clamped like a `Uint8ClampedArray`.
type Px = [i32; 4];

#[test]
fn feather_matches_clipped_averages_at_edges_and_column_tails() {
    for (w, h, r) in [
        (1usize, 3usize, 4usize),
        (3, 1, 0),
        (127, 9, 2),
        (257, 7, 3),
    ] {
        let mask: Vec<u8> = (0..w * h).map(|i| u8::from(i % 5 < 2)).collect();
        let mut expected: Vec<f32> = mask.iter().map(|&v| f32::from(v)).collect();
        for horizontal in [true, false, true, false] {
            expected = (0..w * h)
                .map(|i| {
                    let (pos, len, stride) = if horizontal {
                        (i % w, w, 1)
                    } else {
                        (i / w, h, w)
                    };
                    let start = pos.saturating_sub(r);
                    let end = (pos + r + 1).min(len);
                    let sum: f64 = (start..end)
                        .map(|j| f64::from(expected[i - pos * stride + j * stride]))
                        .sum();
                    (sum / (end - start) as f64) as f32
                })
                .collect();
        }
        assert_eq!(midnight_dimsum::mask::feather(&mask, w, h, r), expected);
    }
}

fn rgb(r: i32, g: i32, b: i32) -> Px {
    [r, g, b, 255]
}

struct Img {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Img {
    fn rgba(&self) -> Rgba<'_> {
        Rgba::new(self.w, self.h, &self.data).expect("valid image")
    }
}

/// w x h RGBA image filled by f(x, y), row by row.
fn image(w: u32, h: u32, mut f: impl FnMut(u32, u32) -> Px) -> Img {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let px = f(x, y);
            let i = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                data[i + c] = px[c].clamp(0, 255) as u8;
            }
        }
    }
    Img { w, h, data }
}

/// The JS seeded generator `s = (s * 1103515245 + 12345) & 0x7fffffff`,
/// with the JS double-precision product and ToInt32 wrap.
struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> u32 {
        let v = self.0 as f64 * 1103515245.0 + 12345.0;
        let wrapped = v.rem_euclid(4294967296.0) as u64 as u32;
        self.0 = wrapped & 0x7fff_ffff;
        self.0
    }
}

fn settings(bg: [u8; 3], text: [u8; 3]) -> Settings {
    Settings {
        background: Rgb8(bg),
        text: Rgb8(text),
        ..Settings::default()
    }
}

fn x_lights_out() -> Settings {
    settings([0x00, 0x00, 0x00], [0xe7, 0xe9, 0xea])
}

fn planes(img: &Img) -> Planes {
    let mut p = Planes::default();
    decode(img.rgba(), &mut p);
    p
}

fn lab(p: &Planes) -> Lab {
    let mut l = Lab::default();
    lab_planes(p, &mut l);
    l
}

fn region(img: &Img) -> Region {
    let p = planes(img);
    page_region(&p, &lab(&p), &MaskOptions::default())
}

/// JS `processImage` for one transform.
struct Run {
    outcome: Outcome,
    metrics: Metrics,
    rgba: Vec<u8>,
}

fn process(img: &Img, settings: &Settings, t: Transform, area_frac: f64) -> Run {
    let mut s = Scratch::new();
    let mut job = midnight_dimsum::Job::new(img.rgba(), settings, &mut s);
    let mut rgba = vec![0u8; img.data.len()];
    let outcome = job.dim(t, &mut rgba).expect("dim");
    let metrics = job.metrics(area_frac);
    Run {
        outcome,
        metrics,
        rgba,
    }
}

/// OKLab round-trips and white is L=1
#[test]
fn oklab_round_trips_and_white_is_l_1() {
    let [l, a, b] = linear_to_oklab(1.0, 1.0, 1.0);
    close(l, 1.0, 1e-6, "");
    close(a, 0.0, 1e-6, "");
    close(b, 0.0, 1e-6, "");
    let [l, a, b] = linear_to_oklab(0.2, 0.5, 0.9);
    let rgb = oklab_to_linear(l, a, b);
    for (i, v) in [0.2, 0.5, 0.9].into_iter().enumerate() {
        close(rgb[i], v, 1e-6, "");
    }
}

/// toe lightness puts Y 0.184 at 0.5 and inverts mid-grey to itself
#[test]
fn toe_lightness_puts_y_0_184_at_0_5_and_inverts_mid_grey_to_itself() {
    for x in [0.0, 0.1, 0.5, 0.9, 1.0] {
        close(toe_inv(toe(x)), x, 1e-9, "");
    }
    close(
        toe(linear_to_oklab(0.18419, 0.18419, 0.18419)[0]),
        0.5,
        1e-3,
        "",
    );
    // Research doc §3.4: L_r inversion maps grey Y=0.18 to Y≈0.188.
    let lr = toe(linear_to_oklab(0.18, 0.18, 0.18)[0]);
    let back = oklab_to_linear(toe_inv(1.0 - lr), 0.0, 0.0)[0];
    close(back, 0.188, 0.002, "");
}

/// invertRange maps paper to the page background and ink to the text colour
#[test]
fn invert_range_maps_paper_to_the_page_background_and_ink_to_the_text_colour() {
    let ctx = Context::new(&settings([0x15, 0x20, 0x2b], [0xf7, 0xf9, 0xf9]));
    let img = image(2, 1, |x, _| {
        if x == 0 {
            rgb(255, 255, 255)
        } else {
            rgb(0, 0, 0)
        }
    });
    let p = planes(&img);
    let mut out = Planes::default();
    transforms::invert_range(&p, &lab(&p), &ctx, None, &mut out);
    let px = |i: usize| [out.r[i], out.g[i], out.b[i]].map(|c| encode8(c as f64));
    for (i, v) in px(0).into_iter().enumerate() {
        close(v as f64, [0x15, 0x20, 0x2b][i] as f64, 1.0, "white->bg");
    }
    for (i, v) in px(1).into_iter().enumerate() {
        close(v as f64, [0xf7, 0xf9, 0xf9][i] as f64, 1.0, "black->text");
    }
}

/// invertRange keeps hue of a saturated colour
#[test]
fn invert_range_keeps_hue_of_a_saturated_colour() {
    let ctx = Context::new(&settings([0, 0, 0], [0xff, 0xff, 0xff]));
    let img = image(1, 1, |_, _| rgb(200, 30, 30));
    let p = planes(&img);
    let mut out = Planes::default();
    transforms::invert_range(&p, &lab(&p), &ctx, None, &mut out);
    let [_, a0, b0] = linear_to_oklab(p.r[0] as f64, p.g[0] as f64, p.b[0] as f64);
    let [_, a1, b1] = linear_to_oklab(out.r[0] as f64, out.g[0] as f64, out.b[0] as f64);
    let hue = |a: f64, b: f64| b.atan2(a).to_degrees();
    close(hue(a1, b1), hue(a0, b0), 3.0, "hue");
}

/// rolloff caps a white image at T2 and leaves dark tones alone
#[test]
fn rolloff_caps_a_white_image_at_t2_and_leaves_dark_tones_alone() {
    let ctx = Context::new(&Settings {
        k: 3.0,
        ..x_lights_out()
    });
    let white = planes(&image(10, 10, |_, _| rgb(255, 255, 255)));
    let out = transforms::rolloff(&white, &ctx, RollOpts::default()).planes;
    let y = luminance(out.r[0] as f64, out.g[0] as f64, out.b[0] as f64);
    assert!(
        y <= ctx.max_mean * 1.01,
        "white -> {y}, T2 {}",
        ctx.max_mean
    );
    assert!(y < ctx.max_y);

    let dark = planes(&image(10, 10, |_, _| rgb(20, 20, 20)));
    let out_dark = transforms::rolloff(&dark, &ctx, RollOpts::default()).planes;
    close(
        out_dark.r[0] as f64,
        dark.r[0] as f64,
        1e-6,
        "dark grey unchanged",
    );
}

/// curve is identity below the knee, monotone, and below the cap
#[test]
fn curve_is_identity_below_the_knee_monotone_and_below_the_cap() {
    let f = Curve::new(0.4, 0.5);
    close(f.apply(0.1), 0.1, 1e-12, "");
    let mut prev = 0.0;
    let mut y = 0.0;
    while y <= 1.0 {
        let v = f.apply(y);
        assert!(v >= prev && v <= 0.4);
        prev = v;
        y += 0.01;
    }
}

/// pageRegion covers a text screenshot and excludes a photo in a card
#[test]
fn page_region_covers_a_text_screenshot_and_excludes_a_photo_in_a_card() {
    // White page with thin black "text" strokes.
    let text = image(120, 80, |x, y| {
        if y % 10 < 2 && x > 10 && x < 110 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    let rt = region(&text);
    assert!(
        rt.stats.closed_frac > 0.95,
        "text closed {}",
        rt.stats.closed_frac
    );

    // White card with a line of text above a large colourful "photo".
    let card = image(120, 80, |x, y| {
        let (x, y) = (x as i32, y as i32);
        if x > 20 && x < 100 && y > 15 && y < 65 {
            rgb((x * 7) % 255, (y * 5) % 255, 120)
        } else if (5..8).contains(&y) && x > 10 && x < 110 && x % 4 != 0 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    let rc = region(&card);
    let photo_share = (79.0 * 49.0) / (120.0 * 80.0);
    close(rc.stats.closed_frac, 1.0 - photo_share, 0.06, "card region");
}

/// Chromium tree inverts a two-colour image and keeps a photo
#[test]
fn chromium_tree_inverts_a_two_colour_image_and_keeps_a_photo() {
    let two_tone = image(64, 64, |x, _| {
        if x % 8 < 2 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    assert!(chromium_decision(chromium_features(two_tone.rgba()).as_ref()).invert);
    let mut s = Lcg(7);
    let mut rand = || (s.next() % 256) as i32;
    let noise = image(64, 64, |_, _| rgb(rand(), rand(), rand()));
    assert!(!chromium_decision(chromium_features(noise.rgba()).as_ref()).invert);
}

/// matte meets T1 and T2 on a text screenshot
#[test]
fn matte_meets_t1_and_t2_on_a_text_screenshot() {
    let text = image(200, 120, |x, y| {
        if y % 12 < 2 && x > 10 && x < 190 {
            rgb(15, 20, 25)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&text, &x_lights_out(), Transform::Matte, 0.3);
    assert!(r.metrics.t1 && r.metrics.t2, "{:?}", r.metrics);
}

/// DECODE and encode8 agree
#[test]
fn decode_and_encode8_agree() {
    for i in 0..256 {
        assert_eq!(encode8(DECODE[i] as f64) as usize, i);
    }
}

/// pageRegion fills bold ink but not a dark photo without a light border
#[test]
fn page_region_fills_bold_ink_but_not_a_dark_photo_without_a_light_border() {
    // Bold 12px-thick black bar on white: a hole the old closing missed.
    let bold = image(120, 80, |x, y| {
        if y > 30 && y < 42 && x > 10 && x < 110 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    assert!(region(&bold).stats.closed_frac > 0.99);
    // Dark grey-scale image with no light border: nothing is page.
    let dark = image(60, 40, |x, _| {
        let v = x as i32 * 2;
        rgb(v, v, v)
    });
    assert_eq!(region(&dark).stats.closed_frac, 0.0);
}

/// pageRegion rejects textured light regions (snow) and blank white sky
#[test]
fn page_region_rejects_textured_light_regions_snow_and_blank_white_sky() {
    let mut seed = Lcg(3);
    let mut rand = || (seed.next() % 1000) as f64 / 1000.0;
    // Light, neutral, textured "snow" on top, dark rock below.
    let snow = image(120, 80, |x, y| {
        if y < 40 {
            let v = 215 + (rand() * 40.0).round() as i32;
            return rgb(v, v, v);
        }
        rgb(60 + (x as i32 % 30), 50, 40)
    });
    assert!(!region(&snow).stats.is_page, "snow");
    // Flat white sky without any ink above a photo.
    let sky = image(120, 80, |x, y| {
        let (x, y) = (x as i32, y as i32);
        if y < 30 {
            rgb(255, 255, 255)
        } else {
            rgb((x * 7) % 255, (y * 5) % 255, 120)
        }
    });
    assert!(!region(&sky).stats.is_page, "sky");
}

/// pageRegion rejects a white shirt that touches the border with only a badge on it
#[test]
fn page_region_rejects_a_white_shirt_touching_the_border_with_a_small_badge() {
    let shirt = image(200, 200, |x, y| {
        if (95..105).contains(&x) && (140..150).contains(&y) {
            rgb(20, 20, 20)
        } else if (80..120).contains(&x) && y >= 100 {
            rgb(255, 255, 255)
        } else {
            rgb(70, 150, 100)
        }
    });
    assert!(!region(&shirt).stats.is_page);
}

/// textInvert inverts a filled button darker than the text around it
#[test]
fn text_invert_inverts_a_filled_button_darker_than_text() {
    let img = image(200, 120, |x, y| {
        let button = (130..170).contains(&x) && (80..100).contains(&y);
        let text = y % 12 < 2 && y < 60 && x > 10 && x < 190 && x % 4 != 0;
        if button || text {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let y = |x: usize, row: usize| {
        let i = 4 * (row * 200 + x);
        let c = |k: usize| DECODE[r.rgba[i + k] as usize] as f64;
        luminance(c(0), c(1), c(2))
    };
    let (text, button) = (y(50, 0), y(150, 90));
    assert!(text > 0.25, "text keeps its level: {text}");
    assert!(
        button < 0.6 * text && button > 0.05,
        "button {button}, text {text}"
    );
}

/// textInvert lightens dark coloured text and keeps its hue
#[test]
fn text_invert_lightens_dark_coloured_text_and_keeps_its_hue() {
    let img = image(200, 120, |x, y| {
        if y % 12 < 6 && x > 10 && x < 190 {
            rgb(0x00, 0x2b, 0x73)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let i = 4 * (26 * 200 + 100);
    let c = |k: usize| DECODE[r.rgba[i + k] as usize] as f64;
    let y = luminance(c(0), c(1), c(2));
    assert!(y > 0.08, "readable on black: luminance {y}");
    assert!(
        c(2) > c(1) && c(1) > c(0),
        "still blue: {:?}",
        &r.rgba[i..i + 3]
    );
}

/// textInvert turns slightly tinted grey text into the page's own grey
#[test]
fn text_invert_drops_the_faint_tint_of_grey_text() {
    let img = image(200, 120, |x, y| {
        if y % 12 < 6 && x > 10 && x < 190 {
            rgb(0x4a, 0x4a, 0x4c)
        } else {
            rgb(255, 255, 255)
        }
    });
    let page = settings([0, 0, 0], [0xe7, 0xe7, 0xe7]);
    let r = process(&img, &page, Transform::TextInvert, 0.3);
    let i = 4 * (2 * 200 + 100);
    let [red, green, blue] = [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2]];
    assert!(red > 60, "text is inverted: {red}");
    assert!(
        red.abs_diff(blue) <= 1 && green.abs_diff(blue) <= 1,
        "grey text: {red} {green} {blue}"
    );
}

/// pageRegion treats thin coloured chart lines as ink
#[test]
fn page_region_treats_thin_coloured_chart_lines_as_ink() {
    let chart = image(160, 100, |x, y| {
        let (xf, yf) = (x as f64, y as f64);
        if (yf - (80.0 - xf / 3.0)).abs() < 1.2 {
            return rgb(220, 40, 40);
        }
        if (yf - (60.0 - xf / 5.0)).abs() < 1.2 {
            return rgb(40, 90, 220);
        }
        if y == 90 || x == 10 {
            return rgb(0, 0, 0);
        }
        rgb(255, 255, 255)
    });
    let r = region(&chart);
    assert!(r.stats.is_page);
    assert!(r.stats.closed_frac > 0.99, "closed {}", r.stats.closed_frac);
}

/// textInvert keeps a dark photo at darkMax and dims a bright one more
#[test]
fn text_invert_keeps_a_dark_photo_at_dark_max_and_dims_a_bright_one_more() {
    let ctx = x_lights_out();
    let mut seed = Lcg(9);
    let mut rand = || (seed.next() % 60) as i32;
    let bright = image(80, 60, |_, _| {
        let v = 190 + rand();
        rgb(v, v - 10, v - 20)
    });
    let dark = image(80, 60, |_, _| {
        let v = 30 + rand();
        rgb(v, v - 10, v - 20)
    });
    let rb = process(&bright, &ctx, Transform::TextInvert, 0.3);
    let rd = process(&dark, &ctx, Transform::TextInvert, 0.3);
    let gain_b = rb.outcome.gain.expect("bright gain");
    let gain_d = rd.outcome.gain.expect("dark gain");
    close(gain_d, 0.6, 0.02, "dark photo gain");
    assert!(gain_b < gain_d, "bright {gain_b} dark {gain_d}");
}

/// textInvert writes the bytes its stages give, and is scored on their planes
#[test]
fn text_invert_matches_its_stages() {
    let mut seed = Lcg(3);
    let mut noise = |below: u32| ((seed.next() >> 8) % below) as i32;
    let mut report = |w: u32, h: u32, paper: Px, margin: u32| {
        image(w, h, |x, y| {
            let (word, letter) = (x / 30, x % 30);
            if !(margin..w - margin).contains(&x) || y >= h - margin {
                rgb(noise(90), 60 + noise(90), 30 + noise(90))
            } else if y < h / 2 {
                let ink = [[0, 0, 0], [20, 90, 200], [90, 90, 90], [200, 40, 40]];
                let [r, g, b] = ink[word as usize % 4];
                let written = y % 12 < 3 && (1..w / 30).contains(&word);
                match letter {
                    0 if written => [(r + 255) / 2, (g + 255) / 2, (b + 255) / 2, 255],
                    1..24 if written => rgb(r, g, b),
                    _ => paper,
                }
            } else if (20..w / 2 - 10).contains(&x) && y < h - 12 {
                let v = 40 + (x + y) as i32 % 120;
                rgb(v + noise(90), v + noise(60), v / 2 + noise(60))
            } else if (w / 2 + 10..w - 20).contains(&x) && y < h / 2 + 28 {
                rgb(29, 60, 140)
            } else if (w / 2 + 10..w - 20).contains(&x) && (h / 2 + 36..h - 12).contains(&y) {
                let across = (x - w / 2 - 10).min(w - 21 - x);
                let faded = across.min(y - h / 2 - 36).min(h - 13 - y) < 6;
                let v = if faded {
                    178 + noise(24)
                } else {
                    60 + noise(120)
                };
                rgb(v, v, if faded && noise(6) == 0 { v - 25 } else { v })
            } else {
                paper
            }
        })
    };
    let reports = [
        report(260, 160, rgb(255, 255, 255), 0),
        report(260, 160, [0, 0, 0, 0], 0),
        report(260, 160, [255, 255, 255, 200], 0),
        report(600, 330, rgb(250, 249, 247), 0),
        report(700, 400, rgb(255, 255, 255), 70),
    ];
    let mut letters = |clear: i32| {
        image(300, 200, |x, y| {
            let sky = [170, 205, 255];
            let inks = [[20, 90, 200], [20, 100, 190], [0, 0, 0]];
            let covers = [0, 1, 2, 4, 4];
            let written = (10..290).contains(&x) && x % 25 < 20 && y % 12 < 3;
            let boxed = |rim: u32| {
                (20 + rim..200 - rim).contains(&x) && (130 + rim..190 - rim).contains(&y)
            };
            let (ink, cover) = match written {
                _ if boxed(0) && !boxed(1) => (sky, 2),
                _ if boxed(1) => (if written { inks[2] } else { sky }, 4),
                true if y < 120 => (inks[noise(3) as usize], covers[noise(5) as usize]),
                true => (sky, covers[noise(5) as usize]),
                false => (sky, 0),
            };
            let [r, g, b] = ink.map(|v| 255 - (255 - v) * cover / 4 + noise(5) * (4 - cover));
            let solid = cover == 0 || boxed(0) || noise(100) >= clear;
            [r, g, b, if solid { 255 } else { 60 + noise(130) }]
        })
    };
    let letters = [letters(0), letters(20)];
    let (black, white) = (rgb(0, 0, 0), rgb(255, 255, 255));
    let sparse = [
        image(300, 200, |x, y| {
            let panel = (60..280).contains(&x) && (95..190).contains(&y);
            let inlay = (110..230).contains(&x) && (110..150).contains(&y);
            let outer = x == 64 && (5..85).contains(&y);
            let inner = y == 130 && (120..200).contains(&x);
            match (outer || inner, panel && !inlay) {
                (true, _) => black,
                (_, true) => rgb(29, 60, 140),
                _ => white,
            }
        }),
        image(120, 90, |x, y| {
            let hatched = (10..110).contains(&x) && (10..80).contains(&y);
            let line = x % 4 == 0 || y % 4 == 0;
            if hatched && line { black } else { white }
        }),
        image(120, 90, |x, y| {
            let bar = (30..90).contains(&x) && (30..44).contains(&y);
            if bar { black } else { white }
        }),
    ];
    let photos = [
        image(96, 64, |x, _| {
            let v = 2 * x as i32;
            rgb(v + noise(60), v / 2 + noise(90), 255 - v + noise(40))
        }),
        image(96, 64, |x, y| {
            [2 * x as i32, 4 * y as i32, 200, 60 + noise(196)]
        }),
        image(80, 60, |x, y| {
            let v = if (x + y) % 40 == 0 { 255 } else { noise(50) };
            rgb(v, v, v / 2)
        }),
    ];
    let mut seed = Lcg(9);
    let barely_tinted = [image(200, 150, |x, y| {
        let v = ((seed.next() >> 8) % 5) as i32;
        let written = (10..190).contains(&x) && (5..30).contains(&y) && x % 4 != 0 && y % 8 < 3;
        let framed = (40..160).contains(&x) && (50..140).contains(&y);
        let sky = rgb(205 + v, 220 + v, 228 + v);
        match (x, y) {
            _ if written => black,
            _ if !framed => white,
            (100, 137) => rgb(220, 219, 219),
            (103, 137) => rgb(202, 215, 225),
            (_, 50) => sky.map(|c| (255 + c) / 2),
            (..110, 105..) => rgb(210 + v, 210 + v, 210 + v),
            _ => sky,
        }
    })];
    let pages = reports.iter().chain(&letters).chain(&sparse);
    let pages = pages.chain(&barely_tinted);
    for theme in [
        x_lights_out(),
        settings([0x15, 0x20, 0x2b], [0xf7, 0xf9, 0xf9]),
        Settings {
            k: 0.3,
            ..settings([0x15, 0x20, 0x2b], [0xf7, 0xf9, 0xf9])
        },
    ] {
        for (i, img) in photos.iter().chain(pages.clone()).enumerate() {
            let (p, ctx) = (planes(img), Context::new(&theme));
            let lab = lab(&p);
            let region = page_region_fixed(img.rgba(), &p, &lab, &MaskOptions::default());
            let cache = Cache {
                img: img.rgba(),
                lab: &lab,
                region: Some(&region),
                inverted: &Inverted::default(),
            };
            let want = transforms::run(Transform::TextInvert, &p, &ctx, Some(cache));
            let mut bytes = vec![0; img.data.len()];
            encode(&want.planes, &mut bytes);

            let got = process(img, &theme, Transform::TextInvert, 0.3);
            assert_eq!(region.stats.is_page, i >= photos.len(), "image {i}");
            assert!(got.rgba == bytes, "image {i}");
            let outcome = Outcome {
                cap: want.cap,
                gain: want.gain,
                note: want.note,
            };
            assert_eq!(got.outcome, outcome, "image {i}");
            assert_eq!(
                got.metrics,
                metrics(&want.planes, &lab, &ctx, 0.3),
                "image {i}"
            );
        }
    }
}

/// textInvert gives the same on one thread as on several
#[test]
fn text_invert_does_not_depend_on_threads() {
    let mut seed = Lcg(5);
    let mut noise = |below: u32| ((seed.next() >> 8) % below) as i32;
    let mut scene = |paper: Option<Px>, alpha: fn(u32, u32) -> i32| {
        image(700, 400, |x, y| {
            let framed = (20..340).contains(&x) && (200..388).contains(&y);
            let inner = (21..339).contains(&x) && (201..387).contains(&y);
            let written = y < 190 && x % 24 < 16;
            let ink = [rgb(0, 0, 0), rgb(20, 90, 200)][x as usize / 24 % 2];
            match (paper, (y + x / 8) % 24) {
                (Some(_), 0 | 9) if written => ink.map(|c| (c + 255) / 2),
                (Some(_), 1..9) if written => ink,
                (Some(_), _) if framed && !inner => rgb(205, 205, 205),
                (Some(paper), _) if !framed => paper,
                _ => {
                    let v = 40 + (x + y) as i32 % 120;
                    [v + noise(90), v + noise(60), v / 2 + noise(60), alpha(x, y)]
                }
            }
        })
    };
    let cut = |x, y| match y {
        300 => 130,
        201.. if x > 600 => 0,
        _ => 255,
    };
    let images = [
        (3.0, scene(None, |_, _| 255)),
        (0.5, scene(None, cut)),
        (0.5, scene(Some(rgb(255, 255, 255)), |_, _| 255)),
        (0.5, scene(Some([0, 0, 0, 0]), |_, _| 255)),
        (0.5, scene(Some([255, 255, 255, 200]), |_, _| 255)),
    ];
    for (i, (k, img)) in images.iter().enumerate() {
        let [one, several] = [1, usize::MAX].map(|max_threads| {
            let settings = Settings {
                background: Rgb8([21, 32, 43]),
                k: *k,
                max_threads,
                ..x_lights_out()
            };
            let mut out = vec![0; img.data.len()];
            let outcome = midnight_dimsum::Job::new(img.rgba(), &settings, &mut Scratch::new())
                .dim(Transform::TextInvert, &mut out)
                .unwrap();
            (outcome, out)
        });
        let is_page = matches!(
            one.0.note,
            Some(Note::TextInvert {
                text_zone: Some(_),
                ..
            })
        );
        assert_eq!(is_page, i >= 2, "image {i}");
        assert_eq!(one.0, several.0, "image {i}");
        assert!(one.1 == several.1, "the bytes of image {i}");
    }
}

/// textInvert inverts a text screenshot with text no brighter than #999, and dims pale photos hard
#[test]
fn text_invert_inverts_a_text_screenshot_with_text_no_brighter_than_999_and_dims_pale_photos_hard()
{
    let ctx = x_lights_out();
    let text = image(200, 120, |x, y| {
        if y % 12 < 3 && x > 10 && x < 190 {
            rgb(0, 0, 0)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&text, &ctx, Transform::TextInvert, 0.3);
    let d = &r.rgba;
    assert!(d[0] < 10, "paper -> page bg, got {}", d[0]);
    let ink = 50 * 4;
    assert!(
        d[ink] > 120 && d[ink] <= 155,
        "ink -> light grey <= #999, got {}",
        d[ink]
    );
    // Pale textured photo, no page: highlights well below brightness(.6) of white.
    let mut seed = Lcg(5);
    let mut rand = || (seed.next() % 40) as i32;
    let pale = image(80, 60, |_, _| {
        let v = 200 + rand();
        rgb(v - 10, v - 5, v)
    });
    let rp = process(&pale, &ctx, Transform::TextInvert, 0.3);
    assert!(rp.metrics.p99_y < 0.2, "p99 {}", rp.metrics.p99_y);
}

/// textInvert keeps the lightness of coloured text instead of inverting it
#[test]
fn text_invert_keeps_the_lightness_of_coloured_text_instead_of_inverting_it() {
    let ctx = x_lights_out();
    // Light-blue "link" text and black text on white.
    let img = image(200, 120, |x, y| {
        if y % 12 < 3 && x > 10 && x < 100 {
            rgb(0, 0, 0)
        } else if y % 12 < 3 && (100..190).contains(&x) {
            rgb(80, 150, 220)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&img, &ctx, Transform::TextInvert, 0.3);
    let d = &r.rgba;
    let blue = 150 * 4;
    assert!(
        d[blue + 2] > 150 && d[blue + 2] > d[blue],
        "blue stays light blue, got {},{},{}",
        d[blue],
        d[blue + 1],
        d[blue + 2]
    );
}

/// pageRegion counts the white inside a flat ring diagram as page, not a photo in a card
#[test]
fn page_region_counts_the_white_inside_a_flat_ring_diagram_as_page_not_a_photo_in_a_card() {
    // Thick flat teal ring on white with a small black "0" inside it.
    let ring = image(160, 120, |x, y| {
        let (dx, dy) = (x as f64 - 80.0, y as f64 - 60.0);
        let r = dx.hypot(dy);
        if r > 30.0 && r < 45.0 {
            return rgb(120, 210, 200);
        }
        if dx.abs() < 3.0 && dy.abs() < 5.0 {
            return rgb(0, 0, 0);
        }
        rgb(255, 255, 255)
    });
    let rr = region(&ring);
    let at = |x: usize, y: usize| rr.closed[y * 160 + x];
    assert_eq!(at(80, 45), 1, "white inside the ring is page");
    assert_eq!(at(80, 60), 1, "text inside the ring is ink");
    // The ring is one flat colour with no paper of its own: a flat mark, like
    // a chart bar.
    assert_eq!(at(80 + 37, 60), 1, "the flat ring is a mark");
    // A textured photo with a white patch inside a white card: the patch stays photo.
    let mut seed = Lcg(11);
    let mut rand = || (seed.next() % 80) as i32;
    let card = image(160, 120, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 150 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if x > 30 && x < 130 && y > 20 && y < 110 {
            if x > 60 && x < 100 && y > 50 && y < 80 {
                return rgb(255, 255, 255);
            }
            let v = 60 + rand();
            return rgb(v + 40, v, v - 30);
        }
        rgb(255, 255, 255)
    });
    let rc = region(&card);
    assert_eq!(
        rc.closed[65 * 160 + 80],
        0,
        "white patch inside a photo stays photo"
    );
}

/// textInvert caps every channel of a kept colour at the text level
#[test]
fn text_invert_caps_every_channel_of_a_kept_colour_at_the_text_level() {
    let ctx = x_lights_out();
    // Vivid red dots and black text on white.
    let img = image(200, 120, |x, y| {
        if y % 12 < 3 && x > 10 && x < 100 {
            rgb(0, 0, 0)
        } else if y % 12 < 3 && (100..190).contains(&x) {
            rgb(234, 28, 45)
        } else {
            rgb(255, 255, 255)
        }
    });
    let r = process(&img, &ctx, Transform::TextInvert, 0.3);
    let d = &r.rgba;
    let ink = 50 * 4;
    let red = 150 * 4;
    assert!(
        d[red] as i32 <= d[ink] as i32 + 2,
        "red channel {} <= text {}",
        d[red],
        d[ink]
    );
    assert!(
        d[red] as i32 > 3 * d[red + 1] as i32,
        "still red: {},{},{}",
        d[red],
        d[red + 1],
        d[red + 2]
    );
}

/// pageRegion keeps white letters on a flat cartoon with the picture
#[test]
fn page_region_keeps_white_letters_on_a_flat_cartoon_with_the_picture() {
    // Flat two-tone "cartoon" panel inside a white page with a text line,
    // with small white letter blocks on the panel.
    let img = image(200, 160, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if x > 20 && x < 180 && y > 20 && y < 150 {
            let letter = y > 60 && y < 75 && x > 40 && x < 160 && x % 20 < 10;
            if letter {
                return rgb(255, 255, 255);
            }
            return if x < 100 {
                rgb(60, 60, 90)
            } else {
                rgb(150, 160, 170)
            };
        }
        rgb(255, 255, 255)
    });
    let r = region(&img);
    assert_eq!(r.closed[67 * 200 + 45], 0, "white letter stays picture");
    assert_eq!(r.closed[2 * 200 + 5], 1, "outer page is page");
}

/// textInvert leaves no light seam between page and photo
#[test]
fn text_invert_leaves_no_light_seam_between_page_and_photo() {
    let ctx = x_lights_out();
    let mut seed = Lcg(3);
    let mut rand = || (seed.next() % 60) as i32;
    // White page with a text line, a textured photo, and a 1px off-white
    // column (anti-aliasing) at the photo's right edge.
    let img = image(200, 120, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (20..100).contains(&x) && y > 20 && y < 110 {
            let v = 60 + rand();
            return rgb(v + 30, v, v - 20);
        }
        if x == 100 && y > 20 && y < 110 {
            return rgb(205, 205, 208);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &ctx, Transform::TextInvert, 0.3);
    let d = &r.rgba;
    let at = |x: usize, y: usize| d[(y * 200 + x) * 4 + 1] as i32;
    for y in (30..100).step_by(10) {
        let seam = at(100, y).max(at(101, y));
        let right = at(110, y);
        assert!(seam <= right + 40, "seam {seam} vs page {right} at y={y}");
    }
}

/// pageRegion keeps a dull, dark bluish photo out of the page: dark ink is
/// truly grey, a portrait in a navy coat is not
#[test]
fn page_region_keeps_a_dull_dark_photo_out_of_the_page() {
    let mut seed = Lcg(7);
    let mut rand = || (seed.next() % 24) as i32;
    let img = image(200, 120, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (130..180).contains(&x) && (30..100).contains(&y) {
            let v = rand();
            return if (x + y) % 3 == 0 {
                rgb(95 + v, 100 + v, 115 + v)
            } else {
                rgb(15 + v, 22 + v, 45 + v)
            };
        }
        rgb(255, 255, 255)
    });
    let r = region(&img);
    assert!(r.stats.is_page, "the white card is a page");
    let inside = (40..90)
        .flat_map(|y| (140..170).map(move |x| y * 200 + x))
        .filter(|&i| r.closed[i] != 0)
        .count();
    assert_eq!(inside, 0, "photo pixels taken as ink");
}

/// textInvert ends a photo on the page without a mid-grey rim: a pixel
/// mixing paper and photo is no lighter than the photo next to it
#[test]
fn text_invert_leaves_no_grey_rim_where_paper_and_a_dark_photo_mix() {
    let mut seed = Lcg(5);
    let mut rand = || (seed.next() % 20) as i32;
    let img = image(200, 120, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (20..100).contains(&x) && y > 20 && y < 110 {
            let v = 90 + rand();
            return rgb(v + 10, v, v - 10);
        }
        if x == 100 && y > 20 && y < 110 {
            return rgb(160, 160, 160);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let at = |x: usize, y: usize| r.rgba[(y * 200 + x) * 4 + 1] as i32;
    for y in (30..100).step_by(10) {
        let photo = (93..97).map(|x| at(x, y)).max().unwrap();
        let rim = at(100, y);
        assert!(rim <= photo, "rim {rim} vs photo {photo} at y={y}");
    }
}

/// textInvert gives every bar of one colour the same treatment, whatever its size
#[test]
fn text_invert_treats_flat_chart_bars_of_one_colour_alike() {
    let ctx = x_lights_out();
    // A text line and blue bars from 140 px (ink by size) to 1680 px (well
    // above `small_hole`), all one flat colour, on white.
    let heights = [10, 30, 60, 90, 120];
    let img = image(300, 200, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 290 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        let (k, dx) = (
            (x as usize).saturating_sub(40) / 40,
            (x as usize).saturating_sub(40) % 40,
        );
        if x >= 40 && k < heights.len() && dx < 14 && y < 180 && y >= 180 - heights[k] {
            return rgb(29, 155, 240);
        }
        rgb(255, 255, 255)
    });
    let r = region(&img);
    let p = process(&img, &ctx, Transform::TextInvert, 0.3);
    let at = |x: usize, y: usize| {
        let i = y * 300 + x;
        (
            r.closed[i],
            [p.rgba[4 * i], p.rgba[4 * i + 1], p.rgba[4 * i + 2]],
        )
    };
    let first = at(40, 179);
    assert_eq!(first.0, 1, "bars are ink");
    // Every pixel of every bar, edges included, comes out the same.
    for (k, &bar) in heights.iter().enumerate() {
        for y in 180 - bar..180 {
            for x in 40 + k * 40..40 + k * 40 + 14 {
                assert_eq!(
                    at(x, y as usize),
                    first,
                    "bar {k} ({bar} px tall) at {x},{y}"
                );
            }
        }
    }
}

/// pageRegion gives holes of one dominant colour one treatment
#[test]
fn page_region_votes_one_treatment_per_dominant_colour() {
    // A text line and two bars of one blue, striped every third column with a
    // close blue so they are not flat: the small bar is ink by size, the large
    // one is not. The vote puts them together.
    let img = image(300, 200, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 290 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        let bar = ((40..52).contains(&x) && (100..115).contains(&y))
            || ((100..160).contains(&x) && (80..100).contains(&y));
        if bar {
            return if x % 3 == 2 {
                rgb(36, 160, 244)
            } else {
                rgb(29, 155, 240)
            };
        }
        rgb(255, 255, 255)
    });
    let p = planes(&img);
    let l = lab(&p);
    let mask = |colour_vote| {
        let o = MaskOptions {
            colour_vote,
            ..MaskOptions::default()
        };
        let r = page_region(&p, &l, &o);
        (r.closed[107 * 300 + 46], r.closed[90 * 300 + 130])
    };
    let (small, large) = mask(false);
    assert_ne!(small, large, "without the vote the bars differ");
    let (small, large) = mask(true);
    assert_eq!(small, large, "with the vote they agree");
}

/// textInvert fades the anti-aliased edges of a kept colour into the page
#[test]
fn text_invert_leaves_no_light_rim_on_anti_aliased_coloured_edges() {
    let ctx = x_lights_out();
    // A text line, and a blue disc whose edge pixels are mixes (in sRGB) of
    // the blue and white paper, like a canvas or font renderer draws them.
    let blue = [29.0, 155.0, 240.0];
    let img = image(200, 120, |x, y| {
        if (5..8).contains(&y) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        let r = (x as f64 + 0.5 - 100.0).hypot(y as f64 + 0.5 - 60.0);
        let cover = (24.0 - r + 0.5).clamp(0.0, 1.0);
        let c = |k: usize| (255.0 + cover * (blue[k] - 255.0)).round() as i32;
        rgb(c(0), c(1), c(2))
    });
    let r = process(&img, &ctx, Transform::TextInvert, 0.3);
    let lum = |i: usize| {
        let c = |k: usize| DECODE[r.rgba[4 * i + k] as usize] as f64;
        luminance(c(0), c(1), c(2))
    };
    let solid = lum(60 * 200 + 100);
    for i in 0..200 * 120 {
        let (x, y) = (i % 200, i / 200);
        if (x as f64 + 0.5 - 100.0).hypot(y as f64 + 0.5 - 60.0) > 22.0
            && (x as f64 + 0.5 - 100.0).hypot(y as f64 + 0.5 - 60.0) < 26.0
        {
            assert!(
                lum(i) <= solid * 1.02,
                "edge {x},{y} luminance {} above the solid blue {solid}",
                lum(i)
            );
        }
    }
}

/// textInvert sets the white level from the photo part only: a dark photo
/// on a white page gets `brightness`, whatever the share of paper around it
#[test]
fn text_invert_takes_the_white_level_from_the_photo_not_the_paper() {
    let mut seed = Lcg(7);
    let mut rand = || (seed.next() % 24) as i32;
    let img = image(200, 120, |x, y| {
        if y % 12 < 3 && x > 10 && x < 190 && x % 4 != 0 && !(110..190).contains(&x) {
            return rgb(0, 0, 0);
        }
        if (130..180).contains(&x) && (30..100).contains(&y) {
            let v = rand();
            return if (x + y) % 3 == 0 {
                rgb(95 + v, 100 + v, 115 + v)
            } else {
                rgb(15 + v, 22 + v, 45 + v)
            };
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let Some(midnight_dimsum::Note::TextInvert {
        text_zone, level, ..
    }) = r.outcome.note
    else {
        panic!("no textInvert note");
    };
    assert!(text_zone.is_some(), "the white card is a page");
    close(level, Settings::default().brightness, 0.01, "white level");
}

/// Strokes for the transparency tests: dashed lines with an anti-aliased
/// row under each, `stroke` at alpha 255 and 128, `ground` elsewhere.
fn strokes(stroke: [i32; 3], ground: Px) -> Img {
    image(200, 120, |x, y| {
        let [r, g, b] = stroke;
        if x > 10 && x < 190 && x % 4 != 0 {
            match y % 12 {
                0..3 => return [r, g, b, 255],
                3 => return [r, g, b, 128],
                _ => {}
            }
        }
        ground
    })
}

/// textInvert sees a transparent background as the page the image was made
/// for: black text on it inverts like black text on white paper, alpha kept
#[test]
fn text_invert_inverts_dark_text_on_a_transparent_background() {
    let img = strokes([0, 0, 0], [0, 0, 0, 0]);
    let paper = strokes([0, 0, 0], rgb(255, 255, 255));
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let on_paper = process(&paper, &x_lights_out(), Transform::TextInvert, 0.3);
    let text = &on_paper.rgba[(200 + 13) * 4..][..3];
    assert!(text[0] > 120, "black text on paper turns light: {text:?}");
    for i in 0..img.data.len() / 4 {
        let px = &r.rgba[i * 4..][..4];
        assert_eq!(px[3], img.data[i * 4 + 3], "alpha kept at {i}");
        if px[3] > 0 {
            for c in 0..3 {
                assert!(
                    (px[c] as i32 - text[c] as i32).abs() <= 2,
                    "stroke pixel {i} {px:?} is the inverted text colour {text:?}"
                );
            }
        }
    }
}

/// textInvert sees a transparent background as the page at any size: black
/// text on transparency larger than `MASK_SIDE` inverts like black text on
/// white paper, alpha kept
#[test]
fn text_invert_inverts_dark_text_on_a_large_transparent_background() {
    let lines = |ground: Px| {
        image(1000, 600, move |x, y| {
            if (50..950).contains(&x) && x % 8 < 6 {
                match y % 24 {
                    0..4 => return rgb(0, 0, 0),
                    4 => return [0, 0, 0, 128],
                    _ => {}
                }
            }
            ground
        })
    };
    let img = lines([0, 0, 0, 0]);
    let paper = lines(rgb(255, 255, 255));
    let is_page = |img: &Img| {
        let mut s = Scratch::new();
        midnight_dimsum::Job::new(img.rgba(), &x_lights_out(), &mut s)
            .analyse()
            .is_page
    };
    assert!(is_page(&img), "transparency with text is a page");
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let on_paper = process(&paper, &x_lights_out(), Transform::TextInvert, 0.3);
    let text = &on_paper.rgba[(1000 + 60) * 4..][..3];
    assert!(text[0] > 120, "black text on paper turns light: {text:?}");
    for i in 0..img.data.len() / 4 {
        let px = &r.rgba[i * 4..][..4];
        assert_eq!(px[3], img.data[i * 4 + 3], "alpha kept at {i}");
        if px[3] > 0 {
            for c in 0..3 {
                assert!(
                    (px[c] as i32 - text[c] as i32).abs() <= 2,
                    "stroke pixel {i} {px:?} is the inverted text colour {text:?}"
                );
            }
        }
    }
}

/// textInvert keeps a white logo on a transparent background light
#[test]
fn text_invert_keeps_a_white_logo_on_a_transparent_background_light() {
    let img = image(120, 120, |x, y| {
        let (dx, dy) = (x as i32 - 60, y as i32 - 60);
        match dx * dx + dy * dy {
            d if d < 30 * 30 => rgb(255, 255, 255),
            d if d < 31 * 31 => [255, 255, 255, 128],
            _ => [0, 0, 0, 0],
        }
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    for i in 0..img.data.len() / 4 {
        let px = &r.rgba[i * 4..][..4];
        assert_eq!(px[3], img.data[i * 4 + 3], "alpha kept at {i}");
        if px[3] > 0 {
            assert!(
                px[..3].iter().all(|&c| c >= 90),
                "logo pixel {i} stays light: {px:?}"
            );
        }
    }
}

/// Dashed text lines on `paper`, inside a `frame` px border of `border`.
fn framed_text(paper: [i32; 3], frame: u32, border: [i32; 3]) -> Img {
    image(200, 120, |x, y| {
        if x < frame || y < frame || x >= 200 - frame || y >= 120 - frame {
            let [r, g, b] = border;
            return rgb(r, g, b);
        }
        if (6..9).contains(&(y % 12)) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        let [r, g, b] = paper;
        rgb(r, g, b)
    })
}

fn text_zone(r: &Run) -> bool {
    let Some(midnight_dimsum::Note::TextInvert { text_zone, .. }) = &r.outcome.note else {
        panic!("no textInvert note");
    };
    text_zone.is_some()
}

/// textInvert finds the page inside a thin dark frame: the text inverts and
/// the frame stays dark, no bright ring
#[test]
fn text_invert_finds_a_page_inside_a_thin_dark_frame() {
    let img = framed_text([255, 255, 255], 2, [60, 60, 60]);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "framed text is a page");
    let px = |x: usize, y: usize| &r.rgba[(y * 200 + x) * 4..][..3];
    assert!(px(13, 19)[0] > 120, "text turns light: {:?}", px(13, 19));
    assert!(px(100, 12)[0] < 10, "paper turns dark: {:?}", px(100, 12));
    for (x, y) in [(0, 0), (1, 60), (100, 0), (100, 119), (199, 60), (198, 118)] {
        let p = px(x, y);
        assert!(
            p.iter().all(|&c| c <= 60),
            "frame pixel ({x}, {y}) stays dark: {p:?}"
        );
    }
}

/// `framed_text` with `ink` drawn over it where `ink(x, y)` holds.
fn framed_text_with(border: [i32; 3], ink: impl Fn(u32, u32) -> bool) -> Img {
    let base = framed_text([255, 255, 255], 2, border);
    image(200, 120, |x, y| {
        if ink(x, y) && x >= 2 && y >= 2 && x < 198 && y < 118 {
            return rgb(0, 0, 0);
        }
        let i = ((y * 200 + x) * 4) as usize;
        let d = &base.data[i..i + 3];
        rgb(d[0] as i32, d[1] as i32, d[2] as i32)
    })
}

fn rgb_at(r: &Run, x: usize, y: usize) -> [u8; 3] {
    let p = &r.rgba[(y * 200 + x) * 4..][..3];
    [p[0], p[1], p[2]]
}

/// A frame keeps one colour whether or not an ink stroke touches it
#[test]
fn text_invert_gives_a_frame_the_same_colour_when_ink_touches_it() {
    for border in [[60, 60, 60], [30, 60, 200]] {
        let apart = framed_text_with(border, |_, _| false);
        let touching = framed_text_with(border, |x, y| (100..103).contains(&x) && y < 30);
        let a = process(&apart, &x_lights_out(), Transform::TextInvert, 0.3);
        let t = process(&touching, &x_lights_out(), Transform::TextInvert, 0.3);
        assert!(text_zone(&a) && text_zone(&t), "{border:?}: both are pages");
        for (x, y) in [(0, 60), (50, 0), (98, 0), (104, 1), (199, 60), (100, 119)] {
            assert_eq!(
                rgb_at(&a, x, y),
                rgb_at(&t, x, y),
                "{border:?}: frame pixel ({x}, {y}) does not depend on the touching stroke"
            );
        }
    }
}

/// Text that touches the frame on one side: the frame is still found on
/// that side, so all four sides have one colour and the text inverts
#[test]
fn text_invert_finds_a_frame_that_text_touches_on_one_side() {
    let img = framed_text_with([60, 60, 60], |x, y| x < 8 && y % 3 != 0);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "framed text is a page");
    assert!(
        rgb_at(&r, 13, 19)[0] > 120,
        "text turns light: {:?}",
        rgb_at(&r, 13, 19)
    );
    assert!(
        rgb_at(&r, 100, 12)[0] < 10,
        "paper turns dark: {:?}",
        rgb_at(&r, 100, 12)
    );
    let right = rgb_at(&r, 199, 60);
    assert!(
        right.iter().all(|&c| c <= 60),
        "right frame stays dark: {right:?}"
    );
    for (x, y) in [(0, 60), (1, 30), (100, 0), (100, 119)] {
        assert_eq!(
            rgb_at(&r, x, y),
            right,
            "frame pixel ({x}, {y}) matches the right side"
        );
    }
}

/// A 2 px blue border: the text inside is a page and the border stays a
/// dark blue
#[test]
fn text_invert_finds_a_page_inside_a_blue_border() {
    let img = framed_text([255, 255, 255], 2, [30, 60, 200]);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "text in a blue border is a page");
    assert!(
        rgb_at(&r, 13, 19)[0] > 120,
        "text turns light: {:?}",
        rgb_at(&r, 13, 19)
    );
    assert!(
        rgb_at(&r, 100, 12)[0] < 10,
        "paper turns dark: {:?}",
        rgb_at(&r, 100, 12)
    );
    for (x, y) in [(0, 60), (100, 1), (199, 60)] {
        let [r, g, b] = rgb_at(&r, x, y);
        assert!(
            b > r && b > g && b <= 200,
            "border pixel ({x}, {y}) stays dark blue: {r} {g} {b}"
        );
    }
}

/// A 6 px soft grey drop shadow on the right and bottom: the text is a page
#[test]
fn text_invert_finds_a_page_with_a_soft_drop_shadow() {
    let img = image(200, 120, |x, y| {
        let d = (x as i32 - 193).max(y as i32 - 113);
        if d > 0 {
            let v = 135 + 20 * d;
            return rgb(v, v, v);
        }
        if (6..9).contains(&(y % 12)) && x > 10 && x < 190 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "text with a drop shadow is a page");
    assert!(
        rgb_at(&r, 13, 19)[0] > 120,
        "text turns light: {:?}",
        rgb_at(&r, 13, 19)
    );
    assert!(
        rgb_at(&r, 100, 12)[0] < 10,
        "paper turns dark: {:?}",
        rgb_at(&r, 100, 12)
    );
}

/// textInvert treats beige paper (#f5efe0) like white paper
#[test]
fn text_invert_finds_a_page_on_beige_paper() {
    let img = framed_text([0xf5, 0xef, 0xe0], 0, [0, 0, 0]);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "beige text is a page");
    let px = |x: usize, y: usize| &r.rgba[(y * 200 + x) * 4..][..3];
    assert!(px(13, 19)[0] > 120, "text turns light: {:?}", px(13, 19));
    assert!(px(100, 12)[0] < 10, "paper turns dark: {:?}", px(100, 12));
}

/// A smooth light sky with wires inside a thin dark frame stays a photo
#[test]
fn text_invert_keeps_a_framed_sky_a_photo() {
    let img = image(200, 120, |x, y| {
        if x < 2 || y < 2 || x >= 198 || y >= 118 {
            return rgb(60, 60, 60);
        }
        if (x + 2 * y) % 50 == 0 {
            return rgb(20, 20, 20);
        }
        let v = 185 + (y as i32 * 70) / 120;
        rgb(v - 6, v - 3, v)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(!text_zone(&r), "framed sky is not a page");
}

/// Longest sides the page tests run at: below `MASK_SIDE`, a little above
/// it and twice it.
const SIDES: [u32; 3] = [400, 600, 1000];

/// A `side` x `side` white page with 3 px text lines in its top eighth, and
/// `patch` elsewhere. `patch` draws in a 960 x 960 frame scaled to `side`,
/// so each patch keeps its share of the page: 0.4 % of it (`small_hole`) is
/// 3686 px of the frame.
fn text_page(side: u32, mut patch: impl FnMut(u32, u32) -> Option<Px>) -> Img {
    image(side, side, |x, y| {
        if y < side / 8 && y % 12 < 3 && x > 10 && x < side - 10 && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        patch(x * 960 / side, y * 960 / side).unwrap_or(rgb(255, 255, 255))
    })
}

/// The pixel of a `text_page` of `side` at (x, y) of the 960 frame.
fn framed(side: u32, x: usize, y: usize) -> (usize, usize) {
    let f = |v: usize| v * side as usize / 960;
    (f(x), f(y))
}

/// The page mask the transforms use: shrunk to `MASK_SIDE` above it.
fn fixed_region(img: &Img) -> Region {
    let p = planes(img);
    page_region_fixed(img.rgba(), &p, &lab(&p), &MaskOptions::default())
}

/// Mean luminance of the output in the 5 x 5 square around (x, y).
fn lum_at(r: &Run, w: usize, x: usize, y: usize) -> f64 {
    let mut sum = 0.0;
    for yy in y - 2..=y + 2 {
        for xx in x - 2..=x + 2 {
            let c = |k: usize| DECODE[r.rgba[4 * (yy * w + xx) + k] as usize] as f64;
            sum += luminance(c(0), c(1), c(2));
        }
    }
    sum / 25.0
}

/// textInvert dims a small photographic avatar in a page instead of
/// turning it into a negative, and inverts the text around it
#[test]
fn text_invert_dims_a_small_photographic_avatar() {
    for side in SIDES {
        avatar(side);
    }
}

fn avatar(side: u32) {
    let mut seed = Lcg(11);
    let mut noise = move || (seed.next() % 33) as f64 - 16.0;
    let (cx, cy) = (200.0, 300.0);
    let img = text_page(side, |x, y| {
        let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
        if dx.hypot(dy) > 30.0 {
            return None;
        }
        let t = (dy + 30.0) / 60.0;
        let c = if (dx / 16.0).powi(2) + ((dy - 4.0) / 20.0).powi(2) < 1.0 {
            [225.0 - 40.0 * t, 172.0 - 40.0 * t, 140.0 - 35.0 * t]
        } else {
            let s = (dx / 4.0).sin();
            [70.0 + 25.0 * s, 48.0 + 18.0 * s, 36.0 + 10.0 * s]
        };
        Some(rgb(
            (c[0] + noise()) as i32,
            (c[1] + noise()) as i32,
            (c[2] + noise()) as i32,
        ))
    });
    let mask = fixed_region(&img);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let w = side as usize;
    assert!(text_zone(&r), "{side}: the page is found");
    let text = &r.rgba[(13 * w + 13) * 4..][..3];
    assert!(text[1] > 120, "{side}: text turns light: {text:?}");
    let ((sx, sy), (hx, hy)) = (framed(side, 200, 304), framed(side, 175, 300));
    assert_eq!(mask.closed[sy * w + sx], 0, "{side}: the avatar is photo");
    let (skin, hair) = (lum_at(&r, w, sx, sy), lum_at(&r, w, hx, hy));
    assert!(
        skin > 2.0 * hair,
        "{side}: skin {skin} stays lighter than hair {hair}"
    );
}

/// textInvert dims a small grey high-contrast photo in a page instead of
/// turning it into a negative
#[test]
fn text_invert_dims_a_small_grey_photo() {
    for side in SIDES {
        grey_photo(side);
    }
}

fn grey_photo(side: u32) {
    let mut seed = Lcg(13);
    let mut noise = move || (seed.next() % 41) as f64 - 20.0;
    let img = text_page(side, |x, y| {
        if !(600..656).contains(&x) || !(300..356).contains(&y) {
            return None;
        }
        let s = ((x - 600) as f64 / 6.0).sin() * ((y - 300) as f64 / 9.0).sin();
        let v = (110.0 + 85.0 * (3.0 * s).tanh() + noise()) as i32;
        Some(rgb(v, v, v))
    });
    let mask = fixed_region(&img);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let w = side as usize;
    assert!(text_zone(&r), "{side}: the page is found");
    let text = &r.rgba[(13 * w + 13) * 4..][..3];
    assert!(text[1] > 120, "{side}: text turns light: {text:?}");
    let ((lx, ly), (dx, dy)) = (framed(side, 609, 314), framed(side, 628, 314));
    assert_eq!(mask.closed[ly * w + lx], 0, "{side}: the photo is photo");
    let (light, dark) = (lum_at(&r, w, lx, ly), lum_at(&r, w, dx, dy));
    assert!(
        light > 2.0 * dark,
        "{side}: light {light} stays lighter than dark {dark}"
    );
}

/// pageRegion keeps small flat icons and bold strokes with JPEG-like noise
/// as ink
#[test]
fn page_region_keeps_noisy_icons_and_bold_strokes_as_ink() {
    for side in SIDES {
        noisy_icons(side);
    }
}

fn noisy_icons(side: u32) {
    let mut seed = Lcg(17);
    let mut noise = move |a: u32| (seed.next() % (2 * a + 1)) as i32 - a as i32;
    let img = text_page(side, |x, y| {
        let (x, y) = (x as i32, y as i32);
        let n = noise(5);
        let icon =
            |x0: i32, y0: i32, s: i32| (x0..x0 + s).contains(&x) && (y0..y0 + s).contains(&y);
        if icon(100, 600, 20) {
            return Some(rgb(29, 155, 240));
        }
        if (x - 160).pow(2) + (y - 610).pow(2) < 100 {
            return Some(rgb(224, 36, 94));
        }
        if icon(200, 600, 24) {
            return Some(rgb(23 + n, 186 + n, 125 + n));
        }
        if icon(260, 600, 30) {
            let v = 120 + (y - 600) * 3 + n;
            return Some(rgb(v, v, v + 10));
        }
        for (k, ink) in [[0, 0, 0], [29, 155, 240], [200, 40, 40]]
            .iter()
            .enumerate()
        {
            let (gx, gy) = (400 + 80 * k as i32, 600);
            let bar = |x0: i32, y0: i32, w: i32, h: i32, pad: i32| {
                (x0 - pad..x0 + w + pad).contains(&x) && (y0 - pad..y0 + h + pad).contains(&y)
            };
            let glyph = |pad| {
                bar(gx, gy, 12, 50, pad)
                    || bar(gx + 36, gy, 12, 50, pad)
                    || bar(gx, gy + 19, 48, 12, pad)
            };
            if glyph(0) {
                return Some(rgb(ink[0] + n, ink[1] + n, ink[2] + n));
            }
            if glyph(1) {
                let m = |c: i32| (c + 255) / 2 + n;
                return Some(rgb(m(ink[0]), m(ink[1]), m(ink[2])));
            }
        }
        if (700..760).contains(&y) && y % 12 < 3 && (100..800).contains(&x) && x % 4 != 0 {
            return Some(rgb(40 + n, 40 + n, 40 + n));
        }
        None
    });
    let mask = fixed_region(&img);
    let at = |x: usize, y: usize| {
        let (x, y) = framed(side, x, y);
        mask.closed[y * side as usize + x]
    };
    for (name, x, y) in [
        ("blue icon", 110, 610),
        ("red disc", 160, 610),
        ("noisy green icon", 212, 612),
        ("grey gradient icon", 275, 615),
        ("black glyph", 406, 625),
        ("blue glyph", 486, 625),
        ("red glyph", 566, 625),
        ("noisy text", 101, 701),
    ] {
        assert_eq!(at(x, y), 1, "{side}: {name} is ink");
    }
}

/// A `side` x `5 side / 6` white page: 3 px text lines at the top, and a
/// `fill` block (40..360 x 200..260) with text lines of its own.
fn block_page(side: u32, fill: [i32; 3]) -> Img {
    image(side, side * 5 / 6, |x, y| {
        let line = |x0, x1| y % 12 < 3 && (x0..x1).contains(&x) && x % 4 != 0;
        if y < 40 && line(10, side - 10) || (204..256).contains(&y) && line(60, 340) {
            return rgb(0, 0, 0);
        }
        if (40..360).contains(&x) && (200..260).contains(&y) {
            return rgb(fill[0], fill[1], fill[2]);
        }
        rgb(255, 255, 255)
    })
}

/// Output luminance at (x, y) of a `block_page` run.
fn lum_block(r: &Run, side: u32, x: usize, y: usize) -> f64 {
    let c = |k: usize| DECODE[r.rgba[4 * (y * side as usize + x) + k] as usize] as f64;
    luminance(c(0), c(1), c(2))
}

#[track_caller]
fn assert_text_readable_on_block(side: u32, fill: [i32; 3]) {
    let r = process(
        &block_page(side, fill),
        &x_lights_out(),
        Transform::TextInvert,
        0.3,
    );
    assert!(text_zone(&r), "{side}: the page is found");
    let lum = |x, y| lum_block(&r, side, x, y);
    let (page_text, block, block_text) = (lum(14, 1), lum(50, 230), lum(62, 205));
    let contrast = (block.max(block_text) + 0.05) / (block.min(block_text) + 0.05);
    assert!(
        contrast >= 3.0,
        "{side} {fill:?}: text {block_text} on block {block}, contrast {contrast}"
    );
    assert!(
        block <= page_text,
        "{side} {fill:?}: block {block} brighter than the text level {page_text}"
    );
}

/// textInvert treats a pale yellow highlight as tinted paper: it turns dark
/// and the black text on it stays readable
#[test]
fn text_invert_keeps_text_readable_on_a_pale_yellow_highlight() {
    for side in SIDES {
        assert_text_readable_on_block(side, [0xff, 0xf3, 0xa0]);
        assert_text_readable_on_block(side, [0xff, 0xff, 0x00]);
    }
}

/// textInvert treats a pale blue callout as tinted paper
#[test]
fn text_invert_keeps_text_readable_on_a_pale_blue_callout() {
    assert_text_readable_on_block(400, [0xdb, 0xea, 0xfe]);
    assert_text_readable_on_block(400, [0xb3, 0xd4, 0xfc]);
}

/// textInvert treats a pale blue callout as tinted paper above `MASK_SIDE`
#[test]
fn text_invert_keeps_text_readable_on_a_pale_blue_callout_above_mask_side() {
    for side in [600, 1000] {
        assert_text_readable_on_block(side, [0xdb, 0xea, 0xfe]);
        assert_text_readable_on_block(side, [0xb3, 0xd4, 0xfc]);
    }
}

/// textInvert keeps coloured text, a coloured mark and a pale block without
/// text on plain paper as before tinted paper (decision 40)
#[test]
fn text_invert_keeps_coloured_marks_without_text_on_them() {
    for side in SIDES {
        coloured_marks(side);
    }
}

fn coloured_marks(side: u32) {
    let img = image(side, 400, |x, y| {
        let line = |x0, x1| y % 12 < 3 && (x0..x1).contains(&x) && x % 4 != 0;
        if y < 40 && line(10, side - 10) {
            return rgb(0, 0, 0);
        }
        if (200..240).contains(&y) && line(60, 340) {
            return rgb(0, 102, 204);
        }
        if (60..72).contains(&x) && (300..312).contains(&y) {
            return rgb(220, 38, 38);
        }
        if (100..300).contains(&x) && (300..340).contains(&y) {
            return rgb(0xff, 0xf3, 0xa0);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "{side}: the page is found");
    let px = |x: usize, y: usize| {
        let i = 4 * (y * side as usize + x);
        [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2]].map(i32::from)
    };
    for (name, x, y, before) in [
        ("link", 62, 205, LINK_BEFORE),
        ("red mark", 66, 306, RED_BEFORE),
        ("pale block", 200, 320, PALE_BEFORE),
    ] {
        let got = px(x, y);
        assert!(
            (0..3).all(|c| (got[c] - before[c]).abs() <= 2),
            "{side} {name}: {got:?}, before tinted paper {before:?}"
        );
    }
    let [link, red, pale] = [px(62, 205), px(66, 306), px(200, 320)];
    assert!(
        link[2] > link[0] + 40,
        "{side}: the link stays blue: {link:?}"
    );
    assert!(red[0] > 3 * red[1], "{side}: the mark stays red: {red:?}");
    assert!(
        pale[0] > pale[2] + 40,
        "{side}: the block stays yellow: {pale:?}"
    );
}

const LINK_BEFORE: [i32; 3] = [0, 75, 153];
const RED_BEFORE: [i32; 3] = [153, 24, 24];
const PALE_BEFORE: [i32; 3] = [153, 142, 67];

/// textInvert gives a page the same treatment at any size: a light grey
/// photo on the paper, joined to it at the top by a fade a fixed share of
/// the height tall, gets the same treatment at 400 and at 1600 px (the
/// paper fill compares neighbours per pixel, and a 4x taller fade has 4x
/// smaller steps)
#[test]
fn text_invert_treats_a_page_the_same_at_any_size() {
    let scene = |w: u32, h: u32| {
        let mut seed = Lcg(11);
        image(w, h, move |x, y| {
            let (u, v) = (x as f64 / w as f64, y as f64 / h as f64);
            let text = (0.05..0.25).contains(&v)
                && (v * 20.0).fract() < 0.3
                && (0.05..0.95).contains(&u)
                && (u * 50.0).fract() < 0.6;
            if text {
                return rgb(0, 0, 0);
            }
            if v < 0.3 || v > 0.95 || !(0.1..0.9).contains(&u) {
                return rgb(255, 255, 255);
            }
            let t = ((v - 0.3) / 0.005).min(1.0);
            let g = (255.0 - 35.0 * t) as i32 + (seed.next() % 3) as i32;
            rgb(g, g, g)
        })
    };
    let photo_level = |w: u32, h: u32| {
        let img = scene(w, h);
        let mut s = Scratch::new();
        let mut job = midnight_dimsum::Job::new(img.rgba(), &x_lights_out(), &mut s);
        let is_page = job.analyse().is_page;
        let mut out = vec![0u8; img.data.len()];
        job.dim(Transform::TextInvert, &mut out).expect("dim");
        let (w, h) = (w as usize, h as usize);
        let px: Vec<f64> = (h * 6 / 10..h * 9 / 10)
            .flat_map(|y| (w / 4..w * 3 / 4).map(move |x| y * w + x))
            .map(|i| out[i * 4 + 1] as f64)
            .collect();
        (is_page, px.iter().sum::<f64>() / px.len() as f64)
    };
    let (small_page, small) = photo_level(400, 300);
    let (large_page, large) = photo_level(1600, 1200);
    assert!(small_page, "the white top with text is a page");
    assert_eq!(large_page, small_page, "page decision at 1600 px");
    close(large, small, 6.0, "photo level at 1600 px vs 400 px");
}

/// textInvert inverts only paper of one colour: a pastel photo (pale blue
/// sky beside a pale pink wall, both light and nearly neutral) with a few
/// grey marks is dimmed, while cream paper with the same marks is a page
#[test]
fn text_invert_inverts_paper_of_one_colour_only() {
    let marks = |x: u32, y: u32| (40..44).contains(&(y % 50)) && (20..180).contains(&x);
    let pastel = image(200, 150, |x, y| match () {
        _ if marks(x, y) => rgb(90, 90, 90),
        _ if x < 100 => rgb(200, 225, 240),
        _ => rgb(243, 212, 210),
    });
    let cream = image(200, 150, |x, y| {
        if marks(x, y) {
            rgb(90, 90, 90)
        } else {
            rgb(245, 236, 215)
        }
    });
    let is_page = |img: &Img| {
        let mut s = Scratch::new();
        midnight_dimsum::Job::new(img.rgba(), &x_lights_out(), &mut s)
            .analyse()
            .is_page
    };
    assert!(is_page(&cream), "cream paper of one colour is a page");
    assert!(!is_page(&pastel), "a sky beside a wall is not paper");
    let r = process(&pastel, &x_lights_out(), Transform::TextInvert, 0.3);
    let sky = r.rgba[(20 * 200 + 50) * 4 + 2];
    assert!(sky > 100, "the sky is dimmed, not inverted: blue {sky}");
}

/// textInvert leaves no dark tinted rim on a pale photo: at the photo's
/// edge, a sky-blue pixel (chroma about 0.03) is photo, not paper mixed with
/// ink, so it is dimmed like the photo next to it rather than inverted
#[test]
fn text_invert_leaves_no_dark_rim_on_a_pale_tinted_photo() {
    let mut seed = Lcg(9);
    let img = image(200, 150, |x, y| {
        if (5..30).contains(&y) && y % 8 < 3 && (10..190).contains(&x) && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (40..160).contains(&x) && (50..140).contains(&y) {
            let v = (seed.next() % 7) as i32;
            return rgb(200 + v, 225 + v, 240);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(
        matches!(
            r.outcome.note,
            Some(Note::TextInvert {
                text_zone: Some(_),
                ..
            })
        ),
        "the white page with text is a page"
    );
    let green = |x: usize, y: usize| r.rgba[(y * 200 + x) * 4 + 1] as i32;
    for y in (60..130).step_by(10) {
        let inside = green(50, y);
        for x in [40, 41, 158, 159] {
            let edge = green(x, y);
            assert!(
                edge >= inside - 12,
                "edge {edge} vs photo {inside} at x={x} y={y}"
            );
        }
    }
}

/// textInvert keeps a clean outline on a pale tinted photo whose edge is
/// anti-aliased: half paper and half sky, the edge row is near-neutral
/// (chroma about 0.01), yet it belongs to the tinted photo, so it is dimmed
/// like the sky below it and no black notch bites into the sky (the avatar
/// of hn-50648050)
#[test]
fn text_invert_dims_the_anti_aliased_edge_of_a_pale_sky() {
    let mut seed = Lcg(9);
    let img = image(200, 150, |x, y| {
        if (5..30).contains(&y) && y % 8 < 3 && (10..190).contains(&x) && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (40..160).contains(&x) && (50..140).contains(&y) {
            let v = (seed.next() % 5) as i32;
            let sky = [205 + v, 220 + v, 228 + v];
            return if y == 50 {
                rgb((255 + sky[0]) / 2, (255 + sky[1]) / 2, (255 + sky[2]) / 2)
            } else {
                rgb(sky[0], sky[1], sky[2])
            };
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(
        matches!(
            r.outcome.note,
            Some(Note::TextInvert {
                text_zone: Some(_),
                ..
            })
        ),
        "the white page with text is a page"
    );
    let green = |x: usize, y: usize| r.rgba[(y * 200 + x) * 4 + 1] as i32;
    for x in (45..155).step_by(5) {
        let inside = green(x, 60);
        for y in [50, 51] {
            let edge = green(x, y);
            assert!(
                edge >= inside - 12,
                "edge {edge} vs sky {inside} at x={x} y={y}"
            );
        }
    }
}

/// textInvert gives a thin pale line one treatment along its length: a
/// grey line drawn on the page from the edge of a pale tinted photo is not
/// that photo mixed with paper, so its end next to the photo is inverted
/// like the rest (the ground line of dataisbeautiful-1y5iuot)
#[test]
fn text_invert_keeps_a_pale_line_touching_a_tinted_photo_in_one_piece() {
    let mut seed = Lcg(9);
    let img = image(200, 150, |x, y| {
        if (5..30).contains(&y) && y % 8 < 3 && (10..190).contains(&x) && x % 4 != 0 {
            return rgb(0, 0, 0);
        }
        if (40..120).contains(&x) && (50..140).contains(&y) {
            let v = (seed.next() % 5) as i32;
            return rgb(205 + v, 220 + v, 228 + v);
        }
        if (120..190).contains(&x) && (80..82).contains(&y) {
            return rgb(215, 215, 215);
        }
        rgb(255, 255, 255)
    });
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(
        matches!(
            r.outcome.note,
            Some(Note::TextInvert {
                text_zone: Some(_),
                ..
            })
        ),
        "the white page with text is a page"
    );
    let green = |x: usize, y: usize| r.rgba[(y * 200 + x) * 4 + 1] as i32;
    let far = green(160, 80);
    for x in 120..188 {
        for y in [80, 81] {
            let line = green(x, y);
            assert!(
                (line - far).abs() <= 12,
                "line {line} vs its far end {far} at x={x} y={y}"
            );
        }
    }
}

/// A flat colour mark (a map's legend bar) is no evidence of a page: white
/// around a photo with only such a bar is dimmed with the photo, while the
/// same image with a line of text is a page
#[test]
fn text_invert_needs_more_than_a_flat_colour_mark_to_find_a_page() {
    let scene = |text: bool| {
        let mut seed = Lcg(4);
        image(200, 150, move |x, y| {
            if text && (6..9).contains(&y) && (20..180).contains(&x) && x % 4 != 0 {
                return rgb(0, 0, 0);
            }
            if (130..140).contains(&y) && (40..160).contains(&x) {
                return rgb(30, 60, 140);
            }
            if (20..180).contains(&x) && (20..115).contains(&y) {
                let v = 60 + (seed.next() % 60) as i32;
                return rgb(v + 30, v, v - 20);
            }
            rgb(255, 255, 255)
        })
    };
    let is_page = |img: &Img| {
        let mut s = Scratch::new();
        midnight_dimsum::Job::new(img.rgba(), &x_lights_out(), &mut s)
            .analyse()
            .is_page
    };
    assert!(is_page(&scene(true)), "white with text and a bar is a page");
    assert!(!is_page(&scene(false)), "a bar alone does not make a page");
}

/// Output sRGB and luminance at (x, y) of a run on an image `w` px wide.
fn out_px(r: &Run, w: u32, x: usize, y: usize) -> ([i32; 3], f64) {
    let i = 4 * (y * w as usize + x);
    let px = [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2]];
    let c = |k: usize| DECODE[px[k] as usize] as f64;
    (px.map(i32::from), luminance(c(0), c(1), c(2)))
}

/// A `side` x 400 white page with 3 px text lines at the top and a
/// `#fff3a0` block (40..360 x 200..260) carrying `strokes` in 3 px lines;
/// `extra` draws over the paper.
fn badge_page(side: u32, strokes: [i32; 3], extra: impl Fn(u32, u32) -> Option<Px>) -> Img {
    image(side, 400, |x, y| {
        let line = |x0, x1| y % 12 < 3 && (x0..x1).contains(&x) && x % 4 != 0;
        if y < 40 && line(10, side - 10) {
            return rgb(0, 0, 0);
        }
        if (40..360).contains(&x) && (200..260).contains(&y) {
            if (204..256).contains(&y) && line(60, 340) {
                return rgb(strokes[0], strokes[1], strokes[2]);
            }
            return rgb(0xff, 0xf3, 0xa0);
        }
        extra(x, y).unwrap_or(rgb(255, 255, 255))
    })
}

/// A thin light orange arc (2 px, radius 30, a quarter turn) leaving the
/// right edge of a `badge_page` block.
fn arc(x: u32, y: u32) -> Option<Px> {
    let r = (x as f64 + 0.5 - 360.0).hypot(y as f64 + 0.5 - 230.0);
    (x >= 360 && y < 230 && (r - 30.0).abs() < 1.0).then_some(rgb(253, 174, 97))
}

#[track_caller]
fn assert_thin_arc_keeps_its_colour(side: u32) {
    let run = |strokes| {
        let img = badge_page(side, strokes, arc);
        process(&img, &x_lights_out(), Transform::TextInvert, 0.3)
    };
    let (text, bare) = (run([0, 0, 0]), run([0xff, 0xf3, 0xa0]));
    let (_, block) = out_px(&text, side, 50, 230);
    for (x, y) in [(389, 229), (381, 208)] {
        let ((got, lum), (before, _)) = (out_px(&text, side, x, y), out_px(&bare, side, x, y));
        assert!(
            block < 0.5 * lum,
            "{side}: block {block} turns darker than the arc {lum}"
        );
        assert!(
            (0..3).all(|c| (got[c] - before[c]).abs() <= 2),
            "{side}: arc at ({x}, {y}) {got:?}, without text on the block {before:?}"
        );
        assert!(
            got[0] > got[2] + 60,
            "{side}: the arc stays orange: {got:?}"
        );
    }
}

/// textInvert tints only the thick part of a block that carries text: a thin
/// arc of the same hole keeps its colour (decision 40, rejected: tinting the
/// whole hole turned thin arcs dark)
#[test]
fn text_invert_keeps_a_thin_arc_on_a_tinted_block_coloured() {
    assert_thin_arc_keeps_its_colour(400);
}

/// The same above `MASK_SIDE`
#[test]
fn text_invert_keeps_a_thin_arc_on_a_tinted_block_coloured_above_mask_side() {
    for side in [600, 1000] {
        assert_thin_arc_keeps_its_colour(side);
    }
}

#[track_caller]
fn assert_logo_keeps_its_colour(side: u32) {
    let img = badge_page(side, [20, 40, 140], |_, _| None);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    assert!(text_zone(&r), "{side}: the page is found");
    let ((badge, _), (stroke, _)) = (out_px(&r, side, 50, 230), out_px(&r, side, 62, 205));
    assert!(
        (0..3).all(|c| (badge[c] - PALE_BEFORE[c]).abs() <= 2),
        "{side}: badge {badge:?}, before tinted paper {PALE_BEFORE:?}"
    );
    assert!(
        stroke[2] > stroke[0] + 60,
        "{side}: the lettering stays blue: {stroke:?}"
    );
}

/// textInvert does not count dark coloured strokes as text: a pale logo badge
/// with dark blue lettering keeps its colour (decision 40, rejected: counting
/// dark coloured strokes made logos lose their colour)
#[test]
fn text_invert_keeps_a_logo_with_dark_coloured_lettering_coloured() {
    assert_logo_keeps_its_colour(400);
}

/// The same above `MASK_SIDE`
#[test]
fn text_invert_keeps_a_logo_with_dark_coloured_lettering_coloured_above_mask_side() {
    for side in [600, 1000] {
        assert_logo_keeps_its_colour(side);
    }
}

/// textInvert keeps pastel chart bars and yellow marks without text on them
/// near the text level with their hue (decision 40, rejected: a per-pixel
/// lightness rule inverted them like paper)
#[test]
fn text_invert_keeps_pastel_bars_and_yellow_marks_coloured() {
    let bars = [[0xb2, 0xdf, 0x8a], [0xfb, 0x9a, 0x99], [0xfd, 0xbf, 0x6f]];
    for side in SIDES {
        let img = image(side, 400, |x, y| {
            let line = |x0, x1| y % 12 < 3 && (x0..x1).contains(&x) && x % 4 != 0;
            if y < 40 && line(10, side - 10) {
                return rgb(0, 0, 0);
            }
            let k = (x as usize).wrapping_sub(40) / 60;
            if k < bars.len() && (x - 40) % 60 < 30 && (320 - 40 * k as u32..380).contains(&y) {
                let [r, g, b] = bars[k];
                return rgb(r, g, b);
            }
            if (100..112).contains(&y) && ((300..312).contains(&x) || (330..342).contains(&x)) {
                return rgb(0xff, 0xd7, 0x00);
            }
            rgb(255, 255, 255)
        });
        let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
        assert!(text_zone(&r), "{side}: the page is found");
        let (_, text) = out_px(&r, side, 14, 1);
        let marks = [(55, 370, 1), (115, 370, 0), (175, 370, 0), (305, 105, 0)];
        for (x, y, top) in marks {
            let (got, lum) = out_px(&r, side, x, y);
            assert!(
                lum > 0.4 * text,
                "{side}: mark at ({x}, {y}) {got:?} luminance {lum}, text {text}"
            );
            assert!(
                (0..3).all(|c| got[top] >= got[c]) && got[top] > got.iter().min().unwrap() + 40,
                "{side}: mark at ({x}, {y}) keeps its hue: {got:?}"
            );
        }
    }
}

/// textInvert dims a grey high-contrast photo of about 5 % of the page
/// (above `small_hole`) instead of turning it into a negative (docs/20)
#[test]
fn text_invert_dims_a_large_grey_photo() {
    for side in SIDES {
        large_grey_photo(side, false);
    }
}

/// textInvert dims the same photo crossed by thin dark lines (hair, cables,
/// branches): the lines are dimmed with the photo, not inverted as text
#[test]
fn text_invert_dims_thin_dark_lines_in_a_grey_photo() {
    for side in SIDES {
        large_grey_photo(side, true);
    }
}

fn large_grey_photo(side: u32, lines: bool) {
    let mut seed = Lcg(19);
    let mut noise = move || (seed.next() % 41) as f64 - 20.0;
    let img = text_page(side, |x, y| {
        if !(500..716).contains(&x) || !(300..516).contains(&y) {
            return None;
        }
        let (u, v) = ((x - 500) as f64, (y - 300) as f64);
        if lines && ((u + 2.0 * v) % 37.0 < 1.5 || (3.0 * u - v + 400.0) % 53.0 < 1.5) {
            let d = (25.0 + noise() / 2.0) as i32;
            return Some(rgb(d, d, d));
        }
        let s = (u / 7.0).sin() * (v / 11.0).sin();
        let light = 40.0 * (u + v) / 432.0 - 20.0 + 25.0 * (u / 2.3).sin() * (v / 3.1).cos();
        let g = (105.0 + 75.0 * (20.0 * s).tanh() + light + noise()) as i32;
        Some(rgb(g, g, g))
    });
    let mask = fixed_region(&img);
    let r = process(&img, &x_lights_out(), Transform::TextInvert, 0.3);
    let w = side as usize;
    assert!(text_zone(&r), "{side}: the page is found");
    let text = &r.rgba[(13 * w + 13) * 4..][..3];
    assert!(text[1] > 120, "{side}: text turns light: {text:?}");
    let ((x0, y0), (x1, y1)) = (framed(side, 502, 302), framed(side, 714, 514));
    let inverted = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| y * w + x))
        .filter(|&i| mask.closed[i] != 0)
        .count();
    assert_eq!(inverted, 0, "{side}: no photo pixel is page");
    if !lines {
        let ((lx, ly), (dx, dy)) = (framed(side, 511, 317), framed(side, 533, 317));
        let (light, dark) = (lum_at(&r, w, lx, ly), lum_at(&r, w, dx, dy));
        assert!(
            light > 2.0 * dark,
            "{side}: light {light} stays lighter than dark {dark}"
        );
    }
}

/// textInvert keeps black text readable on a vivid yellow box (docs/22)
#[test]
fn text_invert_keeps_text_readable_on_vivid_yellow() {
    for side in SIDES {
        assert_text_readable_on_block(side, [0xff, 0xd4, 0x00]);
    }
}

/// textInvert keeps text joined to a grey textured blob as ink: dark text
/// lines on the paper that touch the blob are not dimmed with it (decision
/// 39, rejected: the texture rule for large holes lost such letters)
#[test]
fn text_invert_keeps_text_touching_a_textured_blob_as_ink() {
    for side in SIDES {
        let mut seed = Lcg(23);
        let mut noise = move || (seed.next() % 41) as f64 - 20.0;
        let img = text_page(side, |x, y| {
            let line = (520..592).contains(&y) && y % 12 < 6 && (440..780).contains(&x);
            if line || ((600..606).contains(&x) && (500..592).contains(&y)) {
                return Some(rgb(0, 0, 0));
            }
            if !(500..716).contains(&x) || !(300..516).contains(&y) {
                return None;
            }
            let (u, v) = ((x - 500) as f64, (y - 300) as f64);
            let s = (u / 7.0).sin() * (v / 11.0).sin();
            let light = 40.0 * (u + v) / 432.0 - 20.0 + 25.0 * (u / 2.3).sin() * (v / 3.1).cos();
            let g = (105.0 + 75.0 * (20.0 * s).tanh() + light + noise()) as i32;
            Some(rgb(g, g, g))
        });
        let mask = fixed_region(&img);
        let w = side as usize;
        for (x, y) in [(457, 530), (761, 554), (603, 586)] {
            let (x, y) = framed(side, x, y);
            assert_eq!(
                mask.closed[y * w + x],
                1,
                "{side}: text at ({x}, {y}) is ink"
            );
        }
    }
}

/// textInvert keeps a gold block with navy lettering coloured: where navy
/// meets gold, the anti-aliased mix is near grey, but it is no grey ink and
/// does not make the block tinted paper (docs/23, the WB shield)
#[test]
fn text_invert_keeps_navy_lettering_on_a_gold_block_coloured() {
    let run = |letters: bool| {
        let img = image(400, 400, |x, y| {
            let line = |x0, x1| y % 12 < 3 && (x0..x1).contains(&x) && x % 4 != 0;
            if y < 40 && line(10, 390) {
                return rgb(0, 0, 0);
            }
            if (40..360).contains(&x) && (200..260).contains(&y) {
                if letters && (204..256).contains(&y) && y % 8 == 4 && (60..340).contains(&x) {
                    return match x % 4 {
                        0 => rgb(230, 170, 30),
                        2 => rgb(20, 30, 110),
                        _ => rgb(125, 100, 70),
                    };
                }
                return rgb(230, 170, 30);
            }
            rgb(255, 255, 255)
        });
        process(&img, &x_lights_out(), Transform::TextInvert, 0.3)
    };
    let (lettered, bare) = (run(true), run(false));
    assert!(text_zone(&lettered), "the page is found");
    let ((got, _), (before, _)) = (out_px(&lettered, 400, 50, 230), out_px(&bare, 400, 50, 230));
    assert!(
        (0..3).all(|c| (got[c] - before[c]).abs() <= 2),
        "block {got:?}, without lettering {before:?}"
    );
}
