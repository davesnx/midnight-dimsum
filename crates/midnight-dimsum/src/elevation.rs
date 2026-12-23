//! Two rules on top of the smart pipeline (`v0061`, `v0081`), each one a
//! switch with its own parameters:
//!
//! - A, [`FlatShading`]: on a flat inverted panel ([`FLAT_SHARE`]), no
//!   surface pixel, shade of the panel ([`pixels`]), or content of the
//!   panel's colour (within `2 * SMOOTH` of its local paper or of the
//!   panel's colour) comes out lighter than the panel's own (modal) colour
//!   does. A soft shadow on a page takes the page's output instead
//!   of becoming a glow. Ink and lines are far from their paper and keep
//!   their output.
//! - C, [`Raise`]: the base of a surface is its largest panel. When the
//!   base is flat and neutral (OKLab chroma under the `keep_weight` ramp,
//!   0.03), each flat neutral panel lighter than the base by more than
//!   `2 * SMOOTH` (a white card on an off-white page) comes out at the
//!   base's output plus [`Raise::step`] of white per level; lighter panels
//!   are put on levels by steps of `2 * SMOOTH` in lightness. The content
//!   of a raised panel moves with it. A panel darker than the base (a code
//!   block on a white page) keeps its output.
//!
//! A panel is a 4-connected group of surface pixels of one inverted
//! surface at the mask size: the page with its shading, a card, the inside
//! of a box. Panels of one surface belong together: layer 1 joined them
//! because content (an edge, an outline) touches both and their colours are
//! within half of [`INK_STEP`]. [`pixels`] carries the panels to the full
//! size, so they end at the full-size edges.

use crate::color::{
    linear_to_oklab, linear_to_srgb, oklab_to_linear_clipped, smoothstep, srgb_to_linear,
};
use crate::mask::{Lab, neighbours};
use crate::smart::{Confidence, INK_STEP, Kind, SMOOTH, THIN, colour, dist, roughness};
use crate::transforms::keep_weight;

/// Share of a panel's pixels near its modal lightness (in the
/// [`SMOOTH`]-wide lightness bin with the most pixels, or a bin next to it)
/// for the panel to be flat. Gradient paper spreads its pixels over many
/// lightness steps and is not flat, so neither rule touches it.
pub const FLAT_SHARE: f64 = 0.5;
/// Default of [`Raise::step`]: the white overlay (share of the way to white
/// in sRGB) for one level of elevation, near Material's dark theme (5 % at
/// 1 dp, 8 % at 3 dp).
pub const RAISE_STEP: f64 = 0.07;

const NONE: u32 = u32::MAX;

/// Rule A.
#[derive(Debug, Clone, Copy)]
pub struct FlatShading {
    /// Share of the way from a pixel's output to its panel's output, for
    /// pixels that come out lighter: 1 flattens, 0 changes nothing.
    pub strength: f64,
}

impl Default for FlatShading {
    fn default() -> Self {
        FlatShading { strength: 1.0 }
    }
}

/// Rule C.
#[derive(Debug, Clone, Copy)]
pub struct Raise {
    /// White overlay per level above the base panel (see [`RAISE_STEP`]).
    pub step: f64,
}

impl Default for Raise {
    fn default() -> Self {
        Raise { step: RAISE_STEP }
    }
}

/// Which rules run; `None` is off.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub flat: Option<FlatShading>,
    pub raise: Option<Raise>,
    /// Edges are judged by both of their sides ([`crate::edges`]).
    pub two_sided: bool,
    /// An object that is mostly dimmed is dimmed whole (`v0013`).
    pub joint: bool,
}

impl Rules {
    /// All rules off (`v006`, `v008`).
    pub const OFF: Rules = Rules {
        flat: None,
        raise: None,
        two_sided: false,
        joint: false,
    };

    pub fn on(self) -> bool {
        self.flat.is_some() || self.raise.is_some()
    }
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            flat: Some(FlatShading::default()),
            raise: Some(Raise::default()),
            two_sided: false,
            joint: false,
        }
    }
}

