use serde::{Deserialize, Serialize};

/// The 18 macro-categories managed by FLIP (aligned 1:1 with `Flip.Core.FormatCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatCategory {
    RasterAndRaw,
    Vector,
    Pdf,
    DocumentAndEmail,
    Hwp,
    Spreadsheet,
    Presentation,
    TextAndMarkup,
    DataAndConfig,
    EbookAndComic,
    Video,
    Audio,
    Subtitle,
    ArchiveAndDisk,
    Cad,
    Model3D,
    Font,
    Geospatial,
}

impl FormatCategory {
    pub const ALL: &'static [FormatCategory] = &[
        Self::RasterAndRaw,
        Self::Vector,
        Self::Pdf,
        Self::DocumentAndEmail,
        Self::Hwp,
        Self::Spreadsheet,
        Self::Presentation,
        Self::TextAndMarkup,
        Self::DataAndConfig,
        Self::EbookAndComic,
        Self::Video,
        Self::Audio,
        Self::Subtitle,
        Self::ArchiveAndDisk,
        Self::Cad,
        Self::Model3D,
        Self::Font,
        Self::Geospatial,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RasterAndRaw => "RasterAndRaw",
            Self::Vector => "Vector",
            Self::Pdf => "Pdf",
            Self::DocumentAndEmail => "DocumentAndEmail",
            Self::Hwp => "Hwp",
            Self::Spreadsheet => "Spreadsheet",
            Self::Presentation => "Presentation",
            Self::TextAndMarkup => "TextAndMarkup",
            Self::DataAndConfig => "DataAndConfig",
            Self::EbookAndComic => "EbookAndComic",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Subtitle => "Subtitle",
            Self::ArchiveAndDisk => "ArchiveAndDisk",
            Self::Cad => "Cad",
            Self::Model3D => "Model3D",
            Self::Font => "Font",
            Self::Geospatial => "Geospatial",
        }
    }
}

/// Visibility frequency grade preventing radial wheel overcrowding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum FormatGrade {
    Everyday = 0,
    #[default]
    General = 1,
    Specialist = 2,
    Legacy = 3,
}

/// Combinable specialist vertical sectors unlocked from Settings Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SpecialistField(pub u32);

impl SpecialistField {
    pub const NONE: Self = Self(0);
    pub const RAW_PHOTOGRAPHY: Self = Self(1 << 0);
    pub const DATA_AND_DEV: Self = Self(1 << 1);
    pub const THREE_D_AND_GAME_DEV: Self = Self(1 << 2);
    pub const EBOOK_AND_PUBLISHING: Self = Self(1 << 3);
    pub const CAD_AND_VECTOR: Self = Self(1 << 4);
    pub const WEB_AND_FONTS: Self = Self(1 << 5);
    pub const LEGACY_AND_REGIONAL: Self = Self(1 << 6);

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut flags = 0u32;
        for name in names {
            match name.trim() {
                "RawPhotography" | "raw_photography" => flags |= Self::RAW_PHOTOGRAPHY.0,
                "DataAndDev" | "data_and_dev" => flags |= Self::DATA_AND_DEV.0,
                "ThreeDAndGameDev" | "three_d_and_game_dev" => flags |= Self::THREE_D_AND_GAME_DEV.0,
                "EbookAndPublishing" | "ebook_and_publishing" => flags |= Self::EBOOK_AND_PUBLISHING.0,
                "CadAndVector" | "cad_and_vector" => flags |= Self::CAD_AND_VECTOR.0,
                "WebAndFonts" | "web_and_fonts" => flags |= Self::WEB_AND_FONTS.0,
                "LegacyAndRegional" | "legacy_and_regional" => flags |= Self::LEGACY_AND_REGIONAL.0,
                _ => {}
            }
        }
        Self(flags)
    }
}

/// Immutable metadata definition for a file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatDefinition {
    pub extension: &'static str,
    pub display_name: &'static str,
    pub mime_type: &'static str,
    pub category: FormatCategory,
    pub grade: FormatGrade,
    pub field: SpecialistField,
    pub is_input_supported: bool,
    pub is_output_supported: bool,
}

impl FormatDefinition {
    pub fn normalized_extension(&self) -> &'static str {
        self.extension.trim_start_matches('.')
    }

    pub fn is_visible_in_wheel(
        &self,
        max_grade: FormatGrade,
        enabled_fields: SpecialistField,
    ) -> bool {
        if self.grade > max_grade {
            return false;
        }
        if self.field.is_empty() {
            return true;
        }
        enabled_fields.intersects(self.field)
    }
}
