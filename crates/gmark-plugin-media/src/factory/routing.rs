// @author kongweiguang

//! Route-to-request bridging between `OpenRouter`, `WorkspaceSession`, `ClosedTabRecord`,
//! and `MediaPluginFactory` (BUG-04 closed-loop routing).

use std::path::Path;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter, UnsupportedReason};
use gmark_config::{
    WorkspaceSessionDocumentRef, WorkspaceSessionPaneViewState, WorkspaceSessionTab,
};
use gmark_document_core::{DocumentViewId, FormatId, LoadingPolicy};
use gmark_plugin_sdk::{ClosedTabRecord, DocumentOpenRequest, PaneItemId};

use super::{MediaPluginFactory, MediaRouteRequest};
use crate::view_state::{MediaViewState, OpenFailureKind};

impl MediaPluginFactory {
    /// Translates an [`OpenRouteOutcome`] into a `DocumentOpenRequest` for `Workbench` / `PluginFactoryRegistry`.
    #[must_use]
    pub fn request_for_route(
        outcome: OpenRouteOutcome,
        entry_point: OpenEntryPoint,
        view_state: Option<WorkspaceSessionPaneViewState>,
        item_id: Option<PaneItemId>,
    ) -> MediaRouteRequest {
        match outcome {
            OpenRouteOutcome::Image(route) => {
                MediaRouteRequest::Request(Box::new(DocumentOpenRequest {
                    format_id: FormatId::IMAGE,
                    path: Some(route.path),
                    recovery_id: None,
                    initial_view: Some(DocumentViewId::image_preview()),
                    view_state,
                    entry_point,
                    item_id,
                }))
            }
            OpenRouteOutcome::Svg(route) => {
                MediaRouteRequest::Request(Box::new(DocumentOpenRequest {
                    format_id: FormatId::SVG,
                    path: Some(route.open.file_path),
                    recovery_id: None,
                    initial_view: Some(route.plan.initial_view),
                    view_state,
                    entry_point,
                    item_id,
                }))
            }
            OpenRouteOutcome::Unsupported {
                path,
                extension,
                reason,
            } => {
                let (kind, message) = failure_from_unsupported(&extension, &reason);
                let failure_state =
                    MediaViewState::open_failure(kind, message).to_session_view_state();
                MediaRouteRequest::Request(Box::new(DocumentOpenRequest {
                    format_id: FormatId::OPEN_FAILURE,
                    path: Some(path),
                    recovery_id: None,
                    initial_view: Some(DocumentViewId::open_failure()),
                    view_state: Some(failure_state),
                    entry_point,
                    item_id,
                }))
            }
            OpenRouteOutcome::Failed { path, message, .. } => {
                let ext = path_extension(&path);
                let kind = OpenFailureKind::classify(&message, ext);
                let failure_state =
                    MediaViewState::open_failure(kind, message).to_session_view_state();
                MediaRouteRequest::Request(Box::new(DocumentOpenRequest {
                    format_id: FormatId::OPEN_FAILURE,
                    path: Some(path),
                    recovery_id: None,
                    initial_view: Some(DocumentViewId::open_failure()),
                    view_state: Some(failure_state),
                    entry_point,
                    item_id,
                }))
            }
            other => MediaRouteRequest::Delegated(Box::new(other)),
        }
    }

    /// Routes a persisted `WorkspaceSessionTab` through `OpenRouter` using `OpenEntryPoint::SessionRestore`.
    ///
    /// Guarantees `.svg` and raster images restore to `FormatId::SVG` / `FormatId::IMAGE`
    /// with preserved zoom state instead of degrading to plain text (BUG-04).
    #[must_use]
    pub fn request_for_session_tab(
        tab: &WorkspaceSessionTab,
        router: &OpenRouter,
        policy: LoadingPolicy,
    ) -> DocumentOpenRequest {
        let item_id = Some(PaneItemId::from_uuid(tab.id));
        let WorkspaceSessionDocumentRef::File(path) = &tab.document else {
            return DocumentOpenRequest {
                format_id: FormatId::OPEN_FAILURE,
                path: None,
                recovery_id: match &tab.document {
                    WorkspaceSessionDocumentRef::Recovery(id) => Some(*id),
                    WorkspaceSessionDocumentRef::File(_) => None,
                },
                initial_view: Some(DocumentViewId::open_failure()),
                view_state: Some(tab.state.clone()),
                entry_point: OpenEntryPoint::SessionRestore,
                item_id,
            };
        };
        let outcome = router.prepare_open_for(OpenEntryPoint::SessionRestore, path, policy);
        match Self::request_for_route(
            outcome,
            OpenEntryPoint::SessionRestore,
            Some(tab.state.clone()),
            item_id,
        ) {
            MediaRouteRequest::Request(request) => *request,
            MediaRouteRequest::Delegated(other) => fallback_delegated_request(
                *other,
                OpenEntryPoint::SessionRestore,
                Some(tab.state.clone()),
                item_id,
            ),
        }
    }

