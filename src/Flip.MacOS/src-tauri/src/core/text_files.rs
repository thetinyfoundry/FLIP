use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, WINDOWS_1252};
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const DELIMITERS: [char; 4] = [',', ';', '\t', '|'];

pub fn read_file_lossless(path: &Path) -> Result<String, std::io::Error> {
    let bytes = fs::read(path)?;
    Ok(decode_bytes(&bytes))
}

/// Port of FLIP `TextFiles.Decode`:
/// BOM (UTF-8, UTF-32LE, UTF-16LE, UTF-16BE, XML UTF-16LE heuristic),
/// then declared `<?xml ... encoding="..."?>`, then strict UTF-8, finally Windows-1252.
pub fn decode_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return decode_with_fallback(&bytes[3..], encoding_rs::UTF_8);
    }
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return decode_utf32(&bytes[4..], false);
    }
    if bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return decode_utf32(&bytes[4..], true);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.starts_with(&[b'<', 0x00, b'?', 0x00]) {
        let (cow, _, _) = UTF_16LE.decode(bytes);
        return cow.into_owned();
    }

    if let Some(enc) = declared_xml_encoding(bytes) {
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned();
    }

    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_string();
    }

    let (cow, _, _) = WINDOWS_1252.decode(bytes);
    cow.into_owned()
}

fn decode_with_fallback(bytes: &[u8], enc: &'static Encoding) -> String {
    if enc == encoding_rs::UTF_8 {
        if let Ok(utf8) = std::str::from_utf8(bytes) {
            return utf8.to_string();
        }
    }
    let (cow, _, _) = enc.decode(bytes);
    cow.into_owned()
}

fn decode_utf32(bytes: &[u8], big_endian: bool) -> String {
    let mut out = String::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        let cp = if big_endian {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        out.push(char::from_u32(cp).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    out
}

fn declared_xml_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    static XML_ENC_RE: OnceLock<Regex> = OnceLock::new();
    let re = XML_ENC_RE.get_or_init(|| {
        Regex::new(r#"(?i)^\s*<\?xml[^>]*?encoding\s*=\s*["']([A-Za-z0-9._:-]+)["']"#)
            .expect("valid xml encoding regex")
    });
    let head_len = bytes.len().min(256);
    let head: String = bytes[..head_len].iter().map(|&b| b as char).collect();
    let caps = re.captures(&head)?;
    let label = caps.get(1)?.as_str();
    if label.to_ascii_lowercase().starts_with("utf") {
        return None;
    }
    Encoding::for_label(label.as_bytes())
}

pub fn decode_ansi_byte(value: u8, code_page: u16) -> String {
    let enc = match code_page {
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        _ => WINDOWS_1252,
    };
    let single = [value];
    let (cow, _, _) = enc.decode(&single);
    cow.into_owned()
}

/// Port of FLIP `TextFiles.ReadTable`: recognizes TSV, Excel `sep=;` hint, and Italian `;` CSVs.
pub fn read_table(text: &str, extension: &str) -> Vec<Vec<String>> {
    if extension.trim().trim_start_matches('.').eq_ignore_ascii_case("tsv") {
        return read_rows(text, '\t', usize::MAX);
    }

    static SEP_RE: OnceLock<Regex> = OnceLock::new();
    let sep_re =
        SEP_RE.get_or_init(|| Regex::new(r"(?i)\Asep=(.)\r?\n").expect("valid sep regex"));
    if let Some(m) = sep_re.captures(text) {
        if let (Some(full), Some(delim_m)) = (m.get(0), m.get(1)) {
            if let Some(delim) = delim_m.as_str().chars().next() {
                return read_rows(&text[full.end()..], delim, usize::MAX);
            }
        }
    }

    let delim = detect_delimiter(text);
    read_rows(text, delim, usize::MAX)
}

pub fn detect_delimiter(text: &str) -> char {
    let mut best = ',';
    let mut best_score = 0.0_f64;

    for candidate in DELIMITERS {
        let sample: Vec<Vec<String>> = read_rows(text, candidate, 20)
            .into_iter()
            .filter(|row| row.len() > 1 || !row.first().map(|c| c.trim().is_empty()).unwrap_or(true))
            .collect();
        if sample.is_empty() || sample[0].len() < 2 {
            continue;
        }
        let width = sample[0].len();
        let matching = sample.iter().filter(|row| row.len() == width).count();
        let score = (matching as f64) / (sample.len() as f64) + (width.min(50) as f64) / 1000.0;
        if score > best_score + 1e-9 {
            best = candidate;
            best_score = score;
        }
    }

    best
}

pub fn read_rows(text: &str, delimiter: char, max_rows: usize) -> Vec<Vec<String>> {
    let mut result = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut in_quotes = false;
    let mut quoted_cell = false;

    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch != '"' {
                cell.push(ch);
            } else if i + 1 < chars.len() && chars[i + 1] == '"' {
                cell.push('"');
                i += 1;
            } else {
                in_quotes = false;
            }
        } else if ch == '"' && cell.is_empty() && !quoted_cell {
            // Only open quotes at cell start: a measurement like 5" remains 5".
            in_quotes = true;
            quoted_cell = true;
        } else if ch == delimiter {
            row.push(std::mem::take(&mut cell));
            quoted_cell = false;
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && i + 1 < chars.len() && chars[i + 1] == '\n' {
                i += 1;
            }
            row.push(std::mem::take(&mut cell));
            quoted_cell = false;
            result.push(std::mem::take(&mut row));
            if result.len() >= max_rows {
                return result;
            }
        } else {
            cell.push(ch);
        }
        i += 1;
    }

    if !cell.is_empty() || !row.is_empty() || quoted_cell {
        row.push(cell);
        result.push(row);
    }
    result
}

