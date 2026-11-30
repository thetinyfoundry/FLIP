use crate::core::flip_settings::{FlipSettings, HardwareAcceleration};
use crate::core::format_registry::FormatRegistry;
use crate::core::settings_store::SettingsStore;
use crate::engines::{bridge, transcribe};
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

const TOOL_CACHE_TTL: Duration = Duration::from_secs(4);

#[derive(Hash, PartialEq, Eq)]
struct ToolCacheKey {
    tool_name: String,
    app_support_dir: PathBuf,
    path_env: String,
}

type CachedPathMap<K> = Mutex<HashMap<K, (Instant, Option<PathBuf>)>>;

static TOOL_CACHE: OnceLock<CachedPathMap<ToolCacheKey>> = OnceLock::new();
static WHISPER_MODEL_CACHE: OnceLock<CachedPathMap<PathBuf>> = OnceLock::new();

pub fn invalidate_tool_cache() {
    if let Some(m) = TOOL_CACHE.get() {
        if let Ok(mut guard) = m.lock() {
            guard.clear();
        }
    }
    if let Some(m) = WHISPER_MODEL_CACHE.get() {
        if let Ok(mut guard) = m.lock() {
            guard.clear();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedTools {
    pub bridge: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub pandoc: Option<PathBuf>,
    pub libreoffice: Option<PathBuf>,
    pub calibre: Option<PathBuf>,
    pub ghostscript: Option<PathBuf>,
    pub whisper_cli: Option<PathBuf>,
    pub whisper_model: Option<PathBuf>,
    pub pages: bool,
    pub numbers: bool,
    pub keynote: bool,
}

pub fn resolve_tool(tool_name: &str, custom_override: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_override.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = expand_tilde(custom);
        if expanded.is_file() {
            return Some(expanded);
        }
    }

    let app_support = SettingsStore::app_support_dir();
    let path_env = std::env::var("PATH").unwrap_or_default();
    let cache_key = ToolCacheKey {
        tool_name: tool_name.to_string(),
        app_support_dir: app_support.clone(),
        path_env: path_env.clone(),
    };
    let cache = TOOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, cached)) = guard.get(&cache_key) {
            if ts.elapsed() < TOOL_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let resolved = resolve_tool_uncached(tool_name, &app_support, &path_env);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 128 {
            guard.clear();
        }
        guard.insert(cache_key, (Instant::now(), resolved.clone()));
    }
    resolved
}

