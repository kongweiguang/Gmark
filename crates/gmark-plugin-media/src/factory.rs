// @author kongweiguang

//! `MediaPluginFactory` implementing `DocumentPluginFactory` for `FormatId::IMAGE`,
//! `FormatId::SVG`, and `FormatId::OPEN_FAILURE`.

mod routing;

use std::path::PathBuf;

use anyhow::{Result, bail};
use gmark_application::{
    DocumentPluginDescriptor, OpenRouteOutcome, OpenedImageRoute, OpenedSvgRoute,
};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry, StorageClass,
    ViewDescriptor,
};
use gmark_workbench::{AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, PaneItemId};
use gpui::{App, AppContext as _, Window};

use crate::actions::MediaHostHooks;
use crate::handle::MediaPaneItemHandle;
use crate::i18n::MediaStrings;
use crate::image_view::ImagePreviewView;
use crate::open_failure_view::OpenFailureView;
use crate::svg_view::SvgPreviewView;
use crate::view_state::{MediaViewKind, MediaViewState, OpenFailureKind};

use routing::{failure_from_unsupported, path_extension};

/// Stable plugin identifier matching `DocumentPluginRegistry::builtin_default()`.
pub const MEDIA_PLUGIN_ID: &str = "gmark.media";

/// Formats handled by [`MediaPluginFactory`].
pub const MEDIA_FORMAT_IDS: [FormatId; 3] =
    [FormatId::IMAGE, FormatId::SVG, FormatId::OPEN_FAILURE];

/// Builds the declarative `DocumentPluginDescriptor` for `gmark.media`.
///
/// Declares `FormatId::SVG`, `FormatId::IMAGE`, and `FormatId::OPEN_FAILURE` so
/// `PluginFactoryRegistry::register` and `validate_content_factories` both pass cleanly.
#[must_use]
pub fn media_plugin_descriptor() -> DocumentPluginDescriptor {
    let builtin = FormatRegistry::builtin_default();
    let mut formats = Vec::with_capacity(3);
    if let Some(svg) = builtin.get(FormatId::SVG).cloned() {
        formats.push(svg);
    }
    if let Some(image) = builtin.get(FormatId::IMAGE).cloned() {
        formats.push(image);
    }
    formats.push(FormatDescriptor {
        id: FormatId::OPEN_FAILURE,
        label: "Open Failure",
        extensions: &[],
        priority: 0,
        storage_class: StorageClass::BinaryReadOnly,
        supports_paged_fallback: false,
        default_view: DocumentViewId::open_failure(),
        allowed_views: vec![ViewDescriptor::open_failure()],
        default_capabilities: DocumentCapabilities::read_only_media(),
        legacy_document_format: None,
    });

    DocumentPluginDescriptor {
        id: MEDIA_PLUGIN_ID,
        display_name: "Media & SVG",
        version: "1.0.0",
        description: "Built-in SVG preview, read-only raster image preview, and open failure view",
        formats,
        provided_views: vec![
            DocumentViewId::source(),
            DocumentViewId::svg_preview(),
            DocumentViewId::image_preview(),
            DocumentViewId::open_failure(),
        ],
        capabilities: DocumentCapabilities::read_only_media(),
        supports_recovery: false,
        supports_external_watch: true,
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

/// GPUI plugin factory for `FormatId::IMAGE`, `FormatId::SVG`, and `FormatId::OPEN_FAILURE`.
pub struct MediaPluginFactory {
    descriptor: DocumentPluginDescriptor,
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
    /// preserving the shared `DocumentLease` and `DocumentId` issued by `OpenRouter`.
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
        let state = view_state.cloned();
        let hooks = self.hooks.clone();
        let entity = cx.new(|cx| {
            SvgPreviewView::from_shared_lease(
                id,
                path,
                lease,
                document_id,
                state.as_ref(),
                hooks,
                cx,
            )
        });
        MediaPaneItemHandle::svg(id, entity)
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
        &MEDIA_FORMAT_IDS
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
        match open.format_id {
            FormatId::IMAGE => {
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
            FormatId::SVG => {
                let Some(path) = open.path else {
                    bail!("SVG preview requires a file path");
                };
                let state = open.view_state;
                let hooks = self.hooks.clone();
                let shared = hooks
                    .on_acquire_svg_lease
                    .as_ref()
                    .and_then(|acquire| acquire(&path));
                let view = if let Some((lease, document_id)) = shared {
                    cx.new(|cx| {
                        SvgPreviewView::from_shared_lease(
                            item_id,
                            Some(path),
                            lease,
                            document_id,
                            state.as_ref(),
                            hooks,
                            cx,
                        )
                    })
                } else {
                    cx.new(|cx| SvgPreviewView::from_path(item_id, path, state.as_ref(), hooks, cx))
                };
                Ok(MediaPaneItemHandle::svg(item_id, view).into_any_item())
            }
            FormatId::OPEN_FAILURE => {
                let path = open.path.unwrap_or_default();
                let decoded = MediaViewState::from_session_view_state(
                    MediaViewKind::OpenFailure,
                    open.view_state.as_ref(),
                );
                let message = decoded
                    .failure_message
                    .unwrap_or_else(|| MediaStrings::for_app(cx).open_failed_fallback_message(&path));
                let kind = decoded
                    .failure_kind
                    .unwrap_or_else(|| OpenFailureKind::classify(&message, path_extension(&path)));
                let hooks = self.hooks.clone();
                let view =
                    cx.new(|cx| OpenFailureView::new(item_id, path, kind, message, hooks, cx));
                Ok(MediaPaneItemHandle::open_failure(item_id, view).into_any_item())
            }
            other => bail!("gmark.media factory does not handle format '{other}'"),
        }
    }
}
