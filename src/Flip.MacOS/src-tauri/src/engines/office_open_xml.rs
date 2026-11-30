use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::policy::sanitize_markup_for_offline_render;
use crate::core::text_files::{decode_ansi_byte, read_file_lossless};
use crate::engines::{bridge, ebook_markup, external_cli, pdf};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use base64::Engine as _;
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub struct OfficeOpenXmlEngine;

const INPUTS: &[&str] = &[
    "txt", "md", "html", "docx", "odt", "rtf", "pptx", "eml", "vcf", "epub", "fb2", "rst",
    "pages", "key",
];
const OUTPUTS: &[&str] = &[
    "txt", "md", "html", "docx", "odt", "rtf", "epub", "fb2", "rst", "pdf", "png", "jpg", "webp",
    "heic",
];

pub fn plain_text_to_html(title: &str, text: &str) -> String {
    ebook_markup::plain_text_to_html(title, text)
}

impl ConversionEngine for OfficeOpenXmlEngine {
    fn name(&self) -> &'static str {
        "OfficeOpenXmlEngine"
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
        if from == to || !INPUTS.contains(&from.as_str()) || !OUTPUTS.contains(&to.as_str()) {
            return false;
        }
        if matches!(from.as_str(), "pptx" | "eml" | "vcf") {
            return matches!(to.as_str(), "txt" | "md" | "html" | "pdf" | "docx" | "odt" | "rtf");
        }
        if matches!(from.as_str(), "pages" | "key") {
            return matches!(to.as_str(), "pdf" | "docx" | "pptx" | "txt" | "html" | "epub");
        }
        true
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let from = FormatRegistry::canonical_extension(&req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);
        let pandoc_bin = external_cli::resolve_tool("pandoc", req.settings.pandoc_path.as_deref());

        let title = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Document");

