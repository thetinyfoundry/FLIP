use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::text_files::read_file_lossless;
use crate::engines::bridge;
use crate::engines::data_serialization::{extract_tabular_rows, parse_json, parse_scalar, scalar_string};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAX_XLSX_COLUMNS: usize = 16_384;
const MAX_XLSX_ROWS: usize = 1_048_576;
const MAX_CELLS: usize = 2_000_000;

pub struct SpreadsheetEngine;

const INPUTS: &[&str] = &["xlsx", "xlsm", "xltx", "xls", "ods", "numbers", "csv", "tsv", "json"];
const OUTPUTS: &[&str] = &["xlsx", "ods", "csv", "tsv", "json", "html", "md", "txt", "pdf"];

impl ConversionEngine for SpreadsheetEngine {
    fn name(&self) -> &'static str {
        "SpreadsheetEngine"
    }

    fn priority(&self) -> i32 {
        16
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
        if from == to {
            return false;
        }
        // Tabular data <-> spreadsheet only when one side is an actual spreadsheet (`xlsx`/`xlsm`/`xltx`/`xls`/`ods`/`numbers`)
        let is_sheet_in = matches!(from.as_str(), "xlsx" | "xlsm" | "xltx" | "xls" | "ods" | "numbers");
        let is_sheet_out = matches!(to.as_str(), "xlsx" | "ods");
        if is_sheet_in {
            return matches!(to.as_str(), "xlsx" | "ods" | "csv" | "tsv" | "json" | "html" | "md" | "txt" | "pdf");
        }
        if is_sheet_out && matches!(from.as_str(), "csv" | "tsv" | "json") {
            return true;
        }
        false
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let from = FormatRegistry::canonical_extension(&req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);
        let title = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Spreadsheet");

        if from == "numbers" {
            if matches!(to.as_str(), "xlsx" | "csv" | "pdf") {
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
            let tmp_xlsx = req
                .staged_dir
                .join(format!("numbers-{}.xlsx", Uuid::new_v4().simple()));
            bridge::convert_doc(req.source_path, "XLSX", &tmp_xlsx, "a4", Some(req.cancel))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let sheets = read_xlsx_sheets(&tmp_xlsx)?;
            let _ = fs::remove_file(&tmp_xlsx);
            return write_sheets_output(&sheets, title, &to, req.staged_output, req.staged_dir, req.cancel, self.name());
        }

        if matches!(to.as_str(), "xlsx" | "ods") && matches!(from.as_str(), "csv" | "tsv" | "json") {
            let raw = read_file_lossless(req.source_path)?;
            let root = match from.as_str() {
                "json" => parse_json(raw.strip_prefix('\u{FEFF}').unwrap_or(&raw))?,
                "csv" | "tsv" => {
                    let rows = crate::core::text_files::read_table(&raw, &from);
                    rows_to_json_array(&rows)
                }
                _ => unreachable!(),
            };
            let bytes = if to == "ods" {
                build_ods_from_value(&root)?
            } else {
                build_xlsx_from_value(&root)?
            };
            fs::write(req.staged_output, &bytes)?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        let sheets = match from.as_str() {
            "xlsx" | "xlsm" | "xltx" => read_xlsx_sheets(req.source_path)?,
            "ods" => read_ods_sheets(req.source_path)?,
            "xls" => read_xls_sheets(req.source_path)?,
            other => {
                return Err(EngineError::Unsupported(format!(
                    "Unsupported spreadsheet input format: .{other}"
                )))
            }
        };

        write_sheets_output(
            &sheets,
            title,
            &to,
            req.staged_output,
            req.staged_dir,
            req.cancel,
            self.name(),
        )
    }
}

#[derive(Debug, Clone)]
pub struct SheetData {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

fn write_sheets_output(
    sheets: &[SheetData],
    title: &str,
    to: &str,
    staged_output: &Path,
    staged_dir: &Path,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    engine_name: &str,
) -> Result<ConversionOutcome, EngineError> {
    if sheets.is_empty() {
        return Err(EngineError::ConversionFailed(
            "Spreadsheet contains no readable worksheets".to_string(),
        ));
    }
    let first = &sheets[0];

    match to {
        "xlsx" => {
            let val = sheet_rows_to_value(&first.rows);
            let bytes = build_xlsx_from_value(&val)?;
            fs::write(staged_output, &bytes)?;
        }
        "ods" => {
            let bytes = build_ods_from_sheets(sheets)?;
            fs::write(staged_output, &bytes)?;
        }
        "json" => {
            let val = if sheets.len() == 1 {
                sheet_rows_to_value(&first.rows)
            } else {
                let mut map = Map::new();
                for sheet in sheets {
                    map.insert(sheet.name.clone(), sheet_rows_to_value(&sheet.rows));
                }
                Value::Object(map)
            };
            let s = serde_json::to_string_pretty(&val)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            fs::write(staged_output, s.as_bytes())?;
        }
        "csv" | "tsv" => {
            let delim = if to == "tsv" { b'\t' } else { b',' };
            let mut wtr = csv::WriterBuilder::new()
                .delimiter(delim)
                .from_writer(Vec::new());
            for row in &first.rows {
                wtr.write_record(row)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            }
            let bytes = wtr
                .into_inner()
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            fs::write(staged_output, &bytes)?;
        }
        "md" => {
            let md = sheets_to_markdown(sheets, title);
            fs::write(staged_output, md.as_bytes())?;
        }
        "txt" => {
            let txt = sheets_to_text(sheets);
            fs::write(staged_output, txt.as_bytes())?;
        }
        "html" => {
            let html = sheets_to_html(sheets, title);
            fs::write(staged_output, html.as_bytes())?;
        }
        "pdf" => {
            let html = sheets_to_html(sheets, title);
            let tmp_html = staged_dir.join(format!("sheet-{}.html", Uuid::new_v4().simple()));
            fs::write(&tmp_html, html.as_bytes())?;
            let res = bridge::convert_doc(&tmp_html, "PDF", staged_output, "a4", Some(cancel));
            let _ = fs::remove_file(&tmp_html);
            res.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        }
        other => {
            return Err(EngineError::Unsupported(format!(
                "Unsupported spreadsheet output format: .{other}"
            )))
        }
    }

    Ok(ConversionOutcome::single(
        staged_output.to_path_buf(),
        engine_name,
    ))
}

fn rows_to_json_array(rows: &[Vec<String>]) -> Value {
    if rows.is_empty() {
        return Value::Array(Vec::new());
    }
    let headers = crate::core::text_files::unique_headers(rows);
    if rows.len() == 1 {
        let mut obj = Map::new();
        for (i, h) in headers.iter().enumerate() {
            let val = rows[0].get(i).cloned().unwrap_or_default();
            obj.insert(h.clone(), parse_scalar(&val));
        }
        return Value::Array(vec![Value::Object(obj)]);
    }
    let mut out = Vec::new();
    for r in &rows[1..] {
        if r.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mut obj = Map::new();
        for (c, h) in headers.iter().enumerate() {
            let cell = r.get(c).map(String::as_str).unwrap_or("");
            obj.insert(h.clone(), parse_scalar(cell));
        }
        out.push(Value::Object(obj));
    }
    Value::Array(out)
}

fn sheet_rows_to_value(rows: &[Vec<String>]) -> Value {
    rows_to_json_array(rows)
}

fn sheets_to_text(sheets: &[SheetData]) -> String {
    let mut out = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if sheets.len() > 1 {
            out.push_str(&format!("=== {} ===\n", sheet.name));
        }
        for row in &sheet.rows {
            out.push_str(&row.join("\t"));
            out.push('\n');
        }
    }
    out
}

fn md_esc(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn sheets_to_markdown(sheets: &[SheetData], title: &str) -> String {
    let mut out = format!("# {}\n\n", md_esc(title));
    for sheet in sheets {
        if sheets.len() > 1 {
            out.push_str(&format!("## {}\n\n", md_esc(&sheet.name)));
        }
        if sheet.rows.is_empty() {
            continue;
        }
        let width = sheet.rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if width == 0 {
            continue;
        }
        let hdr = &sheet.rows[0];
        let hdr_cells: Vec<String> = (0..width)
            .map(|c| {
                let raw = hdr.get(c).map(String::as_str).unwrap_or("");
                if raw.trim().is_empty() {
                    format!("col_{}", c + 1)
                } else {
                    md_esc(raw)
                }
            })
            .collect();
        out.push_str(&format!("| {} |\n", hdr_cells.join(" | ")));
        let sep: Vec<&str> = (0..width).map(|_| "---").collect();
        out.push_str(&format!("| {} |\n", sep.join(" | ")));
        for row in sheet.rows.iter().skip(1) {
            let cells: Vec<String> = (0..width)
                .map(|c| md_esc(row.get(c).map(String::as_str).unwrap_or("")))
                .collect();
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
        }
        out.push('\n');
    }
    out
}

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn sheets_to_html(sheets: &[SheetData], title: &str) -> String {
    let mut body = String::new();
    for sheet in sheets {
        if sheets.len() > 1 {
            body.push_str(&format!("<h2>{}</h2>\n", html_esc(&sheet.name)));
        }
        if sheet.rows.is_empty() {
            continue;
        }
        let width = sheet.rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if width == 0 {
            continue;
        }
        body.push_str("<table><thead><tr>");
        for c in 0..width {
            let h = sheet.rows[0].get(c).map(String::as_str).unwrap_or("");
            body.push_str(&format!("<th>{}</th>", html_esc(h)));
        }
        body.push_str("</tr></thead><tbody>\n");
        for row in sheet.rows.iter().skip(1) {
            body.push_str("<tr>");
            for c in 0..width {
                let cell = row.get(c).map(String::as_str).unwrap_or("");
                body.push_str(&format!("<td>{}</td>", html_esc(cell)));
            }
            body.push_str("</tr>\n");
        }
        body.push_str("</tbody></table>\n");
    }

    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
        <style>@page{{margin:14mm;size:A4 landscape;}}body{{font-family:-apple-system,Helvetica,Arial,sans-serif;font-size:10pt;color:#111;}}h1{{font-size:15pt;margin:0 0 12pt 0;}}h2{{font-size:12pt;margin:14pt 0 6pt 0;}}table{{border-collapse:collapse;width:100%;margin-bottom:12pt;page-break-inside:auto;}}tr{{page-break-inside:avoid;}}th,td{{border:1px solid #d4d4d8;padding:4pt 6pt;text-align:left;word-break:break-word;}}th{{background:#f4f4f5;font-weight:600;}}</style>\
        </head><body><h1>{}</h1>\n{body}</body></html>",
        html_esc(title),
        html_esc(title)
    )
}

// -----------------------------------------------------------------------------
// XLSX Writer & Multi-Sheet Reader
// -----------------------------------------------------------------------------

fn col_index_to_letters(mut col: usize) -> String {
    let mut letters = Vec::new();
    loop {
        let rem = col % 26;
        letters.push((b'A' + rem as u8) as char);
        if col < 26 {
            break;
        }
        col = (col / 26) - 1;
    }
    letters.into_iter().rev().collect()
}

fn sanitize_xml_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            c == '\t'
                || c == '\n'
                || c == '\r'
                || ('\u{0020}'..='\u{D7FF}').contains(&c)
                || ('\u{E000}'..='\u{FFFD}').contains(&c)
                || c >= '\u{10000}'
        })
        .collect()
}

