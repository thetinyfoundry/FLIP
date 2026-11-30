use crate::engines::bridge::{self, BridgeError};
use crate::routing::traits::EngineError;
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfaSignals {
    pub part: Option<u8>,
    pub conformance: Option<char>,
    pub has_output_intent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfInspection {
    pub pages: u32,
    pub characters: u64,
    pub locked: bool,
    pub signals: PdfaSignals,
}

#[derive(Debug, Clone, Copy)]
pub struct PdfaTools<'a> {
    pub ghostscript: &'a Path,
    pub bridge: &'a Path,
}

pub const MIN_TEXT_KEPT_PERCENT: u64 = 50;
pub const TEXT_CHECK_MIN_CHARACTERS: u64 = 200;

const PREFIX_TEMPLATE: &str = include_str!("pdfa_prefix.ps");
const PREFIX_TOKEN: &str = "@ICC_PROFILE@";

const GHOSTSCRIPT_FAILURE_MARKERS: [&str; 7] = [
    "PDF/A processing aborted",
    "reverting to normal output",
    "Failed to open the supplied ICCProfile",
    "requires a password",
    "Couldn't initialise file",
    "No pages will be processed",
    "Unable to open the initial device",
];

const PRE_PASS_TIMEOUT_SECS: u64 = 120;
const INSPECT_TIMEOUT_SECS: u64 = 300;
const GHOSTSCRIPT_TIMEOUT_SECS: u64 = 30 * 60;
const ERROR_TAIL_CHARS: usize = 300;

pub fn srgb_profile_for(ghostscript: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(ghostscript).ok()?;
    let install_prefix = real.parent()?.parent()?;
    let share = install_prefix.join("share").join("ghostscript");

    let flat = share.join("iccprofiles").join("srgb.icc");
    if flat.is_file() {
        return Some(flat);
    }

    let mut version_dirs: Vec<PathBuf> = fs::read_dir(&share)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    version_dirs.sort();
    version_dirs
        .into_iter()
        .map(|dir| dir.join("iccprofiles").join("srgb.icc"))
        .find(|candidate| candidate.is_file())
}

