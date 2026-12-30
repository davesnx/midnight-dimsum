//! JNI bindings for the Android library (`android/lib`, Kotlin object
//! `dev.sancho.midnightdimsum.Dimsum`).
//!
//! Colours cross the boundary as `0xRRGGBB` ints and images as RGBA8 byte
//! arrays, so the Kotlin side needs no Android types and runs on the host JVM.

use std::cell::RefCell;

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JDoubleArray, JIntArray, JObject};
use jni::sys::{jboolean, jdouble, jint};
use jni::{Env, EnvUnowned};
use midnight_dimsum::{Error, Info, Job, Rgb8, Rgba, Scratch, Settings, Transform, image};

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::new());
}

pub fn rgb(c: i32) -> Rgb8 {
    Rgb8([(c >> 16) as u8, (c >> 8) as u8, c as u8])
}

fn settings(background: Rgb8, text: Rgb8, brightness: f64, red_filter: bool) -> Settings {
    Settings {
        background,
        text,
        brightness,
        red_filter,
        ..Settings::default()
    }
}

/// Runs the algorithm (`textInvert`) on `rgba` in place, for a page of
/// colours `background` and `text`.
pub fn dim(
    width: u32,
    height: u32,
    rgba: &mut [u8],
    background: Rgb8,
    text: Rgb8,
    brightness: f64,
    red_filter: bool,
) -> midnight_dimsum::Result<Info> {
    let settings = settings(background, text, brightness, red_filter);
    let input = rgba.to_vec();
    let img = Rgba::new(width, height, &input)?;
    SCRATCH.with_borrow_mut(|scratch| {
        Job::new(img, &settings, scratch)
            .dim(Transform::TextInvert, rgba)
            .map(Info::from)
    })
}

const CELL: usize = 4;
const TOLERANCE: i32 = 24;
const MIN_SIDE: usize = 96;
const MIN_FILL: usize = 85;
const MAX_AREA: usize = 80;

/// Image rectangles `[x, y, w, h]` in a screenshot of a page of colour `bg`.
///
/// The screenshot is cut into 4 x 4 px cells; a cell is drawn when at least
/// half of its pixels differ from `bg`. Connected drawn cells form an area.
/// An area is an image when its box is at least 96 x 96 px, at least 85 % of
/// the box is drawn, and the box covers at most 80 % of the screenshot.
pub fn find_images(width: u32, height: u32, rgba: &[u8], bg: Rgb8) -> Vec<[u32; 4]> {
    let (w, h) = (width as usize, height as usize);
    if w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(rgba.len()) {
        return Vec::new();
    }
    let (cw, ch) = (w / CELL, h / CELL);
    let mut drawn = vec![false; cw * ch];
    for cy in 0..ch {
        for cx in 0..cw {
            let mut n = 0;
            for y in cy * CELL..(cy + 1) * CELL {
                for x in cx * CELL..(cx + 1) * CELL {
                    let p = &rgba[(y * w + x) * 4..][..3];
                    if (0..3).any(|c| (p[c] as i32 - bg.0[c] as i32).abs() > TOLERANCE) {
                        n += 1;
                    }
                }
            }
            drawn[cy * cw + cx] = n * 2 >= CELL * CELL;
        }
    }

    let mut seen = vec![false; cw * ch];
    let mut stack = Vec::new();
    let mut found = Vec::new();
    for start in 0..cw * ch {
        if !drawn[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1, mut count) = (cw, ch, 0, 0, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % cw, i / cw);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            count += 1;
            let mut visit = |j: usize| {
                if drawn[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < cw {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - cw);
            }
            if y + 1 < ch {
                visit(i + cw);
            }
        }
        let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
        if bw * CELL >= MIN_SIDE
            && bh * CELL >= MIN_SIDE
            && count * 100 >= bw * bh * MIN_FILL
            && bw * bh * 100 <= cw * ch * MAX_AREA
        {
            found.push([x0, y0, bw, bh].map(|v| (v * CELL) as u32));
        }
    }
    found
}

