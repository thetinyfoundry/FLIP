use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::policy::MAX_PDF_PAGES;
use crate::engines::{bridge, office_open_xml, pdfa};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::{DynamicImage, ImageFormat};
use regex::Regex;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use uuid::Uuid;

pub struct PdfEngine;

const INPUTS: &[&str] = &["pdf"];
const OUTPUTS: &[&str] = &[
    "png", "jpg", "webp", "tiff", "bmp", "gif", "heic", "txt", "md", "html", "docx", "pdfa",
];

impl ConversionEngine for PdfEngine {
    fn name(&self) -> &'static str {
        "PdfEngine"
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
        from == "pdf" && OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let to = FormatRegistry::canonical_extension(&req.target_ext);

        if to == "pdfa" {
            convert_to_pdfa(
                req.source_path,
                req.staged_output,
                req.staged_dir,
                req.settings,
                req.cancel,
            )?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        if matches!(
            to.as_str(),
            "png" | "jpg" | "webp" | "tiff" | "bmp" | "gif" | "heic"
        ) {
            let pages = render_pdf_to_images(
                req.source_path,
                &to,
                req.staged_dir,
                req.settings.pdf_dpi.clamp(72, 600) as u16,
                req.cancel,
            )?;
            if pages.len() > MAX_PDF_PAGES {
                return Err(EngineError::ConversionFailed(format!(
                    "Rendered PDF exceeds {MAX_PDF_PAGES}-page limit"
                )));
            }
            if pages.len() == 1 {
                fs::rename(&pages[0], req.staged_output).or_else(|_| {
                    fs::copy(&pages[0], req.staged_output)?;
                    let _ = fs::remove_file(&pages[0]);
                    Ok::<_, std::io::Error>(())
                })?;
                return Ok(ConversionOutcome::single(
                    req.staged_output.to_path_buf(),
                    self.name(),
                ));
            }
            return Ok(ConversionOutcome::multiple(pages, true, self.name()));
        }

        let extracted_txt = req
            .staged_dir
            .join(format!("pdf-txt-{}.txt", Uuid::new_v4().simple()));
        bridge::convert_pdf_extract_text(req.source_path, &extracted_txt, Some(req.cancel))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        let text = fs::read_to_string(&extracted_txt).unwrap_or_default();
        if text.trim().is_empty() {
            let _ = fs::remove_file(&extracted_txt);
            return Err(EngineError::ConversionFailed(
                "PDF contains no extractable text; Vision OCR found no readable text.".to_string(),
            ));
        }

        if to == "txt" {
            fs::rename(&extracted_txt, req.staged_output).or_else(|_| {
                fs::copy(&extracted_txt, req.staged_output)?;
                let _ = fs::remove_file(&extracted_txt);
                Ok::<_, std::io::Error>(())
            })?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }
        let _ = fs::remove_file(&extracted_txt);

        let title = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Document");

        match to.as_str() {
            "md" => {
                let md = format!("# {title}\n\n{}\n", text.trim());
                fs::write(req.staged_output, md.as_bytes())?;
            }
            "html" => {
                let html = office_open_xml::plain_text_to_html(title, &text);
                fs::write(req.staged_output, html.as_bytes())?;
            }
            "docx" => {
                office_open_xml::write_docx_from_plain_text(title, &text, req.staged_output)?;
            }
            other => {
                return Err(EngineError::Unsupported(format!(
                    "Unsupported PDF target format: .{other}"
                )))
            }
        }

        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

pub fn render_pdf_to_images(
    pdf_path: &Path,
    target_ext: &str,
    staged_dir: &Path,
    dpi: u16,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<PathBuf>, EngineError> {
    let to = FormatRegistry::canonical_extension(target_ext);
    let render_dir = staged_dir.join(format!("pdf-pages-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&render_dir)?;

    let native_fmt = match to.as_str() {
        "png" | "jpg" | "heic" | "tiff" => to.to_ascii_uppercase(),
        _ => "PNG".to_string(),
    };
    let rendered = bridge::convert_pdf_render(pdf_path, &render_dir, &native_fmt, dpi, Some(cancel))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    if matches!(to.as_str(), "png" | "jpg" | "heic" | "tiff") {
        return Ok(rendered);
    }

    let img_fmt = match to.as_str() {
        "webp" => ImageFormat::WebP,
        "bmp" => ImageFormat::Bmp,
        "gif" => ImageFormat::Gif,
        other => {
            return Err(EngineError::Unsupported(format!(
                "Unsupported PDF page image format: .{other}"
            )))
        }
    };

    let mut out_pages = Vec::with_capacity(rendered.len());
    for (idx, png) in rendered.iter().enumerate() {
        let decoded = image::open(png).map_err(|e| {
            EngineError::ConversionFailed(format!("Failed to decode rendered PDF page: {e}"))
        })?;
        let final_img = if img_fmt == ImageFormat::Bmp {
            DynamicImage::ImageRgb8(crate::engines::image::flatten_on_white(&decoded))
        } else {
            decoded
        };
        let out_page = staged_dir.join(format!("page-{:03}.{to}", idx + 1));
        final_img.save_with_format(&out_page, img_fmt).map_err(|e| {
            EngineError::ConversionFailed(format!("Failed to encode PDF page .{to}: {e}"))
        })?;
        out_pages.push(out_page);
    }
    let _ = fs::remove_dir_all(&render_dir);
    Ok(out_pages)
}

pub fn convert_to_pdfa(
    source: &Path,
    output: &Path,
    staged_dir: &Path,
    settings: &FlipSettings,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let gs_bin = crate::engines::external_cli::resolve_tool("gs", settings.ghostscript_path.as_deref());
    let bridge_bin = bridge::resolve_bridge_binary().ok();

    if let (Some(gs), Some(br)) = (gs_bin, bridge_bin) {
        let gs_work = staged_dir.join(format!("pdfa-gs-{}", Uuid::new_v4().simple()));
        let tools = pdfa::PdfaTools {
            ghostscript: &gs,
            bridge: &br,
        };
        match pdfa::convert(source, output, &tools, &gs_work, cancel) {
            Ok(_) => {
                let _ = fs::remove_dir_all(&gs_work);
                return Ok(());
            }
            Err(EngineError::Cancelled) => {
                let _ = fs::remove_dir_all(&gs_work);
                return Err(EngineError::Cancelled);
            }
            Err(_) => {
                let _ = fs::remove_dir_all(&gs_work);
                // Fall back to classic incremental PDF/A-2b ICC + XMP appender
            }
        }
    }

    append_pdfa2b_incremental(source, output, staged_dir, cancel)
}

/// Port of `FLIP-main` `PdfEngine.ConvertToPdfA` classic incremental PDF/A-2b writer:
/// normalizes via PDFKit if needed to ensure a standard xref trailer, then appends
/// sRGB ICC OutputIntent, PDF/A-2b XMP packet, Document ID, and incremental xref/trailer.
pub fn append_pdfa2b_incremental(
    source: &Path,
    output: &Path,
    staged_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let raw_source = fs::read(source)?;
    let (base_bytes, root_num, root_gen, next_obj, prev_offset) =
        if let Ok(parsed) = parse_classic_pdf_trailer(&raw_source) {
            (raw_source, parsed.0, parsed.1, parsed.2, parsed.3)
        } else {
            let norm_pdf = staged_dir.join(format!("pdfa-norm-{}.pdf", Uuid::new_v4().simple()));
            bridge::pdf_printable(source, &norm_pdf, Some(cancel))
                .map_err(|e| EngineError::ConversionFailed(format!("Cannot normalize PDF for PDF/A-2b: {e}")))?;
            let norm_bytes = fs::read(&norm_pdf)?;
            let _ = fs::remove_file(&norm_pdf);
            let parsed = parse_classic_pdf_trailer(&norm_bytes).map_err(|msg| {
                EngineError::ConversionFailed(format!(
                    "PDF uses an unsupported structure and Ghostscript was not found: {msg}"
                ))
            })?;
            (norm_bytes, parsed.0, parsed.1, parsed.2, parsed.3)
        };

    let icc_bytes = load_system_srgb_icc()?;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&icc_bytes)?;
    let icc_compressed = enc.finish()?;

    let root_dict = extract_object_dict(&base_bytes, root_num, root_gen).unwrap_or_default();
    let updated_root_dict = rebuild_catalog_with_pdfa(
        &root_dict,
        next_obj + 1,
        next_obj + 2,
    );

    let xmp = build_pdfa2b_xmp_packet();
    let xmp_bytes = xmp.as_bytes();

    let icc_id = next_obj;
    let oi_id = next_obj + 1;
    let xmp_id = next_obj + 2;
    let new_size = next_obj + 3;

    let mut out = base_bytes;
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }

    let off_icc = out.len();
    writeln_bytes(
        &mut out,
        &format!(
            "{icc_id} 0 obj\n<< /N 3 /Length {} /Filter /FlateDecode >>\nstream\n",
            icc_compressed.len()
        ),
    );
    out.extend_from_slice(&icc_compressed);
    writeln_bytes(&mut out, "\nendstream\nendobj\n");

    let off_oi = out.len();
    writeln_bytes(
        &mut out,
        &format!(
            "{oi_id} 0 obj\n<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (sRGB) /RegistryName (http://www.color.org) /Info (sRGB IEC61966-2.1) /DestOutputProfile {icc_id} 0 R >>\nendobj\n"
        ),
    );

    let off_xmp = out.len();
    writeln_bytes(
        &mut out,
        &format!(
            "{xmp_id} 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
            xmp_bytes.len()
        ),
    );
    out.extend_from_slice(xmp_bytes);
    writeln_bytes(&mut out, "\nendstream\nendobj\n");

    let off_root = out.len();
    writeln_bytes(
        &mut out,
        &format!("{root_num} {root_gen} obj\n{updated_root_dict}\nendobj\n"),
    );

    let xref_offset = out.len();
    writeln_bytes(&mut out, "xref\n");
    writeln_bytes(&mut out, &format!("{root_num} 1\n"));
    writeln_bytes(&mut out, &format!("{off_root:010} {root_gen:05} n \n"));
    writeln_bytes(&mut out, &format!("{icc_id} 3\n"));
    writeln_bytes(&mut out, &format!("{off_icc:010} 00000 n \n"));
    writeln_bytes(&mut out, &format!("{off_oi:010} 00000 n \n"));
    writeln_bytes(&mut out, &format!("{off_xmp:010} 00000 n \n"));

    let doc_id = Uuid::new_v4().simple().to_string();
    writeln_bytes(
        &mut out,
        &format!(
            "trailer\n<< /Size {new_size} /Root {root_num} {root_gen} R /Prev {prev_offset} /ID [<{doc_id}><{doc_id}>] >>\nstartxref\n{xref_offset}\n%%EOF\n"
        ),
    );

    fs::write(output, &out)?;
    Ok(())
}

fn writeln_bytes(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
}

fn load_system_srgb_icc() -> Result<Vec<u8>, EngineError> {
    for candidate in [
        "/System/Library/ColorSync/Profiles/sRGB Profile.icc",
        "/Library/ColorSync/Profiles/sRGB Profile.icc",
    ] {
        let p = Path::new(candidate);
        if p.is_file() {
            return Ok(fs::read(p)?);
        }
    }
    Err(EngineError::ConversionFailed(
        "macOS sRGB ColorSync profile not found".to_string(),
    ))
}

fn parse_classic_pdf_trailer(bytes: &[u8]) -> Result<(u32, u32, u32, usize), String> {
    let tail_start = bytes.len().saturating_sub(4096);
    let tail = String::from_utf8_lossy(&bytes[tail_start..]);
    let startxref_re = Regex::new(r"startxref\s+(\d+)").unwrap();
    let caps = startxref_re
        .captures_iter(&tail)
        .last()
        .ok_or_else(|| "Missing startxref".to_string())?;
    let prev_offset: usize = caps[1]
        .parse()
        .map_err(|_| "Invalid startxref offset".to_string())?;

    let trailer_idx = tail
        .rfind("trailer")
        .ok_or_else(|| "PDF uses compressed XRef stream without classic trailer".to_string())?;
    let trailer_slice = &tail[trailer_idx..];
    let size_re = Regex::new(r"/Size\s+(\d+)").unwrap();
    let root_re = Regex::new(r"/Root\s+(\d+)\s+(\d+)\s+R").unwrap();
    let size: u32 = size_re
        .captures(trailer_slice)
        .and_then(|c| c[1].parse().ok())
        .ok_or_else(|| "Missing /Size in PDF trailer".to_string())?;
    let root_caps = root_re
        .captures(trailer_slice)
        .ok_or_else(|| "Missing /Root in PDF trailer".to_string())?;
    let root_num: u32 = root_caps[1]
        .parse()
        .map_err(|_| "Invalid /Root object number".to_string())?;
    let root_gen: u32 = root_caps[2]
        .parse()
        .map_err(|_| "Invalid /Root generation".to_string())?;

    Ok((root_num, root_gen, size, prev_offset))
}

fn extract_object_dict(bytes: &[u8], obj_num: u32, obj_gen: u32) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let marker = format!("{obj_num} {obj_gen} obj");
    let pos = text.rfind(&marker)?;
    let rest = &text[pos + marker.len()..];
    let end = rest.find("endobj")?;
    let body = rest[..end].trim();
    if body.starts_with("<<") && body.ends_with(">>") {
        Some(body.to_string())
    } else {
        None
    }
}

fn rebuild_catalog_with_pdfa(existing_dict: &str, oi_id: u32, xmp_id: u32) -> String {
    if existing_dict.is_empty() {
        return format!(
            "<< /Type /Catalog /OutputIntents [{oi_id} 0 R] /Metadata {xmp_id} 0 R >>"
        );
    }
    let inner = existing_dict
        .trim()
        .strip_prefix("<<")
        .and_then(|s| s.strip_suffix(">>"))
        .unwrap_or(existing_dict);
    let strip_meta = Regex::new(r"/Metadata\s+\d+\s+\d+\s+R").unwrap();
    let cleaned = strip_meta.replace_all(inner, "");
    let strip_oi = Regex::new(r"/OutputIntents\s*\[[^\]]*\]").unwrap();
    let cleaned = strip_oi.replace_all(&cleaned, "");
    format!(
        "<< {} /OutputIntents [{oi_id} 0 R] /Metadata {xmp_id} 0 R >>",
        cleaned.trim()
    )
}

fn build_pdfa2b_xmp_packet() -> String {
    r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
   <pdfaid:part>2</pdfaid:part>
   <pdfaid:conformance>B</pdfaid:conformance>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
   <dc:format>application/pdf</dc:format>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/">
   <xmp:CreatorTool>FLIP</xmp:CreatorTool>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        .to_string()
}

pub fn merge_pdfs(
    pdfs: &[PathBuf],
    output_pdf: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    if pdfs.len() < 2 {
        return Err(EngineError::Unsupported(
            "Select at least 2 PDF files to merge.".to_string(),
        ));
    }
    bridge::convert_pdf_merge(output_pdf, pdfs, Some(cancel))
        .map(|_| ())
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn incremental_pdfa2b_adds_output_intent_and_xmp() {
        let dir = tempdir().unwrap();
        let src_pdf = dir.path().join("minimal.pdf");
        let minimal = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n190\n%%EOF\n";
        fs::write(&src_pdf, minimal).unwrap();

        let out_pdf = dir.path().join("minimal-pdfa.pdf");
        let cancel = Arc::new(AtomicBool::new(false));
        append_pdfa2b_incremental(&src_pdf, &out_pdf, dir.path(), &cancel).unwrap();

        let out_bytes = fs::read(&out_pdf).unwrap();
        let out_text = String::from_utf8_lossy(&out_bytes);
        assert!(out_text.contains("/GTS_PDFA1"));
        assert!(out_text.contains("<pdfaid:part>2</pdfaid:part>"));
        assert!(out_text.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
    }
}
