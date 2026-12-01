// @author kongweiguang

//! JSON Graph value-edit target resolution, revision-checked transaction commit, and edit modal.

use std::ops::Range;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_json_graph::{
    JsonGraphField, JsonGraphItemId, JsonGraphNode, JsonGraphSnapshot, JsonValueKind,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{
    App, Context, Div, Focusable as _, MouseButton, SharedString, Stateful, Styled, Window, div,
    prelude::*, px,
};

use crate::view::StructuredSurfaceView;

use super::state::JsonGraphState;

const MAX_GRAPH_EDIT_BYTES: u64 = 256 * 1024;

/// Validation or concurrency reason preventing an in-place JSON Graph edit from committing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonGraphEditIssue {
    Invalid,
    Stale,
    TooLarge,
    ReadOnly,
}

/// Source-backed target range and expected JSON value kind for one node or field edit session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonGraphEditTarget {
    pub item_id: JsonGraphItemId,
    pub label: SharedString,
    pub kind: JsonValueKind,
    pub range: Range<u64>,
    pub document_epoch: u64,
    pub base_revision: u64,
}

/// Builds a [`JsonGraphEditTarget`] from a graph container node.
#[must_use]
pub fn node_edit_target(snapshot: &JsonGraphSnapshot, node: &JsonGraphNode) -> JsonGraphEditTarget {
    JsonGraphEditTarget {
        item_id: node.id.clone(),
        label: SharedString::from(node.label.as_ref().to_owned()),
        kind: node.kind,
        range: node.source.range.clone(),
        document_epoch: snapshot.document_epoch,
        base_revision: snapshot.revision,
    }
}

/// Builds a [`JsonGraphEditTarget`] from a scalar field inside a graph card.
#[must_use]
pub fn field_edit_target(
    snapshot: &JsonGraphSnapshot,
    field: &JsonGraphField,
) -> JsonGraphEditTarget {
    JsonGraphEditTarget {
        item_id: field.id.clone(),
        label: SharedString::from(field.label.as_ref().to_owned()),
        kind: field.kind,
        range: field.source.range.clone(),
        document_epoch: snapshot.document_epoch,
        base_revision: snapshot.revision,
    }
}

/// Resolves an editable target (node or field) by `item_id` from the active snapshot.
#[must_use]
pub fn resolve_edit_target(
    snapshot: &JsonGraphSnapshot,
    item_id: &JsonGraphItemId,
) -> Option<JsonGraphEditTarget> {
    if let Some(node) = snapshot
        .projection()
        .nodes
        .iter()
        .find(|node| node.id == *item_id)
    {
        return Some(node_edit_target(snapshot, node));
    }
    snapshot
        .projection()
        .nodes
        .iter()
        .flat_map(|node| node.fields.iter())
        .find(|field| field.id == *item_id)
        .map(|field| field_edit_target(snapshot, field))
}

/// Starts editing `target` in `state`, loading its current source bytes into `TextInput`.
pub fn begin_edit(
    state: &mut JsonGraphState,
    document: &SharedSourceDocument,
    read_only: bool,
    target: JsonGraphEditTarget,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    state.context_menu = None;
    if read_only {
        state.edit_error = Some("Non-UTF-8 or read-only document cannot be edited.".into());
        state.edit_issue = Some(JsonGraphEditIssue::ReadOnly);
        state.edit_target = Some(target);
        state.edit_original = None;
        return;
    }
    let byte_len = target.range.end.saturating_sub(target.range.start);
    let content = if byte_len <= MAX_GRAPH_EDIT_BYTES {
        document
            .read_range(target.range.clone())
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    };
    let Some(content) = content else {
        state.edit_error = Some(
            format!("Value exceeds inline edit limit ({byte_len} bytes); edit in Source view.")
                .into(),
        );
        state.edit_issue = Some(JsonGraphEditIssue::TooLarge);
        state.edit_original = None;
        state.edit_target = Some(target);
        state.edit_input.update(cx, |input, cx| {
            input.set_text_silent(String::new(), cx);
        });
        return;
    };
    state.edit_error = None;
    state.edit_issue = None;
    state.edit_original = Some(Arc::from(content.as_str()));
    state.edit_target = Some(target);
    state.edit_input.update(cx, |input, cx| {
        input.set_text_silent(content, cx);
    });
    if let Some(window) = window {
        let handle = state.edit_input.read(cx).focus_handle(cx);
        window.focus(&handle);
    }
}

