// @author kongweiguang

//! Typst paper-size adapters for [`gmark_config::export_contract::ExportTemplatePaperSize`].

pub use gmark_config::export_contract::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportTemplateDiagnostic, ExportTemplateDiagnosticSeverity,
    ExportTemplatePack, ExportTemplatePaperSize, ExportTemplateRegistry, ExportTemplateSummary,
    ExportTemplateTarget, HtmlTemplateConfig, MAX_TEMPLATE_CUSTOM_CSS_BYTES,
    MAX_TEMPLATE_HEADING_NUMBERING_CHARS, MAX_TEMPLATE_ID_BYTES, MAX_TEMPLATE_TEXT_CHARS,
    ResolvedExportTemplate, TypstTemplateConfig, parse_hex_color, validate_custom_css,
    validate_export_template, validate_heading_numbering, validate_hex_color, validate_template_id,
};
use gmark_typst::TypstPaperSize;

/// Converts a backend-neutral [`ExportTemplatePaperSize`] into [`TypstPaperSize`].
#[must_use]
pub const fn export_paper_size_to_typst(paper_size: ExportTemplatePaperSize) -> TypstPaperSize {
    match paper_size {
        ExportTemplatePaperSize::A4 => TypstPaperSize::A4,
        ExportTemplatePaperSize::Letter => TypstPaperSize::Letter,
        ExportTemplatePaperSize::A5 => TypstPaperSize::A5,
    }
}

/// Converts a [`TypstPaperSize`] into a backend-neutral [`ExportTemplatePaperSize`].
#[must_use]
pub const fn export_paper_size_from_typst(paper_size: TypstPaperSize) -> ExportTemplatePaperSize {
    match paper_size {
        TypstPaperSize::A4 => ExportTemplatePaperSize::A4,
        TypstPaperSize::Letter => ExportTemplatePaperSize::Letter,
        TypstPaperSize::A5 => ExportTemplatePaperSize::A5,
    }
}