        // 1) Apple iWork Pages / Keynote via AppleScript bridge
        if matches!(from.as_str(), "pages" | "key")
            && matches!(to.as_str(), "pdf" | "docx" | "pptx" | "txt" | "html" | "epub")
        {
            bridge::convert_doc(
                req.source_path,
                &to.to_ascii_uppercase(),
                req.staged_output,
                "a4",
                Some(req.cancel),
            )
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        // 2) Render document to page images via intermediate PDF
        if matches!(to.as_str(), "png" | "jpg" | "webp" | "heic") {
            let inter_pdf = req
                .staged_dir
                .join(format!("doc-render-{}.pdf", Uuid::new_v4().simple()));
            let pdf_req = ConversionRequest {
                source_path: req.source_path,
                source_ext: from.clone(),
                target_ext: "pdf".into(),
                staged_output: &inter_pdf,
                staged_dir: req.staged_dir,
                settings: req.settings,
                cancel: req.cancel,
                is_intermediate_hop: true,
            };
            self.convert(&pdf_req)?;
            let pages = pdf::render_pdf_to_images(
                &inter_pdf,
                &to,
                req.staged_dir,
                req.settings.pdf_dpi.clamp(72, 600) as u16,
                req.cancel,
            )?;
            let _ = fs::remove_file(&inter_pdf);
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

        // 3) PPTX / EML / VCF extractors -> intermediate HTML or TXT/MD
        if matches!(from.as_str(), "pptx" | "eml" | "vcf") {
            let (doc_title, html_content, plain_txt, md_text) = match from.as_str() {
                "pptx" => extract_pptx(req.source_path)?,
                "eml" => extract_eml(req.source_path)?,
                "vcf" => extract_vcf(req.source_path)?,
                _ => unreachable!(),
            };
            match to.as_str() {
                "txt" => {
                    fs::write(req.staged_output, plain_txt.as_bytes())?;
                    return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                }
                "md" => {
                    fs::write(req.staged_output, md_text.as_bytes())?;
                    return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                }
                "html" => {
                    fs::write(req.staged_output, html_content.as_bytes())?;
                    return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                }
                _ => {
                    let mid_html = req.staged_dir.join(format!("{}-{}.html", from, Uuid::new_v4().simple()));
                    fs::write(&mid_html, html_content.as_bytes())?;
                    if to == "docx" {
                        write_docx_from_plain_text(&doc_title, &plain_txt, req.staged_output)?;
                        let _ = fs::remove_file(&mid_html);
                        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                    }
                    let res = bridge::convert_doc(
                        &mid_html,
                        &to.to_ascii_uppercase(),
                        req.staged_output,
                        "a4",
                        Some(req.cancel),
                    );
                    let _ = fs::remove_file(&mid_html);
                    res.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                    return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                }
            }
        }

        // 4) Markdown source (strip optional YAML front-matter and compile via pulldown-cmark)
        let prepared_input: PathBuf;
        let prepared_ext: String;
        let mut temp_prepared: Option<PathBuf> = None;

        if from == "md" {
            let md_raw = read_file_lossless(req.source_path)?;
            let md_clean = strip_markdown_front_matter(&md_raw);
            let html_str = ebook_markup::markdown_to_html(title, &md_clean);
            if to == "html" {
                fs::write(req.staged_output, html_str.as_bytes())?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
            }
            if to == "epub" {
                ebook_markup::write_epub_from_html(title, &html_str, req.staged_output)?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
            }
            if to == "txt" {
                let txt = ebook_markup::html_to_plain_text(&html_str);
                fs::write(req.staged_output, txt.as_bytes())?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
            }
            if matches!(to.as_str(), "fb2" | "rst") {
                if let Some(ref pd) = pandoc_bin {
                    if ebook_markup::convert_via_pandoc(
                        req.source_path,
                        "markdown",
                        &to.to_ascii_uppercase(),
                        req.staged_output,
                        req.staged_dir,
                        Some(pd.as_path()),
                        req.cancel,
                    )
                    .is_ok()
                    {
                        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
                    }
                }
                ebook_markup::write_native_fb2_or_rst(
                    title,
                    &html_str,
                    &to.to_ascii_uppercase(),
                    req.staged_output,
                )?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), self.name()));
            }
            let tmp_html = req.staged_dir.join(format!("md-{}.html", Uuid::new_v4().simple()));
            fs::write(&tmp_html, html_str.as_bytes())?;
            prepared_input = tmp_html.clone();
            prepared_ext = "html".to_string();
            temp_prepared = Some(tmp_html);
        } else if from == "html" {
            // Sanitize untrusted HTML before offline headless rendering/conversion
            let raw_html = ebook_markup::read_html_file_safe(
                req.source_path,
                ebook_markup::MAX_HTML_READ_BYTES,
            )?;
            let safe_html = sanitize_markup_for_offline_render(&raw_html);
            let tmp_html = req.staged_dir.join(format!("safe-{}.html", Uuid::new_v4().simple()));
            fs::write(&tmp_html, safe_html.as_bytes())?;
            prepared_input = tmp_html.clone();
            prepared_ext = "html".to_string();
            temp_prepared = Some(tmp_html);
        } else {
            prepared_input = req.source_path.to_path_buf();
            prepared_ext = from.clone();
        }

        let res = convert_prepared(
            req,
            &prepared_input,
            &prepared_ext,
            &to,
            title,
            pandoc_bin.as_deref(),
            self.name(),
        );
        if let Some(tmp) = temp_prepared {
            let _ = fs::remove_file(tmp);
        }
        res
    }
}

