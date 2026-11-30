use crate::core::evidence;
use crate::core::flip_settings::{FlipSettings, OutputDirectoryMode};
use crate::core::format_registry::FormatRegistry;
use crate::core::ipc_socket::{self, IpcCommand};
use crate::core::policy::{self, PolicyError};
use crate::core::quick_actions::{self, parse_flip_url, FlipUrlAction};
use crate::core::settings_store::SettingsStore;
use crate::core::startup::{self, LOGIN_ITEM_ARG};
use crate::core::text_files;
use crate::core::wheel_shortcut::DragTriggerShortcut;
use crate::routing::route_planner::RoutePlanner;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, std::io::Error> {
        let p = std::env::temp_dir().join(format!("{prefix}_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&p)?;
        Ok(Self { path: p })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Gui {
        initial_url: Option<String>,
        is_login_item: bool,
    },
    Help,
    Version,
    Convert {
        files: Vec<PathBuf>,
        formats: Vec<String>,
        report: Option<PathBuf>,
        evidence_dir: Option<PathBuf>,
    },
    Wheel {
        face: Option<String>,
        files: Vec<PathBuf>,
    },
    Hub {
        tab: Option<String>,
        files: Vec<PathBuf>,
    },
    Welcome,
    InstallCli {
        dir: Option<PathBuf>,
    },
    QuickActions {
        action: String,
    },
    SetStartup(bool),
    SetTrigger(String),
    TestInput {
        evidence_dir: Option<PathBuf>,
    },
    TestConversions {
        evidence_dir: Option<PathBuf>,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchAction {
    Exit(i32),
    LaunchGui {
        initial_url: Option<String>,
        is_login_item: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn has_login_item_flag<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    args.into_iter()
        .skip(1)
        .any(|a| {
            let s = a.into().to_string_lossy().into_owned();
            s == LOGIN_ITEM_ARG || s == "--background"
        })
}

pub fn version_text() -> String {
    format!("flip {}", env!("CARGO_PKG_VERSION"))
}

pub fn help_text() -> String {
    format!(
        "FLIP {} — Local macOS file converter (GPL-3.0-only)\n\n\
USAGE:\n  \
  flip                                            Launch FLIP menu bar app\n  \
  flip convert <files...> --to <FMT[,FMT2]>       Convert file(s) locally and print JSON\n  \
  flip --convert <FMT[,FMT2]> --files <files...> [--report <file.json>]\n                                                  Upstream-compatible batch convert CLI\n  \
  flip wheel [--face formats|tools] [files...]    Open radial Wheel\n  \
  flip batch [files...]                           Open Settings Hub Batch view\n  \
  flip settings                                   Open Settings Hub\n  \
  flip welcome                                    Open First-Run Welcome tour\n  \
  flip install-cli [--dir <path>]                 Symlink `flip` CLI (default ~/.local/bin)\n  \
  flip quick-actions <status|install|remove>      Manage Finder Quick Action (`Convert with FLIP`)\n  \
  flip --enable-startup | --disable-startup       Manage LaunchAgent login item\n  \
  flip --set-trigger <KEY>                        Set drag trigger key (DOWN/OPTION/SPACE/...)\n  \
  flip --test-input                               Run input & security policy self-test\n  \
  flip --test-conversions                         Run end-to-end conversion matrix self-test\n  \
  flip quit                                       Quit running FLIP menu bar instance\n  \
  flip --help | --version                         Help / version\n\n\
EXAMPLES:\n  \
  flip convert photo.png --to webp,jpg\n  \
  flip convert data.json --to yaml,csv,xlsx\n  \
  flip convert photo.jpg --to tool:crop,tool:palette\n  \
  flip --convert PDF,WEBP --files doc.md image.png\n  \
  flip --test-input && flip --test-conversions\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn push_formats(raw: &str, out: &mut Vec<String>) {
    for part in raw.split(',') {
        let p = part.trim().trim_start_matches('.').to_ascii_lowercase();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
}

pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let raw_all: Vec<String> = args
        .into_iter()
        .skip(1)
        .map(|s| s.into().to_string_lossy().into_owned())
        .filter(|s| !s.starts_with("-psn_"))
        .collect();

    let is_login_item = raw_all
        .iter()
        .any(|s| s == LOGIN_ITEM_ARG || s == "--background");

    // Extract optional `--evidence <dir>` anywhere
    let mut evidence_dir: Option<PathBuf> = None;
    let mut filtered: Vec<String> = Vec::with_capacity(raw_all.len());
    let mut i = 0;
    while i < raw_all.len() {
        let a = &raw_all[i];
        if a == LOGIN_ITEM_ARG || a == "--background" {
            i += 1;
            continue;
        }
        if a == "--evidence" {
            let val = raw_all
                .get(i + 1)
                .ok_or_else(|| "Missing directory path after `--evidence`".to_string())?;
            evidence_dir = Some(PathBuf::from(val));
            i += 2;
            continue;
        }
        if let Some(val) = a.strip_prefix("--evidence=") {
            evidence_dir = Some(PathBuf::from(val));
            i += 1;
            continue;
        }
        filtered.push(a.clone());
        i += 1;
    }

    if filtered.is_empty() {
        return Ok(CliCommand::Gui {
            initial_url: None,
            is_login_item,
        });
    }

    let first = filtered[0].as_str();
    match first {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "--version" | "-V" | "-v" | "version" => Ok(CliCommand::Version),
        "convert" => parse_subcommand_convert(&filtered[1..], evidence_dir),
        "--convert" => parse_flag_convert(&filtered, evidence_dir),
        "--files" => parse_flag_files(&filtered),
        "wheel" => parse_wheel(&filtered[1..]),
        "batch" => Ok(CliCommand::Hub {
            tab: Some("batch".into()),
            files: filtered[1..].iter().map(PathBuf::from).collect(),
        }),
        "settings" | "--settings" | "hub" => Ok(CliCommand::Hub {
            tab: Some("wheel".into()),
            files: Vec::new(),
        }),
        "welcome" | "onboarding" => Ok(CliCommand::Welcome),
        "install-cli" => parse_install_cli(&filtered[1..]),
        "quick-actions" => {
            let act = filtered
                .get(1)
                .cloned()
                .unwrap_or_else(|| "status".to_string());
            Ok(CliCommand::QuickActions { action: act })
        }
        "--install-context-menu" => Ok(CliCommand::QuickActions {
            action: "install".into(),
        }),
        "--remove-context-menu" => Ok(CliCommand::QuickActions {
            action: "remove".into(),
        }),
        "--enable-startup" => Ok(CliCommand::SetStartup(true)),
        "--disable-startup" => Ok(CliCommand::SetStartup(false)),
        "--set-trigger" => {
            let val = filtered
                .get(1)
                .ok_or_else(|| "Missing value after `--set-trigger`".to_string())?;
            Ok(CliCommand::SetTrigger(val.clone()))
        }
        "--test-input" | "test-input" => Ok(CliCommand::TestInput { evidence_dir }),
        "--test-conversions" | "test-conversions" => {
            Ok(CliCommand::TestConversions { evidence_dir })
        }
        "quit" | "--stop" => Ok(CliCommand::Quit),
        arg if arg.starts_with("flip://") || arg.starts_with("FLIP://") => {
            match parse_flip_url(arg)? {
                FlipUrlAction::Convert { files, formats } => Ok(CliCommand::Convert {
                    files: files.into_iter().map(PathBuf::from).collect(),
                    formats,
                    report: None,
                    evidence_dir,
                }),
                _ => Ok(CliCommand::Gui {
                    initial_url: Some(arg.to_string()),
                    is_login_item: false,
                }),
            }
        }
        other => Err(format!(
            "Unknown command `{other}`. Run `flip --help` for usage."
        )),
    }
}

fn parse_subcommand_convert(
    args: &[String],
    evidence_dir: Option<PathBuf>,
) -> Result<CliCommand, String> {
    let mut files = Vec::new();
    let mut formats = Vec::new();
    let mut report = None;
    let mut positional_only = false;
    let mut i = 0;

    while i < args.len() {
        let a = &args[i];
        if !positional_only && a == "--" {
            positional_only = true;
            i += 1;
            continue;
        }
        if !positional_only && (a == "--help" || a == "-h") {
            return Ok(CliCommand::Help);
        }
        if !positional_only && (a == "--to" || a == "-t") {
            let v = args
                .get(i + 1)
                .ok_or_else(|| format!("Missing target format after `{a}`"))?;
            push_formats(v, &mut formats);
            i += 2;
            continue;
        }
        if !positional_only {
            if let Some(v) = a.strip_prefix("--to=") {
                push_formats(v, &mut formats);
                i += 1;
                continue;
            }
            if a == "--report" {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "Missing path after `--report`".to_string())?;
                report = Some(PathBuf::from(v));
                i += 2;
                continue;
            }
            if a.starts_with('-') && a != "-" {
                return Err(format!("Unknown option for `convert`: `{a}`"));
            }
        }
        files.push(PathBuf::from(a));
        i += 1;
    }

    if files.is_empty() {
        return Err("`flip convert` requires at least one file.".into());
    }
    if formats.is_empty() {
        return Err("`flip convert` requires `--to <FMT[,FMT2]>`.".into());
    }

    Ok(CliCommand::Convert {
        files,
        formats,
        report,
        evidence_dir,
    })
}

fn parse_flag_convert(
    args: &[String],
    evidence_dir: Option<PathBuf>,
) -> Result<CliCommand, String> {
    let mut files = Vec::new();
    let mut formats = Vec::new();
    let mut report = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--convert" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "Missing format after `--convert`".to_string())?;
                push_formats(v, &mut formats);
                i += 2;
            }
            "--files" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    files.push(PathBuf::from(&args[i]));
                    i += 1;
                }
            }
            "--report" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "Missing path after `--report`".to_string())?;
                report = Some(PathBuf::from(v));
                i += 2;
            }
            other => {
                return Err(format!("Unknown option for `--convert`: `{other}`"));
            }
        }
    }
    if files.is_empty() || formats.is_empty() {
        return Err("Usage: flip --convert <FMT[,FMT2]> --files <file1> ...".into());
    }
    Ok(CliCommand::Convert {
        files,
        formats,
        report,
        evidence_dir,
    })
}

