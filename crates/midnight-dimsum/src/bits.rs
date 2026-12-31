//! Masks with one bit per pixel, and their connected components.

use std::ops::Range;

/// Each row starts on a new word; the unused bits of its last word are 0.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Bits {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) stride: usize,
    words: Vec<u64>,
}

/// The words that `from..to` touches, each with the bits it has inside.
#[inline]
pub(crate) fn spans(from: usize, to: usize) -> impl Iterator<Item = (usize, u64)> {
    (from / 64..to.div_ceil(64)).map(move |k| {
        let low = !0 << from.saturating_sub(k * 64).min(63);
        let high = !0 >> ((k + 1) * 64).saturating_sub(to).min(63);
        (k, if from < to { low & high } else { 0 })
    })
}

/// The positions of the set bits.
#[inline]
pub(crate) fn ones(mut word: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (word != 0).then(|| {
            let k = word.trailing_zeros() as usize;
            word &= word - 1;
            k
        })
    })
}

/// The lowest bits of eight bytes.
pub(crate) fn lowest(bytes: u64) -> u64 {
    bytes.wrapping_mul(0x0102_0408_1020_4080) >> 56
}

fn packed(lanes: [u8; 64]) -> u64 {
    lanes
        .chunks_exact(8)
        .enumerate()
        .fold(0, |word, (k, lane)| {
            let lane = lane.iter().rev().fold(0u64, |v, &b| v << 8 | b as u64);
            word | lowest(lane) << (8 * k)
        })
}

/// `packed` one test after the other, for targets without vectors.
fn gathered(tests: impl DoubleEndedIterator<Item = bool>) -> u64 {
    tests
        .rev()
        .fold(0, |word, test| word << 1 | u64::from(test))
}

/// The positions (up to 64) where two rows hold the same value.
#[inline]
pub(crate) fn equal(a: &[u32], b: &[u32]) -> u64 {
    if cfg!(target_arch = "wasm32") {
        return gathered(a.iter().zip(b).map(|(a, b)| a == b));
    }
    let mut same = [0u8; 64];
    for (same, (a, b)) in same.iter_mut().zip(a.iter().zip(b)) {
        *same = u8::from(a == b);
    }
    packed(same)
}

/// The positions (up to 64) of the values that pass `test`. `same` are those
/// of the values equal to the one before.
#[inline]
pub(crate) fn passing(row: &[u32], same: u64, test: impl Fn(u32) -> bool) -> u64 {
    if same | 1 == !0 {
        return if test(row[0]) { !0 } else { 0 };
    }
    if cfg!(target_arch = "wasm32") {
        return gathered(row.iter().map(|&v| test(v)));
    }
    let mut lanes = [0u8; 64];
    if let Ok(row) = <&[u32; 64]>::try_from(row) {
        for (lane, &v) in lanes.iter_mut().zip(row) {
            *lane = u8::from(test(v));
        }
    } else {
        for (lane, &v) in lanes.iter_mut().zip(row) {
            *lane = u8::from(test(v));
        }
    }
    packed(lanes)
}

impl Bits {
    pub(crate) fn new(w: usize, h: usize) -> Self {
        let stride = w.div_ceil(64);
        Bits {
            w,
            h,
            stride,
            words: vec![0; stride * h],
        }
    }

    #[inline]
    pub(crate) fn row(&self, y: usize) -> &[u64] {
        &self.words[y * self.stride..][..self.stride]
    }

    #[inline]
    pub(crate) fn row_mut(&mut self, y: usize) -> &mut [u64] {
        &mut self.words[y * self.stride..][..self.stride]
    }

    #[inline]
    pub(crate) fn get(&self, x: usize, y: usize) -> bool {
        self.words[y * self.stride + x / 64] >> (x % 64) & 1 != 0
    }

    #[inline]
    pub(crate) fn fill(&mut self, y: usize, from: usize, to: usize) {
        let row = self.row_mut(y);
        for (k, inside) in spans(from, to) {
            row[k] |= inside;
        }
    }

    pub(crate) fn total(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// The runs of set bits of row `y`.
    pub(crate) fn runs(&self, y: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let row = self.row(y);
        let next = move |x: usize, flip: u64| {
            let mut from = !0 << (x % 64);
            for (k, &word) in row.iter().enumerate().skip(x / 64) {
                let word = (word ^ flip) & from;
                if word != 0 {
                    return (k * 64 + word.trailing_zeros() as usize).min(self.w);
                }
                from = !0;
            }
            self.w
        };
        let mut x = 0;
        std::iter::from_fn(move || {
            let from = next(x, 0);
            x = next(from, !0);
            (from < x).then_some(from..x)
        })
    }

    /// The indices of the set pixels, row by row.
    pub(crate) fn each(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.h).flat_map(move |y| {
            let words = self.row(y).iter().enumerate();
            words.flat_map(move |(k, &word)| ones(word).map(move |x| y * self.w + 64 * k + x))
        })
    }

