//! Encoded Canvas capture (`toBlob` / `toDataURL` / `convertToBlob`).
//!
//! PNG is encoded with stored zlib blocks so ordinary AOT does not pull the
//! `image` codec stack, HTTP, or SVG. JPEG and WebP stay behind the existing
//! `image-jpeg` / `image-webp` features and are not linked into ordinary AOT.

use std::cell::Cell;

thread_local! {
    static UNSUPPORTED_TYPE_WARNED: Cell<bool> = const { Cell::new(false) };
}

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const PNG_MIME: &str = "image/png";
const JPEG_MIME: &str = "image/jpeg";
const WEBP_MIME: &str = "image/webp";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EncodedImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

pub(crate) fn encode_canvas_pixels(
    width: u32,
    height: u32,
    rgba: &[u8],
    requested_type: &str,
    quality: Option<f64>,
) -> Result<EncodedImage, String> {
    let requested = normalize_type(requested_type);
    let selected = select_type(&requested);
    if !requested.is_empty() && requested != selected {
        warn_unsupported_type(&requested);
    }
    match selected.as_str() {
        JPEG_MIME => encode_jpeg_selected(width, height, rgba, quality),
        WEBP_MIME => encode_webp_selected(width, height, rgba),
        _ => encode_png(width, height, rgba).map(|bytes| EncodedImage {
            mime: PNG_MIME.to_string(),
            bytes,
        }),
    }
}

fn select_type(requested: &str) -> String {
    match requested {
        JPEG_MIME if jpeg_supported() => JPEG_MIME.to_string(),
        WEBP_MIME if webp_supported() => WEBP_MIME.to_string(),
        _ => PNG_MIME.to_string(),
    }
}

fn jpeg_supported() -> bool {
    cfg!(feature = "image-jpeg")
}

fn webp_supported() -> bool {
    cfg!(feature = "image-webp")
}

fn normalize_type(requested: &str) -> String {
    requested
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn warn_unsupported_type(requested: &str) {
    UNSUPPORTED_TYPE_WARNED.with(|warned| {
        if !warned.replace(true) {
            eprintln!(
                "[w3cos] warning: canvas encoded capture does not support {requested}; \
                 falling back to image/png"
            );
        }
    });
}

#[cfg(test)]
pub(crate) fn take_unsupported_type_warning() -> bool {
    UNSUPPORTED_TYPE_WARNED.with(|warned| warned.replace(false))
}

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = pixel_bytes(width, height, 4)?;
    if rgba.len() < expected {
        return Err(format!(
            "png encode failed: expected {expected} bytes, got {}",
            rgba.len()
        ));
    }

    let mut raw =
        Vec::with_capacity((width as usize + 1).saturating_mul(height as usize) + expected);
    for row in 0..height as usize {
        raw.push(0);
        let start = row.saturating_mul(width as usize).saturating_mul(4);
        raw.extend_from_slice(&rgba[start..start + width as usize * 4]);
    }

    let mut zlib = Vec::with_capacity(raw.len() + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    write_deflate_stored(&mut zlib, &raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&PNG_SIGNATURE);
    write_chunk(&mut out, b"IHDR", &ihdr(width, height));
    write_chunk(&mut out, b"IDAT", &zlib);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

fn encode_jpeg_selected(
    width: u32,
    height: u32,
    rgba: &[u8],
    quality: Option<f64>,
) -> Result<EncodedImage, String> {
    #[cfg(feature = "image-jpeg")]
    {
        encode_jpeg(width, height, rgba, jpeg_quality(quality)).map(|bytes| EncodedImage {
            mime: JPEG_MIME.to_string(),
            bytes,
        })
    }
    #[cfg(not(feature = "image-jpeg"))]
    {
        let _ = (width, height, rgba, quality);
        Err("JPEG encoding requires the image-jpeg feature".into())
    }
}

fn encode_webp_selected(width: u32, height: u32, rgba: &[u8]) -> Result<EncodedImage, String> {
    #[cfg(feature = "image-webp")]
    {
        encode_webp(width, height, rgba).map(|bytes| EncodedImage {
            mime: WEBP_MIME.to_string(),
            bytes,
        })
    }
    #[cfg(not(feature = "image-webp"))]
    {
        let _ = (width, height, rgba);
        Err("WebP encoding requires the image-webp feature".into())
    }
}

#[cfg(feature = "image-jpeg")]
fn encode_jpeg(width: u32, height: u32, rgba: &[u8], quality: u8) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let rgb = rgba_to_rgb_on_black(width, height, rgba)?;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|error| format!("jpeg encode failed: {error}"))?;
    Ok(out)
}

#[cfg(feature = "image-webp")]
fn encode_webp(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let expected = pixel_bytes(width, height, 4)?;
    if rgba.len() < expected {
        return Err(format!(
            "webp encode failed: expected {expected} bytes, got {}",
            rgba.len()
        ));
    }
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .write_image(
            &rgba[..expected],
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| format!("webp encode failed: {error}"))?;
    Ok(out)
}

#[cfg(feature = "image-jpeg")]
fn rgba_to_rgb_on_black(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = pixel_bytes(width, height, 4)?;
    if rgba.len() < expected {
        return Err(format!(
            "jpeg encode failed: expected {expected} bytes, got {}",
            rgba.len()
        ));
    }
    let mut rgb = Vec::with_capacity(expected / 4 * 3);
    for pixel in rgba[..expected].chunks_exact(4) {
        let alpha = pixel[3] as u16;
        rgb.push(((pixel[0] as u16 * alpha) / 255) as u8);
        rgb.push(((pixel[1] as u16 * alpha) / 255) as u8);
        rgb.push(((pixel[2] as u16 * alpha) / 255) as u8);
    }
    Ok(rgb)
}

