use crate::core::evidence;
use crate::core::flip_settings::FlipSettings;
use crate::core::settings_store::SettingsStore;
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const LAUNCH_AGENT_LABEL: &str = "com.thetinyfoundry.flip.mac";
pub const LAUNCH_AGENT_PLIST_NAME: &str = "com.thetinyfoundry.flip.mac.plist";
pub const APPLICATIONS_FLIP_EXE: &str = "/Applications/FLIP.app/Contents/MacOS/flip";
pub const LOGIN_ITEM_ARG: &str = "--login-item";

pub struct GuiInstanceLock {
    _file: File,
}

pub fn default_launch_agents_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library")
        .join("LaunchAgents")
}

pub fn launch_agent_plist_path(dir: &Path) -> PathBuf {
    dir.join(LAUNCH_AGENT_PLIST_NAME)
}

pub fn resolve_launch_executable(current_exe: Option<&Path>, applications_exe: &Path) -> PathBuf {
    if let Some(exe) = current_exe {
        if exe.is_file() {
            let s = exe.to_string_lossy();
            if s.contains(".app/Contents/MacOS/") {
                return exe.to_path_buf();
            }
            if applications_exe.is_file() {
                return applications_exe.to_path_buf();
            }
            return exe.to_path_buf();
        }
    }
    applications_exe.to_path_buf()
}

pub fn current_launch_executable() -> PathBuf {
    let cur = std::env::current_exe().ok().map(|p| {
        if p.to_string_lossy().contains(".app/Contents/MacOS/") {
            p
        } else {
            fs::canonicalize(&p).unwrap_or(p)
        }
    });
    resolve_launch_executable(cur.as_deref(), Path::new(APPLICATIONS_FLIP_EXE))
}

pub fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn render_launch_agent_plist(exe_path: &Path) -> String {
    let escaped_exe = xml_escape(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCH_AGENT_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{escaped_exe}</string>
		<string>{LOGIN_ITEM_ARG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
</dict>
</plist>
"#
    )
}

pub fn is_launch_at_login_enabled_in_dir(dir: &Path) -> bool {
    let plist_path = launch_agent_plist_path(dir);
    if !plist_path.is_file() {
        return false;
    }
    fs::read_to_string(&plist_path)
        .map(|s| !s.trim().is_empty() && s.contains(LAUNCH_AGENT_LABEL))
        .unwrap_or(false)
}

pub fn is_launch_at_login_enabled() -> bool {
    is_launch_at_login_enabled_in_dir(&default_launch_agents_dir())
}

pub fn sync_settings_with_launch_agent(settings: &mut FlipSettings) -> bool {
    let enabled = is_launch_at_login_enabled();
    settings.launch_at_login = enabled;
    enabled
}

fn current_gui_domain() -> String {
    let uid = unsafe { libc::geteuid() };
    format!("gui/{uid}")
}

fn is_running_under_own_launch_agent() -> bool {
    std::env::var("XPC_SERVICE_NAME")
        .map(|val| val == LAUNCH_AGENT_LABEL)
        .unwrap_or(false)
}

fn run_launchctl_bounded(args: &[String]) -> Result<(), String> {
    let launchctl = Path::new("/bin/launchctl");
    if !launchctl.is_file() {
        return Err("/bin/launchctl not available".to_string());
    }
    let mut cmd = Command::new(launchctl);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn launchctl: {e}"))?;
    let start = Instant::now();
    let timeout = Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(format!("launchctl exited with {:?}", status.code()));
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("launchctl timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("launchctl wait error: {e}"));
            }
        }
    }
}

fn launchctl_bootout_best_effort(plist_path: &Path) {
    if is_running_under_own_launch_agent() {
        return;
    }
    let domain = current_gui_domain();
    let target = format!("{domain}/{LAUNCH_AGENT_LABEL}");
    if run_launchctl_bounded(&["bootout".to_string(), target]).is_err() {
        let _ = run_launchctl_bounded(&[
            "bootout".to_string(),
            domain,
            plist_path.to_string_lossy().into_owned(),
        ]);
    }
}