fn size(env: &mut Env, width: jint, height: jint) -> jni::errors::Result<(u32, u32)> {
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(w), Ok(h)) => Ok((w, h)),
        _ => {
            env.throw_new(
                jni::jni_str!("java/lang/IllegalArgumentException"),
                jni::strings::JNIString::from(format!("bad size {width}x{height}")),
            )?;
            Err(jni::errors::Error::JavaException)
        }
    }
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_sancho_midnightdimsum_Dimsum_nativeImage<'caller>(
    mut unowned: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    input: JByteArray<'caller>,
    background: jint,
    text: jint,
    brightness: jdouble,
    red_filter: jboolean,
) -> JObject<'caller> {
    unowned
        .with_env(|env| -> jni::errors::Result<JObject<'caller>> {
            let settings = settings(rgb(background), rgb(text), brightness, red_filter);
            let bytes = env.convert_byte_array(&input)?;
            let tag = match image(&bytes, &settings) {
                Ok(png) => return Ok(env.byte_array_from_slice(&png)?.into()),
                Err(Error::UnsupportedFormat) => "UnsupportedFormat",
                Err(Error::Decode(_)) => "DecodeError",
                Err(Error::Encode(_)) => "EncodeError",
                Err(Error::ImageTooLarge) => "ImageTooLarge",
                Err(e) => {
                    env.throw_new(
                        jni::jni_str!("java/lang/IllegalStateException"),
                        jni::strings::JNIString::from(e.to_string()),
                    )?;
                    return Err(jni::errors::Error::JavaException);
                }
            };
            Ok(env.new_string(tag)?.into())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_sancho_midnightdimsum_Dimsum_nativePixels<'caller>(
    mut unowned: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    width: jint,
    height: jint,
    rgba: JByteArray<'caller>,
    background: jint,
    text: jint,
    brightness: jdouble,
    red_filter: jboolean,
) -> JDoubleArray<'caller> {
    unowned
        .with_env(|env| -> jni::errors::Result<JDoubleArray<'caller>> {
            let (width, height) = size(env, width, height)?;
            let mut data = env.convert_byte_array(&rgba)?;
            let done = dim(
                width,
                height,
                &mut data,
                rgb(background),
                rgb(text),
                brightness,
                red_filter,
            );
            let info = match done {
                Ok(info) => info,
                Err(e) => {
                    env.throw_new(
                        jni::jni_str!("java/lang/IllegalArgumentException"),
                        jni::strings::JNIString::from(e.to_string()),
                    )?;
                    return Err(jni::errors::Error::JavaException);
                }
            };
            let values = [info.gain, info.text_zone, info.light_share, info.level]
                .map(|value| value.unwrap_or(f64::NAN));
            let out = JDoubleArray::new(env, values.len())?;
            out.set_region(env, 0, &values)?;
            let bytes: Vec<i8> = data.iter().map(|&b| b as i8).collect();
            rgba.set_region(env, 0, &bytes)?;
            Ok(out)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_sancho_midnightdimsum_Dimsum_findImages<'caller>(
    mut unowned: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    width: jint,
    height: jint,
    rgba: JByteArray<'caller>,
    bg: jint,
) -> JIntArray<'caller> {
    unowned
        .with_env(|env| -> jni::errors::Result<JIntArray<'caller>> {
            let (width, height) = size(env, width, height)?;
            let data = env.convert_byte_array(&rgba)?;
            let rects: Vec<i32> = find_images(width, height, &data, rgb(bg))
                .iter()
                .flatten()
                .map(|&v| v as i32)
                .collect();
            let out = JIntArray::new(env, rects.len())?;
            out.set_region(env, 0, &rects)?;
            Ok(out)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: Rgb8 = Rgb8([0, 0, 0]);

    fn canvas(w: usize, h: usize) -> Vec<u8> {
        [0, 0, 0, 255].repeat(w * h)
    }

    fn fill(img: &mut [u8], w: usize, [x, y, rw, rh]: [usize; 4], c: [u8; 4]) {
        for yy in y..y + rh {
            for xx in x..x + rw {
                img[(yy * w + xx) * 4..][..4].copy_from_slice(&c);
            }
        }
    }

    #[test]
    fn finds_a_white_image_on_a_black_page() {
        let mut img = canvas(400, 400);
        fill(&mut img, 400, [40, 60, 200, 150], [255; 4]);
        assert_eq!(find_images(400, 400, &img, BLACK), vec![[40, 60, 200, 152]]);
    }

    #[test]
    fn finds_two_images_and_ignores_text_lines() {
        let mut img = canvas(400, 600);
        fill(&mut img, 400, [20, 20, 120, 120], [240, 240, 240, 255]);
        fill(&mut img, 400, [200, 300, 160, 100], [30, 120, 200, 255]);
        for line in 0..6 {
            for word in 0..8 {
                fill(
                    &mut img,
                    400,
                    [20 + word * 22, 160 + line * 20, 16, 10],
                    [231; 4],
                );
            }
        }
        assert_eq!(
            find_images(400, 600, &img, BLACK),
            vec![[20, 20, 120, 120], [200, 300, 160, 100]]
        );
    }

    #[test]
    fn rejects_sizes_whose_byte_count_overflows() {
        assert!(find_images(u32::MAX, u32::MAX, &[], BLACK).is_empty());
    }

    #[test]
    fn leaves_a_light_page_alone() {
        let img = [255u8; 400 * 400 * 4];
        assert!(find_images(400, 400, &img, BLACK).is_empty());
    }

    #[test]
    fn dims_a_white_image() {
        let mut img = [255u8; 64 * 64 * 4];
        dim(
            64,
            64,
            &mut img,
            BLACK,
            Rgb8([0xe7, 0xe9, 0xea]),
            0.6,
            false,
        )
        .unwrap();
        assert!(img.chunks(4).all(|p| p[0] < 200));
    }

    #[test]
    fn brightness_sets_the_inverted_ink_ceiling() {
        let mut pixels = vec![255; 200 * 120 * 4];
        for block in pixels.chunks_exact_mut(12 * 200 * 4) {
            for row in block.chunks_exact_mut(200 * 4).take(3) {
                for pixel in row[11 * 4..190 * 4].chunks_exact_mut(4) {
                    pixel[..3].fill(0);
                }
            }
        }
        dim(200, 120, &mut pixels, BLACK, rgb(0xe7e9ea), 0.8, false).unwrap();
        assert!((200..=208).contains(&pixels[200]));
    }

    #[test]
    fn rejects_a_short_buffer() {
        let mut img = [255u8; 10];
        assert!(dim(64, 64, &mut img, BLACK, BLACK, 0.6, false).is_err());
    }
}
