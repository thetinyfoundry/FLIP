use crate::core::evidence;
use crate::core::flip_settings::{
    ConflictPolicy, FlipSettings, HardwareAcceleration, OutputDirectoryMode, RecentConversion,
};
use crate::core::loc;
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use uuid::Uuid;

static GLOBAL_STORE: OnceLock<SettingsStore> = OnceLock::new();
static TEST_DIR_OVERRIDE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

pub struct SettingsStore {
    dir: PathBuf,
    lock: RwLock<FlipSettings>,
}

impl SettingsStore {
    pub fn app_support_dir() -> PathBuf {
        if let Some(lock) = TEST_DIR_OVERRIDE.get() {
            if let Ok(guard) = lock.read() {
                if let Some(ref custom) = *guard {
                    return custom.clone();
                }
            }
        }
        if let Some(base) = dirs::data_local_dir() {
            return base.join("FLIP");
        }
        if let Some(home) = dirs::home_dir() {
            return home.join("Library").join("Application Support").join("FLIP");
        }
        std::env::temp_dir().join("FLIP")
    }

    /// Redirect global settings storage for deterministic isolated tests.
    pub fn use_test_directory(dir: Option<PathBuf>) {
        let cell = TEST_DIR_OVERRIDE.get_or_init(|| RwLock::new(None));
        if let Ok(mut guard) = cell.write() {
            *guard = dir;
        }
        if let Some(global) = GLOBAL_STORE.get() {
            global.reload();
        }
    }

