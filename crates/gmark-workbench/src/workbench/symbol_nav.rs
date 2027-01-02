// @author kongweiguang

//! Cancellable cross-file zero-LSP symbol search and anchored result routing.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, SymbolNavigationAnchor,
    SymbolNavigationRequest,
};
use gmark_source_tools::SourceLanguage;
use gpui::{AppContext as _, Context, SharedString, Subscription, Task, Window};

use crate::contracts::PaneItemId;
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::navigation::NavigationSpot;
use crate::overlay::{
    DefinitionNotFoundOverlay, DefinitionPickerItem, DefinitionPickerKind, DefinitionPickerOverlay,
    SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX, TransientOverlayState, symbol_overlay_dismiss_command,
};
use crate::workspace::{WorkspaceSearchOptions, relative_display, search_workspace_grouped};

use super::Workbench;
use super::WorkbenchEvent;
use super::symbol_nav_model::{
    SymbolNavigationCandidate, SymbolNavigationKind, SymbolNavigationPlan, plan_symbol_navigation,
};

/// Internal picker command; only a generation and bounded vector index are serialized.
pub(super) const SYMBOL_CANDIDATE_COMMAND_PREFIX: &str = "wb:symbol_candidate:";
const SYMBOL_HOVER_COMMAND_PREFIX: &str = "wb:definition_picker_hover:";
const NOT_FOUND_DISMISS_DELAY: Duration = Duration::from_millis(2500);

/// In-flight search plus the latest anchored overlay generation retained for keyboard/mouse selection.
#[derive(Default)]
pub(super) struct SymbolNavigationState {
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    task: Option<Task<()>>,
    candidates: Vec<SymbolNavigationCandidate>,
    origin: Option<NavigationSpot>,
    anchor: Option<SymbolNavigationAnchor>,
    kind: Option<SymbolNavigationKind>,
    symbol: String,
    origin_display_path: Option<SharedString>,
    selected_index: usize,
    key_subscription: Option<Subscription>,
    focus_subscription: Option<Subscription>,
    /// Dismisses anchored symbol overlays whenever the focused pane/tab changes,
    /// so a picker never floats orphaned over a different document.
    pane_change_subscription: Option<Subscription>,
    not_found_task: Option<Task<()>>,
}

