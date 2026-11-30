pub mod commands;
pub mod monitor;
pub mod tray;

use crate::core::evidence;
use crate::core::flip_settings::FlipSettings;
use crate::core::format_category::FormatCategory;
use crate::core::format_registry::FormatRegistry;
use crate::core::policy::{self, validate_input_files, PolicyError};
use crate::core::settings_store::SettingsStore;
use crate::core::wheel_shortcut::{ShortcutOrderGate, ShortcutPressGate};
use crate::core::wheel_sound::{resolve_sound_path, synthesize_wave_for, SoundEffect};
use crate::engines::bridge::{self, PermissionsStatus};
use crate::engines::mesh_3d_vector_geo::InteractiveMeshData;
use crate::routing::route_planner::{ExtensionGroupPlan, RoutePlanner, WheelFormatOption};
use crate::routing::traits::QuickToolDefinition;
use crate::services::browser_drop::BrowserDropCandidate;
use crate::services::watch_folder::WatchFolderService;
use monitor::{clamp_to_screen, MonitorScreenGeom};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::path::BaseDirectory;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const WHEEL_WINDOW_SIZE: i32 = 600;
pub const GAZE_WINDOW_SIZE: i32 = 84;

pub fn spawn_open_reaped<I, S>(args: I) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let child = std::process::Command::new("/usr/bin/open")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to invoke /usr/bin/open: {e}"))?;

    let _ = std::thread::Builder::new()
        .name("flip-open-reaper".to_string())
        .spawn(move || {
            if let Ok(out) = child.wait_with_output() {
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    evidence::log(
                        "host.open.failed",
                        Some(json!({ "status": out.status.code(), "stderr": stderr })),
                    );
                }
            }
        });
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelOverlayConfig {
    pub focusable: bool,
    pub order_front: bool,
    pub make_key: bool,
    pub window_level: isize,
    pub hides_on_deactivate: bool,
    pub can_join_all_spaces: bool,
    pub full_screen_auxiliary: bool,
    pub ignores_cycle: bool,
    pub transient: bool,
    pub logical_bounds: Option<(f64, f64, f64, f64)>,
}

pub fn wheel_overlay_config(is_drag: bool, order_front: bool) -> WheelOverlayConfig {
    WheelOverlayConfig {
        focusable: !is_drag,
        order_front,
        make_key: !is_drag,
        window_level: 101,
        hides_on_deactivate: false,
        can_join_all_spaces: true,
        full_screen_auxiliary: true,
        ignores_cycle: true,
        transient: true,
        logical_bounds: None,
    }
}

pub fn gaze_overlay_config(order_front: bool, bounds: Option<(f64, f64, f64, f64)>) -> WheelOverlayConfig {
    WheelOverlayConfig {
        focusable: false,
        order_front,
        make_key: false,
        window_level: 25, // kCGFloatingWindowLevel / NSFloatingWindowLevel
        hides_on_deactivate: false,
        can_join_all_spaces: true,
        full_screen_auxiliary: true,
        ignores_cycle: true,
        transient: false,
        logical_bounds: bounds,
    }
}

struct WheelInitialEmit {
    cursor_x: f64,
    cursor_y: f64,
    fallback_payload: WheelStatePayload,
}

pub fn configure_wheel_overlay(win: &WebviewWindow, cfg: WheelOverlayConfig) {
    configure_wheel_overlay_internal(win, cfg, None, None);
}

