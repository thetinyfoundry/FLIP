use crate::core::evidence;
use crate::core::flip_settings::{ConflictPolicy, FlipSettings, OutputDirectoryMode};
use crate::core::loc;
use crate::core::policy;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_COLLISION_ATTEMPTS: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommitStatus {
    Written,
    SkippedConflict,
    SkippedNotSmaller,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOutcome {
    pub status: CommitStatus,
    pub output_path: PathBuf,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub trashed_original_path: Option<PathBuf>,
}

pub struct StagedJob {
    parent_dir: PathBuf,
    job_dir: PathBuf,
    cleaned: bool,
}

impl StagedJob {
    pub fn create_in(parent_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(parent_dir)
            .map_err(|e| format!("Failed to prepare output directory `{}`: {e}", parent_dir.display()))?;
        let job_name = format!(".flip-job-{}", Uuid::new_v4().simple());
        let job_dir = parent_dir.join(job_name);
        fs::create_dir(&job_dir)
            .map_err(|e| format!("Failed to create staging folder `{}`: {e}", job_dir.display()))?;
        Ok(Self {
            parent_dir: parent_dir.to_path_buf(),
            job_dir,
            cleaned: false,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.job_dir
    }

    pub fn parent_dir(&self) -> &Path {
        &self.parent_dir
    }

    pub fn staged_path(&self, filename: &str) -> PathBuf {
        let safe_name = sanitize_filename_component(filename);
        self.job_dir.join(safe_name)
    }

    pub fn cleanup(mut self) {
        self.cleaned = true;
        let _ = delete_owned_job_dir(&self.job_dir, &self.parent_dir);
    }
}

impl Drop for StagedJob {
    fn drop(&mut self) {
        if !self.cleaned && self.job_dir.exists() {
            let _ = delete_owned_job_dir(&self.job_dir, &self.parent_dir);
            self.cleaned = true;
        }
    }
}

pub struct ConversionBatch {
    pub settings: FlipSettings,
    pub is_multi_file: bool,
    pub committed_outputs: Vec<PathBuf>,
    pub trashed_originals: Vec<(PathBuf, PathBuf)>,
    pub skipped_not_smaller: usize,
    pub skipped_conflicts: usize,
}

impl ConversionBatch {
    pub fn new(settings: FlipSettings, is_multi_file: bool) -> Self {
        Self {
            settings,
            is_multi_file,
            committed_outputs: Vec::new(),
            trashed_originals: Vec::new(),
            skipped_not_smaller: 0,
            skipped_conflicts: 0,
        }
    }

    pub fn resolve_output_dir(&self, source: &Path) -> Result<PathBuf, String> {
        resolve_output_dir_for_settings(source, &self.settings, self.is_multi_file)
    }

    pub fn stage_for_source(&self, source: &Path) -> Result<StagedJob, String> {
        let out_dir = self.resolve_output_dir(source)?;
        StagedJob::create_in(&out_dir)
    }

    pub fn commit_staged(
        &mut self,
        job: &StagedJob,
        staged_file: &Path,
        source: &Path,
        page_suffix: Option<&str>,
        target_ext: &str,
        enforce_keep_smaller: bool,
    ) -> Result<CommitOutcome, String> {
        let staged_meta = fs::symlink_metadata(staged_file)
            .map_err(|e| format!("Staged output missing `{}`: {e}", staged_file.display()))?;
        if staged_meta.file_type().is_symlink() {
            return Err("Refusing symlink inside staging output".to_string());
        }

        let source_bytes = fs::metadata(source).map(|m| m.len()).unwrap_or(0);
        let staged_bytes = staged_meta.len();

        if enforce_keep_smaller
            && self.settings.keep_only_if_smaller
            && source_bytes > 0
            && staged_bytes >= source_bytes
        {
            let _ = fs::remove_file(staged_file);
            self.skipped_not_smaller += 1;
            evidence::log(
                "output.skipped_not_smaller",
                Some(json!({ "sourceBytes": source_bytes, "stagedBytes": staged_bytes })),
            );
            return Ok(CommitOutcome {
                status: CommitStatus::SkippedNotSmaller,
                output_path: source.to_path_buf(),
                source_bytes,
                output_bytes: staged_bytes,
                trashed_original_path: None,
            });
        }

        let clean_ext = target_ext.trim().trim_start_matches('.').to_ascii_lowercase();
        let stem = sanitize_stem(source);
        let parent = job.parent_dir();
        let suffix_str = page_suffix.unwrap_or("");

        let dest = match self.settings.conflict_policy {
            ConflictPolicy::AutoNumber => {
                commit_auto_number(staged_file, parent, &stem, suffix_str, &clean_ext)?
            }
            ConflictPolicy::Skip => {
                let candidate = candidate_output_path(parent, &stem, suffix_str, &clean_ext, 1);
                if fs::symlink_metadata(&candidate).is_ok() {
                    let _ = fs::remove_file(staged_file);
                    self.skipped_conflicts += 1;
                    return Ok(CommitOutcome {
                        status: CommitStatus::SkippedConflict,
                        output_path: candidate,
                        source_bytes,
                        output_bytes: 0,
                        trashed_original_path: None,
                    });
                }
                match commit_excl(staged_file, &candidate) {
                    Ok(()) => candidate,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        let _ = fs::remove_file(staged_file);
                        self.skipped_conflicts += 1;
                        return Ok(CommitOutcome {
                            status: CommitStatus::SkippedConflict,
                            output_path: candidate,
                            source_bytes,
                            output_bytes: 0,
                            trashed_original_path: None,
                        });
                    }
                    Err(e) => return Err(format!("Failed to write `{}`: {e}", candidate.display())),
                }
            }
            ConflictPolicy::Overwrite => {
                let candidate = candidate_output_path(parent, &stem, suffix_str, &clean_ext, 1);
                // Do not clobber existing source directly if paths collide; keep staged safely first
                if same_path(source, &candidate) && self.settings.replace_original {
                    // Safe replace-in-place: move original to Trash BEFORE renaming staged file into place
                    let trashed = move_to_trash(source)?;
                    self.trashed_originals
                        .push((source.to_path_buf(), trashed.clone()));
                    commit_overwrite(staged_file, &candidate)?;
                    self.committed_outputs.push(candidate.clone());
                    return Ok(CommitOutcome {
                        status: CommitStatus::Written,
                        output_path: candidate,
                        source_bytes,
                        output_bytes: staged_bytes,
                        trashed_original_path: Some(trashed),
                    });
                }
                commit_overwrite(staged_file, &candidate)?;
                candidate
            }
        };

        self.committed_outputs.push(dest.clone());

        let mut trashed_original_path = None;
        if self.settings.replace_original
            && !same_path(source, &dest)
            && source.exists()
            && staged_bytes > 0
            && !self
                .trashed_originals
                .iter()
                .any(|(orig, _)| same_path(orig, source))
        {
            match move_to_trash(source) {
                Ok(trashed) => {
                    self.trashed_originals
                        .push((source.to_path_buf(), trashed.clone()));
                    trashed_original_path = Some(trashed);
                }
                Err(err) => {
                    evidence::log(
                        "output.trash_original_failed",
                        Some(json!({ "error": err })),
                    );
                }
            }
        }

        Ok(CommitOutcome {
            status: CommitStatus::Written,
            output_path: dest,
            source_bytes,
            output_bytes: staged_bytes,
            trashed_original_path,
        })
    }

    pub fn commit_all(
        &mut self,
        job: &StagedJob,
        staged_files: &[PathBuf],
        source: &Path,
        target_ext: &str,
        multi_page: bool,
        enforce_keep_smaller: bool,
    ) -> Result<Vec<CommitOutcome>, String> {
        let use_page_suffix = multi_page || staged_files.len() > 1;
        let mut outcomes = Vec::with_capacity(staged_files.len());
        // Check keep_only_if_smaller across whole set only for single-output conversions
        let check_smaller = enforce_keep_smaller && !use_page_suffix && staged_files.len() == 1;

        for (idx, staged) in staged_files.iter().enumerate() {
            let suffix = if use_page_suffix {
                Some(format!("-p{:03}", idx + 1))
            } else {
                None
            };
            let outcome = self.commit_staged(
                job,
                staged,
                source,
                suffix.as_deref(),
                target_ext,
                check_smaller,
            )?;
            outcomes.push(outcome);
        }
        Ok(outcomes)
    }

    pub fn restore_trashed_originals(&mut self) -> Result<usize, String> {
        let mut restored = 0;
        let pairs = std::mem::take(&mut self.trashed_originals);
        for (original, trashed) in pairs {
            if restore_from_trash(&original, &trashed).is_ok() {
                restored += 1;
            }
        }
        Ok(restored)
    }
}

pub fn resolve_output_dir_for_settings(
    source: &Path,
    settings: &FlipSettings,
    is_multi_file: bool,
) -> Result<PathBuf, String> {
    match settings.output_mode {
        OutputDirectoryMode::SameAsSource => source
            .parent()
            .map(|p| p.to_path_buf())
            .ok_or_else(|| "Source file has no parent directory".to_string()),
        OutputDirectoryMode::CustomFolder => {
            let folder = settings
                .custom_output_folder
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    loc::t(
                        "Cartella di output personalizzata non configurata.",
                        "Custom output folder is not configured.",
                    )
                    .to_string()
                })?;
            let path = PathBuf::from(folder);
            if !path.is_absolute() {
                return Err("Custom output folder must be an absolute path".to_string());
            }
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    return Err("Custom output folder cannot be a symlink".to_string());
                }
            }
            fs::create_dir_all(&path)
                .map_err(|e| format!("Cannot create custom output folder: {e}"))?;
            if !policy::is_local_filesystem(&path) {
                return Err(loc::t(
                    "La cartella di output personalizzata deve trovarsi su un volume locale.",
                    "Custom output folder must reside on a local volume.",
                )
                .to_string());
            }
            Ok(path)
        }
        OutputDirectoryMode::SubfolderOnBatch => {
            let parent = source
                .parent()
                .ok_or_else(|| "Source file has no parent directory".to_string())?;
            if is_multi_file {
                let sub_name = if settings.subfolder_name.trim().is_empty() {
                    "FLIP"
                } else {
                    settings.subfolder_name.trim()
                };
                let sub = parent.join(sub_name);
                fs::create_dir_all(&sub)
                    .map_err(|e| format!("Cannot create batch output subfolder: {e}"))?;
                Ok(sub)
            } else {
                Ok(parent.to_path_buf())
            }
        }
    }
}

