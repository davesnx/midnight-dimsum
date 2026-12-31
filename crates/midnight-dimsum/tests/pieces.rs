//! The `v0010` to `v0013` transforms on synthetic images, through the public
//! API.

use midnight_dimsum::color::{DECODE, luminance};
use midnight_dimsum::context::Context;
use midnight_dimsum::elevation::Rules;
use midnight_dimsum::image::{Planes, decode, encode};
use midnight_dimsum::mask::{Lab, lab_planes};
use midnight_dimsum::metrics::metrics;
use midnight_dimsum::pieces::{confidence, v0010};
use midnight_dimsum::smart::{Kind, Layer, smart_with};
use midnight_dimsum::transforms::{Cache, Inverted, run};
use midnight_dimsum::{Job, Note, Rgba, Scratch, Settings, Transform};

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
        self.run_as(Transform::V0010)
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

#[test]
fn text_pages_invert_and_photos_are_dimmed() {
    let light = page(240, 160);
    let (out, inverted) = light.run();
    assert!(inverted > 0.9, "light page {inverted}");
    assert!(out.lum(120, 3) < 0.01, "paper {:?}", out.at(120, 3));

    let dark = Img::new(240, 160, |x, y| light.at(x, y).map(|c| 255 - c));
    let (out, inverted) = dark.run();
    assert_eq!(inverted, 0.0, "dark page");
    assert!(
        dark.pixels()
            .all(|(x, y)| out.lum(x, y) <= dark.lum(x, y) + 1e-3)
    );

    let px = photo(240, 180, 7);
    let pic = Img::new(240, 180, |x, y| px[(y * 240 + x) as usize]);
    let captioned = Img::new(240, 180, |x, y| {
        if is_text(x, y, 0, 240, 120, 180) {
            PAPER
        } else {
            pic.at(x, y)
        }
    });
    for (name, img) in [("photo", pic), ("text on a photo", captioned)] {
        let (out, inverted) = img.run();
        assert_eq!(inverted, 0.0, "{name}");
        assert_dimmed(&img, &out, |_, _| true);
    }
}

#[test]
fn the_same_decision_at_1x_and_2x() {
    let small = page(300, 200);
    let large = Img::new(600, 400, |x, y| small.at(x / 2, y / 2));
    let (a, b) = (small.run().1, large.run().1);
    assert!((a - b).abs() < 0.05, "1x {a} vs 2x {b}");
}

/// A text page with a photo, and paper with faint noise (as JPEG leaves it)
/// for 14 px around the photo.
fn noisy_page() -> (Img, impl Fn(u32, u32) -> bool) {
    let (w, h) = (320, 240);
    let within = |x: u32, y: u32, d: u32| x + d >= 100 && x < 220 + d && y + d >= 70 && y < 170 + d;
    let px = photo(120, 100, 11);
    let mut rand = noise(23);
    let faint: Vec<u8> = (0..w * h).map(|_| 255 - rand() / 24).collect();
    let img = Img::new(w, h, |x, y| {
        if within(x, y, 0) {
            px[((y - 70) * 120 + x - 100) as usize]
        } else if is_text(x, y, 0, w, 0, h) && !within(x, y, 16) {
            INK
        } else if within(x, y, 14) {
            [faint[(y * w + x) as usize]; 3]
        } else {
            PAPER
        }
    });
    (img, move |x, y| within(x, y, 12) && !within(x, y, 3))
}

#[test]
fn noisy_paper_next_to_a_photo_goes_with_its_page() {
    let (img, noisy) = noisy_page();
    let light = |t| {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.4, "page {inverted}");
        let ring: Vec<(u32, u32)> = img.pixels().filter(|&(x, y)| noisy(x, y)).collect();
        let light = ring.iter().filter(|&&(x, y)| out.lum(x, y) > 0.05).count();
        (light as f64 / ring.len() as f64, out)
    };
    let (share, out) = light(Transform::V0010);
    assert!(share < 0.02, "{share} of the noisy paper stays light");
    assert_dimmed(&img, &out, |x, y| {
        (102..218).contains(&x) && (72..168).contains(&y)
    });
    let (before, _) = light(Transform::V006);
    assert!(before > 0.5, "v006 leaves only {before} light");
}