pub fn unique_headers(rows: &[Vec<String>]) -> Vec<String> {
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut headers = Vec::with_capacity(width);
    let mut used = HashSet::new();
    let first = rows.first();
    for i in 0..width {
        let base = first
            .and_then(|r| r.get(i))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("col_{}", i + 1));
        let mut unique = base.clone();
        let mut suffix = 2;
        while !used.insert(unique.clone()) {
            unique = format!("{base}_{suffix}");
            suffix += 1;
        }
        headers.push(unique);
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_windows_1252_and_xml_declared_encodings() {
        // Windows-1252 "caffè"
        let bytes = [b'c', b'a', b'f', b'f', 0xE8];
        assert_eq!(decode_bytes(&bytes), "caffè");

        // UTF-8 BOM stripped cleanly
        let bom = [0xEF, 0xBB, 0xBF, b'O', b'K'];
        assert_eq!(decode_bytes(&bom), "OK");
    }

    #[test]
    fn detects_semicolon_csv_and_excel_sep_hint() {
        let csv_it = "nome;città;età\nMario;Roma;30\nAnna;Milano;25\n";
        assert_eq!(detect_delimiter(csv_it), ';');
        let table = read_table(csv_it, "csv");
        assert_eq!(table.len(), 3);
        assert_eq!(table[1], vec!["Mario", "Roma", "30"]);

        let hint = "sep=|\nA|B\n1|2\n";
        let hint_table = read_table(hint, "csv");
        assert_eq!(hint_table[0], vec!["A", "B"]);
        assert_eq!(hint_table[1], vec!["1", "2"]);
    }

    #[test]
    fn preserves_mid_cell_quotes_and_generates_unique_headers() {
        let rows = read_table("size,note\n5\",ok\n", "csv");
        assert_eq!(rows[1], vec!["5\"", "ok"]);

        let hdrs = unique_headers(&[vec!["id".into(), "".into(), "id".into()], vec!["1".into(), "2".into(), "3".into(), "4".into()]]);
        assert_eq!(hdrs, vec!["id", "col_2", "id_2", "col_4"]);
    }
}
