// @author kongweiguang

//! JSON Graph value-edit target resolution, revision-checked transaction commit, and edit modal.

use std::ops::Range;
use std::sync::Arc;

use crate::json_graph_model::{
    JsonGraphField, JsonGraphItemId, JsonGraphNode, JsonGraphSnapshot, JsonValueKind,
};
use gmark_config::ResolvedVisualPreferences;
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{
    AnyElement, App, Context, Focusable as _, MouseButton, SharedString, Styled, Window, anchored,
    deferred, div, point, prelude::*, px, relative,
};

use crate::i18n;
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
        state.edit_error = Some(i18n::json_graph_edit_read_only_error(cx));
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
        state.edit_error = Some(i18n::json_graph_edit_too_large_error(cx, byte_len));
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
        window.focus(&handle, cx);
    }
}

/// Pre-validated JSON Graph edit ready to be written through `SourceSurfaceView::replace_document_range`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedJsonGraphEdit {
    pub range: Range<u64>,
    pub replacement: String,
}

/// Outcome of validating an active JSON Graph edit before source writeback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedJsonGraphOutcome {
    Apply(PreparedJsonGraphEdit),
    Unchanged,
    Rejected,
}

/// Validates and prepares the active JSON Graph edit without mutating `document` yet.
///
/// Allows replacing any JSON node or field with any valid JSON value (`null <-> {}/[]`,
/// scalar <-> container, etc.), and skips writeback cleanly when the trimmed value is unchanged.
pub fn prepare_commit(
    state: &mut JsonGraphState,
    document: &SharedSourceDocument,
    document_epoch: u64,
    read_only: bool,
    cx: &App,
) -> PreparedJsonGraphOutcome {
    let Some(target) = state.edit_target.clone() else {
        return PreparedJsonGraphOutcome::Unchanged;
    };
    if read_only {
        state.edit_error = Some(i18n::json_graph_edit_read_only_error(cx));
        state.edit_issue = Some(JsonGraphEditIssue::ReadOnly);
        return PreparedJsonGraphOutcome::Rejected;
    }
    let replacement = state.edit_input.read(cx).text().trim().to_owned();
    if target.document_epoch != document_epoch || document.revision() != target.base_revision {
        state.edit_error = Some(i18n::json_graph_edit_stale_error(cx));
        state.edit_issue = Some(JsonGraphEditIssue::Stale);
        return PreparedJsonGraphOutcome::Rejected;
    }
    if serde_json::from_str::<serde_json::Value>(&replacement).is_err() {
        state.edit_error = Some(i18n::json_graph_edit_invalid_error(cx));
        state.edit_issue = Some(JsonGraphEditIssue::Invalid);
        return PreparedJsonGraphOutcome::Rejected;
    }
    if state
        .edit_original
        .as_deref()
        .is_some_and(|original| original.trim() == replacement)
    {
        cancel_edit(state);
        return PreparedJsonGraphOutcome::Unchanged;
    }
    PreparedJsonGraphOutcome::Apply(PreparedJsonGraphEdit {
        range: target.range,
        replacement,
    })
}

/// Validates and commits the active JSON Graph edit directly through a source `Transaction`.
///
/// Returns `true` when a revision-advancing edit was applied, `false` when unchanged or rejected.
pub fn commit_edit(
    state: &mut JsonGraphState,
    document: &SharedSourceDocument,
    document_epoch: u64,
    read_only: bool,
    cx: &App,
) -> bool {
    let PreparedJsonGraphOutcome::Apply(prepared) =
        prepare_commit(state, document, document_epoch, read_only, cx)
    else {
        return false;
    };
    match document.replace_range(prepared.range, prepared.replacement) {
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

/// Renders the modal overlay via `deferred` + `anchored` full-viewport backdrop so it never clips
/// inside narrow Split panes and keeps all controls inside the window viewport.
pub fn render_edit_overlay(
    state: &JsonGraphState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    window: &Window,
    cx: &mut Context<StructuredSurfaceView>,
) -> Option<AnyElement> {
    let target = state.edit_target.clone()?;
    let wb = &colors.workbench;
    let viewport = window.viewport_size();
    let overlay_mat = wb.material(SurfaceKind::GlassStrong, prefs);
    let control_mat = wb.material(SurfaceKind::Glass, prefs);
    let error = state.edit_error.clone();
    let issue = state.edit_issue;
    let title = i18n::json_graph_edit_title(cx, target.label.as_ref());

    let mut panel = div()
        .id("structured-json-edit-panel")
        .debug_selector(|| "structured-json-edit-panel".to_owned())
        .w(px(460.0))
        .max_w(relative(0.92))
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(overlay_mat.border)
        .bg(overlay_mat.background)
        .occlude()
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
                .w_full()
                .child(text_input_host(&state.edit_input)),
        )
        .children(error.map(|msg| div().text_size(px(11.0)).text_color(wb.danger).child(msg)))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(
                    div()
                        .id("structured-json-edit-cancel")
                        .debug_selector(|| "structured-json-edit-cancel".to_owned())
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(control_mat.background)
                        .hover(|s| s.bg(wb.control_hover))
                        .text_size(px(12.0))
                        .text_color(wb.text_secondary)
                        .child(i18n::cancel_label(cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_json_graph_edit(cx);
                        })),
                )
                .children(
                    (!matches!(
                        issue,
                        Some(JsonGraphEditIssue::TooLarge | JsonGraphEditIssue::ReadOnly)
                    ))
                    .then(|| {
                        div()
                            .id("structured-json-edit-save")
                            .debug_selector(|| "structured-json-edit-save".to_owned())
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(wb.accent)
                            .hover(|s| s.bg(wb.accent_hover))
                            .text_size(px(12.0))
                            .text_color(wb.text_inverse)
                            .child(i18n::apply_label(cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.commit_json_graph_edit(cx);
                            }))
                    }),
                ),
        );
    if !prefs.high_contrast {
        panel = panel.shadow_lg();
    }

    let overlay = anchored().position(point(px(0.0), px(0.0))).child(
        div()
            .id("structured-json-edit-overlay")
            .debug_selector(|| "structured-json-edit-overlay".to_owned())
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .bg(wb.overlay_scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_json_graph_edit(cx)),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel_json_graph_edit(cx);
                    window.focus(&this.focus_handle, cx);
                }
            }))
            .child(panel),
    );
    Some(deferred(overlay).with_priority(20).into_any_element())
}
