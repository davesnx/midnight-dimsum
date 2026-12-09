//! `v0061` and `v0081`: flat shading and raised light panels, on synthetic
//! images, through the public API.

use midnight_dimsum::color::{DECODE, linear_to_oklab, luminance};
use midnight_dimsum::{Job, Rgba, Scratch, Settings, Transform};

const RULES: [Transform; 2] = [Transform::V0061, Transform::V0081];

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

    fn run(&self, t: Transform) -> Img {
        let mut scratch = Scratch::new();
        let img = Rgba::new(self.w, self.h, &self.data).expect("valid image");
        let mut job = Job::new(img, &Settings::default(), &mut scratch);
        let mut out = vec![0u8; self.data.len()];
        job.process(t, &mut out).expect("process");
        Img {
            w: self.w,
            h: self.h,
            data: out,
        }
    }
}

const INK: [u8; 3] = [20, 20, 20];
const PAGE: u8 = 245;
const CARD: (u32, u32, u32, u32) = (110, 290, 60, 180);
/// Width of the shadow around the card, px.
const SHADOW: u32 = 10;
/// Darkest shadow, next to the card.
const SHADOW_DARK: u8 = 233;

fn grey(v: u8) -> [u8; 3] {
    [v, v, v]
}

/// Lines of "words" (bars 3 px tall) every 12 px inside `x0..x1`, `y0..y1`.
fn is_text(x: u32, y: u32, x0: u32, x1: u32, y0: u32, y1: u32) -> bool {
    let inside = x >= x0 + 10 && x + 10 < x1 && y >= y0 + 10 && y + 10 < y1;
    inside && (y - y0) % 12 < 3 && (x * 7 / 5 + y) % 37 < 30
}

fn in_card(x: u32, y: u32) -> bool {
    let (x0, x1, y0, y1) = CARD;
    x >= x0 && x < x1 && y >= y0 && y < y1
}

/// Distance in px (Chebyshev) from a pixel outside the card to the card.
fn to_card(x: u32, y: u32) -> u32 {
    let (x0, x1, y0, y1) = CARD;
    let dx = x0.saturating_sub(x).max((x + 1).saturating_sub(x1));
    let dy = y0.saturating_sub(y).max((y + 1).saturating_sub(y1));
    dx.max(dy)
}

/// Off-white page with text, a white card with text, and a soft shadow
/// around the card that darkens the page to `SHADOW_DARK` next to it.
fn card_page() -> Img {
    let (w, h) = (400, 240);
    let (x0, x1, y0, y1) = CARD;
    Img::new(w, h, |x, y| {
        if in_card(x, y) {
            if is_text(x, y, x0, x1, y0, y1) {
                INK
            } else {
                grey(255)
            }
        } else if to_card(x, y) <= SHADOW {
            let t = (SHADOW + 1 - to_card(x, y)) as f64 / SHADOW as f64;
            let s = t * t * (3.0 - 2.0 * t);
            grey((PAGE as f64 - s * (PAGE - SHADOW_DARK) as f64).round() as u8)
        } else if (y < y0 - 2 * SHADOW || y >= y1 + 2 * SHADOW) && is_text(x, y, 0, w, 0, h) {
            INK
        } else {
            grey(PAGE)
        }
    })
}

fn level(c: [u8; 3]) -> i32 {
    *c.iter().max().expect("three channels") as i32
}

/// Lightest shadow pixel minus the page, and the card minus the page, in
/// sRGB levels.
fn glow_and_lift(out: &Img) -> (i32, i32) {
    let page = level(out.at(4, CARD.2 + 60));
    let mut glow = i32::MIN;
    for y in 0..out.h {
        for x in 0..out.w {
            if !in_card(x, y) && to_card(x, y) <= SHADOW {
                glow = glow.max(level(out.at(x, y)) - page);
            }
        }
    }
    let card = level(out.at(CARD.0 + 4, CARD.2 + 4));
    (glow, card - page)
}

#[test]
fn a_shadow_does_not_glow_and_a_white_card_stays_lighter_than_its_page() {
    let img = card_page();
    for t in RULES {
        let out = img.run(t);
        let (glow, lift) = glow_and_lift(&out);
        assert!(glow <= 2, "{t:?}: shadow {glow} levels above the page");
        assert!(lift >= 8, "{t:?}: card {lift} levels above the page");
    }
}

