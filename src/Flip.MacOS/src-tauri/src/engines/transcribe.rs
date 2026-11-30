use crate::core::settings_store::SettingsStore;
use crate::engines::bridge::{self, BridgeError};
use crate::routing::traits::EngineError;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const MODEL_FILE_NAME: &str = "ggml-small.bin";

pub fn model_path() -> PathBuf {
    SettingsStore::app_support_dir()
        .join("models")
        .join(MODEL_FILE_NAME)
}

pub struct TranscribeTools<'a> {
    pub whisper_cli: &'a Path,
    pub model: &'a Path,
    pub ffmpeg: &'a Path,
}

const FFMPEG_TIMEOUT_SECS: u64 = 2 * 60 * 60;
const WHISPER_TIMEOUT_SECS: u64 = 4 * 60 * 60;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const SILENCE_PEAK_DB: f64 = -50.0;

pub fn transcribe(
    source: &Path,
    out_txt: &Path,
    tools: &TranscribeTools<'_>,
    work_dir: &Path,
    language: &str,
    cancel: &Arc<AtomicBool>,
    unit_progress: &dyn Fn(u8),
) -> Result<(), EngineError> {
    let wav = work_dir.join("transcribe-input.wav");
    let out_prefix = work_dir.join("transcript");
    let transcript_file = work_dir.join("transcript.txt");
    let out_existed = out_txt.exists();

    let _ = std::fs::remove_file(&wav);
    let _ = std::fs::remove_file(&transcript_file);

    let result: Result<(), EngineError> = (|| {
        decode_to_wav(source, &wav, tools.ffmpeg, cancel, unit_progress)?;
        if peak_level_db(tools.ffmpeg, &wav, cancel)?.is_some_and(|peak| peak <= SILENCE_PEAK_DB) {
            return Err(EngineError::ConversionFailed(
                "No speech was recognised in this file. Nothing was written.".to_string(),
            ));
        }
        run_whisper(&out_prefix, &wav, tools, language, cancel, unit_progress)?;

        let raw = std::fs::read_to_string(&transcript_file).map_err(|e| {
            EngineError::ConversionFailed(format!(
                "whisper-cli produced no transcript file `{}`: {e}",
                transcript_file.display()
            ))
        })?;
        let text = clean_transcript(&raw);
        if text.is_empty() {
            return Err(EngineError::ConversionFailed(
                "No speech was recognised in this file. Nothing was written.".to_string(),
            ));
        }

        let mut output = text;
        output.push('\n');
        std::fs::write(out_txt, output.as_bytes())?;
        unit_progress(100);
        Ok(())
    })();

    let _ = std::fs::remove_file(&wav);
    let _ = std::fs::remove_file(&transcript_file);
    if result.is_err() && !out_existed {
        let _ = std::fs::remove_file(out_txt);
    }
    result
}

fn decode_to_wav(
    source: &Path,
    wav: &Path,
    ffmpeg: &Path,
    cancel: &Arc<AtomicBool>,
    unit_progress: &dyn Fn(u8),
) -> Result<(), EngineError> {
    unit_progress(5);
    let args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        source.to_string_lossy().into_owned(),
        "-vn".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        "16000".to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        wav.to_string_lossy().into_owned(),
    ];
    bridge::run_external_command(ffmpeg, &args, None, FFMPEG_TIMEOUT_SECS, Some(cancel))
        .map(|_| ())
        .map_err(ffmpeg_error)?;
    unit_progress(30);
    Ok(())
}

fn peak_level_db(
    ffmpeg: &Path,
    wav: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<f64>, EngineError> {
    let args = vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        wav.to_string_lossy().into_owned(),
        "-af".to_string(),
        "volumedetect".to_string(),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ];
    match bridge::run_external_command(ffmpeg, &args, None, FFMPEG_TIMEOUT_SECS, Some(cancel)) {
        Ok((_, stderr)) => Ok(parse_max_volume(&stderr)),
        Err(BridgeError::Cancelled) => Err(EngineError::Cancelled),
        Err(_) => Ok(None),
    }
}

fn parse_max_volume(report: &str) -> Option<f64> {
    let line = report.lines().find(|l| l.contains("max_volume:"))?;
    let value = line.split("max_volume:").nth(1)?.trim().trim_end_matches("dB");
    value.trim().parse::<f64>().ok()
}

