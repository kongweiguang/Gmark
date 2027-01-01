// @author kongweiguang

//! It features declarative directory validation, command contribution aggregation, and GPUI view factory assembly for built-in documentation plugins.
//!
//! Strictly separate "declarative format metadata (`DocumentPluginRegistry`)" from "GPUI view
//! factory (`PluginFactoryRegistry`)". Ensure that the bidirectional `(plugin_id, format_id)`
//! collection is completely consistent during startup and window creation, thereby avoiding silent
//! fallback during runtime.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginRegistry, DocumentService};
use gmark_document_core::LoadingPolicy;
use gmark_plugin_markdown::{
    MarkdownOpenOptions, MarkdownPluginFactory, WorkspaceMarkdownProvider,
};
use gmark_plugin_media::{MediaHostHooks, MediaPluginFactory, OpenFailurePluginFactory};
use gmark_plugin_pdf::{PdfHostHooks, PdfPluginFactory};
use gmark_plugin_settings::SettingsPluginMetadata;
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory};
use gmark_plugin_structured::{StructuredOpenOptions, StructuredPluginFactory};
use gmark_plugin_typst::{TypstHostHooks, TypstPluginFactory};
use gmark_workbench::{
    DocumentPluginFactory, PaneItemEventSink, PluginContributionError, PluginContributionRegistry,
    PluginFactoryRegistry, PluginFactoryRegistryError,
};

/// A list of standardized identifiers for the seven built-in documents and fallback plugins, corresponding one by one to `DocumentPluginRegistry::builtin_default()`.
#[cfg(test)]
pub(crate) const BUILTIN_PLUGIN_IDS: [&str; 7] = [
    "gmark.markdown",
    "gmark.typst",
    "gmark.source",
    "gmark.structured",
    "gmark.media",
    "gmark.open_failure",
    "gmark.pdf",
];

/// Install the shared runtime components required for the documentation plugin factory to function properly.
#[derive(Clone, Default)]
pub(crate) struct BuiltinPluginOptions {
    pub(crate) service: Option<DocumentService>,
    pub(crate) loading_policy: LoadingPolicy,
    pub(crate) recovery_dir: Option<PathBuf>,
    pub(crate) event_sink: Option<PaneItemEventSink>,
    pub(crate) workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
    pub(crate) media_hooks: MediaHostHooks,
    pub(crate) typst_hooks: TypstHostHooks,
}

/// Returns a declarative metadata registry that includes all seven built-in documents and the fallback plugins.
#[must_use]
pub(crate) fn builtin_plugin_registry() -> DocumentPluginRegistry {
    DocumentPluginRegistry::builtin_default()
}

/// On the Assembly Settings page, the "Plugins and Extensions" section displays a list of built-in plugins. The `gmark.open_failure` component is skipped during installation.
///
/// Maintain the English-standardized baseline fields for use in underlying identification/fallback
/// purposes. The interface display and retrieval are dynamically localized based on the current
/// `SettingsI18n` language by `gmark-plugin-settings`. Switching languages does not require
/// reopening the settings page.
#[must_use]
pub(crate) fn builtin_settings_plugins(
    registry: &DocumentPluginRegistry,
) -> Vec<SettingsPluginMetadata> {
    let mut plugins = SettingsPluginMetadata::from_registry(registry);
    plugins.retain(|plugin| plugin.id.as_ref() != gmark_config::OPEN_FAILURE_PLUGIN_ID);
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

/// Validate that the factory registry overwrite `DocumentPluginRegistry` contains all declared formats and no duplicate plugin identities.
///
/// Check whether the plugin IDs of each registered factory exist in the declared directory, to
/// prevent undeclared orphan factories from being included. In addition to calling
/// [`PluginFactoryRegistry::validate_content_factories`], this check is also performed to avoid
/// duplicate or missing plugin IDs.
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

/// Construct, register, and validate all seven built-in documents and the fallback plugin factory. Return a immutable registry that can be used for `Workbench`.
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

    let source_factory: Arc<dyn DocumentPluginFactory> =
        SourcePluginFactory::new(SourceOpenOptions {
            service: options.service.clone(),
            loading_policy: options.loading_policy,
            recovery_dir: options.recovery_dir.clone(),
            event_sink: options.event_sink.clone(),
        })
        .into_arc();

    let mut typst_hooks = options.typst_hooks;
    if typst_hooks.event_sink.is_none() {
        typst_hooks.event_sink = options.event_sink.clone();
    }
    if typst_hooks.document_service.is_none() {
        typst_hooks.document_service = options.service.clone();
    }
    if typst_hooks.recovery_dir.is_none() {
        typst_hooks.recovery_dir = options.recovery_dir.clone();
    }
    typst_hooks.loading_policy = options.loading_policy;
    let typst_factory: Arc<dyn DocumentPluginFactory> =
        TypstPluginFactory::with_hooks(typst_hooks).into_arc();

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
    let open_failure_factory: Arc<dyn DocumentPluginFactory> =
        Arc::new(OpenFailurePluginFactory::with_hooks(media_hooks.clone()));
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
        typst_factory,
        source_factory,
        structured_factory,
        media_factory,
        open_failure_factory,
        pdf_factory,
    ] {
        registry.register(factory)?;
    }

    validate_content_factories(descriptors, &registry)?;
    Ok(registry)
}

/// Collect all declarative command contributions from the validated plugin factory registry.
pub(crate) fn build_plugin_contributions(
    registry: &PluginFactoryRegistry,
) -> Result<PluginContributionRegistry, PluginContributionError> {
    let mut contributions = PluginContributionRegistry::new();
    contributions.register_all_from_factories(registry)?;
    Ok(contributions)
}

#[cfg(test)]
#[path = "../tests/unit/builtin_plugins.rs"]
mod tests;
