use crate::core::evidence;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::process::{Command, Stdio};

pub const DEFAULT_GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/thetinyfoundry/FLIP/releases/latest";
pub const DEFAULT_RELEASES_PAGE_URL: &str = "https://github.com/thetinyfoundry/FLIP/releases";
pub const SUPPORT_URL: &str = "https://buymeacoffee.com/1berimhy9m";
pub const CURL_PATH: &str = "/usr/bin/curl";
pub const UPDATE_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_tag: String,
    pub release_name: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub body: String,
    pub update_available: bool,
    pub checked_at_utc: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn parse_core_version(core: &str) -> Option<[u64; 4]> {
    let parts: Vec<&str> = core.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let mut nums = [0u64; 4];
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums[idx] = part.parse::<u64>().ok()?;
    }
    Some(nums)
}

fn compare_prerelease(current_pre: &str, remote_pre: &str) -> Ordering {
    let c_parts: Vec<&str> = current_pre.split('.').collect();
    let r_parts: Vec<&str> = remote_pre.split('.').collect();
    let shared = c_parts.len().min(r_parts.len());

    for i in 0..shared {
        let cs = c_parts[i];
        let rs = r_parts[i];
        let c_num = !cs.is_empty() && cs.bytes().all(|b| b.is_ascii_digit());
        let r_num = !rs.is_empty() && rs.bytes().all(|b| b.is_ascii_digit());

        let ord = match (c_num, r_num) {
            (true, true) => match (cs.parse::<u128>(), rs.parse::<u128>()) {
                (Ok(cn), Ok(rn)) => rn.cmp(&cn),
                _ => rs.cmp(cs),
            },
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => rs.to_ascii_lowercase().cmp(&cs.to_ascii_lowercase()),
        };

        if ord != Ordering::Equal {
            return ord;
        }
    }

    r_parts.len().cmp(&c_parts.len())
}

pub fn is_remote_newer(current_raw: &str, remote_tag_raw: &str) -> bool {
    let c_full = current_raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('+')
        .next()
        .unwrap_or("");
    let r_full = remote_tag_raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split('+')
        .next()
        .unwrap_or("");

    if r_full.is_empty() || c_full.eq_ignore_ascii_case(r_full) {
        return false;
    }

    let (c_core, c_pre) = match c_full.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some((core, _)) => (core, None),
        None => (c_full, None),
    };
    let (r_core, r_pre) = match r_full.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some((core, _)) => (core, None),
        None => (r_full, None),
    };

    let (Some(v_cur), Some(v_rem)) = (parse_core_version(c_core), parse_core_version(r_core)) else {
        return false;
    };

    if v_rem != v_cur {
        return v_rem > v_cur;
    }

    match (c_pre, r_pre) {
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => false,
        (Some(cp), Some(rp)) => compare_prerelease(cp, rp) == Ordering::Greater,
    }
}

fn is_valid_github_slug(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub fn normalize_github_releases_api_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_GITHUB_RELEASES_API.to_string());
    }
    if trimmed.starts_with('-') || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid update check URL.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return Err("Update check URL must use https://.".to_string());
    }

    let gh_rest = lower
        .strip_prefix("https://github.com/")
        .map(|_| &trimmed["https://github.com/".len()..])
        .or_else(|| {
            lower
                .strip_prefix("https://www.github.com/")
                .map(|_| &trimmed["https://www.github.com/".len()..])
        });

    if let Some(rest) = gh_rest {
        let without_query = rest.split(['?', '#']).next().unwrap_or(rest);
        let clean = without_query.trim_end_matches('/');
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.iter().any(|s| s.is_empty()) {
            return Err("Invalid GitHub repository URL.".to_string());
        }
        let valid_shape = match parts.len() {
            2 => true,
            3 => parts[2].eq_ignore_ascii_case("releases"),
            4 => {
                parts[2].eq_ignore_ascii_case("releases")
                    && parts[3].eq_ignore_ascii_case("latest")
            }
            _ => false,
        };
        if !valid_shape {
            return Err(
                "GitHub update URL must point to a repository or its /releases/latest page."
                    .to_string(),
            );
        }
        let owner = parts[0];
        let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
        if !is_valid_github_slug(owner) || !is_valid_github_slug(repo) {
            return Err("Invalid GitHub owner or repository name.".to_string());
        }
        return Ok(format!(
            "https://api.github.com/repos/{owner}/{repo}/releases/latest"
        ));
    }

    if lower.starts_with("https://api.github.com/repos/") {
        let rest = &trimmed["https://api.github.com/repos/".len()..];
        let without_query = rest.split(['?', '#']).next().unwrap_or(rest);
        let clean = without_query.trim_end_matches('/');
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.iter().any(|s| s.is_empty()) {
            return Err("Invalid GitHub API releases URL.".to_string());
        }
        let (owner, repo, suffix) = match parts.as_slice() {
            [owner, raw_repo] => (
                *owner,
                raw_repo.strip_suffix(".git").unwrap_or(raw_repo),
                "releases/latest",
            ),
            [owner, repo, rel] if rel.eq_ignore_ascii_case("releases") => {
                (*owner, *repo, "releases")
            }
            [owner, repo, rel, latest]
                if rel.eq_ignore_ascii_case("releases") && latest.eq_ignore_ascii_case("latest") =>
            {
                (*owner, *repo, "releases/latest")
            }
            _ => {
                return Err(
                    "GitHub API update URL must end with /releases or /releases/latest."
                        .to_string(),
                );
            }
        };
        if !is_valid_github_slug(owner) || !is_valid_github_slug(repo) {
            return Err("Invalid GitHub owner or repository name.".to_string());
        }
        return Ok(format!(
            "https://api.github.com/repos/{owner}/{repo}/{suffix}"
        ));
    }

    Err("Update check URL must target github.com or api.github.com.".to_string())
}