    /// The bits of row `y` within `r` of `x`, that of `x - r` lowest; the
    /// outside is not set.
    #[inline]
    pub(crate) fn window(&self, x: usize, y: usize, r: usize) -> u64 {
        let row = self.row(y);
        let bits = if x < r {
            row[0] << (r - x)
        } else {
            let (k, shift) = ((x - r) / 64, (x - r) % 64);
            let after = row.get(k + 1).map_or(0, |v| v << 1 << (63 - shift));
            row[k] >> shift | after
        };
        bits & !(!0 << (2 * r + 1))
    }

    /// The pixels `64 * k..` of row `y`, each as the one `dx` px (63 at most)
    /// to its right and `dy` px below it; the outside is not set.
    #[inline]
    pub(crate) fn moved(&self, k: usize, y: usize, (dx, dy): (isize, isize)) -> u64 {
        let Some(y) = y.checked_add_signed(dy).filter(|&y| y < self.h) else {
            return 0;
        };
        let row = self.row(y);
        match dx {
            0 => row[k],
            1.. => row[k] >> dx | row.get(k + 1).map_or(0, |v| v << (64 - dx)),
            _ => row[k] << -dx | k.checked_sub(1).map_or(0, |k| row[k] >> (64 + dx)),
        }
    }

    pub(crate) fn zip(&self, other: &Bits, f: impl Fn(u64, u64) -> u64) -> Bits {
        let words = self.words.iter().zip(&other.words);
        Bits {
            words: words.map(|(&a, &b)| f(a, b)).collect(),
            ..*self
        }
    }

    pub(crate) fn not(&self) -> Bits {
        let mut full = Bits::new(self.w, self.h);
        for y in 0..self.h {
            full.fill(y, 0, self.w);
        }
        full.zip(self, |f, v| f & !v)
    }

    /// Set pixels and every pixel within `r` px of one, in a square.
    pub(crate) fn grow(&self, r: usize) -> Bits {
        let mut wide = self.clone();
        for y in 0..self.h {
            let row = wide.row_mut(y);
            for _ in 0..r {
                let mut before = 0;
                for k in 0..row.len() {
                    let (word, after) = (row[k], row.get(k + 1).map_or(0, |v| v << 63));
                    row[k] = word | word << 1 | before | word >> 1 | after;
                    before = word >> 63;
                }
            }
            if self.w % 64 != 0 {
                if let Some(last) = row.last_mut() {
                    *last &= !0 >> (64 - self.w % 64);
                }
            }
        }
        let mut out = wide.clone();
        for y in 0..self.h {
            for near in y.saturating_sub(r)..(y + r + 1).min(self.h) {
                if near != y {
                    for (o, &v) in out.row_mut(y).iter_mut().zip(wide.row(near)) {
                        *o |= v;
                    }
                }
            }
        }
        out
    }

    /// Set pixels with no unset pixel within `r` px; the outside counts as
    /// set.
    pub(crate) fn shrink(&self, r: usize) -> Bits {
        self.not().grow(r).not()
    }

