//! Row-major, interleaved 8-bit RGB. Bounds are checked before materializing
//! either a decoder output buffer or the larger Shiki array of Int values.
use super::{Data, array, bytes, int};
use crate::value::Value as V;
use image::{ImageFormat, ImageReader, Limits, RgbImage, imageops};
use shiki_syntax::{Span, TUPLE};
use std::io::Cursor;

const PIXEL_LIMIT: u32 = if cfg!(target_family = "wasm") {
    4096
} else {
    65_536
};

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
    let (wu, hu) = (w as usize, h as usize);
    let src = image.as_raw();
    let row_bytes = wu * 3;
    let mut out_raw = vec![0u8; hu * row_bytes];
    for y in 0..hu {
        let dst_row = &mut out_raw[y * row_bytes..(y + 1) * row_bytes];
        let interior_y = y > 0 && y + 1 < hu;
        if interior_y && wu >= 3 {
            let r_prev = &src[(y - 1) * row_bytes..y * row_bytes];
            let r_curr = &src[y * row_bytes..(y + 1) * row_bytes];
            let r_next = &src[(y + 1) * row_bytes..(y + 2) * row_bytes];
            for x in 1..wu - 1 {
                let p0 = (x - 1) * 3;
                let p1 = x * 3;
                let p2 = (x + 1) * 3;
                let mut channels = [0.0f64; 3];
                for c in 0..3 {
                    // Preserve exact kernel tap order (i = 0..9: sy = y+1-(i/3), sx = x+1-(i%3))
                    channels[c] = r_next[p2 + c] as f64 * k[0]
                        + r_next[p1 + c] as f64 * k[1]
                        + r_next[p0 + c] as f64 * k[2]
                        + r_curr[p2 + c] as f64 * k[3]
                        + r_curr[p1 + c] as f64 * k[4]
                        + r_curr[p0 + c] as f64 * k[5]
                        + r_prev[p2 + c] as f64 * k[6]
                        + r_prev[p1 + c] as f64 * k[7]
                        + r_prev[p0 + c] as f64 * k[8];
                    if !channels[c].is_finite() {
                        return Err("convolution overflow".into());
                    }
                    dst_row[p1 + c] = channels[c].round().clamp(0., 255.) as u8;
                }
            }
        }
        let mut border = |x: usize| -> Data<()> {
            let mut channels = [0.; 3];
            for (i, &weight) in k.iter().enumerate() {
                let sx = x as i32 + 1 - (i % 3) as i32;
                let sy = y as i32 + 1 - (i / 3) as i32;
                if sx >= 0 && sy >= 0 && sx < w as i32 && sy < h as i32 {
                    let off = sy as usize * row_bytes + sx as usize * 3;
                    for c in 0..3 {
                        channels[c] += src[off + c] as f64 * weight;
                    }
                }
            }
            if !channels.iter().all(|c| c.is_finite()) {
                return Err("convolution overflow".into());
            }
            let off = x * 3;
            for c in 0..3 {
                dst_row[off + c] = channels[c].round().clamp(0., 255.) as u8;
            }
            Ok(())
        };
        if interior_y && wu >= 3 {
            border(0)?;
            border(wu - 1)?;
        } else {
            for x in 0..wu {
                border(x)?;
            }
        }
    }
    let output = RgbImage::from_raw(w, h, out_raw).unwrap();
    Ok(output)
}

pub(crate) fn call(name: &str, args: &[V], span: Span) -> shiki_syntax::Fallible<V> {
    super::result(run(name, args), span)
}

fn run(name: &str, args: &[V]) -> Data<V> {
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
