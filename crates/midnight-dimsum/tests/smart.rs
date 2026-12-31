//! The `v006` transform (smart invert) on synthetic images, through the
//! public API.

use midnight_dimsum::color::{DECODE, linear_to_oklab, luminance, oklab_to_linear, toe};
use midnight_dimsum::context::Context;
use midnight_dimsum::smart::{InvertParams, invert_pixel};
use midnight_dimsum::{Job, Note, Rgb8, Rgba, Scratch, Settings, Transform};

struct Img {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Img {
    fn new(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Img {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend(f(x, y));
                data.push(255);
            }
        }
        Img { w, h, data }
    }

    /// At most `side` on the long side, each pixel the mean of what it covers.
    fn shrunk(&self, side: u32) -> Img {
        let scale = side.min(self.h) as f64 / self.h as f64;
        let spans = |len: u32| -> Vec<Vec<(u32, f64)>> {
            let small = (len as f64 * scale).round();
            let step = len as f64 / small;
            let span = |k: u32| {
                let (a, b) = (k as f64 * step, (k + 1) as f64 * step);
                let cover = |x: u32| (b.min(x as f64 + 1.0) - a.max(x as f64)) / step;
                (a as u32..len.min(b.ceil() as u32))
                    .map(|x| (x, cover(x)))
                    .collect()
            };
            (0..small as u32).map(span).collect()
        };
        let (columns, rows) = (spans(self.w), spans(self.h));
        Img::new(columns.len() as u32, rows.len() as u32, |x, y| {
            let mut sum = [0.0; 3];
            for &(yy, b) in &rows[y as usize] {
                for &(xx, a) in &columns[x as usize] {
                    let v = self.at(xx, yy);
                    (0..3).for_each(|q| sum[q] += a * b * v[q] as f64);
                }
            }
            sum.map(|v| v.round() as u8)
        })
    }

    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }

    fn linear(&self, x: u32, y: u32) -> [f64; 3] {
        self.at(x, y).map(|c| DECODE[c as usize] as f64)
    }

    fn lum(&self, x: u32, y: u32) -> f64 {
        let [r, g, b] = self.linear(x, y);
        luminance(r, g, b)
    }

    fn run(&self) -> (Img, f64) {
        self.run_as(Transform::V006)
    }

    fn run_as(&self, t: Transform) -> (Img, f64) {
        let mut scratch = Scratch::new();
        let img = Rgba::new(self.w, self.h, &self.data).expect("valid image");
        let mut job = Job::new(img, &Settings::default(), &mut scratch);
        let mut out = vec![0u8; self.data.len()];
        let outcome = job.dim(t, &mut out).expect("dim");
        let Some(Note::Smart { inverted, .. }) = outcome.note else {
            panic!("note {:?}", outcome.note);
        };
        let img = Img {
            w: self.w,
            h: self.h,
            data: out,
        };
        (img, inverted)
    }

    fn pixels(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        (0..self.h).flat_map(move |y| (0..self.w).map(move |x| (x, y)))
    }
}

const PAPER: [u8; 3] = [255, 255, 255];
const INK: [u8; 3] = [20, 20, 20];

/// Lines of "words" (bars 2 px tall) every 12 px inside `x0..x1`, `y0..y1`.
fn is_text(x: u32, y: u32, x0: u32, x1: u32, y0: u32, y1: u32) -> bool {
    let inside = x >= x0 + 8 && x + 8 < x1 && y >= y0 + 8 && y + 8 < y1;
    inside && (y - y0) % 12 < 2 && (x * 7 / 5 + y) % 37 < 30
}

fn page(w: u32, h: u32) -> Img {
    Img::new(w, h, |x, y| {
        if is_text(x, y, 0, w, 0, h) {
            INK
        } else {
            PAPER
        }
    })
}

/// A deterministic pseudo-random byte stream.
fn noise(seed: u32) -> impl FnMut() -> u8 {
    let mut s = seed;
    move || {
        s = s.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        (s >> 16) as u8
    }
}

/// Smooth gradients with texture on top: a stand-in for a photo.
fn photo(w: u32, h: u32, seed: u32) -> Vec<[u8; 3]> {
    let mut rand = noise(seed);
    (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as f64 / w as f64, (i / w) as f64 / h as f64);
            let base = [60.0 + 180.0 * x, 90.0 + 120.0 * y, 200.0 - 120.0 * x * y];
            let t = rand() as f64 / 255.0 - 0.5;
            base.map(|c| (c + 70.0 * t).clamp(0.0, 255.0) as u8)
        })
        .collect()
}

/// Mean output luminance per tenth of the pixels sorted by input luminance.
fn tenths(pairs: &mut [(f64, f64)]) -> Vec<f64> {
    pairs.sort_by(|p, q| p.0.total_cmp(&q.0));
    pairs
        .chunks(pairs.len().div_ceil(10))
        .map(|c| c.iter().map(|p| p.1).sum::<f64>() / c.len() as f64)
        .collect()
}

/// Dimmed, not inverted: never brighter, and the light/dark order is kept.
fn assert_dimmed(input: &Img, out: &Img, region: impl Fn(u32, u32) -> bool) {
    let mut pairs = Vec::new();
    for (x, y) in input.pixels().filter(|&(x, y)| region(x, y)) {
        let (a, b) = (input.lum(x, y), out.lum(x, y));
        assert!(b <= a + 1e-3, "({x}, {y}) brighter: {a} -> {b}");
        pairs.push((a, b));
    }
    let t = tenths(&mut pairs);
    for k in 1..t.len() {
        assert!(t[k] > t[k - 1], "order lost at tenth {k}: {t:?}");
    }
}

fn text_pixel(img: &Img, ink: [u8; 3]) -> (u32, u32) {
    img.pixels()
        .find(|&(x, y)| {
            x + 1 < img.w
                && y + 1 < img.h
                && img.at(x, y) == ink
                && img.at(x + 1, y) == ink
                && img.at(x, y + 1) == ink
        })
        .expect("a text pixel")
}

#[test]
fn black_text_on_white_inverts() {
    let img = page(240, 160);
    let (tx, ty) = text_pixel(&img, INK);
    let (out, inverted) = img.run();
    assert!(inverted > 0.9, "inverted share {inverted}");
    let (paper, text) = (out.lum(120, 3), out.lum(tx, ty));
    assert!(paper < 0.01, "paper {:?}", out.at(120, 3));
    assert!(text > 5.0 * paper + 0.05, "text {:?}", out.at(tx, ty));
}

#[test]
fn a_photo_is_only_dimmed() {
    let px = photo(240, 180, 7);
    let img = Img::new(240, 180, |x, y| px[(y * 240 + x) as usize]);
    let (out, inverted) = img.run();
    assert_eq!(inverted, 0.0);
    assert_dimmed(&img, &out, |_, _| true);
}

#[test]
fn a_page_with_a_photo_inverts_the_page_only() {
    let (w, h) = (320, 240);
    let rect = (100, 220, 70, 170);
    let inside = move |x: u32, y: u32| x >= rect.0 && x < rect.1 && y >= rect.2 && y < rect.3;
    let px = photo(rect.1 - rect.0, rect.3 - rect.2, 11);
    let img = Img::new(w, h, |x, y| {
        if inside(x, y) {
            px[((y - rect.2) * (rect.1 - rect.0) + x - rect.0) as usize]
        } else if is_text(x, y, 0, w, 0, h) && !inside(x, y) {
            INK
        } else {
            PAPER
        }
    });
    let (out, inverted) = img.run();
    assert!(inverted > 0.5, "inverted share {inverted}");
    assert!(out.lum(w / 2, 3) < 0.01, "paper {:?}", out.at(w / 2, 3));
    let core =
        |x: u32, y: u32| x >= rect.0 + 2 && x + 2 < rect.1 && y >= rect.2 + 2 && y + 2 < rect.3;
    assert_dimmed(&img, &out, core);
}