fn convert_prepared(
    req: &ConversionRequest<'_>,
    prepared_input: &Path,
    prepared_ext: &str,
    to: &str,
    title: &str,
    pandoc_bin: Option<&Path>,
    engine_name: &str,
) -> Result<ConversionOutcome, EngineError> {
    let to_upper = to.to_ascii_uppercase();

    // EPUB 3 input
    if prepared_ext == "epub" {
        let (book_title, combined_html) = ebook_markup::read_epub_to_html(prepared_input)?;
        match to {
            "html" => {
                fs::write(req.staged_output, combined_html.as_bytes())?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
            "md" => {
                fs::write(req.staged_output, ebook_markup::html_to_markdown(&combined_html).as_bytes())?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
            "txt" => {
                fs::write(req.staged_output, ebook_markup::html_to_plain_text(&combined_html).as_bytes())?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
            "fb2" | "rst" => {
                let html_mid = req.staged_dir.join(format!("epub-{}.html", Uuid::new_v4().simple()));
                fs::write(&html_mid, combined_html.as_bytes())?;
                if pandoc_bin.is_some()
                    && ebook_markup::convert_via_pandoc(
                        &html_mid,
                        "html",
                        &to_upper,
                        req.staged_output,
                        req.staged_dir,
                        pandoc_bin,
                        req.cancel,
                    )
                    .is_ok()
                {
                    let _ = fs::remove_file(&html_mid);
                    return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
                }
                let _ = fs::remove_file(&html_mid);
                ebook_markup::write_native_fb2_or_rst(&book_title, &combined_html, &to_upper, req.staged_output)?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
            _ => {
                let html_mid = req.staged_dir.join(format!("epub-{}.html", Uuid::new_v4().simple()));
                fs::write(&html_mid, combined_html.as_bytes())?;
                let res = bridge::convert_doc(&html_mid, &to_upper, req.staged_output, "a4", Some(req.cancel));
                let _ = fs::remove_file(&html_mid);
                res.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
        }
    }

    // Target EPUB 3
    if to == "epub" {
        let mut epub_title = title.to_string();
        let html_for_epub = if prepared_ext == "txt" {
            let txt = read_file_lossless(prepared_input)?;
            ebook_markup::plain_text_to_html(title, &txt)
        } else if prepared_ext == "html" {
            ebook_markup::read_html_file_safe(prepared_input, ebook_markup::MAX_HTML_READ_BYTES)?
        } else if matches!(prepared_ext, "fb2" | "rst") {
            let (t, html) = if prepared_ext == "fb2" {
                ebook_markup::read_fb2_to_html(prepared_input)?
            } else {
                ebook_markup::read_rst_to_html(prepared_input)?
            };
            epub_title = t;
            html
        } else {
            let html_mid = req.staged_dir.join(format!("to-epub-{}.html", Uuid::new_v4().simple()));
            bridge::convert_doc(prepared_input, "HTML", &html_mid, "a4", Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let loaded = ebook_markup::read_html_file_safe(&html_mid, ebook_markup::MAX_HTML_READ_BYTES)?;
            let _ = fs::remove_file(&html_mid);
            loaded
        };
        ebook_markup::write_epub_from_html(&epub_title, &html_for_epub, req.staged_output)?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // FB2 / RST source or target
    if matches!(prepared_ext, "fb2" | "rst") || matches!(to, "fb2" | "rst") {
        if pandoc_bin.is_some() {
            let from_pd = match prepared_ext {
                "html" => "html",
                "txt" => "plain",
                other => other,
            };
            if ebook_markup::convert_via_pandoc(
                prepared_input,
                from_pd,
                &to_upper,
                req.staged_output,
                req.staged_dir,
                pandoc_bin,
                req.cancel,
            )
            .is_ok()
            {
                return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
            }
        }

        if matches!(prepared_ext, "fb2" | "rst") {
            let (doc_title, html_content) = if prepared_ext == "fb2" {
                ebook_markup::read_fb2_to_html(prepared_input)?
            } else {
                ebook_markup::read_rst_to_html(prepared_input)?
            };
            match to {
                "html" => fs::write(req.staged_output, html_content.as_bytes())?,
                "md" => fs::write(req.staged_output, ebook_markup::html_to_markdown(&html_content).as_bytes())?,
                "txt" => fs::write(req.staged_output, ebook_markup::html_to_plain_text(&html_content).as_bytes())?,
                "rst" => fs::write(req.staged_output, ebook_markup::html_to_rst(&html_content).as_bytes())?,
                "fb2" => fs::write(req.staged_output, ebook_markup::write_fb2_from_html(&doc_title, &html_content).as_bytes())?,
                _ => {
                    let html_mid = req.staged_dir.join(format!("native-mid-{}.html", Uuid::new_v4().simple()));
                    fs::write(&html_mid, html_content.as_bytes())?;
                    let res = bridge::convert_doc(&html_mid, &to_upper, req.staged_output, "a4", Some(req.cancel));
                    let _ = fs::remove_file(&html_mid);
                    res.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                }
            }
            return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
        }

        let html_for_target = if prepared_ext == "txt" {
            let txt_raw = ebook_markup::read_text_bounded_with_utf16(
                prepared_input,
                ebook_markup::MAX_TEXT_READ_BYTES,
                "TXT",
            )?;
            ebook_markup::plain_text_to_html(title, &txt_raw)
        } else if prepared_ext == "html" {
            ebook_markup::read_html_file_safe(prepared_input, ebook_markup::MAX_HTML_READ_BYTES)?
        } else {
            let html_mid = req.staged_dir.join(format!("doc-to-ebook-{}.html", Uuid::new_v4().simple()));
            bridge::convert_doc(prepared_input, "HTML", &html_mid, "a4", Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let loaded = ebook_markup::read_html_file_safe(&html_mid, ebook_markup::MAX_HTML_READ_BYTES)?;
            let _ = fs::remove_file(&html_mid);
            loaded
        };
        ebook_markup::write_native_fb2_or_rst(title, &html_for_target, &to_upper, req.staged_output)?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // Target Markdown
    if to == "md" {
        if prepared_ext == "txt" {
            let raw = read_file_lossless(prepared_input)?;
            fs::write(req.staged_output, raw.as_bytes())?;
            return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
        }
        let html_str = if prepared_ext == "html" {
            ebook_markup::read_html_file_safe(prepared_input, ebook_markup::MAX_HTML_READ_BYTES)?
        } else {
            let tmp_html = req.staged_dir.join(format!("to-md-{}.html", Uuid::new_v4().simple()));
            bridge::convert_doc(prepared_input, "HTML", &tmp_html, "a4", Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let s = ebook_markup::read_html_file_safe(&tmp_html, ebook_markup::MAX_HTML_READ_BYTES)?;
            let _ = fs::remove_file(&tmp_html);
            s
        };
        let md = ebook_markup::html_to_markdown_with_fallback(&html_str, title);
        fs::write(req.staged_output, md.as_bytes())?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // Plain text -> HTML
    if prepared_ext == "txt" && to == "html" {
        let txt = read_file_lossless(prepared_input)?;
        fs::write(req.staged_output, ebook_markup::plain_text_to_html(title, &txt).as_bytes())?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // Plain text -> DOCX pure-Rust fallback (if preferred/fast) or bridge
    if prepared_ext == "txt" && to == "docx" {
        let txt = read_file_lossless(prepared_input)?;
        write_docx_from_plain_text(title, &txt, req.staged_output)?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // RTF -> TXT pure-Rust Windows-1252 fallback if bridge yields empty/error
    if prepared_ext == "rtf" && to == "txt" {
        if bridge::convert_doc(prepared_input, "TXT", req.staged_output, "a4", Some(req.cancel)).is_ok()
            && fs::read_to_string(req.staged_output).is_ok_and(|s| !s.trim().is_empty())
        {
            return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
        }
        let rtf_raw = read_file_lossless(prepared_input)?;
        let txt = rtf_to_plain_text(&rtf_raw);
        fs::write(req.staged_output, txt.as_bytes())?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // HTML -> TXT with native HTML parser fallback
    if prepared_ext == "html" && to == "txt" {
        if bridge::convert_doc(prepared_input, "TXT", req.staged_output, "a4", Some(req.cancel)).is_ok()
            && fs::read_to_string(req.staged_output).is_ok_and(|s| !s.trim().is_empty())
        {
            return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
        }
        let html_raw = ebook_markup::read_html_file_safe(prepared_input, ebook_markup::MAX_HTML_READ_BYTES)?;
        let txt = ebook_markup::html_to_plain_text_with_fallback(&html_raw, title);
        fs::write(req.staged_output, txt.as_bytes())?;
        return Ok(ConversionOutcome::single(req.staged_output.to_path_buf(), engine_name));
    }

    // Standard Apple TextKit / WebKit bridge (DOCX, ODT, RTF, HTML, TXT <-> PDF, DOCX, ODT, RTF, HTML, TXT)
    bridge::convert_doc(
        prepared_input,
        &to_upper,
        req.staged_output,
        "a4",
        Some(req.cancel),
    )
    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(ConversionOutcome::single(
        req.staged_output.to_path_buf(),
        engine_name,
    ))
}

fn strip_markdown_front_matter(raw: &str) -> String {
    let norm = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    if lines.len() >= 3 && lines[0].trim_end() == "---" {
        if let Some(end_idx) = lines[1..]
            .iter()
            .position(|l| matches!(l.trim_end(), "---" | "..."))
            .map(|i| i + 1)
        {
            let key_re = Regex::new(r"^[A-Za-z0-9_. -]+:").unwrap();
            let valid_yaml = lines[1..end_idx].iter().all(|l| {
                l.is_empty()
                    || l.starts_with(char::is_whitespace)
                    || l.starts_with('-')
                    || l.starts_with('#')
                    || key_re.is_match(l)
            });
            if valid_yaml {
                return lines[end_idx + 1..].join("\n");
            }
        }
    }
    norm
}

pub fn rtf_to_plain_text(rtf: &str) -> String {
    let cp_re = Regex::new(r"\\ansicpg(\d+)").unwrap();
    let code_page: u16 = cp_re
        .captures(rtf)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(1252);

    let dest_re = Regex::new(r"\{\\\*\\[^{}]*(?:\{[^{}]*\}[^{}]*)*\}").unwrap();
    let hdr_re = Regex::new(r"\{\\(?:fonttbl|colortbl|stylesheet|info|pict)\b[^{}]*(?:\{[^{}]*\}[^{}]*)*\}").unwrap();
    let mut text = dest_re.replace_all(rtf, "").into_owned();
    text = hdr_re.replace_all(&text, "").into_owned();

    let par_re = Regex::new(r"\\(?:par|line|row|page)\b\s?").unwrap();
    text = par_re.replace_all(&text, "\n").into_owned();
    let tab_re = Regex::new(r"\\(?:tab|cell)\b\s?").unwrap();
    text = tab_re.replace_all(&text, "\t").into_owned();

    let uni_re = Regex::new(r"\\u(-?\d+)(?:\s?\\'[0-9a-fA-F]{2}|\s?\??)").unwrap();
    text = uni_re
        .replace_all(&text, |caps: &regex::Captures<'_>| {
            let mut code: i32 = caps[1].parse().unwrap_or(0);
            if code < 0 {
                code += 65536;
            }
            char::from_u32(code.clamp(0, 0x10FFFF) as u32)
                .map(|c| c.to_string())
                .unwrap_or_default()
        })
        .into_owned();

    let hex_re = Regex::new(r"\\'([0-9a-fA-F]{2})").unwrap();
    text = hex_re
        .replace_all(&text, |caps: &regex::Captures<'_>| {
            let b = u8::from_str_radix(&caps[1], 16).unwrap_or(b' ');
            decode_ansi_byte(b, code_page)
        })
        .into_owned();

    let esc_re = Regex::new(r"\\([\\{}])").unwrap();
    text = esc_re.replace_all(&text, "$1").into_owned();
    let ctrl_re = Regex::new(r"\\[a-zA-Z]+-?\d*\s?").unwrap();
    text = ctrl_re.replace_all(&text, "").into_owned();
    text.replace(['{', '}'], "").trim().to_string()
}

pub fn write_docx_from_plain_text(
    _title: &str,
    text: &str,
    output: &Path,
) -> Result<(), EngineError> {
    let mut paragraphs_xml = String::new();
    for line in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let escaped = ebook_markup::xml_escape(line);
        paragraphs_xml.push_str("<w:p><w:r><w:t xml:space=\"preserve\">");
        paragraphs_xml.push_str(&escaped);
        paragraphs_xml.push_str("</w:t></w:r></w:p>\n");
    }

    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
        <w:body>\n{paragraphs_xml}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/></w:sectPr></w:body></w:document>"
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-officedocument.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let file = File::create(output)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in [
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ] {
        zip.start_file(name, opts)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        zip.write_all(content)?;
    }
    zip.finish()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(())
}

fn extract_pptx(path: &Path) -> Result<(String, String, String, String), EngineError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid PPTX: {e}")))?;

    let slide_re = Regex::new(r"(?i)^ppt/slides/slide(\d+)\.xml$").unwrap();
    let mut slide_entries: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            if let Some(caps) = slide_re.captures(&name) {
                if let Ok(num) = caps[1].parse::<usize>() {
                    slide_entries.push((num, name));
                }
            }
        }
    }
    slide_entries.sort_by_key(|(num, _)| *num);
    if slide_entries.is_empty() {
        return Err(EngineError::ConversionFailed("PPTX contains no slides".into()));
    }

    let mut txt = String::new();
    let mut md = String::new();
    let mut html_body = String::new();

    for (slide_num, entry_name) in slide_entries {
        let mut entry = archive
            .by_name(&entry_name)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        let mut xml = String::new();
        entry.read_to_string(&mut xml)?;

        let mut reader = Reader::from_str(&xml);
        let mut buf = Vec::new();
        let mut in_t = false;
        let mut pieces = Vec::new();
        let mut cur = String::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) if e.local_name().as_ref() == b"t" => {
                    in_t = true;
                    cur.clear();
                }
                Ok(Event::Text(t)) if in_t => {
                    if let Ok(s) = t.unescape() {
                        cur.push_str(&s);
                    }
                }
                Ok(Event::End(e)) if e.local_name().as_ref() == b"t" => {
                    in_t = false;
                    if !cur.trim().is_empty() {
                        pieces.push(cur.trim().to_string());
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
        let slide_text = pieces.join(" ");
        txt.push_str(&format!("--- Slide {slide_num} ---\n{slide_text}\n\n"));
        md.push_str(&format!("## Slide {slide_num}\n\n{slide_text}\n\n"));
        html_body.push_str(&format!(
            "<section><h2>Slide {slide_num}</h2><p>{}</p></section>\n",
            ebook_markup::html_escape(&slide_text)
        ));
    }

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Presentation")
        .to_string();
    let html = wrap_simple_html(&title, &html_body);
    Ok((title, html, txt, md))
}

fn extract_eml(path: &Path) -> Result<(String, String, String, String), EngineError> {
    let raw = read_file_lossless(path)?;
    let norm = raw.replace("\r\n", "\n");
    let (headers_raw, body_raw) = norm.split_once("\n\n").unwrap_or((&norm, ""));

    let mut subject = String::from("(No Subject)");
    let mut from = String::new();
    let mut to = String::new();
    let mut date = String::new();
    let mut encoding = String::new();

    for line in headers_raw.lines() {
        let low = line.to_ascii_lowercase();
        if let Some(rest) = low.strip_prefix("subject:").map(|_| line[8..].trim()) {
            subject = rest.to_string();
        } else if let Some(rest) = low.strip_prefix("from:").map(|_| line[5..].trim()) {
            from = rest.to_string();
        } else if let Some(rest) = low.strip_prefix("to:").map(|_| line[3..].trim()) {
            to = rest.to_string();
        } else if let Some(rest) = low.strip_prefix("date:").map(|_| line[5..].trim()) {
            date = rest.to_string();
        } else if let Some(rest) = low.strip_prefix("content-transfer-encoding:").map(|_| line[26..].trim()) {
            encoding = rest.to_ascii_lowercase();
        }
    }

    let decoded_body = if encoding == "base64" {
        let compact: String = body_raw.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD
            .decode(compact.as_bytes())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_else(|| body_raw.to_string())
    } else if encoding == "quoted-printable" {
        decode_quoted_printable(body_raw)
    } else {
        body_raw.to_string()
    };

    let clean_body = if decoded_body.to_ascii_lowercase().contains("<html") {
        ebook_markup::html_to_plain_text(&decoded_body)
    } else {
        decoded_body.trim().to_string()
    };

    let txt = format!("Subject: {subject}\nFrom: {from}\nTo: {to}\nDate: {date}\n\n{clean_body}\n");
    let md = format!(
        "# {}\n\n- **From:** {}\n- **To:** {}\n- **Date:** {}\n\n{}\n",
        subject, from, to, date, clean_body
    );
    let html_body = format!(
        "<h1>{}</h1><div style=\"margin-bottom:14pt;color:#444;font-size:10pt;\">\
        <div><strong>From:</strong> {}</div><div><strong>To:</strong> {}</div><div><strong>Date:</strong> {}</div></div>\
        <pre style=\"white-space:pre-wrap;font-family:inherit;\">{}</pre>",
        ebook_markup::html_escape(&subject),
        ebook_markup::html_escape(&from),
        ebook_markup::html_escape(&to),
        ebook_markup::html_escape(&date),
        ebook_markup::html_escape(&clean_body)
    );
    let html = wrap_simple_html(&subject, &html_body);
    Ok((subject, html, txt, md))
}

fn decode_quoted_printable(raw: &str) -> String {
    let no_soft = raw.replace("=\n", "");
    let bytes = no_soft.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_vcf(path: &Path) -> Result<(String, String, String, String), EngineError> {
    let raw = read_file_lossless(path)?;
    let unfolded = raw.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "");
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut display_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Contact")
        .to_string();

    for line in unfolded.replace("\r\n", "\n").lines() {
        let t = line.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("BEGIN:VCARD") || t.eq_ignore_ascii_case("END:VCARD") {
            continue;
        }
        if let Some((k, v)) = t.split_once(':') {
            let key_base = k.split(';').next().unwrap_or(k).to_ascii_uppercase();
            if key_base == "VERSION" {
                continue;
            }
            let val = v.replace(';', " ").trim().to_string();
            if key_base == "FN" && !val.is_empty() {
                display_name = val.clone();
            }
            if !val.is_empty() {
                entries.push((key_base, val));
            }
        }
    }

    let mut txt = format!("{display_name}\n{}\n", "=".repeat(display_name.len().max(4)));
    let mut md = format!("# {display_name}\n\n");
    let mut html_rows = String::new();

    for (k, v) in &entries {
        txt.push_str(&format!("{k}: {v}\n"));
        md.push_str(&format!("- **{k}:** {v}\n"));
        html_rows.push_str(&format!(
            "<tr><th style=\"width:130pt;\">{}</th><td>{}</td></tr>",
            ebook_markup::html_escape(k),
            ebook_markup::html_escape(v)
        ));
    }

    let html = wrap_simple_html(
        &display_name,
        &format!(
            "<h1>{}</h1><table>{html_rows}</table>",
            ebook_markup::html_escape(&display_name)
        ),
    );
    Ok((display_name, html, txt, md))
}

fn wrap_simple_html(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
        <style>@page{{margin:16mm;}}body{{font-family:-apple-system,Helvetica,Arial,sans-serif;font-size:11pt;line-height:1.45;color:#111;}}table{{border-collapse:collapse;width:100%;}}th,td{{border:1px solid #d4d4d8;padding:6pt;text-align:left;}}th{{background:#f4f4f5;}}</style>\
        </head><body>{body}</body></html>",
        ebook_markup::html_escape(title)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[test]
    fn converts_markdown_to_html_docx_epub_fb2_rst() {
        let dir = tempdir().unwrap();
        let md_path = dir.path().join("guide.md");
        fs::write(
            &md_path,
            "---\ntitle: Test\n---\n\n# Hello FLIP\n\nThis is a **test** paragraph.\n",
        )
        .unwrap();

        let engine = OfficeOpenXmlEngine;
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = FlipSettings::default();

        for target in ["html", "txt", "docx", "epub", "fb2", "rst"] {
            let out = dir.path().join(format!("out.{target}"));
            engine
                .convert(&ConversionRequest {
                    source_path: &md_path,
                    source_ext: "md".into(),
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
    }

    #[test]
    fn decodes_rtf_windows1252_and_vcf_contacts() {
        let txt = rtf_to_plain_text(r"{\rtf1\ansi\ansicpg1252 Caff\'e8 \u8364?\par Linea 2}");
        assert!(txt.contains("Caffè €"));
        assert!(txt.contains("Linea 2"));

        let dir = tempdir().unwrap();
        let vcf = dir.path().join("card.vcf");
        fs::write(&vcf, "BEGIN:VCARD\nFN:Mario Rossi\nEMAIL:mario@example.org\nEND:VCARD\n").unwrap();
        let (title, _, plain, _) = extract_vcf(&vcf).unwrap();
        assert_eq!(title, "Mario Rossi");
        assert!(plain.contains("mario@example.org"));
    }
}
