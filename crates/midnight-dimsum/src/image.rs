//! RGBA8 views and planar linear images. Ported from `src/image.js` (commit 8b7a67b).

use crate::color::{DECODE, decode_f32, encode8_f32};
use crate::threads::{parallel, portion};
use crate::{Error, Result};

/// Borrowed RGBA8 image: rows top to bottom, no padding, straight alpha.
/// Only [`Rgba::new`] builds one, so its size is always consistent.
#[derive(Debug, Clone, Copy)]
pub struct Rgba<'a> {
    width: u32,
    height: u32,
    data: &'a [u8],
}

impl<'a> Rgba<'a> {
    /// `data.len()` must be exactly `width * height * 4`.
    pub fn new(width: u32, height: u32, data: &'a [u8]) -> Result<Self> {
        let needed = byte_len(width, height)?;
        if data.len() != needed {
            return Err(Error::BadLength {
                what: "input",
                needed,
                got: data.len(),
            });
        }
        Ok(Rgba {
            width,
            height,
            data,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn pixels(&self) -> usize {
        self.width as usize * self.height as usize
    }

    pub(crate) fn px(&self, i: usize) -> [u8; 4] {
        let px = &self.data[4 * i..][..4];
        [px[0], px[1], px[2], px[3]]
    }
}

pub(crate) fn byte_len(width: u32, height: u32) -> Result<usize> {
    let bad = Error::BadDimensions { width, height };
    if width == 0 || height == 0 {
        return Err(bad);
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(bad)
}

/// Linear-light planes, alpha 0..1 (JS `Planes`). Reused across images:
/// [`Planes::reset`] keeps the allocations.
#[derive(Debug, Clone, Default)]
pub struct Planes {
    pub width: u32,
    pub height: u32,
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    pub a: Vec<f32>,
}

impl Planes {
    pub fn len(&self) -> usize {
        self.r.len()
    }

    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }

    /// Sizes the planes for `width` x `height`. Contents are unspecified.
    pub fn reset(&mut self, width: u32, height: u32) {
        let n = width as usize * height as usize;
        self.width = width;
        self.height = height;
        for v in [&mut self.r, &mut self.g, &mut self.b, &mut self.a] {
            v.resize(n, 0.0);
        }
    }

    /// Same size as `p` with `p`'s alpha (JS `emptyLike`).
    pub fn reset_like(&mut self, p: &Planes) {
        self.reset(p.width, p.height);
        self.a.copy_from_slice(&p.a);
    }
}

/// RGBA8 to linear planes (`decode`).
pub fn decode(img: Rgba<'_>, out: &mut Planes) {
    out.reset(img.width, img.height);
    let table = &*DECODE;
    let px = img.data.chunks_exact(4);
    let planes = out
        .r
        .iter_mut()
        .zip(&mut out.g)
        .zip(&mut out.b)
        .zip(&mut out.a);
    for (d, (((r, g), b), a)) in px.zip(planes) {
        *r = table[d[0] as usize];
        *g = table[d[1] as usize];
        *b = table[d[2] as usize];
        *a = (d[3] as f64 / 255.0) as f32;
    }
}

/// `img` reduced to `width` x `height` (no larger) in sRGB with the bicubic
/// filter of ffmpeg's `scale` (B = 0, C = 0.6), which made the corpus the
/// mask thresholds were tuned on. Colours are weighted by alpha, so
/// transparent pixels lend theirs to no neighbour.
pub fn shrink(img: Rgba<'_>, width: u32, height: u32, out: &mut Planes) {
    out.reset(width, height);
    let px = Shrunk::new(img, width, height).all(1);
    for (i, [r, g, b, a]) in px.into_iter().enumerate() {
        out.r[i] = decode_f32(r as f64);
        out.g[i] = decode_f32(g as f64);
        out.b[i] = decode_f32(b as f64);
        out.a[i] = a;
    }
}

/// Source rows narrowed side by side: no sum waits for the one before it.
/// Wasm has no registers for that many sums.
const ROWS: usize = if cfg!(target_arch = "wasm32") { 1 } else { 8 };

/// Output rows to give a thread at once, at least: the source rows of about
/// four of them are filtered twice.
const LEAST_ROWS: usize = 16;

/// The image `shrink` makes, in sRGB: red, green, blue and alpha in 0..=1.
pub(crate) struct Shrunk<'a> {
    img: Rgba<'a>,
    columns: Vec<Taps>,
    rows: Vec<Taps>,
    /// What a source row of 255s comes to in each column.
    full: Vec<f32>,
}

/// The source pixels behind an output pixel, along one axis.
struct Taps {
    from: usize,
    weights: Vec<f32>,
}

impl<'a> Shrunk<'a> {
    pub(crate) fn new(img: Rgba<'a>, width: u32, height: u32) -> Self {
        let columns = taps(img.width as usize, width as usize);
        let full = columns
            .iter()
            .map(|t| t.weights.iter().fold(0.0, |sum, wt| sum + wt * 255.0))
            .collect();
        Shrunk {
            img,
            columns,
            rows: taps(img.height as usize, height as usize),
            full,
        }
    }

    pub(crate) fn all(&self, threads: usize) -> Vec<[f32; 4]> {
        if threads < 2 {
            return self.part(&self.rows);
        }
        let rows = portion(self.rows.len(), threads).max(LEAST_ROWS);
        parallel(
            threads,
            self.rows.chunks(rows),
            || (),
            |_, rows| self.part(rows),
        )
        .concat()
    }

    /// The output rows behind `rows`, which follow each other.
    fn part(&self, rows: &[Taps]) -> Vec<[f32; 4]> {
        let w = self.columns.len();
        let most = rows.iter().map(|t| t.weights.len()).max();
        let kept = (most.unwrap_or(0) + ROWS).next_multiple_of(ROWS);
        let mut wide = vec![[[0f32; 4]; ROWS]; self.img.width as usize];
        let mut narrow = vec![[0f32; 4]; kept * w];
        let mut ready = rows.first().map_or(0, |taps| taps.from / ROWS * ROWS);
        let mut out = Vec::with_capacity(rows.len() * w);
        for taps in rows {
            while ready < taps.from + taps.weights.len() {
                let place = ready % kept * w;
                self.narrow(ready, &mut wide, &mut narrow[place..][..ROWS * w]);
                ready += ROWS;
            }
            out.extend(self.sum(taps, |y| &narrow[y % kept * w..][..w]));
        }
        out
    }

    pub(crate) fn row(&self, y: usize) -> Vec<[f32; 4]> {
        let (w, taps) = (self.columns.len(), &self.rows[y]);
        let mut wide = vec![[[0f32; 4]; ROWS]; self.img.width as usize];
        let mut narrow = vec![[0f32; 4]; taps.weights.len().next_multiple_of(ROWS) * w];
        for (k, rows) in narrow.chunks_exact_mut(ROWS * w).enumerate() {
            self.narrow(taps.from + k * ROWS, &mut wide, rows);
        }
        self.sum(taps, |y| &narrow[(y - taps.from) * w..][..w])
    }

    pub(crate) fn column(&self, x: usize) -> Vec<[f32; 4]> {
        let taps = &self.columns[x];
        let narrow: Vec<[f32; 4]> = (self.img.data)
            .chunks_exact(4 * self.img.width as usize)
            .map(|row| {
                let px = row[4 * taps.from..].chunks_exact(4).map(weighted);
                px.zip(&taps.weights)
                    .fold([0.0; 4], |sum, (px, &wt)| add(sum, wt, &px))
            })
            .collect();
        self.rows
            .iter()
            .map(|taps| {
                let (mut sum, mut full) = ([0.0; 4], 0.0);
                for (px, &wt) in narrow[taps.from..].iter().zip(&taps.weights) {
                    sum = add(sum, wt, px);
                    full += wt * self.full[x];
                }
                unweighted(sum, full)
            })
            .collect()
    }

    /// Filters `ROWS` source rows from `y` on along the row. `wide` is room
    /// for their pixels.
    fn narrow(&self, y: usize, wide: &mut [[[f32; 4]; ROWS]], out: &mut [[f32; 4]]) {
        let rows = self.img.data.chunks_exact(4 * wide.len());
        for (r, row) in rows.skip(y).take(ROWS).enumerate() {
            for (wide, px) in wide.iter_mut().zip(row.chunks_exact(4)) {
                wide[r] = weighted(px);
            }
        }
        let w = self.columns.len();
        for (x, taps) in self.columns.iter().enumerate() {
            let mut sums = [[0f32; 4]; ROWS];
            for (px, &wt) in wide[taps.from..].iter().zip(&taps.weights) {
                for (sum, px) in sums.iter_mut().zip(px) {
                    *sum = add(*sum, wt, px);
                }
            }
            for (r, sum) in sums.into_iter().enumerate() {
                out[r * w + x] = sum;
            }
        }
    }

    /// An output row from narrowed source rows.
    fn sum<'n>(&self, taps: &Taps, narrow: impl Fn(usize) -> &'n [[f32; 4]]) -> Vec<[f32; 4]> {
        let mut sums = vec![[0f32; 4]; self.columns.len()];
        let mut full = vec![0f32; self.columns.len()];
        for (y, &wt) in (taps.from..).zip(&taps.weights) {
            for (sum, px) in sums.iter_mut().zip(narrow(y)) {
                *sum = add(*sum, wt, px);
            }
            for (sum, full) in full.iter_mut().zip(&self.full) {
                *sum += wt * full;
            }
        }
        for (sum, full) in sums.iter_mut().zip(full) {
            *sum = unweighted(*sum, full);
        }
        sums
    }
}

/// The channels of a pixel times its alpha, and the alpha, in 0..=255.
#[inline(always)]
fn weighted(px: &[u8]) -> [f32; 4] {
    let [r, g, b, a] = [px[0] as f32, px[1] as f32, px[2] as f32, px[3] as f32];
    if px[3] == 255 {
        return [r, g, b, a];
    }
    [r * a / 255.0, g * a / 255.0, b * a / 255.0, a]
}

#[inline(always)]
fn add([r, g, b, a]: [f32; 4], wt: f32, px: &[f32; 4]) -> [f32; 4] {
    [
        r + wt * px[0],
        g + wt * px[1],
        b + wt * px[2],
        a + wt * px[3],
    ]
}

/// Undoes `weighted` for a sum where an opaque pixel would have `full`.
fn unweighted([r, g, b, a]: [f32; 4], full: f32) -> [f32; 4] {
    let unweight = if a > 0.0 { full / a } else { 0.0 };
    let c = |v: f32| (v * unweight / 255.0).clamp(0.0, 1.0);
    [c(r), c(g), c(b), (a / 255.0).clamp(0.0, 1.0)]
}

fn taps(src: usize, dst: usize) -> Vec<Taps> {
    let scale = src as f64 / dst as f64;
    let cubic = |x: f64| {
        let x = x.abs();
        if x < 1.0 {
            (8.4 * x * x * x - 14.4 * x * x + 6.0) / 6.0
        } else if x < 2.0 {
            (-3.6 * x * x * x + 18.0 * x * x - 28.8 * x + 14.4) / 6.0
        } else {
            0.0
        }
    };
    (0..dst)
        .map(|o| {
            let centre = (o as f64 + 0.5) * scale - 0.5;
            let lo = (centre - 2.0 * scale).ceil().max(0.0) as usize;
            let hi = ((centre + 2.0 * scale).floor() as usize).min(src - 1);
            let mut weights: Vec<f64> = (lo..=hi)
                .map(|j| cubic((j as f64 - centre) / scale))
                .collect();
            let sum: f64 = weights.iter().sum();
            weights.iter_mut().for_each(|v| *v /= sum);
            Taps {
                from: lo,
                weights: weights.into_iter().map(|v| v as f32).collect(),
            }
        })
        .collect()
}

/// Linear planes to RGBA8 (`encode`). `out` must hold `4 * p.len()` bytes.
pub fn encode(p: &Planes, out: &mut [u8]) {
    assert_eq!(out.len(), 4 * p.len(), "encode: output size");
    for (i, d) in out.chunks_exact_mut(4).enumerate() {
        d[0] = encode8_f32(p.r[i]);
        d[1] = encode8_f32(p.g[i]);
        d[2] = encode8_f32(p.b[i]);
        d[3] = (p.a[i] as f64 * 255.0).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_length() {
        let data = [0u8; 15];
        assert_eq!(
            Rgba::new(2, 2, &data).unwrap_err(),
            Error::BadLength {
                what: "input",
                needed: 16,
                got: 15
            }
        );
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(
            Rgba::new(0, 2, &[]).unwrap_err(),
            Error::BadDimensions {
                width: 0,
                height: 2
            }
        );
    }

    /// The filter for one output pixel: along the source rows, then across.
    fn shrunk_pixel(img: Rgba<'_>, columns: &Taps, rows: &Taps) -> [f32; 4] {
        let (mut sum, mut full) = ([0.0; 4], 0.0);
        for (y, &wt) in (rows.from..).zip(&rows.weights) {
            let (mut row, mut full_row) = ([0.0; 4], 0.0);
            for (x, &wt) in (columns.from..).zip(&columns.weights) {
                let px = &img.data[4 * (y * img.width as usize + x)..][..4];
                row = add(row, wt, &weighted(px));
                full_row += wt * 255.0;
            }
            sum = add(sum, wt, &row);
            full += wt * full_row;
        }
        unweighted(sum, full)
    }

    #[test]
    fn shrunk_lines_match_its_pixels() {
        let mut state = 7u32;
        for (w, h, to_w, to_h) in [(97, 61, 31, 20), (40, 130, 13, 43), (9, 9, 8, 1)] {
            for alpha in [255, 0] {
                let data: Vec<u8> = (0..4 * w * h)
                    .map(|i| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (state >> 24) as u8 | if i % 4 == 3 { alpha } else { 0 }
                    })
                    .collect();
                let img = Rgba::new(w, h, &data).unwrap();
                let small = Shrunk::new(img, to_w, to_h);
                let want: Vec<[f32; 4]> = (small.rows.iter())
                    .flat_map(|rows| (small.columns.iter()).map(|c| shrunk_pixel(img, c, rows)))
                    .collect();
                assert_eq!(small.all(1), want);
                assert_eq!(small.all(3), want);
                let to_w = to_w as usize;
                for (y, row) in want.chunks_exact(to_w).enumerate() {
                    assert_eq!(small.row(y), row);
                }
                for x in 0..to_w {
                    let column: Vec<_> = want[x..].iter().step_by(to_w).copied().collect();
                    assert_eq!(small.column(x), column);
                }
            }
        }
    }

    #[test]
    fn decode_encode_round_trips() {
        let data: Vec<u8> = (0..=255u8).flat_map(|v| [v, 255 - v, v / 2, v]).collect();
        let mut p = Planes::default();
        decode(Rgba::new(16, 16, &data).unwrap(), &mut p);
        let mut out = vec![0; data.len()];
        encode(&p, &mut out);
        assert_eq!(out, data);
    }
}
