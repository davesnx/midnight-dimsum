//! `v008grey`: the whites of v0.0.8 become a tinted grey that follows the
//! page background.

use midnight_dimsum::color::{DECODE, linear_to_oklab, luminance};
use midnight_dimsum::context::Context;
use midnight_dimsum::image::{Planes, decode};
use midnight_dimsum::soft_white::{SoftWhiteParams, soft_white};
use midnight_dimsum::{Job, LumMode, Rgb8, Rgba, Scratch, Settings, Transform};

const BLACK: [u8; 3] = [0, 0, 0];
const X_DIM: [u8; 3] = [0x15, 0x20, 0x2b];
const WARM: [u8; 3] = [0x1f, 0x1a, 0x14];
const W: u32 = 240;
const H: u32 = 160;

fn settings(bg: [u8; 3]) -> Settings {
    Settings {
        bg: Rgb8(bg),
        ..Settings::default()
    }
}

fn linear(c: &[u8]) -> [f64; 3] {
    [c[0], c[1], c[2]].map(|v| DECODE[v as usize] as f64)
}

fn y(c: &[u8]) -> f64 {
    let [r, g, b] = linear(c);
    luminance(r, g, b)
}

fn ab(c: &[u8]) -> [f64; 2] {
    let [r, g, b] = linear(c);
    let [_, a, b] = linear_to_oklab(r, g, b);
    [a, b]
}

fn chroma(c: &[u8]) -> f64 {
    let [a, b] = ab(c);
    a.hypot(b)
}

fn contrast(a: &[u8], b: &[u8]) -> f64 {
    (y(a).max(y(b)) + 0.05) / (y(a).min(y(b)) + 0.05)
}

fn image(colour: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .flat_map(|(x, y)| colour(x, y))
        .collect()
}

fn is_text(x: u32, y: u32) -> bool {
    x >= 8 && x + 8 < W && y >= 8 && y + 8 < H && y % 12 < 3 && (x * 7 / 5 + y) % 37 < 30
}

/// Text of colour `ink` on `paper`.
fn page(paper: [u8; 3], ink: [u8; 3]) -> Vec<u8> {
    image(|x, y| {
        let [r, g, b] = if is_text(x, y) { ink } else { paper };
        [r, g, b, 255]
    })
}

fn run(data: &[u8], s: &Settings, t: Transform) -> Vec<u8> {
    let mut scratch = Scratch::new();
    let mut out = vec![0u8; data.len()];
    Job::new(Rgba::new(W, H, data).expect("image"), s, &mut scratch)
        .process(t, &mut out)
        .expect("process");
    out
}

fn lightest(out: &[u8]) -> &[u8] {
    out.chunks_exact(4)
        .max_by(|a, b| y(a).total_cmp(&y(b)))
        .expect("a pixel")
}

/// `soft_white` of a row of opaque colours, in linear RGB.
fn step(colours: &[[u8; 3]], s: &Settings) -> Vec<[f64; 3]> {
    let data: Vec<u8> = colours
        .iter()
        .flat_map(|c| [c[0], c[1], c[2], 255])
        .collect();
    let mut p = Planes::default();
    let img = Rgba::new(colours.len() as u32, 1, &data).expect("image");
    decode(img, &mut p);
    let o = soft_white(&p, &Context::new(s), &SoftWhiteParams::default());
    (0..o.len())
        .map(|i| [o.r[i], o.g[i], o.b[i]].map(f64::from))
        .collect()
}

#[test]
fn no_neutral_near_white_is_left_where_v008_has_one() {
    let s = settings(BLACK);
    for data in [page([255; 3], [0; 3]), page([0; 3], [255; 3])] {
        let is_white = |c: &[u8]| contrast(c, &BLACK) > 6.0 && chroma(c) < 0.01;
        let before = run(&data, &s, Transform::V008);
        let after = run(&data, &s, Transform::V008Grey);
        assert!(before.chunks_exact(4).any(is_white), "v0.0.8 has no white");
        let light = lightest(&after);
        assert!(contrast(light, &BLACK) < 5.6, "still light: {light:?}");
        assert!(chroma(light) < 0.03, "a loud tint: {light:?}");
    }
}

#[test]
fn text_stays_readable_on_every_dark_background() {
    let data = page([255; 3], [0; 3]);
    for bg in [BLACK, [0x12, 0x12, 0x16], X_DIM, WARM] {
        let s = settings(bg);
        let before = contrast(lightest(&run(&data, &s, Transform::V008)), &bg);
        let after = contrast(lightest(&run(&data, &s, Transform::V008Grey)), &bg);
        assert!(before >= 4.5, "{bg:?}: v0.0.8 {before}");
        assert!(
            (4.5..before).contains(&after),
            "{bg:?}: {before} -> {after}"
        );
    }
}

