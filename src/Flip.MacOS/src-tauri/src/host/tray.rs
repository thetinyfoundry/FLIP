use crate::core::evidence;
use crate::core::flip_settings::RecentConversion;
use crate::core::settings_store::SettingsStore;
use crate::engines::bridge;
use crate::host::{
    present_wheel_at, query_finder_selected_files, show_standard_window, spawn_open_reaped,
    HostState, HubNavigatePayload,
};
use crate::services::clipboard_flip;
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder, MenuItem, PredefinedMenuItem, SubmenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, Wry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentMenuEntry {
    pub id: String,
    pub label: String,
    pub enabled: bool,
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let prefix: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

pub fn escape_menu_mnemonic(raw: &str) -> String {
    raw.replace('&', "&&")
}

pub fn recent_menu_entries(recent: &[RecentConversion]) -> Vec<RecentMenuEntry> {
    let ok_items: Vec<&RecentConversion> = recent
        .iter()
        .rev()
        .filter(|r| r.succeeded && !r.output_path.trim().is_empty())
        .collect();
    if ok_items.is_empty() {
        return vec![RecentMenuEntry {
            id: "recent_empty".to_string(),
            label: "No Recent Conversions".to_string(),
            enabled: false,
        }];
    }
    let mut seen = HashSet::new();
    ok_items
        .into_iter()
        .filter(|item| seen.insert(item.output_path.as_str()))
        .take(10)
        .map(|item| {
            let src_name = Path::new(&item.source_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&item.source_path);
            let out_name = Path::new(&item.output_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&item.output_path);
            let label = truncate_chars(
                &format!(
                    "{} → {} ({})",
                    src_name,
                    item.target_extension.to_ascii_uppercase(),
                    out_name
                ),
                68,
            );
            RecentMenuEntry {
                id: format!("recent_path:{}", item.output_path),
                label,
                enabled: true,
            }
        })
        .collect()
}

pub fn build_tray_template_icon() -> Image<'static> {
    let size: usize = 36;
    let mut rgba = vec![0u8; size * size * 4];
    let center = (size as f64 - 1.0) / 2.0;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f64 - center;
            let dy = y as f64 - center;
            let r = (dx * dx + dy * dy).sqrt();

            let ring_outer_cov = (15.2 - r).clamp(0.0, 1.0);
            let ring_inner_cov = (r - 8.6).clamp(0.0, 1.0);
            let ring_cov = ring_outer_cov.min(ring_inner_cov);

            let angle_deg = (dy.atan2(dx).to_degrees() + 360.0 + 90.0) % 360.0;
            let sector_pos = angle_deg % 60.0;
            let gap_dist = sector_pos.min(60.0 - sector_pos);
            let angular_cov =
                ((gap_dist - 4.0) * (r * std::f64::consts::PI / 180.0)).clamp(0.0, 1.0);

            let hub_cov = (3.8 - r).clamp(0.0, 1.0);
            let alpha = (ring_cov * angular_cov).max(hub_cov);

            let idx = (y * size + x) * 4;
            rgba[idx] = 0;
            rgba[idx + 1] = 0;
            rgba[idx + 2] = 0;
            rgba[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    Image::new_owned(rgba, size as u32, size as u32)
}

pub fn reveal_logs_in_finder() -> Result<(), String> {
    let dir = evidence::log_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let events_file = dir.join("events.jsonl");
    if events_file.is_file() {
        spawn_open_reaped([std::ffi::OsStr::new("-R"), events_file.as_os_str()])
            .map_err(|e| format!("Failed to reveal logs: {e}"))?;
    } else {
        spawn_open_reaped([dir.as_os_str()])
            .map_err(|e| format!("Failed to open log directory: {e}"))?;
    }
    Ok(())
}

pub fn build_tray_menu(app: &AppHandle, recent: &[RecentConversion]) -> tauri::Result<Menu<Wry>> {
    let open_wheel = MenuItem::with_id(app, "open_wheel", "Open FLIP Wheel", true, None::<&str>)?;
    let clipboard_flip = MenuItem::with_id(
        app,
        "clipboard_flip",
        "Convert Clipboard…",
        true,
        None::<&str>,
    )?;
    let batch = MenuItem::with_id(app, "batch", "Settings Hub & Batch…", true, None::<&str>)?;

    let mut recent_builder = SubmenuBuilder::with_id(app, "recent_menu", "Recent Conversions");
    for entry in recent_menu_entries(recent) {
        let item = MenuItem::with_id(
            app,
            entry.id,
            escape_menu_mnemonic(&entry.label),
            entry.enabled,
            None::<&str>,
        )?;
        recent_builder = recent_builder.item(&item);
    }
    let recent_submenu = recent_builder.build()?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let settings = MenuItem::with_id(
        app,
        "settings",
        escape_menu_mnemonic("Settings & Shortcuts…"),
        true,
        None::<&str>,
    )?;
    let automation = MenuItem::with_id(
        app,
        "automation",
        escape_menu_mnemonic("Watch Folders & Presets…"),
        true,
        None::<&str>,
    )?;
    let check_updates =
        MenuItem::with_id(app, "check_updates", "Check for Updates…", true, None::<&str>)?;
    let logs = MenuItem::with_id(app, "logs", "Reveal Diagnostic Logs", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit FLIP", true, None::<&str>)?;

    MenuBuilder::new(app)
        .items(&[
            &open_wheel,
            &clipboard_flip,
            &batch,
            &recent_submenu,
            &sep1,
            &settings,
            &automation,
            &check_updates,
            &logs,
            &sep2,
            &quit,
        ])
        .build()
}

pub fn refresh_tray_menu(app: &AppHandle) {
    let recent = SettingsStore::current().read().recent_conversions;
    if let Some(tray) = app.tray_by_id("flip-tray") {
        match build_tray_menu(app, &recent) {
            Ok(menu) => {
                if let Err(err) = tray.set_menu(Some(menu)) {
                    evidence::log("tray.refresh.error", Some(json!({ "error": err.to_string() })));
                }
            }
            Err(err) => {
                evidence::log("tray.build.error", Some(json!({ "error": err.to_string() })));
            }
        }
    }
}

pub fn navigate_hub_to(
    app: &AppHandle,
    state: &Arc<HostState>,
    tab: &str,
    files: Vec<String>,
    check_updates: bool,
) {
    let payload = HubNavigatePayload {
        tab: tab.to_string(),
        files,
        check_updates,
    };
    let should_emit = if let Ok(mut pending) = state.pending_hub_nav.lock() {
        if state.hub_mounted.load(Ordering::SeqCst) {
            *pending = None;
            true
        } else {
            *pending = Some(payload.clone());
            false
        }
    } else {
        true
    };
    let _ = show_standard_window(app, state, "hub");
    if should_emit {
        if let Some(win) = app.get_webview_window("hub") {
            let _ = win.emit("hub:navigate", &payload);
        }
    }
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let recent = SettingsStore::current().read().recent_conversions;
    let menu = build_tray_menu(app, &recent)?;
    let icon = build_tray_template_icon();

    TrayIconBuilder::with_id("flip-tray")
        .icon(icon)
        .icon_as_template(true)
        .tooltip("FLIP — Local File Converter")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let state = Arc::clone(&*app.state::<Arc<HostState>>());
            let id = event.id().as_ref().to_string();

            if let Some(path_str) = id.strip_prefix("recent_path:") {
                let path_str = path_str.to_string();
                std::thread::spawn(move || {
                    let p = Path::new(&path_str);
                    if p.exists() || fs::symlink_metadata(p).is_ok() {
                        if bridge::finder_reveal(&[p]).is_err() {
                            let _ = spawn_open_reaped([std::ffi::OsStr::new("-R"), p.as_os_str()]);
                        }
                    } else if let Some(parent) = p.parent().filter(|d| d.is_dir()) {
                        let _ = spawn_open_reaped([parent.as_os_str()]);
                    }
                });
                return;
            }

            match id.as_str() {
                "open_wheel" => {
                    let app_h = app.clone();
                    std::thread::spawn(move || {
                        let selected = query_finder_selected_files();
                        let _ = present_wheel_at(
                            &app_h,
                            &state,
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
                        );
                    });
                }
                "clipboard_flip" => {
                    let app_h = app.clone();
                    std::thread::spawn(move || {
                        let staging = SettingsStore::app_support_dir()
                            .join("Staging")
                            .join("Clipboard");
                        let mat = clipboard_flip::materialize_clipboard(&staging);
                        if mat.success && !mat.file_paths.is_empty() {
                            let _ = present_wheel_at(
                                &app_h,
                                &state,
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
                            );
                        } else {
                            let msg = mat
                                .error_message
                                .unwrap_or_else(|| "Clipboard does not contain convertible items.".into());
                            let _ = bridge::notify("FLIP Clipboard", &msg, None);
                        }
                    });
                }
                "batch" => {
                    let app_h = app.clone();
                    std::thread::spawn(move || {
                        let selected = query_finder_selected_files();
                        navigate_hub_to(&app_h, &state, "batch", selected, false);
                    });
                }
                "settings" => {
                    navigate_hub_to(app, &state, "wheel", Vec::new(), false);
                }
                "automation" => {
                    navigate_hub_to(app, &state, "automation", Vec::new(), false);
                }
                "check_updates" => {
                    navigate_hub_to(app, &state, "about", Vec::new(), true);
                }
                "logs" => {
                    let _ = reveal_logs_in_finder();
                }
                "quit" => {
                    state.shutting_down.store(true, Ordering::Relaxed);
                    state.send_monitor_command(json!({ "cmd": "quit" }));
                    app.exit(0);
                }
                _ => {}
            }
        })
        .build(app)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_template_icon_renders_valid_rgba() {
        let img = build_tray_template_icon();
        assert_eq!(img.width(), 36);
        assert_eq!(img.height(), 36);
        assert_eq!(img.rgba().len(), 36 * 36 * 4);
    }

    #[test]
    fn recent_menu_deduplicates_and_formats() {
        let items = vec![
            RecentConversion {
                source_path: "/tmp/a.png".into(),
                target_extension: "webp".into(),
                output_path: "/tmp/a.webp".into(),
                succeeded: true,
                ..Default::default()
            },
            RecentConversion {
                source_path: "/tmp/fail.png".into(),
                target_extension: "pdf".into(),
                output_path: String::new(),
                succeeded: false,
                ..Default::default()
            },
        ];
        let entries = recent_menu_entries(&items);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].label.contains("WEBP"));
        assert!(entries[0].enabled);
    }
}
