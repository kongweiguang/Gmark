// @author kongweiguang

//! 内置四大文档插件的声明式目录校验与 GPUI 视图工厂装配。
//!
//! 严格分离“声明式格式元数据（`DocumentPluginRegistry`）”与“GPUI 视图工厂
//! （`PluginFactoryRegistry`）”，启动与建窗时统一经 [`validate_content_factories`]
//! 核对无重复、无缺声明，避免运行时静默回退。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_markdown::{
    MarkdownOpenOptions, MarkdownPluginFactory, WorkspaceMarkdownProvider,
};
use gmark_plugin_media::{MediaHostHooks, MediaPluginFactory};
use gmark_plugin_pdf::{PdfHostHooks, PdfPluginFactory};
use gmark_plugin_settings::SettingsPluginMetadata;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_plugin_structured::{StructuredOpenOptions, StructuredPluginFactory};
use gmark_workbench::{
    AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, PaneItemEventSink,
    PluginFactoryRegistry, PluginFactoryRegistryError,
};
use gpui::{App, Window};

/// 内置六大文档插件的规范标识清单，与 `DocumentPluginRegistry::builtin_default()` 一一对应。
#[cfg(test)]
pub(crate) const BUILTIN_PLUGIN_IDS: [&str; 6] = [
    "gmark.markdown",
    "gmark.typst",
    "gmark.source",
    "gmark.structured",
    "gmark.media",
    "gmark.pdf",
];

/// Wave 1 过渡期的源码宿主 Typst 工厂：在 Wave 2 `gmark-plugin-typst` 落地前复用 `SourcePluginFactory`
/// 承接 `FormatId::TYPST`，保证声明式目录校验严格不降级且 `.typ` 文件可正常以源码打开编辑。
struct PendingTypstSourceFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    delegate: SourcePluginFactory,
}

impl PendingTypstSourceFactory {
    fn new(descriptors: &DocumentPluginRegistry, options: SourceOpenOptions) -> Option<Self> {
        let descriptor = descriptors.get("gmark.typst")?.clone();
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Some(Self {
            descriptor,
            format_ids,
            delegate: SourcePluginFactory::new(options),
        })
    }
}

impl DocumentPluginFactory for PendingTypstSourceFactory {
    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        Ok(self.delegate.create_source_handle(open, cx)?.into_any())
    }
}

/// 装配四大内置文档插件工厂所需的共享运行时选项。
#[derive(Clone, Default)]
pub(crate) struct BuiltinPluginOptions {
    pub(crate) service: Option<DocumentService>,
    pub(crate) loading_policy: LoadingPolicy,
    pub(crate) recovery_dir: Option<PathBuf>,
    pub(crate) event_sink: Option<PaneItemEventSink>,
    pub(crate) workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
    pub(crate) media_hooks: MediaHostHooks,
}

/// 返回包含 Markdown / Structured / Media / Source 四大内置插件族的声明式元数据注册表。
#[must_use]
pub(crate) fn builtin_plugin_registry() -> DocumentPluginRegistry {
    DocumentPluginRegistry::builtin_default()
}

/// 组装设置页「插件」分区展示的全部内置插件目录（四大文档插件 + 单实例设置中心插件）。
///
/// 保持英文规范基线字段供底层标识/回退使用，界面展示与检索由 `gmark-plugin-settings`
/// 依据当前 `SettingsI18n` 语言动态本地化，切换语言无需重开设置页。
#[must_use]
pub(crate) fn builtin_settings_plugins(
    registry: &DocumentPluginRegistry,
) -> Vec<SettingsPluginMetadata> {
    let mut plugins = SettingsPluginMetadata::from_registry(registry);
    plugins.push(SettingsPluginMetadata {
        id: gpui::SharedString::from("gmark.settings"),
        display_name: gpui::SharedString::from("Settings Center"),
        version: gpui::SharedString::from("1.0.0"),
        description: gpui::SharedString::from(
            "Built-in singleton workbench settings tab with live apply and auto save.",
        ),
        formats: vec![gpui::SharedString::from("Settings")],
    });
    plugins
}