fn parse_flag_files(args: &[String]) -> Result<CliCommand, String> {
    let mut files = Vec::new();
    let mut multi = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--files" => {
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    files.push(PathBuf::from(&args[i]));
                    i += 1;
                }
            }
            "--multi" => {
                multi = true;
                i += 1;
            }
            "--settings" => {
                return Ok(CliCommand::Hub {
                    tab: Some("wheel".into()),
                    files: Vec::new(),
                })
            }
            other => return Err(format!("Unknown option `{other}`")),
        }
    }
    if files.is_empty() {
        return Err("Missing file path after `--files`".into());
    }
    if multi {
        Ok(CliCommand::Hub {
            tab: Some("batch".into()),
            files,
        })
    } else {
        Ok(CliCommand::Wheel { face: None, files })
    }
}

fn parse_wheel(args: &[String]) -> Result<CliCommand, String> {
    let mut face = None;
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--face" {
            let v = args
                .get(i + 1)
                .ok_or_else(|| "Missing face (`formats` or `tools`) after `--face`".to_string())?;
            face = Some(v.clone());
            i += 2;
        } else {
            files.push(PathBuf::from(&args[i]));
            i += 1;
        }
    }
    Ok(CliCommand::Wheel { face, files })
}

fn parse_install_cli(args: &[String]) -> Result<CliCommand, String> {
    let mut dir = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--dir" {
            let v = args
                .get(i + 1)
                .ok_or_else(|| "Missing directory path after `--dir`".to_string())?;
            dir = Some(PathBuf::from(v));
            i += 2;
        } else {
            return Err(format!("Unknown option for `install-cli`: `{}`", args[i]));
        }
    }
    Ok(CliCommand::InstallCli { dir })
}

