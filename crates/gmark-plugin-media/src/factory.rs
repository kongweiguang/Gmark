// @author kongweiguang

//! `MediaPluginFactory` (`gmark.media`) for `FormatId::IMAGE` and `FormatId::SVG`,
//! and `OpenFailurePluginFactory` (`gmark.open_failure`) for `FormatId::OPEN_FAILURE`.

mod routing;

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::{Result, bail};
use gmark_application::{
    DocumentPluginDescriptor, DocumentPluginRegistry, OpenRouteOutcome, OpenedImageRoute,
    OpenedSvgRoute,
};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry, StorageClass,
    ViewDescriptor,
};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandId, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory, PaneItemId, PluginId,
};
use gpui::{App, AppContext as _, Window};

use crate::actions::MediaHostHooks;
use crate::handle::MediaPaneItemHandle;
use crate::i18n::MediaStrings;
use crate::image_view::ImagePreviewView;
use crate::open_failure_view::OpenFailureView;
use crate::svg_document::{SvgDocumentView, SvgViewMode};
use crate::svg_view::SvgPreviewView;
use crate::view_state::{MediaViewKind, MediaViewState, OpenFailureKind};

pub(crate) use routing::plugin_disabled_display_name;
pub use routing::{PluginDisabledInfo, parse_plugin_disabled_payload};
use routing::{failure_from_unsupported, path_extension};

/// Stable plugin identifier matching `DocumentPluginRegistry::builtin_default()`.
pub const MEDIA_PLUGIN_ID: &str = "gmark.media";

/// Formats handled strictly by optional [`MediaPluginFactory`].
pub const MEDIA_FORMAT_IDS: [FormatId; 2] = [FormatId::IMAGE, FormatId::SVG];

/// Stable plugin identifier for the always-on open-failure fallback plugin.
pub const OPEN_FAILURE_PLUGIN_ID: &str = gmark_config::OPEN_FAILURE_PLUGIN_ID;

/// Formats handled strictly by core [`OpenFailurePluginFactory`].
pub const OPEN_FAILURE_FORMAT_IDS: [FormatId; 1] = [FormatId::OPEN_FAILURE];

