use crate::core::evidence;
use crate::core::format_registry::FormatRegistry;
use crate::core::loc;
use serde_json::json;
use std::collections::HashSet;
use std::ffi::CStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;
use zip::ZipArchive;

pub const MAX_BATCH_FILES: usize = 128;
pub const MAX_REGULAR_FILE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_MEDIA_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_CONTAINER_ENTRIES: usize = 4096;
pub const MAX_CONTAINER_EXPANDED_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;
pub const MAX_PDF_PAGES: usize = 200;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PolicyError {
    #[error("Batch must contain between 1 and 128 files")]
    InvalidBatchCount,
    #[error("Path is invalid or unsafe: {0}")]
    InvalidPath(String),
    #[error("File not found: {0}")]
    MissingFile(String),
    #[error("Symbolic links and Finder aliases are not supported: {0}")]
    SymlinkRefused(String),
    #[error("Cloud file is not downloaded locally (.icloud): {0}")]
    CloudFileNotDownloaded(String),
    #[error("Network or non-local volume is disabled by policy: {0}")]
    NetworkVolumeRefused(String),
    #[error("Folders are not supported here: {0}")]
    DirectoryNotAllowed(String),
    #[error("File exceeds size policy limit: {0}")]
    FileTooLarge(String),
    #[error("Archive/container has too many entries (limit: {MAX_CONTAINER_ENTRIES})")]
    ContainerTooManyEntries,
    #[error("Archive/container uncompressed payload exceeds 256 MiB limit")]
    ContainerBombDetected,
    #[error("Archive/container is malformed or unreadable: {0}")]
    InvalidContainer(String),
    #[error("Unsafe archive entry path rejected: {0}")]
    UnsafeArchivePath(String),
}

pub fn ext_lower(path: &Path) -> String {
    FormatRegistry::canonical_extension(
        &path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase(),
    )
}

pub fn is_media_ext(ext: &str) -> bool {
    matches!(
        ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str(),
        "mp4"
            | "mov"
            | "m4v"
            | "mkv"
            | "webm"
            | "avi"
            | "flv"
            | "wmv"
            | "mpg"
            | "mpeg"
            | "ts"
            | "m2ts"
            | "3gp"
            | "ogv"
            | "vob"
            | "mts"
            | "wav"
            | "mp3"
            | "m4a"
            | "aac"
            | "flac"
            | "ogg"
            | "opus"
            | "wma"
            | "aiff"
            | "aif"
            | "caf"
            | "alac"
    )
}

#[cfg(target_os = "macos")]
pub fn is_local_filesystem(path: &Path) -> bool {
    let Ok(cstr) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statfs(cstr.as_ptr(), &mut stat) };
    if rc != 0 {
        return false;
    }
    if (stat.f_flags & libc::MNT_LOCAL as u32) != 0 {
        return true;
    }
    let fstype = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .to_ascii_lowercase();
    matches!(fstype.as_str(), "apfs" | "hfs" | "tmpfs" | "devfs")
}

#[cfg(not(target_os = "macos"))]
pub fn is_local_filesystem(_path: &Path) -> bool {
    true
}

