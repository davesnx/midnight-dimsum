//! The `surfaces` transform on synthetic images, through the public API.

use midnight_dimsum::color::{DECODE, luminance, srgb_to_linear};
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

    fn lum(&self, x: u32, y: u32) -> f64 {
        let [r, g, b] = self.at(x, y).map(|c| DECODE[c as usize] as f64);
        luminance(r, g, b)
    }

    fn mean_lum(&self) -> f64 {
        let mut sum = 0.0;
        for y in 0..self.h {
            for x in 0..self.w {
                sum += self.lum(x, y);
            }
        }
        sum / (self.w * self.h) as f64
    }

    fn run(&self, t: Transform) -> (Img, Option<Note>) {
        let mut scratch = Scratch::new();
        let img = Rgba::new(self.w, self.h, &self.data).expect("valid image");
        let mut job = Job::new(img, &Settings::default(), &mut scratch);
        let mut out = vec![0u8; self.data.len()];
        let outcome = job.dim(t, &mut out).expect("dim");
        let img = Img {
            w: self.w,
            h: self.h,
            data: out,
        };
        (img, outcome.note)
    }
}

const PAPER: [u8; 3] = [255, 255, 255];
const INK: [u8; 3] = [20, 20, 20];

/// Lines of "words" (dark bars 2 px tall) every 12 px inside `x0..x1`,
/// `y0..y1`.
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

/// A pixel of text and a pixel of paper of [`page`].
fn text_and_paper(img: &Img) -> ((u32, u32), (u32, u32)) {
    let text = (0..img.h)
        .flat_map(|y| (0..img.w).map(move |x| (x, y)))
        .find(|&(x, y)| img.at(x, y) == INK && img.at(x + 1, y) == INK && img.at(x, y + 1) == INK)
        .expect("a text pixel");
    (text, (img.w / 2, 3))
}

#[test]
fn page_turns_dark_with_light_text() {
    let img = page(240, 160);
    let ((tx, ty), (px, py)) = text_and_paper(&img);
    let (out, note) = img.run(Transform::Surfaces);
    let paper = out.at(px, py);
    let text = out.at(tx, ty);
    assert!(paper.iter().all(|&c| c <= 12), "paper {paper:?}");
    assert!(text.iter().all(|&c| c >= 80), "text {text:?}");
    let Some(Note::Surfaces { inverted, .. }) = note else {
        panic!("note {note:?}");
    };
    assert!(inverted > 0.9, "inverted share {inverted}");
}

#[test]
fn photos_are_dimmed_not_inverted() {
    let mut s = 12345u32;
    let mut rand = move || {
        s = s.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        (s >> 16) as u8
    };
    let noise: Vec<[u8; 3]> = (0..200 * 150).map(|_| [rand(), rand(), rand()]).collect();
    let noise = Img::new(200, 150, |x, y| noise[(y * 200 + x) as usize]);
    let gradient = Img::new(256, 120, |x, y| {
        [x as u8, (x / 2 + y) as u8, 255 - (x as u8)]
    });
    for img in [noise, gradient] {
        let (out, note) = img.run(Transform::Surfaces);
        let mut pixels: Vec<(f64, f64)> = Vec::new();
        for y in 0..img.h {
            for x in 0..img.w {
                let (a, b) = (img.lum(x, y), out.lum(x, y));
                assert!(b <= a + 1e-3, "({x}, {y}) brighter: {a} -> {b}");
                pixels.push((a, b));
            }
        }
        pixels.sort_by(|p, q| p.0.total_cmp(&q.0));
        let tenth = pixels.len() / 10;
        let mean = |s: &[(f64, f64)]| s.iter().map(|p| p.1).sum::<f64>() / s.len() as f64;
        let (dark, bright) = (
            mean(&pixels[..tenth]),
            mean(&pixels[pixels.len() - tenth..]),
        );
        assert!(bright > dark, "bright {bright} not above dark {dark}");
        let Some(Note::Surfaces { inverted, .. }) = note else {
            panic!("note {note:?}");
        };
        assert_eq!(inverted, 0.0);
    }
}

