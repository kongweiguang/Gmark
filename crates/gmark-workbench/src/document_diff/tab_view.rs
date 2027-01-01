// @author kongweiguang

//! Standalone closable external-conflict Diff tab: GPUI view, native multi-line result editing,
//! wide/narrow comparison rendering, and close/save/staleness wiring.
//!
//! The tab is not a shared-document view: `shared_document_id` is always `None`, it holds no
//! `DocumentLease`, uses `PanePersistencePolicy::Ephemeral`, and returns no file path, so it never enters
//! session restore, close history, or open-by-path routing. All write/convergence actions go exclusively
//! through `ConflictDiffPort`; comparison and draft are fully owned by `ConflictDiffModel`; further changes
//! to the original document or disk only mark it stale while keeping the draft, and re-comparison is possible.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::{ResolvedVisualPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::PaneItemId;
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    controls::{ButtonVariant, button_style, ui_tooltip},
    text::{
        LineOperation, SourceLine, SourceLineEvent, SourceLineHostAction, plan_line_operation,
        source_line_number_digits_width, source_line_number_gap, source_line_number_gutter_width,
        source_monospace_font_family,
    },
    theme::{Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, Font,
    Hsla, IntoElement, KeyDownEvent, Pixels, Render, Role, ScrollHandle, SharedString,
    Subscription, Task, TextRun, WeakEntity, Window, WrappedLine, canvas, div, fill, point, px,
    relative, svg,
};
use uuid::Uuid;

use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PanePersistencePolicy, PreparedSave,
    SaveMode, StatusBarContribution,
};
use crate::document_diff::BlockChoice;
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::pane_tree::{PaneId, TabId};
use crate::workbench::Workbench;

use super::tab::{
    ConflictDiffBlockState, ConflictDiffLoadState, ConflictDiffModel, ConflictDiffRequest,
    ConflictDiffSaveState, PreparedRebase, conflict_diff_item_id, conflict_diff_uses_inline_layout,
};
use super::tab_save::{
    ConflictDiffPort, ConflictSaveError, ConflictSaveOutcome, compute_conflict_outcome,
    current_conflict_diff_port,
};

/// Per-side byte cap for inline-block and read-only disk-column rendering, preventing oversized blocks from wrecking single-frame layout; the full draft still lives in the right-hand editor.
const MAX_BLOCK_RENDER_BYTES: usize = 12_000;
/// Display cap for the wide-window read-only disk column; beyond it the content is truncated with a notice without blocking real editing and saving.
const MAX_DISK_RENDER_BYTES: usize = 256 * 1024;
/// Maximum number of logical lines rendered in the wide-window read-only disk column.
const MAX_DISK_RENDER_LINES: usize = 4_000;
/// Horizontal padding shared by the wide-window columns and the narrow-window legend, keeping the first character and line-number gutter aligned across both columns.
const DIFF_COLUMN_PAD_X: f32 = 12.0;
/// Top padding of the scrollable body; both columns must match, otherwise the same line would shift out of alignment as a whole.
const DIFF_CONTENT_PAD_TOP: f32 = 4.0;
/// Bottom padding of the scrollable body, keeping trailing space identical on both sides.
const DIFF_CONTENT_PAD_BOTTOM: f32 = 12.0;
/// Maximum fraction of body height the narrow-window inline diff area may occupy; beyond it the area scrolls internally, leaving more height for the result editor.
const INLINE_DIFF_MAX_HEIGHT_RATIO: f32 = 0.38;

/// The thread-local registry stores only weak references, letting B find original document identities and
/// staleness targets without downcasting; GPUI views are created/destroyed on the main thread and dead weak
/// references are cleaned up on demand.
struct RegisteredTab {
    window_id: Uuid,
    document_id: DocumentId,
    view: WeakEntity<ConflictDiffTabView>,
}

thread_local! {
    static CONFLICT_DIFF_TABS: RefCell<Vec<(PaneItemId, RegisteredTab)>> =
        const { RefCell::new(Vec::new()) };
}

/// Registers or refreshes this window's Diff tab weak reference; reopening the same target never spawns a second task.
fn register_conflict_diff_tab(
    item_id: PaneItemId,
    window_id: Uuid,
    document_id: DocumentId,
    view: WeakEntity<ConflictDiffTabView>,
) {
    CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        tabs.retain(|(_, entry)| entry.view.upgrade().is_some());
        if let Some((_, existing)) = tabs.iter_mut().find(|(id, entry)| {
            *id == item_id && entry.window_id == window_id && entry.document_id == document_id
        }) {
            existing.view = view;
        } else {
            tabs.push((
                item_id,
                RegisteredTab {
                    window_id,
                    document_id,
                    view,
                },
            ));
        }
    });
}