    /// Some rows of the mask at a larger size: interpolated linearly, then cut
    /// at a half.
    pub(crate) fn scaled(&self, w: usize, h: usize, rows: Range<usize>) -> Bits {
        let taps = |len: usize, out: usize, some: Range<usize>| -> Vec<(usize, usize, f32)> {
            some.map(|x| {
                let u = ((x as f64 + 0.5) * len as f64 / out as f64 - 0.5).max(0.0);
                let from = (u as usize).min(len - 1);
                (from, (from + 1).min(len - 1), (u - from as f64) as f32)
            })
            .collect()
        };
        let (xs, ys) = (taps(self.w, w, 0..w), taps(self.h, h, rows));
        let mut starts = vec![0; self.w + 1];
        for &(from, ..) in &xs {
            starts[from + 1] += 1;
        }
        for k in 0..self.w {
            starts[k + 1] += starts[k];
        }
        let right = |row: &[u64], k: usize| {
            let after = row.get(k + 1).map_or(0, |v| v << 63);
            let last = if k + 1 == row.len() {
                row[k] & 1 << ((self.w - 1) % 64)
            } else {
                0
            };
            row[k] >> 1 | after | last
        };
        let mut out = Bits::new(w, ys.len());
        for (y, &(top, bottom, fy)) in ys.iter().enumerate() {
            let (a, b) = (self.row(top), self.row(bottom));
            for k in 0..self.stride {
                let corners = [a[k], right(a, k), b[k], right(b, k)];
                let all = corners.iter().fold(!0, |all, c| all & c);
                let mixed = corners.iter().fold(0, |any, c| any | c) & !all;
                let mut full = all;
                while full != 0 {
                    let from = full.trailing_zeros();
                    let len = (full >> from).trailing_ones();
                    let at = |bit: u32| starts[k * 64 + bit as usize];
                    out.fill(y, at(from), at(from + len));
                    full &= !(u64::MAX >> (64 - len) << from);
                }
                for bit in ones(mixed) {
                    let [v00, v01, v10, v11] = corners.map(|c| (c >> bit & 1) as f32);
                    let cell = k * 64 + bit;
                    for x in starts[cell]..starts[cell + 1] {
                        let fx = xs[x].2;
                        let top = v00 + fx * (v01 - v00);
                        let bottom = v10 + fx * (v11 - v10);
                        if top + fy * (bottom - top) >= 0.5 {
                            out.fill(y, x, x + 1);
                        }
                    }
                }
            }
        }
        out
    }

    /// Adds the rows of a mask of the same width below its own.
    pub(crate) fn append(&mut self, below: Bits) {
        self.h += below.h;
        self.words.extend(below.words);
    }

    /// The bytes that are not 0.
    pub(crate) fn of_bytes(mask: &[u8], w: usize, h: usize) -> Self {
        assert_eq!(mask.len(), w * h, "a mask has a byte per pixel");
        let mut out = Bits::new(w, h);
        for (y, row) in mask.chunks_exact(w.max(1)).enumerate() {
            for (word, px) in out.row_mut(y).iter_mut().zip(row.chunks(64)) {
                let mut lanes = [0; 64];
                for (lane, &v) in lanes.iter_mut().zip(px) {
                    *lane = u8::from(v != 0);
                }
                *word = packed(lanes);
            }
        }
        out
    }

    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![0; self.w * self.h];
        for (y, row) in out.chunks_exact_mut(self.w.max(1)).enumerate() {
            for (px, &word) in row.chunks_mut(64).zip(self.row(y)) {
                for (k, v) in px.iter_mut().enumerate() {
                    *v = (word >> k & 1) as u8;
                }
            }
        }
        out
    }
}

/// Pixels `from..to` of row `y`, in the component of run `root`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Run {
    pub(crate) y: u32,
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) root: u32,
}