/// Validates and commits the active JSON Graph edit directly through a source `Transaction`.
///
/// Returns `Ok(true)` when a revision-advancing edit was applied, `Ok(false)` when validation or
/// concurrency guards rejected the edit (error recorded on `state`).
pub fn commit_edit(
    state: &mut JsonGraphState,
    document: &SharedSourceDocument,
    document_epoch: u64,
    read_only: bool,
    cx: &App,
) -> bool {
    let Some(target) = state.edit_target.clone() else {
        return false;
    };
    if read_only {
        state.edit_error = Some("Non-UTF-8 or read-only document cannot be edited.".into());
        state.edit_issue = Some(JsonGraphEditIssue::ReadOnly);
        return false;
    }
    let replacement = state.edit_input.read(cx).text().trim().to_owned();
    if target.document_epoch != document_epoch || document.revision() != target.base_revision {
        state.edit_error = Some("Source changed since edit opened; reload value first.".into());
        state.edit_issue = Some(JsonGraphEditIssue::Stale);
        return false;
    }
    let valid = serde_json::from_str::<serde_json::Value>(&replacement).is_ok_and(|value| {
        match target.kind {
            JsonValueKind::Object => value.is_object(),
            JsonValueKind::Array => value.is_array(),
            JsonValueKind::String
            | JsonValueKind::Number
            | JsonValueKind::Boolean
            | JsonValueKind::Null => !value.is_object() && !value.is_array(),
        }
    });
    if !valid {
        state.edit_error = Some("Enter a valid JSON value matching this node's type.".into());
        state.edit_issue = Some(JsonGraphEditIssue::Invalid);
        return false;
    }
    match document.replace_range(target.range, replacement) {
        Ok(_) => {
            cancel_edit(state);
            true
        }
        Err(error) => {
            state.edit_error = Some(error.to_string().into());
            state.edit_issue = Some(JsonGraphEditIssue::Stale);
            false
        }
    }
}

/// Dismisses the active JSON Graph edit modal without mutating the shared document.
pub fn cancel_edit(state: &mut JsonGraphState) {
    state.edit_target = None;
    state.edit_original = None;
    state.edit_error = None;
    state.edit_issue = None;
}

/// Renders the modal overlay for editing a JSON node or scalar field using `TextInput`.
pub fn render_edit_overlay(
    state: &JsonGraphState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> Option<Stateful<Div>> {
    let target = state.edit_target.clone()?;
    let wb = &colors.workbench;
    let overlay_mat = wb.material(SurfaceKind::GlassStrong, prefs);
    let control_mat = wb.material(SurfaceKind::Glass, prefs);
    let error = state.edit_error.clone();
    let issue = state.edit_issue;
    let title = format!("Edit JSON Value · {}", target.label);

    Some(
        div()
            .id("structured-json-edit-overlay")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .bg(wb.overlay_scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_json_graph_edit(cx)),
            )
            .child(
                div()
                    .id("structured-json-edit-panel")
                    .w(px(460.0))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(overlay_mat.border)
                    .bg(overlay_mat.background)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(wb.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if error.is_some() {
                                wb.warning
                            } else {
                                overlay_mat.border
                            })
                            .bg(wb.input_surface)
                            .child(text_input_host(&state.edit_input)),
                    )
                    .children(
                        error.map(|msg| div().text_size(px(11.0)).text_color(wb.danger).child(msg)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("structured-json-edit-cancel")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(control_mat.background)
                                    .hover(|s| s.bg(wb.control_hover))
                                    .text_size(px(12.0))
                                    .text_color(wb.text_secondary)
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_json_graph_edit(cx);
                                    })),
                            )
                            .children(
                                (!matches!(
                                    issue,
                                    Some(
                                        JsonGraphEditIssue::TooLarge | JsonGraphEditIssue::ReadOnly
                                    )
                                ))
                                .then(|| {
                                    div()
                                        .id("structured-json-edit-save")
                                        .px(px(12.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .bg(wb.accent)
                                        .hover(|s| s.bg(wb.accent_hover))
                                        .text_size(px(12.0))
                                        .text_color(wb.text_inverse)
                                        .child("Apply")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.commit_json_graph_edit(cx);
                                        }))
                                }),
                            ),
                    ),
            ),
    )
}
