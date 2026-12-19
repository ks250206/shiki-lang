use super::abi::{Output, text};
use image::{
    ExtendedColorType, ImageEncoder, ImageFormat, ImageReader,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use std::io::Cursor;

fn size(w: u32, h: u32) -> Option<usize> {
    let pixels = w.checked_mul(h)?;
    (1..=16_777_216)
        .contains(&pixels)
        .then(|| pixels as usize * 4)
}

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    match (op, args) {
        ("dimensions" | "decode", [data]) => {
            let format = image::guess_format(data).ok()?;
            if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
                return None;
            }
            let reader = || ImageReader::with_format(Cursor::new(*data), format);
            let (w, h) = reader().into_dimensions().ok()?;
            size(w, h)?;
            if op == "dimensions" {
                return Some(format!("{w} {h}").into_bytes());
            }
            Some(reader().decode().ok()?.into_rgba8().into_raw())
        }
        ("png" | "jpeg", [width, height, rgba]) => {
            let w = text(width)?.parse().ok()?;
            let h = text(height)?.parse().ok()?;
            if size(w, h)? != rgba.len() {
                return None;
            }
            let mut out = Vec::new();
            if op == "png" {
                PngEncoder::new(&mut out)
                    .write_image(rgba, w, h, ExtendedColorType::Rgba8)
                    .ok()?;
            } else {
                if w > 65535 || h > 65535 {
                    return None;
                }
                let rgb: Vec<_> = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| pixel[..3].iter().copied())
                    .collect();
                JpegEncoder::new_with_quality(&mut out, 90)
                    .encode(&rgb, w, h, ExtendedColorType::Rgb8)
                    .ok()?;
            }
            Some(out)
        }
        _ => None,
    }
}