fn resolve_tool_uncached(tool_name: &str, app_support: &Path, path_env: &str) -> Option<PathBuf> {
    let managed = app_support.join("Engines").join(tool_name);
    if managed.is_file() {
        return Some(managed);
    }

    let managed_nested = app_support
        .join("Engines")
        .join(tool_name)
        .join(tool_name);
    if managed_nested.is_file() {
        return Some(managed_nested);
    }

    let known_paths: &[&str] = match tool_name {
        "soffice" => &[
            "/Applications/LibreOffice.app/Contents/MacOS/soffice",
            "/opt/homebrew/bin/soffice",
            "/usr/local/bin/soffice",
        ],
        "ebook-convert" => &[
            "/Applications/calibre.app/Contents/MacOS/ebook-convert",
            "/opt/homebrew/bin/ebook-convert",
            "/usr/local/bin/ebook-convert",
        ],
        _ => &[],
    };
    for p in known_paths {
        let candidate = PathBuf::from(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    for prefix in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
        let candidate = Path::new(prefix).join(tool_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if !path_env.is_empty() {
        for dir in std::env::split_paths(path_env) {
            let candidate = dir.join(tool_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

pub fn resolve_whisper_model(settings: &FlipSettings) -> Option<PathBuf> {
    if let Some(custom) = settings.whisper_model_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let p = expand_tilde(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let app_support = SettingsStore::app_support_dir();
    let cache = WHISPER_MODEL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, cached)) = guard.get(&app_support) {
            if ts.elapsed() < TOOL_CACHE_TTL {
                return cached.clone();
            }
        }
    }

    let default_model = transcribe::model_path();
    let resolved = if default_model.is_file() {
        Some(default_model)
    } else {
        // Also probe managed Engines/whisper model directory
        let alt = app_support
            .join("Engines")
            .join("whisper")
            .join(transcribe::MODEL_FILE_NAME);
        alt.is_file().then_some(alt)
    };
    if let Ok(mut guard) = cache.lock() {
        guard.insert(app_support, (Instant::now(), resolved.clone()));
    }
    resolved
}

pub fn detect_all_tools(settings: &FlipSettings) -> DetectedTools {
    let ffmpeg = resolve_tool("ffmpeg", settings.ffmpeg_path.as_deref());
    let ffprobe = ffmpeg
        .as_ref()
        .and_then(|ff| ff.parent().map(|d| d.join("ffprobe")))
        .filter(|p| p.is_file())
        .or_else(|| resolve_tool("ffprobe", None));

    let pandoc = resolve_tool("pandoc", settings.pandoc_path.as_deref());
    let libreoffice = resolve_tool("soffice", settings.libreoffice_path.as_deref());
    let calibre = resolve_tool("ebook-convert", settings.calibre_path.as_deref());
    let ghostscript = resolve_tool("gs", settings.ghostscript_path.as_deref());
    let whisper_cli = resolve_tool("whisper-cli", settings.whisper_cli_path.as_deref());
    let whisper_model = resolve_whisper_model(settings);
    let bridge = bridge::resolve_bridge_binary().ok();

    DetectedTools {
        bridge,
        ffmpeg,
        ffprobe,
        pandoc,
        libreoffice,
        calibre,
        ghostscript,
        whisper_cli,
        whisper_model,
        pages: Path::new("/Applications/Pages.app").is_dir(),
        numbers: Path::new("/Applications/Numbers.app").is_dir(),
        keynote: Path::new("/Applications/Keynote.app").is_dir(),
    }
}

// -----------------------------------------------------------------------------
// MediaEngine (FFmpeg + macOS VideoToolbox / AVFoundation / afconvert fallback)
// -----------------------------------------------------------------------------

pub struct MediaEngine;

const AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "wma", "aiff", "caf", "alac", "ac3", "dts",
    "mka", "amr", "au", "ra", "wv", "ape", "mpc", "spx",
];
const VIDEO_EXTS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "flv", "wmv", "mpg", "mpeg", "ts", "m2ts", "3gp",
    "ogv", "vob", "mts", "asf", "rm", "rmvb", "divx",
];
const MEDIA_INPUTS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "flv", "wmv", "mpg", "mpeg", "ts", "m2ts", "3gp",
    "ogv", "vob", "mts", "asf", "rm", "rmvb", "divx", "mp3", "wav", "m4a", "aac", "flac", "ogg",
    "opus", "wma", "aiff", "caf", "alac", "ac3", "dts", "mka", "amr", "au", "ra", "wv", "ape",
    "mpc", "spx",
];
const MEDIA_OUTPUTS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "flv", "wmv", "ts", "3gp", "ogv", "gif", "mp3",
    "wav", "m4a", "aac", "flac", "ogg", "opus", "aiff", "caf", "alac", "ac3", "png", "jpg", "webp",
];

fn is_native_av_ext(ext: &str) -> bool {
    matches!(
        ext,
        "mp4" | "mov" | "m4v" | "m4a" | "wav" | "aiff" | "caf" | "alac" | "flac" | "mp3" | "aac"
    )
}

impl ConversionEngine for MediaEngine {
    fn name(&self) -> &'static str {
        "MediaEngine"
    }

    fn priority(&self) -> i32 {
        25
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        MEDIA_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        MEDIA_OUTPUTS
    }

    fn requires_external_tool(&self) -> Option<&'static str> {
        Some("ffmpeg")
    }

    fn is_available(&self, _settings: &FlipSettings) -> bool {
        true // Native Apple AVFoundation/afconvert works even without FFmpeg for Apple formats
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        if from == to || !MEDIA_INPUTS.contains(&from.as_str()) || !MEDIA_OUTPUTS.contains(&to.as_str()) {
            return false;
        }
        // Prevent meaningless audio -> video or audio -> gif/frame conversions
        if AUDIO_EXTS.contains(&from.as_str())
            && (VIDEO_EXTS.contains(&to.as_str()) || matches!(to.as_str(), "gif" | "png" | "jpg" | "webp"))
        {
            return false;
        }

        if resolve_tool("ffmpeg", settings.ffmpeg_path.as_deref()).is_some() {
            return true;
        }

        // Zero-FFmpeg macOS native path
        is_native_av_ext(&from)
            && matches!(
                to.as_str(),
                "mp4" | "mov" | "m4v" | "m4a" | "wav" | "aiff" | "caf" | "alac" | "flac" | "gif"
            )
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let from = FormatRegistry::canonical_extension(&req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);

        let ffmpeg = resolve_tool("ffmpeg", req.settings.ffmpeg_path.as_deref());
        if let Some(ref ff) = ffmpeg {
            convert_with_ffmpeg(ff, req.source_path, &from, &to, req.staged_output, req.settings, req.cancel)?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        // Native macOS VideoToolbox / AVFoundation / afconvert fallback
        if !is_native_av_ext(&from) {
            return Err(EngineError::MissingTool(format!(
                "FFmpeg is required for .{from} files. Install via `brew install ffmpeg`."
            )));
        }

        if matches!(to.as_str(), "m4a" | "mp4" | "mov" | "m4v" | "gif") {
            if to == "m4a" && from == "alac" {
                convert_via_native_audio(req.source_path, &from, &to, req.staged_output, req.cancel)?;
            } else {
                bridge::convert_av(
                    req.source_path,
                    &to.to_ascii_uppercase(),
                    req.staged_output,
                    Some(req.cancel),
                )
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            }
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        if matches!(to.as_str(), "wav" | "aiff" | "alac" | "caf" | "flac") {
            convert_via_native_audio(req.source_path, &from, &to, req.staged_output, req.cancel)?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        Err(EngineError::MissingTool(format!(
            "FFmpeg is required to convert to .{to}. Install via `brew install ffmpeg`."
        )))
    }
}

fn convert_via_native_audio(
    source: &Path,
    from_ext: &str,
    to_ext: &str,
    output: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let mut temp_m4a: Option<PathBuf> = None;
    let audio_input = if matches!(from_ext, "mp4" | "mov" | "m4v") {
        let m4a = output.with_extension("m4a.tmp");
        bridge::convert_av(source, "M4A", &m4a, Some(cancel))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        temp_m4a = Some(m4a.clone());
        m4a
    } else {
        source.to_path_buf()
    };

    let res = if to_ext == "flac" {
        bridge::convert_av(&audio_input, "FLAC", output, Some(cancel))
            .map(|_| ())
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))
    } else {
        let afconvert = Path::new("/usr/bin/afconvert");
        if afconvert.is_file() {
            let mut args = match to_ext {
                "wav" => vec!["-f".into(), "WAVE".into(), "-d".into(), "LEI16@44100".into()],
                "aiff" => vec!["-f".into(), "AIFF".into(), "-d".into(), "BEI16@44100".into()],
                "alac" => vec!["-f".into(), "m4af".into(), "-d".into(), "alac".into()],
                "m4a" => vec!["-f".into(), "m4af".into(), "-d".into(), "aac".into()],
                "caf" => vec!["-f".into(), "caff".into(), "-d".into(), "LEI16".into()],
                other => {
                    if let Some(tmp) = temp_m4a {
                        let _ = fs::remove_file(tmp);
                    }
                    return Err(EngineError::Unsupported(format!(
                        "Native audio unsupported: .{other}"
                    )));
                }
            };
            args.push(audio_input.to_string_lossy().into_owned());
            args.push(output.to_string_lossy().into_owned());
            bridge::run_external_command(afconvert, &args, None, 120, Some(cancel))
                .map(|_| ())
                .map_err(|e| EngineError::ConversionFailed(e.to_string()))
        } else {
            Err(EngineError::MissingTool(
                "/usr/bin/afconvert not found".to_string(),
            ))
        }
    };

    if let Some(tmp) = temp_m4a {
        let _ = fs::remove_file(tmp);
    }
    res
}

