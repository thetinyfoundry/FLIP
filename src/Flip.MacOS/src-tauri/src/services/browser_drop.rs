use crate::core::flip_settings::{FlipSettings, OutputDirectoryMode};
use crate::core::format_registry::FormatRegistry;
use crate::engines::bridge;
use base64::Engine as _;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use uuid::Uuid;

const MAX_BROWSER_DOWNLOAD_BYTES: u64 = 250 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const CURL_BIN: &str = "/usr/bin/curl";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDropCandidate {
    pub raw_uri: String,
    pub guessed_extension: String,
    pub suggested_file_name: String,
    pub is_data_uri: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserMaterializedItem {
    pub success: bool,
    pub local_file_path: String,
    pub effective_extension: String,
    pub error_message: Option<String>,
}

fn img_src_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<img\b[^>]*?[^a-zA-Z0-9_-]src\s*=\s*(?:"([^"]+)"|'([^']+)')"#)
            .expect("valid img src regex")
    })
}

fn source_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?im)^SourceURL:(.+)$").expect("valid SourceURL regex"))
}

pub fn inspect_drag_pasteboard() -> Option<BrowserDropCandidate> {
    let inspected = bridge::browser_drag_inspect().ok()?;
    if !inspected.ok {
        return None;
    }
    inspect_browser_payload(&inspected.html, &inspected.url, &inspected.text)
}

pub fn inspect_browser_payload(
    html: &str,
    url: &str,
    text: &str,
) -> Option<BrowserDropCandidate> {
    // 1. Prioritize <img src="..."> in dragged HTML over anchor URLs
    if !html.trim().is_empty() {
        if let Some(caps) = img_src_regex().captures(html) {
            let raw_attr = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map(|m| m.as_str().trim())
                .unwrap_or("");
            let mut src = decode_basic_html_entities(raw_attr);
            if !src.is_empty() {
                if !starts_with_scheme(&src) {
                    if let Some(base_caps) = source_url_regex().captures(html) {
                        if let Some(base) = base_caps.get(1) {
                            if let Some(resolved) = resolve_relative_url(base.as_str().trim(), &src)
                            {
                                src = resolved;
                            }
                        }
                    } else if !url.trim().is_empty() {
                        if let Some(resolved) = resolve_relative_url(url.trim(), &src) {
                            src = resolved;
                        }
                    }
                }
                if let Some(cand) = classify_uri(&src) {
                    return Some(cand);
                }
            }
        }
    }

    // 2. Check explicit pasteboard URL
    if !url.trim().is_empty() {
        if let Some(cand) = classify_uri(url.trim()) {
            return Some(cand);
        }
    }

    // 3. Fallback: inspect text lines for http(s) or data: URI
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(cand) = classify_uri(trimmed) {
            return Some(cand);
        }
    }

    None
}

pub fn classify_uri(raw: &str) -> Option<BrowserDropCandidate> {
    let trimmed = raw.trim();
    if trimmed.len() < 8 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("data:") {
        let (mime, ext) = parse_data_uri_header(trimmed)?;
        let _ = mime;
        return Some(BrowserDropCandidate {
            raw_uri: trimmed.to_string(),
            guessed_extension: ext.clone(),
            suggested_file_name: format!("browser_image.{ext}"),
            is_data_uri: true,
        });
    }

    if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = parse_http_url(trimmed)?;
        let (name, ext) = guess_name_and_ext_from_path(&parsed.path);
        return Some(BrowserDropCandidate {
            raw_uri: trimmed.to_string(),
            guessed_extension: ext.clone(),
            suggested_file_name: sanitize_file_name(&name, &ext),
            is_data_uri: false,
        });
    }

    None
}

