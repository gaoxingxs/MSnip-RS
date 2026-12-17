//! Multi-format image encoder (PNG with DPI `pHYs`, JPEG, WebP, BMP, TIFF)
//! with opaque-white flattening and optional 1× Lanczos downscale.
//!
//! 1:1 port of `CaptureImageExporter` from `ImageExportOptions.swift`.

use std::io::Cursor;

use image::imageops::FilterType;
use image::{ImageFormat, RgbaImage as DynRgbaImage};
use msnip_core::CaptureExportFormat;

use crate::RgbaImage;

/// Encodes `image` to `format` (falling back safely to PNG on unsupported encoder error).
pub fn encode_with_fallback(
    image: &RgbaImage,
    format: CaptureExportFormat,
    export_at_1x: bool,
) -> Option<(Vec<u8>, CaptureExportFormat)> {
    let prepared = if export_at_1x && image.scale_factor > 1.05 {
        downscale_to_1x(image)
    } else {
        image.clone()
    };

    if let Some(bytes) = encode_exact(&prepared, format) {
        return Some((bytes, format));
    }
    if format != CaptureExportFormat::Png
        && let Some(fallback) = encode_exact(&prepared, CaptureExportFormat::Png)
    {
        return Some((fallback, CaptureExportFormat::Png));
    }
    None
}

pub fn encode_png_bytes(image: &RgbaImage) -> Option<Vec<u8>> {
    encode_exact(image, CaptureExportFormat::Png)
}

fn downscale_to_1x(image: &RgbaImage) -> RgbaImage {
    let s = image.scale_factor.max(1.0);
    let out_w = ((image.width as f64 / s).round() as u32).max(1);
    let out_h = ((image.height as f64 / s).round() as u32).max(1);
    if out_w as usize >= image.width && out_h as usize >= image.height {
        return image.clone();
    }
    let Some(src) =
        DynRgbaImage::from_raw(image.width as u32, image.height as u32, image.rgba.clone())
    else {
        return image.clone();
    };
    let resized = image::imageops::resize(&src, out_w, out_h, FilterType::Lanczos3);
    RgbaImage {
        width: out_w as usize,
        height: out_h as usize,
        scale_factor: 1.0,
        rgba: resized.into_raw(),
    }
}

fn encode_exact(image: &RgbaImage, format: CaptureExportFormat) -> Option<Vec<u8>> {
    if image.width == 0 || image.height == 0 {
        return None;
    }

    if format == CaptureExportFormat::Png {
        let mut out = Vec::with_capacity(image.rgba.len() / 2);
        {
            let mut encoder = png::Encoder::new(&mut out, image.width as u32, image.height as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            // Embed physical DPI (72 * scale_factor) in pHYs chunk
            let ppm = (72.0 * image.scale_factor.max(1.0) / 0.0254).round() as u32;
            encoder.set_pixel_dims(Some(png::PixelDimensions {
                xppu: ppm,
                yppu: ppm,
                unit: png::Unit::Meter,
            }));
            let mut writer = encoder.write_header().ok()?;
            writer.write_image_data(&image.rgba).ok()?;
        }
        return Some(out);
    }

    let rgba_data = if format.requires_opaque_background() {
        flatten_onto_white(&image.rgba)
    } else {
        image.rgba.clone()
    };

    let dyn_img = image::DynamicImage::ImageRgba8(DynRgbaImage::from_raw(
        image.width as u32,
        image.height as u32,
        rgba_data,
    )?);

    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    match format {
        CaptureExportFormat::Jpeg => {
            let rgb = dyn_img.to_rgb8();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 90);
            enc.encode_image(&rgb).ok()?;
        }
        CaptureExportFormat::Webp => {
            dyn_img.write_to(&mut cursor, ImageFormat::WebP).ok()?;
        }
        CaptureExportFormat::Bmp => {
            let rgb = dyn_img.to_rgb8();
            rgb.write_to(&mut cursor, ImageFormat::Bmp).ok()?;
        }
        CaptureExportFormat::Tiff => {
            dyn_img.write_to(&mut cursor, ImageFormat::Tiff).ok()?;
        }
        CaptureExportFormat::Png => unreachable!(),
    }
    Some(out)
}

fn flatten_onto_white(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let a = px[3] as u32;
        if a == 255 {
            out.extend_from_slice(px);
        } else {
            let inv = 255 - a;
            let r = (px[0] as u32 * a + 255 * inv + 127) / 255;
            let g = (px[1] as u32 * a + 255 * inv + 127) / 255;
            let b = (px[2] as u32 * a + 255 * inv + 127) / 255;
            out.extend_from_slice(&[r as u8, g as u8, b as u8, 255]);
        }
    }
    out
}
