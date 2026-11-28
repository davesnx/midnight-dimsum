//! The "page" part of an image: light, near-neutral paper connected to the
//! border, plus the ink on it. Ported from `src/mask.js` (tag 0.1.0).
//!
//! `page_region` grows from the border (queue BFS) and `classify_holes`
//! labels the remaining components (stack DFS). The visit orders match the
//! JS so floating-point sums match bit for bit. Both are order-independent
//! connected components, so they can become parallel labelling later
//! (`.workplace/docs/portable-core-language.md`, Parallelism).

use crate::color::{js_round, linear_to_oklab, toe};
use crate::image::Planes;

/// Thresholds (`DEFAULT_MASK`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskOptions {
    /// Toe lightness a background pixel must reach.
    pub light_min: f64,
    /// OKLab chroma above which a pixel is not "paper".
    pub chroma_max: f64,
    /// Max OKLab distance between neighbours while growing.
    pub step: f64,
    /// Paper pixels lie within this lightness of the mode ...
    pub paper_band: f64,
    /// ... for at least this share (snow and sky are spread out).
    pub paper_share: f64,
    /// Paper must carry dark ink covering this share of the image.
    pub min_ink: f64,
    /// Holes below this share of the image always join the page.
    pub small_hole: f64,
    /// A thick hole larger than this share is never ink (a dark panel).
    pub max_ink: f64,
    /// A hole that mostly vanishes under this erosion is a stroke ...
    pub thin_radius: usize,
    /// ... "mostly": less than this share survives.
    pub thin_share: f64,
    /// A neutral hole (mean chroma below this) ...
    pub ink_chroma: f64,
    /// ... with fewer mid-tone pixels than this is ink.
    pub ink_midtones: f64,
    /// A non-ink hole this flat is a graphic.
    pub graphic_flat: f64,
    /// White enclosed by a graphic is page only as one area this large.
    pub enclosed_min: f64,
    /// Matte blur radius in pixels.
    pub feather: usize,
}

impl Default for MaskOptions {
    fn default() -> Self {
        MaskOptions {
            light_min: 0.82,
            chroma_max: 0.05,
            step: 0.04,
            paper_band: 0.03,
            paper_share: 0.6,
            min_ink: 0.002,
            small_hole: 0.004,
            max_ink: 0.2,
            thin_radius: 2,
            thin_share: 0.35,
            ink_chroma: 0.05,
            ink_midtones: 0.4,
            graphic_flat: 0.5,
            enclosed_min: 0.01,
            feather: 1,
        }
    }
}

/// Toe-lightness OKLab planes.
#[derive(Debug, Clone, Default)]
pub struct Lab {
    pub l: Vec<f32>,
    pub a: Vec<f32>,
    pub b: Vec<f32>,
}

impl Lab {
    #[inline]
    pub fn chroma(&self, i: usize) -> f64 {
        (self.a[i] as f64).hypot(self.b[i] as f64)
    }
}

/// Per-pixel OKLab with toe lightness (`labPlanes`).
pub fn lab_planes(p: &Planes, out: &mut Lab) {
    let n = p.len();
    for v in [&mut out.l, &mut out.a, &mut out.b] {
        v.resize(n, 0.0);
    }
    for i in 0..n {
        let [l, a, b] = linear_to_oklab(p.r[i] as f64, p.g[i] as f64, p.b[i] as f64);
        out.l[i] = toe(l) as f32;
        out.a[i] = a as f32;
        out.b[i] = b as f32;
    }
}

/// Scalar results of `pageRegion`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RegionStats {
    pub edge_frac: f64,
    pub closed_frac: f64,
    pub border_light_frac: f64,
    pub paper_share: f64,
    pub ink_frac: f64,
    pub is_page: bool,
}

/// `pageRegion`: the masks and their statistics.
#[derive(Debug, Clone, Default)]
pub struct Region {
    /// Light region connected to the border.
    pub edge: Vec<u8>,
    /// Page: paper plus the ink on it (all zero when not a page).
    pub closed: Vec<u8>,
    /// `closed`, feathered.
    pub soft: Vec<f32>,
    /// Pixels within [`SEAM`] px of the page's boundary (`closed` dilated
    /// and not eroded); empty when there is no page.
    pub seam: Vec<u8>,
    pub stats: RegionStats,
}

/// Width in pixels of the band along the page/photo boundary where `matte`
/// takes the darker of the two treatments.
pub const SEAM: usize = 2;