fn ffmpeg_has_encoder(ffmpeg: &Path, encoder: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (ffmpeg.to_path_buf(), encoder.to_string());
    if let Ok(guard) = cache.lock() {
        if let Some(&cached) = guard.get(&key) {
            return cached;
        }
    }
    let has = bridge::run_external_command(
        ffmpeg,
        &["-hide_banner".to_string(), "-encoders".to_string()],
        None,
        5,
        None,
    )
    .map(|(out, _)| {
        out.lines().any(|line| {
            line.split_whitespace()
                .nth(1)
                .is_some_and(|name| name == encoder)
        })
    })
    .unwrap_or(false);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, has);
    }
    has
}

fn build_scale_filter(preset: &str) -> String {
    match preset {
        "1080p" => "scale='min(1920,iw)':-2".to_string(),
        "720p" => "scale='min(1280,iw)':-2".to_string(),
        "480p" => "scale='min(854,iw)':-2".to_string(),
        _ => "scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string(),
    }
}

fn convert_with_ffmpeg(
    ffmpeg: &Path,
    source: &Path,
    _from_ext: &str,
    to_ext: &str,
    output: &Path,
    settings: &FlipSettings,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let mut args = vec![
        "-y".to_string(),
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-i".to_string(),
        source.to_string_lossy().into_owned(),
    ];

    let crf = settings.video_crf.min(51).to_string();
    let audio_kbps = format!("{}k", settings.audio_bitrate_kbps.clamp(32, 1411));
    let vf_scale = build_scale_filter(&settings.video_resolution_preset);

    let prefer_vt = settings.hardware_acceleration != HardwareAcceleration::CpuOnly
        && ffmpeg_has_encoder(ffmpeg, "h264_videotoolbox");

    if settings.strip_metadata {
        args.extend(["-map_metadata".into(), "-1".into()]);
    }

    match to_ext {
        "wav" => args.extend(["-vn".into(), "-acodec".into(), "pcm_s16le".into(), "-ar".into(), "44100".into(), "-ac".into(), "2".into()]),
        "aiff" => args.extend(["-vn".into(), "-acodec".into(), "pcm_s16be".into(), "-ar".into(), "44100".into(), "-ac".into(), "2".into()]),
        "alac" => args.extend(["-vn".into(), "-acodec".into(), "alac".into(), "-f".into(), "ipod".into()]),
        "caf" => args.extend(["-vn".into(), "-acodec".into(), "pcm_s16le".into(), "-ar".into(), "44100".into(), "-ac".into(), "2".into(), "-f".into(), "caf".into()]),
        "mp3" => args.extend(["-vn".into(), "-acodec".into(), "libmp3lame".into(), "-b:a".into(), audio_kbps]),
        "flac" => args.extend(["-vn".into(), "-acodec".into(), "flac".into()]),
        "ogg" => {
            if ffmpeg_has_encoder(ffmpeg, "libvorbis") {
                args.extend(["-vn".into(), "-acodec".into(), "libvorbis".into(), "-b:a".into(), audio_kbps]);
            } else {
                args.extend(["-vn".into(), "-acodec".into(), "libopus".into(), "-b:a".into(), audio_kbps]);
            }
        }
        "opus" => args.extend(["-vn".into(), "-acodec".into(), "libopus".into(), "-b:a".into(), audio_kbps]),
        "aac" => args.extend(["-vn".into(), "-acodec".into(), "aac".into(), "-b:a".into(), audio_kbps]),
        "m4a" => args.extend(["-vn".into(), "-acodec".into(), "aac".into(), "-b:a".into(), audio_kbps, "-f".into(), "ipod".into()]),
        "ac3" => args.extend(["-vn".into(), "-acodec".into(), "ac3".into(), "-b:a".into(), audio_kbps]),
        "mp4" | "mov" | "m4v" => {
            args.extend(["-vf".into(), vf_scale]);
            if prefer_vt && settings.hardware_acceleration == HardwareAcceleration::PreferGpu {
                args.extend(["-c:v".into(), "h264_videotoolbox".into(), "-q:v".into(), "65".into()]);
            } else {
                args.extend(["-c:v".into(), "libx264".into(), "-preset".into(), "fast".into(), "-crf".into(), crf]);
            }
            if settings.video_bitrate_kbps > 0 {
                args.extend(["-b:v".into(), format!("{}k", settings.video_bitrate_kbps)]);
            }
            args.extend(["-pix_fmt".into(), "yuv420p".into(), "-c:a".into(), "aac".into(), "-b:a".into(), audio_kbps, "-movflags".into(), "+faststart".into()]);
            if to_ext == "m4v" {
                args.extend(["-f".into(), "ipod".into()]);
            }
        }
        "mkv" | "ts" | "3gp" => {
            args.extend([
                "-vf".into(), vf_scale, "-c:v".into(), "libx264".into(), "-preset".into(), "fast".into(),
                "-crf".into(), crf, "-pix_fmt".into(), "yuv420p".into(), "-c:a".into(), "aac".into(), "-b:a".into(), audio_kbps,
            ]);
        }
        "webm" => {
            args.extend([
                "-vf".into(), vf_scale, "-c:v".into(), "libvpx-vp9".into(), "-crf".into(), "32".into(),
                "-b:v".into(), "0".into(), "-deadline".into(), "realtime".into(), "-cpu-used".into(), "4".into(),
                "-c:a".into(), "libopus".into(), "-b:a".into(), "128k".into(),
            ]);
        }
        "ogv" => {
            args.extend(["-c:v".into(), "libtheora".into(), "-q:v".into(), "7".into(), "-c:a".into(), "libvorbis".into()]);
        }
        "avi" | "flv" | "wmv" => {
            args.extend(["-vf".into(), vf_scale, "-c:v".into(), "mpeg4".into(), "-q:v".into(), "5".into(), "-c:a".into(), "libmp3lame".into(), "-b:a".into(), audio_kbps]);
        }
        "gif" => {
            let fps = settings.gif_fps.clamp(1, 50);
            let max_w = settings.gif_max_width.clamp(64, 3840);
            args.extend([
                "-t".into(),
                "15".into(),
                "-vf".into(),
                format!("fps={fps},scale='min({max_w},iw)':-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse"),
                "-loop".into(),
                "0".into(),
            ]);
        }
        "png" | "jpg" | "webp" => {
            args.extend(["-frames:v".into(), "1".into()]);
        }
        other => {
            return Err(EngineError::Unsupported(format!(
                "Unsupported FFmpeg target format: .{other}"
            )))
        }
    }

    args.push(output.to_string_lossy().into_owned());
    bridge::run_external_command(ffmpeg, &args, None, 600, Some(cancel))
        .map(|_| ())
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

// -----------------------------------------------------------------------------
// PandocEngine
// -----------------------------------------------------------------------------

pub struct PandocEngine;

const PANDOC_INPUTS: &[&str] = &[
    "tex", "latex", "org", "wiki", "mediawiki", "textile", "adoc", "asciidoc", "epub", "fb2",
    "rst", "md", "html", "docx", "odt", "rtf",
];
const PANDOC_OUTPUTS: &[&str] = &["md", "html", "docx", "odt", "rtf", "epub", "fb2", "rst", "tex", "txt"];

impl ConversionEngine for PandocEngine {
    fn name(&self) -> &'static str {
        "PandocEngine"
    }

    fn priority(&self) -> i32 {
        70
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        PANDOC_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        PANDOC_OUTPUTS
    }

    fn requires_external_tool(&self) -> Option<&'static str> {
        Some("pandoc")
    }

    fn is_available(&self, settings: &FlipSettings) -> bool {
        resolve_tool("pandoc", settings.pandoc_path.as_deref()).is_some()
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        from != to
            && self.is_available(settings)
            && PANDOC_INPUTS.contains(&from.as_str())
            && PANDOC_OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let pandoc = resolve_tool("pandoc", req.settings.pandoc_path.as_deref()).ok_or_else(|| {
            EngineError::MissingTool("Pandoc is not installed. Install via `brew install pandoc`.".into())
        })?;
        let from = pandoc_input_format(&req.source_ext);
        let to = pandoc_output_format(&req.target_ext);
        let args = vec![
            "--sandbox".to_string(),
            "--standalone".to_string(),
            "--from".to_string(),
            from.to_string(),
            "--to".to_string(),
            to.to_string(),
            "--output".to_string(),
            req.staged_output.to_string_lossy().into_owned(),
            req.source_path.to_string_lossy().into_owned(),
        ];
        bridge::run_external_command(&pandoc, &args, Some(req.staged_dir), 120, Some(req.cancel))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

fn pandoc_input_format(ext: &str) -> &'static str {
    match FormatRegistry::canonical_extension(ext).as_str() {
        "md" => "markdown",
        "html" => "html",
        "tex" | "latex" => "latex",
        "org" => "org",
        "wiki" | "mediawiki" => "mediawiki",
        "textile" => "textile",
        "rst" => "rst",
        "epub" => "epub",
        "fb2" => "fb2",
        "docx" => "docx",
        "odt" => "odt",
        "rtf" => "rtf",
        _ => "markdown",
    }
}

