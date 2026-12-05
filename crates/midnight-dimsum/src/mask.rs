//! The "page" part of an image: light, near-neutral paper connected to the
//! border, plus the ink on it. Ported from `src/mask.js` (commit 8b7a67b).
//!
//! `page_region` grows from the border (queue BFS) and `classify_holes`
//! labels the remaining components (stack DFS). The visit orders match the
//! JS so floating-point sums match bit for bit. Both are order-independent
//! connected components, so they can become parallel labelling later
//! (`.workplace/docs/portable-core-language.md`, Parallelism).

use crate::color::{js_round, linear_to_oklab, toe};
use crate::image::{Planes, Rgba, shrink};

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
    /// Those paper pixels are one colour: their RMS OKLab a/b distance from
    /// their mean colour is at most this (a pastel photo's sky, wall and
    /// umbrellas are not; cream paper is).
    pub paper_spread: f64,
    /// Paper must carry dark ink covering this share of the image.
    pub min_ink: f64,
    /// Paper touching less than this share of the border (a white shirt at
    /// the bottom of a portrait) ...
    pub border_min: f64,
    /// ... must carry ink covering at least this share of the page.
    pub border_ink: f64,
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
    /// ... or below this when mostly dark: dark grey ink is truly grey, a
    /// dull photo (a portrait in a navy coat) is not ...
    pub ink_chroma_dark: f64,
    /// ... with fewer mid-tone pixels than this is ink.
    pub ink_midtones: f64,
    /// A non-ink hole this flat is a graphic.
    pub graphic_flat: f64,
    /// A hole up to `max_ink` with no paper inside and at least this share
    /// of flat drawn pixels is a flat mark (a chart bar, a badge, an avatar
    /// disc), judged ink whatever its size or colour; the colour vote may
    /// still overrule it. It is no evidence of a page: its pixels do not
    /// count toward `min_ink` (a map's legend bar is such a mark). Above 1
    /// the rule is off.
    pub mark_flat: f64,
    /// Holes of one dominant colour get one treatment: the one covering more
    /// of their pixels (see `Holes::settle`).
    pub colour_vote: bool,
    /// White enclosed by a graphic is page only as one area this large.
    pub enclosed_min: f64,
    /// Mostly dark ink whose core (what survives the `thin_radius` erosion)
    /// covers at least this share of its drawn pixels is solid: a filled
    /// button, a bar, a dark panel, which inversion turns into a light area. Coloured holes of one dominant colour are judged
    /// together; neutral ones (black text and a black button) one by one.
    /// Needs `colour_vote`.
    pub solid_share: f64,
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
            paper_spread: 0.012,
            min_ink: 0.002,
            border_min: 0.1,
            border_ink: 0.05,
            small_hole: 0.004,
            max_ink: 0.2,
            thin_radius: 2,
            thin_share: 0.35,
            ink_chroma: 0.05,
            ink_chroma_dark: 0.02,
            ink_midtones: 0.4,
            graphic_flat: 0.5,
            mark_flat: 0.5,
            colour_vote: true,
            enclosed_min: 0.01,
            solid_share: 0.5,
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
    /// Toe lightness of the paper (the mode of `edge`).
    pub paper_l: f64,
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
    /// Solid ink in the page (see `MaskOptions::solid_share`); all zero when
    /// not a page.
    pub solid: Vec<u8>,
    /// Pixels within [`SEAM`] px of the page's boundary (`closed` dilated
    /// and not eroded); empty when there is no page.
    pub seam: Vec<u8>,
    pub stats: RegionStats,
}

/// Width in pixels of the band along the page/photo boundary where `matte`
/// takes the darkest of the two treatments and the nearest photo pixel; on
/// the photo side the inverted treatment competes only up to
/// [`SEAM_CHROMA`].
pub const SEAM: usize = 2;

/// Paper mixed with grey or black ink is near-neutral: a seam pixel on the
/// photo side with more OKLab chroma than this is photo (a pale sky at a
/// photo's edge), and inverting it would leave a dark tinted rim.
pub const SEAM_CHROMA: f64 = 0.015;