/// Splits an image into "page" (paper plus the ink on it, to be inverted)
/// and "photo" (to be dimmed). See `src/mask.js` at 0.1.0 for the reasoning.
pub fn page_region(p: &Planes, lab: &Lab, o: &MaskOptions) -> Region {
    let (w, h) = (p.width as usize, p.height as usize);
    let n = w * h;
    let l = &lab.l;
    let light: Vec<u8> = (0..n)
        .map(|i| {
            u8::from(
                p.a[i] as f64 > 0.5 && l[i] as f64 >= o.light_min && lab.chroma(i) <= o.chroma_max,
            )
        })
        .collect();

    let mut edge = vec![0u8; n];
    let mut queue = vec![0u32; n];
    let (mut head, mut tail) = (0usize, 0usize);
    let (mut border, mut border_light) = (0u64, 0u64);
    let mut seed = |i: usize| {
        border += 1;
        if light[i] != 0 {
            border_light += 1;
            if edge[i] == 0 {
                edge[i] = 1;
                queue[tail] = i as u32;
                tail += 1;
            }
        }
    };
    for x in 0..w {
        seed(x);
        if h > 1 {
            seed((h - 1) * w + x);
        }
    }
    for y in 1..h.saturating_sub(1) {
        seed(y * w);
        if w > 1 {
            seed(y * w + w - 1);
        }
    }
    let s2 = o.step * o.step;
    while head < tail {
        let i = queue[head] as usize;
        head += 1;
        for (inside, j) in neighbours(i, w, n) {
            if !inside || edge[j] != 0 || light[j] == 0 {
                continue;
            }
            let dl = lab.l[i] as f64 - lab.l[j] as f64;
            let da = lab.a[i] as f64 - lab.a[j] as f64;
            let db = lab.b[i] as f64 - lab.b[j] as f64;
            if dl * dl + da * da + db * db > s2 {
                continue;
            }
            edge[j] = 1;
            queue[tail] = j as u32;
            tail += 1;
        }
    }

    let (paper_share, paper_l) = flat_share(&edge, l, o.paper_band);
    let paperish: Vec<u8> = (0..n)
        .map(|i| u8::from(light[i] != 0 && (l[i] as f64 - paper_l).abs() <= o.paper_band))
        .collect();
    let (mut closed, ink_frac) = classify_holes(&edge, &paperish, w, h, lab, o);
    let is_page = tail > 0 && paper_share >= o.paper_share && ink_frac >= o.min_ink;
    if !is_page {
        closed.fill(0);
    }
    let soft = feather(&closed, w, h, o.feather);
    let seam = if is_page {
        let grown = dilate(&closed, w, h, SEAM);
        let shrunk = erode(&closed, w, h, SEAM);
        grown
            .iter()
            .zip(&shrunk)
            .map(|(&g, &s)| u8::from(g != 0 && s == 0))
            .collect()
    } else {
        Vec::new()
    };

    let count = |m: &[u8]| m.iter().map(|&v| v as u64).sum::<u64>() as f64;
    let stats = RegionStats {
        edge_frac: count(&edge) / n as f64,
        closed_frac: count(&closed) / n as f64,
        border_light_frac: if border > 0 {
            border_light as f64 / border as f64
        } else {
            0.0
        },
        paper_share,
        ink_frac,
        is_page,
    };
    Region {
        edge,
        closed,
        soft,
        seam,
        stats,
    }
}

/// Lightness mode of the masked pixels and the share within `band` of it.
fn flat_share(mask: &[u8], l: &[f32], band: f64) -> (f64, f64) {
    const BINS: usize = 200;
    let mut hist = [0u32; BINS + 1];
    let mut total = 0u64;
    for (i, &m) in mask.iter().enumerate() {
        if m == 0 {
            continue;
        }
        let bin = js_round(l[i] as f64 * BINS as f64).clamp(0.0, BINS as f64) as usize;
        hist[bin] += 1;
        total += 1;
    }
    if total == 0 {
        return (0.0, 1.0);
    }
    let r = js_round(band * BINS as f64) as usize;
    let mut peak = 0;
    for c in 1..=BINS {
        if hist[c] > hist[peak] {
            peak = c;
        }
    }
    let mut best = 0u64;
    for c in 0..=BINS {
        let s: u64 = hist[c.saturating_sub(r)..=(c + r).min(BINS)]
            .iter()
            .map(|&v| v as u64)
            .sum();
        best = best.max(s);
    }
    (best as f64 / total as f64, peak as f64 / BINS as f64)
}

