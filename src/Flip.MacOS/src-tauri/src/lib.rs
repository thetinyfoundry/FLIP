pub mod cli;
pub mod core;
pub mod engines;
pub mod host;
pub mod routing;
pub mod services;

use crate::core::evidence;
use crate::core::ipc_socket::{self, IpcCommand, IpcResponse, IpcServerHandle};
use crate::core::quick_actions::{parse_flip_url, FlipUrlAction};
use crate::core::settings_store::SettingsStore;
use crate::core::startup;
use crate::engines::bridge;
use crate::host::{
    attach_window_close_guard, configure_wheel_overlay, ensure_default_wav_path, monitor,
    present_wheel_at, show_standard_window, sync_gaze_orb_window, tray, wheel_overlay_config,
    HostState,
};
use crate::services::watch_folder::WatchFolderService;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, RunEvent, Url};

fn handle_flip_url_action(app: &AppHandle, state: &Arc<HostState>, action: FlipUrlAction) {
    state.opened_from_url.store(true, Ordering::Relaxed);
    match action {
        FlipUrlAction::OpenSettings => {
            tray::navigate_hub_to(app, state, "wheel", Vec::new(), false);
        }
        FlipUrlAction::OpenBatch { files } => {
            tray::navigate_hub_to(app, state, "batch", files, false);
        }
        FlipUrlAction::OpenWheel { files, face } => {
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                let resolved_files = if files.is_empty() {
                    host::query_finder_selected_files()
                } else {
                    files
                };
                let _ = present_wheel_at(
                    &app_h,
                    &st,
                    resolved_files,
                    false,
                    false,
                    false,
                    None,
                    None,
                    None,
                    None,
                    None,
                    face.as_deref(),
                );
            });
        }
        FlipUrlAction::Convert { files, formats } => {
            let app_h = app.clone();
            let st = Arc::clone(state);
            std::thread::spawn(move || {
                let settings = SettingsStore::current().read();
                let paths: Vec<std::path::PathBuf> =
                    files.into_iter().map(std::path::PathBuf::from).collect();
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                for fmt in formats {
                    let _ = st.planner.execute_batch(
                        &paths,
                        &fmt,
                        &settings,
                        &serde_json::Value::Null,
                        &cancel,
                        true,
                        |_| {},
                    );
                }
                tray::refresh_tray_menu(&app_h);
            });
        }
    }
}

fn handle_opened_urls(app: &AppHandle, state: &Arc<HostState>, urls: &[Url]) {
    let mut file_paths: Vec<String> = Vec::new();
    for url in urls {
        if url.scheme().eq_ignore_ascii_case("flip") {
            match parse_flip_url(url.as_str()) {
                Ok(action) => handle_flip_url_action(app, state, action),
                Err(err) => {
                    evidence::log(
                        "url.parse_error",
                        Some(json!({ "url": url.as_str(), "error": err })),
                    );
                }
            }
        } else if url.scheme() == "file" {
            if let Ok(path) = url.to_file_path() {
                file_paths.push(path.to_string_lossy().into_owned());
            }
        }
    }

    if !file_paths.is_empty() {
        handle_flip_url_action(
            app,
            state,
            FlipUrlAction::OpenWheel {
                files: file_paths,
                face: None,
            },
        );
    }
}