    pub fn current() -> &'static SettingsStore {
        GLOBAL_STORE.get_or_init(|| SettingsStore::at_dir(Self::app_support_dir()))
    }

    pub fn at_dir(dir: PathBuf) -> Self {
        let settings = load_from_dir(&dir);
        loc::set_preference(Some(&settings.language));
        evidence::set_enabled(settings.evidence_logging_enabled);
        Self {
            dir,
            lock: RwLock::new(settings),
        }
    }

    pub fn dir(&self) -> PathBuf {
        if self.is_global() {
            Self::app_support_dir()
        } else {
            self.dir.clone()
        }
    }

    fn is_global(&self) -> bool {
        GLOBAL_STORE
            .get()
            .is_some_and(|g| std::ptr::eq(g as *const SettingsStore, self as *const SettingsStore))
    }

    pub fn settings_path(&self) -> PathBuf {
        self.dir().join("settings.json")
    }

    pub fn reload(&self) {
        crate::engines::external_cli::invalidate_tool_cache();
        let loaded = load_from_dir(&self.dir());
        loc::set_preference(Some(&loaded.language));
        evidence::set_enabled(loaded.evidence_logging_enabled);
        if let Ok(mut guard) = self.lock.write() {
            *guard = loaded;
        }
    }

    pub fn read(&self) -> FlipSettings {
        if self.is_global() {
            if let Ok(guard) = TEST_DIR_OVERRIDE.get_or_init(|| RwLock::new(None)).read() {
                if let Some(ref custom) = *guard {
                    return load_from_dir(custom);
                }
            }
        }
        self.lock
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| FlipSettings::default())
    }

    pub fn save(&self, mut next: FlipSettings) -> Result<FlipSettings, String> {
        next.clamp_and_normalize();
        let target_dir = self.dir();
        write_atomic_settings(&target_dir.join("settings.json"), &next)?;
        crate::engines::external_cli::invalidate_tool_cache();
        loc::set_preference(Some(&next.language));
        evidence::set_enabled(next.evidence_logging_enabled);
        if let Ok(mut guard) = self.lock.write() {
            *guard = next.clone();
        }
        Ok(next)
    }

    pub fn mutate<F>(&self, f: F) -> Result<FlipSettings, String>
    where
        F: FnOnce(&mut FlipSettings),
    {
        let mut current = self.read();
        f(&mut current);
        self.save(current)
    }

    pub fn update_preferences(
        &self,
        sound_enabled: Option<bool>,
        gesture_enabled: Option<bool>,
        trigger_key: Option<String>,
        language: Option<String>,
    ) -> Result<FlipSettings, String> {
        self.mutate(|s| {
            if let Some(v) = sound_enabled {
                s.sound_enabled = v;
            }
            if let Some(v) = gesture_enabled {
                s.gesture_enabled = v;
            }
            if let Some(v) = trigger_key {
                s.trigger_key = v;
            }
            if let Some(v) = language {
                s.language = v;
            }
        })
    }

    pub fn record_conversion(&self, entry: RecentConversion) -> Result<FlipSettings, String> {
        self.mutate(|s| {
            if entry.succeeded && !entry.source_extension.is_empty() && !entry.target_extension.is_empty() {
                let src = entry.source_extension.trim().trim_start_matches('.').to_ascii_lowercase();
                let tgt = entry.target_extension.trim().trim_start_matches('.').to_ascii_lowercase();
                if !src.is_empty() && !tgt.is_empty() && !tgt.starts_with("tool:") {
                    s.last_successful_target_by_source_ext.insert(src, tgt);
                }
                s.total_conversions_count = s.total_conversions_count.saturating_add(1);
                if entry.source_bytes > 0 && entry.output_bytes > 0 {
                    let delta = entry.source_bytes as i64 - entry.output_bytes as i64;
                    s.total_bytes_saved = s.total_bytes_saved.saturating_add(delta);
                }
            }
            s.recent_conversions.push(entry);
        })
    }

    pub fn export_to_file(&self, path: &Path, include_machine_paths: bool) -> Result<(), String> {
        let mut snapshot = self.read();
        if !include_machine_paths {
            snapshot.custom_output_folder = None;
            snapshot.whisper_model_path = None;
            snapshot.ffmpeg_path = None;
            snapshot.pandoc_path = None;
            snapshot.libreoffice_path = None;
            snapshot.calibre_path = None;
            snapshot.ghostscript_path = None;
            snapshot.whisper_cli_path = None;
            snapshot.watch_folders.clear();
            snapshot.recent_conversions.clear();
        }
        let body = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| format!("Failed to serialize exported settings: {e}"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create export directory: {e}"))?;
        }
        fs::write(path, body).map_err(|e| format!("Failed to write settings export: {e}"))
    }

    pub fn import_from_file(&self, path: &Path) -> Result<FlipSettings, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read settings file `{}`: {e}", path.display()))?;
        let mut imported = parse_or_salvage(&raw)
            .ok_or_else(|| "Selected file does not contain valid FLIP settings.".to_string())?;
        let current = self.read();
        // Preserve local sensitive tool overrides if omitted from portable import
        if imported.ffmpeg_path.is_none() {
            imported.ffmpeg_path = current.ffmpeg_path;
        }
        if imported.pandoc_path.is_none() {
            imported.pandoc_path = current.pandoc_path;
        }
        if imported.libreoffice_path.is_none() {
            imported.libreoffice_path = current.libreoffice_path;
        }
        if imported.calibre_path.is_none() {
            imported.calibre_path = current.calibre_path;
        }
        if imported.ghostscript_path.is_none() {
            imported.ghostscript_path = current.ghostscript_path;
        }
        if imported.whisper_cli_path.is_none() {
            imported.whisper_cli_path = current.whisper_cli_path;
        }
        self.save(imported)
    }
}

fn load_from_dir(dir: &Path) -> FlipSettings {
    let settings_path = dir.join("settings.json");
    if let Ok(raw) = fs::read_to_string(&settings_path) {
        if let Ok(mut parsed) = serde_json::from_str::<FlipSettings>(&raw) {
            parsed.clamp_and_normalize();
            return parsed;
        }
        backup_corrupt_settings(&settings_path);
        if let Some(mut salvaged) = parse_or_salvage(&raw) {
            salvaged.clamp_and_normalize();
            let _ = write_atomic_settings(&settings_path, &salvaged);
            return salvaged;
        }
    }

    // Legacy v0.5 / v0.6 macOS port migration (`preferences.json` or `flip-preferences.json`)
    for legacy_name in ["preferences.json", "flip-preferences.json"] {
        let legacy_path = dir.join(legacy_name);
        if let Ok(raw) = fs::read_to_string(&legacy_path) {
            if let Some(mut migrated) = salvage_from_legacy_json(&raw) {
                migrated.clamp_and_normalize();
                let _ = write_atomic_settings(&settings_path, &migrated);
                return migrated;
            }
        }
    }

    FlipSettings::default()
}

