use crate::core::format_category::{FormatGrade, SpecialistField};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum OutputDirectoryMode {
    #[default]
    #[serde(alias = "SameAsSource", alias = "same_as_source")]
    SameAsSource,
    #[serde(alias = "CustomFolder", alias = "custom_folder")]
    CustomFolder,
    #[serde(alias = "SubfolderOnBatch", alias = "subfolder_on_batch")]
    SubfolderOnBatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    #[default]
    #[serde(alias = "AutoNumber", alias = "auto_number")]
    AutoNumber,
    #[serde(alias = "Overwrite", alias = "overwrite")]
    Overwrite,
    #[serde(alias = "Skip", alias = "skip")]
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum HardwareAcceleration {
    #[default]
    #[serde(alias = "Auto", alias = "auto")]
    Auto,
    #[serde(alias = "PreferGpu", alias = "prefer_gpu")]
    PreferGpu,
    #[serde(alias = "CpuOnly", alias = "cpu_only")]
    CpuOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipboardShortcutGesture {
    pub enabled: bool,
    pub key: String,
    pub command: bool,
    pub control: bool,
    pub shift: bool,
    pub option: bool,
}

impl Default for ClipboardShortcutGesture {
    fn default() -> Self {
        Self {
            enabled: true,
            key: "F".to_string(),
            command: true,
            control: false,
            shift: true,
            option: false,
        }
    }
}

impl ClipboardShortcutGesture {
    pub fn to_monitor_spec(&self) -> String {
        if !self.enabled {
            return String::new();
        }
        let mut parts: Vec<&str> = Vec::new();
        if self.command {
            parts.push("Command");
        }
        if self.control {
            parts.push("Control");
        }
        if self.option {
            parts.push("Option");
        }
        if self.shift {
            parts.push("Shift");
        }
        let key = if self.key.trim().is_empty() {
            "F"
        } else {
            self.key.trim()
        };
        if parts.is_empty() {
            key.to_string()
        } else {
            format!("{}+{}", parts.join("+"), key)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WatchFolderRule {
    pub id: String,
    pub name: String,
    pub folder_path: String,
    pub target_extension: String,
    pub enabled: bool,
    pub include_subfolders: bool,
    pub move_originals_to_subfolder: bool,
    pub originals_subfolder_name: String,
    pub source_extensions_filter: Vec<String>,
}

impl Default for WatchFolderRule {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: String::new(),
            folder_path: String::new(),
            target_extension: "webp".to_string(),
            enabled: true,
            include_subfolders: false,
            move_originals_to_subfolder: false,
            originals_subfolder_name: "_originals".to_string(),
            source_extensions_filter: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlipRecipe {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<String>,
    pub created_utc: String,
}

impl Default for FlipRecipe {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: String::new(),
            description: String::new(),
            steps: Vec::new(),
            created_utc: chrono::Utc::now().to_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecentConversion {
    pub id: String,
    pub timestamp_utc: String,
    pub source_path: String,
    pub source_extension: String,
    pub target_extension: String,
    pub output_path: String,
    pub output_paths: Vec<String>,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub duration_ms: u64,
    pub engine_name: String,
    pub route_summary: String,
    pub succeeded: bool,
    pub error_message: Option<String>,
    pub trashed_original_path: Option<String>,
}

impl Default for RecentConversion {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
            source_path: String::new(),
            source_extension: String::new(),
            target_extension: String::new(),
            output_path: String::new(),
            output_paths: Vec::new(),
            source_bytes: 0,
            output_bytes: 0,
            duration_ms: 0,
            engine_name: String::new(),
            route_summary: String::new(),
            succeeded: false,
            error_message: None,
            trashed_original_path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlipSettings {
    pub schema_version: u32,
    // General & triggers
    pub sound_enabled: bool,
    pub gesture_enabled: bool,
    pub trigger_key: String,
    pub idle_shortcut: String,
    pub clipboard_shortcut: ClipboardShortcutGesture,
    pub wheel_mouse_button: i32,
    pub haptic_intensity: String,
    pub logitech_haptics_enabled: bool,
    pub language: String,
    pub launch_at_login: bool,
    pub has_completed_first_run_tour: bool,
    pub check_updates_automatically: bool,

    // Output & Safety policy
    pub output_mode: OutputDirectoryMode,
    pub custom_output_folder: Option<String>,
    pub subfolder_name: String,
    pub conflict_policy: ConflictPolicy,
    pub replace_original: bool,
    pub keep_only_if_smaller: bool,
    pub strip_metadata: bool,
    pub strip_gps_exif: bool,
    pub hardware_acceleration: HardwareAcceleration,
    pub last_successful_target_by_source_ext: HashMap<String, String>,

    // Wheel Studio & Presentation
    pub wheel_max_grade: FormatGrade,
    pub enabled_specialist_fields: Vec<String>,
    pub favorite_formats: Vec<String>,
    pub wheel_sector_order: Vec<String>,
    pub hidden_formats: Vec<String>,
    pub enable_flip_with_tab_or_scroll: bool,
    pub enable_screen_edge_aura: bool,
    pub enable_gaze_orb: bool,
    pub gaze_dwell_ms: u32,
    pub show_quick_tools_face: bool,
    pub enabled_back_side_tools: Vec<String>,

    // Engine parameters
    pub image_quality: u8,
    pub image_max_dimension: u32,
    pub image_grayscale: bool,
    pub ico_sizes: Vec<u32>,
    pub pdf_dpi: u32,
    pub pdf_a_profile: String,
    pub ocr_language: String,
    pub video_bitrate_kbps: u32,
    pub video_crf: u8,
    pub audio_bitrate_kbps: u32,
    pub video_resolution_preset: String,
    pub gif_fps: u8,
    pub gif_max_width: u32,
    pub archive_compression_level: u8,
    pub whisper_language: String,
    pub whisper_model_path: Option<String>,

    // External CLI overrides
    pub ffmpeg_path: Option<String>,
    pub pandoc_path: Option<String>,
    pub libreoffice_path: Option<String>,
    pub calibre_path: Option<String>,
    pub ghostscript_path: Option<String>,
    pub whisper_cli_path: Option<String>,

    // Services & Telemetry
    pub watch_folders: Vec<WatchFolderRule>,
    pub recipes: Vec<FlipRecipe>,
    pub recent_conversions: Vec<RecentConversion>,
    pub clipboard_flip_enabled: bool,
    pub browser_drop_enabled: bool,
    pub evidence_logging_enabled: bool,
    pub total_conversions_count: u64,
    pub total_bytes_saved: i64,
}

impl Default for FlipSettings {
    fn default() -> Self {
        Self {
            schema_version: 2,
            sound_enabled: true,
            gesture_enabled: true,
            trigger_key: "DOWN".to_string(),
            idle_shortcut: "Option+F".to_string(),
            clipboard_shortcut: ClipboardShortcutGesture::default(),
            wheel_mouse_button: 0,
            haptic_intensity: "normal".to_string(),
            logitech_haptics_enabled: true,
            language: "auto".to_string(),
            launch_at_login: false,
            has_completed_first_run_tour: false,
            check_updates_automatically: false,

            output_mode: OutputDirectoryMode::SameAsSource,
            custom_output_folder: None,
            subfolder_name: "FLIP".to_string(),
            conflict_policy: ConflictPolicy::AutoNumber,
            replace_original: false,
            keep_only_if_smaller: false,
            strip_metadata: false,
            strip_gps_exif: false,
            hardware_acceleration: HardwareAcceleration::Auto,
            last_successful_target_by_source_ext: HashMap::new(),

            wheel_max_grade: FormatGrade::General,
            enabled_specialist_fields: Vec::new(),
            favorite_formats: vec![
                "webp".into(),
                "png".into(),
                "jpg".into(),
                "pdf".into(),
                "mp4".into(),
                "mp3".into(),
                "zip".into(),
            ],
            wheel_sector_order: Vec::new(),
            hidden_formats: Vec::new(),
            enable_flip_with_tab_or_scroll: true,
            enable_screen_edge_aura: true,
            enable_gaze_orb: false,
            gaze_dwell_ms: 1100,
            show_quick_tools_face: true,
            enabled_back_side_tools: vec![
                "crop".into(),
                "rotate".into(),
                "merge_pdf".into(),
                "pack_zip".into(),
                "target_size".into(),
                "remove_bg".into(),
                "ocr".into(),
                "palette".into(),
                "clean_meta".into(),
                "waveform".into(),
                "turntable_3d".into(),
                "redact".into(),
            ],

            image_quality: 88,
            image_max_dimension: 0,
            image_grayscale: false,
            ico_sizes: vec![16, 32, 48, 64, 128, 256],
            pdf_dpi: 150,
            pdf_a_profile: "PDF/A-2b".to_string(),
            ocr_language: "it-IT,en-US".to_string(),
            video_bitrate_kbps: 0,
            video_crf: 23,
            audio_bitrate_kbps: 192,
            video_resolution_preset: "original".to_string(),
            gif_fps: 15,
            gif_max_width: 720,
            archive_compression_level: 6,
            whisper_language: "auto".to_string(),
            whisper_model_path: None,

            ffmpeg_path: None,
            pandoc_path: None,
            libreoffice_path: None,
            calibre_path: None,
            ghostscript_path: None,
            whisper_cli_path: None,

            watch_folders: Vec::new(),
            recipes: default_starter_recipes(),
            recent_conversions: Vec::new(),
            clipboard_flip_enabled: true,
            browser_drop_enabled: true,
            evidence_logging_enabled: false,
            total_conversions_count: 0,
            total_bytes_saved: 0,
        }
    }
}

pub fn default_starter_recipes() -> Vec<FlipRecipe> {
    vec![
        FlipRecipe {
            id: "recipe-web-image".to_string(),
            name: "Web Image Pack".to_string(),
            description: "Strip EXIF/GPS metadata and convert to lightweight WebP.".to_string(),
            steps: vec!["tool:clean_meta".to_string(), "webp".to_string()],
            created_utc: "2026-01-01T00:00:00Z".to_string(),
        },
        FlipRecipe {
            id: "recipe-archival-doc".to_string(),
            name: "Archival PDF/A-2b".to_string(),
            description: "Strip metadata and convert documents or images to compliant PDF/A-2b."
                .to_string(),
            steps: vec!["tool:clean_meta".to_string(), "pdfa".to_string()],
            created_utc: "2026-01-01T00:00:00Z".to_string(),
        },
    ]
}

impl FlipSettings {
    pub fn clamp_and_normalize(&mut self) {
        self.schema_version = 2;
        if self.trigger_key.trim().is_empty() {
            self.trigger_key = "DOWN".to_string();
        } else {
            self.trigger_key = normalize_trigger_key_name(&self.trigger_key);
        }
        if self.idle_shortcut.trim().is_empty() {
            self.idle_shortcut = "Option+F".to_string();
        }
        if self.clipboard_shortcut.key.trim().is_empty() {
            self.clipboard_shortcut.key = "F".to_string();
        } else {
            self.clipboard_shortcut.key =
                self.clipboard_shortcut.key.trim().to_ascii_uppercase();
        }
        if self.language.trim().is_empty() {
            self.language = "auto".to_string();
        } else {
            self.language = crate::core::loc::normalize_preference(Some(&self.language));
        }
        self.haptic_intensity = match self.haptic_intensity.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => "off".to_string(),
            "subtle" | "light" => "subtle".to_string(),
            "strong" | "heavy" => "strong".to_string(),
            _ => "normal".to_string(),
        };

        if self.subfolder_name.trim().is_empty() {
            self.subfolder_name = "FLIP".to_string();
        } else {
            self.subfolder_name = self
                .subfolder_name
                .trim()
                .replace(['/', '\\', '\0'], "_")
                .to_string();
            if self.subfolder_name.is_empty() || self.subfolder_name == "." || self.subfolder_name == ".." {
                self.subfolder_name = "FLIP".to_string();
            }
        }

        if let Some(ref custom) = self.custom_output_folder {
            if custom.trim().is_empty() {
                self.custom_output_folder = None;
            }
        }

        self.image_quality = self.image_quality.clamp(1, 100);
        if self.image_max_dimension > 0 {
            self.image_max_dimension = self.image_max_dimension.clamp(32, 32768);
        }
        self.pdf_dpi = self.pdf_dpi.clamp(72, 600);
        if self.pdf_a_profile.trim().is_empty() {
            self.pdf_a_profile = "PDF/A-2b".to_string();
        }
        self.video_crf = self.video_crf.min(51);
        if self.audio_bitrate_kbps > 0 {
            self.audio_bitrate_kbps = self.audio_bitrate_kbps.clamp(32, 1411);
        } else {
            self.audio_bitrate_kbps = 192;
        }
        self.gif_fps = self.gif_fps.clamp(1, 50);
        if self.gif_max_width > 0 {
            self.gif_max_width = self.gif_max_width.clamp(64, 3840);
        } else {
            self.gif_max_width = 720;
        }
        self.archive_compression_level = self.archive_compression_level.min(9);
        self.gaze_dwell_ms = self.gaze_dwell_ms.clamp(600, 2500);

        if self.ico_sizes.is_empty() {
            self.ico_sizes = vec![16, 32, 48, 64, 128, 256];
        } else {
            self.ico_sizes.retain(|&s| (16..=512).contains(&s));
            self.ico_sizes.sort_unstable();
            self.ico_sizes.dedup();
            if self.ico_sizes.is_empty() {
                self.ico_sizes = vec![16, 32, 48, 256];
            }
        }

        if self.recent_conversions.len() > 100 {
            let drain_count = self.recent_conversions.len() - 100;
            self.recent_conversions.drain(0..drain_count);
        }

        // Normalize keys in last_successful_target_by_source_ext to lowercase no-dot
        let normalized_last: HashMap<String, String> = self
            .last_successful_target_by_source_ext
            .drain()
            .filter_map(|(k, v)| {
                let nk = k.trim().trim_start_matches('.').to_ascii_lowercase();
                let nv = v.trim().trim_start_matches('.').to_ascii_lowercase();
                if nk.is_empty() || nv.is_empty() {
                    None
                } else {
                    Some((nk, nv))
                }
            })
            .collect();
        self.last_successful_target_by_source_ext = normalized_last;

        self.favorite_formats = self
            .favorite_formats
            .iter()
            .map(|f| f.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect();
        self.hidden_formats = self
            .hidden_formats
            .iter()
            .map(|f| f.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect();

        for rule in &mut self.watch_folders {
            if rule.id.trim().is_empty() {
                rule.id = Uuid::new_v4().to_string();
            }
            rule.target_extension = rule
                .target_extension
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase();
            if rule.originals_subfolder_name.trim().is_empty() {
                rule.originals_subfolder_name = "_originals".to_string();
            }
        }
    }

    pub fn enabled_specialist_mask(&self) -> SpecialistField {
        SpecialistField::from_names(self.enabled_specialist_fields.iter().map(String::as_str))
    }
}

pub fn normalize_trigger_key_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_uppercase().as_str() {
        "ARROWDOWN" | "DOWN" | "DOWNARROW" => "DOWN".to_string(),
        "ARROWUP" | "UP" | "UPARROW" => "UP".to_string(),
        "ARROWLEFT" | "LEFT" | "LEFTARROW" => "LEFT".to_string(),
        "ARROWRIGHT" | "RIGHT" | "RIGHTARROW" => "RIGHT".to_string(),
        "SPACE" | "SPACEBAR" => "SPACE".to_string(),
        "OEM102" | "OEM_102" | "VK_OEM_102" | "<>" | "<" | ">" => "OEM102".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_match_upstream_invariants() {
        let s = FlipSettings::default();
        assert_eq!(s.trigger_key, "DOWN");
        assert_eq!(s.language, "auto");
        assert_eq!(s.output_mode, OutputDirectoryMode::SameAsSource);
        assert_eq!(s.conflict_policy, ConflictPolicy::AutoNumber);
        assert_eq!(s.wheel_max_grade, FormatGrade::General);
        assert!(!s.evidence_logging_enabled);
        assert!(!s.check_updates_automatically);
        assert!(!s.has_completed_first_run_tour);
        assert_eq!(s.image_quality, 88);
        assert_eq!(s.pdf_dpi, 150);
    }

    #[test]
    fn clamp_sanitizes_values_and_keeps_limits() {
        let mut s = FlipSettings {
            image_quality: 255,
            pdf_dpi: 12,
            subfolder_name: "../evil/path".into(),
            ico_sizes: vec![4, 512, 64, 64, 9999],
            ..Default::default()
        };
        s.clamp_and_normalize();
        assert_eq!(s.image_quality, 100);
        assert_eq!(s.pdf_dpi, 72);
        assert!(!s.subfolder_name.contains('/'));
        assert_eq!(s.ico_sizes, vec![64, 512]);
    }

    #[test]
    fn clipboard_gesture_builds_monitor_spec() {
        let g = ClipboardShortcutGesture::default();
        assert_eq!(g.to_monitor_spec(), "Command+Shift+F");
        let disabled = ClipboardShortcutGesture {
            enabled: false,
            ..Default::default()
        };
        assert_eq!(disabled.to_monitor_spec(), "");
    }
}