/// Panels of the inverted surfaces.
#[derive(Debug, Clone)]
pub struct Panels {
    /// Per mask cell: the panel of a surface cell; for a content cell, the
    /// panel near it (within `3 * THIN`) whose colour is nearest its local
    /// paper, else the panel of the nearest such cell through content of
    /// its surface. A panel of the same colour (within `2 * SMOOTH`) is
    /// looked for first, then one within half of [`INK_STEP`] (shading
    /// next to an edge). `u32::MAX` for any other.
    pub cell: Vec<u32>,
    /// Per panel, its modal colour (toe OKLab): mean of the pixels near its
    /// modal lightness ([`FLAT_SHARE`]).
    pub mode: Vec<[f64; 3]>,
    /// Per panel, whether it is flat ([`FLAT_SHARE`]).
    pub flat: Vec<bool>,
    /// Per panel, levels above its base (0 for the base and for any panel
    /// rule C leaves alone).
    pub rank: Vec<u32>,
    /// Per panel, the largest panel of its surface.
    pub base: Vec<u32>,
}

/// The panels of the surfaces `invert` marks.
pub fn panels(c: &Confidence, invert: &[bool]) -> Panels {
    let (w, h) = (c.width, c.height);
    let at = |k: usize| [0, 1, 2].map(|q| c.paper[q][k] as f64);
    let inside =
        |k: usize| c.kind[k] == Kind::Surface && c.owner[k] != NONE && invert[c.owner[k] as usize];
    let comps = crate::surfaces::components(w, h, inside, |i, j| c.owner[i] == c.owner[j]);
    let mut cell = vec![NONE; w * h];
    let (mut mode, mut flat, mut owner, mut size) = (vec![], vec![], vec![], vec![]);
    for (id, comp) in comps.iter().enumerate() {
        let bin = |k: u32| (at(k as usize)[0] / SMOOTH).floor() as i64;
        let mut counts = std::collections::HashMap::<i64, usize>::new();
        for &k in comp {
            cell[k as usize] = id as u32;
            *counts.entry(bin(k)).or_default() += 1;
        }
        let near = |b: i64| (b - 1..=b + 1).map(|v| counts.get(&v).copied().unwrap_or(0));
        let top = counts
            .keys()
            .copied()
            .max_by_key(|&b| (near(b).sum::<usize>(), std::cmp::Reverse(b)))
            .expect("a panel has pixels");
        let members: Vec<u32> = comp
            .iter()
            .copied()
            .filter(|&k| (bin(k) - top).abs() <= 1)
            .collect();
        let mut sum = [0f64; 3];
        for &k in &members {
            let v = at(k as usize);
            (0..3).for_each(|q| sum[q] += v[q]);
        }
        mode.push(sum.map(|v| v / members.len() as f64));
        flat.push(members.len() as f64 >= FLAT_SHARE * comp.len() as f64);
        owner.push(c.owner[comp[0] as usize]);
        size.push(comp.len());
    }
    let n = comps.len();
    let mut largest = std::collections::HashMap::<u32, u32>::new();
    for p in 0..n as u32 {
        let e = largest.entry(owner[p as usize]).or_insert(p);
        if size[p as usize] > size[*e as usize] {
            *e = p;
        }
    }
    let neutral = |m: [f64; 3]| keep_weight(m[1].hypot(m[2])) == 0.0;
    let base: Vec<u32> = owner.iter().map(|o| largest[o]).collect();
    let mut rank = vec![0u32; n];
    for &b in largest.values() {
        let b = b as usize;
        if !flat[b] || !neutral(mode[b]) {
            continue;
        }
        let mut up: Vec<usize> = (0..n)
            .filter(|&p| {
                base[p] as usize == b
                    && flat[p]
                    && neutral(mode[p])
                    && mode[p][0] > mode[b][0] + 2.0 * SMOOTH
            })
            .collect();
        up.sort_by(|&p, &q| mode[p][0].total_cmp(&mode[q][0]));
        let (mut level, mut from) = (0u32, f64::NEG_INFINITY);
        for p in up {
            if mode[p][0] > from + 2.0 * SMOOTH {
                level += 1;
                from = mode[p][0];
            }
            rank[p] = level;
        }
    }
    let reach = 3 * THIN as isize;
    for tol in [2.0 * SMOOTH, INK_STEP / 2.0] {
        for k in 0..w * h {
            if cell[k] != NONE
                || c.kind[k] != Kind::Content
                || c.owner[k] == NONE
                || !invert[c.owner[k] as usize]
            {
                continue;
            }
            let (x, y) = ((k % w) as isize, (k / w) as isize);
            let paper = at(k);
            let mut best: Option<(f64, isize, u32)> = None;
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
                        continue;
                    }
                    let j = yy as usize * w + xx as usize;
                    let p = cell[j];
                    if p == NONE || c.kind[j] != Kind::Surface || c.owner[j] != c.owner[k] {
                        continue;
                    }
                    let d = dist(mode[p as usize], paper);
                    let key = (d, dx * dx + dy * dy, p);
                    if d <= tol && best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
                        best = Some(key);
                    }
                }
            }
            if let Some((_, _, p)) = best {
                cell[k] = p;
            }
        }
        let mut queue: std::collections::VecDeque<usize> =
            (0..w * h).filter(|&k| cell[k] != NONE).collect();
        while let Some(k) = queue.pop_front() {
            for (inside, j) in neighbours(k, w, w * h) {
                if inside
                    && cell[j] == NONE
                    && c.kind[j] == Kind::Content
                    && c.owner[j] == c.owner[k]
                    && dist(mode[cell[k] as usize], at(j)) <= tol
                {
                    cell[j] = cell[k];
                    queue.push_back(j);
                }
            }
        }
    }
    Panels {
        cell,
        mode,
        flat,
        rank,
        base,
    }
}