#[test]
fn the_grey_gets_lighter_with_the_background() {
    let data = page([255; 3], [0; 3]);
    let grey = |bg| y(lightest(&run(&data, &settings(bg), Transform::V008Grey)));
    assert!(grey(X_DIM) > 1.1 * grey(BLACK));
}

#[test]
fn text_on_a_grey_panel_keeps_the_minimum_contrast() {
    let (panel, ink) = ([0x3c; 3], [0xff; 3]);
    let data = page(panel, ink);
    let s = settings(BLACK);
    let ratio = |t| {
        let out = run(&data, &s, t);
        contrast(lightest(&out), &out[..4])
    };
    let (before, after) = (ratio(Transform::V008), ratio(Transform::V008Grey));
    assert!((4.5..6.0).contains(&before), "v0.0.8 {before}");
    assert!(after >= 4.45, "{before} -> {after}");
}

#[test]
fn the_tint_follows_a_coloured_background() {
    let data = page([255; 3], [0; 3]);
    let tint = |bg| ab(lightest(&run(&data, &settings(bg), Transform::V008Grey)));
    assert!(tint(X_DIM)[1] < -0.01, "X dim {:?}", tint(X_DIM));
    assert!(tint(WARM)[1] > 0.01, "warm {:?}", tint(WARM));
}

#[test]
fn an_image_without_colour_stays_near_neutral_on_black() {
    for data in [page([255; 3], [0; 3]), page([0; 3], [255; 3])] {
        let out = run(&data, &settings(BLACK), Transform::V008Grey);
        let light = lightest(&out);
        assert!(chroma(light) < 0.006, "{light:?}: {}", chroma(light));
        assert!(ab(light)[1] <= 0.0, "a warm cast: {light:?}");
    }
}

#[test]
fn the_tint_grows_gradually_with_the_colour_of_the_image() {
    let tint: Vec<f64> = (0..=20u8)
        .map(|k| {
            let mut row = [[0x99 + k / 2, 0x99, 0x99 - k]; 64];
            row[0] = [0x99; 3];
            let o = step(&row, &settings(BLACK))[0];
            linear_to_oklab(o[0], o[1], o[2])[2]
        })
        .collect();
    assert!(tint[0].abs() < 0.006, "{tint:?}");
    assert!(tint[20] > 0.01, "{tint:?}");
    assert!(
        tint.windows(2)
            .all(|t| (-1e-6..0.004).contains(&(t[1] - t[0]))),
        "{tint:?}"
    );
}

#[test]
fn warm_greys_stay_warm_on_black() {
    let warm = [[0x99, 0x8d, 0x78]; 8];
    let out = step(&warm, &settings(BLACK));
    let [_, _, before] = {
        let [r, g, b] = linear(&warm[0]);
        linear_to_oklab(r, g, b)
    };
    let [_, _, after] = linear_to_oklab(out[0][0], out[0][1], out[0][2]);
    assert!(after > before, "{before} -> {after}");
}

#[test]
fn never_brighter_in_the_luminance_of_the_context() {
    let colours: Vec<[u8; 3]> = (0..4096u32)
        .map(|k| [k >> 8, (k >> 4) & 15, k & 15].map(|v| 17 * v as u8))
        .collect();
    for lum_mode in [LumMode::Y, LumMode::Red] {
        for bg in [BLACK, X_DIM, WARM] {
            let s = Settings {
                lum_mode,
                ..settings(bg)
            };
            let ctx = Context::new(&s);
            for (c, o) in colours.iter().zip(step(&colours, &s)) {
                let [r, g, b] = linear(c);
                let (before, after) = (ctx.lum(r, g, b), ctx.lum(o[0], o[1], o[2]));
                assert!(after <= before + 1e-6, "{c:?}: {before} -> {after}");
                assert!(o.iter().all(|v| (0.0..=1.0).contains(v)), "{c:?}: {o:?}");
            }
        }
    }
}

#[test]
fn greys_keep_their_order_and_black_stays_black() {
    let greys: Vec<[u8; 3]> = (0..=255).map(|v| [v; 3]).collect();
    for bg in [BLACK, X_DIM, WARM] {
        let out = step(&greys, &settings(bg));
        let y: Vec<f64> = out.iter().map(|c| luminance(c[0], c[1], c[2])).collect();
        assert!(y.windows(2).all(|w| w[1] > w[0]), "{bg:?}");
        assert!(y[255] < 0.5, "white stays {}", y[255]);
        assert_eq!(out[0], [0.0; 3]);
    }
}

#[test]
fn vivid_colours_stay_as_they_are() {
    let vivid = [
        [0xc0, 0x20, 0x20],
        [0x20, 0x90, 0x30],
        [0x30, 0x60, 0xc0],
        [0xb0, 0x90, 0x10],
        [0x99, 0x99, 0x99],
    ];
    let out = step(&vivid, &settings(BLACK));
    for (c, o) in vivid.iter().zip(&out).take(4) {
        assert_eq!(*o, linear(c), "{c:?}");
    }
    assert_ne!(out[4], linear(&vivid[4]), "the grey did not change");
}

