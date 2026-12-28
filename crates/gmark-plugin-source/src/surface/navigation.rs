// @author kongweiguang

//! Zero-LSP local definition jumps and workbench symbol-navigation requests.

use std::ops::Range;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, PaneItemEvent, SymbolNavigationAnchor, SymbolNavigationRequest,
};
use gmark_source_tools::{
    NavigableIdentifier, SourceLanguage, TokenClass, find_local_definitions,
    navigable_identifier_at_offset,
};
use gmark_ui::text::utf8_range_to_utf16;
use gpui::{Bounds, Context, EntityInputHandler as _, Focusable as _, Pixels, Point, Window};

use crate::window::read_bounded_line_window;

use super::symbols::source_symbol_outline_id;
use super::{SourceSurfaceEvent, SourceSurfaceView};

const PAGED_DEFINITION_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const ACTIVE_LINE_WINDOW_BYTES: u64 = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActiveSymbol {
    name: String,
    line: usize,
    column: usize,
    caret_offset: u64,
    range: Range<u64>,
}

/// A strict pointer hit with both local paint geometry and absolute document identity.
#[derive(Clone, Debug)]
pub(super) struct WindowSymbolHit {
    pub(super) line: usize,
    pub(super) identifier: NavigableIdentifier,
    pub(super) anchor: SymbolNavigationAnchor,
    pub(super) active: ActiveSymbol,
}