#[test]
fn text_on_gradient_paper_inverts() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        if is_text(x, y, 0, w, 0, h) {
            INK
        } else {
            let v = (255 - 40 * y / h) as u8;
            [v, v, (v as u32 * 97 / 100) as u8]
        }
    });
    let (tx, ty) = text_pixel(&img, INK);
    let (out, inverted) = img.run();
    assert!(inverted > 0.9, "inverted share {inverted}");
    for y in [2, h / 2, h - 3] {
        assert!(out.lum(3, y) < 0.02, "paper at y {y}: {:?}", out.at(3, y));
    }
    assert!(out.lum(tx, ty) > 0.1, "text {:?}", out.at(tx, ty));
}

#[test]
fn noise_never_inverts() {
    let mut rand = noise(99);
    let full: Vec<[u8; 3]> = (0..200 * 150).map(|_| [rand(), rand(), rand()]).collect();
    let mut rand = noise(5);
    let faint: Vec<[u8; 3]> = (0..200 * 150)
        .map(|_| {
            let v = 210 + rand() / 6;
            [v, v, v]
        })
        .collect();
    let mut rand = noise(42);
    let speckle: Vec<[u8; 3]> = (0..200 * 150)
        .map(|_| if rand() < 40 { INK } else { PAPER })
        .collect();
    for (name, px) in [("full", full), ("faint", faint), ("speckle", speckle)] {
        let img = Img::new(200, 150, |x, y| px[(y * 200 + x) as usize]);
        let (_, inverted) = img.run();
        assert_eq!(inverted, 0.0, "{name}");
    }
}

#[test]
fn the_same_decision_at_1x_and_2x() {
    let text = page(300, 200);
    let px = photo(300, 200, 3);
    let pic = Img::new(300, 200, |x, y| px[(y * 300 + x) as usize]);
    for (name, small) in [("page", text), ("photo", pic)] {
        let large = Img::new(600, 400, |x, y| small.at(x / 2, y / 2));
        let (_, a) = small.run();
        let (_, b) = large.run();
        assert!((a - b).abs() < 0.05, "{name}: 1x {a} vs 2x {b}");
    }
}

#[test]
fn no_surface_gets_two_treatments() {
    let (w, h) = (300, 240);
    let blue = [200, 225, 250];
    let grey = [235, 235, 235];
    let card = |x: u32, y: u32| (40..160).contains(&x) && (40..200).contains(&y);
    let bar = |x: u32, y: u32| (190..280).contains(&x) && (20..220).contains(&y);
    let img = Img::new(w, h, |x, y| {
        if card(x, y) {
            if is_text(x, y, 40, 160, 40, 200) {
                INK
            } else {
                blue
            }
        } else if bar(x, y) {
            if is_text(x, y, 190, 280, 20, 220) {
                INK
            } else {
                grey
            }
        } else if is_text(x, y, 0, w, 0, h) && x < 30 {
            INK
        } else {
            PAPER
        }
    });
    let (out, inverted) = img.run();
    assert!(inverted > 0.5, "inverted share {inverted}");
    let far_from_others = |x: u32, y: u32| {
        let c = img.at(x, y);
        (x.saturating_sub(3)..(x + 4).min(w))
            .all(|xx| (y.saturating_sub(3)..(y + 4).min(h)).all(|yy| img.at(xx, yy) == c))
    };
    for colour in [PAPER, blue, grey] {
        let outs: Vec<[u8; 3]> = img
            .pixels()
            .filter(|&(x, y)| img.at(x, y) == colour && far_from_others(x, y))
            .map(|(x, y)| out.at(x, y))
            .collect();
        assert!(!outs.is_empty());
        for c in 0..3 {
            let lo = outs.iter().map(|o| o[c]).min().unwrap();
            let hi = outs.iter().map(|o| o[c]).max().unwrap();
            assert!(hi - lo <= 1, "{colour:?} -> channel {c} spans {lo}..{hi}");
        }
    }
}

#[test]
fn a_dark_surface_with_light_text_is_not_made_brighter() {
    let surface = [32, 34, 38];
    let text = [230, 230, 230];
    let img = Img::new(240, 160, |x, y| {
        if is_text(x, y, 0, 240, 0, 160) {
            text
        } else {
            surface
        }
    });
    let (tx, ty) = text_pixel(&img, text);
    let (out, _) = img.run();
    for (x, y) in img.pixels().filter(|&(x, y)| img.at(x, y) == surface) {
        assert!(
            out.lum(x, y) <= img.lum(x, y) + 1e-4,
            "({x}, {y}) {:?} -> {:?}",
            img.at(x, y),
            out.at(x, y)
        );
    }
    assert!(out.lum(tx, ty) > 4.0 * out.lum(120, 3), "text not readable");
}

#[test]
fn red_text_on_white_stays_red_and_readable() {
    let red = [224, 0, 0];
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        let bar = x >= 8 && x + 8 < w && (y % 16) < 4 && y > 8 && y + 8 < h;
        if bar && (x * 7 / 5 + y) % 37 < 30 {
            red
        } else {
            PAPER
        }
    });
    let (tx, ty) = text_pixel(&img, red);
    let (tx, ty) = (tx + 1, ty + 1);
    let (out, inverted) = img.run();
    assert!(inverted > 0.9, "inverted share {inverted}");
    let hue = |rgb: [f64; 3]| {
        let [_, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
        (b.atan2(a).to_degrees(), a.hypot(b))
    };
    let (h0, _) = hue(img.linear(tx, ty));
    let (h1, c1) = hue(out.linear(tx, ty));
    assert!((h1 - h0).abs() < 15.0, "hue {h0} -> {h1}");
    assert!(c1 > 0.1, "chroma {c1}, {:?}", out.at(tx, ty));
    let (text, paper) = (out.lum(tx, ty), out.lum(w / 2, 3));
    let contrast = (text + 0.05) / (paper + 0.05);
    assert!(contrast > 3.0, "contrast {contrast}: {:?}", out.at(tx, ty));
}

/// OKLab hue in degrees and chroma of a linear RGB colour.
fn hue(rgb: [f64; 3]) -> (f64, f64) {
    let [_, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    (b.atan2(a).to_degrees(), a.hypot(b))
}

/// A bar chart: black text above and below, saturated green and red bars
/// standing on a black axis, on white. Without `text`, the same number of
/// ink pixels form one black block instead (the same colours, so the same
/// dim), and nothing on the page is text.
fn chart(text: bool) -> (Img, Vec<(u32, u32)>) {
    let (w, h) = (320, 240);
    let green = [30, 150, 60];
    let red = [200, 50, 40];
    let bars = [
        (40, 80, 90),
        (100, 140, 110),
        (160, 200, 100),
        (220, 260, 120),
    ];
    let bar = move |x: u32, y: u32| {
        bars.iter()
            .enumerate()
            .find(|&(_, &(x0, x1, top))| x >= x0 && x < x1 && y >= top && y < 220)
            .map(|(k, _)| if k % 2 == 0 { green } else { red })
    };
    let words = |x: u32, y: u32| is_text(x, y, 0, w, 0, 90) || is_text(x, y, 0, w, 222, h);
    let count = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| words(x, y))
        .count() as u32;
    let block = |x: u32, y: u32| y * w + x < count;
    let img = Img::new(w, h, |x, y| {
        let ink = if text { words(x, y) } else { block(x, y) };
        if let Some(c) = bar(x, y) {
            c
        } else if ink || (220..222).contains(&y) && (20..300).contains(&x) {
            INK
        } else {
            PAPER
        }
    });
    let centres = bars
        .iter()
        .map(|&(x0, x1, top)| ((x0 + x1) / 2, (top + 220) / 2))
        .collect();
    (img, centres)
}

