use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::policy::{
    safe_archive_entry_path, MAX_CONTAINER_ENTRIES, MAX_CONTAINER_EXPANDED_BYTES,
};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tar::{Archive as TarArchive, Builder as TarBuilder, EntryType};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub struct ArchiveEngine;

const INPUTS: &[&str] = &["zip", "tar", "gz", "tgz", "cbz", "7z", "rar"];
const OUTPUTS: &[&str] = &["zip", "tar", "gz", "tgz", "cbz", "7z"];

impl ConversionEngine for ArchiveEngine {
    fn name(&self) -> &'static str {
        "ArchiveEngine"
    }

    fn priority(&self) -> i32 {
        15
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        OUTPUTS
    }

    fn is_available(&self, _settings: &FlipSettings) -> bool {
        true
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, _settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        from != to && INPUTS.contains(&from.as_str()) && OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let from = effective_archive_ext(req.source_path, &req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);

        let unpack_dir = req
            .staged_dir
            .join(format!(".unpack-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&unpack_dir)?;

        let res = (|| -> Result<(), EngineError> {
            extract_archive_safely(req.source_path, &from, &unpack_dir)?;
            if to == "cbz" {
                validate_comic_pages(&unpack_dir)?;
            }
            compress_directory(&unpack_dir, req.staged_output, &to, req.settings.archive_compression_level)?;
            Ok(())
        })();

        let _ = fs::remove_dir_all(&unpack_dir);
        res?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

fn effective_archive_ext(path: &Path, ext: &str) -> String {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".tar.gz") {
        return "tgz".to_string();
    }
    if lower.ends_with(".tar.bz2") {
        return "tbz2".to_string();
    }
    if lower.ends_with(".tar.xz") {
        return "txz".to_string();
    }
    FormatRegistry::canonical_extension(ext)
}

fn extract_archive_safely(src: &Path, from_ext: &str, dest_dir: &Path) -> Result<(), EngineError> {
    match from_ext {
        "zip" | "cbz" => extract_zip(src, dest_dir),
        "tar" => {
            let f = File::open(src)?;
            extract_tar_stream(f, dest_dir)
        }
        "tgz" => {
            let f = File::open(src)?;
            extract_tar_stream(GzDecoder::new(f), dest_dir)
        }
        "gz" => {
            // Test if gzip contains a tar stream first; otherwise extract as single file
            let f = File::open(src)?;
            if is_tar_inside_gzip(src) {
                extract_tar_stream(GzDecoder::new(f), dest_dir)
            } else {
                let mut dec = GzDecoder::new(f);
                let out_name = src
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("extracted.bin");
                let out_path = safe_archive_entry_path(dest_dir, out_name)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_f = File::create(&out_path)?;
                copy_bounded(&mut dec, &mut out_f, MAX_CONTAINER_EXPANDED_BYTES)?;
                Ok(())
            }
        }
        "7z" | "rar" | "tbz2" | "txz" => extract_via_bsdtar_pax_stream(src, dest_dir),
        _ => extract_via_bsdtar_pax_stream(src, dest_dir),
    }
}

fn is_tar_inside_gzip(src: &Path) -> bool {
    let Ok(f) = File::open(src) else {
        return false;
    };
    let mut dec = GzDecoder::new(f);
    let mut header = [0u8; 512];
    if dec.read_exact(&mut header).is_err() {
        return false;
    }
    &header[257..262] == b"ustar"
}

fn extract_zip(src: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    let f = File::open(src)?;
    let mut archive = ZipArchive::new(f)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid ZIP archive: {e}")))?;
    if archive.len() > MAX_CONTAINER_ENTRIES {
        return Err(EngineError::ConversionFailed(format!(
            "Archive exceeds {MAX_CONTAINER_ENTRIES} entry limit"
        )));
    }
    let mut total_bytes = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        if entry.is_symlink() {
            return Err(EngineError::ConversionFailed(format!(
                "Refusing symlink inside archive: {}",
                entry.name()
            )));
        }
        let target = safe_archive_entry_path(dest_dir, entry.name().trim_end_matches('/'))
            .or_else(|e| {
                if entry.is_dir() && entry.name().trim_matches('/').is_empty() {
                    Ok(dest_dir.to_path_buf())
                } else {
                    Err(EngineError::ConversionFailed(e.to_string()))
                }
            })?;
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)?;
        let written = copy_bounded(
            &mut entry,
            &mut out,
            MAX_CONTAINER_EXPANDED_BYTES.saturating_sub(total_bytes),
        )?;
        total_bytes = total_bytes.saturating_add(written);
    }
    Ok(())
}