#[test]
fn a_small_photo_icon_on_a_page_is_dimmed() {
    let (w, h) = (240, 160);
    let icon = |x: u32, y: u32| (20..32).contains(&x) && (40..52).contains(&y);
    let px = photo(12, 12, 3);
    let img = Img::new(w, h, |x, y| {
        if icon(x, y) {
            px[((y - 40) * 12 + x - 20) as usize]
        } else if is_text(x, y, 40, w, 0, h) {
            INK
        } else {
            PAPER
        }
    });
    let brighter = |t| {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.8, "page {inverted}");
        let up = |&(x, y): &(u32, u32)| icon(x, y) && out.lum(x, y) > img.lum(x, y) + 1e-3;
        (img.pixels().filter(up).count(), out)
    };
    let (count, out) = brighter(Transform::V0010);
    assert_eq!(count, 0, "brighter icon pixels");
    assert_dimmed(&img, &out, |x, y| {
        icon(x, y) && icon(x - 1, y - 1) && icon(x + 1, y + 1)
    });
    let (before, _) = brighter(Transform::V006);
    assert!(before > 0, "v006 already dims the icon");
}

#[test]
fn lines_in_the_colour_of_a_dark_frame_still_join_the_cells() {
    let frame = [24, 72, 112];
    let img = Img::new(300, 300, |x, y| {
        let (u, v) = (x.wrapping_sub(30), y.wrapping_sub(30));
        if u >= 240 || v >= 240 || u % 80 < 3 || v % 80 < 3 {
            frame
        } else if (u % 40).abs_diff(20) < 6 && (v % 40).abs_diff(20) < 2 {
            INK
        } else {
            PAPER
        }
    });
    let (out, _) = img.run();
    let cells = img.pixels().filter(|&(x, y)| img.at(x, y) == PAPER);
    let lum: Vec<f64> = cells.map(|(x, y)| out.lum(x, y)).collect();
    let light = lum.iter().filter(|&&l| l > 0.05).count() as f64 / lum.len() as f64;
    assert!(
        !(0.02..=0.98).contains(&light),
        "{light} of the cells is light"
    );
}

fn mix(a: [u8; 3], b: [u8; 3], share: f64) -> [u8; 3] {
    [0, 1, 2].map(|q| (a[q] as f64 * (1.0 - share) + b[q] as f64 * share).round() as u8)
}

fn radius(x: u32, y: u32, cx: f64, cy: f64) -> f64 {
    (x as f64 - cx).hypot(y as f64 - cy)
}

#[test]
fn paper_inside_a_ring_goes_with_its_page() {
    let (w, h) = (300, 220);
    let img = Img::new(w, h, |x, y| {
        let text = is_text(x, y, 0, w, 0, 60) || is_text(x, y, 0, w, 160, h);
        let grey = match ((y / 4) % 4, (x + y) % 2) {
            (0, 0) => 143,
            (0, _) => 137,
            _ => 140,
        };
        let ring = (4.5 - (radius(x, y, 150.0, 110.0) - 30.0).abs()).clamp(0.0, 1.0);
        mix(if text { INK } else { PAPER }, [grey; 3], ring)
    });
    let (out, _) = img.run();
    for (name, x, y) in [
        ("page", 20, 110),
        ("centre", 150, 110),
        ("centre", 140, 120),
    ] {
        assert!(out.lum(x, y) < 0.01, "{name} {:?}", out.at(x, y));
    }
}