#[test]
fn a_chart_inverts_its_page_and_keeps_its_bars() {
    let (img, centres) = chart(true);
    let (tx, ty) = text_pixel(&img, INK);
    let (out, inverted) = img.run();
    let (reference, none) = chart(false).0.run();
    assert_eq!(none, 0.0, "the chart without text is dimmed whole");
    assert!(inverted > 0.3, "inverted share {inverted}");
    let (paper, text) = (out.lum(300, 100), out.lum(tx, ty));
    assert!(paper < 0.01, "paper {:?}", out.at(300, 100));
    assert!(text > 5.0 * paper + 0.05, "text {:?}", out.at(tx, ty));
    for (x, y) in centres {
        let (h0, _) = hue(img.linear(x, y));
        let (h1, c1) = hue(out.linear(x, y));
        assert!((h1 - h0).abs() < 15.0, "bar at {x}: hue {h0} -> {h1}");
        assert!(c1 > 0.03, "bar at {x}: chroma {c1}, {:?}", out.at(x, y));
        assert!(
            out.lum(x, y) <= reference.lum(x, y) + 1e-3,
            "bar at {x}: {:?}, dimmed whole {:?}",
            out.at(x, y),
            reference.at(x, y)
        );
    }
}

#[test]
fn white_next_to_a_large_black_fill_gets_one_treatment() {
    let (w, h) = (320, 240);
    let fill = |x: u32, y: u32| (150..300).contains(&x) && (20..220).contains(&y);
    let outline = |x: u32, y: u32| (147..303).contains(&x) && (17..223).contains(&y) && !fill(x, y);
    let img = Img::new(w, h, |x, y| {
        if fill(x, y) {
            [10, 10, 10]
        } else if outline(x, y) || x < 130 && is_text(x, y, 0, 130, 0, h) {
            INK
        } else {
            PAPER
        }
    });
    let (out, _) = img.run();
    let (white, black) = (out.lum(140, 120), out.lum(225, 120));
    let (lo, hi) = (white.min(black), white.max(black));
    assert!(
        hi > 4.0 * lo + 0.02,
        "white {:?} and black {:?} merged",
        out.at(140, 120),
        out.at(225, 120)
    );
}

/// A `card` at 60..260 x 50..230 with text, thin box outlines and a solid
/// anti-aliased black dot at `DOT` (radius 8) with a grey arrow line down
/// to the box, on a `page` that reaches the image border and is larger than
/// the card.
fn card_on(card_colour: [u8; 3], page: impl Fn(u32, u32) -> [u8; 3]) -> Img {
    let card = |x: u32, y: u32| (60..260).contains(&x) && (50..230).contains(&y);
    let outline = |x: u32, y: u32| {
        let boxed = (90..230).contains(&x) && (70..210).contains(&y);
        let inner = (91..229).contains(&x) && (71..209).contains(&y);
        boxed && !inner || (159..160).contains(&x) && (70..210).contains(&y)
    };
    let marker = |x: u32, y: u32| {
        let d = (x as f64 - DOT.0 as f64).hypot(y as f64 - DOT.1 as f64);
        let disc = |r: f64| (r + 0.5 - d).clamp(0.0, 1.0);
        disc(8.0)
    };
    let arrow = |x: u32, y: u32| (119..121).contains(&x) && (DOT.1..209).contains(&y);
    Img::new(360, 280, |x, y| {
        if !card(x, y) {
            page(x, y)
        } else if outline(x, y) || is_text(x, y, 160, 230, 70, 210) {
            INK
        } else if arrow(x, y) && marker(x, y) < 1.0 {
            [85, 85, 85]
        } else {
            mix(card_colour, INK, marker(x, y))
        }
    })
}

const DOT: (u32, u32) = (120, 150);

#[test]
fn a_white_card_on_a_dark_page_inverts() {
    let navy = [16, 24, 40];
    let img = card_on(PAPER, |_, _| navy);
    let (reference, _) = Img::new(360, 280, |_, _| navy).run();
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in [Transform::V006, Transform::V008] {
        let (out, _) = img.run_as(t);
        let (card, page, line) = (out.lum(120, 60), out.lum(20, 140), out.lum(159, 140));
        assert!(card < 0.01, "{t:?}: card {:?}", out.at(120, 60));
        assert!(
            ratio(card, page) < 1.25,
            "{t:?}: card {:?}, page {:?}",
            out.at(120, 60),
            out.at(20, 140)
        );
        assert!(
            line > 5.0 * card + 0.05,
            "{t:?}: line {:?}",
            out.at(159, 140)
        );
        let dot = out.lum(DOT.0, DOT.1);
        assert!(
            ratio(dot, card) > 3.0,
            "{t:?}: dot {:?}, card {:?}",
            out.at(DOT.0, DOT.1),
            out.at(120, 60)
        );
        assert!(
            ratio(page, reference.lum(20, 140)) < 1.1,
            "{t:?}: page {:?}, dimmed alone {:?}",
            out.at(20, 140),
            reference.at(20, 140)
        );
    }
}

#[test]
fn a_white_card_on_a_light_page_that_stays_dimmed_is_dimmed() {
    let img = card_on(PAPER, |_, _| [200, 215, 235]);
    for t in [Transform::V006, Transform::V008] {
        let (out, inverted) = img.run_as(t);
        assert_eq!(inverted, 0.0, "{t:?}: inverted share");
        let (card, line) = (out.lum(120, 60), out.lum(159, 140));
        assert!(
            card > 4.0 * line + 0.02,
            "{t:?}: card {:?}, line {:?}",
            out.at(120, 60),
            out.at(159, 140)
        );
    }
}

#[test]
fn a_coloured_tile_on_a_dark_page_is_dimmed() {
    let img = card_on([230, 70, 190], |_, _| [16, 24, 40]);
    for t in [Transform::V006, Transform::V008] {
        let (out, inverted) = img.run_as(t);
        assert_eq!(inverted, 0.0, "{t:?}: inverted share");
        let (tile, line) = (out.lum(120, 60), out.lum(159, 140));
        assert!(
            tile > 2.0 * line + 0.01,
            "{t:?}: tile {:?}, line {:?}",
            out.at(120, 60),
            out.at(159, 140)
        );
    }
}

#[test]
fn a_black_button_on_an_inverted_page_stays_visible() {
    let button = |x: u32, y: u32| (110..250).contains(&x) && (200..236).contains(&y);
    let label = |x: u32, y: u32| {
        (125..235).contains(&x) && ((208..211).contains(&y) || (224..227).contains(&y))
    };
    let img = Img::new(360, 280, |x, y| {
        if button(x, y) {
            if label(x, y) { PAPER } else { INK }
        } else if is_text(x, y, 0, 360, 0, 190) {
            INK
        } else {
            PAPER
        }
    });
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in [Transform::V006, Transform::V008] {
        let (out, _) = img.run_as(t);
        let (page, fill) = (out.lum(20, 250), out.lum(120, 205));
        assert!(page < 0.01, "{t:?}: page {:?}", out.at(20, 250));
        assert!(
            ratio(fill, page) > 3.0,
            "{t:?}: button {:?}, page {:?}",
            out.at(120, 205),
            out.at(20, 250)
        );
    }
}