/// 校验工厂注册表覆盖 `DocumentPluginRegistry` 中全部已声明格式且无重复插件身份。
///
/// 对标组合根防重/防缺门禁：除调用 [`PluginFactoryRegistry::validate_content_factories`]
/// 外，还显式核对每个已注册工厂的插件 ID 均存在于声明目录中，阻止未声明孤儿工厂混入。
pub(crate) fn validate_content_factories(
    descriptors: &DocumentPluginRegistry,
    registry: &PluginFactoryRegistry,
) -> Result<(), PluginFactoryRegistryError> {
    let mut seen_plugins = BTreeSet::new();
    for factory in registry.all() {
        let plugin_id = factory.descriptor().id.clone();
        if !seen_plugins.insert(plugin_id.clone()) {
            return Err(PluginFactoryRegistryError::DuplicatePluginId(plugin_id));
        }
        if descriptors.get(plugin_id.as_ref()).is_none() {
            let format_id = factory
                .format_ids()
                .first()
                .cloned()
                .ok_or_else(|| PluginFactoryRegistryError::EmptyFormatIds(plugin_id.clone()))?;
            return Err(PluginFactoryRegistryError::UndeclaredFormatInDescriptor {
                plugin_id,
                format_id,
            });
        }
    }
    registry.validate_content_factories(descriptors)
}

/// 构造、注册并校验四大内置文档插件工厂，返回可用于 `Workbench` 的不可变注册表。
pub(crate) fn build_builtin_factory_registry(
    descriptors: &DocumentPluginRegistry,
    options: BuiltinPluginOptions,
) -> Result<PluginFactoryRegistry> {
    let markdown_factory: Arc<dyn DocumentPluginFactory> =
        MarkdownPluginFactory::new(MarkdownOpenOptions {
            service: options.service.clone(),
            loading_policy: options.loading_policy,
            recovery_dir: options.recovery_dir.clone(),
            event_sink: options.event_sink.clone(),
            workspace_markdown_provider: options.workspace_markdown_provider.clone(),
        })
        .into_arc();

    let source_options = SourceOpenOptions {
        service: options.service.clone(),
        loading_policy: options.loading_policy,
        recovery_dir: options.recovery_dir.clone(),
        event_sink: options.event_sink.clone(),
    };
    let source_factory: Arc<dyn DocumentPluginFactory> =
        SourcePluginFactory::new(source_options.clone()).into_arc();
    let typst_factory: Option<Arc<dyn DocumentPluginFactory>> =
        PendingTypstSourceFactory::new(descriptors, source_options)
            .map(|factory| Arc::new(factory) as Arc<dyn DocumentPluginFactory>);

    let structured_factory: Arc<dyn DocumentPluginFactory> =
        StructuredPluginFactory::new(StructuredOpenOptions {
            service: options.service.clone(),
            loading_policy: options.loading_policy,
            recovery_dir: options.recovery_dir.clone(),
            event_sink: options.event_sink.clone(),
        })
        .into_arc();

    let mut media_hooks = options.media_hooks;
    if media_hooks.event_sink.is_none() {
        media_hooks.event_sink = options.event_sink.clone();
    }
    if media_hooks.document_service.is_none() {
        media_hooks.document_service = options.service;
    }
    if media_hooks.recovery_dir.is_none() {
        media_hooks.recovery_dir = options.recovery_dir;
    }
    media_hooks.loading_policy = options.loading_policy;
    let media_factory: Arc<dyn DocumentPluginFactory> =
        Arc::new(MediaPluginFactory::with_hooks(media_hooks));

    let pdf_hooks = PdfHostHooks {
        event_sink: options.event_sink,
        ..PdfHostHooks::default()
    };
    let pdf_factory: Arc<dyn DocumentPluginFactory> =
        Arc::new(PdfPluginFactory::with_hooks(pdf_hooks));

    let mut registry = PluginFactoryRegistry::new();
    for factory in [
        markdown_factory,
        source_factory,
        structured_factory,
        media_factory,
        pdf_factory,
    ]
    .into_iter()
    .chain(typst_factory)
    {
        registry.register(factory)?;
    }

    validate_content_factories(descriptors, &registry)?;
    Ok(registry)
}

#[cfg(test)]
#[path = "../tests/unit/builtin_plugins.rs"]
mod tests;