/// The connected components of a mask as runs of pixels, in raster order:
/// 4-connected when `reach` is 0, 8-connected when it is 1.
/// `joined(y, k)` has the bits of word `k` whose pixels connect to the one
/// on their left, and `touching(y, from, to)` whether any pixel of the span
/// connects to the one above it.
pub(crate) fn components(
    mask: &Bits,
    reach: u32,
    joined: impl Fn(usize, usize, u64) -> u64,
    touching: impl Fn(usize, usize, usize) -> bool,
) -> Vec<Run> {
    fn find(runs: &mut [Run], mut i: usize) -> usize {
        while runs[i].root as usize != i {
            let up = runs[runs[i].root as usize].root;
            runs[i].root = up;
            i = up as usize;
        }
        i
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut above = 0;
    for y in 0..mask.h {
        let start = runs.len();
        let (mut open, mut before) = (start, 0);
        for (k, &word) in mask.row(y).iter().enumerate() {
            let left = word << 1 | before;
            before = word >> 63;
            if word | left == 0 {
                continue;
            }
            let both = word & left;
            let join = if both == 0 {
                0
            } else {
                both & joined(y, k, both)
            };
            for x in ones(word & !join) {
                runs.push(Run {
                    y: y as u32,
                    from: (k * 64 + x) as u32,
                    to: mask.w as u32,
                    root: runs.len() as u32,
                });
            }
            for x in ones(left & !join) {
                runs[open].to = (k * 64 + x) as u32;
                open += 1;
            }
        }
        let (mut p, mut c) = (above, start);
        while p < start && c < runs.len() {
            let (a, b) = (runs[p], runs[c]);
            let (from, to) = (a.from.max(b.from), a.to.min(b.to));
            if from < to + reach {
                let (i, j) = (find(&mut runs, p), find(&mut runs, c));
                if i != j && touching(y, from as usize, to as usize) {
                    runs[i.max(j)].root = i.min(j) as u32;
                }
            }
            if a.to <= b.to {
                p += 1;
            } else {
                c += 1;
            }
        }
        above = start;
    }
    for i in 0..runs.len() {
        runs[i].root = runs[runs[i].root as usize].root;
    }
    runs
}

/// The connected components of a mask, each with its runs.
pub(crate) struct Blobs {
    pub(crate) runs: Vec<Run>,
    starts: Vec<u32>,
}

impl Blobs {
    /// `reach` as in [`components`].
    pub(crate) fn of(mask: &Bits, reach: u32) -> Self {
        let runs = components(mask, reach, |_, _, both| both, |_, _, _| true);
        let mut slots = vec![0u32; runs.len()];
        let mut starts = vec![0u32];
        for (i, r) in runs.iter().enumerate() {
            let root = r.root as usize;
            if root == i {
                slots[i] = starts.len() as u32 - 1;
                starts.push(0);
            }
            starts[slots[root] as usize + 1] += 1;
        }
        for k in 1..starts.len() {
            starts[k] += starts[k - 1];
        }
        let mut next = starts.clone();
        let mut sorted = runs.clone();
        for r in runs {
            let slot = &mut next[slots[r.root as usize] as usize];
            sorted[*slot as usize] = r;
            *slot += 1;
        }
        Blobs {
            runs: sorted,
            starts,
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &[Run]> {
        self.starts
            .windows(2)
            .map(|s| &self.runs[s[0] as usize..s[1] as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(w: usize, h: usize, one_in: u32) -> Bits {
        let mut bits = Bits::new(w, h);
        let mut state = 0x2545_f491u32;
        for y in 0..h {
            for x in 0..w {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if state >> 16 < 65_536 / one_in {
                    bits.fill(y, x, x + 1);
                }
            }
        }
        bits
    }

    #[test]
    fn words_hold_one_test_per_pixel() {
        let mut state = 7u32;
        let mut mixed = |_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % 3
        };
        let rows = [1, 7, 8, 63, 64].iter().flat_map(|&len| {
            let first_differs = (0..len).map(|x| u32::from(x == 0)).collect();
            [
                vec![0; len],
                first_differs,
                (0..len).map(&mut mixed).collect(),
            ]
        });
        for row in rows {
            let len = row.len();
            let row = [vec![5u32], row].concat();
            let (before, row) = (&row[..len], &row[1..]);
            let word = |test: &dyn Fn(usize) -> bool| {
                (0..len).fold(0, |word, x| word | u64::from(test(x)) << x)
            };
            let same = word(&|x| row[x] == before[x]);
            assert_eq!(equal(row, before), same);
            for wanted in 0..2 {
                let test = |v: u32| v == wanted;
                let passed = word(&|x| test(row[x]));
                assert_eq!(passing(row, same, test), passed);
                assert_eq!(gathered(row.iter().map(|&v| test(v))), passed);
            }
        }
    }

    /// What `mask::dilate` and `mask::erode` did byte by byte.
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

    #[test]
    fn grow_and_shrink_match_the_byte_morphology() {
        for (w, h) in [(1, 1), (5, 3), (64, 9), (131, 40)] {
            for r in 0..5 {
                let bits = noise(w, h, 9);
                let bytes = bits.to_bytes();
                assert_eq!(Bits::of_bytes(&bytes, w, h), bits);
                assert_eq!(bits.grow(r).to_bytes(), morph(&bytes, w, h, r, true));
                let holes = bits.not();
                assert_eq!(
                    holes.shrink(r).to_bytes(),
                    morph(&holes.to_bytes(), w, h, r, false)
                );
            }
        }
    }

    #[test]
    fn components_cover_the_mask_and_join_only_neighbours() {
        let bits = noise(150, 60, 2);
        let runs = components(&bits, 0, |_, _, _| !0, |_, _, _| true);
        let mut labels = vec![u32::MAX; 150 * 60];
        for r in &runs {
            for x in r.from..r.to {
                labels[(r.y * 150 + x) as usize] = r.root;
            }
        }
        for (i, &set) in bits.to_bytes().iter().enumerate() {
            assert_eq!(set != 0, labels[i] != u32::MAX);
            for (inside, j) in crate::mask::neighbours(i, 150, 150 * 60) {
                if set != 0 && inside && labels[j] != u32::MAX {
                    assert_eq!(labels[i], labels[j]);
                }
            }
        }
        let mut roots: Vec<u32> = runs.iter().map(|r| r.root).collect();
        roots.sort_unstable();
        roots.dedup();
        for root in roots {
            let first = runs.iter().position(|r| r.root == root).unwrap();
            assert_eq!(first as u32, root);
        }
    }
}
