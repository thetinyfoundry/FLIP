use crate::core::evidence;
use crate::core::startup::{xml_escape, APPLICATIONS_FLIP_EXE};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const CONVERT_WORKFLOW_NAME: &str = "Convert with FLIP.workflow";
pub const FLIP_BUNDLE_ID: &str = "com.thetinyfoundry.flip";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlipUrlAction {
    Convert {
        files: Vec<String>,
        formats: Vec<String>,
    },
    OpenWheel {
        files: Vec<String>,
        face: Option<String>,
    },
    OpenBatch {
        files: Vec<String>,
    },
    OpenSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionsStatus {
    pub services_dir: String,
    pub convert_installed: bool,
    pub convert_path: String,
    pub cli_executable: Option<String>,
    pub cli_symlink_path: Option<String>,
}

pub fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!("Incomplete percent escape in `{input}`"));
            }
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| format!("Invalid hex digit in `{input}`"))?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| format!("Invalid hex digit in `{input}`"))?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| format!("Invalid UTF-8 in URL parameter: {e}"))
}

pub fn parse_flip_url(raw: &str) -> Result<FlipUrlAction, String> {
    let trimmed = raw.trim();
    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);

    let colon_pos = without_fragment
        .find("://")
        .ok_or_else(|| format!("Invalid URL (missing scheme): `{raw}`"))?;
    let scheme = &without_fragment[..colon_pos];
    if !scheme.eq_ignore_ascii_case("flip") {
        return Err(format!(
            "Unsupported URL scheme `{scheme}` (expected `flip://`)"
        ));
    }

    let rest = &without_fragment[colon_pos + 3..];
    let (authority_and_path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };

    let action = authority_and_path
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut files: Vec<String> = Vec::new();
    let mut formats: Vec<String> = Vec::new();
    let mut face: Option<String> = None;

    if let Some(q) = query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = match pair.split_once('=') {
                Some((k, v)) => (k, v),
                None => (pair, ""),
            };
            let key = percent_decode(raw_k)?.to_ascii_lowercase();
            let val = percent_decode(raw_v)?;
            match key.as_str() {
                "file" | "path" => {
                    if !val.trim().is_empty() {
                        files.push(val);
                    }
                }
                "files" => {
                    for part in val.split(',') {
                        let p = part.trim();
                        if !p.is_empty() {
                            files.push(p.to_string());
                        }
                    }
                }
                "to" | "format" | "formats" => {
                    for part in val.split(',') {
                        let fmt = part.trim().trim_start_matches('.').to_ascii_lowercase();
                        if !fmt.is_empty() && !formats.contains(&fmt) {
                            formats.push(fmt);
                        }
                    }
                }
                "face" => {
                    let f = val.trim().to_ascii_lowercase();
                    if matches!(f.as_str(), "formats" | "tools") {
                        face = Some(f);
                    }
                }
                _ => {}
            }
        }
    }

    match action.as_str() {
        "convert" => {
            if !formats.is_empty() {
                Ok(FlipUrlAction::Convert { files, formats })
            } else {
                Ok(FlipUrlAction::OpenWheel { files, face })
            }
        }
        "wheel" | "" | "open" => Ok(FlipUrlAction::OpenWheel { files, face }),
        "batch" => Ok(FlipUrlAction::OpenBatch { files }),
        "settings" => Ok(FlipUrlAction::OpenSettings),
        other => Err(format!("Unsupported flip:// URL action `{other}`")),
    }
}

pub fn default_services_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library")
        .join("Services")
}

pub fn default_cli_symlink_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(".local")
        .join("bin")
}

fn app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    let s = exe.to_string_lossy();
    if let Some(idx) = s.find(".app/Contents/MacOS/") {
        let app_bundle = PathBuf::from(&s[..idx + 4]);
        if app_bundle.is_dir() {
            return Some(app_bundle);
        }
    }
    None
}