/// Builds the declarative `DocumentPluginDescriptor` for `gmark.media`.
///
/// Strictly declares `FormatId::SVG` and `FormatId::IMAGE` so disabling `gmark.media`
/// never removes the core `gmark.open_failure` recovery view.
#[must_use]
pub fn media_plugin_descriptor() -> DocumentPluginDescriptor {
    let builtin = FormatRegistry::builtin_default();
    let mut formats = Vec::with_capacity(2);
    if let Some(svg) = builtin.get(FormatId::SVG).cloned() {
        formats.push(svg);
    }
    if let Some(image) = builtin.get(FormatId::IMAGE).cloned() {
        formats.push(image);
    }

    DocumentPluginDescriptor {
        id: Cow::Borrowed(MEDIA_PLUGIN_ID),
        display_name: Cow::Borrowed("Media & SVG"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed(
            "Built-in SVG preview/source/split and read-only raster image preview",
        ),
        formats,
        provided_views: vec![
            DocumentViewId::source(),
            DocumentViewId::split(),
            DocumentViewId::svg_preview(),
            DocumentViewId::image_preview(),
        ],
        capabilities: DocumentCapabilities::read_only_media(),
        supports_recovery: false,
        supports_external_watch: true,
    }
}

/// Builds the declarative `DocumentPluginDescriptor` for `gmark.open_failure`.
///
/// Prefers `DocumentPluginRegistry::builtin_default()` when it registers `gmark.open_failure`
/// and falls back to an inline descriptor so standalone unit tests stay self-contained.
#[must_use]
pub fn open_failure_plugin_descriptor() -> DocumentPluginDescriptor {
    if let Some(descriptor) = DocumentPluginRegistry::builtin_default()
        .get(OPEN_FAILURE_PLUGIN_ID)
        .cloned()
    {
        return descriptor;
    }

    DocumentPluginDescriptor {
        id: Cow::Borrowed(OPEN_FAILURE_PLUGIN_ID),
        display_name: Cow::Borrowed("Open Failure"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("Built-in open failure recovery placeholder view"),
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
    }
}

/// Result of routing an `OpenRouteOutcome` through [`MediaPluginFactory`].
pub enum MediaRouteOpenResult {
    /// Handled directly by `gmark-plugin-media` (Image, Resident SVG, or OpenFailure).
    Opened(MediaPaneItemHandle),
    /// Belongs to another plugin (e.g. >16 MiB SVG degraded to `Paged` -> `plugin-source`).
    Delegated(Box<OpenRouteOutcome>),
}

/// Result of translating an `OpenRouteOutcome` into a `DocumentOpenRequest` for `Workbench`.
pub enum MediaRouteRequest {
    /// Ready to pass to `PluginFactoryRegistry::create_item` / `Workbench::open_document`.
    Request(Box<DocumentOpenRequest>),
    /// Belongs to a non-media plugin (e.g. Markdown, Structured, or Paged Source).
    Delegated(Box<OpenRouteOutcome>),
}

/// Core GPUI plugin factory strictly handling `FormatId::OPEN_FAILURE`.
///
/// Registered separately from the optional `gmark.media` plugin so disabling media/SVG
/// support never breaks open-failure recovery tabs or `PluginDisabled` prompts.
pub struct OpenFailurePluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    hooks: MediaHostHooks,
}

impl Default for OpenFailurePluginFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenFailurePluginFactory {
    /// Creates an `OpenFailurePluginFactory` using default OS system-action hooks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hooks(MediaHostHooks::default())
    }

    /// Creates an `OpenFailurePluginFactory` with custom injected host hooks.
    #[must_use]
    pub fn with_hooks(hooks: MediaHostHooks) -> Self {
        Self {
            descriptor: open_failure_plugin_descriptor(),
            format_ids: OPEN_FAILURE_FORMAT_IDS.to_vec(),
            hooks,
        }
    }

    /// Returns the injected hooks shared by failure views constructed through this factory.
    #[must_use]
    pub fn hooks(&self) -> &MediaHostHooks {
        &self.hooks
    }

    /// Constructs a typed [`MediaPaneItemHandle`] for an `OpenFailureView`.
    pub fn create_open_failure(
        &self,
        path: PathBuf,
        kind: OpenFailureKind,
        message: String,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaPaneItemHandle {
        let id = item_id.unwrap_or_default();
        let hooks = self.hooks.clone();
        let entity = cx.new(|cx| OpenFailureView::new(id, path, kind, message, hooks, cx));
        MediaPaneItemHandle::open_failure(id, entity)
    }

    /// Constructs a typed [`MediaPaneItemHandle`] for a `plugin_disabled` recovery tab.
    pub fn create_plugin_disabled(
        &self,
        path: PathBuf,
        disabled: PluginDisabledInfo,
        message: String,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaPaneItemHandle {
        let id = item_id.unwrap_or_default();
        let hooks = self.hooks.clone();
        let entity = cx.new(|cx| {
            OpenFailureView::with_plugin_disabled(id, path, disabled, message, hooks, cx)
        });
        MediaPaneItemHandle::open_failure(id, entity)
    }
}

impl DocumentPluginFactory for OpenFailurePluginFactory {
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
        if open.format_id != FormatId::OPEN_FAILURE {
            bail!(
                "gmark.open_failure factory does not handle format '{}'",
                open.format_id
            );
        }
        let item_id = open.item_id.unwrap_or_default();
        let path = open.path.unwrap_or_default();
        let hooks = self.hooks.clone();
        if let Some((disabled, payload_message)) =
            parse_plugin_disabled_payload(open.view_state.as_ref())
        {
            let message = payload_message.unwrap_or_default();
            let view = cx.new(|cx| {
                OpenFailureView::with_plugin_disabled(item_id, path, disabled, message, hooks, cx)
            });
            return Ok(MediaPaneItemHandle::open_failure(item_id, view).into_any_item());
        }
        let decoded = MediaViewState::from_session_view_state(
            MediaViewKind::OpenFailure,
            open.view_state.as_ref(),
        );
        let message = decoded
            .failure_message
            .filter(|msg| !msg.trim().is_empty())
            .unwrap_or_else(|| MediaStrings::for_app(cx).open_failed_fallback_message(&path));
        let kind = decoded
            .failure_kind
            .unwrap_or_else(|| OpenFailureKind::classify(&message, path_extension(&path)));
        let view = cx.new(|cx| OpenFailureView::new(item_id, path, kind, message, hooks, cx));
        Ok(MediaPaneItemHandle::open_failure(item_id, view).into_any_item())
    }
}

/// Optional GPUI plugin factory strictly handling `FormatId::IMAGE` and `FormatId::SVG`.
pub struct MediaPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    hooks: MediaHostHooks,
}