/// Per full-size pixel (`w` wide), its panel, so panels end at the edges of
/// the full-size image, not at mask cells (`cell`, per pixel); and whether
/// the pixel is shade of its panel: smooth ([`SMOOTH`], as in layer 1) and
/// joined to the panel through smooth pixels. `label` is the inverted
/// surface of a pixel (`u32::MAX` for none), `lab` its colour. A pixel of a
/// surface cell within `2 * SMOOTH` of its panel's colour seeds the panel,
/// which grows through the smooth pixels of its surface (up to the edges,
/// across soft shading), then through pixels within `2 * SMOOTH` of its
/// colour (the rim next to an edge). Any other pixel that [`Panels::cell`]
/// gives a panel takes the panel of the nearest pixel that has one (of the
/// nearest colour on a tie), or its cell's panel when none is reachable.
pub fn pixels(
    pan: &Panels,
    c: &Confidence,
    cell: &[usize],
    label: &[u32],
    lab: &Lab,
    w: usize,
) -> (Vec<u32>, Vec<bool>) {
    let n = label.len();
    let h = n / w;
    let smooth: Vec<bool> = (0..n)
        .map(|i| label[i] != NONE && roughness(lab, w, h, i) <= SMOOTH)
        .collect();
    let mut px = vec![NONE; n];
    let mut queue: std::collections::VecDeque<usize> = (0..n)
        .filter(|&i| {
            let (k, p) = (cell[i], pan.cell[cell[i]]);
            label[i] != NONE
                && p != NONE
                && c.kind[k] == Kind::Surface
                && dist(colour(lab, i), pan.mode[p as usize]) <= 2.0 * SMOOTH
        })
        .collect();
    queue.iter().for_each(|&i| px[i] = pan.cell[cell[i]]);
    while let Some(i) = queue.pop_front() {
        for (inside, j) in neighbours(i, w, n) {
            if inside && px[j] == NONE && smooth[j] && label[j] == label[i] {
                px[j] = px[i];
                queue.push_back(j);
            }
        }
    }
    let shade: Vec<bool> = (0..n).map(|i| px[i] != NONE && smooth[i]).collect();
    let mut queue: std::collections::VecDeque<usize> = (0..n).filter(|&i| px[i] != NONE).collect();
    while let Some(i) = queue.pop_front() {
        for (inside, j) in neighbours(i, w, n) {
            if inside
                && px[j] == NONE
                && label[j] == label[i]
                && dist(colour(lab, j), pan.mode[px[i] as usize]) <= 2.0 * SMOOTH
            {
                px[j] = px[i];
                queue.push_back(j);
            }
        }
    }
    let mut gap: Vec<f64> = px
        .iter()
        .map(|&p| {
            if p == NONE {
                f64::INFINITY
            } else {
                f64::NEG_INFINITY
            }
        })
        .collect();
    let mut front: Vec<usize> = (0..n).filter(|&i| px[i] != NONE).collect();
    while !front.is_empty() {
        let mut next: Vec<usize> = Vec::new();
        for &i in &front {
            for (inside, j) in neighbours(i, w, n) {
                if !inside || label[j] != label[i] || pan.cell[cell[j]] == NONE {
                    continue;
                }
                let d = dist(colour(lab, i), colour(lab, j));
                if px[j] == NONE {
                    next.push(j);
                } else if d >= gap[j] {
                    continue;
                }
                px[j] = px[i];
                gap[j] = d;
            }
        }
        next.iter().for_each(|&j| gap[j] = f64::NEG_INFINITY);
        front = next;
    }
    for i in 0..n {
        if label[i] != NONE && px[i] == NONE {
            px[i] = pan.cell[cell[i]];
        }
    }
    (px, shade)
}