fn extract_tar_stream<R: Read>(reader: R, dest_dir: &Path) -> Result<(), EngineError> {
    let mut tar = TarArchive::new(reader);
    let mut entry_count = 0usize;
    let mut total_bytes = 0u64;

    let entries = tar
        .entries()
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid TAR archive: {e}")))?;

    for item in entries {
        entry_count += 1;
        if entry_count > MAX_CONTAINER_ENTRIES {
            return Err(EngineError::ConversionFailed(format!(
                "Archive exceeds {MAX_CONTAINER_ENTRIES} entry limit"
            )));
        }
        let mut entry = item.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        let kind = entry.header().entry_type();
        let name = entry
            .path()
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?
            .to_string_lossy()
            .into_owned();

        match kind {
            EntryType::XGlobalHeader | EntryType::XHeader | EntryType::GNULongName | EntryType::GNULongLink => {
                continue;
            }
            EntryType::Directory => {
                let clean_name = name.trim_matches('/');
                if !clean_name.is_empty() && clean_name != "." {
                    let target = safe_archive_entry_path(dest_dir, clean_name)
                        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                    fs::create_dir_all(target)?;
                }
            }
            EntryType::Regular | EntryType::Continuous => {
                let target = safe_archive_entry_path(dest_dir, &name)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&target)?;
                let written = copy_bounded(
                    &mut entry,
                    &mut out,
                    MAX_CONTAINER_EXPANDED_BYTES.saturating_sub(total_bytes),
                )?;
                total_bytes = total_bytes.saturating_add(written);
            }
            _ => {
                return Err(EngineError::ConversionFailed(format!(
                    "Unsupported archive entry type ({kind:?}) for `{name}`"
                )));
            }
        }
    }
    Ok(())
}

/// Uses macOS system bsdtar (`/usr/bin/tar`) to stream arbitrary archive formats (`7z`, `rar`, `bz2`, `xz`)
/// as PAX TAR to stdout, validating every entry in Rust before creating any file on disk.
fn extract_via_bsdtar_pax_stream(src: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    let tar_bin = Path::new("/usr/bin/tar");
    if !tar_bin.is_file() {
        return Err(EngineError::MissingTool(
            "macOS /usr/bin/tar not available".to_string(),
        ));
    }
    let arg_src = format!("@{}", src.display());
    let mut child = Command::new(tar_bin)
        .args(["-cf", "-", "--format", "pax", &arg_src])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::ConversionFailed("Missing tar stdout".into()))?;
    let extract_res = extract_tar_stream(stdout, dest_dir);
    let output = child.wait_with_output()?;
    extract_res?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::ConversionFailed(format!(
            "Failed to read archive: {}",
            err.trim()
        )));
    }
    Ok(())
}

fn copy_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    remaining_limit: u64,
) -> Result<u64, EngineError> {
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > remaining_limit {
            return Err(EngineError::ConversionFailed(
                "Archive decompressed content exceeds 256 MiB security limit".to_string(),
            ));
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(total)
}

fn collect_relative_files(root: &Path) -> Result<Vec<(PathBuf, String)>, EngineError> {
    let mut out = Vec::new();
    fn walk(base: &Path, cur: &Path, out: &mut Vec<(PathBuf, String)>) -> io::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(cur)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let meta = fs::symlink_metadata(&p)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(base, &p, out)?;
            } else if meta.is_file() {
                let rel = p
                    .strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((p, rel));
            }
        }
        Ok(())
    }
    walk(root, root, &mut out)?;
    Ok(out)
}