/// Determines whether an item is a standalone Diff tab created by this module: based on this module's live
/// weak-reference registry, not on downcasting or the `FormatId` shared with tool pages, so settings pages are
/// never misidentified.
#[must_use]
pub fn is_conflict_diff_item(item: &AnyPaneItem, _cx: &App) -> bool {
    let item_id = item.item_id();
    CONFLICT_DIFF_TABS.with(|tabs| {
        tabs.borrow()
            .iter()
            .any(|(id, entry)| *id == item_id && entry.view.upgrade().is_some())
    })
}

/// Determines whether a Diff tab has an unsaved draft: returns false after a successful save, avoiding re-confirmation during automatic close.
#[must_use]
pub fn has_unsaved_draft(item: &AnyPaneItem, cx: &App) -> bool {
    is_conflict_diff_item(item, cx) && item.is_dirty(cx)
}

/// Returns the original document ID frozen by the Diff tab, letting B switch back to the original after closing; non-Diff tabs or released views return None.
#[must_use]
pub fn conflict_diff_origin_document_id(item: &AnyPaneItem, cx: &App) -> Option<DocumentId> {
    if !is_conflict_diff_item(item, cx) {
        return None;
    }
    let item_id = item.item_id();
    let view = find_registered_view_by_item(item_id)?;
    Some(view.read(cx).model.request().document_id)
}

/// Finds any live view with the same `PaneItemId`; the same document shares its `PaneItemId` across windows,
/// but the target `document_id` and uniqueness scope are decided by each window's own `PaneTree`, which does not
/// affect returning the document identity here.
fn find_registered_view_by_item(item_id: PaneItemId) -> Option<Entity<ConflictDiffTabView>> {
    CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let mut found = None;
        tabs.retain(|(id, entry)| {
            let Some(view) = entry.view.upgrade() else {
                return false;
            };
            if *id == item_id && found.is_none() {
                found = Some(view);
            }
            true
        });
        found
    })
}

/// Called by B when A observes the original document revision or disk changing again: makes this window's Diff
/// tab for that document enter the stale state immediately, keeping draft and display while disabling save/block
/// actions; the view also enters the same state on its own when the save port returns Stale.
pub fn mark_conflict_diff_stale(workbench: &Workbench, document_id: DocumentId, cx: &mut App) {
    let window_id = workbench.window_id();
    let views: Vec<Entity<ConflictDiffTabView>> = CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let mut views = Vec::new();
        tabs.retain(|(_, entry)| {
            let Some(view) = entry.view.upgrade() else {
                return false;
            };
            if entry.window_id == window_id && entry.document_id == document_id {
                views.push(view);
            }
            true
        });
        views
    });
    for view in views {
        view.update(cx, |view, cx| {
            if view.model.request().document_id != document_id {
                return;
            }
            view.model.mark_stale(None);
            view.sync_editor_after_model(None, cx);
            cx.notify();
        });
    }
}

