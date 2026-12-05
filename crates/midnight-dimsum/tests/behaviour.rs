//! Behaviour tests on small synthetic images. Port of the JS
//! `test/core.test.mjs`: same inputs, same thresholds.

use midnight_dimsum::analyze::{chromium_decision, chromium_features};
use midnight_dimsum::color::{
    DECODE, encode8, linear_to_oklab, luminance, oklab_to_linear, toe, toe_inv,
};
use midnight_dimsum::context::Context;
use midnight_dimsum::image::{Planes, decode};
use midnight_dimsum::mask::{Lab, MaskOptions, Region, lab_planes, page_region};
use midnight_dimsum::transforms::{self, Curve, RollOpts};
use midnight_dimsum::{Metrics, Note, Outcome, Rgb8, Rgba, Scratch, Settings, Transform};

#[track_caller]
fn close(a: f64, b: f64, eps: f64, msg: &str) {
    assert!((a - b).abs() <= eps, "{msg} {a} vs {b} (eps {eps})");
}

/// A pixel: `[r, g, b, a]` in 0..255, clamped like a `Uint8ClampedArray`.
type Px = [i32; 4];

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
        bg: Rgb8(bg),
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
    let outcome = job.process(t, &mut rgba).expect("process");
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
        job.process(Transform::TextInvert, &mut out)
            .expect("process");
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
