use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::policy::MAX_IMAGE_PIXELS;
use crate::engines::bridge::{self, BridgeError};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use image::codecs::gif::{GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::{replace, FilterType};
use image::{
    ColorType, Delay, DynamicImage, Frame, GenericImageView, ImageBuffer, ImageEncoder,
    ImageFormat, RgbImage, Rgba,
};
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub const MAX_MEGAPIXELS: u64 = MAX_IMAGE_PIXELS;
const ANIMATE_GIF_MAX_SIDE: u32 = 640;
const ANIMATE_GIF_DELAY_MS: u32 = 400;

pub struct ImageEngine;

const INPUTS: &[&str] = &[
    "png", "jpg", "webp", "bmp", "gif", "tiff", "ico", "icns", "heic", "avif", "tga", "qoi",
    "pnm", "ppm", "pgm", "pbm", "exr", "hdr", "psd", "dds", "svg", "dng", "cr2", "cr3", "nef",
    "arw", "orf", "rw2", "raf", "pef", "srw", "raw",
];

const OUTPUTS: &[&str] = &[
    "png", "jpg", "webp", "bmp", "gif", "tiff", "ico", "icns", "heic", "avif", "tga", "qoi",
    "pdf", "txt",
];

impl ConversionEngine for ImageEngine {
    fn name(&self) -> &'static str {
        "ImageEngine"
    }

    fn priority(&self) -> i32 {
        15
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        OUTPUTS
    }

    fn is_available(&self, _settings: &FlipSettings) -> bool {
        true
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, _settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        from != to && INPUTS.contains(&from.as_str()) && OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        convert_with_settings(
            req.source_path,
            &req.target_ext,
            req.staged_output,
            req.staged_dir,
            req.settings,
            req.cancel,
        )?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

fn is_fatal_bridge_error(err: &BridgeError) -> bool {
    match err {
        BridgeError::Cancelled => true,
        BridgeError::CommandFailed(_, msg) => {
            msg.contains("40 megapixel")
                || msg.contains("zero dimensions")
                || msg.contains("zero size")
                || msg.contains("20 MiB")
        }
        _ => false,
    }
}

fn check_dimensions_with_rust_image(path: &Path) -> Result<(), EngineError> {
    if let Ok(reader) = image::ImageReader::open(path) {
        if let Ok(guessed) = reader.with_guessed_format() {
            if guessed.format().is_some() {
                if let Ok((w, h)) = guessed.into_dimensions() {
                    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_MEGAPIXELS {
                        return Err(EngineError::ConversionFailed(
                            "Image exceeds 40 megapixel safety limit or has zero dimensions"
                                .to_string(),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn normalize_to_png(
    source: &Path,
    staging_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, EngineError> {
    let tmp_png = staging_dir.join(format!("norm-{}.png", Uuid::new_v4().simple()));
    match bridge::convert_image(source, "PNG", &tmp_png, 1.0, false, true, Some(cancel)) {
        Ok(_) => Ok(tmp_png),
        Err(err) if is_fatal_bridge_error(&err) => Err(EngineError::ConversionFailed(err.to_string())),
        Err(bridge_err) => {
            let img = image::ImageReader::open(source)
                .map_err(|_| EngineError::ConversionFailed(bridge_err.to_string()))?
                .with_guessed_format()
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?
                .decode()
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let (w, h) = img.dimensions();
            if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_MEGAPIXELS {
                return Err(EngineError::ConversionFailed(
                    "Image exceeds 40 megapixel safety limit or has zero dimensions".to_string(),
                ));
            }
            img.save_with_format(&tmp_png, ImageFormat::Png)
                .map_err(|e| EngineError::ConversionFailed(format!("Failed to stage PNG: {e}")))?;
            Ok(tmp_png)
        }
    }
}

pub fn decode_image(
    source: &Path,
    staging_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<DynamicImage, EngineError> {
    check_dimensions_with_rust_image(source)?;
    let ext = FormatRegistry::canonical_extension(
        source.extension().and_then(|e| e.to_str()).unwrap_or(""),
    );

    let img = if matches!(ext.as_str(), "ico" | "tga" | "qoi" | "pnm" | "hdr" | "dds") {
        match image::ImageReader::open(source)
            .and_then(|r| r.with_guessed_format())
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))
            .and_then(|r| r.decode().map_err(|e| EngineError::ConversionFailed(e.to_string())))
        {
            Ok(decoded) => decoded,
            Err(_) => {
                let norm = normalize_to_png(source, staging_dir, cancel)?;
                image::open(&norm)
                    .map_err(|e| EngineError::ConversionFailed(format!("Failed to decode image: {e}")))?
            }
        }
    } else {
        // Normalize through Apple ImageIO first so EXIF orientation, Display P3 -> sRGB,
        // Camera RAW, HEIC, AVIF, and SVG render faithfully on macOS.
        let norm = normalize_to_png(source, staging_dir, cancel)?;
        image::open(&norm)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to decode image: {e}")))?
    };

    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_MEGAPIXELS {
        return Err(EngineError::ConversionFailed(
            "Image exceeds 40 megapixel safety limit or has zero dimensions".to_string(),
        ));
    }
    Ok(img)
}

pub fn apply_settings_transforms(
    mut img: DynamicImage,
    settings: &FlipSettings,
) -> DynamicImage {
    if settings.image_max_dimension > 0 {
        let (w, h) = img.dimensions();
        let max_dim = settings.image_max_dimension;
        if w > max_dim || h > max_dim {
            img = img.resize(max_dim, max_dim, FilterType::Lanczos3);
        }
    }
    if settings.image_grayscale {
        img = DynamicImage::ImageRgba8(img.grayscale().to_rgba8());
    }
    img
}

pub fn flatten_on_white(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let alpha = a as f32 / 255.0;
        let inv = 1.0 - alpha;
        let out_r = (r as f32 * alpha + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let out_g = (g as f32 * alpha + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let out_b = (b as f32 * alpha + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        rgb.put_pixel(x, y, image::Rgb([out_r, out_g, out_b]));
    }
    rgb
}

pub fn save_dynamic_image_to(
    img: &DynamicImage,
    target_ext: &str,
    output: &Path,
    staging_dir: &Path,
    settings: &FlipSettings,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let fmt = FormatRegistry::canonical_extension(target_ext);
    let quality = settings.image_quality.clamp(10, 100);
    let quality_01 = (quality as f64) / 100.0;

    match fmt.as_str() {
        "ico" => save_multi_size_ico(img, &settings.ico_sizes, output),
        "png" => {
            let rgba = img.to_rgba8();
            let mut file = File::create(output)?;
            let encoder = PngEncoder::new(&mut file);
            encoder
                .write_image(&rgba, rgba.width(), rgba.height(), ColorType::Rgba8.into())
                .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode PNG: {e}")))?;
            Ok(())
        }
        "jpg" => {
            let rgb = flatten_on_white(img);
            let mut file = File::create(output)?;
            let mut encoder = JpegEncoder::new_with_quality(&mut file, quality);
            encoder
                .encode(&rgb, rgb.width(), rgb.height(), ColorType::Rgb8.into())
                .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode JPEG: {e}")))?;
            Ok(())
        }
        "webp" => img
            .save_with_format(output, ImageFormat::WebP)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode WebP: {e}"))),
        "bmp" => DynamicImage::ImageRgb8(flatten_on_white(img))
            .save_with_format(output, ImageFormat::Bmp)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode BMP: {e}"))),
        "tiff" => img
            .save_with_format(output, ImageFormat::Tiff)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode TIFF: {e}"))),
        "gif" => img
            .save_with_format(output, ImageFormat::Gif)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode GIF: {e}"))),
        "tga" => img
            .save_with_format(output, ImageFormat::Tga)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode TGA: {e}"))),
        "qoi" => img
            .save_with_format(output, ImageFormat::Qoi)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode QOI: {e}"))),
        "heic" | "avif" | "icns" => {
            let tmp_png = staging_dir.join(format!("imgio-{}.png", Uuid::new_v4().simple()));
            let rgba = img.to_rgba8();
            DynamicImage::ImageRgba8(rgba)
                .save_with_format(&tmp_png, ImageFormat::Png)
                .map_err(|e| EngineError::ConversionFailed(format!("Failed to stage PNG: {e}")))?;
            let res = bridge::convert_image(
                &tmp_png,
                &fmt.to_ascii_uppercase(),
                output,
                quality_01,
                false,
                true,
                Some(cancel),
            );
            let _ = fs::remove_file(&tmp_png);
            res.map(|_| ())
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))
        }
        "pdf" => {
            let tmp_png = staging_dir.join(format!("pdfsrc-{}.png", Uuid::new_v4().simple()));
            img.save_with_format(&tmp_png, ImageFormat::Png)
                .map_err(|e| EngineError::ConversionFailed(format!("Failed to stage PNG: {e}")))?;
            let res = bridge::convert_pdf_from_images(output, std::slice::from_ref(&tmp_png), Some(cancel));
            let _ = fs::remove_file(&tmp_png);
            res.map(|_| ())
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))
        }
        other => Err(EngineError::Unsupported(format!(
            "Unsupported image target format: .{other}"
        ))),
    }
}

pub fn save_multi_size_ico(
    source: &DynamicImage,
    requested_sizes: &[u32],
    output: &Path,
) -> Result<(), EngineError> {
    let mut sizes: Vec<u32> = if requested_sizes.is_empty() {
        vec![16, 32, 48, 64, 128, 256]
    } else {
        requested_sizes
            .iter()
            .copied()
            .filter(|&s| (16..=256).contains(&s))
            .collect()
    };
    if sizes.is_empty() {
        sizes = vec![16, 32, 48, 256];
    }
    sizes.sort_unstable();
    sizes.dedup();
    sizes.reverse();

    let mut png_frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for side in sizes {
        let fitted = fit_square(source, side);
        let mut cursor = Cursor::new(Vec::new());
        let enc = PngEncoder::new(&mut cursor);
        enc.write_image(&fitted, side, side, ColorType::Rgba8.into())
            .map_err(|e| EngineError::ConversionFailed(format!("ICO PNG frame encode failed: {e}")))?;
        png_frames.push((side, cursor.into_inner()));
    }

    let mut out = File::create(output)?;
    // ICONDIR header (6 bytes)
    out.write_all(&0u16.to_le_bytes())?; // reserved
    out.write_all(&1u16.to_le_bytes())?; // type = 1 (ICO)
    out.write_all(&(png_frames.len() as u16).to_le_bytes())?;

    let mut offset = 6u32 + (16u32 * png_frames.len() as u32);
    for (side, bytes) in &png_frames {
        let dim = if *side >= 256 { 0u8 } else { *side as u8 };
        out.write_all(&[dim, dim, 0, 0])?; // w, h, colorCount, reserved
        out.write_all(&1u16.to_le_bytes())?; // planes
        out.write_all(&32u16.to_le_bytes())?; // bitCount
        out.write_all(&(bytes.len() as u32).to_le_bytes())?;
        out.write_all(&offset.to_le_bytes())?;
        offset = offset.saturating_add(bytes.len() as u32);
    }
    for (_, bytes) in &png_frames {
        out.write_all(bytes)?;
    }
    out.flush()?;
    Ok(())
}

fn fit_square(img: &DynamicImage, side: u32) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let (w, h) = img.dimensions();
    let resized = if w > side || h > side {
        img.resize(side, side, FilterType::Lanczos3)
    } else {
        img.clone()
    };
    let rgba = resized.to_rgba8();
    let (rw, rh) = rgba.dimensions();
    if rw == side && rh == side {
        return rgba;
    }
    let mut canvas: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(side, side, Rgba([0, 0, 0, 0]));
    let x_off = ((side.saturating_sub(rw)) / 2) as i64;
    let y_off = ((side.saturating_sub(rh)) / 2) as i64;
    replace(&mut canvas, &rgba, x_off, y_off);
    canvas
}

pub fn convert_with_settings(
    source: &Path,
    target_ext: &str,
    output: &Path,
    staging_dir: &Path,
    settings: &FlipSettings,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let to = FormatRegistry::canonical_extension(target_ext);
    check_dimensions_with_rust_image(source)?;

    if to == "txt" {
        match bridge::ocr(source, Some(output), Some(cancel)) {
            Ok(_) => return Ok(()),
            Err(first_err) => {
                if is_fatal_bridge_error(&first_err) {
                    return Err(EngineError::ConversionFailed(first_err.to_string()));
                }
                if let Ok(norm) = normalize_to_png(source, staging_dir, cancel) {
                    let res = bridge::ocr(&norm, Some(output), Some(cancel));
                    let _ = fs::remove_file(&norm);
                    if res.is_ok() {
                        return Ok(());
                    }
                }
                return Err(EngineError::ConversionFailed(first_err.to_string()));
            }
        }
    }

    if to == "pdf" {
        let norm = normalize_to_png(source, staging_dir, cancel)?;
        let res = bridge::convert_pdf_from_images(output, std::slice::from_ref(&norm), Some(cancel));
        let _ = fs::remove_file(&norm);
        return res
            .map(|_| ())
            .map_err(|e| EngineError::ConversionFailed(e.to_string()));
    }

    let has_transforms =
        settings.image_max_dimension > 0 || settings.image_grayscale || settings.strip_metadata;

    // Fast direct Apple ImageIO path preserves EXIF cleanly (optionally stripping GPS) when no pixel transform is required
    if !has_transforms && !matches!(to.as_str(), "ico" | "webp" | "tga" | "qoi") {
        let quality_01 = (settings.image_quality.clamp(10, 100) as f64) / 100.0;
        let preserve_exif = !settings.strip_metadata;
        let strip_gps = settings.strip_gps_exif;
        if bridge::convert_image(
            source,
            &to.to_ascii_uppercase(),
            output,
            quality_01,
            preserve_exif,
            strip_gps,
            Some(cancel),
        ).is_ok() {
            return Ok(());
        }
    }

    let decoded = decode_image(source, staging_dir, cancel)?;
    let transformed = apply_settings_transforms(decoded, settings);
    save_dynamic_image_to(&transformed, &to, output, staging_dir, settings, cancel)
}

pub fn combine_into_pdf(
    sources: &[PathBuf],
    output_pdf: &Path,
    staging_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let mut prepared = Vec::with_capacity(sources.len());
    for src in sources {
        check_dimensions_with_rust_image(src)?;
        let norm = normalize_to_png(src, staging_dir, cancel)?;
        prepared.push(norm);
    }
    let res = bridge::convert_pdf_from_images(output_pdf, &prepared, Some(cancel));
    for tmp in &prepared {
        let _ = fs::remove_file(tmp);
    }
    res.map(|_| ())
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

pub fn animate_into_gif(
    sources: &[PathBuf],
    output_gif: &Path,
    staging_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    if sources.len() < 2 {
        return Err(EngineError::Unsupported(
            "Select at least 2 images to animate into GIF.".to_string(),
        ));
    }

    let mut decoded = Vec::with_capacity(sources.len());
    let mut max_w: u32 = 1;
    let mut max_h: u32 = 1;

    for src in sources {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled);
        }
        let img = decode_image(src, staging_dir, cancel)?;
        let (w, h) = img.dimensions();
        let bounded = if w > ANIMATE_GIF_MAX_SIDE || h > ANIMATE_GIF_MAX_SIDE {
            img.resize(ANIMATE_GIF_MAX_SIDE, ANIMATE_GIF_MAX_SIDE, FilterType::Lanczos3)
        } else {
            img
        };
        let (bw, bh) = bounded.dimensions();
        max_w = max_w.max(bw);
        max_h = max_h.max(bh);
        decoded.push(bounded);
    }

    let canvas_w = max_w.clamp(1, ANIMATE_GIF_MAX_SIDE);
    let canvas_h = max_h.clamp(1, ANIMATE_GIF_MAX_SIDE);

    let file = File::create(output_gif)?;
    let mut encoder = GifEncoder::new_with_speed(file, 10);
    encoder
        .set_repeat(Repeat::Infinite)
        .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode GIF: {e}")))?;

    let delay = Delay::from_numer_denom_ms(ANIMATE_GIF_DELAY_MS, 1);
    for img in decoded {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled);
        }
        let rgba = fit_square_rect(&img, canvas_w, canvas_h);
        let frame = Frame::from_parts(rgba, 0, 0, delay);
        encoder
            .encode_frame(frame)
            .map_err(|e| EngineError::ConversionFailed(format!("Failed to encode GIF frame: {e}")))?;
    }
    Ok(())
}

fn fit_square_rect(img: &DynamicImage, w_target: u32, h_target: u32) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let (fw, fh) = img.dimensions();
    let fitted = if fw > w_target || fh > h_target {
        img.resize(w_target, h_target, FilterType::Lanczos3)
    } else {
        img.clone()
    };
    let rgba = fitted.to_rgba8();
    let (rw, rh) = rgba.dimensions();
    let mut canvas: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(w_target, h_target, Rgba([0, 0, 0, 0]));
    let x_off = ((w_target.saturating_sub(rw)) / 2) as i64;
    let y_off = ((h_target.saturating_sub(rh)) / 2) as i64;
    replace(&mut canvas, &rgba, x_off, y_off);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn converts_png_to_webp_jpg_bmp_and_multisize_ico() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("sample.png");
        let img = DynamicImage::ImageRgba8(ImageBuffer::from_pixel(64, 64, Rgba([255, 122, 24, 255])));
        img.save_with_format(&src, ImageFormat::Png).unwrap();

        let engine = ImageEngine;
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = FlipSettings {
            image_max_dimension: 32,
            ..Default::default()
        };

        for target in ["webp", "jpg", "bmp", "ico"] {
            let out = dir.path().join(format!("out.{target}"));
            engine
                .convert(&ConversionRequest {
                    source_path: &src,
                    source_ext: "png".into(),
                    target_ext: target.into(),
                    staged_output: &out,
                    staged_dir: dir.path(),
                    settings: &settings,
                    cancel: &cancel,
                    is_intermediate_hop: false,
                })
                .unwrap();
            assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 0);
        }

        // Multi-size ICO header validation
        let ico_bytes = fs::read(dir.path().join("out.ico")).unwrap();
        assert_eq!(&ico_bytes[0..4], &[0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]), 6);
    }
}