pub fn convert(
    source: &Path,
    out_pdf: &Path,
    tools: &PdfaTools,
    work_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<PdfaSignals, EngineError> {
    if !source.is_absolute() {
        return Err(EngineError::ConversionFailed(format!(
            "The source path must be absolute: {}",
            source.display()
        )));
    }
    if out_pdf.symlink_metadata().is_ok() {
        return Err(EngineError::ConversionFailed(format!(
            "The output file already exists: {}",
            out_pdf.display()
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(EngineError::Cancelled);
    }
    let profile = srgb_profile_for(tools.ghostscript)
        .or_else(|| {
            let sys = PathBuf::from("/System/Library/ColorSync/Profiles/sRGB Profile.icc");
            sys.is_file().then_some(sys)
        })
        .ok_or_else(|| {
            EngineError::Unsupported(
                "Ghostscript sRGB ICC colour profile was not found, so PDF/A cannot be made."
                    .to_string(),
            )
        })?;

    fs::create_dir_all(work_dir)?;
    let work_dir = fs::canonicalize(work_dir)?;
    let files = WorkFiles::new(&work_dir);

    let source_info = inspect(tools.bridge, source, cancel).map_err(|failure| match failure {
        InspectFailure::Cancelled => EngineError::Cancelled,
        InspectFailure::Failed(detail) => {
            EngineError::ConversionFailed(format!("FLIP could not read this PDF: {detail}"))
        }
    })?;
    if source_info.locked {
        return Err(EngineError::ConversionFailed(
            "This PDF is protected by a password. Remove the password first.".to_string(),
        ));
    }
    if source_info.pages == 0 {
        return Err(EngineError::ConversionFailed(
            "This PDF has no pages, so there is nothing to convert.".to_string(),
        ));
    }

    let ghostscript_input =
        if mark_annotations_printable(tools.bridge, source, &files.printable, cancel)? {
            files.printable.clone()
        } else {
            source.to_path_buf()
        };

    fs::write(&files.prefix, render_prefix(&profile)?)?;

    let args = ghostscript_args(&profile, &files.staged, &files.prefix, &ghostscript_input);
    let run = run_tool(
        tools.ghostscript,
        &args,
        &work_dir,
        Duration::from_secs(GHOSTSCRIPT_TIMEOUT_SECS),
        cancel,
    )?;
    if !run.success {
        let detail = if run.stderr.trim().is_empty() {
            &run.stdout
        } else {
            &run.stderr
        };
        let tail = tail_chars(detail, ERROR_TAIL_CHARS);
        let tail = if tail.is_empty() {
            "no error output".to_string()
        } else {
            tail
        };
        return Err(EngineError::ConversionFailed(format!(
            "Ghostscript failed{}: {tail}",
            run.code
                .map(|code| format!(" (exit status {code})"))
                .unwrap_or_default()
        )));
    }
    let transcript = format!("{}\n{}", run.stdout, run.stderr);
    if let Some(marker) = GHOSTSCRIPT_FAILURE_MARKERS
        .iter()
        .find(|marker| transcript.contains(**marker))
    {
        return Err(if *marker == "requires a password" {
            EngineError::ConversionFailed(
                "This PDF is protected by a password. Remove the password first.".to_string(),
            )
        } else {
            EngineError::ConversionFailed(format!(
                "Ghostscript could not convert this PDF to PDF/A (it reported: {marker})."
            ))
        });
    }
    if !files.staged.is_file() {
        return Err(EngineError::ConversionFailed(
            "Ghostscript finished but wrote no file.".to_string(),
        ));
    }

    let output_info =
        inspect(tools.bridge, &files.staged, cancel).map_err(|failure| match failure {
            InspectFailure::Cancelled => EngineError::Cancelled,
            InspectFailure::Failed(detail) => EngineError::ConversionFailed(format!(
                "The converted file is not a valid PDF/A-2b (it could not be read back: {detail})."
            )),
        })?;
    if let Some(problem) = pdfa_problem(&source_info, &output_info) {
        return Err(EngineError::ConversionFailed(format!(
            "The converted file is not a valid PDF/A-2b ({problem})."
        )));
    }

    if !text_guard_passes(source_info.characters, output_info.characters) {
        return Err(EngineError::ConversionFailed(
            "FLIP cannot keep the text of this PDF selectable in PDF/A, so nothing was written."
                .to_string(),
        ));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(EngineError::Cancelled);
    }
    move_into_place(&files.staged, out_pdf)?;
    Ok(output_info.signals)
}

struct WorkFiles {
    printable: PathBuf,
    prefix: PathBuf,
    staged: PathBuf,
}

impl WorkFiles {
    fn new(work_dir: &Path) -> Self {
        let files = Self {
            printable: work_dir.join("printable.pdf"),
            prefix: work_dir.join("flip-pdfa-prefix.ps"),
            staged: work_dir.join("pdfa-out.pdf"),
        };
        files.remove_all();
        files
    }

    fn remove_all(&self) {
        for path in [&self.printable, &self.prefix, &self.staged] {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for WorkFiles {
    fn drop(&mut self) {
        self.remove_all();
    }
}

fn pdfa_problem(source: &PdfInspection, output: &PdfInspection) -> Option<String> {
    if output.locked {
        return Some("it cannot be opened".to_string());
    }
    if output.pages != source.pages {
        return Some(format!(
            "it has {} pages instead of {}",
            output.pages, source.pages
        ));
    }
    if output.signals.part != Some(2) {
        return Some("it does not declare PDF/A part 2".to_string());
    }
    if output.signals.conformance != Some('B') {
        return Some("it does not declare conformance level B".to_string());
    }
    if !output.signals.has_output_intent {
        return Some("it has no colour output intent".to_string());
    }
    None
}

fn text_guard_passes(source_characters: u64, output_characters: u64) -> bool {
    source_characters < TEXT_CHECK_MIN_CHARACTERS
        || u128::from(output_characters) * 100
            >= u128::from(source_characters) * u128::from(MIN_TEXT_KEPT_PERCENT)
}

fn ghostscript_args(profile: &Path, staged: &Path, prefix: &Path, input: &Path) -> Vec<String> {
    vec![
        "-q".to_string(),
        "-dSAFER".to_string(),
        "-dBATCH".to_string(),
        "-dNOPAUSE".to_string(),
        "-dNOOUTERSAVE".to_string(),
        "-dPDFA=2".to_string(),
        "-dPDFACompatibilityPolicy=1".to_string(),
        "-sColorConversionStrategy=RGB".to_string(),
        "-sDEVICE=pdfwrite".to_string(),
        format!("--permit-file-read={}", profile.to_string_lossy()),
        format!(
            "-sOutputFile={}",
            staged.to_string_lossy().replace('%', "%%")
        ),
        prefix.to_string_lossy().into_owned(),
        input.to_string_lossy().into_owned(),
    ]
}

fn render_prefix(profile: &Path) -> Result<String, EngineError> {
    let profile = profile.to_str().ok_or_else(|| {
        EngineError::Unsupported(
            "The path of Ghostscript's sRGB colour profile is not valid text.".to_string(),
        )
    })?;
    if profile.contains(['\n', '\r', '\0']) {
        return Err(EngineError::Unsupported(
            "The path of Ghostscript's sRGB colour profile contains a line break.".to_string(),
        ));
    }
    Ok(PREFIX_TEMPLATE.replace(PREFIX_TOKEN, &escape_postscript_string(profile)))
}

fn escape_postscript_string(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '(' | ')') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn mark_annotations_printable(
    bridge_exe: &Path,
    source: &Path,
    printable: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<bool, EngineError> {
    let args = vec![
        "pdf-printable".to_string(),
        source.to_string_lossy().into_owned(),
        printable.to_string_lossy().into_owned(),
    ];
    match bridge_json(bridge_exe, &args, PRE_PASS_TIMEOUT_SECS, cancel) {
        Ok(answer) => {
            let written = answer.get("ok").and_then(Value::as_bool) == Some(true)
                && answer.get("written").and_then(Value::as_bool) == Some(true);
            Ok(written && printable.is_file())
        }
        Err(BridgeError::Cancelled) => Err(EngineError::Cancelled),
        Err(_) => Ok(false),
    }
}

enum InspectFailure {
    Cancelled,
    Failed(String),
}

fn inspect(
    bridge_exe: &Path,
    pdf: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<PdfInspection, InspectFailure> {
    let args = vec![
        "pdfa-inspect".to_string(),
        pdf.to_string_lossy().into_owned(),
    ];
    let answer =
        bridge_json(bridge_exe, &args, INSPECT_TIMEOUT_SECS, cancel).map_err(|err| match err {
            BridgeError::Cancelled => InspectFailure::Cancelled,
            BridgeError::TimedOut(_, secs) => {
                InspectFailure::Failed(format!("it took longer than {secs} seconds"))
            }
            BridgeError::CommandFailed(_, detail) => {
                InspectFailure::Failed(bridge_error_text(&detail))
            }
            other => InspectFailure::Failed(other.to_string()),
        })?;
    parse_inspection(&answer).map_err(InspectFailure::Failed)
}

fn bridge_json(
    bridge_exe: &Path,
    args: &[String],
    timeout_secs: u64,
    cancel: &Arc<AtomicBool>,
) -> Result<Value, BridgeError> {
    let (stdout, _stderr) =
        bridge::run_external_command(bridge_exe, args, None, timeout_secs, Some(cancel))?;
    let last_line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| BridgeError::InvalidOutput("Empty bridge stdout".to_string()))?;
    serde_json::from_str(last_line).map_err(|err| BridgeError::InvalidOutput(err.to_string()))
}

fn bridge_error_text(detail: &str) -> String {
    let from_json = detail
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .and_then(|value| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    from_json.unwrap_or_else(|| tail_chars(detail, ERROR_TAIL_CHARS))
}

fn parse_inspection(answer: &Value) -> Result<PdfInspection, String> {
    if answer.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(answer
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the bridge did not report success")
            .to_string());
    }
    let locked = answer
        .get("locked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pages = answer
        .get("pages")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "the page count is missing".to_string())?;
    let characters = answer
        .get("characters")
        .and_then(Value::as_u64)
        .ok_or_else(|| "the text size is missing".to_string())?;
    let part = answer
        .get("part")
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok());
    let conformance = answer
        .get("conformance")
        .and_then(Value::as_str)
        .and_then(|text| {
            let mut letters = text.chars();
            match (letters.next(), letters.next()) {
                (Some(letter), None) if letter.is_ascii_alphabetic() => {
                    Some(letter.to_ascii_uppercase())
                }
                _ => None,
            }
        });
    let has_output_intent = answer
        .get("outputIntent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(PdfInspection {
        pages,
        characters,
        locked,
        signals: PdfaSignals {
            part,
            conformance,
            has_output_intent,
        },
    })
}

struct ToolRun {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn poll_delay(attempt: u32) -> Duration {
    Duration::from_millis((1u64 << attempt.min(5)).min(20))
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut reader) = pipe {
            let _ = reader.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

fn run_tool(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<ToolRun, EngineError> {
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            EngineError::ConversionFailed(format!("Ghostscript could not be started: {err}"))
        })?;
    let out_handle = drain(child.stdout.take());
    let err_handle = drain(child.stderr.take());

    let start = Instant::now();
    let mut attempt = 0u32;
    let outcome = loop {
        if cancel.load(Ordering::Relaxed) {
            break Err(EngineError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => break Err(EngineError::Io(err)),
        }
        if start.elapsed() >= timeout {
            break Err(EngineError::ConversionFailed(format!(
                "Ghostscript took longer than {} seconds and was stopped.",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(poll_delay(attempt));
        attempt = attempt.saturating_add(1);
    };

    let status = match outcome {
        Ok(status) => status,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(err);
        }
    };
    Ok(ToolRun {
        success: status.success(),
        code: status.code(),
        stdout: out_handle.join().unwrap_or_default(),
        stderr: err_handle.join().unwrap_or_default(),
    })
}

fn tail_chars(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max {
        return trimmed.to_string();
    }
    let tail: String = trimmed.chars().skip(count - max).collect();
    format!("…{}", tail.trim_start())
}

fn move_into_place(staged: &Path, dest: &Path) -> Result<(), EngineError> {
    if dest.symlink_metadata().is_ok() {
        return Err(EngineError::ConversionFailed(format!(
            "The output file already exists: {}",
            dest.display()
        )));
    }
    if fs::rename(staged, dest).is_ok() {
        return Ok(());
    }
    copy_then_delete(staged, dest)
}

fn copy_then_delete(staged: &Path, dest: &Path) -> Result<(), EngineError> {
    let mut source = fs::File::open(staged)?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let copied = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    drop(target);
    if let Err(err) = copied {
        let _ = fs::remove_file(dest);
        return Err(EngineError::Io(err));
    }
    let _ = fs::remove_file(staged);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_text_guard_and_pdfa_signals() {
        assert!(text_guard_passes(100, 10));
        assert!(text_guard_passes(500, 300));
        assert!(!text_guard_passes(500, 200));

        let src = PdfInspection {
            pages: 2,
            characters: 300,
            locked: false,
            signals: PdfaSignals {
                part: None,
                conformance: None,
                has_output_intent: false,
            },
        };
        let good = PdfInspection {
            pages: 2,
            characters: 300,
            locked: false,
            signals: PdfaSignals {
                part: Some(2),
                conformance: Some('B'),
                has_output_intent: true,
            },
        };
        assert!(pdfa_problem(&src, &good).is_none());
    }
}