#[test]
fn a_coloured_or_grey_fill_with_a_label_on_an_inverted_page_stays_dimmed() {
    let fill = |x: u32, y: u32| (200..320).contains(&x) && (200..250).contains(&y);
    let label = |x: u32, y: u32| {
        (215..305).contains(&x) && ((210..213).contains(&y) || (232..235).contains(&y))
    };
    for colour in [[30, 45, 110], [60, 64, 70]] {
        let img = Img::new(360, 280, |x, y| {
            if fill(x, y) {
                if label(x, y) { PAPER } else { colour }
            } else if is_text(x, y, 0, 360, 0, 190) {
                INK
            } else {
                PAPER
            }
        });
        for t in [Transform::V006, Transform::V008] {
            let (out, _) = img.run_as(t);
            let (x, y) = (205, 205);
            assert!(
                out.lum(x, y) <= img.lum(x, y) + 1e-3,
                "{t:?}: {:?} -> {:?}",
                img.at(x, y),
                out.at(x, y)
            );
        }
    }
}

#[test]
fn a_white_card_on_a_picture_is_dimmed() {
    let img = card_on(PAPER, |x, y| {
        let light = 0.03 + 0.97 * (x + y) as f64 / 640.0;
        [150.0 * light, 50.0 * light, 30.0 * light].map(|c| c as u8)
    });
    for t in [Transform::V006, Transform::V008] {
        let (out, inverted) = img.run_as(t);
        assert_eq!(
            inverted,
            0.0,
            "{t:?}: inverted share; card {:?} page {:?} {:?} {:?}",
            out.at(120, 60),
            out.at(20, 140),
            out.at(180, 20),
            out.at(5, 5)
        );
    }
}

#[test]
fn a_photo_with_a_light_backdrop_on_a_dark_page_is_dimmed() {
    let px = photo(70, 90, 3);
    let textured = |x: u32, y: u32| Some(px[((y - 100) * 70 + x - 170) as usize]);
    let keys = |x: u32, y: u32| (x % 4 < 2 && y % 4 < 2).then_some([40, 40, 45]);
    let navy = [16, 24, 40];
    for (name, object) in [
        (
            "textured",
            &textured as &dyn Fn(u32, u32) -> Option<[u8; 3]>,
        ),
        ("keys", &keys),
    ] {
        let img = Img::new(360, 280, |x, y| {
            let backdrop = (60..260).contains(&x) && (50..230).contains(&y);
            let inside = (170..240).contains(&x) && (100..190).contains(&y);
            let fall = (x as f64 - 60.0) / 200.0 + (y as f64 - 50.0) / 180.0;
            if !backdrop {
                navy
            } else if let Some(c) = inside.then(|| object(x, y)).flatten() {
                c
            } else if is_text(x, y, 60, 160, 50, 230) {
                INK
            } else {
                [(250.0 - 22.0 * fall) as u8; 3]
            }
        });
        for t in [Transform::V006, Transform::V008] {
            let (out, _) = img.run_as(t);
            let (x, y) = (100, 215);
            assert!(
                out.lum(x, y) > 0.1,
                "{name}, {t:?}: backdrop {:?} inverted",
                out.at(x, y)
            );
        }
    }
}

/// The card of [`card_on`] on a navy page, drawn at `k` times its size,
/// with an anti-aliased black dot of radius `r` at `dot` (card units) and a
/// grey line down from it; with `label`, a white bar across the dot.
fn dot_card(k: f64, dot: (f64, f64), r: f64, label: bool) -> Img {
    let (w, h) = ((360.0 * k) as u32, (280.0 * k) as u32);
    Img::new(w, h, |x, y| {
        let (u, v) = ((x as f64 + 0.5) / k, (y as f64 + 0.5) / k);
        let card = (60.0..260.0).contains(&u) && (50.0..230.0).contains(&v);
        let boxed = (90.0..230.0).contains(&u) && (70.0..210.0).contains(&v);
        let inner = (91.0..229.0).contains(&u) && (71.0..209.0).contains(&v);
        let outline = boxed && !inner || (159.0..160.0).contains(&u) && boxed;
        let d = (u - dot.0).hypot(v - dot.1) * k;
        let bar = label
            && (dot.1 - 1.0..dot.1 + 1.0).contains(&v)
            && (dot.0 - r / 2.0..dot.0 + r / 2.0).contains(&u);
        let marker = if bar {
            0.0
        } else {
            (r * k + 0.5 - d).clamp(0.0, 1.0)
        };
        let arrow = (dot.0 - 1.0..dot.0 + 1.0).contains(&u) && (dot.1..209.0).contains(&v);
        if !card {
            [16, 24, 40]
        } else if outline || is_text(u as u32, v as u32, 160, 230, 70, 210) {
            INK
        } else if arrow && marker < 1.0 {
            [85, 85, 85]
        } else {
            mix(PAPER, INK, marker)
        }
    })
}

#[test]
fn a_black_dot_near_the_edge_of_a_white_card_leaves_the_edge_dark() {
    let img = dot_card(1.0, (120.0, 62.0), 8.0, false);
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in [Transform::V006, Transform::V008] {
        let (out, _) = img.run_as(t);
        let card = out.lum(100, 100);
        assert!(card < 0.01, "{t:?}: card {:?}", out.at(100, 100));
        for (x, y) in (104..137).flat_map(|x| (50..53).map(move |y| (x, y))) {
            assert!(
                out.lum(x, y) < 0.02,
                "{t:?}: card edge at {x},{y}: {:?}",
                out.at(x, y)
            );
        }
        assert!(
            ratio(out.lum(120, 62), card) > 3.0,
            "{t:?}: dot {:?}",
            out.at(120, 62)
        );
    }
}

#[test]
fn a_labelled_black_dot_on_a_white_card_turns_light_at_two_image_sizes() {
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for k in [1.0, 2.0] {
        let img = dot_card(k, (120.0, 150.0), 10.0, true);
        let at = |u: f64, v: f64| ((u * k) as u32, (v * k) as u32);
        let ((cx, cy), (dx, dy)) = (at(100.0, 100.0), at(120.0, 156.5));
        for t in [Transform::V006, Transform::V008] {
            let (out, _) = img.run_as(t);
            let card = out.lum(cx, cy);
            assert!(card < 0.01, "{k}x, {t:?}: card {:?}", out.at(cx, cy));
            assert!(
                ratio(out.lum(dx, dy), card) > 3.0,
                "{k}x, {t:?}: dot {:?}, card {:?}",
                out.at(dx, dy),
                out.at(cx, cy)
            );
        }
    }
}

/// White cards with text at `cards` (x0, x1, y0, y1) on a navy page, 360 x 280.
fn cards_on_navy(cards: &[(u32, u32, u32, u32)]) -> Img {
    Img::new(360, 280, |x, y| {
        let on = cards
            .iter()
            .find(|&&(x0, x1, y0, y1)| (x0..x1).contains(&x) && (y0..y1).contains(&y));
        match on {
            Some(&(x0, x1, y0, y1)) if is_text(x, y, x0, x1, y0, y1.min(270)) => INK,
            Some(_) => PAPER,
            None => [16, 24, 40],
        }
    })
}

#[test]
fn a_white_card_cut_by_the_image_edge_inverts_with_the_card_above_it() {
    let img = cards_on_navy(&[(60, 260, 20, 130), (60, 260, 160, 280)]);
    for t in [Transform::V006, Transform::V008] {
        let (out, _) = img.run_as(t);
        for (x, y) in [(64, 24), (64, 164), (64, 276)] {
            assert!(
                out.lum(x, y) < 0.01,
                "{t:?}: card at {x},{y}: {:?}",
                out.at(x, y)
            );
        }
    }
}