#[cfg(feature = "image-jpeg")]
fn jpeg_quality(quality: Option<f64>) -> u8 {
    match quality {
        Some(value) if (0.0..=1.0).contains(&value) => {
            (value * 100.0).round().clamp(0.0, 100.0) as u8
        }
        _ => 92,
    }
}

fn pixel_bytes(width: u32, height: u32, channels: usize) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err("canvas encode failed: empty bitmap".into());
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(channels))
        .ok_or_else(|| "canvas encode failed: bitmap is too large".into())
}

fn ihdr(width: u32, height: u32) -> [u8; 13] {
    let mut data = [0u8; 13];
    data[0..4].copy_from_slice(&width.to_be_bytes());
    data[4..8].copy_from_slice(&height.to_be_bytes());
    data[8] = 8;
    data[9] = 6;
    data
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(kind.len() + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn write_deflate_stored(out: &mut Vec<u8>, data: &[u8]) {
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
        return;
    }
    let mut offset = 0;
    while offset < data.len() {
        let remaining = data.len() - offset;
        let chunk = remaining.min(65535);
        let last = offset + chunk == data.len();
        out.push(if last { 0x01 } else { 0x00 });
        let len = chunk as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + chunk]);
        offset += chunk;
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED_BLUE: [u8; 8] = [255, 0, 0, 255, 0, 0, 255, 255];

    fn png_ihdr_size(bytes: &[u8]) -> (u32, u32) {
        assert!(bytes.starts_with(&PNG_SIGNATURE));
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    fn png_roundtrip_preserves_rgba() {
        let png = encode_png(2, 1, &RED_BLUE).expect("png");
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        assert_eq!(png_ihdr_size(&png), (2, 1));
        #[cfg(feature = "image-png")]
        {
            let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (2, 1));
            assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
            assert_eq!(decoded.get_pixel(1, 0).0, [0, 0, 255, 255]);
        }
    }

    #[test]
    fn png_preserves_partial_alpha() {
        let png = encode_png(1, 1, &[10, 20, 30, 128]).expect("png");
        #[cfg(feature = "image-png")]
        {
            let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(decoded.get_pixel(0, 0).0, [10, 20, 30, 128]);
        }
        #[cfg(not(feature = "image-png"))]
        {
            assert_eq!(&png[..8], &PNG_SIGNATURE);
        }
    }

    #[test]
    fn unsupported_type_falls_back_to_png_and_warns() {
        let _ = take_unsupported_type_warning();
        let encoded = encode_canvas_pixels(2, 1, &RED_BLUE, "image/gif", None).expect("png");
        assert_eq!(encoded.mime, PNG_MIME);
        assert_eq!(&encoded.bytes[..8], &PNG_SIGNATURE);
        assert!(take_unsupported_type_warning());
        let encoded = encode_canvas_pixels(2, 1, &RED_BLUE, "image/avif", Some(0.5)).expect("png");
        assert_eq!(encoded.mime, PNG_MIME);
        assert_eq!(&encoded.bytes[..8], &PNG_SIGNATURE);
    }

    #[test]
    fn default_and_png_types_do_not_warn() {
        let _ = take_unsupported_type_warning();
        let encoded = encode_canvas_pixels(1, 1, &[1, 2, 3, 255], "", None).expect("png");
        assert_eq!(encoded.mime, PNG_MIME);
        let encoded =
            encode_canvas_pixels(1, 1, &[1, 2, 3, 255], "image/png;foo=bar", None).expect("png");
        assert_eq!(encoded.mime, PNG_MIME);
        assert!(!take_unsupported_type_warning());
    }

    #[test]
    fn empty_bitmap_does_not_invent_bytes() {
        assert!(encode_png(0, 1, &[]).is_err());
        assert!(encode_canvas_pixels(0, 0, &[], "image/png", None).is_err());
        assert!(encode_canvas_pixels(2, 1, &[1, 2, 3], "image/png", None).is_err());
    }

    #[cfg(feature = "image-jpeg")]
    #[test]
    fn jpeg_roundtrip_composites_onto_black() {
        let _ = take_unsupported_type_warning();
        let encoded =
            encode_canvas_pixels(1, 1, &[255, 0, 0, 255], "image/jpeg", Some(0.8)).expect("jpeg");
        assert_eq!(encoded.mime, JPEG_MIME);
        assert_eq!(&encoded.bytes[..2], &[0xFF, 0xD8]);
        assert!(!take_unsupported_type_warning());
        let decoded = image::load_from_memory(&encoded.bytes).unwrap().to_rgb8();
        let pixel = decoded.get_pixel(0, 0).0;
        assert!(
            pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40,
            "{pixel:?}"
        );
    }

    #[cfg(feature = "image-webp")]
    #[test]
    fn webp_roundtrip_preserves_rgba() {
        let encoded = encode_canvas_pixels(2, 1, &RED_BLUE, "image/webp", None).expect("webp");
        assert_eq!(encoded.mime, WEBP_MIME);
        assert_eq!(&encoded.bytes[..4], b"RIFF");
        let decoded = image::load_from_memory(&encoded.bytes).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }
}
