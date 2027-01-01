// @author kongweiguang

//! Open document format identifiers, capability model, and extensible format registry.

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::path::Path;

use thiserror::Error;

use crate::{DocumentFormat, DocumentViewId, ViewDescriptor};

/// Open document format identifier; built-in formats borrow static strings with zero allocation, while future dynamic external plugins may carry owned strings.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct FormatId(pub Cow<'static, str>);

impl FormatId {
    pub const PLAIN_TEXT: Self = Self::new("plain_text");
    pub const MARKDOWN: Self = Self::new("markdown");
    pub const JSON: Self = Self::new("json");
    pub const JSON_LINES: Self = Self::new("json_lines");
    pub const CSV: Self = Self::new("csv");
    pub const TSV: Self = Self::new("tsv");
    pub const SVG: Self = Self::new("svg");
    pub const TYPST: Self = Self::new("typst");
    pub const IMAGE: Self = Self::new("image");
    pub const PDF: Self = Self::new("pdf");
    pub const OPEN_FAILURE: Self = Self::new("open_failure");
    pub const SETTINGS: Self = Self::new("settings");

    /// Construct a built-in zero-allocation format identifier; callers should use stable lowercase snake_case names for cross-session persistence.
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// Construct an open format identifier owned by a dynamic external plugin.
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// Return the underlying stable string identifier slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    /// Bridge back to the existing `DocumentFormat`; non-text media, failure placeholders, settings tools, and future extension formats return `None`.
    #[must_use]
    pub fn to_legacy_document_format(&self) -> Option<DocumentFormat> {
        match self.as_str() {
            "plain_text" => Some(DocumentFormat::PlainText),
            "markdown" => Some(DocumentFormat::Markdown),
            "json" => Some(DocumentFormat::Json),
            "json_lines" => Some(DocumentFormat::JsonLines),
            "csv" => Some(DocumentFormat::Delimited { delimiter: b',' }),
            "tsv" => Some(DocumentFormat::Delimited { delimiter: b'\t' }),
            _ => None,
        }
    }
}

impl fmt::Display for FormatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for FormatId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for FormatId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&DocumentFormat> for FormatId {
    fn from(value: &DocumentFormat) -> Self {
        value.format_id()
    }
}

impl From<&'static str> for FormatId {
    fn from(value: &'static str) -> Self {
        Self::new(value)
    }
}

impl From<String> for FormatId {
    fn from(value: String) -> Self {
        Self::from_owned(value)
    }
}

/// Classification of the document's underlying storage form; determines open routing, paged-degradation eligibility, and the extension boundary for future container formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageClass {
    /// Text source is the source of truth; supports text decoding and paged source degradation for large files.
    SourceBacked,
    /// Read-only binary media; never enters text probing or the paged source backend.
    BinaryReadOnly,
    /// Reserved for future multi-part/archive structured document packages; does not assume a single plain-text stream.
    StructuredBundle,
}

/// Capability set of whole-document export targets; decouples export targets across formats such as Markdown and Typst to avoid command/menu collisions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportTargetSet {
    pub html: bool,
    pub pdf: bool,
    pub image: bool,
    pub typst: bool,
    pub svg: bool,
    pub markdown: bool,
}

impl ExportTargetSet {
    /// No whole-document export targets.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            html: false,
            pdf: false,
            image: false,
            typst: false,
            svg: false,
            markdown: false,
        }
    }

    /// Markdown whole-document export targets: HTML / PDF / PNG image / Typst (.typ).
    #[must_use]
    pub const fn markdown() -> Self {
        Self {
            html: true,
            pdf: true,
            image: true,
            typst: true,
            svg: false,
            markdown: false,
        }
    }

    /// Typst whole-document export targets: PDF / PNG image / SVG / Markdown (.md).
    #[must_use]
    pub const fn typst() -> Self {
        Self {
            html: false,
            pdf: true,
            image: true,
            typst: false,
            svg: true,
            markdown: true,
        }
    }

    /// Return whether at least one whole-document export target is enabled.
    #[must_use]
    pub const fn any(self) -> bool {
        self.html || self.pdf || self.image || self.typst || self.svg || self.markdown
    }
}

