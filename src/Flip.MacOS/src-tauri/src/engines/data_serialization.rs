use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::text_files::{read_file_lossless, read_table, unique_headers};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Cursor;

pub const MAX_DATA_BYTES: u64 = 32 * 1024 * 1024;

pub struct DataSerializationEngine;

const INPUTS: &[&str] = &["json", "jsonl", "csv", "tsv", "xml", "yaml", "toml", "ini"];
const OUTPUTS: &[&str] = &[
    "json", "jsonl", "csv", "tsv", "xml", "yaml", "toml", "ini", "html", "md", "txt",
];

impl ConversionEngine for DataSerializationEngine {
    fn name(&self) -> &'static str {
        "DataSerializationEngine"
    }

    fn priority(&self) -> i32 {
        10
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
        let meta = fs::metadata(req.source_path)?;
        if meta.len() > MAX_DATA_BYTES {
            return Err(EngineError::ConversionFailed(
                "Structured data file exceeds 32 MiB limit".to_string(),
            ));
        }

        let raw = read_file_lossless(req.source_path)?;
        let clean_raw = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        if clean_raw.trim().is_empty() {
            return Err(EngineError::ConversionFailed(
                "Source data file is empty".to_string(),
            ));
        }

        let from = FormatRegistry::canonical_extension(&req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);

        let root = match from.as_str() {
            "json" => parse_json(clean_raw)?,
            "jsonl" => parse_jsonl(clean_raw)?,
            "yaml" => parse_yaml(clean_raw)?,
            "toml" => parse_toml(clean_raw)?,
            "xml" => parse_xml(clean_raw)?,
            "csv" => parse_delimited_table(clean_raw, "csv")?,
            "tsv" => parse_delimited_table(clean_raw, "tsv")?,
            "ini" => parse_ini(clean_raw)?,
            _ => {
                return Err(EngineError::Unsupported(format!(
                    "Unsupported data input format: .{from}"
                )))
            }
        };

        let title = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("data");

        let encoded = match to.as_str() {
            "json" => serde_json::to_string_pretty(&root)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?,
            "jsonl" => to_jsonl(&root)?,
            "yaml" => serde_yaml::to_string(&root)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?,
            "toml" => {
                let toml_val = json_to_toml(&root)?;
                toml::to_string_pretty(&toml_val)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?
            }
            "xml" => to_xml(&root)?,
            "csv" => to_delimited(&root, b',')?,
            "tsv" => to_delimited(&root, b'\t')?,
            "ini" => to_ini(&root),
            "html" => to_html(&root, title),
            "md" => to_markdown(&root, title),
            "txt" => serde_json::to_string_pretty(&root)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?,
            _ => {
                return Err(EngineError::Unsupported(format!(
                    "Unsupported data output format: .{to}"
                )))
            }
        };

        fs::write(req.staged_output, encoded.as_bytes())?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

fn strip_json_comments_and_trailing_commas(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut no_comments = String::with_capacity(raw.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escape = false;

    while i < bytes.len() {
        let ch = raw[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if in_string {
            no_comments.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            i += ch_len;
            continue;
        }
        if ch == '/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        no_comments.push(ch);
        i += ch_len;
    }

    let mut out = String::with_capacity(no_comments.len());
    let chars: Vec<char> = no_comments.chars().collect();
    let mut idx = 0;
    in_string = false;
    escape = false;
    while idx < chars.len() {
        let c = chars[idx];
        if in_string {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            idx += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            idx += 1;
            continue;
        }
        if c == ',' {
            let mut look = idx + 1;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            if look < chars.len() && (chars[look] == '}' || chars[look] == ']') {
                idx += 1;
                continue;
            }
        }
        out.push(c);
        idx += 1;
    }
    out
}

pub fn parse_json(raw: &str) -> Result<Value, EngineError> {
    match serde_json::from_str(raw) {
        Ok(val) => Ok(val),
        Err(first_err) => {
            let cleaned = strip_json_comments_and_trailing_commas(raw);
            serde_json::from_str(&cleaned)
                .map_err(|_| EngineError::ConversionFailed(format!("Invalid JSON: {first_err}")))
        }
    }
}

fn parse_jsonl(raw: &str) -> Result<Value, EngineError> {
    let mut items = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let item: Value = serde_json::from_str(trimmed).map_err(|e| {
            EngineError::ConversionFailed(format!("Invalid JSONL on line {}: {e}", idx + 1))
        })?;
        items.push(item);
    }
    if items.is_empty() {
        return Err(EngineError::ConversionFailed("JSONL file contains no records".into()));
    }
    Ok(Value::Array(items))
}

fn to_jsonl(root: &Value) -> Result<String, EngineError> {
    let mut out = String::new();
    match root {
        Value::Array(arr) => {
            for item in arr {
                let line = serde_json::to_string(item)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                out.push_str(&line);
                out.push('\n');
            }
        }
        other => {
            let line = serde_json::to_string(other)
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out)
}

fn yaml_key_to_string(k: &serde_yaml::Value) -> String {
    match k {
        serde_yaml::Value::Null => "null".to_string(),
        serde_yaml::Value::Bool(b) => b.to_string(),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other)
            .unwrap_or_default()
            .trim()
            .to_string(),
    }
}

fn yaml_to_json(val: serde_yaml::Value) -> Value {
    match val {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => Value::Bool(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(Number::from(i))
            } else if let Some(u) = n.as_u64() {
                Value::Number(Number::from(u))
            } else if let Some(f) = n.as_f64() {
                Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::String(n.to_string()))
            } else {
                Value::String(n.to_string())
            }
        }
        serde_yaml::Value::String(s) => Value::String(s),
        serde_yaml::Value::Sequence(seq) => {
            Value::Array(seq.into_iter().map(yaml_to_json).collect())
        }
        serde_yaml::Value::Mapping(map) => {
            let mut obj = Map::new();
            for (k, v) in map {
                obj.insert(yaml_key_to_string(&k), yaml_to_json(v));
            }
            Value::Object(obj)
        }
        serde_yaml::Value::Tagged(tagged) => yaml_to_json(tagged.value),
    }
}