#[cfg(target_os = "macos")]
pub fn is_finder_alias(path: &Path) -> bool {
    let Ok(cstr) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut buf = [0u8; 32];
    let rc = unsafe {
        libc::getxattr(
            cstr.as_ptr(),
            c"com.apple.FinderInfo".as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    // FinderInfo bytes 8..10 are big-endian Finder flags; bit 0x8000 (buf[8] & 0x80) is kIsAlias.
    rc >= 9 && (buf[8] & 0x80) != 0
}

#[cfg(not(target_os = "macos"))]
pub fn is_finder_alias(_path: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn is_dataless_icloud(path: &Path, meta: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    if (meta.st_flags() & SF_DATALESS) != 0 {
        return true;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.starts_with('.') && name.ends_with(".icloud") {
            return true;
        }
    }
    false
}

#[cfg(not(target_os = "macos"))]
pub fn is_dataless_icloud(_path: &Path, _meta: &fs::Metadata) -> bool {
    false
}

pub fn validate_input_files<P: AsRef<Path>>(paths: &[P]) -> Result<Vec<PathBuf>, PolicyError> {
    if paths.is_empty() || paths.len() > MAX_BATCH_FILES {
        return Err(PolicyError::InvalidBatchCount);
    }

    let mut seen = HashSet::new();
    let mut validated = Vec::with_capacity(paths.len());

    for raw in paths {
        let p = raw.as_ref();
        if !p.is_absolute() || p.to_string_lossy().contains('\0') {
            return Err(PolicyError::InvalidPath(p.display().to_string()));
        }
        let meta =
            fs::symlink_metadata(p).map_err(|_| PolicyError::MissingFile(p.display().to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(PolicyError::SymlinkRefused(p.display().to_string()));
        }
        let ext = ext_lower(p);
        let is_iwork_package = matches!(ext.as_str(), "pages" | "numbers" | "key");
        if meta.is_dir() {
            if !is_iwork_package {
                return Err(PolicyError::DirectoryNotAllowed(p.display().to_string()));
            }
        } else if !meta.is_file() {
            return Err(PolicyError::InvalidPath(p.display().to_string()));
        }
        if is_finder_alias(p) {
            return Err(PolicyError::SymlinkRefused(p.display().to_string()));
        }
        if is_dataless_icloud(p, &meta) {
            return Err(PolicyError::CloudFileNotDownloaded(p.display().to_string()));
        }
        if !is_local_filesystem(p) {
            return Err(PolicyError::NetworkVolumeRefused(p.display().to_string()));
        }

        let max_bytes = if is_media_ext(&ext) {
            MAX_MEDIA_FILE_BYTES
        } else {
            MAX_REGULAR_FILE_BYTES
        };
        if !meta.is_dir() && meta.len() > max_bytes {
            return Err(PolicyError::FileTooLarge(p.display().to_string()));
        }

        let dedup_key = match (p.parent().and_then(|d| fs::canonicalize(d).ok()), p.file_name()) {
            (Some(canon_dir), Some(fname)) => canon_dir.join(fname),
            _ => p.to_path_buf(),
        };
        if seen.insert(dedup_key) {
            validated.push(p.to_path_buf());
        }
    }

    Ok(validated)
}

pub fn validate_container_header(path: &Path) -> Result<(), PolicyError> {
    let ext = ext_lower(path);
    if !matches!(
        ext.as_str(),
        "zip" | "docx" | "epub" | "odt" | "xlsx" | "xlsm" | "xltx" | "ods" | "pptx" | "cbz" | "3mf"
    ) {
        return Ok(());
    }
    let file = File::open(path).map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;

    if archive.len() > MAX_CONTAINER_ENTRIES {
        return Err(PolicyError::ContainerTooManyEntries);
    }

    let mut declared_total: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;
        let declared = entry.size();
        declared_total = declared_total
            .checked_add(declared)
            .ok_or(PolicyError::ContainerBombDetected)?;
        if declared_total > MAX_CONTAINER_EXPANDED_BYTES {
            return Err(PolicyError::ContainerBombDetected);
        }
    }
    Ok(())
}

pub fn validate_container(path: &Path) -> Result<(), PolicyError> {
    let ext = ext_lower(path);
    if !matches!(
        ext.as_str(),
        "zip" | "docx" | "epub" | "odt" | "xlsx" | "xlsm" | "xltx" | "ods" | "pptx" | "cbz" | "3mf"
    ) {
        return Ok(());
    }
    let file = File::open(path).map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;

    if archive.len() > MAX_CONTAINER_ENTRIES {
        return Err(PolicyError::ContainerTooManyEntries);
    }

    let mut declared_total: u64 = 0;
    let mut actual_total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;
        let declared = entry.size();
        declared_total = declared_total
            .checked_add(declared)
            .ok_or(PolicyError::ContainerBombDetected)?;
        if declared_total > MAX_CONTAINER_EXPANDED_BYTES {
            return Err(PolicyError::ContainerBombDetected);
        }
        let mut buf = [0u8; 65536];
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|e| PolicyError::InvalidContainer(e.to_string()))?;
            if n == 0 {
                break;
            }
            actual_total = actual_total
                .checked_add(n as u64)
                .ok_or(PolicyError::ContainerBombDetected)?;
            if actual_total > MAX_CONTAINER_EXPANDED_BYTES {
                return Err(PolicyError::ContainerBombDetected);
            }
        }
    }
    Ok(())
}

