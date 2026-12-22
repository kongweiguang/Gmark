// @author kongweiguang

//! Value types for declarative, injection-safe export templates.

use gmark_typst::TypstPaperSize;

/// Schema version supported by [`ExportTemplatePack`].
pub const EXPORT_TEMPLATE_SCHEMA_VERSION: u32 = 1;
/// Maximum byte length allowed for a template identifier.
pub const MAX_TEMPLATE_ID_BYTES: usize = 64;
/// Maximum character length allowed for plain-text header/footer fields.
pub const MAX_TEMPLATE_TEXT_CHARS: usize = 200;
/// Maximum byte length allowed for validated `custom_css` overrides (32 KiB).
pub const MAX_TEMPLATE_CUSTOM_CSS_BYTES: usize = 32 * 1024;
/// Maximum character length allowed for Typst `heading_numbering` patterns.
pub const MAX_TEMPLATE_HEADING_NUMBERING_CHARS: usize = 16;

/// Target export pipelines to which a template applies.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportTemplateTarget {
    /// Applies only to standalone HTML and Chromium PDF exports.
    Html,
    /// Applies only to Typst PDF, PNG, and `.typ` source exports.
    Typst,
    /// Applies to both HTML/Chromium and Typst export pipelines.
    #[default]
    Both,
}

impl ExportTemplateTarget {
    /// Returns `true` when this target enables HTML / Chromium template overrides.
    #[must_use]
    pub const fn supports_html(self) -> bool {
        matches!(self, Self::Html | Self::Both)
    }

    /// Returns `true` when this target enables Typst template overrides.
    #[must_use]
    pub const fn supports_typst(self) -> bool {
        matches!(self, Self::Typst | Self::Both)
    }
}

/// Shared paper size vocabulary unifying CSS `@page`, Chromium CDP inch dimensions, and Typst.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportTemplatePaperSize {
    /// ISO A4 (210mm × 297mm).
    #[default]
    A4,
    /// US Letter (8.5in × 11in).
    Letter,
    /// ISO A5 (148mm × 210mm).
    A5,
}

impl ExportTemplatePaperSize {
    /// Returns the official Typst `page(paper: ...)` identifier string.
    #[must_use]
    pub const fn typst_paper_name(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::Letter => "us-letter",
            Self::A5 => "a5",
        }
    }

    /// Returns the CSS `@page { size: ... }` keyword.
    #[must_use]
    pub const fn css_size(self) -> &'static str {
        match self {
            Self::A4 => "A4",
            Self::Letter => "letter",
            Self::A5 => "A5",
        }
    }

    /// Returns `(width_inches, height_inches)` for Chromium `PrintToPdfParams`.
    #[must_use]
    pub const fn inches(self) -> (f64, f64) {
        match self {
            Self::A4 => (8.27, 11.69),
            Self::Letter => (8.5, 11.0),
            Self::A5 => (5.83, 8.27),
        }
    }

    /// Converts into [`TypstPaperSize`].
    #[must_use]
    pub const fn to_typst_paper_size(self) -> TypstPaperSize {
        match self {
            Self::A4 => TypstPaperSize::A4,
            Self::Letter => TypstPaperSize::Letter,
            Self::A5 => TypstPaperSize::A5,
        }
    }

    /// Converts from [`TypstPaperSize`].
    #[must_use]
    pub const fn from_typst_paper_size(paper_size: TypstPaperSize) -> Self {
        match paper_size {
            TypstPaperSize::A4 => Self::A4,
            TypstPaperSize::Letter => Self::Letter,
            TypstPaperSize::A5 => Self::A5,
        }
    }
}

/// Optional HTML and Chromium PDF layout overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HtmlTemplateConfig {
    /// Maximum content column width in CSS px for standalone HTML (`480..=2400`).
    pub page_max_width_px: Option<f32>,
    /// Horizontal page margin in mm (`0..=60`).
    pub margin_x_mm: Option<f32>,
    /// Vertical page margin in mm (`0..=60`).
    pub margin_y_mm: Option<f32>,
    /// Optional preferred body font family (sanitized via CSS font allowlist).
    pub body_font_family: Option<String>,
    /// Optional preferred monospace font family (sanitized via CSS font allowlist).
    pub mono_font_family: Option<String>,
    /// Base body font size in CSS px (`10..=36`).
    pub body_font_size_px: Option<f32>,
    /// Unitless body line height (`1.0..=3.0`).
    pub line_height: Option<f32>,
    /// Plain-text header rendered escaped (max 200 chars).
    pub header_text: Option<String>,
    /// Plain-text footer rendered escaped (max 200 chars).
    pub footer_text: Option<String>,
    /// Shows CSS Paged Media page counters (`page / pages`) on Chromium PDF exports.
    pub show_page_numbers: Option<bool>,
    /// Strictly validated extra CSS (max 32 KiB; rejects `</style`, `<script`, `<!--`, `@import`,
    /// `expression(`, `javascript:`, `vbscript:`, `behavior:`, `-moz-binding`, and `url(`).
    pub custom_css: Option<String>,
}