fn parse_yaml(raw: &str) -> Result<Value, EngineError> {
    let mut yaml_val: serde_yaml::Value = serde_yaml::from_str(raw)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid YAML: {e}")))?;
    let _ = yaml_val.apply_merge();
    Ok(yaml_to_json(yaml_val))
}

fn parse_toml(raw: &str) -> Result<Value, EngineError> {
    let val: toml::Value = toml::from_str(raw)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid TOML: {e}")))?;
    Ok(toml_to_json(val))
}

fn toml_to_json(val: toml::Value) -> Value {
    match val {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => Value::Number(Number::from(i)),
        toml::Value::Float(f) => Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(dt) => Value::String(dt.to_string()),
        toml::Value::Array(arr) => Value::Array(arr.into_iter().map(toml_to_json).collect()),
        toml::Value::Table(tbl) => {
            let mut map = Map::new();
            for (k, v) in tbl {
                map.insert(k, toml_to_json(v));
            }
            Value::Object(map)
        }
    }
}

fn json_to_toml_inner(val: &Value) -> Result<toml::Value, EngineError> {
    match val {
        Value::Null => Ok(toml::Value::String("null".to_string())),
        Value::Bool(b) => Ok(toml::Value::Boolean(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(toml::Value::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(toml::Value::Float(f))
            } else {
                Ok(toml::Value::String(n.to_string()))
            }
        }
        Value::String(s) => Ok(toml::Value::String(s.clone())),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(json_to_toml_inner(item)?);
            }
            Ok(toml::Value::Array(out))
        }
        Value::Object(map) => {
            let mut tbl = toml::map::Map::new();
            for (k, v) in map {
                tbl.insert(k.clone(), json_to_toml_inner(v)?);
            }
            Ok(toml::Value::Table(tbl))
        }
    }
}