fn handle_ipc_command(
    app: &AppHandle,
    state: &Arc<HostState>,
    ipc_slot: &Arc<Mutex<Option<IpcServerHandle>>>,
    cmd: IpcCommand,
) -> IpcResponse {
    if state.shutting_down.load(Ordering::Relaxed) {
        return match cmd {
            IpcCommand::Quit => IpcResponse::ok("quitting"),
            _ => IpcResponse::err("FLIP is shutting down"),
        };
    }

    match cmd {
        IpcCommand::Ping => IpcResponse::ok("pong"),
        IpcCommand::Activate => {
            state.opened_from_url.store(true, Ordering::Relaxed);
            for lbl in ["welcome", "hub", "preview"] {
                if let Some(win) = app.get_webview_window(lbl) {
                    if win.is_visible().unwrap_or(false) {
                        let _ = win.unminimize();
                        let _ = win.show();
                        let _ = win.set_focus();
                        return IpcResponse::ok(format!("activated {lbl}"));
                    }
                }
            }
            let selected = host::query_finder_selected_files();
            match present_wheel_at(
                app, state, selected, false, false, false, None, None, None, None, None, None,
            ) {
                Ok(_) => IpcResponse::ok("activated wheel"),
                Err(err) => IpcResponse::err(err),
            }
        }
        IpcCommand::OpenUrl { url } => {
            if let Ok(parsed) = Url::parse(&url) {
                if parsed.scheme().eq_ignore_ascii_case("flip") {
                    match parse_flip_url(parsed.as_str()) {
                        Ok(action) => {
                            handle_flip_url_action(app, state, action);
                            IpcResponse::ok("opened flip url")
                        }
                        Err(err) => IpcResponse::err(err),
                    }
                } else if parsed.scheme() == "file" {
                    handle_opened_urls(app, state, &[parsed]);
                    IpcResponse::ok("opened file url")
                } else {
                    IpcResponse::err(format!("Unsupported URL scheme: {}", parsed.scheme()))
                }
            } else {
                match parse_flip_url(&url) {
                    Ok(action) => {
                        handle_flip_url_action(app, state, action);
                        IpcResponse::ok("opened flip url")
                    }
                    Err(err) => IpcResponse::err(err),
                }
            }
        }
        IpcCommand::OpenWheel { files, face } => {
            state.opened_from_url.store(true, Ordering::Relaxed);
            let resolved = if files.is_empty() {
                host::query_finder_selected_files()
            } else {
                files
            };
            match present_wheel_at(
                app,
                state,
                resolved,
                false,
                false,
                false,
                None,
                None,
                None,
                None,
                None,
                face.as_deref(),
            ) {
                Ok(_) => IpcResponse::ok("opened wheel"),
                Err(err) => IpcResponse::err(err),
            }
        }
        IpcCommand::OpenSettings => {
            state.opened_from_url.store(true, Ordering::Relaxed);
            tray::navigate_hub_to(app, state, "wheel", Vec::new(), false);
            IpcResponse::ok("opened settings hub")
        }
        IpcCommand::OpenBatch { files } => {
            state.opened_from_url.store(true, Ordering::Relaxed);
            tray::navigate_hub_to(app, state, "batch", files, false);
            IpcResponse::ok("opened batch view")
        }
        IpcCommand::OpenWelcome => {
            state.opened_from_url.store(true, Ordering::Relaxed);
            match show_standard_window(app, state, "welcome") {
                Ok(()) => IpcResponse::ok("opened welcome"),
                Err(err) => IpcResponse::err(err),
            }
        }
        IpcCommand::Quit => {
            state.shutting_down.store(true, Ordering::Relaxed);
            state.send_monitor_command(json!({ "cmd": "quit" }));
            let app_h = app.clone();
            let slot_for_quit = Arc::clone(ipc_slot);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(30));
                if let Ok(mut guard) = slot_for_quit.lock() {
                    if let Some(mut server) = guard.take() {
                        server.stop();
                    }
                }
                app_h.exit(0);
            });
            IpcResponse::ok("quitting")
        }
    }
}

struct IpcServerCleanupGuard {
    slot: Arc<Mutex<Option<IpcServerHandle>>>,
}

impl Drop for IpcServerCleanupGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            if let Some(mut server) = guard.take() {
                server.stop();
            }
        }
    }
}