pub fn resolve_app_bundle_path(current_exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(exe) = current_exe {
        if let Some(bundle) = app_bundle_from_exe(exe) {
            return Some(bundle);
        }
        if let Ok(canon) = fs::canonicalize(exe) {
            if canon != exe {
                if let Some(bundle) = app_bundle_from_exe(&canon) {
                    return Some(bundle);
                }
            }
        }
    }
    let system_app = PathBuf::from("/Applications/FLIP.app");
    if system_app.is_dir() {
        return Some(system_app);
    }
    if let Some(home) = dirs::home_dir() {
        let user_app = home.join("Applications").join("FLIP.app");
        if user_app.is_dir() {
            return Some(user_app);
        }
    }
    None
}

pub fn resolve_cli_executable(current_exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(app_bundle) = resolve_app_bundle_path(current_exe) {
        let exe = app_bundle.join("Contents").join("MacOS").join("flip");
        if exe.is_file() {
            return Some(exe);
        }
    }
    let sys_exe = PathBuf::from(APPLICATIONS_FLIP_EXE);
    if sys_exe.is_file() {
        return Some(sys_exe);
    }
    if let Some(exe) = current_exe {
        if let Ok(canon) = fs::canonicalize(exe) {
            if canon.is_file() {
                return Some(canon);
            }
        }
        if exe.is_file() {
            return Some(exe.to_path_buf());
        }
    }
    None
}

fn zsh_single_quote(raw: &str) -> String {
    let escaped = raw.replace('\'', r"'\''");
    format!("'{escaped}'")
}

pub fn build_convert_workflow_script(app_path: Option<&Path>, cli_exe: Option<&Path>) -> String {
    let app_hint = app_path
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/Applications/FLIP.app".to_string());
    let bin_hint = cli_exe
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| APPLICATIONS_FLIP_EXE.to_string());
    let app_hint_q = zsh_single_quote(&app_hint);
    let bin_hint_q = zsh_single_quote(&bin_hint);

    format!(
        r#"#!/bin/zsh
set -euo pipefail

APP_HINT={app_hint_q}
BIN_HINT={bin_hint_q}

pct_encode() {{
  setopt localoptions nomultibyte
  local raw="$1" out="" i ch hex
  local LC_ALL=C
  for (( i = 1; i <= $#raw; i++ )); do
    ch="${{raw[i]}}"
    case "$ch" in
      [A-Za-z0-9._~/-]) out+="$ch" ;;
      *)
        printf -v hex '%%%02X' "'$ch"
        out+="$hex"
        ;;
    esac
  done
  printf '%s' "$out"
}}

URL="flip://wheel?face=formats"
for f in "$@"; do
  [ -n "$f" ] || continue
  URL+="&file=$(pct_encode "$f")"
done

APP_PATH=""
if [ -d "$APP_HINT" ]; then
  APP_PATH="$APP_HINT"
elif [ -d "/Applications/FLIP.app" ]; then
  APP_PATH="/Applications/FLIP.app"
elif [ -d "$HOME/Applications/FLIP.app" ]; then
  APP_PATH="$HOME/Applications/FLIP.app"
else
  FOUND="$(/usr/bin/mdfind "kMDItemCFBundleIdentifier == '{FLIP_BUNDLE_ID}'" 2>/dev/null | /usr/bin/head -n 1 || true)"
  if [ -n "$FOUND" ] && [ -d "$FOUND" ]; then
    APP_PATH="$FOUND"
  fi
fi

if [ -n "$APP_PATH" ]; then
  /usr/bin/open -a "$APP_PATH" "$URL"
elif [ -x "$BIN_HINT" ]; then
  "$BIN_HINT" "$URL" >/dev/null 2>&1 &
else
  /usr/bin/open "$URL"
fi
"#
    )
}