/// Declare the editing, query, outline, export, and split capabilities exposed by default for a document format or active pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentCapabilities {
    pub editable: bool,
    pub saveable: bool,
    pub searchable: bool,
    pub replaceable: bool,
    pub go_to_line: bool,
    pub outline: bool,
    /// Master gate for whole-document export support (`true` for Markdown and Typst; uniformly `false` in scenarios such as paged degradation).
    pub exportable: bool,
    /// Fine-grained per-format set of whole-document export targets (evaluated together with `exportable` to distinguish Markdown and Typst export items).
    pub export_targets: ExportTargetSet,
    /// Support exporting the current selection (`true` for Markdown in all modes, Typst, JSON/JSONL/CSV/TSV, plain text/source, and SVG Source/Split).
    pub exportable_selection: bool,
    /// Support the right-side document navigation/inspector/document-info sidebar (`true` for real documents; `false` for settings pages and empty/failure pages).
    pub has_document_sidebar: bool,
    /// Support body copy and select-all (`true` for text/Markdown/Typst/structured/SVG source; `false` for images/open-failure pages/settings pages).
    pub selectable_text: bool,
    pub can_split_same_document: bool,
    pub supports_view_modes: bool,
    pub supports_spellcheck: bool,
    pub supports_formatting: bool,
    pub supports_folding: bool,
    pub read_only_forced: bool,
}

impl DocumentCapabilities {
    /// Determine whether exporting to HTML is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_html(&self) -> bool {
        self.exportable && self.export_targets.html
    }

    /// Determine whether exporting to PDF is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_pdf(&self) -> bool {
        self.exportable && self.export_targets.pdf
    }

    /// Determine whether exporting to a PNG image is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_image(&self) -> bool {
        self.exportable && self.export_targets.image
    }

    /// Determine whether exporting to Typst `.typ` source is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_typst(&self) -> bool {
        self.exportable && self.export_targets.typst
    }

    /// Determine whether exporting to SVG is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_svg(&self) -> bool {
        self.exportable && self.export_targets.svg
    }

    /// Determine whether exporting to Markdown `.md` is allowed (both the master gate and the target set must permit it).
    #[must_use]
    pub const fn can_export_markdown(&self) -> bool {
        self.exportable && self.export_targets.markdown
    }

    /// Read-only media preset: disable all text editing and navigation capabilities and mark as enforced read-only.
    pub const fn read_only_media() -> Self {
        Self {
            editable: false,
            saveable: false,
            searchable: false,
            replaceable: false,
            go_to_line: false,
            outline: false,
            exportable: false,
            export_targets: ExportTargetSet::none(),
            exportable_selection: false,
            has_document_sidebar: false,
            selectable_text: false,
            can_split_same_document: false,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: true,
        }
    }

    /// Read-only PDF preset: on top of the read-only media baseline, enable find, outline, selection export, document sidebar, text selection, and same-document split.
    pub const fn read_only_pdf() -> Self {
        Self {
            searchable: true,
            outline: true,
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            ..Self::read_only_media()
        }
    }

    /// Plain text source preset: provide full source editing, find-and-replace, line jumping, selection export, and same-document split.
    pub const fn source_text() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            export_targets: ExportTargetSet::none(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }

    /// Markdown preset: on top of source capabilities, enable outline, whole-document and selection export, multiple view modes, spell checking, and folding.
    ///
    /// Automatic formatting for Markdown documents is not yet implemented, so `supports_formatting` stays `false` to avoid dead buttons.
    pub const fn markdown() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: true,
            exportable: true,
            export_targets: ExportTargetSet::markdown(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: true,
            supports_formatting: false,
            supports_folding: true,
            read_only_forced: false,
        }
    }

    /// Typst document preset: provide source editing, outline, three-mode switching, and PDF/PNG/SVG/Markdown export capabilities (HTML/Typst export not included).
    pub const fn typst_document() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: true,
            exportable: true,
            export_targets: ExportTargetSet::typst(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }

    /// Structured text preset: keep source editing, navigation, document sidebar, and selection export, and open four-mode view switching.
    pub const fn structured() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            export_targets: ExportTargetSet::none(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }
}