fn backup_corrupt_settings(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let backup = parent.join(format!("settings.corrupt.{stamp}.json"));
    let _ = fs::rename(path, &backup);
    evidence::log_always(
        "settings.corrupt_backed_up",
        Some(json!({ "backup": backup.display().to_string() })),
    );
}

fn parse_or_salvage(raw: &str) -> Option<FlipSettings> {
    if let Ok(mut parsed) = serde_json::from_str::<FlipSettings>(raw) {
        parsed.clamp_and_normalize();
        return Some(parsed);
    }
    salvage_from_legacy_json(raw)
}

fn salvage_from_legacy_json(raw: &str) -> Option<FlipSettings> {
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    let mut s = FlipSettings::default();
    if let Some(v) = get_bool(&map, &["soundEnabled", "SoundEnabled", "sound_enabled"]) {
        s.sound_enabled = v;
    }
    if let Some(v) = get_bool(&map, &["gestureEnabled", "GestureEnabled", "gesture_enabled"]) {
        s.gesture_enabled = v;
    }
    if let Some(v) = get_str(&map, &["triggerKey", "TriggerKey", "trigger", "Trigger"]) {
        s.trigger_key = v;
    }
    if let Some(v) = get_str(&map, &["idleShortcut", "idle_shortcut"]) {
        s.idle_shortcut = v;
    }
    if let Some(v) = get_str(&map, &["language", "Language"]) {
        s.language = v;
    }
    if let Some(v) = get_bool(&map, &["launchAtLogin", "launch_at_login"]) {
        s.launch_at_login = v;
    }
    if let Some(v) = get_bool(
        &map,
        &[
            "hasCompletedFirstRunTour",
            "HasCompletedFirstRunTour",
            "onboardingCompleted",
        ],
    ) {
        s.has_completed_first_run_tour = v;
    }
    if let Some(v) = get_bool(&map, &["replaceOriginal", "ReplaceOriginal", "replace_original"]) {
        s.replace_original = v;
    }
    if let Some(v) = get_bool(
        &map,
        &["keepOnlyIfSmaller", "KeepOnlyIfSmaller", "keep_only_if_smaller"],
    ) {
        s.keep_only_if_smaller = v;
    }
    if let Some(v) = get_bool(&map, &["stripMetadata", "StripMetadata", "strip_metadata"]) {
        s.strip_metadata = v;
    }
    if let Some(v) = get_bool(&map, &["stripGpsExif", "StripGpsExif", "strip_gps_exif"]) {
        s.strip_gps_exif = v;
    }
    if let Some(v) = get_u64(&map, &["imageQuality", "ImageQuality", "image_quality"]) {
        s.image_quality = v.clamp(1, 100) as u8;
    }
    if let Some(v) = get_u64(&map, &["pdfDpi", "PdfDpi", "pdf_dpi"]) {
        s.pdf_dpi = v.clamp(72, 600) as u32;
    }
    if let Some(v) = get_str(&map, &["customOutputFolder", "CustomOutputFolder"]) {
        s.custom_output_folder = Some(v);
    }
    if let Some(v) = get_str(&map, &["subfolderName", "SubfolderName"]) {
        s.subfolder_name = v;
    }
    if let Some(val) = get_val(&map, &["outputMode", "OutputMode"]) {
        s.output_mode = match val {
            Value::Number(n) => match n.as_u64() {
                Some(1) => OutputDirectoryMode::CustomFolder,
                Some(2) => OutputDirectoryMode::SubfolderOnBatch,
                _ => OutputDirectoryMode::SameAsSource,
            },
            Value::String(st) => match st.to_ascii_lowercase().as_str() {
                "customfolder" | "custom_folder" => OutputDirectoryMode::CustomFolder,
                "subfolderonbatch" | "subfolder_on_batch" => OutputDirectoryMode::SubfolderOnBatch,
                _ => OutputDirectoryMode::SameAsSource,
            },
            _ => s.output_mode,
        };
    }
    if let Some(val) = get_val(&map, &["conflictPolicy", "ConflictPolicy"]) {
        s.conflict_policy = match val {
            Value::Number(n) => match n.as_u64() {
                Some(1) => ConflictPolicy::Overwrite,
                Some(2) => ConflictPolicy::Skip,
                _ => ConflictPolicy::AutoNumber,
            },
            Value::String(st) => match st.to_ascii_lowercase().as_str() {
                "overwrite" => ConflictPolicy::Overwrite,
                "skip" => ConflictPolicy::Skip,
                _ => ConflictPolicy::AutoNumber,
            },
            _ => s.conflict_policy,
        };
    }
    if let Some(val) = get_val(&map, &["hardwareAcceleration", "HardwareAcceleration"]) {
        s.hardware_acceleration = match val {
            Value::Number(n) => match n.as_u64() {
                Some(1) => HardwareAcceleration::PreferGpu,
                Some(2) => HardwareAcceleration::CpuOnly,
                _ => HardwareAcceleration::Auto,
            },
            Value::String(st) => match st.to_ascii_lowercase().as_str() {
                "prefergpu" | "prefer_gpu" => HardwareAcceleration::PreferGpu,
                "cpuonly" | "cpu_only" => HardwareAcceleration::CpuOnly,
                _ => HardwareAcceleration::Auto,
            },
            _ => s.hardware_acceleration,
        };
    }
    s.clamp_and_normalize();
    Some(s)
}

