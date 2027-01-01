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
use crate::i18n::MediaLocale;
use crate::view_state::{MediaViewState, OpenFailureKind};

/// Metadata describing a disabled optional plugin that blocked opening a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDisabledInfo {
    pub plugin_id: String,
    pub plugin_name: Option<String>,
}

/// Parses a `plugin_disabled` payload from `WorkspaceSessionPaneViewState::table_layout`.
///
/// Accepts `{"plugin_disabled": {"plugin_id": ..., "plugin_name": ...}}`,
/// `{"plugin_disabled": "<id>"}`, or `"plugin_disabled"` under `kind == "open_failure"`,
/// for both `gmark.media` and `gmark.open_failure` payloads without modifying `view_state.rs`.
#[must_use]
pub fn parse_plugin_disabled_payload(
    state: Option<&WorkspaceSessionPaneViewState>,
) -> Option<(PluginDisabledInfo, Option<String>)> {
    let map = state?.table_layout.as_ref()?.as_object()?;
    if map.get("kind").and_then(|v| v.as_str()) != Some("open_failure") {
        return None;
    }
    if let Some(plugin) = map.get("plugin").and_then(|v| v.as_str())
        && plugin != "gmark.media"
        && plugin != gmark_config::OPEN_FAILURE_PLUGIN_ID
    {
        return None;
    }
    let info = match map.get("failure_kind")? {
        serde_json::Value::String(tag) if tag == "plugin_disabled" => PluginDisabledInfo {
            // Read only the explicit `plugin_id`; never fall back to the envelope's `plugin` field (e.g. `"gmark.open_failure"`).
            plugin_id: str_field(map, &["plugin_id"]).unwrap_or_default(),
            plugin_name: str_field(map, &["plugin_name", "display_name", "name"]),
        },
        serde_json::Value::Object(obj) => match obj.get("plugin_disabled")? {
            serde_json::Value::String(id) => PluginDisabledInfo {
                plugin_id: id.trim().to_owned(),
                plugin_name: str_field(map, &["plugin_name", "display_name", "name"]),
            },
            serde_json::Value::Object(pd) => PluginDisabledInfo {
                plugin_id: str_field(pd, &["plugin_id"]).unwrap_or_default(),
                plugin_name: str_field(pd, &["plugin_name", "display_name", "name"]),
            },
            _ => return None,
        },
        _ => return None,
    };
    let message = map
        .get("failure_message")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some((info, message))
}

/// Resolves a user-facing localized plugin name for a disabled optional plugin.
pub(crate) fn plugin_disabled_display_name(
    info: &PluginDisabledInfo,
    locale: MediaLocale,
) -> String {
    if let Some(name) = info.plugin_name.as_deref().filter(|n| !n.trim().is_empty()) {
        return name.trim().to_owned();
    }
    match (locale, info.plugin_id.as_str()) {
        (MediaLocale::ZhCn, "gmark.media") => "媒体与 SVG".to_owned(),
        (MediaLocale::EnUs, "gmark.media") => "Media & SVG".to_owned(),
        (MediaLocale::ZhCn, "gmark.structured") => "结构化数据".to_owned(),
        (MediaLocale::EnUs, "gmark.structured") => "Structured Data".to_owned(),
        (_, "gmark.pdf") => "PDF".to_owned(),
        (_, "gmark.typst") => "Typst".to_owned(),
        (_, id) if !id.is_empty() => id.to_owned(),
        (MediaLocale::ZhCn, _) => "插件".to_owned(),
        (MediaLocale::EnUs, _) => "Plugin".to_owned(),
    }
}

fn str_field(map: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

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
            } => MediaRouteRequest::Request(Box::new(build_unsupported_request(
                path,
                &extension,
                &reason,
                entry_point,
                item_id,
            ))),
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
        UnsupportedReason::PluginDisabled { plugin_id, .. } => (
            OpenFailureKind::BinaryUnsupported { extension: ext },
            reason.message() + &format!(" ({plugin_id})"),
        ),
    }
}

pub(super) fn path_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| !ext.is_empty())
}

fn build_unsupported_request(
    path: std::path::PathBuf,
    extension: &str,
    reason: &UnsupportedReason,
    entry_point: OpenEntryPoint,
    item_id: Option<PaneItemId>,
) -> DocumentOpenRequest {
    let view_state = if let UnsupportedReason::PluginDisabled { plugin_id, .. } = reason {
        WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            table_layout: Some(serde_json::json!({
                "plugin": gmark_config::OPEN_FAILURE_PLUGIN_ID,
                "version": 1,
                "kind": "open_failure",
                "failure_kind": { "plugin_disabled": { "plugin_id": plugin_id } },
                "failure_message": "",
            })),
            ..WorkspaceSessionPaneViewState::default()
        }
    } else {
        let (kind, message) = failure_from_unsupported(extension, reason);
        MediaViewState::open_failure(kind, message).to_session_view_state()
    };
    DocumentOpenRequest {
        format_id: FormatId::OPEN_FAILURE,
        path: Some(path),
        recovery_id: None,
        initial_view: Some(DocumentViewId::open_failure()),
        view_state: Some(view_state),
        entry_point,
        item_id,
    }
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
        } => build_unsupported_request(path, &extension, &reason, entry_point, item_id),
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