impl Drop for SymbolNavigationState {
    /// Prevents a dropped workbench's filesystem scan from continuing unnoticed.
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Workbench {
    /// Starts a bounded background workspace search for a pane's definition/usage request.
    pub(super) fn start_symbol_navigation(
        &mut self,
        item_id: PaneItemId,
        request: SymbolNavigationRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, symbol, language_name, origin_path, origin_line, origin_col, anchor) =
            match request {
                SymbolNavigationRequest::GoToDefinition {
                    symbol,
                    language,
                    origin_path,
                    origin_line,
                    origin_col,
                    anchor,
                } => (
                    SymbolNavigationKind::GoToDefinition,
                    symbol,
                    language,
                    origin_path,
                    origin_line,
                    origin_col,
                    anchor,
                ),
                SymbolNavigationRequest::FindUsages {
                    symbol,
                    language,
                    origin_path,
                    origin_line,
                    origin_col,
                    anchor,
                } => (
                    SymbolNavigationKind::FindUsages,
                    symbol,
                    language,
                    origin_path,
                    origin_line,
                    origin_col,
                    anchor,
                ),
            };
        let symbol = symbol.trim().to_owned();
        if symbol.is_empty() {
            self.show_notice(NoticeLevel::Info, "Symbol is empty", cx);
            return;
        }
        let Some(root) = self.workspace_slot.workspace_root() else {
            let chinese = is_chinese_strings(&current_i18n(cx));
            self.show_notice(
                NoticeLevel::Info,
                if chinese {
                    "请先打开工作区根目录，再使用跨文件符号导航"
                } else {
                    "Open a workspace root to use cross-file symbol navigation"
                },
                cx,
            );
            return;
        };
        let origin_path = origin_path.or_else(|| {
            self.pane_tree
                .find_item(item_id)
                .and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
                .and_then(|entry| entry.item.file_path(cx))
        });
        let origin_display_path = origin_path
            .as_deref()
            .map(|path| SharedString::from(relative_display(&root, path)));
        let language = SourceLanguage::from_canonical_name(&language_name).unwrap_or_else(|| {
            origin_path
                .as_deref()
                .map_or_else(SourceLanguage::default, SourceLanguage::for_path)
        });
        let origin = NavigationSpot {
            path: origin_path,
            line: origin_line,
            column: origin_col,
        };

        self.prepare_for_symbol_navigation(window, cx);
        self.ensure_pane_change_subscription(cx);
        if let Some(previous) = self.symbol_navigation.cancel.take() {
            previous.store(true, Ordering::Release);
        }
        let generation = self.symbol_navigation.generation.wrapping_add(1);
        self.symbol_navigation.generation = generation;
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = Some(origin);
        self.symbol_navigation.anchor = anchor;
        self.symbol_navigation.kind = Some(kind);
        self.symbol_navigation.symbol = symbol.clone();
        self.symbol_navigation.origin_display_path = origin_display_path;
        self.symbol_navigation.selected_index = 0;
        let cancel = Arc::new(AtomicBool::new(false));
        let completion_cancel = Arc::clone(&cancel);
        self.symbol_navigation.cancel = Some(Arc::clone(&cancel));
        let options = WorkspaceSearchOptions {
            case_sensitive: true,
            whole_word: true,
            regex: false,
            respect_gitignore: true,
            include_glob: String::new(),
            exclude_glob: String::new(),
        };
        let origin_root = root.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    search_workspace_grouped(&root, &symbol, &options, false, cancel.as_ref()).map(
                        |outcome| {
                            let plan =
                                plan_symbol_navigation(kind, language, &symbol, &outcome.matches);
                            (kind, symbol, plan)
                        },
                    )
                })
                .await;
            let _ = this.update_in(cx, |wb, window, cx| {
                let root_matches =
                    wb.workspace_slot
                        .workspace_root()
                        .as_deref()
                        .is_some_and(|current| {
                            crate::workspace::tree::path_identity_eq(current, &origin_root)
                        });
                if wb.symbol_navigation.generation != generation
                    || completion_cancel.load(Ordering::Acquire)
                    || !root_matches
                {
                    if !root_matches && wb.symbol_navigation.generation == generation {
                        wb.symbol_navigation.task = None;
                        wb.symbol_navigation.cancel = None;
                    }
                    return;
                }
                wb.symbol_navigation.task = None;
                wb.symbol_navigation.cancel = None;
                match result {
                    Ok((kind, symbol, plan)) => {
                        wb.finish_symbol_navigation(kind, &symbol, plan, generation, window, cx);
                    }
                    Err(error) => {
                        wb.show_notice(NoticeLevel::Warning, error, cx);
                    }
                }
            });
        });
        self.symbol_navigation.task = Some(task);
        cx.notify();
    }

    /// Returns the current picker candidates for diagnostics and integration tests.
    #[must_use]
    pub fn symbol_navigation_candidates(&self) -> &[SymbolNavigationCandidate] {
        &self.symbol_navigation.candidates
    }

    /// Returns the current symbol-navigation generation for regression tests that
    /// verify overlay invalidation advances the generation counter.
    #[must_use]
    pub fn symbol_navigation_generation(&self) -> u64 {
        self.symbol_navigation.generation
    }

    /// Dismisses only the current not-found bubble, invalidating its timer and key subscription.
    /// Workstream D can call this on caret movement without needing a window reference.
    pub fn dismiss_definition_not_found(&mut self, cx: &mut Context<Self>) {
        let is_current = matches!(
            self.overlays.transient(),
            Some(TransientOverlayState::DefinitionNotFound(_))
        );
        if !is_current {
            return;
        }
        self.symbol_navigation.key_subscription = None;
        self.symbol_navigation.focus_subscription = None;
        self.symbol_navigation.not_found_task = None;
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = None;
        self.symbol_navigation.generation = self.symbol_navigation.generation.wrapping_add(1);
        self.set_status_picker_selected(None);
        self.overlays.dismiss_transient_without_focus();
        cx.notify();
    }

    /// Dismisses BOTH anchored symbol overlays (DefinitionPicker + DefinitionNotFound),
    /// cancelling all subscriptions/timers and invalidating the generation so late
    /// mouse/keyboard commands are harmless. Idempotent: no-op when no anchored
    /// overlay is currently open.
    ///
    /// Called on viewport invalidation (scroll/edit/row-eviction), pane/tab focus
    /// switches, and any other transition that would orphan a viewport-anchored
    /// overlay over the wrong document line.
    pub(super) fn dismiss_anchored_symbol_overlays(&mut self, cx: &mut Context<Self>) {
        let has_anchored = matches!(
            self.overlays.transient(),
            Some(
                TransientOverlayState::DefinitionPicker(_)
                    | TransientOverlayState::DefinitionNotFound(_)
            )
        );
        if !has_anchored {
            return;
        }
        self.symbol_navigation.key_subscription = None;
        self.symbol_navigation.focus_subscription = None;
        self.symbol_navigation.not_found_task = None;
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = None;
        self.symbol_navigation.selected_index = 0;
        self.symbol_navigation.generation = self.symbol_navigation.generation.wrapping_add(1);
        self.set_status_picker_selected(None);
        self.overlays.dismiss_transient_without_focus();
        cx.notify();
    }

    /// Installs a one-time subscription that dismisses anchored symbol overlays
    /// whenever the focused pane or active tab changes. This covers every switch
    /// path (tab strip clicks, keyboard navigation, split commands, programmatic
    /// `set_active_tab`/`focus_pane`) without coupling to individual call sites.
    fn ensure_pane_change_subscription(&mut self, cx: &mut Context<Self>) {
        if self.symbol_navigation.pane_change_subscription.is_some() {
            return;
        }
        self.symbol_navigation.pane_change_subscription =
            Some(cx.subscribe_self(|wb, event, cx| {
                if matches!(event, WorkbenchEvent::FocusedPaneChanged(_)) {
                    wb.dismiss_anchored_symbol_overlays(cx);
                }
            }));
    }

    /// Executes a validated picker command, rejecting stale generations and bad indices.
    ///
    /// The candidate is cloned before teardown so mouse, keyboard, and direct dispatch all close
    /// the picker and invalidate every remaining candidate before focus moves to the exact target.
    pub(super) fn dispatch_symbol_candidate_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        if let Some(generation) = parse_dismiss_command(raw) {
            return Some(self.dispatch_symbol_dismiss_command(generation, window, cx));
        }
        if let Some((generation, index)) = parse_hover_command(raw) {
            return Some(self.dispatch_symbol_hover_command(generation, index, cx));
        }
        let (generation, index) = parse_candidate_command(raw)?;
        if generation != self.symbol_navigation.generation
            || !self.symbol_command_overlay_is_compatible(generation)
        {
            return Some(CommandDispatchResult::Ignored);
        }
        let Some(candidate) = self.symbol_navigation.candidates.get(index).cloned() else {
            return Some(CommandDispatchResult::Ignored);
        };
        let origin = self.symbol_navigation.origin.clone();
        let target = candidate_navigation_spot(&candidate);

        self.symbol_navigation.key_subscription = None;
        self.symbol_navigation.focus_subscription = None;
        self.symbol_navigation.not_found_task = None;
        self.set_status_picker_selected(None);
        let _ = self.overlays.close_transient(window, cx);
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = None;
        self.symbol_navigation.generation = generation.wrapping_add(1);

        let jumped = self.open_and_jump_from(origin, target, true, window, cx);
        cx.notify();
        Some(if jumped {
            CommandDispatchResult::Handled
        } else {
            CommandDispatchResult::Ignored
        })
    }

    /// Rejects commands when another overlay has replaced the originating symbol overlay.
    /// `None` is allowed because the shared mouse/keyboard callback closes before dispatch.
    fn symbol_command_overlay_is_compatible(&self, generation: u64) -> bool {
        match self.overlays.transient() {
            Some(TransientOverlayState::DefinitionPicker(picker)) => {
                picker.generation == generation
            }
            Some(TransientOverlayState::DefinitionNotFound(overlay)) => {
                overlay.generation == generation
            }
            Some(_) => false,
            None => true,
        }
    }

    /// Invalidates a dismissed picker generation so late mouse/keyboard commands are harmless.
    fn dispatch_symbol_dismiss_command(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if generation != self.symbol_navigation.generation
            || !self.symbol_command_overlay_is_compatible(generation)
        {
            return CommandDispatchResult::Ignored;
        }
        self.symbol_navigation.key_subscription = None;
        self.symbol_navigation.focus_subscription = None;
        self.symbol_navigation.not_found_task = None;
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = None;
        self.symbol_navigation.selected_index = 0;
        self.set_status_picker_selected(None);
        let _ = self.overlays.close_transient(window, cx);
        self.symbol_navigation.generation = generation.wrapping_add(1);
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// Updates the picker selection in-place after a hover command.
    ///
    /// The non-closing `on_select_command` callback routes here directly, so the
    /// overlay stays open and only `selected_index` changes — no close/rebuild
    /// cycle, no generation bump, no focus teardown.
    fn dispatch_symbol_hover_command(
        &mut self,
        generation: u64,
        index: usize,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if generation != self.symbol_navigation.generation
            || !self.symbol_command_overlay_is_compatible(generation)
            || index >= self.symbol_navigation.candidates.len()
        {
            return CommandDispatchResult::Ignored;
        }
        if self.select_definition_picker(index, cx) {
            CommandDispatchResult::Handled
        } else {
            CommandDispatchResult::Ignored
        }
    }

    /// Updates the dedicated overlay and its diagnostic selection atomically.
    fn select_definition_picker(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let generation = self.symbol_navigation.generation;
        if index >= self.symbol_navigation.candidates.len() {
            return false;
        }
        let updated = match self.overlays.transient_mut() {
            Some(TransientOverlayState::DefinitionPicker(picker))
                if picker.generation == generation =>
            {
                picker.selected_index = index;
                true
            }
            _ => false,
        };
        if !updated {
            return false;
        }
        self.symbol_navigation.selected_index = index;
        self.set_status_picker_selected(Some(index));
        cx.notify();
        true
    }

    /// Routes a completed search to a direct jump, anchored picker, or anchored bubble.
    fn finish_symbol_navigation(
        &mut self,
        kind: SymbolNavigationKind,
        symbol: &str,
        plan: SymbolNavigationPlan,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match plan {
            SymbolNavigationPlan::Direct(candidate) => {
                self.symbol_navigation.candidates.clear();
                self.symbol_navigation.key_subscription = None;
                self.symbol_navigation.focus_subscription = None;
                self.symbol_navigation.not_found_task = None;
                let target = candidate_navigation_spot(&candidate);
                let origin = self.symbol_navigation.origin.clone();
                self.symbol_navigation.origin = None;
                self.symbol_navigation.generation = generation.wrapping_add(1);
                let _ = self.open_and_jump_from(origin, target, true, window, cx);
            }
            SymbolNavigationPlan::Pick(candidates) => {
                let anchor = self.symbol_navigation.anchor;
                let origin_display_path = self.symbol_navigation.origin_display_path.clone();
                let picker = build_definition_picker(
                    kind,
                    symbol,
                    &candidates,
                    0,
                    anchor,
                    origin_display_path,
                    generation,
                );
                self.symbol_navigation.candidates = candidates;
                self.symbol_navigation.selected_index = 0;
                let opened =
                    self.open_transient(TransientOverlayState::DefinitionPicker(picker), cx);
                if opened {
                    self.set_status_picker_selected(Some(0));
                    self.install_symbol_key_interceptor(generation, cx);
                }
            }
            SymbolNavigationPlan::NotFound => {
                self.symbol_navigation.candidates.clear();
                self.symbol_navigation.selected_index = 0;
                let overlay = DefinitionNotFoundOverlay {
                    symbol: SharedString::from(symbol),
                    kind: definition_picker_kind(kind),
                    anchor: self.symbol_navigation.anchor,
                    generation,
                };
                let opened =
                    self.open_transient(TransientOverlayState::DefinitionNotFound(overlay), cx);
                if opened {
                    self.install_symbol_key_interceptor(generation, cx);
                    self.install_not_found_focus_dismiss(window, cx);
                    self.schedule_not_found_dismiss(generation, cx);
                }
            }
        }
        cx.notify();
    }

    /// Cancels prior anchored UI before a new request, without disturbing unrelated overlays.
    fn prepare_for_symbol_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.symbol_navigation.key_subscription = None;
        self.symbol_navigation.focus_subscription = None;
        self.symbol_navigation.not_found_task = None;
        if matches!(
            self.overlays.transient(),
            Some(
                TransientOverlayState::DefinitionPicker(_)
                    | TransientOverlayState::DefinitionNotFound(_)
            )
        ) {
            let _ = self.overlays.close_transient(window, cx);
        }
    }

    /// Installs a scoped interceptor because the legacy root key handler only knows StatusPicker.
    fn install_symbol_key_interceptor(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.symbol_navigation.key_subscription = None;
        let weak = cx.entity().downgrade();
        let subscription = cx.intercept_keystrokes(move |event, window, app| {
            let key = event.keystroke.key.as_str();
            let handled = weak
                .update(app, |wb, cx| {
                    wb.handle_symbol_overlay_keystroke(key, generation, window, cx)
                })
                .unwrap_or_default();
            if handled {
                app.stop_propagation();
            }
        });
        self.symbol_navigation.key_subscription = Some(subscription);
    }

    /// Handles picker navigation and dismisses not-found bubbles on any key press.
    fn handle_symbol_overlay_keystroke(
        &mut self,
        key: &str,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.overlays.transient().cloned() {
            Some(TransientOverlayState::DefinitionNotFound(overlay))
                if overlay.generation == generation =>
            {
                self.dismiss_definition_not_found(cx);
                true
            }
            Some(TransientOverlayState::DefinitionPicker(picker))
                if picker.generation == generation =>
            {
                match key {
                    "up" | "down" => {
                        let mut updated = picker.clone();
                        updated.step_selection(if key == "up" { -1 } else { 1 });
                        self.select_definition_picker(updated.selected_index, cx)
                    }
                    "enter" | "space" => {
                        let command = picker
                            .candidates
                            .get(picker.selected_index)
                            .map(|item| item.command.clone());
                        let _ = self.complete_transient_overlay_command(command, window, cx);
                        self.symbol_navigation.key_subscription = None;
                        true
                    }
                    "escape" => {
                        let command = symbol_overlay_dismiss_command(picker.generation);
                        let _ = self.complete_transient_overlay_command(Some(command), window, cx);
                        self.symbol_navigation.key_subscription = None;
                        self.symbol_navigation.not_found_task = None;
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Dismisses the bubble when its window loses activation/focus.
    fn install_not_found_focus_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.symbol_navigation.focus_subscription = None;
        let generation = self.symbol_navigation.generation;
        let subscription = cx.observe_window_activation(window, move |wb, window, cx| {
            let is_current = matches!(
                wb.overlays.transient(),
                Some(TransientOverlayState::DefinitionNotFound(overlay))
                    if overlay.generation == generation
            );
            if is_current && !window.is_window_active() {
                wb.dismiss_definition_not_found(cx);
            }
        });
        self.symbol_navigation.focus_subscription = Some(subscription);
    }

    /// Schedules a generation-checked 2.5s not-found dismissal.
    fn schedule_not_found_dismiss(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.symbol_navigation.not_found_task = None;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(NOT_FOUND_DISMISS_DELAY)
                .await;
            let _ = this.update(cx, |wb, cx| {
                let is_current = matches!(
                    wb.overlays.transient(),
                    Some(TransientOverlayState::DefinitionNotFound(overlay))
                        if overlay.generation == generation
                );
                if is_current {
                    wb.dismiss_definition_not_found(cx);
                }
            });
        });
        self.symbol_navigation.not_found_task = Some(task);
    }
}

/// Builds display rows and generation-checked commands for the dedicated anchored picker.
fn build_definition_picker(
    kind: SymbolNavigationKind,
    symbol: &str,
    candidates: &[SymbolNavigationCandidate],
    selected_index: usize,
    anchor: Option<SymbolNavigationAnchor>,
    origin_display_path: Option<SharedString>,
    generation: u64,
) -> DefinitionPickerOverlay {
    let items = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| DefinitionPickerItem {
            language_badge: candidate.language_badge.clone(),
            file_name: SharedString::from(candidate.file_name.clone()),
            relative_path: SharedString::from(candidate.relative_path.clone()),
            line: candidate.line,
            column: candidate.column,
            preview: SharedString::from(candidate.preview.clone()),
            match_range: candidate.match_range.clone(),
            command: DocumentCommand::Custom(format!(
                "{SYMBOL_CANDIDATE_COMMAND_PREFIX}{generation}:{index}"
            )),
        })
        .collect::<Vec<_>>();
    let selected_index = if items.is_empty() {
        0
    } else {
        selected_index.min(items.len() - 1)
    };
    DefinitionPickerOverlay {
        symbol: SharedString::from(symbol),
        kind: definition_picker_kind(kind),
        origin_display_path,
        candidates: items,
        selected_index,
        anchor,
        generation,
    }
}