#[test]
fn a_page_below_a_coloured_header_is_inverted_as_in_v006() {
    let (w, h) = (240, 240);
    let (header, paper) = ([76, 170, 98], [238; 3]);
    let img = Img::new(w, h, |x, y| {
        let r = radius(x, y, 120.0, 150.0);
        match y {
            0..60 if is_text(x, y, 0, w, 0, 60) => PAPER,
            0..60 => header,
            60 => mix(paper, header, 0.5),
            _ if r < 58.0 && is_text(x, y, 0, w, 60, h) => INK,
            _ => mix(paper, [193, 227, 216], (70.5 - r).clamp(0.0, 1.0)),
        }
    });
    for t in [Transform::V006, Transform::V0010] {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.9, "{t:?} inverts {inverted}");
        assert!(out.lum(5, 230) < 0.01, "{t:?} page {:?}", out.at(5, 230));
    }
}

/// Block letters, 5 x 7 cells, one row per string.
fn letter(c: char) -> [&'static str; 7] {
    match c {
        'N' => [
            "#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#",
        ],
        'O' => [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
        'T' => [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        ],
        'R' => [
            "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
        ],
        'A' => [
            ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
        'C' => [
            ".####", "#....", "#....", "#....", "#....", "#....", ".####",
        ],
        'K' => [
            "#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#",
        ],
        'E' => [
            "#####", "#....", "#....", "####.", "#....", "#....", "#####",
        ],
        _ => [
            ".....", ".....", ".....", ".....", ".....", ".....", ".....",
        ],
    }
}

/// `words` (text, left, top) in bold block letters, `cell` px per letter
/// cell, with a magenta fill and a dark outline 1.5 px wide on near-white
/// paper, drawn at 4x and averaged down as a meme caption is: every stroke
/// pixel is a mix.
fn outlined(w: u32, h: u32, words: &[(&str, u32, u32)], cell: f64) -> Img {
    const S: u32 = 4;
    let (fill, line, paper) = (
        [226.0, 60.0, 120.0],
        [110.0, 10.0, 50.0],
        [250.0, 247.0, 250.0],
    );
    let at = |x: f64, y: f64| {
        words.iter().any(|&(text, x0, y0)| {
            let (u, v) = ((x - x0 as f64) / cell, (y - y0 as f64) / cell);
            let (k, col) = ((u / 6.0).floor(), u.rem_euclid(6.0).floor() as usize);
            k >= 0.0 && (0.0..7.0).contains(&v) && col < 5 && {
                let c = text.chars().nth(k as usize).unwrap_or(' ');
                letter(c)[v as usize].as_bytes()[col] == b'#'
            }
        })
    };
    let reach = 1.5;
    Img::new(w, h, |x, y| {
        let mut sum = [0.0; 3];
        for sy in 0..S {
            for sx in 0..S {
                let (fx, fy) = (
                    x as f64 + (sx as f64 + 0.5) / S as f64,
                    y as f64 + (sy as f64 + 0.5) / S as f64,
                );
                let near = [
                    (-reach, 0.0),
                    (reach, 0.0),
                    (0.0, -reach),
                    (0.0, reach),
                    (-1.0, -1.0),
                    (1.0, 1.0),
                    (-1.0, 1.0),
                    (1.0, -1.0),
                ]
                .iter()
                .any(|&(dx, dy)| at(fx + dx, fy + dy));
                let c = if at(fx, fy) {
                    fill
                } else if near {
                    line
                } else {
                    paper
                };
                (0..3).for_each(|q| sum[q] += c[q]);
            }
        }
        sum.map(|v| (v / (S * S) as f64).round() as u8)
    })
}

/// A text page with one line that runs into a noisy photo, where a light
/// label carries 4 glyphs on the same baseline, `gap` px past the last page
/// glyph. Returns the image and the box of the photo.
fn line_into_photo(gap: u32) -> (Img, (u32, u32, u32, u32)) {
    let (w, h) = (480, 240);
    let mut px = vec![[255u8; 3]; (w * h) as usize];
    let mut rect = |x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]| {
        for y in y0..y1 {
            for x in x0..x1 {
                px[(y * w + x) as usize] = c;
            }
        }
    };
    let mut glyphs = Vec::new();
    let mut glyph = |x: u32, y: u32, k: u32| glyphs.push((x, y, k));
    let baseline = 110;
    for k in 0..8 {
        glyph(40 + 13 * k, baseline, k);
    }
    let end = 40 + 13 * 7 + 9;
    let photo = (end + gap, 85, end + gap + 110, 145);
    for y in [20, 45, 70, 150, 175, 200] {
        for k in 0..30 {
            glyph(40 + 13 * k, y, k);
        }
    }
    for k in 0..8 {
        glyph(photo.2 + 10 + 13 * k, baseline, k);
    }
    let mut rand = noise(7);
    for y in photo.1..photo.3 {
        for x in photo.0..photo.2 {
            let v = 90 + rand() as u32 * 90 / 256;
            rect(
                x,
                y,
                x + 1,
                y + 1,
                [v as u8, (v * 4 / 5) as u8, (v * 3 / 5) as u8],
            );
        }
    }
    for y in baseline - 8..baseline + 22 {
        for x in photo.0 + 1..photo.0 + 66 {
            let n = rand() / 64;
            rect(x, y, x + 1, y + 1, [240 - n, 240 - n, 235 - n]);
        }
    }
    for k in 0..4 {
        glyph(photo.0 + 3 + 13 * k, baseline, k + 1);
    }
    for (x, y, k) in glyphs {
        rect(x, y, x + 2, y + 14, INK);
        match k % 3 {
            0 => {
                rect(x + 7, y, x + 9, y + 14, INK);
                rect(x, y + 6, x + 9, y + 8, INK);
            }
            1 => {
                rect(x, y, x + 9, y + 2, INK);
                rect(x, y + 12, x + 9, y + 14, INK);
                rect(x + 7, y, x + 9, y + 14, INK);
            }
            _ => {
                rect(x, y, x + 9, y + 2, INK);
                rect(x, y + 6, x + 7, y + 8, INK);
            }
        }
    }
    (Img::new(w, h, |x, y| px[(y * w + x) as usize]), photo)
}

#[test]
fn a_line_across_a_fade_keeps_its_contrast() {
    let img = Img::new(320, 200, |x, y| {
        if (40..280).contains(&x) && (60..74).contains(&y) && (x - 40) % 12 < 10 {
            let glyph = letter(if (x - 40) % 24 < 12 { 'E' } else { 'T' });
            if glyph[(y as usize - 60) / 2].as_bytes()[((x - 40) % 12 / 2) as usize] == b'#' {
                return INK;
            }
        }
        if x >= 170 && y >= 66 {
            let v = 210 - (3 * (y - 66)).min(155) as u8;
            [v, v + 5, v + 10]
        } else if is_text(x, y, 0, 160, 85, 200) {
            INK
        } else {
            PAPER
        }
    });
    let (out, _) = img.run_as(Transform::V0013);
    for y in 60..74 {
        for x in 40..278 {
            let v = out.at(x, y)[1];
            if img.at(x, y) == INK {
                assert!(v > 100, "ink at {x},{y}: {v}");
            } else {
                assert!(v < 60, "paper at {x},{y}: {v}");
            }
        }
    }
}

#[test]
fn a_page_line_does_not_reach_into_a_photo() {
    let (img, (x0, y0, x1, y1)) = line_into_photo(2);
    let (before, _) = img.run_as(Transform::V0010);
    let (after, inverted) = img.run_as(Transform::V0011);
    assert!(inverted > 0.5, "page {inverted}");
    let changed = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| before.at(x, y) != after.at(x, y))
        .count();
    assert_eq!(changed, 0, "photo pixels changed by v0011");
}

