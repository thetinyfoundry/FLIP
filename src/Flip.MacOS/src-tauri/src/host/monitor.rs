use crate::core::evidence;
use crate::core::settings_store::SettingsStore;
use crate::engines::bridge::{self, BridgeError};
use crate::host::{
    hide_wheel, inspect_paths_with_settings, present_wheel_at, query_finder_selected_files,
    HostState,
};
use crate::services::{browser_drop, clipboard_flip};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

struct MonitorRpcClient {
    tx: mpsc::Sender<String>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, BridgeError>>>>,
    next_id: AtomicU64,
    alive: AtomicBool,
}

impl MonitorRpcClient {
    fn new(tx: mpsc::Sender<String>) -> Arc<Self> {
        Arc::new(Self {
            tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            alive: AtomicBool::new(true),
        })
    }

    fn call(&self, op: &str, args: Value, timeout: Duration) -> Option<Result<Value, BridgeError>> {
        if !self.alive.load(Ordering::Relaxed) {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "cmd": "rpc",
            "id": id,
            "op": op,
            "args": args,
        });
        let Ok(line) = serde_json::to_string(&payload) else {
            return None;
        };

        let (resp_tx, resp_rx) = mpsc::channel();
        {
            let Ok(mut guard) = self.pending.lock() else {
                return None;
            };
            guard.insert(id, resp_tx);
        }

        if self.tx.send(line).is_err() {
            if let Ok(mut guard) = self.pending.lock() {
                guard.remove(&id);
            }
            return None;
        }