pub fn materialize_candidate(
    candidate: &BrowserDropCandidate,
    staging_dir: &Path,
    cancel: &AtomicBool,
) -> BrowserMaterializedItem {
    if cancel.load(Ordering::Relaxed) {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some("Cancelled".into()),
        };
    }
    if let Err(e) = fs::create_dir_all(staging_dir) {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some(e.to_string()),
        };
    }

    if candidate.is_data_uri {
        return materialize_data_uri(candidate, staging_dir);
    }

    materialize_http_url(candidate, staging_dir, cancel)
}

fn materialize_data_uri(
    candidate: &BrowserDropCandidate,
    staging_dir: &Path,
) -> BrowserMaterializedItem {
    let Some(comma_idx) = candidate.raw_uri.find(',') else {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some("Invalid data URI: missing comma separator.".into()),
        };
    };
    let header = &candidate.raw_uri[..comma_idx];
    let payload = &candidate.raw_uri[comma_idx + 1..];

    let bytes = if header.to_ascii_lowercase().contains(";base64") {
        let clean: String = payload.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        match base64::engine::general_purpose::STANDARD.decode(&clean) {
            Ok(b) => b,
            Err(e) => {
                return BrowserMaterializedItem {
                    success: false,
                    local_file_path: String::new(),
                    effective_extension: candidate.guessed_extension.clone(),
                    error_message: Some(format!("Invalid base64 data URI: {e}")),
                }
            }
        }
    } else {
        percent_decode_bytes(payload)
    };

    if bytes.is_empty() {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some("Empty data URI payload.".into()),
        };
    }
    if bytes.len() as u64 > MAX_BROWSER_DOWNLOAD_BYTES {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some("Data URI exceeds 250 MB safety limit.".into()),
        };
    }

    let safe_name = sanitize_file_name(&candidate.suggested_file_name, &candidate.guessed_extension);
    let mut target = staging_dir.join(&safe_name);
    if target.exists() {
        let stem = Path::new(&safe_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("browser_image");
        target = staging_dir.join(format!(
            "{stem}_{}.{}",
            &Uuid::new_v4().simple().to_string()[..8],
            candidate.guessed_extension
        ));
    }

    match fs::write(&target, &bytes) {
        Ok(()) => BrowserMaterializedItem {
            success: true,
            local_file_path: target.to_string_lossy().into_owned(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: None,
        },
        Err(e) => BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some(e.to_string()),
        },
    }
}