fn pandoc_output_format(ext: &str) -> &'static str {
    match FormatRegistry::canonical_extension(ext).as_str() {
        "txt" => "plain",
        "md" => "gfm",
        "html" => "html5",
        "tex" | "latex" => "latex",
        "rst" => "rst",
        "fb2" => "fb2",
        "epub" => "epub",
        "docx" => "docx",
        "odt" => "odt",
        "rtf" => "rtf",
        _ => "plain",
    }
}

// -----------------------------------------------------------------------------
// LibreOfficeEngine
// -----------------------------------------------------------------------------

pub struct LibreOfficeEngine;

const LO_INPUTS: &[&str] = &[
    "doc", "docx", "odt", "rtf", "xls", "xlsx", "xlsm", "xltx", "ods", "ppt", "pptx", "odp",
];
const LO_OUTPUTS: &[&str] = &["pdf", "docx", "odt", "rtf", "xlsx", "ods", "pptx", "odp", "html", "txt"];

impl ConversionEngine for LibreOfficeEngine {
    fn name(&self) -> &'static str {
        "LibreOfficeEngine"
    }

    fn priority(&self) -> i32 {
        75
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        LO_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        LO_OUTPUTS
    }

    fn requires_external_tool(&self) -> Option<&'static str> {
        Some("soffice")
    }

    fn is_available(&self, settings: &FlipSettings) -> bool {
        resolve_tool("soffice", settings.libreoffice_path.as_deref()).is_some()
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        from != to
            && self.is_available(settings)
            && LO_INPUTS.contains(&from.as_str())
            && LO_OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let soffice = resolve_tool("soffice", req.settings.libreoffice_path.as_deref())
            .ok_or_else(|| EngineError::MissingTool("LibreOffice (soffice) is not installed.".into()))?;
        let to = FormatRegistry::canonical_extension(&req.target_ext);
        let lo_dir = req.staged_dir.join(format!("lo-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&lo_dir)?;
        let profile_url = format!("file://{}", lo_dir.display());
        let args = vec![
            format!("-env:UserInstallation={profile_url}"),
            "--headless".to_string(),
            "--norestore".to_string(),
            "--convert-to".to_string(),
            to.clone(),
            "--outdir".to_string(),
            lo_dir.to_string_lossy().into_owned(),
            req.source_path.to_string_lossy().into_owned(),
        ];
        bridge::run_external_command(&soffice, &args, Some(&lo_dir), 180, Some(req.cancel))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;

        let stem = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let produced = lo_dir.join(format!("{stem}.{to}"));
        let actual = if produced.is_file() {
            produced
        } else {
            fs::read_dir(&lo_dir)?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .find(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case(&to))
                })
                .ok_or_else(|| EngineError::ConversionFailed("LibreOffice produced no output file".into()))?
        };
        fs::rename(&actual, req.staged_output).or_else(|_| {
            fs::copy(&actual, req.staged_output)?;
            Ok::<_, std::io::Error>(())
        })?;
        let _ = fs::remove_dir_all(&lo_dir);
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

// -----------------------------------------------------------------------------
// CalibreEngine
// -----------------------------------------------------------------------------

pub struct CalibreEngine;

const CALIBRE_INPUTS: &[&str] = &["epub", "mobi", "azw", "azw3", "fb2", "lit", "lrf", "pdb", "cbr", "cbz", "pdf"];
const CALIBRE_OUTPUTS: &[&str] = &["epub", "mobi", "azw3", "fb2", "pdf", "docx", "txt"];

impl ConversionEngine for CalibreEngine {
    fn name(&self) -> &'static str {
        "CalibreEngine"
    }

    fn priority(&self) -> i32 {
        80
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        CALIBRE_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        CALIBRE_OUTPUTS
    }

    fn requires_external_tool(&self) -> Option<&'static str> {
        Some("ebook-convert")
    }

    fn is_available(&self, settings: &FlipSettings) -> bool {
        resolve_tool("ebook-convert", settings.calibre_path.as_deref()).is_some()
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        from != to
            && self.is_available(settings)
            && CALIBRE_INPUTS.contains(&from.as_str())
            && CALIBRE_OUTPUTS.contains(&to.as_str())
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let calibre = resolve_tool("ebook-convert", req.settings.calibre_path.as_deref())
            .ok_or_else(|| EngineError::MissingTool("Calibre (ebook-convert) is not installed.".into()))?;
        let args = vec![
            req.source_path.to_string_lossy().into_owned(),
            req.staged_output.to_string_lossy().into_owned(),
        ];
        bridge::run_external_command(&calibre, &args, Some(req.staged_dir), 180, Some(req.cancel))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

// -----------------------------------------------------------------------------
// LocalAiEngine (Speech-to-Text via Whisper + Image OCR via Apple Vision)
// -----------------------------------------------------------------------------

pub struct LocalAiEngine;

const SPEECH_INPUTS: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "aiff", "caf", "mp4", "mov", "m4v", "mkv"];

