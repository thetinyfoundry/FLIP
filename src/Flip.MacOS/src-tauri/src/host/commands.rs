use crate::core::evidence;
use crate::core::flip_settings::{FlipSettings, RecentConversion};
use crate::core::format_registry::FormatRegistry;
use crate::core::output_path_allocator;
use crate::core::policy;
use crate::core::quick_actions::{self, QuickActionsStatus};
use crate::core::settings_store::SettingsStore;
use crate::core::startup;
use crate::core::text_files;
use crate::core::updater::{self, UpdateCheckResult};
use crate::core::wheel_shortcut::{DragTriggerShortcut, IdleShortcut};
use crate::engines::bridge::{self, PermissionsStatus, ThumbnailResult};
use crate::engines::external_cli::{self, DetectedTools};
use crate::engines::{archive, image as flip_img, mesh_3d_vector_geo, quick_tools};
use crate::host::tray::{navigate_hub_to, refresh_tray_menu, reveal_logs_in_finder};
use crate::host::{
    hide_wheel, inspect_paths_with_settings, present_wheel_at, query_finder_selected_files,
    show_standard_window, spawn_open_reaped, sync_gaze_orb_window, HostState,
    HubNavigatePayload, InspectFilesResult, PreviewSessionPayload, WheelStatePayload,
};
use crate::routing::route_planner::{BatchConversionResult, BatchProgressEvent, RoutePlanner};
use crate::routing::traits::QuickToolDefinition;
use crate::services::{browser_drop, clipboard_flip};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

pub const LONG_CONVERSION_NOTIFY_THRESHOLD_SECS: u64 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatusPayload {
    pub tools: DetectedTools,
    pub image_io: bool,
    pub pdf_kit: bool,
    pub vision_ocr: bool,
    pub av_foundation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogFormatItem {
    pub extension: String,
    pub short_label: String,
    pub display_name: String,
    pub mime_type: String,
    pub category: String,
    pub grade: String,
    pub is_input_supported: bool,
    pub is_output_supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionCompletePayload {
    pub success: bool,
    pub batch: Option<BatchConversionResult>,
    pub zip_path: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub from_batch: bool,
}

struct ConversionBusyGuard {
    state: Arc<HostState>,
}

impl Drop for ConversionBusyGuard {
    fn drop(&mut self) {
        self.state.is_converting.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.state.active_cancel.lock() {
            *guard = None;
        }
    }
}

pub fn resolve_feedback_kind(kind: &str, sound_on: bool, haptics_on: bool) -> Option<&'static str> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "tick" => match (sound_on, haptics_on) {
            (true, true) => Some("tick"),
            (true, false) => Some("sound"),
            (false, true) => Some("alignment"),
            (false, false) => None,
        },
        "sound" => sound_on.then_some("sound"),
        "error" => sound_on.then_some("error"),
        "alignment" => haptics_on.then_some("alignment"),
        "level" => haptics_on.then_some("level"),
        "generic" => haptics_on.then_some("generic"),
        "success" => match (sound_on, haptics_on) {
            (true, true) => Some("success"),
            (true, false) => Some("success_sound"),
            (false, true) => Some("success_haptic"),
            (false, false) => None,
        },
        _ => None,
    }
}

pub fn dispatch_feedback(state: &HostState, kind: &str) {
    let settings = SettingsStore::current().read();
    let haptics_on = settings.haptic_intensity != "off";
    let Some(effective) = resolve_feedback_kind(kind, settings.sound_enabled, haptics_on) else {
        return;
    };

    let has_monitor = state
        .monitor_tx
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false);
    if has_monitor {
        state.send_monitor_command(json!({
            "cmd": "feedback",
            "kind": effective,
            "intensity": settings.haptic_intensity,
        }));
        return;
    }

    let wav = state.wav_path.lock().ok().and_then(|g| g.clone());
    let intensity = settings.haptic_intensity.clone();
    std::thread::spawn(move || {
        let _ = bridge::feedback_with_intensity(effective, wav.as_deref(), Some(&intensity));
    });
}

#[tauri::command]
pub fn get_wheel_state(state: State<'_, Arc<HostState>>) -> Result<WheelStatePayload, String> {
    state
        .wheel
        .lock()
        .map(|g| g.payload.clone())
        .map_err(|_| "Wheel state lock poisoned".to_string())
}