fn launchctl_bootstrap_best_effort(plist_path: &Path) {
    let domain = current_gui_domain();
    let plist_str = plist_path.to_string_lossy().into_owned();
    if let Err(err) = run_launchctl_bounded(&["bootstrap".to_string(), domain, plist_str]) {
        evidence::log(
            "startup.launchctl.bootstrap_skipped",
            Some(json!({ "reason": err })),
        );
    }
}

pub fn set_launch_at_login_in_dir(
    dir: &Path,
    enabled: bool,
    exe_override: Option<&Path>,
    run_launchctl: bool,
) -> io::Result<bool> {
    let plist_path = launch_agent_plist_path(dir);
    if enabled {
        fs::create_dir_all(dir)?;
        let exe = exe_override
            .map(Path::to_path_buf)
            .unwrap_or_else(current_launch_executable);
        let content = render_launch_agent_plist(&exe);

        let temp = dir.join(format!(
            "{}.{}.tmp",
            LAUNCH_AGENT_PLIST_NAME,
            Uuid::new_v4().simple()
        ));
        if let Err(e) = fs::write(&temp, content.as_bytes()) {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        if let Err(e) = fs::rename(&temp, &plist_path) {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }

        if run_launchctl {
            launchctl_bootout_best_effort(&plist_path);
            launchctl_bootstrap_best_effort(&plist_path);
        }
        evidence::log(
            "startup.launch_agent.enabled",
            Some(json!({ "plist": plist_path.to_string_lossy() })),
        );
        Ok(true)
    } else {
        if run_launchctl {
            launchctl_bootout_best_effort(&plist_path);
        }
        if fs::symlink_metadata(&plist_path).is_ok() {
            fs::remove_file(&plist_path)?;
        }
        evidence::log(
            "startup.launch_agent.disabled",
            Some(json!({ "plist": plist_path.to_string_lossy() })),
        );
        Ok(false)
    }
}

pub fn set_launch_at_login(enabled: bool) -> Result<bool, String> {
    set_launch_at_login_in_dir(&default_launch_agents_dir(), enabled, None, true)
        .map_err(|e| format!("Failed to update LaunchAgent: {e}"))
}

pub fn gui_lock_path() -> PathBuf {
    SettingsStore::app_support_dir().join("gui.lock")
}

pub fn try_acquire_gui_lock_at(lock_path: &Path) -> Option<GuiInstanceLock> {
    if let Some(parent) = lock_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return None;
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .ok()?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Some(GuiInstanceLock { _file: file })
    } else {
        None
    }
}

pub fn acquire_gui_lock() -> Option<GuiInstanceLock> {
    try_acquire_gui_lock_at(&gui_lock_path())
}

pub fn is_gui_instance_running_at(lock_path: &Path) -> bool {
    if !lock_path.exists() {
        return false;
    }
    let Ok(file) = OpenOptions::new().read(true).write(true).open(lock_path) else {
        return false;
    };
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
        false
    } else {
        true
    }
}

pub fn is_gui_instance_running() -> bool {
    is_gui_instance_running_at(&gui_lock_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn gui_lock_prevents_concurrent_instances() {
        let dir = tempdir().unwrap();
        let lock_path = dir.path().join("gui.lock");
        assert!(!is_gui_instance_running_at(&lock_path));
        let guard = try_acquire_gui_lock_at(&lock_path).expect("lock acquired");
        assert!(is_gui_instance_running_at(&lock_path));
        assert!(try_acquire_gui_lock_at(&lock_path).is_none());
        drop(guard);
        assert!(!is_gui_instance_running_at(&lock_path));
    }

    #[test]
    fn launch_agent_write_and_remove_without_launchctl() {
        let dir = tempdir().unwrap();
        let exe = Path::new("/Applications/FLIP.app/Contents/MacOS/flip");
        let on = set_launch_at_login_in_dir(dir.path(), true, Some(exe), false).unwrap();
        assert!(on);
        assert!(is_launch_at_login_enabled_in_dir(dir.path()));
        let off = set_launch_at_login_in_dir(dir.path(), false, None, false).unwrap();
        assert!(!off);
        assert!(!is_launch_at_login_enabled_in_dir(dir.path()));
    }
}
