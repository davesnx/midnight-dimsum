//! RGBA8 views and planar linear images. Ported from `src/image.js` (commit 8b7a67b).

use crate::color::{DECODE, encode8_f32, srgb_to_linear};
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
    let (sw, sh) = (img.width as usize, img.height as usize);
    let (w, h) = (width as usize, height as usize);
    let xs = taps(sw, w);
    let mut rows = vec![[0f32; 5]; w * sh];
    for y in 0..sh {
        let src = &img.data[4 * y * sw..4 * (y + 1) * sw];
        for (x, (start, weights)) in xs.iter().enumerate() {
            let mut acc = [0f32; 5];
            for (k, &wt) in weights.iter().enumerate() {
                let j = 4 * (start + k);
                let a = src[j + 3] as f32;
                for c in 0..3 {
                    acc[c] += wt * (src[j + c] as f32 * a / 255.0);
                }
                acc[3] += wt * a;
                acc[4] += wt * 255.0;
            }
            rows[y * w + x] = acc;
        }
    }
    for (y, (start, weights)) in taps(sh, h).iter().enumerate() {
        for x in 0..w {
            let mut acc = [0f32; 5];
            for (k, &wt) in weights.iter().enumerate() {
                let row = rows[(start + k) * w + x];
                for c in 0..5 {
                    acc[c] += wt * row[c];
                }
            }
            let unweight = if acc[3] > 0.0 { acc[4] / acc[3] } else { 0.0 };
            let [r, g, b] = [0, 1, 2].map(|c| (acc[c] * unweight / 255.0).clamp(0.0, 1.0) as f64);
            let a = (acc[3] / 255.0).clamp(0.0, 1.0);
            let i = y * w + x;
            out.r[i] = srgb_to_linear(r) as f32;
            out.g[i] = srgb_to_linear(g) as f32;
            out.b[i] = srgb_to_linear(b) as f32;
            out.a[i] = a;
        }
    }
}

fn taps(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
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
            (lo, weights.into_iter().map(|v| v as f32).collect())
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
