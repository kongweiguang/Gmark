// @author kongweiguang

//! Action handlers dispatched by GPUI's action system when bound keys are
//! pressed on a focused block.  Each handler maps to a named action declared
//! in [`gmark_ui::actions`] and delegates structural changes to the
//! parent editor via `BlockEvent` emissions.

use std::time::Duration;

use gpui::*;

use super::CollapsedCaretAffinity;
use super::{
    Block, BlockEvent, BlockHostAction, BlockImeInteraction, BlockKind, InlineFormat,
    InlineLinkHit, InlineTextTree, MermaidViewMode, PastedImageSource, UndoCaptureKind, element,
};
use gmark_ui::actions::{
    BlockDown, BlockUp, BoldSelection, CodeSelection, Copy, CopyAsMarkdown, Cut, Delete,
    DeleteBack, DismissTransientUi, End, ExitCodeBlock, FindInDocument, FindNext, FindPrevious,
    FocusNext, FocusPrev, GoToLine, HighlightSelection, Home, IndentBlock, InlineMathSelection,
    ItalicSelection, JumpToBottom, JumpToTop, LinkSelection, MoveLeft, MoveRight, Newline,
    OutdentBlock, PageDown, PageUp, Paste, PasteAsPlainText, Redo, SaveDocument, SelectAll,
    SelectEnd, SelectHome, SelectLeft, SelectRight, StrikethroughSelection, SubscriptSelection,
    SuperscriptSelection, UnderlineSelection, Undo, WordDeleteBack, WordDeleteForward,
    WordMoveLeft, WordMoveRight, WordSelectLeft, WordSelectRight,
};

mod code_language;
mod cursor_nav;
mod deletion;
pub(crate) mod deletion_clipboard;
mod formatting;
mod line_operations;
mod newline_delete;
mod pointer_selection;

impl Block {
    pub(super) fn dispatch_host_action(
        &mut self,
        action: BlockHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(handler) = self.host_action_handler() else {
            return;
        };
        cx.stop_propagation();
        handler(action, window, cx);
    }