        match resp_rx.recv_timeout(timeout) {
            Ok(res) => Some(res),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&id);
                }
                Some(Err(BridgeError::TimedOut(
                    format!("rpc:{op}"),
                    timeout.as_secs().max(1),
                )))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&id);
                }
                None
            }
        }
    }

    fn try_handle_response(&self, raw_line: &str) -> bool {
        if !raw_line.contains("\"rpc_res\"") {
            return false;
        }
        let Ok(val) = serde_json::from_str::<Value>(raw_line) else {
            return false;
        };
        if val.get("event").and_then(|v| v.as_str()) != Some("rpc_res") {
            return false;
        }
        let Some(id) = val.get("id").and_then(|v| v.as_u64()) else {
            return true;
        };
        let sender = self.pending.lock().ok().and_then(|mut g| g.remove(&id));
        if let Some(tx) = sender {
            let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let res = if ok {
                Ok(val.get("data").cloned().unwrap_or(Value::Null))
            } else {
                let err = val
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Monitor RPC failed")
                    .to_string();
                Err(BridgeError::CommandFailed("monitor_rpc".into(), err))
            };
            let _ = tx.send(res);
        }
        true
    }

    fn shutdown(&self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.pending.lock() {
            guard.clear();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorScreenGeom {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub visible_x: f64,
    pub visible_y: f64,
    pub visible_width: f64,
    pub visible_height: f64,
    pub scale: f64,
}

pub fn clamp_to_screen(
    cx: f64,
    cy: f64,
    window_size: i32,
    screen: &MonitorScreenGeom,
) -> (i32, i32) {
    let half = window_size as f64 / 2.0;
    let vis_min_x = screen.visible_x;
    let vis_min_y = screen.visible_y;
    let vis_max_x = (screen.visible_x + screen.visible_width - window_size as f64).max(vis_min_x);
    let vis_max_y = (screen.visible_y + screen.visible_height - window_size as f64).max(vis_min_y);

    let x = (cx - half).clamp(vis_min_x, vis_max_x).round() as i32;
    let y = (cy - half).clamp(vis_min_y, vis_max_y).round() as i32;
    (x, y)
}

pub fn should_hide_on_drag_end(
    is_open: bool,
    is_drag: bool,
    is_converting: bool,
    current_open_epoch: u64,
    acted_epoch: u64,
    scheduled_open_epoch: u64,
) -> bool {
    is_open
        && is_drag
        && !is_converting
        && current_open_epoch == scheduled_open_epoch
        && acted_epoch != scheduled_open_epoch
}

fn parse_screen(val: &Value) -> Option<MonitorScreenGeom> {
    let obj = val.get("screen")?;
    Some(MonitorScreenGeom {
        x: obj.get("x").and_then(|v| v.as_f64())?,
        y: obj.get("y").and_then(|v| v.as_f64())?,
        width: obj.get("width").and_then(|v| v.as_f64())?,
        height: obj.get("height").and_then(|v| v.as_f64())?,
        visible_x: obj.get("visibleX").and_then(|v| v.as_f64())?,
        visible_y: obj.get("visibleY").and_then(|v| v.as_f64())?,
        visible_width: obj.get("visibleWidth").and_then(|v| v.as_f64())?,
        visible_height: obj.get("visibleHeight").and_then(|v| v.as_f64())?,
        scale: obj.get("scale").and_then(|v| v.as_f64()).unwrap_or(2.0),
    })
}

fn parse_string_list(val: &Value, key: &str) -> Vec<String> {
    val.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn resync_monitor_wheel_state(state: &HostState) {
    let open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
    state.send_monitor_command(json!({
        "cmd": "wheel_state",
        "open": open,
    }));
}

pub fn handle_monitor_event(app: &AppHandle, state: &Arc<HostState>, raw_line: &str) {
    let Ok(val) = serde_json::from_str::<Value>(raw_line) else {
        return;
    };
    let Some(event) = val.get("event").and_then(|v| v.as_str()) else {
        return;
    };

    match event {
        "ready" => {
            state.sync_monitor_config();
            evidence::log("monitor.ready", Some(val.clone()));
        }
        "ax_status" => {
            let ax = val
                .get("axTrusted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let listen = val
                .get("listenTrusted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut automation = "unknown".to_string();
            if let Ok(mut guard) = state.last_permissions.lock() {
                if let Some(prev) = guard.as_ref() {
                    automation = prev.automation_finder.clone();
                }
                *guard = Some(bridge::PermissionsStatus {
                    accessibility: ax,
                    automation_finder: automation.clone(),
                    input_monitoring: listen,
                });
            }
            let _ = app.emit(
                "permissions:changed",
                json!({
                    "accessibility": ax,
                    "automationFinder": automation,
                    "inputMonitoring": listen
                }),
            );
        }
        "drag_start" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let files = parse_string_list(&val, "files");
            let settings = SettingsStore::current().read();
            let mut browser_cand = None;
            if files.is_empty() && settings.browser_drop_enabled {
                browser_cand = browser_drop::inspect_drag_pasteboard();
            }

            let mut needs_wheel_update = false;
            if let Ok(mut guard) = state.wheel.lock() {
                guard.active_drag_files = files.clone();
                guard.active_drag_browser = browser_cand.clone();
                if guard.is_open && guard.payload.is_drag {
                    if !files.is_empty() {
                        let inspected = inspect_paths_with_settings(&state.planner, &files, &settings);
                        guard.payload.files = inspected.files;
                        guard.payload.compatible_formats = inspected.compatible_formats;
                        guard.payload.quick_tools = inspected.quick_tools;
                        guard.payload.extension_groups = inspected.extension_groups;
                        guard.payload.availability_message = inspected.availability_message;
                        guard.payload.primary_source_ext = inspected.primary_source_ext;
                        guard.payload.family = inspected.family;
                        guard.payload.image_width = inspected.image_width;
                        guard.payload.image_height = inspected.image_height;
                        guard.payload.diagnostic_message = inspected.diagnostic_message;
                        guard.payload.browser_candidate = None;
                        needs_wheel_update = true;
                    } else if browser_cand.is_some() {
                        guard.payload.browser_candidate = browser_cand;
                        needs_wheel_update = true;
                    }
                }
            }
            if needs_wheel_update {
                if let Some(payload) = state.wheel.lock().ok().map(|g| g.payload.clone()) {
                    if let Some(win) = app.get_webview_window("wheel") {
                        let _ = win.emit("wheel:state", &payload);
                    }
                }
            }
        }
        "drag_end" => {
            if let Ok(mut guard) = state.wheel.lock() {
                guard.active_drag_files.clear();
                guard.active_drag_browser = None;
            }
            let x_opt = val.get("x").and_then(|v| v.as_f64());
            let y_opt = val.get("y").and_then(|v| v.as_f64());
            let x = x_opt.unwrap_or(-1.0);
            let y = y_opt.unwrap_or(-1.0);
            let (is_open, is_drag, wx, wy, open_epoch) = state
                .wheel
                .lock()
                .map(|g| (g.is_open, g.payload.is_drag, g.window_x, g.window_y, g.open_epoch))
                .unwrap_or((false, false, 0, 0, 0));
            if is_open && is_drag && !state.is_converting.load(Ordering::Relaxed) {
                let inside_wheel = x >= (wx as f64 - 24.0)
                    && x <= (wx as f64 + crate::host::WHEEL_WINDOW_SIZE as f64 + 24.0)
                    && y >= (wy as f64 - 24.0)
                    && y <= (wy as f64 + crate::host::WHEEL_WINDOW_SIZE as f64 + 24.0);
                if let (Some(px), Some(py)) = (x_opt, y_opt) {
                    let local_x = px - wx as f64;
                    let local_y = py - wy as f64;
                    if let Some(win) = app.get_webview_window("wheel") {
                        let _ = win.emit(
                            "wheel:pointer-release",
                            json!({ "button": 0, "localX": local_x, "localY": local_y }),
                        );
                    }
                }
                let grace = if inside_wheel {
                    Duration::from_millis(380)
                } else {
                    Duration::from_millis(80)
                };
                let app_h = app.clone();
                let st = Arc::clone(state);
                std::thread::spawn(move || {
                    std::thread::sleep(grace);
                    let (cur_open, cur_drag, cur_epoch, acted) = st
                        .wheel
                        .lock()
                        .map(|g| (g.is_open, g.payload.is_drag, g.open_epoch, g.acted_epoch))
                        .unwrap_or((false, false, 0, 0));
                    let converting = st.is_converting.load(Ordering::Relaxed);
                    if should_hide_on_drag_end(
                        cur_open,
                        cur_drag,
                        converting,
                        cur_epoch,
                        acted,
                        open_epoch,
                    ) {
                        hide_wheel(&app_h, &st, "drag-ended");
                    }
                });
            }
        }
        "trigger_drag_wheel" => {
            if state.is_converting.load(Ordering::Relaxed) {
                resync_monitor_wheel_state(state);
                return;
            }
            let mut files = parse_string_list(&val, "files");
            let settings = SettingsStore::current().read();
            if files.is_empty() {
                if let Ok(guard) = state.wheel.lock() {
                    if !guard.active_drag_files.is_empty() {
                        files = guard.active_drag_files.clone();
                    }
                }
            }
            let mut browser_cand = if files.is_empty() && settings.browser_drop_enabled {
                state
                    .wheel
                    .lock()
                    .ok()
                    .and_then(|g| g.active_drag_browser.clone())
                    .or_else(browser_drop::inspect_drag_pasteboard)
            } else {
                None
            };
            if files.is_empty() && browser_cand.is_none() {
                resync_monitor_wheel_state(state);
                return;
            }
            if !files.is_empty() {
                browser_cand = None;
            }

            let x = val.get("x").and_then(|v| v.as_f64());
            let y = val.get("y").and_then(|v| v.as_f64());
            let screen = parse_screen(&val);
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                if present_wheel_at(
                    &app_h,
                    &st,
                    files,
                    true,
                    false,
                    false,
                    None,
                    browser_cand,
                    x,
                    y,
                    screen.as_ref(),
                    None,
                )
                .is_err()
                {
                    resync_monitor_wheel_state(&st);
                }
            });
        }
        "trigger_idle_wheel" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let x = val.get("x").and_then(|v| v.as_f64());
            let y = val.get("y").and_then(|v| v.as_f64());
            let screen = parse_screen(&val);
            let pre_queried = val
                .get("finderQueried")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let pre_files = if pre_queried {
                Some(parse_string_list(&val, "files"))
            } else {
                None
            };
            let (already_open_idle, prev_files) = state
                .wheel
                .lock()
                .map(|g| (g.is_open && !g.payload.is_drag, g.payload.files.clone()))
                .unwrap_or((false, Vec::new()));
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                let selected = pre_files.unwrap_or_else(query_finder_selected_files);
                if already_open_idle && selected == prev_files {
                    hide_wheel(&app_h, &st, "shortcut-toggle");
                    return;
                }
                if present_wheel_at(
                    &app_h,
                    &st,
                    selected,
                    false,
                    false,
                    false,
                    None,
                    None,
                    x,
                    y,
                    screen.as_ref(),
                    None,
                )
                .is_err()
                {
                    resync_monitor_wheel_state(&st);
                }
            });
        }
        "trigger_clipboard_flip" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let settings = SettingsStore::current().read();
            if !settings.clipboard_flip_enabled {
                return;
            }
            let x = val.get("x").and_then(|v| v.as_f64());
            let y = val.get("y").and_then(|v| v.as_f64());
            let screen = parse_screen(&val);
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                let staging = SettingsStore::app_support_dir()
                    .join("Staging")
                    .join("Clipboard");
                let mat = clipboard_flip::materialize_clipboard(&staging);
                if mat.success && !mat.file_paths.is_empty() {
                    let _ = present_wheel_at(
                        &app_h,
                        &st,
                        mat.file_paths,
                        false,
                        true,
                        mat.uses_temporary_staging,
                        Some(mat.description),
                        None,
                        x,
                        y,
                        screen.as_ref(),
                        None,
                    );
                } else {
                    let msg = mat
                        .error_message
                        .unwrap_or_else(|| "No convertible items in clipboard.".into());
                    let _ = bridge::notify("FLIP Clipboard", &msg, None);
                }
            });
        }
        "trigger_mouse_wheel" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let dragging = val
                .get("dragging")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut drag_files = parse_string_list(&val, "files");
            let settings = SettingsStore::current().read();
            if dragging && drag_files.is_empty() {
                if let Ok(guard) = state.wheel.lock() {
                    if !guard.active_drag_files.is_empty() {
                        drag_files = guard.active_drag_files.clone();
                    }
                }
            }
            let browser_cand = if dragging && drag_files.is_empty() && settings.browser_drop_enabled {
                state
                    .wheel
                    .lock()
                    .ok()
                    .and_then(|g| g.active_drag_browser.clone())
                    .or_else(browser_drop::inspect_drag_pasteboard)
            } else {
                None
            };
            let x = val.get("x").and_then(|v| v.as_f64());
            let y = val.get("y").and_then(|v| v.as_f64());
            let screen = parse_screen(&val);
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                if dragging && (!drag_files.is_empty() || browser_cand.is_some()) {
                    let b_cand = if drag_files.is_empty() { browser_cand } else { None };
                    let _ = present_wheel_at(
                        &app_h,
                        &st,
                        drag_files,
                        true,
                        false,
                        false,
                        None,
                        b_cand,
                        x,
                        y,
                        screen.as_ref(),
                        None,
                    );
                } else {
                    let selected = query_finder_selected_files();
                    let _ = present_wheel_at(
                        &app_h,
                        &st,
                        selected,
                        false,
                        false,
                        false,
                        None,
                        None,
                        x,
                        y,
                        screen.as_ref(),
                        None,
                    );
                }
            });
        }
        "mouse_move" => {
            let Some(x) = val.get("x").and_then(|v| v.as_f64()) else {
                return;
            };
            let Some(y) = val.get("y").and_then(|v| v.as_f64()) else {
                return;
            };
            let (is_open, wx, wy) = state
                .wheel
                .lock()
                .map(|g| (g.is_open, g.window_x, g.window_y))
                .unwrap_or((false, 0, 0));
            if is_open {
                let local_x = x - wx as f64;
                let local_y = y - wy as f64;
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit(
                        "wheel:pointer-move",
                        json!({ "localX": local_x, "localY": local_y }),
                    );
                }
            }
        }
        "mouse_release" => {
            let button = val.get("button").and_then(|v| v.as_i64()).unwrap_or(2);
            let Some(x) = val.get("x").and_then(|v| v.as_f64()) else {
                return;
            };
            let Some(y) = val.get("y").and_then(|v| v.as_f64()) else {
                return;
            };
            let (is_open, wx, wy) = state
                .wheel
                .lock()
                .map(|g| (g.is_open, g.window_x, g.window_y))
                .unwrap_or((false, 0, 0));
            if is_open {
                let local_x = x - wx as f64;
                let local_y = y - wy as f64;
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit(
                        "wheel:pointer-release",
                        json!({ "button": button, "localX": local_x, "localY": local_y }),
                    );
                }
            }
        }
        "escape" => {
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            let visible = app
                .get_webview_window("wheel")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if !is_open && !visible {
                return;
            }
            if state.is_converting.load(Ordering::Relaxed) {
                if let Ok(guard) = state.active_cancel.lock() {
                    if let Some(flag) = guard.as_ref() {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:escape", json!({ "alreadyHidden": false }));
                }
                hide_wheel(app, state, "escape-key");
            } else {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:escape", json!({ "alreadyHidden": true }));
                }
                hide_wheel(app, state, "escape-key");
            }
        }
        "toggle_raw" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            if is_open {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:toggle-raw", json!({}));
                }
            }
        }
        "toggle_face" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let new_face = if let Ok(mut guard) = state.wheel.lock() {
                if !guard.is_open {
                    None
                } else {
                    let next = if guard.payload.face == "tools" {
                        "formats"
                    } else if !guard.payload.quick_tools.is_empty() {
                        "tools"
                    } else {
                        "formats"
                    };
                    guard.payload.face = next.to_string();
                    Some(next.to_string())
                }
            } else {
                None
            };
            if let Some(face) = new_face {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:toggle-face", json!({ "face": face }));
                }
            }
        }
        "toggle_zip" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            if is_open {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:toggle-zip", json!({}));
                }
            }
        }
        "next_preset" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            if is_open {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:next-preset", json!({}));
                }
            }
        }
        "wheel_space" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            if is_open {
                if let Some(win) = app.get_webview_window("wheel") {
                    let _ = win.emit("wheel:space", json!({}));
                }
            }
        }
        "open_settings" => {
            if state.is_converting.load(Ordering::Relaxed) {
                return;
            }
            let is_open = state.wheel.lock().map(|g| g.is_open).unwrap_or(false);
            if !is_open {
                return;
            }
            if let Some(win) = app.get_webview_window("wheel") {
                let _ = win.emit("wheel:escape", json!({ "alreadyHidden": true }));
            }
            let _ = crate::host::show_standard_window(app, state, "hub");
            hide_wheel(app, state, "open-hub");
        }
        _ => {}
    }
}