#[test]
fn the_card_is_one_flat_colour_and_its_text_is_readable() {
    let img = card_page();
    let (x0, x1, y0, y1) = CARD;
    let near_text = |x: u32, y: u32| {
        (x.saturating_sub(2)..=x + 2)
            .any(|xx| (y.saturating_sub(2)..=y + 2).any(|yy| img.at(xx, yy) == INK))
    };
    for t in RULES {
        let out = img.run(t);
        let fill: Vec<[u8; 3]> = (y0 + 2..y1 - 2)
            .flat_map(|y| (x0 + 2..x1 - 2).map(move |x| (x, y)))
            .filter(|&(x, y)| !near_text(x, y))
            .map(|(x, y)| out.at(x, y))
            .collect();
        for q in 0..3 {
            let lo = fill.iter().map(|c| c[q]).min().expect("card pixels");
            let hi = fill.iter().map(|c| c[q]).max().expect("card pixels");
            assert!(hi - lo <= 2, "{t:?}: card channel {q} spans {lo}..{hi}");
        }
        let card = out.lum(x0 + 4, y0 + 4);
        let core = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .find(|&(x, y)| {
                img.at(x, y) == INK && img.at(x, y - 1) == INK && img.at(x, y + 1) == INK
            })
            .expect("a text core");
        let text = out.lum(core.0, core.1);
        let contrast = (text.max(card) + 0.05) / (text.min(card) + 0.05);
        assert!(text > card, "{t:?}: text {:?}", out.at(core.0, core.1));
        assert!(contrast >= 4.5, "{t:?}: contrast {contrast}");
    }
}

#[test]
fn a_plain_text_page_is_left_as_the_version_without_the_rules() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        if is_text(x, y, 0, w, 0, h) {
            INK
        } else {
            grey(255)
        }
    });
    for (with, without) in [
        (Transform::V0061, Transform::V006),
        (Transform::V0081, Transform::V008),
    ] {
        assert!(
            img.run(with).data == img.run(without).data,
            "{with:?} differs from {without:?}"
        );
    }
}

#[test]
fn text_on_gradient_paper_inverts_without_bands() {
    let (w, h) = (240, 160);
    let img = Img::new(w, h, |x, y| {
        if is_text(x, y, 0, w, 0, h) {
            INK
        } else {
            let v = (255 - 40 * y / h) as u8;
            [v, v, (v as u32 * 97 / 100) as u8]
        }
    });
    let core = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .find(|&(x, y)| img.at(x, y) == INK && img.at(x, y + 1) == INK && img.at(x, y + 2) == INK)
        .map(|(x, y)| (x, y + 1))
        .expect("a text core");
    for t in RULES {
        let out = img.run(t);
        for y in [2, h / 2, h - 3] {
            assert!(
                out.lum(3, y) < 0.02,
                "{t:?}: paper at y {y}: {:?}",
                out.at(3, y)
            );
        }
        assert!(
            out.lum(core.0, core.1) > 0.1,
            "{t:?}: text {:?}",
            out.at(core.0, core.1)
        );
        for y in 1..h {
            let (a, b) = (level(out.at(3, y - 1)), level(out.at(3, y)));
            assert!((a - b).abs() <= 2, "{t:?}: step {a} -> {b} at y {y}");
        }
    }
}

/// Size of the full-size test image: larger than the mask (480 px on the
/// long side), so a mask cell spans 2.5 px.
const FULL: (u32, u32) = (1200, 630);
const OUTLINE: u8 = 229;
const HATCH: [u8; 3] = [0, 155, 80];