/// Per-component counters of `classifyHoles`.
#[derive(Default)]
struct Component {
    count: usize,
    drawn: usize,
    chroma: f64,
    mid: usize,
    dark: usize,
    thick: usize,
    flat: usize,
}

/// The 4-neighbours of `i`, in the JS visit order (left, right, up, down).
#[inline]
fn neighbours(i: usize, w: usize, n: usize) -> [(bool, usize); 4] {
    let x = i % w;
    [
        (x > 0, i.wrapping_sub(1)),
        (x + 1 < w, i + 1),
        (i >= w, i.wrapping_sub(w)),
        (i + w < n, i + w),
    ]
}

/// State of `classifyHoles`' component scans.
struct Holes<'a> {
    w: usize,
    n: usize,
    paperish: &'a [u8],
    core: Vec<u8>,
    lab: &'a Lab,
    o: &'a MaskOptions,
    stack: Vec<u32>,
    members: Vec<u32>,
    dark_ink: usize,
    /// Graphic holes, as ranges into `graphic_members`.
    graphics: Vec<(usize, usize)>,
    graphic_members: Vec<u32>,
}

impl Holes<'_> {
    fn same(&self, i: usize, j: usize) -> bool {
        let Lab { l, a, b } = self.lab;
        (l[i] as f64 - l[j] as f64).abs() < 0.01
            && (a[i] as f64 - a[j] as f64).abs() < 0.01
            && (b[i] as f64 - b[j] as f64).abs() < 0.01
    }

    fn is_flat(&self, i: usize) -> bool {
        (i % self.w == self.w - 1 || self.same(i, i + 1))
            && (i + self.w >= self.n || self.same(i, i + self.w))
    }

    /// Labels the components of pixels not yet `seen`; `split` keeps graphics
    /// from being collected again (second pass).
    fn scan(&mut self, seen: &mut [u8], split: bool, out: &mut [u8]) {
        let (w, n, o) = (self.w, self.n, self.o);
        for start in 0..n {
            if seen[start] != 0 {
                continue;
            }
            let mut c = Component::default();
            let mut top = 0;
            seen[start] = 1;
            self.stack[top] = start as u32;
            top += 1;
            while top > 0 {
                top -= 1;
                let i = self.stack[top] as usize;
                self.members[c.count] = i as u32;
                c.count += 1;
                if self.paperish[i] == 0 {
                    c.drawn += 1;
                    c.chroma += self.lab.chroma(i);
                    let li = self.lab.l[i] as f64;
                    if li > 0.3 && li < 0.75 {
                        c.mid += 1;
                    }
                    if li < 0.6 {
                        c.dark += 1;
                    }
                    c.thick += self.core[i] as usize;
                    if self.is_flat(i) {
                        c.flat += 1;
                    }
                }
                for (inside, j) in neighbours(i, w, n) {
                    if inside && seen[j] == 0 {
                        seen[j] = 1;
                        self.stack[top] = j as u32;
                        top += 1;
                    }
                }
            }
            let drawn = c.drawn as f64;
            let ink = drawn <= o.small_hole * n as f64
                || (c.thick as f64) < o.thin_share * drawn
                || (drawn <= o.max_ink * n as f64
                    && c.chroma / drawn <= o.ink_chroma
                    && c.mid as f64 / drawn <= o.ink_midtones);
            if ink {
                self.dark_ink += c.dark;
                for &m in &self.members[..c.count] {
                    out[m as usize] = 1;
                }
            } else if !split && c.count > c.drawn && c.flat as f64 >= o.graphic_flat * drawn {
                self.graphics.push((self.graphic_members.len(), c.count));
                self.graphic_members
                    .extend_from_slice(&self.members[..c.count]);
            }
        }
    }
}

