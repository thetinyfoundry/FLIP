use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use thiserror::Error;

pub type MonitorRpcHandler =
    Arc<dyn Fn(&str, Value, Duration) -> Option<Result<Value, BridgeError>> + Send + Sync>;

static MONITOR_RPC: OnceLock<RwLock<Option<MonitorRpcHandler>>> = OnceLock::new();

pub fn register_monitor_rpc(handler: Option<MonitorRpcHandler>) {
    let lock = MONITOR_RPC.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = handler;
    }
}

fn try_monitor_rpc(
    op: &str,
    args: Value,
    timeout: Duration,
) -> Option<Result<Value, BridgeError>> {
    let lock = MONITOR_RPC.get()?;
    let handler = lock.read().ok().and_then(|g| g.clone())?;
    handler(op, args, timeout)
}

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("Native bridge binary flip-macos-bridge not found")]
    BridgeNotFound,
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Command `{0}` timed out after {1}s")]
    TimedOut(String, u64),
    #[error("Bridge command `{0}` failed: {1}")]
    CommandFailed(String, String),
    #[error("Failed to parse bridge output: {0}")]
    InvalidOutput(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsStatus {
    pub accessibility: bool,
    pub automation_finder: String,
    pub input_monitoring: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinderContext {
    pub frontmost_bundle_id: String,
    pub selected_files: Vec<String>,
    pub target_folder: String,
    pub automation_granted: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevealResult {
    pub ok: bool,
    pub rename_triggered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashedPair {
    pub original: String,
    pub trashed: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDragInspect {
    pub ok: bool,
    #[serde(default)]
    pub html: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardInspect {
    pub available: bool,
    pub kind: String,
    pub extension: String,
    #[serde(default)]
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardMaterialize {
    pub ok: bool,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub uses_temporary_staging: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailResult {
    pub ok: bool,
    pub png_base64: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub error: Option<String>,
}

#[cfg(debug_assertions)]
pub fn dev_checkout_dir() -> Option<&'static Path> {
    Some(Path::new(env!("CARGO_MANIFEST_DIR")))
}

#[cfg(not(debug_assertions))]
pub fn dev_checkout_dir() -> Option<&'static Path> {
    None
}

pub fn resolve_bridge_binary() -> Result<PathBuf, BridgeError> {
    let explicit = std::env::var("FLIP_BRIDGE_PATH").ok();
    let current_exe = std::env::current_exe().ok();
    resolve_bridge_binary_from(
        current_exe.as_deref(),
        dev_checkout_dir(),
        explicit.as_deref(),
    )
}

fn probe_bridge_near_exe(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let sibling = dir.join("flip-macos-bridge");
    if sibling.is_file() {
        return Some(sibling);
    }
    let contents = dir.parent()?;
    let res = contents.join("Resources").join("flip-macos-bridge");
    if res.is_file() {
        return Some(res);
    }
    let up_out = contents
        .join("Resources")
        .join("_up_")
        .join("native-bridge")
        .join("out")
        .join("flip-macos-bridge");
    if up_out.is_file() {
        return Some(up_out);
    }
    None
}

fn exe_is_in_app_bundle(exe: &Path) -> bool {
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    macos_dir.file_name().and_then(|s| s.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|s| s.to_str()) == Some("Contents")
}

pub fn resolve_bridge_binary_from(
    exe_path: Option<&Path>,
    manifest_dir: Option<&Path>,
    explicit_env: Option<&str>,
) -> Result<PathBuf, BridgeError> {
    if let Some(explicit) = explicit_env {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Ok(p);
        }
    }

    let dev_bin = manifest_dir.and_then(Path::parent).and_then(|repo_root| {
        let candidate = repo_root
            .join("native-bridge")
            .join("out")
            .join("flip-macos-bridge");
        candidate.is_file().then_some(candidate)
    });

    let canonical_exe = exe_path.and_then(|exe| {
        std::fs::canonicalize(exe)
            .ok()
            .filter(|canon| canon != exe)
    });
    let in_bundle = exe_path.is_some_and(exe_is_in_app_bundle)
        || canonical_exe.as_deref().is_some_and(exe_is_in_app_bundle);

    if !in_bundle {
        if let Some(ref dev) = dev_bin {
            return Ok(dev.clone());
        }
    }

    if let Some(exe) = exe_path {
        if let Some(found) = probe_bridge_near_exe(exe) {
            return Ok(found);
        }
    }
    if let Some(ref canon) = canonical_exe {
        if let Some(found) = probe_bridge_near_exe(canon) {
            return Ok(found);
        }
    }

    if let Some(dev) = dev_bin {
        return Ok(dev);
    }

    Err(BridgeError::BridgeNotFound)
}

const MAX_POLL_DELAY_MS: u64 = 20;
const MAX_COMMAND_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

fn poll_delay(attempt: u32) -> Duration {
    Duration::from_millis((1u64 << attempt.min(5)).min(MAX_POLL_DELAY_MS))
}

fn read_pipe_bounded<R: Read>(mut reader: R, max_bytes: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut out = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        out.push_str("\n...[output truncated]");
    }
    out
}

pub fn run_external_command(
    exe: &Path,
    args: &[String],
    cwd: Option<&Path>,
    timeout_secs: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(String, String), BridgeError> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let mut child = cmd.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        stdout_pipe
            .map(|r| read_pipe_bounded(r, MAX_COMMAND_OUTPUT_BYTES))
            .unwrap_or_default()
    });
    let err_handle = std::thread::spawn(move || {
        stderr_pipe
            .map(|r| read_pipe_bounded(r, MAX_COMMAND_OUTPUT_BYTES))
            .unwrap_or_default()
    });

    let start = Instant::now();
    let timeout = Duration::from_secs(timeout_secs);
    let label = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("tool")
        .to_string();

    let mut poll_attempt = 0u32;
    let status = loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(BridgeError::Cancelled);
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(BridgeError::TimedOut(label, timeout_secs));
        }
        std::thread::sleep(poll_delay(poll_attempt));
        poll_attempt = poll_attempt.saturating_add(1);
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    if !status.success() {
        let mut detail = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        if detail.is_empty() {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = status.signal() {
                    detail = format!("process terminated by signal {sig}");
                } else if let Some(code) = status.code() {
                    detail = format!("exited with status {code}");
                } else {
                    detail = "process exited unsuccessfully".to_string();
                }
            }
            #[cfg(not(unix))]
            {
                detail = match status.code() {
                    Some(code) => format!("exited with status {code}"),
                    None => "process exited unsuccessfully".to_string(),
                };
            }
        }
        let snippet: String = detail.chars().take(800).collect();
        return Err(BridgeError::CommandFailed(label, snippet));
    }

    Ok((stdout, stderr))
}