#[tauri::command]
pub fn wheel_set_face(
    face: String,
    _app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<WheelStatePayload, String> {
    let norm = if face.trim().eq_ignore_ascii_case("tools") {
        "tools".to_string()
    } else {
        "formats".to_string()
    };
    let payload = {
        let mut guard = state
            .wheel
            .lock()
            .map_err(|_| "Wheel state lock poisoned".to_string())?;
        guard.payload.face = norm.clone();
        guard.payload.clone()
    };
    Ok(payload)
}

#[tauri::command]
pub fn inspect_files(
    paths: Vec<String>,
    state: State<'_, Arc<HostState>>,
) -> Result<InspectFilesResult, String> {
    let settings = SettingsStore::current().read();
    Ok(inspect_paths_with_settings(&state.planner, &paths, &settings))
}

#[tauri::command]
pub async fn get_thumbnail(path: String, size: Option<u32>) -> Result<ThumbnailResult, String> {
    let sz = size.unwrap_or(128).clamp(16, 512);
    tokio::task::spawn_blocking(move || bridge::thumbnail(Path::new(&path), sz))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn wheel_drop_browser_payload(
    html: String,
    url: String,
    text: String,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<WheelStatePayload, String> {
    let cand = browser_drop::inspect_browser_payload(&html, &url, &text)
        .ok_or_else(|| "No convertible media URL or data URI found in dropped browser payload.".to_string())?;
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || {
        present_wheel_at(
            &app,
            &st,
            Vec::new(),
            false,
            false,
            false,
            None,
            Some(cand),
            None,
            None,
            None,
            None,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn wheel_flip_clipboard(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<WheelStatePayload, String> {
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || {
        let staging = SettingsStore::app_support_dir()
            .join("Staging")
            .join("Clipboard");
        let mat = clipboard_flip::materialize_clipboard(&staging);
        if !mat.success || mat.file_paths.is_empty() {
            return Err(mat
                .error_message
                .unwrap_or_else(|| "Clipboard has no convertible files, image, or text.".into()));
        }
        present_wheel_at(
            &app,
            &st,
            mat.file_paths,
            false,
            true,
            mat.uses_temporary_staging,
            Some(mat.description),
            None,
            None,
            None,
            None,
            None,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn execute_conversion(
    files: Vec<String>,
    target_spec: String,
    params: Option<Value>,
    pack_zip: Option<bool>,
    is_clipboard: Option<bool>,
    clipboard_temp_staging: Option<bool>,
    browser_candidate: Option<browser_drop::BrowserDropCandidate>,
    from_batch: Option<bool>,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<ConversionCompletePayload, String> {
    if state.is_converting.swap(true, Ordering::SeqCst) {
        return Err("Another conversion is already in progress.".to_string());
    }
    let st = Arc::clone(&*state);
    let _busy = ConversionBusyGuard {
        state: Arc::clone(&st),
    };

    let start_open_epoch = st.wheel.lock().ok().and_then(|mut guard| {
        if guard.is_open {
            guard.acted_epoch = guard.open_epoch;
            Some(guard.open_epoch)
        } else {
            None
        }
    });

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut cg) = st.active_cancel.lock() {
        *cg = Some(Arc::clone(&cancel));
    }

    let is_cb = is_clipboard.unwrap_or(false);
    let cb_temp = clipboard_temp_staging.unwrap_or(false);
    let pack = pack_zip.unwrap_or(false);
    let notify_always = from_batch.unwrap_or(false);
    let tool_params = params.unwrap_or(Value::Null);

    let app_h = app.clone();
    let st_clone = Arc::clone(&st);

    let res = tokio::task::spawn_blocking(move || -> ConversionCompletePayload {
        let started = Instant::now();
        let mut settings = SettingsStore::current().read();

        let mut source_paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        let mut temp_browser_dir: Option<PathBuf> = None;

        if source_paths.is_empty() {
            if let Some(cand) = browser_candidate {
                let bdir = std::env::temp_dir()
                    .join("FLIP")
                    .join("BrowserDrop")
                    .join(Uuid::new_v4().simple().to_string());
                let mat = browser_drop::materialize_candidate(&cand, &bdir, &cancel);
                if !mat.success {
                    return ConversionCompletePayload {
                        success: false,
                        batch: None,
                        zip_path: None,
                        error: mat.error_message,
                        from_batch: notify_always,
                    };
                }
                temp_browser_dir = Some(bdir);
                source_paths.push(PathBuf::from(mat.local_file_path));
                settings = browser_drop::effective_output_settings(&settings);
            }
        } else if is_cb {
            settings = clipboard_flip::effective_output_settings(&settings, cb_temp);
        }

        let exec = st_clone.planner.execute_batch(
            &source_paths,
            &target_spec,
            &settings,
            &tool_params,
            &cancel,
            true,
            |ev: BatchProgressEvent| {
                let _ = app_h.emit("conversion:progress", &ev);
            },
        );

        if let Some(bdir) = temp_browser_dir {
            let _ = fs::remove_dir_all(bdir);
        }

        match exec {
            Ok(batch) => {
                if let Some(wf) = st_clone.watch_folder.lock().ok().and_then(|g| g.clone()) {
                    for p in &batch.output_paths {
                        wf.register_generated_output(Path::new(p));
                    }
                }
                if !batch.trashed_pairs.is_empty() {
                    if let Ok(mut tp) = st_clone.last_trashed_pairs.lock() {
                        *tp = batch.trashed_pairs.clone();
                    }
                }

                let mut zip_path: Option<String> = None;
                if pack && !batch.output_paths.is_empty() {
                    let out_bufs: Vec<PathBuf> = batch.output_paths.iter().map(PathBuf::from).collect();
                    if let Some(first_parent) = out_bufs[0].parent() {
                        let stem = out_bufs[0]
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("flip_bundle");
                        let candidate_zip = next_zip_output_path(first_parent, stem);
                        let stage_zip = std::env::temp_dir()
                            .join(format!("flip_pack_{}.zip", Uuid::new_v4().simple()));
                        if archive::create_zip_from_files(&out_bufs, &stage_zip).is_ok()
                            && fs::rename(&stage_zip, &candidate_zip)
                                .or_else(|_| fs::copy(&stage_zip, &candidate_zip).map(|_| ()))
                                .is_ok()
                        {
                            let _ = fs::remove_file(&stage_zip);
                            zip_path = Some(candidate_zip.to_string_lossy().into_owned());
                        }
                    }
                }

                let ok = batch.succeeded_files > 0 && batch.failed_files == 0;
                if ok {
                    dispatch_feedback(&st_clone, "success");
                    if settings.enable_screen_edge_aura {
                        st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "success" }));
                    }
                } else if batch.failed_files > 0 {
                    dispatch_feedback(&st_clone, "error");
                    if settings.enable_screen_edge_aura {
                        st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "warning" }));
                    }
                }

                if notify_always || started.elapsed().as_secs() >= LONG_CONVERSION_NOTIFY_THRESHOLD_SECS {
                    let reveal = zip_path
                        .as_deref()
                        .or_else(|| batch.output_paths.first().map(String::as_str))
                        .map(Path::new);
                    let title = if ok {
                        "FLIP Conversion Complete"
                    } else {
                        "FLIP Conversion Finished"
                    };
                    let _ = bridge::notify(title, &batch.summary_message, reveal);
                }

                refresh_tray_menu(&app_h);
                let _ = app_h.emit("history:changed", json!({}));

                let payload = ConversionCompletePayload {
                    success: ok,
                    zip_path,
                    error: if ok {
                        None
                    } else {
                        batch
                            .reports
                            .iter()
                            .find_map(|r| r.error.clone())
                    },
                    batch: Some(batch),
                    from_batch: notify_always,
                };
                let _ = app_h.emit("conversion:complete", &payload);
                payload
            }
            Err(err) => {
                dispatch_feedback(&st_clone, "error");
                if settings.enable_screen_edge_aura {
                    st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "warning" }));
                }
                let payload = ConversionCompletePayload {
                    success: false,
                    batch: None,
                    zip_path: None,
                    error: Some(err),
                    from_batch: notify_always,
                };
                let _ = app_h.emit("conversion:complete", &payload);
                payload
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    if !notify_always && res.success {
        let has_trash = res
            .batch
            .as_ref()
            .map(|b| !b.trashed_pairs.is_empty())
            .unwrap_or(false);
        if !has_trash {
            if let Some(epoch) = start_open_epoch {
                let app_auto = app.clone();
                let st_auto = Arc::clone(&st);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(650));
                    let still_same = st_auto
                        .wheel
                        .lock()
                        .map(|g| g.is_open && g.open_epoch == epoch)
                        .unwrap_or(false)
                        && !st_auto.is_converting.load(Ordering::Relaxed);
                    if still_same {
                        hide_wheel(&app_auto, &st_auto, "completed-auto");
                    }
                });
            }
        }
    }

    Ok(res)
}

#[tauri::command]
pub async fn execute_recipe(
    files: Vec<String>,
    recipe_id: String,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<ConversionCompletePayload, String> {
    if state.is_converting.swap(true, Ordering::SeqCst) {
        return Err("Another conversion is already in progress.".to_string());
    }
    let st = Arc::clone(&*state);
    let _busy = ConversionBusyGuard {
        state: Arc::clone(&st),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut cg) = st.active_cancel.lock() {
        *cg = Some(Arc::clone(&cancel));
    }

    let app_h = app.clone();
    let st_clone = Arc::clone(&st);

    let res = tokio::task::spawn_blocking(move || -> ConversionCompletePayload {
        let started = Instant::now();
        let settings = SettingsStore::current().read();
        let Some(recipe) = settings.recipes.iter().find(|r| r.id == recipe_id).cloned() else {
            let err = format!("Unknown recipe `{recipe_id}`");
            dispatch_feedback(&st_clone, "error");
            if settings.enable_screen_edge_aura {
                st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "warning" }));
            }
            let payload = ConversionCompletePayload {
                success: false,
                zip_path: None,
                error: Some(err),
                batch: None,
                from_batch: true,
            };
            let _ = app_h.emit("conversion:complete", &payload);
            return payload;
        };

        let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        match st_clone.planner.execute_recipe(
            &paths,
            &recipe,
            &settings,
            &cancel,
            |ev| {
                let _ = app_h.emit("conversion:progress", &ev);
            },
        ) {
            Ok(batch) => {
                if let Some(wf) = st_clone.watch_folder.lock().ok().and_then(|g| g.clone()) {
                    for p in &batch.output_paths {
                        wf.register_generated_output(Path::new(p));
                    }
                }
                if !batch.trashed_pairs.is_empty() {
                    if let Ok(mut tp) = st_clone.last_trashed_pairs.lock() {
                        *tp = batch.trashed_pairs.clone();
                    }
                }
                let ok = batch.succeeded_files > 0 && batch.failed_files == 0;
                if ok {
                    dispatch_feedback(&st_clone, "success");
                    if settings.enable_screen_edge_aura {
                        st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "success" }));
                    }
                } else if batch.failed_files > 0 {
                    dispatch_feedback(&st_clone, "error");
                    if settings.enable_screen_edge_aura {
                        st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "warning" }));
                    }
                }
                if started.elapsed().as_secs() >= LONG_CONVERSION_NOTIFY_THRESHOLD_SECS {
                    let reveal = batch.output_paths.first().map(Path::new);
                    let title = if ok {
                        "FLIP Preset Complete"
                    } else {
                        "FLIP Preset Finished"
                    };
                    let _ = bridge::notify(title, &batch.summary_message, reveal);
                }
                refresh_tray_menu(&app_h);
                let _ = app_h.emit("history:changed", json!({}));
                let payload = ConversionCompletePayload {
                    success: ok,
                    zip_path: None,
                    error: if ok {
                        None
                    } else {
                        batch.reports.iter().find_map(|r| r.error.clone())
                    },
                    batch: Some(batch),
                    from_batch: true,
                };
                let _ = app_h.emit("conversion:complete", &payload);
                payload
            }
            Err(err) => {
                dispatch_feedback(&st_clone, "error");
                if settings.enable_screen_edge_aura {
                    st_clone.send_monitor_command(json!({ "cmd": "aura", "state": "warning" }));
                }
                let payload = ConversionCompletePayload {
                    success: false,
                    zip_path: None,
                    error: Some(err),
                    batch: None,
                    from_batch: true,
                };
                let _ = app_h.emit("conversion:complete", &payload);
                payload
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(res)
}