/// Opens or focuses the standalone Diff tab for the given original document; requires the host to have installed `ConflictDiffPortHandle`.
pub fn open_or_focus_conflict_diff(
    workbench: &mut Workbench,
    request: ConflictDiffRequest,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Result<(PaneId, TabId), String> {
    let port =
        current_conflict_diff_port(cx).ok_or_else(|| "冲突 Diff 宿主端口尚未安装".to_owned())?;
    let item_id = conflict_diff_item_id(request.document_id);
    if let Some((pane_id, entry)) = workbench
        .pane_tree()
        .all_tabs()
        .into_iter()
        .find(|(_, entry)| entry.item.item_id() == item_id)
    {
        let tab_id = entry.tab_id;
        workbench
            .set_active_tab(pane_id, tab_id, window, cx)
            .map_err(|error| error.to_string())?;
        return Ok((pane_id, tab_id));
    }
    let pane_id = choose_conflict_diff_pane(workbench, request.document_id, cx);
    let window_id = workbench.window_id();
    let weak_workbench = cx.entity().downgrade();
    let tab_id = TabId::from_uuid(item_id.as_uuid());
    let view_request = request.clone();
    let view = cx.new(|cx| {
        ConflictDiffTabView::new(
            view_request,
            port,
            weak_workbench,
            window_id,
            pane_id,
            tab_id,
            cx,
        )
    });
    let item = AnyPaneItem::new(ConflictDiffPaneItem {
        item_id,
        view: view.clone(),
    });
    let actual_pane = pane_id;
    workbench
        .open_item_in_pane(actual_pane, item, true, cx)
        .map_err(|error| error.to_string())?;
    register_conflict_diff_tab(item_id, window_id, request.document_id, view.downgrade());
    let focus = view.read(cx).focus_handle.clone();
    window.focus(&focus, cx);
    view.update(cx, |view, cx| view.start_capture(window, cx));
    Ok((actual_pane, tab_id))
}

/// Prefers opening the Diff tab in the pane where the original document is mounted, making it easier to return to the original after close/save; falls back to the focused pane when not found.
fn choose_conflict_diff_pane(workbench: &Workbench, document_id: DocumentId, cx: &App) -> PaneId {
    let focused = workbench.focused_pane_id();
    let mut fallback = None;
    for (pane_id, entry) in workbench.pane_tree().all_tabs() {
        if entry.item.shared_document_id(cx) == Some(document_id) {
            if pane_id == focused {
                return focused;
            }
            if fallback.is_none() {
                fallback = Some(pane_id);
            }
        }
    }
    fallback.unwrap_or(focused)
}

/// Toolbar action callback alias; avoids repeating `Rc<dyn Fn(...)>` expansions at multiple button construction
/// sites and keeps save/re-compare/per-block actions entering through the same path for mouse and keyboard.
type TabAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Persistent focus handles for toolbar and dialog actions: reused across refreshes, so Tab cycling, focus
/// rings, and Enter/Space activation all target the same handles, avoiding focus loss after each repaint or
/// landing on invisible buttons.
struct TabFocusHandles {
    prev: FocusHandle,
    next: FocusHandle,
    use_disk: FocusHandle,
    keep_current: FocusHandle,
    keep_both: FocusHandle,
    recompare: FocusHandle,
    discard_draft: FocusHandle,
    cancel_discard: FocusHandle,
    confirm_discard: FocusHandle,
    save: FocusHandle,
    retry_capture: FocusHandle,
}

impl TabFocusHandles {
    /// Allocates all handles once at view creation, so background refreshes and model updates never rebuild focus identity.
    fn new(cx: &mut Context<ConflictDiffTabView>) -> Self {
        Self {
            prev: cx.focus_handle(),
            next: cx.focus_handle(),
            use_disk: cx.focus_handle(),
            keep_current: cx.focus_handle(),
            keep_both: cx.focus_handle(),
            recompare: cx.focus_handle(),
            discard_draft: cx.focus_handle(),
            cancel_discard: cx.focus_handle(),
            confirm_discard: cx.focus_handle(),
            save: cx.focus_handle(),
            retry_capture: cx.focus_handle(),
        }
    }
}

/// Resolves the editor font and ordered fallback chain used by the conflict Diff view; falls back to the platform default monospace font when configuration is empty.
pub(super) fn diff_editor_font_spec(cx: &App) -> gmark_ui::text::ResolvedGpuiFont {
    let raw = crate::settings::GlobalEditorSettings::current(cx).editor_font_family;
    let mut spec = gmark_ui::text::resolve_gpui_font_stack(&raw);
    if spec.family.is_none() {
        spec.family = Some(SharedString::from(source_monospace_font_family()));
    }
    spec
}

/// Layout cache key for the right-hand diff-line backdrop; only inputs related to text shape are cached, while
/// block choice and active state are cheaply recomputed per frame, avoiding re-laying-out the whole draft when
/// the active block changes.
#[derive(Clone, PartialEq, Eq)]
struct DiffBackdropCacheKey {
    text: String,
    width_bits: u32,
    font_size_bits: u32,
    line_height_bits: u32,
    gutter_width_bits: u32,
    font_spec: gmark_ui::text::ResolvedGpuiFont,
}

#[derive(Default)]
struct DiffBackdropCache {
    key: Option<DiffBackdropCacheKey>,
    lines: Vec<WrappedLine>,
}

/// Standalone Diff tab view; each tab independently owns its model/editor/async generations, so switching tabs never crosses documents or loses drafts.
pub struct ConflictDiffTabView {
    model: ConflictDiffModel,
    port: Arc<dyn ConflictDiffPort>,
    workbench: WeakEntity<Workbench>,
    window_id: Uuid,
    pane_id: PaneId,
    tab_id: TabId,
    focus_handle: FocusHandle,
    editor: Option<Entity<SourceLine>>,
    _editor_subscription: Option<Subscription>,
    suppress_editor_events: bool,
    capture_generation: u64,
    confirm_discard: bool,
    save_generation: u64,
    last_reported_dirty: bool,
    last_small_size: f32,
    width_slot: Rc<Cell<f32>>,
    editor_width_slot: Rc<Cell<f32>>,
    inline_scroll: ScrollHandle,
    disk_scroll: ScrollHandle,
    draft_scroll: ScrollHandle,
    action_focus: TabFocusHandles,
    backdrop_cache: Rc<RefCell<DiffBackdropCache>>,
    _subscriptions: Vec<Subscription>,
}

impl ConflictDiffTabView {
    /// Builds the empty loading-state view; background capture and editor mounting are driven by the open entry/first-frame sync.
    // Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
    #[allow(clippy::too_many_arguments)]
    fn new(
        request: ConflictDiffRequest,
        port: Arc<dyn ConflictDiffPort>,
        workbench: WeakEntity<Workbench>,
        window_id: Uuid,
        pane_id: PaneId,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_global::<crate::settings::GlobalEditorSettings>(|_this, cx| cx.notify()),
        ];
        Self {
            model: ConflictDiffModel::new(request),
            port,
            workbench,
            window_id,
            pane_id,
            tab_id,
            focus_handle: cx.focus_handle(),
            editor: None,
            _editor_subscription: None,
            suppress_editor_events: false,
            capture_generation: 0,
            confirm_discard: false,
            save_generation: 0,
            last_reported_dirty: false,
            last_small_size: 12.0,
            width_slot: Rc::new(Cell::new(0.0)),
            editor_width_slot: Rc::new(Cell::new(0.0)),
            inline_scroll: ScrollHandle::new(),
            disk_scroll: ScrollHandle::new(),
            draft_scroll: ScrollHandle::new(),
            action_focus: TabFocusHandles::new(cx),
            backdrop_cache: Rc::new(RefCell::new(DiffBackdropCache::default())),
            _subscriptions: subscriptions,
        }
    }

    /// Ordinary re-comparison always preserves the draft; the discard path must go through the separate second-confirmation entry.
    fn start_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_capture_with_mode(false, window, cx);
    }

    /// The background capture carries the confirmation mode, but the draft may only be replaced once the new comparison is complete and not stale.
    fn start_capture_with_mode(
        &mut self,
        discard_draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (discard_draft && !self.model.has_rebase_conflict())
            || self.model.capture_pending()
            || matches!(
                self.model.save_state(),
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
        {
            return;
        }
        self.confirm_discard = false;
        self.model.begin_capture();
        self.capture_generation = self.capture_generation.wrapping_add(1);
        let generation = self.capture_generation;
        let request = self.model.request().clone();
        let rebase_input = (!discard_draft)
            .then(|| self.model.rebase_input())
            .flatten();
        let port = Arc::clone(&self.port);
        let task: Task<()> = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let capture = port.capture(&request)?;
                    let outcome = compute_conflict_outcome(&capture)?;
                    let prepared =
                        rebase_input.map(|input| input.prepare(Arc::clone(&capture.old.text)));
                    Ok::<_, String>((capture, outcome, prepared))
                })
                .await;
            let _ = weak.update_in(cx, |view, window, cx| {
                view.finish_capture(generation, discard_draft, result, window, cx);
            });
        });
        task.detach();
        self.sync_editor_after_model(None, cx);
        cx.notify();
    }

    /// Re-checks the confirmation mode when installing background results; any capture error keeps the old draft and undo history.
    fn finish_capture(
        &mut self,
        generation: u64,
        discard_draft: bool,
        result: Result<
            (
                super::DiffCapture,
                super::DiffOutcome,
                Option<PreparedRebase>,
            ),
            String,
        >,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.capture_generation {
            return;
        }
        let was_initial = self.model.comparison().is_none();
        match result {
            Ok((capture, outcome, prepared)) => {
                let installed = if was_initial {
                    self.model.install_initial_comparison(capture, outcome)
                } else if discard_draft {
                    self.model.install_discarded_recompare(capture, outcome)
                } else if prepared.is_some() {
                    self.model
                        .install_prepared_recompare(capture, outcome, prepared)
                } else {
                    self.model.install_recompare(capture, outcome)
                };
                if let Err(error) = installed {
                    self.model.fail_capture(error);
                }
            }
            Err(message) => self.model.fail_capture(message),
        }
        self.report_dirty_if_changed(cx);
        self.sync_editor_after_model(None, cx);
        // Hand focus to the result editor only when the first load completes and this view still holds keyboard
        // focus; never steal focus during background re-comparison or after the user switched away.
        if was_initial
            && self.model.is_ready()
            && self.model.draft().is_some()
            && self.focus_handle.is_focused(window)
            && let Some(editor) = self.editor.clone()
        {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Builds or reuses the native multi-line result editor; a single `SourceLine` carries the entire draft,
    /// directly reusing existing IME/selection/wrapping/input capabilities, while host actions route
    /// undo/clipboard/line operations back to the model to protect manual-edit tracking.
    fn ensure_editor(&mut self, cx: &mut Context<Self>) -> Entity<SourceLine> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let weak_view = cx.weak_entity();
        let entity = cx.new(|cx| {
            let mut line = SourceLine::new(String::new(), cx);
            line.set_inherit_host_font(true);
            line.set_soft_wrap(true, cx);
            line.set_show_line_numbers(true, cx);
            let handler_view = weak_view.clone();
            line.set_host_action_handler(move |action, window, cx| {
                let _ = handler_view.update(cx, |view, cx| {
                    view.handle_editor_host_action(action, window, cx);
                });
            });
            line
        });
        let subscription = cx.subscribe(&entity, |this, _line, event: &SourceLineEvent, cx| {
            this.on_editor_event(event, cx);
        });
        self.editor = Some(entity.clone());
        self._editor_subscription = Some(subscription);
        entity
    }

    /// Syncs the model draft into the editor: when text is unchanged only read-only/selection/highlights update,
    /// avoiding caret jumps; programmatic sync never fires `Edited`, preventing write-backs from being re-counted
    /// as manual edits in history.
    fn sync_editor_after_model(&mut self, selection: Option<Range<usize>>, cx: &mut Context<Self>) {
        let Some(draft_text) = self.model.draft().map(|draft| draft.text().to_owned()) else {
            if let Some(editor) = self.editor.clone() {
                editor.update(cx, |line, cx| {
                    line.set_read_only(true);
                    cx.notify();
                });
            }
            return;
        };
        let editor = self.ensure_editor(cx);
        let editable = self.model.can_edit_draft() && !self.model.is_readonly();
        let current_selection = editor.read(cx).selected_range();
        let has_explicit_selection = selection.is_some();
        let target_selection = clamp_selection(&draft_text, selection.unwrap_or(current_selection));
        let old_len = editor.read(cx).text().len();
        self.suppress_editor_events = true;
        editor.update(cx, |line, cx| {
            line.set_read_only(!editable);
            if line.text() != draft_text {
                line.replace_text_in_visible_range(
                    0..old_len,
                    &draft_text,
                    Some(target_selection),
                    false,
                    cx,
                );
            } else if has_explicit_selection {
                line.set_selection(target_selection, false, cx);
            }
            cx.notify();
        });
        self.suppress_editor_events = false;
        // Do not write diff ranges into the editor's search highlights: SourceLine's search style is fixed to the
        // theme's yellow/orange find colors with an outline, which does not match the left side's light-red
        // semantics; instead a separate low-saturation background layer draws the addition color, keeping caret,
        // selection, and IME composition styles behaving as before.
        if let Some(editor) = self.editor.clone() {
            editor.update(cx, |line, cx| {
                if !line.search_highlights().0.is_empty() {
                    line.set_search_highlights(Vec::new(), None, cx);
                }
            });
        }
    }

    /// Handles text changes from the result editor: only edits the model allows are accepted and the new full text
    /// goes through the unified minimal-range pipeline; edits rejected during writing/re-comparison roll back to
    /// the authoritative draft immediately, avoiding UI/model divergence.
    fn on_editor_event(&mut self, event: &SourceLineEvent, cx: &mut Context<Self>) {
        if self.suppress_editor_events {
            return;
        }
        let SourceLineEvent::Edited { text, .. } = event else {
            return;
        };
        if !self.model.can_edit_draft() {
            self.sync_editor_after_model(None, cx);
            cx.notify();
            return;
        }
        let changed = self.model.apply_user_text(text);
        if changed.is_none() && self.model.draft_text() != text.as_str() {
            self.sync_editor_after_model(None, cx);
        } else {
            self.report_dirty_if_changed(cx);
        }
        cx.notify();
    }
}

mod editor_actions;
use editor_actions::*;
mod layout;
mod pane;
use layout::*;
mod disk;
use disk::*;
#[cfg(test)]
#[path = "../../tests/unit/document_diff_tab_view.rs"]
mod tests;

mod controls;
use controls::*;
