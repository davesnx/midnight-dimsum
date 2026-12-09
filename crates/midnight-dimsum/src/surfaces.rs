//! `surfaces`, an experiment next to v0.0.4: the image is split into flat
//! surfaces of any lightness or colour, the content on them, and photo.
//! Each surface colour gets one inversion weight `phi`, and every pixel is
//! `lerp(dim, invert, phi)`, blended by [`matte`].

use std::collections::HashMap;

use crate::color::{smoothstep, srgb_to_linear};
use crate::context::Context;
use crate::image::{Planes, Rgba, shrink};
use crate::mask::{Lab, Region, RegionStats, dilate, erode, lab_planes, mask_size, neighbours};
use crate::transforms::{
    Cache, Inverted, Note, Output, Photo, invert_pixel, keep_weight, lower_solid, matte,
    text_invert_context, white_level,
};

/// OKLab distance (toe lightness) within which two colours are the same.
const TAU: f64 = 0.02;
/// A pixel is flat when at least this many of its 8 neighbours are its colour.
const FLAT_NEIGHBOURS: usize = 5;
/// The pixels of a flat component within `SPREAD` of its modal colour are a
/// surface when they cover this share of the image; the others are not.
const SURFACE_MIN: f64 = 0.005;
/// OKLab distance from the modal colour that a surface's pixels stay within
/// (two alternating table-row colours are one surface).
const SPREAD: f64 = 0.04;
/// A non-surface component below this share of the image is content.
const CONTENT_MAX: f64 = 0.004;
/// A non-surface component is thin (content) when less than `THIN_SHARE`
/// of its drawn pixels (those not of its surface's colour) survive an
/// erosion of this radius.
const THIN_RADIUS: usize = 3;
const THIN_SHARE: f64 = 0.35;
/// A surface whose boundary is at least this share photo (without a drawn
/// edge) is photo.
const PHOTO_BOUNDARY: f64 = 0.5;
/// A dark surface is fully inverted up to this share of the image ...
const FLIP_START: f64 = 0.02;
/// ... and not at all from `FLIP_START` plus this share.
const FLIP_SPAN: f64 = 0.18;
/// A dark surface whose `phi` would fall below this is dimmed whole: only a
/// sure inversion is made.
const PHI_SURE: f64 = 0.9;
/// An inverted group is dimmed whole (one object would be cut in two) when
/// this share of its border with dimmed pixels has the same colour on both
/// sides and the dimmed side is photo ...
const SPLIT_PHOTO: f64 = 0.45;
/// ... or this share when the dimmed side is another surface.
const SPLIT_SURFACE: f64 = 0.1;
/// Light paper is a page when it carries ink: content at least this much
/// darker or lighter (toe lightness) ...
const INK_CONTRAST: f64 = 0.3;
/// ... covering at least this share of the image. Other surfaces are
/// inverted only next to a page.
const INK_MIN: f64 = 0.002;
/// Content is ink only when this share of its outside neighbours is of its
/// surface's colour (a glyph on paper, not the edge between two surfaces).
const INK_ENCLOSED: f64 = 0.9;
/// A boundary pixel is a drawn edge, not photo, when the lightness differs
/// from the surface by this much within 2 pixels.
const EDGE_STEP: f64 = 0.2;
/// Width in mask pixels of the band where `phi` crosses 0.5 and the darker
/// treatment wins.
const SEAM: usize = 2;
/// `surfacesAgree` dims a group whole when another run inverts less than
/// this share of the group's pixels it sees.
const AGREE: f64 = 0.5;
/// Side of the scaled run, as a share of the base run's side.
const SCALE: f64 = 0.75;
/// Share of the side removed on each edge for the cropped run.
const CROP: f64 = 0.06;

const NONE: u32 = u32::MAX;

/// The `surfaces` transform.
pub fn surfaces(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    render(p, ctx, cache, false)
}

/// `surfaces`, inverting a colour group only when the analysis of a scaled
/// copy and of a crop of the image also inverts it.
pub fn surfaces_agree(p: &Planes, ctx: &Context, cache: Cache<'_>) -> Output {
    render(p, ctx, cache, true)
}