#[test]
fn a_light_page_above_a_dark_band_with_a_white_box_stays_dimmed() {
    let band = |x: u32, y: u32| y >= 170 && !((120..240).contains(&x) && (200..250).contains(&y));
    let img = Img::new(360, 280, |x, y| {
        if band(x, y) {
            [16, 24, 40]
        } else if is_text(x, y, 0, 360, 0, 170) || is_text(x, y, 120, 240, 200, 250) {
            INK
        } else {
            PAPER
        }
    });
    for t in [Transform::V006, Transform::V008] {
        let (out, _) = img.run_as(t);
        assert!(out.lum(4, 4) > 0.1, "{t:?}: page {:?}", out.at(4, 4));
    }
}

/// sRGB mix of two colours: `t` of `b` over `a`.
fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> [u8; 3] {
    [0, 1, 2].map(|c| (a[c] as f64 + t * (b[c] as f64 - a[c] as f64)).round() as u8)
}

/// Mean of the three channels, as a stand-in for encoded lightness.
fn grey(c: [u8; 3]) -> f64 {
    c.iter().map(|&v| v as f64).sum::<f64>() / 3.0
}

const GREEN: [u8; 3] = [30, 150, 60];

/// A page of black text above a black axis at `y = 220`, with bars of
/// `GREEN` standing on it: (x0, x1, top).
fn bars_page(bars: &[(u32, u32, u32)], label: impl Fn(u32, u32) -> bool) -> Img {
    let (w, h) = (320, 240);
    Img::new(w, h, |x, y| {
        let bar = bars
            .iter()
            .any(|&(x0, x1, top)| x >= x0 && x < x1 && y >= top && y < 220);
        if bar && label(x, y) {
            PAPER
        } else if bar {
            GREEN
        } else if is_text(x, y, 0, w, 0, 80) || (220..222).contains(&y) && (20..300).contains(&x) {
            INK
        } else {
            PAPER
        }
    })
}

#[test]
fn a_label_inside_a_bar_is_dimmed_with_the_bar() {
    let (x0, x1, top) = (130, 160, 150);
    let label = move |x: u32, y: u32| {
        (top + 2..top + 9).contains(&y) && (x0 + 4..x1 - 4).contains(&x) && (x - x0) % 5 < 2
    };
    let img = bars_page(&[(x0, x1, top)], label);
    let (out, inverted) = img.run();
    assert!(inverted > 0.5, "inverted share {inverted}");
    assert!(out.lum(300, 100) < 0.01, "paper {:?}", out.at(300, 100));
    let bar: Vec<[u8; 3]> = img
        .pixels()
        .filter(|&(x, y)| img.at(x, y) == GREEN && x > x0 && x + 1 < x1 && y > top && y < 219)
        .map(|(x, y)| out.at(x, y))
        .collect();
    for c in 0..3 {
        let lo = bar.iter().map(|o| o[c]).min().unwrap();
        let hi = bar.iter().map(|o| o[c]).max().unwrap();
        assert!(hi - lo <= 2, "bar channel {c} spans {lo}..{hi}");
    }
    let bar_lum = out.lum(145, 190);
    for (x, y) in img.pixels().filter(|&(x, y)| label(x, y)) {
        assert!(
            out.lum(x, y) > 2.0 * bar_lum,
            "label ({x}, {y}) {:?} not lighter than its bar {:?}",
            out.at(x, y),
            out.at(145, 190)
        );
    }
}

#[test]
fn a_thin_bar_looks_like_a_wide_bar_of_its_colour() {
    let img = bars_page(
        &[(60, 100, 217), (140, 200, 100), (230, 280, 140)],
        |_, _| false,
    );
    let (out, inverted) = img.run();
    assert!(inverted > 0.5, "inverted share {inverted}");
    let (thin, wide) = (out.at(80, 218), out.at(170, 160));
    for c in 0..3 {
        assert!(
            thin[c].abs_diff(wide[c]) <= 3,
            "thin bar {thin:?}, wide bar {wide:?}"
        );
    }
}

#[test]
fn no_rim_between_a_fill_and_the_paper_is_lighter_than_both() {
    let (x0, x1, top) = (120, 180, 110);
    let base = bars_page(&[(x0, x1, top)], |_, _| false);
    let img = Img::new(base.w, base.h, |x, y| {
        let rim_x = (x == x0 - 1 || x == x1) && (top..220).contains(&y);
        let rim_y = y == top - 1 && (x0..x1).contains(&x);
        match (rim_x, rim_y) {
            (true, _) => mix(PAPER, GREEN, 0.5),
            (_, true) => mix(PAPER, GREEN, 0.3),
            _ => base.at(x, y),
        }
    });
    let (out, inverted) = img.run();
    assert!(inverted > 0.5, "inverted share {inverted}");
    let (fill, paper) = (out.lum(150, 160), out.lum(100, 160));
    for (x, y) in img.pixels() {
        let c = img.at(x, y);
        if c != mix(PAPER, GREEN, 0.5) && c != mix(PAPER, GREEN, 0.3) {
            continue;
        }
        assert!(
            out.lum(x, y) <= fill.max(paper) + 1e-3,
            "rim ({x}, {y}) {:?}: fill {:?}, paper {:?}",
            out.at(x, y),
            out.at(150, 160),
            out.at(100, 160)
        );
    }
}

#[test]
fn anti_aliased_text_keeps_its_stroke_weight() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        let row = (y + 1) % 12;
        let word = x >= 8 && x + 8 < w && y >= 8 && y + 8 < h && (x * 7 / 5 + y) % 37 < 30;
        match (word, row) {
            (true, 0) => mix(PAPER, INK, 0.3),
            (true, 1 | 2) => INK,
            (true, 3) => mix(PAPER, INK, 0.6),
            _ => PAPER,
        }
    });
    let (out, inverted) = img.run();
    assert!(inverted > 0.9, "inverted share {inverted}");
    let (tx, ty) = text_pixel(&img, INK);
    let (ink_out, paper_out) = (grey(out.at(tx, ty)), grey(out.at(120, 3)));
    let dark = img
        .pixels()
        .filter(|&(x, y)| {
            let v = grey(img.at(x, y));
            (v - grey(INK)).abs() < (v - grey(PAPER)).abs()
        })
        .count() as f64;
    let heavy = img
        .pixels()
        .filter(|&(x, y)| {
            let v = grey(out.at(x, y));
            (v - ink_out).abs() < (v - paper_out).abs()
        })
        .count() as f64;
    assert!(
        (heavy - dark).abs() <= 0.15 * dark,
        "ink-like pixels: {dark} in, {heavy} out"
    );
}

