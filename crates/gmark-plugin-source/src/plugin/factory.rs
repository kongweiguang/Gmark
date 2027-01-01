// @author kongweiguang

//! Source plugin factory, open options, and built-in descriptor.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_document_core::{DocumentCapabilities, FormatId, LoadingPolicy};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, PaneItemEventSink,
};
use gpui::{App, AppContext as _, Window};

use crate::shared_doc::SharedSourceDocument;
use crate::surface::{SourceSurfaceConfig, SourceSurfaceView};

use super::SourcePaneItemHandle;

/// Shared factory options controlling loading policy, recovery directory, and event callbacks.
#[derive(Clone, Default)]
pub struct SourceOpenOptions {
    pub service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

/// Plugin factory for `FormatId::PLAIN_TEXT` and arbitrary-format Paged fallback.
pub struct SourcePluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    options: SourceOpenOptions,
}

impl SourcePluginFactory {
    /// Constructs a factory matching the built-in `"gmark.source"` descriptor.
    #[must_use]
    pub fn new(options: SourceOpenOptions) -> Self {
        let descriptor = builtin_source_descriptor();
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Self {
            descriptor,
            format_ids,
            options,
        }
    }

    /// Returns a convenient `Arc<Self>` ready to register into `PluginFactoryRegistry`.
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Creates a concrete [`SourcePaneItemHandle`] for an open request.
    pub fn create_source_handle(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        self.create_source_handle_with_policy(open, self.options.loading_policy, cx)
    }

    /// Explicitly opens any text format as a Paged fallback source view.
    pub fn create_paged_fallback_item(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        let mut policy = self.options.loading_policy;
        policy.force_safe_source = true;
        self.create_source_handle_with_policy(open, policy, cx)
    }

    /// Opens through one policy path so normal and forced-Paged creation share lease invariants.
    fn create_source_handle_with_policy(
        &self,
        open: DocumentOpenRequest,
        policy: LoadingPolicy,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        let item_id = open.item_id.unwrap_or_default();
        let format_id = open.format_id;
        let config = SourceSurfaceConfig {
            item_id,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let (doc, probe) = match open.path.as_deref() {
            Some(path) => SharedSourceDocument::open_path(
                path,
                format_id.clone(),
                policy,
                self.options.service.as_ref(),
            )?,
            None => SharedSourceDocument::new_untitled(format_id.clone(), "")?,
        };
        let file_path = open.path.clone();
        let view_state = open.view_state.clone();
        let view_format_id = format_id.clone();
        let surface = cx.new(|cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                doc,
                probe,
                view_format_id,
                file_path,
                config,
                cx,
            );
            if let Some(state) = &view_state {
                view.restore_view_state(state, cx);
            }
            view
        });
        Ok(SourcePaneItemHandle::new(
            item_id,
            format_id,
            surface,
            self.options.clone(),
        ))
    }
}

impl DocumentPluginFactory for SourcePluginFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn supports_shared_lease(&self, format: &FormatId) -> bool {
        *format == FormatId::PLAIN_TEXT
    }

    /// When switching between plugins to a plain text interface, the existing shared leases can be directly reused. The undo stack, dirty states, and recovery threads are retained.
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let item_id = open.item_id.unwrap_or_default();
        let format_id = open.format_id;
        let config = SourceSurfaceConfig {
            item_id,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let view_state = open.view_state.clone();
        let surface = SourceSurfaceView::create_from_existing_lease(
            lease,
            format_id.clone(),
            open.path,
            config,
            cx,
        )?;
        if let Some(state) = &view_state {
            surface.update(cx, |view, cx| view.restore_view_state(state, cx));
        }
        Ok(SourcePaneItemHandle::new(item_id, format_id, surface, self.options.clone()).into_any())
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        if open
            .initial_view
            .as_ref()
            .is_some_and(|view| view.as_str() == "paged-source")
        {
            return self
                .create_paged_fallback_item(open, cx)
                .map(SourcePaneItemHandle::into_any);
        }
        self.create_source_handle(open, cx)
            .map(SourcePaneItemHandle::into_any)
    }
}

/// Returns the canonical `"gmark.source"` plugin descriptor from `DocumentPluginRegistry`.
#[must_use]
pub fn builtin_source_descriptor() -> DocumentPluginDescriptor {
    let registry = DocumentPluginRegistry::builtin_default();
    if let Some(desc) = registry.get("gmark.source").cloned() {
        return desc;
    }
    let formats = gmark_document_core::FormatRegistry::builtin_default()
        .get(FormatId::PLAIN_TEXT)
        .cloned()
        .into_iter()
        .collect();
    DocumentPluginDescriptor {
        id: Cow::Borrowed("gmark.source"),
        display_name: Cow::Borrowed("Plain Text Source"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("Built-in plain text and large-file paged source host"),
        formats,
        provided_views: vec![gmark_document_core::DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}
