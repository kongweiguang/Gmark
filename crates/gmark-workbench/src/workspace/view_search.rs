// @author kongweiguang

//! State container and async dispatch controller for workspace sidebar full-text search and cross-file replace.
//!
//! Division of responsibilities:
//! - `WorkspaceSearchPanelState` holds the search box, replace box, Include/Exclude filter boxes, group collapse state,
//!   the pending replace plan, and the latest replace report, keeping `WorkspaceSidebarView` from bloating;
//! - All disk scanning, replace planning, and atomic writes run in `background_spawn`, discarding stale results by generation;
//! - After replace writes finish, `WorkspaceAction::FilesReplaced` is uniformly emitted, driving the `Workbench` to reload clean tabs and rerun search.

use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{Context, Entity, Focusable as _, Subscription, Task, Window, prelude::*};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::replace::{WorkspaceReplacePlan, WorkspaceReplaceReport};
use super::routing::WorkspaceAction;
use super::search::{
    WorkspaceSearchFileGroup, WorkspaceSearchMatch, WorkspaceSearchOptions, WorkspaceSearchOutcome,
    search_workspace_grouped,
};
use super::view::WorkspaceSidebarView;

/// Workspace sidebar replace phase: distinguishes "planning" from "writing to disk", so editing input never cancels an in-flight write reconciliation task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkspaceReplacePhase {
    #[default]
    Idle,
    Planning,
    Executing,
}

/// Aggregate state of the workspace sidebar search/replace panel.
pub(super) struct WorkspaceSearchPanelState {
    pub(super) search_input: Entity<TextInput>,
    pub(super) replace_input: Entity<TextInput>,
    pub(super) include_input: Entity<TextInput>,
    pub(super) exclude_input: Entity<TextInput>,
    pub(super) replace_expanded: bool,
    pub(super) filters_expanded: bool,
    pub(super) options: WorkspaceSearchOptions,
    pub(super) outcome: WorkspaceSearchOutcome,
    pub(super) collapsed_groups: HashSet<String>,
    pub(super) error: Option<String>,
    pub(super) running: bool,
    pub(super) generation: u64,
    pub(super) cancel: Option<Arc<AtomicBool>>,
    pub(super) search_task: Option<Task<()>>,
    pub(super) pending_replace: Option<WorkspaceReplacePlan>,
    /// Records the `visibility_policy_revision` at the time `pending_replace` was generated, preventing a stale plan from being confirmed after a policy change.
    pub(super) pending_replace_policy_revision: Option<u64>,
    pub(super) pending_replace_needs_focus: bool,
    pub(super) replace_running: bool,
    pub(super) replace_phase: WorkspaceReplacePhase,
    pub(super) replace_generation: u64,
    pub(super) replace_task: Option<Task<()>>,
    pub(super) last_replace_report: Option<WorkspaceReplaceReport>,
}

