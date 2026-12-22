// @author kongweiguang

//! `PdfPluginFactory` implementing `DocumentPluginFactory` for `FormatId::PDF`.

use std::borrow::Cow;

use anyhow::{Result, bail};
use gmark_application::{DocumentPluginDescriptor, OpenedPdfRoute};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, DocumentViewId, FormatId, FormatRegistry};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandId, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory, PaneItemId, PluginId,
};
use gpui::{App, AppContext as _, Window};

use crate::actions::PdfHostHooks;
use crate::handle::PdfPaneItemHandle;
use crate::viewer::PdfViewerView;

/// Stable plugin identifier matching `DocumentPluginRegistry::builtin_default()`.
pub const PDF_PLUGIN_ID: &str = "gmark.pdf";

/// Formats handled by [`PdfPluginFactory`].
pub const PDF_FORMAT_IDS: [FormatId; 1] = [FormatId::PDF];

/// Builds the declarative `DocumentPluginDescriptor` for `gmark.pdf`.
///
/// Mirrors `DocumentPluginRegistry::builtin_default()` so `PluginFactoryRegistry::register`
/// and `validate_content_factories` succeed with exact metadata parity.
#[must_use]
pub fn pdf_plugin_descriptor() -> DocumentPluginDescriptor {
    let builtin = FormatRegistry::builtin_default();
    let formats = builtin.get(FormatId::PDF).cloned().into_iter().collect();

    DocumentPluginDescriptor {
        id: Cow::Borrowed(PDF_PLUGIN_ID),
        display_name: Cow::Borrowed("PDF"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("Built-in read-only PDF reader plugin"),
        formats,
        provided_views: vec![DocumentViewId::pdf_preview()],
        capabilities: DocumentCapabilities::read_only_pdf(),
        supports_recovery: false,
        supports_external_watch: true,
    }
}

/// GPUI plugin factory for `FormatId::PDF`.
pub struct PdfPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    hooks: PdfHostHooks,
}

impl Default for PdfPluginFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfPluginFactory {
    /// Creates a `PdfPluginFactory` using default OS system-action hooks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hooks(PdfHostHooks::default())
    }

    /// Creates a `PdfPluginFactory` with custom injected runtime host hooks.
    #[must_use]
    pub fn with_hooks(hooks: PdfHostHooks) -> Self {
        Self {
            descriptor: pdf_plugin_descriptor(),
            format_ids: PDF_FORMAT_IDS.to_vec(),
            hooks,
        }
    }

    /// Returns the injected host hooks shared by views constructed through this factory.
    #[must_use]
    pub fn hooks(&self) -> &PdfHostHooks {
        &self.hooks
    }

    /// Constructs a typed [`PdfPaneItemHandle`] directly from an [`OpenedPdfRoute`].
    pub fn create_from_route(
        &self,
        route: &OpenedPdfRoute,
        view_state: Option<&WorkspaceSessionPaneViewState>,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> PdfPaneItemHandle {
        let id = item_id.unwrap_or_default();
        let path = route.path.clone();
        let state = view_state.cloned();
        let hooks = self.hooks.clone();
        let entity = cx.new(|cx| PdfViewerView::with_hooks(id, path, state.as_ref(), hooks, cx));
        PdfPaneItemHandle::new(id, entity)
    }
}

impl DocumentPluginFactory for PdfPluginFactory {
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
        if open.format_id != FormatId::PDF {
            bail!(
                "gmark.pdf factory does not handle format '{}'",
                open.format_id
            );
        }
        let Some(path) = open.path else {
            bail!("PDF viewer requires a file path");
        };
        let item_id = open.item_id.unwrap_or_default();
        let state = open.view_state;
        let hooks = self.hooks.clone();
        let view = cx.new(|cx| PdfViewerView::with_hooks(item_id, path, state.as_ref(), hooks, cx));
        Ok(PdfPaneItemHandle::new(item_id, view).into_any_item())
    }

    /// Declares built-in PDF commands matching `PdfPaneItemHandle::dispatch_custom_command`.
    fn command_contributions(&self) -> Vec<CommandContribution> {
        use gmark_plugin_sdk::contributions::CommandCapability;
        let plugin_id = || Some(PluginId::new(PDF_PLUGIN_ID));
        let cmd = |id: &'static str, title: &'static str, capability: CommandCapability| {
            CommandContribution {
                id: CommandId::new(id),
                plugin_id: plugin_id(),
                title: title.into(),
                category: Some("PDF".into()),
                shortcut: None,
                command: DocumentCommand::Custom(id.to_owned()),
                format_ids: vec![FormatId::PDF],
                capability,
            }
        };
        vec![
            cmd("pdf.zoom_in", "Zoom In", CommandCapability::Always),
            cmd("pdf.zoom_out", "Zoom Out", CommandCapability::Always),
            cmd(
                "pdf.zoom_reset",
                "Actual Size (100%)",
                CommandCapability::Always,
            ),
            cmd("pdf.fit_width", "Fit Width", CommandCapability::Always),
            cmd("pdf.fit_page", "Fit Page", CommandCapability::Always),
            cmd("pdf.prev_page", "Previous Page", CommandCapability::Always),
            cmd("pdf.next_page", "Next Page", CommandCapability::Always),
            cmd(
                "pdf.copy_selection",
                "Copy Selection",
                CommandCapability::SelectableText,
            ),
            cmd(
                "pdf.open_system",
                "Open with System",
                CommandCapability::Always,
            ),
            cmd(
                "pdf.reveal_in_manager",
                "Reveal in File Manager",
                CommandCapability::Always,
            ),
            cmd("pdf.retry", "Reload", CommandCapability::Always),
        ]
    }
}