#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn configure_wheel_overlay_internal(
    win: &WebviewWindow,
    cfg: WheelOverlayConfig,
    sync_target: Option<(Arc<HostState>, u64)>,
    initial_emit: Option<WheelInitialEmit>,
) {
    #[cfg(not(target_os = "macos"))]
    let _ = win.set_visible_on_all_workspaces(cfg.can_join_all_spaces);
    let _ = win.set_focusable(cfg.focusable);

    #[cfg(target_os = "macos")]
    {
        let fallback_for_err = initial_emit.as_ref().map(|i| i.fallback_payload.clone());
        let win_for_emit = win.clone();
        let res = win.with_webview(move |webview| {
            use objc2_app_kit::{
                NSApplication, NSColor, NSFloatingWindowLevel, NSPopUpMenuWindowLevel, NSScreen,
                NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
            };
            use objc2_foundation::{MainThreadMarker, NSPoint, NSSize};
            let ptr = webview.ns_window().cast::<NSWindow>();
            if ptr.is_null() {
                if let Some(init) = initial_emit {
                    let _ = win_for_emit.emit("wheel:state", &init.fallback_payload);
                    let _ = win_for_emit.emit(
                        "wheel:pointer-move",
                        json!({
                            "localX": init.fallback_payload.origin_x,
                            "localY": init.fallback_payload.origin_y,
                        }),
                    );
                }
                return;
            }
            // SAFETY: `with_webview` executes on macOS main thread with valid NSWindow.
            unsafe {
                let ns_win = &*ptr;
                if ns_win.isOpaque() {
                    ns_win.setOpaque(false);
                    ns_win.setBackgroundColor(Some(&NSColor::clearColor()));
                }
                if ns_win.hasShadow() {
                    ns_win.setHasShadow(false);
                }
                let mut behavior = NSWindowCollectionBehavior::empty();
                if cfg.can_join_all_spaces {
                    behavior |= NSWindowCollectionBehavior::CanJoinAllSpaces;
                }
                if cfg.full_screen_auxiliary {
                    behavior |= NSWindowCollectionBehavior::FullScreenAuxiliary;
                }
                if cfg.ignores_cycle {
                    behavior |= NSWindowCollectionBehavior::IgnoresCycle;
                }
                if cfg.transient {
                    behavior |= NSWindowCollectionBehavior::Transient;
                }
                if ns_win.collectionBehavior() != behavior {
                    ns_win.setCollectionBehavior(behavior);
                }
                let level = match cfg.window_level {
                    101 => NSPopUpMenuWindowLevel,
                    25 => NSFloatingWindowLevel,
                    other => other,
                };
                if ns_win.level() != level {
                    ns_win.setLevel(level);
                }
                if ns_win.hidesOnDeactivate() != cfg.hides_on_deactivate {
                    ns_win.setHidesOnDeactivate(cfg.hides_on_deactivate);
                }
                if ns_win.animationBehavior() != NSWindowAnimationBehavior::None {
                    ns_win.setAnimationBehavior(NSWindowAnimationBehavior::None);
                }

                if let Some((ref host_state, expected_epoch)) = sync_target {
                    let is_current = host_state
                        .wheel
                        .lock()
                        .map(|g| g.is_open && g.open_epoch == expected_epoch)
                        .unwrap_or(false);
                    if !is_current {
                        return;
                    }
                }

                let mtm = MainThreadMarker::new();
                if let (Some((x, y, width, height)), Some(mtm)) = (cfg.logical_bounds, mtm) {
                    if let Some(primary) = NSScreen::screens(mtm).firstObject() {
                        let primary_height = primary.frame().size.height;
                        let cur_frame = ns_win.frame();
                        if (cur_frame.size.width - width).abs() > 0.5
                            || (cur_frame.size.height - height).abs() > 0.5
                        {
                            ns_win.setContentSize(NSSize::new(width, height));
                        }
                        ns_win.setFrameTopLeftPoint(NSPoint::new(x, primary_height - y));
                        let actual_frame = ns_win.frame();
                        let actual_x = actual_frame.origin.x.round() as i32;
                        let actual_y = (primary_height
                            - (actual_frame.origin.y + actual_frame.size.height))
                            .round() as i32;
                        if let Some((ref host_state, expected_epoch)) = sync_target {
                            if let Ok(mut guard) = host_state.wheel.lock() {
                                if guard.is_open && guard.open_epoch == expected_epoch {
                                    guard.window_x = actual_x;
                                    guard.window_y = actual_y;
                                    if let Some(ref init) = initial_emit {
                                        guard.payload.origin_x = init.cursor_x - actual_x as f64;
                                        guard.payload.origin_y = init.cursor_y - actual_y as f64;
                                    }
                                }
                            }
                        }
                    }
                }

                let pointer_origin = if let Some(init) = initial_emit {
                    let synced_payload = if let Some((ref host_state, expected_epoch)) = sync_target {
                        host_state.wheel.lock().ok().and_then(|guard| {
                            if guard.is_open && guard.open_epoch == expected_epoch {
                                Some(guard.payload.clone())
                            } else {
                                None
                            }
                        })
                    } else {
                        Some(init.fallback_payload)
                    };
                    if let Some(payload_to_emit) = synced_payload {
                        let _ = win_for_emit.emit("wheel:state", &payload_to_emit);
                        Some((payload_to_emit.origin_x, payload_to_emit.origin_y))
                    } else {
                        None
                    }
                } else {
                    None
                };

                if cfg.order_front {
                    if let Some(mtm) = mtm {
                        let ns_app = NSApplication::sharedApplication(mtm);
                        if ns_app.isHidden() {
                            ns_app.unhideWithoutActivation();
                        }
                        if cfg.make_key {
                            #[allow(deprecated)]
                            ns_app.activateIgnoringOtherApps(true);
                        }
                    }
                    // Always order front regardless so macOS Cooperative Activation never suppresses the overlay.
                    ns_win.orderFrontRegardless();
                    if cfg.make_key {
                        ns_win.makeKeyAndOrderFront(None);
                        let _ = win_for_emit.set_focus();
                    }
                }

                // Emit pointer-move AFTER ordering window front so WebKit is visible and un-occluded.
                if let Some((ox, oy)) = pointer_origin {
                    let _ = win_for_emit.emit(
                        "wheel:pointer-move",
                        json!({
                            "localX": ox,
                            "localY": oy,
                        }),
                    );
                }
            }
        });
        if res.is_err() {
            if let Some(payload) = fallback_for_err {
                let _ = win.emit("wheel:state", &payload);
                let _ = win.emit(
                    "wheel:pointer-move",
                    json!({
                        "localX": payload.origin_x,
                        "localY": payload.origin_y,
                    }),
                );
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        if cfg.order_front {
            let _ = win.show();
        }
        if let Some(init) = initial_emit {
            let _ = win.emit("wheel:state", &init.fallback_payload);
            let _ = win.emit(
                "wheel:pointer-move",
                json!({
                    "localX": init.fallback_payload.origin_x,
                    "localY": init.fallback_payload.origin_y,
                }),
            );
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelStatePayload {
    #[serde(default)]
    pub open_epoch: u64,
    pub files: Vec<String>,
    pub is_drag: bool,
    pub is_clipboard: bool,
    pub clipboard_uses_temp_staging: bool,
    pub clipboard_description: Option<String>,
    pub browser_candidate: Option<BrowserDropCandidate>,
    pub face: String,
    pub compatible_formats: Vec<WheelFormatOption>,
    pub quick_tools: Vec<QuickToolDefinition>,
    pub extension_groups: Vec<ExtensionGroupPlan>,
    pub origin_x: f64,
    pub origin_y: f64,
    pub availability_message: String,
    pub primary_source_ext: String,
    pub family: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub diagnostic_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectFilesResult {
    pub files: Vec<String>,
    pub primary_source_ext: String,
    pub compatible_formats: Vec<WheelFormatOption>,
    pub quick_tools: Vec<QuickToolDefinition>,
    pub extension_groups: Vec<ExtensionGroupPlan>,
    pub availability_message: String,
    pub diagnostic_message: String,
    pub family: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubNavigatePayload {
    pub tab: String,
    pub files: Vec<String>,
    pub check_updates: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewSessionPayload {
    pub id: String,
    pub tool_id: String,
    pub title: String,
    pub source_path: String,
    pub source_ext: String,
    pub preview_dir: String,
    pub kind: String,
    pub primary_image_data_url: Option<String>,
    pub blueprint_image_data_url: Option<String>,
    pub interactive_mesh: Option<InteractiveMeshData>,
    pub hex_colors: Vec<String>,
    pub waveform_peaks: Vec<f32>,
    pub audio_data_url: Option<String>,
    pub text_content: Option<String>,
    pub table_rows: Vec<Vec<String>>,
    pub archive_entries: Vec<String>,
    pub metadata: String,
    pub generation_ms: u64,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub pdf_page_count: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct WheelRuntimeState {
    pub payload: WheelStatePayload,
    pub is_open: bool,
    pub window_x: i32,
    pub window_y: i32,
    pub open_epoch: u64,
    pub acted_epoch: u64,
    pub active_drag_files: Vec<String>,
    pub active_drag_browser: Option<BrowserDropCandidate>,
}

pub struct HostState {
    pub planner: Arc<RoutePlanner>,
    pub wheel: Mutex<WheelRuntimeState>,
    pub watch_folder: Mutex<Option<Arc<WatchFolderService>>>,
    pub is_converting: AtomicBool,
    pub active_cancel: Mutex<Option<Arc<AtomicBool>>>,
    pub monitor_tx: Mutex<Option<std::sync::mpsc::Sender<String>>>,
    pub shutting_down: AtomicBool,
    pub opened_from_url: AtomicBool,
    pub hub_mounted: AtomicBool,
    pub pending_hub_nav: Mutex<Option<HubNavigatePayload>>,
    pub pending_preview: Mutex<Option<PreviewSessionPayload>>,
    pub active_preview_dir: Mutex<Option<PathBuf>>,
    pub last_trashed_pairs: Mutex<Vec<(String, String)>>,
    pub last_permissions: Mutex<Option<PermissionsStatus>>,
    pub wav_path: Mutex<Option<PathBuf>>,
    pub order_gate: Mutex<ShortcutOrderGate>,
    pub press_gate: Mutex<ShortcutPressGate>,
}

impl HostState {
    pub fn new(settings: &FlipSettings) -> Self {
        let _ = settings;
        Self {
            planner: Arc::new(RoutePlanner::new()),
            wheel: Mutex::new(WheelRuntimeState {
                payload: WheelStatePayload {
                    open_epoch: 0,
                    files: Vec::new(),
                    is_drag: false,
                    is_clipboard: false,
                    clipboard_uses_temp_staging: false,
                    clipboard_description: None,
                    browser_candidate: None,
                    face: "formats".to_string(),
                    compatible_formats: Vec::new(),
                    quick_tools: Vec::new(),
                    extension_groups: Vec::new(),
                    origin_x: (WHEEL_WINDOW_SIZE / 2) as f64,
                    origin_y: (WHEEL_WINDOW_SIZE / 2) as f64,
                    availability_message: "Drop local files here".to_string(),
                    primary_source_ext: String::new(),
                    family: None,
                    image_width: None,
                    image_height: None,
                    diagnostic_message: String::new(),
                },
                is_open: false,
                window_x: 0,
                window_y: 0,
                open_epoch: 0,
                acted_epoch: 0,
                active_drag_files: Vec::new(),
                active_drag_browser: None,
            }),
            watch_folder: Mutex::new(None),
            is_converting: AtomicBool::new(false),
            active_cancel: Mutex::new(None),
            monitor_tx: Mutex::new(None),
            shutting_down: AtomicBool::new(false),
            opened_from_url: AtomicBool::new(false),
            hub_mounted: AtomicBool::new(false),
            pending_hub_nav: Mutex::new(None),
            pending_preview: Mutex::new(None),
            active_preview_dir: Mutex::new(None),
            last_trashed_pairs: Mutex::new(Vec::new()),
            last_permissions: Mutex::new(None),
            wav_path: Mutex::new(None),
            order_gate: Mutex::new(ShortcutOrderGate::default()),
            press_gate: Mutex::new(ShortcutPressGate::default()),
        }
    }

    pub fn send_monitor_command(&self, cmd: serde_json::Value) {
        let Ok(guard) = self.monitor_tx.lock() else {
            return;
        };
        if let Some(tx) = guard.as_ref() {
            if let Ok(line) = serde_json::to_string(&cmd) {
                let _ = tx.send(line);
            }
        }
    }

    pub fn sync_monitor_config(&self) {
        let settings = SettingsStore::current().read();
        let wav = self
            .wav_path
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map(|p| p.to_string_lossy().into_owned());
        let wheel_open = self.wheel.lock().map(|g| g.is_open).unwrap_or(false);
        let mouse_button = if settings.wheel_mouse_button >= 2 {
            settings.wheel_mouse_button as i64
        } else {
            -1
        };
        self.send_monitor_command(json!({
            "cmd": "set_config",
            "dragKey": settings.trigger_key,
            "idleShortcut": settings.idle_shortcut,
            "clipboardShortcut": settings.clipboard_shortcut.to_monitor_spec(),
            "mouseButton": mouse_button,
            "wavPath": wav,
            "wheelOpen": wheel_open,
            "hapticIntensity": settings.haptic_intensity,
            "auraEnabled": settings.enable_screen_edge_aura,
            "enableFlipWithTabOrScroll": settings.enable_flip_with_tab_or_scroll,
        }));
    }

    pub fn mark_first_run_completed(&self) {
        let _ = SettingsStore::current().mutate(|s| {
            s.has_completed_first_run_tour = true;
        });
    }

    pub fn cleanup_active_preview_dir(&self) {
        if let Ok(mut guard) = self.active_preview_dir.lock() {
            if let Some(dir) = guard.take() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
}

pub fn ensure_default_wav_path(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(res) = app
        .path()
        .resolve("resources/sector-tick.wav", BaseDirectory::Resource)
    {
        candidates.push(res);
    }
    if let Ok(res) = app.path().resolve("resources/flip-tick.wav", BaseDirectory::Resource) {
        candidates.push(res);
    }
    if let Ok(res) = app.path().resolve("flip-tick.wav", BaseDirectory::Resource) {
        candidates.push(res);
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(dev_res) = bridge::dev_checkout_dir() {
        if let Some(found) = resolve_sound_path(Some(&dev_res.join("resources")), SoundEffect::SectorTick) {
            return Some(found);
        }
    }
    // Synthesize tick WAV cleanly in AppSupport cache so Monitor.swift always has a crisp sound
    let cache_dir = SettingsStore::app_support_dir().join("Sounds");
    if fs::create_dir_all(&cache_dir).is_ok() {
        let p = cache_dir.join(SoundEffect::SectorTick.filename());
        if !p.is_file() {
            let _ = fs::write(&p, synthesize_wave_for(SoundEffect::SectorTick));
        }
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn inspect_paths_with_settings(
    planner: &RoutePlanner,
    paths: &[String],
    settings: &FlipSettings,
) -> InspectFilesResult {
    if paths.is_empty() {
        return InspectFilesResult {
            files: Vec::new(),
            primary_source_ext: String::new(),
            compatible_formats: Vec::new(),
            quick_tools: Vec::new(),
            extension_groups: Vec::new(),
            availability_message: "Drop local files here".to_string(),
            diagnostic_message: String::new(),
            family: None,
            image_width: None,
            image_height: None,
        };
    }

    let path_bufs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    match validate_input_files(&path_bufs) {
        Ok(valid) => {
            for f in &valid {
                if let Err(ce) = policy::validate_container_header(f) {
                    let msg = policy::localized_policy_error(&ce);
                    return InspectFilesResult {
                        files: paths.to_vec(),
                        primary_source_ext: policy::ext_lower(f),
                        compatible_formats: Vec::new(),
                        quick_tools: Vec::new(),
                        extension_groups: Vec::new(),
                        availability_message: msg.clone(),
                        diagnostic_message: msg,
                        family: None,
                        image_width: None,
                        image_height: None,
                    };
                }
            }

            let plan = planner.plan_wheel_formats(&valid, settings);
            let family = FormatRegistry::find(&plan.primary_source_ext)
                .map(|d| d.category.as_str().to_string());

            let (image_width, image_height) =
                if matches!(
                    FormatRegistry::find(&plan.primary_source_ext).map(|d| d.category),
                    Some(FormatCategory::RasterAndRaw)
                ) && !valid.is_empty()
                {
                    image::image_dimensions(&valid[0])
                        .ok()
                        .map(|(w, h)| (Some(w), Some(h)))
                        .unwrap_or((None, None))
                } else {
                    (None, None)
                };

            let avail_msg = if plan.format_options.is_empty() && plan.quick_tools.is_empty() {
                if plan.diagnostic_message.is_empty() {
                    "No compatible output formats for this selection".to_string()
                } else {
                    plan.diagnostic_message.clone()
                }
            } else {
                String::new()
            };

            InspectFilesResult {
                files: plan.files,
                primary_source_ext: plan.primary_source_ext,
                compatible_formats: plan.format_options,
                quick_tools: plan.quick_tools,
                extension_groups: plan.extension_groups,
                availability_message: avail_msg,
                diagnostic_message: plan.diagnostic_message,
                family,
                image_width,
                image_height,
            }
        }
        Err(PolicyError::InvalidBatchCount) => {
            let msg = policy::localized_policy_error(&PolicyError::InvalidBatchCount);
            InspectFilesResult {
                files: paths.to_vec(),
                primary_source_ext: String::new(),
                compatible_formats: Vec::new(),
                quick_tools: Vec::new(),
                extension_groups: Vec::new(),
                availability_message: msg.clone(),
                diagnostic_message: msg,
                family: None,
                image_width: None,
                image_height: None,
            }
        }
        Err(err) => {
            let msg = policy::localized_policy_error(&err);
            InspectFilesResult {
                files: paths.to_vec(),
                primary_source_ext: String::new(),
                compatible_formats: Vec::new(),
                quick_tools: Vec::new(),
                extension_groups: Vec::new(),
                availability_message: msg.clone(),
                diagnostic_message: msg,
                family: None,
                image_width: None,
                image_height: None,
            }
        }
    }
}

pub fn attach_window_close_guard(win: &WebviewWindow, app: &AppHandle, state: &Arc<HostState>) {
    let label = win.label().to_string();
    let app_handle = app.clone();
    let state_arc = Arc::clone(state);
    win.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if label == "wheel" {
                hide_wheel(&app_handle, &state_arc, "window-close");
            } else {
                if label == "welcome" {
                    state_arc.mark_first_run_completed();
                } else if label == "preview" {
                    state_arc.cleanup_active_preview_dir();
                }
                if let Some(w) = app_handle.get_webview_window(&label) {
                    let _ = w.hide();
                }
            }
        }
    });
}

pub fn ensure_window(
    app: &AppHandle,
    state: &Arc<HostState>,
    label: &str,
) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == label)
        .cloned()
        .ok_or_else(|| format!("Unknown window label: {label}"))?;

    let built = WebviewWindowBuilder::from_config(app, &config)
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())?;
    attach_window_close_guard(&built, app, state);
    if label == "wheel" {
        configure_wheel_overlay(&built, wheel_overlay_config(true, false));
    } else if label == "gaze" {
        configure_wheel_overlay(&built, gaze_overlay_config(false, None));
    }
    Ok(built)
}

pub fn show_standard_window(
    app: &AppHandle,
    state: &Arc<HostState>,
    label: &str,
) -> Result<(), String> {
    if label == "hub" {
        if let Some(wb) = app.get_webview_window("welcome") {
            if wb.is_visible().unwrap_or(false) {
                state.mark_first_run_completed();
                let _ = wb.hide();
            }
        }
    }
    let win = ensure_window(app, state, label)?;
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    #[cfg(target_os = "macos")]
    {
        let _ = win.with_webview(|webview| {
            use objc2_app_kit::{NSApplication, NSWindow};
            use objc2_foundation::MainThreadMarker;
            if let Some(mtm) = MainThreadMarker::new() {
                let ns_app = NSApplication::sharedApplication(mtm);
                if ns_app.isHidden() {
                    ns_app.unhideWithoutActivation();
                }
                #[allow(deprecated)]
                ns_app.activateIgnoringOtherApps(true);
            }
            let ptr = webview.ns_window().cast::<NSWindow>();
            if !ptr.is_null() {
                // SAFETY: `with_webview` runs on macOS main thread with valid NSWindow.
                unsafe {
                    let ns_win = &*ptr;
                    ns_win.makeKeyAndOrderFront(None);
                }
            }
        });
    }
    Ok(())
}

pub fn sync_gaze_orb_window(app: &AppHandle, state: &Arc<HostState>) {
    let settings = SettingsStore::current().read();
    if settings.enable_gaze_orb {
        if let Ok(win) = ensure_window(app, state, "gaze") {
            let screen = app
                .primary_monitor()
                .ok()
                .flatten()
                .map(|m| {
                    let scale = m.scale_factor();
                    let pos = m.position().to_logical::<f64>(scale);
                    let size = m.size().to_logical::<f64>(scale);
                    MonitorScreenGeom {
                        x: pos.x,
                        y: pos.y,
                        width: size.width,
                        height: size.height,
                        visible_x: pos.x,
                        visible_y: pos.y + 25.0,
                        visible_width: size.width,
                        visible_height: (size.height - 25.0).max(1.0),
                        scale,
                    }
                })
                .unwrap_or(MonitorScreenGeom {
                    x: 0.0,
                    y: 0.0,
                    width: 1440.0,
                    height: 900.0,
                    visible_x: 0.0,
                    visible_y: 25.0,
                    visible_width: 1440.0,
                    visible_height: 875.0,
                    scale: 2.0,
                });

            let x = screen.visible_x + screen.visible_width - f64::from(GAZE_WINDOW_SIZE) - 18.0;
            let y = screen.visible_y + (screen.visible_height - f64::from(GAZE_WINDOW_SIZE)) * 0.5;
            let _ = win.set_size(Size::Logical(LogicalSize::new(
                f64::from(GAZE_WINDOW_SIZE),
                f64::from(GAZE_WINDOW_SIZE),
            )));
            let _ = win.set_position(Position::Logical(LogicalPosition::new(x, y)));
            configure_wheel_overlay(
                &win,
                gaze_overlay_config(
                    true,
                    Some((x, y, f64::from(GAZE_WINDOW_SIZE), f64::from(GAZE_WINDOW_SIZE))),
                ),
            );
            let _ = win.show();
            let _ = win.emit(
                "gaze:config",
                json!({ "dwellMs": settings.gaze_dwell_ms }),
            );
        }
    } else if let Some(win) = app.get_webview_window("gaze") {
        let _ = win.hide();
    }
}

fn fallback_screen_center(app: &AppHandle, win: &WebviewWindow) -> (f64, f64, MonitorScreenGeom) {
    let monitor = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let scale = m.scale_factor();
        let pos = m.position().to_logical::<f64>(scale);
        let size = m.size().to_logical::<f64>(scale);
        let geom = MonitorScreenGeom {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            visible_x: pos.x,
            visible_y: pos.y + 25.0,
            visible_width: size.width,
            visible_height: (size.height - 25.0).max(1.0),
            scale,
        };
        let cx = geom.visible_x + geom.visible_width / 2.0;
        let cy = geom.visible_y + geom.visible_height / 2.0;
        return (cx, cy, geom);
    }
    let geom = MonitorScreenGeom {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 900.0,
        visible_x: 0.0,
        visible_y: 25.0,
        visible_width: 1440.0,
        visible_height: 875.0,
        scale: 2.0,
    };
    (720.0, 462.0, geom)
}

#[allow(clippy::too_many_arguments)]
pub fn present_wheel_at(
    app: &AppHandle,
    state: &Arc<HostState>,
    files: Vec<String>,
    is_drag: bool,
    is_clipboard: bool,
    clipboard_uses_temp_staging: bool,
    clipboard_description: Option<String>,
    browser_candidate: Option<BrowserDropCandidate>,
    cursor_x: Option<f64>,
    cursor_y: Option<f64>,
    screen: Option<&MonitorScreenGeom>,
    face_override: Option<&str>,
) -> Result<WheelStatePayload, String> {
    let settings = SettingsStore::current().read();
    let inspected = if !files.is_empty() {
        inspect_paths_with_settings(&state.planner, &files, &settings)
    } else if let Some(ref cand) = browser_candidate {
        let ext = FormatRegistry::canonical_extension(&cand.guessed_extension);
        let dummy = PathBuf::from(format!(
            "browser_{}.{}",
            cand.suggested_file_name,
            if ext.is_empty() { "png" } else { &ext }
        ));
        let dummy_targets: Vec<WheelFormatOption> = state
            .planner
            .find_route(&ext, "png", &settings)
            .into_iter()
            .chain(state.planner.find_route(&ext, "webp", &settings))
            .chain(state.planner.find_route(&ext, "jpg", &settings))
            .chain(state.planner.find_route(&ext, "pdf", &settings))
            .filter_map(|r| {
                let def = FormatRegistry::find(&r.to_ext)?;
                Some(WheelFormatOption {
                    extension: r.to_ext.clone(),
                    short_label: FormatRegistry::get_wheel_short_label(&r.to_ext),
                    display_name: def.display_name.to_string(),
                    category: def.category.as_str().to_string(),
                    is_favorite: settings.favorite_formats.contains(&r.to_ext),
                    is_last_used: false,
                    hop_count: r.hops.len(),
                    engine_summary: r
                        .hops
                        .iter()
                        .map(|h| h.engine_name.as_str())
                        .collect::<Vec<_>>()
                        .join(" → "),
                })
            })
            .collect();
        let _ = dummy;
        InspectFilesResult {
            files: Vec::new(),
            primary_source_ext: ext.clone(),
            compatible_formats: dummy_targets,
            quick_tools: Vec::new(),
            extension_groups: Vec::new(),
            availability_message: format!("Browser media ({})", cand.suggested_file_name),
            diagnostic_message: String::new(),
            family: FormatRegistry::find(&ext).map(|d| d.category.as_str().to_string()),
            image_width: None,
            image_height: None,
        }
    } else {
        InspectFilesResult {
            files: Vec::new(),
            primary_source_ext: String::new(),
            compatible_formats: Vec::new(),
            quick_tools: Vec::new(),
            extension_groups: Vec::new(),
            availability_message: "Drop local files or browser media here".to_string(),
            diagnostic_message: String::new(),
            family: None,
            image_width: None,
            image_height: None,
        }
    };

    let win = ensure_window(app, state, "wheel")?;
    let (was_open, prev_wx, prev_wy) = state
        .wheel
        .lock()
        .map(|g| (g.is_open, g.window_x, g.window_y))
        .unwrap_or((false, 0, 0));
    let (cx, cy, win_x, win_y) =
        if cursor_x.is_none() && cursor_y.is_none() && screen.is_none() && was_open {
            let half = WHEEL_WINDOW_SIZE as f64 / 2.0;
            (prev_wx as f64 + half, prev_wy as f64 + half, prev_wx, prev_wy)
        } else {
            let (cx, cy, geom) = match (cursor_x, cursor_y, screen) {
                (Some(x), Some(y), Some(s)) => (x, y, *s),
                _ => {
                    let (fcx, fcy, fgeom) = fallback_screen_center(app, &win);
                    (
                        cursor_x.unwrap_or(fcx),
                        cursor_y.unwrap_or(fcy),
                        screen.copied().unwrap_or(fgeom),
                    )
                }
            };
            let (wx, wy) = clamp_to_screen(cx, cy, WHEEL_WINDOW_SIZE, &geom);
            (cx, cy, wx, wy)
        };
    let origin_x = cx - win_x as f64;
    let origin_y = cy - win_y as f64;

    let initial_face = match face_override {
        Some("tools") if !inspected.quick_tools.is_empty() && settings.show_quick_tools_face => {
            "tools".to_string()
        }
        _ => "formats".to_string(),
    };

    let mut payload = WheelStatePayload {
        open_epoch: 0,
        files: inspected.files,
        is_drag,
        is_clipboard,
        clipboard_uses_temp_staging,
        clipboard_description,
        browser_candidate,
        face: initial_face,
        compatible_formats: inspected.compatible_formats,
        quick_tools: inspected.quick_tools,
        extension_groups: inspected.extension_groups,
        origin_x,
        origin_y,
        availability_message: inspected.availability_message,
        primary_source_ext: inspected.primary_source_ext,
        family: inspected.family,
        image_width: inspected.image_width,
        image_height: inspected.image_height,
        diagnostic_message: inspected.diagnostic_message,
    };

    let mut present_epoch = 0u64;
    if let Ok(mut guard) = state.wheel.lock() {
        guard.open_epoch = guard.open_epoch.wrapping_add(1);
        present_epoch = guard.open_epoch;
        payload.open_epoch = present_epoch;
        guard.payload = payload.clone();
        guard.is_open = true;
        guard.window_x = win_x;
        guard.window_y = win_y;
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.show();
        let _ = win.set_size(Size::Logical(LogicalSize::new(
            WHEEL_WINDOW_SIZE as f64,
            WHEEL_WINDOW_SIZE as f64,
        )));
        let _ = win.set_position(Position::Logical(LogicalPosition::new(
            win_x as f64,
            win_y as f64,
        )));
    }
    let mut overlay_cfg = wheel_overlay_config(is_drag, true);
    overlay_cfg.logical_bounds = Some((
        win_x as f64,
        win_y as f64,
        WHEEL_WINDOW_SIZE as f64,
        WHEEL_WINDOW_SIZE as f64,
    ));
    configure_wheel_overlay_internal(
        &win,
        overlay_cfg,
        Some((Arc::clone(state), present_epoch)),
        Some(WheelInitialEmit {
            cursor_x: cx,
            cursor_y: cy,
            fallback_payload: payload.clone(),
        }),
    );
    #[cfg(not(target_os = "macos"))]
    if !is_drag {
        let _ = win.set_focus();
    }

    state.send_monitor_command(json!({
        "cmd": "wheel_state",
        "open": true,
        "isDrag": is_drag,
    }));
    if settings.enable_screen_edge_aura {
        state.send_monitor_command(json!({
            "cmd": "aura",
            "state": "active",
        }));
    }

    evidence::log(
        "wheel.open",
        Some(json!({
            "isDrag": payload.is_drag,
            "isClipboard": payload.is_clipboard,
            "fileCount": payload.files.len(),
        })),
    );

    Ok(payload)
}

pub fn hide_wheel(app: &AppHandle, state: &Arc<HostState>, reason: &str) {
    let (was_open, closed_epoch) = if let Ok(mut guard) = state.wheel.lock() {
        let prev = guard.is_open;
        let epoch = guard.open_epoch;
        guard.is_open = false;
        guard.payload.is_drag = false;
        (prev, epoch)
    } else {
        (false, 0)
    };
    if !was_open && !matches!(reason, "window-close" | "escape-key" | "monitor-escape") {
        return;
    }
    state.send_monitor_command(json!({
        "cmd": "wheel_state",
        "open": false,
    }));
    if matches!(
        reason,
        "escape-key"
            | "monitor-escape"
            | "drag-ended"
            | "window-close"
            | "completed"
            | "completed-auto"
            | "center-click"
            | "drag-release-empty"
    ) {
        state.send_monitor_command(json!({
            "cmd": "aura",
            "state": "off",
        }));
    }
    if let Some(win) = app.get_webview_window("wheel") {
        let _ = win.emit("wheel:hidden", json!({ "openEpoch": closed_epoch }));
        let _ = win.set_focusable(false);
        #[cfg(target_os = "macos")]
        {
            let st_for_hide = Arc::clone(state);
            let win_for_hide = win.clone();
            let res = win.with_webview(move |webview| {
                use objc2_app_kit::NSWindow;
                let still_closed = st_for_hide
                    .wheel
                    .lock()
                    .map(|g| !g.is_open)
                    .unwrap_or(true);
                if !still_closed {
                    return;
                }
                let ptr = webview.ns_window().cast::<NSWindow>();
                if !ptr.is_null() {
                    // SAFETY: `with_webview` runs on macOS main thread with valid NSWindow.
                    unsafe {
                        (&*ptr).orderOut(None);
                    }
                }
                let _ = win_for_hide.hide();
            });
            if res.is_err() {
                let _ = win.hide();
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = win.hide();
        }
    }
    evidence::log("wheel.dismiss", Some(json!({ "reason": reason })));
}

pub fn query_finder_selected_files() -> Vec<String> {
    bridge::finder_selection().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn inspect_paths_validates_files_and_rejects_directories() {
        let dir = tempdir().unwrap();
        let planner = RoutePlanner::new();
        let settings = FlipSettings::default();

        let empty = inspect_paths_with_settings(&planner, &[], &settings);
        assert!(empty.compatible_formats.is_empty());

        let png = dir.path().join("sample.png");
        image::RgbaImage::new(32, 16).save(&png).unwrap();
        let res = inspect_paths_with_settings(
            &planner,
            &[png.to_string_lossy().into_owned()],
            &settings,
        );
        assert_eq!(res.files.len(), 1);
        assert_eq!(res.image_width, Some(32));
        assert_eq!(res.image_height, Some(16));
        assert!(res.compatible_formats.iter().any(|o| o.extension == "jpg"));
        assert!(!res.quick_tools.is_empty());

        let dir_res = inspect_paths_with_settings(
            &planner,
            &[dir.path().to_string_lossy().into_owned()],
            &settings,
        );
        assert!(dir_res.compatible_formats.is_empty());
        assert!(!dir_res.availability_message.is_empty());
    }
}