#[test]
fn a_faint_seam_in_the_paper_does_not_split_a_caption() {
    let words = [("NO", 20, 40), ("TRACK", 58, 40), ("NO", 142, 40)];
    let caption = outlined(240, 200, &words, 2.6);
    let img = Img::new(240, 200, |x, y| {
        let c = caption.at(x, y);
        if x == 53 { c.map(|v| v - 5) } else { c }
    });
    let (out, _) = img.run_as(Transform::V0013);
    for (word, left, _) in words {
        let right = left + (6.0 * word.len() as f64 * 2.6) as u32;
        let fill: Vec<_> = img
            .pixels()
            .filter(|&(x, y)| (left..right).contains(&x) && img.at(x, y) == [226, 60, 120])
            .map(|(x, y)| out.lum(x, y))
            .collect();
        let mean = fill.iter().sum::<f64>() / fill.len() as f64;
        assert!(mean > 0.1, "{word} at {left}: {mean}");
    }
}

#[test]
fn aligned_photo_icons_across_a_faint_seam_stay_dimmed() {
    let px = photo(12, 12, 3);
    let icons =
        |x: u32, y: u32| (20..71).contains(&x) && (x - 20) % 17 < 12 && (40..52).contains(&y);
    let img = Img::new(240, 160, |x, y| {
        if icons(x, y) {
            px[((y - 40) * 12 + (x - 20) % 17) as usize]
        } else if is_text(x, y, 80, 240, 0, 160) {
            INK
        } else if x == 34 {
            [250; 3]
        } else {
            PAPER
        }
    });
    let (out, _) = img.run_as(Transform::V0013);
    assert_dimmed(&img, &out, icons);
}