pub fn render_service_info_plist(menu_title: &str, send_file_types: &[&str]) -> String {
    let escaped_title = xml_escape(menu_title);
    let types_xml = send_file_types
        .iter()
        .map(|t| format!("\t\t\t\t<string>{}</string>", xml_escape(t)))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSBackgroundColorName</key>
			<string>background</string>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{escaped_title}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.finder</string>
			</dict>
			<key>NSSendFileTypes</key>
			<array>
{types_xml}
			</array>
		</dict>
	</array>
</dict>
</plist>
"#
    )
}

pub fn render_automator_document_wflow(shell_script: &str) -> String {
    let escaped_script = xml_escape(shell_script);
    let action_uuid = Uuid::new_v4().to_string().to_uppercase();
    let input_uuid = Uuid::new_v4().to_string().to_uppercase();
    let output_uuid = Uuid::new_v4().to_string().to_uppercase();

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>523</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{escaped_script}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/zsh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>{input_uuid}</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
					<string>Command</string>
					<string>Run</string>
					<string>Unix</string>
				</array>
				<key>OutputUUID</key>
				<string>{output_uuid}</string>
				<key>UUID</key>
				<string>{action_uuid}</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleID</key>
		<string>com.apple.finder</string>
		<key>applicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<integer>0</integer>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.finder</string>
		<key>serviceApplicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<integer>0</integer>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<integer>0</integer>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#
    )
}

fn is_workflow_bundle_valid(bundle_dir: &Path) -> bool {
    let contents = bundle_dir.join("Contents");
    contents.join("Info.plist").is_file() && contents.join("document.wflow").is_file()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Path has no parent: {}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!("{name}.{}.tmp", Uuid::new_v4().simple()));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to write `{}`: {e}", path.display()));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to commit `{}`: {e}", path.display()));
    }
    Ok(())
}

fn write_workflow_bundle(
    services_dir: &Path,
    bundle_name: &str,
    info_plist: &str,
    document_wflow: &str,
) -> Result<PathBuf, String> {
    let bundle_dir = services_dir.join(bundle_name);
    let contents_dir = bundle_dir.join("Contents");
    fs::create_dir_all(&contents_dir).map_err(|e| {
        format!(
            "Failed to create workflow directory `{}`: {e}",
            contents_dir.display()
        )
    })?;
    write_atomic(&contents_dir.join("Info.plist"), info_plist.as_bytes())?;
    write_atomic(&contents_dir.join("document.wflow"), document_wflow.as_bytes())?;
    Ok(bundle_dir)
}

fn detect_cli_symlink(dirs_to_check: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs_to_check {
        let candidate = dir.join("flip");
        if fs::symlink_metadata(&candidate).is_ok() && candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

pub fn install_cli_symlink_in(dir: &Path, exe: &Path) -> Result<PathBuf, String> {
    if !exe.is_file() {
        return Err(format!("FLIP executable not found at `{}`", exe.display()));
    }
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create `{}`: {e}", dir.display()))?;
    let dest = dir.join("flip");
    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if !meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing to overwrite existing non-symlink file at `{}`",
                dest.display()
            ));
        }
        fs::remove_file(&dest)
            .map_err(|e| format!("Failed to replace existing symlink `{}`: {e}", dest.display()))?;
    }
    std::os::unix::fs::symlink(exe, &dest)
        .map_err(|e| format!("Failed to create CLI symlink `{}`: {e}", dest.display()))?;
    Ok(dest)
}