    /// Routes a `ClosedTabRecord` through `OpenRouter` using `OpenEntryPoint::ReopenClosedTab`.
    ///
    /// Guarantees closing and reopening `.svg` or `.png` tabs restores media views with zoom intact.
    #[must_use]
    pub fn request_for_closed_tab(
        record: &ClosedTabRecord,
        router: &OpenRouter,
        policy: LoadingPolicy,
    ) -> DocumentOpenRequest {
        let Some(path) = record.path.as_deref() else {
            return DocumentOpenRequest {
                format_id: record.format_id.clone(),
                path: None,
                recovery_id: record.recovery_id,
                initial_view: None,
                view_state: Some(record.view_state.clone()),
                entry_point: OpenEntryPoint::ReopenClosedTab,
                item_id: None,
            };
        };
        let outcome = router.prepare_open_for(OpenEntryPoint::ReopenClosedTab, path, policy);
        match Self::request_for_route(
            outcome,
            OpenEntryPoint::ReopenClosedTab,
            Some(record.view_state.clone()),
            None,
        ) {
            MediaRouteRequest::Request(request) => *request,
            MediaRouteRequest::Delegated(other) => fallback_delegated_request(
                *other,
                OpenEntryPoint::ReopenClosedTab,
                Some(record.view_state.clone()),
                None,
            ),
        }
    }
}

pub(super) fn failure_from_unsupported(
    extension: &str,
    reason: &UnsupportedReason,
) -> (OpenFailureKind, String) {
    let ext = (!extension.is_empty()).then(|| extension.to_owned());
    match reason {
        UnsupportedReason::KnownBinaryContainer => (
            OpenFailureKind::BinaryUnsupported { extension: ext },
            if extension.is_empty() {
                "Binary container files cannot be opened in the editor".to_owned()
            } else {
                format!("Unsupported binary file type '.{extension}'")
            },
        ),
        UnsupportedReason::BinaryContentProbed(detail) => (
            OpenFailureKind::BinaryUnsupported { extension: ext },
            detail.clone(),
        ),
        UnsupportedReason::UnsupportedStorageClass => (
            OpenFailureKind::BinaryUnsupported { extension: ext },
            "Unsupported structured storage format".to_owned(),
        ),
    }
}

pub(super) fn path_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| !ext.is_empty())
}

fn fallback_delegated_request(
    outcome: OpenRouteOutcome,
    entry_point: OpenEntryPoint,
    view_state: Option<WorkspaceSessionPaneViewState>,
    item_id: Option<PaneItemId>,
) -> DocumentOpenRequest {
    match outcome {
        OpenRouteOutcome::Markdown(route) => DocumentOpenRequest {
            format_id: route.format_id,
            path: Some(route.open.file_path),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::StructuredOrSource(route) => DocumentOpenRequest {
            format_id: route.format_id,
            path: Some(route.open.file_path),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Paged(route) => DocumentOpenRequest {
            format_id: FormatId::PLAIN_TEXT,
            path: Some(route.open.file_path),
            recovery_id: None,
            initial_view: Some(DocumentViewId::new("paged-source")),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Image(route) => DocumentOpenRequest {
            format_id: FormatId::IMAGE,
            path: Some(route.path),
            recovery_id: None,
            initial_view: Some(DocumentViewId::image_preview()),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Pdf(route) => DocumentOpenRequest {
            format_id: FormatId::PDF,
            path: Some(route.path),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Svg(route) => DocumentOpenRequest {
            format_id: FormatId::SVG,
            path: Some(route.open.file_path),
            recovery_id: None,
            initial_view: Some(route.plan.initial_view),
            view_state,
            entry_point,
            item_id,
        },
        OpenRouteOutcome::Unsupported {
            path,
            extension,
            reason,
        } => {
            let (kind, message) = failure_from_unsupported(&extension, &reason);
            DocumentOpenRequest {
                format_id: FormatId::OPEN_FAILURE,
                path: Some(path),
                recovery_id: None,
                initial_view: Some(DocumentViewId::open_failure()),
                view_state: Some(
                    MediaViewState::open_failure(kind, message).to_session_view_state(),
                ),
                entry_point,
                item_id,
            }
        }
        OpenRouteOutcome::Failed { path, message, .. } => {
            let kind = OpenFailureKind::classify(&message, path_extension(&path));
            DocumentOpenRequest {
                format_id: FormatId::OPEN_FAILURE,
                path: Some(path),
                recovery_id: None,
                initial_view: Some(DocumentViewId::open_failure()),
                view_state: Some(
                    MediaViewState::open_failure(kind, message).to_session_view_state(),
                ),
                entry_point,
                item_id,
            }
        }
    }
}