/// Splits an image into "page" (paper plus the ink on it, to be inverted)
/// and "photo" (to be dimmed). See `src/mask.js` at 0.0.4 for the reasoning.
pub fn page_region(p: &Planes, lab: &Lab, o: &MaskOptions) -> Region {
    let (w, h) = (p.width as usize, p.height as usize);
    let n = w * h;
    let l = &lab.l;
    let light: Vec<u8> = (0..n).map(|i| u8::from(is_light(p, lab, o, i))).collect();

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
    let paper_spread = colour_spread(&edge, &paperish, lab);
    let (mut closed, mut solid, ink_frac) = classify_holes(&edge, &paperish, w, h, lab, o);
    let count = |m: &[u8]| m.iter().map(|&v| v as u64).sum::<u64>() as f64;
    let border_light_frac = if border > 0 {
        border_light as f64 / border as f64
    } else {
        0.0
    };
    let anchored =
        border_light_frac >= o.border_min || ink_frac >= o.border_ink * count(&closed) / n as f64;
    let is_page = tail > 0
        && paper_share >= o.paper_share
        && paper_spread <= o.paper_spread
        && ink_frac >= o.min_ink
        && anchored;
    if !is_page {
        closed.fill(0);
        solid.fill(0);
    }
    let soft = feather(&closed, w, h, o.feather);
    let seam = if is_page {
        seam_band(&closed, w, h)
    } else {
        Vec::new()
    };

    let stats = RegionStats {
        edge_frac: count(&edge) / n as f64,
        closed_frac: count(&closed) / n as f64,
        border_light_frac,
        paper_share,
        paper_l,
        ink_frac,
        is_page,
    };
    Region {
        edge,
        closed,
        soft,
        solid,
        seam,
        stats,
    }
}

fn colour_spread(edge: &[u8], paperish: &[u8], lab: &Lab) -> f64 {
    let (mut n, mut a, mut b, mut sq) = (0usize, 0f64, 0f64, 0f64);
    for i in (0..edge.len()).filter(|&i| edge[i] != 0 && paperish[i] != 0) {
        let (ai, bi) = (lab.a[i] as f64, lab.b[i] as f64);
        n += 1;
        a += ai;
        b += bi;
        sq += ai * ai + bi * bi;
    }
    if n == 0 {
        return 0.0;
    }
    let n = n as f64;
    (sq / n - (a / n).powi(2) - (b / n).powi(2)).max(0.0).sqrt()
}

fn is_light(p: &Planes, lab: &Lab, o: &MaskOptions, i: usize) -> bool {
    p.a[i] as f64 > 0.5 && lab.l[i] as f64 >= o.light_min && lab.chroma(i) <= o.chroma_max
}

fn seam_band(closed: &[u8], w: usize, h: usize) -> Vec<u8> {
    let grown = dilate(closed, w, h, SEAM);
    let shrunk = erode(closed, w, h, SEAM);
    grown
        .iter()
        .zip(&shrunk)
        .map(|(&g, &s)| u8::from(g != 0 && s == 0))
        .collect()
}

/// Long side at which [`page_region_fixed`] computes the mask. The
/// thresholds in pixels (`step`, `thin_radius`, flatness, `feather`, [`SEAM`])
/// are tuned at this size.
pub const MASK_SIDE: u32 = 480;

/// [`page_region`] made independent of the image size: an image larger than
/// [`MASK_SIDE`] is shrunk to it, and the masks are scaled back up. At full
/// size, paper-coloured pixels within one shrunk pixel of the paper join it,
/// so thin lines on the paper keep no halo. `p` and `lab` are `img` at full
/// size.
pub fn page_region_fixed(img: Rgba<'_>, p: &Planes, lab: &Lab, o: &MaskOptions) -> Region {
    let (w, h) = (img.width(), img.height());
    let long = w.max(h);
    if long <= MASK_SIDE {
        return page_region(p, lab, o);
    }
    let side =
        |v: u32| ((v as u64 * MASK_SIDE as u64 + long as u64 / 2) / long as u64).max(1) as u32;
    let (sw, sh) = (side(w), side(h));
    let mut small = Planes::default();
    shrink(img, sw, sh, &mut small);
    let mut small_lab = Lab::default();
    lab_planes(&small, &mut small_lab);
    let r = page_region(&small, &small_lab, o);
    let (sw, sh, w, h) = (sw as usize, sh as usize, w as usize, h as usize);
    let up = |m: &[u8]| upscale(m, sw, sh, w, h);
    let (mut edge, mut closed) = (up(&r.edge), up(&r.closed));
    let near_edge = up(&dilate(&r.edge, sw, sh, 1));
    let near_closed = up(&dilate(&r.closed, sw, sh, 1));
    for i in 0..w * h {
        let light = is_light(p, lab, o, i);
        let paper = light && (lab.l[i] as f64 - r.stats.paper_l).abs() <= o.paper_band;
        edge[i] = u8::from((edge[i] != 0 && light) || (near_edge[i] != 0 && paper));
        closed[i] |= u8::from(near_closed[i] != 0 && paper);
    }
    let soft = feather(&closed, w, h, o.feather);
    let seam = if r.stats.is_page {
        seam_band(&closed, w, h)
    } else {
        Vec::new()
    };
    Region {
        edge,
        solid: up(&r.solid),
        closed,
        soft,
        seam,
        stats: r.stats,
    }
}

