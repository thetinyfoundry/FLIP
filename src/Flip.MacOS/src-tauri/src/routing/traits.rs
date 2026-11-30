use crate::core::flip_settings::FlipSettings;
use crate::core::output_path_allocator::StagedJob;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("{0}")]
    Unsupported(String),
    #[error("Conversion cancelled")]
    Cancelled,
    #[error("{0}")]
    MissingTool(String),
    #[error("Conversion failed: {0}")]
    ConversionFailed(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct ConversionRequest<'a> {
    pub source_path: &'a Path,
    pub source_ext: String,
    pub target_ext: String,
    pub staged_output: &'a Path,
    pub staged_dir: &'a Path,
    pub settings: &'a FlipSettings,
    pub cancel: &'a Arc<AtomicBool>,
    pub is_intermediate_hop: bool,
}

#[derive(Debug, Clone)]
pub struct ConversionOutcome {
    pub produced_files: Vec<PathBuf>,
    pub multi_page: bool,
    pub enforce_keep_smaller: bool,
    pub engine_name: String,
}

impl ConversionOutcome {
    pub fn single(path: PathBuf, engine_name: impl Into<String>) -> Self {
        Self {
            produced_files: vec![path],
            multi_page: false,
            enforce_keep_smaller: true,
            engine_name: engine_name.into(),
        }
    }

    pub fn multiple(files: Vec<PathBuf>, multi_page: bool, engine_name: impl Into<String>) -> Self {
        Self {
            produced_files: files,
            multi_page,
            enforce_keep_smaller: false,
            engine_name: engine_name.into(),
        }
    }
}

pub trait ConversionEngine: Send + Sync {
    fn name(&self) -> &'static str;
    fn priority(&self) -> i32 {
        50
    }
    fn supported_inputs(&self) -> &'static [&'static str];
    fn supported_outputs(&self) -> &'static [&'static str];
    fn requires_external_tool(&self) -> Option<&'static str> {
        None
    }
    fn is_available(&self, settings: &FlipSettings) -> bool;
    fn can_convert(&self, from_ext: &str, to_ext: &str, settings: &FlipSettings) -> bool;
    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickToolDefinition {
    pub id: String,
    pub short_label: String,
    pub name_it: String,
    pub name_en: String,
    pub description_it: String,
    pub description_en: String,
    pub icon_glyph: String,
    pub accent_hex: String,
    pub is_batch_tool: bool,
    pub requires_preview_ui: bool,
    pub target_extension_override: Option<String>,
}

pub struct QuickToolRequest<'a> {
    pub files: &'a [PathBuf],
    pub staged_dir: &'a Path,
    pub settings: &'a FlipSettings,
    pub params: &'a Value,
    pub cancel: &'a Arc<AtomicBool>,
    pub job: Option<&'a StagedJob>,
}

#[derive(Debug, Clone)]
pub struct QuickToolResult {
    /// For per-file tools, pairs of `(source_index, produced_files)`. For batch merge tools, `source_index = 0`.
    pub outputs_per_source: Vec<(usize, Vec<PathBuf>)>,
    pub target_ext: String,
    pub enforce_keep_smaller: bool,
    pub message: Option<String>,
}

pub trait QuickTool: Send + Sync {
    fn definition(&self) -> QuickToolDefinition;
    fn supports(&self, files: &[PathBuf], settings: &FlipSettings) -> bool;
    fn execute(&self, req: &QuickToolRequest<'_>) -> Result<QuickToolResult, EngineError>;
}