fn compress_directory(
    root: &Path,
    output: &Path,
    target_ext: &str,
    level: u8,
) -> Result<(), EngineError> {
    let files = collect_relative_files(root)?;
    let comp_level = Compression::new((level.min(9)) as u32);

    match target_ext {
        "zip" | "cbz" => {
            let file = File::create(output)?;
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (abs, rel) in files {
                zip.start_file(&rel, opts)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                let mut src_f = File::open(&abs)?;
                io::copy(&mut src_f, &mut zip)?;
            }
            zip.finish()
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            Ok(())
        }
        "tar" => {
            let file = File::create(output)?;
            let mut tar = TarBuilder::new(file);
            for (abs, rel) in files {
                tar.append_path_with_name(&abs, &rel)?;
            }
            tar.finish()?;
            Ok(())
        }
        "tgz" => {
            let file = File::create(output)?;
            let gz = GzEncoder::new(file, comp_level);
            let mut tar = TarBuilder::new(gz);
            for (abs, rel) in files {
                tar.append_path_with_name(&abs, &rel)?;
            }
            let gz = tar.into_inner()?;
            gz.finish()?;
            Ok(())
        }
        "gz" => {
            let file = File::create(output)?;
            let mut gz = GzEncoder::new(file, comp_level);
            if files.len() == 1 {
                let mut src_f = File::open(&files[0].0)?;
                io::copy(&mut src_f, &mut gz)?;
                gz.finish()?;
            } else {
                let mut tar = TarBuilder::new(gz);
                for (abs, rel) in files {
                    tar.append_path_with_name(&abs, &rel)?;
                }
                let gz = tar.into_inner()?;
                gz.finish()?;
            }
            Ok(())
        }
        "7z" => {
            let tar_bin = Path::new("/usr/bin/tar");
            if !tar_bin.is_file() {
                return Err(EngineError::MissingTool(
                    "macOS /usr/bin/tar required for 7z compression".to_string(),
                ));
            }
            let out = Command::new(tar_bin)
                .args([
                    "--format",
                    "7zip",
                    "-cf",
                    &output.to_string_lossy(),
                    "-C",
                    &root.to_string_lossy(),
                    ".",
                ])
                .stdin(Stdio::null())
                .output()?;
            if !out.status.success() {
                return Err(EngineError::ConversionFailed(format!(
                    "7z compression failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            Ok(())
        }
        _ => Err(EngineError::Unsupported(format!(
            "Unsupported archive output format: .{target_ext}"
        ))),
    }
}

pub fn create_zip_from_files(files: &[PathBuf], output_zip: &Path) -> Result<(), EngineError> {
    let file = File::create(output_zip)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut used_names = std::collections::HashSet::new();

    for path in files {
        let base_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file.bin")
            .to_string();
        let mut entry_name = base_name.clone();
        let mut idx = 2;
        while !used_names.insert(entry_name.clone()) {
            let stem = Path::new(&base_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("file");
            let ext = Path::new(&base_name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            entry_name = if ext.is_empty() {
                format!("{stem} ({idx})")
            } else {
                format!("{stem} ({idx}).{ext}")
            };
            idx += 1;
        }
        zip.start_file(&entry_name, opts)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        let mut src_f = File::open(path)?;
        io::copy(&mut src_f, &mut zip)?;
    }

    zip.finish()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(())
}

fn validate_comic_pages(root: &Path) -> Result<(), EngineError> {
    let files = collect_relative_files(root)?;
    if files.is_empty() {
        return Err(EngineError::ConversionFailed(
            "Archive contains no image pages for CBZ".to_string(),
        ));
    }
    for (abs, rel) in files {
        let reader = image::ImageReader::open(&abs)
            .map_err(|e| EngineError::ConversionFailed(format!("CBZ entry `{rel}` invalid: {e}")))?
            .with_guessed_format()
            .map_err(|e| EngineError::ConversionFailed(format!("CBZ entry `{rel}` invalid: {e}")))?;
        let dims = reader.into_dimensions().map_err(|_| {
            EngineError::ConversionFailed(format!(
                "CBZ requires image-only entries; non-image found: `{rel}`"
            ))
        })?;
        if (dims.0 as u64) * (dims.1 as u64) > 64_000_000 {
            return Err(EngineError::ConversionFailed(format!(
                "CBZ page `{rel}` exceeds 64 MP safety limit"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn converts_zip_to_tar_tgz_and_blocks_zip_slip() {
        let dir = tempdir().unwrap();
        let src_zip = dir.path().join("sample.zip");
        {
            let f = File::create(&src_zip).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            z.start_file("hello.txt", opts).unwrap();
            z.write_all(b"flip-archive-ok").unwrap();
            z.finish().unwrap();
        }

        let engine = ArchiveEngine;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let settings = FlipSettings::default();

        for target in ["tar", "tgz"] {
            let out = dir.path().join(format!("sample.{target}"));
            engine
                .convert(&ConversionRequest {
                    source_path: &src_zip,
                    source_ext: "zip".into(),
                    target_ext: target.into(),
                    staged_output: &out,
                    staged_dir: dir.path(),
                    settings: &settings,
                    cancel: &cancel,
                    is_intermediate_hop: false,
                })
                .unwrap();
            assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 0);
        }

        // Zip-Slip rejection
        let evil_zip = dir.path().join("evil.zip");
        {
            let f = File::create(&evil_zip).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            z.start_file("../escape.txt", opts).unwrap();
            z.write_all(b"evil").unwrap();
            z.finish().unwrap();
        }
        let unpack = dir.path().join("unpack");
        fs::create_dir(&unpack).unwrap();
        assert!(extract_archive_safely(&evil_zip, "zip", &unpack).is_err());
    }
}