pub fn run_bridge_json(
    args: &[String],
    timeout_secs: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let bin = resolve_bridge_binary()?;
    let (stdout, _stderr) = run_external_command(&bin, args, None, timeout_secs, cancel)?;
    let last_line = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| BridgeError::InvalidOutput("Empty bridge stdout".into()))?;
    serde_json::from_str(last_line).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn permissions(
    prompt_ax: bool,
    open_ax: bool,
    open_automation: bool,
    open_input_monitoring: bool,
) -> Result<PermissionsStatus, BridgeError> {
    if !prompt_ax && !open_ax && !open_automation && !open_input_monitoring {
        if let Some(Ok(val)) =
            try_monitor_rpc("permissions", serde_json::json!({}), Duration::from_secs(3))
        {
            return serde_json::from_value(val)
                .map_err(|e| BridgeError::InvalidOutput(e.to_string()));
        }
    }
    let mut args = vec!["permissions".to_string()];
    if prompt_ax {
        args.push("--prompt-ax".to_string());
    }
    if open_ax {
        args.push("--open-ax".to_string());
    }
    if open_automation {
        args.push("--open-automation".to_string());
    }
    if open_input_monitoring {
        args.push("--open-input-monitoring".to_string());
    }
    let val = run_bridge_json(&args, 15, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn repair_accessibility() -> Result<PermissionsStatus, BridgeError> {
    let val = run_bridge_json(
        &[
            "permissions".to_string(),
            "--repair-ax".to_string(),
            "--prompt-ax".to_string(),
            "--open-ax".to_string(),
        ],
        15,
        None,
    )?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn finder_context() -> Result<FinderContext, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "finder_context",
        serde_json::json!({}),
        Duration::from_secs(5),
    ) {
        let val = res?;
        return serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()));
    }
    let val = run_bridge_json(&["finder-context".to_string()], 10, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn finder_selection() -> Result<Vec<String>, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "finder_selection",
        serde_json::json!({}),
        Duration::from_secs(3),
    ) {
        let val = res?;
        let files = val
            .get("selectedFiles")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        return Ok(files);
    }
    finder_context().map(|ctx| ctx.selected_files)
}