impl ConversionEngine for LocalAiEngine {
    fn name(&self) -> &'static str {
        "LocalAiEngine"
    }

    fn priority(&self) -> i32 {
        60
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        SPEECH_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        &["txt"]
    }

    fn requires_external_tool(&self) -> Option<&'static str> {
        Some("whisper-cli")
    }

    fn is_available(&self, settings: &FlipSettings) -> bool {
        resolve_tool("whisper-cli", settings.whisper_cli_path.as_deref()).is_some()
            && resolve_whisper_model(settings).is_some()
            && resolve_tool("ffmpeg", settings.ffmpeg_path.as_deref()).is_some()
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        to == "txt" && SPEECH_INPUTS.contains(&from.as_str()) && self.is_available(settings)
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let whisper_cli = resolve_tool("whisper-cli", req.settings.whisper_cli_path.as_deref())
            .ok_or_else(|| EngineError::MissingTool("whisper-cli is not installed.".into()))?;
        let model = resolve_whisper_model(req.settings)
            .ok_or_else(|| EngineError::MissingTool("Whisper model ggml-small.bin not found.".into()))?;
        let ffmpeg = resolve_tool("ffmpeg", req.settings.ffmpeg_path.as_deref())
            .ok_or_else(|| EngineError::MissingTool("FFmpeg is required for transcription.".into()))?;

        let tools = transcribe::TranscribeTools {
            whisper_cli: &whisper_cli,
            model: &model,
            ffmpeg: &ffmpeg,
        };
        transcribe::transcribe(
            req.source_path,
            req.staged_output,
            &tools,
            req.staged_dir,
            &req.settings.whisper_language,
            req.cancel,
            &|_| {},
        )?;
        Ok(ConversionOutcome::single(
            req.staged_output.to_path_buf(),
            self.name(),
        ))
    }
}

pub fn run_probe_version(exe: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let line = txt.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn resolve_tool_cache_and_custom_override_work() {
        let dir = tempdir().unwrap();
        let custom_tool = dir.path().join("my-custom-tool");
        fs::write(&custom_tool, b"#!/bin/sh\necho ok\n").unwrap();

        invalidate_tool_cache();
        // Custom override resolves immediately even when nonexistent before creation
        let resolved = resolve_tool("nonexistent-flip-test-tool", custom_tool.to_str());
        assert_eq!(resolved, Some(custom_tool.clone()));

        // Default resolution populates cache cleanly and invalidate resets it
        assert!(resolve_tool("definitely_missing_flip_binary_xyz", None).is_none());
        assert!(resolve_tool("definitely_missing_flip_binary_xyz", None).is_none());
        invalidate_tool_cache();
        assert!(resolve_tool("definitely_missing_flip_binary_xyz", None).is_none());
    }
}