/// Complete metadata contract for a single registered document format.
///
/// `label` and `extensions` uniformly use `Cow<'static, ...>`, keeping built-in formats zero-allocation
/// while also supporting future dynamic external plugins registering custom formats at runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatDescriptor {
    pub id: FormatId,
    pub label: Cow<'static, str>,
    /// Set of extensions in all lowercase without leading dots.
    pub extensions: Cow<'static, [Cow<'static, str>]>,
    /// Resolution priority when extensions conflict; higher values win.
    pub priority: i32,
    pub storage_class: StorageClass,
    pub supports_paged_fallback: bool,
    pub default_view: DocumentViewId,
    pub allowed_views: Vec<ViewDescriptor>,
    pub default_capabilities: DocumentCapabilities,
    pub legacy_document_format: Option<DocumentFormat>,
}

/// Format registry validation error; uses a domain error instead of silent overwriting or panic.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum FormatRegistryError {
    #[error("format id must not be empty")]
    EmptyId,
    #[error("duplicate format id: {0}")]
    DuplicateId(Cow<'static, str>),
}

/// Open document format registry; indexed by format identifier and resolves paths by extension priority.
#[derive(Clone, Debug, Default)]
pub struct FormatRegistry {
    descriptors: Vec<FormatDescriptor>,
}

impl FormatRegistry {
    /// Create an empty format registry for tests or custom hosts to register formats as needed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create the default registry containing all GMark built-in formats, covering text, structured, SVG, read-only images, and read-only PDF.
    pub fn builtin_default() -> Self {
        Self {
            descriptors: builtin_format_descriptors(),
        }
    }

    /// Register a document format; reject blank or duplicate identifiers instead of silently overwriting existing definitions.
    pub fn register(&mut self, descriptor: FormatDescriptor) -> Result<(), FormatRegistryError> {
        if descriptor.id.as_str().trim().is_empty() {
            return Err(FormatRegistryError::EmptyId);
        }
        if self
            .descriptors
            .iter()
            .any(|existing| existing.id == descriptor.id)
        {
            return Err(FormatRegistryError::DuplicateId(descriptor.id.0));
        }
        self.descriptors.push(descriptor);
        Ok(())
    }

    /// Query a registered format descriptor by exact `FormatId` (or string slice).
    pub fn get(&self, id: impl AsRef<str>) -> Option<&FormatDescriptor> {
        let needle = id.as_ref();
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_str() == needle)
    }

    /// Resolve a format by extension, ignoring case and a single optional leading dot; with multiple matches the higher `priority` wins, and ties keep the earlier registration.
    pub fn resolve_by_extension(&self, ext: &str) -> Option<&FormatDescriptor> {
        let trimmed = ext.trim();
        let normalized = trimmed.strip_prefix('.').unwrap_or(trimmed);
        if normalized.is_empty() {
            return None;
        }
        let mut best: Option<&FormatDescriptor> = None;
        for descriptor in &self.descriptors {
            let matched = descriptor
                .extensions
                .iter()
                .any(|candidate| candidate.as_ref().eq_ignore_ascii_case(normalized));
            if matched && best.is_none_or(|current| descriptor.priority > current.priority) {
                best = Some(descriptor);
            }
        }
        best
    }

    /// Extract the extension from a file path and delegate to `resolve_by_extension`; returns `None` when there is no extension or a non-UTF-8 extension.
    pub fn resolve_by_path(&self, path: &Path) -> Option<&FormatDescriptor> {
        let ext = path.extension()?.to_str()?;
        self.resolve_by_extension(ext)
    }

    /// Return a slice of all registered format descriptors in registration order.
    pub fn all(&self) -> &[FormatDescriptor] {
        &self.descriptors
    }
}