#[test]
fn white_inside_a_hatched_shape_takes_the_colour_of_its_card() {
    let (page, card, border, green) = ([245; 3], PAPER, [190; 3], [0, 150, 70]);
    let on_card = |x: u32, y: u32| (500..1100).contains(&x) && (100..530).contains(&y);
    let rim =
        |x: u32, y: u32| on_card(x, y) && !(503..1097).contains(&x) || !(103..527).contains(&y);
    let img = Img::new(1200, 630, |x, y| {
        let shape = (650..950).contains(&x) && (200..430).contains(&y);
        let outline = shape && !((653..947).contains(&x) && (203..427).contains(&y));
        let hatch = shape && (y - 200) % 10 < 3;
        let link = (500..650).contains(&x) && (300..303).contains(&y);
        let rule = (350..500).contains(&x) && (100..530).contains(&y) && (y - 100) % 30 < 2;
        if on_card(x, y) && (outline || hatch || link) {
            green
        } else if on_card(x, y) && rim(x, y) || rule {
            border
        } else if on_card(x, y) {
            card
        } else {
            page
        }
    });
    for t in [Transform::V006, Transform::V008, Transform::V009] {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.9, "{t:?}: inverted share {inverted}");
        let card_out = out.at(1050, 480);
        for y in [246, 306, 366] {
            for x in [760, 800, 840] {
                assert_eq!(
                    out.at(x, y),
                    card_out,
                    "{t:?}: white between hatch lines at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn a_dark_disc_on_an_inverted_page_stays_visible() {
    let (w, h) = (1200, 900);
    let discs = [
        (250, 600, 45, [12, 12, 12]),
        (450, 650, 40, [4, 9, 29]),
        (650, 580, 50, [57, 10, 42]),
    ];
    let red = [200, 50, 40];
    let bar = |x: u32, y: u32| (850..1000).contains(&x) && (450..820).contains(&y);
    let disc = |x: u32, y: u32| {
        discs.iter().find_map(|&(cx, cy, r, c)| {
            let (dx, dy) = (x as i64 - cx as i64, y as i64 - cy as i64);
            (dx * dx + dy * dy <= (r * r) as i64).then_some(c)
        })
    };
    let img = Img::new(w, h, |x, y| {
        if let Some(c) = disc(x, y) {
            c
        } else if bar(x, y) {
            red
        } else if is_text(x, y, 0, w, 0, 400) {
            INK
        } else {
            PAPER
        }
    });
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in [Transform::V006, Transform::V008] {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.5, "{t:?}: inverted share {inverted}");
        let page = out.lum(1100, 500);
        assert!(page < 0.01, "{t:?}: page {:?}", out.at(1100, 500));
        for &(x, y, _, c) in &discs {
            let contrast = ratio(out.lum(x, y), page);
            assert!(
                contrast > 3.0,
                "{t:?}: disc {c:?} -> {:?}, contrast {contrast}",
                out.at(x, y)
            );
        }
        let (x, y) = (925, 635);
        assert!(
            out.lum(x, y) < 0.5 * img.lum(x, y),
            "{t:?}: bar {:?} not dimmed",
            out.at(x, y)
        );
    }
}

/// Long sides at which the bench shows an image, and full size.
const SIZES: [u32; 6] = [320, 480, 640, 720, 1080, 1516];

/// A chart page with a grid of pale to dark green dots on faint lines, three
/// of them around a pocket of paper, a black frame that cuts one of these, and
/// a green button with white letters that the lines join to the dots.
fn dots_and_button() -> Img {
    let paper = [0xed; 3];
    let pocket = [
        (804, 826, [0x7d, 0xc8, 0x85]),
        (804, 861, [0x6a, 0xb8, 0x79]),
        (835, 843, [0x6e, 0xc1, 0x7b]),
    ];
    let disc = |x: u32, y: u32, cx: u32, cy: u32| {
        let (dx, dy) = (x as f64 - cx as f64, y as f64 - cy as f64);
        dx * dx + dy * dy <= 14.8 * 14.8
    };
    Img::new(1240, 1516, |x, y| {
        let grid = (300..860).contains(&x) && (700..1000).contains(&y);
        let (kx, ky) = ((x.max(300) - 300) / 60, (y.max(700) - 700) / 60);
        let shade = (kx + 2 * ky) as f64 / 16.0;
        let column = (330..692).contains(&x) && (x - 330) % 60 < 2 || (804..806).contains(&x);
        let row = y >= 730 && (y - 730) % 60 < 2;
        let frame = (821..912).contains(&x) && (853..944).contains(&y);
        if frame && !((824..909).contains(&x) && (856..941).contains(&y)) {
            INK
        } else if let Some(&(_, _, c)) = pocket.iter().find(|&&(cx, cy, _)| disc(x, y, cx, cy)) {
            c
        } else if grid && kx < 7 && disc(x, y, 330 + 60 * kx, 730 + 60 * ky) {
            mix([0xd8, 0xea, 0xd8], [0x20, 0x70, 0x40], shade)
        } else if grid && (column || row) || column && (1000..1200).contains(&y) {
            [0xd0; 3]
        } else if (300..620).contains(&x) && (1200..1320).contains(&y) {
            if letter(x, y) {
                paper
            } else {
                [0x6a, 0xb8, 0x79]
            }
        } else if is_text(x, y, 0, 1240, 0, 600) {
            INK
        } else {
            paper
        }
    })
}

/// Strokes 3 px wide on the button of [`dots_and_button`].
fn letter(x: u32, y: u32) -> bool {
    (392..532).contains(&x)
        && (1247..1273).contains(&y)
        && ((x - 392) % 14 < 3 || (x - 392) % 14 < 12 && (1259..1262).contains(&y))
}

const SMART: [Transform; 5] = [
    Transform::V006,
    Transform::V0061,
    Transform::V008,
    Transform::V0081,
    Transform::V009,
];

#[test]
fn paper_between_dots_looks_like_the_page() {
    let img = dots_and_button();
    for t in SMART {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.9, "{t:?}: inverted share {inverted}");
        let page = out.at(1000, 1400);
        for (x, y) in [(812, 843), (815, 844), (817, 842)] {
            assert_eq!(img.at(x, y), img.at(1000, 1400));
            assert_eq!(out.at(x, y), page, "{t:?}: pocket at ({x}, {y})");
        }
    }
}

#[test]
fn paper_between_dots_looks_like_the_page_at_every_size() {
    let full = dots_and_button();
    for side in SIZES {
        let img = full.shrunk(side);
        let at = |v: u32| v * img.h / full.h;
        let page = [at(1000), at(1400)];
        let pocket: Vec<(u32, u32)> = (at(836)..=at(849))
            .flat_map(|y| (at(808)..=at(818)).map(move |x| (x, y)))
            .filter(|&(x, y)| img.at(x, y) == img.at(page[0], page[1]))
            .collect();
        assert!(!pocket.is_empty(), "no paper in the pocket at {side}");
        for t in SMART {
            let (out, _) = img.run_as(t);
            for &(x, y) in &pocket {
                assert!(
                    apart(out.at(x, y), out.at(page[0], page[1])) <= 2,
                    "{t:?} at {side}: pocket at ({x}, {y}) is {:?}",
                    out.at(x, y)
                );
            }
        }
    }
}

#[test]
fn a_dot_cut_by_a_frame_looks_like_its_neighbour() {
    let img = dots_and_button();
    for t in SMART {
        let (out, _) = img.run_as(t);
        let dot = out.at(804, 861);
        for (x, y) in [(835, 835), (835, 843), (828, 843), (842, 843), (835, 850)] {
            assert!(
                apart(out.at(x, y), dot) <= 16,
                "{t:?}: ({x}, {y}) is {:?}, the neighbour {dot:?}",
                out.at(x, y)
            );
        }
    }
}

#[test]
fn white_letters_on_a_button_are_not_paper() {
    let img = dots_and_button();
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in SMART {
        let (out, _) = img.run_as(t);
        let (x, y) = (449, 1253);
        assert!(letter(x, y) && !letter(x + 7, y));
        let contrast = ratio(out.lum(x, y), out.lum(x + 7, y));
        assert!(
            out.lum(x, y) > out.lum(x + 7, y) && contrast > 1.5,
            "{t:?}: letter {:?} on {:?}, contrast {contrast}",
            out.at(x, y),
            out.at(x + 7, y)
        );
    }
}

#[test]
fn round_letters_on_a_small_panel_stay_readable() {
    let red = [0xd9, 0x30, 0x25];
    let centres = [320u32, 352, 384];
    let ring = |x: u32, y: u32| {
        centres.iter().any(|&cx| {
            let r = (x as f64 - cx as f64).hypot(y as f64 - 1218.0);
            (11.0..15.0).contains(&r)
        })
    };
    let block = |x: u32, y: u32| (700..1000).contains(&x) && (800..1000).contains(&y);
    let panel = |x: u32, y: u32| (303..401).contains(&x) && (1201..1235).contains(&y);
    let img = Img::new(1240, 1516, |x, y| {
        if is_text(x, y, 0, 1240, 0, 600) {
            INK
        } else if block(x, y) || panel(x, y) && !ring(x, y) {
            red
        } else {
            PAPER
        }
    });
    let ratio = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for t in SMART {
        let (out, _) = img.run_as(t);
        for cx in centres {
            let contrast = ratio(out.lum(cx, 1218), out.lum(cx, 1205));
            assert!(contrast > 1.5, "{t:?}: letter at {cx}, contrast {contrast}");
        }
    }
}

/// A page with body text, a panel of `colour` with text of its own, a flat
/// swatch of it, and `marks` of it below.
fn marks_beside_a_panel(colour: [u8; 3], marks: impl Fn(u32, u32) -> bool) -> Img {
    Img::new(1240, 1516, |x, y| {
        let panel = (100..1100).contains(&x) && (650..850).contains(&y);
        let swatch = (900..1100).contains(&x) && (1000..1150).contains(&y);
        if is_text(x, y, 0, 1240, 0, 600) {
            INK
        } else if panel && !is_text(x, y, 130, 1070, 680, 820) || swatch || marks(x, y) {
            colour
        } else {
            PAPER
        }
    })
}

/// Left edges of the groups in the mark tests, at many places on the mask
/// grid.
fn groups() -> impl Iterator<Item = u32> {
    (0..12).map(|k| 103 + 61 * k)
}

const MARK_COLOURS: [[u8; 3]; 3] = [[20, 20, 20], [0x12, 0x20, 0x50], [0x2f, 0x5f, 0x3b]];

#[test]
fn a_thick_dark_bar_stays_visible_beside_a_dark_panel() {
    let img = marks_beside_a_panel([20; 3], |x, y| {
        (1200..1260).contains(&y) && groups().any(|g| (g..g + 13 + g % 4).contains(&x))
    });
    for t in SMART {
        let (out, _) = img.run_as(t);
        let page = out.lum(1180, 1400);
        for g in groups() {
            let contrast = (out.lum(g + 6, 1230) + 0.05) / (page + 0.05);
            assert!(contrast >= 1.25, "{t:?}: bar at {g}, contrast {contrast}");
        }
    }
}

#[test]
fn thick_and_thin_strokes_of_a_word_get_one_look() {
    for colour in MARK_COLOURS {
        let img = marks_beside_a_panel(colour, |x, y| {
            (1200..1260).contains(&y)
                && groups().any(|g| {
                    (g..g + 13).contains(&x)
                        || (g + 18..g + 23).contains(&x)
                        || (g + 28..g + 33).contains(&x)
                })
        });
        for t in SMART {
            let (out, _) = img.run_as(t);
            let page = out.lum(1180, 1400);
            for g in groups() {
                let [thick, a, b] = [g + 6, g + 20, g + 30].map(|x| out.at(x, 1230));
                assert!(
                    apart(thick, a) <= 16 && apart(a, b) <= 16,
                    "{t:?} {colour:?}: strokes at {g} are {thick:?}, {a:?}, {b:?}"
                );
                let contrast = (out.lum(g + 20, 1230) + 0.05) / (page + 0.05);
                assert!(
                    contrast >= 2.0,
                    "{t:?} {colour:?}: contrast {contrast} at {g}"
                );
            }
        }
    }
}

const DOT_RADIUS: f64 = 15.0;

/// Centres of the dots of [`dot_grid`], at many places on the mask grid.
fn dot_centres() -> impl Iterator<Item = (u32, u32)> {
    (0..9).flat_map(|ky| (0..12).map(move |kx| (131 + 61 * kx, 703 + 71 * ky)))
}

/// A page with soft-edged dots of nearly the colour `dot` on a grid of faint
/// lines.
fn dot_grid(dot: [u8; 3]) -> Img {
    let paper = [0xed; 3];
    Img::new(1240, 1516, |x, y| {
        if is_text(x, y, 0, 1240, 0, 600) {
            return INK;
        }
        let inside = (100..830).contains(&x) && (680..1300).contains(&y);
        let line = inside && ((x + 1 - 100) % 61 == 31 || (y - 680) % 71 == 23);
        let ground = if line { [0xd0; 3] } else { paper };
        let (kx, ky) = ((x.max(101) - 101) / 61, (y.max(668) - 668) / 71);
        if kx >= 12 || ky >= 9 {
            return ground;
        }
        let (cx, cy) = ((131 + 61 * kx) as f64, (703 + 71 * ky) as f64);
        let cover = (DOT_RADIUS + 0.5 - (x as f64 - cx).hypot(y as f64 - cy)).clamp(0.0, 1.0);
        mix(
            ground,
            [dot[0] + kx as u8, dot[1] + ky as u8, dot[2]],
            cover,
        )
    })
}

fn apart(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|q| a[q].abs_diff(b[q])).max().unwrap()
}