pub fn finder_reveal(paths: &[&Path]) -> Result<RevealResult, BridgeError> {
    let mut args = vec!["finder-reveal".to_string()];
    for p in paths {
        args.push(p.to_string_lossy().into_owned());
    }
    let val = run_bridge_json(&args, 10, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn finder_trash_single(path: &Path) -> Result<PathBuf, String> {
    let args = vec![
        "finder-trash".to_string(),
        path.to_string_lossy().into_owned(),
    ];
    let val = run_bridge_json(&args, 15, None).map_err(|e| e.to_string())?;
    let trashed = val
        .get("trashed")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|obj| obj.get("trashed"))
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Bridge finder-trash returned empty trashed path".to_string())?;
    Ok(PathBuf::from(trashed))
}

pub fn finder_restore_trash(original: &Path, trashed: &Path) -> Result<(), String> {
    let args = vec![
        "finder-restore-trash".to_string(),
        original.to_string_lossy().into_owned(),
        trashed.to_string_lossy().into_owned(),
    ];
    let val = run_bridge_json(&args, 15, None).map_err(|e| e.to_string())?;
    if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(())
    } else {
        Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Restore from Trash failed")
            .to_string())
    }
}

pub fn browser_drag_inspect() -> Result<BrowserDragInspect, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "browser_drag_inspect",
        serde_json::json!({}),
        Duration::from_secs(4),
    ) {
        let val = res?;
        return serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()));
    }
    let val = run_bridge_json(&["browser-drag-inspect".to_string()], 5, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn clipboard_inspect() -> Result<ClipboardInspect, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "clipboard_inspect",
        serde_json::json!({}),
        Duration::from_secs(5),
    ) {
        let val = res?;
        return serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()));
    }
    let val = run_bridge_json(&["clipboard-inspect".to_string()], 10, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn clipboard_materialize(staging_dir: &Path) -> Result<ClipboardMaterialize, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "clipboard_materialize",
        serde_json::json!({ "stagingDir": staging_dir.to_string_lossy().into_owned() }),
        Duration::from_secs(10),
    ) {
        let val = res?;
        return serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()));
    }
    let args = vec![
        "clipboard-materialize".to_string(),
        staging_dir.to_string_lossy().into_owned(),
    ];
    let val = run_bridge_json(&args, 15, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn clipboard_save(output_path: &Path) -> Result<Value, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "clipboard_save",
        serde_json::json!({ "targetPath": output_path.to_string_lossy().into_owned() }),
        Duration::from_secs(10),
    ) {
        return res;
    }
    let args = vec![
        "clipboard-save".to_string(),
        output_path.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 15, None)
}

pub fn thumbnail(path: &Path, size: u32) -> Result<ThumbnailResult, BridgeError> {
    if let Some(res) = try_monitor_rpc(
        "thumbnail",
        serde_json::json!({
            "path": path.to_string_lossy().into_owned(),
            "size": size,
        }),
        Duration::from_secs(5),
    ) {
        let val = res?;
        return serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()));
    }
    let args = vec![
        "thumbnail".to_string(),
        path.to_string_lossy().into_owned(),
        size.to_string(),
    ];
    let val = run_bridge_json(&args, 15, None)?;
    serde_json::from_value(val).map_err(|e| BridgeError::InvalidOutput(e.to_string()))
}

pub fn ocr(
    image_path: &Path,
    out_txt_path: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let mut args = vec!["ocr".to_string(), image_path.to_string_lossy().into_owned()];
    if let Some(out) = out_txt_path {
        args.push(out.to_string_lossy().into_owned());
    }
    run_bridge_json(&args, 90, cancel)
}

pub fn ocr_boxes(image: &Path, cancel: Option<&Arc<AtomicBool>>) -> Result<Value, BridgeError> {
    let args = vec![
        "ocr-boxes".to_string(),
        image.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 90, cancel)
}

pub fn convert_image(
    input: &Path,
    format: &str,
    output: &Path,
    quality_01: f64,
    preserve_exif: bool,
    strip_gps: bool,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "convert-image".to_string(),
        input.to_string_lossy().into_owned(),
        format.to_string(),
        output.to_string_lossy().into_owned(),
        format!("{quality_01:.3}"),
        if preserve_exif { "true" } else { "false" }.to_string(),
        if strip_gps { "true" } else { "false" }.to_string(),
    ];
    run_bridge_json(&args, 60, cancel)
}

pub fn remove_bg(
    input: &Path,
    output_png: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "remove-bg".to_string(),
        input.to_string_lossy().into_owned(),
        output_png.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 60, cancel)
}