#[test]
fn a_soft_colour_is_as_dark_without_a_grey_in_the_image() {
    let green = [140, 180, 110];
    for bg in [BLACK, X_DIM, WARM] {
        let alone = step(&[green], &settings(bg))[0];
        let with_grey = step(&[green, [0x99; 3]], &settings(bg))[0];
        assert_ne!(alone, linear(&green), "{bg:?}");
        assert_eq!(alone, with_grey, "{bg:?}");
    }
}

#[test]
fn alpha_is_kept() {
    let data = image(|x, y| {
        let v = if is_text(x, y) { 255 } else { 0 };
        [v, v, v, if is_text(x, y) { 255 } else { (x % 256) as u8 }]
    });
    let out = run(&data, &settings(BLACK), Transform::V008Grey);
    assert_ne!(out, run(&data, &settings(BLACK), Transform::V008));
    let alpha = |d: &[u8]| d.chunks_exact(4).map(|c| c[3]).collect::<Vec<_>>();
    assert_eq!(alpha(&out), alpha(&data));
}

#[test]
fn a_pale_colour_never_ends_lighter_than_a_lighter_grey() {
    let pale = [
        [150, 145, 95],
        [153, 140, 110],
        [120, 150, 150],
        [150, 135, 155],
        [140, 150, 120],
    ];
    for bg in [BLACK, X_DIM, WARM] {
        for c in pale {
            let grey = (0..=255)
                .map(|v| [v; 3])
                .find(|g| y(g) >= y(&c))
                .expect("a lighter grey");
            let out = step(&[c, grey], &settings(bg));
            let [a, b] = [0, 1].map(|k| luminance(out[k][0], out[k][1], out[k][2]));
            assert!(a <= b + 1e-6, "{bg:?}: {c:?} {a}, {grey:?} {b}");
        }
    }
}

/// A black page with white text and, in its middle, a grey panel with white
/// text: the contrast of the panel's text in `v008` and `v008grey`, and the
/// luminance of the page's text in `v008grey`.
fn panel(width: u32, height: u32) -> (f64, f64, f64) {
    let (w, h) = (480u32, 360u32);
    let text = |x: u32, y: u32| {
        (8..w - 8).contains(&x)
            && (8..h - 8).contains(&y)
            && y % 12 < 3
            && (x * 7 / 5 + y) % 37 < 30
    };
    let on = |x: u32, y: u32| x.abs_diff(w / 2) * 2 < width && y.abs_diff(h / 2) * 2 < height;
    let pixels = || (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
    let data: Vec<u8> = pixels()
        .flat_map(|(x, y)| match (text(x, y), on(x, y)) {
            (true, _) => [255; 4],
            (_, true) => [0x50, 0x50, 0x50, 255],
            _ => [0, 0, 0, 255],
        })
        .collect();
    let run = |t| {
        let mut scratch = Scratch::new();
        let mut out = vec![0u8; data.len()];
        Job::new(
            Rgba::new(w, h, &data).expect("image"),
            &settings(BLACK),
            &mut scratch,
        )
        .process(t, &mut out)
        .expect("process");
        out
    };
    let at = |x: u32, y: u32| ((y * w + x) * 4) as usize;
    let near = |ink: bool| {
        pixels()
            .filter(|&(x, y)| text(x, y) == ink && on(x, y))
            .min_by_key(|&(x, y)| x.abs_diff(w / 2) + y.abs_diff(h / 2))
            .map(|(x, y)| at(x, y))
            .expect("a pixel on the panel")
    };
    let (ink, paper) = (near(true), near(false));
    let corner = pixels().find(|&(x, y)| text(x, y)).map(|(x, y)| at(x, y));
    let (before, after) = (run(Transform::V008), run(Transform::V008Grey));
    let ratio = |o: &[u8]| contrast(&o[ink..], &o[paper..]);
    (
        ratio(&before),
        ratio(&after),
        y(&after[corner.expect("text")..]),
    )
}

#[test]
fn text_on_a_small_panel_keeps_its_contrast() {
    for (w, h) in [(40, 30), (80, 60), (110, 180)] {
        let (before, after, _) = panel(w, h);
        assert!(before >= 4.5, "{w}x{h}: v0.0.8 {before}");
        assert!(after >= 4.45, "{w}x{h}: {before} -> {after}");
    }
}

#[test]
fn the_page_gets_lighter_gradually_with_the_size_of_a_panel() {
    let page: Vec<f64> = (70..=130).step_by(10).map(|w| panel(w, 180).2).collect();
    assert!(
        page.windows(2).all(|p| (p[1] / p[0]).ln().abs() < 0.08),
        "{page:?}"
    );
}