fn refresh_macos_services_best_effort() {
    let pbs = Path::new("/System/Library/CoreServices/pbs");
    if !pbs.is_file() {
        return;
    }
    let Ok(mut child) = Command::new(pbs)
        .arg("-update")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let start = Instant::now();
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if start.elapsed() >= Duration::from_secs(2) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn get_quick_actions_status_in(
    services_dir: &Path,
    cli_dirs: &[PathBuf],
    cli_exe: Option<&Path>,
) -> QuickActionsStatus {
    let convert_path = services_dir.join(CONVERT_WORKFLOW_NAME);
    QuickActionsStatus {
        services_dir: services_dir.display().to_string(),
        convert_installed: is_workflow_bundle_valid(&convert_path),
        convert_path: convert_path.display().to_string(),
        cli_executable: cli_exe.map(|p| p.display().to_string()),
        cli_symlink_path: detect_cli_symlink(cli_dirs).map(|p| p.display().to_string()),
    }
}

pub fn get_quick_actions_status() -> QuickActionsStatus {
    let current_exe = std::env::current_exe().ok();
    let cli_exe = resolve_cli_executable(current_exe.as_deref());
    let mut cli_dirs = vec![default_cli_symlink_dir()];
    cli_dirs.push(PathBuf::from("/opt/homebrew/bin"));
    cli_dirs.push(PathBuf::from("/usr/local/bin"));
    get_quick_actions_status_in(&default_services_dir(), &cli_dirs, cli_exe.as_deref())
}

pub fn install_quick_actions_in(
    services_dir: &Path,
    app_path: Option<&Path>,
    cli_exe: Option<&Path>,
    refresh_pbs: bool,
) -> Result<QuickActionsStatus, String> {
    let script = build_convert_workflow_script(app_path, cli_exe);
    let info = render_service_info_plist("Convert with FLIP", &["public.item"]);
    let wflow = render_automator_document_wflow(&script);
    write_workflow_bundle(services_dir, CONVERT_WORKFLOW_NAME, &info, &wflow)?;
    if refresh_pbs {
        refresh_macos_services_best_effort();
    }
    evidence::log(
        "shell.quick_action.installed",
        Some(json!({ "workflow": CONVERT_WORKFLOW_NAME })),
    );
    Ok(get_quick_actions_status_in(services_dir, &[], cli_exe))
}

pub fn remove_quick_actions_in(services_dir: &Path, refresh_pbs: bool) -> Result<(), String> {
    let bundle = services_dir.join(CONVERT_WORKFLOW_NAME);
    if bundle.exists() {
        fs::remove_dir_all(&bundle)
            .map_err(|e| format!("Failed to remove workflow `{}`: {e}", bundle.display()))?;
    }
    if refresh_pbs {
        refresh_macos_services_best_effort();
    }
    evidence::log("shell.quick_action.removed", None);
    Ok(())
}

pub fn install_quick_actions() -> Result<QuickActionsStatus, String> {
    let current_exe = std::env::current_exe().ok();
    let app_path = resolve_app_bundle_path(current_exe.as_deref());
    let cli_exe = resolve_cli_executable(current_exe.as_deref());
    install_quick_actions_in(&default_services_dir(), app_path.as_deref(), cli_exe.as_deref(), true)
}

pub fn remove_quick_actions() -> Result<(), String> {
    remove_quick_actions_in(&default_services_dir(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_flip_urls_without_new_file_mode() {
        assert_eq!(
            parse_flip_url("flip://settings").unwrap(),
            FlipUrlAction::OpenSettings
        );
        assert_eq!(
            parse_flip_url("flip://convert?file=%2Ftmp%2Fa.png&to=webp,jpg").unwrap(),
            FlipUrlAction::Convert {
                files: vec!["/tmp/a.png".into()],
                formats: vec!["webp".into(), "jpg".into()],
            }
        );
        assert!(parse_flip_url("flip://new?kind=txt").is_err());
    }

    #[test]
    fn installs_and_removes_convert_quick_action() {
        let dir = tempdir().unwrap();
        let status = install_quick_actions_in(dir.path(), None, None, false).unwrap();
        assert!(status.convert_installed);
        assert!(dir.path().join(CONVERT_WORKFLOW_NAME).join("Contents/Info.plist").is_file());
        remove_quick_actions_in(dir.path(), false).unwrap();
        assert!(!dir.path().join(CONVERT_WORKFLOW_NAME).exists());
    }
}