// Paper-coloured pixels enclosed by ink take no part in a hole's statistics:
// the hole is judged by what is drawn on the paper. A non-ink hole that is a
// flat graphic gets a second pass: its large paper-coloured areas are page,
// and its drawn pixels are split into their own components and judged again.
fn classify_holes(
    edge: &[u8],
    paperish: &[u8],
    w: usize,
    h: usize,
    lab: &Lab,
    o: &MaskOptions,
) -> (Vec<u8>, f64) {
    let n = w * h;
    let mut out = edge.to_vec();
    if !edge.contains(&1) {
        return (out, 0.0);
    }
    let rest: Vec<u8> = (0..n)
        .map(|i| u8::from(edge[i] == 0 && paperish[i] == 0))
        .collect();
    let mut holes = Holes {
        w,
        n,
        paperish,
        core: erode(&rest, w, h, o.thin_radius),
        lab,
        o,
        stack: vec![0; n],
        members: vec![0; n],
        dark_ink: 0,
        graphics: Vec::new(),
        graphic_members: Vec::new(),
    };

    holes.scan(&mut edge.to_vec(), false, &mut out);
    if !holes.graphics.is_empty() {
        let mut seen = vec![1u8; n];
        let mut white = vec![0u8; n];
        for &(start, len) in &holes.graphics {
            for &i in &holes.graphic_members[start..start + len] {
                let i = i as usize;
                if paperish[i] != 0 {
                    white[i] = 1;
                } else {
                    seen[i] = 0;
                }
            }
        }
        // Large enclosed white areas become page; small ones (letters) do not.
        let (stack, members) = (&mut holes.stack, &mut holes.members);
        for start in 0..n {
            if white[start] == 0 {
                continue;
            }
            let (mut top, mut count) = (0, 0);
            white[start] = 0;
            stack[top] = start as u32;
            top += 1;
            while top > 0 {
                top -= 1;
                let i = stack[top] as usize;
                members[count] = i as u32;
                count += 1;
                for (inside, j) in neighbours(i, w, n) {
                    if inside && white[j] != 0 {
                        white[j] = 0;
                        stack[top] = j as u32;
                        top += 1;
                    }
                }
            }
            let large = count as f64 >= o.enclosed_min * n as f64;
            for &m in &members[..count] {
                if large {
                    out[m as usize] = 1;
                } else {
                    seen[m as usize] = 0;
                }
            }
        }
        holes.scan(&mut seen, true, &mut out);
    }
    (out, holes.dark_ink as f64 / n as f64)
}

/// Square structuring element, separable. Outside the image counts as "set"
/// for erosion so that a region touching the border does not shrink there.
fn morph(src: &[u8], w: usize, h: usize, r: usize, is_max: bool) -> Vec<u8> {
    let (outside, init, stop) = if is_max { (0, 0, 1) } else { (1, 1, 0) };
    let better = |s: u8, v: u8| if is_max { s > v } else { s < v };
    let r = r as isize;
    let mut tmp = vec![0u8; w * h];
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut v = init;
            for d in -r..=r {
                let xx = x as isize + d;
                let s = if xx < 0 || xx >= w as isize {
                    outside
                } else {
                    src[y * w + xx as usize]
                };
                if better(s, v) {
                    v = s;
                }
                if v == stop {
                    break;
                }
            }
            tmp[y * w + x] = v;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut v = init;
            for d in -r..=r {
                let yy = y as isize + d;
                let s = if yy < 0 || yy >= h as isize {
                    outside
                } else {
                    tmp[yy as usize * w + x]
                };
                if better(s, v) {
                    v = s;
                }
                if v == stop {
                    break;
                }
            }
            out[y * w + x] = v;
        }
    }
    out
}

pub fn dilate(m: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    morph(m, w, h, r, true)
}

pub fn erode(m: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
    morph(m, w, h, r, false)
}

/// Two box blurs of radius r: a soft matte from a binary mask.
pub fn feather(mask: &[u8], w: usize, h: usize, r: usize) -> Vec<f32> {
    let a: Vec<f32> = mask.iter().map(|&v| v as f32).collect();
    let a = box_blur(&a, w, h, r);
    box_blur(&a, w, h, r)
}

fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let (wi, hi, r) = (w as isize, h as isize, r as isize);
    let mut tmp = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        let (mut acc, mut cnt) = (0f64, 0i64);
        for x in -r..wi + r {
            if x + r < wi && x + r >= 0 {
                acc += src[y * w + (x + r) as usize] as f64;
                cnt += 1;
            }
            if x - r > 0 && x - r - 1 < wi {
                acc -= src[y * w + (x - r - 1) as usize] as f64;
                cnt -= 1;
            }
            if x >= 0 && x < wi {
                tmp[y * w + x as usize] = (acc / cnt as f64) as f32;
            }
        }
    }
    for x in 0..w {
        let (mut acc, mut cnt) = (0f64, 0i64);
        for y in -r..hi + r {
            if y + r < hi && y + r >= 0 {
                acc += tmp[(y + r) as usize * w + x] as f64;
                cnt += 1;
            }
            if y - r > 0 && y - r - 1 < hi {
                acc -= tmp[(y - r - 1) as usize * w + x] as f64;
                cnt -= 1;
            }
            if y >= 0 && y < hi {
                out[y as usize * w + x] = (acc / cnt as f64) as f32;
            }
        }
    }
    out
}