fn assert_flat_and_alike(dot: [u8; 3]) {
    let img = dot_grid(dot);
    for t in SMART {
        let (out, _) = img.run_as(t);
        let first = out.at(131, 703);
        for (cx, cy) in dot_centres() {
            let dot = out.at(cx, cy);
            assert!(
                apart(dot, first) <= 16,
                "{t:?}: dot at ({cx}, {cy}) is {dot:?}, the first {first:?}"
            );
            let square = (cy - 13..=cy + 13).flat_map(|y| (cx - 13..=cx + 13).map(move |x| (x, y)));
            for (x, y) in square.filter(|&(x, y)| img.at(x, y) == img.at(cx, cy)) {
                assert!(
                    apart(out.at(x, y), dot) <= 2,
                    "{t:?}: ({x}, {y}) is {:?} in a dot of {dot:?}",
                    out.at(x, y)
                );
            }
        }
    }
}

#[test]
fn dots_of_nearly_one_colour_are_flat_and_look_alike() {
    assert_flat_and_alike([0x6a, 0xb8, 0x79]);
}

#[test]
fn a_word_beside_dots_of_its_colour_keeps_its_ink() {
    let colour = [0x6a, 0xb8, 0x79];
    let dots = dot_grid(colour);
    let img = Img::new(1240, 1516, |x, y| {
        let stroke = groups().any(|g| {
            (g..g + 14).contains(&x)
                || (g + 19..g + 24).contains(&x)
                || (g + 29..g + 34).contains(&x)
        });
        if stroke && (1380..1440).contains(&y) {
            colour
        } else {
            dots.at(x, y)
        }
    });
    for t in SMART {
        let (out, _) = img.run_as(t);
        for g in groups() {
            for x in [g + 7, g + 21, g + 31] {
                let lum = out.lum(x, 1410);
                assert!(lum >= 0.15, "{t:?}: stroke at {x} has luminance {lum}");
            }
        }
    }
}