fn ffmpeg_error(err: BridgeError) -> EngineError {
    match err {
        BridgeError::Cancelled => EngineError::Cancelled,
        BridgeError::CommandFailed(label, detail) => EngineError::ConversionFailed(format!(
            "ffmpeg ({label}) failed: {}",
            last_non_empty_line(&detail)
        )),
        BridgeError::TimedOut(label, secs) => EngineError::ConversionFailed(format!(
            "ffmpeg ({label}) exceeded the {secs} second safety timeout"
        )),
        other => EngineError::ConversionFailed(other.to_string()),
    }
}

fn whisper_args(model: &Path, wav: &Path, out_prefix: &Path, language: &str) -> Vec<String> {
    let lang = if language.trim().is_empty() {
        "auto"
    } else {
        language.trim()
    };
    vec![
        "-m".to_string(),
        model.to_string_lossy().into_owned(),
        "-f".to_string(),
        wav.to_string_lossy().into_owned(),
        "-l".to_string(),
        lang.to_string(),
        "-otxt".to_string(),
        "-of".to_string(),
        out_prefix.to_string_lossy().into_owned(),
        "-pp".to_string(),
    ]
}

fn run_whisper(
    out_prefix: &Path,
    wav: &Path,
    tools: &TranscribeTools<'_>,
    language: &str,
    cancel: &Arc<AtomicBool>,
    unit_progress: &dyn Fn(u8),
) -> Result<(), EngineError> {
    let args = whisper_args(tools.model, wav, out_prefix, language);
    let mut child = Command::new(tools.whisper_cli)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let (tx, rx) = mpsc::channel::<u8>();
    let stdout = child.stdout.take();
    let stdout_tx = tx.clone();
    let stdout_handle = std::thread::spawn(move || {
        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(pct) = parse_progress_line(&line) {
                    let _ = stdout_tx.send(pct);
                }
            }
        }
    });

    let last_stderr_line = Arc::new(Mutex::new(String::new()));
    let stderr_state = last_stderr_line.clone();
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        if let Some(err) = stderr {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(pct) = parse_progress_line(&line) {
                    let _ = tx.send(pct);
                }
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    if let Ok(mut slot) = stderr_state.lock() {
                        *slot = trimmed.chars().take(300).collect();
                    }
                }
            }
        }
    });

    let mut last_pct = 30u8;
    let mut emit = |pct: u8| {
        let mapped = 30 + (u16::from(pct) * 65 / 100) as u8;
        if mapped > last_pct {
            last_pct = mapped;
            unit_progress(mapped);
        }
    };

    let start = Instant::now();
    let status = loop {
        for pct in rx.try_iter() {
            emit(pct);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err(EngineError::Cancelled);
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() >= Duration::from_secs(WHISPER_TIMEOUT_SECS) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            let hours = WHISPER_TIMEOUT_SECS / 3600;
            return Err(EngineError::ConversionFailed(format!(
                "whisper-cli exceeded the {hours}-hour safety timeout"
            )));
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let _ = stdout_handle.join();
    for pct in rx.try_iter() {
        emit(pct);
    }
    let _ = stderr_handle.join();

    if !status.success() {
        let detail = last_stderr_line
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default();
        let detail = if detail.is_empty() {
            "no error output".to_string()
        } else {
            detail
        };
        return Err(EngineError::ConversionFailed(format!(
            "whisper-cli failed ({}): {detail}",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(())
}

fn parse_progress_line(line: &str) -> Option<u8> {
    if !line.to_ascii_lowercase().contains("progress") {
        return None;
    }
    let before_pct = &line[..line.find('%')?];
    let digits: String = before_pct
        .chars()
        .rev()
        .skip_while(|c| c.is_whitespace())
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse::<u8>().ok()
}

fn clean_transcript(raw: &str) -> String {
    raw.lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !is_placeholder_line(trimmed)
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn is_placeholder_line(line: &str) -> bool {
    line.len() > 2
        && ((line.starts_with('[') && line.ends_with(']'))
            || (line.starts_with('(') && line.ends_with(')')))
}

fn last_non_empty_line(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    line.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whisper_progress_and_strips_placeholder_tags() {
        assert_eq!(parse_progress_line("whisper_print_progress: progress =  42%"), Some(42));
        let cleaned = clean_transcript("[BLANK_AUDIO]\nHello world\n(music)\nSecond line\n");
        assert_eq!(cleaned, "Hello world\nSecond line");
        assert_eq!(parse_max_volume("[Parsed_volumedetect] max_volume: -14.2 dB"), Some(-14.2));
    }
}
