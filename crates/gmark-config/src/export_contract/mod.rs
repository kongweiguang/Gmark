// @author kongweiguang

//! UI- and backend-independent export theme tokens and declarative export template contracts.
//!
//! Shared between `gmark-ui` (theme projection and template pack loading) and `gmark-export`
//! (HTML/Chromium/Typst rendering) so `gmark-ui` never depends on the heavy export engine.

mod registry;
mod theme;
mod types;
mod validate;

pub use registry::ExportTemplateRegistry;
pub use theme::{
    ExportColor, ExportColorScheme, ExportFontWeight, ExportTheme, ExportThemeColors,
    ExportThemeDimensions, ExportThemeTypography, sanitize_css_font_family,
};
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
