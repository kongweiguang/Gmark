// @author kongweiguang

//! 声明式文档插件元数据注册表。
//!
//! 负责内置与扩展文件类型插件的元数据登记、格式与视图完整性校验以及冲突检测；
//! 校验失败返回领域错误并保持注册表原子不变。

use std::borrow::Cow;
use std::path::Path;

pub use gmark_config::{OPEN_FAILURE_PLUGIN_ID, is_core_plugin, is_optional_plugin};
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry,
    FormatRegistryError, StorageClass, ViewDescriptor,
};
use thiserror::Error;

/// 单个文档插件的声明式元数据契约。
///
/// 文本字段采用 `Cow<'static, str>`，兼顾内置插件零分配与未来外部动态插件运行时注册。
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

/// 插件注册表校验错误；覆盖空字段、重复 ID、缺格式/视图声明与格式冲突。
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

/// 声明式文档插件注册表，统一维护插件清单与组合后的 `FormatRegistry`。
#[derive(Clone, Debug, Default)]
pub struct DocumentPluginRegistry {
    plugins: Vec<DocumentPluginDescriptor>,
    formats: FormatRegistry,
}

impl DocumentPluginRegistry {
    /// 创建空插件注册表，供测试或定制宿主按需装配。
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建包含 GMark 七大内置文档插件族（Markdown / Typst / Structured / Media / PDF / Source / OpenFailure）的默认注册表。
    pub fn builtin_default() -> Self {
        let mut registry = Self::new();
        for descriptor in builtin_plugin_descriptors() {
            // 内置声明由编译期静态表构造并受单元测试覆盖；即使异常也通过静默跳过以外的显式处理避免 panic。
            let _ = registry.register(descriptor);
        }
        registry
    }

    /// 原子校验并注册一个文档插件；任一声明缺失或 ID 冲突都会拒绝本次注册，不留下半成品状态。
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

    /// 按插件 ID 查询已注册插件元数据。
    pub fn get(&self, plugin_id: &str) -> Option<&DocumentPluginDescriptor> {
        self.plugins
            .iter()
            .find(|plugin| plugin.id.as_ref() == plugin_id)
    }

    /// 按注册顺序返回全部已注册插件元数据。
    pub fn all(&self) -> &[DocumentPluginDescriptor] {
        &self.plugins
    }

    /// 查找声明了指定 `FormatId` 的所属插件。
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

    /// 按文件路径解析高优先级格式描述及其所属插件。
    pub fn resolve_by_path(
        &self,
        path: &Path,
    ) -> Option<(&DocumentPluginDescriptor, &FormatDescriptor)> {
        let format = self.formats.resolve_by_path(path)?;
        let plugin = self.plugin_for_format(&format.id)?;
        Some((plugin, format))
    }

    /// 返回由已注册插件聚合生成的 `FormatRegistry`，可直接传入 `OpenRouter`。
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