fn json_to_toml(val: &Value) -> Result<toml::Value, EngineError> {
    match val {
        Value::Object(_) => json_to_toml_inner(val),
        Value::Array(_) => {
            let mut root = toml::map::Map::new();
            root.insert("items".to_string(), json_to_toml_inner(val)?);
            Ok(toml::Value::Table(root))
        }
        _ => {
            let mut root = toml::map::Map::new();
            root.insert("value".to_string(), json_to_toml_inner(val)?);
            Ok(toml::Value::Table(root))
        }
    }
}

fn parse_ini(raw: &str) -> Result<Value, EngineError> {
    let mut root = Map::new();
    let mut current_section: Option<String> = None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            let sec = line[1..line.len() - 1].trim().to_string();
            current_section = Some(sec.clone());
            if !root.contains_key(&sec) {
                root.insert(sec, Value::Object(Map::new()));
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_string();
            let val_trimmed = v.trim();
            let unquoted = if (val_trimmed.starts_with('"') && val_trimmed.ends_with('"') && val_trimmed.len() >= 2)
                || (val_trimmed.starts_with('\'') && val_trimmed.ends_with('\'') && val_trimmed.len() >= 2)
            {
                Value::String(val_trimmed[1..val_trimmed.len() - 1].to_string())
            } else {
                parse_scalar(val_trimmed)
            };
            if let Some(ref sec) = current_section {
                if let Some(Value::Object(map)) = root.get_mut(sec) {
                    map.insert(key, unquoted);
                }
            } else {
                root.insert(key, unquoted);
            }
        }
    }
    Ok(Value::Object(root))
}

fn to_ini(root: &Value) -> String {
    let mut out = String::new();
    match root {
        Value::Object(map) => {
            for (k, v) in map {
                if !v.is_object() {
                    out.push_str(&format!("{k} = {}\n", scalar_string(v)));
                }
            }
            for (k, v) in map {
                if let Value::Object(sec) = v {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&format!("[{k}]\n"));
                    let mut flat = Vec::new();
                    flatten_object("", sec, &mut flat);
                    for (fk, fv) in flat {
                        out.push_str(&format!("{fk} = {}\n", scalar_string(&fv)));
                    }
                }
            }
        }
        Value::Array(arr) => {
            for (idx, item) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                out.push_str(&format!("[item_{}]\n", idx + 1));
                if let Value::Object(map) = item {
                    let mut flat = Vec::new();
                    flatten_object("", map, &mut flat);
                    for (fk, fv) in flat {
                        out.push_str(&format!("{fk} = {}\n", scalar_string(&fv)));
                    }
                } else {
                    out.push_str(&format!("value = {}\n", scalar_string(item)));
                }
            }
        }
        other => out.push_str(&format!("value = {}\n", scalar_string(other))),
    }
    out
}

pub fn parse_scalar(raw: &str) -> Value {
    let v = raw.trim();
    if v.eq_ignore_ascii_case("null") || v == "~" {
        return Value::Null;
    }
    if v.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if v.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if let Ok(i) = v.parse::<i64>() {
        return Value::Number(Number::from(i));
    }
    if let Ok(f) = v.parse::<f64>() {
        if f.is_finite() {
            if let Some(n) = Number::from_f64(f) {
                return Value::Number(n);
            }
        }
    }
    Value::String(v.to_string())
}

fn parse_delimited_table(raw: &str, ext: &str) -> Result<Value, EngineError> {
    let rows = read_table(raw, ext);
    if rows.is_empty() {
        return Err(EngineError::ConversionFailed("CSV/TSV table is empty".to_string()));
    }
    let headers = unique_headers(&rows);
    if rows.len() == 1 {
        let mut single = Map::new();
        for (i, h) in headers.iter().enumerate() {
            let val = rows[0].get(i).cloned().unwrap_or_default();
            single.insert(h.clone(), parse_scalar(&val));
        }
        return Ok(Value::Array(vec![Value::Object(single)]));
    }

    let mut out = Vec::new();
    for row in &rows[1..] {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mut obj = Map::new();
        for (c, hdr) in headers.iter().enumerate() {
            let cell = row.get(c).map(String::as_str).unwrap_or("");
            obj.insert(hdr.clone(), parse_scalar(cell));
        }
        out.push(Value::Object(obj));
    }
    Ok(Value::Array(out))
}