fn try_forward_to_running_instance(
    socket_path: &Path,
    initial_url: Option<&str>,
    is_login_item: bool,
) -> bool {
    if is_login_item {
        return startup::is_gui_instance_running() || ipc_socket::is_server_listening(socket_path);
    }

    let cmd = match initial_url {
        Some(url) => IpcCommand::OpenUrl {
            url: url.to_string(),
        },
        None => IpcCommand::Activate,
    };

    if ipc_socket::send_command(socket_path, &cmd).is_ok() {
        return true;
    }

    if startup::is_gui_instance_running() {
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if ipc_socket::send_command(socket_path, &cmd).is_ok() {
                return true;
            }
            if !startup::is_gui_instance_running() {
                return false;
            }
        }
        return startup::is_gui_instance_running();
    }

    false
}

pub fn run() {
    run_with_options(None, false);
}

pub fn run_with_options(initial_url: Option<String>, is_login_item: bool) {
    let socket_path = ipc_socket::default_socket_path();
    if try_forward_to_running_instance(&socket_path, initial_url.as_deref(), is_login_item) {
        return;
    }

    let mut _gui_lock = startup::acquire_gui_lock();
    if _gui_lock.is_none() {
        let cmd = match initial_url.as_deref() {
            Some(url) => IpcCommand::OpenUrl {
                url: url.to_string(),
            },
            None => IpcCommand::Activate,
        };
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !is_login_item && ipc_socket::send_command(&socket_path, &cmd).is_ok() {
                return;
            }
            if let Some(lock) = startup::acquire_gui_lock() {
                _gui_lock = Some(lock);
                break;
            }
        }
        if _gui_lock.is_none() {
            return;
        }
    }

    let mut settings = SettingsStore::current().read();
    startup::sync_settings_with_launch_agent(&mut settings);
    evidence::set_enabled(settings.evidence_logging_enabled);

    let host_state = Arc::new(HostState::new(&settings));
    let watch_service = WatchFolderService::start(None);
    if let Ok(mut wf) = host_state.watch_folder.lock() {
        *wf = Some(Arc::clone(&watch_service));
    }

    let state_for_setup = Arc::clone(&host_state);
    let state_for_exit = Arc::clone(&host_state);
    let has_initial_url = initial_url.is_some();

    let ipc_server_slot: Arc<Mutex<Option<IpcServerHandle>>> = Arc::new(Mutex::new(None));
    let ipc_for_setup = Arc::clone(&ipc_server_slot);
    let ipc_for_exit = Arc::clone(&ipc_server_slot);
    let _ipc_cleanup_guard = IpcServerCleanupGuard {
        slot: Arc::clone(&ipc_server_slot),
    };

    let app = tauri::Builder::default()
        .manage(host_state)
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            if let Some(wav) = ensure_default_wav_path(app.handle()) {
                if let Ok(mut guard) = state_for_setup.wav_path.lock() {
                    *guard = Some(wav);
                }
            }

            tray::setup_tray(app.handle())?;

            for label in ["wheel", "hub", "preview", "welcome", "gaze"] {
                if let Some(win) = app.get_webview_window(label) {
                    attach_window_close_guard(&win, app.handle(), &state_for_setup);
                    if label == "wheel" {
                        configure_wheel_overlay(&win, wheel_overlay_config(true, false));
                    } else if label == "gaze" {
                        configure_wheel_overlay(&win, host::gaze_overlay_config(false, None));
                    }
                }
            }

            sync_gaze_orb_window(app.handle(), &state_for_setup);
            monitor::start_monitor_supervisor(app.handle().clone(), Arc::clone(&state_for_setup));

            let app_for_ipc = app.handle().clone();
            let state_for_ipc = Arc::clone(&state_for_setup);
            let ipc_for_handler = Arc::clone(&ipc_for_setup);
            if let Ok(handle) = ipc_socket::start_server(&socket_path, move |cmd| {
                handle_ipc_command(&app_for_ipc, &state_for_ipc, &ipc_for_handler, cmd)
            }) {
                if let Ok(mut guard) = ipc_for_setup.lock() {
                    *guard = Some(handle);
                }
            }

            if let Some(raw_url) = initial_url.clone() {
                let app_h = app.handle().clone();
                let st = Arc::clone(&state_for_setup);
                if let Ok(parsed) = Url::parse(&raw_url) {
                    handle_opened_urls(&app_h, &st, &[parsed]);
                } else if let Ok(action) = parse_flip_url(&raw_url) {
                    handle_flip_url_action(&app_h, &st, action);
                }
            }

            if !has_initial_url && !is_login_item {
                let app_handle = app.handle().clone();
                let state_for_welcome = Arc::clone(&state_for_setup);
                tauri::async_runtime::spawn(async move {
                    let first_run = !SettingsStore::current().read().has_completed_first_run_tour;
                    let missing_perms = tokio::task::spawn_blocking(|| {
                        bridge::permissions(false, false, false, false)
                            .map(|p| !p.accessibility || p.automation_finder != "granted")
                            .unwrap_or(false)
                    })
                    .await
                    .unwrap_or(false);

                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

                    let opened_url = state_for_welcome.opened_from_url.load(Ordering::Relaxed);
                    let wheel_open = state_for_welcome
                        .wheel
                        .lock()
                        .map(|w| w.is_open)
                        .unwrap_or(false);
                    if !opened_url && !wheel_open && (first_run || missing_perms) {
                        let _ = show_standard_window(&app_handle, &state_for_welcome, "welcome");
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            host::commands::get_wheel_state,
            host::commands::wheel_set_face,
            host::commands::inspect_files,
            host::commands::get_thumbnail,
            host::commands::wheel_drop_browser_payload,
            host::commands::wheel_flip_clipboard,
            host::commands::execute_conversion,
            host::commands::execute_recipe,
            host::commands::undo_last_trash,
            host::commands::cancel_conversion,
            host::commands::open_preview_window,
            host::commands::consume_preview_session,
            host::commands::close_preview_session,
            host::commands::generate_preview_turntable,
            host::commands::save_crop_or_tool_from_preview,
            host::commands::get_settings,
            host::commands::save_settings,
            host::commands::reset_settings,
            host::commands::export_settings,
            host::commands::import_settings,
            host::commands::get_engine_status,
            host::commands::get_all_formats,
            host::commands::get_all_quick_tools,
            host::commands::get_recent_conversions,
            host::commands::clear_recent_conversions,
            host::commands::consume_hub_navigation,
            host::commands::open_window,
            host::commands::open_gaze_wheel,
            host::commands::move_gaze_window,
            host::commands::play_wheel_feedback,
            host::commands::dismiss_wheel,
            host::commands::get_permissions_status,
            host::commands::request_permission,
            host::commands::get_quick_actions_status,
            host::commands::install_finder_quick_actions,
            host::commands::uninstall_finder_quick_actions,
            host::commands::check_for_updates,
            host::commands::open_release_url,
            host::commands::open_support_url,
            host::commands::reveal_in_finder,
            host::commands::reveal_logs,
            host::commands::get_diagnostics_report,
            host::commands::pick_files_dialog,
            host::commands::pick_folder_dialog,
        ])
        .build(tauri::generate_context!())
        .expect("error while building FLIP tauri application");

    app.run(move |app_handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            handle_opened_urls(app_handle, &state_for_exit, &urls);
        }
        RunEvent::Exit => {
            state_for_exit.shutting_down.store(true, Ordering::Relaxed);
            state_for_exit.cleanup_active_preview_dir();
            if let Some(wf) = state_for_exit.watch_folder.lock().ok().and_then(|mut g| g.take()) {
                wf.stop();
            }
            state_for_exit.send_monitor_command(json!({ "cmd": "quit" }));
            if let Ok(mut guard) = ipc_for_exit.lock() {
                if let Some(mut server) = guard.take() {
                    server.stop();
                }
            }
        }
        _ => {}
    });
}