#[test]
fn an_outlined_caption_gets_one_treatment() {
    let words = [
        ("NO", 20, 40),
        ("TRACK", 56, 40),
        ("NO", 138, 40),
        ("CAKE", 174, 40),
    ];
    let img = outlined(320, 200, &words, 2.6);
    let spread = |t| {
        let (out, inverted) = img.run_as(t);
        assert!(inverted > 0.8, "{t:?} page {inverted}");
        let means: Vec<f64> = words
            .iter()
            .map(|&(text, x0, _)| {
                let x1 = x0 + (6.0 * text.len() as f64 * 2.6) as u32;
                let fill: Vec<f64> = (38..60)
                    .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                    .filter(|&(x, y)| img.at(x, y) == [226, 60, 120])
                    .map(|(x, y)| out.lum(x, y))
                    .collect();
                fill.iter().sum::<f64>() / fill.len() as f64
            })
            .collect();
        let (lo, hi) = means
            .iter()
            .fold((f64::MAX, 0f64), |(lo, hi), &m| (lo.min(m), hi.max(m)));
        (hi / lo, means)
    };
    let (before, means) = spread(Transform::V0010);
    assert!(
        before > 1.5,
        "v0010 already treats the words alike: {means:?}"
    );
    let (after, means) = spread(Transform::V0011);
    assert!(after < 1.1, "words treated apart: {means:?}");
}

/// A text page with `draw` above the text, each pixel the mean of 16 samples.
fn drawing(draw: impl Fn(f64, f64) -> [u8; 3]) -> Img {
    Img::new(320, 240, |x, y| {
        if is_text(x, y, 0, 320, 140, 240) {
            return INK;
        }
        let mut sum = [0.0; 3];
        for k in 0..16 {
            let (dx, dy) = ((k % 4) as f64 / 4.0 + 0.125, (k / 4) as f64 / 4.0 + 0.125);
            let c = draw(x as f64 + dx, y as f64 + dy);
            (0..3).for_each(|q| sum[q] += c[q] as f64 / 16.0);
        }
        sum.map(|v: f64| v.round() as u8)
    })
}

const BLUE: [u8; 3] = [102, 153, 247];

