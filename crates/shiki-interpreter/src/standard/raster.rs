//! Row-major, interleaved 8-bit RGB. Bounds are checked before materializing
//! either a decoder output buffer or the larger Shiki array of Int values.
use super::{Data, int};
use crate::{types::Ty, value::Value as V};
use image::{ImageFormat, ImageReader, Limits, RgbImage, imageops};
use shiki_syntax::{Span, TUPLE};
use std::io::Cursor;

pub(crate) const BYTE_LIMIT: usize = if cfg!(target_family = "wasm") {
    65_536
} else {
    524_288
};
const PIXEL_LIMIT: u32 = if cfg!(target_family = "wasm") {
    4096
} else {
    65_536
};

pub(super) fn signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Array, F64, Int, Named};
    let bytes = || Array(Box::new(Int));
    let image = || Named(TUPLE.into(), vec![Int, Int, bytes()]);
    let mut params = vec![Int, Int, bytes()];
    match name {
        "Raster.decode" => return Some((vec![bytes()], image())),
        "Raster.png" | "Raster.jpeg" => return Some((params, bytes())),
        "Raster.crop" => params.extend([Int, Int, Int, Int]),
        "Raster.resize" => params.extend([Int, Int]),
        "Raster.convolve" => params.push(Array(Box::new(F64))),
        "Raster.gray" | "Raster.rgb" => (),
        _ => return None,
    }
    Some((params, image()))
}

fn dimension(v: &V) -> Data<u32> {
    v.integer()
        .try_into()
        .map_err(|_| "invalid pixel coordinate".into())
}
fn size(w: u32, h: u32) -> Data<(u32, u32)> {
    if w == 0 || h == 0 || w > 4096 || h > 4096 || w * h > PIXEL_LIMIT {
        return Err(format!(
            "expected positive dimensions up to 4096, at most {PIXEL_LIMIT} pixels"
        ));
    }
    Ok((w, h))
}

pub(crate) fn bytes(v: &V) -> Data<Vec<u8>> {
    let V::Array(xs, _) = v else { unreachable!() };
    if xs.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    xs.iter()
        .map(|v| {
            v.integer()
                .try_into()
                .map_err(|_| "byte outside 0..255".into())
        })
        .collect()
}

pub(crate) fn array(bytes: Vec<u8>) -> Data<V> {
    if bytes.len() > BYTE_LIMIT {
        return Err("byte limit exceeded".into());
    }
    V::array(
        bytes.into_iter().map(|v| int(v.into())).collect(),
        Span::default(),
    )
    .map_err(|e| e.message)
}

fn pack(image: RgbImage) -> Data<V> {
    let (w, h) = image.dimensions();
    V::variant(
        TUPLE,
        vec![int(w.into()), int(h.into()), array(image.into_raw())?],
        Span::default(),
    )
    .map_err(|e| e.message)
}

fn decode(bytes: Vec<u8>) -> Data<RgbImage> {
    let format = image::guess_format(&bytes).map_err(|_| "invalid image format")?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err("expected PNG or JPEG".into());
    }
    let reader = || {
        let mut r = ImageReader::with_format(Cursor::new(bytes.as_slice()), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(8 * 1024 * 1024);
        r.limits(limits);
        r
    };
    let (w, h) = reader()
        .into_dimensions()
        .map_err(|_| "invalid image header")?;
    size(w, h)?;
    let decoded = reader().decode().map_err(|_| "image decode failed")?;
    let rgba = decoded.to_rgba8();
    // Flatten alpha on an opaque white background in encoded sample space.
    Ok(RgbImage::from_fn(w, h, |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        image::Rgb(
            [r, g, b].map(|v| ((v as u32 * a as u32 + 255 * (255 - a as u32) + 127) / 255) as u8),
        )
    }))
}

// True convolution (both axes flipped), zero padding and explicit clamping.
// No implicit kernel normalization, including for zero-sum edge detectors.
fn convolve(image: &RgbImage, kernel: &V) -> Data<RgbImage> {
    let V::Array(values, _) = kernel else {
        unreachable!()
    };
    if values.len() != 9 {
        return Err("expected a 3 by 3 kernel".into());
    }
    let mut k = [0.; 9];
    for (to, v) in k.iter_mut().zip(values.iter()) {
        if matches!(v, V::Tracked(..)) {
            crate::autodiff::unsupported();
        }
        *to = v.float().unwrap();
        if !to.is_finite() {
            return Err("expected finite kernel".into());
        }
    }
    let (w, h) = image.dimensions();
    let mut output = RgbImage::new(w, h);
    for (x, y, pixel) in output.enumerate_pixels_mut() {
        let mut channels = [0.; 3];
        for (i, weight) in k.iter().enumerate() {
            let sx = x as i32 + 1 - (i % 3) as i32;
            let sy = y as i32 + 1 - (i / 3) as i32;
            if sx >= 0 && sy >= 0 && sx < w as i32 && sy < h as i32 {
                for (sum, value) in channels
                    .iter_mut()
                    .zip(image.get_pixel(sx as u32, sy as u32).0)
                {
                    *sum += value as f64 * weight;
                }
            }
        }
        if !channels.iter().all(|c| c.is_finite()) {
            return Err("convolution overflow".into());
        }
        pixel.0 = channels.map(|v| v.round().clamp(0., 255.) as u8);
    }
    Ok(output)
}

pub(super) fn run(name: &str, args: &[V]) -> Data<V> {
    if name == "Raster.decode" {
        return pack(decode(bytes(&args[0])?)?);
    }
    let (w, h) = size(dimension(&args[0])?, dimension(&args[1])?)?;
    let mut image = RgbImage::from_raw(w, h, bytes(&args[2])?).ok_or("incomplete RGB data")?;
    if image.as_raw().len() != (w * h * 3) as usize {
        return Err("unexpected RGB length".into());
    }
    let arg = |i: usize| dimension(&args[i]);
    match name {
        "Raster.rgb" => (),
        "Raster.png" | "Raster.jpeg" => {
            let mut output = Cursor::new(Vec::new());
            let format = if name == "Raster.png" {
                ImageFormat::Png
            } else {
                ImageFormat::Jpeg
            };
            image
                .write_to(&mut output, format)
                .map_err(|_| "image encode failed")?;
            return array(output.into_inner());
        }
        "Raster.crop" => {
            let (x, y) = (arg(3)?, arg(4)?);
            let (cw, ch) = size(arg(5)?, arg(6)?)?;
            if x >= w || y >= h || cw > w - x || ch > h - y {
                return Err("crop outside image".into());
            }
            image = imageops::crop_imm(&image, x, y, cw, ch).to_image();
        }
        "Raster.resize" => {
            let (width, height) = size(arg(3)?, arg(4)?)?;
            image = imageops::resize(&image, width, height, imageops::FilterType::Nearest);
        }
        "Raster.gray" => {
            for p in image.pixels_mut() {
                let [r, g, b] = p.0.map(u32::from);
                let luma = (2126 * r + 7152 * g + 722 * b + 5000) / 10000;
                p.0 = [luma as u8; 3];
            }
        }
        "Raster.convolve" => image = convolve(&image, &args[3])?,
        _ => unreachable!(),
    }
    pack(image)
}