fn materialize_http_url(
    candidate: &BrowserDropCandidate,
    staging_dir: &Path,
    cancel: &AtomicBool,
) -> BrowserMaterializedItem {
    let mut current_url = candidate.raw_uri.clone();
    let temp_dir = staging_dir.join(format!(".dl_{}", Uuid::new_v4().simple()));
    if let Err(e) = fs::create_dir_all(&temp_dir) {
        return BrowserMaterializedItem {
            success: false,
            local_file_path: String::new(),
            effective_extension: candidate.guessed_extension.clone(),
            error_message: Some(e.to_string()),
        };
    }
    let headers_path = temp_dir.join("headers.txt");
    let body_path = temp_dir.join("body.bin");

    let mut effective_ext = candidate.guessed_extension.clone();
    let mut final_result: Option<BrowserMaterializedItem> = None;

    for _hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Relaxed) {
            final_result = Some(BrowserMaterializedItem {
                success: false,
                local_file_path: String::new(),
                effective_extension: effective_ext.clone(),
                error_message: Some("Cancelled".into()),
            });
            break;
        }

        let resolved = match validate_and_resolve_public_url(&current_url) {
            Ok(r) => r,
            Err(err) => {
                final_result = Some(BrowserMaterializedItem {
                    success: false,
                    local_file_path: String::new(),
                    effective_extension: effective_ext.clone(),
                    error_message: Some(err),
                });
                break;
            }
        };

        let _ = fs::remove_file(&headers_path);
        let _ = fs::remove_file(&body_path);

        let resolve_arg = format!("{}:{}:{}", resolved.host, resolved.port, resolved.addr.ip());
        let output = Command::new(CURL_BIN)
            .args([
                "-sS",
                "--proto",
                "=http,https",
                "--max-time",
                "30",
                "--max-filesize",
                &MAX_BROWSER_DOWNLOAD_BYTES.to_string(),
                "--user-agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X) FLIP/1.0",
                "--resolve",
                &resolve_arg,
                "-D",
                headers_path.to_string_lossy().as_ref(),
                "-o",
                body_path.to_string_lossy().as_ref(),
                "-w",
                "%{http_code}",
                &current_url,
            ])
            .stdin(Stdio::null())
            .output();

        let out = match output {
            Ok(o) => o,
            Err(e) => {
                final_result = Some(BrowserMaterializedItem {
                    success: false,
                    local_file_path: String::new(),
                    effective_extension: effective_ext.clone(),
                    error_message: Some(format!("Download failed: {e}")),
                });
                break;
            }
        };

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            final_result = Some(BrowserMaterializedItem {
                success: false,
                local_file_path: String::new(),
                effective_extension: effective_ext.clone(),
                error_message: Some(if stderr.is_empty() {
                    "HTTP download failed".into()
                } else {
                    stderr
                }),
            });
            break;
        }

        let status_code: u16 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0);
        let headers_text = fs::read_to_string(&headers_path).unwrap_or_default();

        if (300..400).contains(&status_code) {
            if let Some(location) = extract_header(&headers_text, "location") {
                if let Some(next_url) = resolve_relative_url(&current_url, &location) {
                    current_url = next_url;
                    continue;
                }
            }
            final_result = Some(BrowserMaterializedItem {
                success: false,
                local_file_path: String::new(),
                effective_extension: effective_ext.clone(),
                error_message: Some(format!("HTTP redirect {status_code} missing valid Location")),
            });
            break;
        }

        if !(200..300).contains(&status_code) {
            final_result = Some(BrowserMaterializedItem {
                success: false,
                local_file_path: String::new(),
                effective_extension: effective_ext.clone(),
                error_message: Some(format!("HTTP status {status_code}")),
            });
            break;
        }

        if let Some(ct) = extract_header(&headers_text, "content-type") {
            let mime = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            if let Some(mime_ext) = map_mime_to_extension(&mime) {
                if (effective_ext.eq_ignore_ascii_case("png") && mime_ext != "png")
                    || FormatRegistry::find(&mime_ext).is_some()
                {
                    effective_ext = mime_ext;
                }
            }
        }
        if effective_ext.trim().is_empty() {
            effective_ext = "bin".to_string();
        }

        let meta_len = fs::metadata(&body_path).map(|m| m.len()).unwrap_or(0);
        if meta_len == 0 || meta_len > MAX_BROWSER_DOWNLOAD_BYTES {
            final_result = Some(BrowserMaterializedItem {
                success: false,
                local_file_path: String::new(),
                effective_extension: effective_ext.clone(),
                error_message: Some("Downloaded payload is empty or exceeds size limit.".into()),
            });
            break;
        }

        let stem = Path::new(&candidate.suggested_file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("browser_media");
        let file_name = sanitize_file_name(&format!("{stem}.{effective_ext}"), &effective_ext);
        let mut target = staging_dir.join(&file_name);
        if target.exists() {
            target = staging_dir.join(format!(
                "{stem}_{}.{}",
                &Uuid::new_v4().simple().to_string()[..8],
                effective_ext
            ));
        }

        match fs::rename(&body_path, &target).or_else(|_| copy_file_exact(&body_path, &target)) {
            Ok(()) => {
                final_result = Some(BrowserMaterializedItem {
                    success: true,
                    local_file_path: target.to_string_lossy().into_owned(),
                    effective_extension: effective_ext.clone(),
                    error_message: None,
                });
            }
            Err(e) => {
                final_result = Some(BrowserMaterializedItem {
                    success: false,
                    local_file_path: String::new(),
                    effective_extension: effective_ext.clone(),
                    error_message: Some(e.to_string()),
                });
            }
        }
        break;
    }

    let _ = fs::remove_dir_all(&temp_dir);

    final_result.unwrap_or(BrowserMaterializedItem {
        success: false,
        local_file_path: String::new(),
        effective_extension: effective_ext,
        error_message: Some("Too many HTTP redirects".into()),
    })
}

