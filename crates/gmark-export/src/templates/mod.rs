// @author kongweiguang

//! Pure-domain structured export templates for HTML, Chromium PDF, and Typst rendering.
//!
//! Templates are strictly declarative override structs — no arbitrary Typst preamble code,
//! no raw HTML wrappers, and no scripts are permitted.

mod registry;
mod types;
mod validate;

pub use registry::ExportTemplateRegistry;
pub use types::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportTemplateDiagnostic, ExportTemplateDiagnosticSeverity,
    ExportTemplatePack, ExportTemplatePaperSize, ExportTemplateSummary, ExportTemplateTarget,
    HtmlTemplateConfig, MAX_TEMPLATE_CUSTOM_CSS_BYTES, MAX_TEMPLATE_HEADING_NUMBERING_CHARS,
    MAX_TEMPLATE_ID_BYTES, MAX_TEMPLATE_TEXT_CHARS, ResolvedExportTemplate, TypstTemplateConfig,
};
pub use validate::{
    parse_hex_color, validate_custom_css, validate_export_template, validate_heading_numbering,
    validate_hex_color, validate_template_id,
};
