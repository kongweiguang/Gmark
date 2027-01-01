// @author kongweiguang

//! `TypstPluginFactory` implementing `DocumentPluginFactory` for `FormatId::TYPST` (`"gmark.typst"`).

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, DocumentViewId, FormatId, FormatRegistry};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandId, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory, PaneItemId, PluginId,
};
use gmark_ui::actions::typst_jump_to_preview_shortcut_display;
use gpui::{App, Window};

use crate::document::{TypstDocumentView, TypstViewMode};
use crate::handle::TypstPaneItemHandle;
use crate::hooks::TypstHostHooks;

/// Stable plugin identifier matching `DocumentPluginRegistry::builtin_default()`.
pub const TYPST_PLUGIN_ID: &str = "gmark.typst";

/// Formats handled by [`TypstPluginFactory`].
pub const TYPST_FORMAT_IDS: [FormatId; 1] = [FormatId::TYPST];

/// Builds the canonical `DocumentPluginDescriptor` for `"gmark.typst"`.
#[must_use]
pub fn typst_plugin_descriptor() -> DocumentPluginDescriptor {
    if let Some(desc) = DocumentPluginRegistry::builtin_default()
        .get(TYPST_PLUGIN_ID)
        .cloned()
    {
        return desc;
    }
    let formats = FormatRegistry::builtin_default()
        .get(FormatId::TYPST)
        .cloned()
        .into_iter()
        .collect();
    DocumentPluginDescriptor {
        id: Cow::Borrowed(TYPST_PLUGIN_ID),
        display_name: Cow::Borrowed("Typst"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed(
            "Built-in Typst Source/Split/Preview editor and compiler plugin",
        ),
        formats,
        provided_views: vec![
            DocumentViewId::source(),
            DocumentViewId::split(),
            DocumentViewId::typst_preview(),
        ],
        capabilities: DocumentCapabilities::typst_document(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}

/// GPUI plugin factory for `FormatId::TYPST`.
pub struct TypstPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    hooks: TypstHostHooks,
}

impl Default for TypstPluginFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl TypstPluginFactory {
    /// Creates a `TypstPluginFactory` with default host hooks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hooks(TypstHostHooks::default())
    }

    /// Creates a `TypstPluginFactory` with injected host hooks.
    #[must_use]
    pub fn with_hooks(hooks: TypstHostHooks) -> Self {
        Self {
            descriptor: typst_plugin_descriptor(),
            format_ids: TYPST_FORMAT_IDS.to_vec(),
            hooks,
        }
    }

    /// Returns a convenient `Arc<Self>` ready to register into `PluginFactoryRegistry`.
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Returns the injected host hooks shared by views created through this factory.
    #[must_use]
    pub fn hooks(&self) -> &TypstHostHooks {
        &self.hooks
    }

    /// Constructs a typed [`TypstPaneItemHandle`] directly from an already-acquired `DocumentLease`.
    pub fn create_from_shared_lease(
        &self,
        path: Option<PathBuf>,
        lease: DocumentLease,
        view_state: Option<&WorkspaceSessionPaneViewState>,
        initial_view: Option<&DocumentViewId>,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> Result<TypstPaneItemHandle> {
        let id = item_id.unwrap_or_default();
        let merged = merge_typst_initial_view(view_state, initial_view);
        let doc = TypstDocumentView::create_from_shared_lease(
            id,
            path,
            lease,
            merged.as_ref(),
            self.hooks.clone(),
            cx,
        )?;
        Ok(TypstPaneItemHandle::new(id, doc))
    }

    /// Constructs a typed [`TypstPaneItemHandle`] for an open request (existing file or untitled).
    pub fn create_typst_handle(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<TypstPaneItemHandle> {
        if open.format_id != FormatId::TYPST {
            bail!(
                "gmark.typst factory does not handle format '{}'",
                open.format_id
            );
        }
        let item_id = open.item_id.unwrap_or_default();
        let merged = merge_typst_initial_view(open.view_state.as_ref(), open.initial_view.as_ref());
        let hooks = self.hooks.clone();
        let doc = match open.path {
            Some(path) => {
                TypstDocumentView::create_from_path(item_id, path, merged.as_ref(), hooks, cx)?
            }
            None => TypstDocumentView::create_untitled(item_id, "", merged.as_ref(), hooks, cx)?,
        };
        Ok(TypstPaneItemHandle::new(item_id, doc))
    }
}

impl DocumentPluginFactory for TypstPluginFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        self.create_typst_handle(open, cx)
            .map(TypstPaneItemHandle::into_any_item)
    }

    /// It is stated that this factory only supports managing shared leases related to `FormatId::TYPST`. This prevents the creation of unnecessary views during format conversions.
    fn supports_shared_lease(&self, format: &FormatId) -> bool {
        *format == FormatId::TYPST
    }

    /// Construct a Typst view based on the existing shared `DocumentLease`, while retaining the original document ID, dirty status, and undo history.
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        if open.format_id != FormatId::TYPST {
            bail!(
                "gmark.typst factory does not handle format '{}'",
                open.format_id
            );
        }
        self.create_from_shared_lease(
            open.path,
            lease,
            open.view_state.as_ref(),
            open.initial_view.as_ref(),
            open.item_id,
            cx,
        )
        .map(TypstPaneItemHandle::into_any_item)
    }

    /// Declares built-in Typst commands scoped strictly to `FormatId::TYPST`.
    fn command_contributions(&self) -> Vec<CommandContribution> {
        let plugin_id = || Some(PluginId::new(TYPST_PLUGIN_ID));
        let cmd = |id: &'static str, title: &'static str, shortcut: Option<gpui::SharedString>| {
            CommandContribution {
                id: CommandId::new(id),
                plugin_id: plugin_id(),
                title: title.into(),
                category: Some("Typst".into()),
                shortcut,
                command: DocumentCommand::Custom(id.to_owned()),
                format_ids: vec![FormatId::TYPST],
                capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
            }
        };
        vec![
            cmd("typst.recompile", "Recompile Typst", None),
            cmd(
                "typst.jump_to_preview",
                "Jump to Preview",
                Some(typst_jump_to_preview_shortcut_display().into()),
            ),
            cmd("typst.next_error", "Next Typst Error", None),
        ]
    }
}

/// Merges `initial_view` into the session view state: explicit persisted `view_mode` takes priority.
fn merge_typst_initial_view(
    view_state: Option<&WorkspaceSessionPaneViewState>,
    initial_view: Option<&DocumentViewId>,
) -> Option<WorkspaceSessionPaneViewState> {
    if view_state.and_then(|s| s.view_mode.as_deref()).is_some() {
        return view_state.cloned();
    }
    let Some(view_id) = initial_view else {
        return view_state.cloned();
    };
    let mode = TypstViewMode::from_document_view_id(view_id);
    let mut merged = view_state.cloned().unwrap_or_default();
    merged.view_mode = Some(mode.as_str().to_owned());
    Some(merged)
}