fn get_val<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| map.get(*k))
}

fn get_bool(map: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    get_val(map, keys).and_then(|v| v.as_bool())
}

fn get_str(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    get_val(map, keys).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn get_u64(map: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    get_val(map, keys).and_then(|v| v.as_u64())
}

fn write_atomic_settings(path: &Path, settings: &FlipSettings) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid settings path without parent directory".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Cannot create settings directory `{}`: {e}", parent.display()))?;
    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));

    let payload = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;

    let tmp = parent.join(format!("settings.tmp.{}.json", Uuid::new_v4()));
    {
        let mut f = File::create(&tmp)
            .map_err(|e| format!("Failed to create temporary settings file: {e}"))?;
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("Failed to write temporary settings file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Failed to flush temporary settings file: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed to commit settings file `{}`: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn roundtrip_and_corrupt_recovery_preserve_valid_fields() {
        let dir = tempdir().expect("tempdir");
        let store = SettingsStore::at_dir(dir.path().to_path_buf());
        store
            .mutate(|s| {
                s.trigger_key = "SPACE".into();
                s.image_quality = 94;
                s.language = "it".into();
            })
            .expect("save");

        let reloaded = SettingsStore::at_dir(dir.path().to_path_buf());
        let read = reloaded.read();
        assert_eq!(read.trigger_key, "SPACE");
        assert_eq!(read.image_quality, 94);
        assert_eq!(read.language, "it");

        // Write corrupt JSON and ensure backup + clean default recovery
        fs::write(dir.path().join("settings.json"), "{broken json!").expect("corrupt write");
        let recovered = SettingsStore::at_dir(dir.path().to_path_buf());
        assert_eq!(recovered.read().trigger_key, "DOWN");
        let backups: Vec<_> = fs::read_dir(dir.path())
            .expect("readdir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("settings.corrupt."))
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn legacy_migration_and_export_redaction_work() {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join("preferences.json"),
            r#"{"soundEnabled": false, "trigger": "UP", "language": "en"}"#,
        )
        .expect("legacy write");
        let store = SettingsStore::at_dir(dir.path().to_path_buf());
        assert!(!store.read().sound_enabled);
        assert_eq!(store.read().trigger_key, "UP");

        let secret_folder = concat!("/Us", "ers/secret/folder");
        store
            .mutate(|s| {
                s.custom_output_folder = Some(secret_folder.into());
            })
            .expect("mutate");
        let export_path = dir.path().join("exported.json");
        store
            .export_to_file(&export_path, false)
            .expect("export redacted");
        let exported = fs::read_to_string(&export_path).expect("read export");
        assert!(!exported.contains(secret_folder));
    }
}