fn upscale(m: &[u8], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u8> {
    let axis = |len: usize, slen: usize| -> Vec<(usize, usize, f32)> {
        (0..len)
            .map(|x| {
                let u = ((x as f64 + 0.5) * slen as f64 / len as f64 - 0.5).max(0.0);
                let x0 = (u as usize).min(slen - 1);
                (x0, (x0 + 1).min(slen - 1), (u - x0 as f64) as f32)
            })
            .collect()
    };
    let (xs, ys) = (axis(w, sw), axis(h, sh));
    let mut out = vec![0u8; w * h];
    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        for (x, &(x0, x1, fx)) in xs.iter().enumerate() {
            let v = |yy: usize, xx: usize| m[yy * sw + xx] as f32;
            let top = v(y0, x0) + fx * (v(y0, x1) - v(y0, x0));
            let bottom = v(y1, x0) + fx * (v(y1, x1) - v(y1, x0));
            out[y * w + x] = u8::from(top + fy * (bottom - top) >= 0.5);
        }
    }
    out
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
    /// With `colour_vote`: every hole judged so far, its members in `kept`.
    judged: Vec<Judged>,
    kept: Vec<u32>,
    /// Per quantised colour: pixel counts in `dominant`, tally slots in
    /// `settle` (zero between uses). Empty without `colour_vote`.
    counts: Vec<u32>,
    touched: Vec<u32>,
}

/// A hole awaiting the colour vote.
struct Judged {
    start: usize,
    len: usize,
    drawn: usize,
    dark: usize,
    thick: usize,
    /// Mean OKLab chroma of the drawn pixels.
    chroma: f64,
    ink: bool,
    /// Ink only as a flat mark: not counted toward `min_ink`.
    mark: bool,
    /// Dominant colour, when the hole has one and may vote.
    colour: Option<u32>,
}

/// Holes with fewer drawn pixels than this have no dominant colour.
const VOTE_MIN: usize = 20;
/// Dominant colour: OKLab (toe) quantised to this step ...
const VOTE_STEP: f64 = 0.03;
/// ... covering at least this share of the hole's core (or drawn) pixels.
const VOTE_SHARE: f64 = 0.5;