    /// GPUI resolves bound navigation keys into actions before emitting the raw
    /// key-down event. Contextual menus must therefore consume those actions at
    /// the focused block, otherwise the normal caret action destroys the menu
    /// anchor before the editor-level key handler can observe it.
    pub(super) fn handle_contextual_editing_action(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ok(keystroke) =
            Keystroke::parse_with_os(key, gmark_ui::actions::host_operating_system())
        else {
            return false;
        };
        let event = KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        };
        let handled = self.handle_code_language_menu_key(&event, window, cx)
            || self.handle_selection_toolbar_key(&event, window, cx)
            || self.handle_slash_menu_key(&event, cx);
        if handled {
            cx.stop_propagation();
        }
        handled
    }

    pub fn on_host_save(&mut self, _: &SaveDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::Save, window, cx);
    }

    pub fn on_host_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::Undo, window, cx);
    }

    pub fn on_host_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::Redo, window, cx);
    }

    pub fn on_host_find(
        &mut self,
        _: &FindInDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(BlockHostAction::Find, window, cx);
    }

    pub fn on_host_find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::FindNext, window, cx);
    }

    pub fn on_host_find_previous(
        &mut self,
        _: &FindPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(BlockHostAction::FindPrevious, window, cx);
    }

    pub fn on_host_go_to_line(
        &mut self,
        _: &GoToLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(BlockHostAction::GoToLine, window, cx);
    }

    pub fn on_host_page_up(&mut self, _: &PageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::PageUp, window, cx);
    }

    pub fn on_host_page_down(&mut self, _: &PageDown, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch_host_action(BlockHostAction::PageDown, window, cx);
    }

    pub fn on_host_jump_to_top(
        &mut self,
        _: &JumpToTop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(BlockHostAction::JumpToTop, window, cx);
    }

    pub fn on_host_jump_to_bottom(
        &mut self,
        _: &JumpToBottom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(BlockHostAction::JumpToBottom, window, cx);
    }

    pub fn on_host_dismiss(
        &mut self,
        _: &DismissTransientUi,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::blocks::dismiss_all_transient_block_menus(cx) {
            cx.refresh_windows();
            cx.stop_propagation();
            return;
        }
        self.dispatch_host_action(BlockHostAction::DismissTransientUi, window, cx);
    }

    pub(crate) fn pasted_image_source_from_text(text: &str) -> Option<PastedImageSource> {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
            return None;
        }

        // Here, only path syntax classification without side effects is performed. The existence of
        // files, metadata, and size limitations are verified during the Editor's background
        // materialization phase, to prevent clipboard callbacks from being blocked by UNC or slow
        // disks.
        let path = Self::pasted_local_path_from_text_item(trimmed)?;
        if Self::is_supported_local_image_path(&path) {
            Some(PastedImageSource::LocalPath(path))
        } else {
            Some(PastedImageSource::LocalResource(path))
        }
    }

    /// Parses a single clipboard text item as a local file path.
    ///
    /// Windows file-copy paste reaches GPUI as a plain drive-letter or UNC path;
    /// classify its lexical shape before URL parsing because `url::Url` treats
    /// a drive letter as a URL scheme. The backend owns existence validation.
    pub(super) fn pasted_local_path_from_text_item(text: &str) -> Option<std::path::PathBuf> {
        let unquoted = text
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(text);
        let direct_path = std::path::PathBuf::from(unquoted);
        let path = if direct_path.is_absolute() {
            direct_path
        } else if let Ok(url) = url::Url::parse(unquoted) {
            if url.scheme().eq_ignore_ascii_case("file") {
                url.to_file_path().ok()?
            } else {
                return None;
            }
        } else {
            return None;
        };
        Some(path)
    }

    pub(super) fn is_supported_local_image_path(path: &std::path::Path) -> bool {
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            return false;
        };
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tif" | "tiff"
        )
    }

    pub fn paste_resource_split(&self) -> (InlineTextTree, InlineTextTree) {
        let clean_selected = self.selection_clean_range();
        let (leading, tail) = self.record.title.split_at(clean_selected.start);
        let (_, trailing) = tail.split_at(clean_selected.end.saturating_sub(clean_selected.start));
        (leading, trailing)
    }

    pub(super) fn is_leaf_quote(&self) -> bool {
        self.kind() == BlockKind::Quote
            && self.children.is_empty()
            && !self.display_text().contains('\n')
    }

    pub(super) fn is_leaf_callout(&self) -> bool {
        matches!(self.kind(), BlockKind::Callout(_)) && self.children.is_empty()
    }

    pub(super) fn is_empty_leaf_quote(&self) -> bool {
        self.is_leaf_quote() && self.selected_range.is_empty() && self.is_empty()
    }

    pub(super) fn downgrade_leaf_callout_to_quote_at_start(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_leaf_callout() || !self.selected_range.is_empty() || self.cursor_offset() != 0 {
            return false;
        }

        let BlockKind::Callout(variant) = self.kind() else {
            return false;
        };
        let header_markdown = variant.header_markdown(&self.record.title.serialize_markdown());
        self.record.kind = BlockKind::Quote;
        self.record
            .set_title(InlineTextTree::from_markdown(&header_markdown));
        self.sync_edit_mode_from_kind();
        self.sync_render_cache();
        self.assign_collapsed_selection_offset(0, CollapsedCaretAffinity::Default, None);
        self.marked_range = None;
        self.cursor_blink_epoch = std::time::Instant::now();
        cx.emit(BlockEvent::Changed);
        cx.notify();
        true
    }

    pub(super) fn downgrade_empty_leaf_quote_to_paragraph(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_empty_leaf_quote() {
            self.convert_to_paragraph(cx);
            return true;
        }
        false
    }

    pub(super) fn table_append_column_should_stay_visible(&self) -> bool {
        self.table_state.as_ref().is_some_and(|state| {
            state.append_column_edge_hovered
                || state.append_column_zone_hovered
                || state.append_column_button_hovered
        })
    }

    pub(super) fn table_append_row_should_stay_visible(&self) -> bool {
        self.table_state.as_ref().is_some_and(|state| {
            state.append_row_edge_hovered
                || state.append_row_zone_hovered
                || state.append_row_button_hovered
        })
    }

    pub(super) fn schedule_table_append_column_close(&mut self, cx: &mut Context<Self>) {
        if !self
            .table_state
            .as_ref()
            .is_some_and(|state| state.append_column_hovered)
        {
            return;
        }

        let task = cx.spawn(async |this: WeakEntity<Block>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = this.update(cx, |block, cx| {
                let keep_visible = block.table_append_column_should_stay_visible();
                if let Some(state) = block.table_state.as_mut() {
                    state.append_column_close_task = None;
                    if !keep_visible {
                        state.append_column_hovered = false;
                        cx.notify();
                    }
                }
            });
        });
        self.table_state
            .get_or_insert_with(Box::default)
            .append_column_close_task = Some(task);
    }

    pub(super) fn schedule_table_append_row_close(&mut self, cx: &mut Context<Self>) {
        if !self
            .table_state
            .as_ref()
            .is_some_and(|state| state.append_row_hovered)
        {
            return;
        }

        let task = cx.spawn(async |this: WeakEntity<Block>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = this.update(cx, |block, cx| {
                let keep_visible = block.table_append_row_should_stay_visible();
                if let Some(state) = block.table_state.as_mut() {
                    state.append_row_close_task = None;
                    if !keep_visible {
                        state.append_row_hovered = false;
                        cx.notify();
                    }
                }
            });
        });
        self.table_state
            .get_or_insert_with(Box::default)
            .append_row_close_task = Some(task);
    }

    pub(super) fn set_table_append_column_hover_part(
        &mut self,
        edge_hovered: Option<bool>,
        zone_hovered: Option<bool>,
        button_hovered: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let state = self.table_state.get_or_insert_with(Box::default);
        let mut changed = false;
        if let Some(edge_hovered) = edge_hovered
            && state.append_column_edge_hovered != edge_hovered
        {
            state.append_column_edge_hovered = edge_hovered;
            changed = true;
        }
        if let Some(zone_hovered) = zone_hovered
            && state.append_column_zone_hovered != zone_hovered
        {
            state.append_column_zone_hovered = zone_hovered;
            changed = true;
        }
        if let Some(button_hovered) = button_hovered
            && state.append_column_button_hovered != button_hovered
        {
            state.append_column_button_hovered = button_hovered;
            changed = true;
        }

        let stay_visible = state.append_column_edge_hovered
            || state.append_column_zone_hovered
            || state.append_column_button_hovered;
        if stay_visible {
            state.append_column_close_task = None;
            if !state.append_column_hovered {
                state.append_column_hovered = true;
                changed = true;
            }
        } else if state.append_column_hovered && state.append_column_close_task.is_none() {
            self.schedule_table_append_column_close(cx);
        }

        if changed {
            cx.notify();
        }
    }

    pub(super) fn set_table_append_row_hover_part(
        &mut self,
        edge_hovered: Option<bool>,
        zone_hovered: Option<bool>,
        button_hovered: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let state = self.table_state.get_or_insert_with(Box::default);
        let mut changed = false;
        if let Some(edge_hovered) = edge_hovered
            && state.append_row_edge_hovered != edge_hovered
        {
            state.append_row_edge_hovered = edge_hovered;
            changed = true;
        }
        if let Some(zone_hovered) = zone_hovered
            && state.append_row_zone_hovered != zone_hovered
        {
            state.append_row_zone_hovered = zone_hovered;
            changed = true;
        }
        if let Some(button_hovered) = button_hovered
            && state.append_row_button_hovered != button_hovered
        {
            state.append_row_button_hovered = button_hovered;
            changed = true;
        }

        let stay_visible = state.append_row_edge_hovered
            || state.append_row_zone_hovered
            || state.append_row_button_hovered;
        if stay_visible {
            state.append_row_close_task = None;
            if !state.append_row_hovered {
                state.append_row_hovered = true;
                changed = true;
            }
        } else if state.append_row_hovered && state.append_row_close_task.is_none() {
            self.schedule_table_append_row_close(cx);
        }

        if changed {
            cx.notify();
        }
    }

    /// If the code block's last line is a bare fence (three or more backticks
    /// or tildes, no info string), returns the byte offset to cut from so the
    /// whole line is removed; otherwise `None`.
    pub(super) fn trailing_code_fence_line_start(&self) -> Option<usize> {
        let text = self.display_text();
        let line_start = text.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
        let is_bare_fence = BlockKind::parse_code_fence_opening(&text[line_start..])
            .is_some_and(|fence| fence.language.is_none());
        // Cut from the preceding newline too, unless the fence is the only line.
        is_bare_fence.then(|| line_start.saturating_sub(1))
    }
}
