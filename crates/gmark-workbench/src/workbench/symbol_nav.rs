// @author kongweiguang

//! Cancellable cross-file zero-LSP symbol search and StatusPicker result routing.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, OverlayMenuEntry, SymbolNavigationRequest,
};
use gmark_source_tools::SourceLanguage;
use gpui::{App, AppContext as _, Context, SharedString, Task, Window};

use crate::contracts::PaneItemId;
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::navigation::NavigationSpot;
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::workspace::{WorkspaceSearchOptions, search_workspace_grouped};

use super::Workbench;
use super::symbol_nav_model::{
    SymbolNavigationCandidate, SymbolNavigationKind, SymbolNavigationPlan, plan_symbol_navigation,
};

/// Internal picker command; only a generation and bounded vector index are serialized.
pub(super) const SYMBOL_CANDIDATE_COMMAND_PREFIX: &str = "wb:symbol_candidate:";

/// In-flight search plus the latest picker generation retained for keyboard/mouse selection.
#[derive(Default)]
pub(super) struct SymbolNavigationState {
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    task: Option<Task<()>>,
    candidates: Vec<SymbolNavigationCandidate>,
    origin: Option<NavigationSpot>,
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
        let (kind, symbol, language_name, origin_path, origin_line, origin_col) = match request {
            SymbolNavigationRequest::GoToDefinition {
                symbol,
                language,
                origin_path,
                origin_line,
                origin_col,
            } => (
                SymbolNavigationKind::GoToDefinition,
                symbol,
                language,
                origin_path,
                origin_line,
                origin_col,
            ),
            SymbolNavigationRequest::FindUsages {
                symbol,
                language,
                origin_path,
                origin_line,
                origin_col,
            } => (
                SymbolNavigationKind::FindUsages,
                symbol,
                language,
                origin_path,
                origin_line,
                origin_col,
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

        if let Some(previous) = self.symbol_navigation.cancel.take() {
            previous.store(true, Ordering::Release);
        }
        let generation = self.symbol_navigation.generation.wrapping_add(1);
        self.symbol_navigation.generation = generation;
        self.symbol_navigation.candidates.clear();
        self.symbol_navigation.origin = Some(origin);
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
                if wb.symbol_navigation.generation != generation
                    || completion_cancel.load(Ordering::Acquire)
                {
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
        let (generation, index) = parse_candidate_command(raw)?;
        if generation != self.symbol_navigation.generation {
            return Some(CommandDispatchResult::Ignored);
        }
        let Some(candidate) = self.symbol_navigation.candidates.get(index).cloned() else {
            return Some(CommandDispatchResult::Ignored);
        };
        let origin = self.symbol_navigation.origin.clone();
        let target = candidate_navigation_spot(&candidate);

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
                let target = candidate_navigation_spot(&candidate);
                let origin = self.symbol_navigation.origin.clone();
                let _ = self.open_and_jump_from(origin, target, true, window, cx);
            }
            SymbolNavigationPlan::Pick(candidates) => {
                let picker = build_symbol_picker(kind, symbol, &candidates, generation, cx);
                self.symbol_navigation.candidates = candidates;
                let opened = self.open_transient(TransientOverlayState::StatusPicker(picker), cx);
                if opened {
                    self.set_status_picker_selected(Some(0));
                }
            }
            SymbolNavigationPlan::NotFound => {
                self.symbol_navigation.candidates.clear();
                let chinese = is_chinese_strings(&current_i18n(cx));
                let message = match (kind, chinese) {
                    (SymbolNavigationKind::GoToDefinition, true) => {
                        format!("未找到定义: {symbol}")
                    }
                    (SymbolNavigationKind::GoToDefinition, false) => {
                        format!("No definition found: {symbol}")
                    }
                    (SymbolNavigationKind::FindUsages, true) => {
                        format!("未找到用法: {symbol}")
                    }
                    (SymbolNavigationKind::FindUsages, false) => {
                        format!("No usages found: {symbol}")
                    }
                };
                self.show_notice(NoticeLevel::Info, message, cx);
            }
        }
        cx.notify();
    }
}

/// Builds a compact file/path/line/preview list with a localized count in its title.
fn build_symbol_picker(
    kind: SymbolNavigationKind,
    symbol: &str,
    candidates: &[SymbolNavigationCandidate],
    generation: u64,
    cx: &App,
) -> StatusPickerOverlay {
    let chinese = is_chinese_strings(&current_i18n(cx));
    let count = candidates.len();
    let (category, title) = match (kind, chinese) {
        (SymbolNavigationKind::GoToDefinition, true) => {
            ("symbol_definitions", format!("定义: {symbol} ({count})"))
        }
        (SymbolNavigationKind::GoToDefinition, false) => (
            "symbol_definitions",
            format!("Definitions: {symbol} ({count})"),
        ),
        (SymbolNavigationKind::FindUsages, true) => {
            ("symbol_usages", format!("用法: {symbol} ({count})"))
        }
        (SymbolNavigationKind::FindUsages, false) => {
            ("symbol_usages", format!("Usages: {symbol} ({count})"))
        }
    };
    let options = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| OverlayMenuEntry {
            id: SharedString::from(format!("symbol-candidate-{index}")),
            label: SharedString::from(format!(
                "{}  {}:{}:{}  {}",
                candidate.file_name,
                candidate.relative_path,
                candidate.line,
                candidate.column,
                candidate.preview
            )),
            shortcut: None,
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::Custom(format!(
                "{SYMBOL_CANDIDATE_COMMAND_PREFIX}{generation}:{index}"
            ))),
        })
        .collect();
    let option_tooltips = candidates
        .iter()
        .map(|candidate| {
            Some(SharedString::from(
                candidate.path.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    StatusPickerOverlay {
        category: category.into(),
        title: Some(title.into()),
        active_option_id: None,
        options,
        option_tooltips,
    }
}

fn candidate_navigation_spot(candidate: &SymbolNavigationCandidate) -> NavigationSpot {
    NavigationSpot {
        path: Some(candidate.path.clone()),
        line: candidate.line.saturating_sub(1),
        column: candidate.column.saturating_sub(1),
    }
}

fn parse_candidate_command(raw: &str) -> Option<(u64, usize)> {
    let rest = raw.strip_prefix(SYMBOL_CANDIDATE_COMMAND_PREFIX)?;
    let (generation, index) = rest.split_once(':')?;
    if index.contains(':') {
        return None;
    }
    Some((generation.parse().ok()?, index.parse().ok()?))
}