fn render(p: &Planes, ctx: &Context, cache: Cache<'_>, agree: bool) -> Output {
    let (_, level) = white_level(p, ctx, None);
    let white_y = srgb_to_linear(level);
    let ctx3 = text_invert_context(ctx, white_y);
    let small = grid(p, cache.img, mask_size(p.width, p.height), ctx);
    let mut m = analyse(&small, &ctx3, white_y);
    if agree {
        agreement(&mut m, &small, cache.img, ctx, &ctx3, white_y);
    }
    let (sw, sh) = (small.width as usize, small.height as usize);
    let (w, h) = (p.width as usize, p.height as usize);
    let closed: Vec<u8> = m.phi.iter().map(|&v| u8::from(v >= 0.5)).collect();
    let seam: Vec<u8> = dilate(&closed, sw, sh, SEAM)
        .iter()
        .zip(erode(&closed, sw, sh, SEAM))
        .map(|(&g, s)| u8::from(g != 0 && s == 0))
        .collect();
    let region = Region {
        edge: nearest(&m.paper, sw, sh, w, h),
        closed: nearest(&closed, sw, sh, w, h),
        soft: nearest(&m.phi, sw, sh, w, h),
        solid: nearest(&m.solid, sw, sh, w, h),
        tinted: vec![0; w * h],
        seam: nearest(&seam, sw, sh, w, h),
        stats: RegionStats {
            is_page: true,
            ..RegionStats::default()
        },
    };
    let inverted = Inverted::default();
    let cache = Cache {
        region: Some(&region),
        inverted: &inverted,
        ..cache
    };
    let photo = Photo::Dim {
        white_y,
        channel_cap: true,
    };
    let mut out = matte(p, &ctx3, cache, photo);
    lower_solid(&mut out.planes, &region.solid, ctx);
    let n = m.phi.len() as f64;
    out.note = Some(Note::Surfaces {
        groups: m.groups,
        inverted: m.phi.iter().map(|&v| v as f64).sum::<f64>() / n,
        photo: m.photo as f64 / n,
    });
    out
}

fn grid(p: &Planes, img: Rgba<'_>, size: Option<(u32, u32)>, ctx: &Context) -> Planes {
    let mut small = match size {
        Some((sw, sh)) => {
            let mut s = Planes::default();
            shrink(img, sw, sh, &mut s);
            s
        }
        None => p.clone(),
    };
    let [br, bg, bb] = ctx.bg_lin.map(|c| c as f32);
    for i in 0..small.len() {
        let a = small.a[i];
        small.r[i] = a * small.r[i] + (1.0 - a) * br;
        small.g[i] = a * small.g[i] + (1.0 - a) * bg;
        small.b[i] = a * small.b[i] + (1.0 - a) * bb;
    }
    small
}

fn analyse(small: &Planes, ctx: &Context, white_y: f64) -> Mask {
    let mut lab = Lab::default();
    lab_planes(small, &mut lab);
    phi_mask(small, &lab, ctx, white_y)
}

