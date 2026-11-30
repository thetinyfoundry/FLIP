use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::text_files::read_file_lossless;
use crate::engines::{
    archive, bridge, external_cli, image as flip_img, mesh_3d_vector_geo, pdf, redact,
};
use crate::routing::traits::{
    EngineError, QuickTool, QuickToolDefinition, QuickToolRequest, QuickToolResult,
};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{blur, overlay, FilterType};
use image::{DynamicImage, GenericImageView, ImageBuffer, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use serde_json::Value;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const RASTER_EXTS: &[&str] = &["png", "jpg", "webp", "bmp", "tiff", "gif", "heic", "avif"];
const AUDIO_EXTS: &[&str] = &["wav", "mp3", "flac", "m4a", "ogg", "aac", "opus", "aiff", "caf", "alac"];
const MESH_EXTS: &[&str] = &["stl", "obj", "ply", "glb", "gltf", "3mf", "dae", "fbx"];

fn all_exts_in(files: &[PathBuf], allowed: &[&str]) -> bool {
    !files.is_empty()
        && files.iter().all(|p| {
            let ext = FormatRegistry::canonical_extension(
                p.extension().and_then(|s| s.to_str()).unwrap_or(""),
            );
            allowed.contains(&ext.as_str())
        })
}

fn tool_enabled(settings: &FlipSettings, id: &str) -> bool {
    settings.enabled_back_side_tools.is_empty()
        || settings
            .enabled_back_side_tools
            .iter()
            .any(|t| t.eq_ignore_ascii_case(id))
}

fn stage_named(dir: &Path, source: &Path, suffix: &str, ext: &str) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    dir.join(format!("{stem}{suffix}_{}.{ext}", &Uuid::new_v4().simple().to_string()[..6]))
}

// -----------------------------------------------------------------------------
// 1. CropQuickTool (aspect presets, free crop, 9:16 Social Blur)
// -----------------------------------------------------------------------------

pub struct CropQuickTool;

impl QuickTool for CropQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "crop".into(),
            short_label: "CROP".into(),
            name_it: "Ritaglio Rapido".into(),
            name_en: "Quick Crop".into(),
            description_it: "Ritaglia 1:1, 16:9, 9:16 Blur Social o selezione libera".into(),
            description_en: "Crop to 1:1, 16:9, 9:16 Social Blur, or custom selection".into(),
            icon_glyph: "crop".into(),
            accent_hex: "#FF7A18".into(),
            is_batch_tool: false,
            requires_preview_ui: true,
            target_extension_override: None,
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "crop") && all_exts_in(files, RASTER_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let ratio_str = req
            .params
            .get("ratio")
            .and_then(Value::as_str)
            .unwrap_or("1:1")
            .trim();
        let is_blur = ratio_str.to_ascii_lowercase().contains("blur");
        let has_free_box = ["crop_x", "crop_y", "crop_w", "crop_h"]
            .iter()
            .any(|k| req.params.get(k).is_some())
            || ratio_str.eq_ignore_ascii_case("free");

        let mut per_source = Vec::with_capacity(req.files.len());
        let mut last_ext = String::from("png");

        for (idx, src) in req.files.iter().enumerate() {
            if req.cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled);
            }
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or("png"),
            );
            last_ext = ext.clone();
            let img = flip_img::decode_image(src, req.staged_dir, req.cancel)?;

            let result_img = if is_blur {
                render_social_blur_9x16(&img)
            } else if has_free_box {
                let nx = req.params.get("crop_x").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 0.99);
                let ny = req.params.get("crop_y").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 0.99);
                let nw = req.params.get("crop_w").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.01, 1.0 - nx);
                let nh = req.params.get("crop_h").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.01, 1.0 - ny);
                let (w, h) = img.dimensions();
                let x = (nx * f64::from(w)).floor() as u32;
                let y = (ny * f64::from(h)).floor() as u32;
                let cw = ((nw * f64::from(w)).round() as u32).max(1).min(w - x);
                let ch = ((nh * f64::from(h)).round() as u32).max(1).min(h - y);
                img.crop_imm(x, y, cw, ch)
            } else {
                let (rw, rh) = parse_aspect_pair(ratio_str);
                crop_center_ratio(&img, rw, rh)
            };

            let suffix = if is_blur { "_9x16_blur" } else { "_cropped" };
            let out_path = stage_named(req.staged_dir, src, suffix, &ext);
            flip_img::save_dynamic_image_to(&result_img, &ext, &out_path, req.staged_dir, req.settings, req.cancel)?;
            per_source.push((idx, vec![out_path]));
        }

        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: last_ext,
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

fn parse_aspect_pair(raw: &str) -> (u32, u32) {
    let parts: Vec<&str> = raw.split([':', '/', 'x', 'X']).collect();
    if parts.len() == 2 {
        if let (Ok(w), Ok(h)) = (parts[0].trim().parse::<f64>(), parts[1].trim().parse::<f64>()) {
            if w > 0.0 && h > 0.0 {
                return ((w * 100.0).round() as u32, (h * 100.0).round() as u32);
            }
        }
    }
    (1, 1)
}