const MD_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("md"), Cow::Borrowed("markdown")];
const JSON_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("json")];
const JSONL_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("jsonl"), Cow::Borrowed("ndjson")];
const CSV_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("csv")];
const TSV_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("tsv"), Cow::Borrowed("tab")];
const SVG_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("svg")];
const TYPST_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("typ")];
const IMAGE_EXTS: &[Cow<'static, str>] = &[
    Cow::Borrowed("png"),
    Cow::Borrowed("jpg"),
    Cow::Borrowed("jpeg"),
    Cow::Borrowed("gif"),
    Cow::Borrowed("webp"),
    Cow::Borrowed("bmp"),
    Cow::Borrowed("ico"),
];
const PDF_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("pdf")];
const TXT_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("txt")];

/// Construct the GMark built-in format descriptor set; specialized formats uniformly use high priority, while plain text uses low priority so extensions can override it.
fn builtin_format_descriptors() -> Vec<FormatDescriptor> {
    const BUILTIN_PRIORITY: i32 = 100;
    const FALLBACK_TEXT_PRIORITY: i32 = 0;

    vec![
        FormatDescriptor {
            id: FormatId::MARKDOWN,
            label: Cow::Borrowed("Markdown"),
            extensions: Cow::Borrowed(MD_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::markdown_live(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Markdown),
            default_capabilities: DocumentCapabilities::markdown(),
            legacy_document_format: Some(DocumentFormat::Markdown),
        },
        FormatDescriptor {
            id: FormatId::TYPST,
            label: Cow::Borrowed("Typst"),
            extensions: Cow::Borrowed(TYPST_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::split(),
            allowed_views: vec![
                ViewDescriptor::source(),
                ViewDescriptor::split(),
                ViewDescriptor::typst_preview(),
            ],
            default_capabilities: DocumentCapabilities::typst_document(),
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::JSON,
            label: Cow::Borrowed("JSON"),
            extensions: Cow::Borrowed(JSON_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::json_graph(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Json),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Json),
        },
        FormatDescriptor {
            id: FormatId::JSON_LINES,
            label: Cow::Borrowed("JSON Lines"),
            extensions: Cow::Borrowed(JSONL_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::json_structure(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::JsonLines),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::JsonLines),
        },
        FormatDescriptor {
            id: FormatId::CSV,
            label: Cow::Borrowed("CSV"),
            extensions: Cow::Borrowed(CSV_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::delimited_table(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Delimited {
                delimiter: b',',
            }),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Delimited { delimiter: b',' }),
        },
        FormatDescriptor {
            id: FormatId::TSV,
            label: Cow::Borrowed("TSV"),
            extensions: Cow::Borrowed(TSV_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::delimited_table(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Delimited {
                delimiter: b'\t',
            }),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Delimited { delimiter: b'\t' }),
        },
        FormatDescriptor {
            id: FormatId::SVG,
            label: Cow::Borrowed("SVG"),
            extensions: Cow::Borrowed(SVG_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::svg_preview(),
            allowed_views: vec![
                ViewDescriptor::source(),
                ViewDescriptor::svg_preview(),
                ViewDescriptor::split(),
            ],
            default_capabilities: DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::IMAGE,
            label: Cow::Borrowed("Image"),
            extensions: Cow::Borrowed(IMAGE_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::BinaryReadOnly,
            supports_paged_fallback: false,
            default_view: DocumentViewId::image_preview(),
            allowed_views: vec![ViewDescriptor::image_preview()],
            default_capabilities: DocumentCapabilities {
                has_document_sidebar: true,
                ..DocumentCapabilities::read_only_media()
            },
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::PDF,
            label: Cow::Borrowed("PDF"),
            extensions: Cow::Borrowed(PDF_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::BinaryReadOnly,
            supports_paged_fallback: false,
            default_view: DocumentViewId::pdf_preview(),
            allowed_views: vec![ViewDescriptor::pdf_preview()],
            default_capabilities: DocumentCapabilities::read_only_pdf(),
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::PLAIN_TEXT,
            label: Cow::Borrowed("Plain Text"),
            extensions: Cow::Borrowed(TXT_EXTS),
            priority: FALLBACK_TEXT_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::source(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::PlainText),
            default_capabilities: DocumentCapabilities::source_text(),
            legacy_document_format: Some(DocumentFormat::PlainText),
        },
    ]
}
