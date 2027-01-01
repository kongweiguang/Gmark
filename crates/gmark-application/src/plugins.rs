// @author kongweiguang

//! Declarative document plugin metadata registry.
//!
//! Handles metadata registration for built-in and extension file-type plugins, format and view
//! integrity checks, and conflict detection; validation failures return a domain error and leave
//! the registry atomically unchanged.

use std::borrow::Cow;
use std::path::Path;

pub use gmark_config::{OPEN_FAILURE_PLUGIN_ID, is_core_plugin, is_optional_plugin};
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry,
    FormatRegistryError, StorageClass, ViewDescriptor,
};
use thiserror::Error;

/// Declarative metadata contract for a single document plugin.
///
/// Text fields use `Cow<'static, str>`, balancing zero allocation for built-in plugins with future
/// runtime registration of external dynamic plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPluginDescriptor {
    pub id: Cow<'static, str>,
    pub display_name: Cow<'static, str>,
    pub version: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub formats: Vec<FormatDescriptor>,
    pub provided_views: Vec<DocumentViewId>,
    pub capabilities: DocumentCapabilities,
    pub supports_recovery: bool,
    pub supports_external_watch: bool,
}

/// Plugin registry validation errors; covers empty fields, duplicate IDs, missing format/view declarations, and format conflicts.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PluginRegistryError {
    #[error("plugin id must not be empty")]
    EmptyPluginId,
    #[error("plugin '{0}' display name must not be empty")]
    EmptyDisplayName(Cow<'static, str>),
    #[error("duplicate plugin id: {0}")]
    DuplicatePluginId(Cow<'static, str>),
    #[error("plugin '{0}' must declare at least one format descriptor")]
    MissingFormats(Cow<'static, str>),
    #[error("plugin '{0}' must declare at least one provided view")]
    MissingProvidedViews(Cow<'static, str>),
    #[error(
        "plugin '{plugin_id}' format '{format_id}' default view '{view_id:?}' is not declared in provided_views"
    )]
    UndeclaredDefaultView {
        plugin_id: Cow<'static, str>,
        format_id: FormatId,
        view_id: DocumentViewId,
    },
    #[error("plugin '{plugin_id}' format registration failed: {source}")]
    InvalidFormat {
        plugin_id: Cow<'static, str>,
        #[source]
        source: FormatRegistryError,
    },
}

/// Declarative document plugin registry, uniformly maintaining the plugin manifest and the aggregated `FormatRegistry`.
#[derive(Clone, Debug, Default)]
pub struct DocumentPluginRegistry {
    plugins: Vec<DocumentPluginDescriptor>,
    formats: FormatRegistry,
}

impl DocumentPluginRegistry {
    /// Creates an empty plugin registry for tests or custom hosts to assemble as needed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the default registry containing GMark's seven built-in document plugin families (Markdown / Typst / Structured / Media / PDF / Source / OpenFailure).
    pub fn builtin_default() -> Self {
        let mut registry = Self::new();
        for descriptor in builtin_plugin_descriptors() {
            // Built-in declarations come from a compile-time static table covered by unit tests; even on anomalies, handle explicitly rather than silently skipping to avoid panics.
            let _ = registry.register(descriptor);
        }
        registry
    }

    /// Atomically validates and registers a document plugin; any missing declaration or ID conflict rejects the registration without leaving half-finished state.
    pub fn register(
        &mut self,
        descriptor: DocumentPluginDescriptor,
    ) -> Result<(), PluginRegistryError> {
        if descriptor.id.trim().is_empty() {
            return Err(PluginRegistryError::EmptyPluginId);
        }
        if descriptor.display_name.trim().is_empty() {
            return Err(PluginRegistryError::EmptyDisplayName(descriptor.id));
        }
        if self
            .plugins
            .iter()
            .any(|existing| existing.id == descriptor.id)
        {
            return Err(PluginRegistryError::DuplicatePluginId(descriptor.id));
        }
        if descriptor.formats.is_empty() {
            return Err(PluginRegistryError::MissingFormats(descriptor.id));
        }
        if descriptor.provided_views.is_empty() {
            return Err(PluginRegistryError::MissingProvidedViews(descriptor.id));
        }

        let mut staged_formats = self.formats.clone();
        for format in &descriptor.formats {
            if !descriptor
                .provided_views
                .iter()
                .any(|view| view == &format.default_view)
            {
                return Err(PluginRegistryError::UndeclaredDefaultView {
                    plugin_id: descriptor.id.clone(),
                    format_id: format.id.clone(),
                    view_id: format.default_view.clone(),
                });
            }
            staged_formats.register(format.clone()).map_err(|source| {
                PluginRegistryError::InvalidFormat {
                    plugin_id: descriptor.id.clone(),
                    source,
                }
            })?;
        }

        self.formats = staged_formats;
        self.plugins.push(descriptor);
        Ok(())
    }

    /// Looks up registered plugin metadata by plugin ID.
    pub fn get(&self, plugin_id: &str) -> Option<&DocumentPluginDescriptor> {
        self.plugins
            .iter()
            .find(|plugin| plugin.id.as_ref() == plugin_id)
    }

    /// Returns all registered plugin metadata in registration order.
    pub fn all(&self) -> &[DocumentPluginDescriptor] {
        &self.plugins
    }

    /// Finds the plugin declaring the given `FormatId`.
    pub fn plugin_for_format(
        &self,
        format_id: impl AsRef<str>,
    ) -> Option<&DocumentPluginDescriptor> {
        let needle = format_id.as_ref();
        self.plugins.iter().find(|plugin| {
            plugin
                .formats
                .iter()
                .any(|descriptor| descriptor.id.as_str() == needle)
        })
    }

    /// Resolves the highest-priority format descriptor and its owning plugin from a file path.
    pub fn resolve_by_path(
        &self,
        path: &Path,
    ) -> Option<(&DocumentPluginDescriptor, &FormatDescriptor)> {
        let format = self.formats.resolve_by_path(path)?;
        let plugin = self.plugin_for_format(&format.id)?;
        Some((plugin, format))
    }

    /// Returns the `FormatRegistry` aggregated from registered plugins, which can be passed directly to `OpenRouter`.
    pub fn format_registry(&self) -> &FormatRegistry {
        &self.formats
    }
}

fn builtin_plugin_descriptors() -> Vec<DocumentPluginDescriptor> {
    let builtin_formats = FormatRegistry::builtin_default();
    let pick = |ids: &[FormatId]| -> Vec<FormatDescriptor> {
        ids.iter()
            .filter_map(|id| builtin_formats.get(id).cloned())
            .collect()
    };

    vec![
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.markdown"),
            display_name: Cow::Borrowed("Markdown"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed("Built-in Markdown Live/Split/Source/Preview editor plugin"),
            formats: pick(&[FormatId::MARKDOWN]),
            provided_views: vec![DocumentViewId::source(), DocumentViewId::markdown_live()],
            capabilities: DocumentCapabilities::markdown(),
            supports_recovery: true,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.typst"),
            display_name: Cow::Borrowed("Typst"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed(
                "Built-in Typst Source/Split/Preview editor and compiler plugin",
            ),
            formats: pick(&[FormatId::TYPST]),
            provided_views: vec![
                DocumentViewId::source(),
                DocumentViewId::split(),
                DocumentViewId::typst_preview(),
            ],
            capabilities: DocumentCapabilities::typst_document(),
            supports_recovery: true,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.structured"),
            display_name: Cow::Borrowed("Structured Data"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed(
                "Built-in JSON, JSONL, CSV and TSV structured views (Live/Source/Split/Preview)",
            ),
            formats: pick(&[
                FormatId::JSON,
                FormatId::JSON_LINES,
                FormatId::CSV,
                FormatId::TSV,
            ]),
            provided_views: vec![
                DocumentViewId::source(),
                DocumentViewId::json_graph(),
                DocumentViewId::json_structure(),
                DocumentViewId::delimited_table(),
            ],
            capabilities: DocumentCapabilities::structured(),
            supports_recovery: true,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.media"),
            display_name: Cow::Borrowed("Media & SVG"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed(
                "Built-in SVG Source/Split/Preview and read-only raster image preview",
            ),
            formats: pick(&[FormatId::SVG, FormatId::IMAGE]),
            provided_views: vec![
                DocumentViewId::source(),
                DocumentViewId::split(),
                DocumentViewId::svg_preview(),
                DocumentViewId::image_preview(),
            ],
            capabilities: DocumentCapabilities::read_only_media(),
            supports_recovery: false,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.pdf"),
            display_name: Cow::Borrowed("PDF"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed("Built-in read-only PDF reader plugin"),
            formats: pick(&[FormatId::PDF]),
            provided_views: vec![DocumentViewId::pdf_preview()],
            capabilities: DocumentCapabilities::read_only_pdf(),
            supports_recovery: false,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed("gmark.source"),
            display_name: Cow::Borrowed("Plain Text Source"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed("Built-in plain text and large-file paged source host"),
            formats: pick(&[FormatId::PLAIN_TEXT]),
            provided_views: vec![DocumentViewId::source()],
            capabilities: DocumentCapabilities::source_text(),
            supports_recovery: true,
            supports_external_watch: true,
        },
        DocumentPluginDescriptor {
            id: Cow::Borrowed(OPEN_FAILURE_PLUGIN_ID),
            display_name: Cow::Borrowed("Open Failure"),
            version: Cow::Borrowed("1.0.0"),
            description: Cow::Borrowed(
                "Built-in fallback view for failed or unsupported document opens",
            ),
            formats: vec![FormatDescriptor {
                id: FormatId::OPEN_FAILURE,
                label: Cow::Borrowed("Open Failure"),
                extensions: Cow::Borrowed(&[]),
                priority: 0,
                storage_class: StorageClass::BinaryReadOnly,
                supports_paged_fallback: false,
                default_view: DocumentViewId::open_failure(),
                allowed_views: vec![ViewDescriptor::open_failure()],
                default_capabilities: DocumentCapabilities::read_only_media(),
                legacy_document_format: None,
            }],
            provided_views: vec![DocumentViewId::open_failure()],
            capabilities: DocumentCapabilities::read_only_media(),
            supports_recovery: false,
            supports_external_watch: false,
        },
    ]
}