pub fn optimize_pdf(
    input: &Path,
    output_pdf: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "optimize-pdf".to_string(),
        input.to_string_lossy().into_owned(),
        output_pdf.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 120, cancel)
}

pub fn pdf_printable(
    input_pdf: &Path,
    output_pdf: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "pdf-printable".to_string(),
        input_pdf.to_string_lossy().into_owned(),
        output_pdf.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 120, cancel)
}

pub fn pdfa_inspect(pdf_path: &Path, cancel: Option<&Arc<AtomicBool>>) -> Result<Value, BridgeError> {
    let args = vec![
        "pdfa-inspect".to_string(),
        pdf_path.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 300, cancel)
}

pub fn convert_pdf_render(
    pdf: &Path,
    out_dir: &Path,
    format: &str,
    dpi: u16,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<PathBuf>, BridgeError> {
    let args = vec![
        "convert-pdf".to_string(),
        "render".to_string(),
        pdf.to_string_lossy().into_owned(),
        out_dir.to_string_lossy().into_owned(),
        format.to_string(),
        dpi.to_string(),
    ];
    let val = run_bridge_json(&args, 120, cancel)?;
    let outputs = val
        .get("outputs")
        .and_then(|v| v.as_array())
        .ok_or_else(|| BridgeError::InvalidOutput("Missing outputs array".into()))?;
    Ok(outputs
        .iter()
        .filter_map(|v| v.as_str().map(PathBuf::from))
        .collect())
}

pub fn convert_pdf_extract_text(
    pdf: &Path,
    out_txt: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "convert-pdf".to_string(),
        "extract-text".to_string(),
        pdf.to_string_lossy().into_owned(),
        out_txt.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 120, cancel)
}

pub fn convert_pdf_from_images(
    out_pdf: &Path,
    images: &[PathBuf],
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let mut args = vec![
        "convert-pdf".to_string(),
        "from-images".to_string(),
        out_pdf.to_string_lossy().into_owned(),
    ];
    for img in images {
        args.push(img.to_string_lossy().into_owned());
    }
    run_bridge_json(&args, 90, cancel)
}

pub fn convert_pdf_merge(
    out_pdf: &Path,
    pdfs: &[PathBuf],
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let mut args = vec![
        "convert-pdf".to_string(),
        "merge".to_string(),
        out_pdf.to_string_lossy().into_owned(),
    ];
    for pdf in pdfs {
        args.push(pdf.to_string_lossy().into_owned());
    }
    run_bridge_json(&args, 90, cancel)
}

pub fn convert_doc(
    input: &Path,
    format: &str,
    output: &Path,
    page_size: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "convert-doc".to_string(),
        input.to_string_lossy().into_owned(),
        format.to_string(),
        output.to_string_lossy().into_owned(),
        "--page-size".to_string(),
        page_size.to_string(),
    ];
    run_bridge_json(&args, 120, cancel)
}

pub fn convert_av(
    input: &Path,
    format: &str,
    output: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Value, BridgeError> {
    let args = vec![
        "convert-av".to_string(),
        input.to_string_lossy().into_owned(),
        format.to_string(),
        output.to_string_lossy().into_owned(),
    ];
    run_bridge_json(&args, 300, cancel)
}

pub fn feedback_with_intensity(
    kind: &str,
    wav_path: Option<&Path>,
    intensity: Option<&str>,
) -> Result<(), BridgeError> {
    let mut args = vec!["feedback".to_string(), kind.to_string()];
    if let Some(w) = wav_path {
        args.push(w.to_string_lossy().into_owned());
    }
    if let Some(lvl) = intensity {
        args.push("--intensity".to_string());
        args.push(lvl.to_string());
    }
    let _ = run_bridge_json(&args, 5, None)?;
    Ok(())
}

pub fn notify(title: &str, body: &str, reveal_path: Option<&Path>) -> Result<Value, BridgeError> {
    let mut args = vec![
        "notify".to_string(),
        title.to_string(),
        body.to_string(),
    ];
    if let Some(path) = reveal_path {
        args.push(path.to_string_lossy().into_owned());
    }
    run_bridge_json(&args, 8, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bridge_from_out_dir_and_handles_timeouts() {
        let bin = resolve_bridge_binary().expect("compiled flip-macos-bridge must exist");
        assert!(bin.ends_with("native-bridge/out/flip-macos-bridge"));

        let started = Instant::now();
        let err = run_external_command(
            Path::new("/bin/sh"),
            &["-c".into(), "sleep 4".into()],
            None,
            1,
            None,
        )
        .expect_err("should time out");
        assert!(matches!(err, BridgeError::TimedOut(_, 1)));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
