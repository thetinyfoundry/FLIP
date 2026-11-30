use crate::core::evidence;
use crate::core::flip_settings::{FlipSettings, WatchFolderRule};
use crate::core::format_registry::FormatRegistry;
use crate::core::settings_store::SettingsStore;
use crate::routing::route_planner::RoutePlanner;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const GENERATED_TTL: Duration = Duration::from_secs(10 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const MAX_GENERATED_ENTRIES: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct WatchFolderEventLog {
    pub source_path: String,
    pub target_extension: String,
    pub succeeded: bool,
}

type FileProcessedCallback = Arc<dyn Fn(&str, &str, bool) + Send + Sync>;

pub struct WatchFolderService {
    inner: Arc<WatchFolderInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct WatchFolderInner {
    stop: AtomicBool,
    converting: AtomicUsize,
    override_settings: RwLock<Option<FlipSettings>>,
    generated_outputs: Mutex<HashMap<PathBuf, Instant>>,
    in_flight: Mutex<HashSet<PathBuf>>,
    active_signature: Mutex<String>,
    snapshots: Mutex<HashMap<PathBuf, HashMap<PathBuf, FileStamp>>>,
    last_processed_stamps: Mutex<HashMap<PathBuf, FileStamp>>,
    on_processed: RwLock<Option<FileProcessedCallback>>,
}

impl WatchFolderService {
    pub fn start(initial_settings: Option<FlipSettings>) -> Arc<Self> {
        let initial_sig = initial_settings
            .as_ref()
            .map(rules_signature)
            .unwrap_or_default();
        let inner = Arc::new(WatchFolderInner {
            stop: AtomicBool::new(false),
            converting: AtomicUsize::new(0),
            override_settings: RwLock::new(initial_settings),
            generated_outputs: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            active_signature: Mutex::new(initial_sig),
            snapshots: Mutex::new(HashMap::new()),
            last_processed_stamps: Mutex::new(HashMap::new()),
            on_processed: RwLock::new(None),
        });

        // Take baseline snapshot of existing files so pre-existing items aren't converted on boot
        let settings_now = Self::read_effective_settings(&inner);
        Self::seed_snapshots(&inner, &settings_now);

        let bg = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("flip-watch-folder".into())
            .spawn(move || Self::poll_loop(bg))
            .ok();

        Arc::new(Self {
            inner,
            worker: Mutex::new(handle),
        })
    }

    /// Creates a deterministic WatchFolder service without spawning the background polling thread.
    pub fn start_manual_for_test(initial_settings: Option<FlipSettings>) -> Arc<Self> {
        let initial_sig = initial_settings
            .as_ref()
            .map(rules_signature)
            .unwrap_or_default();
        let inner = Arc::new(WatchFolderInner {
            stop: AtomicBool::new(false),
            converting: AtomicUsize::new(0),
            override_settings: RwLock::new(initial_settings),
            active_signature: Mutex::new(initial_sig),
            snapshots: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            generated_outputs: Mutex::new(HashMap::new()),
            last_processed_stamps: Mutex::new(HashMap::new()),
            on_processed: RwLock::new(None),
        });
        let settings_now = Self::read_effective_settings(&inner);
        Self::seed_snapshots(&inner, &settings_now);
        Arc::new(Self {
            inner,
            worker: Mutex::new(None),
        })
    }

    pub fn set_on_processed(&self, cb: Option<FileProcessedCallback>) {
        if let Ok(mut guard) = self.inner.on_processed.write() {
            *guard = cb;
        }
    }

    pub fn is_converting(&self) -> bool {
        self.inner.converting.load(Ordering::Relaxed) > 0
    }

    pub fn reload_rules(&self, settings: Option<FlipSettings>) {
        if let Some(s) = settings {
            if let Ok(mut ov) = self.inner.override_settings.write() {
                *ov = Some(s);
            }
        }
        let eff = Self::read_effective_settings(&self.inner);
        let sig = rules_signature(&eff);
        let changed = {
            let mut active = self.inner.active_signature.lock().unwrap();
            if *active != sig {
                *active = sig;
                true
            } else {
                false
            }
        };
        if changed {
            Self::seed_snapshots(&self.inner, &eff);
        }
    }

    pub fn register_generated_output(&self, path: &Path) {
        register_generated_output_in(&self.inner.generated_outputs, path);
    }

    pub fn is_generated_output(&self, path: &Path) -> bool {
        is_generated_output_in(&self.inner.generated_outputs, path)
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(h) = guard.take() {
                let _ = h.join();
            }
        }
    }

    /// Synchronous scan pass useful in deterministic unit/integration tests.
    pub fn poll_once_for_test(&self) {
        let settings = Self::read_effective_settings(&self.inner);
        Self::scan_and_dispatch(&self.inner, &settings, true);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let inflight = self
                .inner
                .in_flight
                .lock()
                .map(|g| !g.is_empty())
                .unwrap_or(false);
            if !inflight && self.inner.converting.load(Ordering::Relaxed) == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn read_effective_settings(inner: &WatchFolderInner) -> FlipSettings {
        if let Ok(guard) = inner.override_settings.read() {
            if let Some(ref custom) = *guard {
                return custom.clone();
            }
        }
        SettingsStore::current().read()
    }

    fn seed_snapshots(inner: &WatchFolderInner, settings: &FlipSettings) {
        let active_folders = grouped_active_rules(settings);
        let mut next_snaps: HashMap<PathBuf, HashMap<PathBuf, FileStamp>> = HashMap::new();
        for (folder, rules) in active_folders {
            let include_subfolders = rules.iter().any(|r| r.include_subfolders);
            let mut map = HashMap::new();
            collect_folder_stamps(&folder, &folder, &rules, settings, include_subfolders, &mut map);
            next_snaps.insert(folder, map);
        }
        if let Ok(mut guard) = inner.snapshots.lock() {
            *guard = next_snaps;
        }
    }

    fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
        let step = Duration::from_millis(50);
        let mut remaining = total;
        while remaining > Duration::ZERO && !stop.load(Ordering::Relaxed) {
            let chunk = remaining.min(step);
            thread::sleep(chunk);
            remaining = remaining.saturating_sub(chunk);
        }
    }

    fn poll_loop(inner: Arc<WatchFolderInner>) {
        // `start()` already seeded baseline snapshots, so wait one poll interval before scanning.
        Self::sleep_interruptible(&inner.stop, POLL_INTERVAL);
        while !inner.stop.load(Ordering::Relaxed) {
            let settings = Self::read_effective_settings(&inner);
            let sig = rules_signature(&settings);
            let changed = {
                let mut active = inner.active_signature.lock().unwrap();
                if *active != sig {
                    *active = sig;
                    true
                } else {
                    false
                }
            };
            if changed {
                Self::seed_snapshots(&inner, &settings);
            } else {
                Self::scan_and_dispatch(&inner, &settings, false);
            }
            Self::sleep_interruptible(&inner.stop, POLL_INTERVAL);
        }
    }

    fn scan_and_dispatch(
        inner: &Arc<WatchFolderInner>,
        settings: &FlipSettings,
        blocking_for_test: bool,
    ) {
        let grouped = grouped_active_rules(settings);
        if grouped.is_empty() {
            return;
        }

        for (folder, mut rules) in grouped {
            if inner.stop.load(Ordering::Relaxed) {
                return;
            }
            // Rules moving originals run last so all target formats see the input file first.
            rules.sort_by_key(|r| r.move_originals_to_subfolder);
            let include_subfolders = rules.iter().any(|r| r.include_subfolders);

            let mut current_files = HashMap::new();
            collect_folder_stamps(
                &folder,
                &folder,
                &rules,
                settings,
                include_subfolders,
                &mut current_files,
            );

            let prev_files = {
                let mut snaps = inner.snapshots.lock().unwrap();
                let entry = snaps.entry(folder.clone()).or_default();
                let prev = entry.clone();
                *entry = current_files.clone();
                prev
            };

            for (path, stamp) in current_files {
                let is_new_or_changed = match prev_files.get(&path) {
                    None => true,
                    Some(old) => old != &stamp,
                };
                if !is_new_or_changed {
                    continue;
                }
                if is_generated_output_in(&inner.generated_outputs, &path) {
                    continue;
                }
                if let Ok(done) = inner.last_processed_stamps.lock() {
                    if done.get(&path) == Some(&stamp) {
                        continue;
                    }
                }

                let matching: Vec<WatchFolderRule> = rules
                    .iter()
                    .filter(|r| matches_rule(r, &path))
                    .cloned()
                    .collect();
                if matching.is_empty() {
                    continue;
                }

                {
                    let mut inflight = inner.in_flight.lock().unwrap();
                    if !inflight.insert(path.clone()) {
                        continue;
                    }
                }

                let inner_clone = Arc::clone(inner);
                let folder_clone = folder.clone();
                let settings_clone = settings.clone();
                let work = move || {
                    Self::process_matching_rules(
                        &inner_clone,
                        &folder_clone,
                        &path,
                        &matching,
                        &settings_clone,
                    );
                };

                if blocking_for_test {
                    work();
                } else {
                    let _ = thread::Builder::new()
                        .name("flip-watch-job".into())
                        .spawn(work);
                }
            }
        }
    }

    fn process_matching_rules(
        inner: &WatchFolderInner,
        watched_folder: &Path,
        file_path: &Path,
        matching_rules: &[WatchFolderRule],
        settings: &FlipSettings,
    ) {
        struct InFlightGuard<'a> {
            inner: &'a WatchFolderInner,
            path: &'a Path,
        }
        impl Drop for InFlightGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut guard) = self.inner.in_flight.lock() {
                    guard.remove(self.path);
                }
            }
        }
        let _inflight_guard = InFlightGuard {
            inner,
            path: file_path,
        };

        if inner.stop.load(Ordering::Relaxed) {
            return;
        }
        if !wait_for_file_ready(file_path, &inner.stop) {
            return;
        }
        if is_generated_output_in(&inner.generated_outputs, file_path) {
            return;
        }

        inner.converting.fetch_add(1, Ordering::Relaxed);
        let planner = RoutePlanner::new();
        let cancel = AtomicBool::new(false);
        let cancel_arc = Arc::new(cancel);
        let src_ext = file_path
            .extension()
            .and_then(|s| s.to_str())
            .map(FormatRegistry::canonical_extension)
            .unwrap_or_default();

        let mut should_move_original: Option<String> = None;

        for rule in matching_rules {
            if inner.stop.load(Ordering::Relaxed) {
                break;
            }
            let target_ext = FormatRegistry::canonical_extension(&rule.target_extension);
            if src_ext.is_empty() || target_ext.is_empty() || src_ext == target_ext {
                continue;
            }
            if planner.find_route(&src_ext, &target_ext, settings).is_none() {
                continue;
            }

            let mut eff_settings = settings.clone();
            // WatchFolder never sends source to Trash silently via ReplaceOriginal;
            // it optionally moves originals to `_originals` subfolder once all rules finish.
            eff_settings.replace_original = false;

            let res = planner.execute_batch(
                &[file_path.to_path_buf()],
                &target_ext,
                &eff_settings,
                &Value::Null,
                &cancel_arc,
                true,
                |_| {},
            );

            let ok = match res {
                Ok(batch) => {
                    for out in &batch.output_paths {
                        register_generated_output_in(&inner.generated_outputs, Path::new(out));
                    }
                    let any_ok = batch.succeeded_files > 0;
                    if any_ok && rule.move_originals_to_subfolder {
                        let sub = rule.originals_subfolder_name.trim();
                        should_move_original = Some(if sub.is_empty() {
                            "_originals".to_string()
                        } else {
                            sub.to_string()
                        });
                    }
                    any_ok
                }
                Err(err) => {
                    evidence::log(
                        "watchfolder.batch.error",
                        Some(json!({
                            "file": file_path.to_string_lossy(),
                            "target": target_ext,
                            "error": err,
                        })),
                    );
                    false
                }
            };

            if let Ok(cb) = inner.on_processed.read() {
                if let Some(ref f) = *cb {
                    f(&file_path.to_string_lossy(), &target_ext, ok);
                }
            }
        }

        if let Ok(meta) = fs::metadata(file_path) {
            let stamp = FileStamp {
                len: meta.len(),
                modified: meta.modified().ok(),
            };
            if let Ok(mut done) = inner.last_processed_stamps.lock() {
                done.insert(file_path.to_path_buf(), stamp);
            }
        }

        if let Some(subfolder_name) = should_move_original {
            if let Some(safe_sub) = sanitize_subfolder_name(&subfolder_name) {
                let target_dir = watched_folder.join(safe_sub);
                if fs::create_dir_all(&target_dir).is_ok() {
                    if let Some(fname) = file_path.file_name() {
                        let dest = unique_destination(&target_dir, fname);
                        register_generated_output_in(&inner.generated_outputs, &dest);
                        let _ = fs::rename(file_path, &dest);
                    }
                }
            }
        }

        inner.converting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Drop for WatchFolderService {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn matches_rule(rule: &WatchFolderRule, file_path: &Path) -> bool {
    if !rule.enabled {
        return false;
    }
    let Some(file_name) = file_path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if file_name.is_empty() {
        return false;
    }
    let lower_name = file_name.to_ascii_lowercase();
    if file_name.starts_with("~$")
        || file_name.starts_with('.')
        || lower_name.ends_with(".tmp")
        || lower_name.ends_with(".temp")
        || lower_name.ends_with(".part")
        || lower_name.ends_with(".crdownload")
        || lower_name.ends_with(".download")
        || lower_name.ends_with(".staged")
        || lower_name.ends_with(".icloud")
    {
        return false;
    }

    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(FormatRegistry::canonical_extension)
        .unwrap_or_default();
    let target = FormatRegistry::canonical_extension(&rule.target_extension);
    if ext.is_empty() || target.is_empty() || ext == target {
        return false;
    }

    if rule.source_extensions_filter.is_empty() {
        return true;
    }

    for raw in &rule.source_extensions_filter {
        let item = raw.trim().to_ascii_lowercase();
        if item.is_empty() {
            continue;
        }
        if item == "*" || item == "*.*" {
            return true;
        }
        for part in item.split([';', ',']) {
            let clean = part.trim().trim_start_matches('*').trim_start_matches('.');
            if clean == "*" || FormatRegistry::canonical_extension(clean) == ext {
                return true;
            }
        }
    }

    false
}

pub fn wait_for_file_ready(file_path: &Path, stop: &AtomicBool) -> bool {
    let idle_limit = Duration::from_secs(15);
    let max_total = Duration::from_secs(30 * 60);
    let started = Instant::now();
    let mut deadline = started + idle_limit;
    let mut seen_size: Option<u64> = None;
    let mut last_readable_size: Option<u64> = None;

    while Instant::now() < deadline
        && started.elapsed() < max_total
        && !stop.load(Ordering::Relaxed)
    {
        if let Ok(meta) = fs::symlink_metadata(file_path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return false;
            }
            let cur_size = meta.len();
            if seen_size != Some(cur_size) {
                seen_size = Some(cur_size);
                deadline = Instant::now() + idle_limit;
            }
            if cur_size > 0 && File::open(file_path).is_ok() {
                if last_readable_size == Some(cur_size) {
                    return true;
                }
                last_readable_size = Some(cur_size);
            }
        }
        thread::sleep(Duration::from_millis(200));
    }

    false
}