fn agreement(
    m: &mut Mask,
    small: &Planes,
    img: Rgba<'_>,
    ctx: &Context,
    ctx3: &Context,
    white_y: f64,
) {
    let (sw, sh) = (small.width as usize, small.height as usize);
    let (hw, hh) = (
        ((sw as f64 * SCALE) as usize).max(1),
        ((sh as f64 * SCALE) as usize).max(1),
    );
    let scaled = grid(small, img, Some((hw as u32, hh as u32)), ctx);
    let scaled = analyse(&scaled, ctx3, white_y);
    let (x0, y0) = ((sw as f64 * CROP) as usize, (sh as f64 * CROP) as usize);
    let (cw, ch) = (sw - 2 * x0, sh - 2 * y0);
    let mut crop = Planes::default();
    crop.reset(cw as u32, ch as u32);
    for y in 0..ch {
        for x in 0..cw {
            let (i, j) = ((y + y0) * sw + x + x0, y * cw + x);
            crop.r[j] = small.r[i];
            crop.g[j] = small.g[i];
            crop.b[j] = small.b[i];
            crop.a[j] = small.a[i];
        }
    }
    let crop = analyse(&crop, ctx3, white_y);
    let n = m.phi.len();
    let runs: [Vec<Option<bool>>; 2] = [
        (0..n)
            .map(|i| {
                let (x, y) = (i % sw, i / sw);
                Some(scaled.phi[(y * hh / sh) * hw + x * hw / sw] >= 0.5)
            })
            .collect(),
        (0..n)
            .map(|i| {
                let (x, y) = (i % sw, i / sw);
                let inside = x >= x0 && y >= y0 && x < x0 + cw && y < y0 + ch;
                inside.then(|| crop.phi[(y - y0) * cw + x - x0] >= 0.5)
            })
            .collect(),
    ];
    let mut off = vec![false; m.groups];
    for run in runs {
        let (mut seen, mut inverted) = (vec![0usize; m.groups], vec![0usize; m.groups]);
        for i in 0..n {
            let g = m.group[i];
            if g == NONE || m.phi[i] < 0.5 {
                continue;
            }
            if let Some(inv) = run[i] {
                seen[g as usize] += 1;
                inverted[g as usize] += usize::from(inv);
            }
        }
        for g in 0..m.groups {
            off[g] |= (inverted[g] as f64) < AGREE * seen[g] as f64;
        }
    }
    for i in 0..n {
        if m.group[i] != NONE && off[m.group[i] as usize] {
            m.phi[i] = 0.0;
            m.paper[i] = 0;
            m.solid[i] = 0;
        }
    }
}

/// `phi` and the masks derived from it, at mask size.
struct Mask {
    phi: Vec<f32>,
    /// Pixels of light surfaces that are inverted (the page's paper).
    paper: Vec<u8>,
    /// Pixels of dark surfaces that are inverted.
    solid: Vec<u8>,
    group: Vec<u32>,
    groups: usize,
    photo: usize,
}

/// Per-surface sums.
#[derive(Default)]
struct Surface {
    area: usize,
    content: usize,
    /// Enclosed content pixels in contrast with the surface.
    ink: usize,
    lab: [f64; 3],
    lin: [f64; 3],
}