pub fn execute_cli_command(cmd: CliCommand) -> CliOutcome {
    match cmd {
        CliCommand::Help => CliOutcome {
            exit_code: 0,
            stdout: help_text(),
            stderr: String::new(),
        },
        CliCommand::Version => CliOutcome {
            exit_code: 0,
            stdout: format!("{}\n", version_text()),
            stderr: String::new(),
        },
        CliCommand::Convert {
            files,
            formats,
            report,
            evidence_dir,
        } => run_cli_convert(&files, &formats, report.as_deref(), evidence_dir.as_deref()),
        CliCommand::InstallCli { dir } => run_install_cli(dir.as_deref()),
        CliCommand::QuickActions { action } => run_quick_actions(&action),
        CliCommand::SetStartup(enabled) => match startup::set_launch_at_login(enabled) {
            Ok(val) => CliOutcome {
                exit_code: 0,
                stdout: format!("{}\n", json!({ "ok": true, "launchAtLogin": val })),
                stderr: String::new(),
            },
            Err(err) => CliOutcome {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{err}\n"),
            },
        },
        CliCommand::SetTrigger(raw) => match DragTriggerShortcut::parse(Some(&raw)) {
            Ok(parsed) => {
                match SettingsStore::current().mutate(|s| {
                    s.trigger_key = parsed.id.clone();
                }) {
                    Ok(_) => CliOutcome {
                        exit_code: 0,
                        stdout: format!("{}\n", json!({ "ok": true, "triggerKey": parsed.id })),
                        stderr: String::new(),
                    },
                    Err(e) => CliOutcome {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: format!("{e}\n"),
                    },
                }
            }
            Err(e) => CliOutcome {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{e}\n"),
            },
        },
        CliCommand::TestInput { evidence_dir } => run_test_input(evidence_dir.as_deref()),
        CliCommand::TestConversions { evidence_dir } => {
            run_test_conversions(evidence_dir.as_deref())
        }
        CliCommand::Quit => {
            let sock = ipc_socket::default_socket_path();
            match ipc_socket::send_command(&sock, &IpcCommand::Quit) {
                Ok(resp) if resp.ok => CliOutcome {
                    exit_code: 0,
                    stdout: "FLIP stopped.\n".into(),
                    stderr: String::new(),
                },
                Ok(resp) => CliOutcome {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: format!(
                        "{}\n",
                        resp.error.unwrap_or_else(|| "Quit rejected".into())
                    ),
                },
                Err(e) => CliOutcome {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: format!("{e}\n"),
                },
            }
        }
        CliCommand::Wheel { face, files } => {
            let abs: Vec<String> = files
                .into_iter()
                .map(|p| {
                    fs::canonicalize(&p)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            forward_or_open(IpcCommand::OpenWheel { files: abs, face })
        }
        CliCommand::Hub { tab: _, files } => {
            let abs: Vec<String> = files
                .into_iter()
                .map(|p| {
                    fs::canonicalize(&p)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            if abs.is_empty() {
                forward_or_open(IpcCommand::OpenSettings)
            } else {
                forward_or_open(IpcCommand::OpenBatch { files: abs })
            }
        }
        CliCommand::Welcome => forward_or_open(IpcCommand::OpenWelcome),
        CliCommand::Gui { .. } => CliOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        },
    }
}

pub fn dispatch_from_args<I, S>(args: I) -> DispatchAction
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    match parse_cli_args(args) {
        Ok(CliCommand::Gui {
            initial_url,
            is_login_item,
        }) => DispatchAction::LaunchGui {
            initial_url,
            is_login_item,
        },
        Ok(cmd) => {
            let outcome = execute_cli_command(cmd);
            if !outcome.stdout.is_empty() {
                print!("{}", outcome.stdout);
            }
            if !outcome.stderr.is_empty() {
                eprint!("{}", outcome.stderr);
            }
            DispatchAction::Exit(outcome.exit_code)
        }
        Err(err) => {
            eprintln!("{err}");
            DispatchAction::Exit(2)
        }
    }
}

fn forward_or_open(cmd: IpcCommand) -> CliOutcome {
    let sock = ipc_socket::default_socket_path();
    if let Ok(resp) = ipc_socket::send_command(&sock, &cmd) {
        return CliOutcome {
            exit_code: if resp.ok { 0 } else { 1 },
            stdout: format!("{}\n", serde_json::to_string_pretty(&resp).unwrap_or_default()),
            stderr: String::new(),
        };
    }

    // Best-effort launch app bundle / current exe if GUI isn't up yet
    let url = match &cmd {
        IpcCommand::OpenSettings => "flip://settings".to_string(),
        IpcCommand::OpenBatch { files } => {
            let q: Vec<String> = files.iter().map(|f| format!("file={f}")).collect();
            if q.is_empty() {
                "flip://batch".into()
            } else {
                format!("flip://batch?{}", q.join("&"))
            }
        }
        IpcCommand::OpenWheel { files, face } => {
            let mut q: Vec<String> = files.iter().map(|f| format!("file={f}")).collect();
            if let Some(f) = face {
                q.push(format!("face={f}"));
            }
            if q.is_empty() {
                "flip://wheel".into()
            } else {
                format!("flip://wheel?{}", q.join("&"))
            }
        }
        _ => "flip://".into(),
    };

    if let Some(bundle) = quick_actions::resolve_app_bundle_path(std::env::current_exe().ok().as_deref()) {
        if Command::new("/usr/bin/open")
            .arg("-a")
            .arg(bundle)
            .arg(url)
            .status()
            .is_ok_and(|s| s.success())
        {
            return CliOutcome {
                exit_code: 0,
                stdout: "Launched FLIP GUI.\n".into(),
                stderr: String::new(),
            };
        }
    }

    CliOutcome {
        exit_code: 1,
        stdout: String::new(),
        stderr: "FLIP menu bar app is not running. Launch FLIP first.\n".into(),
    }
}

fn run_cli_convert(
    files: &[PathBuf],
    formats: &[String],
    report_path: Option<&Path>,
    evidence_dir: Option<&Path>,
) -> CliOutcome {
    if let Some(ev) = evidence_dir {
        evidence::set_directory_for_test(Some(ev.to_path_buf()));
        evidence::set_enabled(true);
    }

    let settings = SettingsStore::current().read();
    let planner = RoutePlanner::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut reports = Vec::new();
    let mut any_failed = false;

    for target in formats {
        match planner.execute_batch(files, target, &settings, &Value::Null, &cancel, false, |_| {}) {
            Ok(batch) => {
                if batch.failed_files > 0 || batch.succeeded_files == 0 {
                    any_failed = true;
                }
                reports.push(json!({
                    "target": target,
                    "result": batch,
                }));
            }
            Err(err) => {
                any_failed = true;
                reports.push(json!({
                    "target": target,
                    "error": err,
                }));
            }
        }
    }

    let payload = json!({
        "ok": !any_failed,
        "targets": formats,
        "results": reports,
    });
    let pretty = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    if let Some(rp) = report_path {
        let _ = fs::write(rp, &pretty);
    }
    CliOutcome {
        exit_code: if any_failed { 1 } else { 0 },
        stdout: format!("{pretty}\n"),
        stderr: String::new(),
    }
}

fn run_install_cli(custom_dir: Option<&Path>) -> CliOutcome {
    let cur = std::env::current_exe().ok();
    let Some(exe) = quick_actions::resolve_cli_executable(cur.as_deref()) else {
        return CliOutcome {
            exit_code: 1,
            stdout: String::new(),
            stderr: "Could not locate FLIP executable.\n".into(),
        };
    };
    let dir = custom_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(quick_actions::default_cli_symlink_dir);
    match quick_actions::install_cli_symlink_in(&dir, &exe) {
        Ok(dest) => CliOutcome {
            exit_code: 0,
            stdout: format!("{}\n", json!({ "ok": true, "symlink": dest.display().to_string(), "target": exe.display().to_string() })),
            stderr: String::new(),
        },
        Err(err) => CliOutcome {
            exit_code: 1,
            stdout: String::new(),
            stderr: format!("{err}\n"),
        },
    }
}

fn run_quick_actions(action: &str) -> CliOutcome {
    match action.trim().to_ascii_lowercase().as_str() {
        "status" => CliOutcome {
            exit_code: 0,
            stdout: format!(
                "{}\n",
                serde_json::to_string_pretty(&quick_actions::get_quick_actions_status())
                    .unwrap_or_default()
            ),
            stderr: String::new(),
        },
        "install" => match quick_actions::install_quick_actions() {
            Ok(st) => CliOutcome {
                exit_code: 0,
                stdout: format!("{}\n", serde_json::to_string_pretty(&st).unwrap_or_default()),
                stderr: String::new(),
            },
            Err(e) => CliOutcome {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{e}\n"),
            },
        },
        "remove" | "uninstall" => match quick_actions::remove_quick_actions() {
            Ok(()) => CliOutcome {
                exit_code: 0,
                stdout: format!("{}\n", json!({ "ok": true, "removed": true })),
                stderr: String::new(),
            },
            Err(e) => CliOutcome {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{e}\n"),
            },
        },
        other => CliOutcome {
            exit_code: 2,
            stdout: String::new(),
            stderr: format!("Unknown quick-actions subcommand `{other}`. Expected status|install|remove.\n"),
        },
    }
}

fn run_test_input(evidence_dir: Option<&Path>) -> CliOutcome {
    let Ok(tmp) = TempDirGuard::new("flip_test_input") else {
        return CliOutcome {
            exit_code: 1,
            stdout: String::new(),
            stderr: "Failed to create temporary directory.\n".into(),
        };
    };
    let state_dir = tmp.path().join("test-state");
    SettingsStore::use_test_directory(Some(state_dir));
    if let Some(ev) = evidence_dir {
        evidence::set_directory_for_test(Some(ev.to_path_buf()));
        evidence::set_enabled(true);
    }

    let mut checks = Vec::new();
    let mut failed = false;

    macro_rules! check {
        ($name:expr, $cond:expr) => {
            if $cond {
                checks.push(json!({ "name": $name, "passed": true }));
            } else {
                failed = true;
                checks.push(json!({ "name": $name, "passed": false }));
            }
        };
    }

    // 1. Batch count bounds (0 and 129 rejected, 1..=128 accepted)
    let empty: Vec<PathBuf> = Vec::new();
    check!(
        "batch_empty_rejected",
        policy::validate_input_files(&empty) == Err(PolicyError::InvalidBatchCount)
    );

    let batch_128: Vec<PathBuf> = (0..128)
        .map(|idx| {
            let p = tmp.path().join(format!("f_{idx}.txt"));
            let _ = fs::write(&p, b"ok");
            p
        })
        .collect();
    check!(
        "batch_128_accepted",
        policy::validate_input_files(&batch_128).is_ok_and(|v| v.len() == 128)
    );

    let mut batch_129 = batch_128;
    let extra = tmp.path().join("f_129.txt");
    let _ = fs::write(&extra, b"ok");
    batch_129.push(extra);
    check!(
        "batch_129_rejected",
        policy::validate_input_files(&batch_129) == Err(PolicyError::InvalidBatchCount)
    );

    // 2. Symlink & .icloud refusal
    let real_file = tmp.path().join("real.txt");
    let _ = fs::write(&real_file, b"hello");
    let link_file = tmp.path().join("sym.txt");
    let _ = std::os::unix::fs::symlink(&real_file, &link_file);
    check!(
        "symlink_refused",
        matches!(
            policy::validate_input_files(&[link_file]),
            Err(PolicyError::SymlinkRefused(_))
        )
    );

    let icloud = tmp.path().join(".photo.heic.icloud");
    let _ = fs::write(&icloud, b"stub");
    check!(
        "icloud_stub_refused",
        matches!(
            policy::validate_input_files(&[icloud]),
            Err(PolicyError::CloudFileNotDownloaded(_))
        )
    );

    // 3. Zip-Slip & container bomb detection
    check!(
        "zip_slip_blocked",
        policy::safe_archive_entry_path(tmp.path(), "../../etc/passwd").is_err()
    );
    let bomb = tmp.path().join("bomb.docx");
    if let Ok(f) = fs::File::create(&bomb) {
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if zw.start_file("word/document.xml", opts).is_ok() {
            let block = vec![0u8; 1024 * 1024];
            for _ in 0..257 {
                let _ = std::io::Write::write_all(&mut zw, &block);
            }
            let _ = zw.finish();
        }
    }
    check!(
        "container_bomb_blocked",
        policy::validate_container(&bomb) == Err(PolicyError::ContainerBombDetected)
    );

    // 4. SVG XXE / LFI sanitization & CSV Italian semicolon / BOM detection
    let bad_svg = r#"<!DOCTYPE svg [<!ENTITY x SYSTEM "file:///etc/passwd">]><svg onload="x()"><script>bad()</script><image href="file:///etc/shadow"/></svg>"#;
    let clean_svg = policy::sanitize_markup_for_offline_render(bad_svg);
    check!(
        "xxe_and_script_sanitized",
        !clean_svg.contains("<!DOCTYPE")
            && !clean_svg.contains("<script")
            && !clean_svg.contains("file:///etc/shadow")
    );
    let table = text_files::read_table("Nome;Città;Prezzo\nMario;Roma;12,50", "csv");
    check!(
        "semicolon_csv_parsed",
        table.len() == 2 && table[0] == vec!["Nome", "Città", "Prezzo"]
    );

    SettingsStore::use_test_directory(None);

    let report = json!({
        "suite": "test-input",
        "ok": !failed,
        "checks": checks,
    });
    CliOutcome {
        exit_code: if failed { 1 } else { 0 },
        stdout: format!("{}\n", serde_json::to_string_pretty(&report).unwrap_or_default()),
        stderr: String::new(),
    }
}

fn run_test_conversions(evidence_dir: Option<&Path>) -> CliOutcome {
    let Ok(tmp) = TempDirGuard::new("flip_test_conversions") else {
        return CliOutcome {
            exit_code: 1,
            stdout: String::new(),
            stderr: "Failed to create temporary directory.\n".into(),
        };
    };
    let state_dir = tmp.path().join("test-state");
    SettingsStore::use_test_directory(Some(state_dir));
    if let Some(ev) = evidence_dir {
        evidence::set_directory_for_test(Some(ev.to_path_buf()));
        evidence::set_enabled(true);
    }

    let out_dir = tmp.path().join("outputs");
    let _ = fs::create_dir_all(&out_dir);
    let settings = FlipSettings {
        output_mode: OutputDirectoryMode::CustomFolder,
        custom_output_folder: Some(out_dir.to_string_lossy().into_owned()),
        ..Default::default()
    };

    let planner = RoutePlanner::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut results = Vec::new();
    let mut failed = false;

    let work = tmp.path().join("inputs");
    let _ = fs::create_dir_all(&work);

    // Prepare synthetic inputs
    let png_path = work.join("sample.png");
    let img = image::RgbaImage::from_pixel(64, 48, image::Rgba([255, 122, 24, 255]));
    let _ = img.save(&png_path);

    let json_path = work.join("data.json");
    let _ = fs::write(&json_path, r#"[{"name":"Alpha","qty":2},{"name":"Beta","qty":5}]"#);

    let csv_path = work.join("sheet.csv");
    let _ = fs::write(&csv_path, "Item,Count\nWidget,10\nGadget,20\n");

    let md_path = work.join("note.md");
    let _ = fs::write(&md_path, "# FLIP Title\n\nLocal offline test paragraph.\n");

    let stl_path = work.join("tri.stl");
    let _ = fs::write(
        &stl_path,
        "solid tri\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid tri\n",
    );

    let matrix: Vec<(&PathBuf, &str)> = vec![
        (&png_path, "webp"),
        (&png_path, "jpg"),
        (&png_path, "ico"),
        (&png_path, "tool:palette"),
        (&json_path, "yaml"),
        (&json_path, "csv"),
        (&csv_path, "xlsx"),
        (&csv_path, "json"),
        (&md_path, "html"),
        (&md_path, "docx"),
        (&md_path, "epub"),
        (&stl_path, "obj"),
        (&stl_path, "ply"),
        (&stl_path, "png"),
    ];

    for (src, target) in matrix {
        match planner.execute_batch(
            std::slice::from_ref(src),
            target,
            &settings,
            &Value::Null,
            &cancel,
            false,
            |_| {},
        ) {
            Ok(batch) if batch.succeeded_files == 1 && !batch.output_paths.is_empty() => {
                let exists = Path::new(&batch.output_paths[0])
                    .metadata()
                    .is_ok_and(|m| m.len() > 0);
                if !exists {
                    failed = true;
                }
                results.push(json!({
                    "source": src.file_name().and_then(|s| s.to_str()),
                    "target": target,
                    "passed": exists,
                }));
            }
            Ok(batch) => {
                failed = true;
                results.push(json!({
                    "source": src.file_name().and_then(|s| s.to_str()),
                    "target": target,
                    "passed": false,
                    "error": batch.reports.first().and_then(|r| r.error.as_deref()),
                }));
            }
            Err(err) => {
                failed = true;
                results.push(json!({
                    "source": src.file_name().and_then(|s| s.to_str()),
                    "target": target,
                    "passed": false,
                    "error": err,
                }));
            }
        }
    }

    SettingsStore::use_test_directory(None);

    let report = json!({
        "suite": "test-conversions",
        "ok": !failed,
        "cases": results,
        "formatCount": FormatRegistry::count(),
    });
    CliOutcome {
        exit_code: if failed { 1 } else { 0 },
        stdout: format!("{}\n", serde_json::to_string_pretty(&report).unwrap_or_default()),
        stderr: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_upstream_and_macos_cli_forms() {
        assert_eq!(
            parse_cli_args(["flip", "--test-input"]).unwrap(),
            CliCommand::TestInput { evidence_dir: None }
        );
        assert_eq!(
            parse_cli_args(["flip", "--convert", "PNG,WEBP", "--files", "a.jpg"]).unwrap(),
            CliCommand::Convert {
                files: vec![PathBuf::from("a.jpg")],
                formats: vec!["png".into(), "webp".into()],
                report: None,
                evidence_dir: None,
            }
        );
        assert_eq!(
            parse_cli_args(["flip", "convert", "a.json", "--to", "yaml,csv"]).unwrap(),
            CliCommand::Convert {
                files: vec![PathBuf::from("a.json")],
                formats: vec!["yaml".into(), "csv".into()],
                report: None,
                evidence_dir: None,
            }
        );
        assert!(parse_cli_args(["flip", "new", "txt"]).is_err());
    }
}