impl Holes<'_> {
    /// The quantised colour covering at least `VOTE_SHARE` of the hole's
    /// core pixels (its drawn pixels when it has too few core pixels).
    fn dominant(&mut self, count: usize) -> Option<u32> {
        let members = &self.members[..count];
        let (paperish, core) = (self.paperish, &self.core);
        let drawn = |i: &&u32| paperish[**i as usize] == 0;
        let use_core = members
            .iter()
            .filter(drawn)
            .filter(|&&i| core[i as usize] != 0)
            .count()
            >= VOTE_MIN;
        let q = |v: f32, off: f64| ((v as f64 + off) / VOTE_STEP).floor().clamp(0.0, 63.0) as u32;
        let mut total = 0;
        for &i in members.iter().filter(drawn) {
            let i = i as usize;
            if use_core && core[i] == 0 {
                continue;
            }
            let key =
                q(self.lab.l[i], 0.0) << 12 | q(self.lab.a[i], 0.5) << 6 | q(self.lab.b[i], 0.5);
            if self.counts[key as usize] == 0 {
                self.touched.push(key);
            }
            self.counts[key as usize] += 1;
            total += 1;
        }
        let (mut best, mut top) = (0, 0);
        for &k in &self.touched {
            let c = self.counts[k as usize];
            if c > top || (c == top && k < best) {
                (best, top) = (k, c);
            }
            self.counts[k as usize] = 0;
        }
        self.touched.clear();
        (total >= VOTE_MIN && top as f64 >= VOTE_SHARE * total as f64).then_some(best)
    }

    /// The colour vote: holes of one dominant colour take the treatment that
    /// covers more of their drawn pixels. Dark neutral ink (text) stays ink,
    /// so a dark photo never drags text into the dim.
    fn settle(&mut self, out: &mut [u8], solid: &mut [u8]) {
        // Ink and photo pixels per colour, and the core and dark pixels of
        // all of them; `counts` maps a colour to its slot + 1.
        let mut tally: Vec<(usize, usize, usize, usize)> = Vec::new();
        for j in &self.judged {
            let Some(k) = j.colour else { continue };
            let slot = &mut self.counts[k as usize];
            if *slot == 0 {
                tally.push((0, 0, 0, 0));
                *slot = tally.len() as u32;
            }
            let t = &mut tally[*slot as usize - 1];
            if j.ink {
                t.0 += j.drawn;
            } else {
                t.1 += j.drawn;
            }
            t.2 += j.thick;
            t.3 += j.dark;
        }
        for j in &self.judged {
            let (ink, thick, dark, drawn) = match j.colour {
                Some(k) => {
                    let (ink_px, photo_px, thick, dark) =
                        tally[self.counts[k as usize] as usize - 1];
                    let ink = ink_px >= photo_px
                        || (j.ink && 2 * j.dark > j.drawn && j.chroma <= self.o.ink_chroma);
                    if j.chroma > self.o.ink_chroma {
                        (ink, thick, dark, ink_px + photo_px)
                    } else {
                        (ink, j.thick, j.dark, j.drawn)
                    }
                }
                None => (j.ink, j.thick, j.dark, j.drawn),
            };
            if ink {
                if !j.mark {
                    self.dark_ink += j.dark;
                }
                let is_solid =
                    2 * dark > drawn && thick as f64 >= self.o.solid_share * drawn as f64;
                for &m in &self.kept[j.start..j.start + j.len] {
                    out[m as usize] = 1;
                    solid[m as usize] = u8::from(is_solid);
                }
            }
        }
    }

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
            let neutral = if 2 * c.dark > c.drawn {
                o.ink_chroma_dark
            } else {
                o.ink_chroma
            };
            let text = drawn <= o.small_hole * n as f64
                || (c.thick as f64) < o.thin_share * drawn
                || (drawn <= o.max_ink * n as f64
                    && c.chroma / drawn <= neutral
                    && c.mid as f64 / drawn <= o.ink_midtones);
            let mark = !text
                && drawn <= o.max_ink * n as f64
                && c.count == c.drawn
                && c.flat as f64 >= o.mark_flat * drawn;
            let ink = text || mark;
            let graphic =
                !ink && !split && c.count > c.drawn && c.flat as f64 >= o.graphic_flat * drawn;
            if graphic {
                self.graphics.push((self.graphic_members.len(), c.count));
                self.graphic_members
                    .extend_from_slice(&self.members[..c.count]);
            } else if o.colour_vote {
                let colour = if drawn <= o.max_ink * n as f64 {
                    self.dominant(c.count)
                } else {
                    None
                };
                self.judged.push(Judged {
                    start: self.kept.len(),
                    len: c.count,
                    drawn: c.drawn,
                    dark: c.dark,
                    thick: c.thick,
                    chroma: c.chroma / drawn,
                    ink,
                    mark,
                    colour,
                });
                self.kept.extend_from_slice(&self.members[..c.count]);
            } else if ink {
                if !mark {
                    self.dark_ink += c.dark;
                }
                for &m in &self.members[..c.count] {
                    out[m as usize] = 1;
                }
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
) -> (Vec<u8>, Vec<u8>, f64) {
    let n = w * h;
    let mut out = edge.to_vec();
    let mut solid = vec![0u8; n];
    if !edge.contains(&1) {
        return (out, solid, 0.0);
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
        judged: Vec::new(),
        kept: Vec::new(),
        counts: if o.colour_vote {
            vec![0; 1 << 18]
        } else {
            Vec::new()
        },
        touched: Vec::new(),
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
    if o.colour_vote {
        holes.settle(&mut out, &mut solid);
    }
    (out, solid, holes.dark_ink as f64 / n as f64)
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