fn phi_mask(p: &Planes, lab: &Lab, ctx: &Context, white_y: f64) -> Mask {
    let (w, h) = (p.width as usize, p.height as usize);
    let n = w * h;
    let same = |i: usize, j: usize| {
        let d = |v: &[f32]| v[i] as f64 - v[j] as f64;
        d(&lab.l).powi(2) + d(&lab.a).powi(2) + d(&lab.b).powi(2) <= TAU * TAU
    };

    let flat: Vec<bool> = (0..n)
        .map(|i| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let mut count = 0;
            for dy in -1..=1isize {
                for dx in -1..=1isize {
                    let (nx, ny) = (x + dx, y + dy);
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let outside = nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize;
                    if outside || same(i, ny as usize * w + nx as usize) {
                        count += 1;
                    }
                }
            }
            count >= FLAT_NEIGHBOURS
        })
        .collect();

    let mut surf = vec![NONE; n];
    let mut surfaces: Vec<Surface> = Vec::new();
    let mut modal = vec![false; n];
    for c in components(w, h, |i| flat[i], same) {
        for i in modal_part(&c, lab) {
            modal[i as usize] = true;
        }
    }
    for c in components(w, h, |i| modal[i], same) {
        if (c.len() as f64) < SURFACE_MIN * n as f64 {
            continue;
        }
        let id = surfaces.len() as u32;
        let mut s = Surface {
            area: c.len(),
            ..Surface::default()
        };
        for &i in &c {
            let i = i as usize;
            surf[i] = id;
            for (k, v) in [&lab.l, &lab.a, &lab.b].into_iter().enumerate() {
                s.lab[k] += v[i] as f64;
            }
            for (k, v) in [&p.r, &p.g, &p.b].into_iter().enumerate() {
                s.lin[k] += v[i] as f64;
            }
        }
        let a = s.area as f64;
        s.lab = s.lab.map(|v| v / a);
        s.lin = s.lin.map(|v| v / a);
        surfaces.push(s);
    }
    let ns = surfaces.len();

    let rest: Vec<u8> = surf.iter().map(|&s| u8::from(s == NONE)).collect();
    let pieces = components(w, h, |i| rest[i] != 0, |_, _| true);
    let mut host = vec![NONE; pieces.len()];
    let mut enclosed = vec![false; pieces.len()];
    let mut drawn = vec![0u8; n];
    for ((c, host), enclosed) in pieces.iter().zip(&mut host).zip(&mut enclosed) {
        let mut votes: HashMap<u32, usize> = HashMap::new();
        for &i in c {
            for (inside, j) in neighbours(i as usize, w, n) {
                if inside && surf[j] != NONE {
                    *votes.entry(surf[j]).or_default() += 1;
                }
            }
        }
        let total: usize = votes.values().sum();
        if let Some((&s, _)) = votes
            .iter()
            .max_by_key(|&(&s, &v)| (v, std::cmp::Reverse(s)))
        {
            *host = s;
            let alike: usize = votes
                .iter()
                .filter(|&(&o, _)| close(&surfaces[o as usize].lab, &surfaces[s as usize].lab))
                .map(|(_, &v)| v)
                .sum();
            *enclosed = alike as f64 >= INK_ENCLOSED * total as f64;
        }
        let paper = surfaces.get(*host as usize).map(|s| s.lab);
        for &i in c {
            let i = i as usize;
            let colour = [lab.l[i], lab.a[i], lab.b[i]].map(|v| v as f64);
            drawn[i] = u8::from(!paper.is_some_and(|p| close(&p, &colour)));
        }
    }
    let core = erode(&drawn, w, h, THIN_RADIUS);
    let mut owner = surf.clone();
    for (c, &s) in pieces.iter().zip(&host) {
        let marks = c.iter().filter(|&&i| drawn[i as usize] != 0).count();
        let thick = c.iter().filter(|&&i| core[i as usize] != 0).count();
        let len = c.len() as f64;
        let photo =
            len >= CONTENT_MAX * n as f64 && thick as f64 >= THIN_SHARE * (marks as f64).max(1.0);
        if s == NONE || photo {
            continue;
        }
        surfaces[s as usize].content += c.len();
        for &i in c {
            owner[i as usize] = s;
        }
    }

    for ((c, &s), _) in pieces.iter().zip(&host).zip(&enclosed).filter(|(_, e)| **e) {
        if owner[c[0] as usize] != s {
            continue;
        }
        let paper = surfaces[s as usize].lab[0];
        surfaces[s as usize].ink += c
            .iter()
            .filter(|&&i| (lab.l[i as usize] as f64 - paper).abs() >= INK_CONTRAST)
            .count();
    }
    let sharp = |i: usize, j: usize, paper: f64| {
        let contrast = |k: usize| (lab.l[k] as f64 - paper).abs() >= EDGE_STEP;
        let (x, y) = (
            2 * (j % w) as isize - (i % w) as isize,
            2 * (j / w) as isize - (i / w) as isize,
        );
        let beyond = x >= 0 && y >= 0 && x < w as isize && y < h as isize;
        contrast(j) || (beyond && contrast(y as usize * w + x as usize))
    };

    let mut dropped = vec![false; ns];
    for _ in 0..3 {
        let owner_of = |j: usize| match owner[j] {
            s if s != NONE && !dropped[s as usize] => s,
            _ => NONE,
        };
        let (mut total, mut photo) = (vec![0usize; ns], vec![0usize; ns]);

        for i in 0..n {
            let s = surf[i];
            if s == NONE || dropped[s as usize] {
                continue;
            }
            let paper = surfaces[s as usize].lab[0];
            for (inside, j) in neighbours(i, w, n) {
                if inside && surf[j] != s {
                    total[s as usize] += 1;
                    let soft = owner_of(j) == NONE && !sharp(i, j, paper);
                    photo[s as usize] += usize::from(soft);
                }
            }
        }
        let drop: Vec<usize> = (0..ns)
            .filter(|&s| {
                !dropped[s] && total[s] > 0 && photo[s] as f64 >= PHOTO_BOUNDARY * total[s] as f64
            })
            .collect();
        if drop.is_empty() {
            break;
        }
        for s in drop {
            dropped[s] = true;
        }
    }

    let mut order: Vec<usize> = (0..ns).filter(|&s| !dropped[s]).collect();
    order.sort_by_key(|&s| std::cmp::Reverse(surfaces[s].area));
    let mut group = vec![NONE; ns];
    let mut leaders: Vec<usize> = Vec::new();
    for &s in &order {
        let near = leaders
            .iter()
            .position(|&l| close(&surfaces[l].lab, &surfaces[s].lab));
        group[s] = match near {
            Some(g) => g as u32,
            None => {
                leaders.push(s);
                (leaders.len() - 1) as u32
            }
        };
    }
    let ng = leaders.len();

    let mut ink = vec![0usize; ng];
    for s in (0..ns).filter(|&s| !dropped[s]) {
        ink[group[s] as usize] += surfaces[s].ink;
    }
    let mut phi_of = vec![0f32; ng];
    let mut dark = vec![false; ng];
    for g in 0..ng {
        let members = (0..ns).filter(|&s| group[s] == g as u32);
        let (mut area, mut covered, mut l, mut lin) = (0usize, 0usize, [0f64; 3], [0f64; 3]);
        for s in members {
            let su = &surfaces[s];
            area += su.area;
            covered += su.area + su.content;
            for k in 0..3 {
                l[k] += su.lab[k] * su.area as f64;
                lin[k] += su.lin[k] * su.area as f64;
            }
        }
        let [l, a, b] = l.map(|v| v / area as f64);
        let lin = lin.map(|v| v / area as f64);
        let inv = invert_pixel(l, a, b, keep_weight(a.hypot(b)), ctx);
        let dimmed = white_y * ctx.lum(lin[0], lin[1], lin[2]);
        phi_of[g] = if ctx.lum(inv[0], inv[1], inv[2]) <= dimmed {
            1.0
        } else {
            dark[g] = true;
            let share = covered as f64 / n as f64;
            let phi = 1.0 - smoothstep((share - FLIP_START) / FLIP_SPAN);
            if phi >= PHI_SURE { phi as f32 } else { 0.0 }
        };
    }
    let mut page: Vec<bool> = (0..ng)
        .map(|g| !dark[g] && ink[g] as f64 >= INK_MIN * n as f64)
        .collect();
    let group_of = |i: usize| match owner[i] {
        o if o != NONE && !dropped[o as usize] => Some(group[o as usize] as usize),
        _ => None,
    };
    for pass in 0..2 {
        let mut touches_page = vec![false; ng];
        for i in (0..n).filter(|&i| surf[i] != NONE) {
            let Some(g) = group_of(i) else { continue };
            for (inside, j) in neighbours(i, w, n) {
                let Some(h) = inside.then(|| group_of(j)).flatten() else {
                    continue;
                };
                if h == g {
                    continue;
                }
                touches_page[g] |= page[h];
                touches_page[h] |= page[g];
            }
        }
        for g in 0..ng {
            if !page[g] && !touches_page[g] {
                phi_of[g] = 0.0;
            }
        }
        if pass == 1 {
            break;
        }
        let phi_at = |i: usize| group_of(i).map_or(0.0, |g| phi_of[g]);
        let colour = |k: usize| [lab.l[k], lab.a[k], lab.b[k]].map(|v| v as f64);
        let (mut cut, mut photo_split, mut surface_split) =
            (vec![0usize; ng], vec![0usize; ng], vec![0usize; ng]);
        for i in 0..n {
            let Some(g) = group_of(i).filter(|&g| phi_of[g] > 0.5) else {
                continue;
            };
            for (inside, j) in neighbours(i, w, n) {
                if !inside || phi_at(j) > 0.5 {
                    continue;
                }
                cut[g] += 1;
                if close(&colour(i), &colour(j)) {
                    if group_of(j).is_some() {
                        surface_split[g] += 1;
                    } else {
                        photo_split[g] += 1;
                    }
                }
            }
        }
        for g in 0..ng {
            let c = cut[g] as f64;
            let split = photo_split[g] as f64 >= SPLIT_PHOTO * c
                || surface_split[g] as f64 >= SPLIT_SURFACE * c;
            if cut[g] > 0 && split {
                phi_of[g] = 0.0;
                page[g] = false;
            }
        }
    }

    let mut m = Mask {
        phi: vec![0.0; n],
        paper: vec![0; n],
        solid: vec![0; n],
        group: vec![NONE; n],
        groups: ng,
        photo: 0,
    };
    for i in 0..n {
        let s = owner[i];
        if s == NONE || dropped[s as usize] {
            m.photo += 1;
            continue;
        }
        let g = group[s as usize] as usize;
        m.group[i] = g as u32;
        m.phi[i] = phi_of[g];
        if surf[i] != NONE && phi_of[g] > 0.0 {
            if dark[g] {
                m.solid[i] = 1;
            } else {
                m.paper[i] = 1;
            }
        }
    }
    m
}