pub fn sanitize_stem(source: &Path) -> String {
    let raw = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("converted");
    sanitize_filename_component(raw)
}

pub fn sanitize_filename_component(raw: &str) -> String {
    let mut clean: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    clean = clean.trim().trim_start_matches('.').to_string();
    if clean.is_empty() || clean == "." || clean == ".." {
        clean = "converted".to_string();
    }
    clean
}

pub fn candidate_output_path(
    parent: &Path,
    stem: &str,
    suffix: &str,
    ext: &str,
    attempt: u32,
) -> PathBuf {
    let filename = if attempt <= 1 {
        if ext.is_empty() {
            format!("{stem}{suffix}")
        } else {
            format!("{stem}{suffix}.{ext}")
        }
    } else if ext.is_empty() {
        format!("{stem}{suffix} ({attempt})")
    } else {
        format!("{stem}{suffix} ({attempt}).{ext}")
    };
    parent.join(filename)
}

#[cfg(target_os = "macos")]
fn rename_excl(src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    const RENAME_EXCL: libc::c_uint = 0x0000_0004;
    extern "C" {
        fn renamex_np(
            from: *const libc::c_char,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let dst_c = CString::new(dst.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let rc = unsafe { renamex_np(src_c.as_ptr(), dst_c.as_ptr(), RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn commit_excl(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        match rename_excl(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(libc::ENOTSUP) => {}
            Err(e) => return Err(e),
        }
    }
    if fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Destination exists"));
    }
    match fs::hard_link(src, dst) {
        Ok(()) => {
            let _ = fs::remove_file(src);
            Ok(())
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOTSUP) || e.raw_os_error() == Some(libc::EXDEV) => {
            let mut out_f = fs::OpenOptions::new().create_new(true).write(true).open(dst)?;
            let mut in_f = fs::File::open(src)?;
            io::copy(&mut in_f, &mut out_f)?;
            out_f.sync_all()?;
            let _ = fs::remove_file(src);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn commit_auto_number(
    staged: &Path,
    parent: &Path,
    stem: &str,
    suffix: &str,
    ext: &str,
) -> Result<PathBuf, String> {
    for attempt in 1..=MAX_COLLISION_ATTEMPTS {
        let dest = candidate_output_path(parent, stem, suffix, ext, attempt);
        match commit_excl(staged, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to commit `{}`: {e}", dest.display())),
        }
    }
    Err("Too many filename collisions when choosing an output path".to_string())
}

fn commit_overwrite(staged: &Path, dst: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to overwrite a symbolic link".to_string());
        }
    }
    match fs::rename(staged, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            fs::copy(staged, dst).map_err(|ce| format!("Copy failed: {ce}"))?;
            let _ = fs::remove_file(staged);
            Ok(())
        }
        Err(e) => Err(format!("Failed to overwrite `{}`: {e}", dst.display())),
    }
}

pub fn move_to_trash(path: &Path) -> Result<PathBuf, String> {
    // Prefer macOS NSFileManager.trashItem via flip-macos-bridge when compiled,
    // and fall back to moving into ~/.Trash safely if running inside isolated unit tests.
    if let Ok(trashed) = crate::engines::bridge::finder_trash_single(path) {
        return Ok(trashed);
    }
    let home = dirs::home_dir().ok_or_else(|| "Home directory unavailable".to_string())?;
    let trash_dir = home.join(".Trash");
    if !trash_dir.is_dir() {
        return Err("macOS Trash folder unavailable".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("trashed-file");
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    for attempt in 1..=1000 {
        let target = if attempt == 1 {
            trash_dir.join(file_name)
        } else if ext.is_empty() {
            trash_dir.join(format!("{stem} {attempt}"))
        } else {
            trash_dir.join(format!("{stem} {attempt}.{ext}"))
        };
        if !target.exists() && fs::rename(path, &target).is_ok() {
            return Ok(target);
        }
    }
    Err(format!("Unable to move `{}` to Trash", path.display()))
}

pub fn restore_from_trash(original: &Path, trashed: &Path) -> Result<(), String> {
    if let Ok(()) = crate::engines::bridge::finder_restore_trash(original, trashed) {
        return Ok(());
    }
    if !trashed.exists() {
        return Err(format!("Trashed item missing: {}", trashed.display()));
    }
    if original.exists() {
        return Err(format!(
            "Destination already exists for restore: {}",
            original.display()
        ));
    }
    fs::rename(trashed, original).map_err(|e| format!("Restore failed: {e}"))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

fn delete_owned_job_dir(job_dir: &Path, expected_parent: &Path) -> io::Result<()> {
    let name = job_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid staging name"))?;
    let uuid_part = name
        .strip_prefix(".flip-job-")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unowned dir"))?;
    if uuid_part.len() != 32 || !uuid_part.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid job id"));
    }
    let parent = job_dir
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent"))?;
    if !same_path(parent, expected_parent) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "parent mismatch"));
    }
    clean_recursive(job_dir)
}

fn clean_recursive(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "symlink refused"));
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_mode(0o755);
        fs::set_permissions(dir, perms)?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let emeta = fs::symlink_metadata(&path)?;
        if emeta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "symlink refused"));
        }
        if emeta.is_dir() {
            clean_recursive(&path)?;
        } else {
            let mut fperms = emeta.permissions();
            if fperms.readonly() {
                fperms.set_mode(0o644);
                fs::set_permissions(&path, fperms)?;
            }
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn autonumber_skip_overwrite_and_keep_smaller_policies() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("photo.png");
        fs::write(&source, vec![1u8; 500]).unwrap();
        let existing = dir.path().join("photo.webp");
        fs::write(&existing, b"already-here").unwrap();

        // 1. AutoNumber produces photo (2).webp without touching photo.webp
        let mut batch_auto = ConversionBatch::new(FlipSettings::default(), false);
        let job1 = batch_auto.stage_for_source(&source).unwrap();
        let s1 = job1.staged_path("out.webp");
        fs::write(&s1, b"small").unwrap();
        let out1 = batch_auto
            .commit_staged(&job1, &s1, &source, None, "webp", true)
            .unwrap();
        assert_eq!(out1.status, CommitStatus::Written);
        assert!(out1.output_path.ends_with("photo (2).webp"));
        assert_eq!(fs::read(&existing).unwrap(), b"already-here");

        // 2. Skip policy skips when photo.webp exists
        let s_skip = FlipSettings {
            conflict_policy: ConflictPolicy::Skip,
            ..Default::default()
        };
        let mut batch_skip = ConversionBatch::new(s_skip, false);
        let job2 = batch_skip.stage_for_source(&source).unwrap();
        let s2 = job2.staged_path("out.webp");
        fs::write(&s2, b"small").unwrap();
        let out2 = batch_skip
            .commit_staged(&job2, &s2, &source, None, "webp", true)
            .unwrap();
        assert_eq!(out2.status, CommitStatus::SkippedConflict);

        // 3. KeepOnlyIfSmaller discards output >= source_bytes
        let s_small = FlipSettings {
            keep_only_if_smaller: true,
            conflict_policy: ConflictPolicy::Overwrite,
            ..Default::default()
        };
        let mut batch_small = ConversionBatch::new(s_small, false);
        let job3 = batch_small.stage_for_source(&source).unwrap();
        let s3 = job3.staged_path("out.webp");
        fs::write(&s3, vec![2u8; 700]).unwrap();
        let out3 = batch_small
            .commit_staged(&job3, &s3, &source, None, "webp", true)
            .unwrap();
        assert_eq!(out3.status, CommitStatus::SkippedNotSmaller);
    }

    #[test]
    fn subfolder_on_batch_creates_target_directory() {
        let dir = tempdir().unwrap();
        let source = dir.path().join("doc.txt");
        fs::write(&source, b"hello").unwrap();
        let settings = FlipSettings {
            output_mode: OutputDirectoryMode::SubfolderOnBatch,
            subfolder_name: "Converted".into(),
            ..Default::default()
        };
        let mut batch = ConversionBatch::new(settings, true);
        let job = batch.stage_for_source(&source).unwrap();
        let staged = job.staged_path("doc.md");
        fs::write(&staged, b"# hello").unwrap();
        let out = batch
            .commit_staged(&job, &staged, &source, None, "md", false)
            .unwrap();
        assert_eq!(out.output_path, dir.path().join("Converted").join("doc.md"));
    }
}