pub fn start_monitor_supervisor(app: AppHandle, state: Arc<HostState>) {
    std::thread::spawn(move || {
        let mut backoff_ms = 500u64;
        while !state.shutting_down.load(Ordering::Relaxed) {
            let bin = match bridge::resolve_bridge_binary() {
                Ok(b) => b,
                Err(e) => {
                    evidence::log(
                        "monitor.bridge_missing",
                        Some(json!({ "error": e.to_string() })),
                    );
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(5000);
                    continue;
                }
            };

            let settings = SettingsStore::current().read();
            let wav = state.wav_path.lock().ok().and_then(|g| g.clone());
            let mouse_btn = if settings.wheel_mouse_button >= 2 {
                settings.wheel_mouse_button.to_string()
            } else {
                "-1".to_string()
            };

            let mut cmd = Command::new(&bin);
            cmd.arg("monitor")
                .arg("--drag-key")
                .arg(&settings.trigger_key)
                .arg("--idle-shortcut")
                .arg(&settings.idle_shortcut)
                .arg("--clipboard-shortcut")
                .arg(settings.clipboard_shortcut.to_monitor_spec())
                .arg("--mouse-button")
                .arg(&mouse_btn)
                .arg("--haptic-intensity")
                .arg(&settings.haptic_intensity)
                .arg("--aura-enabled")
                .arg(if settings.enable_screen_edge_aura {
                    "true"
                } else {
                    "false"
                });
            if let Some(w) = wav {
                cmd.arg("--wav").arg(w);
            }
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    evidence::log(
                        "monitor.spawn_error",
                        Some(json!({ "error": e.to_string() })),
                    );
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(5000);
                    continue;
                }
            };

            backoff_ms = 500;
            let (tx, rx) = mpsc::channel::<String>();
            let rpc_client = MonitorRpcClient::new(tx.clone());
            let rpc_for_reg = Arc::clone(&rpc_client);
            bridge::register_monitor_rpc(Some(Arc::new(move |op, args, timeout| {
                rpc_for_reg.call(op, args, timeout)
            })));
            if let Ok(mut guard) = state.monitor_tx.lock() {
                *guard = Some(tx);
            }

            let stdin_opt = child.stdin.take();
            let writer_thread = std::thread::spawn(move || {
                let Some(mut stdin) = stdin_opt else { return };
                for line in rx {
                    if writeln!(stdin, "{line}").is_err() || stdin.flush().is_err() {
                        break;
                    }
                }
            });

            if let Some(stdout) = child.stdout.take() {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if state.shutting_down.load(Ordering::Relaxed) {
                        break;
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !rpc_client.try_handle_response(trimmed) {
                        handle_monitor_event(&app, &state, trimmed);
                    }
                }
            }

            rpc_client.shutdown();
            bridge::register_monitor_rpc(None);
            if let Ok(mut guard) = state.monitor_tx.lock() {
                *guard = None;
            }
            let _ = child.kill();
            let status = child.wait();
            let _ = writer_thread.join();

            if !state.shutting_down.load(Ordering::Relaxed) {
                evidence::log(
                    "monitor.exited",
                    Some(json!({ "code": status.ok().and_then(|s| s.code()) })),
                );
                std::thread::sleep(Duration::from_millis(backoff_ms));
                backoff_ms = (backoff_ms * 2).min(5000);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_to_screen_keeps_600px_wheel_inside_visible_frame() {
        let primary = MonitorScreenGeom {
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
        assert_eq!(clamp_to_screen(720.0, 450.0, 600, &primary), (420, 150));
        assert_eq!(clamp_to_screen(10.0, 10.0, 600, &primary), (0, 25));
        assert_eq!(
            clamp_to_screen(1430.0, 895.0, 600, &primary),
            (1440 - 600, 25 + 875 - 600)
        );
    }

    #[test]
    fn drag_end_respects_acted_and_converting_state() {
        assert!(should_hide_on_drag_end(true, true, false, 3, 2, 3));
        assert!(!should_hide_on_drag_end(true, true, true, 3, 2, 3));
        assert!(!should_hide_on_drag_end(true, true, false, 3, 3, 3));
        assert!(!should_hide_on_drag_end(true, true, false, 4, 2, 3));
        assert!(!should_hide_on_drag_end(true, false, false, 3, 2, 3));
    }

    #[test]
    fn monitor_rpc_client_correlates_responses_errors_and_shutdown() {
        let (tx, rx) = mpsc::channel::<String>();
        let client = MonitorRpcClient::new(tx);

        // Unrelated monitor events do not get intercepted as RPC responses
        assert!(!client.try_handle_response(r#"{"event":"mouse_move","x":10,"y":20}"#));
        assert!(!client.try_handle_response("not json"));

        // Success response correlation
        let c1 = Arc::clone(&client);
        let h1 = std::thread::spawn(move || {
            c1.call("finder_selection", json!({}), Duration::from_secs(2))
        });
        let req_line = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let req_val: Value = serde_json::from_str(&req_line).unwrap();
        let req_id = req_val.get("id").and_then(|v| v.as_u64()).unwrap();
        assert_eq!(req_val.get("cmd").and_then(|v| v.as_str()), Some("rpc"));
        assert!(client.try_handle_response(
            &json!({
                "event": "rpc_res",
                "id": req_id,
                "ok": true,
                "data": { "selectedFiles": ["/tmp/demo.png"] }
            })
            .to_string()
        ));
        let res1 = h1.join().unwrap().unwrap().unwrap();
        assert_eq!(res1["selectedFiles"][0], "/tmp/demo.png");

        // Error propagation correlation
        let c2 = Arc::clone(&client);
        let h2 = std::thread::spawn(move || c2.call("bad_op", json!({}), Duration::from_secs(2)));
        let req_line2 = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let req_id2 = serde_json::from_str::<Value>(&req_line2).unwrap()["id"]
            .as_u64()
            .unwrap();
        assert!(client.try_handle_response(
            &json!({
                "event": "rpc_res",
                "id": req_id2,
                "ok": false,
                "error": "unknown"
            })
            .to_string()
        ));
        assert!(matches!(
            h2.join().unwrap(),
            Some(Err(BridgeError::CommandFailed(_, _)))
        ));

        // Shutdown wakes pending waiter cleanly with None (allowing subprocess fallback)
        let c3 = Arc::clone(&client);
        let h3 = std::thread::spawn(move || c3.call("thumbnail", json!({}), Duration::from_secs(2)));
        let _ = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        client.shutdown();
        assert!(h3.join().unwrap().is_none());
    }
}