/// Optional Typst layout, typography, and color overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TypstTemplateConfig {
    /// Optional paper size override.
    pub paper_size: Option<ExportTemplatePaperSize>,
    /// Horizontal page margin in mm (`5..=60`).
    pub margin_x_mm: Option<f32>,
    /// Vertical page margin in mm (`5..=60`).
    pub margin_y_mm: Option<f32>,
    /// Optional preferred body font family.
    pub body_font_family: Option<String>,
    /// Optional preferred monospace font family.
    pub mono_font_family: Option<String>,
    /// Base body font size in points (`7..=28`).
    pub body_font_size_pt: Option<f32>,
    /// Body line-height multiplier (`0.8..=3.0`).
    pub line_height_em: Option<f32>,
    /// Whether body paragraphs are justified.
    pub justify: Option<bool>,
    /// Safe Typst heading numbering pattern (e.g. `"1.1"`, `"1."`, `"I.A"`, `"none"`).
    pub heading_numbering: Option<String>,
    /// Plain-text running header escaped as a Typst string literal (max 200 chars).
    pub header_text: Option<String>,
    /// Plain-text running footer escaped as a Typst string literal (max 200 chars).
    pub footer_text: Option<String>,
    /// Shows `page / total` counter in paged footers.
    pub show_page_numbers: Option<bool>,
    /// Optional `#RRGGBB` accent color override (links, TOC bar, checkbox, badges).
    pub accent_color: Option<String>,
    /// Optional `#RRGGBB` page background color override.
    pub background_color: Option<String>,
    /// Optional `#RRGGBB` primary text and heading color override.
    pub text_color: Option<String>,
}

/// Declarative export template definition prior to validation.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportTemplatePack {
    /// Must equal [`EXPORT_TEMPLATE_SCHEMA_VERSION`] (`1`).
    pub schema_version: u32,
    /// Stable ASCII identifier conforming to pack ID rules (`<= 64` bytes).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Optional template author label.
    pub author: Option<String>,
    /// Optional short description.
    pub description: Option<String>,
    /// Target rendering pipelines.
    pub target: ExportTemplateTarget,
    /// Optional HTML / Chromium PDF overrides.
    pub html: Option<HtmlTemplateConfig>,
    /// Optional Typst overrides.
    pub typst: Option<TypstTemplateConfig>,
}

impl Default for ExportTemplatePack {
    fn default() -> Self {
        Self {
            schema_version: EXPORT_TEMPLATE_SCHEMA_VERSION,
            id: String::new(),
            name: String::new(),
            author: None,
            description: None,
            target: ExportTemplateTarget::Both,
            html: None,
            typst: None,
        }
    }
}

/// Validated, normalized export template safe to attach to [`crate::ExportOptions`].
///
/// Fields are kept private so validated invariants (finite bounded floats, sanitized fonts,
/// safe CSS, escaped text, `#rrggbb` colors) cannot be bypassed after validation, making `Eq`
/// sound even though internal configs store `f32`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedExportTemplate {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) author: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) target: ExportTemplateTarget,
    pub(crate) html: HtmlTemplateConfig,
    pub(crate) typst: TypstTemplateConfig,
}

impl Eq for ResolvedExportTemplate {}

impl ResolvedExportTemplate {
    /// Template identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Template display name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Optional template author.
    #[must_use]
    pub fn author(&self) -> Option<&str> {
        self.author.as_deref()
    }

    /// Optional template description.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Target rendering pipelines.
    #[must_use]
    pub const fn target(&self) -> ExportTemplateTarget {
        self.target
    }

    /// Validated HTML / Chromium PDF overrides.
    #[must_use]
    pub fn html(&self) -> &HtmlTemplateConfig {
        &self.html
    }

    /// Validated Typst overrides.
    #[must_use]
    pub fn typst(&self) -> &TypstTemplateConfig {
        &self.typst
    }
}

/// Lightweight metadata summary for template pickers and diagnostics UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportTemplateSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub target: ExportTemplateTarget,
    pub builtin: bool,
}

/// Severity of a template validation or registration diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportTemplateDiagnosticSeverity {
    Warning,
    Error,
}

/// Structured validation failure or warning produced while checking a template.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportTemplateDiagnostic {
    pub template_id: Option<String>,
    pub field: Option<String>,
    pub severity: ExportTemplateDiagnosticSeverity,
    pub message: String,
}

impl ExportTemplateDiagnostic {
    pub(crate) fn error(
        template_id: Option<&str>,
        field: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            template_id: template_id.map(str::to_owned),
            field: Some(field.into()),
            severity: ExportTemplateDiagnosticSeverity::Error,
            message: message.into(),
        }
    }
}