#[test]
fn framed_page_still_turns_dark() {
    let (w, h, frame) = (240, 160, 6);
    let inner = page(w - 2 * frame, h - 2 * frame);
    let img = Img::new(w, h, |x, y| {
        let inside = x >= frame && y >= frame && x < w - frame && y < h - frame;
        if inside {
            inner.at(x - frame, y - frame)
        } else {
            [30, 30, 30]
        }
    });
    let (px, py) = (w / 2, frame + 3);
    assert_eq!(img.at(px, py), PAPER);
    let (out, _) = img.run(Transform::Surfaces);
    let paper = out.at(px, py);
    assert!(paper.iter().all(|&c| c <= 12), "surfaces paper {paper:?}");
    let (old, _) = img.run(Transform::TextInvert);
    let paper = old.at(px, py);
    assert!(paper.iter().all(|&c| c >= 60), "textInvert paper {paper:?}");
}

#[test]
fn text_on_a_card_and_on_a_grey_page_comes_out_lighter() {
    let (w, h) = (240, 200);
    let card = (60, 180, 50, 150);
    let in_card = |x: u32, y: u32| x >= card.0 && x < card.1 && y >= card.2 && y < card.3;
    let img = Img::new(w, h, |x, y| {
        if in_card(x, y) {
            if is_text(x, y, card.0, card.1, card.2, card.3) {
                INK
            } else {
                PAPER
            }
        } else if is_text(x, y, 0, w, 0, h) && !(x + 4 >= card.0 && x < card.1 + 4) {
            INK
        } else {
            [128, 128, 128]
        }
    });
    let (out, _) = img.run(Transform::Surfaces);
    let find = |want: [u8; 3], card_side: bool| {
        (8..h - 8)
            .flat_map(|y| (8..w - 8).map(move |x| (x, y)))
            .find(|&(x, y)| {
                in_card(x, y) == card_side
                    && (0..3).all(|d| img.at(x + d, y) == want && img.at(x, y + d % 2) == want)
            })
            .expect("pixel")
    };
    for card_side in [true, false] {
        let surface = if card_side { PAPER } else { [128, 128, 128] };
        let (tx, ty) = find(INK, card_side);
        let (sx, sy) = find(surface, card_side);
        let (text, back) = (out.lum(tx, ty), out.lum(sx, sy));
        assert!(
            text > back,
            "card {card_side}: text {:?} not lighter than surface {:?}",
            out.at(tx, ty),
            out.at(sx, sy)
        );
    }
}

#[test]
fn result_does_not_depend_on_scale() {
    let small = page(240, 160);
    let large = Img::new(480, 320, |x, y| small.at(x / 2, y / 2));
    let a = small.run(Transform::Surfaces).0.mean_lum();
    let b = large.run(Transform::Surfaces).0.mean_lum();
    assert!((a - b).abs() / a.max(b) < 0.02, "1x {a} vs 2x {b}");
}

#[test]
fn agreement_keeps_a_clean_page_inverted() {
    let img = page(240, 160);
    let ((tx, ty), (px, py)) = text_and_paper(&img);
    let (out, note) = img.run(Transform::SurfacesAgree);
    let paper = out.at(px, py);
    let text = out.at(tx, ty);
    assert!(paper.iter().all(|&c| c <= 12), "paper {paper:?}");
    assert!(text.iter().all(|&c| c >= 80), "text {text:?}");
    let Some(Note::Surfaces { inverted, .. }) = note else {
        panic!("note {note:?}");
    };
    assert!(inverted > 0.9, "inverted share {inverted}");
}

#[test]
fn page_with_ink_only_at_its_edge_is_dimmed_whole() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        let word = (40..200).contains(&x) && (3..5).contains(&y) && (x * 7 / 5) % 37 < 30;
        if word { INK } else { PAPER }
    });
    let (out, _) = img.run(Transform::Surfaces);
    let paper = out.at(w / 2, h / 2);
    assert!(paper.iter().all(|&c| c <= 12), "surfaces paper {paper:?}");
    let (out, note) = img.run(Transform::SurfacesAgree);
    let Some(Note::Surfaces { inverted, .. }) = note else {
        panic!("note {note:?}");
    };
    assert_eq!(inverted, 0.0);
    let dimmed = out.at(w / 2, h / 2);
    assert!(dimmed.iter().all(|&c| c >= 60), "agree paper {dimmed:?}");
    for y in 0..h {
        for x in 0..w {
            if img.at(x, y) == PAPER {
                assert_eq!(out.at(x, y), dimmed, "paper at ({x}, {y})");
            }
        }
    }
}