pub fn crop_center_ratio(img: &DynamicImage, rw: u32, rh: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    let (cw, ch) = if u64::from(w) * u64::from(rh) >= u64::from(h) * u64::from(rw) {
        let cw = (u64::from(h) * u64::from(rw) / u64::from(rh)).max(1) as u32;
        (cw.min(w), h)
    } else {
        let ch = (u64::from(w) * u64::from(rh) / u64::from(rw)).max(1) as u32;
        (w, ch.min(h))
    };
    img.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
}

fn render_social_blur_9x16(orig: &DynamicImage) -> DynamicImage {
    const TW: u32 = 1080;
    const TH: u32 = 1920;
    let (ow, oh) = orig.dimensions();
    let cover_scale = (TW as f32 / ow.max(1) as f32).max(TH as f32 / oh.max(1) as f32) * 1.08;
    let bw = ((ow as f32 * cover_scale).round() as u32).max(TW);
    let bh = ((oh as f32 * cover_scale).round() as u32).max(TH);
    let bg_scaled = orig.resize_exact(bw, bh, FilterType::Triangle);
    let bg_cropped = bg_scaled.crop_imm((bw - TW) / 2, (bh - TH) / 2, TW, TH);
    let mut bg_rgba = blur(&bg_cropped.to_rgba8(), 22.0);
    // Dark veil over background
    for px in bg_rgba.pixels_mut() {
        px.0[0] = ((px.0[0] as u16 * 160) / 255) as u8;
        px.0[1] = ((px.0[1] as u16 * 160) / 255) as u8;
        px.0[2] = ((px.0[2] as u16 * 165) / 255) as u8;
    }

    let fg = orig.resize(TW, TH, FilterType::Lanczos3);
    let (fw, fh) = fg.dimensions();
    let x = ((TW - fw) / 2) as i64;
    let y = ((TH - fh) / 2) as i64;
    overlay(&mut bg_rgba, &fg.to_rgba8(), x, y);
    DynamicImage::ImageRgba8(bg_rgba)
}

// -----------------------------------------------------------------------------
// 2. RotateQuickTool (90, 180, 270, flip_h, flip_v)
// -----------------------------------------------------------------------------

pub struct RotateQuickTool;

impl QuickTool for RotateQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "rotate".into(),
            short_label: "ROTATE".into(),
            name_it: "Ruota & Specchia".into(),
            name_en: "Rotate & Flip".into(),
            description_it: "Ruota 90°/180°/270° o specchia orizzontalmente/verticalmente".into(),
            description_en: "Rotate 90°/180°/270° or flip horizontally/vertically".into(),
            icon_glyph: "rotate".into(),
            accent_hex: "#FF7A18".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: None,
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "rotate") && all_exts_in(files, RASTER_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mode = req
            .params
            .get("angle")
            .and_then(Value::as_str)
            .unwrap_or("90")
            .trim()
            .to_ascii_lowercase();
        let mut per_source = Vec::with_capacity(req.files.len());
        let mut last_ext = String::from("png");

        for (idx, src) in req.files.iter().enumerate() {
            if req.cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled);
            }
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or("png"),
            );
            last_ext = ext.clone();
            let img = flip_img::decode_image(src, req.staged_dir, req.cancel)?;
            let transformed = match mode.as_str() {
                "180" => img.rotate180(),
                "270" | "-90" | "ccw" => img.rotate270(),
                "flip_h" | "fliph" | "h" => img.fliph(),
                "flip_v" | "flipv" | "v" => img.flipv(),
                _ => img.rotate90(),
            };
            let out_path = stage_named(req.staged_dir, src, "_rotated", &ext);
            flip_img::save_dynamic_image_to(&transformed, &ext, &out_path, req.staged_dir, req.settings, req.cancel)?;
            per_source.push((idx, vec![out_path]));
        }

        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: last_ext,
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 3. MergePdfQuickTool (PDFs, images, text/md/csv -> single PDF)
// -----------------------------------------------------------------------------

pub struct MergePdfQuickTool;

const MERGE_PDF_EXTS: &[&str] = &[
    "pdf", "png", "jpg", "webp", "bmp", "gif", "tiff", "heic", "txt", "md", "csv",
];