impl SourceSurfaceView {
    /// Jumps to one unambiguous local definition or delegates cross-file/ambiguous resolution.
    pub(super) fn handle_go_to_definition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(active) = self.active_symbol(cx) else {
            return CommandDispatchResult::Ignored;
        };
        self.clear_symbol_hover(cx);
        let anchor = self.anchor_for_active_symbol(&active, None, window, cx);
        self.resolve_go_to_definition(active, anchor, cx)
    }

    /// Resolves a clicked or caret symbol without recomputing its identity at a boundary offset.
    fn resolve_go_to_definition(
        &mut self,
        active: ActiveSymbol,
        anchor: Option<SymbolNavigationAnchor>,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let hits = self
            .local_definition_source()
            .map(|source| find_local_definitions(self.source_language, &source, &active.name))
            .unwrap_or_default();
        if let [hit] = hits.as_slice()
            && hit.line != active.line
        {
            // Record the origin spot as a forced jump BEFORE navigating to the target.
            // Without this, only the destination `CursorJumped` is emitted and Mouse Back
            // returns to an older unrelated spot instead of the clicked/caret symbol.
            // `NavigationHistory::observe` deduplicates when origin == current spot, so
            // re-triggering from the same position never creates duplicate entries.
            self.queue_pane_event(PaneItemEvent::CursorJumped {
                item_id: self.item_id,
                file_path: self.file_path.clone(),
                line: active.line,
                column: active.column,
                forced: true,
            });
            self.navigate_to_line_and_column(hit.line, hit.column, cx);
            return CommandDispatchResult::Handled;
        }
        self.queue_symbol_navigation(SymbolNavigationRequest::GoToDefinition {
            symbol: active.name,
            language: symbol_language_name(self.source_language).to_owned(),
            origin_path: self.file_path.clone(),
            origin_line: active.line,
            origin_col: active.column,
            anchor,
        });
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// Delegates whole-workspace usage search while retaining the exact origin caret.
    pub(super) fn handle_find_usages(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(active) = self.active_symbol(cx) else {
            return CommandDispatchResult::Ignored;
        };
        self.clear_symbol_hover(cx);
        let anchor = self.anchor_for_active_symbol(&active, None, window, cx);
        self.queue_symbol_navigation(SymbolNavigationRequest::FindUsages {
            symbol: active.name,
            language: symbol_language_name(self.source_language).to_owned(),
            origin_path: self.file_path.clone(),
            origin_line: active.line,
            origin_col: active.column,
            anchor,
        });
        cx.notify();
        CommandDispatchResult::Handled
    }

    /// Handles Ctrl/Cmd+Click using the strict pointer hit and its precomputed shaped anchor.
    pub(super) fn handle_definition_click(
        &mut self,
        line: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(hit) = self.hit_test_navigable_identifier(position, window, cx) else {
            return CommandDispatchResult::Ignored;
        };
        if hit.line != line {
            return CommandDispatchResult::Ignored;
        }
        let hovered_anchor = self
            .symbol_hover
            .as_ref()
            .filter(|hover| {
                hover.line == hit.line
                    && hover.range == hit.identifier.range
                    && hover.symbol == hit.identifier.name
            })
            .map(|hover| hover.anchor);
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
        if !self.move_caret_to_window_position(line, position, window, cx) {
            return CommandDispatchResult::Ignored;
        }
        let anchor = hovered_anchor
            .or_else(|| self.anchor_for_active_symbol(&hit.active, Some(position), window, cx))
            .or_else(|| Some(anchor_for_point(position, self.source_row_height)));
        self.resolve_go_to_definition(hit.active, anchor, cx)
    }

    /// Moves the authoritative caret to a window position for click and context-menu actions.
    pub(super) fn move_caret_to_window_position(
        &mut self,
        line: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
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
        self.clear_cross_line_selection(None, cx);
        if let Some(entity) = self.row_lines.get(&line).cloned() {
            // Keep the clicked SourceLine's local caret aligned without re-entering edit sync.
            let prev = self.suppress_line_edit_sync;
            self.suppress_line_edit_sync = true;
            entity.update(cx, |source_line, cx| {
                source_line.move_to_with_preferred_x(column, None, cx);
            });
            self.suppress_line_edit_sync = prev;
        }
        self.reading_aids_key = None;
        self.sync_projected_selections(cx);
        cx.emit(SourceSurfaceEvent::SelectionChanged(selection));
        cx.notify();
        true
    }

    /// Focuses the active logical line in place without scrolling or re-centering the viewport.
    ///
    /// Reuses the mounted `SourceLine` handle when present, materializing it if `active_line` is
    /// within document bounds, and falls back to the surface container handle otherwise.
    pub fn focus_active_line_in_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = self.row_lines.get(&self.active_line).cloned().or_else(|| {
            (self.active_line < self.line_count())
                .then(|| self.ensure_row_line(self.active_line, cx))
                .flatten()
        });
        if let Some(entity) = entity {
            let handle = entity.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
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

    /// Reads the active navigable identifier from a bounded horizontal window around the caret.
    fn active_symbol(&mut self, cx: &mut Context<Self>) -> Option<ActiveSymbol> {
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
        let line_index = usize::try_from(line).ok()?;
        let identifier =
            self.navigable_identifier_in_row(line_index, row.text.as_ref(), caret, cx)?;
        let range = row
            .content_range
            .start
            .saturating_add(identifier.range.start as u64)
            ..row
                .content_range
                .start
                .saturating_add(identifier.range.end as u64);
        Some(ActiveSymbol {
            name: identifier.name,
            line: line_index,
            column: usize::try_from(relative).ok()?,
            caret_offset: head,
            range,
        })
    }

    /// Applies same-line lexical masking plus current multiline comment/string highlight spans.
    fn navigable_identifier_in_row(
        &self,
        line: usize,
        row_text: &str,
        byte_col: usize,
        cx: &mut Context<Self>,
    ) -> Option<NavigableIdentifier> {
        let identifier = navigable_identifier_at_offset(self.source_language, row_text, byte_col)?;
        let protected = self.row_lines.get(&line).is_some_and(|entity| {
            let source_line = entity.read(cx);
            let current_revision = source_line
                .layout_identity()
                .is_some_and(|identity| identity.document_revision == self.document.revision());
            current_revision
                && source_line.syntax_highlight().is_some_and(|highlight| {
                    highlight.spans.iter().any(|span| {
                        matches!(span.class, TokenClass::Comment | TokenClass::String)
                            && span.range.start < identifier.range.end
                            && identifier.range.start < span.range.end
                    })
                })
        });
        (!protected).then_some(identifier)
    }

    /// Hit-tests only a mounted row and the actual shaped identifier under the pointer.
    pub(super) fn hit_test_navigable_identifier(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<WindowSymbolHit> {
        let line = self.mounted_line_at_point(position, cx)?;
        let row = self.ensure_row_window(line)?;
        let row_text = row.text.to_string();
        let byte_col = self.hit_test_column_in_line(line, &row_text, position, Some(window), cx);
        let identifier = self.navigable_identifier_in_row(line, &row_text, byte_col, cx)?;
        let (symbol_bounds, _) =
            self.mounted_symbol_bounds(line, &row_text, identifier.range.clone(), window, cx)?;
        if !point_in_bounds(position, symbol_bounds) {
            return None;
        }

        let line_range = self.document.line_range(line as u64)?;
        let caret_offset = row
            .content_range
            .start
            .saturating_add(byte_col as u64)
            .min(row.content_range.end);
        let range = row
            .content_range
            .start
            .saturating_add(identifier.range.start as u64)
            ..row
                .content_range
                .start
                .saturating_add(identifier.range.end as u64);
        let active = ActiveSymbol {
            name: identifier.name.clone(),
            line,
            column: usize::try_from(caret_offset.saturating_sub(line_range.start)).ok()?,
            caret_offset,
            range,
        };
        Some(WindowSymbolHit {
            line,
            identifier,
            anchor: self.anchor_from_bounds(symbol_bounds),
            active,
        })
    }

    /// Returns a logical row only when the pointer is inside its painted text bounds and below
    /// any active Sticky Scroll overlay.
    fn mounted_line_at_point(&self, position: Point<Pixels>, cx: &Context<Self>) -> Option<usize> {
        if self.sticky_overlay_height_px > 0.0 {
            let viewport = self.scroll_handle.0.borrow().base_handle.bounds();
            if position.y < viewport.top() + gpui::px(self.sticky_overlay_height_px) {
                return None;
            }
        }
        self.row_lines.iter().find_map(|(&line, entity)| {
            let bounds = entity.read(cx).last_bounds()?;
            point_in_bounds(position, bounds).then_some(line)
        })
    }

    /// Reads exact shaped range bounds through the existing public input-handler contract.
    fn mounted_symbol_bounds(
        &self,
        line: usize,
        row_text: &str,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        let entity = self.row_lines.get(&line)?.clone();
        let row_bounds = entity.read(cx).last_bounds()?;
        if entity.read(cx).text() != row_text {
            return None;
        }
        let range_utf16 = utf8_range_to_utf16(row_text, &range);
        let symbol_bounds = entity.update(cx, |source_line, cx| {
            source_line.bounds_for_range(range_utf16, row_bounds, window, cx)
        })?;
        Some((symbol_bounds, row_bounds))
    }

    /// Computes a window-space anchor from symbol bounds, then click/caret/row fallbacks.
    fn anchor_for_active_symbol(
        &mut self,
        active: &ActiveSymbol,
        click_fallback: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SymbolNavigationAnchor> {
        let entity = self.row_lines.get(&active.line)?.clone();
        let row_bounds = entity.read(cx).last_bounds();
        let row = self.ensure_row_window(active.line)?;
        let to_local = |offset: u64| -> Option<usize> {
            let relative = offset.checked_sub(row.content_range.start)?;
            if relative > row.text.len() as u64 {
                return None;
            }
            let local = usize::try_from(relative).ok()?;
            row.text.is_char_boundary(local).then_some(local)
        };
        let local_range = match (to_local(active.range.start), to_local(active.range.end)) {
            (Some(start), Some(end)) => Some(start..end),
            _ => None,
        };
        if let Some(local_range) = local_range
            && row.text.get(local_range.clone()) == Some(active.name.as_str())
            && let Some((symbol_bounds, _)) =
                self.mounted_symbol_bounds(active.line, row.text.as_ref(), local_range, window, cx)
        {
            return Some(self.anchor_from_bounds(symbol_bounds));
        }
        if let Some(position) = click_fallback {
            return Some(anchor_for_point(position, self.source_row_height));
        }

        if let Some(caret) = to_local(active.caret_offset)
            && let Some((caret_bounds, _)) =
                self.mounted_symbol_bounds(active.line, row.text.as_ref(), caret..caret, window, cx)
        {
            return Some(self.anchor_from_bounds(caret_bounds));
        }
        row_bounds.map(|bounds| SymbolNavigationAnchor {
            x: rounded_pixels(bounds.left()),
            y: rounded_pixels(bounds.top()),
            line_height: rounded_line_height(self.source_row_height),
        })
    }

    /// Converts shaped bounds to the SDK's rounded logical-pixel anchor representation.
    fn anchor_from_bounds(&self, bounds: Bounds<Pixels>) -> SymbolNavigationAnchor {
        SymbolNavigationAnchor {
            x: rounded_pixels(bounds.center().x),
            y: rounded_pixels(bounds.top()),
            line_height: if f32::from(bounds.size.height).is_finite()
                && f32::from(bounds.size.height) > 0.0
            {
                rounded_pixels(bounds.size.height)
            } else {
                rounded_line_height(self.source_row_height)
            },
        }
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

/// Tests window-space containment without clamping an off-row pointer onto a symbol.
fn point_in_bounds(position: Point<Pixels>, bounds: Bounds<Pixels>) -> bool {
    position.x >= bounds.left()
        && position.x < bounds.right()
        && position.y >= bounds.top()
        && position.y < bounds.bottom()
}

/// Rounded logical pixels required by the cross-crate SDK anchor contract.
fn rounded_pixels(value: Pixels) -> i32 {
    f32::from(value).round() as i32
}

/// A finite positive fallback line height for anchors computed before the first paint.
fn rounded_line_height(value: f32) -> i32 {
    if value.is_finite() && value > 0.0 {
        value.round() as i32
    } else {
        18
    }
}

/// Builds a point fallback with the current logical source-row height.
fn anchor_for_point(position: Point<Pixels>, line_height: f32) -> SymbolNavigationAnchor {
    SymbolNavigationAnchor {
        x: rounded_pixels(position.x),
        y: rounded_pixels(position.y),
        line_height: rounded_line_height(line_height),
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