#[test]
fn grey_puts_white_at_the_text_level_and_lower_when_the_image_is_mostly_white() {
    let s = Settings::default();
    let near = |got: [u8; 3], level: f64| {
        let want = (level * 255.0).round() as u8;
        assert!(
            got.iter().all(|&c| c.abs_diff(want) <= 8),
            "{got:?} vs {want}"
        );
    };
    let patch = Img::new(120, 80, |x, _| if x < 12 { PAPER } else { [0, 0, 0] });
    let (out, _) = patch.run(Transform::Grey);
    near(out.at(6, 40), s.brightness);
    assert_eq!(out.at(90, 40), [0, 0, 0]);
    let sheet = Img::new(120, 80, |x, _| if x < 114 { PAPER } else { [0, 0, 0] });
    let (out, _) = sheet.run(Transform::Grey);
    near(out.at(30, 40), s.white_mostly);
    assert_eq!(out.at(118, 40), [0, 0, 0]);
}

#[test]
fn invert_all_darkens_the_page_and_caps_the_text() {
    let img = page(240, 160);
    let ((tx, ty), (px, py)) = text_and_paper(&img);
    let (out, _) = img.run(Transform::InvertAll);
    let paper = out.at(px, py);
    assert!(paper.iter().all(|&c| c <= 12), "paper {paper:?}");
    let cap = srgb_to_linear(Settings::default().brightness);
    let text = out.lum(tx, ty);
    assert!(
        text > 0.1 && text <= cap + 1e-3,
        "text {:?}",
        out.at(tx, ty)
    );
    for y in 0..img.h {
        for x in 0..img.w {
            assert!(out.lum(x, y) <= cap + 1e-3, "({x}, {y}) {:?}", out.at(x, y));
        }
    }
}

#[test]
fn whole_is_invert_all_on_a_page_and_grey_on_a_photo() {
    let text = Img::new(240, 160, |x, y| {
        if is_text(x, y, 0, 240, 0, 160) && y % 24 == 0 {
            INK
        } else {
            PAPER
        }
    });
    let mut s = 12345u32;
    let mut rand = move || {
        s = s.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        (s >> 16) as u8
    };
    let noise: Vec<[u8; 3]> = (0..240 * 160).map(|_| [rand(), rand(), rand()]).collect();
    let half = Img::new(240, 160, |x, y| {
        if x < 120 {
            noise[(y * 240 + x) as usize]
        } else {
            text.at(x, y)
        }
    });
    let (whole, note) = text.run(Transform::Whole);
    assert_eq!(whole.data, text.run(Transform::InvertAll).0.data);
    assert!(
        matches!(note, Some(Note::Whole { inverted: true, .. })),
        "{note:?}"
    );
    let (whole, note) = half.run(Transform::Whole);
    assert_eq!(whole.data, half.run(Transform::Grey).0.data);
    assert!(
        matches!(
            note,
            Some(Note::Whole {
                inverted: false,
                ..
            })
        ),
        "{note:?}"
    );
}

#[test]
fn whole_greys_a_comic_panel_that_is_all_page() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        let fill = [(50, 50), (110, 110), (60, 120)].iter().any(|&(cx, cy)| {
            let (dx, dy) = (x as i32 - cx, y as i32 - cy);
            dx * dx + dy * dy < 22 * 22
        });
        if fill {
            [0, 0, 0]
        } else if (150..220).contains(&x) && (30..130).contains(&y) && (x + y) % 4 == 0 {
            [60, 60, 60]
        } else {
            PAPER
        }
    });
    let (out, note) = img.run(Transform::Whole);
    let Some(Note::Whole { inverted, page }) = note else {
        panic!("note {note:?}");
    };
    assert!(
        page >= 0.97 && !inverted,
        "page {page}, inverted {inverted}"
    );
    assert_eq!(out.data, img.run(Transform::Grey).0.data);
}
