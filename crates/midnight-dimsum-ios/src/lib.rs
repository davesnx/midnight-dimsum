use midnight_dimsum::{Job, Rgb8, Rgba, Scratch, Settings, Transform};
use std::{panic, slice};

fn rgb(value: u32) -> Rgb8 {
    let [_, r, g, b] = value.to_be_bytes();
    Rgb8([r, g, b])
}

/// # Safety
/// A non-null `rgba` must point to `len` initialized bytes in one allocation,
/// exclusively available for reading and writing until the call returns.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn midnight_dimsum_dim(
    width: u32,
    height: u32,
    rgba: *mut u8,
    len: usize,
    background: u32,
    text: u32,
    brightness: f64,
    red_filter: bool,
) -> bool {
    if rgba.is_null()
        || len > isize::MAX as usize
        || background > 0xffffff
        || text > 0xffffff
        || !(0.0..=1.0).contains(&brightness)
    {
        return false;
    }
    panic::catch_unwind(|| -> midnight_dimsum::Result<()> {
        let pixels = unsafe { slice::from_raw_parts_mut(rgba, len) };
        let image = Rgba::new(width, height, pixels)?;
        let settings = Settings {
            background: rgb(background),
            text: rgb(text),
            brightness,
            red_filter,
            ..Settings::default()
        };
        let mut output = vec![0; len];
        Job::new(image, &settings, &mut Scratch::new()).dim(Transform::TextInvert, &mut output)?;
        pixels.copy_from_slice(&output);
        Ok(())
    })
    .is_ok_and(|result| result.is_ok())
}

#[test]
#[allow(unsafe_code)]
fn rejects_invalid_c_buffers_without_writing() {
    let mut pixel = [255; 4];
    let ptr = pixel.as_mut_ptr();
    for (data, len) in [(std::ptr::null_mut(), 4), (ptr, 3), (ptr, 0)] {
        assert!(!unsafe { midnight_dimsum_dim(1, 1, data, len, 0, 0, 0.6, false) });
    }
    assert_eq!(pixel, [255; 4]);
}