/// Signed distance in px from the edge of a card tilted by 4 degrees, with
/// rounded corners; negative inside.
fn card_edge(x: f64, y: f64) -> f64 {
    let (cx, cy, hw, hh, r) = (600.0, 315.0, 300.0, 160.0, 16.0);
    let (s, c) = 4f64.to_radians().sin_cos();
    let (dx, dy) = (x - cx, y - cy);
    let (u, v) = ((c * dx + s * dy).abs(), (c * dy - s * dx).abs());
    let (qx, qy) = (u - (hw - r), v - (hh - r));
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Signed distance in px from the edge of an upright oval (a stadium) on
/// the card; negative inside.
fn oval(x: f64, y: f64) -> f64 {
    let (cx, cy, half, r) = (846.0, 315.0, 50.0, 45.0);
    (x - cx).hypot(((y - cy).abs() - half).max(0.0)) - r
}

/// Inside the oval, the hatch lines: 4 px every 12 px.
fn hatch_line(y: u32) -> bool {
    y % 12 < 4
}

/// A white card with a 1 px grey outline, tilted and anti-aliased, with a
/// soft shadow on an off-white page; text on the card and on the page, and
/// a green outlined oval with hatch lines on the card.
fn tilted_card() -> Img {
    let (w, h) = FULL;
    Img::new(w, h, |x, y| {
        let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
        let d = card_edge(fx, fy);
        let page = if is_text(x, y, 0, w, 0, h) && !(70..560).contains(&y) {
            INK[0] as f64
        } else {
            let t = (d / 12.0).clamp(0.0, 1.0);
            PAGE as f64 - 12.0 * (1.0 - t).powi(2)
        };
        let o = oval(fx, fy);
        let card = if o.abs() < 3.5 || (o < 0.0 && hatch_line(y)) {
            HATCH
        } else if is_text(x, y, 340, 660, 200, 440) {
            INK
        } else {
            grey(255)
        };
        let inner = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
        let outer = (0.5 - d).clamp(0.0, 1.0);
        [0, 1, 2].map(|q| {
            let v =
                inner * card[q] as f64 + (outer - inner) * OUTLINE as f64 + (1.0 - outer) * page;
            v.round() as u8
        })
    })
}

#[test]
fn at_full_size_the_white_between_hatch_lines_takes_the_card_colour() {
    let img = tilted_card();
    for t in RULES {
        let out = img.run(t);
        let card = out.at(500, 160);
        let mut worst = (0, 0, 0);
        for y in 200..460 {
            for x in 790..900 {
                let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
                let clear = !hatch_line(y - 1) && !hatch_line(y) && !hatch_line(y + 1);
                if oval(fx, fy) < -6.0 && clear {
                    let off = (0..3)
                        .map(|q| (out.at(x, y)[q] as i32 - card[q] as i32).abs())
                        .max()
                        .expect("three channels");
                    worst = worst.max((off, x, y));
                }
            }
        }
        assert!(
            worst.0 <= 2,
            "{t:?}: {:?} at {:?}, card {card:?}",
            out.at(worst.1, worst.2),
            (worst.1, worst.2)
        );
    }
}

#[test]
fn at_full_size_a_tilted_card_edge_has_no_blocks() {
    let img = tilted_card();
    let (w, h) = FULL;
    for t in RULES {
        let out = img.run(t);
        let card = level(out.at(500, 160));
        let page = level(out.at(4, 300));
        let mut bad = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let d = card_edge(x as f64 + 0.5, y as f64 + 0.5);
                let v = level(out.at(x, y));
                let off = if (-8.0..=-2.0).contains(&d) && img.at(x, y) == grey(255) {
                    (v - card).abs() > 2
                } else if (2.0..4.0).contains(&d) {
                    v < page - 2
                } else if (4.0..=20.0).contains(&d) {
                    (v - page).abs() > 2
                } else {
                    false
                };
                if off {
                    bad.push((x, y, out.at(x, y)));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "{t:?}: card {card}, page {page}, {} pixels off, first {:?}",
            bad.len(),
            &bad[..bad.len().min(8)]
        );
    }
}

/// OKLab hue in degrees of an sRGB colour.
fn oklab_hue(c: [u8; 3]) -> f64 {
    let [r, g, b] = c.map(|v| DECODE[v as usize] as f64);
    let [_, a, b] = linear_to_oklab(r, g, b);
    b.atan2(a).to_degrees()
}

#[test]
fn colour_on_a_raised_card_keeps_its_hue() {
    const BLOCK: (u32, u32, u32, u32) = (150, 250, 100, 140);
    for fill in [[50, 30, 0], [30, 25, 0], [0, 0, 120]] {
        let page = card_page();
        let img = Img::new(page.w, page.h, |x, y| {
            let (x0, x1, y0, y1) = BLOCK;
            if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                fill
            } else {
                page.at(x, y)
            }
        });
        for (raised, flat) in [
            (Transform::V0061, Transform::V006),
            (Transform::V0081, Transform::V008),
        ] {
            let (x, y) = (BLOCK.0 + 50, BLOCK.2 + 20);
            let (up, down) = (img.run(raised).at(x, y), img.run(flat).at(x, y));
            let d = (oklab_hue(up) - oklab_hue(down)).abs();
            let d = d.min(360.0 - d);
            assert!(
                d < 2.0,
                "{fill:?} {raised:?}: {down:?} -> {up:?}, hue moves {d:.1} degrees"
            );
        }
    }
}