/// A blue disc of radius 45 with a black outline `line` px wide.
fn outlined_disc(line: f64) -> Img {
    drawing(|x, y| match (x - 100.0).hypot(y - 75.0) {
        r if r < 45.0 => BLUE,
        r if r < 45.0 + line => [0, 0, 0],
        _ => PAPER,
    })
}

#[test]
fn an_outline_round_a_coloured_fill_has_no_gaps() {
    let img = outlined_disc(2.0);
    let weakest = |t| {
        let (out, _) = img.run_as(t);
        assert!(out.lum(160, 10) < 0.01, "{t:?} page {:?}", out.at(160, 10));
        (0..180)
            .map(|k| {
                let (s, c) = (k as f64 / 90.0 * std::f64::consts::PI).sin_cos();
                (0..6)
                    .map(|j| 44.5 + j as f64 * 0.5)
                    .map(|r| out.lum((100.0 + r * c) as u32, (75.0 + r * s) as u32))
                    .fold(0.0, f64::max)
            })
            .fold(f64::MAX, f64::min)
    };
    let before = weakest(Transform::V0011);
    assert!(before < 0.1, "v0011 already draws it whole: {before}");
    let after = weakest(Transform::V0012);
    assert!(after > 0.2, "gap in the outline: {after}");
}