#[test]
fn dots_of_nearly_one_colour_look_alike_at_every_size() {
    for colour in [[0x6a, 0xb8, 0x79], [0x2f, 0x5f, 0x3b]] {
        let full = dot_grid(colour);
        for side in SIZES {
            let img = full.shrunk(side);
            let at = |v: u32| v * img.h / full.h;
            for t in SMART {
                let (out, _) = img.run_as(t);
                let first = out.at(at(131), at(703));
                for (cx, cy) in dot_centres() {
                    let dot = out.at(at(cx), at(cy));
                    assert!(
                        apart(dot, first) <= 16,
                        "{t:?} {colour:?} at {side}: dot at ({cx}, {cy}) is {dot:?}, the first {first:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn dark_dots_of_nearly_one_colour_are_flat_and_look_alike() {
    assert_flat_and_alike([0x2f, 0x5f, 0x3b]);
}

#[test]
fn no_dark_outline_around_dots() {
    let img = dot_grid([0x6a, 0xb8, 0x79]);
    for t in SMART {
        let (out, _) = img.run_as(t);
        let page = out.lum(1000, 1400);
        for (cx, cy) in dot_centres() {
            for (x, y) in (cy - 20..=cy + 20).flat_map(|y| (cx - 20..=cx + 20).map(move |x| (x, y)))
            {
                assert!(
                    out.lum(x, y) >= 0.9 * page,
                    "{t:?}: ({x}, {y}) is {:?}, the page {:?}",
                    out.at(x, y),
                    out.at(1000, 1400)
                );
            }
        }
    }
}

#[test]
fn light_borders_between_regions_of_a_map_stay_light() {
    let border = |x: u32, y: u32| (x - 200) % 160 < 6 || (y - 300) % 160 < 6;
    let land = |x: u32, y: u32| (200..1006).contains(&x) && (300..1106).contains(&y);
    let img = Img::new(1240, 1516, |x, y| {
        if !land(x, y) || border(x, y) {
            PAPER
        } else if ((x - 200) / 160 + (y - 300) / 160) % 2 == 0 {
            [0xa3, 0xd0, 0xe8]
        } else {
            [0xb8; 3]
        }
    });
    for t in SMART {
        let (out, _) = img.run_as(t);
        for k in 1..4 {
            let (x, y) = (202 + 160 * k, 380 + 160 * k);
            assert!(
                out.lum(x, y) > out.lum(x - 40, y) && out.lum(x, y) > out.lum(x + 40, y),
                "{t:?}: border {:?} between {:?} and {:?}",
                out.at(x, y),
                out.at(x - 40, y),
                out.at(x + 40, y)
            );
        }
    }
}

#[test]
fn neighbours_of_one_colour_look_alike_around_an_outline() {
    let boxes = [
        ([60, 90, 200], (34, 54), (43, 42), 2, false),
        ([60, 90, 200], (33, 60), (46, 46), 3, false),
        ([30, 150, 60], (39, 55), (73, 52), 1, true),
    ];
    for (fill, (x0, y0), (w, h), line, striped) in boxes {
        let img = Img::new(200, 140, |x, y| {
            let (dx, dy) = (x.wrapping_sub(x0), y.wrapping_sub(y0));
            if is_text(x, y, 0, 200, 0, 48) {
                INK
            } else if dx >= w || dy >= h {
                PAPER
            } else if dx < line || dy < line || dx + line >= w || dy + line >= h {
                INK
            } else if striped && (dx + dy) % 15 < 5 {
                PAPER
            } else {
                fill
            }
        });
        let (out, _) = img.run_as(Transform::V0013);
        for (x, y) in (1..140).flat_map(|y| (1..200).map(move |x| (x, y))) {
            for (a, b) in [(x - 1, y), (x, y - 1)] {
                let (got, beside) = (out.at(x, y), out.at(a, b));
                assert!(
                    img.at(x, y) != img.at(a, b) || apart(got, beside) <= 32,
                    "outline of {line} px: {got:?} at {x}, {y} beside {beside:?} at {a}, {b}"
                );
            }
        }
    }
}

#[test]
fn the_soft_edge_of_a_bar_is_no_bright_line() {
    let (page, bar) = ([250, 240, 225], [215, 205, 190]);
    let bars = [(40, 134), (66, 81), (92, 134)];
    let img = Img::new(200, 140, |x, y| {
        let here = |&&(top, len): &&(u32, u32)| y >= top && y < top + 15 && x >= 30 && x < 30 + len;
        match bars.iter().find(here) {
            Some(&(top, _)) if y == top => mix(bar, page, 0.6),
            Some(_) => bar,
            None if is_text(x, y, 0, 200, 0, 38) => INK,
            None => page,
        }
    });
    let (out, _) = img.run_as(Transform::V0013);
    for (x, y) in bars
        .iter()
        .flat_map(|&(top, len)| (30..30 + len).map(move |x| (x, top)))
    {
        let [above, edge, below] = [y - 1, y, y + 1].map(|y| out.at(x, y));
        assert!(
            grey(edge) <= grey(above).max(grey(below)) + 10.0,
            "{edge:?} between {above:?} and {below:?} at {x}, {y}"
        );
    }
}

fn grey_page() -> Context {
    Context::new(&Settings {
        background: Rgb8([18, 18, 18]),
        text: Rgb8([224, 224, 224]),
        ..Settings::default()
    })
}

/// Toe OKLab of plain OKLab.
fn toe_lab(lab: [f64; 3]) -> [f64; 3] {
    [toe(lab[0]), lab[1], lab[2]]
}

fn oklab8(c: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = c.map(|v| DECODE[v as usize] as f64);
    linear_to_oklab(r, g, b)
}

fn chroma(rgb: [f64; 3]) -> f64 {
    let [_, a, b] = linear_to_oklab(rgb[0], rgb[1], rgb[2]);
    a.hypot(b)
}

#[test]
fn inversion_never_raises_the_chroma_of_a_colour() {
    let ctx = grey_page();
    let p = InvertParams::default();
    let white = toe_lab(oklab8(PAPER));
    let colours = [
        ([0xf0, 0xec, 0xff], false),
        ([0xe8, 0xf0, 0xff], false),
        ([0x00, 0x20, 0x00], true),
        ([0x00, 0x00, 0x40], true),
    ];
    for (c, ink) in colours {
        let lab = toe_lab(oklab8(c));
        let paper = if ink { white } else { lab };
        let out = invert_pixel(lab, paper, ink, &ctx, &p);
        let (before, after) = (lab[1].hypot(lab[2]), chroma(out));
        assert!(
            after <= before + 0.002,
            "{c:?}: chroma {before:.3} -> {after:.3}"
        );
    }
}

/// Largest chroma at OKLab lightness `l` and hue `h` (radians) that every
/// smaller chroma also fits in the gamut, by a scan in steps of 1e-4.
fn gamut_edge(l: f64, h: f64) -> f64 {
    let (b, a) = h.sin_cos();
    let fits = |c: f64| {
        oklab_to_linear(l, c * a, c * b)
            .iter()
            .all(|v| (0.0..=1.0).contains(v))
    };
    let mut c = 0.0;
    while fits(c + 1e-4) {
        c += 1e-4;
    }
    c
}

#[test]
fn a_blue_on_the_gamut_edge_stays_on_the_edge() {
    let ctx = grey_page();
    let p = InvertParams::default();
    let white = toe_lab(oklab8(PAPER));
    for k in 0..=16 {
        let h = (262.0 + 0.25 * k as f64).to_radians();
        for l in [0.3, 0.45, 0.6, 0.75] {
            let c = 0.999 * gamut_edge(l, h);
            let lab = toe_lab([l, c * h.cos(), c * h.sin()]);
            for ink in [false, true] {
                let paper = if ink { white } else { lab };
                let out = invert_pixel(lab, paper, ink, &ctx, &p);
                let [l2, a2, b2] = linear_to_oklab(out[0], out[1], out[2]);
                let edge = gamut_edge(l2, h);
                if edge >= c {
                    continue;
                }
                let got = a2.hypot(b2);
                assert!(
                    (got / edge - 1.0).abs() < 0.01,
                    "hue {:.2}, L {l} -> {l2:.3}: chroma {got:.4}, gamut edge {edge:.4}",
                    h.to_degrees()
                );
            }
        }
    }
}