#[tauri::command]
pub async fn undo_last_trash(
    state: State<'_, Arc<HostState>>,
) -> Result<usize, String> {
    let pairs = {
        let mut guard = state
            .last_trashed_pairs
            .lock()
            .map_err(|_| "Undo lock poisoned".to_string())?;
        std::mem::take(&mut *guard)
    };
    if pairs.is_empty() {
        return Err("No recently trashed originals to restore.".to_string());
    }
    tokio::task::spawn_blocking(move || {
        let mut restored = 0usize;
        for (orig, trashed) in pairs {
            output_path_allocator::restore_from_trash(Path::new(&orig), Path::new(&trashed))?;
            restored += 1;
        }
        Ok(restored)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn cancel_conversion(state: State<'_, Arc<HostState>>) -> Result<(), String> {
    if let Ok(guard) = state.active_cancel.lock() {
        if let Some(flag) = guard.as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// QuickLook Preview Window (`preview`)
// -----------------------------------------------------------------------------

#[tauri::command]
pub async fn open_preview_window(
    path: String,
    tool_id: Option<String>,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<PreviewSessionPayload, String> {
    let st = Arc::clone(&*state);
    let app_h = app.clone();
    let payload = tokio::task::spawn_blocking(move || build_preview_session(&st, &path, tool_id.as_deref()))
        .await
        .map_err(|e| e.to_string())??;

    state.cleanup_active_preview_dir();
    if let Ok(mut pd) = state.active_preview_dir.lock() {
        *pd = Some(PathBuf::from(&payload.preview_dir));
    }
    if let Ok(mut pending) = state.pending_preview.lock() {
        *pending = Some(payload.clone());
    }

    hide_wheel(&app_h, &state, "open-preview");
    show_standard_window(&app_h, &state, "preview")?;
    if let Some(win) = app_h.get_webview_window("preview") {
        let _ = win.emit("preview:session", &payload);
    }
    Ok(payload)
}

#[tauri::command]
pub fn consume_preview_session(
    state: State<'_, Arc<HostState>>,
) -> Result<Option<PreviewSessionPayload>, String> {
    Ok(state
        .pending_preview
        .lock()
        .ok()
        .and_then(|mut g| g.take()))
}

#[tauri::command]
pub fn close_preview_session(app: AppHandle, state: State<'_, Arc<HostState>>) -> Result<(), String> {
    state.cleanup_active_preview_dir();
    if let Some(win) = app.get_webview_window("preview") {
        let _ = win.hide();
    }
    Ok(())
}

#[tauri::command]
pub async fn generate_preview_turntable(path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let out_dir = std::env::temp_dir().join("FLIP").join("Preview");
        fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let out_gif = out_dir.join(format!("turntable_{}.gif", Uuid::new_v4().simple()));
        let cancel = Arc::new(AtomicBool::new(false));
        mesh_3d_vector_geo::render_turntable_gif_for_file(Path::new(&path), &out_gif, &cancel)
            .map_err(|e| e.to_string())?;
        file_to_data_url(&out_gif, "image/gif")
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn save_crop_or_tool_from_preview(
    source_path: String,
    tool_id: String,
    params: Value,
) -> Result<BatchConversionResult, String> {
    tokio::task::spawn_blocking(move || {
        let settings = SettingsStore::current().read();
        let planner = RoutePlanner::new();
        let cancel = Arc::new(AtomicBool::new(false));
        planner.execute_batch(
            &[PathBuf::from(source_path)],
            &format!("tool:{tool_id}"),
            &settings,
            &params,
            &cancel,
            true,
            |_| {},
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

fn build_preview_session(
    state: &HostState,
    raw_path: &str,
    requested_tool: Option<&str>,
) -> Result<PreviewSessionPayload, String> {
    let valid = policy::validate_input_files(&[PathBuf::from(raw_path)])
        .map_err(|e| policy::localized_policy_error(&e))?;
    let src = valid[0].clone();
    policy::validate_container(&src).map_err(|e| policy::localized_policy_error(&e))?;

    let ext = policy::ext_lower(&src);
    let title = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("preview")
        .to_string();
    let started = Instant::now();
    let session_id = Uuid::new_v4().simple().to_string();
    let preview_dir = std::env::temp_dir()
        .join("FLIP")
        .join("Preview")
        .join(&session_id);
    fs::create_dir_all(&preview_dir).map_err(|e| e.to_string())?;

    let settings = SettingsStore::current().read();
    let bytes_len = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
    let size_label = format_bytes(bytes_len);

    // 1. 3D Mesh interactive viewport + Blueprint PNG
    if matches!(
        ext.as_str(),
        "stl" | "obj" | "ply" | "glb" | "gltf" | "3mf" | "dae" | "fbx"
    ) {
        let mesh = mesh_3d_vector_geo::build_interactive_mesh_data(&src).ok();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut bp_settings = settings.clone();
        bp_settings.output_mode = crate::core::flip_settings::OutputDirectoryMode::CustomFolder;
        bp_settings.custom_output_folder = Some(preview_dir.to_string_lossy().into_owned());
        bp_settings.replace_original = false;
        let bp_data_url = state
            .planner
            .execute_batch(
                std::slice::from_ref(&src),
                "png",
                &bp_settings,
                &Value::Null,
                &cancel,
                false,
                |_| {},
            )
            .ok()
            .and_then(|b| b.output_paths.into_iter().next())
            .and_then(|p| file_to_data_url(Path::new(&p), "image/png").ok());

        let meta = if let Some(ref m) = mesh {
            format!(
                "{} · {} vertices · {} triangles · {:.2} × {:.2} × {:.2}",
                ext.to_ascii_uppercase(),
                m.vertex_count,
                m.triangle_count,
                m.size_x,
                m.size_y,
                m.size_z
            )
        } else {
            format!("{} · {}", ext.to_ascii_uppercase(), size_label)
        };

        return Ok(PreviewSessionPayload {
            id: session_id,
            tool_id: requested_tool.unwrap_or("turntable_3d").to_string(),
            title,
            source_path: src.to_string_lossy().into_owned(),
            source_ext: ext,
            preview_dir: preview_dir.to_string_lossy().into_owned(),
            kind: "mesh3d".into(),
            primary_image_data_url: bp_data_url.clone(),
            blueprint_image_data_url: bp_data_url,
            interactive_mesh: mesh,
            hex_colors: Vec::new(),
            waveform_peaks: Vec::new(),
            audio_data_url: None,
            text_content: None,
            table_rows: Vec::new(),
            archive_entries: Vec::new(),
            metadata: meta,
            generation_ms: started.elapsed().as_millis() as u64,
            image_width: None,
            image_height: None,
            pdf_page_count: None,
        });
    }

    // 2. Raster images (+ optional Crop / Palette interactive preview)
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "webp" | "bmp" | "gif" | "tiff" | "heic" | "avif" | "svg"
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let preview_png = preview_dir.join("preview.png");
        let (img_url, w, h, colors) = if ext == "svg" {
            let mut ps = settings.clone();
            ps.output_mode = crate::core::flip_settings::OutputDirectoryMode::CustomFolder;
            ps.custom_output_folder = Some(preview_dir.to_string_lossy().into_owned());
            ps.replace_original = false;
            if let Ok(res) = state
                .planner
                .execute_batch(std::slice::from_ref(&src), "png", &ps, &Value::Null, &cancel, false, |_| {})
            {
                if let Some(p) = res.output_paths.first() {
                    let img = image::open(p).ok();
                    let dims = img.as_ref().map(|i| (i.width(), i.height()));
                    let hex = img
                        .as_ref()
                        .map(|i| {
                            quick_tools::extract_dominant_colors(i, 6)
                                .into_iter()
                                .map(|(c, _)| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]))
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        file_to_data_url(Path::new(p), "image/png").ok(),
                        dims.map(|d| d.0),
                        dims.map(|d| d.1),
                        hex,
                    )
                } else {
                    (None, None, None, Vec::new())
                }
            } else {
                (None, None, None, Vec::new())
            }
        } else {
            let decoded = flip_img::decode_image(&src, &preview_dir, &cancel)
                .map_err(|e| e.to_string())?;
            let w = decoded.width();
            let h = decoded.height();
            let hex: Vec<String> = quick_tools::extract_dominant_colors(&decoded, 6)
                .into_iter()
                .map(|(c, _)| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]))
                .collect();
            let thumb = if w.max(h) > 1600 {
                decoded.thumbnail(1600, 1600)
            } else {
                decoded
            };
            thumb
                .save_with_format(&preview_png, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            (
                file_to_data_url(&preview_png, "image/png").ok(),
                Some(w),
                Some(h),
                hex,
            )
        };

        let meta = match (w, h) {
            (Some(iw), Some(ih)) => format!(
                "{} · {} × {} px · {} · {} dominant colors",
                ext.to_ascii_uppercase(),
                iw,
                ih,
                size_label,
                colors.len()
            ),
            _ => format!("{} · {}", ext.to_ascii_uppercase(), size_label),
        };

        return Ok(PreviewSessionPayload {
            id: session_id,
            tool_id: requested_tool.unwrap_or("image").to_string(),
            title,
            source_path: src.to_string_lossy().into_owned(),
            source_ext: ext,
            preview_dir: preview_dir.to_string_lossy().into_owned(),
            kind: "image".into(),
            primary_image_data_url: img_url,
            blueprint_image_data_url: None,
            interactive_mesh: None,
            hex_colors: colors,
            waveform_peaks: Vec::new(),
            audio_data_url: None,
            text_content: None,
            table_rows: Vec::new(),
            archive_entries: Vec::new(),
            metadata: meta,
            generation_ms: started.elapsed().as_millis() as u64,
            image_width: w,
            image_height: h,
            pdf_page_count: None,
        });
    }

    // 3. Audio waveform
    if matches!(
        ext.as_str(),
        "wav" | "mp3" | "flac" | "m4a" | "ogg" | "aac" | "opus" | "aiff"
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let wav_for_peaks = if ext == "wav" {
            src.clone()
        } else {
            let tmp_wav = preview_dir.join("wave.wav");
            let mut ps = settings.clone();
            ps.output_mode = crate::core::flip_settings::OutputDirectoryMode::CustomFolder;
            ps.custom_output_folder = Some(preview_dir.to_string_lossy().into_owned());
            ps.replace_original = false;
            state
                .planner
                .execute_batch(std::slice::from_ref(&src), "wav", &ps, &Value::Null, &cancel, false, |_| {})
                .ok()
                .and_then(|b| b.output_paths.into_iter().next())
                .map(PathBuf::from)
                .unwrap_or(tmp_wav)
        };
        let peaks = quick_tools::extract_wav_peaks(&wav_for_peaks, 160).unwrap_or_default();
        let (audio_src, audio_mime): (&Path, &str) = match ext.as_str() {
            "wav" => (&src, "audio/wav"),
            "mp3" => (&src, "audio/mpeg"),
            "m4a" => (&src, "audio/mp4"),
            "aac" => (&src, "audio/aac"),
            "ogg" => (&src, "audio/ogg"),
            "flac" => (&src, "audio/flac"),
            _ => (&wav_for_peaks, "audio/wav"),
        };
        let audio_data_url = if audio_src.is_file()
            && fs::metadata(audio_src)
                .map(|m| m.len() <= 16 * 1024 * 1024)
                .unwrap_or(false)
        {
            file_to_data_url(audio_src, audio_mime).ok()
        } else {
            None
        };
        return Ok(PreviewSessionPayload {
            id: session_id,
            tool_id: requested_tool.unwrap_or("waveform").to_string(),
            title,
            source_path: src.to_string_lossy().into_owned(),
            source_ext: ext.clone(),
            preview_dir: preview_dir.to_string_lossy().into_owned(),
            kind: "audio".into(),
            primary_image_data_url: None,
            blueprint_image_data_url: None,
            interactive_mesh: None,
            hex_colors: Vec::new(),
            waveform_peaks: peaks,
            audio_data_url,
            text_content: None,
            table_rows: Vec::new(),
            archive_entries: Vec::new(),
            metadata: format!("{} · {}", ext.to_ascii_uppercase(), size_label),
            generation_ms: started.elapsed().as_millis() as u64,
            image_width: None,
            image_height: None,
            pdf_page_count: None,
        });
    }

    // 4. PDF page 1 render via PDFKit bridge
    if ext == "pdf" {
        let cancel = Arc::new(AtomicBool::new(false));
        let rendered = bridge::convert_pdf_render(&src, &preview_dir, "png", 150, Some(&cancel))
            .unwrap_or_default();
        let page_count = rendered.len().max(1);
        let img_url = rendered
            .first()
            .and_then(|p| file_to_data_url(p, "image/png").ok());
        return Ok(PreviewSessionPayload {
            id: session_id,
            tool_id: "pdf".into(),
            title,
            source_path: src.to_string_lossy().into_owned(),
            source_ext: ext,
            preview_dir: preview_dir.to_string_lossy().into_owned(),
            kind: "pdf".into(),
            primary_image_data_url: img_url,
            blueprint_image_data_url: None,
            interactive_mesh: None,
            hex_colors: Vec::new(),
            waveform_peaks: Vec::new(),
            audio_data_url: None,
            text_content: None,
            table_rows: Vec::new(),
            archive_entries: Vec::new(),
            metadata: format!("PDF · {} page(s) · {}", page_count, size_label),
            generation_ms: started.elapsed().as_millis() as u64,
            image_width: None,
            image_height: None,
            pdf_page_count: Some(page_count),
        });
    }

    // 5. ZIP / CBZ / EPUB listing
    if matches!(ext.as_str(), "zip" | "cbz" | "epub") {
        let mut entries = Vec::new();
        if let Ok(f) = File::open(&src) {
            if let Ok(mut z) = zip::ZipArchive::new(f) {
                for i in 0..z.len().min(300) {
                    if let Ok(entry) = z.by_index(i) {
                        entries.push(format!("{}  ({})", entry.name(), format_bytes(entry.size())));
                    }
                }
            }
        }
        return Ok(PreviewSessionPayload {
            id: session_id,
            tool_id: "archive".into(),
            title,
            source_path: src.to_string_lossy().into_owned(),
            source_ext: ext.clone(),
            preview_dir: preview_dir.to_string_lossy().into_owned(),
            kind: "archive".into(),
            primary_image_data_url: None,
            blueprint_image_data_url: None,
            interactive_mesh: None,
            hex_colors: Vec::new(),
            waveform_peaks: Vec::new(),
            audio_data_url: None,
            text_content: None,
            table_rows: Vec::new(),
            archive_entries: entries.clone(),
            metadata: format!(
                "{} · {} entry(ies) shown · {}",
                ext.to_ascii_uppercase(),
                entries.len(),
                size_label
            ),
            generation_ms: started.elapsed().as_millis() as u64,
            image_width: None,
            image_height: None,
            pdf_page_count: None,
        });
    }

    // 6. Tabular text (CSV / TSV)
    if matches!(ext.as_str(), "csv" | "tsv") {
        if let Ok(raw) = read_bounded_text(&src, 256 * 1024) {
            let table = text_files::read_table(&raw, &ext);
            let preview_rows: Vec<Vec<String>> = table.into_iter().take(120).collect();
            return Ok(PreviewSessionPayload {
                id: session_id,
                tool_id: "table".into(),
                title,
                source_path: src.to_string_lossy().into_owned(),
                source_ext: ext.clone(),
                preview_dir: preview_dir.to_string_lossy().into_owned(),
                kind: "table".into(),
                primary_image_data_url: None,
                blueprint_image_data_url: None,
                interactive_mesh: None,
                hex_colors: Vec::new(),
                waveform_peaks: Vec::new(),
                audio_data_url: None,
                text_content: None,
                table_rows: preview_rows.clone(),
                archive_entries: Vec::new(),
                metadata: format!(
                    "{} · {} rows · {}",
                    ext.to_ascii_uppercase(),
                    preview_rows.len(),
                    size_label
                ),
                generation_ms: started.elapsed().as_millis() as u64,
                image_width: None,
                image_height: None,
                pdf_page_count: None,
            });
        }
    }

    // 7. Generic text/code preview + fallback metadata
    let text_snippet = read_bounded_text(&src, 128 * 1024).ok();
    Ok(PreviewSessionPayload {
        id: session_id,
        tool_id: "quicklook".into(),
        title,
        source_path: src.to_string_lossy().into_owned(),
        source_ext: ext.clone(),
        preview_dir: preview_dir.to_string_lossy().into_owned(),
        kind: if text_snippet.is_some() {
            "text".into()
        } else {
            "binary".into()
        },
        primary_image_data_url: None,
        blueprint_image_data_url: None,
        interactive_mesh: None,
        hex_colors: Vec::new(),
        waveform_peaks: Vec::new(),
        audio_data_url: None,
        text_content: text_snippet,
        table_rows: Vec::new(),
        archive_entries: Vec::new(),
        metadata: format!("{} · {}", ext.to_ascii_uppercase(), size_label),
        generation_ms: started.elapsed().as_millis() as u64,
        image_width: None,
        image_height: None,
        pdf_page_count: None,
    })
}

// -----------------------------------------------------------------------------
// SettingsHub (`hub`), Gaze Orb (`gaze`), Welcome (`welcome`), Permissions
// -----------------------------------------------------------------------------

#[tauri::command]
pub fn get_settings() -> Result<FlipSettings, String> {
    let mut s = SettingsStore::current().read();
    startup::sync_settings_with_launch_agent(&mut s);
    Ok(s)
}

#[tauri::command]
pub fn save_settings(
    mut settings: FlipSettings,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<FlipSettings, String> {
    DragTriggerShortcut::parse(Some(&settings.trigger_key)).map_err(|e| e.to_string())?;
    IdleShortcut::parse(&settings.idle_shortcut).map_err(|e| e.to_string())?;

    let prev = SettingsStore::current().read();
    settings.has_completed_first_run_tour =
        settings.has_completed_first_run_tour || prev.has_completed_first_run_tour;
    if settings.recent_conversions.is_empty() && !prev.recent_conversions.is_empty() {
        settings.recent_conversions = prev.recent_conversions.clone();
    }

    let desired_login = settings.launch_at_login;
    let actual_login = startup::is_launch_at_login_enabled();
    if desired_login != prev.launch_at_login || desired_login != actual_login {
        startup::set_launch_at_login(desired_login)?;
    }

    let saved = SettingsStore::current().save(settings)?;
    state.sync_monitor_config();
    if let Some(wf) = state.watch_folder.lock().ok().and_then(|g| g.clone()) {
        wf.reload_rules(None);
    }
    sync_gaze_orb_window(&app, &state);
    refresh_tray_menu(&app);
    let _ = app.emit("settings:changed", &saved);
    Ok(saved)
}

#[tauri::command]
pub fn reset_settings(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<FlipSettings, String> {
    let prev = SettingsStore::current().read();
    let fresh = FlipSettings {
        has_completed_first_run_tour: prev.has_completed_first_run_tour,
        ..Default::default()
    };
    let saved = SettingsStore::current().save(fresh)?;
    state.sync_monitor_config();
    if let Some(wf) = state.watch_folder.lock().ok().and_then(|g| g.clone()) {
        wf.reload_rules(None);
    }
    sync_gaze_orb_window(&app, &state);
    refresh_tray_menu(&app);
    let _ = app.emit("settings:changed", &saved);
    Ok(saved)
}

#[tauri::command]
pub fn export_settings(dest_path: String, include_machine_paths: Option<bool>) -> Result<(), String> {
    SettingsStore::current().export_to_file(Path::new(&dest_path), include_machine_paths.unwrap_or(false))
}

#[tauri::command]
pub fn import_settings(
    src_path: String,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<FlipSettings, String> {
    let saved = SettingsStore::current().import_from_file(Path::new(&src_path))?;
    state.sync_monitor_config();
    if let Some(wf) = state.watch_folder.lock().ok().and_then(|g| g.clone()) {
        wf.reload_rules(None);
    }
    sync_gaze_orb_window(&app, &state);
    refresh_tray_menu(&app);
    let _ = app.emit("settings:changed", &saved);
    Ok(saved)
}

#[tauri::command]
pub async fn get_engine_status() -> Result<EngineStatusPayload, String> {
    let settings = SettingsStore::current().read();
    let tools = tokio::task::spawn_blocking(move || external_cli::detect_all_tools(&settings))
        .await
        .map_err(|e| e.to_string())?;
    Ok(EngineStatusPayload {
        tools,
        image_io: true,
        pdf_kit: true,
        vision_ocr: true,
        av_foundation: true,
    })
}

#[tauri::command]
pub fn get_all_formats() -> Vec<CatalogFormatItem> {
    FormatRegistry::all()
        .iter()
        .map(|d| CatalogFormatItem {
            extension: d.extension.to_string(),
            short_label: FormatRegistry::get_wheel_short_label(d.extension),
            display_name: d.display_name.to_string(),
            mime_type: d.mime_type.to_string(),
            category: d.category.as_str().to_string(),
            grade: format!("{:?}", d.grade),
            is_input_supported: d.is_input_supported,
            is_output_supported: d.is_output_supported,
        })
        .collect()
}

#[tauri::command]
pub fn get_all_quick_tools(state: State<'_, Arc<HostState>>) -> Vec<QuickToolDefinition> {
    state
        .planner
        .quick_tools()
        .iter()
        .map(|t| t.definition())
        .collect()
}

#[tauri::command]
pub fn get_recent_conversions() -> Vec<RecentConversion> {
    SettingsStore::current().read().recent_conversions
}

#[tauri::command]
pub fn clear_recent_conversions(app: AppHandle) -> Result<(), String> {
    SettingsStore::current().mutate(|s| {
        s.recent_conversions.clear();
    })?;
    refresh_tray_menu(&app);
    let _ = app.emit("history:changed", json!({}));
    Ok(())
}

#[tauri::command]
pub fn consume_hub_navigation(
    state: State<'_, Arc<HostState>>,
) -> Result<Option<HubNavigatePayload>, String> {
    let mut guard = state
        .pending_hub_nav
        .lock()
        .map_err(|_| "Hub navigation lock poisoned".to_string())?;
    state.hub_mounted.store(true, Ordering::SeqCst);
    Ok(guard.take())
}

#[tauri::command]
pub async fn open_window(
    label: String,
    tab: Option<String>,
    files: Option<Vec<String>>,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<(), String> {
    let st = Arc::clone(&*state);
    if label == "wheel" {
        tokio::task::spawn_blocking(move || {
            let sel = files.unwrap_or_else(query_finder_selected_files);
            present_wheel_at(
                &app, &st, sel, false, false, false, None, None, None, None, None, None,
            )
            .map(|_| ())
        })
        .await
        .map_err(|e| e.to_string())?
    } else if label == "hub" {
        hide_wheel(&app, &st, "open-hub");
        navigate_hub_to(&app, &st, tab.as_deref().unwrap_or("wheel"), files.unwrap_or_default(), false);
        Ok(())
    } else {
        hide_wheel(&app, &st, &format!("open-{label}"));
        show_standard_window(&app, &st, &label)
    }
}

#[tauri::command]
pub async fn open_gaze_wheel(
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<(), String> {
    let st = Arc::clone(&*state);
    tokio::task::spawn_blocking(move || {
        let selected = query_finder_selected_files();
        present_wheel_at(
            &app,
            &st,
            selected,
            false,
            false,
            false,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn move_gaze_window(x: f64, y: f64, app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("gaze") {
        let _ = win.set_position(tauri::Position::Logical(tauri::LogicalPosition::new(x, y)));
    }
    Ok(())
}

#[tauri::command]
pub fn play_wheel_feedback(kind: String, state: State<'_, Arc<HostState>>) -> Result<(), String> {
    dispatch_feedback(&state, &kind);
    Ok(())
}

#[tauri::command]
pub fn dismiss_wheel(
    reason: String,
    app: AppHandle,
    state: State<'_, Arc<HostState>>,
) -> Result<(), String> {
    hide_wheel(&app, &state, &reason);
    Ok(())
}

#[tauri::command]
pub async fn get_permissions_status(
    state: State<'_, Arc<HostState>>,
) -> Result<PermissionsStatus, String> {
    let status = tokio::task::spawn_blocking(|| bridge::permissions(false, false, false, false))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    if let Ok(mut guard) = state.last_permissions.lock() {
        *guard = Some(status.clone());
    }
    Ok(status)
}

#[tauri::command]
pub async fn request_permission(
    kind: String,
    state: State<'_, Arc<HostState>>,
) -> Result<PermissionsStatus, String> {
    let st = Arc::clone(&*state);
    let status = tokio::task::spawn_blocking(move || match kind.as_str() {
        "accessibility_prompt" => bridge::permissions(true, true, false, false),
        "repair_accessibility" => bridge::repair_accessibility(),
        "open_accessibility" => bridge::permissions(false, true, false, false),
        "open_automation" => bridge::permissions(false, false, true, false),
        "open_input_monitoring" => bridge::permissions(false, false, false, true),
        other => Err(bridge::BridgeError::CommandFailed(
            "permissions".into(),
            format!("Unknown permission kind: {other}"),
        )),
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    if let Ok(mut guard) = st.last_permissions.lock() {
        *guard = Some(status.clone());
    }
    st.send_monitor_command(json!({ "cmd": "recheck_permissions" }));
    Ok(status)
}

#[tauri::command]
pub async fn get_quick_actions_status() -> Result<QuickActionsStatus, String> {
    tokio::task::spawn_blocking(|| Ok(quick_actions::get_quick_actions_status()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_finder_quick_actions(
    install_cli: Option<bool>,
) -> Result<QuickActionsStatus, String> {
    let with_cli = install_cli.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        let status = quick_actions::install_quick_actions()?;
        if with_cli {
            if let Some(ref exe) = status.cli_executable {
                let _ = quick_actions::install_cli_symlink_in(
                    &quick_actions::default_cli_symlink_dir(),
                    Path::new(exe),
                );
            }
        }
        Ok(quick_actions::get_quick_actions_status())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn uninstall_finder_quick_actions(
    remove_cli: Option<bool>,
) -> Result<QuickActionsStatus, String> {
    let with_cli = remove_cli.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        quick_actions::remove_quick_actions()?;
        if with_cli {
            let link = quick_actions::default_cli_symlink_dir().join("flip");
            if fs::symlink_metadata(&link)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                let _ = fs::remove_file(link);
            }
        }
        Ok(quick_actions::get_quick_actions_status())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn check_for_updates(repo_url: Option<String>) -> Result<UpdateCheckResult, String> {
    tokio::task::spawn_blocking(move || updater::check_for_updates(repo_url.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn open_release_url(url: String) -> Result<(), String> {
    let validated = updater::validate_release_html_url(&url)?;
    spawn_open_reaped([validated.as_str()])
}

#[tauri::command]
pub fn open_support_url() -> Result<(), String> {
    let validated = updater::validate_support_url(None)?;
    spawn_open_reaped([validated.as_str()])
}

#[tauri::command]
pub async fn reveal_in_finder(paths: Vec<String>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&Path> = paths.iter().map(Path::new).collect();
        bridge::finder_reveal(&refs)
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn reveal_logs() -> Result<(), String> {
    reveal_logs_in_finder()
}

#[tauri::command]
pub async fn get_diagnostics_report() -> Result<String, String> {
    tokio::task::spawn_blocking(|| {
        let settings = SettingsStore::current().read();
        let tools = external_cli::detect_all_tools(&settings);
        let summary = format!(
            "Trigger: {} | Idle: {} | Clipboard: {} | Engines: ffmpeg={}, pandoc={}, libreoffice={}, gs={}, whisper={}",
            settings.trigger_key,
            settings.idle_shortcut,
            settings.clipboard_shortcut.to_monitor_spec(),
            tools.ffmpeg.is_some(),
            tools.pandoc.is_some(),
            tools.libreoffice.is_some(),
            tools.ghostscript.is_some(),
            tools.whisper_cli.is_some(),
        );
        evidence::build_redacted_diagnostics_markdown(updater::current_version(), &summary)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_files_dialog() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(|| {
        let script = r#"
set chosen to choose file with prompt "Select files for FLIP" with multiple selections allowed
set out to ""
repeat with f in chosen
    set out to out & POSIX path of f & linefeed
end repeat
return out
"#;
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        let s = String::from_utf8_lossy(&out.stdout);
        Ok(s.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pick_folder_dialog() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(|| {
        let script = r#"POSIX path of (choose folder with prompt "Select folder for FLIP")"#;
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Ok(None);
        }
        let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok((!trimmed.is_empty()).then_some(trimmed))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn next_zip_output_path(dir: &Path, stem: &str) -> PathBuf {
    let direct = dir.join(format!("{stem}_converted.zip"));
    if !direct.exists() {
        return direct;
    }
    for i in 1..=9999 {
        let cand = dir.join(format!("{stem}_converted_{i}.zip"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}.zip", Uuid::new_v4().simple()))
}

fn file_to_data_url(path: &Path, mime: &str) -> Result<String, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    f.take(16 * 1024 * 1024)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
    Ok(format!("data:{mime};base64,{b64}"))
}

fn read_bounded_text(path: &Path, max_bytes: usize) -> Result<String, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.iter().take(512).any(|&b| b == 0) {
        return Err("Binary payload".into());
    }
    Ok(text_files::decode_bytes(&buf))
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{mb:.2} MB");
    }
    format!("{:.2} GB", mb / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_feedback_respects_sound_and_haptics() {
        assert_eq!(resolve_feedback_kind("tick", true, true), Some("tick"));
        assert_eq!(resolve_feedback_kind("tick", true, false), Some("sound"));
        assert_eq!(resolve_feedback_kind("tick", false, true), Some("alignment"));
        assert_eq!(resolve_feedback_kind("tick", false, false), None);
        assert_eq!(resolve_feedback_kind("success", false, true), Some("success_haptic"));
    }
}