/// Zip-Slip / path traversal guard for archive extraction & inspection.
pub fn safe_archive_entry_path(dest_root: &Path, entry_name: &str) -> Result<PathBuf, PolicyError> {
    if entry_name.is_empty() || entry_name.contains('\0') {
        return Err(PolicyError::UnsafeArchivePath(entry_name.to_string()));
    }
    let normalized = entry_name.replace('\\', "/");
    let rel = Path::new(&normalized);
    if rel.is_absolute() {
        return Err(PolicyError::UnsafeArchivePath(entry_name.to_string()));
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains(':') && clean.as_os_str().is_empty() {
                    return Err(PolicyError::UnsafeArchivePath(entry_name.to_string()));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PolicyError::UnsafeArchivePath(entry_name.to_string()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(PolicyError::UnsafeArchivePath(entry_name.to_string()));
    }
    Ok(dest_root.join(clean))
}

/// Strip dangerous active script / external fetch / XXE constructs from SVG or HTML before headless render.
pub fn sanitize_markup_for_offline_render(raw: &str) -> String {
    let mut cleaned = raw.to_string();
    // Remove XML DOCTYPE / ENTITY declarations (XXE prevention)
    let doctype_re = regex::Regex::new(r"(?is)<!DOCTYPE\b[^>]*(\[[^\]]*\])?\s*>").unwrap();
    cleaned = doctype_re.replace_all(&cleaned, "").into_owned();
    // Strip <script> blocks and event handlers
    let script_re = regex::Regex::new(r"(?is)<script\b[^>]*>.*?</script>").unwrap();
    cleaned = script_re.replace_all(&cleaned, "").into_owned();
    let foreign_re = regex::Regex::new(r"(?is)<foreignObject\b[^>]*>.*?</foreignObject>").unwrap();
    cleaned = foreign_re.replace_all(&cleaned, "").into_owned();
    let on_attr_re = regex::Regex::new(r#"(?is)\son[a-z]+\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)"#).unwrap();
    cleaned = on_attr_re.replace_all(&cleaned, "").into_owned();
    // Block file://, http://, https:// external references inside href/src/xlink:href
    let remote_ref_re =
        regex::Regex::new(r#"(?is)((?:xlink:)?(?:href|src)\s*=\s*["'])\s*(?:https?|file|ftp|javascript):[^"']*(["'])"#)
            .unwrap();
    cleaned = remote_ref_re.replace_all(&cleaned, "${1}#blocked${2}").into_owned();
    cleaned
}

pub fn localized_policy_error(err: &PolicyError) -> String {
    match err {
        PolicyError::InvalidBatchCount => loc::t(
            "Seleziona tra 1 e 128 file per la conversione.",
            "Select between 1 and 128 files to convert.",
        )
        .to_string(),
        PolicyError::SymlinkRefused(p) => format!(
            "{}: {p}",
            loc::t(
                "Collegamenti simbolici e Alias di Finder non supportati",
                "Symbolic links and Finder aliases are not supported"
            )
        ),
        PolicyError::CloudFileNotDownloaded(p) => format!(
            "{}: {p}",
            loc::t(
                "File iCloud non ancora scaricato in locale",
                "iCloud file is not downloaded locally yet"
            )
        ),
        PolicyError::NetworkVolumeRefused(p) => format!(
            "{}: {p}",
            loc::t(
                "I volumi di rete non locali sono bloccati dalle policy di sicurezza",
                "Non-local network volumes are refused by security policy"
            )
        ),
        PolicyError::DirectoryNotAllowed(p) => format!(
            "{}: {p}",
            loc::t(
                "Le cartelle non sono convertibili direttamente qui",
                "Folders cannot be converted directly here"
            )
        ),
        PolicyError::ContainerBombDetected | PolicyError::ContainerTooManyEntries => loc::t(
            "Archivio o documento compresso troppo grande o non sicuro (oltre i limiti di espansione).",
            "Archive or compressed container exceeds safe entry count or expansion limits.",
        )
        .to_string(),
        other => other.to_string(),
    }
}

pub fn log_policy_rejection(action: &str, err: &PolicyError) {
    evidence::log(
        "policy.rejected",
        Some(json!({ "action": action, "error": err.to_string() })),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    #[test]
    fn validates_batch_limits_symlinks_aliases_and_icloud() {
        let empty: Vec<&str> = Vec::new();
        assert_eq!(validate_input_files(&empty), Err(PolicyError::InvalidBatchCount));

        let too_many: Vec<PathBuf> = (0..129)
            .map(|i| PathBuf::from(format!("/tmp/file_{i}.txt")))
            .collect();
        assert_eq!(
            validate_input_files(&too_many),
            Err(PolicyError::InvalidBatchCount)
        );

        let dir = tempdir().unwrap();
        let regular = dir.path().join("normal.txt");
        fs::write(&regular, b"hello").unwrap();

        let link = dir.path().join("alias.txt");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert!(matches!(
            validate_input_files(&[&link]),
            Err(PolicyError::SymlinkRefused(_))
        ));

        let icloud_stub = dir.path().join(".report.pdf.icloud");
        fs::write(&icloud_stub, b"stub").unwrap();
        assert!(matches!(
            validate_input_files(&[&icloud_stub]),
            Err(PolicyError::CloudFileNotDownloaded(_))
        ));

        let dot_path = dir.path().join(".").join("normal.txt");
        let deduped = validate_input_files(&[regular.clone(), dot_path]).unwrap();
        assert_eq!(deduped, vec![regular]);
    }

    #[test]
    fn rejects_container_bomb_and_zip_slip() {
        let dir = tempdir().unwrap();
        let bomb_path = dir.path().join("bomb.docx");
        {
            let file = File::create(&bomb_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("word/document.xml", opts).unwrap();
            let zeros = vec![0u8; 1024 * 1024];
            for _ in 0..257 {
                zip.write_all(&zeros).unwrap();
            }
            zip.finish().unwrap();
        }
        assert_eq!(validate_container(&bomb_path), Err(PolicyError::ContainerBombDetected));

        assert!(safe_archive_entry_path(dir.path(), "../evil").is_err());
        assert!(safe_archive_entry_path(dir.path(), "/etc/passwd").is_err());
        assert!(safe_archive_entry_path(dir.path(), "..\\evil").is_err());
        assert_eq!(
            safe_archive_entry_path(dir.path(), "sub/file.txt").unwrap(),
            dir.path().join("sub").join("file.txt")
        );
    }

    #[test]
    fn sanitizes_svg_xxe_scripts_and_lfi() {
        let svg = r#"<!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg onload="alert(1)"><script>steal()</script><image href="file:///etc/shadow"/></svg>"#;
        let sanitized = sanitize_markup_for_offline_render(svg);
        assert!(!sanitized.contains("<!DOCTYPE"));
        assert!(!sanitized.contains("<script"));
        assert!(!sanitized.contains("onload"));
        assert!(!sanitized.contains("file:///etc/shadow"));
    }

    #[test]
    fn validates_container_header_without_decompressing_entries() {
        let dir = tempdir().unwrap();

        // Valid compressed zip succeeds quickly
        let ok_zip = dir.path().join("valid.zip");
        {
            let file = File::create(&ok_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("hello.txt", opts).unwrap();
            zip.write_all(b"hello world").unwrap();
            zip.finish().unwrap();
        }
        assert_eq!(validate_container_header(&ok_zip), Ok(()));

        // Corrupt zip fails cleanly
        let bad_zip = dir.path().join("corrupt.docx");
        fs::write(&bad_zip, b"not a real zip archive").unwrap();
        assert!(matches!(
            validate_container_header(&bad_zip),
            Err(PolicyError::InvalidContainer(_))
        ));

        // Bomb zip declared > 256 MiB rejected cleanly by header check too
        let bomb_zip = dir.path().join("bomb_hdr.zip");
        {
            let file = File::create(&bomb_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("big.bin", opts).unwrap();
            let zeros = vec![0u8; 1024 * 1024];
            for _ in 0..257 {
                zip.write_all(&zeros).unwrap();
            }
            zip.finish().unwrap();
        }
        assert_eq!(
            validate_container_header(&bomb_zip),
            Err(PolicyError::ContainerBombDetected)
        );
    }
}