/// Rules A and C on one output colour (linear RGB) of panel `p`; `out` is
/// per panel the output of its modal colour, `lum` the page's luminance.
/// Rule A applies only to `shading`, the input colour (toe OKLab) of a
/// pixel that may be shade of the panel (not ink or a line): fully up to
/// half of [`INK_STEP`] from the panel's colour, fading out by [`INK_STEP`],
/// so a deep gradient keeps its darker part and no band appears. Rule C
/// moves every pixel of the panel, content included, so content keeps its
/// place relative to the panel. It moves only OKLab lightness, by the step a
/// grey of that lightness takes in encoded sRGB, so a colour keeps its hue.
pub fn adjust(
    rgb: [f64; 3],
    p: u32,
    shading: Option<[f64; 3]>,
    panels: &Panels,
    out: &[[f64; 3]],
    rules: &Rules,
    lum: impl Fn([f64; 3]) -> f64,
) -> [f64; 3] {
    if p == NONE {
        return rgb;
    }
    let p = p as usize;
    let m = out[p];
    let mut v = rgb;
    if let (Some(a), Some(lab)) = (rules.flat, shading) {
        if panels.flat[p] && lum(v) > lum(m) {
            let depth = dist(lab, panels.mode[p]) / (INK_STEP / 2.0) - 1.0;
            let k = a.strength * (1.0 - smoothstep(depth));
            v = [0, 1, 2].map(|q| v[q] + k * (m[q] - v[q]));
        }
    }
    if let Some(r) = rules.raise.filter(|_| panels.rank[p] > 0) {
        let b = out[panels.base[p] as usize];
        let alpha = 1.0 - (1.0 - r.step).powi(panels.rank[p] as i32);
        let ok = |c: [f64; 3]| linear_to_oklab(c[0], c[1], c[2]);
        let grey = |l: f64| linear_to_srgb(l.powi(3));
        let [l, a, bb] = ok(v);
        let s = (grey(l) - grey(ok(m)[0]) + grey(ok(b)[0])).clamp(0.0, 1.0);
        v = oklab_to_linear_clipped(srgb_to_linear(s + alpha * (1.0 - s)).cbrt(), a, bb);
    }
    v
}