fn write_xlsx_inline_cell(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    coord: &str,
    raw_text: &str,
) -> Result<(), EngineError> {
    let clean = sanitize_xml_text(raw_text);
    let mut cell = BytesStart::new("c");
    cell.push_attribute(("r", coord));
    cell.push_attribute(("t", "inlineStr"));
    writer
        .write_event(Event::Start(cell))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::Start(BytesStart::new("is")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let mut t_elem = BytesStart::new("t");
    if clean.starts_with(char::is_whitespace) || clean.ends_with(char::is_whitespace) {
        t_elem.push_attribute(("xml:space", "preserve"));
    }
    writer
        .write_event(Event::Start(t_elem))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    if !clean.is_empty() {
        writer
            .write_event(Event::Text(BytesText::new(&clean)))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("t")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("is")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("c")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(())
}

fn write_xlsx_value_cell(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    coord: &str,
    val: &Value,
) -> Result<(), EngineError> {
    match val {
        Value::Null => Ok(()),
        Value::Bool(b) => {
            let mut cell = BytesStart::new("c");
            cell.push_attribute(("r", coord));
            cell.push_attribute(("t", "b"));
            writer
                .write_event(Event::Start(cell))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::Start(BytesStart::new("v")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(if *b { "1" } else { "0" })))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("v")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("c")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            Ok(())
        }
        Value::Number(n) if n.as_f64().is_some_and(|f| f.is_finite()) => {
            let mut cell = BytesStart::new("c");
            cell.push_attribute(("r", coord));
            cell.push_attribute(("t", "n"));
            writer
                .write_event(Event::Start(cell))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::Start(BytesStart::new("v")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(&n.to_string())))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("v")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("c")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            Ok(())
        }
        _ => write_xlsx_inline_cell(writer, coord, &scalar_string(val)),
    }
}