#[test]
fn an_edge_between_two_colours_fades_from_one_to_the_other() {
    let img = outlined_disc(3.0);
    let worst = |t| {
        let (out, _) = img.run_as(t);
        let (fill, line) = (out.at(100, 75), out.at(146, 75));
        assert!(line[0] > fill[0], "{t:?} line {line:?} fill {fill:?}");
        img.pixels()
            .filter(|&(x, y)| (x as f64 + 0.5 - 100.0).hypot(y as f64 + 0.5 - 75.0) < 46.5)
            .map(|(x, y)| {
                let share = 1.0 - img.at(x, y)[2] as f64 / BLUE[2] as f64;
                (0..3)
                    .map(|q| {
                        let (a, b) = (fill[q] as f64, line[q] as f64);
                        (out.at(x, y)[q] as f64 - a - share * (b - a)).abs()
                    })
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max)
    };
    let before = worst(Transform::V0011);
    assert!(before > 30.0, "v0011 already fades: {before}");
    let after = worst(Transform::V0012);
    assert!(after < 8.0, "edge pixel off the fade by {after}");
}

#[test]
fn a_dark_shape_beside_a_dimmed_one_has_no_bites() {
    const HAIR: [u8; 3] = [80, 50, 40];
    let img = Img::new(320, 240, |x, y| {
        if is_text(x, y, 0, 320, 140, 240) {
            INK
        } else if (60..68).contains(&x) && (40..110).contains(&y) {
            HAIR
        } else if (68..100).contains(&x) && (60..84).contains(&y) {
            [200, 120, 80]
        } else {
            PAPER
        }
    });
    let dark = |t| {
        let (out, _) = img.run_as(t);
        assert!(out.lum(62, 45) > 0.1, "{t:?} hair {:?}", out.at(62, 45));
        img.pixels()
            .filter(|&(x, y)| img.at(x, y) == HAIR && out.lum(x, y) < 0.05)
            .count()
    };
    assert!(dark(Transform::V0011) > 0, "v0011 already has no bites");
    assert_eq!(dark(Transform::V0012), 0, "dimmed pixels in the hair");
}

#[test]
fn a_thin_axis_under_a_pale_fill_keeps_its_weight() {
    const AXIS: [u8; 3] = [228, 227, 235];
    const SOFT: [u8; 3] = [234, 234, 237];
    let img = Img::new(320, 240, |x, y| {
        if is_text(x, y, 0, 320, 140, 240) {
            return INK;
        }
        match (y, (40..280).contains(&x)) {
            (60..66, true) => [136, 83, 255],
            (66..76, true) => [230, 222, 250],
            (76, true) => AXIS,
            (77, true) => SOFT,
            _ => PAPER,
        }
    });
    let faintest = |t| {
        let (out, _) = img.run_as(t);
        let axis = out.at(160, 76)[0] as f64;
        assert!(axis > 30.0, "{t:?} axis {axis}");
        (44..276)
            .map(|x| out.at(x, 77)[0] as f64 / axis)
            .fold(f64::MAX, f64::min)
    };
    let before = faintest(Transform::V0011);
    assert!(before < 0.6, "v0011 already keeps it: {before}");
    let after = faintest(Transform::V0012);
    assert!(after > 0.7, "axis faded to {after} of its weight");
}

#[test]
fn a_mostly_dimmed_shape_has_no_inverted_specks() {
    const HAIR: [u8; 3] = [80, 50, 40];
    let img = Img::new(320, 240, |x, y| {
        if is_text(x, y, 0, 320, 140, 240) {
            INK
        } else if (60..63).contains(&x) && (40..110).contains(&y) {
            HAIR
        } else if (63..119).contains(&x) && (60..102).contains(&y) {
            [200, 120, 80]
        } else {
            PAPER
        }
    });
    let light = |t| {
        let (out, _) = img.run_as(t);
        assert!(out.lum(61, 80) < 0.05, "{t:?} hair {:?}", out.at(61, 80));
        img.pixels()
            .filter(|&(x, y)| img.at(x, y) == HAIR && out.lum(x, y) > 0.05)
            .count()
    };
    assert!(light(Transform::V0011) > 0, "v0011 already has no specks");
    assert_eq!(light(Transform::V0012), 0, "inverted pixels in the hair");
}

#[test]
fn a_dark_part_of_a_dimmed_figure_is_dimmed_with_it() {
    let img = Img::new(320, 240, |x, y| {
        if is_text(x, y, 0, 320, 140, 240) {
            return INK;
        }
        match (x, y) {
            (40..60, 30..100) => [40, 30, 30],
            (60..140, 70..130) => [200, 120, 80],
            _ => PAPER,
        }
    });
    let lighter = |t| {
        let (out, _) = img.run_as(t);
        out.lum(50, 40) > img.lum(50, 40)
    };
    assert!(lighter(Transform::V0012), "v0012 already dims the hair");
    assert!(!lighter(Transform::V0013), "hair lighter than it was");
}

#[test]
fn a_caption_on_uneven_paper_is_dimmed_with_it() {
    let words = [
        ("NO", 20, 40),
        ("TRACK", 56, 40),
        ("NO", 138, 40),
        ("CAKE", 174, 40),
    ];
    let clean = outlined(320, 200, &words, 2.6);
    let mut next = noise(7);
    let grain: Vec<u8> = clean.pixels().map(|_| next() % 2).collect();
    let img = Img::new(320, 200, |x, y| match clean.at(x, y) {
        [250, 247, 250] => [110 + grain[(y * 320 + x) as usize]; 3],
        c => c,
    });
    let rgba = Rgba::new(img.w, img.h, &img.data).expect("valid image");
    let run = |t| {
        let mut scratch = Scratch::new();
        let mut out = vec![0u8; img.data.len()];
        let mut job = Job::new(rgba, &Settings::default(), &mut scratch);
        let outcome = job.dim(t, &mut out).expect("dim");
        (out, outcome)
    };
    let (dimmed, plain) = run(Transform::TextInvert);
    let photo = |t| {
        let (out, outcome) = run(t);
        assert!(out == dimmed, "{t:?} is not the plain dim");
        assert_eq!((outcome.cap, outcome.gain), (plain.cap, plain.gain));
        match outcome.note {
            Some(Note::Smart {
                surfaces: 0, photo, ..
            }) => photo,
            note => panic!("{t:?} note {note:?}"),
        }
    };
    let mut planes = Planes::default();
    decode(rgba, &mut planes);
    let kind = confidence(&planes, rgba).kind;
    let pictures = kind.iter().filter(|&&k| k == Kind::Photo).count();
    assert!(pictures > 0, "no letter is a picture");
    assert_eq!(photo(Transform::V0010), pictures as f64 / kind.len() as f64);
    assert_eq!(
        photo(Transform::V0011),
        0.0,
        "letters on a line as pictures"
    );
}

/// What `f` makes of the planes of `input`.
fn on_planes<T>(input: &Img, f: impl FnOnce(&Planes, Cache<'_>) -> T) -> T {
    let img = Rgba::new(input.w, input.h, &input.data).expect("rgba");
    let (mut p, mut lab) = (Planes::default(), Lab::default());
    decode(img, &mut p);
    lab_planes(&p, &mut lab);
    let cache = Cache {
        img,
        lab: &lab,
        region: None,
        inverted: &Inverted::default(),
    };
    f(&p, cache)
}

#[test]
fn a_page_dimmed_from_its_bytes_equals_one_dimmed_on_planes() {
    let input = Img::new(64, 48, |x, y| {
        if x % 7 < 2 && y % 12 < 6 {
            [30; 3]
        } else {
            [250; 3]
        }
    });
    let img = Rgba::new(input.w, input.h, &input.data).expect("rgba");
    let settings = Settings::default();
    let ctx = Context::new(&settings);
    for t in [
        Transform::V0010,
        Transform::V0011,
        Transform::V0012,
        Transform::V0013,
    ] {
        let (want, scores) = on_planes(&input, |p, cache| {
            let o = run(t, p, &ctx, Some(cache));
            let scores = metrics(&o.planes, cache.lab, &ctx, 0.5);
            (o, scores)
        });
        let mut bytes = vec![0; input.data.len()];
        encode(&want.planes, &mut bytes);
        let (mut scratch, mut out) = (Scratch::new(), vec![0; input.data.len()]);
        let mut job = Job::new(img, &settings, &mut scratch);
        let got = job.dim(t, &mut out).expect("dim");
        assert!(
            matches!(got.note, Some(Note::Smart { surfaces: 0, .. })),
            "{t:?}"
        );
        assert!(out == bytes, "{t:?}");
        assert_eq!(
            (got.cap, got.gain, got.note),
            (want.cap, want.gain, want.note),
            "{t:?}"
        );
        assert_eq!(job.metrics(0.5), scores, "{t:?}");
    }
}

#[test]
fn a_surface_skipped_for_its_colours_is_one_that_stays_dimmed() {
    let picture = photo(40, 80, 5);
    let settings = Settings::default();
    let faint = Settings {
        dark_max: 0.01,
        k: 0.0,
        ..settings
    };
    let unknown = Settings {
        dark_max: f64::NAN,
        ..settings
    };
    for (settings, dots, paper, ink) in [
        (settings, 0, 200, 0),
        (settings, 0, 60, 0),
        (unknown, 0, 130, 0),
        (faint, 220, 220, 0),
    ] {
        let input = Img::new(960, 80, |x, y| {
            if x < 40 {
                picture[(y * 40 + x) as usize]
            } else if (120..840).contains(&x) && x % 24 < 4 && (40..56).contains(&y) {
                [ink; 3]
            } else if x % 2 == 0 && y % 2 == 0 {
                [dots; 3]
            } else {
                [paper; 3]
            }
        });
        let ctx = Context::new(&settings);
        let (got, want) = on_planes(&input, |p, cache| {
            let c = confidence(p, cache.img);
            let want = smart_with(p, &ctx, cache, Layer::Oklab, Rules::OFF, &c);
            (v0010(p, &ctx, cache), want)
        });
        let bits = |v: &[f32]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(got.note, want.note, "{dots} {paper} {ink}");
        assert!(
            bits(&got.planes.r) == bits(&want.planes.r),
            "{dots} {paper} {ink}"
        );
    }
}