impl WorkspaceSearchPanelState {
    /// Constructs the search/replace/filter inputs and binds their event subscriptions.
    pub(super) fn new(cx: &mut Context<WorkspaceSidebarView>) -> (Self, Vec<Subscription>) {
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let search_placeholder: gpui::SharedString = strings.workspace_search_prompt.clone().into();
        let replace_placeholder: gpui::SharedString = if zh { "替换" } else { "Replace" }.into();
        let include_placeholder: gpui::SharedString = if zh {
            "包含：*.md, docs/**"
        } else {
            "Include: *.md, docs/**"
        }
        .into();
        let exclude_placeholder: gpui::SharedString = if zh {
            "排除：dist/**"
        } else {
            "Exclude: dist/**"
        }
        .into();

        let search_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: search_placeholder,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(super::render_dialogs::search_input_prefix_slot(), cx);
            input
        });
        let replace_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: replace_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        let include_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: include_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        let exclude_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: exclude_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });

        let search_sub =
            cx.subscribe(
                &search_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) | TextInputEvent::Submitted(query) => {
                        this.start_search(query.to_string(), cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.cancel_search(cx);
                    }
                    _ => {}
                },
            );
        let replace_sub =
            cx.subscribe(
                &replace_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(_) => {
                        if this.invalidate_pending_replace_plan() {
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submitted(_) => {
                        if this.search_panel.pending_replace.is_none() {
                            this.request_replace_all(cx);
                        }
                    }
                    TextInputEvent::Cancelled => {
                        this.cancel_pending_replace(cx);
                    }
                    _ => {}
                },
            );
        let include_sub =
            cx.subscribe(
                &include_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(val) | TextInputEvent::Submitted(val) => {
                        this.search_panel.options.include_glob = val.to_string();
                        this.rerun_search_if_active(cx);
                    }
                    _ => {}
                },
            );
        let exclude_sub =
            cx.subscribe(
                &exclude_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(val) | TextInputEvent::Submitted(val) => {
                        this.search_panel.options.exclude_glob = val.to_string();
                        this.rerun_search_if_active(cx);
                    }
                    _ => {}
                },
            );

        let state = Self {
            search_input,
            replace_input,
            include_input,
            exclude_input,
            replace_expanded: false,
            filters_expanded: false,
            options: WorkspaceSearchOptions::default(),
            outcome: WorkspaceSearchOutcome::default(),
            collapsed_groups: HashSet::new(),
            error: None,
            running: false,
            generation: 0,
            cancel: None,
            search_task: None,
            pending_replace: None,
            pending_replace_policy_revision: None,
            pending_replace_needs_focus: false,
            replace_running: false,
            replace_phase: WorkspaceReplacePhase::Idle,
            replace_generation: 0,
            replace_task: None,
            last_replace_report: None,
        };
        (
            state,
            vec![search_sub, replace_sub, include_sub, exclude_sub],
        )
    }

    pub(super) fn reset_on_root_change(&mut self) {
        if let Some(prev) = self.cancel.take() {
            prev.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        self.replace_generation = self.replace_generation.wrapping_add(1);
        self.search_task = None;
        self.replace_task = None;
        self.running = false;
        self.replace_running = false;
        self.replace_phase = WorkspaceReplacePhase::Idle;
        self.outcome = WorkspaceSearchOutcome::default();
        self.collapsed_groups.clear();
        self.error = None;
        self.pending_replace = None;
        self.pending_replace_policy_revision = None;
        self.pending_replace_needs_focus = false;
        self.last_replace_report = None;
    }
}

impl WorkspaceSidebarView {
    #[must_use]
    pub fn search_input(&self) -> &Entity<TextInput> {
        &self.search_panel.search_input
    }

    #[must_use]
    pub fn replace_input(&self) -> &Entity<TextInput> {
        &self.search_panel.replace_input
    }

    #[must_use]
    pub fn include_input(&self) -> &Entity<TextInput> {
        &self.search_panel.include_input
    }

    #[must_use]
    pub fn exclude_input(&self) -> &Entity<TextInput> {
        &self.search_panel.exclude_input
    }

    #[must_use]
    pub fn search_options(&self) -> &WorkspaceSearchOptions {
        &self.search_panel.options
    }

    #[must_use]
    pub fn search_results(&self) -> &[WorkspaceSearchMatch] {
        &self.search_panel.outcome.matches
    }

    #[must_use]
    pub fn search_outcome(&self) -> &WorkspaceSearchOutcome {
        &self.search_panel.outcome
    }

    #[must_use]
    pub fn search_groups(&self) -> &[WorkspaceSearchFileGroup] {
        &self.search_panel.outcome.groups
    }

    #[must_use]
    pub fn search_error(&self) -> Option<&str> {
        self.search_panel.error.as_deref()
    }

    #[must_use]
    pub fn is_search_running(&self) -> bool {
        self.search_panel.running
    }

    #[must_use]
    pub fn is_replace_expanded(&self) -> bool {
        self.search_panel.replace_expanded
    }

    #[must_use]
    pub fn is_filters_expanded(&self) -> bool {
        self.search_panel.filters_expanded
    }

