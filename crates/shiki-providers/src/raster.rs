use super::abi::{Output, text};
use image::{
    ExtendedColorType, ImageEncoder, ImageFormat, ImageReader,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use std::io::Cursor;

fn size(w: u32, h: u32) -> Option<usize> {
    if w > 16_384 || h > 16_384 {
        return None;
    }
    let pixels = w.checked_mul(h)?;
    (1..=16_777_216)
        .contains(&pixels)
        .then_some(pixels as usize)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    #[cfg(feature = "science")]
    if op.starts_with("Raster.") {
        return super::science::raster(op, args);
    }
    match (op, args) {
        ("dimensions" | "decode", [data]) => {
            let format = image::guess_format(data).ok()?;
            if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
                return None;
            }
            let reader = || {
                let mut reader = ImageReader::with_format(Cursor::new(*data), format);
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(16_384);
                limits.max_image_height = Some(16_384);
                limits.max_alloc = Some(64 * 1024 * 1024);
                reader.limits(limits);
                reader
            };
            let (w, h) = reader().into_dimensions().ok()?;
            size(w, h)?;
            if op == "dimensions" {
                return Some(format!("{w} {h}").into_bytes());
            }
            Some(reader().decode().ok()?.into_rgba8().into_raw())
        }
        ("png" | "jpeg", [width, height, pixels, extra @ ..]) => {
            let w = text(width)?.parse().ok()?;
            let h = text(height)?.parse().ok()?;
            let n = size(w, h)?;
            let color = if pixels.len() == 3 * n {
                ExtendedColorType::Rgb8
            } else if pixels.len() == 4 * n {
                ExtendedColorType::Rgba8
            } else {
                return None;
            };
            let mut out = Vec::new();
            match (op, extra) {
                ("png", []) => PngEncoder::new(&mut out)
                    .write_image(pixels, w, h, color)
                    .ok()?,
                ("jpeg", [] | [_]) => {
                    let quality = match extra.first() {
                        None => 75,
                        Some(q) => text(q)?.parse::<u8>().ok()?,
                    };
                    if !(1..=100).contains(&quality) {
                        return None;
                    }
                    let stripped;
                    let rgb = if color == ExtendedColorType::Rgba8 {
                        stripped = pixels
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .flat_map(|p| p[..3].iter().copied())
                            .collect::<Vec<_>>();
                        &stripped[..]
                    } else {
                        *pixels
                    };
                    JpegEncoder::new_with_quality(&mut out, quality)
                        .encode(rgb, w, h, ExtendedColorType::Rgb8)
                        .ok()?;
                }
                _ => return None,
            }
            Some(out)
        }
        _ => None,
    }
}

#[test]
fn limits_and_rgb() {
    assert!(size(16_384, 1024).is_some());
    assert!(size(16_384, 1025).is_none());
    let mut wide = Vec::new();
    PngEncoder::new(&mut wide)
        .write_image(&vec![0; 16385 * 3], 16385, 1, ExtendedColorType::Rgb8)
        .unwrap();
    for op in ["dimensions", "decode"] {
        assert!(run(op, &[&wide]).is_none());
    }
    let png = run("png", &[b"1", b"1", &[1, 2, 3]]).unwrap();
    assert_eq!(run("decode", &[&png]), Some(vec![1, 2, 3, 255]));
}