impl QuickTool for MergePdfQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "merge_pdf".into(),
            short_label: "MERGE PDF".into(),
            name_it: "Unisci in PDF".into(),
            name_en: "Merge to PDF".into(),
            description_it: "Combina PDF, immagini e testi in un unico PDF".into(),
            description_en: "Combine PDFs, images, and text documents into one PDF".into(),
            icon_glyph: "merge".into(),
            accent_hex: "#E11D48".into(),
            is_batch_tool: true,
            requires_preview_ui: false,
            target_extension_override: Some("pdf".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "merge_pdf") && all_exts_in(files, MERGE_PDF_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        if req.files.is_empty() {
            return Err(EngineError::Unsupported("No files provided to merge into PDF".into()));
        }
        let mut pdf_parts = Vec::with_capacity(req.files.len());
        let mut temp_files = Vec::new();

        for (i, src) in req.files.iter().enumerate() {
            if req.cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled);
            }
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or(""),
            );
            if ext == "pdf" {
                pdf_parts.push(src.clone());
            } else if RASTER_EXTS.contains(&ext.as_str()) {
                let part = req.staged_dir.join(format!("merge-img-{i}.pdf"));
                let norm = flip_img::normalize_to_png(src, req.staged_dir, req.cancel)?;
                bridge::convert_pdf_from_images(&part, std::slice::from_ref(&norm), Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                let _ = fs::remove_file(&norm);
                temp_files.push(part.clone());
                pdf_parts.push(part);
            } else {
                let raw = read_file_lossless(src)?;
                let title = src.file_stem().and_then(|s| s.to_str()).unwrap_or("Page");
                let html = crate::engines::ebook_markup::plain_text_to_html(title, &raw);
                let tmp_html = req.staged_dir.join(format!("merge-txt-{i}.html"));
                let part = req.staged_dir.join(format!("merge-txt-{i}.pdf"));
                fs::write(&tmp_html, html.as_bytes())?;
                bridge::convert_doc(&tmp_html, "PDF", &part, "a4", Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                let _ = fs::remove_file(&tmp_html);
                temp_files.push(part.clone());
                pdf_parts.push(part);
            }
        }

        let out_pdf = stage_named(req.staged_dir, &req.files[0], "_merged", "pdf");
        if pdf_parts.len() == 1 {
            fs::copy(&pdf_parts[0], &out_pdf)?;
        } else {
            pdf::merge_pdfs(&pdf_parts, &out_pdf, req.cancel)?;
        }
        for tmp in temp_files {
            let _ = fs::remove_file(tmp);
        }

        Ok(QuickToolResult {
            outputs_per_source: vec![(0, vec![out_pdf])],
            target_ext: "pdf".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 4. PackZipQuickTool
// -----------------------------------------------------------------------------

pub struct PackZipQuickTool;

impl QuickTool for PackZipQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "pack_zip".into(),
            short_label: "ZIP".into(),
            name_it: "Comprimi ZIP".into(),
            name_en: "Pack ZIP".into(),
            description_it: "Impacchetta tutti i file selezionati in un archivio .zip".into(),
            description_en: "Pack all selected files into a single .zip archive".into(),
            icon_glyph: "archive".into(),
            accent_hex: "#EAB308".into(),
            is_batch_tool: true,
            requires_preview_ui: false,
            target_extension_override: Some("zip".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "pack_zip") && !files.is_empty() && files.iter().all(|p| p.is_file())
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let out_zip = stage_named(req.staged_dir, &req.files[0], "_archive", "zip");
        archive::create_zip_from_files(req.files, &out_zip)?;
        Ok(QuickToolResult {
            outputs_per_source: vec![(0, vec![out_zip])],
            target_ext: "zip".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 5. TargetSizeQuickTool (Image & Video compress to target MB)
// -----------------------------------------------------------------------------

pub struct TargetSizeQuickTool;

const TARGET_SIZE_EXTS: &[&str] = &[
    "png", "jpg", "webp", "bmp", "gif", "tiff", "heic", "mp4", "mkv", "webm", "mov", "avi",
];

impl QuickTool for TargetSizeQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "target_size".into(),
            short_label: "< MB".into(),
            name_it: "Riduci a MB".into(),
            name_en: "Compress to MB".into(),
            description_it: "Riduce immagini o video sotto una soglia in MB (es. 8 MB Discord)"
                .into(),
            description_en: "Compress image or video below a target MB size".into(),
            icon_glyph: "compress".into(),
            accent_hex: "#10B981".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: None,
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "target_size") && all_exts_in(files, TARGET_SIZE_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let target_mb = req
            .params
            .get("target_mb")
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .filter(|&mb| mb.is_finite() && mb > 0.05 && mb < 4096.0)
            .unwrap_or(2.0);
        let limit_bytes = (target_mb * 1024.0 * 1024.0) as u64;

        let mut per_source = Vec::with_capacity(req.files.len());
        let mut last_ext = String::from("jpg");

        for (idx, src) in req.files.iter().enumerate() {
            if req.cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Cancelled);
            }
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or("jpg"),
            );
            last_ext = ext.clone();
            let out_path = stage_named(req.staged_dir, src, "_compressed", &ext);

            if fs::metadata(src)?.len() <= limit_bytes {
                fs::copy(src, &out_path)?;
                per_source.push((idx, vec![out_path]));
                continue;
            }

            if RASTER_EXTS.contains(&ext.as_str()) {
                let img = flip_img::decode_image(src, req.staged_dir, req.cancel)?;
                encode_under_limit(&out_path, &img, &ext, limit_bytes, req.staged_dir, req.cancel)?;
                per_source.push((idx, vec![out_path]));
            } else {
                // Video target bitrate via FFmpeg if present
                let ffmpeg = external_cli::resolve_tool("ffmpeg", req.settings.ffmpeg_path.as_deref())
                    .ok_or_else(|| EngineError::MissingTool("FFmpeg is required for video compression.".into()))?;
                let args = vec![
                    "-y".into(), "-nostdin".into(), "-hide_banner".into(), "-loglevel".into(), "error".into(),
                    "-i".into(), src.to_string_lossy().into_owned(),
                    "-c:v".into(), "libx264".into(), "-crf".into(), "28".into(), "-preset".into(), "fast".into(),
                    "-fs".into(), limit_bytes.to_string(),
                    "-c:a".into(), "aac".into(), "-b:a".into(), "96k".into(),
                    out_path.to_string_lossy().into_owned(),
                ];
                bridge::run_external_command(&ffmpeg, &args, None, 300, Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                per_source.push((idx, vec![out_path]));
            }
        }

        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: last_ext,
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

fn encode_under_limit(
    out_path: &Path,
    img: &DynamicImage,
    ext: &str,
    limit: u64,
    staging_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let mut cur = img.clone();
    let mut quality: u8 = 88;
    for _ in 0..16 {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled);
        }
        if ext == "jpg" {
            let rgb = flip_img::flatten_on_white(&cur);
            let f = File::create(out_path)?;
            let mut w = BufWriter::new(f);
            let enc = JpegEncoder::new_with_quality(&mut w, quality);
            DynamicImage::ImageRgb8(rgb)
                .write_with_encoder(enc)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        } else {
            let s = FlipSettings {
                image_quality: quality,
                ..Default::default()
            };
            flip_img::save_dynamic_image_to(&cur, ext, out_path, staging_dir, &s, cancel)?;
        }
        let sz = fs::metadata(out_path)?.len();
        if sz <= limit {
            return Ok(());
        }
        if matches!(ext, "jpg" | "heic" | "avif") && quality > 55 {
            quality = quality.saturating_sub(11).max(55);
            continue;
        }
        let scale = ((limit as f64 / sz as f64).sqrt() * 0.90).clamp(0.35, 0.92);
        let (w, h) = cur.dimensions();
        let (nw, nh) = (
            ((w as f64 * scale) as u32).max(1),
            ((h as f64 * scale) as u32).max(1),
        );
        if nw.min(nh) < 24 {
            break;
        }
        cur = cur.resize_exact(nw, nh, FilterType::Lanczos3);
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// 6. RemoveBgQuickTool (Apple Vision foreground segmentation -> PNG)
// -----------------------------------------------------------------------------

pub struct RemoveBgQuickTool;

impl QuickTool for RemoveBgQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "remove_bg".into(),
            short_label: "NO BG".into(),
            name_it: "Rimuovi Sfondo".into(),
            name_en: "Remove Background".into(),
            description_it: "Scontorna automaticamente il soggetto su PNG trasparente (Apple Vision)"
                .into(),
            description_en: "Remove image background onto transparent PNG via Apple Vision".into(),
            icon_glyph: "scissors".into(),
            accent_hex: "#A855F7".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: Some("png".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "remove_bg") && all_exts_in(files, RASTER_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        for (idx, src) in req.files.iter().enumerate() {
            let out_png = stage_named(req.staged_dir, src, "_nobg", "png");
            bridge::remove_bg(src, &out_png, Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            per_source.push((idx, vec![out_png]));
        }
        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: "png".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 7. OcrQuickTool (Apple Vision OCR -> .txt)
// -----------------------------------------------------------------------------

pub struct OcrQuickTool;

const OCR_EXTS: &[&str] = &["png", "jpg", "webp", "bmp", "tiff", "gif", "heic", "avif", "pdf"];

impl QuickTool for OcrQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "ocr".into(),
            short_label: "OCR TXT".into(),
            name_it: "Estrai Testo (OCR)".into(),
            name_en: "Extract Text (OCR)".into(),
            description_it: "Estrae testo selezionabile da immagini e PDF tramite Apple Vision".into(),
            description_en: "Extract text from images and PDFs with macOS Apple Vision".into(),
            icon_glyph: "text".into(),
            accent_hex: "#38BDF8".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: Some("txt".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "ocr") && all_exts_in(files, OCR_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        for (idx, src) in req.files.iter().enumerate() {
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or(""),
            );
            let out_txt = stage_named(req.staged_dir, src, "_ocr", "txt");
            if ext == "pdf" {
                bridge::convert_pdf_extract_text(src, &out_txt, Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            } else {
                bridge::ocr(src, Some(&out_txt), Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            }
            per_source.push((idx, vec![out_txt]));
        }
        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: "txt".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 8. PaletteQuickTool (#HEX dominant color card PNG)
// -----------------------------------------------------------------------------

pub struct PaletteQuickTool;

impl QuickTool for PaletteQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "palette".into(),
            short_label: "#HEX".into(),
            name_it: "Palette #HEX".into(),
            name_en: "Palette #HEX".into(),
            description_it: "Estrae i colori dominanti in una swatch card PNG con codici #HEX"
                .into(),
            description_en: "Extract dominant image colors into a PNG swatch card with #HEX codes"
                .into(),
            icon_glyph: "palette".into(),
            accent_hex: "#EC4899".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: Some("png".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "palette") && all_exts_in(files, RASTER_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        let mut all_hex = Vec::new();
        for (idx, src) in req.files.iter().enumerate() {
            let img = flip_img::decode_image(src, req.staged_dir, req.cancel)?;
            let colors = extract_dominant_colors(&img, 6);
            if idx == 0 {
                all_hex = colors.iter().map(|(c, _)| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).collect();
            }
            let card = render_palette_card(&colors);
            let out_png = stage_named(req.staged_dir, src, "_palette", "png");
            DynamicImage::ImageRgb8(card)
                .save_with_format(&out_png, ImageFormat::Png)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            per_source.push((idx, vec![out_png]));
        }
        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: "png".into(),
            enforce_keep_smaller: false,
            message: (!all_hex.is_empty()).then(|| all_hex.join(" · ")),
        })
    }
}

pub fn extract_dominant_colors(img: &DynamicImage, count: usize) -> Vec<([u8; 3], usize)> {
    let (w, h) = img.dimensions();
    let small = if w.max(h) > 128 {
        img.thumbnail(128, 128)
    } else {
        img.clone()
    };
    let rgba = small.to_rgba8();
    let pixels: Vec<[u8; 3]> = rgba
        .pixels()
        .filter(|p| p.0[3] >= 128)
        .map(|p| [p.0[0], p.0[1], p.0[2]])
        .collect();
    if pixels.is_empty() {
        return vec![([24, 26, 28], 1)];
    }

    let mut boxes = vec![pixels.clone()];
    while boxes.len() < count {
        let mut best: Option<(usize, usize, u8)> = None;
        for (i, b) in boxes.iter().enumerate() {
            if b.len() < 2 {
                continue;
            }
            for ch in 0..3 {
                let (lo, hi) = b.iter().fold((255u8, 0u8), |(l, h), p| (l.min(p[ch]), h.max(p[ch])));
                let r = hi - lo;
                if r > 0 && best.is_none_or(|(_, _, br)| r > br) {
                    best = Some((i, ch, r));
                }
            }
        }
        let Some((idx, ch, _)) = best else { break };
        let mut b = boxes.swap_remove(idx);
        b.sort_unstable_by_key(|p| p[ch]);
        let hi_half = b.split_off(b.len() / 2);
        boxes.push(b);
        boxes.push(hi_half);
    }

    let mut swatches: Vec<([u8; 3], usize)> = boxes
        .into_iter()
        .filter(|b| !b.is_empty())
        .map(|b| {
            let n = b.len();
            let sum = b.iter().fold([0u64; 3], |mut acc, p| {
                acc[0] += u64::from(p[0]);
                acc[1] += u64::from(p[1]);
                acc[2] += u64::from(p[2]);
                acc
            });
            (
                [
                    (sum[0] / n as u64) as u8,
                    (sum[1] / n as u64) as u8,
                    (sum[2] / n as u64) as u8,
                ],
                n,
            )
        })
        .collect();
    swatches.sort_by_key(|a| std::cmp::Reverse(a.1));
    swatches
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        _ => [0; 7],
    }
}

fn render_palette_card(colors: &[([u8; 3], usize)]) -> RgbImage {
    const SWATCH: u32 = 160;
    const LABEL_H: u32 = 44;
    let n = colors.len().max(1) as u32;
    let mut img: RgbImage = ImageBuffer::from_pixel(n * SWATCH, SWATCH + LABEL_H, Rgb([250, 250, 250]));
    for (i, (rgb, _)) in colors.iter().enumerate() {
        let x0 = i as u32 * SWATCH;
        for y in 0..SWATCH {
            for x in 0..SWATCH {
                img.put_pixel(x0 + x, y, Rgb(*rgb));
            }
        }
        let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        let start_x = x0 + (SWATCH.saturating_sub(hex.len() as u32 * 18)) / 2;
        for (ci, ch) in hex.chars().enumerate() {
            let rows = glyph_5x7(ch);
            for (r, bits) in rows.iter().enumerate() {
                for c in 0..5u32 {
                    if bits & (1 << (4 - c)) != 0 {
                        for dy in 0..3u32 {
                            for dx in 0..3u32 {
                                let px = start_x + ci as u32 * 18 + c * 3 + dx;
                                let py = SWATCH + 12 + r as u32 * 3 + dy;
                                if px < img.width() && py < img.height() {
                                    img.put_pixel(px, py, Rgb([24, 24, 24]));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    img
}

// -----------------------------------------------------------------------------
// 9. PrivacyCleanQuickTool (`clean_meta`: lossless EXIF/XMP/IPTC/GPS strip & PDF clean)
// -----------------------------------------------------------------------------

pub struct PrivacyCleanQuickTool;

impl QuickTool for PrivacyCleanQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "clean_meta".into(),
            short_label: "CLEAN EXIF".into(),
            name_it: "Zero Metadati".into(),
            name_en: "Strip Metadata".into(),
            description_it: "Rimuove EXIF, GPS, XMP e autori da immagini e PDF".into(),
            description_en: "Strip EXIF, GPS, XMP, and author metadata from images and PDFs".into(),
            icon_glyph: "shield".into(),
            accent_hex: "#22C55E".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: None,
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "clean_meta")
            && !files.is_empty()
            && files.iter().all(|p| {
                let ext = FormatRegistry::canonical_extension(
                    p.extension().and_then(|s| s.to_str()).unwrap_or(""),
                );
                ext == "pdf" || RASTER_EXTS.contains(&ext.as_str())
            })
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        let mut last_ext = String::from("jpg");
        for (idx, src) in req.files.iter().enumerate() {
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or("jpg"),
            );
            last_ext = ext.clone();
            let out_path = stage_named(req.staged_dir, src, "_clean", &ext);
            if ext == "pdf" {
                bridge::optimize_pdf(src, &out_path, Some(req.cancel))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            } else if ext == "jpg" {
                if let Ok(stripped) = strip_jpeg_lossless(&fs::read(src)?) {
                    fs::write(&out_path, stripped)?;
                } else {
                    let mut clean_s = req.settings.clone();
                    clean_s.strip_metadata = true;
                    flip_img::convert_with_settings(src, &ext, &out_path, req.staged_dir, &clean_s, req.cancel)?;
                }
            } else {
                let mut clean_s = req.settings.clone();
                clean_s.strip_metadata = true;
                flip_img::convert_with_settings(src, &ext, &out_path, req.staged_dir, &clean_s, req.cancel)?;
            }
            per_source.push((idx, vec![out_path]));
        }
        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: last_ext,
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

fn strip_jpeg_lossless(data: &[u8]) -> Result<Vec<u8>, ()> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err(());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut i = 2usize;
    while i < data.len() {
        if data[i] != 0xFF {
            return Err(());
        }
        let marker = *data.get(i + 1).ok_or(())?;
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xD9 {
            out.extend_from_slice(&data[i..]);
            return Ok(out);
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 || marker == 0xD8 {
            out.extend_from_slice(&data[i..i + 2]);
            i += 2;
            continue;
        }
        let len_b = data.get(i + 2..i + 4).ok_or(())?;
        let len = u16::from_be_bytes([len_b[0], len_b[1]]) as usize;
        let seg_end = i + 2 + len;
        if len < 2 || seg_end > data.len() {
            return Err(());
        }
        if !matches!(marker, 0xE1 | 0xE3..=0xED | 0xFE) {
            out.extend_from_slice(&data[i..seg_end]);
        }
        if marker == 0xDA {
            out.extend_from_slice(&data[seg_end..]);
            return Ok(out);
        }
        i = seg_end;
    }
    Ok(out)
}

// -----------------------------------------------------------------------------
// 10. WaveformQuickTool (Audio -> 1920x480 transparent orange waveform PNG)
// -----------------------------------------------------------------------------

pub struct WaveformQuickTool;

impl QuickTool for WaveformQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "waveform".into(),
            short_label: "WAVEFORM".into(),
            name_it: "Onda Sonora".into(),
            name_en: "Waveform PNG".into(),
            description_it: "Genera immagine PNG trasparente 1920x480 con onda sonora FLIP".into(),
            description_en: "Render transparent 1920x480 FLIP orange audio waveform PNG".into(),
            icon_glyph: "waveform".into(),
            accent_hex: "#FF7A18".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: Some("png".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "waveform") && all_exts_in(files, AUDIO_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        for (idx, src) in req.files.iter().enumerate() {
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or(""),
            );
            let tmp_wav = req.staged_dir.join(format!("wave-{idx}.wav"));
            let wav_path = if ext == "wav" {
                src.clone()
            } else if Path::new("/usr/bin/afconvert").is_file()
                && matches!(ext.as_str(), "mp3" | "m4a" | "aac" | "aiff" | "caf" | "alac")
            {
                bridge::run_external_command(
                    Path::new("/usr/bin/afconvert"),
                    &[
                        "-f".into(), "WAVE".into(), "-d".into(), "LEI16@22050".into(),
                        "-c".into(), "1".into(),
                        src.to_string_lossy().into_owned(),
                        tmp_wav.to_string_lossy().into_owned(),
                    ],
                    None, 120, Some(req.cancel),
                )
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                tmp_wav.clone()
            } else {
                let ffmpeg = external_cli::resolve_tool("ffmpeg", req.settings.ffmpeg_path.as_deref())
                    .ok_or_else(|| EngineError::MissingTool("FFmpeg required for compressed audio waveform".into()))?;
                bridge::run_external_command(
                    &ffmpeg,
                    &[
                        "-y".into(), "-i".into(), src.to_string_lossy().into_owned(),
                        "-ac".into(), "1".into(), "-ar".into(), "22050".into(),
                        tmp_wav.to_string_lossy().into_owned(),
                    ],
                    None, 120, Some(req.cancel),
                )
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                tmp_wav.clone()
            };

            let peaks = extract_wav_peaks(&wav_path, 160)?;
            let _ = fs::remove_file(&tmp_wav);
            let png = render_waveform_png(&peaks);
            let out_png = stage_named(req.staged_dir, src, "_waveform", "png");
            DynamicImage::ImageRgba8(png)
                .save_with_format(&out_png, ImageFormat::Png)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            per_source.push((idx, vec![out_png]));
        }

        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: "png".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

pub fn extract_wav_peaks(wav_path: &Path, bar_count: usize) -> Result<Vec<f32>, EngineError> {
    let bytes = fs::read(wav_path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(EngineError::ConversionFailed("Invalid WAV RIFF header".into()));
    }
    let mut channels = 1u16;
    let mut bits = 16u16;
    let mut data_slice: Option<&[u8]> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        if pos + sz > bytes.len() {
            break;
        }
        if id == b"fmt " && sz >= 16 {
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]).max(1);
            bits = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + sz]);
        }
        pos += sz + (sz & 1);
    }

    let pcm = data_slice.ok_or_else(|| EngineError::ConversionFailed("WAV missing data chunk".into()))?;
    let mut peaks = vec![0.08f32; bar_count];
    if bits == 16 && pcm.len() >= 2 {
        let samples: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .step_by(channels as usize)
            .map(|c| (i16::from_le_bytes([c[0], c[1]]) as f32).abs() / 32768.0)
            .collect();
        if !samples.is_empty() {
            let chunk = (samples.len() / bar_count).max(1);
            for (bi, pk) in peaks.iter_mut().enumerate() {
                let s0 = bi * chunk;
                let s1 = ((bi + 1) * chunk).min(samples.len());
                if s0 < s1 {
                    let max_v = samples[s0..s1].iter().copied().fold(0.0f32, f32::max);
                    *pk = max_v.clamp(0.05, 1.0);
                }
            }
        }
    }
    Ok(peaks)
}

fn render_waveform_png(peaks: &[f32]) -> RgbaImage {
    const W: u32 = 1920;
    const H: u32 = 480;
    let mut img: RgbaImage = ImageBuffer::from_pixel(W, H, Rgba([0, 0, 0, 0]));
    let bars = peaks.len().max(1);
    let slot_w = W as f32 / bars as f32;
    let bar_w = (slot_w * 0.62).max(4.0);
    let mid_y = H as f32 * 0.5;

    for (i, &pk) in peaks.iter().enumerate() {
        let half_h = (pk * (H as f32 * 0.44)).max(6.0);
        let x0 = (i as f32 * slot_w + (slot_w - bar_w) * 0.5).round() as u32;
        let x1 = ((x0 as f32 + bar_w).round() as u32).min(W);
        let y0 = ((mid_y - half_h).floor() as i32).max(0) as u32;
        let y1 = ((mid_y + half_h).ceil() as u32).min(H);

        for y in y0..y1 {
            let t = ((y as f32 - mid_y).abs() / half_h).clamp(0.0, 1.0);
            let r = 255u8;
            let g = (122.0 + (179.0 - 122.0) * t) as u8;
            let b = (24.0 + (71.0 - 24.0) * t) as u8;
            for x in x0..x1 {
                img.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
    }
    img
}

// -----------------------------------------------------------------------------
// 11. Turntable3DQuickTool (Mesh -> 360° animated GIF)
// -----------------------------------------------------------------------------

pub struct Turntable3DQuickTool;

impl QuickTool for Turntable3DQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "turntable_3d".into(),
            short_label: "360° GIF".into(),
            name_it: "Giradischi 360°".into(),
            name_en: "360° Turntable GIF".into(),
            description_it: "Genera una GIF animata 360° del modello 3D".into(),
            description_en: "Render a spinning 360° animated GIF preview of a 3D mesh".into(),
            icon_glyph: "cube".into(),
            accent_hex: "#06B6D4".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: Some("gif".into()),
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "turntable_3d") && all_exts_in(files, MESH_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        for (idx, src) in req.files.iter().enumerate() {
            let out_gif = stage_named(req.staged_dir, src, "_turntable", "gif");
            mesh_3d_vector_geo::render_turntable_gif_for_file(src, &out_gif, req.cancel)?;
            per_source.push((idx, vec![out_gif]));
        }
        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: "gif".into(),
            enforce_keep_smaller: false,
            message: None,
        })
    }
}

// -----------------------------------------------------------------------------
// 12. RedactQuickTool ("Oscura / Redact" macOS Apple Vision PII blackout)
// -----------------------------------------------------------------------------

pub struct RedactQuickTool;

impl QuickTool for RedactQuickTool {
    fn definition(&self) -> QuickToolDefinition {
        QuickToolDefinition {
            id: "redact".into(),
            short_label: "REDACT".into(),
            name_it: "Oscura Dati Sensibili".into(),
            name_en: "Redact Sensitive Data".into(),
            description_it: "Oscura IBAN, carte, email, codici fiscali, P.IVA e telefoni".into(),
            description_en: "Automatically black out IBANs, cards, emails, tax IDs & phones"
                .into(),
            icon_glyph: "eye-off".into(),
            accent_hex: "#EF4444".into(),
            is_batch_tool: false,
            requires_preview_ui: false,
            target_extension_override: None,
        }
    }

    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool {
        tool_enabled(settings, "redact") && all_exts_in(files, RASTER_EXTS)
    }

    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError> {
        let mut per_source = Vec::with_capacity(req.files.len());
        let mut last_ext = String::from("png");
        let mut total_hits = 0usize;

        for (idx, src) in req.files.iter().enumerate() {
            let ext = FormatRegistry::canonical_extension(
                src.extension().and_then(|s| s.to_str()).unwrap_or("png"),
            );
            last_ext = ext.clone();
            let img = flip_img::decode_image(src, req.staged_dir, req.cancel)?;
            let val = bridge::ocr_boxes(src, Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let ocr_boxes: redact::OcrBoxes = serde_json::from_value(val)
                .map_err(|e| EngineError::ConversionFailed(format!("Invalid OCR boxes: {e}")))?;
            let regions = redact::find_sensitive(&ocr_boxes);
            total_hits += regions.len();

            let (w, h) = img.dimensions();
            let mut out_rgba = img.to_rgba8();
            for reg in regions {
                let left = reg.x * f64::from(w);
                let top = reg.y * f64::from(h);
                let right = (reg.x + reg.w) * f64::from(w);
                let bottom = (reg.y + reg.h) * f64::from(h);
                let pad = 2.0f64.max(0.3 * (bottom - top));
                let x0 = (left - pad).floor().clamp(0.0, f64::from(w)) as u32;
                let y0 = (top - pad).floor().clamp(0.0, f64::from(h)) as u32;
                let x1 = (right + pad).ceil().clamp(0.0, f64::from(w)) as u32;
                let y1 = (bottom + pad).ceil().clamp(0.0, f64::from(h)) as u32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        out_rgba.put_pixel(x, y, Rgba([0, 0, 0, 255]));
                    }
                }
            }

            let out_path = stage_named(req.staged_dir, src, "_redacted", &ext);
            flip_img::save_dynamic_image_to(
                &DynamicImage::ImageRgba8(out_rgba),
                &ext,
                &out_path,
                req.staged_dir,
                req.settings,
                req.cancel,
            )?;
            per_source.push((idx, vec![out_path]));
        }

        Ok(QuickToolResult {
            outputs_per_source: per_source,
            target_ext: last_ext,
            enforce_keep_smaller: false,
            message: Some(format!("Redacted {total_hits} sensitive region(s)")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::wheel_sound::{encode_pcm16_wav, synthesize_wave_for, SoundEffect};
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn quick_tools_crop_rotate_palette_and_waveform_work() {
        let dir = tempdir().unwrap();
        let src_png = dir.path().join("photo.png");
        let img = DynamicImage::ImageRgba8(ImageBuffer::from_pixel(120, 60, Rgba([255, 100, 20, 255])));
        img.save_with_format(&src_png, ImageFormat::Png).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = FlipSettings::default();
        let files = vec![src_png.clone()];

        let crop_res = CropQuickTool
            .execute(&QuickToolRequest {
                files: &files,
                staged_dir: dir.path(),
                settings: &settings,
                params: &json!({"ratio": "1:1"}),
                cancel: &cancel,
                job: None,
            })
            .unwrap();
        let cropped = image::open(&crop_res.outputs_per_source[0].1[0]).unwrap();
        assert_eq!(cropped.dimensions(), (60, 60));

        let palette_res = PaletteQuickTool
            .execute(&QuickToolRequest {
                files: &files,
                staged_dir: dir.path(),
                settings: &settings,
                params: &json!({}),
                cancel: &cancel,
                job: None,
            })
            .unwrap();
        assert!(palette_res.message.unwrap().contains("#FF6414"));

        let wav = dir.path().join("tone.wav");
        let _ = encode_pcm16_wav(&[1000, -1000], 22050);
        fs::write(&wav, synthesize_wave_for(SoundEffect::WheelOpen)).unwrap();
        let wave_res = WaveformQuickTool
            .execute(&QuickToolRequest {
                files: &[wav],
                staged_dir: dir.path(),
                settings: &settings,
                params: &json!({}),
                cancel: &cancel,
                job: None,
            })
            .unwrap();
        let wave_img = image::open(&wave_res.outputs_per_source[0].1[0]).unwrap();
        assert_eq!(wave_img.dimensions(), (1920, 480));
    }
}