impl Default for MediaPluginFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaPluginFactory {
    /// Creates a `MediaPluginFactory` using default OS system-action hooks.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hooks(MediaHostHooks::default())
    }

    /// Creates a `MediaPluginFactory` with custom injected host hooks (event sink, retry, source switch).
    #[must_use]
    pub fn with_hooks(hooks: MediaHostHooks) -> Self {
        Self {
            descriptor: media_plugin_descriptor(),
            format_ids: MEDIA_FORMAT_IDS.to_vec(),
            hooks,
        }
    }

    /// Returns the injected hooks shared by views constructed through this factory.
    #[must_use]
    pub fn hooks(&self) -> &MediaHostHooks {
        &self.hooks
    }

    /// Constructs a typed [`MediaPaneItemHandle`] directly from an [`OpenedImageRoute`].
    pub fn create_image_from_route(
        &self,
        route: &OpenedImageRoute,
        view_state: Option<&WorkspaceSessionPaneViewState>,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaPaneItemHandle {
        let id = item_id.unwrap_or_default();
        let path = route.path.clone();
        let state = view_state.cloned();
        let hooks = self.hooks.clone();
        let entity = cx.new(|cx| ImagePreviewView::with_hooks(id, path, state.as_ref(), hooks, cx));
        MediaPaneItemHandle::image(id, entity)
    }

    /// Constructs a typed [`MediaPaneItemHandle`] directly from a resident [`OpenedSvgRoute`],
    /// preserving the shared `DocumentLease` and `DocumentId` issued by `OpenRouter` inside a
    /// native three-mode [`SvgDocumentView`] (`Source` / `Split` / `Preview`).
    pub fn create_svg_from_route(
        &self,
        route: OpenedSvgRoute,
        view_state: Option<&WorkspaceSessionPaneViewState>,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaPaneItemHandle {
        let id = item_id.unwrap_or_default();
        let path = Some(route.open.file_path.clone());
        let document_id = route.open.document_id;
        let lease = route.open.lease;
        let fallback_handle = lease.handle();
        let state = merge_svg_initial_view(view_state, Some(&route.plan.initial_view));
        let hooks = self.hooks.clone();
        if let Ok(doc) = SvgDocumentView::create_from_shared_lease(
            id,
            path.clone(),
            lease,
            state.as_ref(),
            hooks.clone(),
            cx,
        ) {
            let preview = doc.read(cx).preview_view().clone();
            return MediaPaneItemHandle::svg_document(id, doc, preview);
        }
        let fallback_lease = fallback_handle.lease();
        let entity = cx.new(|cx| {
            SvgPreviewView::from_shared_lease(
                id,
                path,
                fallback_lease,
                document_id,
                state.as_ref(),
                hooks,
                cx,
            )
        });
        MediaPaneItemHandle::svg(id, entity)
    }

    /// Constructs a typed [`MediaPaneItemHandle`] for an `OpenFailureView`.
    ///
    /// Delegates to [`OpenFailurePluginFactory`] so existing callers remain source-compatible
    /// while the composition root migrates to registering `gmark.open_failure` directly.
    pub fn create_open_failure(
        &self,
        path: PathBuf,
        kind: OpenFailureKind,
        message: String,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaPaneItemHandle {
        OpenFailurePluginFactory::with_hooks(self.hooks.clone())
            .create_open_failure(path, kind, message, item_id, cx)
    }

    /// Opens an [`OpenRouteOutcome`] through this factory, returning `Delegated` for non-media routes
    /// (such as >16 MiB SVG files automatically degraded to `OpenRouteOutcome::Paged`).
    pub fn open_from_route(
        &self,
        outcome: OpenRouteOutcome,
        view_state: Option<&WorkspaceSessionPaneViewState>,
        item_id: Option<PaneItemId>,
        cx: &mut App,
    ) -> MediaRouteOpenResult {
        match outcome {
            OpenRouteOutcome::Image(route) => MediaRouteOpenResult::Opened(
                self.create_image_from_route(&route, view_state, item_id, cx),
            ),
            OpenRouteOutcome::Svg(route) => MediaRouteOpenResult::Opened(
                self.create_svg_from_route(route, view_state, item_id, cx),
            ),
            OpenRouteOutcome::Unsupported {
                path,
                extension,
                reason,
            } => {
                if let gmark_application::UnsupportedReason::PluginDisabled { plugin_id, .. } =
                    reason
                {
                    let info = PluginDisabledInfo {
                        plugin_id,
                        plugin_name: None,
                    };
                    return MediaRouteOpenResult::Opened(
                        OpenFailurePluginFactory::with_hooks(self.hooks.clone())
                            .create_plugin_disabled(path, info, String::new(), item_id, cx),
                    );
                }
                let (kind, message) = failure_from_unsupported(&extension, &reason);
                MediaRouteOpenResult::Opened(
                    self.create_open_failure(path, kind, message, item_id, cx),
                )
            }
            OpenRouteOutcome::Failed { path, message, .. } => {
                let ext = path_extension(&path);
                let kind = OpenFailureKind::classify(&message, ext);
                MediaRouteOpenResult::Opened(
                    self.create_open_failure(path, kind, message, item_id, cx),
                )
            }
            other => MediaRouteOpenResult::Delegated(Box::new(other)),
        }
    }
}

impl DocumentPluginFactory for MediaPluginFactory {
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
        let item_id = open.item_id.unwrap_or_default();
        match open.format_id.as_str() {
            "image" => {
                let Some(path) = open.path else {
                    bail!("image preview requires a file path");
                };
                let state = open.view_state;
                let hooks = self.hooks.clone();
                let view = cx.new(|cx| {
                    ImagePreviewView::with_hooks(item_id, path, state.as_ref(), hooks, cx)
                });
                Ok(MediaPaneItemHandle::image(item_id, view).into_any_item())
            }
            "svg" => {
                let state =
                    merge_svg_initial_view(open.view_state.as_ref(), open.initial_view.as_ref());
                let hooks = self.hooks.clone();
                let Some(path) = open.path else {
                    let doc =
                        SvgDocumentView::create_untitled(item_id, "", state.as_ref(), hooks, cx)?;
                    let preview = doc.read(cx).preview_view().clone();
                    return Ok(
                        MediaPaneItemHandle::svg_document(item_id, doc, preview).into_any_item()
                    );
                };
                if let Ok(doc) = SvgDocumentView::create_from_path(
                    item_id,
                    path.clone(),
                    state.as_ref(),
                    hooks.clone(),
                    cx,
                ) {
                    let preview = doc.read(cx).preview_view().clone();
                    return Ok(
                        MediaPaneItemHandle::svg_document(item_id, doc, preview).into_any_item()
                    );
                }
                let view = cx
                    .new(|cx| SvgPreviewView::from_path(item_id, path, state.as_ref(), hooks, cx));
                Ok(MediaPaneItemHandle::svg(item_id, view).into_any_item())
            }
            other => bail!("gmark.media factory does not handle format '{other}'"),
        }
    }

    /// Declares built-in Media zoom commands matching `MediaPaneItemHandle` custom dispatch.
    fn command_contributions(&self) -> Vec<CommandContribution> {
        let plugin_id = || Some(PluginId::new(MEDIA_PLUGIN_ID));
        let cmd = |id: &'static str, title: &'static str| CommandContribution {
            id: CommandId::new(id),
            plugin_id: plugin_id(),
            title: title.into(),
            category: Some("Media".into()),
            shortcut: None,
            command: DocumentCommand::Custom(id.to_owned()),
            format_ids: vec![FormatId::IMAGE, FormatId::SVG],
            capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
        };
        vec![
            cmd("media.zoom_in", "Zoom In"),
            cmd("media.zoom_out", "Zoom Out"),
            cmd("media.zoom_reset", "Actual Size (100%)"),
            cmd("media.fit_width", "Fit Width"),
        ]
    }

    /// Only SVG supports taking over an existing shared `DocumentLease`; bitmap images and open-failure pages reject zero-copy rebinding.
    fn supports_shared_lease(&self, format: &FormatId) -> bool {
        *format == FormatId::SVG
    }

    /// Create a three-mode SVG document view by taking over an existing shared `DocumentLease`, preserving `DocumentId`, dirty state, and undo stack.
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        if open.format_id != FormatId::SVG {
            bail!(
                "gmark.media shared-lease creation does not handle format '{}'",
                open.format_id
            );
        }
        let item_id = open.item_id.unwrap_or_default();
        let state = merge_svg_initial_view(open.view_state.as_ref(), open.initial_view.as_ref());
        let doc = SvgDocumentView::create_from_shared_lease(
            item_id,
            open.path,
            lease,
            state.as_ref(),
            self.hooks.clone(),
            cx,
        )?;
        let preview = doc.read(cx).preview_view().clone();
        Ok(MediaPaneItemHandle::svg_document(item_id, doc, preview).into_any_item())
    }
}

/// Merge `initial_view` into the SVG initial view state: an explicit `view_mode` from session restore always wins over the default open mode.
fn merge_svg_initial_view(
    view_state: Option<&WorkspaceSessionPaneViewState>,
    initial_view: Option<&DocumentViewId>,
) -> Option<WorkspaceSessionPaneViewState> {
    if view_state.and_then(|s| s.view_mode.as_deref()).is_some() {
        return view_state.cloned();
    }
    let Some(view_id) = initial_view else {
        return view_state.cloned();
    };
    let mode = SvgViewMode::from_document_view_id(view_id);
    let mut merged = view_state.cloned().unwrap_or_default();
    merged.view_mode = Some(mode.as_str().to_owned());
    Some(merged)
}
