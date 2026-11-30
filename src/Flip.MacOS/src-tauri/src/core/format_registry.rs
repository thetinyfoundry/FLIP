use crate::core::format_category::{
    FormatCategory, FormatDefinition, FormatGrade, SpecialistField,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

/// Centralized high-performance registry of all formats supported by FLIP.
/// Mirrors `Flip.Core.FormatRegistry` (280+ extensions across 18 categories),
/// plus macOS-native output support for `heic`, `icns`, and `caf`.
pub struct FormatRegistry;

struct RegistryData {
    all: Vec<FormatDefinition>,
    by_ext: HashMap<&'static str, usize>,
    by_cat: HashMap<FormatCategory, Vec<usize>>,
}

static DATA: OnceLock<RegistryData> = OnceLock::new();

#[allow(clippy::too_many_arguments)]
fn reg(
    list: &mut Vec<FormatDefinition>,
    ext: &'static str,
    display_name: &'static str,
    mime_type: &'static str,
    category: FormatCategory,
    grade: FormatGrade,
    field: SpecialistField,
    in_supp: bool,
    out_supp: bool,
) {
    list.push(FormatDefinition {
        extension: ext,
        display_name,
        mime_type,
        category,
        grade,
        field,
        is_input_supported: in_supp,
        is_output_supported: out_supp,
    });
}

fn data() -> &'static RegistryData {
    DATA.get_or_init(|| {
        let mut all = Vec::with_capacity(300);
        let n = SpecialistField::NONE;
        let raw = SpecialistField::RAW_PHOTOGRAPHY;
        let ddev = SpecialistField::DATA_AND_DEV;
        let td = SpecialistField::THREE_D_AND_GAME_DEV;
        let eb = SpecialistField::EBOOK_AND_PUBLISHING;
        let cad = SpecialistField::CAD_AND_VECTOR;
        let wf = SpecialistField::WEB_AND_FONTS;
        let leg = SpecialistField::LEGACY_AND_REGIONAL;

        // 1. RASTER & RAW
        reg(&mut all, "png", "PNG", "image/png", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "jpg", "JPEG", "image/jpeg", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "jpeg", "JPEG", "image/jpeg", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "webp", "WebP", "image/webp", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "gif", "GIF", "image/gif", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "bmp", "BMP", "image/bmp", FormatCategory::RasterAndRaw, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "tiff", "TIFF", "image/tiff", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "tif", "TIFF", "image/tiff", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "ico", "ICO", "image/x-icon", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "icns", "Apple Icon", "image/icns", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "avif", "AVIF", "image/avif", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "heic", "HEIC", "image/heic", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "heif", "HEIF", "image/heif", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, false);
        reg(&mut all, "jxl", "JPEG XL", "image/jxl", FormatCategory::RasterAndRaw, FormatGrade::General, n, true, true);
        reg(&mut all, "psd", "Photoshop", "image/vnd.adobe.photoshop", FormatCategory::RasterAndRaw, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "exr", "OpenEXR", "image/x-exr", FormatCategory::RasterAndRaw, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "hdr", "Radiance HDR", "image/vnd.radiance", FormatCategory::RasterAndRaw, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "tga", "TARGA", "image/x-tga", FormatCategory::RasterAndRaw, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "dds", "DirectDraw Surface", "image/x-dds", FormatCategory::RasterAndRaw, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "qoi", "Quite OK Image", "image/qoi", FormatCategory::RasterAndRaw, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "pcx", "Paintbrush", "image/x-pcx", FormatCategory::RasterAndRaw, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "wbmp", "Wireless BMP", "image/vnd.wap.wbmp", FormatCategory::RasterAndRaw, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "dng", "Adobe DNG", "image/x-adobe-dng", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, true);
        reg(&mut all, "cr2", "Canon RAW 2", "image/x-canon-cr2", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "cr3", "Canon RAW 3", "image/x-canon-cr3", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "nef", "Nikon NEF", "image/x-nikon-nef", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "arw", "Sony ARW", "image/x-sony-arw", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "rw2", "Panasonic RW2", "image/x-panasonic-rw2", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "orf", "Olympus ORF", "image/x-olympus-orf", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "pef", "Pentax PEF", "image/x-pentax-pef", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "raf", "Fujifilm RAF", "image/x-fujifilm-raf", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "srw", "Samsung SRW", "image/x-samsung-srw", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "x3f", "Sigma X3F", "image/x-sigma-x3f", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);
        reg(&mut all, "dcr", "Kodak DCR", "image/x-kodak-dcr", FormatCategory::RasterAndRaw, FormatGrade::Legacy, raw, true, false);
        reg(&mut all, "kdc", "Kodak KDC", "image/x-kodak-kdc", FormatCategory::RasterAndRaw, FormatGrade::Legacy, raw, true, false);
        reg(&mut all, "mrw", "Minolta MRW", "image/x-minolta-mrw", FormatCategory::RasterAndRaw, FormatGrade::Legacy, raw, true, false);
        reg(&mut all, "raw", "Raw Image", "image/x-panasonic-raw", FormatCategory::RasterAndRaw, FormatGrade::Specialist, raw, true, false);

        // 2. VECTOR
        reg(&mut all, "svg", "SVG", "image/svg+xml", FormatCategory::Vector, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "svgz", "Compressed SVG", "image/svg+xml", FormatCategory::Vector, FormatGrade::General, n, true, true);
        reg(&mut all, "ai", "Adobe Illustrator", "application/illustrator", FormatCategory::Vector, FormatGrade::General, cad, true, true);
        reg(&mut all, "eps", "Encapsulated PostScript", "application/postscript", FormatCategory::Vector, FormatGrade::General, cad, true, true);
        reg(&mut all, "wmf", "Windows Metafile", "image/wmf", FormatCategory::Vector, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "emf", "Enhanced Metafile", "image/emf", FormatCategory::Vector, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "cdr", "CorelDraw", "application/vnd.corel-draw", FormatCategory::Vector, FormatGrade::Specialist, cad, true, false);
        reg(&mut all, "cgm", "Computer Graphics Metafile", "image/cgm", FormatCategory::Vector, FormatGrade::Legacy, cad, true, true);
        reg(&mut all, "vsd", "Visio Drawing Legacy", "application/vnd.visio", FormatCategory::Vector, FormatGrade::Legacy, cad, true, false);
        reg(&mut all, "vsdx", "Visio Drawing", "application/vnd.ms-visio.drawing.main+xml", FormatCategory::Vector, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "xps", "XML Paper Specification", "application/vnd.ms-xpsdocument", FormatCategory::Vector, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "oxps", "Open XPS", "application/oxps", FormatCategory::Vector, FormatGrade::Specialist, cad, true, true);

        // 3. PDF
        reg(&mut all, "pdf", "PDF", "application/pdf", FormatCategory::Pdf, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "pdfa", "PDF/A-2b (Archivio ISO 19005 PA/Legale)", "application/pdf", FormatCategory::Pdf, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "fdf", "Forms Data Format", "application/vnd.fdf", FormatCategory::Pdf, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "xfdf", "XML Forms Data", "application/vnd.adobe.xfdf", FormatCategory::Pdf, FormatGrade::Specialist, ddev, true, true);

        // 4. DOCUMENT & EMAIL
        reg(&mut all, "docx", "Word Document", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", FormatCategory::DocumentAndEmail, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "odt", "OpenDocument Text", "application/vnd.oasis.opendocument.text", FormatCategory::DocumentAndEmail, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "rtf", "Rich Text Format", "application/rtf", FormatCategory::DocumentAndEmail, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "doc", "Word 97-2003", "application/msword", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);
        reg(&mut all, "pages", "Apple Pages", "application/vnd.apple.pages", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, false);
        reg(&mut all, "ott", "OpenDocument Template", "application/vnd.oasis.opendocument.text-template", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);
        reg(&mut all, "dotx", "Word Template", "application/vnd.openxmlformats-officedocument.wordprocessingml.template", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);
        reg(&mut all, "dot", "Word Template Legacy", "application/msword", FormatCategory::DocumentAndEmail, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "docm", "Word Macro-Enabled", "application/vnd.ms-word.document.macroenabled.12", FormatCategory::DocumentAndEmail, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "wps", "Works Document", "application/vnd.ms-works", FormatCategory::DocumentAndEmail, FormatGrade::Legacy, leg, true, false);
        reg(&mut all, "wpd", "WordPerfect", "application/wordperfect", FormatCategory::DocumentAndEmail, FormatGrade::Legacy, leg, true, false);
        reg(&mut all, "abw", "AbiWord", "application/x-abiword", FormatCategory::DocumentAndEmail, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "sxw", "OpenOffice Writer Legacy", "application/vnd.sun.xml.writer", FormatCategory::DocumentAndEmail, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "eml", "Email Message", "message/rfc822", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);
        reg(&mut all, "msg", "Outlook Message", "application/vnd.ms-outlook", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);
        reg(&mut all, "mbox", "Mailbox Storage", "application/mbox", FormatCategory::DocumentAndEmail, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "pst", "Outlook PST", "application/vnd.ms-outlook-pst", FormatCategory::DocumentAndEmail, FormatGrade::Specialist, ddev, true, false);
        reg(&mut all, "vcf", "vCard Contact", "text/vcard", FormatCategory::DocumentAndEmail, FormatGrade::General, n, true, true);

        // 5. HWP
        reg(&mut all, "hwp", "Hangul Word Processor", "application/x-hwp", FormatCategory::Hwp, FormatGrade::General, leg, true, true);
        reg(&mut all, "hwpx", "Hangul Open Word", "application/hwp+xml", FormatCategory::Hwp, FormatGrade::General, leg, true, true);
        reg(&mut all, "hwt", "Hangul Template", "application/x-hwt", FormatCategory::Hwp, FormatGrade::Specialist, leg, true, true);
        reg(&mut all, "hwtx", "Hangul Open Template", "application/hwt+xml", FormatCategory::Hwp, FormatGrade::Specialist, leg, true, true);
        reg(&mut all, "hml", "Hangul Markup", "text/x-hml", FormatCategory::Hwp, FormatGrade::Specialist, leg, true, true);

        // 6. SPREADSHEET
        reg(&mut all, "xlsx", "Excel Workbook", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", FormatCategory::Spreadsheet, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "ods", "OpenDocument Spreadsheet", "application/vnd.oasis.opendocument.spreadsheet", FormatCategory::Spreadsheet, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "xls", "Excel 97-2003", "application/vnd.ms-excel", FormatCategory::Spreadsheet, FormatGrade::General, n, true, true);
        reg(&mut all, "xlsm", "Excel Macro-Enabled", "application/vnd.ms-excel.sheet.macroenabled.12", FormatCategory::Spreadsheet, FormatGrade::General, n, true, true);
        reg(&mut all, "xltx", "Excel Template", "application/vnd.openxmlformats-officedocument.spreadsheetml.template", FormatCategory::Spreadsheet, FormatGrade::General, n, true, true);
        reg(&mut all, "xlt", "Excel Template Legacy", "application/vnd.ms-excel", FormatCategory::Spreadsheet, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "xlsb", "Excel Binary", "application/vnd.ms-excel.sheet.binary.macroenabled.12", FormatCategory::Spreadsheet, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "numbers", "Apple Numbers", "application/vnd.apple.numbers", FormatCategory::Spreadsheet, FormatGrade::General, n, true, false);
        reg(&mut all, "dif", "Data Interchange Format", "video/x-dv", FormatCategory::Spreadsheet, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "sxc", "OpenOffice Calc Legacy", "application/vnd.sun.xml.calc", FormatCategory::Spreadsheet, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "ots", "OpenDocument Spreadsheet Template", "application/vnd.oasis.opendocument.spreadsheet-template", FormatCategory::Spreadsheet, FormatGrade::General, n, true, true);
        reg(&mut all, "fods", "Flat OpenDocument Spreadsheet", "application/vnd.oasis.opendocument.spreadsheet-flat-xml", FormatCategory::Spreadsheet, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "dbf", "dBase Database", "application/x-dbf", FormatCategory::Spreadsheet, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "prn", "Lotus Formatted Text", "text/prn", FormatCategory::Spreadsheet, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "slk", "SYLK Symbolic Link", "text/sylk", FormatCategory::Spreadsheet, FormatGrade::Legacy, ddev, true, true);

        // 7. PRESENTATION
        reg(&mut all, "pptx", "PowerPoint Presentation", "application/vnd.openxmlformats-officedocument.presentationml.presentation", FormatCategory::Presentation, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "odp", "OpenDocument Presentation", "application/vnd.oasis.opendocument.presentation", FormatCategory::Presentation, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "ppt", "PowerPoint 97-2003", "application/vnd.ms-powerpoint", FormatCategory::Presentation, FormatGrade::General, n, true, true);
        reg(&mut all, "ppsx", "PowerPoint Slide Show", "application/vnd.openxmlformats-officedocument.presentationml.slideshow", FormatCategory::Presentation, FormatGrade::General, n, true, true);
        reg(&mut all, "potx", "PowerPoint Template", "application/vnd.openxmlformats-officedocument.presentationml.template", FormatCategory::Presentation, FormatGrade::General, n, true, true);
        reg(&mut all, "pps", "PowerPoint Show Legacy", "application/vnd.ms-powerpoint", FormatCategory::Presentation, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "pot", "PowerPoint Template Legacy", "application/vnd.ms-powerpoint", FormatCategory::Presentation, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "pptm", "PowerPoint Macro-Enabled", "application/vnd.ms-powerpoint.presentation.macroenabled.12", FormatCategory::Presentation, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "key", "Apple Keynote", "application/vnd.apple.keynote", FormatCategory::Presentation, FormatGrade::General, n, true, false);
        reg(&mut all, "sxi", "OpenOffice Impress Legacy", "application/vnd.sun.xml.impress", FormatCategory::Presentation, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "otp", "OpenDocument Presentation Template", "application/vnd.oasis.opendocument.presentation-template", FormatCategory::Presentation, FormatGrade::General, n, true, true);
        reg(&mut all, "fodp", "Flat OpenDocument Presentation", "application/vnd.oasis.opendocument.presentation-flat-xml", FormatCategory::Presentation, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "sdd", "StarOffice Impress", "application/vnd.stardivision.impress", FormatCategory::Presentation, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "odpz", "Zipped ODP", "application/vnd.oasis.opendocument.presentation", FormatCategory::Presentation, FormatGrade::Specialist, ddev, true, true);

        // 8. TEXT & MARKUP
        reg(&mut all, "txt", "Plain Text", "text/plain", FormatCategory::TextAndMarkup, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "md", "Markdown", "text/markdown", FormatCategory::TextAndMarkup, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "markdown", "Markdown", "text/markdown", FormatCategory::TextAndMarkup, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "html", "HTML Document", "text/html", FormatCategory::TextAndMarkup, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "htm", "HTML Document", "text/html", FormatCategory::TextAndMarkup, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "xhtml", "XHTML Document", "application/xhtml+xml", FormatCategory::TextAndMarkup, FormatGrade::General, n, true, true);
        reg(&mut all, "rst", "reStructuredText", "text/x-rst", FormatCategory::TextAndMarkup, FormatGrade::General, n, true, true);
        reg(&mut all, "adoc", "AsciiDoc", "text/asciidoc", FormatCategory::TextAndMarkup, FormatGrade::General, n, true, true);
        reg(&mut all, "asciidoc", "AsciiDoc", "text/asciidoc", FormatCategory::TextAndMarkup, FormatGrade::General, n, true, true);
        reg(&mut all, "tex", "LaTeX Source", "application/x-tex", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "latex", "LaTeX Source", "application/x-latex", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "ltx", "LaTeX File", "application/x-tex", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "org", "Emacs Org Mode", "text/x-org", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "man", "Unix Manual Page", "text/troff", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "1", "Man Section 1", "text/troff", FormatCategory::TextAndMarkup, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "log", "Log File", "text/plain", FormatCategory::TextAndMarkup, FormatGrade::General, n, true, true);

        // 9. DATA & CONFIG
        reg(&mut all, "json", "JSON", "application/json", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "yaml", "YAML", "application/yaml", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "yml", "YAML", "application/yaml", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "xml", "XML", "application/xml", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "csv", "Comma-Separated Values", "text/csv", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "tsv", "Tab-Separated Values", "text/tab-separated-values", FormatCategory::DataAndConfig, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "toml", "TOML", "application/toml", FormatCategory::DataAndConfig, FormatGrade::General, n, true, true);
        reg(&mut all, "ini", "Configuration File", "text/plain", FormatCategory::DataAndConfig, FormatGrade::General, n, true, true);
        reg(&mut all, "env", "Environment Variables", "text/plain", FormatCategory::DataAndConfig, FormatGrade::General, n, true, true);
        reg(&mut all, "jsonl", "JSON Lines", "application/x-jsonlines", FormatCategory::DataAndConfig, FormatGrade::General, ddev, true, true);
        reg(&mut all, "ndjson", "Newline Delimited JSON", "application/x-ndjson", FormatCategory::DataAndConfig, FormatGrade::General, ddev, true, true);
        reg(&mut all, "bson", "Binary JSON", "application/bson", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "cbor", "CBOR", "application/cbor", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "msgpack", "MessagePack", "application/x-msgpack", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "proto", "Protocol Buffers", "text/x-protobuf", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "properties", "Java Properties", "text/x-java-properties", FormatCategory::DataAndConfig, FormatGrade::General, ddev, true, true);
        reg(&mut all, "plist", "Apple Property List", "application/x-plist", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "reg", "Windows Registry File", "text/plain", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "sql", "SQL Script / Dump", "application/sql", FormatCategory::DataAndConfig, FormatGrade::General, ddev, true, true);
        reg(&mut all, "parquet", "Apache Parquet", "application/vnd.apache.parquet", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "feather", "Apache Feather", "application/x-feather", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "avro", "Apache Avro", "application/avro", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "kdl", "KDL Document", "text/plain", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "hcl", "HashiCorp HCL", "text/plain", FormatCategory::DataAndConfig, FormatGrade::Specialist, ddev, true, true);

        // 10. EBOOK & COMIC
        reg(&mut all, "epub", "EPUB", "application/epub+zip", FormatCategory::EbookAndComic, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "mobi", "Mobipocket", "application/x-mobipocket-ebook", FormatCategory::EbookAndComic, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "azw3", "Kindle Format 8", "application/vnd.amazon.ebook", FormatCategory::EbookAndComic, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "cbz", "Comic Book ZIP", "application/vnd.comicbook+zip", FormatCategory::EbookAndComic, FormatGrade::General, eb, true, true);
        reg(&mut all, "cbr", "Comic Book RAR", "application/vnd.comicbook-rar", FormatCategory::EbookAndComic, FormatGrade::General, eb, true, true);
        reg(&mut all, "cbt", "Comic Book TAR", "application/x-cbt", FormatCategory::EbookAndComic, FormatGrade::Specialist, eb, true, true);
        reg(&mut all, "cb7", "Comic Book 7Z", "application/x-cb7", FormatCategory::EbookAndComic, FormatGrade::Specialist, eb, true, true);
        reg(&mut all, "fb2", "FictionBook 2", "application/x-fictionbook+xml", FormatCategory::EbookAndComic, FormatGrade::General, eb, true, true);
        reg(&mut all, "djvu", "DjVu Document", "image/vnd.djvu", FormatCategory::EbookAndComic, FormatGrade::Specialist, eb, true, true);
        reg(&mut all, "azw", "Kindle AZW", "application/vnd.amazon.ebook", FormatCategory::EbookAndComic, FormatGrade::General, eb, true, true);
        reg(&mut all, "prc", "Palm Resource", "application/x-mobipocket-ebook", FormatCategory::EbookAndComic, FormatGrade::Legacy, eb, true, true);
        reg(&mut all, "lit", "Microsoft Reader", "application/x-ms-reader", FormatCategory::EbookAndComic, FormatGrade::Legacy, eb, true, false);
        reg(&mut all, "chm", "Compiled HTML Help", "application/vnd.ms-htmlhelp", FormatCategory::EbookAndComic, FormatGrade::Legacy, leg, true, false);
        reg(&mut all, "ibooks", "Apple iBooks", "application/x-ibooks+zip", FormatCategory::EbookAndComic, FormatGrade::Specialist, eb, true, false);

        // 11. VIDEO
        reg(&mut all, "mp4", "MP4 Video", "video/mp4", FormatCategory::Video, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "mkv", "Matroska Video", "video/x-matroska", FormatCategory::Video, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "webm", "WebM Video", "video/webm", FormatCategory::Video, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "mov", "QuickTime Video", "video/quicktime", FormatCategory::Video, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "avi", "Audio Video Interleave", "video/x-msvideo", FormatCategory::Video, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "wmv", "Windows Media Video", "video/x-ms-wmv", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "flv", "Flash Video", "video/x-flv", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "m4v", "Apple Video", "video/x-m4v", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "mpg", "MPEG Video", "video/mpeg", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "mpeg", "MPEG Video", "video/mpeg", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "ts", "MPEG Transport Stream", "video/mp2t", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "m2ts", "BDAV MPEG-2 TS", "video/mp2t", FormatCategory::Video, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "3gp", "3GPP Multimedia", "video/3gpp", FormatCategory::Video, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "3g2", "3GPP2 Multimedia", "video/3gpp2", FormatCategory::Video, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "ogv", "Ogg Theora Video", "video/ogg", FormatCategory::Video, FormatGrade::General, n, true, true);
        reg(&mut all, "vob", "DVD Video Object", "video/x-ms-vob", FormatCategory::Video, FormatGrade::Legacy, n, true, false);
        reg(&mut all, "rm", "RealMedia", "application/vnd.rn-realmedia", FormatCategory::Video, FormatGrade::Legacy, n, true, false);
        reg(&mut all, "rmvb", "RealMedia Variable Bitrate", "application/vnd.rn-realmedia-vbr", FormatCategory::Video, FormatGrade::Legacy, n, true, false);
        reg(&mut all, "asf", "Advanced Systems Format", "video/x-ms-asf", FormatCategory::Video, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "mxf", "Material Exchange Format", "application/mxf", FormatCategory::Video, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "divx", "DivX Video", "video/divx", FormatCategory::Video, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "f4v", "Flash MP4 Video", "video/x-f4v", FormatCategory::Video, FormatGrade::Legacy, n, true, true);

        // 12. AUDIO
        reg(&mut all, "mp3", "MP3 Audio", "audio/mpeg", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "wav", "Waveform Audio", "audio/wav", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "flac", "Free Lossless Audio", "audio/flac", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "ogg", "Ogg Vorbis Audio", "audio/ogg", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "m4a", "MPEG-4 Audio", "audio/mp4", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "aac", "Advanced Audio Coding", "audio/aac", FormatCategory::Audio, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "wma", "Windows Media Audio", "audio/x-ms-wma", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "opus", "Opus Audio", "audio/opus", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "aiff", "Audio Interchange File", "audio/aiff", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "aif", "Audio Interchange File", "audio/aiff", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "alac", "Apple Lossless", "audio/alac", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "caf", "Core Audio Format", "audio/x-caf", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "ape", "Monkey's Audio", "audio/x-ape", FormatCategory::Audio, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "ac3", "Dolby Digital AC-3", "audio/ac3", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "dts", "DTS Audio", "audio/vnd.dts", FormatCategory::Audio, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "amr", "Adaptive Multi-Rate", "audio/amr", FormatCategory::Audio, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "mka", "Matroska Audio", "audio/x-matroska", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "mid", "MIDI File", "audio/midi", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "midi", "MIDI File", "audio/midi", FormatCategory::Audio, FormatGrade::General, n, true, true);
        reg(&mut all, "mod", "Amiga Tracker Module", "audio/x-mod", FormatCategory::Audio, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "xm", "FastTracker 2 Extended Module", "audio/x-xm", FormatCategory::Audio, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "it", "Impulse Tracker Module", "audio/x-it", FormatCategory::Audio, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "s3m", "Scream Tracker 3 Module", "audio/x-s3m", FormatCategory::Audio, FormatGrade::Legacy, leg, true, true);
        reg(&mut all, "ra", "RealAudio", "audio/x-pn-realaudio", FormatCategory::Audio, FormatGrade::Legacy, n, true, false);
        reg(&mut all, "voc", "Creative Voice", "audio/x-voc", FormatCategory::Audio, FormatGrade::Legacy, n, true, true);

        // 13. SUBTITLE
        reg(&mut all, "srt", "SubRip Subtitle", "application/x-subrip", FormatCategory::Subtitle, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "vtt", "WebVTT", "text/vtt", FormatCategory::Subtitle, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "ass", "Advanced SubStation Alpha", "text/x-ass", FormatCategory::Subtitle, FormatGrade::General, n, true, true);
        reg(&mut all, "ssa", "SubStation Alpha", "text/x-ssa", FormatCategory::Subtitle, FormatGrade::General, n, true, true);
        reg(&mut all, "sub", "MicroDVD Subtitle", "text/x-microdvd", FormatCategory::Subtitle, FormatGrade::General, n, true, true);
        reg(&mut all, "sbv", "YouTube Subtitle", "text/plain", FormatCategory::Subtitle, FormatGrade::General, n, true, true);
        reg(&mut all, "lrc", "Timed Lyric File", "text/plain", FormatCategory::Subtitle, FormatGrade::General, n, true, true);
        reg(&mut all, "ttml", "Timed Text Markup", "application/ttml+xml", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "dfxp", "Distribution Format Exchange", "application/ttaf+xml", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "smi", "SAMI Captioning", "application/smil+xml", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "sami", "SAMI Captioning", "application/smil+xml", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "idx", "VobSub Index", "text/plain", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "sup", "Blu-ray PGS Subtitle", "application/x-pgs", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, false);
        reg(&mut all, "usf", "Universal Subtitle Format", "application/xml", FormatCategory::Subtitle, FormatGrade::Specialist, n, true, true);

        // 14. ARCHIVE & DISK
        reg(&mut all, "zip", "ZIP Archive", "application/zip", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "7z", "7-Zip Archive", "application/x-7z-compressed", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "rar", "RAR Archive", "application/vnd.rar", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, false);
        reg(&mut all, "tar", "Tape Archive", "application/x-tar", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "gz", "GZip Archive", "application/gzip", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "bz2", "BZip2 Archive", "application/x-bzip2", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "xz", "XZ Archive", "application/x-xz", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "tgz", "TAR GZ Archive", "application/gzip", FormatCategory::ArchiveAndDisk, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "tbz2", "TAR BZ2 Archive", "application/x-bzip2", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "txz", "TAR XZ Archive", "application/x-xz", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "zst", "Zstandard Archive", "application/zstd", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "lzma", "LZMA Archive", "application/x-lzma", FormatCategory::ArchiveAndDisk, FormatGrade::General, n, true, true);
        reg(&mut all, "iso", "ISO 9660 Disk Image", "application/x-iso9660-image", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "img", "Raw Disk Image", "application/octet-stream", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "vhd", "Virtual Hard Disk", "application/x-vhd", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, false);
        reg(&mut all, "vhdx", "Virtual Hard Disk v2", "application/x-vhdx", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, false);
        reg(&mut all, "cab", "Windows Cabinet", "application/vnd.ms-cab-compressed", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "arj", "ARJ Archive", "application/x-arj", FormatCategory::ArchiveAndDisk, FormatGrade::Legacy, n, true, true);
        reg(&mut all, "cpio", "CPIO Archive", "application/x-cpio", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "rpm", "Red Hat Package", "application/x-rpm", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, false);
        reg(&mut all, "deb", "Debian Package", "application/vnd.debian.binary-package", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, false);
        reg(&mut all, "dmg", "Apple Disk Image", "application/x-apple-diskimage", FormatCategory::ArchiveAndDisk, FormatGrade::Specialist, n, true, false);

        // 15. CAD
        reg(&mut all, "dxf", "Drawing Exchange Format", "image/vnd.dxf", FormatCategory::Cad, FormatGrade::Everyday, cad, true, true);
        reg(&mut all, "dwg", "AutoCAD Drawing", "image/vnd.dwg", FormatCategory::Cad, FormatGrade::General, cad, true, true);
        reg(&mut all, "step", "STEP 3D CAD", "application/step", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "stp", "STEP 3D CAD", "application/step", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "iges", "IGES CAD", "model/iges", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "igs", "IGES CAD", "model/iges", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "brep", "OpenCASCADE BRep", "application/x-brep", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "sat", "ACIS SAT", "application/x-sat", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "x_t", "Parasolid Text", "application/x-parasolid", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "x_b", "Parasolid Binary", "application/x-parasolid", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "dwf", "Design Web Format", "model/vnd.dwf", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "ifc", "Industry Foundation Classes (BIM)", "application/x-step", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "gerber", "Gerber PCB Data", "application/vnd.gerber", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);
        reg(&mut all, "gbr", "Gerber PCB Data", "application/vnd.gerber", FormatCategory::Cad, FormatGrade::Specialist, cad, true, true);

        // 16. MODEL 3D
        reg(&mut all, "stl", "Stereolithography (3D Print)", "model/stl", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "obj", "Wavefront 3D Object", "model/obj", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "glb", "Binary glTF", "model/gltf-binary", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "gltf", "glTF 3D Scene", "model/gltf+json", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "ply", "Polygon File Format", "model/ply", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "3mf", "3D Manufacturing Format", "model/3mf", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "fbx", "Autodesk Filmbox", "application/octet-stream", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "dae", "Collada Digital Asset", "model/vnd.collada+xml", FormatCategory::Model3D, FormatGrade::Everyday, td, true, true);
        reg(&mut all, "blend", "Blender 3D Scene", "application/x-blender", FormatCategory::Model3D, FormatGrade::Specialist, td, true, false);
        reg(&mut all, "usd", "Universal Scene Description", "model/vnd.usd", FormatCategory::Model3D, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "usdz", "Zipped USD (AR)", "model/vnd.usdz+zip", FormatCategory::Model3D, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "x3d", "Extensible 3D", "model/x3d+xml", FormatCategory::Model3D, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "wrl", "VRML 2.0 World", "model/vrml", FormatCategory::Model3D, FormatGrade::Legacy, td, true, true);
        reg(&mut all, "vrml", "VRML World", "model/vrml", FormatCategory::Model3D, FormatGrade::Legacy, td, true, true);
        reg(&mut all, "ase", "ASCII Scene Export", "text/plain", FormatCategory::Model3D, FormatGrade::Legacy, td, true, true);
        reg(&mut all, "abc", "Alembic 3D Cache", "application/x-alembic", FormatCategory::Model3D, FormatGrade::Specialist, td, true, true);
        reg(&mut all, "lwo", "LightWave 3D Object", "image/x-lwo", FormatCategory::Model3D, FormatGrade::Legacy, td, true, true);
        reg(&mut all, "off", "Object File Format", "model/off", FormatCategory::Model3D, FormatGrade::Specialist, td, true, true);

        // 17. FONT
        reg(&mut all, "ttf", "TrueType Font", "font/ttf", FormatCategory::Font, FormatGrade::Everyday, wf, true, true);
        reg(&mut all, "otf", "OpenType Font", "font/otf", FormatCategory::Font, FormatGrade::Everyday, wf, true, true);
        reg(&mut all, "woff", "Web Open Font Format", "font/woff", FormatCategory::Font, FormatGrade::Everyday, wf, true, true);
        reg(&mut all, "woff2", "Web Open Font Format 2", "font/woff2", FormatCategory::Font, FormatGrade::Everyday, wf, true, true);
        reg(&mut all, "eot", "Embedded OpenType", "application/vnd.ms-fontobject", FormatCategory::Font, FormatGrade::General, wf, true, true);
        reg(&mut all, "ttc", "TrueType Collection", "font/collection", FormatCategory::Font, FormatGrade::Specialist, wf, true, true);
        reg(&mut all, "pfa", "PostScript Font ASCII", "application/x-font-type1", FormatCategory::Font, FormatGrade::Legacy, wf, true, true);
        reg(&mut all, "pfb", "PostScript Font Binary", "application/x-font-type1", FormatCategory::Font, FormatGrade::Legacy, wf, true, true);
        reg(&mut all, "afm", "Adobe Font Metrics", "application/x-font-afm", FormatCategory::Font, FormatGrade::Legacy, wf, true, true);
        reg(&mut all, "dfont", "Mac OS X Data Fork Font", "application/x-dfont", FormatCategory::Font, FormatGrade::Legacy, wf, true, true);
        reg(&mut all, "bdf", "Bitmap Distribution Format", "application/x-font-bdf", FormatCategory::Font, FormatGrade::Legacy, wf, true, true);
        reg(&mut all, "ufo", "Unified Font Object", "application/x-ufo", FormatCategory::Font, FormatGrade::Specialist, wf, true, true);

        // 18. GEOSPATIAL
        reg(&mut all, "gpx", "GPS Exchange Format", "application/gpx+xml", FormatCategory::Geospatial, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "kml", "Keyhole Markup Language", "application/vnd.google-earth.kml+xml", FormatCategory::Geospatial, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "kmz", "Compressed KML", "application/vnd.google-earth.kmz", FormatCategory::Geospatial, FormatGrade::Everyday, n, true, true);
        reg(&mut all, "geojson", "GeoJSON", "application/geo+json", FormatCategory::Geospatial, FormatGrade::Everyday, ddev, true, true);
        reg(&mut all, "shp", "ESRI Shapefile", "application/x-shapefile", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "shx", "ESRI Shape Index", "application/x-shapefile", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "gml", "Geography Markup Language", "application/gml+xml", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "osm", "OpenStreetMap XML", "application/x-openstreetmap+xml", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "pbf", "OpenStreetMap Protobuf", "application/x-protobuf", FormatCategory::Geospatial, FormatGrade::Specialist, ddev, true, true);
        reg(&mut all, "tab", "MapInfo Table", "application/x-mapinfo-tab", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "mif", "MapInfo Interchange Format", "application/x-mapinfo-mif", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "dem", "Digital Elevation Model", "application/octet-stream", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "geotiff", "GeoTIFF Dataset", "image/tiff", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "gpkg", "OGC GeoPackage", "application/geopackage+sqlite3", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);
        reg(&mut all, "fit", "Garmin Flexible Training", "application/octet-stream", FormatCategory::Geospatial, FormatGrade::Specialist, n, true, true);

        let mut by_ext = HashMap::with_capacity(all.len());
        let mut by_cat: HashMap<FormatCategory, Vec<usize>> = HashMap::new();
        for cat in FormatCategory::ALL {
            by_cat.insert(*cat, Vec::new());
        }
        for (idx, def) in all.iter().enumerate() {
            by_ext.insert(def.extension, idx);
            if let Some(vec) = by_cat.get_mut(&def.category) {
                vec.push(idx);
            }
        }
        RegistryData { all, by_ext, by_cat }
    })
}

impl FormatRegistry {
    pub fn count() -> usize {
        data().all.len()
    }

    pub fn all() -> &'static [FormatDefinition] {
        &data().all
    }

    pub fn find(ext_or_path: &str) -> Option<&'static FormatDefinition> {
        let trimmed = ext_or_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let ext = Path::new(trimmed)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(trimmed);
        let norm = ext.trim_start_matches('.').to_ascii_lowercase();
        data().by_ext.get(norm.as_str()).map(|&i| &data().all[i])
    }

    pub fn get_by_category(category: FormatCategory) -> Vec<&'static FormatDefinition> {
        let d = data();
        d.by_cat
            .get(&category)
            .map(|idxs| idxs.iter().map(|&i| &d.all[i]).collect())
            .unwrap_or_default()
    }

    pub fn get_visible_targets(
        category: FormatCategory,
        max_grade: FormatGrade,
        enabled_fields: SpecialistField,
    ) -> Vec<&'static FormatDefinition> {
        Self::get_by_category(category)
            .into_iter()
            .filter(|f| f.is_output_supported && f.is_visible_in_wheel(max_grade, enabled_fields))
            .collect()
    }

    pub fn is_visible_in_wheel_for_source(
        target: &FormatDefinition,
        user_max_grade: FormatGrade,
        user_enabled_fields: SpecialistField,
        unlocked_categories: &HashSet<FormatCategory>,
        unlocked_fields: SpecialistField,
    ) -> bool {
        if !target.is_output_supported {
            return false;
        }
        let contextually_unlocked = unlocked_categories.contains(&target.category)
            || (!target.field.is_empty() && unlocked_fields.intersects(target.field));
        if contextually_unlocked {
            let effective_max = std::cmp::max(user_max_grade, FormatGrade::Specialist);
            return target.grade <= effective_max;
        }
        target.is_visible_in_wheel(user_max_grade, user_enabled_fields)
    }

    pub fn canonical_extension(extension: &str) -> String {
        let norm = extension.trim().trim_start_matches('.').to_ascii_lowercase();
        match norm.as_str() {
            "jpeg" => "jpg".to_string(),
            "tif" => "tiff".to_string(),
            "markdown" => "md".to_string(),
            "htm" => "html".to_string(),
            "yml" => "yaml".to_string(),
            "asciidoc" => "adoc".to_string(),
            "aif" => "aiff".to_string(),
            "heif" => "heic".to_string(),
            _ => norm,
        }
    }

    pub fn get_wheel_short_label(extension: &str) -> String {
        let norm = extension.trim().trim_start_matches('.').to_ascii_lowercase();
        if norm.is_empty() {
            return String::new();
        }
        let canonical = Self::canonical_extension(&norm);
        match canonical.as_str() {
            "pdfa" => "PDF/A".to_string(),
            "jpg" => "JPG".to_string(),
            "tiff" => "TIFF".to_string(),
            "md" => "MD".to_string(),
            "html" => "HTML".to_string(),
            "yaml" => "YAML".to_string(),
            "adoc" => "ADOC".to_string(),
            "geojson" => "GJSON".to_string(),
            "geotiff" => "GTIFF".to_string(),
            "torrent" => "TORR".to_string(),
            other => {
                let upper = other.to_ascii_uppercase();
                upper.chars().take(6).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_all_core_and_specialist_formats() {
        assert!(FormatRegistry::count() >= 280);
        assert_eq!(FormatRegistry::find("photo.JPEG").unwrap().extension, "jpeg");
        assert_eq!(FormatRegistry::canonical_extension("markdown"), "md");
        assert_eq!(FormatRegistry::get_wheel_short_label("pdfa"), "PDF/A");
        assert_eq!(FormatRegistry::get_wheel_short_label("geojson"), "GJSON");
    }
}
