use crate::engines::{
    archive, data_serialization, external_cli, image, mesh_3d_vector_geo, office_open_xml, pdf,
    quick_tools, spreadsheet,
};
use crate::routing::traits::{ConversionEngine, QuickTool};
use std::sync::Arc;

pub fn build_default_engines() -> Vec<Arc<dyn ConversionEngine>> {
    let mut engines: Vec<Arc<dyn ConversionEngine>> = vec![
        Arc::new(data_serialization::DataSerializationEngine),
        Arc::new(image::ImageEngine),
        Arc::new(pdf::PdfEngine),
        Arc::new(office_open_xml::OfficeOpenXmlEngine),
        Arc::new(spreadsheet::SpreadsheetEngine),
        Arc::new(archive::ArchiveEngine),
        Arc::new(mesh_3d_vector_geo::Mesh3DVectorGeoEngine),
        Arc::new(external_cli::MediaEngine),
        Arc::new(external_cli::LocalAiEngine),
        Arc::new(external_cli::PandocEngine),
        Arc::new(external_cli::LibreOfficeEngine),
        Arc::new(external_cli::CalibreEngine),
    ];
    engines.sort_by_key(|e| e.priority());
    engines
}

pub fn build_default_quick_tools() -> Vec<Arc<dyn QuickTool>> {
    vec![
        Arc::new(quick_tools::CropQuickTool),
        Arc::new(quick_tools::RotateQuickTool),
        Arc::new(quick_tools::MergePdfQuickTool),
        Arc::new(quick_tools::PackZipQuickTool),
        Arc::new(quick_tools::TargetSizeQuickTool),
        Arc::new(quick_tools::RemoveBgQuickTool),
        Arc::new(quick_tools::OcrQuickTool),
        Arc::new(quick_tools::PaletteQuickTool),
        Arc::new(quick_tools::PrivacyCleanQuickTool),
        Arc::new(quick_tools::WaveformQuickTool),
        Arc::new(quick_tools::Turntable3DQuickTool),
        Arc::new(quick_tools::RedactQuickTool),
    ]
}