    #[must_use]
    pub fn pending_replace_plan(&self) -> Option<&WorkspaceReplacePlan> {
        self.search_panel.pending_replace.as_ref()
    }

    #[must_use]
    pub fn last_replace_report(&self) -> Option<&WorkspaceReplaceReport> {
        self.search_panel.last_replace_report.as_ref()
    }

    #[must_use]
    pub fn is_replace_running(&self) -> bool {
        self.search_panel.replace_running
    }

    /// Expands or collapses the sidebar replace input row; collapsing also clears any unconfirmed replace plan.
    pub fn toggle_replace_expanded(&mut self, cx: &mut Context<Self>) {
        self.search_panel.replace_expanded = !self.search_panel.replace_expanded;
        if !self.search_panel.replace_expanded {
            self.invalidate_pending_replace_plan();
        }
        cx.notify();
    }

    /// Toggles the replace row in a window context, auto-focusing the replace input on expand and returning focus to the search input on collapse.
    pub fn toggle_replace_expanded_in_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_replace_expanded(cx);
        let focus = if self.search_panel.replace_expanded {
            self.search_panel.replace_input.read(cx).focus_handle(cx)
        } else {
            self.search_panel.search_input.read(cx).focus_handle(cx)
        };
        window.focus(&focus, cx);
    }

    /// Expands or collapses the Include/Exclude/`.gitignore` filter section.
    pub fn toggle_filters_expanded(&mut self, cx: &mut Context<Self>) {
        self.search_panel.filters_expanded = !self.search_panel.filters_expanded;
        cx.notify();
    }

    /// Toggles the path filter section in a window context, auto-focusing the Include input on expand.
    pub fn toggle_filters_expanded_in_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_filters_expanded(cx);
        if self.search_panel.filters_expanded {
            let focus = self.search_panel.include_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    /// Syncs the localized placeholder text of the four search/replace/filter inputs on runtime language change (with zero redundant notify calls).
    pub(super) fn sync_localized_search_placeholders(&self, cx: &mut Context<Self>) {
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let search_ph: gpui::SharedString = strings.workspace_search_prompt.clone().into();
        let replace_ph: gpui::SharedString = if zh { "替换" } else { "Replace" }.into();
        let include_ph: gpui::SharedString = if zh {
            "包含：*.md, docs/**"
        } else {
            "Include: *.md, docs/**"
        }
        .into();
        let exclude_ph: gpui::SharedString = if zh {
            "排除：dist/**"
        } else {
            "Exclude: dist/**"
        }
        .into();

        for (input, target) in [
            (&self.search_panel.search_input, search_ph),
            (&self.search_panel.replace_input, replace_ph),
            (&self.search_panel.include_input, include_ph),
            (&self.search_panel.exclude_input, exclude_ph),
        ] {
            if input.read(cx).options().placeholder != target {
                input.update(cx, |ti, cx| ti.set_placeholder(target, cx));
            }
        }
    }

    /// Collapses or expands a single file's search result group.
    pub fn toggle_search_group(&mut self, relative_path: &str, cx: &mut Context<Self>) {
        if !self.search_panel.collapsed_groups.remove(relative_path) {
            self.search_panel
                .collapsed_groups
                .insert(relative_path.to_owned());
        }
        cx.notify();
    }

    /// Starts a background full-text search; automatically cancels the previous search task and clears stale replace confirmation state.
    pub fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        if let Some(prev) = self.search_panel.cancel.take() {
            prev.store(true, Ordering::Release);
        }
        let generation = self.search_panel.generation.wrapping_add(1);
        self.search_panel.generation = generation;
        self.invalidate_pending_replace_plan();

        if query.is_empty() {
            self.search_panel.outcome = WorkspaceSearchOutcome::default();
            self.search_panel.collapsed_groups.clear();
            self.search_panel.error = None;
            self.search_panel.running = false;
            self.search_panel.search_task = None;
            cx.notify();
            return;
        }
        let Some(root) = self.root.clone() else {
            self.search_panel.outcome = WorkspaceSearchOutcome::default();
            self.search_panel.running = false;
            cx.notify();
            return;
        };

        let options = self.search_panel.options.clone();
        let show_hidden = self.show_hidden_files;
        let policy_revision = self.visibility_policy_revision;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_panel.cancel = Some(Arc::clone(&cancel));
        self.search_panel.running = true;
        self.search_panel.error = None;
        self.search_panel.search_task = Some(cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    search_workspace_grouped(&root, &query, &options, show_hidden, &cancel)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.search_panel.generation != generation
                    || view.visibility_policy_revision != policy_revision
                {
                    return;
                }
                view.search_panel.search_task = None;
                view.search_panel.running = false;
                match outcome {
                    Ok(grouped) => {
                        let active_keys: HashSet<&str> = grouped
                            .groups
                            .iter()
                            .map(|g| g.relative_path.as_str())
                            .collect();
                        view.search_panel
                            .collapsed_groups
                            .retain(|k| active_keys.contains(k.as_str()));
                        view.search_panel.outcome = grouped;
                        view.search_panel.error = None;
                    }
                    Err(error) => {
                        view.search_panel.outcome = WorkspaceSearchOutcome::default();
                        view.search_panel.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Cancels the in-progress full-text search.
    pub fn cancel_search(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.search_panel.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.search_panel.generation = self.search_panel.generation.wrapping_add(1);
        self.search_panel.running = false;
        self.search_panel.search_task = None;
        cx.notify();
    }

    /// Toggles a search option and automatically reruns the current query.
    pub fn toggle_search_option(
        &mut self,
        mutate: impl FnOnce(&mut WorkspaceSearchOptions),
        cx: &mut Context<Self>,
    ) {
        mutate(&mut self.search_panel.options);
        self.rerun_search_if_active(cx);
    }

    /// Clicking a full-text search result uniformly emits `WorkspaceAction::OpenSearchHit`.
    pub fn open_search_match(
        &mut self,
        matched: &WorkspaceSearchMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_path = Some(matched.path.clone());
        self.emit_action(
            WorkspaceAction::OpenSearchHit {
                path: matched.path.clone(),
                line: matched.line,
                target_pane: None,
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// On a hidden-file visibility policy change, immediately cancels in-flight search, revokes the pending replace plan, and clears stale results,
    /// then retriggers search under the new policy if there is a non-empty query.
    pub(super) fn invalidate_search_on_visibility_change(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.search_panel.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.search_panel.generation = self.search_panel.generation.wrapping_add(1);
        self.search_panel.search_task = None;
        self.search_panel.running = false;
        self.invalidate_pending_replace_plan();
        self.search_panel.outcome = WorkspaceSearchOutcome::default();
        self.search_panel.collapsed_groups.clear();
        self.search_panel.error = None;
        self.rerun_search_if_active(cx);
    }

    pub(super) fn rerun_search_if_active(&mut self, cx: &mut Context<Self>) {
        self.invalidate_pending_replace_plan();
        let query = self.search_panel.search_input.read(cx).text().to_owned();
        if !query.is_empty() {
            self.start_search(query, cx);
        } else {
            cx.notify();
        }
    }

    /// Clears the pending replace plan, invalidating an in-flight planning task only in the "planning" phase without affecting write-in-progress reconciliation.
    pub(super) fn invalidate_pending_replace_plan(&mut self) -> bool {
        let mut changed = self.search_panel.pending_replace.take().is_some();
        if self
            .search_panel
            .pending_replace_policy_revision
            .take()
            .is_some()
        {
            changed = true;
        }
        if self.search_panel.pending_replace_needs_focus {
            self.search_panel.pending_replace_needs_focus = false;
            changed = true;
        }
        if self.search_panel.replace_phase == WorkspaceReplacePhase::Planning {
            self.search_panel.replace_generation =
                self.search_panel.replace_generation.wrapping_add(1);
            self.search_panel.replace_task = None;
            self.search_panel.replace_running = false;
            self.search_panel.replace_phase = WorkspaceReplacePhase::Idle;
            changed = true;
        }
        changed
    }
}