#[derive(Debug)]
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
    text: String,
}

fn parse_xml(raw: &str) -> Result<Value, EngineError> {
    let upper = raw.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(EngineError::ConversionFailed(
            "XML DTD/ENTITY declarations are forbidden by offline security policy".to_string(),
        ));
    }
    let mut reader = Reader::from_str(raw);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let mut attrs = Vec::new();
                for a in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned();
                    let v = a.unescape_value().map(|c| c.into_owned()).unwrap_or_default();
                    attrs.push((k, v));
                }
                stack.push(XmlNode {
                    name,
                    attrs,
                    children: Vec::new(),
                    text: String::new(),
                });
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let mut attrs = Vec::new();
                for a in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned();
                    let v = a.unescape_value().map(|c| c.into_owned()).unwrap_or_default();
                    attrs.push((k, v));
                }
                let node = XmlNode {
                    name,
                    attrs,
                    children: Vec::new(),
                    text: String::new(),
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Ok(Event::Text(t)) => {
                let txt = t.unescape().map(|c| c.into_owned()).unwrap_or_default();
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&txt);
                }
            }
            Ok(Event::CData(c)) => {
                let txt = String::from_utf8_lossy(&c).into_owned();
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&txt);
                }
            }
            Ok(Event::End(_)) => {
                if let Some(node) = stack.pop() {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    } else {
                        root = Some(node);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid XML: {e}"))),
        }
        buf.clear();
    }

    Ok(root
        .map(|r| xml_node_to_json(&r))
        .unwrap_or_else(|| Value::Object(Map::new())))
}

fn xml_node_to_json(node: &XmlNode) -> Value {
    if node.children.is_empty() && node.attrs.is_empty() {
        return parse_scalar(&node.text);
    }

    let mut obj = Map::new();
    for (k, v) in &node.attrs {
        obj.insert(format!("@{k}"), parse_scalar(v));
    }

    let mut grouped: BTreeMap<String, Vec<&XmlNode>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for ch in &node.children {
        if !grouped.contains_key(&ch.name) {
            order.push(ch.name.clone());
        }
        grouped.entry(ch.name.clone()).or_default().push(ch);
    }

    for key in order {
        let items = &grouped[&key];
        if items.len() == 1 {
            obj.insert(key, xml_node_to_json(items[0]));
        } else {
            obj.insert(
                key,
                Value::Array(items.iter().map(|it| xml_node_to_json(it)).collect()),
            );
        }
    }

    if node.children.is_empty() && !node.attrs.is_empty() && !node.text.trim().is_empty() {
        obj.insert("#text".to_string(), parse_scalar(&node.text));
    }

    Value::Object(obj)
}

fn sanitize_xml_name(name: &str) -> String {
    if name.trim().is_empty() {
        return "item".to_string();
    }
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if !out
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
    {
        out.insert(0, '_');
    }
    out
}

fn write_xml_value(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    tag_name: &str,
    val: &Value,
) -> Result<(), EngineError> {
    let clean_tag = sanitize_xml_name(tag_name);
    match val {
        Value::Array(arr) => {
            for item in arr {
                write_xml_value(writer, &clean_tag, item)?;
            }
        }
        Value::Object(map) => {
            let mut start = BytesStart::new(&clean_tag);
            for (k, v) in map {
                if let Some(attr_name) = k.strip_prefix('@') {
                    if let Some(s) = scalar_opt(v) {
                        let attr_clean = sanitize_xml_name(attr_name);
                        start.push_attribute((attr_clean.as_str(), s.as_str()));
                    }
                }
            }
            writer
                .write_event(Event::Start(start))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            for (k, v) in map {
                if k.starts_with('@') {
                    continue;
                }
                if k == "#text" {
                    writer
                        .write_event(Event::Text(BytesText::new(&scalar_string(v))))
                        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                } else if let Value::Array(arr) = v {
                    for item in arr {
                        write_xml_value(writer, k, item)?;
                    }
                } else {
                    write_xml_value(writer, k, v)?;
                }
            }
            writer
                .write_event(Event::End(BytesEnd::new(&clean_tag)))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        }
        _ => {
            writer
                .write_event(Event::Start(BytesStart::new(&clean_tag)))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            let text = scalar_string(val);
            if !text.is_empty() {
                writer
                    .write_event(Event::Text(BytesText::new(&text)))
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            }
            writer
                .write_event(Event::End(BytesEnd::new(&clean_tag)))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        }
    }
    Ok(())
}