fn grouped_active_rules(settings: &FlipSettings) -> Vec<(PathBuf, Vec<WatchFolderRule>)> {
    let mut map: HashMap<PathBuf, Vec<WatchFolderRule>> = HashMap::new();
    for rule in &settings.watch_folders {
        if !rule.enabled
            || rule.folder_path.trim().is_empty()
            || rule.target_extension.trim().is_empty()
        {
            continue;
        }
        let dir = PathBuf::from(rule.folder_path.trim());
        if !dir.is_dir() {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&dir) else {
            continue;
        };
        map.entry(canon).or_default().push(rule.clone());
    }
    map.into_iter().collect()
}

fn rules_signature(settings: &FlipSettings) -> String {
    let active: Vec<&WatchFolderRule> = settings
        .watch_folders
        .iter()
        .filter(|r| {
            r.enabled && !r.folder_path.trim().is_empty() && !r.target_extension.trim().is_empty()
        })
        .collect();
    serde_json::to_string(&active).unwrap_or_default()
}

fn collect_folder_stamps(
    root: &Path,
    dir: &Path,
    rules: &[WatchFolderRule],
    settings: &FlipSettings,
    include_subfolders: bool,
    out: &mut HashMap<PathBuf, FileStamp>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if meta.is_dir() {
            if include_subfolders {
                let is_originals_dir = rules.iter().any(|r| {
                    let sub = if r.originals_subfolder_name.trim().is_empty() {
                        "_originals"
                    } else {
                        r.originals_subfolder_name.trim()
                    };
                    name.eq_ignore_ascii_case(sub)
                });
                let is_batch_sub = !settings.subfolder_name.trim().is_empty()
                    && name.eq_ignore_ascii_case(settings.subfolder_name.trim())
                    && dir == root;
                if !is_originals_dir && !is_batch_sub {
                    collect_folder_stamps(root, &path, rules, settings, true, out);
                }
            }
            continue;
        }
        if meta.is_file() {
            out.insert(
                path,
                FileStamp {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }
}

fn register_generated_output_in(map: &Mutex<HashMap<PathBuf, Instant>>, path: &Path) {
    let norm = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(mut guard) = map.lock() {
        guard.insert(norm, Instant::now());
        if guard.len() > MAX_GENERATED_ENTRIES {
            let now = Instant::now();
            guard.retain(|_, ts| now.duration_since(*ts) < GENERATED_TTL);
        }
    }
}

fn is_generated_output_in(map: &Mutex<HashMap<PathBuf, Instant>>, path: &Path) -> bool {
    let norm = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(mut guard) = map.lock() {
        if let Some(ts) = guard.get(&norm) {
            if ts.elapsed() < GENERATED_TTL {
                return true;
            }
            guard.remove(&norm);
        }
    }
    false
}

fn sanitize_subfolder_name(raw: &str) -> Option<String> {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|&c| c != '/' && c != '\\' && c != '\0')
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        None
    } else {
        Some(clean)
    }
}

fn unique_destination(dir: &Path, file_name: &std::ffi::OsStr) -> PathBuf {
    let direct = dir.join(file_name);
    if !direct.exists() {
        return direct;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("original");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..=9999 {
        let cand_name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let cand = dir.join(cand_name);
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}", uuid::Uuid::new_v4().simple()))
}
