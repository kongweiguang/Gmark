// @author kongweiguang

//! Zero-LSP local definition jumps and workbench symbol-navigation requests.

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::{CommandDispatchResult, PaneItemEvent, SymbolNavigationRequest};
use gmark_source_tools::{SourceLanguage, find_local_definitions, identifier_at_offset};
use gpui::{Context, Pixels, Point, Window};

use crate::window::read_bounded_line_window;

use super::symbols::source_symbol_outline_id;
use super::{SourceSurfaceEvent, SourceSurfaceView};

const PAGED_DEFINITION_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const ACTIVE_LINE_WINDOW_BYTES: u64 = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveSymbol {
    name: String,
    line: usize,
    column: usize,
}

impl SourceSurfaceView {
    /// Jumps to one unambiguous local definition or delegates cross-file/ambiguous resolution.
    pub(super) fn handle_go_to_definition(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(active) = self.active_symbol() else {
            return CommandDispatchResult::Ignored;
        };
        let hits = self
            .local_definition_source()
            .map(|source| find_local_definitions(self.source_language, &source, &active.name))
            .unwrap_or_default();
        if let [hit] = hits.as_slice()
            && hit.line != active.line
        {
            self.navigate_to_line_and_column(hit.line, hit.column, cx);
            return CommandDispatchResult::Handled;
        }
        self.queue_symbol_navigation(SymbolNavigationRequest::GoToDefinition {
            symbol: active.name,
            language: symbol_language_name(self.source_language).to_owned(),
            origin_path: self.file_path.clone(),
            origin_line: active.line,
            origin_col: active.column,
        });
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// Delegates whole-workspace usage search while retaining the exact origin caret.
    pub(super) fn handle_find_usages(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(active) = self.active_symbol() else {
            return CommandDispatchResult::Ignored;
        };
        self.queue_symbol_navigation(SymbolNavigationRequest::FindUsages {
            symbol: active.name,
            language: symbol_language_name(self.source_language).to_owned(),
            origin_path: self.file_path.clone(),
            origin_line: active.line,
            origin_col: active.column,
        });
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// Handles Ctrl/Cmd+Click by moving the caret to the clicked identifier before resolution.
    pub(super) fn handle_definition_click(
        &mut self,
        line: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if !self.move_caret_to_window_position(line, position, window, cx) {
            return CommandDispatchResult::Ignored;
        }
        self.handle_go_to_definition(window, cx)
    }

    /// Moves the authoritative caret to a window position for click and context-menu actions.
    pub(super) fn move_caret_to_window_position(
        &mut self,
        line: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let line = line.min(self.line_count().saturating_sub(1));
        let row_text = self.row_text_string(line);
        let column = self.hit_test_column_in_line(line, &row_text, position, Some(window), cx);
        let Some(row) = self.ensure_row_window(line) else {
            return false;
        };
        let offset = row
            .content_range
            .start
            .saturating_add(column as u64)
            .min(row.content_range.end);
        let selection = SourceSelection::collapsed(offset, SourceAffinity::After);
        if self.document.set_selection(selection).is_err() {
            return false;
        }
        self.active_line = line;
        self.selection_anchor_line = Some(line);
        self.selected_lines = Some(line..line.saturating_add(1));
        self.cross_line_selection = None;
        self.reading_aids_key = None;
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
        true
    }

    /// Resolves an outline entry back to its symbol's exact zero-based byte column.
    pub(super) fn outline_target(&self, entry_id: &str, source_line: usize) -> (usize, usize) {
        self.symbols
            .iter()
            .enumerate()
            .find(|(index, symbol)| source_symbol_outline_id(symbol, *index) == entry_id)
            .map(|(_, symbol)| (symbol.line, symbol.column))
            .unwrap_or((source_line, 0))
    }

    /// Queues cross-file work through the pane event sink rather than re-entering Workbench.
    fn queue_symbol_navigation(&mut self, request: SymbolNavigationRequest) {
        self.queue_pane_event(PaneItemEvent::RequestSymbolNavigation {
            item_id: self.item_id,
            request,
        });
    }

    /// Reads the active identifier from a bounded horizontal window around the caret.
    fn active_symbol(&mut self) -> Option<ActiveSymbol> {
        let head = self
            .document
            .selection()
            .head
            .byte_offset
            .min(self.document.len());
        let line = self.document.line_for_offset(head)?;
        let line_range = self.document.line_range(line)?;
        let relative = head.saturating_sub(line_range.start);
        let requested_start = relative.saturating_sub(ACTIVE_LINE_WINDOW_BYTES);
        let row = read_bounded_line_window(&self.document, line, requested_start)
            .ok()
            .flatten()?;
        let caret = usize::try_from(head.saturating_sub(row.content_range.start)).ok()?;
        let (name, _) = identifier_at_offset(row.text.as_ref(), caret)?;
        Some(ActiveSymbol {
            name,
            line: usize::try_from(line).ok()?,
            column: usize::try_from(relative).ok()?,
        })
    }

    /// Reads full Resident text or a complete-line bounded Paged head for local declarations.
    fn local_definition_source(&self) -> Option<String> {
        let paged = self.is_paged();
        let end = self.document.len().min(if paged {
            PAGED_DEFINITION_WINDOW_BYTES
        } else {
            u64::MAX
        });
        let mut bytes = self.document.read_range(0..end).ok()?;
        loop {
            match std::str::from_utf8(&bytes) {
                Ok(_) => break,
                Err(error) if error.error_len().is_none() => {
                    bytes.truncate(error.valid_up_to());
                }
                Err(_) => return None,
            }
        }
        if paged && end < self.document.len() {
            let complete = bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |index| index.saturating_add(1));
            bytes.truncate(complete);
        }
        String::from_utf8(bytes).ok()
    }
}

/// Keeps JSON Lines distinct in cross-file requests despite its shared canonical parser key.
fn symbol_language_name(language: SourceLanguage) -> &'static str {
    if language == SourceLanguage::JsonLines {
        "jsonlines"
    } else {
        language.canonical_name()
    }
}