pub fn effective_output_settings(settings: &FlipSettings) -> FlipSettings {
    let mut copy = settings.clone();
    if copy.output_mode == OutputDirectoryMode::SameAsSource {
        copy.output_mode = OutputDirectoryMode::CustomFolder;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let target = home
            .as_ref()
            .map(|h| h.join("Downloads"))
            .filter(|p| p.is_dir())
            .or_else(|| home.as_ref().map(|h| h.join("Desktop")))
            .unwrap_or_else(std::env::temp_dir);
        copy.custom_output_folder = Some(target.to_string_lossy().into_owned());
    }
    copy.replace_original = false;
    copy
}

#[derive(Debug, Clone)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedPublicUrl {
    pub host: String,
    pub port: u16,
    pub addr: SocketAddr,
}

pub fn parse_http_url(raw: &str) -> Option<ParsedUrl> {
    let lower = raw.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        ("https".to_string(), &raw[8..])
    } else if lower.starts_with("http://") {
        ("http".to_string(), &raw[7..])
    } else {
        return None;
    };

    let (authority, path_part) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let h = &authority[1..end];
        let after = &authority[end + 1..];
        let p = if after.is_empty() {
            if scheme == "https" { 443 } else { 80 }
        } else {
            let port_str = after.strip_prefix(':')?;
            port_str.parse::<u16>().ok()?
        };
        (h.to_string(), p)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return None;
        }
        (h.to_string(), port_str.parse::<u16>().ok()?)
    } else {
        (
            authority.to_string(),
            if scheme == "https" { 443 } else { 80 },
        )
    };

    if host.is_empty() {
        return None;
    }

    let clean_path = path_part.split(['?', '#']).next().unwrap_or("/").to_string();
    Some(ParsedUrl {
        scheme,
        host,
        port,
        path: clean_path,
    })
}