pub fn build_xlsx_from_value(root: &Value) -> Result<Vec<u8>, EngineError> {
    let (cols, rows) = extract_tabular_rows(root);
    if cols.is_empty() {
        return Err(EngineError::ConversionFailed(
            "Cannot export empty dataset to XLSX".to_string(),
        ));
    }
    if cols.len() > MAX_XLSX_COLUMNS || rows.len() + 1 > MAX_XLSX_ROWS {
        return Err(EngineError::ConversionFailed(
            "Dataset exceeds XLSX dimensions limits".to_string(),
        ));
    }

    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), Some("yes"))))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    let mut ws = BytesStart::new("worksheet");
    ws.push_attribute((
        "xmlns",
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    ));
    writer
        .write_event(Event::Start(ws))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::Start(BytesStart::new("sheetData")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let mut header_row = BytesStart::new("row");
    header_row.push_attribute(("r", "1"));
    writer
        .write_event(Event::Start(header_row))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    for (c, h) in cols.iter().enumerate() {
        let coord = format!("{}1", col_index_to_letters(c));
        write_xlsx_inline_cell(&mut writer, &coord, h)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("row")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    for (r_idx, row) in rows.iter().enumerate() {
        let row_num = r_idx + 2;
        let row_num_str = row_num.to_string();
        let mut row_el = BytesStart::new("row");
        row_el.push_attribute(("r", row_num_str.as_str()));
        writer
            .write_event(Event::Start(row_el))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        for (c, val) in row.iter().enumerate() {
            if matches!(val, Value::Null) {
                continue;
            }
            let coord = format!("{}{}", col_index_to_letters(c), row_num);
            write_xlsx_value_cell(&mut writer, &coord, val)?;
        }
        writer
            .write_event(Event::End(BytesEnd::new("row")))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("sheetData")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("worksheet")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let sheet1 = writer.into_inner().into_inner();
    let content_types = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-officedocument.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;
    let rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let wb_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
    let workbook = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Sheet1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;
    let styles = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="1"><fill><patternFill patternType="none"/></fill></fills>
  <borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#;

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in [
        ("[Content_Types].xml", content_types.as_slice()),
        ("_rels/.rels", rels.as_slice()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_slice()),
        ("xl/workbook.xml", workbook.as_slice()),
        ("xl/styles.xml", styles.as_slice()),
        ("xl/worksheets/sheet1.xml", sheet1.as_slice()),
    ] {
        zip.start_file(name, opts)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        zip.write_all(bytes)?;
    }
    let fin = zip
        .finish()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(fin.into_inner())
}

fn write_ods_text_cell(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    value_type: &str,
    numeric_attr: Option<(&str, &str)>,
    display: &str,
) -> Result<(), EngineError> {
    let clean = sanitize_xml_text(display);
    let mut cell = BytesStart::new("table:table-cell");
    cell.push_attribute(("office:value-type", value_type));
    if let Some((attr, val)) = numeric_attr {
        cell.push_attribute((attr, val));
    }
    writer
        .write_event(Event::Start(cell))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::Start(BytesStart::new("text:p")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    if !clean.is_empty() {
        writer
            .write_event(Event::Text(BytesText::new(&clean)))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("text:p")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("table:table-cell")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(())
}

fn write_ods_value_cell(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    val: &Value,
) -> Result<(), EngineError> {
    match val {
        Value::Null => {
            writer
                .write_event(Event::Empty(BytesStart::new("table:table-cell")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            Ok(())
        }
        Value::Bool(b) => {
            let b_str = if *b { "true" } else { "false" };
            let text_str = if *b { "TRUE" } else { "FALSE" };
            write_ods_text_cell(
                writer,
                "boolean",
                Some(("office:boolean-value", b_str)),
                text_str,
            )
        }
        Value::Number(n) => {
            let raw = n.to_string();
            write_ods_text_cell(writer, "float", Some(("office:value", raw.as_str())), &raw)
        }
        _ => write_ods_text_cell(writer, "string", None, &scalar_string(val)),
    }
}

pub fn build_ods_from_value(root: &Value) -> Result<Vec<u8>, EngineError> {
    let (cols, rows) = extract_tabular_rows(root);
    if cols.is_empty() {
        return Err(EngineError::ConversionFailed(
            "Cannot export empty dataset to ODS".to_string(),
        ));
    }
    if cols.len() > MAX_XLSX_COLUMNS || rows.len() + 1 > MAX_XLSX_ROWS {
        return Err(EngineError::ConversionFailed(
            "Dataset exceeds ODS dimensions limits".to_string(),
        ));
    }

    let mut typed_rows: Vec<Vec<Value>> = Vec::with_capacity(rows.len() + 1);
    typed_rows.push(cols.into_iter().map(Value::String).collect());
    typed_rows.extend(rows);
    build_ods_package(&[("Sheet1".to_string(), typed_rows)])
}

pub fn build_ods_from_sheets(sheets: &[SheetData]) -> Result<Vec<u8>, EngineError> {
    if sheets.is_empty() {
        return Err(EngineError::ConversionFailed(
            "Cannot export empty workbook to ODS".to_string(),
        ));
    }
    let converted: Vec<(String, Vec<Vec<Value>>)> = sheets
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let name = if s.name.trim().is_empty() {
                format!("Sheet{}", i + 1)
            } else {
                s.name.clone()
            };
            let rows = s
                .rows
                .iter()
                .map(|r| r.iter().cloned().map(Value::String).collect())
                .collect();
            (name, rows)
        })
        .collect();
    build_ods_package(&converted)
}

fn build_ods_package(sheets: &[(String, Vec<Vec<Value>>)]) -> Result<Vec<u8>, EngineError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let mut doc = BytesStart::new("office:document-content");
    doc.push_attribute((
        "xmlns:office",
        "urn:oasis:names:tc:opendocument:xmlns:office:1.0",
    ));
    doc.push_attribute((
        "xmlns:table",
        "urn:oasis:names:tc:opendocument:xmlns:table:1.0",
    ));
    doc.push_attribute((
        "xmlns:text",
        "urn:oasis:names:tc:opendocument:xmlns:text:1.0",
    ));
    doc.push_attribute(("office:version", "1.2"));
    writer
        .write_event(Event::Start(doc))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::Start(BytesStart::new("office:body")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::Start(BytesStart::new("office:spreadsheet")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    for (idx, (name, rows)) in sheets.iter().enumerate() {
        if rows.len() > MAX_XLSX_ROWS {
            return Err(EngineError::ConversionFailed(
                "Dataset exceeds ODS dimensions limits".to_string(),
            ));
        }
        let clean_name = sanitize_xml_text(name);
        let sheet_name = if clean_name.trim().is_empty() {
            format!("Sheet{}", idx + 1)
        } else {
            clean_name
        };
        let mut table = BytesStart::new("table:table");
        table.push_attribute(("table:name", sheet_name.as_str()));
        writer
            .write_event(Event::Start(table))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

        for row in rows {
            if row.len() > MAX_XLSX_COLUMNS {
                return Err(EngineError::ConversionFailed(
                    "Dataset exceeds ODS dimensions limits".to_string(),
                ));
            }
            writer
                .write_event(Event::Start(BytesStart::new("table:table-row")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            for cell in row {
                write_ods_value_cell(&mut writer, cell)?;
            }
            writer
                .write_event(Event::End(BytesEnd::new("table:table-row")))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        }

        writer
            .write_event(Event::End(BytesEnd::new("table:table")))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("office:spreadsheet")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("office:body")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    writer
        .write_event(Event::End(BytesEnd::new("office:document-content")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let content_xml = writer.into_inner().into_inner();
    let styles_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" office:version="1.2">
  <office:styles/>
</office:document-styles>"#;
    let manifest_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
  <manifest:file-entry manifest:full-path="/" manifest:version="1.2" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
  <manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("mimetype", stored)
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet")?;

    for (name, bytes) in [
        ("META-INF/manifest.xml", manifest_xml.as_slice()),
        ("styles.xml", styles_xml.as_slice()),
        ("content.xml", content_xml.as_slice()),
    ] {
        zip.start_file(name, deflated)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        zip.write_all(bytes)?;
    }

    let fin = zip
        .finish()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(fin.into_inner())
}

fn read_zip_text(archive: &mut ZipArchive<File>, target: &str) -> Option<String> {
    let norm = target.trim_start_matches('/');
    if let Ok(mut e) = archive.by_name(norm) {
        let mut s = String::new();
        if e.read_to_string(&mut s).is_ok() {
            return Some(s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_string());
        }
    }
    let found = (0..archive.len()).find_map(|i| {
        archive.by_index(i).ok().and_then(|e| {
            e.name()
                .trim_start_matches('/')
                .eq_ignore_ascii_case(norm)
                .then(|| e.name().to_string())
        })
    })?;
    let mut e = archive.by_name(&found).ok()?;
    let mut s = String::new();
    e.read_to_string(&mut s).ok()?;
    Some(s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_string())
}

fn parse_cell_col_index(coord: &str) -> Option<usize> {
    let mut col: usize = 0;
    let mut saw_alpha = false;
    for b in coord.bytes() {
        if b.is_ascii_alphabetic() {
            saw_alpha = true;
            col = col
                .checked_mul(26)?
                .checked_add((b.to_ascii_uppercase() - b'A') as usize + 1)?;
        } else {
            break;
        }
    }
    (saw_alpha && col > 0).then(|| col - 1)
}

pub fn read_xlsx_sheets(path: &Path) -> Result<Vec<SheetData>, EngineError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid XLSX archive: {e}")))?;

    let shared_strings = if let Some(ss) = read_zip_text(&mut archive, "xl/sharedStrings.xml") {
        parse_shared_strings(&ss)?
    } else {
        Vec::new()
    };

    let sheet_refs = resolve_visible_xlsx_sheets(&mut archive);
    let mut out = Vec::new();
    for (sheet_name, xml_path) in sheet_refs {
        if let Some(xml) = read_zip_text(&mut archive, &xml_path) {
            let rows = parse_xlsx_worksheet(&xml, &shared_strings)?;
            out.push(SheetData {
                name: sheet_name,
                rows,
            });
        }
    }
    if out.is_empty() {
        return Err(EngineError::ConversionFailed(
            "XLSX contains no readable worksheets".to_string(),
        ));
    }
    Ok(out)
}

fn resolve_visible_xlsx_sheets(archive: &mut ZipArchive<File>) -> Vec<(String, String)> {
    let mut rel_targets = BTreeMap::new();
    if let Some(rels) = read_zip_text(archive, "xl/_rels/workbook.xml.rels") {
        let mut r = Reader::from_str(&rels);
        let mut buf = Vec::new();
        loop {
            match r.read_event_into(&mut buf) {
                Ok(Event::Start(e)) | Ok(Event::Empty(e))
                    if e.local_name().as_ref() == b"Relationship" =>
                {
                    let mut id = None;
                    let mut tgt = None;
                    for a in e.attributes().flatten() {
                        match a.key.local_name().as_ref() {
                            b"Id" => id = a.unescape_value().ok().map(|v| v.into_owned()),
                            b"Target" => tgt = a.unescape_value().ok().map(|v| v.into_owned()),
                            _ => {}
                        }
                    }
                    if let (Some(i), Some(t)) = (id, tgt) {
                        let norm = if let Some(abs) = t.strip_prefix('/') {
                            abs.to_string()
                        } else {
                            format!("xl/{}", t.trim_start_matches("./"))
                        };
                        rel_targets.insert(i, norm);
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }

    let mut sheets = Vec::new();
    if let Some(wb) = read_zip_text(archive, "xl/workbook.xml") {
        let mut r = Reader::from_str(&wb);
        let mut buf = Vec::new();
        loop {
            match r.read_event_into(&mut buf) {
                Ok(Event::Start(e)) | Ok(Event::Empty(e))
                    if e.local_name().as_ref() == b"sheet" =>
                {
                    let mut name = String::from("Sheet");
                    let mut rid = None;
                    let mut hidden = false;
                    for a in e.attributes().flatten() {
                        match a.key.local_name().as_ref() {
                            b"name" => name = a.unescape_value().map(|v| v.into_owned()).unwrap_or(name),
                            b"state" => {
                                if let Ok(v) = a.unescape_value() {
                                    hidden = v.eq_ignore_ascii_case("hidden") || v.eq_ignore_ascii_case("veryHidden");
                                }
                            }
                            b"id" => rid = a.unescape_value().ok().map(|v| v.into_owned()),
                            _ => {}
                        }
                    }
                    if !hidden {
                        if let Some(id) = rid {
                            if let Some(path) = rel_targets.get(&id) {
                                sheets.push((name, path.clone()));
                            }
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }

    if sheets.is_empty() {
        sheets.push(("Sheet1".to_string(), "xl/worksheets/sheet1.xml".to_string()));
    }
    sheets
}

fn parse_shared_strings(xml: &str) -> Result<Vec<String>, EngineError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut strings = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut rph = 0usize;
    let mut cur = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"si" => {
                    in_si = true;
                    in_t = false;
                    rph = 0;
                    cur.clear();
                }
                b"rPh" if in_si => rph += 1,
                b"t" if in_si && rph == 0 => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) if e.local_name().as_ref() == b"si" => strings.push(String::new()),
            Ok(Event::Text(t)) if in_si && in_t && rph == 0 => {
                if let Ok(s) = t.unescape() {
                    cur.push_str(&s);
                }
            }
            Ok(Event::CData(c)) if in_si && in_t && rph == 0 => {
                cur.push_str(&String::from_utf8_lossy(&c));
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"t" => in_t = false,
                b"rPh" => rph = rph.saturating_sub(1),
                b"si" => {
                    in_si = false;
                    strings.push(std::mem::take(&mut cur));
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid sharedStrings XML: {e}"))),
        }
        buf.clear();
    }
    Ok(strings)
}

fn parse_xlsx_worksheet(xml: &str, shared_strings: &[String]) -> Result<Vec<Vec<String>>, EngineError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut rows: Vec<BTreeMap<usize, String>> = Vec::new();
    let mut max_col = 0usize;
    let mut total_cells = 0usize;

    let mut in_row = false;
    let mut current_row: BTreeMap<usize, String> = BTreeMap::new();
    let mut next_col = 0usize;
    let mut in_cell = false;
    let mut cell_col = 0usize;
    let mut cell_type = String::new();
    let mut in_v = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut rph = 0usize;
    let mut has_val = false;
    let mut cell_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"row" => {
                    in_row = true;
                    current_row.clear();
                    next_col = 0;
                }
                b"c" if in_row => {
                    total_cells += 1;
                    if total_cells > MAX_CELLS {
                        return Err(EngineError::ConversionFailed("Spreadsheet exceeds 2 million cells".into()));
                    }
                    in_cell = true;
                    cell_type.clear();
                    cell_buf.clear();
                    has_val = false;
                    in_v = false;
                    in_is = false;
                    in_t = false;
                    rph = 0;
                    let mut parsed_col = None;
                    for a in e.attributes().flatten() {
                        match a.key.local_name().as_ref() {
                            b"r" => parsed_col = a.unescape_value().ok().and_then(|v| parse_cell_col_index(&v)),
                            b"t" => cell_type = a.unescape_value().map(|v| v.into_owned()).unwrap_or_default(),
                            _ => {}
                        }
                    }
                    cell_col = parsed_col.unwrap_or(next_col);
                    next_col = cell_col + 1;
                }
                b"v" if in_cell => {
                    in_v = true;
                    has_val = true;
                }
                b"is" if in_cell => in_is = true,
                b"rPh" if in_cell && in_is => rph += 1,
                b"t" if in_cell && in_is && rph == 0 => {
                    in_t = true;
                    has_val = true;
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_cell && (in_v || (in_is && in_t && rph == 0)) => {
                if let Ok(s) = t.unescape() {
                    cell_buf.push_str(&s);
                }
            }
            Ok(Event::CData(c)) if in_cell && (in_v || (in_is && in_t && rph == 0)) => {
                cell_buf.push_str(&String::from_utf8_lossy(&c));
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"v" => in_v = false,
                b"t" => in_t = false,
                b"rPh" => rph = rph.saturating_sub(1),
                b"is" => {
                    in_is = false;
                    in_t = false;
                }
                b"c" if in_cell => {
                    in_cell = false;
                    if has_val {
                        let text = match cell_type.as_str() {
                            "s" => cell_buf
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|idx| shared_strings.get(idx))
                                .cloned()
                                .unwrap_or_default(),
                            "b" => match cell_buf.trim() {
                                "1" => "TRUE".to_string(),
                                "0" => "FALSE".to_string(),
                                other => other.to_string(),
                            },
                            _ => std::mem::take(&mut cell_buf),
                        };
                        if !text.trim().is_empty() {
                            current_row.insert(cell_col, text);
                        }
                    }
                    cell_buf.clear();
                }
                b"row" if in_row => {
                    in_row = false;
                    if !current_row.is_empty() {
                        if let Some(&last) = current_row.keys().next_back() {
                            max_col = max_col.max(last);
                        }
                        rows.push(std::mem::take(&mut current_row));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid worksheet XML: {e}"))),
        }
        buf.clear();
    }

    let width = if rows.is_empty() { 0 } else { max_col + 1 };
    Ok(rows
        .into_iter()
        .map(|m| (0..width).map(|c| m.get(&c).cloned().unwrap_or_default()).collect())
        .collect())
}

// -----------------------------------------------------------------------------
// ODS (OpenDocument Spreadsheet) Reader
// -----------------------------------------------------------------------------

pub fn read_ods_sheets(path: &Path) -> Result<Vec<SheetData>, EngineError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid ODS archive: {e}")))?;
    let xml = read_zip_text(&mut archive, "content.xml")
        .ok_or_else(|| EngineError::ConversionFailed("Missing content.xml in ODS".into()))?;

    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut sheets = Vec::new();
    let mut cur_sheet: Option<(String, Vec<Vec<String>>)> = None;
    let mut cur_row: Vec<String> = Vec::new();
    let mut row_repeat = 1usize;
    let mut in_row = false;
    let mut in_cell = false;
    let mut cell_repeat = 1usize;
    let mut cell_text = String::new();
    let mut in_p = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"table" => {
                    let mut name = format!("Sheet{}", sheets.len() + 1);
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"name" {
                            if let Ok(v) = a.unescape_value() {
                                name = v.into_owned();
                            }
                        }
                    }
                    cur_sheet = Some((name, Vec::new()));
                }
                b"table-row" if cur_sheet.is_some() => {
                    in_row = true;
                    cur_row.clear();
                    row_repeat = 1;
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"number-rows-repeated" {
                            row_repeat = a
                                .unescape_value()
                                .ok()
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(1)
                                .clamp(1, 256);
                        }
                    }
                }
                b"table-cell" | b"covered-table-cell" if in_row => {
                    in_cell = true;
                    cell_text.clear();
                    cell_repeat = 1;
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"number-columns-repeated" {
                            cell_repeat = a
                                .unescape_value()
                                .ok()
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(1)
                                .clamp(1, 256);
                        }
                    }
                }
                b"p" if in_cell => {
                    if !cell_text.is_empty() {
                        cell_text.push('\n');
                    }
                    in_p = true;
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"table-cell" | b"covered-table-cell" if in_row => {
                    let mut rep = 1usize;
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"number-columns-repeated" {
                            rep = a
                                .unescape_value()
                                .ok()
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(1)
                                .clamp(1, 256);
                        }
                    }
                    for _ in 0..rep {
                        cur_row.push(String::new());
                    }
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_cell && in_p => {
                if let Ok(s) = t.unescape() {
                    cell_text.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"p" => in_p = false,
                b"table-cell" | b"covered-table-cell" if in_cell => {
                    in_cell = false;
                    let val = std::mem::take(&mut cell_text);
                    if !val.is_empty() || cell_repeat <= 32 {
                        for _ in 0..cell_repeat {
                            cur_row.push(val.clone());
                        }
                    }
                }
                b"table-row" if in_row => {
                    in_row = false;
                    while cur_row.last().is_some_and(|c| c.is_empty()) {
                        cur_row.pop();
                    }
                    if !cur_row.is_empty() {
                        if let Some((_, ref mut rows)) = cur_sheet {
                            for _ in 0..row_repeat {
                                rows.push(cur_row.clone());
                            }
                        }
                    }
                }
                b"table" => {
                    if let Some((name, rows)) = cur_sheet.take() {
                        if !rows.is_empty() {
                            sheets.push(SheetData { name, rows });
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid ODS XML: {e}"))),
        }
        buf.clear();
    }

    if sheets.is_empty() {
        return Err(EngineError::ConversionFailed("ODS contains no readable data".into()));
    }
    Ok(sheets)
}

// -----------------------------------------------------------------------------
// XLS (SpreadsheetML XML 2003, HTML-table .xls, OLE2 BIFF8) Reader
// -----------------------------------------------------------------------------

pub fn read_xls_sheets(path: &Path) -> Result<Vec<SheetData>, EngineError> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return read_biff8_xls(&bytes);
    }
    let text = crate::core::text_files::decode_bytes(&bytes);
    let lower = text.trim_start().to_ascii_lowercase();
    if lower.contains("<workbook") || lower.contains("urn:schemas-microsoft-com:office:spreadsheet") {
        return read_xml2003_sheets(&text);
    }
    if lower.contains("<table") || lower.contains("<tr") {
        return read_html_table_xls(&text);
    }
    Err(EngineError::ConversionFailed(
        "Unrecognized .xls format (open in Numbers/LibreOffice and save as .xlsx)".to_string(),
    ))
}

fn read_xml2003_sheets(xml: &str) -> Result<Vec<SheetData>, EngineError> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut sheets = Vec::new();
    let mut cur_name = String::from("Sheet1");
    let mut cur_rows: Vec<Vec<String>> = Vec::new();
    let mut in_ws = false;
    let mut in_row = false;
    let mut cur_row = Vec::new();
    let mut in_data = false;
    let mut cell_txt = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"Worksheet" => {
                    in_ws = true;
                    cur_rows.clear();
                    for a in e.attributes().flatten() {
                        if a.key.local_name().as_ref() == b"Name" {
                            if let Ok(v) = a.unescape_value() {
                                cur_name = v.into_owned();
                            }
                        }
                    }
                }
                b"Row" if in_ws => {
                    in_row = true;
                    cur_row.clear();
                }
                b"Data" if in_row => {
                    in_data = true;
                    cell_txt.clear();
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_data => {
                if let Ok(s) = t.unescape() {
                    cell_txt.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"Data" if in_data => {
                    in_data = false;
                    cur_row.push(std::mem::take(&mut cell_txt));
                }
                b"Row" if in_row => {
                    in_row = false;
                    if !cur_row.is_empty() {
                        cur_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                b"Worksheet" if in_ws => {
                    in_ws = false;
                    if !cur_rows.is_empty() {
                        sheets.push(SheetData {
                            name: cur_name.clone(),
                            rows: std::mem::take(&mut cur_rows),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid XML 2003 XLS: {e}"))),
        }
        buf.clear();
    }
    Ok(sheets)
}

fn read_html_table_xls(html: &str) -> Result<Vec<SheetData>, EngineError> {
    let tr_re = Regex::new(r"(?is)<tr\b[^>]*>(.*?)</tr>").unwrap();
    let td_re = Regex::new(r"(?is)<t[dh]\b[^>]*>(.*?)</t[dh]>").unwrap();
    let tag_re = Regex::new(r"(?is)<[^>]+>").unwrap();
    let mut rows = Vec::new();
    for tr in tr_re.captures_iter(html) {
        let mut row = Vec::new();
        for td in td_re.captures_iter(&tr[1]) {
            let txt = tag_re.replace_all(&td[1], "");
            let decoded = txt
                .replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&nbsp;", " ")
                .trim()
                .to_string();
            row.push(decoded);
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Err(EngineError::ConversionFailed("HTML-XLS table is empty".into()));
    }
    Ok(vec![SheetData {
        name: "Sheet1".into(),
        rows,
    }])
}

fn read_biff8_xls(file: &[u8]) -> Result<Vec<SheetData>, EngineError> {
    if file.len() < 512 {
        return Err(EngineError::ConversionFailed("Corrupt OLE2 .xls header".into()));
    }
    let u16le = |off: usize| -> u16 { u16::from_le_bytes([file[off], file[off + 1]]) };
    let u32le = |off: usize| -> u32 {
        u32::from_le_bytes([file[off], file[off + 1], file[off + 2], file[off + 3]])
    };
    let sector_shift = u16le(30) as usize;
    if !(9..=12).contains(&sector_shift) {
        return Err(EngineError::ConversionFailed("Invalid OLE2 sector size".into()));
    }
    let sector_size = 1usize << sector_shift;
    let dir_start = u32le(48);
    let mut difat_start = u32le(68);

    let sector_slice = |id: u32| -> Result<&[u8], EngineError> {
        let off = ((id as usize) + 1)
            .checked_mul(sector_size)
            .ok_or_else(|| EngineError::ConversionFailed("OLE sector overflow".into()))?;
        if off >= file.len() {
            return Err(EngineError::ConversionFailed("OLE sector out of bounds".into()));
        }
        let end = (off + sector_size).min(file.len());
        Ok(&file[off..end])
    };

    let mut fat_sectors = Vec::new();
    for i in 0..109 {
        let id = u32le(76 + i * 4);
        if id < 0xFFFF_FFFA {
            fat_sectors.push(id);
        }
    }
    for _ in 0..4096 {
        if difat_start >= 0xFFFF_FFFA {
            break;
        }
        let blk = sector_slice(difat_start)?;
        if blk.len() < sector_size {
            break;
        }
        for i in 0..(sector_size / 4 - 1) {
            let id = u32::from_le_bytes([blk[i * 4], blk[i * 4 + 1], blk[i * 4 + 2], blk[i * 4 + 3]]);
            if id < 0xFFFF_FFFA {
                fat_sectors.push(id);
            }
        }
        let last = sector_size - 4;
        difat_start = u32::from_le_bytes([blk[last], blk[last + 1], blk[last + 2], blk[last + 3]]);
    }

    let mut fat = Vec::new();
    for sid in fat_sectors {
        let blk = sector_slice(sid)?;
        for chunk in blk.as_chunks::<4>().0 {
            fat.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
    }

    let read_chain = |start: u32| -> Result<Vec<u8>, EngineError> {
        let mut out = Vec::new();
        let mut cur = start;
        let mut steps = 0usize;
        while cur < 0xFFFF_FFFA {
            let idx = cur as usize;
            if idx >= fat.len() || steps > fat.len() {
                return Err(EngineError::ConversionFailed("Invalid OLE FAT chain".into()));
            }
            out.extend_from_slice(sector_slice(cur)?);
            cur = fat[idx];
            steps += 1;
        }
        Ok(out)
    };

    let dir_bytes = read_chain(dir_start)?;
    let mut workbook_bytes: Option<Vec<u8>> = None;
    for chunk in dir_bytes.as_chunks::<128>().0 {
        let name_len = u16::from_le_bytes([chunk[64], chunk[65]]) as usize;
        let name_bytes_len = name_len.saturating_sub(2).min(64);
        let units: Vec<u16> = chunk[0..name_bytes_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let entry_name = String::from_utf16_lossy(&units);
        if entry_name.eq_ignore_ascii_case("Workbook") {
            let start_sec = u32::from_le_bytes([chunk[116], chunk[117], chunk[118], chunk[119]]);
            let size = u32::from_le_bytes([chunk[120], chunk[121], chunk[122], chunk[123]]) as usize;
            let mut stream = read_chain(start_sec)?;
            stream.truncate(size);
            workbook_bytes = Some(stream);
            break;
        }
    }

    let wb = workbook_bytes.ok_or_else(|| {
        EngineError::ConversionFailed("Missing Workbook stream in .xls file".into())
    })?;
    parse_biff8_workbook(&wb)
}

fn read_biff8_str(data: &[u8], two_byte_len: bool) -> String {
    let header_len = if two_byte_len { 2 } else { 1 };
    if data.len() <= header_len {
        return String::new();
    }
    let count = if two_byte_len {
        u16::from_le_bytes([data[0], data[1]]) as usize
    } else {
        data[0] as usize
    };
    let flags = data[header_len];
    let wide = (flags & 1) != 0;
    let start = header_len + 1;
    let byte_len = if wide { count * 2 } else { count }.min(data.len().saturating_sub(start));
    let slice = &data[start..start + byte_len];
    if wide {
        let units: Vec<u16> = slice
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        slice.iter().map(|&b| b as char).collect()
    }
}

fn parse_biff8_sst(data: &[u8]) -> Vec<String> {
    if data.len() < 8 {
        return Vec::new();
    }
    let count = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let mut out = Vec::with_capacity(count.min(100_000));
    let mut pos = 8usize;
    while out.len() < count && pos + 3 <= data.len() {
        let chars = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        let flags = data[pos + 2];
        pos += 3;
        let mut runs = 0usize;
        let mut ext = 0usize;
        if (flags & 0x08) != 0 && pos + 2 <= data.len() {
            runs = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize * 4;
            pos += 2;
        }
        if (flags & 0x04) != 0 && pos + 4 <= data.len() {
            ext = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
            pos += 4;
        }
        let wide = (flags & 0x01) != 0;
        let byte_len = if wide { chars * 2 } else { chars };
        if pos + byte_len > data.len() {
            break;
        }
        let slice = &data[pos..pos + byte_len];
        pos += byte_len + runs + ext;
        let s = if wide {
            let units: Vec<u16> = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            slice.iter().map(|&b| b as char).collect()
        };
        out.push(s);
    }
    out
}

fn decode_rk(val: i32) -> f64 {
    let num = if (val & 2) != 0 {
        f64::from(val >> 2)
    } else {
        f64::from_bits(((val as u32 & !3) as u64) << 32)
    };
    if (val & 1) != 0 { num / 100.0 } else { num }
}

fn parse_biff8_workbook(data: &[u8]) -> Result<Vec<SheetData>, EngineError> {
    let mut strings = Vec::new();
    let mut bound: Vec<(usize, String)> = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let rec_type = u16::from_le_bytes([data[pos], data[pos + 1]]);
        let len = u16::from_le_bytes([data[pos + 2], data[pos + 3]]) as usize;
        let body = pos + 4;
        if body + len > data.len() {
            break;
        }
        match rec_type {
            0x002F => {
                return Err(EngineError::ConversionFailed(
                    "Spreadsheet is password protected".into(),
                ))
            }
            0x0085 if len >= 7 => {
                if (data[body + 4] & 3) == 0 && data[body + 5] == 0 {
                    let off = u32::from_le_bytes([data[body], data[body + 1], data[body + 2], data[body + 3]]) as usize;
                    let name = read_biff8_str(&data[body + 6..body + len], false);
                    bound.push((off, name));
                }
            }
            0x00FC => {
                let mut sst = Vec::from(&data[body..body + len]);
                let mut next = body + len;
                while next + 4 <= data.len() && u16::from_le_bytes([data[next], data[next + 1]]) == 0x003C {
                    let clen = u16::from_le_bytes([data[next + 2], data[next + 3]]) as usize;
                    if next + 4 + clen > data.len() {
                        break;
                    }
                    sst.extend_from_slice(&data[next + 4..next + 4 + clen]);
                    next += 4 + clen;
                }
                strings = parse_biff8_sst(&sst);
            }
            0x000A => break,
            _ => {}
        }
        pos = body + len;
    }

    let mut sheets = Vec::new();
    for (offset, name) in bound {
        let mut cell_map: BTreeMap<usize, BTreeMap<usize, String>> = BTreeMap::new();
        let mut p = offset;
        let mut depth = 0i32;
        while p + 4 <= data.len() {
            let rec = u16::from_le_bytes([data[p], data[p + 1]]);
            let len = u16::from_le_bytes([data[p + 2], data[p + 3]]) as usize;
            let body = p + 4;
            if body + len > data.len() {
                break;
            }
            p = body + len;
            if rec == 0x0809 {
                depth += 1;
                continue;
            }
            if rec == 0x000A {
                depth -= 1;
                if depth <= 0 {
                    break;
                }
                continue;
            }
            if depth != 1 || len < 6 {
                continue;
            }
            let r = u16::from_le_bytes([data[body], data[body + 1]]) as usize;
            let c = u16::from_le_bytes([data[body + 2], data[body + 3]]) as usize;
            match rec {
                0x00FD if len >= 10 => {
                    let idx = u32::from_le_bytes([data[body + 6], data[body + 7], data[body + 8], data[body + 9]]) as usize;
                    if let Some(s) = strings.get(idx) {
                        cell_map.entry(r).or_default().insert(c, s.clone());
                    }
                }
                0x0204 | 0x00D6 if len >= 8 => {
                    let s = read_biff8_str(&data[body + 6..body + len], true);
                    cell_map.entry(r).or_default().insert(c, s);
                }
                0x0203 if len >= 14 => {
                    let v = f64::from_le_bytes([
                        data[body + 6], data[body + 7], data[body + 8], data[body + 9],
                        data[body + 10], data[body + 11], data[body + 12], data[body + 13],
                    ]);
                    cell_map.entry(r).or_default().insert(c, v.to_string());
                }
                0x027E if len >= 10 => {
                    let rk = i32::from_le_bytes([data[body + 6], data[body + 7], data[body + 8], data[body + 9]]);
                    cell_map.entry(r).or_default().insert(c, decode_rk(rk).to_string());
                }
                _ => {}
            }
        }
        let max_c = cell_map
            .values()
            .filter_map(|m| m.keys().next_back().copied())
            .max()
            .unwrap_or(0);
        let rows: Vec<Vec<String>> = cell_map
            .into_values()
            .map(|m| (0..=max_c).map(|col| m.get(&col).cloned().unwrap_or_default()).collect())
            .collect();
        if !rows.is_empty() {
            sheets.push(SheetData { name, rows });
        }
    }
    Ok(sheets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn roundtrips_json_to_xlsx_to_csv_and_markdown() {
        let dir = tempdir().unwrap();
        let xlsx_path = dir.path().join("book.xlsx");
        let val = json!([{"Item": "Widget", "Qty": 4}, {"Item": "Gadget", "Qty": 9}]);
        let bytes = build_xlsx_from_value(&val).unwrap();
        fs::write(&xlsx_path, &bytes).unwrap();

        let engine = SpreadsheetEngine;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let settings = FlipSettings::default();

        for target in ["csv", "json", "md", "html"] {
            let out = dir.path().join(format!("out.{target}"));
            engine
                .convert(&ConversionRequest {
                    source_path: &xlsx_path,
                    source_ext: "xlsx".into(),
                    target_ext: target.into(),
                    staged_output: &out,
                    staged_dir: dir.path(),
                    settings: &settings,
                    cancel: &cancel,
                    is_intermediate_hop: false,
                })
                .unwrap();
            let text = fs::read_to_string(&out).unwrap();
            assert!(text.contains("Widget") && text.contains("Gadget"));
        }
    }
}