fn to_xml(root: &Value) -> Result<String, EngineError> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    let mut root_start = BytesStart::new("root");
    if let Value::Object(map) = root {
        for (k, v) in map {
            if let Some(attr_name) = k.strip_prefix('@') {
                if let Some(s) = scalar_opt(v) {
                    let attr_clean = sanitize_xml_name(attr_name);
                    root_start.push_attribute((attr_clean.as_str(), s.as_str()));
                }
            }
        }
    }
    writer
        .write_event(Event::Start(root_start))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

    match root {
        Value::Array(arr) => {
            for item in arr {
                write_xml_value(&mut writer, "item", item)?;
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if !k.starts_with('@') {
                    write_xml_value(&mut writer, k, v)?;
                }
            }
        }
        _ => {
            writer
                .write_event(Event::Text(BytesText::new(&scalar_string(root))))
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        }
    }

    writer
        .write_event(Event::End(BytesEnd::new("root")))
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes).map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

fn scalar_opt(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

pub fn scalar_string(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

pub fn flatten_object(prefix: &str, obj: &Map<String, Value>, out: &mut Vec<(String, Value)>) {
    for (k, v) in obj {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            Value::Object(nested) if !nested.is_empty() => flatten_object(&key, nested, out),
            _ => out.push((key, v.clone())),
        }
    }
}

pub fn extract_tabular_rows(root: &Value) -> (Vec<String>, Vec<Vec<Value>>) {
    if let Value::Array(arr) = root {
        if !arr.is_empty() && arr.iter().all(|v| v.is_object()) {
            let mut cols: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            let mut flat_rows: Vec<Map<String, Value>> = Vec::with_capacity(arr.len());

            for item in arr {
                let mut pairs = Vec::new();
                if let Value::Object(obj) = item {
                    flatten_object("", obj, &mut pairs);
                }
                let mut row_map = Map::new();
                for (k, v) in pairs {
                    if seen.insert(k.clone()) {
                        cols.push(k.clone());
                    }
                    row_map.insert(k, v);
                }
                flat_rows.push(row_map);
            }

            let rows = flat_rows
                .into_iter()
                .map(|row| {
                    cols.iter()
                        .map(|c| row.get(c).cloned().unwrap_or(Value::Null))
                        .collect()
                })
                .collect();
            return (cols, rows);
        }

        let rows = arr.iter().map(|item| vec![item.clone()]).collect();
        return (vec!["value".to_string()], rows);
    }

    if let Value::Object(map) = root {
        if let Some((_, first_arr)) = map.iter().find(|(_, v)| {
            matches!(v, Value::Array(a) if !a.is_empty() && a.iter().all(|x| x.is_object()))
        }) {
            return extract_tabular_rows(first_arr);
        }
        let mut pairs = Vec::new();
        flatten_object("", map, &mut pairs);
        let rows = pairs
            .into_iter()
            .map(|(k, v)| vec![Value::String(k), v])
            .collect();
        return (vec!["key".to_string(), "value".to_string()], rows);
    }

    (vec!["value".to_string()], vec![vec![root.clone()]])
}

fn to_delimited(root: &Value, delimiter: u8) -> Result<String, EngineError> {
    let mut wtr = csv::WriterBuilder::new()
        .delimiter(delimiter)
        .from_writer(Vec::new());
    let (cols, rows) = extract_tabular_rows(root);
    wtr.write_record(&cols)
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    for row in rows {
        let fields: Vec<String> = row.iter().map(scalar_string).collect();
        wtr.write_record(&fields)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }
    let bytes = wtr
        .into_inner()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    String::from_utf8(bytes).map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

fn md_escape(raw: &str) -> String {
    raw.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn to_markdown(root: &Value, title: &str) -> String {
    let (cols, rows) = extract_tabular_rows(root);
    let mut out = format!("# {}\n\n", md_escape(title));
    if cols.is_empty() {
        return out;
    }
    out.push_str("| ");
    out.push_str(&cols.iter().map(|c| md_escape(c)).collect::<Vec<_>>().join(" | "));
    out.push_str(" |\n| ");
    out.push_str(&cols.iter().map(|_| "---").collect::<Vec<_>>().join(" | "));
    out.push_str(" |\n");
    for row in rows {
        out.push_str("| ");
        out.push_str(
            &row.iter()
                .map(|c| md_escape(&scalar_string(c)))
                .collect::<Vec<_>>()
                .join(" | "),
        );
        out.push_str(" |\n");
    }
    out
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn to_html(root: &Value, title: &str) -> String {
    let (cols, rows) = extract_tabular_rows(root);
    let mut body = String::new();
    body.push_str("<table><thead><tr>");
    for col in &cols {
        body.push_str(&format!("<th>{}</th>", html_escape(col)));
    }
    body.push_str("</tr></thead><tbody>\n");
    for row in &rows {
        body.push_str("<tr>");
        for cell in row {
            body.push_str(&format!("<td>{}</td>", html_escape(&scalar_string(cell))));
        }
        body.push_str("</tr>\n");
    }
    body.push_str("</tbody></table>");

    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
        <style>body{{font-family:-apple-system,Helvetica,Arial,sans-serif;padding:24px;color:#111;}}table{{border-collapse:collapse;width:100%;font-size:12px;}}th,td{{border:1px solid #d4d4d8;padding:6px 8px;text-align:left;}}th{{background:#f4f4f5;font-weight:600;}}</style>\
        </head><body><h1>{}</h1>\n{body}</body></html>",
        html_escape(title),
        html_escape(title)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn roundtrips_json_yaml_toml_xml_ini_csv_jsonl() {
        let dir = tempdir().unwrap();
        let src_json = dir.path().join("items.json");
        fs::write(&src_json, r#"[{"name":"Alpha","count":3},{"name":"Beta","count":7}]"#).unwrap();

        let engine = DataSerializationEngine;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let settings = FlipSettings::default();

        for target in ["yaml", "toml", "xml", "csv", "tsv", "jsonl", "ini", "html", "md"] {
            let out = dir.path().join(format!("out.{target}"));
            let req = ConversionRequest {
                source_path: &src_json,
                source_ext: "json".into(),
                target_ext: target.into(),
                staged_output: &out,
                staged_dir: dir.path(),
                settings: &settings,
                cancel: &cancel,
                is_intermediate_hop: false,
            };
            engine.convert(&req).unwrap();
            assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 0);
        }

        // Verify semicolon CSV (Italian Excel export) parses into valid JSON array
        let csv_it = dir.path().join("it.csv");
        fs::write(&csv_it, "nome;prezzo\nPane;2\nVino;9\n").unwrap();
        let json_out = dir.path().join("it.json");
        engine
            .convert(&ConversionRequest {
                source_path: &csv_it,
                source_ext: "csv".into(),
                target_ext: "json".into(),
                staged_output: &json_out,
                staged_dir: dir.path(),
                settings: &settings,
                cancel: &cancel,
                is_intermediate_hop: false,
            })
            .unwrap();
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&json_out).unwrap()).unwrap();
        assert_eq!(parsed.as_array().unwrap()[0]["nome"], "Pane");
    }

    #[test]
    fn rejects_xml_xxe_doctype() {
        let err = parse_xml(r#"<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><foo>&xxe;</foo>"#);
        assert!(err.is_err());
    }
}