/// Maps the planner's request kind to the overlay's display kind.
fn definition_picker_kind(kind: SymbolNavigationKind) -> DefinitionPickerKind {
    match kind {
        SymbolNavigationKind::GoToDefinition => DefinitionPickerKind::Definition,
        SymbolNavigationKind::FindUsages => DefinitionPickerKind::Usages,
    }
}

/// Converts the search's 1-based hit coordinates to the navigation router's 0-based spot.
fn candidate_navigation_spot(candidate: &SymbolNavigationCandidate) -> NavigationSpot {
    NavigationSpot {
        path: Some(candidate.path.clone()),
        line: candidate.line.saturating_sub(1),
        column: candidate.column.saturating_sub(1),
    }
}

/// Parses a generation and row index from a jump command.
fn parse_candidate_command(raw: &str) -> Option<(u64, usize)> {
    parse_generation_index(raw, SYMBOL_CANDIDATE_COMMAND_PREFIX)
}

/// Parses a generation and row index from a hover-selection command.
fn parse_hover_command(raw: &str) -> Option<(u64, usize)> {
    parse_generation_index(raw, SYMBOL_HOVER_COMMAND_PREFIX)
}

/// Parses the generation carried by an anchored-overlay dismissal command.
fn parse_dismiss_command(raw: &str) -> Option<u64> {
    raw.strip_prefix(SYMBOL_OVERLAY_DISMISS_COMMAND_PREFIX)?
        .parse()
        .ok()
}

/// Rejects malformed or extra components in generation/index commands.
fn parse_generation_index(raw: &str, prefix: &str) -> Option<(u64, usize)> {
    let rest = raw.strip_prefix(prefix)?;
    let (generation, index) = rest.split_once(':')?;
    if index.contains(':') {
        return None;
    }
    Some((generation.parse().ok()?, index.parse().ok()?))
}