fn close(x: &[f64; 3], y: &[f64; 3]) -> bool {
    (0..3).map(|k| (x[k] - y[k]).powi(2)).sum::<f64>() <= TAU * TAU
}

/// The pixels within `SPREAD` of the modal colour.
fn modal_part(c: &[u32], lab: &Lab) -> Vec<u32> {
    let mut bins: HashMap<[i32; 3], (usize, [f64; 3])> = HashMap::new();
    let colour = |i: usize| [lab.l[i], lab.a[i], lab.b[i]].map(|v| v as f64);
    for &i in c {
        let v = colour(i as usize);
        let e = bins.entry(v.map(|x| (x / TAU).floor() as i32)).or_default();
        e.0 += 1;
        for k in 0..3 {
            e.1[k] += v[k];
        }
    }
    let best = bins
        .into_iter()
        .max_by_key(|&(key, (count, _))| (count, std::cmp::Reverse(key)));
    let Some((_, (count, sum))) = best else {
        return Vec::new();
    };
    let mode = sum.map(|v| v / count as f64);
    c.iter()
        .copied()
        .filter(|&i| {
            let v = colour(i as usize);
            (0..3).map(|k| (v[k] - mode[k]).powi(2)).sum::<f64>() <= SPREAD * SPREAD
        })
        .collect()
}

/// 4-connected components of the pixels `inside` accepts, joining
/// neighbours `join` accepts.
pub(crate) fn components(
    w: usize,
    h: usize,
    inside: impl Fn(usize) -> bool,
    join: impl Fn(usize, usize) -> bool,
) -> Vec<Vec<u32>> {
    let n = w * h;
    let mut seen = vec![false; n];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..n {
        if seen[start] || !inside(start) {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut members = Vec::new();
        while let Some(i) = stack.pop() {
            members.push(i as u32);
            for (ok, j) in neighbours(i, w, n) {
                if ok && !seen[j] && inside(j) && join(i, j) {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        out.push(members);
    }
    out
}

/// `m` (`sw` x `sh`) scaled to `w` x `h`, nearest neighbour.
pub(crate) fn nearest<T: Copy>(m: &[T], sw: usize, sh: usize, w: usize, h: usize) -> Vec<T> {
    let xs: Vec<usize> = (0..w).map(|x| (x * sw / w).min(sw - 1)).collect();
    (0..h)
        .flat_map(|y| {
            let row = (y * sh / h).min(sh - 1) * sw;
            xs.iter().map(move |&x| m[row + x])
        })
        .collect()
}
