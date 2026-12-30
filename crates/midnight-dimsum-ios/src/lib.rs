use midnight_dimsum::{Error, Rgb8, Settings, image, pixels};
use std::{panic, ptr, slice};

#[repr(C)]
pub struct Options {
    background: u32,
    text: u32,
    brightness: f64,
    red_filter: bool,
}

impl Options {
    fn settings(self) -> Settings {
        let rgb = |value: u32| {
            let [_, r, g, b] = value.to_be_bytes();
            Rgb8([r, g, b])
        };
        Settings {
            background: rgb(self.background),
            text: rgb(self.text),
            brightness: self.brightness,
            red_filter: self.red_filter,
            ..Settings::default()
        }
    }
}

#[repr(C)]
pub struct Png {
    data: *mut u8,
    len: usize,
    error: i32,
}

/// # Safety
/// A non-null input must be readable for len bytes in one allocation.
/// Release the returned PNG once with midnight_dimsum_free.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn midnight_dimsum_image(
    input: *const u8,
    len: usize,
    options: Options,
) -> Png {
    let failure = |error| Png {
        data: ptr::null_mut(),
        len: 0,
        error,
    };
    if input.is_null() || len > isize::MAX as usize {
        return failure(1);
    }
    let bytes = unsafe { slice::from_raw_parts(input, len) };
    match panic::catch_unwind(|| image(bytes, &options.settings())) {
        Ok(Ok(data)) => Png {
            len: data.len(),
            data: Box::into_raw(data.into_boxed_slice()).cast(),
            error: 0,
        },
        Ok(Err(Error::UnsupportedFormat)) => failure(1),
        Ok(Err(Error::Decode(_))) => failure(2),
        Ok(Err(Error::Encode(_))) => failure(3),
        Ok(Err(Error::ImageTooLarge)) => failure(4),
        _ => failure(5),
    }
}

/// # Safety
/// Pass only an unchanged result of midnight_dimsum_image, at most once.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn midnight_dimsum_free(output: Png) {
    if !output.data.is_null() {
        let bytes = ptr::slice_from_raw_parts_mut(output.data, output.len);
        drop(unsafe { Box::from_raw(bytes) });
    }
}

#[repr(C)]
#[derive(Default)]
pub struct Info {
    gain: f64,
    text_zone: f64,
    light_share: f64,
    level: f64,
}

/// # Safety
/// Non-null pointers must be exclusive and disjoint. rgba must contain len
/// initialized bytes in one allocation and info must be writable and aligned.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn midnight_dimsum_pixels(
    rgba: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    options: Options,
    info: *mut Info,
) -> bool {
    if rgba.is_null() || info.is_null() || len > isize::MAX as usize {
        return false;
    }
    let data = unsafe { slice::from_raw_parts_mut(rgba, len) };
    let Ok(Ok(output)) = panic::catch_unwind(|| pixels(data, width, height, &options.settings()))
    else {
        return false;
    };
    data.copy_from_slice(&output.data);
    let value = output.info;
    unsafe {
        info.write(Info {
            gain: value.gain.unwrap_or(f64::NAN),
            text_zone: value.text_zone.unwrap_or(f64::NAN),
            light_share: value.light_share.unwrap_or(f64::NAN),
            level: value.level.unwrap_or(f64::NAN),
        })
    };
    true
}

#[test]
#[allow(unsafe_code)]
fn rejects_invalid_c_buffers_without_writing() {
    let mut pixel = [255; 4];
    let ptr = pixel.as_mut_ptr();
    for (data, len) in [(ptr::null_mut(), 4), (ptr, 3), (ptr, 0)] {
        let options = Options {
            background: 0,
            text: 0,
            brightness: 0.6,
            red_filter: false,
        };
        assert!(!unsafe { midnight_dimsum_pixels(data, len, 1, 1, options, &mut Info::default()) });
    }
    assert_eq!(pixel, [255; 4]);
}