pub fn validate_release_html_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("Invalid GitHub release URL.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://github.com/") {
        return Err("Release URL must start with https://github.com/.".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn validate_support_url(raw: Option<&str>) -> Result<String, String> {
    let target = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(SUPPORT_URL);
    if target.starts_with('-') || target.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Invalid support URL.".to_string());
    }
    let lower = target.to_ascii_lowercase();
    if lower != "https://buymeacoffee.com/1berimhy9m"
        && lower != "https://www.buymeacoffee.com/1berimhy9m"
    {
        return Err("Unsupported external support URL.".to_string());
    }
    Ok(target.to_string())
}

pub fn sanitize_release_html_url(raw: Option<&str>, fallback: &str) -> String {
    if let Some(candidate) = raw {
        if let Ok(valid) = validate_release_html_url(candidate) {
            return valid;
        }
    }
    fallback.to_string()
}

fn truncate_release_body(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn parse_github_release_json(
    raw_json: &str,
    current_ver: &str,
) -> Result<UpdateCheckResult, String> {
    let val: Value = serde_json::from_str(raw_json)
        .map_err(|e| format!("Invalid GitHub release response: {e}"))?;

    let item = if let Some(arr) = val.as_array() {
        arr.first()
            .ok_or_else(|| "No published GitHub releases found.".to_string())?
    } else if val.is_object() {
        &val
    } else {
        return Err("Unexpected GitHub release response format.".to_string());
    };

    let tag_name = item
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release response is missing `tag_name`.".to_string())?
        .to_string();

    let release_name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tag_name)
        .to_string();

    let html_url = sanitize_release_html_url(
        item.get("html_url").and_then(Value::as_str),
        DEFAULT_RELEASES_PAGE_URL,
    );

    let published_at = item
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let body = item
        .get("body")
        .and_then(Value::as_str)
        .map(|s| truncate_release_body(s, 4000))
        .unwrap_or_default();

    let update_available = is_remote_newer(current_ver, &tag_name);

    Ok(UpdateCheckResult {
        current_version: current_ver.to_string(),
        latest_tag: tag_name,
        release_name,
        html_url,
        published_at,
        body,
        update_available,
        checked_at_utc: Utc::now().to_rfc3339(),
    })
}

fn fetch_with_curl(url: &str) -> Result<String, String> {
    let output = Command::new(CURL_PATH)
        .args([
            "-fsSL",
            "--max-time",
            &UPDATE_TIMEOUT_SECS.to_string(),
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            "Flip-Desktop-Converter/1.0",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to invoke curl: {e}"))?;

    if output.status.success() {
        String::from_utf8(output.stdout).map_err(|e| format!("Invalid UTF-8 response: {e}"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("403") || stderr.contains("429") {
            Err("GitHub API rate limit reached. Try again later.".to_string())
        } else if stderr.contains("404") {
            Err("No published GitHub release found.".to_string())
        } else {
            Err("Unable to reach GitHub while checking for updates.".to_string())
        }
    }
}

pub fn check_for_updates(api_override: Option<&str>) -> Result<UpdateCheckResult, String> {
    let api_url = normalize_github_releases_api_url(api_override.unwrap_or(""))?;
    let body = fetch_with_curl(&api_url)?;
    let parsed = parse_github_release_json(&body, current_version())?;
    evidence::log(
        "updater.checked",
        Some(json!({
            "current": parsed.current_version,
            "latest": parsed.latest_tag,
            "updateAvailable": parsed.update_available,
        })),
    );
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_and_github_url_validation() {
        assert!(is_remote_newer("1.0.1", "v1.0.2"));
        assert!(is_remote_newer("1.0.1-beta.1", "v1.0.1"));
        assert!(!is_remote_newer("1.0.1", "v1.0.1"));
        assert!(!is_remote_newer("1.0.1", "1.0.0"));

        assert_eq!(
            normalize_github_releases_api_url("https://github.com/thetinyfoundry/FLIP").unwrap(),
            "https://api.github.com/repos/thetinyfoundry/FLIP/releases/latest"
        );
        assert!(normalize_github_releases_api_url("http://insecure.example.com").is_err());
        assert!(normalize_github_releases_api_url("https://evil.example.com/foo").is_err());
    }
}
