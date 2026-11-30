use crate::core::flip_settings::{ClipboardShortcutGesture, FlipSettings, OutputDirectoryMode};
use crate::core::policy;
use crate::engines::bridge;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardMaterializedPayload {
    pub success: bool,
    pub file_paths: Vec<String>,
    pub uses_temporary_staging: bool,
    pub description: String,
    pub error_message: Option<String>,
}

pub fn parse_shortcut(spec: &str) -> ClipboardShortcutGesture {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return ClipboardShortcutGesture {
            enabled: false,
            ..Default::default()
        };
    }

    let mut command = false;
    let mut control = false;
    let mut shift = false;
    let mut option = false;
    let mut key_token: Option<String> = None;

    for raw in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => command = true,
            "ctrl" | "control" => control = true,
            "shift" => shift = true,
            "alt" | "opt" | "option" => option = true,
            _ => {
                if key_token.is_some() {
                    return ClipboardShortcutGesture {
                        enabled: false,
                        ..Default::default()
                    };
                }
                key_token = Some(raw.to_string());
            }
        }
    }

    let Some(raw_key) = key_token else {
        return ClipboardShortcutGesture {
            enabled: false,
            ..Default::default()
        };
    };

    let Some(norm_key) = normalize_key_token(&raw_key) else {
        return ClipboardShortcutGesture {
            enabled: false,
            ..Default::default()
        };
    };

    ClipboardShortcutGesture {
        enabled: true,
        key: norm_key,
        command,
        control,
        shift,
        option,
    }
}

fn normalize_key_token(key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_ascii_uppercase().to_string());
        }
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(num) = lower.strip_prefix('f').and_then(|s| s.parse::<u8>().ok()) {
        if (1..=12).contains(&num) {
            return Some(format!("F{num}"));
        }
    }
    match lower.as_str() {
        "space" => Some("SPACE".into()),
        "enter" | "return" => Some("RETURN".into()),
        "tab" => Some("TAB".into()),
        "esc" | "escape" => Some("ESCAPE".into()),
        _ => None,
    }
}

pub fn materialize_clipboard(staging_dir: &Path) -> ClipboardMaterializedPayload {
    if let Err(e) = fs::create_dir_all(staging_dir) {
        return ClipboardMaterializedPayload {
            success: false,
            file_paths: Vec::new(),
            uses_temporary_staging: false,
            description: "Clipboard staging failed".into(),
            error_message: Some(e.to_string()),
        };
    }

    match bridge::clipboard_materialize(staging_dir) {
        Ok(res) if res.ok && !res.files.is_empty() => {
            let paths: Vec<PathBuf> = res.files.iter().map(PathBuf::from).collect();
            match policy::validate_input_files(&paths) {
                Ok(valid) => {
                    let valid_strs: Vec<String> = valid
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    let desc = if !res.uses_temporary_staging {
                        if valid_strs.len() == 1 {
                            Path::new(&valid_strs[0])
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Clipboard file")
                                .to_string()
                        } else {
                            format!("{} files from Finder", valid_strs.len())
                        }
                    } else if res.kind == "image" {
                        "Clipboard image".into()
                    } else {
                        // Refine raw plain-text materialization into TSV/JSON/MD when applicable
                        if valid_strs.len() == 1
                            && valid_strs[0].ends_with(".txt")
                            && res.kind == "text"
                        {
                            if let Ok(txt) = fs::read_to_string(&valid_strs[0]) {
                                if let Ok(refined) =
                                    classify_and_write_clipboard_text(&txt, staging_dir)
                                {
                                    let _ = fs::remove_file(&valid_strs[0]);
                                    return refined;
                                }
                            }
                        }
                        "Clipboard content".into()
                    };

                    ClipboardMaterializedPayload {
                        success: true,
                        file_paths: valid_strs,
                        uses_temporary_staging: res.uses_temporary_staging,
                        description: desc,
                        error_message: None,
                    }
                }
                Err(pe) => ClipboardMaterializedPayload {
                    success: false,
                    file_paths: Vec::new(),
                    uses_temporary_staging: res.uses_temporary_staging,
                    description: "Clipboard item blocked by policy".into(),
                    error_message: Some(policy::localized_policy_error(&pe)),
                },
            }
        }
        Ok(res) => ClipboardMaterializedPayload {
            success: false,
            file_paths: Vec::new(),
            uses_temporary_staging: false,
            description: "Clipboard empty or unsupported".into(),
            error_message: res.error.or_else(|| {
                Some("No file, image, or text found on the macOS Pasteboard.".into())
            }),
        },
        Err(err) => ClipboardMaterializedPayload {
            success: false,
            file_paths: Vec::new(),
            uses_temporary_staging: false,
            description: "Clipboard unavailable".into(),
            error_message: Some(err.to_string()),
        },
    }
}

pub fn classify_and_write_clipboard_text(
    text: &str,
    staging_dir: &Path,
) -> Result<ClipboardMaterializedPayload, String> {
    if text.trim().is_empty() {
        return Err("Clipboard text is empty".into());
    }
    fs::create_dir_all(staging_dir).map_err(|e| e.to_string())?;

    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.len() >= 2 && lines.iter().all(|l| l.contains('\t')) {
        let out_path = staging_dir.join("clipboard_table.tsv");
        fs::write(&out_path, text.as_bytes()).map_err(|e| e.to_string())?;
        return Ok(ClipboardMaterializedPayload {
            success: true,
            file_paths: vec![out_path.to_string_lossy().into_owned()],
            uses_temporary_staging: true,
            description: format!("Copied table ({} rows)", lines.len()),
            error_message: None,
        });
    }

    let trimmed = text.trim();
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        let out_path = staging_dir.join("clipboard_data.json");
        fs::write(&out_path, trimmed.as_bytes()).map_err(|e| e.to_string())?;
        return Ok(ClipboardMaterializedPayload {
            success: true,
            file_paths: vec![out_path.to_string_lossy().into_owned()],
            uses_temporary_staging: true,
            description: "Clipboard JSON data".into(),
            error_message: None,
        });
    }

    let note_path = staging_dir.join("clipboard_note.md");
    fs::write(&note_path, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(ClipboardMaterializedPayload {
        success: true,
        file_paths: vec![note_path.to_string_lossy().into_owned()],
        uses_temporary_staging: true,
        description: "Clipboard text".into(),
        error_message: None,
    })
}

pub fn effective_output_settings(
    settings: &FlipSettings,
    uses_temporary_staging: bool,
) -> FlipSettings {
    let mut copy = settings.clone();
    if uses_temporary_staging && copy.output_mode == OutputDirectoryMode::SameAsSource {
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