pub fn validate_and_resolve_public_url(raw: &str) -> Result<ResolvedPublicUrl, String> {
    let parsed = parse_http_url(raw).ok_or_else(|| "Unsupported or malformed URL".to_string())?;
    let host_lower = parsed.host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(format!("Blocked local/internal host: {}", parsed.host));
    }

    if let Ok(ip) = parsed.host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(format!("Blocked private or reserved IP: {ip}"));
        }
        return Ok(ResolvedPublicUrl {
            host: parsed.host,
            port: parsed.port,
            addr: SocketAddr::new(ip, parsed.port),
        });
    }

    let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {}: {e}", parsed.host))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("No DNS addresses resolved for {}", parsed.host));
    }
    for a in &addrs {
        if !is_public_ip(a.ip()) {
            return Err(format!(
                "Blocked DNS target resolving to private/local IP: {}",
                a.ip()
            ));
        }
    }
    Ok(ResolvedPublicUrl {
        host: parsed.host,
        port: parsed.port,
        addr: addrs[0],
    })
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
    {
        return false;
    }
    // 100.64.0.0/10 CGNAT & 198.18.0.0/15 benchmarking
    if o[0] == 100 && (64..=127).contains(&o[1]) {
        return false;
    }
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    let segs = ip.segments();
    // fe80::/10 link-local
    if (segs[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    // fc00::/7 ULA
    if (segs[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    true
}

fn starts_with_scheme(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("data:")
}

fn resolve_relative_url(base: &str, rel: &str) -> Option<String> {
    if starts_with_scheme(rel) {
        return Some(rel.to_string());
    }
    let parsed = parse_http_url(base)?;
    let port_suffix = match (parsed.scheme.as_str(), parsed.port) {
        ("https", 443) | ("http", 80) => String::new(),
        (_, p) => format!(":{p}"),
    };
    let origin = format!("{}://{}{}", parsed.scheme, parsed.host, port_suffix);
    if let Some(after_slashes) = rel.strip_prefix("//") {
        return Some(format!("{}:://{after_slashes}", parsed.scheme).replace(":://", "://"));
    }
    if rel.starts_with('/') {
        return Some(format!("{origin}{rel}"));
    }
    let base_dir = parsed
        .path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    Some(format!("{origin}{base_dir}/{rel}"))
}

fn parse_data_uri_header(uri: &str) -> Option<(String, String)> {
    let comma = uri.find(',')?;
    let meta = &uri[5..comma];
    let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if mime.is_empty() {
        return Some(("text/plain".to_string(), "txt".to_string()));
    }
    let ext = map_mime_to_extension(&mime)
        .or_else(|| mime.split('/').nth(1).map(map_subtype_ext))
        .unwrap_or_else(|| "png".to_string());
    Some((mime, ext))
}

fn map_subtype_ext(sub: &str) -> String {
    match sub.to_ascii_lowercase().as_str() {
        "jpeg" => "jpg".into(),
        "svg+xml" => "svg".into(),
        "x-icon" | "vnd.microsoft.icon" => "ico".into(),
        "x-ms-bmp" => "bmp".into(),
        other => other.to_string(),
    }
}

pub fn map_mime_to_extension(media_type: &str) -> Option<String> {
    let norm = media_type.trim().to_ascii_lowercase();
    let mapped = match norm.as_str() {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/svg+xml" => Some("svg"),
        "image/bmp" | "image/x-ms-bmp" => Some("bmp"),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some("ico"),
        "image/avif" => Some("avif"),
        "image/tiff" => Some("tiff"),
        "image/heic" => Some("heic"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "video/x-matroska" => Some("mkv"),
        "video/quicktime" => Some("mov"),
        "video/x-msvideo" => Some("avi"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" => Some("wav"),
        "audio/ogg" | "application/ogg" => Some("ogg"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/aac" => Some("aac"),
        "application/pdf" => Some("pdf"),
        "application/zip" => Some("zip"),
        _ => None,
    };
    if let Some(m) = mapped {
        return Some(m.to_string());
    }
    FormatRegistry::all()
        .iter()
        .find(|d| d.mime_type.eq_ignore_ascii_case(&norm))
        .map(|d| d.extension.to_string())
}

fn guess_name_and_ext_from_path(path: &str) -> (String, String) {
    let last_seg = path.rsplit('/').next().unwrap_or("");
    let base = if last_seg.is_empty() {
        "browser_media"
    } else {
        last_seg
    };
    if let Some((_, raw_ext)) = base.rsplit_once('.') {
        let canon = FormatRegistry::canonical_extension(raw_ext);
        if !canon.is_empty() && canon.len() <= 8 {
            return (base.to_string(), canon);
        }
    }
    (format!("{base}.png"), "png".to_string())
}

fn sanitize_file_name(raw: &str, fallback_ext: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = clean.trim_matches('.').trim();
    if trimmed.is_empty() {
        return format!("media.{fallback_ext}");
    }
    if Path::new(trimmed).extension().is_none() {
        format!("{trimmed}.{fallback_ext}")
    } else {
        trimmed.to_string()
    }
}

fn decode_basic_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn extract_header(headers_text: &str, name: &str) -> Option<String> {
    let needle = format!("{}:", name.to_ascii_lowercase());
    let mut last_val = None;
    for line in headers_text.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_lowercase().starts_with(&needle) {
            last_val = Some(trimmed[needle.len()..].trim().to_string());
        }
    }
    last_val
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn copy_file_exact(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut reader = File::open(src)?;
    let mut writer = File::create(dst)?;
    let mut buf = [0u8; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
    }
    writer.sync_all()
}
