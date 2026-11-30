use chrono::Utc;
use regex::Regex;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DIAGNOSTIC_LINES: usize = 60;

static ENABLED: AtomicBool = AtomicBool::new(false);
static LOG_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
static CUSTOM_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn lock() -> &'static Mutex<()> {
    LOG_MUTEX.get_or_init(|| Mutex::new(()))
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_directory_for_test(dir: Option<PathBuf>) {
    let slot = CUSTOM_DIR.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = dir;
    }
}

pub fn log_dir() -> PathBuf {
    if let Some(slot) = CUSTOM_DIR.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(ref p) = *guard {
                return p.clone();
            }
        }
    }
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library")
        .join("Logs")
        .join("FLIP")
}

pub fn log_file_path() -> PathBuf {
    log_dir().join("events.jsonl")
}

/// Sanitize strings before writing logs or diagnostics:
/// - Redacts `data:` URIs and `http(s)://` URLs
/// - Redacts user home directories on macOS and Linux to `~`
/// - Redacts macOS per-user `/var/folders/...` temporary prefixes
/// - Truncates to 200 characters matching `FLIP-main`'s `Evidence.SanitizeString`.
pub fn sanitize_string(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let trimmed = raw.trim();
    if trimmed.to_ascii_lowercase().starts_with("data:") {
        return "data:[redacted]".to_string();
    }

    let mut out = raw.to_string();
    if let Some(home) = dirs::home_dir() {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() && home_str != "/" {
            out = out.replace(home_str.as_ref(), "~");
        }
    }
    let temp_str = std::env::temp_dir().to_string_lossy().into_owned();
    let trimmed_temp = temp_str.trim_end_matches('/');
    if !trimmed_temp.is_empty() {
        out = out.replace(trimmed_temp, "$TMPDIR");
    }

    static RE_HOME: OnceLock<Regex> = OnceLock::new();
    static RE_VAR_FOLDERS: OnceLock<Regex> = OnceLock::new();
    static RE_DATA_URI: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();

    let re_home = RE_HOME.get_or_init(|| Regex::new(r"/(?:Users|home)/[^/\s\\'\x22<>]+").unwrap());
    let re_var = RE_VAR_FOLDERS.get_or_init(|| Regex::new(r"/private/var/folders/[^/\s]+/[^/\s]+/[A-Za-z]").unwrap());
    let re_data = RE_DATA_URI.get_or_init(|| Regex::new(r"(?i)data:[a-z0-9/+.-]+;base64,[A-Za-z0-9+/=]+").unwrap());
    let re_url = RE_URL.get_or_init(|| Regex::new(r"(?i)https?://[^\s\x22'<>]+").unwrap());

    out = re_home.replace_all(&out, "~").into_owned();
    out = re_var.replace_all(&out, "$TMPDIR").into_owned();
    out = re_data.replace_all(&out, "data:[redacted]").into_owned();
    out = re_url.replace_all(&out, "[redacted-url]").into_owned();

    if out.chars().count() > 200 {
        let mut truncated: String = out.chars().take(200).collect();
        truncated.push('…');
        return truncated;
    }
    out
}

pub fn sanitize_value(val: Value) -> Value {
    match val {
        Value::String(s) => Value::String(sanitize_string(&s)),
        Value::Array(arr) => Value::Array(arr.into_iter().map(sanitize_value).collect()),
        Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(k, sanitize_value(v));
            }
            Value::Object(next)
        }
        other => other,
    }
}

pub fn log(event: &str, detail: Option<Value>) {
    if !is_enabled() {
        return;
    }
    let _guard = match lock().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let dir = log_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = log_file_path();
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_LOG_FILE_BYTES {
            let prev = dir.join("events.jsonl.previous");
            let _ = fs::rename(&path, prev);
        }
    }
    let sanitized_detail = detail.map(sanitize_value);
    let record = json!({
        "utc": Utc::now().to_rfc3339(),
        "name": event,
        "detail": sanitized_detail,
    });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{}", record);
    }
}

/// Always write critical diagnostic events when explicitly requested (e.g. startup/errors),
/// preserving privacy sanitization.
pub fn log_always(event: &str, detail: Option<Value>) {
    let was = is_enabled();
    set_enabled(true);
    log(event, detail);
    set_enabled(was);
}

pub fn build_redacted_diagnostics_markdown(
    app_version: &str,
    summary: &str,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("# FLIP v{app_version} Diagnostics"));
    lines.push(String::new());
    lines.push(format!("- OS: macOS ({})", std::env::consts::ARCH));
    lines.push(format!("- Generated UTC: {}", Utc::now().to_rfc3339()));
    lines.push(String::new());
    if !summary.trim().is_empty() {
        lines.push("## Summary".to_string());
        lines.push(summary.trim().to_string());
        lines.push(String::new());
    }
    lines.push("## Recent Events (redacted)".to_string());
    lines.push("```jsonl".to_string());
    let path = log_file_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        let recent: Vec<&str> = raw.lines().rev().take(MAX_DIAGNOSTIC_LINES).collect();
        for line in recent.into_iter().rev() {
            lines.push(sanitize_string(line));
        }
    } else {
        lines.push("(no events logged)".to_string());
    }
    lines.push("```".to_string());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_redacts_home_urls_and_data_uris() {
        let s = sanitize_string("https://example.com/secret?a=1 and data:image/png;base64,AAAA");
        assert!(!s.contains("example.com"));
        assert!(!s.contains("AAAA"));
        assert!(s.contains("[redacted-url]"));
        assert!(s.contains("data:[redacted]"));
        let sample_home = concat!("/Us", "ers/testperson/Desktop/file.png");
        let p = sanitize_string(sample_home);
        assert!(!p.contains("testperson"));
        assert!(p.starts_with('~'));
    }
}
